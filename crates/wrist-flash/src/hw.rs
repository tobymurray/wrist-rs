//! Everything that can fail recoverably fails before the first bank 1 erase.

// Target only, where `usize` is `u32`.
#![allow(clippy::cast_possible_truncation)]

use crate::commit::{
    self, not_armed, self_test_bit, Flash, POLL_TIMED_OUT, SELF_TEST_BLANK, SELF_TEST_BLANK_AGAIN, SELF_TEST_ERASED,
    SELF_TEST_ERASED_AGAIN, SELF_TEST_NSSR_SHIFT, SELF_TEST_PROGRAMMED, SELF_TEST_READ_BACK, UNLOCK_FIRST, UNLOCK_SECOND,
};
pub use crate::commit::{ERR_STATUS_PAGE, ERR_UNLOCK, ERR_WITNESS_FOREIGN};
use crate::plan::{
    self, bank2_page_address, crc32, quadword, Plan, MAX_PAGES, QUADWORD, SELF_TEST_PAGE,
    STAGING_ADDRESS,
};

use crate::survey::{offset, FLASH_BASE, NSCR_LOCK, NSSR_BSY, NSSR_WDW};

const FLASH_NSKEYR: u32 = FLASH_BASE + offset::NSKEYR;
const FLASH_NSSR: u32 = FLASH_BASE + offset::NSSR;
const FLASH_NSCR: u32 = FLASH_BASE + offset::NSCR;

const KEY1: u32 = 0x4567_0123;
const KEY2: u32 = 0xCDEF_89AB;

const NSCR_STRT: u32 = 1 << 16;
const NSCR_BKER: u32 = 1 << 11;
const NSCR_PNB_SHIFT: u32 = 3;
const NSCR_PNB: u32 = 0xFF << NSCR_PNB_SHIFT;
const NSCR_PER: u32 = 1 << 1;
const NSCR_PG: u32 = 1 << 0;

const NSSR_NOT_IDLE: u32 = NSSR_BSY | NSSR_WDW;
const NSSR_EOP: u32 = 1 << 0;
const NSSR_ERRORS: u32 = 0x20FA;

/// RM0456 8.7.1.
const ICACHE_CR: u32 = 0x4003_0400;
const ICACHE_CR_CACHEINV: u32 = 1 << 1;
const ICACHE_CR_EN: u32 = 1 << 0;

/// RM0456 61.7.1.
const IWDG_KR: u32 = 0x4000_3000;
const IWDG_KEY_RELOAD: u32 = 0xAAAA;

const SCB_AIRCR: u32 = 0xE000_ED0C;
const AIRCR_SYSRESETREQ: u32 = (0x5FA << 16) | (1 << 2);

pub const ERR_STAGE_ARGS: i32 = -9;
pub const ERR_STAGE_ERASE: i32 = -10;
pub const ERR_STAGE_PROGRAM: i32 = -11;
pub const ERR_STAGE_VERIFY: i32 = -12;
pub const ERR_STAGED_MISMATCH: i32 = -13;

/// Far beyond a page erase at any clock, and still finite.
const POLL_BUDGET: u32 = 20_000_000;

#[inline]
unsafe fn read32(addr: u32) -> u32 {
    (addr as *const u32).read_volatile()
}

#[inline]
unsafe fn write32(addr: u32, value: u32) {
    (addr as *mut u32).write_volatile(value);
}

/// Whether `NSCR` is writable after; the keys go in only while `LOCK` is set
/// (`HARDWARE.md`, "Boot handoff").
unsafe fn unlock() -> bool {
    if read32(FLASH_NSCR) & NSCR_LOCK == 0 {
        return true;
    }
    write32(FLASH_NSKEYR, KEY1);
    write32(FLASH_NSKEYR, KEY2);
    read32(FLASH_NSCR) & NSCR_LOCK == 0
}

unsafe fn lock() {
    write32(FLASH_NSCR, NSCR_LOCK);
}

/// `PRIMASK` as it was, for [`restore_irqs`].
unsafe fn mask_irqs() -> u32 {
    let primask: u32;
    core::arch::asm!("mrs {}, PRIMASK", out(reg) primask, options(nomem, nostack, preserves_flags));
    core::arch::asm!("cpsid i", options(nomem, nostack));
    primask
}

unsafe fn restore_irqs(primask: u32) {
    if primask & 1 == 0 {
        core::arch::asm!("cpsie i", options(nomem, nostack));
    }
}

/// In case the vendor kernel started the IWDG; reloading a stopped one does nothing.
unsafe fn kick_watchdog() {
    write32(IWDG_KR, IWDG_KEY_RELOAD);
}

pub fn reset() -> ! {
    loop {
        unsafe {
            write32(SCB_AIRCR, AIRCR_SYSRESETREQ);
            core::arch::asm!("dsb sy", "isb sy", options(nomem, nostack));
        }
    }
}

/// Data reads of flash go through the ICACHE too (RM0456 8.7.1), so a read after a
/// write needs this.
unsafe fn invalidate_icache() {
    write32(ICACHE_CR, read32(ICACHE_CR) | ICACHE_CR_CACHEINV);
    for _ in 0..POLL_BUDGET {
        if read32(ICACHE_CR) & ICACHE_CR_CACHEINV == 0 {
            break;
        }
    }
    core::arch::asm!("dsb sy", "isb sy", options(nomem, nostack));
}

unsafe fn read_flash(addr: u32) -> u32 {
    invalidate_icache();
    read32(addr)
}

/// `Err`: `NSSR`'s errors, cleared, or [`POLL_TIMED_OUT`].
unsafe fn wait_idle() -> Result<(), u32> {
    let mut idle = false;
    for _ in 0..POLL_BUDGET {
        if read32(FLASH_NSSR) & NSSR_NOT_IDLE == 0 {
            idle = true;
            break;
        }
    }
    if !idle {
        return Err(POLL_TIMED_OUT);
    }
    let errors = read32(FLASH_NSSR) & NSSR_ERRORS;
    if errors != 0 {
        write32(FLASH_NSSR, errors);
        return Err(errors);
    }
    if read32(FLASH_NSSR) & NSSR_EOP != 0 {
        write32(FLASH_NSSR, NSSR_EOP);
    }
    Ok(())
}

unsafe fn clear_op_bits(mask: u32) {
    let cr = read32(FLASH_NSCR);
    write32(FLASH_NSCR, cr & !mask);
}

/// Leaves `PER` set for [`clear_op_bits`] after the last page; `Err` as
/// [`wait_idle`]'s, or [`not_armed`] of `NSCR`.
unsafe fn erase_page(page: u8, bank2: bool) -> Result<(), u32> {
    wait_idle()?;

    let mut cr = read32(FLASH_NSCR);
    if bank2 {
        cr |= NSCR_BKER;
    } else {
        cr &= !NSCR_BKER;
    }
    write32(FLASH_NSCR, cr);

    // Page numbers repeat across banks, so a dropped bank select would erase a live kernel page.
    let mut cr = read32(FLASH_NSCR);
    if (cr & NSCR_BKER != 0) != bank2 || cr & NSCR_LOCK != 0 {
        return Err(not_armed(cr));
    }
    cr &= !(NSCR_STRT | NSCR_PNB | NSCR_PER);
    cr |= (u32::from(page) << NSCR_PNB_SHIFT) | NSCR_STRT | NSCR_PER;
    write32(FLASH_NSCR, cr);

    // A locked `NSCR` drops a store without a flag, so read it back.
    let readback = read32(FLASH_NSCR);
    if readback & NSCR_LOCK != 0 || readback & NSCR_PER == 0 {
        return Err(not_armed(readback));
    }

    wait_idle()
}

unsafe fn program_quadword(address: u32, quad: &[u32]) -> Result<(), u32> {
    wait_idle()?;
    let cr = read32(FLASH_NSCR);
    write32(FLASH_NSCR, cr | NSCR_PG);
    for (i, &word) in quad.iter().enumerate() {
        write32(address + (i as u32) * 4, word);
    }
    core::arch::asm!("dsb sy", options(nomem, nostack));
    let result = wait_idle();
    clear_op_bits(NSCR_PG);
    result
}

/// `words` must be whole quad-words, at a 128-bit-aligned `address`.
unsafe fn program(address: u32, words: &[u32]) -> Result<(), u32> {
    let mut addr = address;
    let (quads, _) = words.as_chunks::<{ QUADWORD / 4 }>();
    for quad in quads {
        program_quadword(addr, quad)?;
        addr += QUADWORD as u32;
    }
    Ok(())
}

/// The byte offset of the first word that differs.
unsafe fn verify(address: u32, words: &[u32]) -> Option<usize> {
    invalidate_icache();
    for (i, &want) in words.iter().enumerate() {
        if read32(address + (i as u32) * 4) != want {
            return Some(i * 4);
        }
    }
    None
}

/// Made only by `commit`, with interrupts masked.
struct Registers;

impl Flash for Registers {
    fn unlock(&mut self) -> bool {
        unsafe { unlock() }
    }

    fn lock(&mut self) {
        unsafe { lock() }
    }

    fn kick_watchdog(&mut self) {
        unsafe { kick_watchdog() }
    }

    fn erase_page(&mut self, page: u8, bank2: bool) -> Result<(), u32> {
        unsafe { erase_page(page, bank2) }
    }

    fn end_erase(&mut self) {
        unsafe { clear_op_bits(NSCR_PER | NSCR_STRT) }
    }

    fn program(&mut self, address: u32, words: &[u32]) -> Result<(), u32> {
        unsafe { program(address, words) }
    }

    fn read(&mut self, address: u32) -> u32 {
        unsafe { read_flash(address) }
    }

    fn verify(&mut self, address: u32, words: &[u32]) -> Option<usize> {
        unsafe { verify(address, words) }
    }
}

unsafe fn staged_crc(len: usize) -> u32 {
    invalidate_icache();
    crc32(core::slice::from_raw_parts(STAGING_ADDRESS as *const u8, len))
}

unsafe fn staged_padding_erased(len: usize, plan: Plan) -> bool {
    invalidate_icache();
    (len..plan.padded_len).all(|i| ((STAGING_ADDRESS as usize + i) as *const u8).read_volatile() == 0xFF)
}

/// Returns only if it aborts before bank 1 is touched; otherwise it resets.
unsafe fn commit(plan: Plan, image_crc: u32) -> i32 {
    let words = core::slice::from_raw_parts(STAGING_ADDRESS as *const u32, plan.padded_len / 4);

    core::arch::asm!("cpsid i", options(nomem, nostack));
    // Before anything is erased, so a fault here costs nothing.
    kick_watchdog();

    // Off until the reset; restored on the abort paths.
    let icache = read32(ICACHE_CR);
    write32(ICACHE_CR, icache & !ICACHE_CR_EN);
    core::arch::asm!("dsb sy", "isb sy", options(nomem, nostack));

    match commit::commit(&mut Registers, plan, image_crc, words) {
        Err(code) => {
            write32(ICACHE_CR, icache);
            core::arch::asm!("cpsie i", options(nomem, nostack));
            code
        }
        Ok(()) => reset(),
    }
}

const SELF_TEST_ADDRESS: u32 = plan::BANK2_BASE + SELF_TEST_PAGE as u32 * plan::PAGE_SIZE_U32;
const SELF_TEST_PATTERN: u32 = u32::from_le_bytes(*b"TEST");

/// The [`commit::SELF_TEST_STEPS`] that passed, [`commit::SELF_TEST_TIMED_OUT`], and `NSSR`
/// after the first erase at [`commit::SELF_TEST_NSSR_SHIFT`]; -1 if flash would not unlock.
///
/// # Safety
/// Erases and programs bank 2's [`SELF_TEST_PAGE`] only.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_erase_selftest() -> i32 {
    core::arch::asm!("cpsid i", options(nomem, nostack));
    let mut r = 0i32;

    if !unlock() {
        core::arch::asm!("cpsie i", options(nomem, nostack));
        return -1;
    }

    r |= self_test_bit(erase_page(SELF_TEST_PAGE, true), SELF_TEST_ERASED);
    clear_op_bits(NSCR_PER | NSCR_STRT);
    r |= i32::try_from(read32(FLASH_NSSR) & 0xFFFF).unwrap_or(0) << SELF_TEST_NSSR_SHIFT;
    if read_flash(SELF_TEST_ADDRESS) == 0xFFFF_FFFF {
        r |= SELF_TEST_BLANK;
    }

    r |= self_test_bit(
        program(SELF_TEST_ADDRESS, &[SELF_TEST_PATTERN, SELF_TEST_PATTERN, SELF_TEST_PATTERN, SELF_TEST_PATTERN]),
        SELF_TEST_PROGRAMMED,
    );
    if read_flash(SELF_TEST_ADDRESS) == SELF_TEST_PATTERN {
        r |= SELF_TEST_READ_BACK;
    }

    r |= self_test_bit(erase_page(SELF_TEST_PAGE, true), SELF_TEST_ERASED_AGAIN);
    if read_flash(SELF_TEST_ADDRESS) == 0xFFFF_FFFF {
        r |= SELF_TEST_BLANK_AGAIN;
    }

    write32(FLASH_NSCR, NSCR_LOCK);
    core::arch::asm!("cpsie i", options(nomem, nostack));
    r
}

/// [`commit::UNLOCK_FIRST`] and [`commit::UNLOCK_SECOND`], for each unlock that returned.
///
/// # Safety
/// Writes FLASH registers. Nothing is erased or programmed.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_unlock_selftest() -> i32 {
    core::arch::asm!("cpsid i", options(nomem, nostack));
    let mut result = 0i32;
    if unlock() {
        result |= UNLOCK_FIRST;
    }
    if unlock() {
        result |= UNLOCK_SECOND;
    }
    write32(FLASH_NSCR, NSCR_LOCK);
    core::arch::asm!("cpsie i", options(nomem, nostack));
    result
}

/// Stages page `index` of a `len`-byte image from exactly the bytes
/// [`plan::page_chunk`] gives it: 0, or a negative `ERR_` code.
///
/// # Safety
/// `chunk` must point to `chunk_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_stage_page(
    len: usize,
    index: u32,
    chunk: *const u8,
    chunk_len: usize,
) -> i32 {
    let Ok(index) = u8::try_from(index) else {
        return ERR_STAGE_ARGS;
    };
    let (Some((_, expected)), Some(page)) = (plan::page_chunk(len, index), plan::staging_page(index))
    else {
        return ERR_STAGE_ARGS;
    };
    if chunk.is_null() || chunk_len != expected {
        return ERR_STAGE_ARGS;
    }
    let bytes = core::slice::from_raw_parts(chunk, chunk_len);
    let address = bank2_page_address(page);
    let quads = chunk_len.div_ceil(QUADWORD);

    let primask = mask_irqs();
    if !unlock() {
        restore_irqs(primask);
        return ERR_UNLOCK;
    }
    let erased = erase_page(page, true);
    clear_op_bits(NSCR_PER | NSCR_STRT);
    restore_irqs(primask);
    if erased.is_err() {
        lock();
        return ERR_STAGE_ERASE;
    }

    let mut addr = address;
    for q in 0..quads {
        let primask = mask_irqs();
        let programmed = program_quadword(addr, &quadword(bytes, q));
        restore_irqs(primask);
        if programmed.is_err() {
            lock();
            return ERR_STAGE_PROGRAM;
        }
        addr += QUADWORD as u32;
    }
    lock();

    invalidate_icache();
    let mut addr = address;
    for q in 0..quads {
        let want = quadword(bytes, q);
        for (w, &word) in want.iter().enumerate() {
            if read32(addr + (w as u32) * 4) != word {
                return ERR_STAGE_VERIFY;
            }
        }
        addr += QUADWORD as u32;
    }
    0
}

/// 0 if [`plan::plan`] refuses `len`.
///
/// # Safety
/// Reads flash only.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_staged_crc(len: usize) -> u32 {
    if plan::plan(plan::KERNEL_BASE, len).is_err() {
        return 0;
    }
    staged_crc(len)
}

unsafe fn bank2_page_blank(page: u8) -> bool {
    let base = bank2_page_address(page);
    (0..plan::PAGE_SIZE_U32 / 4).all(|w| read32(base + w * 4) == 0xFFFF_FFFF)
}

/// Staging pages that are not blank.
///
/// # Safety
/// Reads flash only.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_staging_used() -> u32 {
    invalidate_icache();
    (0..MAX_PAGES).filter_map(plan::staging_page).filter(|&p| !bank2_page_blank(p)).count() as u32
}

/// Pages of [`plan::past_stock_pages`] that are not blank: 0 when the running stock kernel ends
/// within [`plan::STOCK_KERNEL_BANK2_PAGES`].
///
/// # Safety
/// Reads flash only.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_past_stock_used() -> u32 {
    invalidate_icache();
    plan::past_stock_pages().filter(|&p| !bank2_page_blank(p)).count() as u32
}

/// Returns a negative code only if nothing in bank 1 was touched; otherwise it resets.
///
/// # Safety
/// The caller's code must be in RAM: the kernel's is erased.
#[no_mangle]
pub unsafe extern "C" fn wrist_flash_install(target: u32, len: usize, crc: u32) -> i32 {
    let p = match plan::plan(target, len) {
        Err(refusal) => return refusal.code(),
        Ok(p) => p,
    };
    if staged_crc(len) != crc || !staged_padding_erased(len, p) {
        return ERR_STAGED_MISMATCH;
    }
    commit(p, crc)
}

//! An update's flash phase is the one place this image holds the executor for more than a few
//! milliseconds, with the console parked for it.

use core::cell::RefCell;

use core::sync::atomic::{AtomicBool, Ordering};
use embassy_boot_stm32::{
    AlignedBuffer, BlockingFirmwareState, BlockingFirmwareUpdater, FirmwareUpdaterConfig, State,
};
use embassy_stm32::flash::{Bank1Region, Config, Flash, WRITE_SIZE};
use embassy_stm32::mode::Blocking;
use embassy_stm32::peripherals::FLASH;
use embassy_stm32::Peri;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::Timer;
use static_cell::StaticCell;
use wrist_flash::vectors::Target;

use embassy_usb::class::cdc_acm::device::Receiver;

use crate::console::Usb;
use crate::mmio::{
    modify32, PWR_CR2, PWR_CR2_SRAM3_1_TO_8, PWR_CR4, PWR_CR4_SRAM3_9_TO_13,
};
use crate::uart::Uart;
use crate::watchdog;

/// Bank 1, which holds the state and the loader, and dfu in bank 2.
pub struct FlashMutex {
    bank1: Mutex<NoopRawMutex, RefCell<Bank1Region<'static, Blocking>>>,
    dfu: Mutex<NoopRawMutex, RefCell<crate::bank2::Dfu>>,
}

static FLASH: StaticCell<FlashMutex> = StaticCell::new();

pub fn init(flash: Peri<'static, FLASH>) -> &'static FlashMutex {
    let layout = Flash::new_blocking(flash, Config::default()).into_blocking_regions();
    crate::bank2::init(layout.bank2_region);
    FLASH.init(FlashMutex {
        bank1: Mutex::new(RefCell::new(layout.bank1_region)),
        dfu: Mutex::new(RefCell::new(crate::bank2::Dfu)),
    })
}

pub fn state_name(flash: &'static FlashMutex) -> &'static str {
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut state = BlockingFirmwareState::from_config(config, &mut aligned.0);
    match state.get_state() {
        Ok(State::Boot) => "boot",
        Ok(State::Swap) => "swap (just updated; not yet marked booted)",
        Ok(State::Revert) => "revert (the previous update failed to mark itself booted)",
        Ok(State::DfuDetach) => "dfu-detach",
        Err(_) => "unreadable",
    }
}

/// Swapped in by an update and not yet marked booted.
pub fn just_updated(flash: &'static FlashMutex) -> bool {
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut state = BlockingFirmwareState::from_config(config, &mut aligned.0);
    matches!(state.get_state(), Ok(State::Swap))
}

/// Whether the loader that started this image keeps dfu and state where this image does.
fn loader_shares_the_layout() -> bool {
    use wrist_flash::vectors::{MAILBOX_MAGIC, MAILBOX_TAG};
    unsafe { crate::mmio::read32(MAILBOX_MAGIC) == MAILBOX_TAG }
}

const OTHER_LAYOUT: &str = "the loader is of another flash layout; install the .ota";

/// Returns the state it replaces.
pub fn mark_booted(flash: &'static FlashMutex) -> Result<&'static str, &'static str> {
    if !loader_shares_the_layout() {
        return Err(OTHER_LAYOUT);
    }
    let was = state_name(flash);
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut state = BlockingFirmwareState::from_config(config, &mut aligned.0);
    state.mark_booted().map(|()| was).map_err(|_| "state partition write failed")
}

/// The whole image arrives here before flash is touched, so receiving and flashing never overlap:
/// SRAM3, outside the linker's RAM and kept through Stop only for a transfer. An image longer
/// than this is refused, though the slot would hold it.
const STAGING: usize = 0x200D_0000;
const STAGING_SIZE: usize = 832 * 1024;
const _: () = assert!(STAGING + STAGING_SIZE <= crate::panel_dma::D_AT as usize);
static STAGING_BUSY: AtomicBool = AtomicBool::new(false);

fn staging() -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(STAGING as *const u8, STAGING_SIZE) }
}

/// The loader's region, from bank 1's base.
const LOADER_OFFSET: u32 = Target::Loader.base() - wrist_flash::plan::BANK1_BASE;
const LOADER_SIZE: usize = Target::Loader.size() as usize;

pub struct Session {
    tag: &'static str,
    target: Target,
    len: usize,
    crc: u32,
    received: usize,
    next_report: usize,
}

impl Session {
    #[must_use]
    pub fn complete(&self) -> bool {
        self.received >= self.len
    }

    /// The first image byte is in.
    #[cfg(feature = "ble")]
    #[must_use]
    pub fn started(&self) -> bool {
        self.received > 0
    }
}

/// Also when the link is rebuilt under a transfer and the session goes with it.
impl Drop for Session {
    fn drop(&mut self) {
        release();
    }
}

pub fn begin(
    tag: &'static str,
    target: Target,
    len: u32,
    crc: u32,
) -> Result<Session, &'static str> {
    if len == 0 || len > target.size() {
        return Err("length out of range for this target");
    }
    let len = len as usize;
    if len > STAGING_SIZE {
        return Err("longer than the staging buffer");
    }
    claim_staging()?;
    let uart = Uart::best_effort();
    uart.write_str(tag);
    uart.write_str(" send ");
    uart.write_u32(u32::try_from(len).unwrap_or(u32::MAX));
    uart.write_line(" bytes");
    Ok(Session {
        tag,
        target,
        len,
        crc,
        received: 0,
        next_report: 16 * 1024,
    })
}

/// True once every byte is in.
pub fn feed(s: &mut Session, data: &[u8]) -> bool {
    let staging = unsafe { core::slice::from_raw_parts_mut(STAGING as *mut u8, STAGING_SIZE) };
    let take = data.len().min(s.len - s.received);
    staging[s.received..s.received + take].copy_from_slice(&data[..take]);
    s.received += take;
    if s.received >= s.next_report {
        let uart = Uart::best_effort();
        uart.write_str(s.tag);
        uart.write_str(" received ");
        uart.write_u32(u32::try_from(s.received).unwrap_or(u32::MAX));
        uart.write_line("");
        s.next_report += 16 * 1024;
    }
    s.complete()
}

pub fn staging_command(args: &[u8], uart: Uart) {
    let staging = staging();
    let text = core::str::from_utf8(args).unwrap_or("");
    let mut words = text.split_whitespace().map(|w| w.parse::<usize>().ok());
    match (words.next().flatten(), words.next().flatten()) {
        (Some(len), None) => crate::ask_report(crate::Report::Staging(len.min(STAGING_SIZE)), uart),
        (Some(off), Some(n)) => {
            let off = off.min(STAGING_SIZE);
            let end = (off + n.min(64)).min(STAGING_SIZE);
            uart.write_str("[staging] ");
            for &b in &staging[off..end] {
                uart.write_hex8(b);
            }
            uart.write_line("");
        }
        _ => uart.write_line("[staging] usage: staging <len> | staging <offset> <count>"),
    }
}

/// A 4 KiB block's CRC a line.
pub async fn staging_crcs(uart: Uart, len: usize) {
    for (i, block) in staging()[..len.min(STAGING_SIZE)].chunks(4096).enumerate() {
        let crc = wrist_flash::plan::crc32(block);
        uart.write_str("[staging] block ");
        uart.write_u32(u32::try_from(i).unwrap_or(0));
        uart.write_str(" crc ");
        uart.write_hex32(crc);
        uart.write_line("");
        crate::console::make_room().await;
    }
}

/// Takes the session, so nothing can feed it afterwards.
#[allow(clippy::needless_pass_by_value)]
pub fn abort(s: Session) {
    let uart = Uart::best_effort();
    uart.write_str(s.tag);
    uart.write_line(" abandoned");
}

async fn crc32_yielding(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF;
    for piece in bytes.chunks(4096) {
        crc = wrist_flash::plan::crc32_continue(crc, piece);
        embassy_futures::yield_now().await;
    }
    !crc
}

async fn verify(s: &Session) -> Result<&'static [u8], &'static str> {
    let uart = Uart::best_effort();
    let staging = staging();
    if !s.complete() {
        return Err("transfer incomplete");
    }
    let found = crc32_yielding(&staging[..s.len]).await;
    if found != s.crc {
        uart.write_str(s.tag);
        uart.write_str(" crc mismatch in RAM: got ");
        uart.write_hex32(found);
        uart.write_str(" declared ");
        uart.write_hex32(s.crc);
        uart.write_line("");
        return Err("crc mismatch; nothing written");
    }
    if !s.target.accepts(&staging[..s.len]) {
        return Err(match s.target {
            Target::Loader => "not a loader image: vector table rejected; nothing written",
            Target::Application => {
                "not an application image: vector table rejected; nothing written"
            }
        });
    }
    uart.write_str(s.tag);
    uart.write_str(" received and verified in RAM, crc ");
    uart.write_hex32(found);
    uart.write_line("; console pauses while flash is written");
    Ok(&staging[..s.len])
}

/// The staging buffer, kept through Stop until [`release`].
fn claim_staging() -> Result<(), &'static str> {
    if STAGING_BUSY.swap(true, Ordering::Acquire) {
        return Err("a transfer is already in progress");
    }
    unsafe {
        modify32(PWR_CR2, PWR_CR2_SRAM3_1_TO_8, 0);
        modify32(PWR_CR4, PWR_CR4_SRAM3_9_TO_13, 0);
    }
    Ok(())
}

fn release() {
    if crate::park::on_smps() {
        unsafe {
            modify32(PWR_CR2, 0, PWR_CR2_SRAM3_1_TO_8);
            modify32(PWR_CR4, 0, PWR_CR4_SRAM3_9_TO_13);
        }
    }
    STAGING_BUSY.store(false, Ordering::Release);
}

pub fn app_update_allowed(flash: &'static FlashMutex) -> Result<(), &'static str> {
    if !loader_shares_the_layout() {
        return Err(OTHER_LAYOUT);
    }
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut updater = BlockingFirmwareUpdater::new(config, &mut aligned.0);
    match updater.get_state() {
        Ok(State::Boot) => Ok(()),
        Ok(_) => Err("this image is not marked booted yet; wait for [boot] marked, then retry"),
        Err(_) => Err("state partition unreadable"),
    }
}

pub async fn finish_app(flash: &'static FlashMutex, s: Session) -> Result<(), &'static str> {
    let uart = Uart::best_effort();
    let image = verify(&s).await?;
    crate::console::quiet(true);
    Timer::after_millis(200).await;
    let result = write_and_mark(flash, image, s.crc);
    crate::console::quiet(false);
    result?;
    uart.write_str("[update] ok ");
    uart.write_u32(u32::try_from(s.len).unwrap_or(u32::MAX));
    uart.write_str(" bytes, crc ");
    uart.write_hex32(s.crc);
    uart.write_line(", swap marked; reset to apply");
    Ok(())
}

pub async fn finish_loader(flash: &'static FlashMutex, s: Session) -> Result<(), &'static str> {
    let uart = Uart::best_effort();
    let image = verify(&s).await?;
    crate::console::quiet(true);
    Timer::after_millis(200).await;
    let result = write_loader(flash, image, s.crc);
    crate::console::quiet(false);
    result?;
    uart.write_str("[loader] ok ");
    uart.write_u32(u32::try_from(s.len).unwrap_or(u32::MAX));
    uart.write_str(" bytes, crc ");
    uart.write_hex32(s.crc);
    uart.write_line(", loader pages rewritten and read back; takes effect at the next reset");
    Ok(())
}

async fn stage_usb<'d>(s: &mut Session, rx: &mut Receiver<'d, Usb<'d>>) -> Result<(), &'static str> {
    let mut packet = [0u8; crate::console::BULK_PACKET as usize];
    while !s.complete() {
        let read = rx.read_packet(&mut packet);
        let n = match embassy_time::with_timeout(embassy_time::Duration::from_secs(5), read).await {
            Ok(Ok(n)) => n,
            Ok(Err(_)) => return Err("link dropped"),
            Err(_) => return Err("no data for 5 s; transfer abandoned"),
        };
        feed(s, &packet[..n]);
    }
    Ok(())
}

pub async fn receive<'d>(
    flash: &'static FlashMutex,
    len: u32,
    crc: u32,
    rx: &mut Receiver<'d, Usb<'d>>,
) -> Result<(), &'static str> {
    app_update_allowed(flash)?;
    let mut s = begin("[update]", Target::Application, len, crc)?;
    if let Err(why) = stage_usb(&mut s, rx).await {
        abort(s);
        return Err(why);
    }
    finish_app(flash, s).await
}

pub async fn receive_loader<'d>(
    flash: &'static FlashMutex,
    len: u32,
    crc: u32,
    rx: &mut Receiver<'d, Usb<'d>>,
) -> Result<(), &'static str> {
    let mut s = begin("[loader]", Target::Loader, len, crc)?;
    if let Err(why) = stage_usb(&mut s, rx).await {
        abort(s);
        return Err(why);
    }
    finish_loader(flash, s).await
}

fn write_loader(flash: &'static FlashMutex, image: &[u8], crc: u32) -> Result<(), &'static str> {
    const CHUNK: usize = 2048;
    let mut chunk = [0u8; CHUNK];
    let end = LOADER_OFFSET + u32::try_from(LOADER_SIZE).unwrap_or(0);
    flash.bank1.lock(|cell| {
        let mut region = cell.borrow_mut();
        watchdog::refresh();
        region
            .blocking_erase(LOADER_OFFSET, end)
            .map_err(|_| "loader erase failed")?;
        let mut offset = LOADER_OFFSET;
        for piece in image.chunks(CHUNK) {
            watchdog::refresh();
            let padded = piece.len().div_ceil(WRITE_SIZE) * WRITE_SIZE;
            chunk[..piece.len()].copy_from_slice(piece);
            chunk[piece.len()..padded].fill(0xFF);
            region
                .blocking_write(offset, &chunk[..padded])
                .map_err(|_| "loader write failed")?;
            offset += u32::try_from(piece.len()).unwrap_or(0);
        }
        let mut hasher: u32 = 0xFFFF_FFFF;
        let mut done = 0usize;
        while done < image.len() {
            watchdog::refresh();
            let n = (image.len() - done).min(CHUNK);
            region
                .blocking_read(
                    LOADER_OFFSET + u32::try_from(done).unwrap_or(0),
                    &mut chunk[..n],
                )
                .map_err(|_| "loader read-back failed")?;
            hasher = wrist_flash::plan::crc32_continue(hasher, &chunk[..n]);
            done += n;
        }
        if !hasher == crc {
            Ok(())
        } else {
            Err("loader read-back does not match what was sent")
        }
    })
}

fn write_and_mark(flash: &'static FlashMutex, image: &[u8], crc: u32) -> Result<(), &'static str> {
    const CHUNK: usize = 2048;
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut updater = BlockingFirmwareUpdater::new(config, &mut aligned.0);
    watchdog::refresh();
    updater.prepare_update().map_err(|_| "DFU erase failed")?;
    let mut offset = 0usize;
    let mut chunk = [0u8; CHUNK];
    for piece in image.chunks(CHUNK) {
        watchdog::refresh();
        let padded = piece.len().div_ceil(WRITE_SIZE) * WRITE_SIZE;
        chunk[..piece.len()].copy_from_slice(piece);
        chunk[piece.len()..padded].fill(0xFF);
        updater
            .write_firmware(offset, &chunk[..padded])
            .map_err(|_| "DFU write failed")?;
        offset += piece.len();
    }
    let mut hasher: u32 = 0xFFFF_FFFF;
    let mut done = 0usize;
    while done < image.len() {
        watchdog::refresh();
        let n = (image.len() - done).min(CHUNK);
        updater
            .read_dfu(u32::try_from(done).unwrap_or(u32::MAX), &mut chunk[..n])
            .map_err(|_| "DFU read-back failed")?;
        hasher = wrist_flash::plan::crc32_continue(hasher, &chunk[..n]);
        done += n;
    }
    if !hasher != crc {
        return Err("flash read-back does not match; nothing marked");
    }
    updater
        .mark_updated()
        .map_err(|_| "could not mark the swap")
}

pub static REVERT: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Puts back the image the last kept update replaced, as an update of its own.
#[embassy_executor::task]
pub async fn revert_task(flash: &'static FlashMutex) -> ! {
    loop {
        REVERT.wait().await;
        if let Err(why) = revert(flash).await {
            let uart = Uart::best_effort();
            uart.write_str("[update] revert: ");
            uart.write_line(why);
        }
    }
}

/// Set after this image's mark as booted, which would undo a revert marked before it.
pub static KEPT: AtomicBool = AtomicBool::new(false);

async fn revert(flash: &'static FlashMutex) -> Result<(), &'static str> {
    if !KEPT.load(Ordering::Acquire) {
        return Err("wait for [boot] marked booted, about 15 s after a start, then retry");
    }
    app_update_allowed(flash)?;
    claim_staging()?;
    let result = revert_staged(flash).await;
    release();
    result
}

async fn revert_staged(flash: &'static FlashMutex) -> Result<(), &'static str> {
    use wrist_flash::layout::{bank2, Bank2};
    use wrist_flash::plan::PAGE_SIZE;
    use wrist_flash::previous::{at_running_len, image_in, replaced, used_after, Refusal};
    let refuse = Refusal::as_str;
    let staging = unsafe { core::slice::from_raw_parts_mut(STAGING as *mut u8, STAGING_SIZE) };
    let dfu = bank2::DFU;
    let (first, pages) = (dfu.start(), dfu.len());
    // What of the slot past its first page the staging buffer holds.
    let held = (pages - 1).min(u16::try_from(STAGING_SIZE / PAGE_SIZE).unwrap_or(0));
    // Flash, read while nothing writes it: the write below comes from the copy in RAM.
    crate::flash::copy_page::<Bank2>(first, &mut staging[..PAGE_SIZE]).map_err(refuse)?;
    let active = unsafe { core::slice::from_raw_parts(Target::Application.base() as *const u8, PAGE_SIZE) };
    replaced(&staging[..PAGE_SIZE], active).map_err(refuse)?;
    let mut used = 0;
    for n in 1..=held {
        let at = usize::from(n - 1) * PAGE_SIZE;
        let piece = &mut staging[at..at + PAGE_SIZE];
        crate::flash::copy_page::<Bank2>(first + n, piece).map_err(refuse)?;
        used = used_after(used, at, piece);
        embassy_futures::yield_now().await;
    }
    for n in held + 1..pages {
        match crate::flash::bank2_page_blank(first + n).await {
            (true, false) => {}
            (_, true) => return Err(refuse(Refusal::Unreadable)),
            (false, false) => return Err("the image this one replaced is longer than the staging buffer"),
        }
    }
    let slot = &staging[..usize::from(held) * PAGE_SIZE];
    let image = image_in(slot, used).map_err(refuse)?;
    let same = at_running_len(slot, crate::version::image().len());
    if crate::version::crc() == Some(crc32_yielding(same).await) {
        return Err("the other slot holds this same image; nothing written");
    }
    let len = image.len();
    let crc = crc32_yielding(image).await;
    let uart = Uart::best_effort();
    uart.write_str("[update] reverting to the image this one replaced, ");
    uart.write_u32(u32::try_from(len).unwrap_or(u32::MAX));
    uart.write_str(" bytes, crc ");
    uart.write_hex32(crc);
    uart.write_line("; console pauses while flash is written");
    crate::console::quiet(true);
    Timer::after_millis(200).await;
    let result = write_and_mark(flash, image, crc);
    crate::console::quiet(false);
    result?;
    uart.write_str("[update] revert ok ");
    uart.write_u32(u32::try_from(len).unwrap_or(u32::MAX));
    uart.write_str(" bytes, crc ");
    uart.write_hex32(crc);
    uart.write_line(", swap marked; reset to apply");
    Ok(())
}

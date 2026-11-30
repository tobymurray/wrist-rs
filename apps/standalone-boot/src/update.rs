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
use wrist_flash::sram::{StopBits, SRAM3};
use wrist_flash::staging::{self, Staged, Staging};
use wrist_flash::update::{Line, Refused, Said};
use wrist_flash::vectors::Target;

use embassy_usb::class::cdc_acm::device::Receiver;

use crate::console::Usb;
use crate::mmio::{modify32, PWR_CR2, PWR_CR4};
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

/// Returns the state it replaces.
pub fn mark_booted(flash: &'static FlashMutex) -> Result<&'static str, &'static str> {
    if !loader_shares_the_layout() {
        return Err(Refused::OtherLayout.as_str());
    }
    let was = state_name(flash);
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut state = BlockingFirmwareState::from_config(config, &mut aligned.0);
    state.mark_booted().map(|()| was).map_err(|_| "state partition write failed")
}

extern "C" {
    /// `memory.x`'s STAGING.
    static mut __staging_tail: u8;
}

static STAGING_BUSY: AtomicBool = AtomicBool::new(false);
const _: () = assert!(SRAM3.end <= crate::panel_dma::D_AT);

/// The one way to the staging buffer, which is kept through Stop only while this lives.
struct Claim {
    staging: Staging<'static>,
}

impl Claim {
    fn take() -> Result<Self, Refused> {
        if STAGING_BUSY.swap(true, Ordering::Acquire) {
            return Err(if RECORDING.load(Ordering::Relaxed) { Refused::Recording } else { Refused::Busy });
        }
        let off = Self::stop_bits();
        let staging = unsafe {
            modify32(PWR_CR2, off.cr2, 0);
            modify32(PWR_CR4, off.cr4, 0);
            Staging::new(
                core::slice::from_raw_parts_mut(SRAM3.start as *mut u8, staging::HEAD),
                core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(__staging_tail), staging::TAIL),
            )
        };
        Ok(Self { staging })
    }

    fn stop_bits() -> StopBits {
        StopBits::sram1_from(core::ptr::addr_of!(__staging_tail) as u32).and(StopBits::SRAM3)
    }
}

/// Also when the link is rebuilt under a transfer and the session goes with it.
impl Drop for Claim {
    fn drop(&mut self) {
        release();
    }
}

fn release() {
    if crate::park::on_smps() {
        let off = Claim::stop_bits();
        unsafe {
            modify32(PWR_CR2, 0, off.cr2);
            modify32(PWR_CR4, 0, off.cr4);
        }
    }
    STAGING_BUSY.store(false, Ordering::Release);
}

/// The staging buffer holds an IMU recording rather than a transfer.
static RECORDING: AtomicBool = AtomicBool::new(false);
/// 28 minutes of samples and marks.
const RECORDING_SIZE: usize = 512 * 1024;
const _: () = assert!(RECORDING_SIZE <= staging::HEAD);

/// The start of the staging buffer for an IMU recording, kept through Stop until [`release_recording`].
pub fn claim_for_recording() -> Option<&'static mut [u8]> {
    let claim = Claim::take().ok()?;
    RECORDING.store(true, Ordering::Relaxed);
    // Held until `release_recording`.
    core::mem::forget(claim);
    Some(unsafe { core::slice::from_raw_parts_mut(SRAM3.start as *mut u8, RECORDING_SIZE) })
}

/// Takes the buffer [`claim_for_recording`] gave, so nothing can write it afterwards.
#[allow(clippy::needless_pass_by_value)]
pub fn release_recording(_buf: &'static mut [u8]) {
    RECORDING.store(false, Ordering::Relaxed);
    release();
}

/// The loader's region, from bank 1's base.
const LOADER_OFFSET: u32 = Target::Loader.base() - wrist_flash::plan::BANK1_BASE;
const LOADER_SIZE: usize = Target::Loader.size() as usize;

pub struct Session {
    claim: Claim,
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
    #[must_use]
    pub fn started(&self) -> bool {
        self.received > 0
    }
}

fn say(target: Target, said: Said) {
    Uart::best_effort().say(Line { target, said });
}

pub fn say_error(target: Target, why: &str) {
    say(target, Said::Error(why));
}

pub fn begin(target: Target, len: u32, crc: u32) -> Result<Session, Refused> {
    if len == 0 || len > target.size() {
        return Err(Refused::Length);
    }
    let claim = Claim::take()?;
    say(target, Said::Send(len));
    Ok(Session {
        claim,
        target,
        len: len as usize,
        crc,
        received: 0,
        next_report: 16 * 1024,
    })
}

/// True once every byte is in.
pub fn feed(s: &mut Session, data: &[u8]) -> bool {
    let take = data.len().min(s.len - s.received);
    s.claim.staging.put(s.received, &data[..take]);
    s.received += take;
    if s.received >= s.next_report {
        say(s.target, Said::Received(u32::try_from(s.received).unwrap_or(u32::MAX)));
        s.next_report += 16 * 1024;
    }
    s.complete()
}

pub fn staging_command(args: &[u8], uart: Uart) {
    let text = core::str::from_utf8(args).unwrap_or("");
    let mut words = text.split_whitespace().map(|w| w.parse::<usize>().ok());
    match (words.next().flatten(), words.next().flatten()) {
        (Some(len), None) => crate::ask_report(crate::Report::Staging(len.min(staging::SIZE)), uart),
        (Some(off), Some(n)) => {
            uart.write_str("[staging] ");
            let claim = match Claim::take() {
                Ok(claim) => claim,
                Err(why) => return uart.write_line(why.as_str()),
            };
            for b in claim.staging.staged().bytes(off, n.min(64)) {
                uart.write_hex8(b);
            }
            uart.write_line("");
        }
        _ => uart.write_line("[staging] usage: staging <len> | staging <offset> <count>"),
    }
}

/// A 4 KiB block's CRC a line.
pub async fn staging_crcs(uart: Uart, len: usize) {
    let claim = match Claim::take() {
        Ok(claim) => claim,
        Err(why) => {
            uart.write_str("[staging] ");
            return uart.write_line(why.as_str());
        }
    };
    let Some(staged) = claim.staging.staged().first(len) else { return };
    for (i, block) in staged.pieces(4096).enumerate() {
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
    say(s.target, Said::Abandoned);
}

async fn crc32_yielding(bytes: Staged<'_>) -> u32 {
    let mut crc = 0xFFFF_FFFF;
    for piece in bytes.pieces(4096) {
        crc = wrist_flash::plan::crc32_continue(crc, piece);
        embassy_futures::yield_now().await;
    }
    !crc
}

async fn verify(s: &Session) -> Result<Staged<'_>, &'static str> {
    let Some(image) = s.claim.staging.staged().first(s.len).filter(|_| s.complete()) else {
        return Err("transfer incomplete");
    };
    let found = crc32_yielding(image).await;
    if found != s.crc {
        say(s.target, Said::Mismatch { got: found, declared: s.crc });
        return Err("crc mismatch; nothing written");
    }
    if !s.target.accepts(image.head()) {
        return Err(match s.target {
            Target::Loader => "not a loader image: vector table rejected; nothing written",
            Target::Application => {
                "not an application image: vector table rejected; nothing written"
            }
        });
    }
    say(s.target, Said::Verified(found));
    Ok(image)
}

pub fn app_update_allowed(flash: &'static FlashMutex) -> Result<(), Refused> {
    if !loader_shares_the_layout() {
        return Err(Refused::OtherLayout);
    }
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut updater = BlockingFirmwareUpdater::new(config, &mut aligned.0);
    match updater.get_state() {
        Ok(State::Boot) => Ok(()),
        Ok(_) => Err(Refused::NotBooted),
        Err(_) => Err(Refused::StateUnreadable),
    }
}

pub async fn finish_app(flash: &'static FlashMutex, s: Session) -> Result<(), &'static str> {
    let image = verify(&s).await?;
    crate::console::quiet(true);
    Timer::after_millis(200).await;
    let result = write_and_mark(flash, image, s.crc);
    crate::console::quiet(false);
    result?;
    say(s.target, Said::Ok { len: u32::try_from(s.len).unwrap_or(u32::MAX), crc: s.crc });
    Ok(())
}

pub async fn finish_loader(flash: &'static FlashMutex, s: Session) -> Result<(), &'static str> {
    let image = verify(&s).await?;
    crate::console::quiet(true);
    Timer::after_millis(200).await;
    let result = write_loader(flash, image, s.crc);
    crate::console::quiet(false);
    result?;
    say(s.target, Said::Ok { len: u32::try_from(s.len).unwrap_or(u32::MAX), crc: s.crc });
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
    let mut s = begin(Target::Application, len, crc)?;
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
    let mut s = begin(Target::Loader, len, crc)?;
    if let Err(why) = stage_usb(&mut s, rx).await {
        abort(s);
        return Err(why);
    }
    finish_loader(flash, s).await
}

fn write_loader(flash: &'static FlashMutex, image: Staged, crc: u32) -> Result<(), &'static str> {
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
        for piece in image.pieces(CHUNK) {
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

fn write_and_mark(flash: &'static FlashMutex, image: Staged, crc: u32) -> Result<(), &'static str> {
    const CHUNK: usize = 2048;
    let mut aligned = AlignedBuffer([0; WRITE_SIZE]);
    let config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash.dfu, &flash.bank1);
    let mut updater = BlockingFirmwareUpdater::new(config, &mut aligned.0);
    watchdog::refresh();
    updater.prepare_update().map_err(|_| "DFU erase failed")?;
    let mut offset = 0usize;
    let mut chunk = [0u8; CHUNK];
    for piece in image.pieces(CHUNK) {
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
    revert_staged(flash, Claim::take()?).await
}

async fn revert_staged(flash: &'static FlashMutex, mut claim: Claim) -> Result<(), &'static str> {
    use wrist_flash::layout::{bank2, Bank2};
    use wrist_flash::plan::PAGE_SIZE;
    use wrist_flash::previous::{image_in, replaced, used_after, Refusal};
    let refuse = Refusal::as_str;
    let staging = &mut claim.staging;
    let dfu = bank2::DFU;
    let (first, pages) = (dfu.start(), dfu.len());
    // An image can fill the slot past its first page.
    const { assert!(staging::SIZE == bank2::DFU.size() as usize - PAGE_SIZE) };
    // Flash, read while nothing writes it: the write below comes from the copy in RAM.
    crate::flash::copy_page::<Bank2>(first, staging.page(0)).map_err(refuse)?;
    let active = unsafe { core::slice::from_raw_parts(Target::Application.base() as *const u8, PAGE_SIZE) };
    replaced(staging.page(0), active).map_err(refuse)?;
    let mut used = 0;
    for n in 1..pages {
        let nth = usize::from(n - 1);
        let piece = staging.page(nth);
        crate::flash::copy_page::<Bank2>(first + n, piece).map_err(refuse)?;
        used = used_after(used, nth * PAGE_SIZE, piece);
        embassy_futures::yield_now().await;
    }
    let slot = claim.staging.staged();
    let image = image_in(slot, used).map_err(refuse)?;
    // The same build's bytes if it is one, whatever follows them.
    if let Some(same) = slot.first(crate::version::image().len()) {
        if crate::version::crc() == Some(crc32_yielding(same).await) {
            return Err("the other slot holds this same image; nothing written");
        }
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

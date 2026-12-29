//! The watch as a read-only USB drive: the archive's files, or `USR` as it stands, to back up.

use core::fmt::Write as _;
use core::future::{pending, ready, Future};

use embassy_futures::select::{select, Either};
use embassy_stm32::uid;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use embassy_usb::class::msc::device::{AsyncBlockDevice, Config, MscClass};
use static_cell::ConstStaticCell;
use wrist_archive::{File, Volume};
use wrist_disk::area::USR;
use wrist_disk::{Sector, SECTOR};
pub use wrist_logic::drive::Shown;
use wrist_logic::drive::{Failures, Link, Shows};

use crate::archive::{self, CAPTURES, WORKOUTS};
use crate::console::{host_active, Usb};
use crate::disk;
use crate::power::on_battery;
use crate::uart::Uart;

static SHOWS: Shows = Shows::nothing();
/// What was asked for and the link has not taken up.
static ASKED: Signal<CriticalSectionRawMutex, Shown> = Signal::new();

pub fn shown() -> Shown {
    SHOWS.get()
}

/// What was asked for and the link has not taken up, or else what is shown.
pub fn wanted() -> Shown {
    ASKED.try_take().inspect(|&what| ASKED.signal(what)).unwrap_or_else(shown)
}

/// For whoever builds the link.
pub fn link() -> Link<'static> {
    Link::new(&SHOWS)
}

pub fn asked() -> Option<Shown> {
    ASKED.try_take()
}

/// The files the drive has at most: every capture, and the newest workouts in the rest.
const FILES: usize = 1024 + archive::CAPTURE_SLOTS as usize;
/// Read by halves, one filled from the card while the other goes to the host.
type Buffer = [Sector; 64];

static TABLE: ConstStaticCell<[File; FILES]> = ConstStaticCell::new([File::EMPTY; FILES]);
static BUFFER: ConstStaticCell<Buffer> = ConstStaticCell::new([Sector::ZERO; 64]);

/// What the drive works in, for the life of the image.
pub struct Memory {
    table: &'static mut [File; FILES],
    buffer: &'static mut Buffer,
}

impl Memory {
    pub fn take() -> Self {
        Self { table: TABLE.take(), buffer: BUFFER.take() }
    }
}

pub fn config() -> Config {
    Config::new().vendor_id("wrist-rs").product_id("UNA Watch").serial_number(uid::uid_hex())
}

enum Medium<'a> {
    /// What it lists stays as the host may remember it.
    Files(Volume<'a>),
    Usr,
}

impl Medium<'_> {
    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), archive::Error> {
        match self {
            Self::Files(volume) => volume.read(&WORKOUTS, &CAPTURES, at, out).await,
            Self::Usr => Ok(disk::read(USR, at, out).await?),
        }
    }
}

struct Drive<'a> {
    medium: Medium<'a>,
    failures: Failures,
}

impl AsyncBlockDevice for Drive<'_> {
    type Error = ();

    fn block_size(&self) -> u32 {
        const { assert!(SECTOR == 512) };
        512
    }

    fn block_count(&self) -> u32 {
        match &self.medium {
            Medium::Files(volume) => volume.sectors(),
            Medium::Usr => USR.sectors,
        }
    }

    async fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        let sectors = Sector::of_bytes(buf).ok_or(())?;
        let Err(e) = self.medium.read(lba, sectors).await else { return Ok(()) };
        if let Some(unsaid) = self.failures.failed(Instant::now().as_millis()) {
            let mut out = Uart::best_effort().lines();
            let _ = write!(out, "[drive] sector {lba} not read: {e:?}");
            if unsaid > 0 {
                let _ = write!(out, "; {unsaid} more failed since the last said");
            }
            out.write_line("");
        }
        Err(())
    }

    fn write_blocks(&mut self, _: u32, _: &[u8]) -> impl Future<Output = Result<(), ()>> {
        ready(Err(()))
    }

    fn flush(&mut self) -> impl Future<Output = Result<(), ()>> {
        ready(Ok(()))
    }

    fn is_write_protected(&self) -> bool {
        true
    }
}

const LEFT_ALONE_S: u32 = 60;

/// Resolves once no host has used the link for [`LEFT_ALONE_S`]: a locked computer may refuse the
/// console too while the drive is beside it.
async fn left_alone() {
    let mut idle_s = 0;
    while idle_s < LEFT_ALONE_S {
        Timer::after_secs(1).await;
        idle_s = if host_active() { 0 } else { idle_s + 1 };
    }
}

/// Runs `link` with the drive `what`, until it is to be built again; what with.
pub async fn run<'d>(
    link: &mut Link<'_>,
    what: Shown,
    class: Option<&mut MscClass<'d, Usb<'d>>>,
    memory: &mut Memory,
) -> Shown {
    let next = link.run(ASKED.wait(), serve(what, class, memory)).await;
    // An eject's status is only queued by now, and goes to no host once the link ends.
    Timer::after_millis(100).await;
    next
}

/// Serves `what` until the host ejects it or leaves it, or for ever if that is nothing. What it holds
/// goes as this is dropped, which is how most drives end.
async fn serve<'d>(what: Shown, class: Option<&mut MscClass<'d, Usb<'d>>>, memory: &mut Memory) {
    let uart = Uart::best_effort();
    let Some(class) = class else { return pending().await };
    let medium = match what {
        Shown::Nothing => return pending().await,
        Shown::Usr => Medium::Usr,
        Shown::Archive => match Volume::open(&WORKOUTS, &CAPTURES, memory.table).await {
            Ok(volume) => Medium::Files(volume),
            Err(e) => return archive::write_error(uart, e),
        },
    };
    let mut drive = Drive { medium, failures: Failures::default() };
    match select(class.run(&mut drive, Sector::bytes_of(memory.buffer)), left_alone()).await {
        Either::First(_) => uart.write_line("[drive] ejected"),
        Either::Second(()) => uart.write_line("[drive] off: no computer took it"),
    }
}

fn already(what: Shown) -> bool {
    what == wanted()
}

pub async fn command(args: &[u8], uart: Uart) {
    let what = match args.trim_ascii() {
        b"on" if already(Shown::Archive) => return uart.write_line("[drive] already"),
        b"" => {
            return uart.write_line(match shown() {
                Shown::Nothing => "[drive] off",
                Shown::Archive => "[drive] the archive's files",
                Shown::Usr => "[drive] USR as it stands",
            })
        }
        b"on" => {
            if let Err(e) = WORKOUTS.hold().await.map(drop) {
                return archive::write_error(uart, e);
            }
            Shown::Archive
        }
        b"usr" => Shown::Usr,
        b"off" => Shown::Nothing,
        _ => return write_usage(uart),
    };
    if already(what) {
        return uart.write_line("[drive] already");
    }
    uart.write_line(if on_battery() {
        "[drive] no cable: this is for the next one"
    } else {
        "[drive] the USB link starts again with it changed"
    });
    uart.pace().await;
    ASKED.signal(what);
}

pub fn write_usage(uart: Uart) {
    uart.write_line("[drive] usage: drive [on|usr|off]");
}

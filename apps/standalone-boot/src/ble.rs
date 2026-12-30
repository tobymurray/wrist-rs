//! The BlueNRG-2 on the link1 module (Sensor 1), driven by ST's ACI: the console and
//! application updates over the air, for a bonded central only.
//!
//! The radio is off until `ble on`, the chip asleep out of reset (`rest`), and `ble off` turns it
//! off again; the choice is kept in flash (`settings`) and noted for an image that cannot read
//! that (`rtc::note_radio`), so one that arrived over the air comes back with its radio on.
//! When on, the task resets the chip, gives it an address,
//! brings up ST's GATT and GAP, and advertises as `UNA`.
//!
//! Security. Pairing is LE Secure Connections with numeric comparison, MITM required: the
//! central shows a number, `ble` on the USB console shows the same one, and `ble yes`
//! answers it (`ble no`, or no answer, rejects). With MITM required no unauthenticated key
//! exists, so an encrypted link is a bonded central's. The console's RX characteristic asks
//! the stack for an authenticated, encrypted link, and the watch checks too: nothing written
//! over a link that is not encrypted is acted on, and the console's output is mirrored only to
//! an encrypted link. The loader is never accepted over the air.
//!
//! Bonds stay within [`bonds::MOST`]: a pairing past it is refused, a bond the chip drops anyway
//! is named, and a central on a resolvable private address is matched to its bond.
//!
//! The loop has no tick: it waits for the chip's IRQ, a request, a signal, a power change or its
//! earliest deadline (`wrist_bluenrg2::wake::ble::due`).
//!
//! Pins: SPI1 `SCK` PG2, `MISO` PG3, `MOSI` PB5; `CS` PA15 as a GPIO; `BLE_RST_L` PA8
//! (active low); `BLE_BOOT_SPI_IRQ` PA9, the chip's `DIO7`, which is both the transport's
//! "data ready / slave ready" line and the bootloader-entry pin if high at reset, so it is an
//! input with a pull-down and never driven. SPI1 and CS exist only while the radio is on, or is
//! being turned off; IRQ is watched beside them and while the chip sleeps.
//!
//! The SPI handshake is `wrist_bluenrg2::transport`.
//!
//! Restarts. A boot the driver's start did not ask for is the chip restarting by itself
//! (`wrist_bluenrg2::wake::ble::restart`): the link and everything on it is dropped, no command
//! goes to it, and it is reset through its pin and brought up again, until the core's budget for
//! resets is spent.
//!
//! Address. A static random address from the MCU's unique id
//! (`wrist_bluenrg2::bonds::static_random_address`), so bonds survive updates.
//!
//! Decisions. The Bluetooth core (`wrist_bluenrg2::shadow`) makes the policy decisions and this
//! driver carries them out; a policy command sent otherwise is a `[ble] shadow:` line, counted on
//! the `ble` line.

pub(crate) mod files;
pub(crate) mod picker;
#[cfg(feature = "ble-probe")]
mod probe;
pub(crate) mod trace;
mod scan;
mod selftest;
pub(crate) mod pm5;

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU8, Ordering};

use embassy_futures::select::{select, select4, Either, Either4};
use embassy_stm32::exti::{self, ExtiInput};
use embassy_stm32::gpio::{Level, Output, Pull, Speed};
use embassy_stm32::mode::Async;
use embassy_stm32::spi::{self, Spi};
use embassy_stm32::time::Hertz;
use embassy_stm32::{bind_interrupts, dma, peripherals, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::channel::{Channel, TrySendError};
use embassy_sync::pipe::Pipe;
use embassy_sync::signal::Signal;
use embassy_time::{Delay, Duration, Instant, Timer};
use static_cell::StaticCell;
use bluenrg2::opcode::{
    ACI_GAP_CLEAR_SECURITY_DB, ACI_GAP_GET_BONDED_DEVICES, ACI_GAP_REMOVE_BONDED_DEVICE, ACI_HAL_GET_FW_BUILD_NUMBER, HCI_LE_RAND,
    HCI_READ_LOCAL_VERSION,
};
use bluenrg2::{
    event_code, io_capability, le_subevent, AddrKind, BdAddr, BootReason, Event, BleStatus,
    PairingReason, VendorEvent, ATT_HEADER_LEN,
};
use core::fmt::Write as _;
use wrist_bluenrg2::console::{self, unanswered, StrapAddress};
use wrist_bluenrg2::wake::ble::sync::Sessions;
use wrist_sync_proto::link::Serves;
use wrist_sync_proto::ErrorCode;
use wrist_logic::debrief::Strap;
use gatt_values::battery::Level as BatteryLevel;
use wrist_ble::policy::chip::{Action, ResetBudget};
use wrist_ble::policy::engine::Omitted;
use wrist_ble::{
    Admits, AdvInterval, BondOp, CharDecl, ConnHandle, DisconnectReason, Failure, FailureKind, LeConnRole, Lost, Micros, Op, PairingEvent, PairingStep, Payload, RadioEvent, ServerTable,
    ScanDuty, ServiceDecl, SixDigits, WriteAnswer, WriteAsk, ATT_MAX_MTU,
};
use wrist_ble::policy::goals::{self, Goals, PhoneGoal};
use wrist_ble::policy::invariants::Watched;
use wrist_ble::policy::phone::{Ask, PhoneLink, Security, Slot, MAX_PHONES};
use wrist_ble::policy::peripheral::fresh_for;
use wrist_ble::policy::profile::{Kind, HEART_RATE};
use wrist_ble::policy::status::{next_change, Admission, PeerLog, PeerState, PhoneStatus, Status as CoreStatus, StatusLog};
use wrist_display::glass::peers::{phone_link, Row, Sensor};
use wrist_ble::policy::tally::Tally;
use wrist_ble::policy::Holder;
use wrist_bluenrg2::shadow::verdict::Disagreement;
use wrist_bluenrg2::shadow::{record, Mode, Observer, Recovery, Shadow, Unread, LOST};
use wrist_bluenrg2::bonds::{self, Identity, Listing};
use wrist_bluenrg2::{client, commands, gatt};
use wrist_bluenrg2::driver::{self, Driver, Got, Reply, Unanswered};
use wrist_bluenrg2::snapshot::{Snap, Snapping};
use wrist_bluenrg2::start::{Setup, Start, Starting, Step};
use wrist_bluenrg2::transport::{self, Counts};
use wrist_flash::update::Transfer;
use wrist_flash::vectors::Target;
use wrist_logic::maybe::Maybe;
use wrist_logic::cadence::Cadence;
use wrist_logic::pages::KeyNotice;
use wrist_bluenrg2::wake::ble::restart::{self, Boot};
use wrist_bluenrg2::wake::ble::{server, Lines, Outbox, Power, Radio, Sink, Write, Writes};

use crate::uart::Uart;
use crate::update::FlashMutex;

bind_interrupts!(struct Irqs {
    EXTI9 => exti::InterruptHandler<peripherals::EXTI9>;
    GPDMA1_CHANNEL2 => dma::InterruptHandler<peripherals::GPDMA1_CH2>;
    GPDMA1_CHANNEL3 => dma::InterruptHandler<peripherals::GPDMA1_CH3>;
});

pub struct Pins {
    pub spi: Peri<'static, peripherals::SPI1>,
    pub sck: Peri<'static, peripherals::PG2>,
    pub miso: Peri<'static, peripherals::PG3>,
    pub mosi: Peri<'static, peripherals::PB5>,
    pub cs: Peri<'static, peripherals::PA15>,
    pub irq: Peri<'static, peripherals::PA9>,
    pub irq_exti: Peri<'static, peripherals::EXTI9>,
    pub rst: Peri<'static, peripherals::PA8>,
    pub tx_dma: Peri<'static, peripherals::GPDMA1_CH2>,
    pub rx_dma: Peri<'static, peripherals::GPDMA1_CH3>,
}

/// The goals' peripheral slot the heart-rate strap is wanted in.
const STRAP_SLOT: usize = wrist_logic::pages::Target::HeartRate.slot();

/// A transfer with no bytes for this long is abandoned, as over USB.
const TRANSFER_IDLE: Duration = Duration::from_secs(5);

const DEVICE_NAME: commands::Name = commands::Name::new(b"UNA").unwrap();
// The GATT device name holds only what `ACI_GAP_INIT` gave it room for.
const _: () = assert!(DEVICE_NAME.as_bytes().len() <= GAP_NAME_LEN as usize);
/// `ACI_GAP_INIT`'s `device_name_char_len`.
const GAP_NAME_LEN: u8 = 7;
/// `ACI_HAL_SET_TX_POWER_LEVEL`'s `En_High_Power` and `PA_Level`.
const TX_POWER: [u8; 2] = [0x01, 0x04];
/// `HCI_SET_EVENT_MASK` (Core Vol 4 Part E 7.3.1).
const EVENT_MASK: [u8; 8] = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xBF, 0x3D];
static DEVICE_INFORMATION: [CharDecl; 3] = server::device_information(crate::version::BUILD_ID.as_bytes());
static SERVICES: [ServiceDecl; 5] = server::services(&DEVICE_INFORMATION);
static SERVER: ServerTable = ServerTable { services: &SERVICES };
/// Until an exchange raises it.
const DEFAULT_MTU: usize = bluenrg2::ATT_DEFAULT_MTU;
/// The value a default-MTU write or notification carries.
const DEFAULT_VALUE_LEN: usize = DEFAULT_MTU - ATT_HEADER_LEN;

/// The value one notification carries over a link of `mtu`, the default if unknown.
fn notify_room(mtu: Option<usize>) -> usize {
    mtu.unwrap_or(DEFAULT_MTU).saturating_sub(ATT_HEADER_LEN).clamp(DEFAULT_VALUE_LEN, server::CONSOLE_NOTIFY_LEN)
}
/// The most bytes of an unread vendor event's parameters the console shows.
const UNREAD_SHOWN: usize = 32;
/// Console notifications at most this often.
const CONSOLE_PACE: Duration = Duration::from_millis(10);
/// The shortest connection interval (Core 6.B 4.5.1); a write repeated sooner may be one the chip
/// reported twice.
const DOUBLED_WITHIN: Duration = Duration::from_micros(7500);
/// The longest a chunk refused for want of TX buffers waits for the chip to say it has some.
const POOL_WAIT: Duration = Duration::from_secs(1);

/// Sync frames notified in one pass of the loop, so that a long answer leaves room for the rest.
const SYNC_FRAMES_PER_PASS: usize = 16;
/// The core's operations carried out in one pass of the loop, at most.
const ISSUED_PER_PASS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    On,
    Off,
    Version,
    /// `ble yes|no`, or a press: the answer to the comparison of these digits.
    Answer(SixDigits, bool),
    Bonds,
    /// `ble pairing open|close`, or a long press: pairing opened to centrals with no bond, or closed.
    Pairing(bool),
    /// `ble status`: the core's status line, now.
    Status,
    /// `ble selftest`: the conformance cases that need no peer, against the driver.
    Selftest,
    Forget,
    /// `ble forget <address>`: one bond, by its address and type.
    ForgetOne(bluenrg2::Address),
    Disconnect,
    /// Ask for this interval range (1.25 ms units) on the current connection.
    IntervalNow(u16, u16),
    /// `ble scan`: seconds, and a duty in place of the power source's.
    Scan(u8, Option<ScanDuty>),
    /// The picker opened: its scan.
    PickerScan,
    /// The picker left: its scan stopped.
    PickerClosed,
    /// `ble probe refuse <hex>`: the core's next command answered with this status, unsent.
    #[cfg(feature = "ble-probe")]
    ProbeRefuse(u8),
    /// `ble probe refuse scan <hex>`: the next scan's start answered with this status, unsent.
    #[cfg(feature = "ble-probe")]
    ProbeRefuseScan(u8),
    /// `ble probe lose link`: the next connection withheld from the core, a lost read reported.
    #[cfg(feature = "ble-probe")]
    ProbeLoseLink,
    /// `ble probe alarm`: discoverability toggled until the core has asked too much (I2).
    #[cfg(feature = "ble-probe")]
    ProbeAlarm,
    #[cfg(feature = "ble-probe")]
    Probe,
    /// `ble probe matrix [from <n>]`: advertising beside the link at each interval, both orders.
    #[cfg(feature = "ble-probe")]
    ProbeMatrix(u8),
    /// `ble probe ll [control]`: one boot in link-layer-only mode, advertising for a host to
    /// connect; with `control`, the same boot with the chip's host kept.
    #[cfg(feature = "ble-probe")]
    ProbeLinkLayer(bool),
    /// `ble probe gatt services|records|values`: fill the GATT table until the chip refuses.
    #[cfg(feature = "ble-probe")]
    ProbeGatt(probe::Gatt),
    /// `ble restart [updater]`: the chip restarted under the driver, through its pin or its
    /// updater's command.
    #[cfg(feature = "ble-probe")]
    Restart(bool),
    /// `ble probe adv`: `ACI_GAP_SET_DISCOVERABLE` sent while already advertising.
    #[cfg(feature = "ble-probe")]
    ProbeAdvertising,
    /// `ble probe stop`: `ACI_GAP_SET_NON_DISCOVERABLE` twice, nothing between.
    #[cfg(feature = "ble-probe")]
    ProbeStop,
    /// `ble probe drop <hex>`: `ACI_GAP_TERMINATE` with this reason.
    #[cfg(feature = "ble-probe")]
    ProbeDrop(u8),
    /// `ble probe snapshot`: the driver's snapshot of the chip.
    #[cfg(feature = "ble-probe")]
    ProbeSnapshot,
    /// `ble probe security`: `ACI_GAP_SLAVE_SECURITY_REQ` again on an unencrypted link.
    #[cfg(feature = "ble-probe")]
    ProbeSecurity,
    /// `hr <address>|off|retry`, or `hr` alone.
    Hr(Hr),
    Pm5(Hr),
}

/// What `hr` asks of the heart-rate strap.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hr {
    /// The strap at this address, in place of any other, and its name; empty if not known.
    Want(bluenrg2::Address, wrist_logic::picker::Name),
    Off,
    /// A strap stopped, looked for again.
    Retry,
    /// Its status and reading.
    Show,
}

static REQUESTS: Channel<CriticalSectionRawMutex, Request, 4> = Channel::new();
/// A line from the central's RX and its length.
type Line = ([u8; 192], usize);
/// Raised by other tasks that leave the loop work it cannot see coming; the loop clears it before
/// it reads that state.
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The charge Battery Level is to hold, if known.
static BATTERY: Mutex<CriticalSectionRawMutex, Cell<Option<BatteryLevel>>> = Mutex::new(Cell::new(None));
/// Console output for the central, filled while [`MIRROR`] is set.
static OUT: Pipe<CriticalSectionRawMutex, 4096> = Pipe::new();
/// Raised as room opens in [`OUT`] or the mirror stops, for [`room`].
static ROOM: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The longest [`room`] waits before lines go regardless, until room next opens.
const ROOM_WAIT: Duration = Duration::from_secs(3);
/// [`room`] waited [`ROOM_WAIT`] in vain, and room has not opened since.
static STALLED: AtomicBool = AtomicBool::new(false);
/// Console output on its way into [`OUT`], a whole line at a time.
static LINES: Mutex<CriticalSectionRawMutex, RefCell<Lines<256>>> = Mutex::new(RefCell::new(Lines::new()));
/// Lines the mirror dropped because [`OUT`] was full.
static LINES_DROPPED: AtomicU32 = AtomicU32::new(0);
/// A central is subscribed to TX over an encrypted link.
static MIRROR: AtomicBool = AtomicBool::new(false);

const STATE_OFF: u8 = Radio::Off as u8;
const STATE_STARTING: u8 = Radio::Starting as u8;
const STATE_IDLE: u8 = Radio::Idle as u8;
const STATE_ADVERTISING: u8 = Radio::Advertising as u8;
const STATE_CONNECTED: u8 = Radio::Connected as u8;
const STATE_FAILED: u8 = Radio::Failed as u8;
static STATE: AtomicU8 = AtomicU8::new(STATE_OFF);
/// The radio is off with the chip out of reset.
static ASLEEP: AtomicBool = AtomicBool::new(false);
/// The core's record has advertising that takes bonded centrals alone, all of them or one.
static FILTERS: AtomicBool = AtomicBool::new(false);
/// An encrypted link was up at some point this boot: a way to send the next image.
static PROVEN: AtomicBool = AtomicBool::new(false);
static TRANSPORT: Counts = Counts::new();
/// Console writes that arrived with a nonzero offset (fragments).
static FRAGMENTS: AtomicU32 = AtomicU32::new(0);
/// Writes dropped because the link was not encrypted.
static UNSECURED: AtomicU32 = AtomicU32::new(0);
/// The phone link's connection interval (1.25 ms units), 0 if unknown, and its latency.
static INTERVAL: AtomicU16 = AtomicU16::new(0);
static LATENCY: AtomicU16 = AtomicU16::new(0);
/// Console writes identical to the one before (a write delivered twice).
static REPEATS: AtomicU32 = AtomicU32::new(0);
/// Events that carried an error status, and the last update failure's status: a connection's
/// failures beside those cancelled (`0x02`) or not established (`0x3E`), and the phone link's
/// update failures.
static CONNECT_FAILURES: AtomicU32 = AtomicU32::new(0);
static CONNECTS_CANCELLED: AtomicU32 = AtomicU32::new(0);
static CONNECTS_NOT_ESTABLISHED: AtomicU32 = AtomicU32::new(0);
static UPDATE_FAILURES: AtomicU32 = AtomicU32::new(0);
static LAST_UPDATE_FAILURE: AtomicU8 = AtomicU8::new(0);
/// The central's L2CAP answers refusing the watch's parameter request.
static UPDATES_REFUSED: AtomicU32 = AtomicU32::new(0);
static DISCONNECT_FAILURES: AtomicU32 = AtomicU32::new(0);
/// Packets the image does not act on: other events, unhandled vendor events, malformed packets.
static UNKNOWN: AtomicU32 = AtomicU32::new(0);
static BONDED: AtomicU8 = AtomicU8::new(0);
static BONDED_READ: AtomicBool = AtomicBool::new(false);
static KEY: Mutex<CriticalSectionRawMutex, Cell<KeyNotice>> = Mutex::new(Cell::new(KeyNotice::None));
/// The address written into the chip, little-endian as the chip holds it.
static ADDRESS: [AtomicU8; 6] = [const { AtomicU8::new(0) }; 6];
/// `ble profile`: 0 follows the power source, 1 always the cable's, 2 always the battery's.
static PROFILE: AtomicU8 = AtomicU8::new(0);
/// Where the shadow and this driver acted differently, this boot ([`Said`]).
static SHADOW: AtomicU32 = AtomicU32::new(0);
/// The core's counters, as the `ble` line shows them ([`Link::publish`]).
static CORE_ASKED: AtomicU32 = AtomicU32::new(0);
static CORE_REFUSED: AtomicU32 = AtomicU32::new(0);
static CORE_FAILED: AtomicU32 = AtomicU32::new(0);
static CORE_TIMED_OUT: AtomicU32 = AtomicU32::new(0);
static CORE_REASKS: AtomicU32 = AtomicU32::new(0);
static CORE_DIVERGENCES: AtomicU32 = AtomicU32::new(0);
static CORE_BUSY_SPENT: AtomicU32 = AtomicU32::new(0);
static CORE_DROPPED: AtomicU32 = AtomicU32::new(0);
/// Chip restarts the core asked for while the chip was up, this boot.
static CORE_RESTARTS: AtomicU32 = AtomicU32::new(0);

/// Signalled when [`PROVEN`] first becomes true.
static PROVEN_NOW: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn wake() {
    WAKE.signal(());
}

/// Battery Level is to hold `percent` (`None` leaves it as it is); the loop wakes to try again
/// whatever the chip refused.
pub fn battery(percent: Option<u8>) {
    BATTERY.lock(|b| b.set(percent.and_then(BatteryLevel::new)));
    WAKE.signal(());
}

/// An encrypted link has been up this boot (the heartbeat keeps an update on it).
pub fn proven() -> bool {
    PROVEN.load(Ordering::Relaxed)
}

/// Until an encrypted link is first up this boot, for a heartbeat asleep on battery.
pub async fn proven_changed() {
    if !proven() {
        PROVEN_NOW.wait().await;
    }
}

struct OutSink;

impl Sink for OutSink {
    fn free(&self) -> usize {
        OUT.free_capacity()
    }

    fn write(&mut self, bytes: &[u8]) -> usize {
        OUT.try_write(bytes).unwrap_or(0)
    }
}

/// Empties [`OUT`] for another reader, the line in hand forgotten.
fn clear_out() {
    empty_out(|lines, _| lines.clear());
}

/// Empties [`OUT`]; `tell` gets the line in hand and whether [`OUT`] held output.
fn empty_out(tell: impl FnOnce(&mut Lines<256>, bool)) {
    LINES.lock(|lines| {
        let held = !OUT.is_empty();
        OUT.clear();
        if let Ok(mut l) = lines.try_borrow_mut() {
            tell(&mut l, held);
        }
    });
    room_opened();
}

fn room_opened() {
    STALLED.store(false, Ordering::Relaxed);
    ROOM.signal(());
}

/// Waits, boundedly, until a line of `len` bytes fits in the mirror with room to spare for
/// output that cannot wait, or the mirror stops: a long command goes at the link's pace.
pub async fn room(len: usize) {
    let until = Instant::now() + ROOM_WAIT;
    while MIRROR.load(Ordering::Relaxed)
        && !STALLED.load(Ordering::Relaxed)
        && !wrist_logic::console::room(OUT.free_capacity(), OUT.capacity(), len)
    {
        if embassy_time::with_deadline(until, ROOM.wait()).await.is_err() {
            STALLED.store(true, Ordering::Relaxed);
            return;
        }
    }
}

/// Lines the mirror has dropped for want of room, this boot.
pub fn lines_dropped() -> u32 {
    LINES_DROPPED.load(Ordering::Relaxed)
}

/// Console output, mirrored to a subscribed central over an encrypted link. Never blocks:
/// a line that does not fit is dropped whole. The lock spans the room check and the write.
pub fn tee(bytes: &[u8]) {
    if !MIRROR.load(Ordering::Relaxed) {
        return;
    }
    let lost = LINES.lock(|lines| lines.try_borrow_mut().map_or(0, |mut l| l.feed(bytes, &mut OutSink)));
    if lost > 0 {
        LINES_DROPPED.fetch_add(lost, Ordering::Relaxed);
    }
    if !OUT.is_empty() {
        WAKE.signal(());
    }
}

fn power() -> Power {
    match PROFILE.load(Ordering::Relaxed) {
        1 => Power::Cable,
        2 => Power::Battery,
        _ if crate::power::on_battery() => Power::Battery,
        _ => Power::Cable,
    }
}

/// `ble on|off|version|yes|no|bonds|pairing open|close|status|forget [address]|disconnect|profile auto|cable|battery|interval now <min> <max>|scan [s [interval window]]`.
#[allow(clippy::too_many_lines, reason = "one arm a command")]
pub fn command(args: &[u8], uart: Uart) {
    let request = match args {
        rest if rest == b"pm5" || rest.starts_with(b"pm5 ") => match sensor_command(&rest[3..], uart, "ble pm5") {
            Some(request) => Request::Pm5(request),
            None => return,
        },
        b"on" => Request::On,
        b"off" => Request::Off,
        b"version" => Request::Version,
        b"yes" | b"no" => match pairing() {
            Some(Ask::Compare(value)) => Request::Answer(value, args == b"yes"),
            _ => return uart.write_line("[ble] no comparison is waiting"),
        },
        b"bonds" => Request::Bonds,
        b"pairing open" => Request::Pairing(true),
        b"pairing close" => Request::Pairing(false),
        b"status" => Request::Status,
        b"selftest" => Request::Selftest,
        b"forget" => Request::Forget,
        rest if rest.starts_with(b"forget ") => {
            match core::str::from_utf8(&rest[7..]).ok().and_then(wrist_bluenrg2::console::parse_address) {
                Some(addr) => Request::ForgetOne(addr),
                None => return uart.write_line("[ble] usage: ble forget [<address>, as `ble bonds` lists it]"),
            }
        }
        b"disconnect" => Request::Disconnect,
        #[cfg(feature = "ble-probe")]
        b"probe" => Request::Probe,
        #[cfg(feature = "ble-probe")]
        b"probe matrix" => Request::ProbeMatrix(0),
        #[cfg(feature = "ble-probe")]
        rest if rest.starts_with(b"probe matrix from ") => {
            match core::str::from_utf8(&rest[18..]).ok().and_then(|t| t.trim().parse::<u8>().ok()).filter(|&n| n < probe::CELLS) {
                Some(n) => Request::ProbeMatrix(n),
                None => return uart.write_line("[ble] usage: ble probe matrix [from <cell, 0-59>]"),
            }
        }
        #[cfg(feature = "ble-probe")]
        b"probe ll" => Request::ProbeLinkLayer(false),
        #[cfg(feature = "ble-probe")]
        b"probe ll control" => Request::ProbeLinkLayer(true),
        #[cfg(feature = "ble-probe")]
        b"probe gatt services" => Request::ProbeGatt(probe::Gatt::Services),
        #[cfg(feature = "ble-probe")]
        b"probe gatt records" => Request::ProbeGatt(probe::Gatt::Records),
        #[cfg(feature = "ble-probe")]
        b"probe gatt values" => Request::ProbeGatt(probe::Gatt::Values),
        #[cfg(feature = "ble-probe")]
        b"restart" => Request::Restart(false),
        #[cfg(feature = "ble-probe")]
        b"restart updater" => Request::Restart(true),
        #[cfg(feature = "ble-probe")]
        b"probe adv" => Request::ProbeAdvertising,
        #[cfg(feature = "ble-probe")]
        b"probe stop" => Request::ProbeStop,
        #[cfg(feature = "ble-probe")]
        b"probe lose link" => Request::ProbeLoseLink,
        #[cfg(feature = "ble-probe")]
        rest if rest.starts_with(b"probe fail starts ") => return fail_starts(&rest[18..], uart),
        #[cfg(feature = "ble-probe")]
        b"probe alarm" => Request::ProbeAlarm,
        #[cfg(feature = "ble-probe")]
        b"probe snapshot" => Request::ProbeSnapshot,
        #[cfg(feature = "ble-probe")]
        b"probe security" => Request::ProbeSecurity,
        #[cfg(feature = "ble-probe")]
        rest if rest.starts_with(b"probe drop ") => {
            match core::str::from_utf8(&rest[11..]).ok().and_then(|t| u8::from_str_radix(t.trim(), 16).ok()) {
                Some(reason) => Request::ProbeDrop(reason),
                None => return uart.write_line("[ble] usage: ble probe drop <reason, hex>"),
            }
        }
        rest if rest.starts_with(b"profile") => {
            let (code, word) = match &rest[7..] {
                b" auto" => (0, "follows the power source"),
                b" cable" => (1, "the cable's, whatever the power source"),
                b" battery" => (2, "the battery's, whatever the power source"),
                _ => return uart.write_line("[ble] usage: ble profile auto|cable|battery"),
            };
            PROFILE.store(code, Ordering::Relaxed);
            WAKE.signal(());
            uart.write_str("[ble] timing: ");
            return uart.write_line(word);
        }
        #[cfg(feature = "ble-probe")]
        rest if rest.starts_with(b"probe refuse scan ") => {
            match core::str::from_utf8(&rest[18..]).ok().and_then(|t| u8::from_str_radix(t.trim(), 16).ok()) {
                Some(status) => Request::ProbeRefuseScan(status),
                None => return uart.write_line("[ble] usage: ble probe refuse scan <status, hex>"),
            }
        }
        #[cfg(feature = "ble-probe")]
        rest if rest.starts_with(b"probe refuse ") => {
            match core::str::from_utf8(&rest[13..]).ok().and_then(|t| u8::from_str_radix(t.trim(), 16).ok()) {
                Some(status) => Request::ProbeRefuse(status),
                None => return uart.write_line("[ble] usage: ble probe refuse <status, hex>"),
            }
        }
        rest if rest.starts_with(b"interval now") => {
            let text = core::str::from_utf8(&rest[12..]).unwrap_or("");
            let mut units = text.split_whitespace().map(|w| w.parse::<u16>().ok());
            match (units.next(), units.next()) {
                (Some(Some(min)), Some(Some(max))) if wrist_bluenrg2::shadow::menu::interval_now_ask(min, max).is_some() => {
                    Request::IntervalNow(min, max)
                }
                _ => return uart.write_line("[ble] usage: ble interval now <min> <max> (1.25 ms units, 6 to 1999)"),
            }
        }
        rest if rest == b"scan" || rest.starts_with(b"scan ") => match scan::parse(&rest[4..]) {
            Some(request) => request,
            None => return scan::usage(uart),
        },
        _ => {
            return uart.write_line(
                "[ble] usage: ble [on|off|version|yes|no|bonds|pairing open|close|status|selftest|forget [address]|disconnect|profile auto|cable|battery|interval now <min> <max>|scan [s [interval window]]]",
            )
        }
    };
    queue(request, uart);
}

fn queue(request: Request, uart: Uart) {
    if REQUESTS.try_send(request).is_err() {
        uart.write_line("[ble] not queued: four already waiting");
    }
}

/// `hr <address>|off|retry`, or `hr` alone: the heart-rate strap.
pub fn hr(args: &[u8], uart: Uart) {
    if let Some(hr) = sensor_command(args, uart, "hr") {
        queue(Request::Hr(hr), uart);
    }
}

/// `command`'s arguments, the sensor's address or `off`, `retry` or nothing; `None` once it
/// has said why they are not.
fn sensor_command(args: &[u8], uart: Uart, command: &str) -> Option<Hr> {
    Some(match args.trim_ascii() {
        b"" => Hr::Show,
        b"off" => Hr::Off,
        b"retry" => Hr::Retry,
        rest => match core::str::from_utf8(rest).map_err(|_| StrapAddress::Unreadable).and_then(wrist_bluenrg2::console::parse_strap) {
            Ok(addr) => Hr::Want(addr, wrist_logic::picker::Name::default()),
            Err(why) => {
                let (before, after) = match why {
                    StrapAddress::EitherType => ("[ble] ", ": that address can be public or random: add (random) as `ble scan` prints it, or (public)"),
                    StrapAddress::Unreadable => ("[ble] usage: ", " [<address>[ (random)| (public)]|off|retry]"),
                };
                uart.write_str(before);
                uart.write_str(command);
                uart.write_line(after);
                return None;
            }
        },
    })
}

/// `ble`: the radio and its counters, then what went wrong and how often.
pub async fn write_status(uart: Uart) {
    write_radio(uart).await;
    uart.pace().await;
    write_counts(uart);
}

/// What went wrong and how often, as the core judged it.
pub fn write_counts(uart: Uart) {
    let _ = TALLY.lock(|c| c.get()).get().unwrap_or(Tally::NEW).write_line(&mut Text(uart), now_ms());
    uart.write_line("");
}

#[allow(clippy::too_many_lines)]
async fn write_radio(uart: Uart) {
    uart.write_str("[ble] ");
    uart.write_str(match STATE.load(Ordering::Relaxed) {
        STATE_OFF if ASLEEP.load(Ordering::Relaxed) => "off (chip asleep)",
        STATE_OFF => "off (chip in reset)",
        STATE_STARTING => "starting",
        STATE_IDLE => "up, not advertising",
        STATE_ADVERTISING if FILTERS.load(Ordering::Relaxed) => "advertising as UNA to bonded centrals",
        STATE_ADVERTISING => "advertising as UNA",
        STATE_CONNECTED => "connected",
        _ => "failed to start (see the log; `ble on` retries)",
    });
    if STATE.load(Ordering::Relaxed) == STATE_CONNECTED {
        uart.write_str(if PHONE.lock(|c| c.get()) == PhoneStatus::Connected { ", encrypted" } else { ", NOT encrypted" });
        match INTERVAL.load(Ordering::Relaxed) {
            0 => uart.write_str(", interval unknown"),
            units => {
                let _ = write!(Text(uart), ", interval {}", console::interval(wrist_ble::Interval::from_u16(units)));
                uart.write_str(" latency ");
                uart.write_u32(u32::from(LATENCY.load(Ordering::Relaxed)));
            }
        }
    }
    uart.write_str(", timing ");
    uart.write_str(match (PROFILE.load(Ordering::Relaxed), power()) {
        (0, Power::Cable) => "cable",
        (0, Power::Battery) => "battery",
        (_, Power::Cable) => "cable (forced)",
        (_, Power::Battery) => "battery (forced)",
    });
    uart.write_str(", address ");
    write_address(uart, bluenrg2::Address { kind: AddrKind::RANDOM, addr: BdAddr(ADDRESS.each_ref().map(|b| b.load(Ordering::Relaxed))) });
    uart.write_str(", bonded ");
    uart.write_u32(u32::from(BONDED.load(Ordering::Relaxed)));
    uart.pace().await;
    let n = |label: &str, v: &AtomicU32| {
        uart.write_str(label);
        uart.write_u32(v.load(Ordering::Relaxed));
    };
    n(", events ", &TRANSPORT.reads);
    n(", cut short ", &TRANSPORT.cut_short);
    n(", fragments ", &FRAGMENTS);
    n(", repeats ", &REPEATS);
    n(", mirror lines dropped ", &LINES_DROPPED);
    n(", unsecured writes dropped ", &UNSECURED);
    n(", irq stuck after read ", &TRANSPORT.irq_stuck_read);
    n(" write ", &TRANSPORT.irq_stuck_write);
    uart.pace().await;
    n(", connect failures ", &CONNECT_FAILURES);
    n(", connections cancelled ", &CONNECTS_CANCELLED);
    n(", not established ", &CONNECTS_NOT_ESTABLISHED);
    n(", update failures ", &UPDATE_FAILURES);
    if UPDATE_FAILURES.load(Ordering::Relaxed) > 0 {
        uart.write_str(" (last status ");
        uart.write_hex8(LAST_UPDATE_FAILURE.load(Ordering::Relaxed));
        uart.write_str(")");
    }
    n(", updates refused ", &UPDATES_REFUSED);
    n(", disconnect failures ", &DISCONNECT_FAILURES);
    n(", unknown events ", &UNKNOWN);
    uart.pace().await;
    n(", core asked ", &CORE_ASKED);
    n(" refused ", &CORE_REFUSED);
    n(" failed ", &CORE_FAILED);
    n(" timed out ", &CORE_TIMED_OUT);
    n(" reasks ", &CORE_REASKS);
    n(" divergences ", &CORE_DIVERGENCES);
    n(" busy restarts ", &CORE_BUSY_SPENT);
    n(" dropped ", &CORE_DROPPED);
    n(" restarts ", &CORE_RESTARTS);
    uart.pace().await;
    n(", shadow disagreements ", &SHADOW);
    match KEY.lock(|c| c.get()) {
        KeyNotice::None => {}
        KeyNotice::OldKey(address, n) => {
            uart.write_str("; refused for an old key: ");
            write_address(uart, bluenrg2::Address { kind: address.kind, addr: address.addr });
            uart.write_str(", ");
            uart.write_u32(n);
            uart.write_str(if n == 1 { " time" } else { " times" });
            uart.write_str("; forget ");
            uart.write_bytes(DEVICE_NAME.as_bytes());
            uart.write_str(" on it, then pair again");
        }
        KeyNotice::LostBond(_) => uart.write_str("; the phone lost its key and failed to pair again; pair again from it"),
    }
    let Some(ask) = pairing() else { return uart.write_line("") };
    let (Ask::Compare(value) | Ask::Passkey(value)) = ask;
    uart.write_str(match ask {
        Ask::Passkey(_) => "; TYPE this on the central: ",
        Ask::Compare(_) => "; COMPARE with the central's number, then `ble yes` or `ble no`: ",
    });
    let _ = write!(Text(uart), "{value}");
    uart.write_line("");
}

/// `ble probe fail starts <n>`: bring-ups still to fail at their last step.
#[cfg(feature = "ble-probe")]
static PROBE_FAILED_STARTS: AtomicU8 = AtomicU8::new(0);

/// `ble probe fail starts <n>`: the next `n` bring-ups fail at their last step.
#[cfg(feature = "ble-probe")]
fn fail_starts(arg: &[u8], uart: Uart) {
    let Some(n) = core::str::from_utf8(arg).ok().and_then(|n| n.trim().parse::<u8>().ok()) else {
        return uart.write_line("[ble] usage: ble probe fail starts <n>");
    };
    PROBE_FAILED_STARTS.store(n, Ordering::Relaxed);
    uart.write_str("[ble] probe: the next ");
    uart.write_u32(u32::from(n));
    uart.write_line(" bring-ups fail at their last step");
}

/// When the core, having given up on the chip, tries it again, in seconds of uptime; 0 for none.
static RETRY_AT_S: AtomicU32 = AtomicU32::new(0);
/// The core's answer to whether a central with no bond may pair: [`PAIRING_LOCKED`],
/// [`PAIRING_OPEN`], or the second since boot the wearer's window ends.
static PAIRING: AtomicU32 = AtomicU32::new(PAIRING_LOCKED);
const PAIRING_LOCKED: u32 = 0;
const PAIRING_OPEN: u32 = u32::MAX;

/// The face's pointer to the Bluetooth page: a pairing key notice, or the radio held after a fault.
pub fn see_page() -> bool {
    KEY.lock(|c| c.get()).shown() || STATE.load(Ordering::Relaxed) == STATE_FAILED
}

/// The local time the core tries the chip again, while it is held after a fault.
fn retry_clock() -> Option<wrist_display::l10n::Clock> {
    clock_at(RETRY_AT_S.load(Ordering::Relaxed))
}

/// The local time at second `at` since boot, if it is yet to come and the clock is set.
fn clock_at(at: u32) -> Option<wrist_display::l10n::Clock> {
    secs_until(at).and_then(clock_after)
}

/// The seconds until second `at` since boot, if it is yet to come.
fn secs_until(at: u32) -> Option<u64> {
    u64::from(at).checked_sub(Instant::now().as_secs()).filter(|_| at > 0)
}

/// The local time `wait` seconds from now, if the clock is set.
fn clock_after(wait: u64) -> Option<wrist_display::l10n::Clock> {
    let now = crate::rtc::now_civil()?;
    let s = (u64::from(now.hour) * 3600 + u64::from(now.minute) * 60 + u64::from(now.second) + wait) % 86_400;
    Some(wrist_display::l10n::Clock { h: u8::try_from(s / 3600).ok()?, m: u8::try_from(s / 60 % 60).ok()?, s: 0 })
}

/// What the Bluetooth page shows.
pub fn page() -> wrist_display::glass::pages::Bluetooth {
    use wrist_display::glass::pages::{self, Bluetooth};
    let phone = page_phone();
    let key = match KEY.lock(|c| c.get()) {
        KeyNotice::None => None,
        KeyNotice::OldKey(..) => Some(pages::KeyNotice::OldKey),
        KeyNotice::LostBond(_) => Some(pages::KeyNotice::LostBond),
    };
    let retry = matches!(phone, PhoneStatus::Fault { .. }).then(retry_clock).flatten();
    let bonded = BONDED_READ.load(Ordering::Relaxed).then(|| BONDED.load(Ordering::Relaxed));
    let pairing = match (PAIRING.load(Ordering::Relaxed), window_left()) {
        (PAIRING_OPEN, _) => pages::Admission::Open,
        (_, Some(wait)) => pages::Admission::Until(clock_after(wait).map_or(pages::WindowEnd::ClockUnset, pages::WindowEnd::At)),
        _ => pages::Admission::Locked,
    };
    Bluetooth { phone, bonded, key, retry, pairing }
}

/// The phone's link for the Bluetooth page: the core's status, or the radio's own state while the core is not running.
fn page_phone() -> PhoneStatus {
    use wrist_ble::policy::status::Unreachable;
    let core = PHONE.lock(|c| c.get());
    match Radio::from_u8(STATE.load(Ordering::Relaxed)) {
        Radio::Off => PhoneStatus::Off,
        Radio::Failed => match core {
            PhoneStatus::Fault { .. } => core,
            _ => PhoneStatus::Fault { cause: wrist_ble::policy::chip::FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) },
        },
        Radio::Starting => PhoneStatus::Unreachable { reason: Unreachable::Starting, since: wrist_ble::Millis(0) },
        // Up, before the core's first status.
        Radio::Idle | Radio::Advertising | Radio::Connected if core == PhoneStatus::Off => {
            PhoneStatus::Unreachable { reason: Unreachable::Starting, since: wrist_ble::Millis(0) }
        }
        Radio::Idle | Radio::Advertising | Radio::Connected => core,
    }
}

/// `f` applied to [`KEY`]; the face and the page redrawn when the notice changes.
fn key_notice(f: impl FnOnce(&mut KeyNotice)) {
    let changed = KEY.lock(|c| {
        let before = c.get();
        let mut key = before;
        f(&mut key);
        c.set(key);
        core::mem::discriminant(&before) != core::mem::discriminant(&key)
    });
    if changed {
        crate::redraw(wrist_logic::pages::Page::Face);
        redraw();
    }
}

/// The digits the page shows.
pub fn pairing() -> Option<Ask> {
    page_phone().ask()
}

/// Each phone's link's pairing, while the Bluetooth page shows the core's word for them.
pub fn pairings() -> wrist_logic::pages::Pairings {
    if page_phone() == PHONE.lock(|c| c.get()) {
        PAIRINGS.lock(|c| c.get()).get().unwrap_or_default()
    } else {
        wrist_logic::pages::Pairings::NONE
    }
}

/// The radio off if it is on, starting or held after a fault, on otherwise: twice on a held
/// radio, a fresh start.
pub fn toggle() {
    let off = matches!(Radio::from_u8(STATE.load(Ordering::Relaxed)), Radio::Off);
    let _ = REQUESTS.try_send(if off { Request::On } else { Request::Off });
}

/// Pairing opened to centrals with no bond, or closed if the wearer's window is open, as
/// `ble pairing open|close`.
pub fn toggle_pairing() {
    let _ = REQUESTS.try_send(Request::Pairing(window_left().is_none()));
}

/// The seconds left in the wearer's window, while one is open: one past its end is over.
fn window_left() -> Option<u64> {
    match PAIRING.load(Ordering::Relaxed) {
        PAIRING_LOCKED | PAIRING_OPEN => None,
        at => secs_until(at),
    }
}

/// The wearer's answer to the comparison of `value`, as `ble yes|no`.
pub fn answer(value: SixDigits, yes: bool) {
    let _ = REQUESTS.try_send(Request::Answer(value, yes));
}

/// A retry of the sensor in `slot`, recorded at `at`, the time the core takes it at.
fn retried(at: wrist_ble::Instant, slot: usize) {
    trace::push(at, record::PEER_RETRY, &record::encode_slot(slot));
}

/// `hr`: the heart-rate strap chosen, let go, tried again, or shown.
async fn strap_request(shadow: &mut Shadow<Said>, uart: Uart, hr: Hr) {
    let want = match hr {
        Hr::Show => return show_hr(shadow, uart),
        Hr::Retry => {
            let now = now_ms();
            retried(now, STRAP_SLOT);
            if !shadow.retry(now, STRAP_SLOT) {
                uart.write_line("[ble] hr: nothing to retry");
                show_hr(shadow, uart);
            }
            return;
        }
        Hr::Off => None,
        Hr::Want(a, name) => {
            picker::chose(STRAP_SLOT, a, name);
            Some(wrist_logic::pages::Target::HeartRate.want(wrist_ble::PeerAddr { kind: a.kind, addr: a.addr }))
        }
    };
    let strap = want.and_then(|w| keep_strap(w.peer));
    crate::settings::change(|p| p.strap = strap, uart).await;
    shadow.choose(now_ms(), STRAP_SLOT, want, |at| retried(at, STRAP_SLOT));
    if want.is_none() {
        uart.write_line("[ble] hr: none chosen");
    } else {
        // The address as it was taken, with its type where a bare one could be read either way.
        show_hr(shadow, uart);
    }
}

fn show_hr(shadow: &Shadow<Said>, uart: Uart) {
    let Some(peer) = shadow.goals().peripherals[STRAP_SLOT] else {
        return uart.write_line("[ble] hr: none chosen; `hr <address>` chooses one (`ble scan` lists them)");
    };
    uart.write_str("[ble] hr strap ");
    write_address(uart, bluenrg2::Address { kind: peer.peer.kind, addr: peer.peer.addr });
    uart.write_line("");
    write_sought(shadow, uart, STRAP_SLOT);
}

/// What the search for the sensor in `slot` is doing; nothing with the radio down.
fn write_sought(shadow: &Shadow<Said>, uart: Uart, slot: usize) {
    let status = shadow.status(now_ms());
    if let Some(p) = status.peers[slot].filter(|_| !status.radio_down()) {
        write_peer_line(uart, &p);
    }
}

/// `hr` or `ble pm5` with the radio off or held.
async fn sensor_request_down(shadow: &mut Shadow<Said>, uart: Uart, request: Request) {
    match request {
        Request::Hr(hr) => strap_request(shadow, uart, hr).await,
        Request::Pm5(hr) => pm5::request(shadow, uart, hr),
        _ => return,
    }
    let now = now_ms();
    shown(&shadow.status(now), now);
}

/// `request` while the radio is off: true when it turns the radio on.
async fn off_request(shadow: &mut Shadow<Said>, uart: Uart, request: Request) -> bool {
    match request {
        Request::On => return true,
        Request::Status => write_status_line(uart, &shadow.status(now_ms())),
        Request::Version
        | Request::Bonds
        | Request::Pairing(_)
        | Request::Selftest
        | Request::Forget
        | Request::ForgetOne(..)
        | Request::Disconnect
        | Request::IntervalNow(..)
        | Request::Scan(..) => {
            uart.write_line("[ble] off; `ble on` starts it");
        }
        Request::Hr(_) | Request::Pm5(_) => {
            sensor_request_down(shadow, uart, request).await;
            uart.write_line("[ble] off; `ble on` starts it");
        }
        Request::PickerScan if picker::target() == Some(wrist_logic::pages::Target::Rower) => return true,
        Request::PickerScan => picker::ended(true),
        Request::PickerClosed => {}
        #[cfg(feature = "ble-probe")]
        Request::Probe
        | Request::ProbeMatrix(_)
        | Request::ProbeLinkLayer(_)
        | Request::ProbeGatt(_)
        | Request::Restart(_)
        | Request::ProbeAdvertising
        | Request::ProbeStop
        | Request::ProbeDrop(_)
        | Request::ProbeSnapshot
        | Request::ProbeSecurity
        | Request::ProbeRefuse(_)
        | Request::ProbeRefuseScan(_)
        | Request::ProbeLoseLink
        | Request::ProbeAlarm => {
            uart.write_line("[ble] off; `ble on` starts it");
        }
        Request::Off => {
            set_state(STATE_OFF);
            save_radio(false).await;
            uart.write_line("[ble] already off");
        }
        Request::Answer(..) => uart.write_line("[ble] already off"),
    }
    false
}

#[embassy_executor::task]
pub async fn run(mut pins: Pins, flash: &'static FlashMutex) -> ! {
    let uart = Uart::best_effort();
    let mut rst = Output::new(pins.rst, Level::Low, Speed::Low);
    let mut changes = crate::power::changes();
    let mut on = crate::settings::preferences().radio;
    if on {
        uart.write_line("[ble] on at boot: `ble on` was the last saved choice");
    }
    let shadow = shadow(uart);
    if !on {
        // The core learns the strap kept only here, and the pages from its status.
        let now = now_ms();
        shadow.set_goals(now, shadow.goals());
        shown(&shadow.status(now), now);
    }
    // Whether the chip is to sleep, once the radio is off and until `rest` has seen to it.
    let mut settle = crate::modules::allowed(crate::modules::Slot::Link1).then_some(true);
    // A sleeping chip that starts by itself is put back to sleep while the hour has room.
    let mut wakes = ResetBudget::WHOLE;
    loop {
        while !on {
            if let Some(sleep) = settle.take() {
                let mut chip = chip(
                    (pins.spi.reborrow(), pins.sck.reborrow(), pins.miso.reborrow(), pins.mosi.reborrow()),
                    (pins.cs.reborrow(), pins.irq.reborrow(), pins.irq_exti.reborrow()),
                    (pins.tx_dma.reborrow(), pins.rx_dma.reborrow()),
                    &mut rst,
                );
                rest(&mut chip, uart, sleep).await;
            }
            let woke = async {
                if ASLEEP.load(Ordering::Relaxed) {
                    ExtiInput::new_async(pins.irq.reborrow(), pins.irq_exti.reborrow(), Pull::Down, Irqs).wait_for_high().await;
                } else {
                    core::future::pending::<()>().await;
                }
            };
            match select(REQUESTS.receive(), woke).await {
                Either::First(request) => on = off_request(shadow, uart, request).await,
                Either::Second(()) => {
                    uart.write_line("[ble] off: the chip started by itself");
                    settle = Some(wakes.spend(now_ms()));
                }
            }
        }
        if !crate::modules::allowed(crate::modules::Slot::Link1) {
            uart.write_line("[ble] not started: link1 holds another module (`modules force link1` allows it)");
            picker::ended(true);
            on = false;
            continue;
        }
        ASLEEP.store(false, Ordering::Relaxed);
        // Before that, a save could erase what the image before this one reads.
        if crate::update::KEPT.load(Ordering::Acquire) || !crate::settings::preferences().radio {
            save_radio(true).await;
        }
        let mut link = Link::new(
            chip(
                (pins.spi.reborrow(), pins.sck.reborrow(), pins.miso.reborrow(), pins.mosi.reborrow()),
                (pins.cs.reborrow(), pins.irq.reborrow(), pins.irq_exti.reborrow()),
                (pins.tx_dma.reborrow(), pins.rx_dma.reborrow()),
                &mut rst,
            ),
            uart,
            flash,
            &mut *shadow,
        );
        // The core gave up on the chip: held in reset until it tries again, or is asked to.
        let served = link.start().await && link.serve(&mut changes).await;
        picker::radio_off();
        if !served {
            link.last_status();
            link.chip_gone();
            set_state(STATE_FAILED);
            key_notice(KeyNotice::clear);
            link.chip.hold();
            uart.write_line("[ble] chip held in reset after a fault; it is tried again later, or now with `ble on`; `ble off` or Select turns it off");
            let again = link.faulted().await;
            RETRY_AT_S.store(0, Ordering::Relaxed);
            if again {
                continue;
            }
        }
        link.shadow_off();
        link.last_status();
        link.chip.hold();
        drop(link);
        (settle, wakes) = (Some(true), ResetBudget::WHOLE);
        MIRROR.store(false, Ordering::Relaxed);
        ROOM.signal(());
        set_state(STATE_OFF);
        key_notice(KeyNotice::clear);
        save_radio(false).await;
        on = false;
    }
}

async fn rest(chip: &mut Chip<'_>, uart: Uart, sleep: bool) {
    let asleep = sleep && chip.sleep(&mut [0; transport::MAX_READ]).await;
    if !asleep {
        chip.hold();
    }
    ASLEEP.store(asleep, Ordering::Relaxed);
    uart.write_line(if asleep { "[ble] off: chip asleep, out of reset" } else { "[ble] off: chip held in reset" });
}

async fn save_radio(on: bool) {
    crate::settings::change(|p| p.radio = on, Uart::best_effort()).await;
}

type Chip<'d> = Driver<'static, Spi<'d, Async, spi::mode::Master>, Output<'d>, ExtiInput<'d, Async>, Delay, &'d mut Output<'static>, Now>;

/// The driver's clock: embassy's.
struct Now;

impl driver::Clock for Now {
    const HZ: u64 = embassy_time::TICK_HZ;

    fn now(&self) -> u64 {
        Instant::now().as_ticks()
    }
}

/// SPI1, CS and IRQ while the radio is on, and the reset pin.
fn chip<'d>(
    (spi, sck, miso, mosi): (Peri<'d, peripherals::SPI1>, Peri<'d, peripherals::PG2>, Peri<'d, peripherals::PG3>, Peri<'d, peripherals::PB5>),
    (cs, irq, irq_exti): (Peri<'d, peripherals::PA15>, Peri<'d, peripherals::PA9>, Peri<'d, peripherals::EXTI9>),
    (tx_dma, rx_dma): (Peri<'d, peripherals::GPDMA1_CH2>, Peri<'d, peripherals::GPDMA1_CH3>),
    rst: &'d mut Output<'static>,
) -> Chip<'d> {
    let mut config = spi::Config::default();
    config.frequency = Hertz(1_000_000);
    // ST's bus setup for the BlueNRG-2 in X-CUBE-BLE2.
    config.mode = spi::MODE_1;
    let mut driver = Driver::new(
        Spi::new(spi, sck, mosi, miso, tx_dma, rx_dma, Irqs, config),
        Output::new(cs, Level::High, Speed::VeryHigh),
        ExtiInput::new_async(irq, irq_exti, Pull::Down, Irqs),
        Delay,
        &TRANSPORT,
        rst,
        Now,
    );
    driver.tell_writes(trace::written);
    driver
}

/// What the driver keeps of a central's link.
#[derive(Clone, Copy)]
struct Central {
    link: ConnHandle,
    since: wrist_ble::Instant,
    peer: bluenrg2::Address,
    /// The negotiated ATT MTU; notifications carry `mtu - 3`.
    mtu: usize,
    identity: Identity,
}

impl Central {
    fn new(l: &PhoneLink) -> Self {
        let peer = bluenrg2::Address { kind: l.peer.kind, addr: l.peer.addr };
        Self { link: l.link, since: l.since, peer, mtu: DEFAULT_MTU, identity: Identity::of(peer) }
    }

    /// Nothing negotiated since it came up.
    fn fresh(self) -> Self {
        Self { mtu: DEFAULT_MTU, ..self }
    }
}

// Each flag is one piece of work an event left for the loop.
#[allow(clippy::struct_excessive_bools)]
struct Link<'d> {
    chip: Chip<'d>,
    uart: Uart,
    flash: &'static FlashMutex,
    /// The last console write, to spot one delivered twice.
    writes: Writes,
    /// The link of a pairing complete since the bonds were read last.
    paired: Option<ConnHandle>,
    /// The bonds read last, to name any the chip drops at a disconnect.
    bonds: Option<Listing>,
    /// The bonds the core was told last.
    told: Option<Listing>,
    /// The bonds are to be read again.
    check_bonds: bool,
    /// The core's phone links as this driver last followed them, by their slots.
    centrals: [Option<Central>; MAX_PHONES],
    line: Line,
    subscription: server::Subscription,
    changed: server::Changed,
    /// The interval of the advertising in turns ([`Shadow::takes_turns`]) the console was told of.
    in_turns: Option<AdvInterval>,
    /// The console's link as this driver last followed it: the phone link held longest.
    console: Option<ConnHandle>,
    /// An image arriving through RX, and when its last bytes came.
    transfer: Option<crate::update::Session>,
    last_data: Instant,
    finish_transfer: bool,
    console_answered: Instant,
    battery: server::Battery,
    /// The answers owed to peers' writes the firmware was asked to check, at most one per link.
    owed: [Option<Op>; wrist_ble::MAX_LINKS],
    sync: Sessions,
    sync_answered: Instant,
    outbox: Outbox<{ server::CONSOLE_NOTIFY_LEN }>,
    scanner: scan::Scanner,
    seen: Seen,
    /// How the boot a reset asked for came up.
    boot: Option<Boot>,
    /// A start under way, or one that stopped at a step: shown whatever the core holds.
    shown: Option<Radio>,
    /// Which of the core's statuses have gone out as lines.
    status_log: StatusLog,
    /// The core's timing as the recorder last kept it.
    timing: Option<(goals::Power, bool)>,
    shadow: &'d mut Shadow<Said>,
    /// `ble selftest` under way: it has the chip.
    test: Option<wrist_bluenrg2::selftest::Selftest<'static>>,
    /// `ble probe refuse`: the core's next command answered with this status, unsent.
    #[cfg(feature = "ble-probe")]
    refuse_next: Option<u8>,
    /// `ble probe alarm`: discoverability changes still to make.
    #[cfg(feature = "ble-probe")]
    storm: u8,
    /// `ble probe refuse scan`: the next scan's start answered with this status, unsent.
    #[cfg(feature = "ble-probe")]
    refuse_scan: Option<u8>,
    /// `ble probe lose link`: the next connection withheld from the core.
    #[cfg(feature = "ble-probe")]
    withhold_connection: bool,
    /// `ble probe matrix`: what came of the link's last update.
    #[cfg(feature = "ble-probe")]
    update_seen: wrist_bluenrg2::probe::Update,
    /// `ble probe matrix`: the link it re-times, as its run began.
    #[cfg(feature = "ble-probe")]
    matrix_handle: u16,
    /// Which peripherals' statuses have gone out as lines for a person.
    peer_log: PeerLog,
}

impl<'d> Link<'d> {
    fn new(chip: Chip<'d>, uart: Uart, flash: &'static FlashMutex, shadow: &'d mut Shadow<Said>) -> Self {
        Self {
            chip,
            uart,
            flash,
            writes: Writes::default(),
            paired: None,
            bonds: None,
            told: None,
            check_bonds: false,
            centrals: [None; MAX_PHONES],
            line: ([0; 192], 0),
            subscription: server::Subscription::default(),
            changed: server::Changed::new(crate::settings::table(), gatt::fingerprint(&SERVER)),
            in_turns: None,
            console: None,
            transfer: None,
            last_data: Instant::from_ticks(0),
            finish_transfer: false,
            console_answered: Instant::from_ticks(0),
            battery: server::Battery::default(),
            owed: [None; wrist_ble::MAX_LINKS],
            sync: Sessions::new(crate::version::VERSION, Serves { files: true }),
            sync_answered: Instant::from_ticks(0),
            outbox: Outbox::default(),
            scanner: scan::Scanner::default(),
            seen: Seen::default(),
            boot: None,
            shown: None,
            status_log: StatusLog::NEW,
            timing: None,
            shadow,
            test: None,
            #[cfg(feature = "ble-probe")]
            refuse_next: None,
            #[cfg(feature = "ble-probe")]
            storm: 0,
            #[cfg(feature = "ble-probe")]
            refuse_scan: None,
            #[cfg(feature = "ble-probe")]
            withhold_connection: false,
            #[cfg(feature = "ble-probe")]
            update_seen: wrist_bluenrg2::probe::Update::default(),
            #[cfg(feature = "ble-probe")]
            matrix_handle: 0,
            peer_log: PeerLog::NEW,
        }
    }
}

/// Codes of unknown events already named on the console: each is named once.
#[derive(Default)]
struct Seen {
    codes: [u16; 16],
    len: usize,
}

impl Seen {
    /// True the first time `code` comes; once full, never.
    fn first(&mut self, code: u16) -> bool {
        if self.codes[..self.len].contains(&code) || self.len == self.codes.len() {
            return false;
        }
        self.codes[self.len] = code;
        self.len += 1;
        true
    }
}

impl Link<'_> {
    /// Until `ble off` (true), or a restart the chip was not brought back from (false). Each pass
    /// does what is due, then sleeps until the chip's IRQ, a request, [`WAKE`], a power change or
    /// the earliest deadline.
    async fn serve(&mut self, changes: &mut crate::power::Changes) -> bool {
        loop {
            if self.chip.restarted() && !self.recover().await {
                return false;
            }
            if !self.core_chip().await {
                return false;
            }
            WAKE.reset();
            let mut desired = self.shadow.goals();
            if desired.workout != crate::workout::recording().is_some() {
                desired.workout = !desired.workout;
                self.shadow.set_goals(now_ms(), desired);
            }
            self.shadow.advance(now_ms());
            // What the driver ended or let expire since the last drain.
            self.packets().await;
            self.deferred().await;
            let timing = (shadow_power(), self.transfer.is_some());
            let now = now_ms();
            if self.timing != Some(timing) {
                self.timing = Some(timing);
                trace::push(now, record::TIMING, &record::encode_timing(timing.0, timing.1));
            }
            self.shadow.timing(now, timing.0, timing.1);
            self.console_tick().await;
            self.battery_tick().await;
            self.answer_write().await;
            self.files_tick();
            self.sync_tick().await;
            self.resync().await;
            #[cfg(feature = "ble-probe")]
            if self.storm > 0 && !self.shadow.issuing() {
                self.storm -= 1;
                self.want_discoverable(self.storm.is_multiple_of(2));
            }
            self.drive().await;
            self.scan_check();
            self.publish();
            let due = self.due();
            let timer = async {
                match due {
                    Some(at) => Timer::at(at).await,
                    None => core::future::pending::<()>().await,
                }
            };
            let power_changed = async {
                match changes {
                    Some(rx) => {
                        rx.changed().await;
                    }
                    None => core::future::pending::<()>().await,
                }
            };
            match select4(REQUESTS.receive(), self.chip.wait_pending(), timer, select(WAKE.wait(), power_changed)).await {
                Either4::First(Request::Off) => {
                    pm5::off();
                    if let Some(session) = self.transfer.take() {
                        crate::update::abort(session);
                    }
                    let _ = self.submit(Op::Advertise(None)).await;
                    return true;
                }
                Either4::First(req) => self.request(req).await,
                Either4::Second(()) => {
                    self.drain().await;
                    // IRQ stays high through unreadable headers, so the next wait returns at once.
                    if self.chip.backing_off() {
                        Timer::after_millis(500).await;
                    }
                }
                Either4::Third(()) | Either4::Fourth(_) => {}
            }
        }
    }

    fn transfer(&self) -> wrist_bluenrg2::wake::ble::Transfer {
        use wrist_bluenrg2::wake::ble::Transfer;
        match &self.transfer {
            None => Transfer::None,
            Some(s) if s.started() => Transfer::Started,
            Some(_) => Transfer::Claimed,
        }
    }

    /// When the loop must next run by time (`wrist_bluenrg2::wake::ble::due`); `None` when only an
    /// event can give it work.
    fn due(&self) -> Option<Instant> {
        use wrist_bluenrg2::wake::ble::{Paced, State};
        let tick = |i: Instant| i.as_ticks();
        let one = Duration::from_ticks(1);
        let state = State {
            now: tick(Instant::now()),
            work: self.shadow.issuing() || self.shadow.snapshot_wanted() || self.finish_transfer || self.owed.iter().any(Option::is_some) || self.paired.is_some() || self.check_bonds || self.centrals.iter().flatten().any(|c| c.identity == Identity::Due) || { let mut s = self.subscription; s.due(self.shadow.state()).is_some() } || { let mut c = self.changed; c.due(self.shadow.state(), |l| bond_of(&self.centrals, l)).is_some() } || self.shadow.state().phones.wants_passkey().is_some() || self.storming() || self.shadow.chip_acting() || self.sync.asking(self.shadow.state()),
            transfer: self.transfer(),
            console: (self.chip.server().is_some() && MIRROR.load(Ordering::Relaxed))
                .then(|| Paced { pending: !OUT.is_empty() || self.outbox.pending(), next_at: tick(self.console_at()) }),
            sync: Paced { pending: self.sync.pending(self.shadow.state()), next_at: tick(self.sync_at()) },
            abandon_at: self.transfer.as_ref().map(|_| tick(self.last_data + TRANSFER_IDLE + one)),
        };
        // The first tick at which `now_ms` reaches it.
        let ms = |at: wrist_ble::Instant| (at.0 * embassy_time::TICK_HZ).div_ceil(1000);
        let shadow = self.shadow.next().map(ms);
        let status = [next_change(self.shadow.state(), self.shadow.now()), self.status_log.next(), self.peer_log.next()].into_iter().flatten().min().map(ms);
        wrist_bluenrg2::wake::earliest([wrist_bluenrg2::wake::ble::due(&state), shadow, self.chip.due(), status]).map(Instant::from_ticks)
    }

    async fn request(&mut self, req: Request) {
        match req {
            Request::On => self.uart.write_line("[ble] already on"),
            Request::Off => {}
            Request::Version => self.version().await,
            Request::Answer(value, yes) => {
                if !self.answer(value, yes) {
                    self.uart.write_line("[ble] that comparison is no longer waiting");
                }
            }
            Request::Bonds => self.list_bonds(Listed::Asked).await,
            Request::Pairing(open) => self.pairing(open),
            Request::Status => write_status_line(self.uart, &self.shadow.status(now_ms())),
            Request::Selftest => self.selftest().await,
            Request::Forget => {
                if self.command(ACI_GAP_CLEAR_SECURITY_DB, &[]).await.is_ok_and(|r| r.status.is_success()) {
                    BONDED.store(0, Ordering::Relaxed);
                    self.bonds = Some(Listing::EMPTY);
                    self.tell_bonds(Listing::EMPTY);
                    redraw();
                    self.uart.write_line("[ble] bond database cleared; forget the watch on the central too");
                    for link in self.centrals.map(|c| c.map(|c| c.link)).into_iter().flatten() {
                        self.end_forgotten_link(link).await;
                    }
                } else {
                    self.uart.write_line("[ble] the bond database was not cleared");
                }
            }
            Request::ForgetOne(addr) => self.forget_one(addr).await,
            Request::Disconnect => self.disconnect().await,
            Request::IntervalNow(min, max) => {
                if STATE.load(Ordering::Relaxed) == STATE_CONNECTED {
                    let now = now_ms();
                    trace::push(now, record::INTERVAL_NOW, &record::encode_interval(min, max));
                    if self.shadow.interval_now(now, min, max) == Some(Omitted::Closed) {
                        self.uart.write_line("[ble] interval now: the chip takes no more requests on this link");
                    }
                } else {
                    self.uart.write_line("[ble] interval now: not connected");
                }
            }
            Request::Scan(seconds, duty) => self.scan_request(seconds, duty),
            Request::PickerScan => self.picker_scan(),
            Request::PickerClosed => self.picker_closed(),
            #[cfg(feature = "ble-probe")]
            Request::Probe => self.probe().await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeMatrix(from) => self.probe_matrix(from).await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeLinkLayer(control) => self.probe_link_layer(control).await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeGatt(what) => self.probe_gatt(what).await,
            #[cfg(feature = "ble-probe")]
            Request::Restart(updater) => self.restart_chip(updater).await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeAdvertising => self.probe_advertising().await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeStop => self.probe_stop().await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeDrop(reason) => self.probe_drop(reason).await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeSnapshot => self.probe_snapshot().await,
            #[cfg(feature = "ble-probe")]
            Request::ProbeSecurity => self.ask_to_pair().await,
            Request::Hr(hr) => strap_request(self.shadow, self.uart, hr).await,
            Request::Pm5(hr) => pm5::request(self.shadow, self.uart, hr),
            #[cfg(feature = "ble-probe")]
            Request::ProbeRefuse(status) => {
                self.refuse_next = Some(status);
                self.uart.write_str("[ble] the core's next command goes unsent, answered with status ");
                self.uart.write_hex8(status);
                self.uart.write_line("");
            }
            #[cfg(feature = "ble-probe")]
            Request::ProbeAlarm => {
                self.storm = 64;
                self.uart.write_line("[ble] probe alarm: discoverability toggled 64 times as fast as the core asks");
            }
            #[cfg(feature = "ble-probe")]
            Request::ProbeLoseLink => {
                self.withhold_connection = true;
                self.uart.write_line("[ble] the next connection goes to the core as a lost read");
            }
            #[cfg(feature = "ble-probe")]
            Request::ProbeRefuseScan(status) => {
                self.refuse_scan = Some(status);
                self.uart.write_str("[ble] the next scan's start goes unsent, answered with status ");
                self.uart.write_hex8(status);
                self.uart.write_line("");
            }
        }
    }

    async fn version(&mut self) {
        if let Ok(r) = self.command(HCI_READ_LOCAL_VERSION, &[]).await {
            if r.len >= 8 {
                self.uart.write_str("[ble] HCI version ");
                self.uart.write_u32(u32::from(r.params[0]));
                self.uart.write_str(", LMP version ");
                self.uart.write_u32(u32::from(r.params[3]));
                self.uart.write_str(", manufacturer 0x");
                self.uart.write_hex8(r.params[5]);
                self.uart.write_hex8(r.params[4]);
                self.uart.write_line(" (0030 = ST)");
            }
        }
        if let Ok(r) = self.command(ACI_HAL_GET_FW_BUILD_NUMBER, &[]).await {
            if r.len >= 2 {
                self.uart.write_str("[ble] firmware build ");
                self.uart.write_u32(u32::from(u16::from_le_bytes([r.params[0], r.params[1]])));
                self.uart.write_line("");
            }
        }
    }

    /// Work raised by events.
    async fn deferred(&mut self) {
        if self.finish_transfer {
            self.finish_transfer = false;
            if let Some(session) = self.transfer.take() {
                // What queued while the mirror waited is stale; the result line must find room.
                let missed = self.outbox.discard();
                empty_out(|lines, held| lines.emptied(held || missed));
                if let Err(why) = crate::update::finish_app(self.flash, session).await {
                    crate::update::say_error(Target::Application, why);
                }
            }
        }
        if self.transfer.is_some() && self.last_data.elapsed() > TRANSFER_IDLE {
            if let Some(session) = self.transfer.take() {
                crate::update::abort(session);
            }
            crate::update::say_error(Target::Application, "no data for 5 s; transfer abandoned");
        }
        for slot in Slot::ALL {
            if self.centrals[slot.index()].as_mut().is_some_and(|c| c.identity.take_due()) {
                self.resolve_peer(slot).await;
            }
        }
        if let Some(link) = self.subscription.due(self.shadow.state()) {
            self.read_subscription(link).await;
        }
        if let Some(link) = self.changed.due(self.shadow.state(), |l| bond_of(&self.centrals, l)) {
            self.tell_changed(link).await;
        }
        if self.shadow.bonds_due() {
            self.list_bonds(Listed::Asked).await;
        }
        if let Some(link) = self.paired.take() {
            self.list_bonds(Listed::Paired(link)).await;
        }
        if core::mem::take(&mut self.check_bonds) {
            self.list_bonds(Listed::Disconnected).await;
        }
        if self.changed.settled(self.bonds.as_ref()) {
            crate::settings::told(gatt::fingerprint(&SERVER));
        }
        if let Some(link) = self.shadow.state().phones.wants_passkey().map(|l| l.link) {
            self.answer_passkey(link).await;
        }
    }

    /// The comparison's answer, for the core and the trace; whether it was asked.
    fn answer(&mut self, value: SixDigits, yes: bool) -> bool {
        let now = now_ms();
        trace::push(now, record::ANSWER, &record::encode_answer(value, yes));
        self.shadow.answer(now, value, yes)
    }

    /// The wearer opens pairing or closes it; the reply is the core's answer, which bonds decide too.
    fn pairing(&mut self, open: bool) {
        // Opening lets the connected phones go, the one sending an update among them.
        if open && self.transfer.is_some() {
            return self.uart.write_line("[ble] pairing not opened: an update is arriving over the air");
        }
        let now = now_ms();
        self.shadow.pairing(now, open);
        self.show();
        // A pairing is refused while the chip's bonds are unread (`room_for_bond`).
        let unread = self.bonds.is_none();
        match self.shadow.status(now).pairing {
            Admission::Locked if self.shadow.state().pairing.admits(now).is_none() => {
                self.uart.write_line("[ble] pairing closed: the bonds could not be read, so no central may connect");
            }
            Admission::Locked => self.uart.write_line("[ble] pairing closed: only bonded centrals may connect"),
            Admission::Open { .. } if unread => self.uart.write_line("[ble] pairing open: a central may connect, but none may pair until the bonds are read"),
            Admission::Open { left: None } => self.uart.write_line("[ble] pairing open: no bond is kept, so any central may connect and pair"),
            Admission::Open { left: Some(left) } => {
                let _ = writeln!(Text(self.uart), "[ble] pairing open for {} s: a central with no bond may connect and pair", left.0 / 1_000);
            }
        }
    }

    /// The bonds the chip keeps, for the core and the trace, where they differ from those told last
    /// or the core has none.
    fn tell_bonds(&mut self, bonds: Listing) {
        if self.told == Some(bonds) && self.shadow.state().pairing.read() {
            return;
        }
        self.told = Some(bonds);
        let now = now_ms();
        trace::push(now, record::BONDS, record::encode_bonds(Some(bonds.count()), &mut [0]));
        self.shadow.bonds(now, bonds.count());
    }

    /// `link`'s pairing refused, for the core and the trace.
    fn refuse(&mut self, link: ConnHandle) {
        let now = now_ms();
        trace::push(now, record::REFUSE, &record::encode_link(link));
        self.shadow.refuse_pairing(now, link);
    }

    #[cfg(feature = "ble-probe")]
    async fn ask_to_pair(&mut self) {
        let Some(link) = self.console_link().filter(|_| !self.console_secure()) else { return };
        self.testing(true);
        let asked = self.submit(Op::RequestSecurity(link)).await;
        self.testing(false);
        match asked {
            Ok(r) if r.status.is_success() => self.uart.write_line("[ble] link still unencrypted: asked the central to pair"),
            Ok(r) => {
                self.uart.write_str("[ble] security request refused, status ");
                self.uart.write_hex8(r.status.into_inner());
                self.uart.write_line("");
            }
            Err(why) => {
                self.uart.write_str("[ble] security request: ");
                self.uart.write_line(why);
            }
        }
    }

    /// Bring the chip up, and again if it restarts meanwhile; whether it is up.
    async fn start(&mut self) -> bool {
        // The straps chosen stay chosen across a start.
        let goals = Goals { peripherals: self.shadow.goals().peripherals, ..shadow_goals() };
        self.shadow.set_goals(now_ms(), goals);
        // The start this bring-up answers.
        let _ = self.shadow.chip_action();
        self.bring_up().await;
        let started = self.recover().await;
        if started && picker::is_open() { self.picker_scan(); }
        started
    }

    /// The radio off as the shadow's core takes it, everything it still holds judged, and a
    /// snapshot it asked for of this chip dropped.
    fn shadow_off(&mut self) {
        let now = now_ms();
        trace::push(now, record::RADIO, &record::encode_flag(false));
        self.shadow.radio(now, false);
        self.shadow.finish();
        let _ = self.shadow.take_snapshot();
    }

    /// Bring the chip up again after a bring-up that stopped short or a restart of its own, as
    /// the core asks, until it is up or the core gives up on it; whether it is up.
    async fn recover(&mut self) -> bool {
        pm5::clear();
        loop {
            let now = now_ms();
            let recovery = self.shadow.recover(now, self.shown.is_some(), self.chip.restarted());
            if let Recovery::Start { failed: true } | Recovery::GaveUp { failed: true } = recovery {
                trace::push(now, record::START_FAILED, &[]);
            }
            match recovery {
                Recovery::Up => return true,
                Recovery::GaveUp { .. } => {
                    self.uart.write_line("[ble] the core gave up on the chip for now");
                    return false;
                }
                Recovery::Start { .. } => {
                    self.uart.write_line("[ble] the core starts the chip again");
                    self.bring_up().await;
                }
            }
        }
    }

    /// The chip held after the core gave up on it, until the core tries again by itself, the
    /// user asks (`ble on`), or the radio is turned off (`ble off`, or Select on the page);
    /// whether to try.
    async fn faulted(&mut self) -> bool {
        loop {
            let retry = self.shadow.retry_at();
            RETRY_AT_S.store(retry.map_or(0, |t| u32::try_from(t.0 / 1_000).unwrap_or(u32::MAX).max(1)), Ordering::Relaxed);
            redraw();
            // The first tick at which `now_ms` reaches it, as `due` rounds.
            let timer = async {
                match retry {
                    Some(t) => Timer::at(Instant::from_ticks((t.0 * embassy_time::TICK_HZ).div_ceil(1000))).await,
                    None => core::future::pending::<()>().await,
                }
            };
            match select(REQUESTS.receive(), timer).await {
                Either::First(Request::On) => {
                    let now = now_ms();
                    trace::push(now, record::RETRY, &[]);
                    self.shadow.retry_radio(now);
                    return true;
                }
                Either::First(Request::Off) => return false,
                Either::First(Request::Status) => {
                    self.shadow.advance(now_ms());
                    write_status_line(self.uart, &self.shadow.status(now_ms()));
                }
                Either::First(Request::PickerScan) => picker::ended(true),
                Either::First(request) => {
                    sensor_request_down(self.shadow, self.uart, request).await;
                    self.uart.write_line("[ble] the chip is held after a fault: `ble on` tries again now, `ble off` or Select turns it off");
                }
                Either::Second(()) => self.shadow.advance(now_ms()),
            }
            // Advancing the core may have reached the time it tries again by itself.
            if self.shadow.retry_at().is_none() {
                return true;
            }
        }
    }

    /// The driver's start.
    async fn bring_up(&mut self) {
        self.shown = Some(Radio::Starting);
        self.show();
        {
            let now = now_ms();
            trace::push(now, record::RESET, &[]);
            trace::push(now, record::MODE, &record::encode_flag(true));
            self.shadow.resetting();
        }
        self.boot = None;
        let addr = address_from_uid();
        let setup = Setup {
            address: addr,
            tx_power: TX_POWER,
            event_mask: EVENT_MASK,
            name: DEVICE_NAME.as_bytes(),
            name_room: GAP_NAME_LEN,
            // The console shows the number; `ble yes` answers.
            io_capability: io_capability::DISPLAY_YES_NO,
            pairing: bonds::PAIRING,
        };
        let mut start = Start::new(&SERVER, setup);
        let mut packet = [0u8; transport::MAX_READ];
        let mut central = false;
        let handles = loop {
            let Some(note) = self.chip.starting(&mut start, &mut packet).await else { return };
            match note {
                Starting::Got(got) => self.got(&packet, got),
                Starting::Sending(c) => self.shadow_command(c.opcode, c.params()),
                Starting::Silent => self.uart.write_line("[ble] no sign of life after reset (no module, or not ST's firmware)"),
                Starting::Booted => {
                    if self.boot == Some(Boot::InUpdater) {
                        return self.fail("reset: the chip came up in its updater");
                    }
                    for (slot, b) in ADDRESS.iter().zip(addr.iter()) {
                        slot.store(*b, Ordering::Relaxed);
                    }
                }
                Starting::GapRefused { roles, status } => {
                    self.uart.write_str("[ble] GAP init refused roles ");
                    self.uart.write_hex8(roles);
                    self.uart.write_str(", status ");
                    self.uart.write_hex8(status);
                    self.uart.write_line("");
                }
                Starting::GapUnanswered { why } => {
                    self.uart.write_str("[ble] GAP init: ");
                    self.uart.write_line(unanswered(why));
                }
                Starting::Roles { central: c } => {
                    central = c;
                    self.scanner.started(c);
                }
                Starting::Failed(step) => return self.failed(step),
                Starting::Up(handles) => break handles,
            }
        };
        if handles.get(server::RX).is_none() || handles.get(server::TX).is_none() {
            return self.fail("finding the console in the server");
        }
        #[cfg(feature = "ble-probe")]
        if PROBE_FAILED_STARTS.load(Ordering::Relaxed) > 0 {
            PROBE_FAILED_STARTS.fetch_sub(1, Ordering::Relaxed);
            return self.fail("a step `ble probe fail starts` failed");
        }
        self.chip.serve(handles);
        self.battery = server::Battery::default();
        self.uart.write_str("[ble] up: ST stack, address ");
        write_address(self.uart, bluenrg2::Address { kind: AddrKind::RANDOM, addr: BdAddr(addr) });
        self.uart.write_line(if central { ", peripheral and central" } else { ", peripheral only" });
        self.list_bonds(Listed::Asked).await;
        self.in_turns = None;
        self.shown = None;
        self.show();
    }

    /// The peers' writes the firmware checked, taken or refused.
    async fn answer_write(&mut self) {
        while let Some(op) = self.owed.iter_mut().find_map(Option::take) {
            let Some(c) = commands::command(&op, DEVICE_NAME, |_| None, self.chip.server()) else { continue };
            if !self.exchange(c.opcode, c.params()).await.is_ok_and(|r| r.status.is_success()) {
                self.uart.write_line("[ble] a write's answer was not taken; the peer will time out");
            }
        }
    }

    /// The clock set from a peer's Current Time or Local Time Information.
    fn time_asked(&mut self, ask: WriteAsk) {
        let answer = match server::time_set(ask.attr, ask.at, ask.data.as_slice()) {
            None => WriteAnswer::Refuse(gatt_values::current_time::Invalid::Field.att_error()),
            Some(Err(why)) => {
                let _ = writeln!(Text(self.uart), "[ble] a time refused: {why}");
                WriteAnswer::Refuse(why.att_error())
            }
            Some(Ok(server::TimeSet::Local(t))) => {
                let t = t.time;
                let civil = crate::rtc::Civil { year: t.year(), month: t.month(), day: t.day(), hour: t.hour(), minute: t.minute(), second: t.second() };
                match crate::rtc::set_local(crate::rtc::Source::Phone, civil) {
                    Ok(_) => {
                        // The phone says when the zone changes; a change kept here could be made twice.
                        if let Some(zone) = crate::rtc::zone().and_then(|z| crate::rtc::Zone::fixed(z.offset)) {
                            crate::rtc::set_zone(&zone);
                        }
                        self.uart.write_line("[ble] the clock set by a phone");
                        WriteAnswer::Take
                    }
                    Err(why) => {
                        self.uart.write_str("[ble] the clock not set: ");
                        self.uart.write_line(why);
                        WriteAnswer::Refuse(gatt_values::current_time::Invalid::Field.att_error())
                    }
                }
            }
            Some(Ok(server::TimeSet::Offset(minutes))) => match crate::rtc::Zone::fixed(i32::from(minutes)) {
                Some(zone) => {
                    crate::rtc::set_zone(&zone);
                    self.uart.write_line("[ble] the zone set by a phone");
                    crate::wake_display();
                    WriteAnswer::Take
                }
                None => WriteAnswer::Refuse(gatt_values::current_time::Invalid::Field.att_error()),
            },
        };
        match self.owed.iter_mut().find(|o| o.is_none()) {
            Some(slot) => *slot = Some(ask.answer(answer)),
            None => self.uart.write_line("[ble] more writes asked than links; one goes unanswered"),
        }
    }

    /// Battery Level to the charge [`battery`] was given.
    async fn battery_tick(&mut self) {
        let Some(level) = BATTERY.lock(|b| b.get()) else { return };
        let transfer = self.transfer();
        let Some(c) = self.chip.server().and_then(|h| self.battery.update(level, h, transfer)) else { return };
        if self.exchange(c.opcode, c.params()).await.is_ok_and(|r| r.status.is_success()) {
            self.battery.took(level);
        }
    }

    /// When the next console notification may go.
    fn console_at(&self) -> Instant {
        Instant::from_ticks(self.outbox.next_at(self.console_answered.as_ticks(), CONSOLE_PACE.as_ticks(), POOL_WAIT.as_ticks()))
    }

    /// When the next sync frame may go.
    fn sync_at(&self) -> Instant {
        Instant::from_ticks(self.sync.next_at(self.shadow.state(), self.sync_answered.as_ticks(), CONSOLE_PACE.as_ticks(), POOL_WAIT.as_ticks()))
    }

    /// File requests handed to [`files::serve`], and its answers handed back.
    fn files_tick(&mut self) {
        // Before an answer lets the phone's next request begin, whose list then has them.
        if files::CHANGED.swap(false, Ordering::Relaxed) {
            self.sync.files_changed(self.shadow.state());
        }
        while let Ok(answered) = files::ANSWERED.try_receive() {
            self.sync.reply(self.shadow.state(), answered);
        }
        if let Some(asked) = self.sync.take(self.shadow.state()) {
            if let Err(TrySendError::Full(asked)) = files::ASKED.try_send(asked) {
                self.sync.reply(self.shadow.state(), asked.refuse(ErrorCode::Busy));
            }
        }
    }

    /// The sync sessions' frames to their phones, while the chip takes them.
    async fn sync_tick(&mut self) {
        if self.transfer().quiet() || Instant::now() < self.sync_at() {
            return;
        }
        for _ in 0..SYNC_FRAMES_PER_PASS {
            let centrals = &self.centrals;
            let room = |link| notify_room(centrals.iter().flatten().find(|c| c.link == link).map(|c| c.mtu));
            let Some(f) = self.sync.frame(self.shadow.state(), room) else { return };
            let notify = Payload::new(f.value)
                .map(|value| Op::Notify(f.link, server::EVENTS, value))
                .and_then(|op| commands::command(&op, DEVICE_NAME, |_| None, self.chip.server()));
            let answer = match notify {
                Some(c) => self.exchange(c.opcode, c.params()).await.map(|r| r.status.into_inner()),
                None => Err(Unanswered::TooLong),
            };
            self.sync_answered = Instant::now();
            if !self.sync.sent(answer) {
                return;
            }
        }
    }

    /// Console output to a subscribed central, one notification per pass.
    async fn console_tick(&mut self) {
        if self.chip.server().is_none() {
            return;
        }
        if !MIRROR.load(Ordering::Relaxed) || self.transfer().quiet() || Instant::now() < self.console_at() {
            return;
        }
        let Some(link) = self.console_link() else { return };
        let most = notify_room(self.central(link).map(|c| c.mtu));
        let chunk = self.outbox.next(most, |buf| {
            let n = OUT.try_read(buf).unwrap_or(0);
            if n > 0 {
                room_opened();
            }
            n
        });
        if chunk.is_empty() {
            return;
        }
        let notify = Payload::new(chunk)
            .map(|value| Op::Notify(link, server::TX, value))
            .and_then(|op| commands::command(&op, DEVICE_NAME, |_| None, self.chip.server()));
        let answer = match notify {
            Some(c) => self.exchange(c.opcode, c.params()).await.map(|r| r.status.into_inner()),
            None => Err(Unanswered::TooLong),
        };
        let lost = self.outbox.sent(answer);
        self.console_answered = Instant::now();
        if lost {
            self.uart.write_line("[ble] a console notification was lost");
        }
    }

    /// The mirror runs while a central is subscribed over an encrypted link.
    fn set_mirror(&mut self) {
        let on = self.subscription.mirror(self.shadow.state());
        if on != MIRROR.swap(on, Ordering::Relaxed) {
            self.outbox.clear();
            clear_out();
            self.uart.write_line(if on {
                "[ble] console attached over the air; 'help' lists commands"
            } else {
                "[ble] console detached"
            });
        }
    }

    /// Bytes the central wrote to RX: one command per line, answered through the mirror, or
    /// the next piece of an image.
    fn console_bytes(&mut self, data: &[u8]) {
        if let Some(session) = self.transfer.as_mut() {
            self.last_data = Instant::now();
            if crate::update::feed(session, data) {
                self.finish_transfer = true;
            }
            return;
        }
        for &b in data {
            match b {
                b'\r' | b'\n' => self.run_line(),
                _ if self.line.1 < self.line.0.len() => {
                    self.line.0[self.line.1] = b;
                    self.line.1 += 1;
                }
                _ => {}
            }
        }
        // A write with no newline is a whole command too: nRF Connect's write dialog sends
        // none, and a terminal sends one line per write.
        self.run_line();
    }

    /// A transfer starts here and opening pairing is refused; any other command goes to the
    /// console's task.
    fn run_line(&mut self) {
        let (line, n) = core::mem::replace(&mut self.line, ([0; 192], 0));
        if n == 0 {
            return;
        }
        // Opening pairing lets this line's own link go, and pairing needs the watch in hand.
        if line[..n].trim_ascii() == b"ble pairing open" {
            return self.uart.write_line("[ble] pairing not opened: not over the air; hold Select on the Bluetooth page, or use USB");
        }
        match Transfer::read(&line[..n]) {
            Some(Transfer { target: Target::Application, len, crc }) => self.start_transfer(len, crc),
            Some(Transfer { target: Target::Loader, .. }) => crate::update::say_error(Target::Loader, "not over the air; USB only"),
            None => {
                if !crate::console::submit(&line[..n]) {
                    self.uart.write_line("[ble] command dropped: the queue is full");
                }
            }
        }
    }

    /// `update <len> <crc>` from the central: claim the staging buffer; the bytes that follow
    /// on RX feed it until complete.
    fn start_transfer(&mut self, len: u32, crc: u32) {
        let begun = crate::update::app_update_allowed(self.flash)
            .and_then(|()| crate::update::begin(Target::Application, len, crc));
        match begun {
            Ok(session) => {
                self.transfer = Some(session);
                self.last_data = Instant::now();
            }
            Err(why) => crate::update::say_error(Target::Application, why.as_str()),
        }
    }

    /// The line for the step a start stopped at.
    fn failed(&mut self, step: Step) {
        match step {
            Step::StaticRandomAddress => self.fail("static random address"),
            Step::PublicAddressSlot => self.fail("public address slot"),
            Step::TxPower => self.fail("TX power"),
            Step::EventMask => self.fail("event mask"),
            Step::DataLength => self.fail("data length"),
            Step::GattInit => self.fail("GATT init"),
            Step::GapInit => self.fail("GAP init"),
            Step::DeviceName => self.fail("device name"),
            Step::IoCapability => self.fail("IO capability"),
            Step::SecurityRequirements => self.fail("security requirements"),
            Step::Service(name) => self.fail_at(&["adding the ", name, " service"]),
            Step::Characteristic(name) => self.fail_at(&["adding a ", name, " characteristic"]),
            Step::Value(name) => self.fail_at(&["setting a ", name, " value"]),
        }
    }

    fn fail(&mut self, step: &str) {
        self.fail_at(&[step]);
    }

    fn fail_at(&mut self, step: &[&str]) {
        self.shown = Some(Radio::Failed);
        self.show();
        self.uart.write_str("[ble] start failed at ");
        for part in step {
            self.uart.write_str(part);
        }
        self.uart.write_line("");
    }

    /// The bonds as the chip lists them now, printed unless a disconnect changed nothing; any
    /// gone since the last read is named, with why.
    async fn list_bonds(&mut self, why: Listed) {
        let r = match self.command(ACI_GAP_GET_BONDED_DEVICES, &[]).await {
            Ok(r) if r.status.is_success() && r.len >= 1 => r,
            Ok(r) => return self.bonds_unread("the chip refused, status ", Some(r.status.into_inner())),
            Err(why) => return self.bonds_unread(why, None),
        };
        let params = &r.params[..r.len.min(r.params.len())];
        let now = Listing::new(params);
        let listed_before = self.bonds.replace(now);
        self.changed.listed(listed_before.as_ref(), &now);
        BONDED.store(params[0], Ordering::Relaxed);
        BONDED_READ.store(true, Ordering::Relaxed);
        self.tell_bonds(now);
        key_notice(|k| k.bonded(|addr| now.bond_at(addr).is_some()));
        redraw();
        for bond in listed_before.iter().flat_map(|b| b.dropped(&now)) {
            let _ = write!(Text(self.uart), "[ble] {bond}");
            self.uart.write_line("");
        }
        if why == Listed::Disconnected && listed_before == Some(now) {
            return;
        }
        let mut line = self.uart.lines();
        line.write_str("[ble] bonded devices: ");
        line.write_u32(u32::from(params[0]));
        for bond in bluenrg2::bonded_devices(params) {
            line.write_str(" ");
            line.write_str(console::address(bond).as_str());
        }
        line.write_line("");
        if params[0] > bonds::MOST {
            self.uart.write_str("[ble] more bonds than the ");
            self.uart.write_u32(u32::from(bonds::MOST));
            self.uart.write_line(" the chip keeps safely: a disconnect may drop the earliest; `ble forget <address>` some");
        }
        if let Listed::Paired(link) = why {
            if bonds::bond_kept(listed_before.as_ref(), &now, self.central(link).and_then(|c| c.identity.known())) {
                self.uart.write_line("[ble] bonded");
            }
        }
    }

    /// A read of the bonds that failed, for the core, the trace (a bonds record with no count) and
    /// the console.
    fn bonds_unread(&mut self, why: &str, status: Option<u8>) {
        let now = now_ms();
        trace::push(now, record::BONDS, record::encode_bonds(None, &mut [0]));
        self.shadow.bonds_unread(now);
        self.uart.write_str("[ble] the bonds could not be read: ");
        self.uart.write_str(why);
        if let Some(status) = status {
            self.uart.write_hex8(status);
        }
        let closed = self.shadow.state().pairing.admits(self.shadow.now()).is_none();
        self.uart.write_line(match (self.bonds.is_some(), closed) {
            (true, _) => "; those read before stand",
            (false, false) => "; until they are, no central may pair",
            (false, true) => "; until they are, no central may pair, and none may connect unless pairing is opened",
        });
    }

    /// Whether a pairing with the central on `link` keeps the bonds within [`bonds::MOST`]; no
    /// while they are unread.
    fn room_for_bond(&self, link: ConnHandle) -> bool {
        self.bonds.is_some_and(|b| b.room_for(self.central(link).and_then(|c| c.identity.known())))
    }

    /// Reads back the subscription the chip restored from the bond on the console's encrypted link.
    async fn read_subscription(&mut self, link: ConnHandle) {
        let read = match self.read_config(link).await {
            Ok(r) if r.status.is_success() => gatt::config_read(&r.params[..r.len]).ok_or("not a descriptor's value"),
            Ok(_) => Err("refused"),
            Err(why) => Err(why),
        };
        if let Err(why) = read {
            self.uart.write_str("[ble] the console's subscription could not be read: ");
            self.uart.write_line(why);
        }
        self.subscription.read(self.shadow.state(), link, read.ok());
        self.set_mirror();
    }

    async fn tell_changed(&mut self, link: ConnHandle) {
        let Some(c) = gatt::service_changed(link) else { return };
        if !self.command(c.opcode, c.params()).await.is_ok_and(|r| r.status.is_success()) {
            return self.uart.write_line("[ble] Service Changed not indicated");
        }
        self.changed.sent(self.shadow.state(), link);
        self.uart.write_line("[ble] Service Changed indicated: a new GATT table");
    }

    /// `link`'s part of TX's configuration descriptor, found among the chip's links.
    async fn read_config(&mut self, link: ConnHandle) -> Result<Reply, &'static str> {
        let r = self.command(bluenrg2::opcode::ACI_HAL_GET_LINK_STATUS, &[]).await?;
        let links = bluenrg2::hal::LinkStatus::decode(&r.params[..r.len]).filter(|_| r.status.is_success()).ok_or("the links could not be read")?;
        let Some(h) = self.chip.server() else { return Err("no server") };
        let c = gatt::read_config(h, server::TX, &links, link).ok_or("the link is not among the chip's")?;
        self.command(c.opcode, c.params()).await
    }

    /// The bond whose key resolves the private address of the central at `slot`, if any, so that
    /// its pairing again is not taken for a new central's.
    async fn resolve_peer(&mut self, slot: Slot) {
        let Some((link, peer)) = self.centrals[slot.index()].map(|c| (c.link, c.peer)) else { return };
        let r = match self.command(bonds::RESOLVE_PRIVATE_ADDR, peer.addr.raw()).await {
            Ok(r) => r,
            Err(why) => {
                self.uart.write_str("[ble] the central's private address: ");
                return self.uart.write_line(why);
            }
        };
        if !r.status.is_success() || r.len < 6 {
            self.uart.write_str("[ble] the central's private address resolves to no bond, status ");
            self.uart.write_hex8(r.status.into_inner());
            return self.uart.write_line("");
        }
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&r.params[..6]);
        let identity = self.bonds.and_then(|b| b.bond_at(BdAddr(addr)));
        // Still the same link.
        let Some(c) = self.centrals[slot.index()].as_mut().filter(|c| (c.link, c.peer) == (link, peer)) else { return };
        if let Some(bond) = identity {
            c.identity.resolved(bond);
        }
        self.uart.write_str("[ble] the central's private address resolves to ");
        if let Some(bond) = identity {
            self.uart.write_str("the bond of ");
            write_address(self.uart, bond);
            self.uart.write_line("");
        } else {
            write_address(self.uart, bluenrg2::Address { kind: AddrKind::PUBLIC, addr: BdAddr(addr) });
            self.uart.write_line(", not listed");
        }
    }

    fn refuse_pairing(&mut self) {
        if self.bonds.is_none() {
            // Read again, for the next try.
            self.check_bonds = true;
            return self.uart.write_line("[ble] pairing refused: the bonds could not be read; pair again");
        }
        self.uart.write_str("[ble] pairing refused: ");
        self.uart.write_u32(u32::from(bonds::MOST));
        self.uart.write_line(" bonds already, the most the chip keeps safely; `ble forget <address>` one (`ble bonds` lists them), then pair again");
    }

    /// `ble forget <address>`, then the bonds left.
    async fn forget_one(&mut self, addr: bluenrg2::Address) {
        let Ok(r) = self.command(ACI_GAP_GET_BONDED_DEVICES, &[]).await else {
            return self.uart.write_line("[ble] forget: the bonded devices could not be read");
        };
        let params = &r.params[..r.len.min(r.params.len())];
        let found = bonds::forget(params, addr);
        if found != bonds::Forget::Bond {
            self.uart.write_str("[ble] forget: not bonded: ");
            write_address(self.uart, addr);
            if let bonds::Forget::OtherType(bond) = found {
                self.uart.write_str("; bonded as ");
                write_address(self.uart, bond);
            }
            return self.uart.write_line("");
        }
        let another = |c: &Central| c.identity.known().is_some_and(|peer| bonds::another_bond(params, addr, peer));
        let end = self.centrals.map(|c| c.filter(|c| !another(c)).map(|c| c.link));
        let mut p = [0u8; 7];
        p[0] = addr.kind.as_raw();
        p[1..].copy_from_slice(addr.addr.raw());
        match self.command(ACI_GAP_REMOVE_BONDED_DEVICE, &p).await {
            Ok(r) if r.status.is_success() => {
                self.uart.write_str("[ble] forgot ");
                write_address(self.uart, addr);
                self.uart.write_line("; forget the watch on that central too");
                self.bonds = self.bonds.map(|b| b.without(addr));
                for link in end.into_iter().flatten() {
                    self.end_forgotten_link(link).await;
                }
                self.list_bonds(Listed::Asked).await;
            }
            Ok(r) => {
                self.uart.write_str("[ble] forget: the chip refused, status ");
                self.uart.write_hex8(r.status.into_inner());
                self.uart.write_line(if r.status == bluenrg2::BleStatus::UNKNOWN_HCI_COMMAND { " (its stack has no single-bond removal)" } else { "" });
            }
            Err(e) => {
                self.uart.write_str("[ble] forget: ");
                self.uart.write_line(e);
            }
        }
    }

    /// `link` ended: its encryption would otherwise keep the console and updates open to a
    /// central no longer bonded.
    async fn end_forgotten_link(&mut self, link: ConnHandle) {
        self.terminate(link).await;
        self.uart.write_line("[ble] link ended: not shown to be another bond's");
    }

    /// `ble disconnect`: the console's link ended.
    async fn disconnect(&mut self) {
        match self.console_link() {
            Some(link) => self.terminate(link).await,
            None => self.uart.write_line("[ble] disconnect: not connected"),
        }
    }

    async fn terminate(&mut self, link: ConnHandle) {
        let now = now_ms();
        trace::push(now, record::DISCONNECT, &[]);
        self.shadow.operator_disconnect(now);
        let _ = self.submit(Op::Disconnect(link, DisconnectReason::RemoteUserTerminatedConn)).await;
    }

    /// A random six-digit passkey from the controller's own generator, for the core to give the
    /// stack and show for the central to type.
    async fn answer_passkey(&mut self, link: ConnHandle) {
        if !self.room_for_bond(link) {
            self.refuse_pairing();
            return self.refuse(link);
        }
        let key = match self.command(HCI_LE_RAND, &[]).await {
            Ok(r) if r.len >= 4 => SixDigits::from_low_digits(u32::from_le_bytes([r.params[0], r.params[1], r.params[2], r.params[3]])),
            _ => {
                self.uart.write_line("[ble] passkey request but no random number; pairing will fail");
                return self.refuse(link);
            }
        };
        let now = now_ms();
        trace::push(now, record::PASSKEY, &record::encode_passkey(link, key));
        if !self.shadow.passkey(now, link, key) {
            self.uart.write_line("[ble] passkey ready after its pairing ended; not given");
        }
    }

    /// Send a command and wait for its Command Complete (or Command Status), handling every
    /// other event that arrives meanwhile.
    async fn command(&mut self, opcode: u16, params: &[u8]) -> Result<Reply, &'static str> {
        self.exchange(opcode, params).await.map_err(unanswered)
    }

    async fn exchange(&mut self, opcode: u16, params: &[u8]) -> Result<Reply, Unanswered> {
        if self.chip.restarted() {
            return Err(Unanswered::Restarted);
        }
        self.shadow_command(opcode, params);
        self.chip.send(opcode, params).await?;
        while self.chip.awaiting().await {
            self.packets().await;
        }
        self.chip.reply()
    }

    /// A probe's answer to a command it keeps from the chip, traced and shadowed as if the chip
    /// had sent it.
    #[cfg(feature = "ble-probe")]
    fn refused(&mut self, opcode: u16, params: &[u8], status: u8) -> Reply {
        let mut packet = [0u8; bluenrg2::MAX_COMMAND];
        let now = now_ms();
        if let Some(n) = bluenrg2::command(opcode, &[params], &mut packet) {
            trace::push(now, record::COMMAND, &packet[..n]);
        }
        self.shadow.command(now, opcode, params);
        let status = bluenrg2::BleStatus::new(status);
        let answer = bluenrg2::command_status(opcode, status);
        trace::push(now, record::EVENT, &answer);
        self.shadow.event(now, &answer);
        Reply { status, params: [0; bluenrg2::RETURN_PARAMS_MAX], len: 0 }
    }

    /// `op` sent as its command, the driver told how it was answered.
    async fn submit(&mut self, op: Op) -> Result<Reply, &'static str> {
        self.settled(op).await.0
    }

    /// [`Link::submit`], with what the driver made of the answer.
    async fn settled(&mut self, op: Op) -> (Result<Reply, &'static str>, Result<wrist_ble::OpId, Failure>) {
        let Some(c) = commands::command_for(&op, DEVICE_NAME, self.chip.translator()) else {
            return (Err("not sent: no command carries it out"), Err(Failure { kind: FailureKind::Unknown, native: 0 }));
        };
        let reply = self.exchange(c.opcode, c.params()).await;
        let taken = self.chip.settle(&op, &reply);
        (reply.map_err(unanswered), taken)
    }

    /// The driver's snapshot for the core, which asks for one after lost events.
    async fn resync(&mut self) {
        if !self.shadow.take_snapshot() {
            return;
        }
        let mut snap = Snap::default();
        let mut packet = [0u8; transport::MAX_READ];
        while let Some(note) = self.chip.snapshotting(&mut snap, &mut packet).await {
            match note {
                Snapping::Got(got) => self.got(&packet, got),
                Snapping::Sending(c) => self.shadow_command(c.opcode, c.params()),
                Snapping::Taken(r) => {
                    match &r {
                        Ok(s) => {
                            self.uart.write_str("[ble] resynced: links ");
                            self.uart.write_u32(u32::try_from(s.links.iter().flatten().count()).unwrap_or(u32::MAX));
                            self.uart.write_line(if s.advertising { ", advertising" } else { ", not advertising" });
                        }
                        Err(_) => self.uart.write_line("[ble] resync: the chip gave no snapshot"),
                    }
                    let now = now_ms();
                    trace::snapshot(now, r.as_ref().ok());
                    self.shadow.snapshotted(now, r);
                }
            }
        }
    }

    /// The core's operations carried out, each answered at its reply's place among the chip's
    /// packets; the rest wait for the next pass.
    async fn drive(&mut self) {
        for _ in 0..ISSUED_PER_PASS {
            let Some(op) = self.shadow.issue() else { return };
            if op == Op::Bonds(BondOp::Resolve) {
                // As the chip has them now: events it lost may have changed them since the last listing.
                let why = self.paired.take().map_or(Listed::Disconnected, Listed::Paired);
                self.list_bonds(why).await;
                let reply = self.resolve_bonds().await;
                let taken = self.chip.settle(&op, &reply);
                self.shadow.submitted(now_ms(), taken);
                self.packets().await;
                continue;
            }
            let Some(c) = commands::command_for(&op, DEVICE_NAME, self.chip.translator()) else {
                self.shadow.submitted(now_ms(), Err(Failure { kind: FailureKind::Unknown, native: 0 }));
                continue;
            };
            let reply = self.answered(c.opcode, c.params()).await;
            let taken = self.chip.settle(&op, &reply);
            self.shadow.submitted(now_ms(), taken);
            self.show();
            self.issued(&op, reply.as_ref().map(|r| r.status.into_inner()).map_err(|why| unanswered(*why)), taken);
            if let (Op::Advertise(Some(a)), Ok(_)) = (op, taken) {
                if a.filters() {
                    self.data_on_air().await;
                }
            }
            // The rest of the drain the reply came in, and what the driver ended meanwhile.
            self.packets().await;
        }
    }

    /// [`BondOp::Resolve`]'s commands sent until one is refused, the console told each one's
    /// status; the last reply is the operation's.
    async fn resolve_bonds(&mut self) -> Result<Reply, Unanswered> {
        let bonds = self.bonds.unwrap_or(Listing::EMPTY);
        let mut last = Err(Unanswered::NotTaken);
        for (name, c) in commands::resolving(&bonds) {
            last = self.answered(c.opcode, c.params()).await;
            self.uart.write_str("[ble] private addresses, ");
            self.uart.write_str(name);
            match &last {
                Ok(r) => {
                    self.uart.write_str(": status ");
                    self.uart.write_hex8(r.status.into_inner());
                    self.uart.write_line("");
                }
                Err(why) => {
                    self.uart.write_str(": ");
                    self.uart.write_line(unanswered(*why));
                }
            }
            if !matches!(&last, Ok(r) if r.status.is_success()) {
                self.uart.write_line("[ble] private addresses not set; bonded centrals are still taken from their identity addresses");
                break;
            }
        }
        last
    }

    /// [`Admits::Bonded`] advertising starts with no data: the name and the sync service's UUID
    /// are added after it.
    async fn data_on_air(&mut self) {
        let c = commands::data_on_air(DEVICE_NAME);
        let status = self.answered(c.opcode, c.params()).await.map(|r| r.status.into_inner());
        if self.in_turns.is_some() && status == Ok(0) {
            return;
        }
        self.uart.write_str("[ble] name and service on air: ");
        match status {
            Ok(0) => self.uart.write_line("ok"),
            Ok(s) => {
                self.uart.write_str("refused ");
                write_hex(self.uart, &[s]);
                self.uart.write_line("");
            }
            Err(why) => self.uart.write_line(unanswered(why)),
        }
    }

    /// [`Link::exchange`], handing out the chip's packets only up to the reply.
    async fn answered(&mut self, opcode: u16, params: &[u8]) -> Result<Reply, Unanswered> {
        if self.chip.restarted() {
            return Err(Unanswered::Restarted);
        }
        #[cfg(feature = "ble-probe")]
        {
            let scan = opcode == bluenrg2::opcode::ACI_GAP_START_GENERAL_DISCOVERY_PROC;
            if let Some(status) = self.refuse_next.take().or_else(|| self.refuse_scan.take_if(|_| scan)) {
                return Ok(self.refused(opcode, params, status));
            }
        }
        self.shadow_command(opcode, params);
        self.chip.send(opcode, params).await?;
        let mut packet = [0u8; transport::MAX_READ];
        while self.chip.awaiting().await {
            while !self.chip.replied() {
                let Some(got) = self.chip.next(&mut packet).await else { break };
                self.got(&packet, got);
            }
        }
        self.chip.reply()
    }

    /// The console line for the core's operation.
    fn issued(&mut self, op: &Op, status: Result<u8, &'static str>, taken: Result<wrist_ble::OpId, Failure>) {
        match (*op, status) {
            (Op::Advertise(Some(a)), Ok(0)) => {
                let turns = self.shadow.takes_turns(now_ms()).then_some(a.interval);
                if turns.is_some() && self.in_turns == turns {
                    return;
                }
                self.in_turns = turns;
                self.uart.write_str(match a.admits {
                    _ if turns.is_some() => "[ble] advertising as UNA in turns, to the central that left and to bonded centrals, every ",
                    Some(Admits::Anyone) => "[ble] advertising as UNA every ",
                    Some(Admits::Bonded | Admits::One(_)) => "[ble] advertising as UNA to bonded centrals every ",
                    None => "[ble] advertising, taking no connection, every ",
                });
                self.uart.write_u32(a.interval.min().as_millis());
                self.uart.write_line(" ms");
            }
            (Op::Advertise(Some(_)), Ok(s)) => {
                self.uart.write_str("[ble] advertising refused, status ");
                self.uart.write_hex8(s);
                self.uart.write_line("");
            }
            (Op::Advertise(Some(_)), Err(why)) => {
                self.uart.write_str("[ble] advertising: ");
                self.uart.write_line(why);
            }
            (Op::UpdateParams(..), Ok(0)) => {}
            (Op::UpdateParams(l, _), Ok(_)) if self.is_phone(l) && matches!(taken, Err(Failure { kind: FailureKind::Busy, .. })) => {
                self.uart.write_line("[ble] interval request held: the central has yet to answer the one before");
            }
            (Op::UpdateParams(..), Ok(s)) => {
                self.uart.write_str("[ble] interval request refused, status ");
                self.uart.write_hex8(s);
                self.uart.write_line("");
            }
            (Op::UpdateParams(..), Err(why)) => {
                self.uart.write_str("[ble] interval request: ");
                self.uart.write_line(why);
            }
            (Op::RequestSecurity(_), Ok(0)) => self.uart.write_line("[ble] link still unencrypted: asked the central to pair"),
            (Op::RequestSecurity(_), Ok(s)) => {
                self.uart.write_str("[ble] security request refused, status ");
                self.uart.write_hex8(s);
                self.uart.write_line("");
            }
            (Op::RequestSecurity(_), Err(why)) => {
                self.uart.write_str("[ble] security request: ");
                self.uart.write_line(why);
            }
            (Op::AllowRebond(_), _) => self.uart.write_line("[ble] the central lost its bond; allowing it to pair again"),
            (Op::AnswerParamRequest(l, Some(p)), Ok(s)) => {
                self.uart.write_str("[ble] accepted the peripheral's request for new parameters on link 0x");
                l.raw().to_be_bytes().into_iter().for_each(|b| self.uart.write_hex8(b));
                let _ = write!(Text(self.uart), ", as it runs at {}; status ", console::interval(p.interval));
                self.uart.write_hex8(s);
                self.uart.write_line("");
            }
            (Op::Scan(p), status) => self.scan_issued(p, status),
            (Op::ConfirmNumeric(_, yes), Ok(0)) => self.uart.write_line(if yes { "[ble] comparison confirmed" } else { "[ble] comparison rejected" }),
            (Op::Bonds(BondOp::Admit), Ok(0)) => self.uart.write_line("[ble] taking bonded centrals only"),
            (Op::Bonds(BondOp::Admit), Ok(s)) => {
                self.uart.write_str("[ble] whitelist refused, status ");
                self.uart.write_hex8(s);
                self.uart.write_line("");
            }
            (Op::Bonds(BondOp::Admit), Err(why)) => {
                self.uart.write_str("[ble] whitelist: ");
                self.uart.write_line(why);
            }
            (Op::ConfirmNumeric(..), Ok(s)) => {
                self.uart.write_str("[ble] comparison answer refused, status ");
                self.uart.write_hex8(s);
                self.uart.write_line("");
            }
            (Op::ConfirmNumeric(..), Err(why)) => {
                self.uart.write_str("[ble] comparison answer: ");
                self.uart.write_line(why);
            }
            _ => {}
        }
    }

    /// The core's word on a chip that is up: a start is a restart, a hold the radio's end (false).
    async fn core_chip(&mut self) -> bool {
        match self.shadow.chip_action() {
            Some(Action::Start(id)) if self.shadow.state().chip.starting() == Some(id) => {
                CORE_RESTARTS.fetch_add(1, Ordering::Relaxed);
                self.uart.write_line("[ble] the core restarts the chip");
                self.chip_gone();
                self.bring_up().await;
                self.recover().await
            }
            Some(Action::Hold) => {
                self.uart.write_line("[ble] the core gave up on the chip");
                false
            }
            _ => true,
        }
    }

    /// A command the driver is about to write, given to the shadow at the time its record carries.
    fn shadow_command(&mut self, opcode: u16, params: &[u8]) {
        let now = now_ms();
        trace::command_at(now);
        self.shadow.command(now, opcode, params);
    }

    /// The chip lent to the selftest or a probe, or given back (`on` false): meanwhile the core is
    /// told only links, then takes a snapshot.
    fn testing(&mut self, on: bool) {
        let now = now_ms();
        trace::push(now, record::SELFTEST, &record::encode_flag(on));
        self.shadow.testing(now, on);
    }

    /// Discoverability as the core's goal.
    #[cfg(feature = "ble-probe")]
    fn want_discoverable(&mut self, on: bool) {
        let g = self.shadow.goals();
        let goals = Goals { phone: PhoneGoal { discoverable: on, ..g.phone }, ..g };
        self.shadow.set_goals(now_ms(), goals);
    }

    /// The radio and the phones' links as the core's record has them, for the `ble` line and the
    /// page, and each link's own state here kept to it.
    fn show(&mut self) {
        let mut changed = false;
        for slot in Slot::ALL {
            let held = self.shadow.state().phones.at(slot).map(Central::new);
            let kept = &mut self.centrals[slot.index()];
            if held.map(|c| (c.link, c.since)) != kept.map(|c| (c.link, c.since)) {
                *kept = held;
                changed = true;
                if held.is_some() {
                    // No request here: one crossing the central's own encryption start ended a
                    // bonded macOS central's link (HARDWARE.md).
                    self.in_turns = None;
                    self.uart.write_line("[ble] connected");
                }
            }
        }
        let console = self.console_link();
        if console != self.console {
            self.console = console;
            self.console_gone();
            self.outbox = Outbox::default();
        }
        if changed {
            // What the page shows of the old link, its pairing's digits too, goes with it now.
            let now = now_ms();
            shown(&self.shadow.status(now), now);
        }
        if self.encrypted() && !PROVEN.swap(true, Ordering::Relaxed) {
            PROVEN_NOW.signal(());
        }
        self.set_mirror();
        FILTERS.store(self.shadow.state().radio.advertising.is_some_and(|a| a.bonded_only()), Ordering::Relaxed);
        set_state(self.shown.unwrap_or_else(|| Radio::of(self.shadow.state())) as u8);
        let params = console.and_then(|l| self.shadow.phone_params(l));
        INTERVAL.store(params.map_or(0, |p| p.interval.as_u16()), Ordering::Relaxed);
        LATENCY.store(params.map_or(0, |p| p.latency), Ordering::Relaxed);
    }

    /// Whether `ble probe alarm` has changes still to make.
    #[cfg_attr(not(feature = "ble-probe"), allow(clippy::unused_self))]
    fn storming(&self) -> bool {
        #[cfg(feature = "ble-probe")]
        return self.storm > 0;
        #[cfg(not(feature = "ble-probe"))]
        false
    }

    /// A status line for the core's status as the task lets the radio go, if it has changed.
    fn last_status(&mut self) {
        let now = now_ms();
        let s = self.shadow.status(now);
        if self.status_log.last(now, &s) {
            write_status_line(self.uart, &s);
        }
        shown(&s, now);
    }

    /// The core's counters and the radio onto the `ble` line, and a status line, and one for a
    /// person for each peripheral, when it has changed.
    fn publish(&mut self) {
        self.show();
        let now = now_ms();
        let s = self.shadow.status(now);
        self.picker_follow(&s);
        TALLY.lock(|t| t.set(Maybe::Full(self.shadow.core_tally())));
        let was = page_phone().ask();
        shown(&s, now);
        if let Some(ask) = s.phone.ask().filter(|&a| was != Some(a)) {
            self.asked(ask);
        }
        if self.status_log.due(now, &s) {
            write_status_line(self.uart, &s);
        }
        for (due, p) in self.peer_log.due(now, &s).into_iter().zip(&s.peers) {
            if let (true, Some(p)) = (due, p) {
                write_peer_line(self.uart, p);
            }
        }
        let c = self.shadow.counters();
        for (slot, v) in [
            (&CORE_ASKED, c.submitted),
            (&CORE_REFUSED, c.refused),
            (&CORE_FAILED, c.failed),
            (&CORE_TIMED_OUT, c.timed_out),
            (&CORE_REASKS, c.reasks),
            (&CORE_DIVERGENCES, c.divergences),
            (&CORE_BUSY_SPENT, c.busy_spent),
            (&CORE_DROPPED, c.dropped),
        ] {
            slot.store(v, Ordering::Relaxed);
        }
    }

    /// Every event waiting.
    async fn drain(&mut self) {
        self.chip.drain();
        self.packets().await;
    }

    /// What the drain under way hands out, each in turn.
    async fn packets(&mut self) {
        let mut packet = [0u8; transport::MAX_READ];
        while let Some(got) = self.chip.next(&mut packet).await {
            self.got(&packet, got);
        }
    }

    /// One thing a drain handed out, its bytes in `packet`, and the radio as it leaves the core.
    fn got(&mut self, packet: &[u8; transport::MAX_READ], got: Got) {
        self.take(packet, got);
        self.show();
    }

    fn take(&mut self, packet: &[u8; transport::MAX_READ], got: Got) {
        #[cfg(feature = "ble-probe")]
        if self.withhold_connection && matches!(got, Got::Packet { event: Some(RadioEvent::LinkUp { .. }), .. }) {
            self.withhold_connection = false;
            self.uart.write_line("[ble] probe: a connection withheld from the core, a lost read reported");
            if let Got::Packet { len, event } = got {
                self.check_bonds = true;
                self.lost_read();
                return self.handle(&packet[..len], event);
            }
        }
        match got {
            Got::Packet { len, .. } => {
                let now = now_ms();
                trace::push(now, record::EVENT, &packet[..len]);
                self.shadow.event(now, &packet[..len]);
            }
            Got::Boot { len, .. } => {
                let now = now_ms();
                trace::push(now, record::BOOT, &packet[..len]);
                self.shadow.boot(now, &packet[..len]);
            }
            Got::Unreadable { .. } | Got::Event(_) => {}
        }
        if let (Got::Packet { len, .. } | Got::Boot { len, .. }, Some(t)) = (got, self.test.as_mut()) {
            t.saw(&packet[..len]);
        }
        // A link's end or a pairing may be among them; a link still up is the same central's, as no
        // handle is reused within a boot (HARDWARE.md).
        self.check_bonds |= got.lost();
        match got {
            Got::Packet { len, event } => self.handle(&packet[..len], event),
            Got::Boot { reason, .. } => self.initialized(true, reason.unwrap_or(BootReason::new(0))),
            Got::Unreadable { header, first } => {
                if first {
                    self.uart.write_str("[ble] headers unreadable with IRQ high, last ");
                    write_hex(self.uart, &header);
                    self.uart.write_line("; backing off to one read per 500 ms");
                }
            }
            Got::Event(RadioEvent::EventsLost(_)) => {
                self.uart.write_line("[ble] the driver lost events");
                self.lost_read();
            }
            Got::Event(e) => self.shadow.reported(now_ms(), e),
        }
    }

    /// The driver's lost read, for the core and the trace.
    fn lost_read(&mut self) {
        let now = now_ms();
        trace::push(now, record::LOST, &[]);
        self.shadow.reported(now, RadioEvent::EventsLost(Lost::Driver));
        self.subscription.saw(self.shadow.state(), &RadioEvent::EventsLost(Lost::Driver));
    }

    /// One packet from the chip: capture a reply, act on an event.
    #[allow(clippy::too_many_lines, reason = "every event named")]
    fn handle(&mut self, p: &[u8], event: Option<RadioEvent>) {
        if let Some(RadioEvent::LinkDown { link, .. }) = event {
            pm5::disconnected(link);
        }
        #[cfg(feature = "ble-probe")]
        self.update_seen.saw(self.matrix_handle, p);
        #[warn(clippy::wildcard_enum_match_arm)]
        if let Some(e) = event {
            self.subscription.saw(self.shadow.state(), &e);
            let uart = self.uart;
            self.sync.saw(self.shadow.state(), Instant::now().as_ticks(), &e, |_| uart.write_line("[ble] sync: a frame or message thrown away"));
            // The console is the phone's, and one central's at a time.
            if let Some(link) = server::console_use(&e) {
                if !self.is_phone(link) {
                    return strap_said(self.uart, link, "used the console's service, which is the phone's; ignored", None);
                }
                if self.console_link() != Some(link) {
                    return self.uart.write_line("[ble] a second central used the console, which the first holds; ignored");
                }
            }
            match e {
                RadioEvent::Notification { link, data, .. } => {
                    self.pm5_notification(link, data.as_slice());
                    return;
                }
                RadioEvent::DataLength { link, tx, rx, tx_time, rx_time } if self.is_phone(link) => return self.data_length((tx, tx_time), (rx, rx_time)),
                RadioEvent::ServerWrite { attr: server::RX, offset, more, data, .. } => return self.console_write(offset, more, data.as_slice()),
                RadioEvent::ServerSubscribe { attr: server::TX, .. } => return self.set_mirror(),
                RadioEvent::ServerWriteAsked(ask) => return self.time_asked(ask),
                RadioEvent::LinkUp { link, role: LeConnRole::Central, .. } => return strap_said(self.uart, link, "connected", None),
                RadioEvent::LinkUp { .. } => return,
                RadioEvent::Pairing(PairingEvent { step: PairingStep::Numeric(_), link }) if self.is_phone(link) => return self.compare(link),
                RadioEvent::Ready(_)
                | RadioEvent::ChipReset(_)
                | RadioEvent::Done(..)
                | RadioEvent::LinkDown { .. }
                | RadioEvent::LinkBroken { .. }
                | RadioEvent::Params { .. }
                | RadioEvent::ParamsAnswered { .. }
                | RadioEvent::ParamsUnanswered { .. }
                | RadioEvent::Encryption { .. }
                | RadioEvent::Pairing(_)
                | RadioEvent::BondLost
                | RadioEvent::Mtu(..)
                | RadioEvent::DataLength { .. }
                | RadioEvent::PeerParamRequest { .. }
                | RadioEvent::ServerWrite { .. }
                | RadioEvent::ServerSubscribe { .. }
                | RadioEvent::Report(_)
                | RadioEvent::ScanDone
                | RadioEvent::EventsLost(_)
                | RadioEvent::Unknown { .. } => {}
            }
        }
        match bluenrg2::parse(p) {
            // Replies are the driver's.
            Event::CommandComplete { .. } | Event::CommandStatus { .. } => {}
            // The selftest's own initiation, cancelled, can end so.
            Event::LeConnectionFailed { .. } if self.test.is_some() => {}
            Event::LeConnectionFailed { status, .. } => {
                let counter = match status.into_inner() {
                    0x02 => &CONNECTS_CANCELLED,
                    0x3E => &CONNECTS_NOT_ESTABLISHED,
                    _ => &CONNECT_FAILURES,
                };
                counter.fetch_add(1, Ordering::Relaxed);
            }
            Event::LeConnectionUpdateComplete { handle, conn_interval: iv, peripheral_latency: lat, .. } => {
                if self.is_phone(handle) {
                    self.uart.write_str("[ble] connection interval ");
                    let _ = write!(Text(self.uart), "{}", console::interval(iv));
                    self.uart.write_str(", latency ");
                    self.uart.write_u32(u32::from(lat));
                    self.uart.write_line("");
                }
            }
            Event::LeConnectionUpdateFailed { handle, status, .. } if self.is_phone(handle) => {
                UPDATE_FAILURES.fetch_add(1, Ordering::Relaxed);
                LAST_UPDATE_FAILURE.store(status.into_inner(), Ordering::Relaxed);
            }
            Event::LeConnectionUpdateFailed { handle, status, .. } => strap_said(self.uart, handle, "refused an update, status ", Some(status.into_inner())),
            Event::DisconnectionComplete { handle, status, reason, .. } => {
                if status != BleStatus::SUCCESS {
                    DISCONNECT_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
                if !self.is_phone(handle) {
                    return strap_said(self.uart, handle, "disconnected, reason ", Some(reason.into_inner()));
                }
                self.check_bonds = true;
                self.uart.write_str("[ble] disconnected, reason ");
                self.uart.write_hex8(reason.into_inner());
                self.uart.write_line(" (13 = the central hung up)");
            }
            Event::EncryptionChange { handle, status, .. } | Event::EncryptionKeyRefresh { handle, status, .. } if !self.is_phone(handle) => {
                strap_said(self.uart, handle, "encryption, status ", Some(status.into_inner()));
            }
            e @ Event::EncryptionChange { .. } => {
                let on = matches!(e.encryption(), Some((_, true)));
                self.uart.write_line(if on { "[ble] link encrypted" } else { "[ble] link encryption off" });
            }
            Event::EncryptionKeyRefresh { status, .. } => {
                self.uart.write_line(if status == BleStatus::SUCCESS { "[ble] link keys refreshed" } else { "[ble] link key refresh failed" });
            }
            Event::LeAdvertisingReport { data, .. } => self.scanner.advertising(data, self.uart),
            Event::Vendor(e) => self.vendor(e),
            Event::LeUnknown { subevent_code, .. } => self.unknown("[ble] LE event ", event_code::LE_META, subevent_code),
            Event::Unknown { code, .. } => self.unknown("[ble] event ", code, 0),
            Event::HardwareError { .. } => self.unknown("[ble] event ", event_code::HARDWARE_ERROR, 0),
            Event::NumberOfCompletedPackets { .. } => self.unknown("[ble] event ", event_code::NUMBER_OF_COMPLETED_PACKETS, 0),
            Event::LeLongTermKeyRequest { .. } => self.unknown("[ble] LE event ", event_code::LE_META, le_subevent::LONG_TERM_KEY_REQUEST),
            // The phone's is the data_length line above.
            Event::LeDataLengthChange { handle, max_tx_octets, max_rx_octets, .. } => {
                self.uart.write_str("[ble] strap 0x");
                handle.raw().to_be_bytes().into_iter().for_each(|b| self.uart.write_hex8(b));
                self.uart.write_str(" data length TX ");
                self.uart.write_u32(u32::from(max_tx_octets));
                self.uart.write_str(", RX ");
                self.uart.write_u32(u32::from(max_rx_octets));
                self.uart.write_line(" octets");
            }
            _ => {
                UNKNOWN.fetch_add(1, Ordering::Relaxed);
                self.uart.write_str("[ble] a packet the image does not act on: ");
                write_hex(self.uart, &p[..p.len().min(8)]);
                self.uart.write_line("");
            }
        }
    }

    /// What is kept of the central on `link`.
    fn central(&self, link: ConnHandle) -> Option<&Central> {
        self.centrals.iter().flatten().find(|c| c.link == link)
    }

    /// The link the console is for: the phone link the core has held longest.
    fn console_link(&self) -> Option<ConnHandle> {
        self.shadow.state().phones.first().map(|l| l.link)
    }

    /// Whether the core holds the console's link encrypted.
    fn console_secure(&self) -> bool {
        matches!(self.shadow.state().phones.first(), Some(PhoneLink { security: Security::Secure, .. }))
    }

    /// `[ble] phone 0x0801 (random address) never answered the interval request: …`, for the
    /// chip's L2CAP timeout on `link`.
    fn never_answered(&self, link: ConnHandle) {
        let peer = self.shadow.state().holder(link).map(|h| match h {
            Holder::Phone(p) => ("phone", p),
            Holder::Strap(p) => ("strap", p),
        });
        self.uart.write_str("[ble] ");
        self.uart.write_str(peer.map_or("link", |(who, _)| who));
        self.uart.write_str(" 0x");
        link.raw().to_be_bytes().into_iter().for_each(|b| self.uart.write_hex8(b));
        if let Some((_, p)) = peer {
            self.uart.write_str(if p.kind.as_raw() & 0x01 != 0 { " (random address)" } else { " (public address)" });
        }
        self.uart.write_line(" never answered the interval request: the chip gave up waiting");
    }

    /// Whether `link` is a phone's, or was until the event in hand ended it.
    fn is_phone(&self, link: ConnHandle) -> bool {
        self.shadow.phone_slot(link).is_some()
    }

    /// Whether the core holds a phone's link encrypted.
    fn encrypted(&self) -> bool {
        self.shadow.status(now_ms()).phone == PhoneStatus::Connected
    }

    /// The console's link is gone: the subscription and mirror, and any transfer with it.
    fn console_gone(&mut self) {
        self.set_mirror();
        if let Some(session) = self.transfer.take() {
            crate::update::abort(session);
        }
    }

    /// `ACI_BLUE_INITIALIZED`: the boot a reset waits for, or a restart nobody asked for, which
    /// leaves nothing of the link or the configuration; [`Link::serve`] brings the chip up again.
    fn initialized(&mut self, booting: bool, reason: BootReason) {
        let boot = restart::boot(booting, reason);
        let restarted = boot == Boot::Restarted;
        self.uart.write_str(if restarted { "[ble] the chip restarted by itself, reason " } else { "[ble] chip initialised, reason " });
        self.uart.write_hex8(reason.into_inner());
        self.uart.write_str(" (");
        self.uart.write_str(wrist_bluenrg2::console::boot_reason(reason));
        if !restarted {
            self.boot = Some(boot);
            return self.uart.write_line(")");
        }
        self.uart.write_line(if reason.is_updater() { "); resetting it out of the updater" } else { "); resetting it" });
        self.chip_gone();
    }

    /// The chip is starting again: nothing of its link or the work it left survives.
    fn chip_gone(&mut self) {
        self.centrals = self.centrals.map(|c| c.map(Central::fresh));
        self.console_gone();
        clear_out();
        self.outbox = Outbox::default();
        self.finish_transfer = false;
        self.paired = None;
    }

    /// A numeric comparison on a phone's link, refused with no room for its bond.
    fn compare(&mut self, link: ConnHandle) {
        if !self.room_for_bond(link) {
            self.refuse_pairing();
            self.refuse(link);
        }
    }

    /// What the phone's pairing asks, on the console.
    fn asked(&self, ask: Ask) {
        let (Ask::Compare(value) | Ask::Passkey(value)) = ask;
        self.uart.write_str(match ask {
            Ask::Compare(_) => "[ble] pairing: the central shows a number; if it is ",
            Ask::Passkey(_) => "[ble] pairing: type this passkey on the central: ",
        });
        let _ = write!(Text(self.uart), "{value}");
        self.uart.write_line(if let Ask::Compare(_) = ask { ", `ble yes` on the USB console (`ble no` rejects)" } else { "" });
    }

    /// `[ble] data length TX 251 octets in 2120 us, RX 27 octets in 328 us`.
    fn data_length(&self, tx: (u16, Micros), rx: (u16, Micros)) {
        for (label, (octets, time)) in [("[ble] data length TX ", tx), (" us, RX ", rx)] {
            self.uart.write_str(label);
            self.uart.write_u32(u32::from(octets));
            self.uart.write_str(" octets in ");
            self.uart.write_u32(time.0);
        }
        self.uart.write_line(" us");
    }

    /// Named on the console the first time its code comes.
    fn unknown(&mut self, label: &str, code: u8, subevent: u8) {
        UNKNOWN.fetch_add(1, Ordering::Relaxed);
        if self.seen.first(u16::from_be_bytes([code, subevent])) {
            self.uart.write_str(label);
            self.uart.write_hex8(if code == event_code::LE_META { subevent } else { code });
            self.uart.write_line("");
        }
    }

    /// A central wrote the console's RX: bytes for the parser or a transfer.
    fn console_write(&mut self, offset: u16, more: bool, data: &[u8]) {
        let Some(link) = self.shadow.state().phones.first().map(|l| (l.link, l.since)).filter(|_| self.console_secure()) else {
            UNSECURED.fetch_add(1, Ordering::Relaxed);
            return self.uart.write_line("[ble] a console write over an unencrypted link: dropped");
        };
        if offset != 0 || more {
            FRAGMENTS.fetch_add(1, Ordering::Relaxed);
        }
        let crc = wrist_flash::plan::crc32(data);
        let (said, run) = match self.writes.arrived(link, crc, offset == 0 && self.transfer.is_none(), data, Instant::now().as_ticks(), DOUBLED_WITHIN.as_ticks()) {
            Write::New(run) => return self.console_bytes(run),
            Write::Doubled(run) => (" within 7.5 ms, events ", Some(run)),
            Write::Again(run) => (", events ", Some(run)),
            Write::Dropped => (", dropped, events ", None),
        };
        REPEATS.fetch_add(1, Ordering::Relaxed);
        self.uart.write_str("[ble] console write repeated");
        self.uart.write_str(said);
        self.uart.write_u32(TRANSPORT.reads.load(Ordering::Relaxed));
        self.uart.write_line("");
        if let Some(run) = run {
            self.console_bytes(run);
        }
    }

    fn vendor(&mut self, e: VendorEvent) {
        match e {
            VendorEvent::BlueInitialized { reason, .. } => self.initialized(false, reason.unwrap_or(BootReason::new(0))),
            VendorEvent::EventsLost { .. } => self.uart.write_line("[ble] the chip dropped events: the host read too slowly"),
            VendorEvent::PassKeyRequest { handle, .. } | VendorEvent::NumericComparison { handle, .. } if !self.is_phone(handle) => {
                strap_said(self.uart, handle, "asked to pair with a number, which is not answered", None);
            }
            // A strap that asks to pair cannot compare a number, so the chip, held to compared
            // pairing for the phone, refuses it; the heart rate needs no encryption, so it is kept.
            VendorEvent::PairingComplete { handle, status, .. } if !self.is_phone(handle) && status.is_success() => {
                strap_said(self.uart, handle, "paired", None);
                self.paired = Some(handle);
            }
            VendorEvent::PairingComplete { handle, status, reason, .. } if !self.is_phone(handle) => strap_refused(self.uart, handle, status, reason),
            VendorEvent::PairingComplete { handle, status, reason, .. } => {
                if status.is_success() {
                    self.uart.write_line("[ble] paired");
                    self.paired = Some(handle);
                } else {
                    self.uart.write_str("[ble] pairing failed: ");
                    let _ = write!(Text(self.uart), "{}", console::pairing_failed(status, reason));
                    self.uart.write_line("");
                }
            }
            VendorEvent::SlaveSecurityInitiated => self.uart.write_line("[ble] security request sent"),
            VendorEvent::ExchangeMtuResponse { handle, .. } if !self.is_phone(handle) => {}
            VendorEvent::ExchangeMtuResponse { handle, server_mtu, .. } => {
                let mtu = usize::from(server_mtu).clamp(DEFAULT_MTU, ATT_MAX_MTU);
                if let Some(c) = self.centrals.iter_mut().flatten().find(|c| c.link == handle) {
                    c.mtu = mtu;
                }
                self.uart.write_str("[ble] ATT MTU ");
                self.uart.write_u32(u32::try_from(mtu).unwrap_or(0));
                self.uart.write_line("");
            }
            VendorEvent::TxPoolAvailable { .. } => {
                self.outbox.pool_available();
                self.sync.pool_available();
            }
            // Nothing to do here: the driver reads these, a strap's for the core, or `handle` took the core's.
            VendorEvent::NumericComparison { .. }
            | VendorEvent::AttributeModified { .. }
            | VendorEvent::BondLost
            | VendorEvent::FindByTypeValueResponse { .. }
            | VendorEvent::ReadByTypeResponse { .. }
            | VendorEvent::FindInfoResponse { .. }
            | VendorEvent::ReadResponse { .. }
            | VendorEvent::GattErrorResponse { .. }
            | VendorEvent::GattProcComplete { .. }
            | VendorEvent::GattProcTimeout { .. }
            | VendorEvent::Notification { .. }
            | VendorEvent::L2capUpdateRequest { .. } => {}
            VendorEvent::L2capProcTimeout { handle, .. } => self.never_answered(handle),
            VendorEvent::L2capUpdateResponse { accepted, .. } => {
                if !accepted {
                    UPDATES_REFUSED.fetch_add(1, Ordering::Relaxed);
                    self.uart.write_line("[ble] the central refused the interval request");
                }
            }
            VendorEvent::GapProcComplete { procedure, status, .. } => self.scanner.gap_proc_complete(procedure, status, self.uart),
            VendorEvent::ServerConfirmation { handle, .. } => {
                self.uart.write_line("[ble] an indication confirmed");
                self.changed.confirmed(self.shadow.state(), handle);
            }
            e => {
                let broken = client::broken(&e).is_some();
                if !broken {
                    UNKNOWN.fetch_add(1, Ordering::Relaxed);
                }
                let [hi, lo] = e.code().to_be_bytes();
                self.uart.write_str("[ble] vendor event ");
                self.uart.write_hex8(hi);
                self.uart.write_hex8(lo);
                if let VendorEvent::Unknown { params, .. } = e {
                    self.uart.write_str(": ");
                    write_hex(self.uart, &params[..params.len().min(UNREAD_SHOWN)]);
                }
                if broken {
                    self.uart.write_str(" (ACI_HAL_FW_ERROR: type, length, link)");
                }
                self.uart.write_line("");
            }
        }
    }
}

fn bond_of(centrals: &[Option<Central>], link: ConnHandle) -> Option<bluenrg2::Address> {
    centrals.iter().flatten().find(|c| c.link == link).and_then(|c| c.identity.known())
}

fn set_state(state: u8) {
    if state == STATE_OFF || state == STATE_STARTING {
        // The core stopped or restarted with the radio: its last word on the phone goes with it.
        PHONE.lock(|p| p.set(PhoneStatus::Off));
    }
    if matches!(state, STATE_OFF | STATE_STARTING | STATE_FAILED) {
        PAIRING.store(PAIRING_LOCKED, Ordering::Relaxed);
    }
    let was = STATE.swap(state, Ordering::Relaxed);
    if was != state {
        redraw();
        if (was == STATE_FAILED) != (state == STATE_FAILED) {
            crate::redraw(wrist_logic::pages::Page::Face);
        }
    }
}

/// The glyph row, the phone for the Bluetooth page's rune and the sensor page as the core's status
/// last had them.
static ROW: Mutex<CriticalSectionRawMutex, Cell<Row>> = Mutex::new(Cell::new(Row::EMPTY));
static PHONE: Mutex<CriticalSectionRawMutex, Cell<PhoneStatus>> = Mutex::new(Cell::new(PhoneStatus::Off));
/// Each phone's link's pairing, as the core last had them; empty for none.
static PAIRINGS: Mutex<CriticalSectionRawMutex, Cell<Maybe<wrist_logic::pages::Pairings>>> = Mutex::new(Cell::new(Maybe::Empty));
static SENSOR: Mutex<CriticalSectionRawMutex, Cell<Sensor>> = Mutex::new(Cell::new(Sensor::NONE));

/// The face's glyph row.
pub fn row() -> Row {
    ROW.lock(|c| c.get())
}

/// What the sensor page shows.
pub fn sensor() -> Sensor {
    SENSOR.lock(|c| c.get())
}

/// The strap's latest heart rate, and when it came in milliseconds since boot.
static HEART_RATE_READ: Mutex<CriticalSectionRawMutex, Cell<Option<(u64, u16)>>> = Mutex::new(Cell::new(None));

/// The strap as the radio last reported it, for a workout's debrief.
static STRAP: Mutex<CriticalSectionRawMutex, Cell<Strap>> = Mutex::new(Cell::new(Strap::Off));

pub fn strap() -> Strap {
    STRAP.lock(|c| c.get())
}

/// The strap's heart rate for a workout's sample at `now_ms`, if a fresh reading came.
pub fn heart_rate(now_ms: u64) -> Option<u8> {
    let fresh = u64::from(fresh_for(&HEART_RATE).0);
    wrist_workout::record::heart_rate(HEART_RATE_READ.lock(|c| c.get()), now_ms, fresh)
}

/// `s`, as it was at `now`, on the face and the Bluetooth and sensor pages, each redrawn only if
/// what it shows has changed; a new number alone on the face waits for its next redraw unless
/// the reading's cadence is every second.
fn shown(s: &CoreStatus, now: wrist_ble::Instant) {
    pm5::publish(s, now.0);
    STRAP.lock(|c| c.set(Strap::of(s)));
    let strap = s.peers.iter().flatten().find(|p| p.kind == Kind::HeartRate);
    let reading = strap.and_then(|p| match p.state {
        PeerState::Live { value, age, .. } | PeerState::Unstable { value: Some(value), age, .. } => {
            Some((now.0.saturating_sub(u64::from(age.0)), value))
        }
        _ => None,
    });
    HEART_RATE_READ.lock(|h| h.set(reading));
    let (row, sensor) = (Row::of(s), Sensor::of(s));
    let was = ROW.lock(|r| r.replace(row));
    if was != row {
        if was.without_numbers() != row.without_numbers() || crate::reading_cadence() == Cadence::EverySecond {
            crate::redraw(wrist_logic::pages::Page::Face);
        } else if crate::page_up() == wrist_logic::pages::Page::Face {
            crate::glass::reading_held();
        }
    }
    let pairing = match s.pairing {
        Admission::Locked => PAIRING_LOCKED,
        Admission::Open { left: None } => PAIRING_OPEN,
        Admission::Open { left: Some(left) } => u32::try_from((now + left).0 / 1_000).unwrap_or(PAIRING_OPEN - 1).clamp(1, PAIRING_OPEN - 1),
    };
    if PAIRING.swap(pairing, Ordering::Relaxed) != pairing {
        redraw();
    }
    let was = PHONE.lock(|p| p.replace(s.phone));
    let pairings = wrist_logic::pages::Pairings::of(s.links);
    if PAIRINGS.lock(|p| p.replace(Maybe::Full(pairings))).get().unwrap_or_default() != pairings {
        // The Bluetooth page is held up while a pairing asks, and its switch held back until a
        // compared one ends.
        crate::wake_display();
    } else if phone_link(was) != phone_link(s.phone) {
        redraw();
    }
    if SENSOR.lock(|p| p.replace(sensor)) != sensor {
        let page = crate::page_up();
        if page == wrist_logic::pages::Page::Sensor || page.records() {
            crate::wake_display();
        }
    }
}

/// The page redrawn, if up, for a change it shows.
fn redraw() {
    crate::redraw(wrist_logic::pages::Page::Bluetooth);
}

fn write_address(uart: Uart, a: bluenrg2::Address) {
    uart.write_str(console::address(a).as_str());
}

/// Why the bonds are read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Listed {
    /// Asked for, or after a bring-up or a forget.
    Asked,
    /// After a pairing on the link, to say whether it bonded; a disconnect may come before.
    Paired(ConnHandle),
    /// After a disconnect, at which the chip may drop bonds, or before resolving their private
    /// addresses.
    Disconnected,
}


fn address_from_uid() -> [u8; 6] {
    let uid = embassy_stm32::uid::uid();
    let w = |i: usize| u32::from_le_bytes([uid[4 * i], uid[4 * i + 1], uid[4 * i + 2], uid[4 * i + 3]]);
    bonds::static_random_address([w(0), w(1), w(2)])
}

fn write_hex(uart: Uart, bytes: &[u8]) {
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            uart.write_str(" ");
        }
        uart.write_hex8(*b);
    }
}


/// The core's tally, as the ble task last copied it.
static TALLY: Mutex<CriticalSectionRawMutex, Cell<Maybe<Tally>>> = Mutex::new(Cell::new(Maybe::Empty));

struct Text(Uart);

impl core::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.write_str(s);
        Ok(())
    }
}

fn write_status_line(uart: Uart, s: &CoreStatus) {
    let _ = s.write_line(&mut Text(uart));
    uart.write_line("");
}

fn write_peer_line(uart: Uart, p: &wrist_ble::policy::status::PeerStatus) {
    let _ = p.write_human(&mut Text(uart));
    uart.write_line("");
}

/// `[ble] strap 0x0801 <what><status>`, for a link held as central.
fn strap_said(uart: Uart, link: ConnHandle, what: &str, status: Option<u8>) {
    uart.write_str("[ble] strap 0x");
    link.raw().to_be_bytes().into_iter().for_each(|b| uart.write_hex8(b));
    uart.write_str(" ");
    uart.write_str(what);
    if let Some(s) = status {
        uart.write_hex8(s);
    }
    uart.write_line("");
}

/// A strap's pairing the chip refused, and why (SMP's reason, Core Vol 3 Part H 3.5.5).
fn strap_refused(uart: Uart, link: ConnHandle, status: bluenrg2::PairingStatus, reason: Option<PairingReason>) {
    uart.write_str("[ble] strap 0x");
    link.raw().to_be_bytes().into_iter().for_each(|b| uart.write_hex8(b));
    uart.write_str(" asked to pair and was refused, ");
    let _ = write!(Text(uart), "{}", console::pairing_failed(status, reason));
    uart.write_line(" (AUTH_REQ_CANNOT_BE_MET: it cannot compare a number); its readings come unencrypted");
}

/// The clock the shadow keeps, as the trace stamps packets.
fn now_ms() -> wrist_ble::Instant {
    wrist_ble::Instant(Instant::now().as_millis())
}

fn shadow_power() -> goals::Power {
    match power() {
        Power::Cable => goals::Power::Cable,
        Power::Battery => goals::Power::Battery,
    }
}

/// The strap as the settings keep it; `None` for an address type they cannot hold.
fn keep_strap(peer: wrist_ble::PeerAddr) -> Option<wrist_settings::Strap> {
    let random = match peer.kind {
        k if k == AddrKind::PUBLIC => false,
        k if k == AddrKind::RANDOM => true,
        _ => return None,
    };
    Some(wrist_settings::Strap { addr: peer.addr.raw().try_into().ok()?, random })
}

/// The strap the settings kept, as a goal.
fn kept_strap() -> Option<goals::Want> {
    let s = crate::settings::preferences().strap?;
    let kind = if s.random { AddrKind::RANDOM } else { AddrKind::PUBLIC };
    Some(wrist_logic::pages::Target::HeartRate.want(wrist_ble::PeerAddr { kind, addr: BdAddr::new(s.addr) }))
}

/// What this driver works toward, as the shadow's core takes it: the radio on, the phone always
/// welcome, the timing the power source asks for.
fn shadow_goals() -> Goals {
    let power = shadow_power();
    Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: true, link: power }, power, ..Goals::OFF }
}

/// Out of line, as built in the task it would widen the task's stack frame, at every poll, by
/// its size.
#[inline(never)]
fn shadow(uart: Uart) -> &'static mut Shadow<Said> {
    static SHADOW_CORE: StaticCell<Shadow<Said>> = StaticCell::new();
    let goals = Goals { peripherals: [kept_strap(), None, None], ..Goals::OFF };
    let shadow = SHADOW_CORE.init_with(|| Shadow::new(wrist_bluenrg2::INFO, goals, Said(uart)));
    shadow.set_mode(Mode::Drive);
    shadow
}

/// The shadow's disagreements, each a console line and one more on the `ble` line.
struct Said(Uart);

impl Said {
    fn said(&mut self, what: impl core::fmt::Display) {
        use core::fmt::Write;
        struct Out(Uart);
        impl Write for Out {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                self.0.write_str(s);
                Ok(())
            }
        }
        SHADOW.fetch_add(1, Ordering::Relaxed);
        let _ = write!(Out(self.0), "[ble] shadow: {what}");
        self.0.write_line("");
    }
}

impl Observer for Said {
    fn unread(&mut self, _: wrist_ble::Instant, what: Unread) {
        self.said(what);
    }

    fn disagreed(&mut self, d: Disagreement) {
        self.said(d);
    }

    fn lost(&mut self, _: wrist_ble::Instant) {
        self.said(LOST);
    }

    fn kept(&mut self, at: wrist_ble::Instant, kind: u8, bytes: &[u8]) {
        // A tick's record carries its due time, which may be before the input recorded first.
        trace::push(at, kind, bytes);
    }

    #[warn(clippy::wildcard_enum_match_arm)]
    fn tell(&mut self, _: wrist_ble::Instant, t: wrist_ble::policy::engine::Tell) {
        use wrist_ble::policy::engine::Tell;
        match t {
            Tell::BondLost(peer) => {
                key_notice(|k| k.lost_bond(peer));
                self.0.write_line("[ble] the phone lost its key for the watch and failed to pair again; pair again from the phone");
            }
            Tell::OldKey(peer) => key_notice(|k| k.refused(peer)),
            Tell::Paired(peer) => key_notice(|k| k.paired(peer)),
            Tell::KeptKeys(peer) => key_notice(|k| k.returned(peer)),
            Tell::RefusedPeerRequest(link) => {
                self.0.write_str("[ble] refused the peripheral's request for new parameters on link 0x");
                link.raw().to_be_bytes().into_iter().for_each(|b| self.0.write_hex8(b));
                self.0.write_line("");
            }
            Tell::Alarm(broken) => {
                self.0.write_str("[ble] alarm: ");
                self.0.write_str(wrist_ble::policy::tally::invariant_name(broken.into()));
                self.0.write_line(match broken {
                    Watched::Reachable => ", no phone can find the watch",
                    Watched::BoundedEffort => ", too many operations in a minute, phone links' own left out",
                });
            }
            Tell::Divergence { .. } => {}
        }
    }
}

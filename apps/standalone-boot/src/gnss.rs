//! The AG3335M GNSS module in the Sensor 2 slot (`HARDWARE.md`, "Module connector pinout"),
//! powered while [`crate::workout::wants_receiver`] and read as NMEA over USART2.

use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use embassy_futures::select::{select3, Either3};
use embassy_stm32::gpio::Output;
use embassy_stm32::usart::{self, Uart as DmaUart, UartRx, UartTx};
use embassy_stm32::{bind_interrupts, peripherals, Peri};
use embassy_stm32::{dma, mode::Async};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use wrist_logic::debrief::Receiver;
use wrist_logic::gnss::{Band, Heard, State};
use wrist_logic::time::backup::Reference;
use wrist_logic::tuning::{Scope, Setting};
use wrist_nmea::{Command, Degrees, Due, Fix, Kind, Lines, Next, Note, Sentence, Startup, Taker, Told, Want};

use crate::uart::Uart;

bind_interrupts!(struct Irqs {
    USART2 => usart::InterruptHandler<peripherals::USART2>;
    GPDMA1_CHANNEL4 => dma::InterruptHandler<peripherals::GPDMA1_CH4>;
    GPDMA1_CHANNEL5 => dma::InterruptHandler<peripherals::GPDMA1_CH5>;
});

/// The slot's pins, handed to [`run`] for good.
pub struct Pins {
    pub usart: Peri<'static, peripherals::USART2>,
    pub tx: Peri<'static, peripherals::PA2>,
    pub rx: Peri<'static, peripherals::PA3>,
    pub en: Output<'static>,
    pub wake: Output<'static>,
    pub tx_dma: Peri<'static, peripherals::GPDMA1_CH4>,
    pub rx_dma: Peri<'static, peripherals::GPDMA1_CH5>,
}

/// Whether the receiver is wanted may have changed ([`crate::workout::wants_receiver`]).
static CONTROL_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
const DEFAULT_BAUD: u32 = 921_600;
/// Held off this long, the receiver starts afresh.
const OFF_MS: u64 = 500;
/// The accuracy claimed for the stored position, which is rounded and may be old.
const REFERENCE_ACCURACY_M: u32 = 10_000;

/// What the sentences since power-on said.
static FIX: Mutex<CriticalSectionRawMutex, Cell<Fix>> = Mutex::new(Cell::new(Fix::NONE));
static SENTENCES_OK: AtomicU32 = AtomicU32::new(0);
static SENTENCES_BAD: AtomicU32 = AtomicU32::new(0);
static BYTES: AtomicU32 = AtomicU32::new(0);
static POWERED: AtomicBool = AtomicBool::new(false);
/// The band tracked since the last power-on ([`Band::tracked`]).
static POWERED_BAND: AtomicU8 = AtomicU8::new(Band::Dual.to_u8());
static POWERED_AT_MS: Mutex<CriticalSectionRawMutex, Cell<u64>> = Mutex::new(Cell::new(0));
static LAST_HEARD_MS: Mutex<CriticalSectionRawMutex, Cell<Option<u64>>> = Mutex::new(Cell::new(None));

/// Whether the Sensor 2 slot holds the receiver, by its EEPROM.
pub fn available() -> bool {
    crate::modules::expected(crate::modules::Slot::Link2)
}

/// Looks again at whether the receiver is wanted.
pub fn wake() {
    CONTROL_CHANGED.signal(());
}

/// The band the receiver tracks, `None` while it is off.
pub fn band() -> Option<Band> {
    POWERED.load(Ordering::Relaxed).then(|| Band::from_u8(POWERED_BAND.load(Ordering::Relaxed)))
}

/// The status line: power and band, counts, and the last fix.
pub fn write_status(uart: Uart) {
    let fix = FIX.lock(|c| c.get());
    uart.write_str("[gps] ");
    match band() {
        Some(band) => {
            uart.write_str("on, band ");
            uart.write_str(band.name());
        }
        None => uart.write_str("off"),
    }
    uart.write_str(", bytes ");
    uart.write_u32(BYTES.load(Ordering::Relaxed));
    uart.write_str(", sentences ok ");
    uart.write_u32(SENTENCES_OK.load(Ordering::Relaxed));
    uart.write_str(" bad ");
    uart.write_u32(SENTENCES_BAD.load(Ordering::Relaxed));
    uart.write_str(", quality ");
    uart.write_u32(u32::from(fix.quality));
    uart.write_str(", sats used ");
    uart.write_u32(u32::from(fix.sats));
    if let Some((lat, lon)) = position() {
        use core::fmt::Write as _;
        let _ = write!(uart.lines(), ", lat {} lon {}", Degrees(lat), Degrees(lon));
    }
    uart.write_line("");
}

/// The current fix, only while powered.
pub fn position() -> Option<(i32, i32)> {
    let now = Instant::now().as_millis();
    POWERED.load(Ordering::Relaxed).then(|| FIX.lock(|f| f.get().position(now))).flatten()
}

/// What the receiver has done since power-on, `None` while it is off.
fn heard() -> Option<Heard> {
    POWERED.load(Ordering::Relaxed).then(|| Heard {
        on_since_ms: POWERED_AT_MS.lock(|c| c.get()),
        last_heard_ms: LAST_HEARD_MS.lock(|c| c.get()),
        fix: FIX.lock(|c| c.get()),
    })
}

/// The receiver's state at `now_ms`, `Starting` before it is powered.
pub fn state(now_ms: u64) -> State {
    heard().map_or(State::Starting, |h| h.state(now_ms))
}

/// When the receiver's state changes unless it is heard first.
pub fn next_change(now_ms: u64) -> Option<u64> {
    heard().and_then(|h| h.next_change(now_ms))
}

/// The receiver this second, `None` while it is off; `taker` takes the fix.
pub fn take(taker: &mut Taker) -> Option<Receiver> {
    let now = Instant::now().as_millis();
    POWERED.load(Ordering::Relaxed).then(|| {
        let fix = FIX.lock(|c| c.get());
        Receiver {
            on_since_ms: POWERED_AT_MS.lock(|c| c.get()),
            first_fix_ms: fix.first_at(),
            band: Band::from_u8(POWERED_BAND.load(Ordering::Relaxed)),
            taken: taker.take(&fix, now),
            sats: fix.sats,
            hdop_x10: fix.hdop_x10,
            sentences_ok: SENTENCES_OK.load(Ordering::Relaxed),
            sentences_bad: SENTENCES_BAD.load(Ordering::Relaxed),
        }
    })
}

/// Own the module for the life of the image, powering it while it is wanted.
#[embassy_executor::task]
pub async fn run(mut pins: Pins) -> ! {
    let uart = Uart::best_effort();
    loop {
        while !crate::workout::wants_receiver() {
            CONTROL_CHANGED.wait().await;
        }
        let mut config = usart::Config::default();
        config.baudrate = DEFAULT_BAUD;
        let Ok(serial) = DmaUart::new(
            pins.usart.reborrow(),
            pins.tx.reborrow(),
            pins.rx.reborrow(),
            pins.tx_dma.reborrow(),
            pins.rx_dma.reborrow(),
            Irqs,
            config,
        ) else {
            uart.write_line("[gps] USART2 refused its configuration");
            CONTROL_CHANGED.wait().await;
            continue;
        };
        let (mut tx, mut rx) = serial.split();
        pins.wake.set_high();
        pins.en.set_high();
        for count in [&SENTENCES_OK, &SENTENCES_BAD, &BYTES] {
            count.store(0, Ordering::Relaxed);
        }
        LAST_HEARD_MS.lock(|at| at.set(None));
        let band = crate::settings::tuning().band(scope());
        let now = Instant::now().as_millis();
        let startup = Startup::new(band.setup(), now);
        POWERED_BAND.store(Band::tracked(&startup).to_u8(), Ordering::Relaxed);
        POWERED_AT_MS.lock(|at| at.set(now));
        POWERED.store(true, Ordering::Relaxed);
        uart.write_str("[gps] on: GNSS_EN high; USART2 DMA-until-idle RX at ");
        uart.write_u32(DEFAULT_BAUD);
        uart.write_str("; band ");
        uart.write_str(band.name());
        uart.write_line(" chosen");
        serve(&mut tx, &mut rx, startup).await;
        pins.en.set_low();
        pins.wake.set_low();
        POWERED.store(false, Ordering::Relaxed);
        FIX.lock(|f| f.set(Fix::NONE));
        drop(rx);
        drop(tx);
        uart.write_line("[gps] off (GNSS_EN low; UART/DMA released)");
        Timer::after_millis(OFF_MS).await;
    }
}

/// Read and decode until it is no longer wanted, doing what `startup` has due.
async fn serve(tx: &mut UartTx<'_, Async>, rx: &mut UartRx<'_, Async>, mut startup: Startup) {
    let uart = Uart::best_effort();
    let mut lines = Lines::default();
    let mut chunk = [0u8; 1024];
    let mut kept = crate::rtc::reference();
    while crate::workout::wants_receiver() {
        // One read lives across the setup's waits, so that a wait running out loses no bytes.
        let read = {
            let mut read = core::pin::pin!(rx.read_until_idle(&mut chunk));
            loop {
                let given_up_at = startup.until_ms();
                let timeout = async {
                    match given_up_at {
                        Some(at) => Timer::at(Instant::from_millis(at)).await,
                        None => core::future::pending().await,
                    }
                };
                match select3(CONTROL_CHANGED.wait(), read.as_mut(), timeout).await {
                    Either3::First(()) if !crate::workout::wants_receiver() => break None,
                    Either3::First(()) => {
                        startup.want(crate::settings::tuning().band(scope()) == Band::Dual);
                        // The start-up sends them itself, once the receiver takes them.
                        if startup.until_ms().is_none() {
                            tune(tx);
                        }
                        send_due(uart, tx, &mut startup, kept);
                    }
                    Either3::Second(result) => break Some(result),
                    Either3::Third(()) => send_due(uart, tx, &mut startup, kept),
                }
            }
        };
        match read {
            None => break,
            Some(Err(_)) => Timer::after_millis(50).await,
            Some(Ok(n)) => {
                let now = Instant::now().as_millis();
                let before = core::mem::discriminant(&state(now));
                BYTES.fetch_add(u32::try_from(n).unwrap_or(0), Ordering::Relaxed);
                for &byte in chunk.get(..n).unwrap_or_default() {
                    if let Some(sentence) = lines.push(byte).and_then(consume) {
                        take_in(uart, &sentence, &mut startup, &mut kept);
                    }
                }
                // The display wakes itself for the changes time makes, not for those a sentence makes.
                if core::mem::discriminant(&state(now)) != before {
                    crate::wake_display();
                }
            }
        }
        send_due(uart, tx, &mut startup, kept);
    }
}

/// Writes and logs what `startup` has due now.
fn send_due(uart: Uart, tx: &mut UartTx<'_, Async>, startup: &mut Startup, kept: Option<Reference>) {
    while let Some(next) = startup.next(Instant::now().as_millis()) {
        let band = wanted(startup);
        match next {
            Next::GaveUp { command, sent } => {
                setup_line(uart, band);
                if sent {
                    uart.write_str("PAIR");
                    uart.write_u32(u32::from(command));
                    uart.write_line(" not answered in time; going on");
                } else {
                    uart.write_line("no power-on answer in time; going on");
                }
            }
            Next::Send(command) => {
                let _ = tx.blocking_write(command.bytes());
                setup_line(uart, band);
                uart.write_str("sent ");
                uart.write_bytes(command.bytes().strip_suffix(b"\r\n").unwrap_or_default());
                uart.write_line("");
            }
            Next::SetupDone => {
                uart.write_str("[gps] ");
                uart.write_str(band.name());
                uart.write_str(" setup done; tracking ");
                uart.write_line(Band::tracked(startup).name());
            }
            Next::Due(Due::Trim) => {
                trim(tx);
                tune(tx);
            }
            Next::Due(Due::Aid(want)) => aid(uart, tx, want, kept),
        }
    }
}

/// `[gps] <band> setup: `, for the rest of the line to follow.
fn setup_line(uart: Uart, band: Band) {
    uart.write_str("[gps] ");
    uart.write_str(band.name());
    uart.write_str(" setup: ");
}

/// Notes the receiver's requests and answers, and keeps a fix's position in the backup domain
/// when it moves to another hundredth of a degree.
#[inline(never)]
fn take_in(uart: Uart, sentence: &Sentence, startup: &mut Startup, kept: &mut Option<Reference>) {
    let band = wanted(startup);
    match startup.note(sentence) {
        Some(Note::Answered { command, result, sent }) => {
            POWERED_BAND.store(Band::tracked(startup).to_u8(), Ordering::Relaxed);
            setup_line(uart, band);
            if sent {
                uart.write_str("PAIR");
                uart.write_u32(u32::from(command));
                uart.write_str(" answered ");
            } else {
                uart.write_str("the receiver's power-on answered ");
            }
            uart.write_u32(u32::from(result));
            uart.write_line("");
        }
        Some(Note::Told(Told::Answer { command, result })) => {
            uart.write_str("[gps] PAIR");
            uart.write_u32(u32::from(command));
            uart.write_str(" answered ");
            uart.write_u32(u32::from(result));
            uart.write_line("");
        }
        Some(Note::Told(Told::Trimmed)) => uart.write_line("[gps] sentences not read: off"),
        None => {}
    }
    if let Some((lat, lon)) = match sentence {
        Sentence::Gga(gga) => gga.position(),
        _ => None,
    } {
        let r = Reference::of(lat, lon);
        if *kept != Some(r) {
            crate::rtc::set_reference(r);
            *kept = Some(r);
        }
    }
}

/// Turns off the sentences the watch does not read; their acknowledgements say whether they are.
#[inline(never)]
fn trim(tx: &mut UartTx<'_, Async>) {
    for kind in Kind::UNREAD {
        let _ = tx.blocking_write(Command::rate(kind, 0).bytes());
    }
}

/// What the settings are taken for.
fn scope() -> Scope {
    crate::workout::receiver_sport().map_or(Scope::Every, Scope::Sport)
}

/// The band `startup` was last asked for.
fn wanted(startup: &Startup) -> Band {
    if startup.wanted_dual_band() {
        Band::Dual
    } else {
        Band::L1
    }
}

/// Sends the sport's settings; [`take_in`] says how each was answered.
#[inline(never)]
fn tune(tx: &mut UartTx<'_, Async>) {
    let (tuning, scope) = (crate::settings::tuning(), scope());
    for setting in Setting::ALL {
        let value = tuning.value(scope, setting);
        let command = match setting {
            // The band is the start-up's to send.
            Setting::Route | Setting::Band => continue,
            Setting::Movement => Command::movement(value),
            Setting::Horizon => Command::horizon(value),
            Setting::Signal => Command::signal(value),
        };
        let _ = tx.blocking_write(command.bytes());
    }
}

/// Sends the aiding the receiver asked for, if the watch knows it.
#[inline(never)]
fn aid(uart: Uart, tx: &mut UartTx<'_, Async>, want: Want, kept: Option<Reference>) {
    let command = match want {
        Want::Time => crate::rtc::utc_now().map(|t| Command::time((t.year, t.month, t.day, t.hour, t.minute, t.second))),
        Want::Location => kept.map(|r| {
            let (lat, lon) = r.e7();
            Command::location(lat, lon, REFERENCE_ACCURACY_M)
        }),
    };
    uart.write_str(if want == Want::Time { "[gps] aiding: time " } else { "[gps] aiding: position " });
    uart.write_line(match command {
        Some(c) => {
            let _ = tx.blocking_write(c.bytes());
            "sent"
        }
        None => "unknown",
    });
}

fn consume(line: &[u8]) -> Option<Sentence> {
    let now = Instant::now().as_millis();
    LAST_HEARD_MS.lock(|at| at.set(Some(now)));
    let Ok(sentence) = wrist_nmea::parse(line) else {
        SENTENCES_BAD.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    SENTENCES_OK.fetch_add(1, Ordering::Relaxed);
    FIX.lock(|f| {
        let mut fix = f.get();
        fix.note(&sentence, now);
        f.set(fix);
    });
    Some(sentence)
}

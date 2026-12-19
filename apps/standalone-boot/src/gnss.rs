//! The AG3335M GNSS module in the Sensor 2 slot (`HARDWARE.md`, "Module connector pinout"),
//! powered while a GPS workout wants it and read as NMEA over USART2.

use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use embassy_futures::select::{select, Either};
use embassy_stm32::gpio::Output;
use embassy_stm32::usart::{self, Uart as DmaUart, UartRx};
use embassy_stm32::{bind_interrupts, peripherals, Peri};
use embassy_stm32::{dma, mode::Async};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use wrist_logic::debrief::Receiver;
use wrist_nmea::{Fix, Lines, Taker};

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

/// A recording started or ended: the receiver follows whether one records a route.
static CONTROL_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
const DEFAULT_BAUD: u32 = 921_600;

/// What the sentences since power-on said.
static FIX: Mutex<CriticalSectionRawMutex, Cell<Fix>> = Mutex::new(Cell::new(Fix::NONE));
static SENTENCES_OK: AtomicU32 = AtomicU32::new(0);
static SENTENCES_BAD: AtomicU32 = AtomicU32::new(0);
static BYTES: AtomicU32 = AtomicU32::new(0);
static POWERED: AtomicBool = AtomicBool::new(false);
static POWERED_AT_MS: Mutex<CriticalSectionRawMutex, Cell<u64>> = Mutex::new(Cell::new(0));

/// Whether the Sensor 2 slot holds the receiver, by its EEPROM.
pub fn available() -> bool {
    crate::modules::expected(crate::modules::Slot::Link2)
}

/// Looks again at whether a recording wants the receiver.
pub fn wake() {
    CONTROL_CHANGED.signal(());
}

/// The status line: power, counts, and the last fix.
pub fn write_status(uart: Uart) {
    let fix = FIX.lock(Cell::get);
    uart.write_str("[gps] ");
    uart.write_str(if POWERED.load(Ordering::Relaxed) { "on" } else { "off" });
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
        uart.write_str(", lat ");
        write_e7(uart, lat);
        uart.write_str(" lon ");
        write_e7(uart, lon);
    }
    uart.write_line("");
}

/// `dd.ddddddd` with sign.
fn write_e7(uart: Uart, v: i32) {
    if v < 0 {
        uart.write_str("-");
    }
    let a = v.unsigned_abs();
    uart.write_u32(a / 10_000_000);
    uart.write_str(".");
    let frac = a % 10_000_000;
    let mut digits = [0u8; 7];
    let mut rest = frac;
    for d in digits.iter_mut().rev() {
        *d = b'0' + u8::try_from(rest % 10).unwrap_or(0);
        rest /= 10;
    }
    for d in digits {
        uart.write_byte(d);
    }
}

/// The current fix, only while powered.
pub fn position() -> Option<(i32, i32)> {
    let now = Instant::now().as_millis();
    POWERED.load(Ordering::Relaxed).then(|| FIX.lock(|f| f.get().position(now))).flatten()
}

/// The receiver this second, `None` while it is off; `taker` takes the fix.
pub fn take(taker: &mut Taker) -> Option<Receiver> {
    let now = Instant::now().as_millis();
    POWERED.load(Ordering::Relaxed).then(|| {
        let fix = FIX.lock(Cell::get);
        Receiver {
            on_since_ms: POWERED_AT_MS.lock(Cell::get),
            taken: taker.take(&fix, now),
            sats: fix.sats,
            hdop_x10: fix.hdop_x10,
            sentences_ok: SENTENCES_OK.load(Ordering::Relaxed),
            sentences_bad: SENTENCES_BAD.load(Ordering::Relaxed),
        }
    })
}

/// Own the module for the life of the image, powering it during GPS cardio.
#[embassy_executor::task]
pub async fn run(mut pins: Pins) -> ! {
    let uart = Uart::best_effort();
    loop {
        while !crate::workout::recording_route() {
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
        let (tx, mut rx) = serial.split();
        pins.wake.set_high();
        pins.en.set_high();
        for count in [&SENTENCES_OK, &SENTENCES_BAD, &BYTES] {
            count.store(0, Ordering::Relaxed);
        }
        POWERED_AT_MS.lock(|at| at.set(Instant::now().as_millis()));
        POWERED.store(true, Ordering::Relaxed);
        uart.write_str("[gps] on: GNSS_EN high; USART2 DMA-until-idle RX at ");
        uart.write_u32(DEFAULT_BAUD);
        uart.write_line("");
        serve(&mut rx).await;
        pins.en.set_low();
        pins.wake.set_low();
        POWERED.store(false, Ordering::Relaxed);
        FIX.lock(|f| f.set(Fix::NONE));
        drop(rx);
        drop(tx);
        uart.write_line("[gps] off (GNSS_EN low; UART/DMA released)");
    }
}

/// Read and decode until the workout ends.
async fn serve(rx: &mut UartRx<'_, Async>) {
    let mut lines = Lines::default();
    let mut chunk = [0u8; 1024];
    while crate::workout::recording_route() {
        match select(CONTROL_CHANGED.wait(), rx.read_until_idle(&mut chunk)).await {
            Either::First(()) => {}
            Either::Second(Err(_)) => Timer::after_millis(50).await,
            Either::Second(Ok(n)) => {
                BYTES.fetch_add(u32::try_from(n).unwrap_or(0), Ordering::Relaxed);
                for &byte in chunk.get(..n).unwrap_or_default() {
                    if let Some(line) = lines.push(byte) {
                        consume(line);
                    }
                }
            }
        }
    }
}

fn consume(line: &[u8]) {
    match wrist_nmea::parse(line) {
        Ok(sentence) => {
            SENTENCES_OK.fetch_add(1, Ordering::Relaxed);
            let now = Instant::now().as_millis();
            FIX.lock(|f| {
                let mut fix = f.get();
                fix.note(&sentence, now);
                f.set(fix);
            });
        }
        Err(_) => {
            SENTENCES_BAD.fetch_add(1, Ordering::Relaxed);
        }
    }
}

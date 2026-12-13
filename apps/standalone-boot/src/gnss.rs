//! The Airoha AG3335M GNSS module in the Sensor 2 slot: powered on request,
//! read over USART2, decoded by `wrist-nmea`, reported on the UART.
//!
//! Pins, from the module's schematic (`UNAlink_AG3335M` Rev 1.4, sheet 1)
//! laid over the slot's nets (`HARDWARE.md`, "Sensor 2"): the module's
//! connector pin 5 `GNSS_EN` is the slot's `RST_L`, **PG5**; pin 7
//! `RXD_HOST_TO_GNSS` is the slot's `TX_INT0`, **PA2** (`USART2_TX`); pin 9
//! `TXD_GNSS_TO_HOST` is `RX_INT1`, **PA3** (`USART2_RX`); pin 4
//! `WAKE_HOST_TO_GNSS` is the slot's `SCK`, **PD1**; pin 1
//! `WAKE_GNSS_TO_HOST` is `MOSI`, **PC3**; pin 10 `IMU_INT` is `INT2`,
//! **PA1**. The slot-pin numbering is the one the BLE module's schematic
//! names explicitly (its pins 9 and 10 are `SENSOR1_RX_INT1` and
//! `SENSOR1_INT2`), so the mapping is inferred, and the first power-on is
//! where it gets checked.
//!
//! `GNSS_EN` reaches the chip's enable and, through its `EXT_PWR_EN`, the
//! module's own 1.8 V LDO; so one pin high is the whole power-on. The chip
//! then boots in two stages (measured 2026-10-16): the boot ROM prints its
//! register banner at 115200 ("Leaving the BROM"), then the second-stage
//! bootloader logs at 921600 ("Jump to addr 0x8013000") and the firmware it
//! jumps to emits one NMEA sentence set per second (16 sentences, ~440 bytes)
//! at 921600 8N1.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use embassy_futures::select::{select, Either};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::usart::{self, Uart as DmaUart, UartRx};
use embassy_stm32::{bind_interrupts, peripherals, Peri};
use embassy_stm32::{dma, mode::Async};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use wrist_nmea::Sentence;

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
    pub en: Peri<'static, peripherals::PG5>,
    pub wake: Peri<'static, peripherals::PD1>,
    pub tx_dma: Peri<'static, peripherals::GPDMA1_CH4>,
    pub rx_dma: Peri<'static, peripherals::GPDMA1_CH5>,
}

/// A GPS cardio session owns the receiver while it runs.
static WANTED: AtomicBool = AtomicBool::new(false);
static CONTROL_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
const DEFAULT_BAUD: u32 = 921_600;

/// What the last sentences said, for the status line and the glass.
static QUALITY: AtomicU8 = AtomicU8::new(0);
static SATS: AtomicU8 = AtomicU8::new(0);
static IN_VIEW: AtomicU8 = AtomicU8::new(0);
static LAT_E7: AtomicU32 = AtomicU32::new(0);
static LON_E7: AtomicU32 = AtomicU32::new(0);
static HAVE_POSITION: AtomicBool = AtomicBool::new(false);
static SENTENCES_OK: AtomicU32 = AtomicU32::new(0);
static SENTENCES_BAD: AtomicU32 = AtomicU32::new(0);
static BYTES: AtomicU32 = AtomicU32::new(0);
static POWERED: AtomicBool = AtomicBool::new(false);
/// Uptime of the last valid position; stale fixes are omitted from recordings.
static FIX_AT_MS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub fn set_wanted(on: bool) {
    WANTED.store(on, Ordering::Relaxed);
    if !on {
        HAVE_POSITION.store(false, Ordering::Relaxed);
    }
    CONTROL_CHANGED.signal(());
}

/// The status line: power, counts, and the last fix.
pub fn write_status(uart: Uart) {
    uart.write_str("[gps] ");
    uart.write_str(if POWERED.load(Ordering::Relaxed) { "on" } else { "off" });
    uart.write_str(", bytes ");
    uart.write_u32(BYTES.load(Ordering::Relaxed));
    uart.write_str(", sentences ok ");
    uart.write_u32(SENTENCES_OK.load(Ordering::Relaxed));
    uart.write_str(" bad ");
    uart.write_u32(SENTENCES_BAD.load(Ordering::Relaxed));
    uart.write_str(", quality ");
    uart.write_u32(u32::from(QUALITY.load(Ordering::Relaxed)));
    uart.write_str(", sats used ");
    uart.write_u32(u32::from(SATS.load(Ordering::Relaxed)));
    uart.write_str(" in view ");
    uart.write_u32(u32::from(IN_VIEW.load(Ordering::Relaxed)));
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

fn note(sentence: &Sentence) {
    match sentence {
        Sentence::Gga(gga) => {
            QUALITY.store(gga.quality, Ordering::Relaxed);
            SATS.store(gga.sats, Ordering::Relaxed);
            if gga.quality == 0 {
                HAVE_POSITION.store(false, Ordering::Relaxed);
            } else if let (Some(lat), Some(lon)) = (gga.lat_e7, gga.lon_e7) {
                LAT_E7.store(lat.cast_unsigned(), Ordering::Relaxed);
                LON_E7.store(lon.cast_unsigned(), Ordering::Relaxed);
                FIX_AT_MS.store(
                    u32::try_from(Instant::now().as_millis()).unwrap_or(u32::MAX),
                    Ordering::Relaxed,
                );
                HAVE_POSITION.store(true, Ordering::Relaxed);
            } else {
                HAVE_POSITION.store(false, Ordering::Relaxed);
            }
        }
        Sentence::Rmc(rmc) if !rmc.valid => {
            HAVE_POSITION.store(false, Ordering::Relaxed);
        }
        Sentence::Gsv { in_view } => IN_VIEW.store(*in_view, Ordering::Relaxed),
        _ => {}
    }
}

/// The last fix, only while powered and at most two seconds old.
pub fn position() -> Option<(i32, i32)> {
    (POWERED.load(Ordering::Relaxed)
        && HAVE_POSITION.load(Ordering::Relaxed)
        && Instant::now().as_millis().saturating_sub(u64::from(FIX_AT_MS.load(Ordering::Relaxed)))
            <= 2000)
        .then(|| {
            (
                LAT_E7.load(Ordering::Relaxed).cast_signed(),
                LON_E7.load(Ordering::Relaxed).cast_signed(),
            )
        })
}

/// Own the module for the life of the image, powering it during GPS cardio.
#[embassy_executor::task]
pub async fn run(mut pins: Pins) -> ! {
    // Before any pin is touched: a refused slot leaves `GNSS_EN` alone.
    while !crate::modules::allowed(crate::modules::Slot::Link2) {
        Timer::after_secs(1).await;
    }
    let uart = Uart::best_effort();
    let mut en = Output::new(pins.en, Level::Low, Speed::Low);
    let mut wake = Output::new(pins.wake, Level::Low, Speed::Low);
    loop {
        while !WANTED.load(Ordering::Relaxed) {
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
            WANTED.store(false, Ordering::Relaxed);
            continue;
        };
        let (tx, mut rx) = serial.split();
        wake.set_high();
        en.set_high();
        POWERED.store(true, Ordering::Relaxed);
        uart.write_str("[gps] on: GNSS_EN high; USART2 DMA-until-idle RX at ");
        uart.write_u32(DEFAULT_BAUD);
        uart.write_line("");
        serve(&mut rx).await;
        en.set_low();
        wake.set_low();
        POWERED.store(false, Ordering::Relaxed);
        HAVE_POSITION.store(false, Ordering::Relaxed);
        // Dropping both halves stops DMA and releases the UART's Stop lock.
        drop(rx);
        drop(tx);
        uart.write_line("[gps] off (GNSS_EN low; UART/DMA released)");
    }
}

/// Read and decode until the workout ends.
async fn serve(rx: &mut UartRx<'_, Async>) {
    let mut line = [0u8; 128];
    let mut len = 0;
    let mut overflow = false;
    let mut chunk = [0u8; 1024];
    while WANTED.load(Ordering::Relaxed) {
        match select(CONTROL_CHANGED.wait(), rx.read_until_idle(&mut chunk)).await {
            Either::First(()) => {}
            Either::Second(Err(_)) => Timer::after_millis(50).await,
            Either::Second(Ok(n)) => {
                BYTES.fetch_add(u32::try_from(n).unwrap_or(0), Ordering::Relaxed);
                for &byte in &chunk[..n] {
                    if byte == b'\n' {
                        if !overflow && len != 0 {
                            consume(&line[..len]);
                        }
                        len = 0;
                        overflow = false;
                    } else if len < line.len() {
                        line[len] = byte;
                        len += 1;
                    } else {
                        overflow = true;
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
            note(&sentence);
        }
        Err(_) => {
            SENTENCES_BAD.fetch_add(1, Ordering::Relaxed);
        }
    }
}

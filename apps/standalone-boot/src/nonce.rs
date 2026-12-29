//! The random number each workout and each claim of the archive is named with, drawn before it is
//! asked for (`HARDWARE.md`, "Random number generator").

use core::cell::Cell;

use embassy_futures::yield_now;
use embassy_stm32::pac::rng::vals::{Clkdiv, Htcfg, Nistc, RngConfig1, RngConfig2, RngConfig3};
use embassy_stm32::pac::rng::Rng as Block;
use embassy_stm32::{pac, peripherals, rcc, uid, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};
use wrist_workout::Nonce;

use crate::rtc;
use crate::uart::Uart;

static DRAWN: Mutex<CriticalSectionRawMutex, Cell<Option<Nonce>>> = Mutex::new(Cell::new(None));

/// [`DRAWN`] was asked for.
static TAKEN: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The nonce for one start or claim, used up even if that fails, and whether it was drawn: if none
/// was ready, it is made of this watch, its clock and its uptime.
pub fn take() -> (Nonce, bool) {
    let drawn = DRAWN.lock(|d| d.take());
    TAKEN.signal(());
    (drawn.unwrap_or_else(made), drawn.is_some())
}

fn made() -> Nonce {
    let mut seed = [0; 28];
    seed[..12].copy_from_slice(uid::uid());
    seed[12..20].copy_from_slice(&rtc::now_civil().map_or(0, rtc::seconds_of).to_le_bytes());
    seed[20..].copy_from_slice(&Instant::now().as_ticks().to_le_bytes());
    Nonce::from_seed(&seed)
}

const TRIES: u32 = 3;

/// Draws the next nonce at boot and after each [`take`]. The generator and its clock are on only
/// within [`draw`].
#[embassy_executor::task]
pub async fn draws(rng: Peri<'static, peripherals::RNG>) -> ! {
    let uart = Uart::best_effort();
    loop {
        let mut drawn = draw(&rng);
        for _ in 1..TRIES {
            if drawn.is_ok() {
                break;
            }
            yield_now().await;
            drawn = draw(&rng);
        }
        match drawn {
            Ok(nonce) => DRAWN.lock(|d| d.set(Some(nonce))),
            Err(why) => {
                let mut out = uart.lines();
                out.write_str("[workout] no random number for the next name: ");
                out.write_line(why);
            }
        }
        TAKEN.wait().await;
    }
}

/// Over ten times what the clock's start and the generator's take.
const WITHIN: Duration = Duration::from_millis(1);

fn draw(_: &Peri<'static, peripherals::RNG>) -> Result<Nonce, &'static str> {
    let deadline = Instant::now() + WITHIN;
    pac::RCC.cr().modify(|w| w.set_hsi48on(true));
    let drawn = if comes(deadline, || pac::RCC.cr().read().hsi48rdy()) {
        rcc::enable_and_reset::<peripherals::RNG>();
        let drawn = from(pac::RNG, deadline);
        pac::RNG.cr().modify(|w| w.set_rngen(false));
        // Two of the generator's clocks before it stops, at the core's own 48 MHz.
        cortex_m::asm::delay(8);
        rcc::disable::<peripherals::RNG>();
        drawn
    } else {
        Err("HSI48 did not start")
    };
    pac::RCC.cr().modify(|w| w.set_hsi48on(false));
    drawn
}

/// The first number of the generator, started afresh.
fn from(rng: Block, deadline: Instant) -> Result<Nonce, &'static str> {
    // Configuration C, the oscillators off with the generator. A write counts only with CONDRST.
    rng.cr().write(|w| {
        w.set_condrst(true);
        w.set_nistc(Nistc::Default);
        w.set_rng_config1(RngConfig1::ConfigC);
        w.set_rng_config2(RngConfig2::LowPower);
        w.set_rng_config3(RngConfig3::ConfigC);
        w.set_clkdiv(Clkdiv::NoDiv);
    });
    if !comes(deadline, || rng.cr().read().condrst()) {
        return Err("the generator did not reset");
    }
    rng.htcr().write(|w| w.set_htcfg(Htcfg::Recommended));
    rng.cr().modify(|w| {
        w.set_condrst(false);
        w.set_rngen(true);
    });
    loop {
        if !comes(deadline, || {
            let sr = rng.sr().read();
            sr.drdy() || sr.seis() || sr.ceis()
        }) {
            return Err("the generator gave none");
        }
        let n = rng.dr().read();
        let sr = rng.sr().read();
        if sr.ceis() || sr.cecs() {
            return Err("the generator's clock failed");
        }
        // It reads 0 too when the noise failed since.
        if sr.seis() || sr.secs() || n == 0 {
            return Err("the generator's noise failed its test");
        }
        if let Some(nonce) = Nonce::new(n) {
            return Ok(nonce);
        }
    }
}

fn comes(deadline: Instant, ready: impl Fn() -> bool) -> bool {
    while !ready() {
        if Instant::now() >= deadline {
            return ready();
        }
    }
    true
}

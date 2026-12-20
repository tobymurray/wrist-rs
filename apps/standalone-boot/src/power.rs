//! Whether a cable is in (`HARDWARE.md`, "Power-source detection"), and what a stretch on battery
//! cost.

use core::cell::{Cell, RefCell};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use embassy_futures::select::select3;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_sync::watch::{Receiver, Watch};
use wrist_logic::maybe::Maybe;
use wrist_logic::power::{
    BatteryRun, BatteryRuns, Cancel, Charge, InputSampling, Profile, ProfileAct, ProfileState, Recorded, StopInput,
    Stretch, Tenths, PROFILE_MINUTES,
};
use embassy_time::{Duration, Instant, Timer};

use crate::mmio::{gpio, read32, write32, Named, GPIO_BSRR, GPIO_IDR, PWR_CR1, PWR_SVMCR};
use crate::{pmic, uart::Uart};

const PD_PORT_STATUS_1: u8 = 0x0E;
const PD_ATTACH: u8 = 1 << 0;
/// PCA9420 datasheet Rev 4.2, Tables 11 to 15: write 1 to clear.
const PMIC_SUB_INT: [u8; 3] = [0x02, 0x04, 0x06];
const PMIC_SUB_INT0_MASK: u8 = 0x03;
const PMIC_IN_PWR: u8 = 1 << 0;
const DAM_DETECT: (u32, u32) = gpio(wrist_board::pins::DAM_DETECT);
const PWR_INT_L: (u32, u32) = gpio(wrist_board::pins::PWR_INT_L);
const PINS: [wrist_board::Pin; 3] =
    [wrist_board::pins::SENSOR1_MOSI, wrist_board::pins::DEBUG_TX, wrist_board::pins::SENSORBODY_MISO];

static INTERRUPTS: AtomicU32 = AtomicU32::new(0);
static SAMPLES: AtomicU32 = AtomicU32::new(0);
static MASK: AtomicU32 = AtomicU32::new(u32::MAX);

const UNKNOWN: u8 = 0;
const BATTERY: u8 = 1;
const EXTERNAL: u8 = 2;

static INPUT: AtomicU8 = AtomicU8::new(UNKNOWN);

static CHANGES: Watch<CriticalSectionRawMutex, u8, 4> = Watch::new();

static RUNS: Mutex<CriticalSectionRawMutex, RefCell<BatteryRuns>> = Mutex::new(RefCell::new(BatteryRuns::NEW));

static CHARGE: Mutex<CriticalSectionRawMutex, Cell<Charge>> = Mutex::new(Cell::new(Charge::UNKNOWN));

static PROFILE: Mutex<CriticalSectionRawMutex, Cell<Maybe<Profile>>> = Mutex::new(Cell::new(Maybe::Empty));

/// `power profile stop` was typed.
static PROFILE_STOP: AtomicBool = AtomicBool::new(false);

/// A profile was armed or asked to stop, or a workout started or ended while one runs.
static PROFILE_KICK: Signal<CriticalSectionRawMutex, ()> = Signal::new();

static STOP_INPUT: Mutex<CriticalSectionRawMutex, RefCell<StopInput>> = Mutex::new(RefCell::new(StopInput::new()));

/// `None` once every receiver is handed out.
pub type Changes = Option<Receiver<'static, CriticalSectionRawMutex, u8, 4>>;

/// `None` while neither chip has answered.
pub fn external_input() -> Option<bool> {
    match INPUT.load(Ordering::Relaxed) {
        BATTERY => Some(false),
        EXTERNAL => Some(true),
        _ => None,
    }
}

pub fn on_battery() -> bool {
    external_input() == Some(false)
}

/// One per task, taken at its start.
pub fn changes() -> Changes {
    CHANGES.receiver()
}

pub async fn wait_while_on_battery(changes: &mut Changes) {
    wait_until(changes, false).await;
}

pub async fn wait_until_on_battery(changes: &mut Changes) {
    wait_until(changes, true).await;
}

async fn wait_until(changes: &mut Changes, battery: bool) {
    while on_battery() != battery {
        match changes {
            Some(rx) => {
                rx.changed().await;
            }
            None => embassy_time::Timer::after_secs(5).await,
        }
    }
}

/// At boot, before any awaited transfer: the PMIC pulls `PWR_INT_L` low when input power
/// comes or goes. `SUB_INT0_MASK` as read back, or `None` if the PMIC did not answer.
pub fn arm_input_interrupt(bus: &mut pmic::AsyncBus) -> Option<u8> {
    let pmic = wrist_board::i2c::PCA9420_PMIC;
    let mut mask = [0];
    bus.blocking_write_read(pmic, &[PMIC_SUB_INT0_MASK], &mut mask).ok()?;
    bus.blocking_write(pmic, &[PMIC_SUB_INT0_MASK, mask[0] & !PMIC_IN_PWR]).ok()?;
    bus.blocking_write_read(pmic, &[PMIC_SUB_INT0_MASK], &mut mask).ok()?;
    MASK.store(u32::from(mask[0]), Ordering::Relaxed);
    Some(mask[0])
}

/// The input, sampled when [`InputSampling`] says.
pub struct Sampler {
    when: InputSampling,
    line_was_low: bool,
}

impl Sampler {
    pub const fn new() -> Self {
        Self { when: InputSampling::new(), line_was_low: false }
    }

    pub fn due(&self, line_low: bool, new_minute: bool) -> bool {
        self.when.due(Instant::now().as_millis(), line_low, new_minute)
    }

    /// Rounded up to a tick, so the sample is due once it comes.
    pub fn next(&self, line_low: bool) -> Option<Instant> {
        self.when.next(line_low).map(|ms| Instant::from_ticks(0) + Duration::from_millis(ms))
    }

    pub async fn service(&mut self, bus: &mut pmic::AsyncBus) {
        let began = Instant::now().as_millis();
        let mut cable = false;
        SAMPLES.fetch_add(1, Ordering::Relaxed);
        // Fallen since the last sample left it.
        let changed = line_low() && !self.line_was_low;
        // Cleared before the input is read, so a change after the read raises the line again.
        for reg in PMIC_SUB_INT {
            let mut flags = [0];
            let read = bus.write_read(wrist_board::i2c::PCA9420_PMIC, &[reg], &mut flags).await;
            if read.is_ok() && flags[0] != 0 {
                let in_pwr = reg == PMIC_SUB_INT[0] && flags[0] & PMIC_IN_PWR != 0;
                if in_pwr {
                    INTERRUPTS.fetch_add(1, Ordering::Relaxed);
                }
                let cleared = bus.write(wrist_board::i2c::PCA9420_PMIC, &[reg, flags[0]]).await;
                cable |= in_pwr && cleared.is_ok();
            }
        }
        self.when.sampled(began, cable);
        let mut port = [0];
        let attached = bus
            .write_read(wrist_board::i2c::STUSB4500_USB_PD, &[PD_PORT_STATUS_1], &mut port)
            .await
            .ok()
            .map(|()| port[0] & PD_ATTACH != 0);
        let mut status = [0];
        let charger = bus
            .write_read(wrist_board::i2c::PCA9420_PMIC, &[wrist_logic::power::pca9420::CHG_STATUS_1], &mut status)
            .await
            .ok()
            .map(|()| status[0]);
        let usb = wrist_logic::power::external_power(attached, charger);
        self.line_was_low = line_low();
        let now = Instant::now().as_millis();
        let host = crate::console::host_active();
        crate::sleep::input(STOP_INPUT.lock(|s| s.borrow_mut().sample(now, usb, changed, host)));
        let code = match usb {
            None => UNKNOWN,
            Some(false) => BATTERY,
            Some(true) => EXTERNAL,
        };
        if INPUT.swap(code, Ordering::Relaxed) != code {
            // `HARDWARE.md`, "What the image turns off".
            let bsrr = if code == BATTERY { 1 << (DAM_DETECT.1 + 16) } else { 1 << DAM_DETECT.1 };
            unsafe { write32(DAM_DETECT.0 + GPIO_BSRR, bsrr) };
            RUNS.lock(|r| r.borrow_mut().input(code == BATTERY, Instant::now().as_millis()));
            CHANGES.sender().send(code);
        }
    }
}

pub fn note_reading(s: &pmic::Snapshot) {
    let now = Instant::now().as_millis();
    let avg_ua = s.avg_current_raw.map(pmic::current_ua);
    let soc_x10 = s.soc_raw.map(|raw| u16::try_from(pmic::soc_tenths(raw)).unwrap_or(1000));
    let settled = RUNS.lock(|r| {
        r.borrow_mut().reading(
            now,
            avg_ua,
            soc_x10,
            s.tte_raw.and_then(wrist_logic::power::tte_seconds),
            s.status2.map(wrist_logic::power::hibernating),
        )
    });
    let charge = Charge { soc_x10, mv: s.vcell_raw.map(pmic::vcell_mv) };
    CHARGE.lock(|c| c.set(charge));
    crate::workout::reading(avg_ua, charge, settled);
}

/// A workout started or ended: a running profile is stepped at once.
pub fn workout_changed() {
    if PROFILE.lock(|c| c.get()).get().is_some_and(|p| matches!(p.state(), ProfileState::Running { .. })) {
        PROFILE_KICK.signal(());
    }
}

/// The run a workout starting at `now_ms` counts the battery over.
pub fn run_from(now_ms: u64) -> BatteryRun {
    RUNS.lock(|r| r.borrow().run_from(now_ms))
}

/// The battery as the gauge last read it.
pub fn charge() -> Charge {
    CHARGE.lock(|c| c.get())
}

pub async fn command(args: &[u8], uart: Uart) {
    let text = core::str::from_utf8(args).unwrap_or("").trim();
    if let Some(rest) = text.strip_prefix("sleep") {
        return crate::sleep::command(rest, uart).await;
    }
    if text == "gauge" {
        return pmic::write_last_gauge(&mut uart.lines()).await;
    }
    if text == "mark" {
        let marked = RUNS.lock(|r| r.borrow_mut().mark(Instant::now().as_millis(), None));
        return uart.write_line(if marked { "[power] a new stretch on battery from now" } else { "[power] not on battery" });
    }
    if let Some(rest) = text.strip_prefix("profile") {
        return profile_command(rest.trim(), uart);
    }
    if !text.is_empty() {
        return uart.write_line(
            "[power] usage: power | power mark | power profile [minutes|stop] | power gauge | power sleep [on|off|status|clear-crash]",
        );
    }
    uart.write_str("[power] input ");
    uart.write_line(match external_input() {
        Some(true) => "external (USB)",
        Some(false) => "battery",
        None => "unknown (neither the PMIC nor the USB-PD controller answered)",
    });
    let stop = STOP_INPUT.lock(|s| *s.borrow());
    uart.write_str("[power] unanswered input reads in a row ");
    uart.write_u32(stop.misses());
    uart.write_line(if stop.assumed_battery() {
        "; Stop treats the input as battery (no USB host on the link)"
    } else {
        "; Stop follows the input"
    });
    uart.write_str("[power] PWR_INT_L ");
    uart.write_str(if line_low() { "low" } else { "high" });
    uart.write_str(", input interrupts ");
    uart.write_u32(INTERRUPTS.load(Ordering::Relaxed));
    uart.write_str(", samples ");
    uart.write_u32(SAMPLES.load(Ordering::Relaxed));
    uart.write_str(", SUB_INT0_MASK ");
    match u8::try_from(MASK.load(Ordering::Relaxed)) {
        Ok(mask) => uart.write_hex8(mask),
        Err(_) => uart.write_str("not set"),
    }
    uart.write_line("");
    uart.pace().await;
    let runs = RUNS.lock(|r| *r.borrow());
    let now = Instant::now().as_millis();
    if let Some(p) = PROFILE.lock(|c| c.get()).get() {
        uart.write_str("[power] profile: ");
        write_profile(uart, &p, Some(now));
        uart.write_line("");
    }
    if let Some(run) = runs.current(now) {
        write_run(uart, "[power] on battery now: ", &run);
    }
    if runs.finished().is_empty() {
        uart.write_line("[power] no stretch on battery finished since boot");
    }
    for (i, run) in runs.finished().iter().enumerate() {
        if i == 0 {
            write_run(uart, "[power] last on battery: ", run);
        } else {
            uart.write_str("[power] earlier on battery, until ");
            write_duration(uart, (now - run.last_ms()) / 1000);
            write_run(uart, " ago: ", run);
        }
        uart.pace().await;
    }
    uart.write_str("[power] PWR_CR1 ");
    uart.write_hex32(unsafe { read32(PWR_CR1) });
    uart.write_str(" PWR_SVMCR ");
    uart.write_hex32(unsafe { read32(PWR_SVMCR) });
    uart.write_line("");
    uart.write_str("[power] pins:");
    for (i, pin) in PINS.into_iter().enumerate() {
        let _ = write!(uart.lines(), "{} {}", if i == 0 { "" } else { "," }, Named(pin));
    }
    uart.write_line("");
    uart.pace().await;
    pmic::write_gauge_config(&mut uart.lines());
    uart.pace().await;
    crate::write_buttons(uart);
    uart.pace().await;
    crate::sleep::command("", uart).await;
}

fn write_run(uart: Uart, label: &str, run: &BatteryRun) {
    let s = run.seconds();
    uart.write_str(label);
    write_duration(uart, s);
    if let Some(stretch) = run.label() {
        uart.write_str(" (");
        uart.write_str(stretch.word());
        uart.write_str(")");
    }
    uart.write_str(", mean ");
    let _ = write!(uart.lines(), "{}", run.mean());
    if let (Some(a), Some(b)) = (run.first_soc_x10, run.last_soc_x10) {
        let _ = write!(uart.lines(), ", charge {} % to {} %", Tenths(a.into()), Tenths(b.into()));
    }
    uart.write_str(", the gauge's time to empty ");
    match run.last_tte_s {
        Some(t) => write_duration(uart, u64::from(t)),
        None => uart.write_str("unknown"),
    }
    uart.write_str(", the gauge hibernating at ");
    uart.write_u32(run.hibernating);
    uart.write_str(" of ");
    uart.write_u32(run.hib_known);
    uart.write_str(" readings");
    uart.write_line("");
}

pub fn write_duration(uart: Uart, s: u64) {
    let (d, h, m) = (s / 86_400, s / 3600 % 24, s / 60 % 60);
    let part = |v: u64, unit: &str| {
        uart.write_u32(u32::try_from(v).unwrap_or(u32::MAX));
        uart.write_str(unit);
    };
    if d > 0 {
        part(d, " d ");
        part(h, " h");
    } else if h > 0 {
        part(h, " h ");
        part(m, " min");
    } else {
        part(m, " min");
    }
}

/// `power profile [minutes|stop]`.
fn profile_command(args: &str, uart: Uart) {
    let active = PROFILE.lock(|c| c.get()).get().is_some_and(|p| p.active());
    if args == "stop" {
        if !active {
            return uart.write_line("[power] no profile armed or running");
        }
        PROFILE_STOP.store(true, Ordering::Relaxed);
        PROFILE_KICK.signal(());
        return uart.write_line("[power] profile stopping");
    }
    let minutes = if args.is_empty() { Some(10) } else { args.parse::<u32>().ok().filter(|m| PROFILE_MINUTES.contains(m)) };
    let Some(minutes) = minutes else {
        uart.write_str("[power] usage: power profile [minutes, ");
        uart.write_u32(*PROFILE_MINUTES.start());
        uart.write_str(" to ");
        uart.write_u32(*PROFILE_MINUTES.end());
        return uart.write_line("; 10 by default|stop]");
    };
    if active {
        return uart.write_line("[power] a profile is armed or running already; `power profile stop` first");
    }
    PROFILE.lock(|p| p.set(Maybe::Full(Profile::new(minutes))));
    PROFILE_KICK.signal(());
    uart.write_str("[power] profile armed: ");
    write_stretches(uart);
    uart.write_str(" ");
    uart.write_u32(minutes);
    uart.write_line(
        " min each, marked, on the face, from when the cable comes out; the cable going back in or a workout not the profile's cancels it",
    );
}

fn write_stretches(uart: Uart) {
    uart.write_str(Stretch::Idle.word());
    uart.write_str(", ");
    uart.write_str(Stretch::Workout.word());
    uart.write_str(" and ");
    uart.write_str(Stretch::Gps.word());
}

/// Where `p` is; with `now`, how long its stretch has left.
fn write_profile(uart: Uart, p: &Profile, now: Option<u64>) {
    match p.state() {
        ProfileState::Armed => {
            uart.write_str("armed, waiting for the cable to come out, then ");
            write_stretches(uart);
            uart.write_str(" ");
            uart.write_u32(p.minutes());
            uart.write_str(" min each");
        }
        ProfileState::Running { stretch, .. } => {
            uart.write_str(stretch.word());
            match (now, p.due_ms()) {
                (Some(now), Some(due)) => {
                    let left = due.saturating_sub(now) / 1000;
                    uart.write_str(", ");
                    uart.write_u32(u32::try_from(left / 60).unwrap_or(u32::MAX));
                    uart.write_str(" min ");
                    uart.write_u32(u32::try_from(left % 60).unwrap_or(0));
                    uart.write_str(" s left of ");
                }
                _ => uart.write_str(" for "),
            }
            uart.write_u32(p.minutes());
            uart.write_str(" min");
        }
        ProfileState::Done => uart.write_str("done"),
        ProfileState::Cancelled { cause, during } => {
            uart.write_str("cancelled");
            if let Some(stretch) = during {
                uart.write_str(" during ");
                uart.write_str(stretch.word());
            }
            uart.write_str(match cause {
                Cancel::Cable => ": the cable went in",
                Cancel::InputLost => ": neither chip told the input",
                Cancel::Command => " by `power profile stop`",
                Cancel::Recording => ": a workout the profile did not start was recording",
                Cancel::NotStarted => ": its workout did not start",
                Cancel::Ended => ": its workout ended before the stretch did",
                Cancel::Route => ": its workout's route was not the stretch's",
            });
        }
    }
}

async fn profile_act(uart: Uart, act: ProfileAct) {
    match act {
        ProfileAct::Mark(label) => {
            let marked = RUNS.lock(|r| r.borrow_mut().mark(Instant::now().as_millis(), label));
            if marked {
                uart.write_str("[power] a new stretch on battery from now");
                if let Some(stretch) = label {
                    uart.write_str(" (");
                    uart.write_str(stretch.word());
                    uart.write_str(")");
                }
                uart.write_line("");
            }
        }
        ProfileAct::Face => {
            crate::to_face();
            crate::wake_display();
        }
        ProfileAct::Start { gps } => {
            let id = crate::workout::start_cardio(uart, gps).await;
            PROFILE.lock(|cell| {
                if let Some(mut p) = cell.get().get() {
                    p.started(id);
                    cell.set(Maybe::Full(p));
                }
            });
        }
        ProfileAct::Stop(id) => crate::workout::stop_recording(uart, id).await,
    }
}

fn recorded() -> Option<Recorded> {
    crate::workout::recorded().map(|(id, route)| Recorded { id, route })
}

/// Runs an armed profile: each step when its time comes, the input changes, a workout starts or
/// ends, it is stopped, or its acts have just run.
#[embassy_executor::task]
pub async fn profile() -> ! {
    let uart = Uart::best_effort();
    let mut changes = changes();
    loop {
        let stop = PROFILE_STOP.swap(false, Ordering::Relaxed);
        let now = Instant::now().as_millis();
        let recording = recorded();
        let stepped = PROFILE.lock(|cell| {
            let mut p = cell.get().get()?;
            let before = p.state();
            let acts = if stop { p.stop(recording) } else { p.step(now, external_input().map(|e| !e), recording) };
            cell.set(Maybe::Full(p));
            (p.state() != before).then_some((p, acts))
        });
        if let Some((p, acts)) = stepped {
            uart.write_str("[power] profile at ");
            if let Some(c) = crate::rtc::now_civil() {
                crate::rtc::write_civil(uart, c);
                uart.write_str(", ");
            }
            uart.write_str("uptime ");
            uart.write_u32(u32::try_from(now / 1000).unwrap_or(u32::MAX));
            uart.write_str(" s: ");
            write_profile(uart, &p, None);
            uart.write_line("");
            for &act in acts.iter() {
                profile_act(uart, act).await;
            }
            // Stepped again at once, so a refused start cancels its stretch before any wait.
            continue;
        }
        let due = PROFILE.lock(|cell| cell.get().get().and_then(|p| p.due_ms()));
        let timer = async {
            match due {
                Some(at) => Timer::at(Instant::from_millis(at)).await,
                None => core::future::pending().await,
            }
        };
        let change = async {
            match changes.as_mut() {
                Some(rx) => {
                    rx.changed().await;
                }
                None => Timer::after_secs(5).await,
            }
        };
        select3(timer, change, PROFILE_KICK.wait()).await;
    }
}

fn line_low() -> bool {
    let idr = unsafe { read32(PWR_INT_L.0 + GPIO_IDR) };
    idr & (1 << PWR_INT_L.1) == 0
}

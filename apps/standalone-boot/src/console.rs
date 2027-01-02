//! The USB CDC-ACM console: the UART's output mirrored to a host, and commands
//! from it (`HARDWARE.md`, "USB device").

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};
use embassy_futures::select::{select3, select4, Either3, Either4};
use embassy_stm32::usb::{self, Driver};
use embassy_stm32::{bind_interrupts, peripherals, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::pipe::Pipe;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use embassy_usb::driver::EndpointError;
use embassy_usb::class::cdc_acm::device::{CdcAcmClass, Receiver, Sender, State};
use embassy_usb::class::msc::device as msc;
use embassy_usb::{Builder, Handler};
use static_cell::ConstStaticCell;
use wrist_flash::update::Transfer;
use wrist_flash::vectors::Target;
use wrist_logic::console::{Cut, Outlet, Sink, Unconfigured, Up};

use crate::mmio::{
    modify32, read32, PWR_SVMSR, PWR_VOSR, RCC_AHB2ENR1, RCC_AHB2ENR1_OTGEN, SYSCFG_OTGHSPHYCR, SYSCFG_OTGHSPHYTUNER2,
};
use crate::uart::Uart;
use crate::update::{self, FlashMutex};
use crate::{drive, usblog, watchdog};

const OTG_HS_BASE: u32 = 0x4204_0000;
const OTG_GOTGCTL: u32 = OTG_HS_BASE;
const OTG_GUSBCFG: u32 = OTG_HS_BASE + 0x00C;
const OTG_GINTSTS: u32 = OTG_HS_BASE + 0x014;
const OTG_GCCFG: u32 = OTG_HS_BASE + 0x038;
const OTG_DCFG: u32 = OTG_HS_BASE + 0x800;
const OTG_DCTL: u32 = OTG_HS_BASE + 0x804;
const OTG_DSTS: u32 = OTG_HS_BASE + 0x808;
const OTG_PCGCCTL: u32 = OTG_HS_BASE + 0xE00;
const GINTSTS_USBRST: u32 = 1 << 12;
const DCFG_DAD: u32 = 0x7F << 4;
const DCTL_SDIS: u32 = 1 << 1;

static BUILT: AtomicBool = AtomicBool::new(false);
static TERMINAL_OPEN: AtomicBool = AtomicBool::new(false);
static HOST_CONFIGURED: AtomicBool = AtomicBool::new(false);
static HOST_ACTIVE: AtomicBool = AtomicBool::new(false);
static QUIET: AtomicBool = AtomicBool::new(false);

pub fn host_configured() -> bool {
    HOST_CONFIGURED.load(Ordering::Relaxed)
}

/// Configured now and not suspended, as an unplugged cable leaves it.
pub fn host_active() -> bool {
    HOST_ACTIVE.load(Ordering::Relaxed)
}

pub fn quiet(on: bool) {
    QUIET.store(on, Ordering::Relaxed);
}

/// Whether the block's registers can be read without a bus fault.
fn clocked() -> bool {
    BUILT.load(Ordering::Relaxed) && unsafe { read32(RCC_AHB2ENR1) } & RCC_AHB2ENR1_OTGEN != 0
}

#[derive(Clone, Copy)]
enum UsbState {
    None,
    Waiting,
    Addressed,
    Terminal,
    Stopped,
}

impl UsbState {
    const fn word(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Waiting => "wait",
            Self::Addressed => "addr",
            Self::Terminal => "term",
            Self::Stopped => "stop",
        }
    }
}

fn state() -> UsbState {
    if !BUILT.load(Ordering::Relaxed) {
        return UsbState::None;
    }
    if TERMINAL_OPEN.load(Ordering::Relaxed) {
        return if host_reading() { UsbState::Terminal } else { UsbState::Stopped };
    }
    if clocked() && unsafe { read32(OTG_DCFG) } & DCFG_DAD != 0 {
        return UsbState::Addressed;
    }
    UsbState::Waiting
}

/// The link's state, then the supply and PHY registers.
pub fn write_phy_regs(uart: Uart) {
    uart.write_str("[usb] state ");
    uart.write_str(state().word());
    uart.write_line("");
    for (name, addr) in [
        ("PWR_VOSR   ", PWR_VOSR),
        ("PWR_SVMSR  ", PWR_SVMSR),
        ("OTGHSPHYCR ", SYSCFG_OTGHSPHYCR),
        ("OTGHSPHYTN2", SYSCFG_OTGHSPHYTUNER2),
    ] {
        uart.write_str("  ");
        uart.write_str(name);
        uart.write_str(" = ");
        uart.write_hex32(unsafe { read32(addr) });
        uart.write_line("");
    }
}

pub fn write_core_regs(uart: Uart) {
    if !clocked() {
        uart.write_line("  OTG_HS unclocked; no core registers");
        return;
    }
    for (name, addr) in [
        ("GOTGCTL", OTG_GOTGCTL),
        ("GUSBCFG", OTG_GUSBCFG),
        ("GINTSTS", OTG_GINTSTS),
        ("GCCFG  ", OTG_GCCFG),
        ("DCFG   ", OTG_DCFG),
        ("DCTL   ", OTG_DCTL),
        ("DSTS   ", OTG_DSTS),
        ("PCGCCTL", OTG_PCGCCTL),
    ] {
        uart.write_str("  ");
        uart.write_str(name);
        uart.write_str(" = ");
        uart.write_hex32(unsafe { read32(addr) });
        uart.write_line("");
    }
}

bind_interrupts!(struct Irqs {
    OTG_HS => usb::InterruptHandler<peripherals::USB_OTG_HS>;
});

pub type Usb<'d> = Driver<'d, peripherals::USB_OTG_HS>;

const CONTROL_PACKET: u16 = 64;
/// High speed fixes a bulk packet at 512 bytes (USB 2.0, 5.8.3); Windows refuses 64.
pub const BULK_PACKET: u16 = 512;

/// How long a host's bus reset may sit unserviced before the link counts as
/// wedged.
const WEDGE_MS: u32 = 500;
const WEDGE_POLL_MS: u32 = 100;

static REENUMERATED: AtomicBool = AtomicBool::new(false);
static UNCONFIGURED: Mutex<CriticalSectionRawMutex, RefCell<Unconfigured>> = Mutex::new(RefCell::new(Unconfigured::new()));
const UNCONFIGURED_WHY: &str = "host left the link addressed and unconfigured for ms";

fn unconfigured<R>(f: impl FnOnce(&mut Unconfigured) -> R) -> R {
    UNCONFIGURED.lock(|u| f(&mut u.borrow_mut()))
}

struct LinkWatcher {
    configured: bool,
}

impl LinkWatcher {
    /// For a link just built, which no host has reset yet.
    fn new() -> Self {
        REENUMERATED.store(false, Ordering::Relaxed);
        unconfigured(Unconfigured::built);
        Self { configured: false }
    }
}

impl Handler for LinkWatcher {
    fn reset(&mut self) {
        if self.configured {
            REENUMERATED.store(true, Ordering::Relaxed);
        }
        self.configured = false;
        HOST_ACTIVE.store(false, Ordering::Relaxed);
        unconfigured(Unconfigured::reset);
    }

    fn addressed(&mut self, addr: u8) {
        // `embassy-usb` takes a new address on a configured link without a word about the configuration.
        unconfigured(|u| u.addressed(addr, self.configured));
    }

    fn configured(&mut self, configured: bool) {
        self.configured = configured;
        HOST_ACTIVE.store(configured, Ordering::Relaxed);
        unconfigured(|u| u.configured(configured));
        if configured {
            HOST_CONFIGURED.store(true, Ordering::Relaxed);
        }
    }

    fn suspended(&mut self, suspended: bool) {
        HOST_ACTIVE.store(self.configured && !suspended, Ordering::Relaxed);
    }
}

static OUT: Pipe<CriticalSectionRawMutex, 8192> = Pipe::new();
/// What goes into [`OUT`].
static CUT: Mutex<CriticalSectionRawMutex, RefCell<Cut>> = Mutex::new(RefCell::new(Cut::new()));

struct OutSink;

impl Sink for OutSink {
    fn write(&mut self, bytes: &[u8]) -> usize {
        OUT.try_write(bytes).unwrap_or(0)
    }
}

/// Queues what fits of `bytes` and drops the rest; whether all of it went.
pub fn tee(bytes: &[u8]) -> bool {
    crate::ble::tee(bytes);
    usb_only(bytes)
}

/// Queues what fits of `bytes` for the USB host alone: not the UART, nor the Bluetooth mirror.
pub fn usb_only(bytes: &[u8]) -> bool {
    CUT.lock(|c| c.try_borrow_mut().is_ok_and(|mut c| c.feed(bytes, &mut OutSink) == 0))
}

static OUTLET: Mutex<CriticalSectionRawMutex, RefCell<Outlet>> = Mutex::new(RefCell::new(Outlet::new()));

fn outlet<R>(f: impl FnOnce(&mut Outlet) -> R) -> R {
    OUTLET.lock(|o| f(&mut o.borrow_mut()))
}

/// The terminal is open and its host still takes what [`pump`] offers it.
fn host_reading() -> bool {
    TERMINAL_OPEN.load(Ordering::Relaxed) && !outlet(|o| o.stopped(Instant::now().as_millis()))
}

fn clear_out() {
    CUT.lock(|c| {
        OUT.clear();
        if let Ok(mut c) = c.try_borrow_mut() {
            *c = Cut::new();
        }
    });
}

/// Wait, boundedly, for the pipe to be half empty, so long output written in
/// pieces reaches the host whole.
pub async fn make_room() {
    embassy_futures::yield_now().await;
    for _ in 0..40 {
        if !host_reading() || OUT.len() <= OUT.capacity() / 2 {
            return;
        }
        Timer::after_millis(5).await;
    }
}

/// Queues `line` for the host whole, waiting boundedly for room; false if the console is
/// closed, its host has stopped reading, or it stays full.
pub async fn write_whole(line: &[u8]) -> bool {
    /// Room left for other tasks' lines.
    const HEADROOM: usize = 1024;
    for _ in 0..100 {
        if !host_reading() || line.len() + HEADROOM > OUT.capacity() {
            return false;
        }
        if OUT.capacity() - OUT.len() >= line.len() + HEADROOM {
            return tee(line);
        }
        Timer::after_millis(5).await;
    }
    false
}

/// One packet for each OUT endpoint: control's, the console's and the drive's.
const EP_OUT_LEN: usize = (CONTROL_PACKET + 2 * BULK_PACKET) as usize;
static EP_OUT: ConstStaticCell<[u8; EP_OUT_LEN]> = ConstStaticCell::new([0; EP_OUT_LEN]);
static CONFIG_DESC: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
static BOS_DESC: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
static CONTROL_BUF: ConstStaticCell<[u8; 64]> = ConstStaticCell::new([0; 64]);

pub struct Pins {
    pub otg: Peri<'static, peripherals::USB_OTG_HS>,
    pub dp: Peri<'static, peripherals::PA12>,
    pub dm: Peri<'static, peripherals::PA11>,
    pub rcc: Peri<'static, peripherals::RCC>,
}

/// The `OTG_HS` supplies off now, and the crystal and PLL1 from the next Stop
/// exit on.
fn usb_block_off(rcc: &mut Peri<'static, peripherals::RCC>) {
    unsafe { crate::usb_power_off() };
    embassy_stm32::rcc::leave_hse_and_plls_off_after_stop(rcc);
}

/// The crystal, PLL1 and the `OTG_HS` supplies up, or the block off again as
/// [`usb_block_off`] leaves it. Blocks while the crystal starts, since a Stop
/// entry would stop it again.
pub(crate) fn usb_block_on(rcc: &mut Peri<'static, peripherals::RCC>) -> Result<(), &'static str> {
    if !unsafe { crate::start_hse(crate::HSE_POLLS) } {
        return Err("the 16 MHz crystal did not start");
    }
    embassy_stm32::rcc::reconfigure(crate::rcc_config(true), rcc);
    usb_supplies_on(rcc)
}

/// The `OTG_HS` supplies up over a crystal and PLL1 that run, or the block off again as
/// [`usb_block_off`] leaves it.
fn usb_supplies_on(rcc: &mut Peri<'static, peripherals::RCC>) -> Result<(), &'static str> {
    let ready = unsafe { crate::usb_power_ready() };
    if ready.is_err() {
        usb_block_off(rcc);
    }
    ready
}

/// The pid.codes VID and the PID requested from it; `tools/wrist_port.py` and
/// `tools/60-wrist-rs.rules` carry the same pair.
const USB_VID: u16 = 0x1209;
const USB_PID: u16 = 0xD1A1;

fn device_config() -> embassy_usb::Config<'static> {
    let mut config = embassy_usb::Config::new(USB_VID, USB_PID);
    config.manufacturer = Some("wrist-rs");
    config.product = Some("standalone-boot console");
    // The 96-bit unique device ID (RM0456, device electronic signature), so two
    // watches on one host differ.
    config.serial_number = Some(embassy_stm32::uid::uid_hex());
    config.max_packet_size_0 = u8::try_from(CONTROL_PACKET).unwrap_or(64);
    // A miscellaneous device with IADs, so CDC-ACM binds on every host.
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;
    config.composite_with_iads = true;
    config
}

/// The link for the life of the image: parked on battery, rebuilt whenever
/// [`watch_for_wedge`] finds it stuck, and powered up when external power next
/// returns if the USB block is not `up`.
#[embassy_executor::task]
pub async fn service(mut pins: Pins, mut up: bool, flash: &'static FlashMutex) -> ! {
    let ep_out = EP_OUT.take();
    let config_desc = CONFIG_DESC.take();
    let bos_desc = BOS_DESC.take();
    let control_buf = CONTROL_BUF.take();
    let mut memory = drive::Memory::take();
    let mut drive = drive::link();
    let uart = Uart::best_effort();
    let mut generation: u32 = 0;
    let mut changes = crate::power::changes();
    // The supplies alone are off, for a link left unconfigured. Read only while `up`.
    let mut supplies_cut = false;
    if !up {
        crate::power::wait_until_on_battery(&mut changes).await;
    }
    loop {
        if crate::power::on_battery() {
            if up {
                usb_block_off(&mut pins.rcc);
                up = false;
            }
            cable_out(&mut drive);
        }
        crate::power::wait_while_on_battery(&mut changes).await;
        if !up || supplies_cut {
            let on = if up { usb_supplies_on(&mut pins.rcc) } else { usb_block_on(&mut pins.rcc) };
            supplies_cut = false;
            up = say_started(uart, up, on);
            if !up {
                crate::power::wait_until_on_battery(&mut changes).await;
                continue;
            }
        }
        let mut driver_config = usb::Config::default();
        driver_config.vbus_detection = false;
        let driver = Driver::new_hs(
            pins.otg.reborrow(),
            pins.dp.reborrow(),
            pins.dm.reborrow(),
            Irqs,
            &mut ep_out[..],
            driver_config,
        );
        let mut state = State::new();
        let mut drive_state = msc::State::new();
        let mut watcher = LinkWatcher::new();
        let mut builder = Builder::new(
            driver,
            device_config(),
            &mut config_desc[..],
            &mut bos_desc[..],
            &mut [],
            &mut control_buf[..],
        );
        builder.handler(&mut watcher);
        let class = CdcAcmClass::new(&mut builder, &mut state, embassy_usb::class::cdc_acm::device::Config::new());
        let (tx, rx) = class.split();
        let shown = drive.next(drive::asked());
        let mut msc = (shown != drive::Shown::Nothing)
            .then(|| msc::MscClass::new(&mut builder, &mut drive_state, drive::config()));
        let mut device = builder.build();
        BUILT.store(true, Ordering::Relaxed);

        let (why, detail) =
            match select4(
                device.run(),
                pump(tx),
                listen(rx, flash),
                select3(
                    watch_for_wedge(shown != drive::Shown::Nothing),
                    unplugged(),
                    drive::run(&mut drive, shown, msc.as_mut(), &mut memory),
                ),
            )
            .await
            {
                Either4::First(never) | Either4::Second(never) | Either4::Third(never) => never,
                Either4::Fourth(Either3::First(found)) => found,
                Either4::Fourth(Either3::Second(())) => {
                    // Here too: the cable may be back before the block is off.
                    cable_out(&mut drive);
                    ("battery: USB parked", 0)
                }
                Either4::Fourth(Either3::Third(shown)) => ("drive", shown as u32),
            };

        // Soft-disconnect first, so the host sees the device leave.
        TERMINAL_OPEN.store(false, Ordering::Relaxed);
        QUIET.store(false, Ordering::Relaxed);
        unsafe { modify32(OTG_DCTL, 0, DCTL_SDIS) };
        Timer::after_millis(50).await;
        drop(device);
        BUILT.store(false, Ordering::Relaxed);
        HOST_ACTIVE.store(false, Ordering::Relaxed);
        // As a cable pulled and put back does to the PHY: a soft disconnect alone may not reach that
        // host. The clocks stay, since setting them again stops the eMMC's under a transfer.
        if why == UNCONFIGURED_WHY {
            unsafe { crate::usb_power_off() };
            supplies_cut = true;
        }
        generation += 1;
        usblog::note(why, detail);
        say_rebuilt(uart, generation, why, detail);
        Timer::after_millis(200).await;
    }
}

/// Whether the block started, said unless only its supplies had been off.
fn say_started(uart: Uart, was_up: bool, on: Result<(), &'static str>) -> bool {
    match on {
        Err(why) => {
            uart.write_str("[usb] not restarted: ");
            uart.write_line(why);
        }
        Ok(()) if !was_up => uart.write_line("[usb] external power: crystal, PLL1 and USB supplies on again"),
        Ok(()) => {}
    }
    on.is_ok()
}

fn say_rebuilt(uart: Uart, generation: u32, why: &str, detail: u32) {
    uart.write_str("[usb] link rebuilt, generation ");
    uart.write_u32(generation);
    uart.write_str(": ");
    uart.write_str(why);
    uart.write_str(" ");
    uart.write_u32(detail);
    uart.write_line("");
}

/// What the next host is not held to: the drive shown to the last one, and the links it left unconfigured.
fn cable_out(drive: &mut wrist_logic::drive::Link<'_>) {
    drive.unplugged();
    unconfigured(Unconfigured::cable_out);
}

async fn unplugged() {
    while !crate::power::on_battery() {
        Timer::after_millis(u64::from(WEDGE_POLL_MS)).await;
    }
}

/// Resolves with the reason the link needs rebuilding, and a number for the
/// log.
async fn watch_for_wedge(drive: bool) -> (&'static str, u32) {
    let mut pending_ms: u32 = 0;
    loop {
        Timer::after_millis(u64::from(WEDGE_POLL_MS)).await;
        if REENUMERATED.load(Ordering::Relaxed) {
            return (
                "host reset a configured link; endpoints may hold abandoned transfers",
                0,
            );
        }
        let reset_pending = clocked() && unsafe { read32(OTG_GINTSTS) } & GINTSTS_USBRST != 0;
        pending_ms = if reset_pending {
            pending_ms + WEDGE_POLL_MS
        } else {
            0
        };
        if pending_ms >= WEDGE_MS {
            return ("bus reset unserviced for ms", pending_ms);
        }
        // A link with a drive is `drive::run`'s to give up.
        let waited = if drive { None } else { unconfigured(|u| u.waited(WEDGE_POLL_MS)) };
        if let Some(ms) = waited {
            return (UNCONFIGURED_WHY, ms);
        }
    }
}

async fn pump<'d>(mut tx: Sender<'d, Usb<'d>>) -> ! {
    let uart = Uart::best_effort();
    let mut buf = [0u8; BULK_PACKET as usize];
    loop {
        tx.wait_connection().await;
        clear_out();
        outlet(Outlet::taken);
        TERMINAL_OPEN.store(true, Ordering::Relaxed);
        uart.write_line("[usb] console attached; 'help' lists commands");
        loop {
            let n = OUT.read(&mut buf).await;
            while QUIET.load(Ordering::Relaxed) {
                Timer::after_millis(20).await;
            }
            if !offer(&mut tx, &buf[..n]).await {
                break;
            }
            // A zero-length packet ends a transfer that filled its last packet.
            if n == buf.len() && !offer(&mut tx, &[]).await {
                break;
            }
        }
        TERMINAL_OPEN.store(false, Ordering::Relaxed);
    }
}

/// Offers `packet` to the host, marked in [`OUTLET`] until taken; whether the link took it.
async fn offer<'d>(tx: &mut Sender<'d, Usb<'d>>, packet: &[u8]) -> bool {
    outlet(|o| o.offer(Instant::now().as_millis()));
    let taken = tx.write_packet(packet).await.is_ok();
    outlet(Outlet::taken);
    taken
}

async fn listen<'d>(mut rx: Receiver<'d, Usb<'d>>, flash: &'static FlashMutex) -> ! {
    let mut packet = [0u8; BULK_PACKET as usize];
    let mut line = [0u8; 192];
    loop {
        rx.wait_connection().await;
        let mut len = 0usize;
        'link: loop {
            let n = match rx.read_packet(&mut packet).await {
                Ok(n) => n,
                Err(EndpointError::BufferOverflow) => {
                    Uart::best_effort().write_line("[usb] rx overflow: a packet was lost");
                    continue;
                }
                Err(_) => break,
            };
            for &b in &packet[..n] {
                match b {
                    b'\r' | b'\n' => {
                        if len > 0 {
                            if let Some(Transfer { target, len: size, crc }) = Transfer::read(&line[..len]) {
                                let outcome = match target {
                                    Target::Application => {
                                        update::receive(flash, size, crc, &mut rx).await
                                    }
                                    Target::Loader => {
                                        update::receive_loader(flash, size, crc, &mut rx).await
                                    }
                                };
                                if let Err(why) = outcome {
                                    update::say_error(target, why);
                                }
                                len = 0;
                                continue 'link;
                            }
                            while !submit(&line[..len]) {
                                ROOM.wait().await;
                            }
                        }
                        len = 0;
                    }
                    0x08 | 0x7F => len = len.saturating_sub(1),
                    _ if len < line.len() => {
                        line[len] = b;
                        len += 1;
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Command lines from USB and the air, each ended by `\n`.
static LINES_IN: Pipe<CriticalSectionRawMutex, 512> = Pipe::new();

/// Raised as [`commands`] takes a line from [`LINES_IN`].
static ROOM: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Queues a command line for [`commands`]; false if there is no room for all of it.
pub fn submit(line: &[u8]) -> bool {
    // Every writer runs on the one executor, and none awaits in here.
    if LINES_IN.free_capacity() <= line.len() {
        return false;
    }
    for mut part in [line, b"\n"] {
        while let Ok(n @ 1..) = LINES_IN.try_write(part) {
            part = &part[n..];
        }
    }
    true
}

/// Runs the commands from USB and the air in turn, letting their held output out a line per
/// poll as fast as the mirror takes it.
#[embassy_executor::task]
pub async fn commands(flash: &'static FlashMutex) -> ! {
    let uart = Uart::best_effort();
    let (mut line, mut n) = ([0u8; 192], 0);
    loop {
        let mut b = [0u8];
        LINES_IN.read(&mut b).await;
        match b[0] {
            b'\n' => {
                ROOM.signal(());
                Uart::hold(true);
                command(&line[..n], flash).await;
                Uart::hold(false);
                n = 0;
                uart.let_out(false).await;
            }
            b if n < line.len() => {
                line[n] = b;
                n += 1;
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn command(cmd: &[u8], flash: &'static FlashMutex) {
    let uart = Uart::best_effort();
    Uart::retry();
    match cmd.strip_suffix(b" ").unwrap_or(cmd) {
        b"help" | b"?" => {
            uart.write_line(
                "[usb] commands: help ping uptime version boot reset report usblog log [since <n>] time [set YYYY-MM-DD HH:MM:SS|zone <min> [<utc s> <min>]...] alarm [HH:MM [once|daily|weekdays|weekends]|on HH:MM|off [HH:MM]|del HH:MM|test|wake-test <s>] power [mark|profile [minutes|stop]|gauge|sleep on|off|status|clear-crash] page [lag [s]|vcom [auto|low|high]|light on|off|dump|restarting [s]|stress [...]] press <up|down|back|select>|pin <tl|bl|tr|br> [long] set [<sport>] [<setting> [<choice>|default]|default]|<sport> screens [<screen>...|default] wear [left|mirrored|inverted] imu modules [force view|link1] disk archive drive haptic [tap|restart|notice|lap|alarm|stop] flash survey|ecc-test|log-test gps workout staging <len>|<off> <n> update <len> <crc32>|revert loader <len> <crc32>",
            );
            uart.pace().await;
            uart.write_line("[usb]   boot: the loader's state word; update: stream a new application (tools/wrist-update.py)");
            uart.write_line("[usb]   update revert: put back the image the last kept update replaced; reset to apply, and it keeps itself as an update does");
            uart.write_line("[usb]   time set: the calendar in local time (tools/wrist-time.py sends the host's)");
            uart.write_line("[usb]   time zone: minutes east of UTC, then up to two changes as UTC seconds since 1970 and the new offset");
            uart.write_line("[usb]   alarm: bare, every alarm; at a local HH:MM, rung on the face and the motor, once unless said; on and off keep it, off alone turns off every one; test rings now; wake-test times RTC alarm A's interrupt");
            uart.write_line("[usb]   report: the full report (clocks, RTC, USB registers and log), written in pieces");
            uart.write_line("[usb]   reset: software reset; hold SW2 (top-right, the power button) through it for the bootloader's USB mode");
            uart.write_line("[usb]   log since <n>: the console's output kept in RAM from position n, each line after the uptime it began at; ends with the next read's n");
            uart.pace().await;
            uart.write_line("[usb]   power: the input, the last stretch on battery, sleep counters, the retained crash record");
            uart.write_line("[usb]   page: the face as last drawn; frame, executor-latency and per-task CPU figures; vcom and the light");
            uart.write_line("[usb]   page dump: the frame last drawn, as run-length rows (tools/wrist-frame.py)");
            uart.write_line("[usb]   page restarting [s]: the screen and buzz a 10 s hold gives before its reset, or its countdown's screen at s seconds left, without the reset, until the next press");
            uart.write_line("[usb]   page stress: glyphs|churn|edge|full|pages in place of the page, held at a step or run every MS; off");
            uart.write_line("[usb]   press: a debounced press, as if from the button, or Up or Down held for some steps; never the hold to the reset");
            uart.write_line("[usb]   imu: the step counter's count and activity, read now");
            uart.write_line("[usb]   modules: what the display, link1 and GNSS slots' EEPROMs say");
            uart.pace().await;
            uart.write_line("[usb]   flash survey: which pages hold anything or raise ECC errors, a CRC per region, and the flash controller's status; never writes flash");
            uart.write_line("[usb]   flash ecc-test: reads ST's 1-bit and 2-bit ECC test words; the NMI must catch the second");
            uart.write_line("[usb]   flash log-test: erases each workout log page, programs and reads back a quad-word, and erases it again, emptying the log; not while a workout is recorded");
            crate::workout::write_usage(uart);
            uart.write_line("[usb]   workout: one sample a second into flash; start without a kind records cardio, start row needs a PM5 (`ble pm5`); bare workout shows the current recording or how much recording time is left");
            uart.write_line("[usb]   ble pm5 [<address> (random)|<address> (public)|off|retry]: connect a Concept2 PM5; bare, its status. Choose Connect on the PM5 first. Its address is not saved across resets");
            uart.write_line("[usb]   workout list: the newest workouts in the log and the archive, or all, where each is, about how many more fit before the log drops one it alone has, and any it dropped; mark saved|given-up <id>, by its first digits: copied off, or wanted no more, so dropping it loses nothing; dump: the log's quad-words, which tools/wrist-fit.py saves an activity from");
            uart.pace().await;
            uart.write_line("[usb]   ble [on|off|version|yes|no|bonds|status|selftest|forget [address]|disconnect|profile auto|cable|battery|interval now <min> <max>]: the radio; off until `ble on`, which persists; `ble yes` confirms a pairing");
            uart.write_line("[usb]   disk: the eMMC, what each run of it starts with, and how fast it reads");
            uart.write_line("[usb]   archive: the workouts and the sensors' recordings kept on the eMMC; check reads every one");
            crate::archive::write_usage(uart);
            uart.write_line("[usb]   drive: on shows the host the archive's FIT files as a USB drive, usr the eMMC's USR run as it stands; both read-only, until off or ejected");
            drive::write_usage(uart);
            uart.write_line("[usb]   haptic [tap|restart|notice|lap|alarm|stop]: the vibration motor; bare, what the driver reads back");
            uart.write_line("[usb]   ble scan [s [interval window]]: lists advertisers for s seconds (10 by default), listening for window ms in every interval ms");
            uart.write_line("[usb]   ble dump [since <n>]: the radio's recorded packets and inputs from position n, as [trace] lines a host replays through the core; ends with the next n");
            uart.write_line("[usb]   hr [<address>[ (random)| (public)]|off|retry]: the heart-rate strap at that address (its type said when it could be either), kept until `hr off`; `retry` after it stopped; bare, its status and reading");
            #[cfg(feature = "ble-probe")]
            uart.write_line("[usb]   ble probe: the chip's firmware and updater versions, and its anchor period idle, advertising, or beside a link");
        }
        rest if rest.trim_ascii_end() == b"ble" => crate::ble::write_status(uart).await,
        rest if rest == b"ble dump" || rest.starts_with(b"ble dump ") => crate::ble::trace::dump(&rest[8..], uart).await,
        rest if rest.starts_with(b"ble ") => crate::ble::command(&rest[4..], uart),
        rest if rest == b"hr" || rest.starts_with(b"hr ") => crate::ble::hr(&rest[2..], uart),
        rest if rest == b"disk" || rest.starts_with(b"disk ") => crate::disk::command(&rest[4..], uart).await,
        rest if rest == b"archive" || rest.starts_with(b"archive ") => crate::archive::command(&rest[7..], uart).await,
        rest if rest == b"drive" || rest.starts_with(b"drive ") => drive::command(&rest[5..], uart).await,
        rest if rest == b"haptic" || rest.starts_with(b"haptic ") => crate::haptic::command(&rest[6..], uart),
        rest if rest == b"imu" || rest.starts_with(b"imu ") => crate::imu::command(&rest[3..], uart),
        b"usblog" => crate::ask_report(crate::Report::UsbLog, uart),
        rest if rest == b"log" || rest.starts_with(b"log ") => crate::journal::command(&rest[3..], uart).await,
        b"report" => crate::ask_report(crate::Report::Full, uart),
        rest if rest == b"modules" || rest.starts_with(b"modules ") => crate::modules::command(&rest[7..], uart).await,
        b"rtc" | b"time" => crate::ask_report(crate::Report::Rtc, uart),
        rest if rest == b"power" || rest.starts_with(b"power ") => crate::power::command(&rest[5..], uart).await,
        rest if rest == b"alarm" || rest.starts_with(b"alarm ") => crate::alarm::command(&rest[5..], uart).await,
        set if set.starts_with(b"time set ") => {
            let text = core::str::from_utf8(&set[9..]).unwrap_or("");
            match crate::rtc::parse_civil(text) {
                None => uart.write_line("[rtc] usage: time set YYYY-MM-DD HH:MM:SS (24-hour)"),
                Some(civil) => {
                    match crate::rtc::set_local(crate::rtc::Source::Host, civil) {
                        Ok(src) => {
                            // A bare `time set` says nothing about the zone; `time zone` follows it.
                            crate::rtc::clear_zone();
                            uart.write_str("[rtc] set; running from ");
                            uart.write_line(src);
                        }
                        Err(why) => {
                            uart.write_str("[rtc] not set: ");
                            uart.write_line(why);
                        }
                    }
                }
            }
        }
        zone if zone.starts_with(b"time zone ") => {
            match core::str::from_utf8(&zone[10..]).ok().and_then(crate::rtc::Zone::parse) {
                None => uart.write_line("[rtc] usage: time zone <minutes east> [<UTC seconds since 1970> <minutes east>], at most two changes, in order"),
                Some(z) => {
                    crate::rtc::set_zone(&z);
                    uart.write_str("[rtc] zone ");
                    crate::rtc::write_zone(uart, z.offset);
                    uart.write_str(", ");
                    uart.write_u32(u32::try_from(z.next.iter().flatten().count()).unwrap_or(0));
                    uart.write_line(" change(s) kept");
                    crate::wake_display();
                }
            }
        }
        rest if rest == b"flash" || rest.starts_with(b"flash ") => crate::flash::command(&rest[5..], uart),
        b"gps" => crate::gnss::write_status(uart),
        rest if rest == b"workout" || rest.starts_with(b"workout ") => crate::workout::command(&rest[7..], uart).await,
        rest if rest.starts_with(b"staging ") => crate::update::staging_command(&rest[8..], uart),
        b"update revert" => update::REVERT.signal(()),
        b"boot" => {
            uart.write_str("[boot] state ");
            uart.write_line(update::state_name(flash));
        }
        b"ping" => uart.write_line("[usb] pong"),
        rest if rest == b"press" || rest.starts_with(b"press ") => press(&rest[5..], uart).await,
        rest if rest == b"wear" || rest.starts_with(b"wear ") => wear(&rest[4..], uart),
        rest if rest == b"set" || rest.starts_with(b"set ") => set(&rest[3..], uart),
        rest if rest.trim_ascii_end() == b"page" => crate::glass::write_page(uart).await,
        rest if rest.starts_with(b"page restarting") => crate::restart_preview(&rest[15..], uart).await,
        rest if rest.starts_with(b"page ") => crate::glass::command(&rest[4..], uart),
        b"uptime" => uart.say(Up(u32::try_from(Instant::now().as_secs()).unwrap_or(u32::MAX))),
        b"version" => {
            uart.write_str("[usb] standalone-boot ");
            uart.write_str(crate::version::VERSION);
            uart.write_str(" build ");
            uart.write_str(crate::version::BUILD_ID);
            crate::version::write_crc(uart);
            uart.write_line("");
        }
        b"reset" => {
            uart.write_line("[usb] resetting now");
            uart.flush();
            watchdog::terminal_reset();
        }
        other => {
            uart.write_str("[usb] unknown command: ");
            uart.write_line(core::str::from_utf8(other).unwrap_or("?"));
        }
    }
}

/// `press <up|down|back|select>|pin <tl|bl|tr|br> [long]`, or `press <up|down> hold [steps]`: an
/// injected press, by role or by position as worn now, or a held button's scroll at its own pace,
/// counted apart from real ones and never the hold to the reset.
async fn press(args: &[u8], uart: Uart) {
    use wrist_logic::buttons::{SCROLL_MOST, SCROLL_RATE};
    use wrist_logic::pages::{LogicalButton, Press};
    use wrist_logic::wear::PhysicalButton;
    const STEP_MS: u64 = 1_000 / SCROLL_RATE as u64;
    let mut words = core::str::from_utf8(args).unwrap_or("").split_whitespace();
    let button = match words.next() {
        Some("pin") => words.next().and_then(PhysicalButton::parse).map(|b| crate::settings::worn().map(b)),
        word => word.and_then(LogicalButton::parse),
    };
    let how = words.next();
    if how == Some("hold") {
        let steps = words.next().map_or(Some(SCROLL_RATE), |n| n.parse().ok().filter(|n| (1..=SCROLL_MOST).contains(n)));
        let (Some(button @ (LogicalButton::Up | LogicalButton::Down)), Some(steps), None) = (button, steps, words.next()) else {
            uart.write_str("[button] usage: press <up|down> hold [1-");
            uart.write_u32(SCROLL_MOST);
            return uart.write_line(" steps]");
        };
        // The steps' own lines come from the button task: held to the command's end, they would be out of order.
        Uart::hold(false);
        let mut given = crate::inject_press(Press { button, long: false });
        for _ in 1..steps {
            embassy_time::Timer::after_millis(STEP_MS).await;
            given &= crate::inject_repeat(button);
        }
        if !given {
            uart.write_line("[button] not all injected: the queue was full");
        }
        return;
    }
    let long = match how {
        None => Some(false),
        Some("long") => Some(true),
        Some(_) => None,
    };
    match (button, long, words.next()) {
        (Some(button), Some(long), None) => {
            if !crate::inject_press(Press { button, long }) {
                uart.write_line("[button] not injected: the queue is full");
            }
        }
        _ => uart.write_line("[button] usage: press <up|down|back|select>|pin <tl|bl|tr|br> [long|hold [steps]]"),
    }
}

/// `set <sport> screens [<screen>...|default]`: a sport's screens.
/// `set [<sport>] [<setting> [<choice>|default]|default]`: the settings, for a sport or as every
/// sport has them, each with its default and its choices, or one changed.
fn set(args: &[u8], uart: Uart) {
    use wrist_logic::tuning::{parse, Asked, Change, Scope, Setting};
    let Some(asked) = core::str::from_utf8(args).ok().and_then(parse) else {
        uart.write_str("[set] usage: set [cardio|...] [");
        for s in Setting::ALL {
            uart.write_str(s.definition().word);
            uart.write_str("|");
        }
        return uart.write_line("default] [<choice>|default], or set <sport> screens [<screen>...|default]");
    };
    let (scope, only) = match asked {
        Asked::Screens(kind) => return write_screens(kind, uart),
        Asked::List(scope) => (scope, None),
        Asked::Show(scope, s) => (scope, Some(s)),
        Asked::Change(change) => {
            crate::settings::tune(change);
            match change {
                Change::Set(scope, s, _) | Change::Clear(scope, s) => (scope, Some(s)),
                Change::NextMode(scope) | Change::UseDefault(scope) => (scope, None),
                Change::ToggleRoute(kind) => (Scope::Sport(kind), None),
                Change::Screens(kind, _) | Change::Arrange(kind, ..) | Change::OwnScreens(kind) => return write_screens(kind, uart),
            }
        }
    };
    let tuning = crate::settings::tuning();
    let asked = || Setting::ALL.into_iter().filter(|&s| scope.takes(s) && only.is_none_or(|o| o == s));
    let idle = || asked().filter(|s| !crate::gnss::available() && s.needs_receiver());
    if idle().next().is_some() {
        uart.write_str("[set] this watch has no GPS receiver, so these do nothing on it:");
        for s in idle() {
            uart.write_str(" ");
            uart.write_str(s.definition().word);
        }
        uart.write_line("");
    }
    for s in asked() {
        let d = s.definition();
        uart.write_str("[set] ");
        if let Scope::Sport(kind) = scope {
            uart.write_str(kind.word());
            uart.write_str(" ");
        }
        uart.write_str(d.word);
        uart.write_str(" ");
        uart.write_str(d.choice(tuning.choice(scope, s)).word);
        uart.write_str(", default ");
        uart.write_str(d.choice(tuning.default_of(scope, s)).word);
        uart.write_str(", of");
        for c in d.choices {
            uart.write_str(" ");
            uart.write_str(c.word);
        }
        uart.write_str("; battery ");
        match d.choice(tuning.choice(scope, s)).cost_ua {
            Some(ua) => {
                uart.write_u32(ua);
                uart.write_line(" uA");
            }
            None => uart.write_line("not measured"),
        }
    }
    if let (Scope::Sport(kind), None) = (scope, only) {
        write_screens(kind, uart);
    }
}

/// A sport's screens in their order, then those it has that are not shown.
fn write_screens(kind: wrist_logic::pages::Kind, uart: Uart) {
    let tuning = crate::settings::tuning();
    let word = |id| {
        uart.write_str(" ");
        uart.write_str(wrist_logic::workout::screen_word(id));
    };
    uart.write_str("[set] ");
    uart.write_str(kind.word());
    uart.write_str(" screens");
    tuning.screens().shown(kind).iter().copied().for_each(word);
    uart.write_str(", hidden");
    tuning.screens().hidden(kind).for_each(word);
    uart.write_line("");
}

/// `wear [left|mirrored|inverted]`: how the watch is worn, and what each button means.
fn wear(args: &[u8], uart: Uart) {
    use wrist_logic::pages::LogicalButton;
    use wrist_logic::wear::WearOrientation;
    match core::str::from_utf8(args).unwrap_or("").trim() {
        "" => {}
        word => match WearOrientation::parse(word) {
            Some(w) => crate::settings::wear(w),
            None => return uart.write_line("[wear] usage: wear [left|mirrored|inverted]"),
        },
    }
    let w = crate::settings::worn();
    uart.write_str("[wear] ");
    uart.write_str(w.name());
    uart.write_str(":");
    for logical in LogicalButton::ALL {
        uart.write_str(" ");
        uart.write_str(logical.name());
        uart.write_str("=");
        uart.write_str(w.button_for(logical).label());
    }
    uart.write_line("");
}

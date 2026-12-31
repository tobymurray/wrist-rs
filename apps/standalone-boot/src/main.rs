//! The firmware the vendor bootloader starts in place of its kernel.

#![no_std]
#![no_main]

mod alarm;
mod archive;
mod bank2;
mod ble;
mod busy;
mod console;
mod crash;
mod disk;
mod drive;
mod flash;
mod glass;
mod haptic;
mod journal;
#[cfg(feature = "emmc-write")]
mod keep;
mod lcd;
mod mmio;
mod modules;
mod nonce;
mod panel_dma;
mod gnss;
mod park;
mod pmic;
mod rtc;
mod settings;
mod power;
mod sleep;
mod uart;
mod update;
mod usblog;
mod version;
mod watchdog;
mod workout;

use core::cell::Cell;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use cortex_m_rt::{entry, exception, ExceptionFrame};
use embassy_stm32::executor::Executor;
use embassy_stm32::exti::{self, ExtiInput};
use embassy_stm32::gpio::{Level, Output, Pull, Speed};
use embassy_stm32::i2c::{self, I2c};
use embassy_stm32::mode::Async;
use embassy_stm32::{bind_interrupts, dma};
use embassy_stm32::rcc;
use embassy_stm32::time::Hertz;
use embassy_stm32::{peripherals, Peri};
use embassy_time::{Duration, Instant, Timer};
use static_cell::{ConstStaticCell, StaticCell};
use embassy_futures::select::{select3, select4, Either4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use wrist_display::glass::alarms::{compose_alarm_editor, compose_alarms};
use wrist_display::glass::workout::{compose_ended, compose_ready, compose_told, compose_under_way, Shown};
use wrist_display::glass::system::{compose_about, compose_restart, compose_system};
use wrist_display::glass::{bluetooth::compose_bluetooth, sensor::{compose_picker, compose_sensor}};
use wrist_display::glass::face::{compose_face, compose_ringing};
use wrist_display::glass::lists::{compose_rows, Values};
use wrist_display::glass::pages;
use wrist_display::glass::scene::Scene;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::Glass;
use wrist_display::panel::Rotation;
use wrist_flash::vectors::{HANDOFF_POP, SRAM_END, SRAM_START};
use wrist_board::{light, pins};
use wrist_logic::console::Heartbeat;
use wrist_logic::buttons::{Buttons, Sampled, SAMPLE_MS};
use wrist_logic::power::ChargeNow;
use wrist_logic::pages::{Action, Arrival, Nav, Page, Press, Taker};
use wrist_logic::wear::PhysicalButton;

use crate::mmio::{
    enable_clock, gpio, modify32, read32, write32, DBGMCU_IDCODE, FLASH_ACR, FLASH_OPTR, GPIOC_BASE, GPIO_BSRR, GPIO_IDR, GPIO_MODER, GPIO_OSPEEDR,
    GPIO_OTYPER, GPIO_PUPDR, ICACHE_CR, ICACHE_CR_EN, ICSR_PENDSTCLR, PWR_BDCR1, PWR_BDCR1_BREN, PWR_SVMCR, PWR_SVMCR_USV, PWR_SVMCR_UVMEN, PWR_SVMSR,
    PWR_SVMSR_VDDUSBRDY, PWR_VOSR, PWR_VOSR_BOOSTEN, PWR_VOSR_USBBOOSTEN, PWR_VOSR_USBBOOSTRDY, PWR_VOSR_USBPWREN, ICSR_PENDSVCLR, NVIC_ICER0, NVIC_ICPR0, NVIC_REGS,
    RCC_AHB1ENR, RCC_AHB2ENR1, RCC_AHB2ENR2, RCC_AHB3ENR, RCC_AHB3ENR_PWREN, RCC_APB1ENR1, RCC_APB1ENR2, RCC_APB2ENR,
    RCC_APB3ENR, RCC_AHB2ENR1_GPIOAEN, RCC_AHB2ENR1_GPIOBEN, RCC_AHB2ENR1_GPIOCEN,
    RCC_AHB2ENR1_GPIODEN, RCC_AHB2ENR1_GPIOFEN, RCC_BDCR, RCC_BDCR_LSEBYP, RCC_BDCR_LSEON, RCC_BDCR_LSERDY,
    RCC_BDCR_LSESYSEN, RCC_BDCR_LSESYSRDY, RCC_BDCR_RTCEN, RCC_BDCR_RTCSEL_LSE, RCC_BDCR_RTCSEL_LSI,
    RCC_BDCR_RTCSEL_MASK, RCC_CCIPR1, RCC_CCIPR3, RCC_CFGR1, RCC_CFGR1_SWS_MASK, RCC_CFGR1_SWS_SHIFT, RCC_CFGR1_SW_MASK,
    RCC_CFGR2, RCC_CR, RCC_CR_HSEON, RCC_CR_HSERDY, RCC_CR_HSION, RCC_CR_MSISON, RCC_CR_MSISRDY, RCC_CR_PLL1ON,
    RCC_CSR, RCC_CSR_MSISSRANGE_SHIFT, RCC_CSR_RMVF, RCC_ICSCR1, RCC_ICSCR1_MSIRGSEL, RCC_ICSCR1_MSISRANGE_4,
    RCC_ICSCR1_MSISRANGE_MASK, RCC_ICSCR1_MSISRANGE_SHIFT,
    RCC_ICSCR2, RCC_ICSCR3, RCC_PLL1CFGR, SCB_BFAR, SCB_CFSR, SCB_HFSR, SCB_ICSR, SCB_MMFAR,
    SCB_SHCSR, SCB_VTOR, SHCSR_BUSFAULTENA, SHCSR_MEMFAULTENA, SHCSR_USGFAULTENA, SYSCFG_OTGHSPHYTUNER2, SYST_CSR,
};
use crate::uart::{Uart, BAUD, PCLK1_HZ};

extern "C" {
    static __vector_table: [u32; 2];
}

/// The initial SP words the bootloader accepts (`HARDWARE.md`, "Boot handoff").
const SRAM_WINDOW: core::ops::RangeInclusive<u32> = SRAM_START..=SRAM_END;

/// RM0456 11.8.7.
const RCC_CFGR2_RESET: u32 = 0x0000_6000;

/// The rates 4 MHz reaches cleanly (`HARDWARE.md`, "Debug and boot").
const SWEEP_BAUDS: [u32; 5] = [115_200, 57_600, 38_400, 19_200, 9600];

#[derive(Clone, Copy)]
pub enum Report {
    Full,
    /// `time`: the RTC section alone.
    Rtc,
    UsbLog,
    Staging(usize),
    FlashSurvey,
    FlashLogTest,
}

/// How many report requests may wait for the report task.
const REPORT_QUEUE: usize = 4;

/// The report task's requests, each printed in turn.
static REPORT: Channel<CriticalSectionRawMutex, Report, REPORT_QUEUE> = Channel::new();

/// Queues `r` for the report task, or says the queue is full.
pub fn ask_report(r: Report, uart: Uart) {
    if REPORT.try_send(r).is_err() {
        uart.write_line("[usb] busy: reports are already waiting");
    }
}

fn image_origin() -> u32 {
    core::ptr::addr_of!(__vector_table) as u32
}

/// PB15 high lets the debug UART out (`HARDWARE.md`, "Debug and boot"); PC5 and
/// PB3 go high as probe points.
///
/// # Safety
/// Runs from `__pre_init`, before `.data` and `.bss` exist: registers only.
unsafe fn assert_alive_pins() {
    enable_clock(
        RCC_AHB2ENR1,
        RCC_AHB2ENR1_GPIOBEN | RCC_AHB2ENR1_GPIOCEN | RCC_AHB2ENR1_GPIOFEN,
    );

    let (base, pin) = LIGHT;
    write32(base + GPIO_BSRR, light_bsrr(false));
    modify32(base + GPIO_OTYPER, 1 << pin, u32::from(light::OPEN_DRAIN) << pin);
    modify32(base + GPIO_PUPDR, 0b11 << (pin * 2), 0);
    modify32(base + GPIO_MODER, 0b11 << (pin * 2), 0b01 << (pin * 2));

    for (base, pin) in [gpio(pins::DAM_DETECT), (GPIOC_BASE, 5), gpio(pins::SWO)] {
        modify32(base + GPIO_OTYPER, 1 << pin, 0);
        modify32(base + GPIO_PUPDR, 0b11 << (pin * 2), 0);
        modify32(base + GPIO_OSPEEDR, 0b11 << (pin * 2), 0);
        modify32(base + GPIO_MODER, 0b11 << (pin * 2), 0b01 << (pin * 2));
        write32(base + GPIO_BSRR, 1 << pin);
    }
}

// MSP from the vector table and SPSEL = 0 before anything is pushed
// (`HARDWARE.md`, "Boot handoff").
core::arch::global_asm!(
    ".section .text.__pre_init, \"ax\"",
    ".global __pre_init",
    ".thumb_func",
    "__pre_init:",
    "    movw r0, #:lower16:{vector_table}",
    "    movt r0, #:upper16:{vector_table}",
    "    ldr  r0, [r0]",
    "    msr  msp, r0",
    "    movs r1, #0",
    "    msr  control, r1",
    "    isb",
    "    b    {pre_init_rust}", // LR still holds the reset handler's return.
    vector_table = sym __vector_table,
    pre_init_rust = sym pre_init_rust,
);

extern "C" fn pre_init_rust() {
    unsafe { assert_alive_pins() };
}

/// Quiets what the bootloader left in the NVIC and `SysTick` before unmasking
/// interrupts (`HARDWARE.md`, "Boot handoff").
///
/// # Safety
/// Call once, before anything enables an interrupt.
unsafe fn take_over_core() {
    write32(SCB_VTOR, image_origin());

    write32(SYST_CSR, 0);
    write32(SCB_ICSR, ICSR_PENDSTCLR | ICSR_PENDSVCLR);
    for i in 0..NVIC_REGS {
        write32(NVIC_ICER0 + i * 4, 0xFFFF_FFFF);
        write32(NVIC_ICPR0 + i * 4, 0xFFFF_FFFF);
    }
    core::arch::asm!("dsb sy", "isb sy", options(nomem, nostack));

    modify32(
        SCB_SHCSR,
        0,
        SHCSR_MEMFAULTENA | SHCSR_BUSFAULTENA | SHCSR_USGFAULTENA,
    );
    core::arch::asm!("cpsie i", options(nomem, nostack));
}

/// False if the invalidation never finished, leaving the cache off.
unsafe fn icache_on() -> bool {
    if !flash::invalidate_icache() {
        return false;
    }
    modify32(ICACHE_CR, 0, ICACHE_CR_EN);
    true
}

#[derive(Clone, Copy)]
struct RccSnapshot {
    cr: u32,
    icscr1: u32,
    cfgr1: u32,
    cfgr2: u32,
    csr: u32,
    ccipr1: u32,
    pll1cfgr: u32,
    flash_acr: u32,
}

impl RccSnapshot {
    fn take() -> Self {
        unsafe {
            Self {
                cr: read32(RCC_CR),
                icscr1: read32(RCC_ICSCR1),
                cfgr1: read32(RCC_CFGR1),
                cfgr2: read32(RCC_CFGR2),
                csr: read32(RCC_CSR),
                ccipr1: read32(RCC_CCIPR1),
                pll1cfgr: read32(RCC_PLL1CFGR),
                flash_acr: read32(FLASH_ACR),
            }
        }
    }
}

const CLOCK_POLL_BUDGET: u32 = 200_000;

/// Returns a bitfield: 1 MSIS ready, 2 range written, 4 SYSCLK switched.
///
/// # Safety
/// Call before anything depends on the system clock.
unsafe fn force_msis_4mhz() -> u32 {
    let mut status = 0u32;

    modify32(RCC_CR, 0, RCC_CR_MSISON);
    let mut ready = false;
    for _ in 0..CLOCK_POLL_BUDGET {
        if read32(RCC_CR) & RCC_CR_MSISRDY != 0 {
            ready = true;
            break;
        }
    }
    if !ready {
        return status;
    }
    status |= 1;

    // RM0456 11.8.2.
    modify32(
        RCC_ICSCR1,
        RCC_ICSCR1_MSISRANGE_MASK,
        RCC_ICSCR1_MSISRANGE_4 | RCC_ICSCR1_MSIRGSEL,
    );
    status |= 2;

    write32(RCC_CFGR2, RCC_CFGR2_RESET);
    modify32(RCC_CFGR1, RCC_CFGR1_SW_MASK, 0);
    for _ in 0..CLOCK_POLL_BUDGET {
        if read32(RCC_CFGR1) & RCC_CFGR1_SWS_MASK == 0 {
            status |= 4;
            break;
        }
    }
    status
}

#[allow(clippy::too_many_lines)]
#[entry]
fn main() -> ! {
    // The UART first, and every later step announces itself, so a capture
    // shows how far boot got.
    let handoff = RccSnapshot::take();
    let forced = unsafe { force_msis_4mhz() };
    beacon(2);

    let mut uart = unsafe { Uart::init() };
    uart.write_line("");
    uart.write_str("[1] uart up (MSIS forced to range 4, 9600 baud; force status ");
    uart.write_u32(forced);
    uart.write_line(" of 7)");
    report_handoff(uart, &handoff);
    report_reset_cause(uart, handoff.csr);
    // So the next boot's flags name only its own reset.
    unsafe { modify32(RCC_CSR, 0, RCC_CSR_RMVF) };
    uart.flush();
    beacon(if Uart::dropped() == 0 { 3 } else { 8 });

    let (measured_hz, trustworthy) = measure_pclk1(uart);
    if trustworthy && measured_hz != PCLK1_HZ {
        uart = unsafe { Uart::init_at(measured_hz) };
        uart.write_str("[2] re-inited at measured ");
        uart.write_u32(measured_hz);
        uart.write_line(" Hz; anything above was garbled");
    } else {
        uart.write_str("[2] clock ");
        uart.write_u32(measured_hz);
        uart.write_str(if trustworthy {
            " Hz (trusted)"
        } else {
            " Hz (NOT trusted)"
        });
        uart.write_line("");
    }
    uart.flush();

    uart.write_line("[3] sweeping banner across baud rates");
    uart.flush();
    uart = sweep_banner(measured_hz);

    uart.write_line("[4] taking over core (VTOR, SysTick, NVIC, faults)");
    uart.flush();
    unsafe { take_over_core() };

    uart.write_str("[5] core taken over; instruction cache ");
    uart.write_line(if unsafe { icache_on() } { "on; arming watchdog" } else { "NOT on (invalidation never finished); arming watchdog" });
    uart.flush();
    let watchdog = unsafe { watchdog::start() };

    uart.write_str("[6] watchdog: ");
    uart.write_line(watchdog.as_str());
    uart.flush();

    beacon(4);
    unsafe { init_buttons() };
    uart.write_line("[7] buttons armed");
    report_buttons(uart);
    uart.write_line("    hold any button ~10 s to reset into the bootloader");
    uart.flush();

    if !backup_domain_as_measured(unsafe { read32(RCC_BDCR) }) {
        uart.write_str("[8b] LSE not running as measured; LSE in bypass and the RTC started: ");
        uart.write_line(rtc::prepare(measured_hz / 1000).unwrap_or_else(|why| why));
        uart.flush();
    }
    let mut config = embassy_stm32::Config::default();
    config.rcc = rcc_config(false);
    config.enable_debug_during_sleep = false;
    config.min_stop_pause = Duration::from_micros(200);
    // The vendor bootloader leaves it on. A Stop exit would start it again and wait for it, for
    // ever once USB is off, whose crystal clocks it; 48 MHz does not need it (RM0456 10.5.4).
    unsafe { modify32(PWR_VOSR, PWR_VOSR_BOOSTEN, 0) };
    let on_lse = config.rcc.mux.lptim34sel == rcc::mux::Lptimsel::Lse;
    let p = embassy_stm32::init(config);
    journal::clock_started();
    // `panel_dma.rs` drives these through registers.
    let _ = (p.TIM1, p.TIM3, p.TIM4, p.GPDMA1_CH12, p.GPDMA1_CH13, p.GPDMA1_CH14, p.GPDMA1_CH15, p.PA6, p.PA7, p.PB0);
    uart = unsafe { Uart::init_at(busy::CORE_HZ) };
    uart.write_line(if on_lse {
        "[9] embassy-stm32 initialised: MSIS 48 MHz, time driver on LPTIM4/LSE, UART re-divided"
    } else {
        "[9] embassy-stm32 initialised: MSIS 48 MHz, time driver on LPTIM4/LSI (NO LSE: timers 2.3 % slow), UART re-divided"
    });
    uart.flush();

    // Blocking transfers only before the first awaited one (`HARDWARE.md`, "Debug and boot").
    let mut i2c_config = embassy_stm32::i2c::Config::default();
    i2c_config.frequency = Hertz::khz(400);
    i2c_config.timeout = embassy_time::Duration::from_millis(20);
    let mut bus = I2c::new(p.I2C1, p.PB6, p.PB7, p.GPDMA1_CH0, p.GPDMA1_CH1, I2cIrqs, i2c_config);
    let power = pmic::snapshot_blocking(&mut bus);
    uart.write_line("[10] I2C1 up; power chips read:");
    pmic::write_report(&mut uart.lines(), &power);
    pmic::read_modes_blocking(&mut bus);
    pmic::read_gauge_config_blocking(&mut bus);
    uart.write_str("[10] gauge reset or stale configuration: ");
    uart.write_line(match pmic::restore_gauge_blocking(&mut bus) {
        Ok(false) => "none",
        Ok(true) => pmic::RESTORED,
        Err(why) => why,
    });
    pmic::write_rails(&mut uart.lines(), power.top_cntl3);
    pmic::write_summary(&mut uart.lines(), &power);
    pmic::write_gauge(&mut uart.lines(), &power);
    uart.write_str("[10b] input-power interrupt on PWR_INT_L (PG7): ");
    match crate::power::arm_input_interrupt(&mut bus) {
        Some(mask) => {
            uart.write_str("SUB_INT0_MASK ");
            uart.write_hex8(mask);
            uart.write_line("");
        }
        None => uart.write_line("the PMIC did not answer; the input is sampled each minute"),
    }
    uart.flush();

    uart.write_line("[10c] module EEPROMs (only another module's name refuses a slot):");
    modules::read_at_boot(modules::Slot::View, &mut bus, uart);
    {
        let mut link1_config = embassy_stm32::i2c::Config::default();
        link1_config.frequency = Hertz::khz(100);
        link1_config.timeout = embassy_time::Duration::from_millis(20);
        let mut link1 = I2c::new_blocking(p.I2C3, p.PC0, p.PC1, link1_config);
        modules::read_at_boot(modules::Slot::Link1, &mut link1, uart);
    }
    let mut sensor_config = embassy_stm32::i2c::Config::default();
    sensor_config.frequency = Hertz::khz(400);
    sensor_config.timeout = embassy_time::Duration::from_millis(20);
    let mut sensor_bus = I2c::new_blocking(p.I2C4, p.PD12, p.PD13, sensor_config);
    modules::read_at_boot(modules::Slot::Link2, &mut sensor_bus, uart);
    uart.flush();

    let (usb, usb_up) = usb_console(uart, p.USB_OTG_HS, p.PA12, p.PA11, p.RCC);
    let flash = update::init(p.FLASH);
    uart.write_str("[12] flash shared; loader state ");
    uart.write_str(update::state_name(flash));
    uart.write_str("; build ");
    version::write_build(uart);
    uart.write_line("");
    uart.flush();
    settings::mount(uart);
    alarm::mount(uart);
    workout::mount(uart, "[12b] workout log ");
    #[cfg(feature = "emmc-write")]
    keep::mount(uart);
    uart.flush();

    let parked = park::Pins {
        body_rst: p.PF13,
        body_cs: p.PG12,
        altimeter_en: p.PG0,
        haptic_rst: p.PF2,
        buzzer_en1: p.PB9,
        buzzer_en2: p.PD5,
    };
    let gnss_en = Output::new(p.PG5, Level::Low, Speed::Low);
    let gnss_wake = Output::new(p.PD1, Level::Low, Speed::Low);
    let sensors = modules::allowed(modules::Slot::Link2).then_some(&mut sensor_bus);
    park::park(parked, sensors, uart);
    drop(sensor_bus);
    disk::init(disk::Pins {
        sdmmc: p.SDMMC1, ck: p.PC12, cmd: p.PD2, d0: p.PC8, d1: p.PC9, d2: p.PC10, d3: p.PC11, en: p.PD10,
    });
    uart.flush();
    pmic::share(bus);

    sleep::init();
    uart::track_sleep();
    busy::init();
    busy::run(EXECUTOR.init(Executor::new()), |tasks| {
        let buttons = ButtonLines {
            sw1: ExtiInput::new_async(p.PD4, p.EXTI4, Pull::Up, ExtiIrqs),
            sw3: ExtiInput::new_async(p.PA5, p.EXTI5, Pull::Up, ExtiIrqs),
            sw4: ExtiInput::new_async(p.PD8, p.EXTI8, Pull::Up, ExtiIrqs),
            sw2: ExtiInput::new_async(p.PD15, p.EXTI15, Pull::None, ExtiIrqs),
        };
        // The line has no other pull-up (`HARDWARE.md`, "Power-source detection").
        let pwr_int = ExtiInput::new_async(p.PG7, p.EXTI7, Pull::Up, ExtiIrqs);
        tasks.buttons.spawn(button_watch(buttons).unwrap());
        glass::arm_lag_probe(glass::LAG_BOOT_S);
        tasks.lag.spawn(glass::lag_probe().unwrap());
        tasks.heartbeat.spawn(heartbeat(flash).unwrap());
        tasks.revert.spawn(update::revert_task(flash).unwrap());
        tasks.report.spawn(report(handoff, measured_hz, watchdog).unwrap());
        tasks.display.spawn(display(pwr_int).unwrap());
        tasks.haptic.spawn(haptic::serve().unwrap());
        tasks.alarm.spawn(alarm::run().unwrap());
        tasks.alarm_saves.spawn(alarm::saves().unwrap());
        tasks.workout.spawn(workout::record().unwrap());
        tasks.nonce.spawn(nonce::draws(p.RNG).unwrap());
        tasks.settings.spawn(settings::saves().unwrap());
        tasks.disk.spawn(disk::idle().unwrap());
        #[cfg(feature = "emmc-write")]
        {
            tasks.archive.spawn(keep::run().unwrap());
            keep::wake();
        }
        tasks.profile.spawn(power::profile().unwrap());
        tasks.gnss.spawn(gnss::run(gnss::Pins {
            usart: p.USART2, tx: p.PA2, rx: p.PA3, en: gnss_en, wake: gnss_wake,
            tx_dma: p.GPDMA1_CH4, rx_dma: p.GPDMA1_CH5,
        }).unwrap());
        tasks.usb.spawn(console::service(usb, usb_up, flash).unwrap());
        tasks.console.spawn(console::commands(flash).unwrap());
        tasks.phone_files.spawn(ble::files::serve().unwrap());
        tasks.ble.spawn(
            ble::run(
                ble::Pins {
                    spi: p.SPI1,
                    sck: p.PG2,
                    miso: p.PG3,
                    mosi: p.PB5,
                    cs: p.PA15,
                    irq: p.PA9,
                    irq_exti: p.EXTI9,
                    rst: p.PA8,
                    tx_dma: p.GPDMA1_CH2,
                    rx_dma: p.GPDMA1_CH3,
                },
                flash,
            )
            .unwrap(),
        );
    })
}

bind_interrupts!(struct I2cIrqs {
    I2C1_EV => i2c::EventInterruptHandler<peripherals::I2C1>;
    I2C1_ER => i2c::ErrorInterruptHandler<peripherals::I2C1>;
    GPDMA1_CHANNEL0 => dma::InterruptHandler<peripherals::GPDMA1_CH0>;
    GPDMA1_CHANNEL1 => dma::InterruptHandler<peripherals::GPDMA1_CH1>;
});

static EXECUTOR: StaticCell<Executor> = StaticCell::new();

const _: () = assert!(lcd::WIDTH as usize == wrist_display::panel::LINES && lcd::HEIGHT as usize == wrist_display::panel::PIXELS);
static FRAMEBUFFER: ConstStaticCell<[u8; (lcd::WIDTH * lcd::HEIGHT) as usize]> =
    ConstStaticCell::new([0u8; (lcd::WIDTH * lcd::HEIGHT) as usize]);
/// The scene on the glass and the one being drawn, by turns.
static SCENES: ConstStaticCell<[Scene; 2]> = ConstStaticCell::new([Scene::new(), Scene::new()]);
/// Columns repainted between yields.
const STRIP: usize = 16;

/// The clocks every Stop exit restores (`HARDWARE.md`, "Stop modes"), with
/// the USB block's when `usb`.
pub(crate) fn rcc_config(usb: bool) -> rcc::Config {
    let mut c = rcc::Config::new();
    // OTG_HS needs AHB above 30 MHz (RM0456 73.3).
    c.msis = Some(rcc::MSIRange::Range48mhz);
    c.msik = None;
    c.hsi48 = None;
    c.ls = ls_config_as_found();
    c.sys = rcc::Sysclk::Msis;
    // LPTIM4 is the time driver's.
    c.mux.lptim1sel = if lse_reaches_peripherals(&c.ls) {
        rcc::mux::Lptimsel::Lse
    } else {
        rcc::mux::Lptimsel::Lsi
    };
    c.mux.lptim34sel = c.mux.lptim1sel;
    // SDMMC1's, with MSIK on only while the eMMC is (`disk.rs`).
    c.mux.iclksel = rcc::mux::Iclksel::Msik;
    if usb {
        c.hse = Some(rcc::Hse {
            freq: Hertz::mhz(16),
            mode: rcc::HseMode::Oscillator,
        });
        c.mux.otghssel = rcc::Otghssel::Hse;
        // Its output is unused: PLL1 clocks the USB booster (`HARDWARE.md`, "USB device").
        c.pll1 = Some(rcc::Pll {
            source: rcc::PllSource::Hse,
            prediv: rcc::PllPreDiv::Div1,
            fracn: None,
            mul: rcc::PllMul::Mul10,
            divp: None,
            divq: None,
            divr: Some(rcc::PllDiv::Div2),
        });
    }
    c
}

/// The LSE on, ready and in bypass, clocking the RTC and LPTIM4 (`HARDWARE.md`, "Stop modes").
/// A power-on reset clears `LSESYSEN` and leaves the rest (RM0456 11.8.49).
fn backup_domain_as_measured(bdcr: u32) -> bool {
    let running =
        RCC_BDCR_LSEON | RCC_BDCR_LSERDY | RCC_BDCR_LSEBYP | RCC_BDCR_LSESYSEN | RCC_BDCR_LSESYSRDY | RCC_BDCR_RTCSEL_LSE | RCC_BDCR_RTCEN;
    bdcr & (running | RCC_BDCR_RTCSEL_MASK) == running
}

/// The low-speed clocks as the backup domain holds them, so neither `init` nor a
/// Stop exit's restore resets the domain and the RTC; the LSI is on for the time
/// driver when the LSE is not ready.
fn ls_config_as_found() -> rcc::LsConfig {
    let bdcr = unsafe { read32(RCC_BDCR) };
    // `peripherals_clocked` is mirrored, so `init` sees no mismatch.
    let lse = (bdcr & (RCC_BDCR_LSEON | RCC_BDCR_LSEBYP) == RCC_BDCR_LSEON | RCC_BDCR_LSEBYP).then_some(rcc::LseConfig {
        frequency: Hertz(32_768),
        mode: rcc::LseMode::Bypass,
        peripherals_clocked: bdcr & RCC_BDCR_LSESYSEN != 0,
    });
    // `init` writes it to `PWR_BDCR1.BREN`.
    let enable_backup_sram = unsafe {
        enable_clock(RCC_AHB3ENR, RCC_AHB3ENR_PWREN);
        read32(PWR_BDCR1) & PWR_BDCR1_BREN != 0
    };
    if backup_domain_as_measured(bdcr) {
        return rcc::LsConfig { rtc: rcc::RtcClockSource::Lse, lsi: false, lse, enable_backup_sram };
    }
    let rtc = match (bdcr & RCC_BDCR_RTCEN != 0, bdcr & RCC_BDCR_RTCSEL_MASK) {
        (false, 0) => rcc::RtcClockSource::Disable,
        (true, RCC_BDCR_RTCSEL_LSE) if lse.is_some() => rcc::RtcClockSource::Lse,
        (true, RCC_BDCR_RTCSEL_LSI) => rcc::RtcClockSource::Lsi,
        // None the HAL can keep. It no longer resets the domain on U5, which would erase SRAM2.
        _ => return rcc::LsConfig { lsi: true, enable_backup_sram, ..rcc::LsConfig::off() },
    };
    let mut ls = rcc::LsConfig { rtc, lsi: false, lse, enable_backup_sram };
    ls.lsi = rtc == rcc::RtcClockSource::Lsi || !lse_reaches_peripherals(&ls);
    ls
}

/// Whether the LSE runs and `LSESYSEN` routes it to LPTIM4; the time driver panics on one not routed.
fn lse_reaches_peripherals(ls: &rcc::LsConfig) -> bool {
    let ready = RCC_BDCR_LSERDY | RCC_BDCR_LSESYSRDY;
    ls.lse.as_ref().is_some_and(|l| l.peripherals_clocked) && unsafe { read32(RCC_BDCR) } & ready == ready
}

/// Whether the USB block is up, with the reason on the UART if not.
fn usb_console(
    uart: Uart,
    otg: Peri<'static, peripherals::USB_OTG_HS>,
    dp: Peri<'static, peripherals::PA12>,
    dm: Peri<'static, peripherals::PA11>,
    mut rcc: Peri<'static, peripherals::RCC>,
) -> (console::Pins, bool) {
    usblog::install();
    let power = console::usb_block_on(&mut rcc);
    match power {
        Ok(()) => uart.write_line(
            "[11] USB supplies up (VDDUSBRDY, USBBOOSTRDY); CDC console service on OTG_HS (PA11/PA12)",
        ),
        Err(why) => {
            uart.write_str("[11] USB off: ");
            uart.write_line(why);
        }
    }
    uart.flush();
    (console::Pins { otg, dp, dm, rcc }, power.is_ok())
}

/// The `OTG_HS` supplies up within bounded waits (RM0456 10.7.12); the error
/// names the flag that stayed clear.
pub(crate) unsafe fn usb_power_ready() -> Result<(), &'static str> {
    const BUDGET: u32 = 500_000;

    // RM0456 15.2.3 step 3.
    modify32(SYSCFG_OTGHSPHYTUNER2, 0b111 | (0b111 << 4), 0b010);

    modify32(PWR_SVMCR, 0, PWR_SVMCR_UVMEN);
    let mut ok = false;
    for _ in 0..BUDGET {
        if read32(PWR_SVMSR) & PWR_SVMSR_VDDUSBRDY != 0 {
            ok = true;
            break;
        }
    }
    if !ok {
        return Err("VDDUSB not ready (VDDUSBRDY stayed 0: is the 3V3 rail on VDDUSB?)");
    }
    modify32(PWR_SVMCR, 0, PWR_SVMCR_USV);
    modify32(PWR_VOSR, 0, PWR_VOSR_USBPWREN | PWR_VOSR_USBBOOSTEN);
    for _ in 0..BUDGET {
        if read32(PWR_VOSR) & PWR_VOSR_USBBOOSTRDY != 0 {
            return Ok(());
        }
    }
    Err("OTG_HS booster not ready (USBBOOSTRDY stayed 0: no EPOD clock from PLL1MBOOST?)")
}

pub(crate) unsafe fn usb_power_off() {
    modify32(PWR_VOSR, PWR_VOSR_USBBOOSTEN | PWR_VOSR_USBPWREN, 0);
    modify32(PWR_SVMCR, PWR_SVMCR_USV | PWR_SVMCR_UVMEN, 0);
}

/// [`start_hse`]'s 20 ms in polls at the core clock `rcc_config` sets: 20 000 at 4 MHz.
pub(crate) const HSE_POLLS: u32 = 20_000 * (busy::CORE_HZ / PCLK1_HZ);

/// False, with `HSEON` cleared again, if `HSERDY` did not set within `polls`
/// (RM0456 11.8.1).
pub(crate) unsafe fn start_hse(polls: u32) -> bool {
    modify32(RCC_CR, 0, RCC_CR_HSEON);
    for _ in 0..polls {
        if read32(RCC_CR) & RCC_CR_HSERDY != 0 {
            return true;
        }
    }
    modify32(RCC_CR, RCC_CR_HSEON, 0);
    false
}

bind_interrupts!(struct ExtiIrqs {
    EXTI4 => exti::InterruptHandler<peripherals::EXTI4>;
    EXTI5 => exti::InterruptHandler<peripherals::EXTI5>;
    EXTI7 => exti::InterruptHandler<peripherals::EXTI7>;
    EXTI8 => exti::InterruptHandler<peripherals::EXTI8>;
    EXTI15 => exti::InterruptHandler<peripherals::EXTI15>;
});

struct ButtonLines {
    sw1: ExtiInput<'static, Async>,
    sw3: ExtiInput<'static, Async>,
    sw4: ExtiInput<'static, Async>,
    sw2: ExtiInput<'static, Async>,
}

impl ButtonLines {
    /// Until a button differs from `down`, a sample of [`buttons_down`]; at once if one already does.
    async fn changed(&mut self, down: u32) {
        async fn differs(line: &mut ExtiInput<'static, Async>, button: PhysicalButton, down: u32) {
            if down & (1 << button.index()) == 0 {
                line.wait_for_low().await;
            } else {
                line.wait_for_high().await;
            }
        }
        select4(
            differs(&mut self.sw1, PhysicalButton::TopLeft, down),
            differs(&mut self.sw3, PhysicalButton::BottomLeft, down),
            differs(&mut self.sw4, PhysicalButton::BottomRight, down),
            differs(&mut self.sw2, PhysicalButton::TopRight, down),
        )
        .await;
    }
}


/// Short presses, and the button edges that woke the button task, for `power`.
static PRESSES: AtomicU32 = AtomicU32::new(0);
static PRESS_EDGES: AtomicU32 = AtomicU32::new(0);
/// Presses from the console's `press`, counted apart so a battery stretch's figures are real.
static INJECTED: AtomicU32 = AtomicU32::new(0);

const PRESS_QUEUE: usize = 4;
static PRESS_IN: Channel<CriticalSectionRawMutex, Sampled, PRESS_QUEUE> = Channel::new();

/// Hand the button task a debounced press; false while the queue is full.
pub fn inject_press(press: Press) -> bool {
    PRESS_IN.try_send(Sampled::Press(press)).is_ok()
}

/// Hand the button task the next step of a scroll whose first press was injected; false while the
/// queue is full.
pub fn inject_repeat(button: wrist_logic::pages::LogicalButton) -> bool {
    PRESS_IN.try_send(Sampled::Repeat(button)).is_ok()
}

/// [`Nav::scrolls`], as the watch is now.
fn scrolls(down_ms: u64) -> bool {
    let (ringing, restarting) = (alarm::ringing(), RESTART.load(Ordering::Relaxed) != 0);
    NAV.lock(|n| n.get().scrolls(down_ms, ringing, restarting))
}

/// Where the wearer is among the pages.
static NAV: Mutex<CriticalSectionRawMutex, Cell<Nav>> = Mutex::new(Cell::new(Nav::new()));

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// Change where the wearer is.
fn nav<T>(f: impl FnOnce(&mut Nav) -> T) -> T {
    let (out, workout) = NAV.lock(|n| {
        let mut nav = n.get();
        let out = f(&mut nav);
        n.set(nav);
        (out, nav.holds(Page::Workout))
    });
    if !workout {
        workout::page_gone();
    }
    out
}

fn look_ahead() {
    workout::look_ahead(workout_sport());
}

/// A setting was changed: a running receiver takes it, and the workout page may want it running.
pub fn tuned() {
    if workout::recording().is_none() && NAV.lock(|n| n.get().holds(Page::Workout)) {
        look_ahead();
    }
    gnss::wake();
}

/// The face over whatever is up, for the alarm's ring.
pub fn ring_face() {
    covered_page(face_by(Nav::ring));
}

/// The face in place of whatever is up, for the power profile.
pub fn to_face() {
    left_page(face_by(Nav::to_face));
}

/// The page that was up.
fn face_by(f: fn(&mut Nav, u64)) -> Page {
    nav(|n| {
        let up = n.page();
        f(n, now_ms());
        up
    })
}

/// The ring over: back to what it covered.
fn ring_over() {
    if !alarm::ringing() {
        nav(|n| n.ring_over(now_ms()));
    }
}

/// Leaving `page`: the workout page told, or the picker closed and its scan stopped.
fn left_page(page: Page) {
    if page.records() {
        workout::page_left();
    }
    close_picker(page);
}

/// Another page over `page`, which comes back unless it is the picker.
fn covered_page(page: Page) {
    if page.records() {
        workout::page_covered();
    }
    close_picker(page);
}

fn close_picker(page: Page) {
    if matches!(page, Page::Picker(_)) {
        ble::picker::close();
    }
}

/// Brings up the page something holds up, a workout's notice given with it.
fn show_held() {
    let Some(page) = wrist_logic::pages::held(pairing().ask(), alarm::ringing(), workout::notice()) else { return };
    show_page(page);
    if page == Page::Workout && workout::give_notice() {
        haptic::start(wrist_logic::haptic::Pattern::Notice);
    }
}

/// The watch brings `page` up over what is.
fn show_page(page: Page) {
    if let Some(before) = nav(|n| {
        let before = n.page();
        n.show(page, now_ms()).then_some(before)
    }) {
        covered_page(before);
        let uart = Uart::best_effort();
        uart.write_str("[page] ");
        uart.write_line(page.name());
        if page == Page::Workout {
            look_ahead();
        }
    }
}

/// The page up.
pub fn page_up() -> Page {
    NAV.lock(|n| n.get().page())
}

/// A redraw, if `page` is up.
pub fn redraw(page: Page) {
    if NAV.lock(|n| n.get().page()) == page {
        wake_display();
    }
}

/// Where the wearer is now, off a page whose wait has passed or whose ring is over; and when that
/// next changes by itself, if it does ([`Nav::deadline_ms`]).
pub fn nav_now() -> (Nav, Option<Instant>) {
    ring_over();
    let pairing = pairing();
    let recording = workout::recording();
    let (left, now, light) = nav(|nav| {
        let comparing = nav.comparing();
        let left = nav.tick(now_ms(), pairing, recording);
        (left, (*nav, nav.deadline_ms(pairing.ask(), recording).map(Instant::from_millis)), nav.comparing() != comparing)
    });
    if light {
        LIGHT_WAKE.signal(());
    }
    if let Some(left) = left {
        left_page(left);
        let uart = Uart::best_effort();
        uart.write_str("[page] ");
        uart.write_str(now.0.page().name());
        uart.write_line(if left == Page::SportPicker && now.0.page() == Page::Workout { ", the recording's" } else { ", timed out" });
    }
    now
}

/// When the page up next changes by itself, read without moving it ([`nav_now`] does): the pass
/// woken then draws the change.
fn nav_due() -> Option<Instant> {
    let (pairing, recording) = (pairing(), workout::recording());
    NAV.lock(|n| n.get().deadline_ms(pairing.ask(), recording)).map(Instant::from_millis)
}

/// The `[button]` line of `power`: a battery stretch's wake rate depends on how often the
/// face was lit.
pub fn write_buttons(uart: Uart) {
    uart.write_str("[button] short presses ");
    uart.write_u32(PRESSES.load(Ordering::Relaxed));
    uart.write_str(", edges that woke the button task ");
    uart.write_u32(PRESS_EDGES.load(Ordering::Relaxed));
    uart.write_str("; injected by `press` ");
    uart.write_u32(INJECTED.load(Ordering::Relaxed));
    uart.write_line(" (not counted in either)");
}

/// The held button's reset screen in place of any page: none, the countdown's seconds left, or
/// [`RESTART_NOW`] (or `page restarting`'s).
static RESTART: AtomicU8 = AtomicU8::new(0);
const RESTART_NOW: u8 = u8::MAX;
/// The display task drew a reset screen.
static RESTART_SHOWN: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The longest a reset waits for its screen and buzz: a wedged task must not hold it off.
const RESTART_WAIT: Duration = Duration::from_millis(500);

fn restart_screen() -> Option<pages::Restart> {
    match RESTART.load(Ordering::Relaxed) {
        0 => None,
        RESTART_NOW => Some(pages::Restart::Now),
        s => Some(pages::Restart::In(s)),
    }
}

/// The countdown's screen at `seconds` left, or, `None`, taken away.
fn show_countdown(seconds: Option<u32>) {
    RESTART.store(seconds.map_or(0, |s| u8::try_from(s).unwrap_or(RESTART_NOW - 1)), Ordering::Relaxed);
    wake_display();
}

/// What a reset's announcement came to.
#[derive(Clone, Copy)]
struct Announced {
    drawn: bool,
    tapped: bool,
    ms: u64,
}

/// Lights the restarting screen and plays a firm buzz, waiting for both no longer than
/// [`RESTART_WAIT`].
async fn announce_restart() -> Announced {
    let start = Instant::now();
    let deadline = start + RESTART_WAIT;
    RESTART_SHOWN.reset();
    RESTART.store(RESTART_NOW, Ordering::Relaxed);
    backlight(true);
    haptic::start(wrist_logic::haptic::Pattern::Restart);
    wake_display();
    let drawn = embassy_time::with_deadline(deadline, RESTART_SHOWN.wait()).await.is_ok();
    while !haptic::idle() && Instant::now() < deadline {
        Timer::after_millis(5).await;
    }
    Announced { drawn, tapped: haptic::idle(), ms: start.elapsed().as_millis() }
}

fn write_announced(uart: Uart, a: Announced) {
    uart.write_str("[step] restarting screen ");
    uart.write_str(if a.drawn { "drawn" } else { "not drawn" });
    uart.write_str(", buzz ");
    uart.write_str(if a.tapped { "played" } else { "not played" });
    uart.write_str(", in ");
    uart.write_u32(u32::try_from(a.ms).unwrap_or(u32::MAX));
    uart.write_line(" ms");
}

/// `page restarting [seconds]`: the reset's screen and buzz, or the countdown's screen at
/// `seconds` left, without the reset; the next press takes it away.
pub async fn restart_preview(args: &[u8], uart: Uart) {
    match core::str::from_utf8(args).ok().map(str::trim) {
        Some("") => write_announced(uart, announce_restart().await),
        Some(s) => match s.parse::<u32>() {
            Ok(seconds @ 1..=9) => {
                backlight(true);
                show_countdown(Some(seconds));
            }
            _ => uart.write_line("[glass] usage: page restarting [1-9 seconds of countdown]"),
        },
        None => uart.write_line("[glass] usage: page restarting [1-9 seconds of countdown]"),
    }
}

/// Feeds the watchdog, so a stalled executor resets into the bootloader.
#[embassy_executor::task]
async fn button_watch(mut lines: ButtonLines) -> ! {
    /// Must stay well under the watchdog's period.
    const FEED: Duration = Duration::from_secs(16);
    let uart = Uart::best_effort();
    let mut buttons = Buttons::new();
    // Set only for a press's light; a press turns one switched on from the console off.
    let mut light_until: Option<Instant> = None;
    // The light's end while a workout's menu or a start's warning holds it.
    let mut menu_lit: Option<Instant> = None;
    let mut compare_lit = false;
    // When the hold began and whether the face was lit, and when an injected one did if it may scroll.
    let (mut held_from, mut held_lit) = (0, false);
    let mut injected_from = None;
    loop {
        watchdog::refresh();
        let down = buttons_down();
        let was_held = buttons.held();
        if !was_held {
            (held_from, held_lit) = (now_ms(), lcd::light_on());
        }
        let free = scrolls(held_from);
        match buttons.sample(down, settings::worn(), free, |button| free && at_once(button)) {
            Sampled::Nothing => {}
            Sampled::Down => light_early(&mut light_until),
            Sampled::Press(press) => {
                if !press.long {
                    PRESSES.fetch_add(1, Ordering::Relaxed);
                }
                let now = now_ms();
                let pushed = Pushed { down_ms: now.saturating_sub(buttons.down_ms_ago()), made_ms: now.saturating_sub(buttons.pressed_ms_ago()), lit: held_lit };
                on_press(uart, press, pushed, false, &mut light_until, compare_lit);
            }
            Sampled::Repeat(button) => on_repeat(uart, button, &mut light_until),
            Sampled::Countdown(left) => {
                light_until = None;
                on_countdown(uart, left);
            }
            Sampled::Cancelled => {
                light_until = Some(Instant::now() + Duration::from_secs(3));
                show_countdown(None);
                uart.write_line("[button] let go: the reset is cancelled");
            }
            Sampled::Reset => {
                Uart::retry();
                uart.write_line("");
                uart.write_str("[step] button held: ");
                for button in PhysicalButton::ALL {
                    if down & (1 << button.index()) != 0 {
                        uart.write_str(button.label());
                        uart.write_str(" ");
                    }
                }
                uart.write_str("-- resetting into the bootloader (keep holding ");
                uart.write_str(PhysicalButton::POWER.label());
                uart.write_line(" for its USB mode)");
                let announced = announce_restart().await;
                write_announced(uart, announced);
                uart.flush();
                watchdog::terminal_reset();
            }
        }
        // Injected presses never touch the hold count, so they cannot reach the reset.
        while let Ok(given) = PRESS_IN.try_receive() {
            match given {
                Sampled::Press(press) => {
                    INJECTED.fetch_add(1, Ordering::Relaxed);
                    let from = now_ms();
                    injected_from = scrolls(from).then_some(from);
                    on_press(uart, press, Pushed::at(from), true, &mut light_until, compare_lit);
                }
                Sampled::Repeat(button) if injected_from.is_some_and(scrolls) => on_repeat(uart, button, &mut light_until),
                _ => injected_from = None,
            }
        }
        menu_light(uart, &mut light_until, &mut menu_lit);
        compare_light(uart, &mut light_until, &mut compare_lit);
        if light_until.is_some_and(|off| Instant::now() >= off) {
            // A ring keeps the light it turned on.
            if !alarm::ringing() {
                backlight(false);
            }
            light_until = None;
        }
        // Sampled only while a button is down, to time its hold and see its release; a lit
        // face waits for its light's end like any other timer.
        if buttons.held() {
            Timer::after_millis(SAMPLE_MS).await;
        } else if was_held {
            Timer::after(SETTLE).await;
        } else {
            let feed = Instant::now() + FEED;
            let until = light_until.map_or(feed, |off| off.min(feed));
            match select4(lines.changed(down), Timer::at(until), PRESS_IN.ready_to_receive(), LIGHT_WAKE.wait()).await {
                Either4::First(()) => {
                    PRESS_EDGES.fetch_add(1, Ordering::Relaxed);
                }
                Either4::Second(()) | Either4::Third(()) | Either4::Fourth(()) => {}
            }
        }
    }
}

/// A hold's countdown to the reset, at `left` whole seconds.
fn on_countdown(uart: Uart, left: u32) {
    backlight(true);
    show_countdown(Some(left));
    haptic::start(wrist_logic::haptic::Pattern::Tap);
    uart.write_str("[button] held: restarting in ");
    uart.write_u32(left);
    uart.write_line(" s; let go to cancel");
}

/// Lights the face, or keeps it lit, as a button goes down whose press is given later. One switched
/// on from the console is left as it is.
fn light_early(light_until: &mut Option<Instant>) {
    if light_until.is_some() || !lcd::light_on() {
        backlight(true);
        *light_until = (*light_until).max(Some(Instant::now() + LIT_FOR));
    }
}

/// How long the buttons go unread after a release: the contacts bounce as they part, and a bounce
/// could be given as another press.
const SETTLE: Duration = Duration::from_millis(25);

/// Whether a press of `button` is given as it goes down.
fn at_once(button: wrist_logic::pages::LogicalButton) -> bool {
    let (now, recording) = (now_ms(), workout::recording());
    NAV.lock(|n| n.get()).at_once(button, now, pairing(), recording, |taker| match taker {
        Taker::AlarmEditor => Some(alarm::at_once(button)),
        Taker::Workout => workout::at_once(button, now, workout_sport()),
        _ => None,
    })
}

/// A comparison's digits came up or went with no press: the button task has the light to hold or
/// let go ([`compare_light`]).
static LIGHT_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// How long a press lights the face.
const LIT_FOR: Duration = Duration::from_secs(3);

/// The face lit for as long as a comparison's digits are up ([`Nav::comparing`]), then for as long
/// as a press lights it.
fn compare_light(uart: Uart, light_until: &mut Option<Instant>, held: &mut bool) {
    if NAV.lock(|n| n.get().comparing()) {
        if !*held {
            uart.write_line("[light] held on: a comparison's digits are up");
        }
        backlight(true);
        *light_until = None;
        *held = true;
    } else if core::mem::take(held) {
        *light_until = Some(Instant::now() + LIT_FOR);
        uart.write_line("[light] the comparison over: off in 3 s");
    }
}

/// The face lit for as long as a workout's menu or a start's warning shows, then its light given
/// back to the press's own.
fn menu_light(uart: Uart, light_until: &mut Option<Instant>, menu_lit: &mut Option<Instant>) {
    let until = workout::lit_until_ms(now_ms()).map(Instant::from_millis);
    match until {
        Some(off) => {
            if light_until.is_none_or(|l| l < off) {
                if menu_lit.is_none() {
                    uart.write_line("[workout] the menu or warning lights the face");
                }
                backlight(true);
                *light_until = Some(off);
                *menu_lit = Some(off);
            }
        }
        None => {
            if let Some(off) = menu_lit.take() {
                if *light_until == Some(off) {
                    *light_until = Some(Instant::now());
                    uart.write_line("[workout] the menu or warning over: its light off");
                } else {
                    uart.write_line("[workout] the menu or warning over: the press's light kept");
                }
            }
        }
    }
}

/// `page` up for a press the page up took itself, its wait starting again.
fn keep_up(page: Page) {
    nav(|n| n.take(page, now_ms()));
    wake_display();
}

/// What a debounced press does: a ring stopped and nothing else, or a missed alarm or a recording's
/// end seen, the light, and the pages' move. `compare_lit`: the light is a comparison's ([`compare_light`]), not the console's to turn off.
fn on_press(uart: Uart, press: Press, pushed: Pushed, injected: bool, light_until: &mut Option<Instant>, compare_lit: bool) {
    glass::pressed(Instant::now());
    wake_display();
    if RESTART.swap(0, Ordering::Relaxed) != 0 {
        *light_until = Some(Instant::now() + LIT_FOR);
        wake_display();
        return;
    }
    if let Some(rang) = alarm::dismiss() {
        *light_until = Some(Instant::now() + LIT_FOR);
        uart.write_str(if injected { "[alarm] dismissed by an injected " } else { "[alarm] dismissed by " });
        uart.write_str(if press.long { "long press " } else { "short press " });
        uart.write_str(press.button.label());
        uart.write_str(" after ");
        uart.write_u32(u32::try_from(rang.as_secs()).unwrap_or(u32::MAX));
        uart.write_line(" s; face lit for 3 s, page unchanged");
        ring_over();
        wake_display();
        return;
    }
    if alarm::seen(press, page_up() == Page::Face) {
        uart.write_line("[alarm] the missed alarm seen");
    }
    uart.write_str(if injected { "[button] injected " } else { "[button] " });
    uart.write_str(if press.long { "long press " } else { "short press " });
    uart.write_str(press.button.label());
    if press.long {
        uart.write_line("");
    } else if NAV.lock(|n| n.get().comparing()) {
        uart.write_line(": lit by the comparison");
    } else if light_until.is_none() && lcd::light_on() && !compare_lit {
        backlight(false);
        uart.write_line(": the console's light off");
    } else {
        backlight(true);
        *light_until = Some(Instant::now() + LIT_FOR);
        uart.write_line(": face lit for 3 s");
    }
    move_by(uart, press, pushed);
}

/// A held Up or Down's next step, its first having been a press: the pages' move, and a light the
/// press lit kept on.
fn on_repeat(uart: Uart, button: wrist_logic::pages::LogicalButton, light_until: &mut Option<Instant>) {
    wake_display();
    if light_until.is_some() {
        *light_until = Some(Instant::now() + LIT_FOR);
    }
    move_by(uart, Press { button, long: false }, Pushed { lit: false, ..Pushed::at(now_ms()) });
}

/// When a press's button went down, and when the press was made ([`Buttons::pressed_ms_ago`]),
/// which for a long one is after its wait. `lit`: the face was as the hold began, so what it said
/// was read; never for a hold's next steps, whose first may have lit it.
#[derive(Clone, Copy)]
struct Pushed {
    down_ms: u64,
    made_ms: u64,
    lit: bool,
}

impl Pushed {
    fn at(ms: u64) -> Self {
        Self { down_ms: ms, made_ms: ms, lit: lcd::light_on() }
    }
}

/// The pages' move for a press.
fn move_by(uart: Uart, press: Press, Pushed { down_ms, made_ms, lit }: Pushed) {
    let (now, pairing, recording) = (now_ms(), pairing(), workout::recording());
    let Arrival { left, up, taker } = nav(|n| n.arrive(press, down_ms, now, pairing, recording));
    if let Some(left) = left {
        left_page(left);
    }
    let end = rtc::end_noted();
    if taker != Taker::Nobody && up.records() && end.unseen().is_some() {
        let left = end.pressed(lit, made_ms, workout::end_shown_ms());
        rtc::note_end(left);
        if left.unseen().is_none() {
            uart.write_line("[workout] the recording's end seen");
            look_ahead();
        }
        return keep_up(up);
    }
    match taker {
        Taker::Nobody => {
            uart.write_line("[button] the page changed under it: nothing done");
            return wake_display();
        }
        Taker::Pages => {}
        Taker::PickerBack => if ble::picker::back() {
            return keep_up(up);
        },
        Taker::AlarmEditor => {
            if alarm::press(press, uart) {
                return keep_up(up);
            }
            nav(|n| n.back(now, recording));
            return wake_display();
        }
        Taker::Workout => {
            match workout::press(uart, press, made_ms, workout_sport()) {
                wrist_logic::workout::Pressed::Pages => {}
                wrist_logic::workout::Pressed::Leaves => {
                    left_page(up);
                    nav(|n| n.back(now, recording));
                    return wake_display();
                }
                wrist_logic::workout::Pressed::Kept(_) => return keep_up(up),
                wrist_logic::workout::Pressed::Opens(target) => {
                    act(uart, Action::OpenPicker(target));
                    return keep_up(Page::Picker(target));
                }
            }
        }
    }
    let (pressed, page) = nav(|n| (n.pressed(press, made_ms, now, pairing, recording), n.page()));
    if page != up {
        left_page(up);
    }
    if pressed.opened == Some(Page::Workout) {
        workout::page_opened();
        look_ahead();
    }
    if pressed.opened == Some(Page::AlarmEditor) {
        alarm::open_editor();
    }
    if let Some(action) = pressed.action {
        act(uart, action);
        wake_display();
    }
    if pressed.moved {
        uart.write_str("[page] ");
        uart.write_str(page.name());
        if let Some((rows, at)) = NAV.lock(|n| n.get().rows()) {
            uart.write_str(", on ");
            uart.write_str(rows[at].name());
        }
        uart.write_line("");
        wake_display();
    }
}

/// The charge and the power input.
struct Readings {
    power: power::Sampler,
    shown: wrist_logic::power::ShownCharge,
    charge: ChargeNow,
    n: u32,
    /// When the next is due on USB; on battery the gauge is read with each new minute.
    next: Instant,
}

impl Readings {
    fn new() -> Self {
        Self {
            power: power::Sampler::new(),
            shown: wrist_logic::power::ShownCharge::new(),
            charge: ChargeNow::default(),
            n: 0,
            next: Instant::now(),
        }
    }

    /// Takes those due, true if any was. `opened`: the battery page just was, and on battery
    /// would otherwise show a reading up to a minute old.
    async fn take(&mut self, uart: Uart, line_low: bool, new_minute: bool, opened: bool) -> bool {
        const EVERY: Duration = Duration::from_secs(10);
        let mut taken = false;
        if self.power.due(line_low, new_minute) {
            if let Some(bus) = pmic::BUS.lock().await.as_mut() {
                self.power.service(bus).await;
                taken = true;
            }
        }
        if opened || if power::on_battery() { new_minute } else { Instant::now() >= self.next } {
            self.next = Instant::now() + EVERY;
            self.n = self.n.wrapping_add(1);
            if let Some(bus) = pmic::BUS.lock().await.as_mut() {
                self.charge = read_power(uart, bus, self.n, &mut self.shown).await;
                taken = true;
            }
        }
        taken
    }

    /// When the next is due but for the minute's turn.
    fn next(&self, line_low: bool) -> Option<Instant> {
        self.power.next(line_low).into_iter().chain((!power::on_battery()).then_some(self.next)).min()
    }
}

#[embassy_executor::task]
async fn display(mut pwr_int: ExtiInput<'static, Async>) -> ! {
    let uart = Uart::best_effort();
    let mut readings = Readings::new();
    // `None` while the display slot holds another module.
    let mut panel: Option<lcd::Lcd> = None;
    if !modules::allowed(modules::Slot::View) {
        uart.write_line("[mod] panel not started: view holds another module (`modules force view` starts it)");
    }
    let fb = FRAMEBUFFER.take();
    let scenes = SCENES.take();
    let mut last_minute = None;
    let mut shown_page = Page::Face;
    // `None` forces the next frame.
    let mut drawn: Option<Glass> = None;
    let mut rotation = Rotation::Upright;
    loop {
        // Reset before reading the state it announces, so a request during this pass is not lost.
        DISPLAY_WAKE.reset();
        let pressed = glass::take_press();
        if panel.is_none() && modules::allowed(modules::Slot::View) {
            let mut started = unsafe { lcd::Lcd::init() };
            started.start().await;
            uart.write_line("[lcd] initialization frame written; VCOM running from LPTIM1 and LPTIM3");
            panel = Some(started);
            drawn = None;
        }
        apply_zone_change(uart);
        let minute = minute_now();
        let new_minute = last_minute != Some(minute);
        last_minute = Some(minute);
        // A still image is rewritten within two hours against sticking (LCP-2619063C).
        if new_minute && minute.is_multiple_of(60) {
            drawn = None;
        }
        show_held();
        let nav = nav_now().0;
        let page = nav.page();
        let opened = page != core::mem::replace(&mut shown_page, page);
        // A press sees its page first and the readings after; else one frame has both.
        if pressed.is_none() {
            readings.take(uart, pwr_int.is_low(), new_minute, page == Page::Battery && opened).await;
        }
        let workout = page.records().then(|| workout::view(now_ms(), workout_sport(), readings.charge.pct));
        let restart = restart_screen();
        // A new turn rewrites every line.
        let now_turned = Rotation::of(settings::worn());
        if now_turned != rotation {
            rotation = now_turned;
            drawn = None;
        }
        if let Some(panel) = panel.as_mut() {
            let t0 = Instant::now();
            let (composed, short) = compose_page(&nav, readings.charge, workout.as_ref().map(|(shown, _)| shown), restart, rotation);
            glass::note_max(&glass::MAX_COMPOSE_US, elapsed_us(t0));
            embassy_futures::yield_now().await;
            let sending = show(panel, fb, scenes, uart, &mut drawn, (&composed, short), rotation).await;
            if let Some((at, sending)) = pressed.zip(sending) {
                glass::answered(at, sending);
            }
            if restart.is_some() { RESTART_SHOWN.signal(()) }
        }
        if panel.is_some() { panel_dma::between_frames(uart) }
        if glass::dump_wanted() {
            glass::dump(fb, panel.is_some()).await;
        }
        if pressed.is_some() && readings.take(uart, pwr_int.is_low(), new_minute, page == Page::Battery && opened).await {
            continue;
        }
        let line_low = pwr_int.is_low();
        let own = [workout.and_then(|(_, at)| at).map(Instant::from_millis), readings.next(line_low)];
        let due = next_frame(own.into_iter().flatten());
        let input_changed = async {
            if line_low {
                core::future::pending::<()>().await;
            } else {
                pwr_int.wait_for_falling_edge().await;
            }
        };
        select3(Timer::at(due), DISPLAY_WAKE.wait(), input_changed).await;
    }
}

/// When the display is next due by itself: the minute's turn, or sooner for the page up, the
/// receiver, the stress screen or one of `others`.
fn next_frame(others: impl Iterator<Item = Instant>) -> Instant {
    let gnss = gnss::next_change(Instant::now().as_millis()).map(Instant::from_millis);
    let stress = glass::stress().and_then(|(_, _, every_ms)| every_ms).map(|ms| {
        glass::stress_stepped();
        Instant::now() + Duration::from_millis(u64::from(ms))
    });
    others.chain(nav_due()).chain(gnss).chain(stress).fold(Instant::now() + until_next_minute(), Ord::min)
}

/// A pending zone change applied to the calendar, and what it did said on the console.
fn apply_zone_change(uart: Uart) {
    match rtc::apply_zone_change() {
        Ok(None) => {}
        Ok(Some(shift)) => {
            alarm::calendar_moved(shift);
            uart.write_str("[rtc] zone change applied: now ");
            rtc::write_zone(uart, rtc::zone().map_or(0, |z| z.offset));
            uart.write_line(if shift < 0 { ", calendar back" } else { ", calendar forward" });
        }
        Err(why) => {
            uart.write_str("[rtc] zone change not applied: ");
            uart.write_line(why);
        }
    }
}

/// Each phone's link's pairing.
fn pairing() -> wrist_logic::pages::Pairings {
    ble::pairings()
}

fn act(uart: Uart, action: Action) {
    match action {
        Action::NextWear => next_wear(uart),
        Action::Tune(change) => settings::tune(change),
        Action::ToggleBluetooth => ble::toggle(),
        Action::TogglePairing => ble::toggle_pairing(),
        Action::Compare(value, yes) => ble::answer(value, yes),
        Action::OpenPicker(target) => ble::picker::open(target),
        Action::Move(by) => ble::picker::step(by),
        Action::Pick => {
            if let Some(target) = ble::picker::pick() {
                nav(|n| n.picked(target, now_ms()));
                wake_display();
            }
        }
    }
}

/// The system page's Select: the next wear at once, saved after.
fn next_wear(uart: Uart) {
    let w = settings::worn().next();
    settings::wear(w);
    uart.write_str("[wear] ");
    uart.write_str(w.name());
    uart.write_str(" from the system page: select=");
    uart.write_line(w.button_for(wrist_logic::pages::LogicalButton::Select).label());
}

fn workout_sport() -> wrist_logic::pages::Kind {
    NAV.lock(|n| n.get().workout_sport(workout::recording()))
}

/// What the lists' rows say.
fn list_values() -> Values {
    Values {
        alarms: alarm::summary(),
        phone: ble::page().phone,
        strap: ble::sensor() != wrist_display::glass::peers::Sensor::NONE,
        wear: settings::worn(),
        tuning: settings::tuning(),
        gps: gnss::available(),
    }
}

/// The page, or the reset's screen or the console's stress screen in its place.
fn compose_page(nav: &Nav, charge: ChargeNow, workout: Option<&Shown>, restart: Option<pages::Restart>, rotation: Rotation) -> (Glass, pages::Short) {
    let (page, under) = (nav.page(), nav.under(workout::recording()).is_some());
    let tuning = settings::tuning();
    let look = Look { under, ..Look::of(&tuning, Side::worn(settings::worn()), &pages::EN_GB) };
    if let Some(r) = restart {
        return compose_restart(r, rotation, look);
    }
    if let Some((kind, step, _)) = glass::stress() {
        return wrist_display::glass::stress::compose_stress(kind, step);
    }
    match (page, workout) {
        (_, Some(Shown::Told(by))) => compose_told(*by, look),
        (_, Some(Shown::Ready(ready))) => compose_ready(ready, look),
        (_, Some(Shown::Run(run))) => compose_under_way(run, look),
        (_, Some(Shown::Ended(ended))) => compose_ended(ended, look),
        (Page::Battery, _) => pages::compose_battery(charge, power::external_input(), nav.glance_at(), look),
        (Page::Bluetooth, _) => compose_bluetooth(&ble::page(), nav.bluetooth(now_ms(), pairing()), look),
        (Page::Sensor, _) => compose_sensor(&ble::sensor(), nav.glance_at(), look),
        (Page::Picker(_), _) => compose_picker(&ble::picker::view(), look),
        (Page::Alarms, _) => compose_alarms(alarm::summary(), nav.glance_at(), look),
        (Page::AlarmEditor, _) => compose_alarm_editor(&alarm::editor(), look),
        (Page::System, _) => compose_system(settings::worn(), look),
        (Page::About, _) => compose_about(&pages::About { version: version::VERSION, build: version::BUILD_ID, crc: version::crc() }, look),
        (Page::Face, _) if alarm::ringing() => compose_ringing(rtc::now_civil().map(|c| pages::Clock { h: c.hour, m: c.minute, s: c.second }), look),
        (Page::Face, _) => compose_face(tuning.face(), &glass::status(charge.pct), look),
        _ => compose_rows(nav, &list_values(), &glass::status(charge.pct), look),
    }
}

/// `scenes[0]` lays out `drawn` while it is `Some`. Returns when the frame began to be sent, `None`
/// if nothing changed.
async fn show(
    panel: &mut lcd::Lcd,
    fb: &mut [u8],
    scenes: &mut [Scene; 2],
    uart: Uart,
    drawn: &mut Option<Glass>,
    (composed, short): (&Glass, pages::Short),
    rotation: Rotation,
) -> Option<Instant> {
    if drawn.as_ref() == Some(composed) {
        glass::UNCHANGED.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if short != 0 {
        uart.write_str("[glass] lines cut short: ");
        uart.write_hex8(short);
        uart.write_line("");
    }
    let mut cost = glass::Cost::default();
    let [shown, scene] = scenes;
    for i in 0..composed.len().max(1) {
        let c = busy::cycles();
        scene.lay(composed, i);
        cost.layout.add(c);
        embassy_futures::yield_now().await;
    }
    let before = drawn.is_some().then_some(&*shown);
    let c = busy::cycles();
    let changed = scene.changed_columns(before);
    cost.changed.add(c);
    embassy_futures::yield_now().await;
    for columns in wrist_display::glass::text::strips(&changed, STRIP) {
        let t = Instant::now();
        let c = busy::cycles();
        pages::repaint(fb, scene, before, columns);
        cost.render.add(c);
        glass::note_max(&glass::MAX_RENDER_US, elapsed_us(t));
        embassy_futures::yield_now().await;
    }
    let start = glass::now_ms();
    let sending = Instant::now();
    let (columns, write) = panel.write_frame(fb, &changed, rotation).await;
    cost.write = glass::Step { total: write.busy, longest: write.longest };
    let ms = glass::now_ms().saturating_sub(start);
    scenes.swap(0, 1);
    glass::LAST_FRAME_COLUMNS.store(columns, Ordering::Relaxed);
    *drawn = Some(*composed);
    glass::shown(composed);
    glass::cost(cost);
    glass::FRAMES.fetch_add(1, Ordering::Relaxed);
    glass::LAST_FRAME_MS.store(ms, Ordering::Relaxed);
    glass::note_max(&glass::MAX_FRAME_MS, ms);
    Some(sending)
}

fn elapsed_us(t: Instant) -> u32 {
    u32::try_from(t.elapsed().as_micros()).unwrap_or(u32::MAX)
}

/// Until `minute_now` changes, and a little more so the wake lands after it.
fn until_next_minute() -> Duration {
    let into = rtc::ms_into_minute()
        .unwrap_or_else(|| u32::try_from(Instant::now().as_millis() % 60_000).unwrap_or(0));
    Duration::from_millis(u64::from(60_000 - into.min(59_999)) + 5)
}

/// The minute the face shows, or the uptime's while the RTC is unset.
fn minute_now() -> u32 {
    rtc::now_civil().map_or_else(
        || u32::try_from(Instant::now().as_secs() / 60).unwrap_or(0) | (1 << 31),
        |c| u32::from(c.hour) * 60 + u32::from(c.minute),
    )
}

/// The charge shown.
async fn read_power(
    uart: Uart,
    bus: &mut pmic::AsyncBus,
    n: u32,
    shown: &mut wrist_logic::power::ShownCharge,
) -> ChargeNow {
    let s = pmic::snapshot(bus, n.is_multiple_of(6)).await;
    pmic::restore_gauge(bus, s.gauge_status).await;
    if s.full && !s.gauge_status.is_some_and(wrist_logic::power::gauge_reset) {
        pmic::keep_gauge_settled(&mut uart.lines(), bus, &s).await;
    }
    if s.full {
        pmic::write_report(&mut uart.lines(), &s);
        embassy_futures::yield_now().await;
        pmic::write_gauge(&mut uart.lines(), &s);
        embassy_futures::yield_now().await;
        pmic::write_rails(&mut uart.lines(), s.top_cntl3);
        embassy_futures::yield_now().await;
    }
    pmic::write_summary(&mut uart.lines(), &s);
    power::note_reading(&s);
    let gauge = s.soc_raw.map(pmic::soc_percent);
    let charge = shown.reading(Instant::now().as_millis(), gauge, power::external_input(), s.chg_status2.map(wrist_logic::power::charge_done));
    ble::battery(charge.pct);
    if let (Some(p), Some(g)) = (charge.pct, gauge) {
        if p != g {
            let mut l = uart.lines();
            l.write_str("[pwr] shown ");
            l.write_u32(u32::from(p));
            l.write_str(" %, the gauge's ");
            l.write_u32(u32::from(g));
            l.write_line(" %");
        }
    }
    charge
}

static DISPLAY_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Call after setting the state the display task should act on.
pub fn wake_display() {
    DISPLAY_WAKE.signal(());
}

/// Keeps the image once it has run a while, and an update only once a way to send the next
/// one has worked: a host configured its USB, or an encrypted Bluetooth link was up.
#[embassy_executor::task]
async fn heartbeat(flash: &'static update::FlashMutex) -> ! {
    const MARK_BOOTED_AT: u32 = 15;
    let uart = Uart::best_effort();
    let mut changes = power::changes();
    let mut n: u32 = 0;
    let mut kept = false;
    let mut said_waiting = false;
    loop {
        // On battery nothing hears the line, so no wake a second until a cable is in.
        if n >= MARK_BOOTED_AT {
            // An update not yet kept is also kept when a Bluetooth link proves itself.
            embassy_futures::select::select(power::wait_while_on_battery(&mut changes), async {
                if kept {
                    core::future::pending::<()>().await;
                }
                ble::proven_changed().await;
            })
            .await;
        }
        n = n.wrapping_add(1);
        Uart::retry();
        if n >= MARK_BOOTED_AT && !kept {
            if update::just_updated(flash) && !console::host_configured() && !ble::proven() {
                if !said_waiting {
                    uart.write_line("[boot] not kept yet: waiting for a host to configure USB, or an encrypted Bluetooth link");
                    said_waiting = true;
                }
            } else {
                kept = true;
                let via = if !update::just_updated(flash) {
                    ""
                } else if console::host_configured() {
                    "; kept: a USB host configured"
                } else {
                    "; kept: an encrypted Bluetooth link"
                };
                match update::mark_booted(flash) {
                    Ok(was) => {
                        uart.write_str("[boot] marked booted; state was ");
                        uart.write_str(was);
                        uart.write_line(via);
                        settings::settle(uart).await;
                    }
                    Err(why) => {
                        uart.write_str("[boot] could not mark booted: ");
                        uart.write_line(why);
                    }
                }
                update::KEPT.store(true, core::sync::atomic::Ordering::Release);
            }
        }
        uart.say(Heartbeat {
            count: n,
            uptime_s: u32::try_from(Instant::now().as_secs()).unwrap_or(u32::MAX),
            buttons: buttons_down(),
            dropped: Uart::dropped(),
        });
        Timer::after_millis(1000).await;
    }
}

#[embassy_executor::task]
async fn report(handoff: RccSnapshot, measured_hz: u32, watchdog: watchdog::Started) -> ! {
    let uart = Uart::best_effort();
    // Once, before the boot report that prints it.
    version::compute_crc().await;
    full_report(uart, &handoff, measured_hz, watchdog, "boot").await;
    loop {
        match REPORT.receive().await {
            Report::Full => full_report(uart, &handoff, measured_hz, watchdog, "asked for").await,
            Report::Rtc => write_rtc(uart).await,
            Report::UsbLog => usblog::dump(uart).await,
            Report::Staging(len) => update::staging_crcs(uart, len).await,
            Report::FlashSurvey => flash::survey(uart).await,
            Report::FlashLogTest => flash::log_test(uart).await,
        }
    }
}

/// The RTC section, read as one snapshot and printed a few lines between yields, so that no poll
/// holds the executor long.
async fn write_rtc(uart: Uart) {
    let snapshot = rtc::write_clocks(uart);
    console::make_room().await;
    for piece in rtc::PIECES {
        if rtc::write_piece(uart, &snapshot, piece) {
            console::make_room().await;
        }
    }
}

/// RM0456 11.8.50.
fn report_reset_cause(uart: Uart, csr: u32) {
    uart.write_str("reset flags : ");
    for (bit, name) in [
        (31, "LPWR "),
        (30, "WWDG "),
        (29, "IWDG "),
        (28, "SFT "),
        (27, "BOR "),
        (26, "PIN "),
        (25, "OBL "),
    ] {
        if csr & (1 << bit) != 0 {
            uart.write_str(name);
        }
    }
    uart.write_line("");
}

fn report_buttons(uart: Uart) {
    uart.write_str("    buttons : ");
    for ((base, pin, _), button) in BUTTONS.into_iter().zip(PhysicalButton::ALL) {
        uart.write_str(button.label());
        uart.write_str(if unsafe { read32(base + GPIO_IDR) } & (1 << pin) == 0 {
            "=DOWN "
        } else {
            "=up "
        });
    }
    uart.write_line("(up is the released state; DOWN with nothing pressed means a wrong pin)");
}

async fn full_report(
    uart: Uart,
    handoff: &RccSnapshot,
    measured_hz: u32,
    watchdog: watchdog::Started,
    why: &str,
) {
    use console::make_room;
    uart.write_line("");
    uart.write_str("=== wrist-rs, report at ");
    uart.write_u32(u32::try_from(Instant::now().as_secs()).unwrap_or(u32::MAX));
    uart.write_str(" s (");
    uart.write_str(why);
    uart.write_line(") ===");

    uart.write_str("[step] link  : ");
    uart.write_hex32(image_origin());
    uart.write_str("  USART3_TX PC4 AF7, ");
    uart.write_u32(Uart::baud());
    uart.write_str(" baud 8N1, BRR ");
    uart.write_u32(Uart::brr());
    uart.write_str(" from ");
    uart.write_u32(measured_hz);
    uart.write_line(" Hz");
    make_room().await;

    uart.write_str("[step] wdog  : ");
    uart.write_line(watchdog.as_str());
    uart.write_str("[step] build : ");
    version::write_build(uart);
    version::write_crc(uart);
    uart.write_line("");
    make_room().await;

    // A few lines between yields, so that no poll of the report holds the executor long.
    uart.write_line("[step] rtc   :");
    write_rtc(uart).await;
    uart.write_line("[step] usb   :");
    console::write_phy_regs(uart);
    make_room().await;
    console::write_core_regs(uart);
    make_room().await;
    usblog::dump(uart).await;
    make_room().await;

    uart.write_line("[step] clocks:");
    report_handoff(uart, handoff);
    make_room().await;
    let now = report_clocks(uart);
    make_room().await;
    report_clock_source(uart, now);
    make_room().await;
    report_enables(uart);
    make_room().await;
    uart.write_line("[step] park  :");
    park::write_report(uart);
    make_room().await;
    uart.write_line("[step] ident :");
    report_identity(uart);
    uart.write_line("[step] vtable:");
    report_vector_table(uart);
    make_room().await;
    {
        uart.write_line("[step] ble   :");
        ble::write_counts(uart);
        make_room().await;
    }

    let dropped = Uart::dropped();
    uart.write_str("[step] output: ");
    if dropped == 0 {
        uart.write_line("no bytes dropped");
    } else {
        uart.write_str("DROPPED ");
        uart.write_u32(dropped);
        uart.write_line(" bytes since boot -- lines above may be truncated");
    }
}

/// The banner at each of [`SWEEP_BAUDS`], so a terminal at any of them decodes
/// the rate to switch to.
fn sweep_banner(clock_hz: u32) -> Uart {
    for rate in SWEEP_BAUDS {
        let uart = unsafe { Uart::configure(clock_hz, rate) };
        uart.write_line("");
        uart.write_str("== wrist-rs == this line decoded at ");
        uart.write_u32(rate);
        uart.write_str(" baud; the report follows at ");
        uart.write_u32(BAUD);
        uart.write_line(" -- set the terminal to that");
        uart.flush();
    }
    unsafe { Uart::configure(clock_hz, BAUD) }
}

/// The USART3 kernel clock, and whether to trust it: not off MSIS, nor with a
/// bus prescaler possibly set.
fn measure_pclk1(uart: Uart) -> (u32, bool) {
    let cfgr1 = unsafe { read32(RCC_CFGR1) };
    let cfgr2 = unsafe { read32(RCC_CFGR2) };
    let icscr1 = unsafe { read32(RCC_ICSCR1) };
    let csr = unsafe { read32(RCC_CSR) };

    let on_msis = cfgr1 & RCC_CFGR1_SWS_MASK == 0;
    let prescalers_default = cfgr2 == RCC_CFGR2_RESET;

    if !on_msis {
        uart.write_line("!! SYSCLK is not MSIS; cannot derive the clock here");
        return (PCLK1_HZ, false);
    }
    if !prescalers_default {
        uart.write_str("!! RCC_CFGR2 is ");
        uart.write_hex32(cfgr2);
        uart.write_str(", not the documented reset ");
        uart.write_hex32(RCC_CFGR2_RESET);
        uart.write_line("; a bus prescaler may be set, so the clock is unknown");
        return (PCLK1_HZ, false);
    }

    let range = if icscr1 & RCC_ICSCR1_MSIRGSEL != 0 {
        icscr1 >> RCC_ICSCR1_MSISRANGE_SHIFT
    } else {
        (csr >> RCC_CSR_MSISSRANGE_SHIFT) & 0xF
    };
    (msis_range_khz(range) * 1000, true)
}

fn report_handoff(uart: Uart, h: &RccSnapshot) {
    uart.write_line("-- RCC at handoff, before this image touched it --");
    uart.write_reg("RCC_CR      = ", h.cr);
    uart.write_reg("RCC_ICSCR1  = ", h.icscr1);
    uart.write_reg("RCC_CFGR1   = ", h.cfgr1);
    uart.write_reg("RCC_CFGR2   = ", h.cfgr2);
    uart.write_reg("RCC_CSR     = ", h.csr);
    uart.write_reg("RCC_CCIPR1  = ", h.ccipr1);
    uart.write_reg("RCC_PLL1CFGR= ", h.pll1cfgr);
    uart.write_reg("FLASH_ACR   = ", h.flash_acr);
    uart.write_str("SYSCLK src  = ");
    uart.write_line(match (h.cfgr1 & RCC_CFGR1_SWS_MASK) >> RCC_CFGR1_SWS_SHIFT {
        0b00 => "MSIS",
        0b01 => "HSI16",
        0b10 => "HSE",
        _ => "PLL1 pll1_r_ck",
    });
    uart.write_str("PLL1ON      = ");
    uart.write_u32(u32::from(h.cr & RCC_CR_PLL1ON != 0));
    uart.write_str("  HSION = ");
    uart.write_u32(u32::from(h.cr & RCC_CR_HSION != 0));
    uart.write_str("  HSEON = ");
    uart.write_u32(u32::from(h.cr & RCC_CR_HSEON != 0));
    uart.write_str("  MSISON = ");
    uart.write_u32(u32::from(h.cr & RCC_CR_MSISON != 0));
    uart.write_line("");
}

/// Read once, so that the decoded source agrees with the registers printed.
#[derive(Clone, Copy)]
struct RccNow {
    cr: u32,
    icscr1: u32,
    csr: u32,
    cfgr1: u32,
}

fn report_clocks(uart: Uart) -> RccNow {
    uart.write_line("-- RCC now --");
    let cr = unsafe { read32(RCC_CR) };
    let icscr1 = unsafe { read32(RCC_ICSCR1) };
    let csr = unsafe { read32(RCC_CSR) };
    let cfgr1 = unsafe { read32(RCC_CFGR1) };

    uart.write_reg("RCC_CR      = ", cr);
    uart.write_reg("RCC_ICSCR1  = ", icscr1);
    uart.write_reg("RCC_ICSCR2  = ", unsafe { read32(RCC_ICSCR2) });
    uart.write_reg("RCC_ICSCR3  = ", unsafe { read32(RCC_ICSCR3) });
    uart.write_reg("RCC_CFGR1   = ", cfgr1);
    uart.write_reg("RCC_CFGR2   = ", unsafe { read32(RCC_CFGR2) });
    uart.write_reg("RCC_CSR     = ", csr);
    uart.write_reg("RCC_AHB2ENR1= ", unsafe { read32(RCC_AHB2ENR1) });
    uart.write_reg("RCC_CCIPR1  = ", unsafe { read32(RCC_CCIPR1) });
    uart.write_reg("RCC_CCIPR3  = ", unsafe { read32(RCC_CCIPR3) });
    uart.write_reg("FLASH_ACR   = ", unsafe { read32(FLASH_ACR) });
    uart.write_reg("FLASH_OPTR  = ", unsafe { read32(FLASH_OPTR) });
    RccNow { cr, icscr1, csr, cfgr1 }
}

fn report_clock_source(uart: Uart, now: RccNow) {
    let RccNow { cr, icscr1, csr, cfgr1 } = now;
    uart.write_str("SYSCLK src  = ");
    uart.write_line(match (cfgr1 & RCC_CFGR1_SWS_MASK) >> RCC_CFGR1_SWS_SHIFT {
        0b00 => "MSIS",
        0b01 => "HSI16",
        0b10 => "HSE",
        _ => "PLL1 pll1_r_ck",
    });

    let rgsel = u32::from(icscr1 & RCC_ICSCR1_MSIRGSEL != 0);
    let range = if rgsel == 1 {
        icscr1 >> RCC_ICSCR1_MSISRANGE_SHIFT
    } else {
        (csr >> RCC_CSR_MSISSRANGE_SHIFT) & 0xF
    };
    uart.write_str("MSIRGSEL    = ");
    uart.write_u32(rgsel);
    uart.write_str("  -> MSIS range ");
    uart.write_u32(range);
    uart.write_str(" (~");
    uart.write_u32(msis_range_khz(range));
    uart.write_line(" kHz nominal)");

    uart.write_str("PLL1ON      = ");
    uart.write_u32(u32::from(cr & RCC_CR_PLL1ON != 0));
    uart.write_str("  HSION = ");
    uart.write_u32(u32::from(cr & RCC_CR_HSION != 0));
    uart.write_str("  HSEON = ");
    uart.write_u32(u32::from(cr & RCC_CR_HSEON != 0));
    uart.write_str("  MSISON = ");
    uart.write_u32(u32::from(cr & RCC_CR_MSISON != 0));
    uart.write_line("");
}

/// RM0456 11.8.23 to 11.8.31.
fn report_enables(uart: Uart) {
    uart.write_line("-- clocks on --");
    for (name, addr) in [
        ("RCC_AHB1ENR = ", RCC_AHB1ENR),
        ("RCC_AHB2ENR1= ", RCC_AHB2ENR1),
        ("RCC_AHB2ENR2= ", RCC_AHB2ENR2),
        ("RCC_AHB3ENR = ", RCC_AHB3ENR),
        ("RCC_APB1ENR1= ", RCC_APB1ENR1),
        ("RCC_APB1ENR2= ", RCC_APB1ENR2),
        ("RCC_APB2ENR = ", RCC_APB2ENR),
        ("RCC_APB3ENR = ", RCC_APB3ENR),
        ("ICACHE_CR   = ", ICACHE_CR),
    ] {
        uart.write_reg(name, unsafe { read32(addr) });
    }
}

/// RM0456 11.8.2.
fn msis_range_khz(range: u32) -> u32 {
    match range {
        0 => 48_000,
        1 => 24_000,
        2 => 16_000,
        3 => 12_000,
        4 => 4_000,
        5 => 2_000,
        6 => 1_330,
        7 => 1_000,
        8 => 3_072,
        9 => 1_536,
        10 => 1_024,
        11 => 768,
        12 => 400,
        13 => 200,
        14 => 133,
        _ => 100,
    }
}

fn report_identity(uart: Uart) {
    uart.write_line("-- identity --");
    let idcode = unsafe { read32(DBGMCU_IDCODE) };
    uart.write_reg("DBGMCU_IDCODE = ", idcode);
    uart.write_str("  DEV_ID = ");
    uart.write_hex32(idcode & 0xFFF);
    uart.write_str("  REV_ID = ");
    uart.write_hex32(idcode >> 16);
    uart.write_line("");
}

fn report_vector_table(uart: Uart) {
    uart.write_line("-- vector table at image origin --");
    let origin = image_origin();
    let sp = unsafe { read32(origin) };
    let reset = unsafe { read32(origin + 4) };

    uart.write_reg("word[0] initial SP = ", sp);
    uart.write_reg("word[1] reset vec  = ", reset);

    uart.write_str("SP in [");
    uart.write_hex32(*SRAM_WINDOW.start());
    uart.write_str(", ");
    uart.write_hex32(*SRAM_WINDOW.end());
    uart.write_str("] : ");
    uart.write_line(if SRAM_WINDOW.contains(&sp) {
        "yes (bootloader's only check passes)"
    } else {
        "NO -- this image would never have been entered"
    });

    uart.write_str("SP word + 16 still in SRAM: ");
    uart.write_line(if SRAM_WINDOW.contains(&sp.saturating_add(HANDOFF_POP)) {
        "yes"
    } else {
        "NO -- the bootloader's own pop reads past the end of SRAM"
    });

    uart.write_str("reset vec Thumb bit: ");
    uart.write_line(if reset & 1 == 1 {
        "set"
    } else {
        "CLEAR -- wrong"
    });
}

/// A busy wait counted in iterations, for when no clock can be trusted.
pub(crate) fn crude_delay() {
    for _ in 0..400_000u32 {
        core::hint::spin_loop();
    }
}

fn short_delay() {
    for _ in 0..100_000u32 {
        core::hint::spin_loop();
    }
}

/// Every change to the light goes through here, so `VCOM` can follow it.
pub(crate) fn backlight(on: bool) {
    light_pin(on);
    lcd::note_light(on);
}

/// The light alone, for the boot beacon and the fault flasher, which leave `VCOM` be.
fn light_pin(on: bool) {
    unsafe {
        write32(LIGHT.0 + GPIO_BSRR, light_bsrr(on));
    }
}

/// (port, pin, `PUPDR`) of each button at its [`PhysicalButton::index`]; `SW2` has no pull
/// (`HARDWARE.md`, "Power and reset domain").
const BUTTONS: [(u32, u32, u32); PhysicalButton::ALL.len()] = {
    const fn button(b: PhysicalButton) -> (u32, u32, u32) {
        let (pin, pull) = match b {
            PhysicalButton::TopLeft => (pins::SW1, 0b01),
            PhysicalButton::BottomLeft => (pins::SW3, 0b01),
            PhysicalButton::BottomRight => (pins::SW4, 0b01),
            PhysicalButton::TopRight => (pins::PWR_ON_1V8_L, 0b00),
        };
        let (base, number) = gpio(pin);
        (base, number, pull)
    }
    let mut table = [(0, 0, 0); PhysicalButton::ALL.len()];
    let mut i = 0;
    while i < table.len() {
        table[PhysicalButton::ALL[i].index()] = button(PhysicalButton::ALL[i]);
        i += 1;
    }
    table
};
const LIGHT: (u32, u32) = gpio(light::PIN);
const _: () = assert!(matches!(light::PIN.port, wrist_board::Port::F));

const fn light_bsrr(on: bool) -> u32 {
    if on == light::ACTIVE_LOW { 1 << (LIGHT.1 + 16) } else { 1 << LIGHT.1 }
}

unsafe fn init_buttons() {
    enable_clock(RCC_AHB2ENR1, RCC_AHB2ENR1_GPIOAEN | RCC_AHB2ENR1_GPIODEN);
    for (base, pin, pull) in BUTTONS {
        modify32(base + GPIO_MODER, 0b11 << (pin * 2), 0);
        modify32(base + GPIO_PUPDR, 0b11 << (pin * 2), pull << (pin * 2));
    }
}

/// Bit `i` set when button `i` of [`BUTTONS`] is down.
fn buttons_down() -> u32 {
    let mut mask = 0;
    for (i, (base, pin, _)) in BUTTONS.iter().enumerate() {
        if unsafe { read32(base + GPIO_IDR) } & (1 << pin) == 0 {
            mask |= 1 << i;
        }
    }
    mask
}

/// `pulses` flashes then a pause: progress readable by eye before the UART is up.
pub(crate) fn beacon(pulses: u32) {
    light_pin(false);
    short_delay();
    short_delay();
    for _ in 0..pulses {
        light_pin(true);
        short_delay();
        light_pin(false);
        short_delay();
        short_delay();
    }
    for _ in 0..4 {
        short_delay();
    }
}

pub(crate) fn flicker() {
    for _ in 0..10 {
        light_pin(true);
        for _ in 0..40_000u32 {
            core::hint::spin_loop();
        }
        light_pin(false);
        for _ in 0..40_000u32 {
            core::hint::spin_loop();
        }
    }
}

fn report_fault_registers(uart: Uart, name: &str) {
    uart.write_line("");
    uart.write_str("### FAULT: ");
    uart.write_line(name);
    uart.write_reg("SCB_CFSR  = ", unsafe { read32(SCB_CFSR) });
    uart.write_reg("SCB_HFSR  = ", unsafe { read32(SCB_HFSR) });
    uart.write_reg("SCB_MMFAR = ", unsafe { read32(SCB_MMFAR) });
    uart.write_reg("SCB_BFAR  = ", unsafe { read32(SCB_BFAR) });
    uart.write_reg("SCB_SHCSR = ", unsafe { read32(SCB_SHCSR) });
}

/// Repeated so a capture attached mid-fault catches one, and finite so the
/// fault path still resets.
const FAULT_REPORTS: u32 = 10;

fn fault_then_reset(name: &str, frame: Option<&ExceptionFrame>) -> ! {
    // The retained record first, in case reporting fails.
    let pc = frame.map_or(0, ExceptionFrame::pc);
    crash::fault(unsafe { read32(SCB_CFSR) }, pc);
    let uart = Uart::direct();
    for _ in 0..FAULT_REPORTS {
        flicker();
        Uart::retry();
        report_fault_registers(uart, name);
        if let Some(frame) = frame {
            uart.write_reg("stacked PC   = ", frame.pc());
            uart.write_reg("stacked LR   = ", frame.lr());
            uart.write_reg("stacked xPSR = ", frame.xpsr());
            uart.write_reg("stacked R0   = ", frame.r0());
            uart.write_reg("stacked R1   = ", frame.r1());
            uart.write_reg("stacked R2   = ", frame.r2());
            uart.write_reg("stacked R3   = ", frame.r3());
            uart.write_reg("stacked R12  = ", frame.r12());
        } else {
            uart.write_line("(no stacked frame recovered for this handler)");
        }
        uart.flush();
        crude_delay();
    }
    uart.write_line("### resetting after fault");
    uart.flush();
    watchdog::terminal_reset()
}

#[exception]
unsafe fn HardFault(frame: &ExceptionFrame) -> ! {
    fault_then_reset("HardFault", Some(frame))
}

#[exception]
unsafe fn MemoryManagement() -> ! {
    fault_then_reset("MemoryManagement (MemManage)", None)
}

#[exception]
unsafe fn BusFault() -> ! {
    fault_then_reset("BusFault", None)
}

#[exception]
unsafe fn UsageFault() -> ! {
    fault_then_reset("UsageFault", None)
}

/// A stray tick is harmless, so not a fault.
#[exception]
fn SysTick() {}

#[exception]
unsafe fn NonMaskableInt() {
    if !embassy_stm32::flash::nmi_handled() && !flash::nmi_caught() {
        fault_then_reset("NonMaskableInt (NMI)", None)
    }
}

#[exception]
unsafe fn DefaultHandler(irqn: i16) -> ! {
    let uart = Uart::direct();
    for _ in 0..FAULT_REPORTS {
        Uart::retry();
        uart.write_line("");
        uart.write_str("### unexpected vector, IRQn = ");
        if irqn < 0 {
            uart.write_str("-");
        }
        uart.write_u32(u32::from(irqn.unsigned_abs()));
        uart.write_line("");
        report_fault_registers(uart, "DefaultHandler");
        uart.flush();
        crude_delay();
    }
    watchdog::terminal_reset()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    if let Some(loc) = info.location() { crash::panic(loc.file(), loc.line()); }
    let uart = Uart::direct();
    for _ in 0..FAULT_REPORTS {
        Uart::retry();
        uart.write_line("");
        uart.write_line("### PANIC");
        if let Some(location) = info.location() {
            uart.write_str("at ");
            uart.write_str(location.file());
            uart.write_str(":");
            uart.write_u32(location.line());
            uart.write_line("");
        }
        uart.flush();
        crude_delay();
    }
    watchdog::terminal_reset()
}

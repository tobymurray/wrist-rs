//! The eMMC on SDMMC1, off but for a few seconds after each use. What it can be sent is
//! [`wrist_disk::command`]'s.

use core::future::poll_fn;
use core::sync::atomic::{fence, Ordering};
use core::task::Poll;

use embassy_futures::select::{select, Either};
use embassy_stm32::gpio::{AfType, Flex, Level, Output, OutputType, Pull, Speed};
use embassy_stm32::interrupt::typelevel::{Binding, Handler, Interrupt as _, SDMMC1 as Irq};
use embassy_stm32::pac::rcc::vals::{Msirange, Msirgsel};
use embassy_stm32::pac::sdmmc::vals::{Dtmode, Pwrctrl, Waitresp as Resp};
use embassy_stm32::rcc::{self, PowerMode, WakeGuard};
use embassy_stm32::{bind_interrupts, pac, peripherals, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{MappedMutexGuard, Mutex, MutexGuard};
use embassy_sync::signal::Signal;
use embassy_sync::waitqueue::AtomicWaker;
use embassy_time::{Duration, Instant, Timer};
use wrist_archive::{look, Found};
use wrist_disk::area::{describe, Run, ARCHIVE, RUNS, USR};
use wrist_disk::command::{Answer, Command, Move};
use wrist_disk::ident::{Cid, ExtCsd};
use wrist_disk::Sector;
use wrist_logic::maybe::Maybe;

use crate::archive::{self, Area};
use crate::uart::Uart;

/// MSIK, the kernel clock through ICLK (`main::rcc_config`): under the 26 MHz of a card whose
/// timing was never switched.
const KERNEL_HZ: u32 = 24_000_000;
/// [`KERNEL_HZ`] over twice this is under the 400 kHz of identification.
const CLKDIV_IDENT: u16 = 31;
const DATA_TIMEOUT_CLOCKS: u32 = KERNEL_HZ;
const AF_SDMMC1: u8 = 12;
/// R1's error bits (JESD84-B51 6.13).
const R1_ERRORS: u32 = 0xFDF9_0080;
const ICR_ALL: u32 = 0x1FE0_0FFF;
const IDLE_OFF: Duration = Duration::from_secs(3);
/// How long its supplies take to fall once off.
const FALL: Duration = Duration::from_millis(50);
/// The most sectors one command moves.
const AT_ONCE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoAnswer(u8),
    AnswerCrc(u8),
    Stuck(u8),
    /// The card's status after a command.
    Status(u8, u32),
    Busy,
    NotReady,
    ByteAddressed,
    /// The card is shorter than the layout.
    Small(u32),
    DataTimeout,
    DataCrc,
    Overrun,
    DataStuck,
    NoClock,
    Range,
    /// This build does not write.
    #[cfg(not(feature = "emmc-write"))]
    ReadOnly,
}

static WAKER: AtomicWaker = AtomicWaker::new();

/// Masks the interrupt and leaves the flags for the waiting transfer.
pub struct IrqHandler;

impl Handler<Irq> for IrqHandler {
    unsafe fn on_interrupt() {
        pac::SDMMC1.maskr().write(|_| {});
        WAKER.wake();
    }
}

bind_interrupts!(struct Irqs {
    SDMMC1 => IrqHandler;
});

fn bind(_: impl Binding<Irq, IrqHandler>) {}

fn regs() -> pac::sdmmc::Sdmmc {
    pac::SDMMC1
}

fn clear_flags() {
    regs().icr().write_value(pac::sdmmc::regs::Icr(ICR_ALL));
}

/// Sends a command and waits for its answer: nothing else here writes the command registers.
fn send(command: Command) -> Result<[u32; 4], Error> {
    let r = regs();
    let index = command.index();
    let start = Instant::now();
    let stuck = || start.elapsed() > Duration::from_millis(5);
    while r.star().read().cpsmact() {
        if stuck() {
            return Err(Error::Stuck(index));
        }
    }
    clear_flags();
    r.argr().write(|w| w.set_cmdarg(command.argument()));
    r.cmdr().write(|w| {
        w.set_cmdindex(index);
        w.set_waitresp(match command.answer() {
            Answer::Nothing => Resp::NoResponse,
            Answer::Status => Resp::ShortResponse,
            Answer::Register => Resp::LongResponse,
            Answer::Conditions => Resp::ShortResponseNoCrc,
        });
        w.set_cmdtrans(command.moves());
        w.set_cmdstop(command.stops());
        w.set_cpsmen(true);
    });
    loop {
        let s = r.star().read();
        if s.ctimeout() {
            return Err(Error::NoAnswer(index));
        }
        let done = match command.answer() {
            Answer::Nothing => s.cmdsent(),
            // R3's CRC field is all ones.
            Answer::Conditions => s.cmdrend() || s.ccrcfail(),
            Answer::Status | Answer::Register if s.ccrcfail() => return Err(Error::AnswerCrc(index)),
            Answer::Status | Answer::Register => s.cmdrend(),
        };
        if done {
            break;
        }
        if stuck() {
            return Err(Error::Stuck(index));
        }
    }
    Ok([0, 1, 2, 3].map(|n| r.respr(n).read().cardstatus()))
}

/// Sends a command answered with the card's status, which must be without errors.
fn ask(command: Command) -> Result<u32, Error> {
    let [status, ..] = send(command)?;
    if status & R1_ERRORS == 0 {
        Ok(status)
    } else {
        Err(Error::Status(command.index(), status))
    }
}

/// Waits for the card to be in its transfer state and ready for data.
async fn wait_ready(max_ms: u32) -> Result<(), Error> {
    for _ in 0..max_ms {
        let status = ask(Command::STATUS)?;
        if status & (1 << 8) != 0 && (status >> 9) & 0xF == 4 {
            return Ok(());
        }
        Timer::after_millis(1).await;
    }
    Err(Error::Busy)
}

/// A data transfer under way. The DMA is off and the card told to stop once this is dropped,
/// whether the transfer ended or whoever waited for it went away.
struct Transfer;

impl Transfer {
    /// # Safety
    ///
    /// The RAM of `what` is the DMA's until this is dropped.
    unsafe fn new(what: &mut Move<'_>) -> Self {
        let r = regs();
        clear_flags();
        r.dtimer().write(|w| w.set_datatime(DATA_TIMEOUT_CLOCKS));
        r.dlenr().write(|w| w.set_datalength(what.bytes()));
        let at = what.ram() as u32;
        r.idmabaser().write(|w| w.set_idmabase(at));
        r.idmactrlr().write(|w| w.set_idmaen(true));
        r.dctrl().write(|w| {
            w.set_dtdir(!what.writes());
            w.set_dtmode(Dtmode::Block);
            w.set_dblocksize(9);
        });
        fence(Ordering::SeqCst);
        Self
    }

    async fn done(&self) -> Result<(), Error> {
        let r = regs();
        let done = poll_fn(|cx| {
            WAKER.register(cx.waker());
            r.maskr().write(|w| {
                w.set_dataendie(true);
                w.set_dcrcfailie(true);
                w.set_dtimeoutie(true);
                w.set_rxoverrie(true);
                w.set_txunderrie(true);
            });
            let s = r.star().read();
            Poll::Ready(if s.dcrcfail() {
                Err(Error::DataCrc)
            } else if s.dtimeout() {
                Err(Error::DataTimeout)
            } else if s.rxoverr() || s.txunderr() {
                Err(Error::Overrun)
            } else if s.dataend() {
                Ok(())
            } else {
                return Poll::Pending;
            })
        });
        match select(done, Timer::after_secs(2)).await {
            Either::First(result) => result,
            Either::Second(()) => Err(Error::DataStuck),
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        let r = regs();
        if r.star().read().dpsmact() {
            let _ = send(Command::STOP);
        }
        r.idmactrlr().write(|w| w.set_idmaen(false));
        r.maskr().write(|_| {});
        r.dctrl().write(|_| {});
        clear_flags();
        fence(Ordering::SeqCst);
    }
}

async fn transfer(what: &mut Move<'_>) -> Result<(), Error> {
    if let Some(count) = what.count() {
        ask(count)?;
    }
    // SAFETY: `what` borrows its RAM across this call, and dropping `moving` ends the DMA.
    let moving = unsafe { Transfer::new(what) };
    ask(what.command())?;
    moving.done().await?;
    if what.writes() {
        wait_ready(1000).await?;
    }
    Ok(())
}

pub struct Pins {
    pub sdmmc: Peri<'static, peripherals::SDMMC1>,
    pub ck: Peri<'static, peripherals::PC12>,
    pub cmd: Peri<'static, peripherals::PD2>,
    pub d0: Peri<'static, peripherals::PC8>,
    pub d1: Peri<'static, peripherals::PC9>,
    pub d2: Peri<'static, peripherals::PC10>,
    pub d3: Peri<'static, peripherals::PC11>,
    pub en: Peri<'static, peripherals::PD10>,
}

#[derive(Clone, Copy)]
struct Known {
    cid: Cid,
    ext: ExtCsd,
}

struct Emmc {
    _block: Peri<'static, peripherals::SDMMC1>,
    /// The load switches of both its supplies.
    en: Output<'static>,
    bus: [Flex<'static>; 6],
    awake: Option<WakeGuard>,
    /// The card, but while a transfer has begun and not ended well.
    known: Option<Known>,
    off_at: Instant,
}

static EMMC: Mutex<CriticalSectionRawMutex, Maybe<Emmc>> = Mutex::new(Maybe::Empty);
static USED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Takes the card's lines, leaving it off.
pub fn init(pins: Pins) {
    bind(Irqs);
    let Pins { sdmmc, ck, cmd, d0, d1, d2, d3, en } = pins;
    if let Ok(mut emmc) = EMMC.try_lock() {
        let mut card = Emmc {
            _block: sdmmc,
            en: Output::new(en, Level::Low, Speed::Low),
            bus: [Flex::new(ck), Flex::new(cmd), Flex::new(d0), Flex::new(d1), Flex::new(d2), Flex::new(d3)],
            awake: None,
            known: None,
            off_at: Instant::now(),
        };
        card.off();
        *emmc = Maybe::Full(card);
    }
}

impl Emmc {
    /// Opens the supplies and leaves nothing driving the bus, which would feed the card through it.
    fn off(&mut self) {
        if self.awake.is_some() {
            regs().power().write(|w| w.set_pwrctrl(Pwrctrl::PowerOff));
            Irq::disable();
            rcc::disable::<peripherals::SDMMC1>();
            pac::RCC.cr().modify(|w| w.set_msikon(false));
            self.off_at = Instant::now();
        }
        for pin in &mut self.bus {
            pin.set_as_analog();
        }
        self.en.set_low();
        self.known = None;
        self.awake = None;
    }

    async fn on(&mut self) -> Result<Known, Error> {
        USED.signal(());
        let stale = self.known.is_none() || !pac::RCC.cr().read().msikrdy();
        if self.awake.is_some() && stale {
            self.off();
        }
        if let Some(known) = self.known {
            return Ok(known);
        }
        Timer::at(self.off_at + FALL).await;
        // Out of Stop, whose exit would restore the clocks without MSIK.
        self.awake = Some(WakeGuard::new(PowerMode::Sleep));
        rcc::enable_and_reset::<peripherals::SDMMC1>();
        let known = self.identify().await;
        match known {
            Ok(known) => self.known = Some(known),
            Err(_) => self.off(),
        }
        known
    }

    async fn identify(&mut self) -> Result<Known, Error> {
        pac::RCC.icscr1().modify(|w| {
            w.set_msikrange(Msirange::Range24mhz);
            w.set_msirgsel(Msirgsel::Icscr1);
        });
        pac::RCC.cr().modify(|w| w.set_msikon(true));
        self.en.set_high();
        Timer::after_millis(10).await;
        if !pac::RCC.cr().read().msikrdy() {
            return Err(Error::NoClock);
        }
        Irq::unpend();
        // SAFETY: the handler touches only this block's registers.
        unsafe { Irq::enable() };
        let af = AfType::output_pull(OutputType::PushPull, Speed::High, Pull::Up);
        for pin in &mut self.bus {
            pin.set_as_af_unchecked(AF_SDMMC1, af);
        }
        let r = regs();
        r.clkcr().write(|w| {
            w.set_clkdiv(CLKDIV_IDENT);
            w.set_hwfc_en(true);
        });
        r.power().write(|w| w.set_pwrctrl(Pwrctrl::PowerOn));
        // At least 74 clocks before the first command.
        Timer::after_millis(1).await;

        send(Command::RESET)?;
        let mut ocr = 0;
        for _ in 0..1000 {
            [ocr, ..] = send(Command::CONDITIONS)?;
            if ocr & (1 << 31) != 0 {
                break;
            }
            Timer::after_millis(1).await;
        }
        if ocr & (1 << 31) == 0 {
            return Err(Error::NotReady);
        }
        if (ocr >> 29) & 3 != 0b10 {
            return Err(Error::ByteAddressed);
        }
        let cid = Cid::new(send(Command::IDENTIFY)?);
        ask(Command::ADDRESS)?;
        ask(Command::SELECT)?;
        wait_ready(100).await?;
        r.clkcr().modify(|w| w.set_clkdiv(0));
        let mut ext = [Sector::ZERO];
        transfer(&mut Move::ext_csd(&mut ext)).await?;
        let [ext] = ext;
        let ext = ExtCsd::new(&ext.0);
        if ext.sectors < USR.end() {
            return Err(Error::Small(ext.sectors));
        }
        Ok(Known { cid, ext })
    }

    /// Does `what` with the card on, which is known again only once that ends well.
    async fn go(&mut self, what: &mut Move<'_>) -> Result<(), Error> {
        let known = self.on().await?;
        self.known = None;
        transfer(what).await?;
        self.known = Some(known);
        Ok(())
    }
}

async fn card() -> Result<MappedMutexGuard<'static, CriticalSectionRawMutex, Emmc>, Error> {
    let emmc = EMMC.lock().await;
    if emmc.as_ref().is_none() {
        return Err(Error::NotReady);
    }
    Ok(MutexGuard::map(emmc, |emmc| match emmc {
        Maybe::Full(emmc) => emmc,
        Maybe::Empty => unreachable!("checked above"),
    }))
}

/// Reads `run`'s sectors from its own sector `at`.
pub async fn read(run: Run, at: u32, out: &mut [Sector]) -> Result<(), Error> {
    let mut card = card().await?;
    for (part, at) in out.chunks_mut(AT_ONCE).zip((at..).step_by(AT_ONCE)) {
        let mut read = Move::read(run, at, part).ok_or(Error::Range)?;
        if card.go(&mut read).await.is_err() {
            // Once more from power-up, in case the clocks were changed under it.
            card.go(&mut read).await?;
        }
    }
    Ok(())
}

/// Writes the archive's sectors from its own sector `at`, done once the card has them for good:
/// nothing can turn its cache on.
#[cfg(feature = "emmc-write")]
pub async fn write(at: u32, data: &[Sector]) -> Result<(), Error> {
    let mut card = card().await?;
    for (part, at) in data.chunks(AT_ONCE).zip((at..).step_by(AT_ONCE)) {
        let mut write = Move::write(at, part).ok_or(Error::Range)?;
        if card.go(&mut write).await.is_err() {
            // As in `read`.
            card.go(&mut write).await?;
        }
    }
    Ok(())
}

async fn known() -> Result<Known, Error> {
    card().await?.on().await
}

/// Turns the card off once nothing has used it for [`IDLE_OFF`].
#[embassy_executor::task]
pub async fn idle() -> ! {
    loop {
        USED.wait().await;
        loop {
            Timer::after(IDLE_OFF).await;
            let mut emmc = EMMC.lock().await;
            if USED.try_take().is_none() {
                if let Some(emmc) = emmc.as_mut() {
                    emmc.off();
                }
                break;
            }
        }
    }
}

/// `disk`: the card, the head of each run, and how fast it reads.
pub async fn command(args: &[u8], uart: Uart) {
    if !args.trim_ascii().is_empty() {
        return uart.write_line("[disk] usage: disk");
    }
    if let Err(e) = report(uart).await {
        write_error(uart, "[disk] ", e);
    }
}

pub fn write_error(uart: Uart, label: &str, e: Error) {
    use core::fmt::Write as _;
    let mut out = uart.lines();
    out.write_str(label);
    let _ = write!(out, "the eMMC failed: {e:?}");
    out.write_line("");
}

async fn report(uart: Uart) -> Result<(), Error> {
    use core::fmt::Write as _;
    let start = Instant::now();
    let Known { cid, ext } = known().await?;
    let mut out = uart.lines();
    let _ = write!(
        out,
        "[disk] {} by {:02X}, {} sectors, EXT_CSD {}, life codes {}/{}, spares {}, cache {}, a cut write {} what was written before, ready in {} ms",
        cid.name(),
        cid.manufacturer,
        ext.sectors,
        ext.rev,
        ext.life.0,
        ext.life.1,
        ext.spares(),
        if ext.cache_on { "on" } else { "off" },
        if ext.keeps_written { "keeps" } else { "may spoil" },
        start.elapsed().as_millis()
    );
    out.write_line("");
    let mut buf = [Sector::ZERO; 8];
    for run in RUNS {
        read(run, 0, &mut buf[..1]).await?;
        let holds = if run == ARCHIVE {
            match look(&mut Area, run.first, run.sectors).await? {
                Found::Other => describe(&buf[0]),
                found => archive::words(&found),
            }
        } else {
            describe(&buf[0])
        };
        let mut out = uart.lines();
        let _ = write!(out, "[disk]   {} from {} for {}: {}", run.name, run.first, run.sectors, holds);
        out.write_line("");
    }
    let start = Instant::now();
    for at in (0..2048).step_by(buf.len()) {
        read(USR, at, &mut buf).await?;
    }
    let mut out = uart.lines();
    let _ = write!(out, "[disk]   1 MiB read in {} ms, 4 KiB at a time", start.elapsed().as_millis());
    out.write_line("");
    Ok(())
}

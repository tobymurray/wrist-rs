//! Transmit-only USART3 on PC4 (`HARDWARE.md`, "Debug and boot"): queued and
//! drained by its interrupt, or written directly from fault handlers.

use core::cell::RefCell;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;

use wrist_logic::console::Held;
use wrist_logic::maybe::Maybe;

use crate::mmio::{
    enable_clock, gpio, modify32, read32, write32, GPIOC_BASE, GPIO_AFRL, GPIO_MODER, GPIO_OSPEEDR,
    GPIO_OTYPER, GPIO_PUPDR, NVIC_ICER0, NVIC_ICPR0, NVIC_ISER0, RCC_AHB2ENR1,
    RCC_AHB2ENR1_GPIOCEN, RCC_APB1ENR1, RCC_APB1ENR1_USART3EN, RCC_CCIPR1, RCC_CCIPR1_USART3SEL,
    USART3_BASE, USART3_IRQN, USART_BRR, USART_CR1, USART_CR1_TCIE, USART_CR1_TE, USART_CR1_TXFNFIE,
    USART_CR1_UE, USART_CR2, USART_CR3, USART_ISR, USART_ISR_TC, USART_ISR_TXFNF, USART_PRESC,
    USART_TDR,
};

pub const PCLK1_HZ: u32 = 4_000_000;

pub const BAUD: u32 = 9600;

const BRR_MIN: u32 = 16;
const BRR_MAX: u32 = 0xFFFF;

fn brr_for(clock_hz: u32, baud: u32) -> u32 {
    ((clock_hz + baud / 2) / baud).clamp(BRR_MIN, BRR_MAX)
}

static BRR_USED: AtomicU32 = AtomicU32::new(0);
static BAUD_USED: AtomicU32 = AtomicU32::new(0);

const PC4: u32 = gpio(wrist_board::pins::DEBUG_TX).1;
const _: () = assert!(gpio(wrist_board::pins::DEBUG_TX).0 == GPIOC_BASE);
const PC4_AF_USART3_TX: u32 = 7;

/// Bounded, so a dead or unconfigured USART3 cannot hang a fault handler.
const POLL_BUDGET: u32 = 20_000;

static DROPPED: AtomicU32 = AtomicU32::new(0);
/// Latched on the first synchronous timeout, so a dead USART3 costs one
/// timeout rather than one per byte.
static GAVE_UP: AtomicBool = AtomicBool::new(false);
static CONFIGURED: AtomicBool = AtomicBool::new(false);

const RING: usize = 16 * 1024;

struct Ring {
    buf: [u8; RING],
    head: usize,
    tail: usize,
}

impl Ring {
    const fn new() -> Self {
        Self {
            buf: [0; RING],
            head: 0,
            tail: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    /// As many of `bytes` as fit, in order; how many.
    fn push_all(&mut self, bytes: &[u8]) -> usize {
        let free = (self.tail + RING - self.head - 1) % RING;
        let n = bytes.len().min(free);
        let first = n.min(RING - self.head);
        self.buf[self.head..self.head + first].copy_from_slice(&bytes[..first]);
        self.buf[..n - first].copy_from_slice(&bytes[first..n]);
        self.head = (self.head + n) % RING;
        n
    }

    fn pop(&mut self) -> Option<u8> {
        if self.is_empty() {
            return None;
        }
        let b = self.buf[self.tail];
        self.tail = (self.tail + 1) % RING;
        Some(b)
    }
}

static TRACK_SLEEP: AtomicBool = AtomicBool::new(false);
static TX_GUARD: Mutex<CriticalSectionRawMutex, RefCell<Maybe<embassy_stm32::rcc::WakeGuard>>> = Mutex::new(RefCell::new(Maybe::Empty));
pub fn track_sleep() { TRACK_SLEEP.store(true, Ordering::Relaxed); Uart::arm(); }

static TX: Mutex<CriticalSectionRawMutex, RefCell<Ring>> = Mutex::new(RefCell::new(Ring::new()));

/// Queued output held from [`Uart::hold`] until [`Uart::release_line`] lets it out.
static HOLDING: AtomicBool = AtomicBool::new(false);
static REPLAYING: AtomicBool = AtomicBool::new(false);
/// Set for good by [`Uart::direct`]: output goes to the UART alone. No task runs again to send
/// what the mirrors hold, and the code interrupted may hold one of their locks.
static REPORTING: AtomicBool = AtomicBool::new(false);
static HELD: Mutex<CriticalSectionRawMutex, RefCell<Held<4096>>> = Mutex::new(RefCell::new(Held::new()));

#[no_mangle]
pub unsafe extern "C" fn USART3() {
    let cr1 = read32(USART3_BASE + USART_CR1);
    if cr1 & USART_CR1_TCIE != 0 && read32(USART3_BASE + USART_ISR) & USART_ISR_TC != 0 {
        modify32(USART3_BASE + USART_CR1, USART_CR1_TCIE, 0);
        TX_GUARD.lock(|g| *g.borrow_mut() = Maybe::Empty);
    }
    if cr1 & USART_CR1_TXFNFIE == 0 { return; }
    loop {
        if read32(USART3_BASE + USART_ISR) & USART_ISR_TXFNF == 0 {
            return;
        }
        let Some(b) = TX.lock(|ring| ring.borrow_mut().pop()) else {
            modify32(USART3_BASE + USART_CR1, USART_CR1_TXFNFIE, if TRACK_SLEEP.load(Ordering::Relaxed) { USART_CR1_TCIE } else { 0 });
            return;
        };
        write32(USART3_BASE + USART_TDR, u32::from(b));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Queued,
    Direct,
}

/// Needs no initialised RAM, so a fault handler can make one.
#[derive(Clone, Copy)]
pub struct Uart(Mode);

#[allow(clippy::unused_self)]
impl Uart {
    /// # Safety
    /// Takes exclusive use of PC4 and USART3. Call once, early.
    pub unsafe fn init() -> Self {
        Self::configure(PCLK1_HZ, BAUD)
    }

    /// # Safety
    /// As [`Uart::init`].
    pub unsafe fn init_at(clock_hz: u32) -> Self {
        Self::configure(clock_hz, BAUD)
    }

    /// # Safety
    /// As [`Uart::init`]; flush first, or a byte in flight is lost.
    pub unsafe fn configure(clock_hz: u32, baud: u32) -> Self {
        write32(NVIC_ICER0 + 4 * (USART3_IRQN / 32), 1 << (USART3_IRQN % 32));

        enable_clock(RCC_AHB2ENR1, RCC_AHB2ENR1_GPIOCEN);
        enable_clock(RCC_APB1ENR1, RCC_APB1ENR1_USART3EN);

        // MODER last, so the pin leaves its reset state fully configured.
        modify32(
            GPIOC_BASE + GPIO_AFRL,
            0xF << (PC4 * 4),
            PC4_AF_USART3_TX << (PC4 * 4),
        );
        modify32(GPIOC_BASE + GPIO_OTYPER, 1 << PC4, 0);
        modify32(GPIOC_BASE + GPIO_PUPDR, 0b11 << (PC4 * 2), 0);
        modify32(
            GPIOC_BASE + GPIO_OSPEEDR,
            0b11 << (PC4 * 2),
            0b01 << (PC4 * 2),
        );
        modify32(
            GPIOC_BASE + GPIO_MODER,
            0b11 << (PC4 * 2),
            0b10 << (PC4 * 2),
        );

        modify32(RCC_CCIPR1, RCC_CCIPR1_USART3SEL, 0);

        write32(USART3_BASE + USART_CR1, 0);
        write32(USART3_BASE + USART_CR2, 0);
        write32(USART3_BASE + USART_CR3, 0);
        write32(USART3_BASE + USART_PRESC, 0);
        let brr = brr_for(clock_hz, baud);
        write32(USART3_BASE + USART_BRR, brr);
        write32(USART3_BASE + USART_CR1, USART_CR1_TE | USART_CR1_UE);

        BRR_USED.store(brr, Ordering::Relaxed);
        BAUD_USED.store(baud, Ordering::Relaxed);
        GAVE_UP.store(false, Ordering::Relaxed);
        CONFIGURED.store(true, Ordering::Relaxed);

        write32(NVIC_ICPR0 + 4 * (USART3_IRQN / 32), 1 << (USART3_IRQN % 32));
        write32(NVIC_ISER0 + 4 * (USART3_IRQN / 32), 1 << (USART3_IRQN % 32));
        Self::arm();
        Self(Mode::Queued)
    }

    fn arm() {
        if !CONFIGURED.load(Ordering::Relaxed) {
            return;
        }
        let pending = TX.lock(|ring| !ring.borrow().is_empty());
        if pending {
            if TRACK_SLEEP.load(Ordering::Relaxed) {
                TX_GUARD.lock(|g| {
                    let mut g = g.borrow_mut();
                    if g.as_ref().is_none() { *g = Maybe::Full(embassy_stm32::rcc::WakeGuard::new(embassy_stm32::rcc::PowerMode::Sleep)); }
                });
            }
            unsafe { modify32(USART3_BASE + USART_CR1, USART_CR1_TCIE, USART_CR1_TXFNFIE) };
        }
    }

    pub fn brr() -> u32 {
        BRR_USED.load(Ordering::Relaxed)
    }

    pub fn baud() -> u32 {
        BAUD_USED.load(Ordering::Relaxed)
    }

    /// Clear the give-up latch after a transient stall.
    pub fn retry() {
        GAVE_UP.store(false, Ordering::Relaxed);
    }

    pub fn best_effort() -> Self {
        Self(Mode::Queued)
    }

    /// A synchronous handle for fault handlers; it sends the queued backlog
    /// first.
    pub fn direct() -> Self {
        REPORTING.store(true, Ordering::Relaxed);
        Self::retry();
        Self::drain_sync(2048);
        Self::hold(false);
        while Self::best_effort().release_line() {}
        Self::drain_sync(RING);
        Self(Mode::Direct)
    }

    pub fn dropped() -> u32 {
        DROPPED.load(Ordering::Relaxed)
    }

    /// `false` on timeout.
    fn poll(flag: u32) -> bool {
        for _ in 0..POLL_BUDGET {
            if unsafe { read32(USART3_BASE + USART_ISR) } & flag != 0 {
                return true;
            }
        }
        false
    }

    fn put_sync(byte: u8) {
        if GAVE_UP.load(Ordering::Relaxed) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if Self::poll(USART_ISR_TXFNF) {
            unsafe { write32(USART3_BASE + USART_TDR, u32::from(byte)) };
        } else {
            GAVE_UP.store(true, Ordering::Relaxed);
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn drain_sync(budget: usize) {
        unsafe { modify32(USART3_BASE + USART_CR1, USART_CR1_TXFNFIE, 0) };
        for _ in 0..budget {
            let Some(b) = TX.try_lock(|ring| ring.get_mut().pop()).flatten() else {
                return;
            };
            Self::put_sync(b);
        }
        let left = TX.lock(|ring| {
            let mut ring = ring.borrow_mut();
            let mut n = 0u32;
            while ring.pop().is_some() {
                n += 1;
            }
            n
        });
        DROPPED.fetch_add(left, Ordering::Relaxed);
    }

    fn write_raw(self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.0 == Mode::Queued && HOLDING.load(Ordering::Relaxed) && !REPLAYING.load(Ordering::Relaxed) {
            if HELD.lock(|h| h.try_borrow_mut().is_ok_and(|mut h| h.hold(bytes))) {
                return;
            }
            // Full: what is held goes first, and the rest unheld.
            Self::hold(false);
            while self.release_line() {}
        }
        self.emit(bytes);
    }

    fn emit(self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if REPORTING.load(Ordering::Relaxed) {
            Self::drain_sync(2048);
            for &b in bytes {
                Self::put_sync(b);
            }
            return;
        }
        let replaying = REPLAYING.load(Ordering::Relaxed);
        if !replaying {
            crate::journal::record(bytes);
        }
        // On battery no cable hears it (`power.rs`), and draining it would
        // keep the core out of Stop2.
        if crate::power::on_battery() {
            #[cfg(feature = "ble")]
            crate::ble::tee(bytes);
            return;
        }
        crate::console::tee(bytes);
        if replaying {
            return;
        }
        let lost = TX.lock(|ring| bytes.len() - ring.borrow_mut().push_all(bytes));
        Self::arm();
        if lost > 0 {
            DROPPED.fetch_add(u32::try_from(lost).unwrap_or(u32::MAX), Ordering::Relaxed);
        }
    }

    pub fn write_byte(self, byte: u8) {
        self.write_raw(&[byte]);
    }

    /// Each `\n` goes out as `\r\n`.
    pub fn write_bytes(self, bytes: &[u8]) {
        for (i, run) in bytes.split(|&b| b == b'\n').enumerate() {
            if i > 0 {
                self.write_raw(b"\r\n");
            }
            self.write_raw(run);
        }
    }

    pub fn write_str(self, s: &str) {
        self.write_bytes(s.as_bytes());
    }

    pub fn write_line(self, s: &str) {
        self.write_str(s);
        self.write_raw(b"\r\n");
    }

    pub fn write_hex32(self, value: u32) {
        const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
        let mut buf = *b"0x00000000";
        for (i, slot) in buf[2..].iter_mut().enumerate() {
            *slot = DIGITS[((value >> (28 - 4 * i)) & 0xF) as usize];
        }
        self.write_raw(&buf);
    }

    pub fn write_hex8(self, value: u8) {
        const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
        self.write_raw(&[DIGITS[usize::from(value >> 4)], DIGITS[usize::from(value & 0xF)]]);
    }

    pub fn write_u32(self, value: u32) {
        let mut buf = [0u8; 10];
        self.write_raw(decimal(&mut buf, value));
    }

    pub fn write_reg(self, label: &str, value: u32) {
        self.write_str(label);
        self.write_hex32(value);
        self.write_str("\n");
    }

    pub fn say(self, line: impl core::fmt::Display) {
        let mut l = self.lines();
        let _ = write!(l, "{line}");
        l.write_line("");
    }

    /// Gathers output a line at a time.
    pub fn lines(self) -> Lines {
        Lines { uart: self, buf: [0; LINE], n: 0 }
    }

    /// Runs `write` as a replay of the log (`journal.rs`): not kept in it again, not held, and
    /// not on the UART, whose reader had it the first time.
    pub fn replay(self, write: impl FnOnce()) {
        REPLAYING.store(true, Ordering::Relaxed);
        write();
        REPLAYING.store(false, Ordering::Relaxed);
    }

    /// Holds queued output from here on, or stops, for [`Uart::release_line`] to let out.
    pub fn hold(on: bool) {
        HOLDING.store(on, Ordering::Relaxed);
    }

    /// Lets out each whole line held, a poll apiece, then holds again, keeping a line half
    /// written held so no other task's output lands inside it.
    pub async fn pace(self) {
        Self::hold(false);
        self.let_out(true).await;
        Self::hold(true);
    }

    /// Lets out what is held a line per poll, each once the mirror has room for it; `whole`:
    /// not a line still being written.
    pub async fn let_out(self, whole: bool) {
        loop {
            embassy_futures::yield_now().await;
            let len = HELD.lock(|h| h.try_borrow().map_or(0, |h| if whole && !h.whole_line() { 0 } else { h.next_len() }));
            if len == 0 {
                return;
            }
            #[cfg(feature = "ble")]
            crate::ble::room(len).await;
            self.release_line();
        }
    }

    /// Writes the next line held; whether more is held.
    pub fn release_line(self) -> bool {
        let mut piece = [0u8; 128];
        loop {
            let (n, more) = HELD.try_lock(|h| h.get_mut().take(&mut piece)).unwrap_or((0, false));
            self.emit(&piece[..n]);
            if !more || piece[..n].last() == Some(&b'\n') {
                return more;
            }
        }
    }

    /// Blocks until the backlog is on the wire: for rate changes, resets and
    /// fault handlers, never a task's steady state.
    pub fn flush(self) {
        Self::hold(false);
        while Self::best_effort().release_line() {}
        Self::drain_sync(RING);
        if !GAVE_UP.load(Ordering::Relaxed) && !Self::poll(USART_ISR_TC) {
            GAVE_UP.store(true, Ordering::Relaxed);
        }
    }
}

fn decimal(buf: &mut [u8; 10], value: u32) -> &[u8] {
    let mut len = 0usize;
    let mut rest = value;
    for slot in buf.iter_mut() {
        *slot = b'0' + u8::try_from(rest % 10).unwrap_or(0);
        len += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    buf[..len].reverse();
    &buf[..len]
}

const LINE: usize = 160;

/// Output queued a line at a time; whatever is left goes out when it is dropped.
pub struct Lines {
    uart: Uart,
    buf: [u8; LINE],
    n: usize,
}

impl Lines {
    fn push(&mut self, bytes: &[u8]) {
        if self.n + bytes.len() > LINE {
            self.flush();
        }
        if bytes.len() > LINE {
            self.uart.write_raw(bytes);
            return;
        }
        self.buf[self.n..self.n + bytes.len()].copy_from_slice(bytes);
        self.n += bytes.len();
    }

    fn flush(&mut self) {
        if self.n > 0 {
            self.uart.write_raw(&self.buf[..self.n]);
            self.n = 0;
        }
    }

    pub fn write_str(&mut self, s: &str) {
        self.push(s.as_bytes());
    }

    pub fn write_u32(&mut self, value: u32) {
        let mut buf = [0u8; 10];
        self.push(decimal(&mut buf, value));
    }

    pub fn write_hex8(&mut self, value: u8) {
        const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
        self.push(&[DIGITS[usize::from(value >> 4)], DIGITS[usize::from(value & 0xF)]]);
    }

    pub fn write_line(&mut self, s: &str) {
        self.push(s.as_bytes());
        self.push(b"\r\n");
        self.flush();
    }

    /// [`Uart::pace`], with what is gathered held first.
    pub async fn pace(&mut self) {
        self.flush();
        self.uart.pace().await;
    }
}

impl core::fmt::Write for Lines {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.push(s.as_bytes());
        Ok(())
    }
}

impl Drop for Lines {
    fn drop(&mut self) {
        self.flush();
    }
}

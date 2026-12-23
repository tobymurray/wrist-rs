//! The SPI exchange over `embedded-hal-async`, as a bt-hci [`Transport`]: bt-hci's
//! `ExternalController` over a [`SpiTransport`] sends commands and matches their replies.
//!
//! The sequence and its time limits follow ST's X-CUBE-BLE2 `hci_tl_interface.c`. The bus runs in
//! SPI mode 1. Reset the chip through its reset pin before the first use; it then sends
//! `ACI_BLUE_INITIALIZED`.
//!
//! `ExternalController` hands every event but a command's reply to its reader, ST's with bt-hci's
//! `EventKind::Vendor`; [`Event::from_params`](crate::Event::from_params) decodes any of them. It
//! completes commands only while something polls its `read`.
//!
//! After a command whose write fails, or whose `exec` is dropped, before its packet starts, the
//! next read returns a Command Status for opcode 0, which `ExternalController` takes as leave to
//! go on, unless another command is still unanswered. Once a packet starts, the chip may have it,
//! and its reply is waited for. One that never comes, or is lost to an error or a dropped
//! read, holds up every later command: drop the `exec` waiting for it (with one slot, those behind
//! it too), then send bt-hci's `Reset`.
//!
//! With bt-hci 0.11.0, two tasks sending the same command at once can hang, and hold up every later
//! command ([bt-hci #66](https://github.com/embassy-rs/bt-hci/issues/66)): send commands from one
//! task, or behind a lock.
//!
//! The chip runs its own host, and takes the commands of ST's ACI. This transport carries ACL
//! data both ways, but does not make the chip a plain controller for a host on the MCU.

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::fmt;
use core::future::{poll_fn, Future};
use core::task::Poll;

use bt_hci::transport::{PacketKind, PacketToController, PacketToHost, Transport, WithIndicator};
use bt_hci::ReadHciError;
use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::waitqueue::WakerRegistration;
use embedded_hal::digital::OutputPin;
use embedded_hal_async::delay::DelayNs;
use embedded_hal_async::digital::Wait;
use embedded_hal_async::spi::SpiBus;

use crate::event_code::{COMMAND_COMPLETE, COMMAND_STATUS};
use crate::{
    command_status, header_answered, header_sizes, packet, packet_len, BleStatus, HEADER_READ,
    HEADER_WRITE, MAX_COMMAND,
};

/// The most one read takes from the chip, which announces everything it has queued.
const READ_MAX: usize = 1024;
/// How long the chip may take to raise IRQ for a write (ST's `TIMEOUT_DURATION`).
const READY_WITHIN_MS: u32 = 100;
/// How long to wait for IRQ to fall after a transfer, before going on without it.
const IRQ_LOW_WITHIN_MS: u32 = 1_000;
/// Between tries when the chip has no room or answers nothing.
const RETRY_MS: u32 = 10;
/// Tries at a write the chip has no room for.
const WRITE_TRIES: u32 = READY_WITHIN_MS / RETRY_MS;
/// Headers in a row that are no answer before a read fails.
const NO_ANSWER_TRIES: u32 = 3;

/// Why a [`SpiTransport`] failed; `E` is the SPI bus's error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[non_exhaustive]
pub enum Error<E> {
    Spi(E),
    /// Chip select or IRQ failed.
    Pin,
    /// IRQ did not rise for a write.
    NotReady,
    /// The chip had no room for the packet, however often asked.
    NoRoom,
    /// IRQ is high, but the headers read as a line nothing drives.
    NoAnswer,
    /// The packet is longer than [`MAX_COMMAND`], and was not sent.
    TooLong,
    /// A packet ran past the end of its read: it and what the chip sent with it are lost.
    CutShort,
    /// Bytes that start no packet, dropped with the rest of their read, or a packet that doesn't
    /// fit its layout or the caller's buffer, dropped alone.
    Packet(ReadHciError<Infallible>),
}

impl<E: fmt::Debug> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spi(e) => write!(f, "SPI bus: {e:?}"),
            Self::Pin => f.write_str("chip select or IRQ pin"),
            Self::NotReady => f.write_str("the chip did not raise IRQ for a write"),
            Self::NoRoom => f.write_str("the chip had no room for the packet"),
            Self::NoAnswer => f.write_str("the chip did not answer the header"),
            Self::TooLong => f.write_str("the packet is too long"),
            Self::CutShort => f.write_str("a packet ran past the end of its read"),
            Self::Packet(e) => write!(f, "packet: {e:?}"),
        }
    }
}

impl<E: fmt::Debug> core::error::Error for Error<E> {}

impl<E: fmt::Debug> embedded_io::Error for Error<E> {
    fn kind(&self) -> embedded_io::ErrorKind {
        use embedded_io::ErrorKind as K;
        match self {
            Self::Spi(_) | Self::Pin => K::Other,
            Self::NotReady | Self::NoRoom | Self::NoAnswer => K::TimedOut,
            Self::TooLong => K::InvalidInput,
            Self::CutShort => K::InvalidData,
            Self::Packet(e) => embedded_io::Error::kind(e),
        }
    }
}

impl<E> From<ReadHciError<Infallible>> for Error<E> {
    fn from(e: ReadHciError<Infallible>) -> Self {
        Self::Packet(e)
    }
}

/// The chip over an SPI bus of its own, its chip select, its IRQ line and a delay.
///
/// One task reads while another writes: a read waiting for the chip gives the bus up to a write, and
/// gets it back when none is under way, so a loop of writes needs a delay. Writes waiting in several
/// tasks keep the CPU awake until the bus is free.
///
/// Dropping a read or a write midway leaves chip select high; the packets of a transfer cut off
/// that way are lost, those of a finished one stay for the next read.
pub struct SpiTransport<B, C, I, D> {
    chip: Mutex<NoopRawMutex, Chip<B, C, I, D>>,
    /// Writes under way or waiting for the bus.
    writes: Cell<usize>,
    /// A command did not go out, and the next read says so.
    unsent: Cell<bool>,
    /// A command went out, and no reply has been read since.
    owed: Cell<bool>,
    /// The read, waiting for `writes` or `unsent` to change.
    reader: RefCell<WakerRegistration>,
}

struct Chip<B, C, I, D> {
    bus: B,
    cs: C,
    irq: I,
    delay: D,
    /// The last read, `buf[at..end]` not yet handed out.
    buf: [u8; READ_MAX],
    at: usize,
    end: usize,
}

impl<B, C, I, D> SpiTransport<B, C, I, D>
where
    B: SpiBus,
    C: OutputPin,
    I: Wait,
    D: DelayNs,
{
    /// Raises chip select.
    ///
    /// # Errors
    ///
    /// [`Error::Pin`] if chip select fails.
    pub fn new(bus: B, mut cs: C, irq: I, delay: D) -> Result<Self, Error<B::Error>> {
        cs.set_high().map_err(|_| Error::Pin)?;
        Ok(Self {
            chip: Mutex::new(Chip { bus, cs, irq, delay, buf: [0; READ_MAX], at: 0, end: 0 }),
            writes: Cell::new(0),
            unsent: Cell::new(false),
            owed: Cell::new(false),
            reader: RefCell::new(WakerRegistration::new()),
        })
    }

    /// The bus, chip select, IRQ line and delay back.
    pub fn release(self) -> (B, C, I, D) {
        let Chip { bus, cs, irq, delay, .. } = self.chip.into_inner();
        (bus, cs, irq, delay)
    }

    /// Until writes are under way or a command did not go out, or until no write is.
    async fn writing(&self, wanted: bool) {
        poll_fn(|cx| {
            if (self.writes.get() > 0 || wanted && self.unsent.get()) == wanted {
                return Poll::Ready(());
            }
            self.reader.borrow_mut().register(cx.waker());
            Poll::Pending
        })
        .await;
    }
}

/// Counts a write, and tells the read, for as long as it lives; then says if its command did not
/// go out.
struct Writing<'a> {
    writes: &'a Cell<usize>,
    unsent: &'a Cell<bool>,
    owed: &'a Cell<bool>,
    /// A command, its packet not started.
    waiting: Cell<bool>,
    reader: &'a RefCell<WakerRegistration>,
}

impl<'a> Writing<'a> {
    fn new<B, C, I, D>(t: &'a SpiTransport<B, C, I, D>, command: bool) -> Self {
        t.writes.set(t.writes.get() + 1);
        t.reader.borrow_mut().wake();
        Self {
            writes: &t.writes,
            unsent: &t.unsent,
            owed: &t.owed,
            waiting: Cell::new(command),
            reader: &t.reader,
        }
    }

    /// The packet starts: from here the chip may have it.
    fn starts(&self) {
        if self.waiting.replace(false) {
            self.owed.set(true);
        }
    }
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        if self.waiting.get() {
            self.unsent.set(true);
        }
        self.writes.set(self.writes.get() - 1);
        self.reader.borrow_mut().wake();
    }
}

/// Chip select low until dropped.
struct Selected<'a, C: OutputPin>(&'a mut C);

impl<'a, C: OutputPin> Selected<'a, C> {
    fn new<E>(cs: &'a mut C) -> Result<Self, Error<E>> {
        cs.set_low().map_err(|_| Error::Pin)?;
        Ok(Self(cs))
    }
}

impl<C: OutputPin> Drop for Selected<'_, C> {
    fn drop(&mut self) {
        // Nowhere to report a failure, and the next exchange reports its own.
        let _ = self.0.set_high();
    }
}

/// `f`'s pin result, or `None` after `ms`.
async fn within<E, X>(
    delay: &mut impl DelayNs,
    ms: u32,
    f: impl Future<Output = Result<(), X>>,
) -> Result<Option<()>, Error<E>> {
    match select(f, delay.delay_ms(ms)).await {
        Either::First(r) => r.map(Some).map_err(|_| Error::Pin),
        Either::Second(()) => Ok(None),
    }
}

impl<B, C, I, D> Chip<B, C, I, D>
where
    B: SpiBus,
    C: OutputPin,
    I: Wait,
    D: DelayNs,
{
    /// Clocks `data` out and the chip's bytes in, done when the bus is idle.
    async fn transfer(bus: &mut B, data: &mut [u8]) -> Result<(), Error<B::Error>> {
        bus.transfer_in_place(data).await.map_err(Error::Spi)?;
        bus.flush().await.map_err(Error::Spi)
    }

    async fn write(
        &mut self,
        data: &mut [u8],
        writing: &Writing<'_>,
    ) -> Result<(), Error<B::Error>> {
        for _ in 0..WRITE_TRIES {
            let taken = {
                let _cs = Selected::new(&mut self.cs)?;
                within(&mut self.delay, READY_WITHIN_MS, self.irq.wait_for_high())
                    .await?
                    .ok_or(Error::NotReady)?;
                let mut header = HEADER_WRITE;
                Self::transfer(&mut self.bus, &mut header).await?;
                let taken = header_answered(&header) && header_sizes(&header).0 >= data.len();
                if taken {
                    writing.starts();
                    Self::transfer(&mut self.bus, data).await?;
                }
                taken
            };
            if taken {
                within(&mut self.delay, IRQ_LOW_WITHIN_MS, self.irq.wait_for_low()).await?;
                return Ok(());
            }
            self.delay.delay_ms(RETRY_MS).await;
        }
        Err(Error::NoRoom)
    }

    /// One read into the empty buffer, of what the chip has queued.
    async fn fill(&mut self) -> Result<(), Error<B::Error>> {
        for _ in 0..NO_ANSWER_TRIES {
            let mut header = HEADER_READ;
            let read = {
                let _cs = Selected::new(&mut self.cs)?;
                Self::transfer(&mut self.bus, &mut header).await?;
                let read = if header_answered(&header) {
                    header_sizes(&header).1.min(READ_MAX)
                } else {
                    0
                };
                if read > 0 {
                    self.buf[..read].fill(0);
                    Self::transfer(&mut self.bus, &mut self.buf[..read]).await?;
                    (self.at, self.end) = (0, read);
                }
                within(&mut self.delay, IRQ_LOW_WITHIN_MS, self.irq.wait_for_low()).await?;
                read
            };
            if read > 0 {
                return Ok(());
            }
            self.delay.delay_ms(RETRY_MS).await;
            if header_answered(&header) {
                return Ok(());
            }
        }
        Err(Error::NoAnswer)
    }

    /// The next packet of the last read; `None` when it is used up.
    fn next(&mut self) -> Option<Result<&[u8], Error<B::Error>>> {
        let rest = &self.buf[self.at..self.end];
        let kind = *rest.first()?;
        if let Some(p) = packet_len(rest).and_then(|len| rest.get(..len)) {
            self.at += p.len();
            return Some(Ok(p));
        }
        self.at = self.end;
        Some(Err(match kind {
            packet::EVENT | packet::ACL => Error::CutShort,
            _ => Error::Packet(ReadHciError::InvalidValue),
        }))
    }
}

/// The packet `p`, copied into `rx`.
fn given<'a, P: PacketToHost<'a>, E>(mut p: &[u8], rx: &'a mut [u8]) -> Result<P, Error<E>> {
    let kind = PacketKind::read(&mut p)?;
    Ok(P::read_hci(kind, &mut p, rx)?)
}

impl<B, C, I, D> embedded_io::ErrorType for SpiTransport<B, C, I, D>
where
    B: SpiBus,
{
    type Error = Error<B::Error>;
}

impl<B, C, I, D> Transport for SpiTransport<B, C, I, D>
where
    B: SpiBus,
    C: OutputPin,
    I: Wait,
    D: DelayNs,
{
    async fn read<'a, P: PacketToHost<'a>>(&self, rx: &'a mut [u8]) -> Result<P, Self::Error> {
        loop {
            self.writing(false).await;
            if matches!((self.unsent.take(), self.owed.get()), (true, false)) {
                return given(&command_status(0, BleStatus::SUCCESS), rx);
            }
            let mut chip = self.chip.lock().await;
            if let Some(p) = chip.next() {
                let p = p?;
                if matches!(p, [packet::EVENT, COMMAND_COMPLETE | COMMAND_STATUS, ..]) {
                    self.owed.set(false);
                }
                return given(p, rx);
            }
            if let Either::First(r) = select(chip.irq.wait_for_high(), self.writing(true)).await {
                r.map_err(|_| Error::Pin)?;
                chip.fill().await?;
            }
        }
    }

    async fn write<P: PacketToController>(&self, tx: &P) -> Result<(), Self::Error> {
        let writing = Writing::new(self, P::KIND == PacketKind::Cmd);
        let tx = WithIndicator::new(tx);
        let mut data = [0; MAX_COMMAND];
        let size = tx.size();
        let data = data.get_mut(..size).ok_or(Error::TooLong)?;
        tx.write_hci(&mut data[..]).map_err(|_| Error::TooLong)?;
        self.chip.lock().await.write(data, &writing).await
    }
}

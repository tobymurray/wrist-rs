//! [`SpiTransport`] against a chip played by its bus and pins, after the sequence in ST's
//! `hci_tl_interface.c`.

// The transport never calls these methods of the traits it takes.
#![allow(clippy::unused_async_trait_impl)]

use core::convert::Infallible;
use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use bluenrg2::bt_hci::cmd::controller_baseband::Reset;
use bluenrg2::bt_hci::cmd::info::ReadBdAddr;
use bluenrg2::bt_hci::cmd::SyncCmd;
use bluenrg2::bt_hci::controller::{Controller, ExternalController};
use bluenrg2::bt_hci::event::EventKind;
use bluenrg2::bt_hci::transport::Transport;
use bluenrg2::bt_hci::{ControllerToHostPacket, ReadHciError};
use bluenrg2::spi::{Error, SpiTransport};
use bluenrg2::{BootReason, VendorEvent};
use embassy_futures::join::join;
use embassy_futures::select::{select, Either};
use embedded_hal::digital::{ErrorType as PinErrorType, OutputPin};
use embedded_hal_async::delay::DelayNs;
use embedded_hal_async::digital::Wait;
use embedded_hal_async::spi::{ErrorType as SpiErrorType, SpiBus};

const BOOTED: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x01];
const NOTIFIED: &[u8] = &[0x04, 0xFF, 0x08, 0x0F, 0x0C, 0x01, 0x08, 0x0E, 0x00, 0x01, 0x48];

/// What the chip does and saw, shared by the bus, the pins and the test.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
struct Chip {
    selected: bool,
    /// The bytes clocked since chip select fell.
    clocked: Vec<u8>,
    /// What a read is given, read by read.
    reads: VecDeque<Vec<u8>>,
    /// The packets written.
    written: Vec<Vec<u8>>,
    /// The replies queued by the packet written with them.
    replies: VecDeque<Vec<u8>>,
    /// The room answered, the last one again and again.
    room: VecDeque<u16>,
    /// The chip raises IRQ for a write.
    deaf: bool,
    /// The bus reads this byte alone.
    floating: Option<u8>,
    /// Headers clocked.
    headers: usize,
    flushed: bool,
    unflushed: bool,
    millis: u32,
}

impl Chip {
    fn irq(&self) -> bool {
        let done = self.clocked.len() > 5;
        if self.selected {
            let reading = self.clocked.first() == Some(&0x0B);
            !done && !reading && !self.deaf || self.clocked.is_empty() && self.pending()
        } else {
            self.pending()
        }
    }

    fn pending(&self) -> bool {
        !self.reads.is_empty() || self.floating.is_some()
    }

    fn clock(&mut self, data: &mut [u8]) {
        assert!(self.selected, "clocked with chip select high");
        assert!(!data.is_empty(), "a transfer of nothing");
        self.flushed = false;
        let sent = data.to_vec();
        if self.clocked.is_empty() {
            assert_eq!(sent.len(), 5, "the header goes first");
            self.headers += 1;
            let room = match self.room.len() {
                0 => 0x80,
                1 => self.room[0],
                _ => self.room.pop_front().unwrap(),
            };
            let waiting = self.reads.front().map_or(0, Vec::len);
            data[0] = 0;
            data[1..3].copy_from_slice(&room.to_le_bytes());
            data[3..5].copy_from_slice(&u16::try_from(waiting).unwrap().to_le_bytes());
            if waiting == 0 {
                self.reads.pop_front();
            }
        } else if self.clocked[0] == 0x0B {
            assert!(sent.iter().all(|b| *b == 0));
            let read = self.reads.pop_front().unwrap();
            data.copy_from_slice(&read[..data.len()]);
        } else {
            self.written.push(sent.clone());
            if let Some(reply) = self.replies.pop_front() {
                self.reads.push_back(reply);
            }
        }
        if let Some(level) = self.floating {
            data.fill(level);
        }
        self.clocked.extend(sent);
    }
}

type Shared = Rc<RefCell<Chip>>;

struct Bus(Shared);
struct Cs(Shared);
struct Irq(Shared);
struct Delay(Shared);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Broken;

impl embedded_hal_async::spi::Error for Broken {
    fn kind(&self) -> embedded_hal_async::spi::ErrorKind {
        embedded_hal_async::spi::ErrorKind::Other
    }
}

impl SpiErrorType for Bus {
    type Error = Broken;
}

/// Pending once, so that whatever waits beside it runs.
async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if core::mem::replace(&mut yielded, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

impl SpiBus for Bus {
    async fn read(&mut self, _: &mut [u8]) -> Result<(), Broken> {
        unreachable!()
    }
    async fn write(&mut self, _: &[u8]) -> Result<(), Broken> {
        unreachable!()
    }
    async fn transfer(&mut self, _: &mut [u8], _: &[u8]) -> Result<(), Broken> {
        unreachable!()
    }
    async fn transfer_in_place(&mut self, data: &mut [u8]) -> Result<(), Broken> {
        yield_now().await;
        self.0.borrow_mut().clock(data);
        Ok(())
    }
    async fn flush(&mut self) -> Result<(), Broken> {
        self.0.borrow_mut().flushed = true;
        Ok(())
    }
}

impl PinErrorType for Cs {
    type Error = Infallible;
}

impl OutputPin for Cs {
    fn set_low(&mut self) -> Result<(), Infallible> {
        let mut chip = self.0.borrow_mut();
        chip.selected = true;
        chip.clocked.clear();
        Ok(())
    }
    fn set_high(&mut self) -> Result<(), Infallible> {
        let mut chip = self.0.borrow_mut();
        chip.unflushed |= !chip.clocked.is_empty() && !chip.flushed;
        chip.selected = false;
        chip.clocked.clear();
        Ok(())
    }
}

impl PinErrorType for Irq {
    type Error = Infallible;
}

impl Irq {
    async fn level(&self, high: bool) {
        while self.0.borrow().irq() != high {
            yield_now().await;
        }
    }
}

impl Wait for Irq {
    async fn wait_for_high(&mut self) -> Result<(), Infallible> {
        self.level(true).await;
        Ok(())
    }
    async fn wait_for_low(&mut self) -> Result<(), Infallible> {
        self.level(false).await;
        Ok(())
    }
    async fn wait_for_rising_edge(&mut self) -> Result<(), Infallible> {
        unreachable!()
    }
    async fn wait_for_falling_edge(&mut self) -> Result<(), Infallible> {
        unreachable!()
    }
    async fn wait_for_any_edge(&mut self) -> Result<(), Infallible> {
        unreachable!()
    }
}

/// A poll a millisecond.
impl DelayNs for Delay {
    async fn delay_ns(&mut self, ns: u32) {
        for _ in 0..ns / 1_000_000 {
            self.0.borrow_mut().millis += 1;
            yield_now().await;
        }
    }
    async fn delay_ms(&mut self, ms: u32) {
        for _ in 0..ms {
            self.0.borrow_mut().millis += 1;
            yield_now().await;
        }
    }
}

/// `f`'s output, or a failure once it has been polled for longer than any limit of the transport's.
fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..10_000 {
        if let Poll::Ready(out) = f.as_mut().poll(&mut cx) {
            return out;
        }
    }
    panic!("still waiting");
}

type T = SpiTransport<Bus, Cs, Irq, Delay>;

fn transport(chip: Chip) -> (T, Shared) {
    let c = Rc::new(RefCell::new(chip));
    let t = SpiTransport::new(Bus(c.clone()), Cs(c.clone()), Irq(c.clone()), Delay(c.clone()));
    (t.unwrap(), c)
}

fn reads(reads: &[&[u8]]) -> Chip {
    Chip { reads: reads.iter().map(|r| r.to_vec()).collect(), ..Chip::default() }
}

/// The parameters of the next packet, a vendor event.
async fn vendor(t: &T) -> Result<Vec<u8>, Error<Broken>> {
    let mut rx = [0; 259];
    match t.read::<ControllerToHostPacket<'_>>(&mut rx).await? {
        ControllerToHostPacket::Event(e) => {
            assert_eq!(e.kind, EventKind::Vendor);
            Ok(e.data.to_vec())
        }
        p => panic!("{p:?}"),
    }
}

/// The next packet is the Command Status that a command did not go out.
fn unsent(t: &T) {
    let mut rx = [0; 259];
    match block_on(t.read(&mut rx)).unwrap() {
        ControllerToHostPacket::Event(e) => {
            assert_eq!((e.kind, e.data), (EventKind::CommandStatus, &[0, 1, 0, 0][..]));
        }
        p => panic!("{p:?}"),
    }
}

/// Reads until it fails.
async fn reading(controller: &ExternalController<T, 4>) {
    loop {
        let mut buf = controller.alloc_buf().unwrap();
        controller.read(&mut buf).await.unwrap();
    }
}

fn idle(c: &Shared) {
    let c = c.borrow();
    assert!(!c.selected, "chip select left low");
    assert!(!c.unflushed, "chip select raised before the bus was idle");
}

#[test]
fn packets_read_together_come_one_by_one() {
    let (t, c) = transport(reads(&[&[BOOTED, NOTIFIED].concat(), BOOTED]));
    let first = block_on(vendor(&t)).unwrap();
    assert!(matches!(
        VendorEvent::from_params(&first),
        Some(VendorEvent::BlueInitialized { reason: Some(BootReason::STARTED), .. })
    ));
    let second = block_on(vendor(&t)).unwrap();
    assert!(matches!(
        VendorEvent::from_params(&second),
        Some(VendorEvent::Notification { attr: 0x000E, value: [0x48], .. })
    ));
    assert_eq!(c.borrow().headers, 1);
    assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
    assert_eq!((c.borrow().headers, c.borrow().millis), (2, 0));
    idle(&c);
}

#[test]
fn a_read_of_nothing_is_tried_again_after_a_pause() {
    let (t, c) = transport(reads(&[&[], &[], &[], &[], BOOTED]));
    assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
    assert_eq!((c.borrow().headers, c.borrow().millis), (5, 40));
    idle(&c);
}

#[test]
fn a_command_goes_out_behind_its_header() {
    let (t, c) = transport(Chip::default());
    block_on(t.write(&Reset::new())).unwrap();
    assert_eq!(c.borrow().written, [[0x01, 0x03, 0x0C, 0x00]]);
    idle(&c);
}

/// A read waiting on a quiet chip holds the bus until a write wants it, then takes the reply.
#[test]
fn a_waiting_read_lets_a_write_through() {
    let (t, c) = transport(Chip { replies: [NOTIFIED.to_vec()].into(), ..Chip::default() });
    let (read, wrote) = block_on(join(vendor(&t), async {
        for _ in 0..10 {
            yield_now().await;
        }
        t.write(&Reset::new()).await
    }));
    wrote.unwrap();
    assert_eq!(read.unwrap(), &NOTIFIED[3..]);
    idle(&c);
}

#[test]
fn external_controller_matches_replies_and_passes_events_on() {
    let reset = [0x04, 0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00];
    let address = [0x04, 0x0E, 0x0A, 0x01, 0x09, 0x10, 0x00, 1, 2, 3, 4, 5, 6];
    let chip = Chip {
        // An event ahead of the reply, in the same read.
        replies: [reset.to_vec(), [NOTIFIED, &address].concat()].into(),
        ..Chip::default()
    };
    let (t, c) = transport(chip);
    let controller: ExternalController<_, 4> = ExternalController::new(t);
    let events = RefCell::new(Vec::new());
    let done = block_on(select(
        async {
            Reset::new().exec(&controller).await.unwrap();
            ReadBdAddr::new().exec(&controller).await.unwrap()
        },
        async {
            for _ in 0..3 {
                let mut buf = controller.alloc_buf().unwrap();
                match controller.read(&mut buf).await.unwrap() {
                    ControllerToHostPacket::Event(e) => events.borrow_mut().push(e.data.to_vec()),
                    p => panic!("{p:?}"),
                }
            }
        },
    ));
    let Either::First(address) = done else { unreachable!() };
    assert_eq!(address.into_inner(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(events.into_inner(), [&NOTIFIED[3..]]);
    idle(&c);
}

#[test]
fn a_write_is_tried_again_until_there_is_room() {
    let (t, c) = transport(Chip { room: [0, 3, 4].into(), ..Chip::default() });
    block_on(t.write(&Reset::new())).unwrap();
    assert_eq!((c.borrow().headers, c.borrow().written.len()), (3, 1));
    idle(&c);

    let (t, c) = transport(Chip { room: [1025, 1024].into(), ..Chip::default() });
    block_on(t.write(&Reset::new())).unwrap();
    assert_eq!((c.borrow().headers, c.borrow().written.len()), (2, 1));

    let (t, c) = transport(Chip { room: [3].into(), ..Chip::default() });
    assert_eq!(block_on(t.write(&Reset::new())), Err(Error::NoRoom));
    assert_eq!((c.borrow().headers, c.borrow().written.len()), (10, 0));
    assert!(c.borrow().millis >= 100, "gave up before ST's driver would");
    idle(&c);
}

#[test]
fn a_chip_that_never_raises_irq_fails_the_write() {
    let (t, c) = transport(Chip { deaf: true, ..Chip::default() });
    assert_eq!(block_on(t.write(&Reset::new())), Err(Error::NotReady));
    assert_eq!((c.borrow().headers, c.borrow().millis), (0, 100));
    idle(&c);
}

const RESET_DONE: &[u8] = &[0x04, 0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00];
const ADDRESS: &[u8] = &[0x04, 0x0E, 0x0A, 0x01, 0x09, 0x10, 0x00, 1, 2, 3, 4, 5, 6];

#[test]
fn a_command_that_does_not_go_out_leaves_the_next_free() {
    let (t, c) = transport(Chip { deaf: true, ..Chip::default() });
    let controller: ExternalController<_, 4> = ExternalController::new(t);
    let commands = async {
        let e = ReadBdAddr::new().exec(&controller).await.unwrap_err();
        assert!(matches!(e, bluenrg2::bt_hci::cmd::Error::Io(Error::NotReady)));
        c.borrow_mut().deaf = false;
        c.borrow_mut().replies.push_back(ADDRESS.to_vec());
        ReadBdAddr::new().exec(&controller).await.unwrap()
    };
    let Either::First(address) = block_on(select(commands, reading(&controller))) else {
        unreachable!()
    };
    assert_eq!(address.into_inner(), [1, 2, 3, 4, 5, 6]);
    idle(&c);
}

/// Dropped at each await in turn, a command frees the next one at once if it did not go out, and
/// with its reply if it did.
#[test]
fn a_dropped_command_leaves_the_next_free() {
    let mut went_out = [false; 2];
    for polls in 1..12 {
        let (t, c) = transport(Chip::default());
        let controller: ExternalController<_, 4> = ExternalController::new(t);
        let mut cx = Context::from_waker(Waker::noop());
        let mut read = pin!(reading(&controller));
        // The read waits on the chip, the bus its own.
        assert!(read.as_mut().poll(&mut cx).is_pending());
        {
            let reset = Reset::new();
            let mut first = pin!(reset.exec(&controller));
            for _ in 0..polls {
                assert!(first.as_mut().poll(&mut cx).is_pending());
                if polls > 1 {
                    assert!(read.as_mut().poll(&mut cx).is_pending());
                }
            }
        }
        let sent = c.borrow().written.len();
        went_out[sent] = true;
        if sent == 0 {
            c.borrow_mut().replies.push_back(ADDRESS.to_vec());
        }
        let next = ReadBdAddr::new();
        let mut next = pin!(next.exec(&controller));
        for _ in 0..200 {
            assert!(read.as_mut().poll(&mut cx).is_pending());
            if next.as_mut().poll(&mut cx).is_ready() {
                assert_eq!(sent, 0, "sent before the first one's reply, after {polls} polls");
                break;
            }
        }
        if sent == 1 {
            assert_eq!(c.borrow().written.len(), 1, "after {polls} polls");
            c.borrow_mut().replies.push_back(ADDRESS.to_vec());
            c.borrow_mut().reads.push_back(RESET_DONE.to_vec());
            let Either::First(done) = block_on(select(next, read)) else { unreachable!() };
            done.unwrap();
        }
        assert_eq!(c.borrow().written.len(), sent + 1, "after {polls} polls");
    }
    assert_eq!(went_out, [true; 2]);
}

#[test]
fn data_that_does_not_go_out_costs_no_command() {
    let acl = [0x02, 0x01, 0x28, 0x03, 0x00, 7, 8, 9];
    let (t, c) = transport(reads(&[&acl]));
    let mut rx = [0; 259];
    let ControllerToHostPacket::Acl(p) = block_on(t.read(&mut rx)).unwrap() else { panic!() };
    c.borrow_mut().deaf = true;
    assert_eq!(block_on(t.write(&p)), Err(Error::NotReady));
    c.borrow_mut().reads.push_back(BOOTED.to_vec());
    assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
}

/// The next read starts afresh.
#[test]
fn a_line_nothing_drives_is_no_answer() {
    for level in [0x00, 0x05, 0xFF] {
        let (t, c) = transport(Chip { floating: Some(level), ..Chip::default() });
        assert_eq!(block_on(vendor(&t)), Err(Error::NoAnswer), "{level:#x}");
        assert_eq!(c.borrow().headers, 3);
        assert_eq!(block_on(t.write(&Reset::new())), Err(Error::NoRoom), "{level:#x}");
        assert_eq!(c.borrow().written.len(), 0);
        c.borrow_mut().floating = None;
        unsent(&t);
        c.borrow_mut().reads.push_back(BOOTED.to_vec());
        assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
        idle(&c);
    }
}

#[test]
fn a_packet_cut_short_ends_its_read_alone() {
    let cut = [BOOTED, &NOTIFIED[..6]].concat();
    let (t, _) = transport(reads(&[&cut, BOOTED]));
    assert!(block_on(vendor(&t)).is_ok());
    assert_eq!(block_on(vendor(&t)), Err(Error::CutShort));
    assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
}

#[test]
fn bytes_that_start_no_packet_end_their_read() {
    let (t, _) = transport(reads(&[&[0x07, 0x04, 0xFF], BOOTED]));
    assert_eq!(block_on(vendor(&t)), Err(Error::Packet(ReadHciError::InvalidValue)));
    assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
}

/// A caller's buffer too small for one packet costs that packet, not those after it.
#[test]
fn a_packet_past_the_callers_buffer_is_dropped_alone() {
    let (t, _) = transport(reads(&[&[NOTIFIED, BOOTED].concat()]));
    let mut rx = [0; 4];
    let small = block_on(t.read::<ControllerToHostPacket<'_>>(&mut rx)).unwrap_err();
    assert_eq!(small, Error::Packet(ReadHciError::BufferTooSmall));
    assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
}

#[test]
fn acl_data_goes_both_ways() {
    let acl = [0x02, 0x01, 0x28, 0x03, 0x00, 7, 8, 9];
    let (t, c) = transport(reads(&[&acl]));
    let mut rx = [0; 259];
    let ControllerToHostPacket::Acl(p) = block_on(t.read(&mut rx)).unwrap() else { panic!() };
    assert_eq!(p.data(), [7, 8, 9]);
    block_on(t.write(&p)).unwrap();
    assert_eq!(c.borrow().written, [acl]);
}

/// The longest read the transport takes, and the packets in it whole.
#[test]
fn a_read_past_the_buffer_is_cut_to_it() {
    let long: Vec<u8> = BOOTED.iter().copied().cycle().take(BOOTED.len() * 200).collect();
    let (t, _) = transport(reads(&[&long]));
    for _ in 0..1024 / BOOTED.len() {
        assert_eq!(block_on(vendor(&t)).unwrap(), &BOOTED[3..]);
    }
    assert_eq!(block_on(vendor(&t)), Err(Error::CutShort));
}

/// Dropped at each await in turn, a read or a write leaves chip select high and the transport
/// usable.
#[test]
fn a_dropped_call_leaves_the_bus_free() {
    for polls in 0..12 {
        let (t, c) = transport(reads(&[BOOTED]));
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut read = pin!(vendor(&t));
            for _ in 0..polls {
                if read.as_mut().poll(&mut cx).is_ready() {
                    break;
                }
            }
        }
        idle_after_drop(&c);
        {
            let reset = Reset::new();
            let mut write = pin!(t.write(&reset));
            for _ in 0..polls {
                if write.as_mut().poll(&mut cx).is_ready() {
                    break;
                }
            }
        }
        idle_after_drop(&c);
        if polls > 0 && c.borrow().written.is_empty() {
            unsent(&t);
        }
        c.borrow_mut().reads.push_back(NOTIFIED.to_vec());
        block_on(t.write(&Reset::new())).unwrap();
        assert!((0..3).any(|_| block_on(vendor(&t)).unwrap() == NOTIFIED[3..]));
        idle_after_drop(&c);
    }
}

fn idle_after_drop(c: &Shared) {
    assert!(!c.borrow().selected, "chip select left low");
}

#[test]
fn errors_say_what_failed() {
    use embedded_io::{Error as _, ErrorKind};
    let errors: [(Error<Broken>, &str, ErrorKind); 8] = [
        (Error::Spi(Broken), "SPI bus: Broken", ErrorKind::Other),
        (Error::Pin, "chip select or IRQ pin", ErrorKind::Other),
        (Error::NotReady, "the chip did not raise IRQ for a write", ErrorKind::TimedOut),
        (Error::NoRoom, "the chip had no room for the packet", ErrorKind::TimedOut),
        (Error::NoAnswer, "the chip did not answer the header", ErrorKind::TimedOut),
        (Error::TooLong, "the packet is too long", ErrorKind::InvalidInput),
        (Error::CutShort, "a packet ran past the end of its read", ErrorKind::InvalidData),
        (
            Error::Packet(ReadHciError::BufferTooSmall),
            "packet: BufferTooSmall",
            ReadHciError::<Infallible>::BufferTooSmall.kind(),
        ),
    ];
    for (e, text, kind) in errors {
        assert_eq!((e.to_string().as_str(), e.kind()), (text, kind));
    }
}

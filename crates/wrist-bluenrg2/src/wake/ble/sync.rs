//! The sync service's end on the watch: one [`Watch`] per phone link, its frames carried as
//! notifications of events.

use core::cell::Cell;

use heapless::String;
use wrist_ble::policy::phone::{Slot, MAX_PHONES};
use wrist_ble::policy::State;
use wrist_ble::{Cccd, ConnHandle, Instant, RadioEvent};
use wrist_sync_proto::link::{Discarded, ReplyTo, Request, Serves, Watch};
use wrist_sync_proto::{AckFile, ErrorCode, FileAcked, FileChunk, FileList, ListFiles, Pong, ReadFile};

use super::server::{CONTROL, EVENTS};
use crate::driver::Unanswered;
use crate::gatt::NOTIFY_MAX_VALUE;

/// A phone link and when it came up, as a restarted chip gives its handles again.
type Tag = (ConnHandle, Instant);

fn held(state: &State, slot: Slot) -> Option<Tag> {
    state.phones.at(slot).map(|l| (l.link, l.since))
}

/// The first slot from `turn` on that `is`, and `turn` moved past it, so that neither phone holds
/// the other off.
fn in_turn(turn: &mut usize, is: impl Fn(Slot) -> bool) -> Option<Slot> {
    let slot = (0..MAX_PHONES).map(|i| Slot::ALL[(*turn + i) % MAX_PHONES]).find(|&slot| is(slot))?;
    *turn = slot.index() + 1;
    Some(slot)
}

/// The last frame from [`Sessions::frame`], and whose.
#[derive(Clone, Copy)]
enum Last {
    Idle,
    /// `told` once the chip says it has TX buffers.
    InFlight { slot: Slot, link: Tag, told: bool },
    /// `pool`: for want of TX buffers, and the chip has not said it has some since.
    Refused { slot: Slot, link: Tag, pool: bool },
}

/// A request for the firmware to answer through its ticket.
#[derive(Debug, PartialEq)]
#[must_use = "a request not answered leaves the phone waiting"]
pub enum FileRequest {
    List(Ticket<FileList>, ListFiles),
    Read(Ticket<FileChunk>, ReadFile),
    Ack(Ticket<FileAcked>, AckFile),
}

impl FileRequest {
    #[must_use]
    pub fn slot(&self) -> Slot {
        match self {
            Self::List(Ticket { slot, .. }, _) | Self::Read(Ticket { slot, .. }, _) | Self::Ack(Ticket { slot, .. }, _) => *slot,
        }
    }

    /// When it came, as [`Sessions::saw`] was told.
    #[must_use]
    pub fn at(&self) -> u64 {
        match self {
            Self::List(t, _) => t.to.at(),
            Self::Read(t, _) => t.to.at(),
            Self::Ack(t, _) => t.to.at(),
        }
    }

    /// How much longer it is worked at, `waited` ms after it came; `None` if there is no time for it.
    ///
    /// The first of a phone that had none unanswered has some, whatever the other phone asks, but
    /// perhaps not once it has connected or said Hello again.
    #[must_use]
    pub fn left(&self, waited: u64) -> Option<Left> {
        let gives_way = match self {
            Self::List(t, _) => t.gives_way,
            Self::Read(t, _) => t.gives_way,
            Self::Ack(t, _) => t.gives_way,
        };
        Left::after(waited, gives_way)
    }

    fn give_way(&mut self) {
        match self {
            Self::List(t, _) => t.gives_way = true,
            Self::Read(t, _) => t.gives_way = true,
            Self::Ack(t, _) => t.gives_way = true,
        }
    }

    /// Answers it with `code`.
    pub fn refuse(self, code: ErrorCode) -> Answered {
        match self {
            Self::List(t, _) => t.answer(Err(code)),
            Self::Read(t, _) => t.answer(Err(code)),
            Self::Ack(t, _) => t.answer(Err(code)),
        }
    }

    fn is_awaited(&self, by: &Watch) -> bool {
        match self {
            Self::List(t, _) => by.awaits(&t.to),
            Self::Read(t, _) => by.awaits(&t.to),
            Self::Ack(t, _) => by.awaits(&t.to),
        }
    }
}

/// How long after it came, in ms, a request waits for a look at a record, and is worked at.
const LOOK_MS: u64 = 3_000;
const LIMIT_MS: u64 = 5_000;

/// What one that waited while another was answered has all the same: more than a card that is well
/// takes, so that what does not read by then can be told from what there was no time for.
const LEAST_MS: u64 = 1_000;

/// How long after it came none is worked at any more: short enough that the answer reaches the phone
/// in the time the schema gives.
const LAST_MS: u64 = 6_500;

/// How much longer, in ms, a request is worked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Left {
    /// For a look at a record.
    pub look: u64,
    pub limit: u64,
}

impl Left {
    /// For one that came `waited` ms ago; `None` if there is no time for it.
    fn after(waited: u64, gives_way: bool) -> Option<Self> {
        let look = LOOK_MS.saturating_sub(waited);
        let look = if gives_way { look } else { look.max(LEAST_MS) };
        let limit = LIMIT_MS.saturating_sub(waited).max(LEAST_MS);
        (look >= LEAST_MS && waited.saturating_add(limit) <= LAST_MS).then_some(Self { look, limit })
    }
}

/// Where the answer to a request from [`Sessions::take`] goes.
#[derive(Debug, PartialEq, Eq)]
#[must_use = "a request not answered leaves the phone waiting"]
pub struct Ticket<T> {
    slot: Slot,
    link: Tag,
    to: ReplyTo<T>,
    /// The other phone has waited while this one's last request was answered.
    gives_way: bool,
}

/// What answers a file request.
pub trait Answer: Sized {
    fn answered(ticket: Ticket<Self>, answer: Result<Self, ErrorCode>) -> Answered;
}

impl<T: Answer> Ticket<T> {
    pub fn answer(self, answer: Result<T, ErrorCode>) -> Answered {
        T::answered(self, answer)
    }
}

/// A ticket whose answer `tell` hears once: the first given, or [`ErrorCode::Busy`] when this is
/// dropped without one.
pub struct Owed<T: Answer, F: Fn(Answered)> {
    ticket: Cell<Option<Ticket<T>>>,
    tell: F,
}

impl<T: Answer, F: Fn(Answered)> Owed<T, F> {
    pub fn new(ticket: Ticket<T>, tell: F) -> Self {
        Self { ticket: Cell::new(Some(ticket)), tell }
    }

    /// Nothing if it has been answered.
    pub fn give(&self, answer: Result<T, ErrorCode>) {
        if let Some(ticket) = self.ticket.take() {
            (self.tell)(ticket.answer(answer));
        }
    }
}

impl<T: Answer, F: Fn(Answered)> Drop for Owed<T, F> {
    fn drop(&mut self) {
        self.give(Err(ErrorCode::Busy));
    }
}

/// An answer for [`Sessions::reply`].
#[must_use = "a request not answered leaves the phone waiting"]
pub struct Answered {
    slot: Slot,
    link: Tag,
    reply: Reply,
}

#[allow(clippy::large_enum_variant, reason = "one at a time")]
enum Reply {
    List(ReplyTo<FileList>, Result<FileList, ErrorCode>),
    Read(ReplyTo<FileChunk>, Result<FileChunk, ErrorCode>),
    Ack(ReplyTo<FileAcked>, Result<FileAcked, ErrorCode>),
}

macro_rules! answers {
    ($($t:ty => $v:ident),*) => {$(
        impl Answer for $t {
            fn answered(ticket: Ticket<Self>, answer: Result<Self, ErrorCode>) -> Answered {
                Answered { slot: ticket.slot, link: ticket.link, reply: Reply::$v(ticket.to, answer) }
            }
        }
    )*};
}

answers!(FileList => List, FileChunk => Read, FileAcked => Ack);

/// A file request's way through the firmware.
enum Asked {
    None,
    Waiting(FileRequest),
    Taken,
}

struct Session {
    link: Tag,
    watch: Watch,
    subscribed: bool,
    /// One at a time, the rest left in `watch`'s queue in order.
    asked: Asked,
}

impl Session {
    /// Answers what it can of what the phone asked on `slot`.
    fn answer(&mut self, slot: Slot) {
        let link = self.link;
        while matches!(self.asked, Asked::None) {
            let Some(request) = self.watch.next_request() else { return };
            match request {
                // Full only for a phone past `wrist_sync_proto::link::QUEUE` requests unanswered.
                Request::Ping(to) => {
                    let _ = self.watch.reply(to, Ok(Pong {}));
                }
                Request::ListFiles(to, r) => self.asked = Asked::Waiting(FileRequest::List(Ticket { slot, link, to, gives_way: false }, r)),
                Request::ReadFile(to, r) => self.asked = Asked::Waiting(FileRequest::Read(Ticket { slot, link, to, gives_way: false }, r)),
                Request::AckFile(to, r) => self.asked = Asked::Waiting(FileRequest::Ack(Ticket { slot, link, to, gives_way: false }, r)),
            }
        }
    }
}

/// The sync sessions of the phone links that have used the service since they came up.
pub struct Sessions {
    firmware: String<64>,
    serves: Serves,
    by_slot: [Option<Session>; MAX_PHONES],
    last: Last,
    /// Where [`in_turn`] starts for the next frame, and for [`Sessions::take`].
    turn: usize,
    asks_turn: usize,
    /// Whether the request taken last is not answered yet, its session ended or not.
    taken: bool,
    out: [u8; NOTIFY_MAX_VALUE],
}

/// A frame for the chip to notify on `link`.
pub struct Frame<'a> {
    pub link: ConnHandle,
    pub value: &'a [u8],
}

impl Sessions {
    /// Sessions that report `firmware`, cut to what a Hello reply holds, and serve what `serves`
    /// says through [`Sessions::take`].
    #[must_use]
    pub fn new(firmware: &str, serves: Serves) -> Self {
        let mut version = String::new();
        let _ = version.push_str(&firmware[..firmware.floor_char_boundary(version.capacity())]);
        Self { firmware: version, serves, by_slot: [const { None }; MAX_PHONES], last: Last::Idle, turn: 0, asks_turn: 0, taken: false, out: [0; NOTIFY_MAX_VALUE] }
    }

    /// Ends the sessions whose links `state` no longer holds.
    fn follow(&mut self, state: &State) {
        for slot in Slot::ALL {
            let s = &mut self.by_slot[slot.index()];
            if s.as_ref().is_some_and(|s| Some(s.link) != held(state, slot)) {
                *s = None;
            }
        }
    }

    /// `event`, at `now`, after `state` took it: a write of control or of events' descriptor on a phone
    /// link; `discarded` hears what a session threw away.
    pub fn saw(&mut self, state: &State, now: u64, event: &RadioEvent, mut discarded: impl FnMut(&Discarded)) {
        self.follow(state);
        let (link, used) = match *event {
            RadioEvent::ServerWrite { link, attr: CONTROL, offset: 0, more: false, ref data } => (link, Ok(data.as_slice())),
            RadioEvent::ServerSubscribe { link, attr: EVENTS, cccd } => (link, Err(cccd == Cccd::Notify)),
            _ => return,
        };
        let Some((slot, tag)) = state.phones.slot(link).and_then(|slot| Some((slot, held(state, slot)?))) else { return };
        let (firmware, serves) = (&self.firmware, self.serves);
        let s = self.by_slot[slot.index()].get_or_insert_with(|| Session { link: tag, watch: Watch::new(firmware.clone(), serves), subscribed: false, asked: Asked::None });
        match used {
            Ok(write) => {
                s.watch.receive(now, write, |d| discarded(&d));
                // Another program has the link now.
                if matches!(&s.asked, Asked::Waiting(request) if !request.is_awaited(&s.watch)) {
                    s.asked = Asked::None;
                }
                s.answer(slot);
            }
            Err(on) => s.subscribed = on,
        }
    }

    /// [`Watch::files_changed`] for each phone.
    pub fn files_changed(&mut self, state: &State) {
        self.follow(state);
        self.by_slot.iter_mut().flatten().for_each(|s| s.watch.files_changed());
    }

    /// When the file request came that waits on `slot`.
    fn waits_since(&self, slot: Slot) -> Option<u64> {
        match &self.by_slot[slot.index()].as_ref()?.asked {
            Asked::Waiting(request) => Some(request.at()),
            Asked::None | Asked::Taken => None,
        }
    }

    /// The oldest file request, once the last one taken has its answer from [`Sessions::reply`].
    pub fn take(&mut self, state: &State) -> Option<FileRequest> {
        self.follow(state);
        if self.taken {
            return None;
        }
        let since = Slot::ALL.map(|slot| self.waits_since(slot));
        let oldest = since.into_iter().flatten().min()?;
        let turn = self.asks_turn;
        let slot = in_turn(&mut self.asks_turn, |slot| since[slot.index()] == Some(oldest))?;
        let s = self.by_slot[slot.index()].as_mut()?;
        let Asked::Waiting(mut request) = core::mem::replace(&mut s.asked, Asked::Taken) else { return None };
        self.taken = true;
        // The phone whose request was taken last has the turn again.
        if self.asks_turn == turn && since.into_iter().flatten().count() > 1 {
            request.give_way();
        }
        Some(request)
    }

    /// Sends `answered` to the phone that asked; nothing if its session has ended.
    pub fn reply(&mut self, state: &State, answered: Answered) {
        self.follow(state);
        self.taken = false;
        let Answered { slot, link, reply } = answered;
        let Some(s) = self.by_slot[slot.index()].as_mut().filter(|s| s.link == link) else { return };
        // Full only for a phone past `wrist_sync_proto::link::QUEUE` requests unanswered.
        let _ = match reply {
            Reply::List(to, answer) => s.watch.reply(to, answer).map_err(drop),
            Reply::Read(to, answer) => s.watch.reply(to, answer).map_err(drop),
            Reply::Ack(to, answer) => s.watch.reply(to, answer).map_err(drop),
        };
        s.asked = Asked::None;
        s.answer(slot);
    }

    /// Whether a phone has a file request for [`Sessions::take`].
    #[must_use]
    pub fn asking(&self, state: &State) -> bool {
        !self.taken && Slot::ALL.into_iter().any(|slot| self.by_slot[slot.index()].as_ref().is_some_and(|s| Some(s.link) == held(state, slot) && matches!(s.asked, Asked::Waiting(_))))
    }

    /// Whether a subscribed phone has a frame waiting.
    #[must_use]
    pub fn pending(&self, state: &State) -> bool {
        Slot::ALL.into_iter().any(|slot| self.by_slot[slot.index()].as_ref().is_some_and(|s| Some(s.link) == held(state, slot) && s.subscribed && s.watch.pending()))
    }

    /// The next frame to notify to a subscribed phone, at most `room` bytes for its link; that
    /// phone's same one until [`Sessions::sent`] says it went.
    pub fn frame(&mut self, state: &State, room: impl FnOnce(ConnHandle) -> usize) -> Option<Frame<'_>> {
        self.follow(state);
        let by_slot = &self.by_slot;
        let slot = in_turn(&mut self.turn, |slot| by_slot[slot.index()].as_ref().is_some_and(|s| s.subscribed && s.watch.pending()))?;
        let s = self.by_slot[slot.index()].as_mut()?;
        let room = room(s.link.0).min(NOTIFY_MAX_VALUE);
        let len = s.watch.frame(&mut self.out[..room]).ok().flatten()?;
        self.last = Last::InFlight { slot, link: s.link, told: false };
        Some(Frame { link: s.link.0, value: &self.out[..len] })
    }

    /// `answer`: the chip's status for the frame from [`Sessions::frame`], or why there was none;
    /// whether it went. One that did not goes again.
    pub fn sent(&mut self, answer: Result<u8, Unanswered>) -> bool {
        let status = answer.map(bluenrg2::BleStatus::new);
        let went = status == Ok(bluenrg2::BleStatus::SUCCESS);
        let Last::InFlight { slot, link, told } = core::mem::replace(&mut self.last, Last::Idle) else { return went };
        if !went {
            self.last = Last::Refused { slot, link, pool: status == Ok(bluenrg2::BleStatus::INSUFFICIENT_RESOURCES) && !told };
        } else if let Some(s) = self.by_slot[slot.index()].as_mut().filter(|s| s.link == link) {
            s.watch.sent();
        }
        went
    }

    /// Whether the last frame was refused for want of TX buffers, while its session lasts.
    fn refusal(&self, state: &State) -> Option<bool> {
        match self.last {
            Last::Refused { slot, link, pool } if held(state, slot) == Some(link) => Some(pool),
            _ => None,
        }
    }

    /// The frame refused last waits for `ACI_GATT_TX_POOL_AVAILABLE`, for
    /// [`Sessions::next_at`]'s `pool` at most.
    #[must_use]
    pub fn waits_for_pool(&self, state: &State) -> bool {
        self.refusal(state) == Some(true)
    }

    /// When the next frame may go, the last having been answered at `answered`: at once after one
    /// that went, `pool` later while a refused one waits for the pool, else `pace` later.
    #[must_use]
    pub fn next_at(&self, state: &State, answered: u64, pace: u64, pool: u64) -> u64 {
        answered
            + match self.refusal(state) {
                None => 0,
                Some(true) => pool,
                Some(false) => pace,
            }
    }

    /// The chip has TX buffers again.
    pub fn pool_available(&mut self) {
        match &mut self.last {
            Last::InFlight { told, .. } => *told = true,
            Last::Refused { pool, .. } => *pool = false,
            Last::Idle => {}
        }
    }
}

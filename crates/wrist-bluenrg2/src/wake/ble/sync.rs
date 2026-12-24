//! The sync service's end on the watch: one [`Watch`] per phone link, its frames carried as
//! notifications of events.

use heapless::String;
use wrist_ble::policy::phone::{Slot, MAX_PHONES};
use wrist_ble::policy::State;
use wrist_ble::{Cccd, ConnHandle, Instant, RadioEvent};
use wrist_sync_proto::link::{Discarded, Request, Watch};
use wrist_sync_proto::Pong;

use super::server::{CONTROL, EVENTS};
use crate::driver::Unanswered;
use crate::gatt::NOTIFY_MAX_VALUE;

/// A phone link and when it came up, as a restarted chip gives its handles again.
type Tag = (ConnHandle, Instant);

fn held(state: &State, slot: Slot) -> Option<Tag> {
    state.phones.at(slot).map(|l| (l.link, l.since))
}

/// A frame the chip refused, and whose: the wait it sets ends with that session.
#[derive(Clone, Copy)]
struct Refusal {
    slot: Slot,
    link: Tag,
    /// For want of TX buffers, and the chip has not said it has some since.
    pool: bool,
}

struct Session {
    link: Tag,
    watch: Watch,
    subscribed: bool,
}

impl Session {
    fn answer(&mut self) {
        while let Some(request) = self.watch.next_request() {
            match request {
                // Full only for a phone past `wrist_sync_proto::link::QUEUE` requests unanswered.
                Request::Ping(to) => {
                    let _ = self.watch.reply(to, Ok(Pong {}));
                }
            }
        }
    }
}

/// The sync sessions of the phone links that have used the service since they came up.
pub struct Sessions {
    firmware: String<64>,
    by_slot: [Option<Session>; MAX_PHONES],
    /// The session the frame from [`Sessions::frame`] is from.
    handed: Option<(Slot, Tag)>,
    /// The chip said it has TX buffers while that frame was unanswered.
    told: bool,
    refused: Option<Refusal>,
    /// The slot asked first for the next frame, so that neither phone holds the other off.
    turn: usize,
    out: [u8; NOTIFY_MAX_VALUE],
}

/// A frame for the chip to notify on `link`.
pub struct Frame<'a> {
    pub link: ConnHandle,
    pub value: &'a [u8],
}

impl Sessions {
    /// Sessions that report `firmware`, cut to what a Hello reply holds.
    #[must_use]
    pub fn new(firmware: &str) -> Self {
        let mut version = String::new();
        let _ = version.push_str(&firmware[..firmware.floor_char_boundary(version.capacity())]);
        Self { firmware: version, by_slot: [const { None }; MAX_PHONES], handed: None, told: false, refused: None, turn: 0, out: [0; NOTIFY_MAX_VALUE] }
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

    /// `event`, after `state` took it: a write of control or of events' descriptor on a phone
    /// link; `discarded` hears what a session threw away.
    pub fn saw(&mut self, state: &State, event: &RadioEvent, mut discarded: impl FnMut(&Discarded)) {
        self.follow(state);
        let (link, used) = match *event {
            RadioEvent::ServerWrite { link, attr: CONTROL, offset: 0, more: false, ref data } => (link, Ok(data.as_slice())),
            RadioEvent::ServerSubscribe { link, attr: EVENTS, cccd } => (link, Err(cccd == Cccd::Notify)),
            _ => return,
        };
        let Some((slot, tag)) = state.phones.slot(link).and_then(|slot| Some((slot, held(state, slot)?))) else { return };
        let firmware = &self.firmware;
        let s = self.by_slot[slot.index()].get_or_insert_with(|| Session { link: tag, watch: Watch::new(firmware.clone()), subscribed: false });
        match used {
            Ok(write) => {
                s.watch.receive(write, |d| discarded(&d));
                s.answer();
            }
            Err(on) => s.subscribed = on,
        }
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
        let slot = (0..MAX_PHONES).map(|i| Slot::ALL[(self.turn + i) % MAX_PHONES]).find(|slot| self.by_slot[slot.index()].as_ref().is_some_and(|s| s.subscribed && s.watch.pending()))?;
        self.turn = slot.index() + 1;
        let s = self.by_slot[slot.index()].as_mut()?;
        let room = room(s.link.0).min(NOTIFY_MAX_VALUE);
        let len = s.watch.frame(&mut self.out[..room]).ok().flatten()?;
        self.handed = Some((slot, s.link));
        self.told = false;
        Some(Frame { link: s.link.0, value: &self.out[..len] })
    }

    /// `answer`: the chip's status for the frame from [`Sessions::frame`], or why there was none;
    /// whether it went. One that did not goes again.
    pub fn sent(&mut self, answer: Result<u8, Unanswered>) -> bool {
        let status = answer.map(bluenrg2::BleStatus::new);
        let pool = status == Ok(bluenrg2::BleStatus::INSUFFICIENT_RESOURCES) && !self.told;
        let went = status == Ok(bluenrg2::BleStatus::SUCCESS);
        let handed = self.handed.take();
        self.refused = handed.filter(|_| !went).map(|(slot, link)| Refusal { slot, link, pool });
        let Some((slot, tag)) = handed else { return went };
        if let Some(s) = self.by_slot[slot.index()].as_mut().filter(|s| s.link == tag && went) {
            s.watch.sent();
        }
        went
    }

    /// The last refusal, while its session lasts.
    fn refusal(&self, state: &State) -> Option<Refusal> {
        self.refused.filter(|r| held(state, r.slot) == Some(r.link) && self.by_slot[r.slot.index()].as_ref().is_some_and(|s| s.link == r.link))
    }

    /// The frame refused last waits for `ACI_GATT_TX_POOL_AVAILABLE`, for
    /// [`Sessions::next_at`]'s `pool` at most.
    #[must_use]
    pub fn waits_for_pool(&self, state: &State) -> bool {
        self.refusal(state).is_some_and(|r| r.pool)
    }

    /// When the next frame may go, the last having been answered at `answered`: at once after one
    /// that went, `pool` later while a refused one waits for the pool, else `pace` later.
    #[must_use]
    pub fn next_at(&self, state: &State, answered: u64, pace: u64, pool: u64) -> u64 {
        answered
            + match self.refusal(state) {
                None => 0,
                Some(r) if r.pool => pool,
                Some(_) => pace,
            }
    }

    /// The chip has TX buffers again.
    pub fn pool_available(&mut self) {
        if self.handed.is_some() {
            self.told = true;
        }
        if let Some(r) = &mut self.refused {
            r.pool = false;
        }
    }
}

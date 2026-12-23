//! The PM5's connection and its latest rowing measurements, for the watch's controls and the
//! console alike.

use core::cell::{Cell, RefCell};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;

use wrist_ble::policy::peripheral::Stage;
use wrist_ble::policy::status::{status, PeerState};
use wrist_logic::maybe::Maybe;
use wrist_logic::pages::Target;
use wrist_logic::workout::RowerState;
use wrist_ble::profiles::concept2::{Measurement, Sample, Stream};
use wrist_ble::{ConnHandle, PeerAddr};

use super::{now_ms, trace, write_address, write_peer_line, Hr, Link};

/// The goals' peripheral slot the PM5 is wanted in.
const SLOT: usize = Target::Rower.slot();
static SHOWN: Mutex<CriticalSectionRawMutex, Cell<RowerState>> = Mutex::new(Cell::new(RowerState::Unselected));
static STREAM: Mutex<CriticalSectionRawMutex, RefCell<Maybe<(ConnHandle, Stream)>>> = Mutex::new(RefCell::new(Maybe::Empty));

pub(crate) fn sample(now_ms: u64) -> Option<Sample> {
    STREAM.lock(|s| s.borrow().as_ref().and_then(|(_, stream)| stream.sample(now_ms)))
}

/// The PM5 as the core last reported it, before the freshness of its status is weighed
/// ([`RowerState::fresh`]).
pub(crate) fn shown() -> RowerState {
    SHOWN.lock(|c| c.get())
}

fn show(next: RowerState) {
    if SHOWN.lock(|s| s.replace(next)) != next {
        crate::redraw(wrist_logic::pages::Page::Workout);
    }
}

pub(super) fn publish(status: &super::CoreStatus, at_ms: u64) {
    let peer = status.peers[SLOT];
    let stopped = peer.is_some_and(|p| matches!(p.state, PeerState::Stopped(_) | PeerState::Incompatible));
    show(RowerState::of(peer.is_some(), !wrist_display::glass::peers::radio_down(status), stopped).fresh(sample(at_ms).is_some()));
}

pub(crate) fn retry() -> bool {
    if super::REQUESTS.try_send(super::Request::Pm5(Hr::Retry)).is_err() { return false; }
    show(RowerState::Connecting);
    true
}

pub(super) fn clear() {
    STREAM.lock(|s| *s.borrow_mut() = Maybe::Empty);
}

/// The radio off: a PM5 chosen stays chosen.
pub(super) fn off() {
    clear();
    if shown() != RowerState::Unselected {
        show(RowerState::RadioOff);
    }
}

pub(super) fn disconnected(link: ConnHandle) {
    STREAM.lock(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|&(l, _)| l == link) {
            *s = Maybe::Empty;
        }
    });
}

impl Link<'_> {
    pub(super) fn pm5_request(&mut self, request: Hr) {
        let want = match request {
            Hr::Show => return self.show_pm5(),
            Hr::Retry => {
                if !self.stopped(SLOT) {
                    return self.uart.write_line("[pm5] not stopped, so nothing to retry");
                }
                show(RowerState::Connecting);
                trace::packet(trace::Dir::PeerRetry, &[u8::try_from(SLOT).unwrap_or(u8::MAX)]);
                self.shadow.retry(now_ms(), SLOT);
                return self.show_pm5();
            }
            Hr::Off => None,
            Hr::Want(a) => Some(Target::Rower.want(PeerAddr { kind: a.kind, addr: a.addr })),
        };
        let mut goals = self.shadow.goals();
        if crate::workout::recording().is_some_and(wrist_workout::record::Kind::records_rower) && goals.peripherals[SLOT].map(|w| w.peer) != want.map(|w| w.peer) {
            return self.uart.write_line("[pm5] not changed: a row is being recorded (`workout stop` ends it)");
        }
        show(if want.is_some() { RowerState::Connecting } else { RowerState::Unselected });
        clear();
        goals.peripherals[SLOT] = want;
        self.shadow.set_goals(now_ms(), goals);
        self.show_pm5();
    }

    fn show_pm5(&self) {
        let Some(want) = self.shadow.goals().peripherals[SLOT] else {
            return self.uart.write_line(
                "[pm5] none chosen; `ble pm5 <address> (random)` connects until reset",
            );
        };
        self.uart.write_str("[pm5] ");
        write_address(self.uart, bluenrg2::Address { kind: want.peer.kind, addr: want.peer.addr });
        self.uart.write_line("");
        if let Some(peer) = status(self.shadow.state(), self.shadow.now()).peers[SLOT] {
            write_peer_line(self.uart, &peer);
        }
    }

    pub(super) fn pm5_notification(&self, link: ConnHandle, bytes: &[u8]) {
        let Some(peer) = self.shadow.state().peers[SLOT] else { return };
        if !matches!(peer.machine.stage, Stage::Live { link: l, .. } if l == link) {
            return;
        }
        let Some(measurement) = Measurement::decode(bytes) else { return };
        STREAM.lock(|s| {
            let mut s = s.borrow_mut();
            let mut stream = s.take().map_or(Stream::EMPTY, |(_, stream)| stream);
            stream.observe(now_ms().0, measurement);
            *s = Maybe::Full((link, stream));
        });
    }
}

//! The PM5's connection and its latest rowing measurements, for the watch's controls and the
//! console alike.

use core::cell::{Cell, RefCell};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;

use wrist_ble::policy::peripheral::Stage;
use wrist_logic::maybe::Maybe;
use wrist_logic::pages::Target;
use wrist_logic::workout::RowerState;
use wrist_ble::profiles::concept2::{Measurement, Sample, Stream};
use wrist_ble::{ConnHandle, PeerAddr};

use super::{now_ms, retried, write_address, write_sought, Hr, Link, Said, Shadow, Uart};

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
    let was = SHOWN.lock(|s| s.replace(next));
    if (was == RowerState::Unselected) != (next == RowerState::Unselected) {
        // Not the workout page's alone: [`crate::workout::rower_chosen`].
        crate::wake_display();
    } else if was != next {
        crate::redraw(wrist_logic::pages::Page::Workout);
    }
}

pub(super) fn publish(status: &super::CoreStatus, at_ms: u64) {
    let peer = status.peers[SLOT];
    let stopped = peer.is_some_and(|p| p.state.stopped());
    show(RowerState::of(peer.is_some(), !status.radio_down(), stopped).fresh(sample(at_ms).is_some()));
}

/// Select on a stopped rower: whether its retry was asked for.
pub(crate) fn retry() -> bool {
    super::REQUESTS.try_send(super::Request::Pm5(Hr::Retry)).is_ok()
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

/// `ble pm5`: the PM5 chosen, let go, tried again, or shown.
pub(super) fn request(shadow: &mut Shadow<Said>, uart: Uart, request: Hr) {
    let want = match request {
        Hr::Show => return show_pm5(shadow, uart),
        Hr::Retry => {
            let now = now_ms();
            retried(now, SLOT);
            if shadow.retry(now, SLOT) {
                show(RowerState::Connecting);
            } else {
                uart.write_line("[pm5] nothing to retry");
            }
            return show_pm5(shadow, uart);
        }
        Hr::Off => None,
        Hr::Want(a, _) => Some(Target::Rower.want(PeerAddr { kind: a.kind, addr: a.addr })),
    };
    if Target::Rower.kept_by(crate::workout::recording()) && shadow.goals().peripherals[SLOT].map(|w| w.peer) != want.map(|w| w.peer) {
        return uart.write_line("[pm5] not changed: a row is being recorded (`workout stop` ends it)");
    }
    if let Hr::Want(a, name) = request {
        super::picker::chose(SLOT, a, name);
    }
    show(if want.is_some() { RowerState::Connecting } else { RowerState::Unselected });
    clear();
    shadow.choose(now_ms(), SLOT, want, |at| retried(at, SLOT));
    show_pm5(shadow, uart);
}

fn show_pm5(shadow: &Shadow<Said>, uart: Uart) {
    let Some(want) = shadow.goals().peripherals[SLOT] else {
        return uart.write_line(
            "[pm5] none chosen; `ble pm5 <address> (random)` connects until reset",
        );
    };
    uart.write_str("[pm5] ");
    write_address(uart, bluenrg2::Address { kind: want.peer.kind, addr: want.peer.addr });
    uart.write_line("");
    write_sought(shadow, uart, SLOT);
}

impl Link<'_> {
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

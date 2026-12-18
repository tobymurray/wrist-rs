//! The PM5's connection and its latest rowing measurements, for the watch's controls and the
//! console alike.

use core::cell::{Cell, RefCell};
use core::fmt::Write;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;

use wrist_ble::policy::goals::Want;
use wrist_ble::policy::peripheral::Stage;
use wrist_ble::policy::profile::{Kind, CONCEPT2};
use wrist_ble::policy::status::{status, PeerState, RadioStatus};
use wrist_logic::workout::RowerState;
use wrist_ble::profiles::concept2::{Measurement, Sample, Stream};
use wrist_ble::{ConnHandle, PeerAddr};

use super::{
    console, now_ms, trace, write_address, write_hex, write_peer_line, Hr, Link, StrapAddress,
    Text, Uart,
};

/// The goals' peripheral slot the PM5 is wanted in.
const SLOT: usize = super::picker::slot(wrist_logic::pages::Target::Rower);
static SHOWN: Mutex<CriticalSectionRawMutex, Cell<RowerState>> = Mutex::new(Cell::new(RowerState::Unselected));
static STREAM: Mutex<CriticalSectionRawMutex, RefCell<(Option<ConnHandle>, Stream)>> =
    Mutex::new(RefCell::new((None, Stream::EMPTY)));

pub(crate) fn sample(now_ms: u64) -> Option<Sample> {
    STREAM.lock(|s| s.borrow().1.sample(now_ms))
}

pub(crate) fn state(at_ms: u64) -> RowerState {
    match SHOWN.lock(Cell::get) {
        RowerState::Connected if sample(at_ms).is_none() => RowerState::Connecting,
        state => state,
    }
}

fn show(next: RowerState) {
    if SHOWN.lock(|s| s.replace(next)) != next {
        crate::redraw(wrist_logic::pages::Page::Workout);
    }
}

pub(super) fn publish(status: &super::CoreStatus, at_ms: u64) {
    let peer = status.peers.iter().flatten().find(|p| p.kind == Kind::Concept2 && p.state != PeerState::Off && status.radio != RadioStatus::Off);
    let stopped = peer.is_some_and(|p| matches!(p.state, PeerState::Stopped(_) | PeerState::Incompatible));
    show(RowerState::of(peer.is_some(), stopped, sample(at_ms).is_some()));
}

pub(crate) fn retry() -> bool {
    if super::REQUESTS.try_send(super::Request::Pm5(Hr::Retry)).is_err() { return false; }
    show(RowerState::Connecting);
    true
}

pub(super) fn clear() {
    STREAM.lock(|s| *s.borrow_mut() = (None, Stream::EMPTY));
}

pub(super) fn off() {
    clear();
    show(RowerState::Unselected);
}

pub(super) fn disconnected(link: ConnHandle) {
    STREAM.lock(|s| {
        let mut s = s.borrow_mut();
        if s.0 == Some(link) {
            *s = (None, Stream::EMPTY);
        }
    });
}

pub(super) fn parse(args: &[u8], uart: Uart) -> Option<Hr> {
    Some(match args.trim_ascii() {
        b"" => Hr::Show,
        b"off" => Hr::Off,
        b"retry" => Hr::Retry,
        rest => {
            if let Ok(address) = core::str::from_utf8(rest)
                .map_err(|_| StrapAddress::Unreadable)
                .and_then(console::parse_strap)
            {
                Hr::Want(address)
            } else {
                uart.write_line(
                    "[pm5] usage: ble pm5 [<address> (random)|<address> (public)|off|retry]",
                );
                return None;
            }
        }
    })
}

impl Link<'_> {
    pub(super) fn pm5_request(&mut self, request: Hr) {
        let want = match request {
            Hr::Show => return self.show_pm5(),
            Hr::Retry => {
                if self.shadow.goals().peripherals[SLOT].is_some() { show(RowerState::Connecting); }
                trace::packet(trace::Dir::PeerRetry, &[u8::try_from(SLOT).unwrap_or(u8::MAX)]);
                self.shadow.retry(now_ms(), SLOT);
                return self.show_pm5();
            }
            Hr::Off => None,
            Hr::Want(a) => Some(Want {
                profile: &CONCEPT2,
                peer: PeerAddr { kind: a.kind, addr: a.addr },
                priority: 1,
            }),
        };
        let mut goals = self.shadow.goals();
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
        if peer.want.profile.kind != Kind::Concept2
            || !matches!(peer.machine.stage, Stage::Live { link: l, .. } if l == link)
        {
            return;
        }
        let Some(measurement) = Measurement::decode(bytes) else { return };
        STREAM.lock(|s| {
            let mut s = s.borrow_mut();
            s.0 = Some(link);
            s.1.observe(now_ms().0, measurement);
        });
        let mut text = Text(self.uart);
        match measurement {
            Measurement::Status { elapsed_cs, distance_dm, workout_state, rowing_state, drag } => {
                let _ = write!(text, "[pm5] time {}.{:02} s distance {}.{} m workout {workout_state} rowing {rowing_state} drag {drag}", elapsed_cs / 100, elapsed_cs % 100, distance_dm / 10, distance_dm % 10);
            }
            Measurement::Pace {
                elapsed_cs,
                speed_mm_s,
                strokes_min,
                heart_rate,
                pace_cs,
                average_watts,
            } => {
                let _ = write!(text, "[pm5] at {}.{:02} s stroke rate {strokes_min}/min pace {}.{:02} s/500m speed {speed_mm_s} mm/s average {average_watts} W HR {heart_rate:?}", elapsed_cs / 100, elapsed_cs % 100, pace_cs / 100, pace_cs % 100);
            }
            Measurement::Stroke { elapsed_cs, watts, count } => {
                let _ = write!(
                    text,
                    "[pm5] at {}.{:02} s stroke {count} power {watts} W",
                    elapsed_cs / 100,
                    elapsed_cs % 100
                );
            }
        }
        self.uart.write_str(" raw ");
        write_hex(self.uart, bytes);
        self.uart.write_line("");
    }
}

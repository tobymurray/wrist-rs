//! The core's invariants, checked against the fake's truth after every step.

use std::collections::VecDeque;
use std::mem::{discriminant, Discriminant};

use wrist_ble::{Admits, AdvParams, ConnHandle, Instant, Millis, Op, OpKind, Reason};
use wrist_ble::policy::chip::Chip;
use wrist_ble::policy::engine::Core;
use wrist_ble::policy::invariants::{COMMANDS_PER_MINUTE, CONVERGE_AFTER, REACHABLE_GAP, REACHABLE_SHARE_PERCENT, REACHABLE_WINDOW, STATUS_WITHIN};
use wrist_ble::policy::peripheral::Stage;
use wrist_ble::policy::phone::SETTLE;
use wrist_ble::policy::plan::PlanHealth;
use wrist_ble::policy::status::{status, PhoneStatus};
use wrist_ble::policy::{Peer, State};

use crate::fake::{Fake, Note};

/// How often the status is sampled between steps.
const SAMPLE: Millis = Millis(100);

#[derive(Default)]
pub struct Checks {
    notes: usize,
    /// Planned gaps in advertising: when each began and ended.
    gaps: VecDeque<(Instant, Option<Instant>)>,
    commands: VecDeque<Instant>,
    /// The operation the core named its phone link's own, uncounted.
    own: Option<Op>,
    /// Since when the status has contradicted the truth, by what it claims.
    wrong_since: Option<(Instant, &'static str)>,
    disturbed: Instant,
    /// The advertising last planned, and when a plan last changed it.
    planned: Option<(Option<AdvParams>, Instant)>,
    /// The phones' links on air, and when each came up.
    phones: Vec<(ConnHandle, Instant)>,
    /// The state as the last step left it, and when.
    before: Option<(State, Instant)>,
}

fn class(s: PhoneStatus) -> Discriminant<PhoneStatus> {
    discriminant(&s)
}

impl Checks {
    /// The core's next operation is its phone link's own ([`wrist_ble::policy::engine::Outputs::own`]).
    pub fn own(&mut self, op: Op) {
        self.own = Some(op);
    }

    /// The operations counted against I2 within the minute ending at `now`.
    #[must_use]
    pub fn commands_within(&self, now: Instant) -> usize {
        self.commands.iter().filter(|&&t| now.since(t) < Millis::mins(1)).count()
    }

    /// Something outside the core changed what it should be doing.
    pub fn disturbed(&mut self, now: Instant) {
        self.disturbed = now;
    }

    /// # Errors
    ///
    /// The status changed class more than a second before the core ran again.
    pub fn before(&mut self, state: &State, now: Instant) -> Result<(), String> {
        if let Some((before, at)) = self.before {
            // Truthful status: between steps the state holds still, so the status may only change
            // class in the last second before the step that follows.
            let first = class(status(&before, at).phone);
            let samples = now.since(at).0.div_ceil(SAMPLE.0);
            if let Some(t) = (1..samples).map(|k| at + Millis(k * SAMPLE.0)).find(|&t| class(status(&before, t).phone) != first) {
                if now.since(t) > STATUS_WITHIN {
                    return Err(format!("truthful status: it became {:?} at {t:?} and the core next ran at {now:?}", status(&before, t).phone));
                }
            }
        }
        self.before = Some((*state, now));
        Ok(())
    }

    /// # Errors
    ///
    /// The invariant broken.
    pub fn after(&mut self, core: &Core<'_>, fake: &Fake, now: Instant) -> Result<(), String> {
        self.before = Some((core.state, now));
        for &(at, note) in &fake.notes[self.notes..] {
            match note {
                Note::Submitted { op, accepted } => {
                    if !matches!(op.kind(), OpKind::Notify | OpKind::Read | OpKind::Write) {
                        if self.own == Some(op) {
                            self.own = None;
                        } else {
                            self.commands.push_back(at);
                        }
                    }
                    let directed = matches!(op, Op::Advertise(Some(AdvParams { admits: Some(Admits::One(_)), .. })));
                    if directed && fake.phone_links().next().is_some() {
                        return Err(format!("{op:?} beside a phone's link, which it may end"));
                    }
                    let spared = |p: &Peer| match p.machine.stage {
                        Stage::Stopped(_) => true,
                        Stage::Live { .. } => !core.goals().workout,
                        _ => false,
                    };
                    // The state is as the answer left it: a refusal may restart the chip.
                    if directed && accepted && (fake.activities().initiating.is_some() || !core.state.peers.iter().flatten().all(spared)) {
                        return Err(format!("{op:?} beside a peripheral that is sought, set up or let go, or recorded from"));
                    }
                    let central = matches!(op, Op::Connect(..) | Op::Scan(Some(_)));
                    if central && self.phones.iter().any(|&(_, up)| at.since(up) < SETTLE) {
                        return Err(format!("phone first: {op:?} within the settle window"));
                    }
                }
                Note::CrossedEncryption(l) => return Err(format!("security order: a procedure crossed encryption on {l:?}")),
                Note::CentralInUpdate(l) => return Err(format!("phone first: a central start during the update on {l:?}")),
                Note::LinkDown { reason, .. } if reason == Reason::CONN_TERMINATED_DUE_TO_MIC_FAILURE => return Err("security order: MIC failure".into()),
                Note::LinkDown { reason, .. } if reason == Reason::INSTANT_PASSED => return Err("phone first: instant passed".into()),
                Note::LinkDown { link, .. } => self.phones.retain(|&(l, _)| l != link),
                _ => {}
            }
        }
        self.notes = fake.notes.len();
        while self.commands.front().is_some_and(|&t| now.since(t) >= Millis::mins(1)) {
            self.commands.pop_front();
        }
        if self.commands.len() > COMMANDS_PER_MINUTE as usize {
            return Err(format!("bounded effort: {} commands in a minute", self.commands.len()));
        }
        let up = |l| self.phones.iter().find(|&&(held, _)| held == l).map_or(now, |&(_, up)| up);
        self.phones = fake.phone_links().map(|(l, _)| (l, up(l))).collect();
        if let Some(p) = core.pending().into_iter().chain(core.passed()).find(|p| now > p.deadline + Millis(1_000)) {
            return Err(format!("nothing silent: {:?} past its deadline", p.op));
        }
        self.reachable(core, fake, now)?;
        self.converges(core, fake, now)?;
        self.truthful(core, fake, now)
    }

    /// With the radio on, ready and wanted discoverable, no phone link, and someone to admit, the
    /// watch advertises, but for short planned gaps.
    fn reachable(&mut self, core: &Core<'_>, fake: &Fake, now: Instant) -> Result<(), String> {
        let g = core.goals();
        let admits = core.state.pairing.admits(now).is_some();
        let owed = g.radio_on && g.phone.discoverable && admits && fake.ready() && fake.phone_link().is_none() && core.state.plan == PlanHealth::Ok;
        let gap = owed && fake.advertising().is_none();
        let open = matches!(self.gaps.back(), Some((_, None)));
        if gap && !open {
            self.gaps.push_back((now, None));
        }
        if !gap && open {
            if let Some(last) = self.gaps.back_mut() {
                last.1 = Some(now);
            }
        }
        while self.gaps.front().is_some_and(|(_, end)| end.is_some_and(|e| now.since(e) >= REACHABLE_WINDOW)) {
            self.gaps.pop_front();
        }
        let len = |(s, e): &(Instant, Option<Instant>)| e.unwrap_or(now).since(*s);
        if let Some(g) = self.gaps.iter().find(|g| len(g) > REACHABLE_GAP) {
            return Err(format!("reachable: a gap of {:?} from {:?}", len(g), g.0));
        }
        let total: u32 = self.gaps.iter().map(|g| len(g).0).sum();
        if total > REACHABLE_WINDOW.0 * REACHABLE_SHARE_PERCENT / 100 {
            return Err(format!("reachable: {total} ms of gaps in a minute"));
        }
        Ok(())
    }

    /// Left alone, the radio reaches the plan, and the core knows it.
    fn converges(&mut self, core: &Core<'_>, fake: &Fake, now: Instant) -> Result<(), String> {
        let planned = core.target().activities.advertising;
        let replanned = self.planned.map_or(Instant(0), |(was, at)| if was == planned { at } else { now });
        self.planned = Some((planned, replanned));
        let still = now.since(self.disturbed.max(core.settled_since).max(replanned));
        if still < CONVERGE_AFTER || !fake.ready() || core.state.plan != PlanHealth::Ok {
            return Ok(());
        }
        let observed = core.state.radio.advertising;
        let truth = fake.activities().advertising;
        if planned != observed || observed != truth {
            return Err(format!("converges: planned {planned:?}, the core sees {observed:?}, the radio runs {truth:?}"));
        }
        Ok(())
    }

    /// What the status claims of the phone holds on air, within a second.
    fn truthful(&mut self, core: &Core<'_>, fake: &Fake, now: Instant) -> Result<(), String> {
        let s = status(&core.state, now);
        let wrong = match s.phone {
            PhoneStatus::Connected if !fake.phone_links().any(|(_, enc)| enc) => Some("connected"),
            PhoneStatus::Securing | PhoneStatus::Unsecured { .. } | PhoneStatus::Pairing { .. } if fake.phone_link().is_none() => Some("a phone link"),
            PhoneStatus::Discoverable { interval_ms: Some(_) } if fake.advertising().is_none() || fake.phone_link().is_some() => Some("discoverable"),
            PhoneStatus::Unreachable { .. } if matches!(core.state.chip.state, Chip::Ready(_)) && (fake.advertising().is_some() || fake.phone_link().is_some()) => {
                Some("unreachable")
            }
            _ => None,
        };
        match (wrong, self.wrong_since) {
            (None, _) => self.wrong_since = None,
            (Some(w), Some((since, was))) if w == was => {
                if now.since(since) > STATUS_WITHIN {
                    return Err(format!("truthful status: {w} for {:?} against the truth", now.since(since)));
                }
            }
            (Some(w), _) => self.wrong_since = Some((now, w)),
        }
        Ok(())
    }
}

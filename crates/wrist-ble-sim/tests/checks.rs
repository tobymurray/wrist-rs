//! Each check fails when the truth is broken behind the core's back.

use wrist_ble::{Admits, AdvParams, ConnParams, Instant, Millis, Op, OpId, ScanParams, Reason};
use wrist_ble::policy::chip::Chip;
use wrist_ble::policy::engine::{Core, Input};
use wrist_ble::policy::goals::{Goals, Power, Want};
use wrist_ble::policy::invariants::{COMMANDS_PER_MINUTE, CONVERGE_AFTER, REACHABLE_GAP, REACHABLE_SHARE_PERCENT, REACHABLE_WINDOW, STATUS_WITHIN};
use wrist_ble::policy::phone::{self, Security, SETTLE};
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::policy::State;
use wrist_ble_sim::checks::Checks;
use wrist_ble_sim::fake::{Fake, Note};
use wrist_bluenrg2::INFO;
use wrist_bluenrg2::shadow::menu::MENU;
use wrist_ble_sim::peers::{Os, Phone, Sensor};
use wrist_ble_sim::sim::{on, Sim};
use wrist_bluenrg2::{Scheduler, CAPABILITIES};

fn noted(note: Note) {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.notes.push((s.now, note));
    s.run_for(Millis(100));
}

/// Runs in steps of 10 ms until the phone's link is up, failing if a minute of steps does not
/// bring it up.
fn linked(s: &mut Sim) {
    for _ in 0..6_000 {
        if s.fake.phone_link().is_some() {
            return;
        }
        s.run_for(Millis(10));
    }
    panic!("the phone never connected\n{}", s.report());
}

fn phone_up() -> Sim {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.phone_arrives(Phone::new(Os::Linux, 1));
    s.run_for(Millis::secs(5));
    s
}

#[test]
#[should_panic(expected = "security order: a procedure crossed encryption")]
fn a_procedure_across_encryption() {
    let s = phone_up();
    let l = s.fake.phone_link().unwrap().0;
    noted(Note::CrossedEncryption(l));
}

#[test]
#[should_panic(expected = "phone first: a central start during the update")]
fn a_central_start_during_an_update() {
    let s = phone_up();
    noted(Note::CentralInUpdate(s.fake.phone_link().unwrap().0));
}

#[test]
#[should_panic(expected = "security order: MIC failure")]
fn a_mic_failure() {
    let s = phone_up();
    noted(Note::LinkDown { link: s.fake.phone_link().unwrap().0, reason: Reason::CONN_TERMINATED_DUE_TO_MIC_FAILURE });
}

#[test]
#[should_panic(expected = "phone first: instant passed")]
fn an_instant_passed() {
    let s = phone_up();
    noted(Note::LinkDown { link: s.fake.phone_link().unwrap().0, reason: Reason::INSTANT_PASSED });
}

#[test]
#[should_panic(expected = "bounded effort")]
fn too_many_commands() {
    let mut s = Sim::started(1, on(Power::Battery));
    for _ in 0..=60 {
        s.fake.notes.push((s.now, Note::Submitted { op: Op::Advertise(None), accepted: true }));
    }
    s.run_for(Millis(100));
}

#[test]
#[should_panic(expected = "phone first: Scan")]
fn a_scan_as_the_phone_connects() {
    let mut s = phone_up();
    s.fake.phone_leaves(0);
    s.run_for(Millis::secs(3));
    s.fake.phone_arrives(Phone::new(Os::Linux, 1));
    linked(&mut s);
    let scan = ScanParams { duty: wrist_ble::ScanDuty::new(160, 32).unwrap(), active: false, duration: Millis::secs(10) };
    s.fake.notes.push((s.now, Note::Submitted { op: Op::Scan(Some(scan)), accepted: true }));
    s.run_for(Millis(10));
}

#[test]
#[should_panic(expected = "reachable: a gap")]
fn advertising_stopped() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.submit(Op::Advertise(None)).unwrap();
    s.run_for(Millis::secs(5));
}

#[test]
#[should_panic(expected = "truthful status: discoverable")]
fn advertising_stopped_while_the_status_says_discoverable() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.submit(Op::Advertise(None)).unwrap();
    for _ in 0..50 {
        s.run_for(Millis(100));
    }
}

#[test]
#[should_panic(expected = "converges")]
fn advertising_retimed() {
    let mut s = Sim::started(1, on(Power::Battery));
    let fast = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(wrist_ble::Admits::Anyone) };
    // The chip takes a new interval only after a stop (HARDWARE.md).
    s.fake.submit(Op::Advertise(None)).unwrap();
    s.fake.submit(Op::Advertise(Some(fast))).unwrap();
    s.run_for(Millis::secs(20));
}

const MS: Millis = Millis(1);

fn scan() -> Op {
    Op::Scan(Some(ScanParams { duty: wrist_ble::ScanDuty::new(160, 32).unwrap(), active: false, duration: Millis::secs(10) }))
}

/// A started watch, advertising, with checks of its own that the test calls at times it picks.
struct Bench {
    s: Sim,
    c: Checks,
    /// The advertising on air, and as the core sees it.
    air: AdvParams,
    seen: AdvParams,
}

impl Bench {
    fn new() -> Self {
        let s = Sim::started(1, on(Power::Battery));
        let air = s.fake.advertising().unwrap();
        let seen = s.core.state.radio.advertising.unwrap();
        Self { s, c: Checks::default(), air, seen }
    }

    fn at(&self, ms: u32) -> Instant {
        self.s.now + Millis(ms)
    }

    fn check(&mut self, t: Instant) -> Result<(), String> {
        self.c.after(&self.s.core, &self.s.fake, t)
    }

    /// Advertising stops on air and in the core's view, as for a planned gap.
    fn silence(&mut self, t: Instant) {
        self.s.fake.submit(Op::Advertise(None)).unwrap();
        self.s.core.state.radio.advertising = None;
        self.s.core.state.silent_since = t;
        self.c.disturbed(t);
    }

    fn resume(&mut self, t: Instant) {
        self.s.fake.submit(Op::Advertise(Some(self.air))).unwrap();
        self.s.core.state.radio.advertising = Some(self.seen);
        self.c.disturbed(t);
    }

    /// A gap from `from` for `len`, checked as it opens and as it closes.
    fn gap(&mut self, from: Instant, len: Millis) -> Result<(), String> {
        self.silence(from);
        self.check(from)?;
        self.resume(from + len);
        self.check(from + len)
    }
}

/// The state of a ready chip with no phone and no advertising since `silent_since`.
fn silent(silent_since: Instant) -> State {
    let mut s = State::OFF;
    s.chip.state = Chip::Ready(INFO);
    s.phones = phone::Phones::OFF.step(Instant(0), phone::Event::RadioOn).0;
    s.silent_since = silent_since;
    s
}

/// The status of [`silent`] turns from discoverable to unreachable at this instant.
fn turns(silent_since: Instant) -> Instant {
    silent_since + REACHABLE_GAP + MS
}

#[test]
fn the_status_may_change_class_a_second_before_the_core_runs() {
    let mut c = Checks::default();
    let st = silent(Instant(0));
    c.before(&st, turns(Instant(0)) - Millis::secs(1)).unwrap();
    c.before(&st, turns(Instant(0)) + STATUS_WITHIN).unwrap();
}

#[test]
fn the_status_may_not_change_class_more_than_a_second_before_the_core_runs() {
    let mut c = Checks::default();
    let st = silent(Instant(0));
    c.before(&st, turns(Instant(0)) - Millis::secs(1)).unwrap();
    let e = c.before(&st, turns(Instant(0)) + STATUS_WITHIN + MS).unwrap_err();
    assert!(e.starts_with("truthful status: it became Unreachable"), "{e}");
}

#[test]
fn a_status_that_holds_its_class_may_wait_any_time_for_the_core() {
    let mut c = Checks::default();
    let mut st = silent(Instant(0));
    st.radio.advertising = Some(AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(wrist_ble::Admits::Anyone) });
    c.before(&st, Instant(0)).unwrap();
    c.before(&st, Instant(0) + Millis::mins(60)).unwrap();
}

/// The phone's link comes up at `up` in the checks' view, then the watch starts a scan at `scan_at`.
fn scan_after_the_phone(up: Instant, scan_at: Instant) -> Result<(), String> {
    let mut s = phone_up();
    let mut c = Checks::default();
    c.after(&s.core, &s.fake, up)?;
    s.fake.notes.push((scan_at, Note::Submitted { op: scan(), accepted: true }));
    c.after(&s.core, &s.fake, scan_at)
}

#[test]
fn a_central_start_may_come_once_the_phone_has_settled() {
    let up = phone_up().now;
    scan_after_the_phone(up, up + SETTLE).unwrap();
}

#[test]
fn a_central_start_may_not_come_before_the_phone_has_settled() {
    let up = phone_up().now;
    let e = scan_after_the_phone(up, up + SETTLE - MS).unwrap_err();
    assert!(e.starts_with("phone first: Scan"), "{e}");
}

/// A second phone comes and goes beside the first, whose link came up `held` before the second's in
/// the checks' view, and the watch starts a scan as the second's ends.
fn scan_after_a_second_phone(held: Millis) -> Result<(), String> {
    let mut s = phone_up();
    let mut c = Checks::default();
    let up = s.now;
    c.after(&s.core, &s.fake, up)?;
    let second = s.fake.phone_joins(Phone::new(Os::Android, 2));
    s.run_for(Millis::secs(1));
    assert_eq!(s.fake.phone_links().count(), 2);
    c.after(&s.core, &s.fake, up + held)?;
    s.fake.phone_leaves(second);
    s.run_for(Millis(100));
    assert_eq!(s.fake.phone_links().count(), 1);
    s.fake.notes.push((up + held + MS, Note::Submitted { op: scan(), accepted: true }));
    c.after(&s.core, &s.fake, up + held + MS)
}

#[test]
fn a_phone_that_left_has_no_settling_left_to_wait_for() {
    scan_after_a_second_phone(SETTLE).unwrap();
}

#[test]
fn a_phone_that_stays_settles_whoever_leaves() {
    let e = scan_after_a_second_phone(Millis(SETTLE.0 - 2)).unwrap_err();
    assert!(e.starts_with("phone first: Scan"), "{e}");
}

fn directed() -> Op {
    Op::Advertise(Some(AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(Admits::One(Sensor::strap(1).addr)) }))
}

/// Directed advertising, taken or refused, checked against `s`.
fn directed_beside(s: &mut Sim, accepted: bool) -> Result<(), String> {
    s.fake.notes.push((s.now, Note::Submitted { op: directed(), accepted }));
    Checks::default().after(&s.core, &s.fake, s.now)
}

#[test]
fn directed_advertising_may_not_start_while_a_peripheral_waits_to_be_sought_again() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.goals(Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: Sensor::strap(1).addr, priority: 0 }), None, None], ..on(Power::Battery) });
    let between = (0..6_000).any(|_| {
        s.run_for(Millis(10));
        s.core.state.peers[0].is_some() && s.fake.activities().initiating.is_none()
    });
    assert!(between);
    directed_beside(&mut s, false).unwrap();
    let e = directed_beside(&mut s, true).unwrap_err();
    assert!(e.contains("beside a peripheral"), "{e}");
}

/// The chip still connecting to a peripheral the core holds no more.
#[test]
fn directed_advertising_may_not_start_beside_a_connection_attempt() {
    let mut s = Sim::started(1, on(Power::Battery));
    directed_beside(&mut s, true).unwrap();
    s.fake.submit(Op::Advertise(None)).unwrap();
    s.fake.submit(Op::Connect(Sensor::strap(1).addr, ConnParams::new(40, 40, 0, 400, 4).unwrap())).unwrap();
    assert!(s.core.state.peers.iter().all(Option::is_none));
    let e = directed_beside(&mut s, true).unwrap_err();
    assert!(e.contains("beside a peripheral"), "{e}");
}

/// Checks at `t`, once every note so far is a minute old, after `n` commands at `t`.
fn commands(n: u32) -> Result<(), String> {
    let mut b = Bench::new();
    let t = b.at(0) + Millis::mins(1);
    b.check(t)?;
    for _ in 0..n {
        b.s.fake.notes.push((t, Note::Submitted { op: Op::Advertise(None), accepted: true }));
    }
    b.check(t)
}

#[test]
fn the_commands_a_minute_may_reach_the_limit() {
    commands(COMMANDS_PER_MINUTE).unwrap();
}

#[test]
fn the_commands_a_minute_may_not_pass_the_limit() {
    let e = commands(COMMANDS_PER_MINUTE + 1).unwrap_err();
    assert_eq!(e, format!("bounded effort: {} commands in a minute", COMMANDS_PER_MINUTE + 1));
}

/// Advertising started with no phone link ending before it is the minute's.
#[test]
fn advertising_started_with_no_link_ended_counts() {
    let mut b = Bench::new();
    let t = b.at(0) + Millis::mins(1);
    b.check(t).unwrap();
    let adv = b.air;
    for _ in 0..=COMMANDS_PER_MINUTE {
        b.s.fake.notes.push((t, Note::Submitted { op: Op::Advertise(Some(adv)), accepted: true }));
    }
    let e = b.check(t).unwrap_err();
    assert_eq!(e, format!("bounded effort: {} commands in a minute", COMMANDS_PER_MINUTE + 1));
}

/// Checks at `t`, once every note so far is a minute old, after `asked` of the operation the core
/// named its phone link's own; then checks again after `then` other commands.
fn commands_after_its_own(own: Op, asked: u32, then: u32) -> Result<(), String> {
    let mut b = Bench::new();
    let t = b.at(0) + Millis::mins(1);
    b.check(t)?;
    b.c.own(own);
    for (n, op) in [(asked, own), (then, Op::Advertise(None))] {
        for _ in 0..n {
            b.s.fake.notes.push((t, Note::Submitted { op, accepted: true }));
        }
        b.check(t)?;
    }
    Ok(())
}

fn ask() -> Op {
    Op::UpdateParams(wrist_ble::ConnHandle::new(0x801), ConnParams::new(24, 24, 0, 400, 4).unwrap())
}

#[test]
fn a_phone_links_own_commands_are_not_the_minutes() {
    commands_after_its_own(ask(), 1, COMMANDS_PER_MINUTE).unwrap();
    let advertise = Op::Advertise(Some(AdvParams { interval: wrist_ble::AdvInterval::new(1592, 1592).unwrap(), admits: Some(wrist_ble::Admits::Anyone) }));
    commands_after_its_own(advertise, 1, COMMANDS_PER_MINUTE).unwrap();
}

#[test]
fn commands_past_a_phone_links_own_count() {
    let e = commands_after_its_own(ask(), 1, COMMANDS_PER_MINUTE + 1).unwrap_err();
    assert_eq!(e, format!("bounded effort: {} commands in a minute", COMMANDS_PER_MINUTE + 1));
}

#[test]
fn a_phone_links_own_commands_are_given_once() {
    let e = commands_after_its_own(ask(), 2, COMMANDS_PER_MINUTE).unwrap_err();
    assert_eq!(e, format!("bounded effort: {} commands in a minute", COMMANDS_PER_MINUTE + 1));
}

/// A phone link coming and going on air makes nothing its own: only the core names it.
#[test]
fn a_phone_link_on_air_makes_nothing_its_own() {
    let mut b = Bench::new();
    let t = b.at(0) + Millis::mins(1);
    b.check(t).unwrap();
    let i = b.s.fake.phone_arrives(Phone::new(Os::Mac, 1));
    while b.s.fake.phone_link().is_none() {
        let next = b.s.fake.next_at().expect("the phone connects");
        b.s.fake.advance(next);
    }
    let link = b.s.fake.phone_link().unwrap().0;
    let t = t.max(b.s.fake.now());
    b.c.disturbed(t);
    b.check(t).unwrap();
    b.s.fake.phone_leaves(i);
    while b.s.fake.phone_link().is_some() {
        let next = b.s.fake.next_at().expect("the phone leaves");
        b.s.fake.advance(next);
    }
    let t = t.max(b.s.fake.now());
    b.c.disturbed(t);
    let advertise = Op::Advertise(Some(AdvParams { interval: wrist_ble::AdvInterval::new(1592, 1592).unwrap(), admits: Some(wrist_ble::Admits::Anyone) }));
    for op in [Op::UpdateParams(link, ConnParams::new(24, 24, 0, 400, 4).unwrap()), advertise].into_iter().chain([Op::Advertise(None); COMMANDS_PER_MINUTE as usize - 1]) {
        b.s.fake.notes.push((t, Note::Submitted { op, accepted: true }));
    }
    assert_eq!(b.check(t).unwrap_err(), format!("bounded effort: {} commands in a minute", COMMANDS_PER_MINUTE + 1));
}

/// The checks and the watch's tally leave out the same asks, so they count alike: phones that fit
/// the ask and phones that don't, reconnecting, a link coming or going in events lost, and the
/// power changing under them.
#[test]
fn checks_and_tally_count_the_same_operations() {
    for (seed, os) in [(1, Os::Mac), (2, Os::Linux), (3, Os::Android), (4, Os::Android17)] {
        let mut s = Sim::started(seed, on(Power::Cable));
        for n in 0..12 {
            if n % 4 == 1 {
                s.fake.lose_events(2);
            }
            let i = s.fake.phone_arrives(Phone { console: false, ..Phone::new(os, 1) });
            for _ in 0..300 {
                s.run_for(Millis(10));
                assert_eq!(s.checks.commands_within(s.now), s.core.tally.commands_within(s.now) as usize, "{os:?} {n}\n{}", s.report());
            }
            s.power(if n % 3 == 0 { Power::Battery } else { Power::Cable });
            s.run_for(Millis(500));
            if n % 4 == 2 {
                s.fake.lose_events(1);
            }
            s.fake.phone_leaves(i);
            for _ in 0..100 {
                s.run_for(Millis(10));
                assert_eq!(s.checks.commands_within(s.now), s.core.tally.commands_within(s.now) as usize, "{os:?} {n}\n{}", s.report());
            }
        }
    }
}

#[test]
fn a_command_a_minute_old_no_longer_counts() {
    let mut b = Bench::new();
    let t = b.at(0) + Millis::mins(1);
    for _ in 0..COMMANDS_PER_MINUTE {
        b.s.fake.notes.push((t, Note::Submitted { op: Op::Advertise(None), accepted: true }));
    }
    b.check(t).unwrap();
    assert_eq!(b.c.commands_within(t + Millis(59_999)), COMMANDS_PER_MINUTE as usize);
    assert_eq!(b.c.commands_within(t + Millis::mins(1)), 0);
    b.s.fake.notes.push((t + Millis::mins(1), Note::Submitted { op: Op::Advertise(None), accepted: true }));
    b.check(t + Millis::mins(1)).unwrap();
}

/// A core whose first operation is in flight towards a chip that is off.
fn waiting() -> (Core<'static>, Fake, Instant) {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let now = Instant(0);
    core.step(now, Input::Goals(on(Power::Battery)));
    let up = core.state.chip.starting().expect("a start in flight");
    let mut out = core.step(now, Input::Started(up, Ok(INFO)));
    for _ in 0..10 {
        if out.op.is_some() {
            break;
        }
        out = core.step(now, Input::Tick);
    }
    assert!(out.op.is_some(), "the core asked for nothing");
    core.step(now, Input::Submitted(Ok(OpId(1))));
    let deadline = core.pending().unwrap().deadline;
    (core, Fake::new(1), deadline)
}

#[test]
fn an_operation_may_run_a_second_past_its_deadline() {
    let (core, fake, deadline) = waiting();
    Checks::default().after(&core, &fake, deadline + Millis::secs(1)).unwrap();
}

#[test]
fn an_operation_may_not_run_longer_past_its_deadline() {
    let (core, fake, deadline) = waiting();
    let e = Checks::default().after(&core, &fake, deadline + Millis::secs(1) + MS).unwrap_err();
    assert!(e.starts_with("nothing silent: Advertise"), "{e}");
}

#[test]
fn a_gap_may_last_the_longest_planned() {
    let mut b = Bench::new();
    b.gap(b.at(0), REACHABLE_GAP).unwrap();
}

#[test]
fn a_gap_may_not_outlast_the_longest_planned() {
    let mut b = Bench::new();
    let e = b.gap(b.at(0), REACHABLE_GAP + MS).unwrap_err();
    assert!(e.starts_with("reachable: a gap"), "{e}");
}

/// The share of a window that gaps may take, in ms.
fn share() -> Millis {
    Millis(REACHABLE_WINDOW.0 * REACHABLE_SHARE_PERCENT / 100)
}

#[test]
fn gaps_may_add_up_to_their_share_of_a_minute() {
    let mut b = Bench::new();
    let first = Millis(share().0 / 2);
    b.gap(b.at(0), first).unwrap();
    b.gap(b.at(10_000), Millis(share().0 - first.0)).unwrap();
}

#[test]
fn gaps_may_not_add_up_to_more_than_their_share_of_a_minute() {
    let mut b = Bench::new();
    let first = Millis(share().0 / 2);
    b.gap(b.at(0), first).unwrap();
    let e = b.gap(b.at(10_000), Millis(share().0 - first.0 + 1)).unwrap_err();
    assert_eq!(e, format!("reachable: {} ms of gaps in a minute", share().0 + 1));
}

/// A gap of half the share, then the rest of the share and a ms more in a second gap that ends
/// `since` after the first ended.
fn gaps_apart(since: Millis) -> Result<(), String> {
    let mut b = Bench::new();
    let first = Millis(share().0 / 2);
    let second = Millis(share().0 - first.0 + 1);
    b.gap(b.at(0), first)?;
    let end = b.at(first.0) + since;
    b.gap(Instant(end.0 - u64::from(second.0)), second)
}

#[test]
fn a_gap_counts_while_it_is_less_than_a_window_old() {
    let e = gaps_apart(Millis(REACHABLE_WINDOW.0 - MS.0)).unwrap_err();
    assert!(e.ends_with("ms of gaps in a minute"), "{e}");
}

#[test]
fn a_gap_no_longer_counts_once_it_is_a_window_old() {
    gaps_apart(REACHABLE_WINDOW).unwrap();
}

/// Advertising re-timed on air behind the core's back, checked `still` after the last disturbance.
fn retimed(still: Millis) -> Result<(), String> {
    let mut b = Bench::new();
    let fast = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(wrist_ble::Admits::Anyone) };
    b.s.fake.submit(Op::Advertise(None)).unwrap();
    b.s.fake.submit(Op::Advertise(Some(fast))).unwrap();
    let t = b.at(0);
    b.c.disturbed(t);
    b.check(t + still)
}

#[test]
fn the_radio_need_not_match_the_plan_before_it_has_been_left_alone_long_enough() {
    retimed(Millis(CONVERGE_AFTER.0 - 1)).unwrap();
}

#[test]
fn the_radio_must_match_the_plan_once_it_has_been_left_alone_long_enough() {
    let e = retimed(CONVERGE_AFTER).unwrap_err();
    assert!(e.starts_with("converges"), "{e}");
}

#[test]
fn a_chip_that_is_not_ready_is_not_held_to_the_plan() {
    let mut b = Bench::new();
    b.s.fake.stop();
    let t = b.at(0);
    b.c.disturbed(t);
    b.check(t + CONVERGE_AFTER).unwrap();
}

/// Checks at `t` and once more `wrong_for` later.
fn twice(s: &Sim, t: Instant, wrong_for: Millis) -> Result<(), String> {
    let mut c = Checks::default();
    c.after(&s.core, &s.fake, t)?;
    c.after(&s.core, &s.fake, t + wrong_for)
}

#[test]
fn connected_holds_while_the_link_is_encrypted() {
    let s = phone_up();
    assert_eq!(s.status().phone, wrist_ble::policy::status::PhoneStatus::Connected);
    twice(&s, s.now, Millis::secs(5)).unwrap();
}

#[test]
fn a_wrong_status_may_last_a_second() {
    let mut s = phone_up();
    s.fake.stop();
    twice(&s, s.now, STATUS_WITHIN).unwrap();
}

#[test]
fn connected_with_no_link_on_air_may_not_last_more_than_a_second() {
    let mut s = phone_up();
    s.fake.stop();
    let e = twice(&s, s.now, STATUS_WITHIN + MS).unwrap_err();
    assert!(e.starts_with("truthful status: connected"), "{e}");
}

/// The phone's link, up and encrypted on air, as the core sees it before it is encrypted.
fn securing() -> Sim {
    let mut s = phone_up();
    let now = s.now;
    let phones = s.core.state.phones;
    let (slot, &(mut l)) = phones.slots().next().expect("a phone link");
    l.security = Security::Unsecured;
    l.since = now;
    s.core.state.phones = phones.resumed(slot, l);
    assert_eq!(s.status().phone, wrist_ble::policy::status::PhoneStatus::Securing);
    s
}

#[test]
fn securing_holds_while_the_link_is_up() {
    let s = securing();
    twice(&s, s.now, Millis::secs(2)).unwrap();
}

#[test]
fn securing_with_no_link_on_air_may_not_last_more_than_a_second() {
    let mut s = securing();
    s.fake.stop();
    let e = twice(&s, s.now, STATUS_WITHIN + MS).unwrap_err();
    assert!(e.starts_with("truthful status: a phone link"), "{e}");
}

/// The core sees no advertising for longer than a gap may last, so its status says unreachable.
fn unreachable(b: &mut Bench, t: Instant) {
    b.s.core.state.radio.advertising = None;
    b.s.core.state.silent_since = t - REACHABLE_GAP - Millis::secs(1);
    b.c.disturbed(t);
    assert!(matches!(status_at(&b.s, t), wrist_ble::policy::status::PhoneStatus::Unreachable { .. }));
}

fn status_at(s: &Sim, t: Instant) -> wrist_ble::policy::status::PhoneStatus {
    wrist_ble::policy::status::status(&s.core.state, t).phone
}

#[test]
fn unreachable_holds_while_nothing_is_on_air() {
    let mut b = Bench::new();
    let t = b.at(10_000);
    b.s.fake.submit(Op::Advertise(None)).unwrap();
    unreachable(&mut b, t);
    b.check(t).unwrap();
    b.check(t + Millis::secs(2)).unwrap();
}

#[test]
fn unreachable_while_advertising_may_not_last_more_than_a_second() {
    let mut b = Bench::new();
    let t = b.at(10_000);
    unreachable(&mut b, t);
    b.check(t).unwrap();
    let e = b.check(t + STATUS_WITHIN + MS).unwrap_err();
    assert!(e.starts_with("truthful status: unreachable"), "{e}");
}

#[test]
fn unreachable_while_the_chip_starts_holds_whatever_is_on_air() {
    let mut b = Bench::new();
    let t = b.at(0);
    b.s.core.state.chip.state = Chip::Starting { since: t };
    b.c.disturbed(t);
    b.check(t).unwrap();
    b.check(t + Millis::secs(2)).unwrap();
}

#[test]
fn each_wrong_claim_has_its_own_second() {
    let mut b = Bench::new();
    let t = b.at(10_000);
    b.s.fake.submit(Op::Advertise(None)).unwrap();
    b.c.disturbed(t);
    b.check(t).unwrap();
    let then = t + Millis(STATUS_WITHIN.0 * 9 / 10);
    b.s.fake.submit(Op::Advertise(Some(b.air))).unwrap();
    unreachable(&mut b, then);
    b.check(then).unwrap();
    b.check(then + Millis(STATUS_WITHIN.0 * 9 / 10)).unwrap();
}

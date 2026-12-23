//! The core against the fake chip on virtual time, every step checked.

use std::collections::VecDeque;

use wrist_ble::{Admits, Fault, Instant, Millis, PeerAddr, RadioEvent};
use wrist_ble::policy::chip::{Action, StartId};
use wrist_ble::policy::engine::{Core, Input, Outputs, Tell};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::status::{status, Status};
use wrist_bluenrg2::shadow::phone_link;
use wrist_bluenrg2::{Scheduler, CAPABILITIES};

use crate::checks::Checks;
use crate::fake::Fake;
use wrist_bluenrg2::shadow::menu::MENU;
use wrist_bluenrg2::wake::ble::server::Subscription;

/// Steps at one instant beyond which the core is spinning.
const SPIN: u32 = 200;

/// Lines of trace kept for a failure's report.
const TRACE: usize = 300;

pub struct Sim {
    pub now: Instant,
    pub seed: u64,
    pub core: Core<'static>,
    pub fake: Fake,
    pub checks: Checks,
    /// The console's subscription, followed as the firmware follows it.
    pub console: Subscription,
    /// Everything the core said beyond the status.
    pub tells: Vec<(Instant, Tell)>,
    /// Every snapshot answered with a fault.
    pub snapshots_fail: bool,
    /// Reads of the bonds still to fail.
    pub bond_reads_fail: u32,
    /// The start the fake is booting for: its ready answers the start, as a driver's
    /// `Radio::start` returns it, and any other is a boot nobody asked for.
    starting: Option<StartId>,
    next: Option<Instant>,
    /// The bonds the core was last told, and whom its advertising then admitted.
    bonds: Option<Vec<PeerAddr>>,
    admits: Option<Admits>,
    spins: (Instant, u32),
    trace: VecDeque<String>,
    transfer: bool,
}

/// The radio on, discoverable, on `power`.
#[must_use]
pub fn on(power: Power) -> Goals {
    Goals { radio_on: true, power, phone: PhoneGoal { link: power, ..Goals::OFF.phone }, ..Goals::OFF }
}

impl Sim {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            now: Instant(0),
            seed,
            core: Core::new(&CAPABILITIES, &Scheduler, &MENU),
            fake: Fake::new(seed),
            checks: Checks::default(),
            console: Subscription::default(),
            tells: Vec::new(),
            snapshots_fail: false,
            bond_reads_fail: 0,
            starting: None,
            next: None,
            bonds: None,
            admits: None,
            spins: (Instant(0), 0),
            trace: VecDeque::new(),
            transfer: false,
        }
    }

    /// Started with `goals` and run until the radio has settled.
    #[must_use]
    pub fn started(seed: u64, goals: Goals) -> Self {
        let mut s = Self::new(seed);
        s.goals(goals);
        s.run_for(Millis::secs(2));
        s
    }

    #[must_use]
    pub fn status(&self) -> Status {
        status(&self.core.state, self.now)
    }

    /// The console's status line now.
    #[must_use]
    pub fn line(&self) -> String {
        let mut s = String::new();
        self.status().write_line(&mut s).unwrap_or(());
        s
    }

    pub fn goals(&mut self, g: Goals) {
        self.checks.disturbed(self.now);
        self.feed(Input::Goals(g));
    }

    pub fn power(&mut self, p: Power) {
        self.timing(p, self.transfer);
    }

    pub fn timing(&mut self, power: Power, transfer: bool) {
        self.transfer = transfer;
        let g = *self.core.goals();
        self.goals(Goals { power, phone: PhoneGoal { link: phone_link(power, transfer), ..g.phone }, ..g });
    }

    pub fn input(&mut self, i: Input) {
        self.feed(i);
    }

    pub fn run_for(&mut self, d: Millis) {
        self.run_until(self.now + d);
    }

    pub fn run_until(&mut self, until: Instant) {
        loop {
            self.tell_bonds();
            let core = self.next.filter(|&t| t <= until);
            let fake = self.fake.next_at().filter(|&t| t <= until);
            match (core, fake) {
                (Some(c), f) if f.is_none_or(|f| c < f) => {
                    self.now = self.now.max(c);
                    self.feed(Input::Tick);
                }
                (_, Some(f)) => match self.fake.advance(f) {
                    Some((at, e)) => {
                        self.now = self.now.max(at);
                        if matches!(e, RadioEvent::LinkUp { .. } | RadioEvent::LinkDown { .. } | RadioEvent::ChipReset(_) | RadioEvent::Ready(_) | RadioEvent::EventsLost(_)) {
                            self.checks.disturbed(self.now);
                        }
                        match (e, self.starting.take()) {
                            (RadioEvent::Ready(info), Some(id)) => self.feed(Input::Started(id, Ok(info))),
                            (e, starting) => {
                                self.starting = starting;
                                self.feed(Input::Radio(e));
                                self.console.saw(&self.core.state, &e);
                            }
                        }
                    }
                    None => self.now = self.now.max(f),
                },
                (None, None) => break,
                (Some(_), None) => unreachable!(),
            }
        }
        self.now = self.now.max(until);
        self.fake.advance(until);
        self.check();
    }

    /// The chip's bonds told to the core as they change, as the firmware reads them at each start,
    /// after a pairing, as a link ends and as it forgets one; until a read succeeds, read again as
    /// the core asks, and a read that fails told as one.
    fn tell_bonds(&mut self) {
        let bonded: Vec<PeerAddr> = self.fake.bonded().collect();
        let due = self.core.bonds_due(self.now);
        if self.fake.ready() && (due || self.bonds.as_ref().is_some_and(|b| *b != bonded)) {
            if self.bond_reads_fail > 0 {
                self.bond_reads_fail -= 1;
                self.feed(Input::BondsUnread);
                return;
            }
            let kept = self.fake.bonds();
            self.bonds = Some(bonded);
            self.checks.disturbed(self.now);
            self.feed(Input::Bonds { kept });
        }
    }

    /// A change in whom advertising admits changes the plan, as a change of goals does.
    fn admission(&mut self) {
        let admits = self.core.state.pairing.admits(self.now);
        if self.admits != admits {
            self.admits = admits;
            self.checks.disturbed(self.now);
        }
    }

    fn feed(&mut self, input: Input) {
        if self.spins.0 == self.now {
            self.spins.1 += 1;
            assert!(self.spins.1 < SPIN, "seed {}: the core spins at {:?}\n{}", self.seed, self.now, self.report());
        } else {
            self.spins = (self.now, 0);
        }
        self.admission();
        if let Err(e) = self.checks.before(&self.core.state, self.now) {
            panic!("seed {}: {e}\n{}", self.seed, self.report());
        }
        self.fake.sync(self.now);
        let out = self.core.step(self.now, input);
        self.log(format!("{:>9} {input:?} -> {}", self.now.0, brief(&out)));
        self.next = out.next;
        self.admission();
        self.check();
        self.act(&out);
        if let Some(link) = self.console.due(&self.core.state) {
            let cccd = self.fake.read_console_config(link);
            self.console.read(&self.core.state, link, cccd);
        }
    }

    /// Whether the console's output goes to the phone.
    #[must_use]
    pub fn console_attached(&self) -> bool {
        self.console.mirror(&self.core.state)
    }

    fn act(&mut self, out: &Outputs) {
        self.tells.extend(out.tell.iter().flatten().map(|&t| (self.now, t)));
        match out.chip {
            Some(Action::Start(id)) => {
                self.starting = Some(id);
                self.fake.start();
            }
            Some(Action::Hold) => {
                self.starting = None;
                self.fake.stop();
            }
            None => {}
        }
        if let Some(op) = out.op {
            if out.own {
                self.checks.own(op);
            }
            let r = self.fake.submit(op);
            if r.is_err() {
                self.checks.disturbed(self.now);
            }
            self.feed(Input::Submitted(r));
        }
        if out.snapshot {
            let s = if self.snapshots_fail { Err(Fault::Silent) } else { Ok(self.fake.snapshot()) };
            self.feed(Input::Snapshot(s));
        }
        self.check();
    }

    fn check(&mut self) {
        if let Err(e) = self.checks.after(&self.core, &self.fake, self.now) {
            panic!("seed {}: {e} at {:?}\n{}\n{}", self.seed, self.now, self.line(), self.report());
        }
    }

    fn log(&mut self, line: String) {
        if self.trace.len() == TRACE {
            self.trace.pop_front();
        }
        self.trace.push_back(line);
    }

    #[must_use]
    pub fn report(&self) -> String {
        self.trace.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

fn brief(out: &Outputs) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    if let Some(op) = out.op {
        let _ = write!(s, "{op:?} ");
    }
    if let Some(c) = out.chip {
        let _ = write!(s, "{c:?} ");
    }
    for t in out.tell.iter().flatten() {
        let _ = write!(s, "{t:?} ");
    }
    if out.snapshot {
        s += "snapshot ";
    }
    s
}

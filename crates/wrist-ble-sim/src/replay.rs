//! A capture of the watch's own driver (`ble-trace`) replayed through the core: the core sees the
//! chip's real events, its operations are taken as the driver's, and its choices and status are
//! set beside what the driver did ([`wrist_bluenrg2::shadow`]).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use wrist_ble::{Fault, Instant, Op, RadioEvent, Snapshot};
use wrist_ble::policy::chip::Action;
use wrist_ble::policy::engine::{Tell, PAIRING_UNTIL};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, MAX_PERIPHERALS};
use wrist_ble::policy::phone::{Ask, MAX_PHONES, PHONE_SINCE};
use wrist_ble::policy::{status, State};
use wrist_bluenrg2::shadow::verdict::{Act, Disagreement};
use wrist_bluenrg2::commands::Carrier;
use wrist_bluenrg2::shadow::{record, trace, DriverOp, Excuse, Observer, Shadow, Unread, LOST};
use wrist_bluenrg2::INFO;

use crate::capture::{self, command, stamped, Command, Profile};

/// One line of the replay's timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub at: u64,
    pub who: Who,
    pub what: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    /// A command the driver sent.
    Driver,
    /// An operation the core asked for.
    Core,
    /// The core's status changed.
    Status,
    /// What the core told the user or the log.
    Tell,
    /// An event from the chip, as the core received it.
    Event,
    /// A line the driver printed.
    Line,
}

#[derive(Debug, Default)]
pub struct Report {
    pub timeline: Vec<Entry>,
    /// How many times each kind of operation was done by the driver and asked for by the core.
    pub tally: BTreeMap<String, (u32, u32)>,
    /// The chip's events the core could not read, as the watch says each.
    pub unread: Vec<(u64, Unread)>,
    /// The watch's own records the replay could not read.
    pub unreadable_records: u32,
    /// Events the trace kept too little of to decode.
    pub cut_by_the_trace: u32,
    /// Times the watch reset, each the start of a new epoch.
    pub resets: u32,
    /// Where a capture began with the chip already up, and the catch-up operations, not compared.
    pub seeded: Option<(u64, Vec<Op>)>,
    pub core_ops: Vec<(u64, Op)>,
    pub driver_ops: Vec<(u64, DriverOp)>,
    /// Where the core and the driver acted differently.
    pub found: Vec<Disagreement>,
    /// The driver's asks owed nothing, and why.
    pub excused: Vec<(u64, Excuse)>,
    /// Answers the core was owed that the shadow had no room for.
    pub lost: Vec<u64>,
    /// Snapshots of the driver's the core never asked for, and asks of the core's no snapshot
    /// answered: the capture's mode not the one the replay took ([`Shadow::driven`]).
    pub unasked_snapshots: u32,
    pub unanswered_snapshots: u32,
    /// Records the watch did not keep while a dump read its ring: inputs the core missed there.
    pub not_kept: u32,
    /// Bytes a dump said it had lost to the ring wrapping: the core's inputs are not whole.
    pub dump_lost: u64,
    /// `ble dump` reads seen.
    pub dumps: u32,
    /// A dump's lines the core is already past: from before the live mirror's first record, a
    /// checkpoint's, or what an earlier dump's release wrote.
    pub dumped_again: u32,
    /// A dump's lines within the live mirror's records, which the capture tool keeps only when the
    /// mirror did not carry them, and the lines the mirror says it dropped: inputs the core missed
    /// there.
    pub mirror_dropped: u32,
    /// The core's records ([`wrist_bluenrg2::shadow::kept_record`]) each time they changed, as the
    /// watch's recorder writes them: `[trace] <ms> <kind> <hex>`.
    pub kept: Vec<String>,
    /// The core's goals at the end.
    pub goals: Option<Goals>,
}

impl Report {
    #[must_use]
    pub fn render(&self, events: bool) -> String {
        let mut s = String::new();
        for e in self.timeline.iter().filter(|e| events || e.who != Who::Event) {
            let tag = match e.who {
                Who::Driver => "driver",
                Who::Core => "core  ",
                Who::Status => "status",
                Who::Tell => "tell  ",
                Who::Event => "event ",
                Who::Line => "      ",
            };
            let _ = writeln!(s, "{:>9} {tag} {}", e.at, e.what);
        }
        let _ = writeln!(s, "\noperation            driver  core");
        for (k, (d, c)) in &self.tally {
            let mark = if d == c { "" } else { "  <- differs" };
            let _ = writeln!(s, "{k:<20} {d:>6} {c:>5}{mark}");
        }
        let _ = writeln!(s, "unread events: {}, unreadable records: {}, cut by the trace: {}, watch resets: {}", self.unread.len(), self.unreadable_records, self.cut_by_the_trace, self.resets);
        if let Some((at, ops)) = &self.seeded {
            let _ = writeln!(s, "the chip already up at {at}; not compared, the core's catching up: {ops:?}");
        }
        let d = self.disagreements();
        let _ = writeln!(s, "disagreements: {}", d.len());
        for line in d {
            let _ = writeln!(s, "  {line}");
        }
        s
    }

    /// Where the core and the driver acted differently ([`wrist_bluenrg2::shadow::verdict`]).
    #[must_use]
    pub fn disagreements(&self) -> Vec<String> {
        let mut found = self.found.clone();
        found.sort_by_key(|d| !d.core);
        let mut out: Vec<String> = found.iter().map(ToString::to_string).collect();
        out.extend(self.unread.iter().map(|(at, what)| format!("{at}: {what}")));
        out.extend(self.lost.iter().map(|at| format!("{at}: {LOST}")));
        if self.unreadable_records > 0 {
            out.push(format!("{} of the watch's records the replay could not read", self.unreadable_records));
        }
        if self.unasked_snapshots > 0 {
            out.push(format!("{} snapshots of the driver's the core never asked for", self.unasked_snapshots));
        }
        if self.dump_lost > 0 {
            out.push(format!("{} bytes the watch's dump had lost: the core missed inputs before them", self.dump_lost));
        }
        if self.not_kept > 0 {
            out.push(format!("{} records the watch did not keep while dumping: the core missed inputs there", self.not_kept));
        }
        if self.mirror_dropped > 0 {
            out.push(format!("{} records the live mirror dropped: the core missed inputs there", self.mirror_dropped));
        }
        if self.unanswered_snapshots > 0 {
            out.push(format!("{} snapshots the core asked for and the capture never gave", self.unanswered_snapshots));
        }
        out
    }
}

/// The goals a capture that records none of its own is taken to boot with: the radio on, one
/// phone welcome at a time, and `ble profile auto` on the console's cable, which is cable timing.
fn boot_goals() -> Goals {
    Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Cable, ..Goals::OFF }
}

/// The replay's timeline and tally, kept as the shadow goes.
#[derive(Default)]
struct Record {
    report: Report,
    last_status: String,
    /// The timeline's time at the watch's start, which its own records count from.
    base: u64,
}

impl Record {
    fn push(&mut self, at: Instant, who: Who, what: String) {
        self.report.timeline.push(Entry { at: at.0, who, what });
    }
}

impl Observer for Record {
    const RECORD: bool = true;

    fn event(&mut self, at: Instant, e: &RadioEvent) {
        self.push(at, Who::Event, format!("{e:?}"));
    }

    fn unread(&mut self, at: Instant, what: Unread) {
        self.report.unread.push((at.0, what));
    }

    fn driver(&mut self, at: Instant, op: DriverOp, name: &'static str, params: &[u8]) {
        let u16_at = |i: usize| params.get(i..i + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
        let detail = match op {
            DriverOp::Advertise(min, max) => format!(" {min}-{max} units"),
            DriverOp::AskParams(min, max, latency) => format!(" {min}-{max} units, latency {latency}, timeout {}", u16_at(8)),
            _ => String::new(),
        };
        self.report.driver_ops.push((at.0, op));
        self.push(at, Who::Driver, format!("{name}{detail}"));
        self.report.tally.entry(format!("{:?}", op.kind())).or_default().0 += 1;
    }

    fn op(&mut self, at: Instant, op: &Op, seeding: bool) {
        self.push(at, Who::Core, format!("{op:?}"));
        match &mut self.report.seeded {
            Some((_, ops)) if seeding => ops.push(*op),
            _ => {
                self.report.core_ops.push((at.0, *op));
                self.report.tally.entry(format!("{:?}", op.kind())).or_default().1 += 1;
            }
        }
    }

    fn chip(&mut self, at: Instant, action: Action) {
        self.push(at, Who::Core, format!("chip {action:?}"));
    }

    fn snapshot(&mut self, s: &Snapshot) {
        self.push(s.at, Who::Core, "snapshot".into());
    }

    fn tell(&mut self, at: Instant, tell: Tell) {
        self.push(at, Who::Tell, format!("{tell:?}"));
    }

    fn stepped(&mut self, at: Instant, state: &State) {
        let mut line = String::new();
        let _ = status::status(state, at).write_line(&mut line);
        let phone = line.split_whitespace().find_map(|f| f.strip_prefix("phone=")).unwrap_or_default().to_string();
        if phone != self.last_status {
            self.push(at, Who::Status, phone.clone());
            self.last_status = phone;
        }
    }

    fn disagreed(&mut self, d: Disagreement) {
        self.report.found.push(d);
    }

    fn lost(&mut self, at: Instant) {
        self.report.lost.push(at.0);
    }

    fn kept(&mut self, at: Instant, kind: u8, bytes: &[u8]) {
        let mut line = format!("[trace] {} {}", at.0 - self.base, char::from(kind));
        if !bytes.is_empty() {
            line.push(' ');
        }
        let mut bytes = bytes.to_vec();
        since_by(kind, &mut bytes, |since| since - self.base);
        for b in &bytes {
            let _ = write!(line, "{b:02X}");
        }
        self.report.kept.push(line);
    }

    fn excused(&mut self, at: Instant, act: Act, why: Excuse) {
        self.report.excused.push((at.0, why));
        self.push(at, Who::Driver, format!("{act} alone: {why:?}"));
    }
}

#[allow(clippy::struct_excessive_bools)]
struct Replay {
    shadow: Shadow<Record>,
    /// Where this epoch's milliseconds start on the timeline: 0 until the watch first resets,
    /// then unknown until the epoch's first trace line.
    base: Option<u64>,
    /// The chip's last milliseconds in this epoch.
    last_ms: Option<u64>,
    /// An image coming over the air, from its `[update] send` line to the line that ends it.
    transfer: bool,
    /// A USB `update` the console took and has not answered, whose image the phone's link does not carry.
    usb_update: Option<UsbUpdate>,
    /// This epoch began with the chip already up, and the core caught up; and its dumps so far.
    caught_up: bool,
    epoch_dumps: u32,
    /// The capture records the answers the watch's core took, so a console `ble yes|no` is not one.
    answers_recorded: bool,
    /// A dump's checkpoint of the watch's core's view, of its phone link and of each peripheral's,
    /// until a record after it.
    view: Option<View>,
    /// The live mirror's first and last records this boot.
    live_ms: Option<(u64, u64)>,
    /// Lines the mirror says it dropped before its next line, less a dump's lines it has not yet
    /// said it dropped.
    told: i64,
    /// Lines the mirror said it dropped this boot that no dump has given back.
    noticed: u32,
    /// Records were lost since the last ([`record::GAP`]): the view and links after it say where
    /// the core stood.
    gap: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UsbUpdate {
    /// Its length, until its `send` line.
    Asked(u32),
    Sending,
}

/// What `update::begin` and `app_update_allowed` in the firmware refuse a start with, before its
/// `send` line.
const REFUSED_BEFORE_SEND: &[&str] = &[
    "length out of range for this target",
    "a transfer is already in progress",
    "this image is not marked booted yet; wait for [boot] marked, then retry",
    "state partition unreadable",
    "longer than the staging buffer",
    "the loader is of another flash layout; install the .ota",
];

impl Replay {
    fn push(&mut self, who: Who, what: String) {
        let at = self.shadow.now();
        self.shadow.observer.push(at, who, what);
    }

    /// The chip's ready answers the core's start at once, for a capture that never shows it.
    fn seed(&mut self) {
        if self.shadow.state().chip.starting().is_none() {
            return;
        }
        self.push(Who::Line, "-- the chip was already up".into());
        self.shadow.observer.report.seeded = Some((self.shadow.now().0, Vec::new()));
        self.caught_up = true;
        self.shadow.seed();
        self.catch_up();
    }


    /// `count` records refused while a dump held the ring.
    fn lost_since(&mut self, count: u32) {
        self.shadow.observer.report.not_kept += count;
        self.gap = true;
    }

    /// The core's own view or a link's record, which its inputs here say again, but after records
    /// were lost: kept until the core catches up to them.
    fn view_record(&mut self, at: Instant, kind: &str, bytes: Vec<u8>, checkpoint: bool) {
        // A link's record after a gap that left no view is a change past it.
        if !checkpoint && self.view.is_none() && !(self.gap && kind == "v") {
            return;
        }
        let read = match (kind, &mut self.view) {
            ("v", view) => trace::decode(at, &bytes).map(|snapshot| {
                let (phones, centrals, pairing) = view.take().map_or_else(Default::default, |v| (v.phones, v.centrals, v.pairing));
                *view = Some(View { snapshot, phones, centrals, pairing });
            }),
            (_, Some(view)) => {
                let slot = |kinds: &[u8]| kinds.iter().position(|k| kind.as_bytes() == [*k]);
                let kept = slot(&record::PHONES).map(|i| &mut view.phones[i]).or_else(|| slot(&record::CENTRALS).map(|i| &mut view.centrals[i]));
                kept.map(|k| *k = bytes)
            }
            (_, None) => None,
        };
        if read.is_none() {
            self.shadow.observer.report.unreadable_records += 1;
        }
    }

    /// The core caught up to a checkpoint's view, once its chip is up.
    fn catch_up(&mut self) {
        self.gap = false;
        if self.shadow.state().chip.starting().is_some() {
            return;
        }
        if let Some(mut view) = self.view.take() {
            let base = self.base.unwrap_or_default();
            for (kind, phone) in record::PHONES.into_iter().zip(&mut view.phones) {
                since_by(kind, phone, |since| since + base);
            }
            self.shadow.caught_up(self.shadow.now(), view.snapshot, view.phones.iter().map(Vec::as_slice), view.centrals.iter().map(Vec::as_slice), view.pairing.as_deref());
        }
    }

    /// Whether the watch has reset since this epoch's last trace line: its milliseconds, or the
    /// uptime a heartbeat or `uptime` reports, went backwards.
    fn reset_seen(&self, traced: Option<u64>, uptime: Option<u64>) -> bool {
        let Some(last) = self.last_ms else { return false };
        match (traced, uptime) {
            (Some(ms), _) => ms < last,
            // Whole seconds, read a little after the line before was traced.
            (None, Some(ms)) => ms + 2_000 < last,
            (None, None) => false,
        }
    }

    fn unanswered(&mut self) {
        if self.shadow.snapshot_wanted() {
            self.shadow.observer.report.unanswered_snapshots += 1;
        }
    }

    /// A new epoch from `at`: the core and its chip start again as at the start, with the goals
    /// the watch boots with.
    fn reset(&mut self, at: u64) {
        self.unanswered();
        self.shadow.restart(Instant(at));
        self.shadow.driven(true);
        self.base = None;
        self.last_ms = None;
        self.transfer = false;
        self.usb_update = None;
        self.caught_up = false;
        self.epoch_dumps = 0;
        self.view = None;
        self.live_ms = None;
        self.noticed = 0;
        self.gap = false;
        self.shadow.observer.report.resets += 1;
        self.push(Who::Line, "-- the watch reset".into());
        self.shadow.set_goals(self.shadow.now(), boot_goals());
    }

    fn line(&mut self, text: &str) {
        let text = text.trim();
        let now = self.shadow.now();
        if text.starts_with("[trace] ") {
            self.trace(text);
        } else if let Some(cmd) = text.strip_prefix(">> usb ") {
            // Sent stripped by `wrist_port.write_command`.
            match command(cmd.trim()) {
                Some(Command::Update(len, _)) => self.usb_update = Some(UsbUpdate::Asked(len)),
                Some(Command::Radio(on)) => self.shadow.radio(now, on),
                Some(Command::Profile(p)) => self.shadow.timing(now, if p == Profile::Battery { Power::Battery } else { Power::Cable }, self.transfer),
                Some(Command::Disconnect) => self.shadow.operator_disconnect(now),
                Some(Command::IntervalNow(min, max)) => {
                    self.shadow.interval_now(now, min, max);
                }
                Some(Command::Answer(yes)) if !self.answers_recorded => {
                    if let Some(Ask::Compare(value)) = self.shadow.state().phones.ask() {
                        self.shadow.answer(now, value, yes);
                    }
                }
                Some(Command::Answer(_)) | None => {}
            }
            self.push(Who::Line, format!(">> {cmd}"));
        } else if let Some(update) = text.strip_prefix("[update] ") {
            self.update_line(update);
            self.push(Who::Line, text.to_string());
        } else if let Some(n) = text.strip_prefix("[ble] trace lines dropped ").and_then(|n| n.parse::<u32>().ok()) {
            self.told += i64::from(n);
            self.push(Who::Line, text.to_string());
        } else if let Some(rest) = text.strip_prefix("[ble] dump next ") {
            // The first dump of a boot the replay caught up from: its lost head is caught up from,
            // as any capture's start is; any other loss is a gap in the core's inputs.
            let lost = rest.split(", ").find_map(|p| p.strip_suffix(" bytes lost")).and_then(|n| n.parse::<u64>().ok()).unwrap_or_default();
            let excused = self.caught_up && self.epoch_dumps == 0;
            self.epoch_dumps += 1;
            let report = &mut self.shadow.observer.report;
            if !excused {
                report.dump_lost += lost;
            }
            report.dumps += 1;
            self.push(Who::Line, text.to_string());
        } else if text.starts_with("[ble]") || text.starts_with("== ") {
            self.push(Who::Line, text.to_string());
        }
    }

    /// An over-the-air image is a transfer from its `send` line until any line but its progress.
    fn update_line(&mut self, rest: &str) {
        if rest.strip_prefix("received ").is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit())) {
            return;
        }
        let mut console_send = false;
        match self.usb_update {
            // Staging is the USB image's alone until its answer, so no line between is a transfer's.
            Some(UsbUpdate::Sending) => {
                if rest.starts_with("ok ") || rest.starts_with("error: ") {
                    self.usb_update = None;
                }
                return;
            }
            Some(UsbUpdate::Asked(len)) if rest.strip_prefix("send ").and_then(|r| r.strip_suffix(" bytes")) == Some(&*len.to_string()) => {
                self.usb_update = Some(UsbUpdate::Sending);
                console_send = true;
            }
            // The console's refusal, which an over-the-air start refused with the same text
            // cannot be told from.
            Some(UsbUpdate::Asked(_)) if rest.strip_prefix("error: ").is_some_and(|why| REFUSED_BEFORE_SEND.contains(&why)) => {
                self.usb_update = None;
                return;
            }
            _ => {}
        }
        let transfer = rest.starts_with("send ") && !console_send;
        if transfer != self.transfer {
            self.transfer = transfer;
            let now = self.shadow.now();
            let power = self.shadow.goals().power;
            self.shadow.timing(now, power, transfer);
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm a record")]
    fn trace(&mut self, text: &str) {
        let Some(t) = capture::trace(text) else {
            self.shadow.observer.report.unreadable_records += 1;
            return;
        };
        let (ms, dir, cut, checkpoint) = (t.ms, t.kind, t.cut, t.checkpoint());
        let bytes = t.packet.unwrap_or_default();
        if matches!(dir, "r" | "l" | "d" | "f" | "y") && !bytes.is_empty() {
            self.shadow.observer.report.unreadable_records += 1;
            return;
        }
        self.last_ms = Some(ms);
        let at = Instant(self.base.unwrap_or_default() + ms);
        self.shadow.advance(at);
        // The kinds a checkpoint or a gap carries still say where the core stood; a selftest
        // outside a gap is an input past them.
        if !(checkpoint || dir.bytes().next().is_some_and(|k| record::FOLDED.contains(&k) && (self.gap || k != record::SELFTEST))) {
            self.catch_up();
        }
        match dir {
            "r" => {
                self.shadow.resetting();
                self.push(Who::Driver, "reset the chip".into());
            }
            "c" => match bytes.get(1..3) {
                Some(&[lo, hi]) => self.shadow.command(at, u16::from_le_bytes([lo, hi]), bytes.get(4..).unwrap_or_default()),
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "e" => {
                if cut && matches!(bluenrg2::parse(&bytes), bluenrg2::Event::Malformed(_)) {
                    self.shadow.observer.report.cut_by_the_trace += 1;
                    return;
                }
                self.shadow.event(at, &bytes);
            }
            "b" => self.shadow.boot(at, &bytes),
            // Whether the core drives from this start, the driver's lost read, and its snapshot
            // (none when it failed), as a driven core was told them.
            "m" => match bytes.as_slice() {
                &[on @ (0 | 1)] => self.shadow.driven(on == 1),
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "l" => self.shadow.lost_read(at),
            // The flight recorder's inputs beside the chip's: the core's goals and timing, the
            // radio, the operator's answer, the driver's passkey, ask and hang-up, and `ble selftest` holding the chip.
            "G" => match record::decode_goals(&bytes) {
                Some(g) => {
                    self.transfer = g.power == Power::Battery && g.phone.link == Power::Cable;
                    self.shadow.set_goals(at, g);
                }
                None => self.shadow.observer.report.unreadable_records += 1,
            },
            "g" => match bytes.as_slice() {
                &[power @ (0 | 1), transfer @ (0 | 1)] => {
                    self.transfer = transfer == 1;
                    self.shadow.timing(at, if power == 1 { Power::Battery } else { Power::Cable }, self.transfer);
                }
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "o" => match bytes.as_slice() {
                &[on @ (0 | 1)] => self.shadow.radio(at, on == 1),
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "a" => match record::decode_answer(&bytes) {
                Some((value, yes)) => _ = self.shadow.answer(at, value, yes),
                None => self.shadow.observer.report.unreadable_records += 1,
            },
            "k" => match record::decode_passkey(&bytes) {
                Some((link, key)) => _ = self.shadow.passkey(at, link, key),
                None => self.shadow.observer.report.unreadable_records += 1,
            },
            "n" => match record::decode_link(&bytes) {
                Some(link) => self.shadow.refuse_pairing(at, link),
                None => self.shadow.observer.report.unreadable_records += 1,
            },
            "w" => {
                let mut bytes = bytes;
                since_by(record::PAIRING, &mut bytes, |until| until.saturating_add(self.base.unwrap_or_default()));
                // Taken after a view still to be caught up to, which forgets the whitelist.
                if let Some(view) = &mut self.view {
                    view.pairing = Some(bytes);
                } else if !self.shadow.resume_pairing(at, &bytes) {
                    self.shadow.observer.report.unreadable_records += 1;
                }
            }
            "B" => match bytes.as_slice() {
                &[kept] => self.shadow.bonds(at, kept),
                [] => self.shadow.bonds_unread(at),
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "t" => match *bytes.as_slice() {
                // A checkpoint says where a selftest stood, which this reader may know already.
                [on @ (0 | 1)] if checkpoint && self.shadow.testing_now() == (on == 1) => {}
                [on @ (0 | 1)] => self.shadow.testing(at, on == 1),
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "i" => match bytes.as_slice() {
                &[min_lo, min_hi, max_lo, max_hi] => {
                    self.shadow.interval_now(at, u16::from_le_bytes([min_lo, min_hi]), u16::from_le_bytes([max_lo, max_hi]));
                }
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            "d" => self.shadow.operator_disconnect(at),
            "f" => self.shadow.start_failed(at),
            "y" => self.shadow.retry_radio(at),
            "p" => match bytes.as_slice() {
                &[slot] => {
                    let _ = self.shadow.retry(at, usize::from(slot));
                }
                _ => self.shadow.observer.report.unreadable_records += 1,
            },
            k if of_view(k) => self.view_record(at, dir, bytes, checkpoint),
            "x" => match <[u8; 4]>::try_from(bytes.as_slice()) {
                Ok(count) => self.lost_since(u32::from_le_bytes(count)),
                Err(_) => self.shadow.observer.report.unreadable_records += 1,
            },
            "s" => {
                let snapshot = if bytes.is_empty() {
                    Err(Fault::Silent)
                } else if let Some(s) = trace::decode(at, &bytes) {
                    Ok(s)
                } else {
                    self.shadow.observer.report.unreadable_records += 1;
                    return;
                };
                if self.shadow.take_snapshot() {
                    self.shadow.snapshotted(at, snapshot);
                } else {
                    self.shadow.observer.report.unasked_snapshots += 1;
                }
            }
            _ => self.shadow.observer.report.unreadable_records += 1,
        }
    }
}

/// What a checkpoint says the watch's core held: its view of the chip, its records of each
/// phone's link and of each peripheral's, and of its whitelist and pairing window if it holds one.
struct View {
    snapshot: Snapshot,
    phones: [Vec<u8>; MAX_PHONES],
    centrals: [Vec<u8>; MAX_PERIPHERALS],
    pairing: Option<Vec<u8>>,
}

/// A phone's link record's `since`, which its other times count from, or the pairing window's
/// end, on the watch's clock, moved by `to` to the replay's clock or back.
fn since_by(kind: u8, record: &mut [u8], to: impl Fn(u64) -> u64) {
    let at = if kind == record::PAIRING { Some(PAIRING_UNTIL) } else { record::PHONES.contains(&kind).then_some(PHONE_SINCE) };
    if let Some(time) = at.and_then(|at| record.get_mut(at)) {
        let at = to(u64::from_le_bytes(<[u8; 8]>::try_from(&*time).unwrap_or_default()));
        time.copy_from_slice(&at.to_le_bytes());
    }
}

/// Whether `line` is the chip's reply to one of the driver's operations, which a capture holds
/// only from the driver that traced them.
fn replies(line: &str) -> bool {
    let text = stamped(line).map_or(line, |s| s.text);
    capture::trace(text.trim()).and_then(|t| t.packet.filter(|_| t.kind == "e")).is_some_and(|p| match bluenrg2::parse(&p) {
        bluenrg2::Event::CommandStatus { cmd_opcode, .. } | bluenrg2::Event::CommandComplete { cmd_opcode, .. } => Carrier::replies(cmd_opcode),
        _ => false,
    })
}

/// The uptime a dump's last line (`[ble] dump next <n> at <s>.<ms>`) says it was printed at.
fn dumped_at(text: &str) -> Option<u64> {
    let rest = text.trim().strip_prefix("[ble] dump next ")?;
    let (_, at) = rest.split_once(" at ")?;
    let (s, ms) = at.split(',').next()?.split_once('.')?;
    Some(s.parse::<u64>().ok()? * 1_000 + ms.parse::<u64>().ok()?)
}

/// The uptime a heartbeat (`[hb] <n>  uptime <s> s ...`) or `uptime` reports, in milliseconds.
fn uptime_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    if !(text.starts_with("[hb] ") || text.starts_with("[usb] uptime ")) {
        return None;
    }
    let (_, rest) = text.split_once(" uptime ")?;
    let (s, _) = rest.split_once(" s")?;
    s.parse::<u64>().ok().map(|s| s * 1_000)
}

/// Replays lines of `<host seconds> <console line>`, as `tools/ble-trace-capture.py` writes them.
/// A watch reset starts the core again, and the host's clock carries the timeline across it.
#[must_use]
pub fn replay(capture: &str) -> Report {
    let mut r = Replay { shadow: Shadow::new(INFO, boot_goals(), Record::default()), base: Some(0), last_ms: None, transfer: false, usb_update: None, caught_up: false, epoch_dumps: 0, answers_recorded: false, view: None, live_ms: None, told: 0, noticed: 0, gap: false };
    r.answers_recorded = capture.lines().filter_map(|l| capture::trace(stamped(l).map_or(l, |s| s.text).trim())).any(|t| t.kind == "a" && t.packet.as_deref().and_then(record::decode_answer).is_some());
    // Driven until a start's `m` says otherwise.
    r.shadow.driven(true);
    if capture.lines().any(replies) {
        r.shadow.replies();
    }
    let mut started = false;
    let mut goals_first = false;
    let mut offset: Option<i64> = None;
    let mut released = Vec::new();
    let mut release_seen = Vec::new();
    for line in capture.lines() {
        let (host, text) = stamped(line).map_or((None, line), |s| (i64::try_from(s.ms).ok(), s.text));
        let trace = capture::trace(text.trim());
        // A dump typed during a live capture: the capture holds its records from before the
        // mirror's first, and the mirror carried the rest unless it dropped them.
        if let Some(t) = trace.as_ref().filter(|t| t.dumped()) {
            // What an earlier dump's release wrote, which the mirror never carries: its gap, and
            // at its time, once of each kind, what the gap left.
            let kind = t.kind.bytes().next().unwrap_or_default();
            let release = r.live_ms.is_some() && (kind == record::GAP || !t.checkpoint() && released.contains(&t.ms) && record::FOLDED.contains(&kind) && !release_seen.contains(&(t.ms, kind)));
            if release {
                release_seen.push((t.ms, kind));
            }
            let report = &mut r.shadow.observer.report;
            match r.live_ms {
                _ if release => report.dumped_again += 1,
                Some((first, last)) if first <= t.ms && t.ms <= last && !t.checkpoint() => {
                    if let Some(left) = r.noticed.checked_sub(1) {
                        r.noticed = left;
                    } else {
                        report.mirror_dropped += 1;
                        r.told -= 1;
                    }
                }
                Some((_, last)) if t.ms <= last => report.dumped_again += 1,
                Some(_) if !t.checkpoint() => r.told -= 1,
                _ => {}
            }
            if release || r.live_ms.is_some_and(|(_, last)| t.ms <= last) {
                continue;
            }
        }
        let traced = trace.as_ref().map(|t| t.ms);
        // This line on the timeline by the host's clock, which runs on through a reset.
        let now = r.shadow.now().0;
        let by_host = host.zip(offset).and_then(|(h, o)| u64::try_from(h + o).ok()).map_or(now, |t| t.max(now));
        if r.reset_seen(traced, uptime_ms(text)) {
            r.reset(by_host);
            released.clear();
        }
        if let Some(ms) = traced.filter(|_| trace.as_ref().is_some_and(|t| !t.dumped())) {
            // Lines dropped before the mirror's first this boot are the capture's lost head.
            let told = u32::try_from(core::mem::take(&mut r.told)).unwrap_or(0);
            if r.live_ms.is_some() {
                r.shadow.observer.report.mirror_dropped += told;
                r.noticed += told;
            }
            r.live_ms = Some((r.live_ms.map_or(ms, |(first, _)| first), ms));
        }
        if let (Some(ms), None) = (traced, r.base) {
            // A dump of the new boot may open past its start, as a capture's first lines may.
            started = !trace.as_ref().is_some_and(capture::Trace::dumped);
            r.base = Some(by_host.saturating_sub(ms));
            r.shadow.observer.base = by_host.saturating_sub(ms);
        }
        // A dump's lines are printed long after their records; its last line says when.
        let live = traced.filter(|_| trace.as_ref().is_some_and(|t| !t.dumped())).or_else(|| dumped_at(text));
        // A dump that refused records wrote its gap at the time its last line says.
        if let Some(at) = dumped_at(text) {
            release_seen.clear();
            if text.contains(" records not kept while dumping") {
                released.push(at);
            }
        }
        match (live, host) {
            // The watch's clock against the host's, so a host line falls where it happened.
            (Some(ms), Some(h)) => offset = i64::try_from(r.base.unwrap_or_default() + ms).ok().map(|ms| ms - h),
            (None, Some(h)) => {
                if let Some(at) = offset.and_then(|o| u64::try_from(h + o).ok()) {
                    r.shadow.advance(Instant(at));
                }
            }
            _ => {}
        }
        if !started {
            if let Some(ms) = traced {
                let at = Instant(r.base.unwrap_or_default() + ms);
                r.shadow.jump(at);
                let goals = r.shadow.goals();
                r.shadow.set_goals(at, goals);
                started = true;
                // A dump from the watch's start opens with its bring-up's goals, then the reset:
                // which it is, the first record after its goals and any checkpoint says.
                goals_first = trace.as_ref().is_some_and(|t| t.kind == "G" || t.checkpoint());
                if !goals_first && !trace.as_ref().is_some_and(comes_up) {
                    r.seed();
                }
            }
        } else if goals_first && trace.as_ref().is_some_and(|t| t.kind != "G" && !of_view(t.kind) && !t.checkpoint()) {
            goals_first = false;
            if !trace.as_ref().is_some_and(comes_up) {
                r.seed();
            }
        }
        r.line(text);
    }
    r.unanswered();
    r.shadow.finish();
    r.shadow.observer.report.goals = Some(r.shadow.goals());
    r.shadow.observer.report
}

/// Whether a trace line is the driver resetting the chip, its mode for the start that reset
/// begins, or the chip's ready.
fn comes_up(t: &capture::Trace<'_>) -> bool {
    let started = |p: &[u8]| {
        matches!(bluenrg2::parse(p), bluenrg2::Event::Vendor(bluenrg2::VendorEvent::BlueInitialized { reason: Some(bluenrg2::BootReason::STARTED), .. }))
    };
    matches!(t.kind, "r" | "m") || (matches!(t.kind, "e" | "b") && t.packet.as_deref().is_some_and(started))
}

/// Whether a trace line of `kind` is part of the core's view ([`record::of_view`]).
fn of_view(kind: &str) -> bool {
    matches!(kind.as_bytes(), &[k] if record::of_view(k))
}

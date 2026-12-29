//! What a workout cost the battery and how the receiver and the strap did, a second at a time.

use core::fmt;

use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, Status};
use wrist_nmea::Taken;

use crate::gnss::Band;
use crate::power::{BatteryRun, Charge, Tenths};

/// The heart-rate strap during one second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strap {
    /// None looked for: none chosen, given up on, or the radio down.
    Off,
    Searching,
    Connected,
}

impl Strap {
    #[must_use]
    pub fn of(status: &Status) -> Self {
        let strap = status.peers.iter().flatten().find(|p| p.kind == Kind::HeartRate);
        match strap.filter(|_| !status.radio_down()).map(|p| p.state) {
            Some(s) if s.connected() => Self::Connected,
            Some(
                PeerState::Finding { .. } | PeerState::Connecting | PeerState::Reconnecting { .. },
            ) => Self::Searching,
            _ => Self::Off,
        }
    }
}

/// The receiver during one second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receiver {
    /// When it was powered on, in milliseconds since boot.
    pub on_since_ms: u64,
    /// When its first fix since then came.
    pub first_fix_ms: Option<u64>,
    /// What it tracks ([`Band::tracked`]).
    pub band: Band,
    pub taken: Taken,
    /// Satellites the last GGA used, and its HDOP in tenths.
    pub sats: u8,
    pub hdop_x10: Option<u16>,
    /// Sentences since it was powered on.
    pub sentences_ok: u32,
    pub sentences_bad: u32,
}

impl Receiver {
    /// Seconds from its power-on to `at_ms`.
    fn on_for_s(&self, at_ms: u64) -> u32 {
        u32::try_from(at_ms.saturating_sub(self.on_since_ms) / 1000).unwrap_or(u32::MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Second {
    pub now_ms: u64,
    /// `None` while the receiver is off.
    pub receiver: Option<Receiver>,
    pub strap: Strap,
    pub heart_rate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Debrief {
    /// From the start to the last second recorded, and the gauge's readings on battery while recording.
    battery: BatteryRun,
    pub start: Charge,
    pub end: Charge,
    /// From the receiver's power-on to the last second recorded with it.
    receiver_on_s: u32,
    /// Which of [`Band::ALL`] the receiver tracked for any second.
    bands: [bool; Band::ALL.len()],
    first_fix_s: Option<u32>,
    fresh: u32,
    again: u32,
    none: u32,
    sats: Option<(u8, u8)>,
    sats_sum: u32,
    hdop_max: Option<u16>,
    hdop_sum: u32,
    hdop_n: u32,
    sentences_ok: u32,
    sentences_bad: u32,
    connected: u32,
    silent: u32,
    searching: u32,
}

impl Debrief {
    /// A workout started with `battery`, from [`crate::power::BatteryRuns::run_from`], at `charge`.
    #[must_use]
    pub const fn new(battery: BatteryRun, charge: Charge) -> Self {
        Self {
            battery,
            start: charge,
            end: charge,
            receiver_on_s: 0,
            bands: [false; Band::ALL.len()],
            first_fix_s: None,
            fresh: 0,
            again: 0,
            none: 0,
            sats: None,
            sats_sum: 0,
            hdop_max: None,
            hdop_sum: 0,
            hdop_n: 0,
            sentences_ok: 0,
            sentences_bad: 0,
            connected: 0,
            silent: 0,
            searching: 0,
        }
    }

    /// A gauge reading, its current counted only with `settled`, from
    /// [`crate::power::BatteryRuns::reading`]; a `None` current is left out.
    pub fn reading(&mut self, avg_ua: Option<i32>, charge: Charge, settled: Option<u64>) {
        // A workout leaving out a current started in a stretch settled by then, so one settled later
        // began after the start and none of its currents reach back past it.
        self.battery.after_mark &= settled.is_some_and(|at| at <= self.battery.start_ms);
        // Only a recorded second moves the end.
        self.battery.reading(0, avg_ua.filter(|_| settled.is_some()), charge.soc_x10, None, None);
        self.end.soc_x10 = charge.soc_x10.or(self.end.soc_x10);
        self.end.mv = charge.mv.or(self.end.mv);
    }

    pub fn second(&mut self, s: &Second) {
        self.battery.end(s.now_ms);
        match s.strap {
            Strap::Connected => {
                self.connected += 1;
                self.silent += u32::from(!s.heart_rate);
            }
            Strap::Searching => self.searching += 1,
            Strap::Off => {}
        }
        let Some(r) = s.receiver else { return };
        self.receiver_on_s = r.on_for_s(s.now_ms);
        self.bands[usize::from(r.band.to_u8())] = true;
        self.sentences_ok = r.sentences_ok;
        self.sentences_bad = r.sentences_bad;
        self.first_fix_s = r.first_fix_ms.map(|at| r.on_for_s(at));
        match r.taken {
            Taken::New(_) => {
                self.fresh += 1;
                self.sats = Some(
                    self.sats.map_or((r.sats, r.sats), |(lo, hi)| (lo.min(r.sats), hi.max(r.sats))),
                );
                self.sats_sum += u32::from(r.sats);
                if let Some(h) = r.hdop_x10 {
                    self.hdop_max = Some(self.hdop_max.map_or(h, |m| m.max(h)));
                    self.hdop_sum += u32::from(h);
                    self.hdop_n += 1;
                }
            }
            Taken::Again => self.again += 1,
            Taken::Nothing => self.none += 1,
        }
    }

    /// The gauge's mean current over the workout's readings on battery.
    #[must_use]
    pub fn mean_ua(&self) -> Option<i32> {
        self.battery.mean_ua()
    }

    /// From the start to the last second recorded.
    #[must_use]
    pub const fn seconds(&self) -> u64 {
        self.battery.seconds()
    }

    /// Whether the receiver was on for any second.
    #[must_use]
    pub const fn had_receiver(&self) -> bool {
        self.fresh + self.again + self.none > 0
    }

    #[must_use]
    pub const fn battery(&self) -> impl fmt::Display + '_ {
        BatteryLine(self)
    }

    #[must_use]
    pub const fn receiver(&self) -> impl fmt::Display + '_ {
        ReceiverLine(self)
    }

    #[must_use]
    pub const fn strap(&self) -> impl fmt::Display + '_ {
        StrapLine(self)
    }
}

struct BatteryLine<'a>(&'a Debrief);
struct ReceiverLine<'a>(&'a Debrief);
struct StrapLine<'a>(&'a Debrief);

fn charge(f: &mut fmt::Formatter<'_>, c: Charge) -> fmt::Result {
    match c.soc_x10 {
        Some(soc) => write!(f, "{}", Tenths(soc.into()))?,
        None => f.write_str("--")?,
    }
    f.write_str(" % ")?;
    match c.mv {
        Some(mv) => write!(f, "{mv} mV"),
        None => f.write_str("-- mV"),
    }
}

impl fmt::Display for BatteryLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.0;
        write!(f, "{} s; battery ", d.seconds())?;
        charge(f, d.start)?;
        f.write_str(" to ")?;
        charge(f, d.end)?;
        write!(f, ", mean {}", d.battery.mean())
    }
}

impl fmt::Display for ReceiverLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.0;
        write!(f, "receiver on {} s", d.receiver_on_s)?;
        let mut tracked = Band::ALL.into_iter().zip(d.bands).filter_map(|(b, seen)| seen.then_some(b));
        if let Some(band) = tracked.next() {
            write!(f, " with {}", band.name())?;
        }
        for band in tracked {
            write!(f, " and {}", band.name())?;
        }
        f.write_str(", first fix ")?;
        match d.first_fix_s {
            Some(s) => write!(f, "after {s} s")?,
            None => f.write_str("never")?,
        }
        write!(
            f,
            "; seconds with a fix {}, the same fix again {}, none {}",
            d.fresh, d.again, d.none
        )?;
        if let Some((lo, hi)) = d.sats {
            f.write_str("; sats used ")?;
            write!(f, "{} to {}, mean ", u32::from(lo), u32::from(hi))?;
            write!(f, "{}", Tenths(d.sats_sum * 10 / d.fresh.max(1)))?;
        }
        if let Some(max) = d.hdop_max {
            write!(f, "; HDOP mean {}, max {}", Tenths(d.hdop_sum / d.hdop_n.max(1)), Tenths(max.into()))?;
        }
        write!(f, "; sentences ok {} bad {}", d.sentences_ok, d.sentences_bad)
    }
}

impl fmt::Display for StrapLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.0;
        write!(
            f,
            "strap connected {} s, {} of them with no heart rate; searching {} s",
            d.connected, d.silent, d.searching
        )
    }
}

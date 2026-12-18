//! Standard Bluetooth sensor profiles as bytes, from the Bluetooth SIG's published GATT
//! specifications, without a radio.

/// The Heart Rate Service (HRS 1.0): service 0x180D, Heart Rate Measurement 0x2A37
/// (notified), Body Sensor Location 0x2A38 (read).
pub mod heart_rate {
    pub const SERVICE: u16 = 0x180D;
    pub const MEASUREMENT: u16 = 0x2A37;
    pub const BODY_SENSOR_LOCATION: u16 = 0x2A38;
    /// The Client Characteristic Configuration descriptor, which turns notifications on.
    pub const CCCD: u16 = 0x2902;

    /// Body Sensor Location values.
    pub mod location {
        pub const OTHER: u8 = 0;
        pub const CHEST: u8 = 1;
        pub const WRIST: u8 = 2;
    }

    /// A notification's payload at the default ATT MTU of 23 (Core Vol 3 Part F 3.4.7.1).
    pub const DEFAULT_PAYLOAD: usize = 20;

    /// The most RR intervals a measurement holds: what [`DEFAULT_PAYLOAD`] carries with an
    /// 8-bit rate and no energy.
    pub const MAX_RR: usize = (DEFAULT_PAYLOAD - 2) / 2;

    /// The longest measurement [`Measurement::encode`] writes, given room.
    pub const MAX_LEN: usize = 1 + 2 + 2 + 2 * MAX_RR;

    const FLAG_RATE_U16: u8 = 0x01;
    const FLAG_CONTACT_DETECTED: u8 = 0x02;
    const FLAG_CONTACT_SUPPORTED: u8 = 0x04;
    const FLAG_ENERGY: u8 = 0x08;
    const FLAG_RR: u8 = 0x10;

    /// Skin contact, as the sensor reports it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Contact {
        /// The sensor cannot tell.
        Unsupported,
        /// Supported, and no contact: a strap taken off, or not yet wet.
        Lost,
        Detected,
    }

    /// One Heart Rate Measurement.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Measurement {
        pub bpm: u16,
        pub contact: Contact,
        /// Energy expended since the last reset, in kilojoules.
        pub energy_kj: Option<u16>,
        /// RR intervals in 1/1024 s, oldest first; `rr_len` of them are valid.
        pub rr: [u16; MAX_RR],
        pub rr_len: usize,
    }

    impl Measurement {
        /// A rate alone, no contact report, no RR.
        #[must_use]
        pub const fn rate(bpm: u16) -> Self {
            Self { bpm, contact: Contact::Unsupported, energy_kj: None, rr: [0; MAX_RR], rr_len: 0 }
        }

        /// The RR intervals sent.
        #[must_use]
        pub fn rr(&self) -> &[u16] {
            &self.rr[..self.rr_len]
        }

        /// A notification's bytes: flags, the rate (8 or 16 bits), the energy if flagged, then
        /// RR intervals to the end. A value too short for what its flags promise is refused;
        /// RR intervals past [`MAX_RR`], or a trailing odd byte, are dropped.
        #[must_use]
        pub fn decode(b: &[u8]) -> Option<Self> {
            let (&flags, rest) = b.split_first()?;
            let (bpm, mut rest) = if flags & FLAG_RATE_U16 != 0 {
                let (v, r) = rest.split_first_chunk::<2>()?;
                (u16::from_le_bytes(*v), r)
            } else {
                let (v, r) = rest.split_first()?;
                (u16::from(*v), r)
            };
            let contact = match (flags & FLAG_CONTACT_SUPPORTED != 0, flags & FLAG_CONTACT_DETECTED != 0) {
                (false, _) => Contact::Unsupported,
                (true, false) => Contact::Lost,
                (true, true) => Contact::Detected,
            };
            let energy_kj = if flags & FLAG_ENERGY != 0 {
                let (v, r) = rest.split_first_chunk::<2>()?;
                rest = r;
                Some(u16::from_le_bytes(*v))
            } else {
                None
            };
            let mut m = Self { bpm, contact, energy_kj, rr: [0; MAX_RR], rr_len: 0 };
            if flags & FLAG_RR != 0 {
                for (slot, v) in m.rr.iter_mut().zip(rest.as_chunks::<2>().0) {
                    *slot = u16::from_le_bytes(*v);
                    m.rr_len += 1;
                }
            }
            Some(m)
        }

        /// The measurement as a notification of at most `out.len()` bytes, with the oldest RR
        /// intervals that fit; the rest wait for the next (HRS 1.0, RR-Interval). Returns its
        /// length, 0 if not even the rate and energy fit, and how many of [`Self::rr`] it
        /// carries. The rate goes in 8 bits when it fits.
        pub fn encode(&self, out: &mut [u8]) -> (usize, usize) {
            let rate_len = if self.bpm > 0xFF { 2 } else { 1 };
            let fixed = 1 + rate_len + if self.energy_kj.is_some() { 2 } else { 0 };
            if out.len() < fixed {
                return (0, 0);
            }
            let rr = self.rr_len.min((out.len() - fixed) / 2);
            let mut flags = match self.contact {
                Contact::Unsupported => 0,
                Contact::Lost => FLAG_CONTACT_SUPPORTED,
                Contact::Detected => FLAG_CONTACT_SUPPORTED | FLAG_CONTACT_DETECTED,
            };
            let mut n = 1;
            if let Ok(small) = u8::try_from(self.bpm) {
                out[n] = small;
                n += 1;
            } else {
                flags |= FLAG_RATE_U16;
                out[n..n + 2].copy_from_slice(&self.bpm.to_le_bytes());
                n += 2;
            }
            if let Some(kj) = self.energy_kj {
                flags |= FLAG_ENERGY;
                out[n..n + 2].copy_from_slice(&kj.to_le_bytes());
                n += 2;
            }
            if rr > 0 {
                flags |= FLAG_RR;
                for v in &self.rr[..rr] {
                    out[n..n + 2].copy_from_slice(&v.to_le_bytes());
                    n += 2;
                }
            }
            out[0] = flags;
            (n, rr)
        }
    }

    /// An RR interval in 1/1024 s as milliseconds, rounded.
    #[must_use]
    pub const fn rr_ms(rr: u16) -> u32 {
        (rr as u32 * 1000 + 512) / 1024
    }
}

/// Rates from the running revolution totals that cycling sensors send, each with the time its
/// last revolution ended.
pub mod revolutions {
    use crate::{Instant, Millis};

    /// No revolution for this long is a stop, so anything slower than one revolution in it
    /// reads as stopped.
    pub const STALL: Millis = Millis::secs(4);

    /// Turns one running total of one link into a rate; a new link takes a new one.
    #[derive(Clone, Copy, Debug)]
    pub struct Estimator {
        max: u32,
        ticks_per_s: u32,
        max_rpm: u32,
        anchor: Option<Anchor>,
        /// Whether a measurement [`STALL`] after the anchor showed no revolution, so the next pair
        /// spans a stop if its event time can hold one.
        stopped: bool,
        last: Turning,
    }

    #[derive(Clone, Copy, Debug)]
    struct Anchor {
        revolutions: u32,
        last_event: u16,
        /// When a revolution was last seen to end, or the total first seen.
        at: Instant,
        /// Whether `last_event` is a revolution seen to end, rather than one from before the
        /// first measurement, whose age is unknown.
        timed: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Turning {
        Rate(Rate),
        Stopped,
        /// No rate yet, or the total jumped.
        Unknown,
    }

    /// Revolutions over the event time they took.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Rate {
        revolutions: u32,
        ticks: u16,
        ticks_per_s: u32,
    }

    impl Estimator {
        /// A total that wraps after `max`, with event times in `1 / ticks_per_s` s, where a pair
        /// faster than `max_rpm` is a jump in the total.
        pub(super) const fn new(max: u32, ticks_per_s: u32, max_rpm: u32) -> Self {
            Self { max, ticks_per_s, max_rpm, anchor: None, stopped: false, last: Turning::Unknown }
        }

        pub fn update(&mut self, revolutions: u32, last_event: u16, now: Instant) -> Turning {
            let Some(a) = self.anchor else {
                self.anchor = Some(Anchor { revolutions, last_event, at: now, timed: false });
                return self.at(now);
            };
            let revs = revolutions.wrapping_sub(a.revolutions) & self.max;
            if revs == 0 {
                if now.since(a.at) >= STALL {
                    self.stopped = true;
                }
                return self.at(now);
            }
            let ticks = last_event.wrapping_sub(a.last_event);
            if ticks == 0 {
                // A total set with no revolution: count on from the new one.
                self.anchor = Some(Anchor { revolutions, ..a });
                return self.at(now);
            }
            self.anchor = Some(Anchor { revolutions, last_event, at: now, timed: true });
            let gap = now.since(a.at);
            let stopped = core::mem::take(&mut self.stopped);
            let rate = Rate { revolutions: revs, ticks, ticks_per_s: self.ticks_per_s };
            self.last = if !a.timed {
                if gap >= STALL { Turning::Stopped } else { Turning::Unknown }
            } else if gap.0 >= self.wrap_ms() / 2
                || rate.slower_than(STALL)
                || (stopped && Rate { revolutions: 1, ..rate }.slower_than(STALL))
            {
                Turning::Stopped
            } else if rate.scaled(60) > u64::from(self.max_rpm) {
                Turning::Unknown
            } else {
                Turning::Rate(rate)
            };
            self.last
        }

        /// The answer at `now`, which turns to a stop when no revolution ends for [`STALL`].
        #[must_use]
        pub fn at(&self, now: Instant) -> Turning {
            match self.anchor {
                None => Turning::Unknown,
                Some(a) if now.since(a.at) >= STALL => Turning::Stopped,
                Some(_) => self.last,
            }
        }

        fn wrap_ms(&self) -> u32 {
            0x1_0000 * 1000 / self.ticks_per_s
        }
    }

    impl Rate {
        #[must_use]
        pub fn rpm(self) -> u16 {
            u16::try_from(self.scaled(60)).unwrap_or(u16::MAX)
        }

        #[must_use]
        pub fn mm_per_s(self, circumference_mm: u32) -> u32 {
            u32::try_from(self.scaled(u64::from(circumference_mm))).unwrap_or(u32::MAX)
        }

        /// Revolutions a second times `k`, rounded.
        fn scaled(self, k: u64) -> u64 {
            let n = u64::from(self.revolutions) * k * u64::from(self.ticks_per_s);
            let d = u64::from(self.ticks);
            (n + d / 2) / d
        }

        fn slower_than(self, period: Millis) -> bool {
            u64::from(self.revolutions) * u64::from(period.0) * u64::from(self.ticks_per_s)
                < u64::from(self.ticks) * 1000
        }
    }
}

/// The Cycling Speed and Cadence Service (CSCS 1.0).
pub mod csc {
    use super::revolutions::Estimator;

    pub const SERVICE: u16 = 0x1816;
    pub const MEASUREMENT: u16 = 0x2A5B;
    pub const FEATURE: u16 = 0x2A5C;
    pub const SENSOR_LOCATION: u16 = 0x2A5D;
    pub const CONTROL_POINT: u16 = 0x2A55;

    /// Which parts a sensor's measurements carry.
    pub mod feature {
        pub const WHEEL: u16 = 0x0001;
        pub const CRANK: u16 = 0x0002;
        pub const MULTIPLE_LOCATIONS: u16 = 0x0004;
    }

    /// Sensor Location values (GATT Assigned Numbers).
    pub mod location {
        pub const OTHER: u8 = 0;
        pub const TOP_OF_SHOE: u8 = 1;
        pub const IN_SHOE: u8 = 2;
        pub const HIP: u8 = 3;
        pub const FRONT_WHEEL: u8 = 4;
        pub const LEFT_CRANK: u8 = 5;
        pub const RIGHT_CRANK: u8 = 6;
        pub const LEFT_PEDAL: u8 = 7;
        pub const RIGHT_PEDAL: u8 = 8;
        pub const FRONT_HUB: u8 = 9;
        pub const REAR_DROPOUT: u8 = 10;
        pub const CHAINSTAY: u8 = 11;
        pub const REAR_WHEEL: u8 = 12;
        pub const REAR_HUB: u8 = 13;
        pub const CHEST: u8 = 14;
        pub const SPIDER: u8 = 15;
        pub const CHAIN_RING: u8 = 16;
    }

    const WHEEL_LEN: usize = 6;
    const CRANK_LEN: usize = 4;
    pub const MAX_LEN: usize = 1 + WHEEL_LEN + CRANK_LEN;

    const FLAG_WHEEL: u8 = 0x01;
    const FLAG_CRANK: u8 = 0x02;

    const TICKS_PER_S: u32 = 1024;

    /// A faster crank is a jump in its total, not pedalling.
    const CRANK_MAX_RPM: u32 = 2000;
    /// A speed sensor may time a trainer's roller, as small as 94 mm, rather than a wheel.
    const WHEEL_MAX_RPM: u32 = 15_000;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Wheel {
        /// A running total.
        pub revolutions: u32,
        /// When the last revolution ended, in 1/1024 s.
        pub last_event: u16,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Crank {
        /// A running total.
        pub revolutions: u16,
        /// When the last revolution ended, in 1/1024 s.
        pub last_event: u16,
    }

    /// An estimator for [`Crank`] data.
    #[must_use]
    pub const fn crank_estimator() -> Estimator {
        Estimator::new(u16::MAX as u32, TICKS_PER_S, CRANK_MAX_RPM)
    }

    /// An estimator for [`Wheel`] data.
    #[must_use]
    pub const fn wheel_estimator() -> Estimator {
        Estimator::new(u32::MAX, TICKS_PER_S, WHEEL_MAX_RPM)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Measurement {
        pub wheel: Option<Wheel>,
        pub crank: Option<Crank>,
    }

    impl Measurement {
        /// `None` when shorter than its flags promise; bytes past them are ignored.
        #[must_use]
        pub fn decode(b: &[u8]) -> Option<Self> {
            let (&flags, mut rest) = b.split_first()?;
            let wheel = if flags & FLAG_WHEEL != 0 {
                let (revs, r) = rest.split_first_chunk::<4>()?;
                let (time, r) = r.split_first_chunk::<2>()?;
                rest = r;
                Some(Wheel { revolutions: u32::from_le_bytes(*revs), last_event: u16::from_le_bytes(*time) })
            } else {
                None
            };
            let crank = if flags & FLAG_CRANK != 0 {
                let (revs, r) = rest.split_first_chunk::<2>()?;
                let (time, _) = r.split_first_chunk::<2>()?;
                Some(Crank { revolutions: u16::from_le_bytes(*revs), last_event: u16::from_le_bytes(*time) })
            } else {
                None
            };
            Some(Self { wheel, crank })
        }

        /// Returns the length written, or 0 when `out` is too short; [`MAX_LEN`] always fits.
        pub fn encode(&self, out: &mut [u8]) -> usize {
            let len = 1
                + if self.wheel.is_some() { WHEEL_LEN } else { 0 }
                + if self.crank.is_some() { CRANK_LEN } else { 0 };
            if out.len() < len {
                return 0;
            }
            let mut flags = 0;
            let mut n = 1;
            if let Some(w) = self.wheel {
                flags |= FLAG_WHEEL;
                out[n..n + 4].copy_from_slice(&w.revolutions.to_le_bytes());
                out[n + 4..n + 6].copy_from_slice(&w.last_event.to_le_bytes());
                n += WHEEL_LEN;
            }
            if let Some(c) = self.crank {
                flags |= FLAG_CRANK;
                out[n..n + 2].copy_from_slice(&c.revolutions.to_le_bytes());
                out[n + 2..n + 4].copy_from_slice(&c.last_event.to_le_bytes());
                n += CRANK_LEN;
            }
            out[0] = flags;
            n
        }
    }
}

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

/// The Cycling Speed and Cadence Service (CSCS 1.0): service 0x1816, CSC Measurement 0x2A5B
/// (notified), CSC Feature 0x2A5C (read), Sensor Location 0x2A5D (read). The SC Control Point
/// (0x2A55) resets the wheel count and sets the location; nothing here needs it.
///
/// A sensor sends running totals, not rates: each part of a measurement is a revolution count
/// and the time of the last revolution, in 1/1024 s. A rate comes from two measurements, by
/// [`Crank::rpm_since`] or [`Wheel::mm_per_s_since`]. Both counts and times wrap, and a time
/// wraps every 64 s, so two measurements further apart than that give a wrong rate: start
/// again after a gap that long.
pub mod csc {
    pub const SERVICE: u16 = 0x1816;
    pub const MEASUREMENT: u16 = 0x2A5B;
    pub const FEATURE: u16 = 0x2A5C;
    pub const SENSOR_LOCATION: u16 = 0x2A5D;
    pub const CONTROL_POINT: u16 = 0x2A55;

    /// CSC Feature bits (a 16-bit value): which parts this sensor's measurements carry.
    pub mod feature {
        pub const WHEEL: u16 = 0x0001;
        pub const CRANK: u16 = 0x0002;
        pub const MULTIPLE_LOCATIONS: u16 = 0x0004;
    }

    /// Sensor Location values (the GATT assigned numbers, shared with RSC and Cycling Power).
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

    /// The longest measurement: flags, wheel (4 + 2), crank (2 + 2).
    pub const MAX_LEN: usize = 1 + 6 + 4;

    const FLAG_WHEEL: u8 = 0x01;
    const FLAG_CRANK: u8 = 0x02;

    /// Event times tick at 1024 a second.
    const TICKS_PER_S: u64 = 1024;

    /// Wheel revolution data.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Wheel {
        /// Cumulative wheel revolutions.
        pub revolutions: u32,
        /// When the last revolution ended, in 1/1024 s.
        pub last_event: u16,
    }

    /// Crank revolution data.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Crank {
        /// Cumulative crank revolutions.
        pub revolutions: u16,
        /// When the last revolution ended, in 1/1024 s.
        pub last_event: u16,
    }

    impl Wheel {
        /// Speed in millimetres a second from `earlier` to `self`, for a wheel of
        /// `circumference_mm`, rounded. `None` when no revolution has ended since: the same
        /// event time, or a count that did not move. A wheel that has stopped sends that until
        /// it turns again, so the caller times out to zero.
        #[must_use]
        pub fn mm_per_s_since(self, earlier: Self, circumference_mm: u32) -> Option<u32> {
            let revs = self.revolutions.wrapping_sub(earlier.revolutions);
            let ticks = self.last_event.wrapping_sub(earlier.last_event);
            if revs == 0 || ticks == 0 {
                return None;
            }
            let mm = u64::from(revs) * u64::from(circumference_mm) * TICKS_PER_S;
            u32::try_from(div_round(mm, u64::from(ticks))).ok()
        }
    }

    impl Crank {
        /// Cadence in revolutions a minute from `earlier` to `self`, rounded. `None` when no
        /// revolution has ended since: the same event time, or a count that did not move. A
        /// crank that has stopped sends that until it turns again, so the caller times out to
        /// zero.
        #[must_use]
        pub fn rpm_since(self, earlier: Self) -> Option<u16> {
            let revs = self.revolutions.wrapping_sub(earlier.revolutions);
            let ticks = self.last_event.wrapping_sub(earlier.last_event);
            if revs == 0 || ticks == 0 {
                return None;
            }
            u16::try_from(div_round(u64::from(revs) * 60 * TICKS_PER_S, u64::from(ticks))).ok()
        }
    }

    const fn div_round(n: u64, d: u64) -> u64 {
        (n + d / 2) / d
    }

    /// One CSC Measurement: wheel data, crank data, either or both.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Measurement {
        pub wheel: Option<Wheel>,
        pub crank: Option<Crank>,
    }

    impl Measurement {
        /// A notification's bytes: flags, then wheel data if flagged, then crank data if
        /// flagged. A value too short for what its flags promise is refused; bytes past them
        /// are ignored, for fields a later revision may add.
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

        /// The measurement as a notification. Returns its length, 0 if `out` is shorter than
        /// it; [`MAX_LEN`] always fits.
        pub fn encode(&self, out: &mut [u8]) -> usize {
            let len = 1 + if self.wheel.is_some() { 6 } else { 0 } + if self.crank.is_some() { 4 } else { 0 };
            if out.len() < len {
                return 0;
            }
            let mut flags = 0;
            let mut n = 1;
            if let Some(w) = self.wheel {
                flags |= FLAG_WHEEL;
                out[n..n + 4].copy_from_slice(&w.revolutions.to_le_bytes());
                out[n + 4..n + 6].copy_from_slice(&w.last_event.to_le_bytes());
                n += 6;
            }
            if let Some(c) = self.crank {
                flags |= FLAG_CRANK;
                out[n..n + 2].copy_from_slice(&c.revolutions.to_le_bytes());
                out[n + 2..n + 4].copy_from_slice(&c.last_event.to_le_bytes());
                n += 4;
            }
            out[0] = flags;
            n
        }
    }
}

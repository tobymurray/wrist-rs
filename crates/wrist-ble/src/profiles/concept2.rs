//! Concept2 PM5 notifications on the multiplexed characteristic, each led by its identifier:
//! Concept2 PM CSAFE Communication Definition, Bluetooth tables 14 and 15,
//! <https://www.concept2.com/support/software-development>.

use crate::BluetoothUuid;

pub const SERVICE: BluetoothUuid = BluetoothUuid::from_u128(0xCE06_0030_43E5_11E4_916C_0800_200C_9A66);
pub const MULTIPLEXED: BluetoothUuid = BluetoothUuid::from_u128(0xCE06_0080_43E5_11E4_916C_0800_200C_9A66);

/// Whether an advertiser is a PM5, by its discovery or rowing service or by its name.
pub fn advertised(name: Option<&[u8]>, mut services: impl Iterator<Item = [u8; 16]>) -> bool {
    name.is_some_and(|n| n == b"PM5" || n.starts_with(b"PM5 "))
        || services.any(|s| matches!(u128::from_le_bytes(s),
            0xCE06_0000_43E5_11E4_916C_0800_200C_9A66 | 0xCE06_0030_43E5_11E4_916C_0800_200C_9A66))
}

/// One multiplexed notification, in the PM5's own integer units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measurement {
    Status {
        elapsed_cs: u32,
        distance_dm: u32,
        workout_state: u8,
        rowing_state: u8,
        drag: u8,
    },
    Pace {
        elapsed_cs: u32,
        speed_mm_s: u16,
        strokes_min: u8,
        heart_rate: Option<u8>,
        pace_cs: u16,
        average_watts: u16,
    },
    Stroke {
        elapsed_cs: u32,
        watts: u16,
        count: u16,
    },
}

fn u24(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], 0])
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

impl Measurement {
    /// `None` for an unknown identifier or a payload short of the fields read here.
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let (&id, b) = packet.split_first()?;
        Some(match id {
            0x31 => {
                let b = b.get(..19)?;
                Self::Status {
                    elapsed_cs: u24(b),
                    distance_dm: u24(&b[3..]),
                    workout_state: b[8],
                    rowing_state: b[9],
                    drag: b[18],
                }
            }
            0x32 => {
                let b = b.get(..18)?;
                Self::Pace {
                    elapsed_cs: u24(b),
                    speed_mm_s: u16_at(b, 3),
                    strokes_min: b[5],
                    heart_rate: (b[6] != 255).then_some(b[6]),
                    pace_cs: u16_at(b, 7),
                    average_watts: u16_at(b, 16),
                }
            }
            0x36 => {
                let b = b.get(..15)?;
                Self::Stroke { elapsed_cs: u24(b), watts: u16_at(b, 3), count: u16_at(b, 7) }
            }
            _ => return None,
        })
    }
}

/// The latest notification of each kind, with when it arrived.
#[derive(Clone, Copy, Debug)]
pub struct Stream {
    status: Option<(u64, Measurement)>,
    pace: Option<(u64, Measurement)>,
    stroke: Option<(u64, Measurement)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    /// The PM5's time into its piece, in hundredths of a second, as its status gave it.
    pub elapsed_cs: u32,
    pub distance_dm: u32,
    pub speed_mm_s: Option<u16>,
    pub strokes_min: Option<u8>,
    pub watts: Option<u16>,
    pub heart_rate: Option<u8>,
}

impl Stream {
    pub const EMPTY: Self = Self { status: None, pace: None, stroke: None };

    pub fn observe(&mut self, at_ms: u64, measurement: Measurement) {
        if let Measurement::Status { elapsed_cs: next, .. } = measurement {
            if let Some((_, Measurement::Status { elapsed_cs: previous, .. })) = self.status {
                if next < previous {
                    self.pace = None;
                    self.stroke = None;
                }
            }
        }
        let slot = match measurement {
            Measurement::Status { .. } => &mut self.status,
            Measurement::Pace { .. } => &mut self.pace,
            Measurement::Stroke { .. } => &mut self.stroke,
        };
        *slot = Some((at_ms, measurement));
    }

    /// None without fresh status, and zero rates whenever the status says the rower is idle.
    #[must_use]
    pub fn sample(&self, now_ms: u64) -> Option<Sample> {
        let fresh = |at: u64| now_ms.saturating_sub(at) <= 5_000;
        let (at, Measurement::Status { elapsed_cs, distance_dm, rowing_state, .. }) = self.status?
        else {
            return None;
        };
        if !fresh(at) {
            return None;
        }
        let mut sample = Sample {
            elapsed_cs,
            distance_dm,
            speed_mm_s: None,
            strokes_min: None,
            watts: None,
            heart_rate: None,
        };
        if let Some((
            at,
            Measurement::Pace { elapsed_cs: t, speed_mm_s, strokes_min, heart_rate, .. },
        )) = self.pace
        {
            if fresh(at) && t.abs_diff(elapsed_cs) <= 500 {
                sample.speed_mm_s = (speed_mm_s != u16::MAX).then_some(speed_mm_s);
                sample.strokes_min = (strokes_min != 255).then_some(strokes_min);
                sample.heart_rate = heart_rate;
            }
        }
        if let Some((at, Measurement::Stroke { elapsed_cs: t, watts, .. })) = self.stroke {
            if now_ms.saturating_sub(at) <= 8_000 && t.abs_diff(elapsed_cs) <= 800 {
                sample.watts = (watts != u16::MAX).then_some(watts);
            }
        }
        if rowing_state == 0 {
            sample.speed_mm_s = Some(0);
            sample.strokes_min = Some(0);
            sample.watts = Some(0);
        }
        Some(sample)
    }
}

//! One second of an activity, as its channels store it.

use crate::format::{reading, Channels, NO_POSITION, NO_READING, SAMPLE_BYTES};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub heart_rate: Option<u8>,
    pub rower: Rower,
    /// Latitude and longitude in 1e-7 degrees.
    pub position: Option<(i32, i32)>,
}

/// A rower's measurements for one second, each missing when it did not arrive, so that a rower
/// at rest reads zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rower {
    /// Since the activity's start.
    pub distance_cm: Option<u32>,
    pub speed_mm_s: Option<u16>,
    pub watts: Option<u16>,
    pub strokes_min: Option<u8>,
}

/// A frame as [`Sample::encode`] lays it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    bytes: [u8; SAMPLE_BYTES],
    len: u8,
}

impl Frame {
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or_default()
    }
}

impl Sample {
    /// The frame `channels` store for this second, or `None` for channels that hold no frame;
    /// what they have no channel for is left out.
    #[must_use]
    pub fn encode(self, channels: Channels) -> Option<Frame> {
        channels.frames_per_quad()?;
        let mut frame = Frame { bytes: [NO_READING; SAMPLE_BYTES], len: 0 };
        let mut put = |bytes: &[u8]| {
            let at = usize::from(frame.len);
            if let Some(dst) = frame.bytes.get_mut(at..at.saturating_add(bytes.len())) {
                dst.copy_from_slice(bytes);
            }
            frame.len = frame.len.saturating_add(u8::try_from(bytes.len()).unwrap_or(u8::MAX));
        };
        if channels.has(Channels::HEART_RATE) {
            put(&[self.heart_rate.unwrap_or(NO_READING)]);
        }
        if channels.has(Channels::ROWER) {
            let r = self.rower;
            put(&r.distance_cm.unwrap_or(u32::MAX).to_le_bytes());
            put(&r.speed_mm_s.unwrap_or(u16::MAX).to_le_bytes());
            put(&r.watts.unwrap_or(u16::MAX).to_le_bytes());
            put(&[r.strokes_min.unwrap_or(u8::MAX)]);
        }
        if channels.has(Channels::POSITION) {
            let (lat, lon) = self.position.unwrap_or((NO_POSITION, NO_POSITION));
            put(&lat.to_le_bytes());
            put(&lon.to_le_bytes());
        }
        Some(frame)
    }

    /// The second `frame` holds under `channels`, or `None` unless it is a whole frame of them; a
    /// position off the globe reads as no fix.
    #[must_use]
    pub fn decode(channels: Channels, frame: &[u8]) -> Option<Self> {
        if frame.len() != usize::from(channels.frame_len()?) {
            return None;
        }
        let mut rest = frame;
        let mut take = |n: usize| {
            let (head, tail) = rest.split_at_checked(n)?;
            rest = tail;
            Some(head)
        };
        let mut sample = Self::default();
        if channels.has(Channels::HEART_RATE) {
            sample.heart_rate = reading(*take(1)?.first()?);
        }
        if channels.has(Channels::ROWER) {
            let distance = u32::from_le_bytes(take(4)?.try_into().ok()?);
            let speed = u16::from_le_bytes(take(2)?.try_into().ok()?);
            let watts = u16::from_le_bytes(take(2)?.try_into().ok()?);
            let strokes = *take(1)?.first()?;
            sample.rower = Rower {
                distance_cm: (distance != u32::MAX).then_some(distance),
                speed_mm_s: (speed != u16::MAX).then_some(speed),
                watts: (watts != u16::MAX).then_some(watts),
                strokes_min: (strokes != u8::MAX).then_some(strokes),
            };
        }
        if channels.has(Channels::POSITION) {
            let lat = i32::from_le_bytes(take(4)?.try_into().ok()?);
            let lon = i32::from_le_bytes(take(4)?.try_into().ok()?);
            sample.position = ((-900_000_000..=900_000_000).contains(&lat)
                && (-1_800_000_000..=1_800_000_000).contains(&lon))
            .then_some((lat, lon));
        }
        Some(sample)
    }
}

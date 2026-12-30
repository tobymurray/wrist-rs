use core::ops::Range;

/// Sectors in a slot of the index.
pub const SLOT_SECTORS: u32 = 4;
/// Sectors in a unit of data.
pub const UNIT_SECTORS: u32 = 8;
/// Bytes in a unit of data.
pub const UNIT_BYTES: u32 = 4096;

/// The superblock's copies, apart so that what spoils one's neighbours leaves the other.
pub(crate) const SUPERBLOCKS: [u32; 2] = [0, 1024];
const INDEX: u32 = 2048;

/// Units a part of a recording may take in however small a ring.
const SMALL: u32 = 256;
/// Sectors between the parts, so that what spoils one's neighbours leaves the other.
const APART: u32 = SUPERBLOCKS[1];

/// Which records a part of the area is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Workouts,
    Captures,
    /// The workouts' part, taking captures too, for tests.
    #[cfg(feature = "fake")]
    Mixed,
}

/// Where a part has its index and its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ring {
    /// Where the slots start.
    index: u32,
    slots: u32,
    /// Where the data starts.
    data: u32,
    units: u32,
}

/// How an area is divided: a part for workouts, and after it one for captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    sectors: u32,
    workouts: Ring,
    captures: Ring,
}

/// The sectors an index of `slots` takes, up to where data can start; `None` for too few slots, or
/// too many.
const fn index_sectors(slots: u32) -> Option<u32> {
    if slots < 2 {
        return None;
    }
    // The slots, and after them the copies of their intents.
    match slots.checked_mul(SLOT_SECTORS + 1) {
        Some(index) => index.checked_next_multiple_of(UNIT_SECTORS),
        None => None,
    }
}

impl Shape {
    /// An area of `sectors`: `capture_slots` and `captures` units for the captures, `slots` and the
    /// rest for the workouts. `None` for a part with no room for data or without two slots.
    #[must_use]
    pub const fn new(sectors: u32, slots: u32, capture_slots: u32, captures: u32) -> Option<Self> {
        if captures == 0 {
            return None;
        }
        let Some(index) = index_sectors(slots) else { return None };
        let Some(data) = INDEX.checked_add(index) else { return None };
        let Some(capture_index) = index_sectors(capture_slots) else { return None };
        let Some(capture_data) = captures.checked_mul(UNIT_SECTORS) else { return None };
        // From the area's end back.
        let end = sectors.wrapping_div(UNIT_SECTORS).wrapping_mul(UNIT_SECTORS);
        let Some(captures_at) = end.checked_sub(capture_data) else { return None };
        let Some(captures_from) = captures_at.checked_sub(capture_index) else { return None };
        let Some(workouts_to) = captures_from.checked_sub(APART) else { return None };
        match workouts_to.checked_sub(data) {
            Some(rest) if rest >= UNIT_SECTORS => Some(Self {
                sectors,
                workouts: Ring {
                    index: INDEX,
                    slots,
                    data,
                    units: rest.wrapping_div(UNIT_SECTORS),
                },
                captures: Ring {
                    index: captures_from,
                    slots: capture_slots,
                    data: captures_at,
                    units: captures,
                },
            }),
            _ => None,
        }
    }

    #[must_use]
    pub const fn sectors(self) -> u32 {
        self.sectors
    }

    pub(crate) const fn ring(self, part: Part) -> Ring {
        match part {
            Part::Captures => self.captures,
            _ => self.workouts,
        }
    }

    /// Units from the workouts' first to the captures' first.
    pub(crate) const fn units_to_captures(self) -> u32 {
        self.captures.data.saturating_sub(self.workouts.data).wrapping_div(UNIT_SECTORS)
    }
}

impl Ring {
    pub const fn slots(self) -> u32 {
        self.slots
    }

    pub const fn units(self) -> u32 {
        self.units
    }

    /// The units a part of a recording may take. A record goes whole, so one of all the ring would
    /// take nearly all of its recording with it.
    pub fn longest(self) -> u32 {
        self.units.wrapping_div(8).max(SMALL)
    }

    /// The sectors of its index.
    pub const fn index(self) -> Range<u32> {
        self.index..self.data
    }

    /// Where record `seq`'s slot starts.
    pub fn slot(self, seq: u32) -> u32 {
        let slot = seq.checked_rem(self.slots).unwrap_or(0);
        self.index.saturating_add(slot.saturating_mul(SLOT_SECTORS))
    }

    /// Where the copy of record `seq`'s intent is, apart from its slot so that what spoils one's
    /// neighbours leaves the other.
    pub fn copy(self, seq: u32) -> u32 {
        let slot = seq.checked_rem(self.slots).unwrap_or(0);
        self.slot(0).saturating_add(self.slots.saturating_mul(SLOT_SECTORS)).saturating_add(slot)
    }

    /// Where unit `unit` starts.
    pub fn unit(self, unit: u32) -> u32 {
        self.data.saturating_add(unit.saturating_mul(UNIT_SECTORS))
    }
}

/// Chunks of a stream that follow a unit of their marks, a sector each.
const EXTENT: u32 = UNIT_SECTORS;
/// With the unit of marks before them.
const MARKED: u32 = EXTENT + 1;

/// Where a stream has chunk `n`: its unit, from the run's start.
pub(crate) fn chunk_unit(n: u32) -> u32 {
    n.saturating_add(n.wrapping_div(EXTENT)).saturating_add(1)
}

/// Where a stream has what says chunk `n` is held: a unit from the run's start, and its sector.
pub(crate) fn chunk_mark(n: u32) -> (u32, u32) {
    (n.wrapping_div(EXTENT).saturating_mul(MARKED), n.wrapping_rem(EXTENT))
}

/// Whether a stream's unit, from the run's start, holds no chunk.
pub(crate) fn is_marks(unit: u32) -> bool {
    unit.wrapping_rem(MARKED) == 0
}

/// The units a stream of `chunks` takes.
pub(crate) fn stream_units(chunks: u32) -> u32 {
    chunks.checked_sub(1).map_or(0, |last| chunk_unit(last).saturating_add(1))
}

/// The most chunks `units` hold.
pub(crate) fn chunks_in(units: u32) -> u32 {
    units.saturating_sub(units.div_ceil(MARKED))
}

/// The units `bytes` take.
pub(crate) fn units_of(bytes: u32) -> u32 {
    bytes.div_ceil(UNIT_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_do_not_overlap_and_end_inside_the_area() {
        for (sectors, slots, capture_slots, captures) in [
            (204_800, 4096, 128, 11_264),
            (2048 + 24 + 8 * 40 + 1024 + 16 + 8 * 3, 4, 2, 3),
            (2048 + 16 + 8 * 9 + 1024 + 16 + 8 + 5, 3, 3, 1),
        ] {
            let shape = Shape::new(sectors, slots, capture_slots, captures).unwrap();
            let mut from = 2048;
            for (part, slots) in [(Part::Workouts, slots), (Part::Captures, capture_slots)] {
                let s = shape.ring(part);
                assert_eq!(s.slot(0), s.index().start);
                assert!((from..from + UNIT_SECTORS).contains(&s.slot(0)), "{part:?}");
                assert_eq!(s.slot(slots), s.slot(0));
                assert_eq!(s.slot(slots - 1) + SLOT_SECTORS, s.copy(0));
                assert_eq!(s.copy(slots), s.copy(0));
                assert!(s.copy(slots - 1) < s.unit(0));
                assert!(s.unit(0) - s.copy(slots - 1) <= UNIT_SECTORS);
                assert_eq!((s.unit(0) % UNIT_SECTORS, s.index().end), (0, s.unit(0)));
                from = s.unit(s.units()) + 1024;
            }
            let end = from - 1024;
            assert!(end <= sectors && sectors - end < UNIT_SECTORS);
            assert_eq!(shape.ring(Part::Captures).units(), captures);
        }
        let watch = Shape::new(204_800, 4096, 128, 11_264).unwrap();
        assert_eq!(watch.ring(Part::Workouts).units(), 11_312);
    }

    #[test]
    fn a_streams_chunks_and_marks_fill_its_run() {
        let mut next = 0;
        for n in 0..100 {
            let (marks, sector) = chunk_mark(n);
            if sector == 0 {
                assert_eq!(marks, next);
                assert!(is_marks(next));
                next += 1;
            }
            assert_eq!(chunk_unit(n), next);
            assert!(!is_marks(next));
            next += 1;
            assert_eq!(stream_units(n + 1), next);
            assert_eq!(chunks_in(next), n + 1);
        }
        assert_eq!((stream_units(0), chunks_in(0), chunks_in(1), chunks_in(10)), (0, 0, 0, 8));
    }

    #[test]
    fn an_area_without_room_has_no_shape() {
        let least = 2048 + 24 + 8 + 1024 + 16 + 8;
        assert!(Shape::new(least, 4, 2, 1).is_some());
        assert_eq!(Shape::new(least - 1, 4, 2, 1), None);
        assert_eq!(Shape::new(least, 4, 2, 2), None);
        assert_eq!(Shape::new(10_000, 4, 2, 0), None);
        assert_eq!(Shape::new(10_000, 1, 2, 1), None);
        assert_eq!(Shape::new(10_000, 2, 1, 1), None);
        for most in [(u32::MAX, 2, 1), (2, u32::MAX, 1), (2, 2, u32::MAX)] {
            assert_eq!(Shape::new(u32::MAX, most.0, most.1, most.2), None);
        }
    }
}

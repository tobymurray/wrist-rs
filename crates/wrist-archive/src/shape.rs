/// Sectors in a slot of the index.
pub const SLOT_SECTORS: u32 = 4;
/// Sectors in a unit of data.
pub const UNIT_SECTORS: u32 = 8;
/// Bytes in a unit of data.
pub const UNIT_BYTES: u32 = 4096;

/// The superblock's copies, apart so that what spoils one's neighbours leaves the other.
pub(crate) const SUPERBLOCKS: [u32; 2] = [0, 1024];
pub(crate) const INDEX: u32 = 2048;

/// How an area is divided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    sectors: u32,
    slots: u32,
    /// Where the data starts.
    data: u32,
    units: u32,
}

impl Shape {
    /// An area of `sectors` with an index of `slots`, or `None` for one with no room for data
    /// or without two slots.
    #[must_use]
    pub const fn new(sectors: u32, slots: u32) -> Option<Self> {
        if slots < 2 {
            return None;
        }
        // The slots, and after them the copies of their intents.
        let Some(index) = slots.checked_mul(SLOT_SECTORS + 1) else { return None };
        let Some(data) = index.checked_add(INDEX) else { return None };
        // Data starts on a unit of the area.
        let Some(data) = data.checked_next_multiple_of(UNIT_SECTORS) else { return None };
        match sectors.checked_sub(data) {
            Some(rest) if rest >= UNIT_SECTORS => {
                Some(Self { sectors, slots, data, units: rest.wrapping_div(UNIT_SECTORS) })
            }
            _ => None,
        }
    }

    #[must_use]
    pub const fn sectors(self) -> u32 {
        self.sectors
    }

    #[must_use]
    pub const fn slots(self) -> u32 {
        self.slots
    }

    #[must_use]
    pub const fn units(self) -> u32 {
        self.units
    }

    /// Where record `seq`'s slot starts.
    pub(crate) fn slot(self, seq: u32) -> u32 {
        let slot = seq.checked_rem(self.slots).unwrap_or(0);
        INDEX.saturating_add(slot.saturating_mul(SLOT_SECTORS))
    }

    /// Where the copy of record `seq`'s intent is, apart from its slot so that what spoils one's
    /// neighbours leaves the other.
    pub(crate) fn copy(self, seq: u32) -> u32 {
        let slot = seq.checked_rem(self.slots).unwrap_or(0);
        self.slot(0).saturating_add(self.slots.saturating_mul(SLOT_SECTORS)).saturating_add(slot)
    }

    /// Where unit `unit` starts.
    pub(crate) fn unit(self, unit: u32) -> u32 {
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
        for (sectors, slots) in
            [(204_800, 4096), (2048 + 20 + 8 * 40, 4), (2048 + 15 + 1 + 8 * 9 + 5, 3)]
        {
            let s = Shape::new(sectors, slots).unwrap();
            assert_eq!(s.slot(0), 2048);
            assert_eq!(s.slot(slots), 2048);
            assert_eq!(s.slot(slots - 1) + SLOT_SECTORS, s.copy(0));
            assert_eq!(s.copy(slots), s.copy(0));
            assert!(s.copy(slots - 1) < s.unit(0));
            assert!(s.unit(0) - s.copy(slots - 1) <= UNIT_SECTORS);
            assert_eq!(s.unit(0) % UNIT_SECTORS, 0);
            assert!(s.unit(s.units()) <= sectors && sectors - s.unit(s.units()) < UNIT_SECTORS);
        }
        assert_eq!(Shape::new(204_800, 4096).unwrap().units(), 22_784);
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
        assert_eq!(Shape::new(2048 + 24 + 7, 4), None);
        assert!(Shape::new(2048 + 24 + 8, 4).is_some());
        assert_eq!(Shape::new(10_000, 1), None);
        assert_eq!(Shape::new(u32::MAX, u32::MAX), None);
    }
}

//! The runs of sectors the stock firmware divides the card into (`HARDWARE.md`, "eMMC regions under
//! stock").

use crate::sector::Sector;

/// One run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub name: &'static str,
    pub first: u32,
    pub sectors: u32,
}

impl Run {
    /// Where on the card `count` of its sectors from its own sector `at` are, and how many; `None`
    /// if they are not all in it.
    pub(crate) fn place(self, at: u32, count: usize) -> Option<(u32, u16)> {
        let count = u16::try_from(count).ok().filter(|&n| n > 0)?;
        let end = at.checked_add(u32::from(count))?;
        let first = self.first.checked_add(at)?;
        (end <= self.sectors).then_some((first, count))
    }

    /// The sector after its last.
    #[must_use]
    pub const fn end(self) -> u32 {
        self.first.saturating_add(self.sectors)
    }
}

/// The bootloader's drive.
pub const UPD: Run = Run { name: "UPD", first: 0, sectors: 204_800 };
/// The stock firmware's own files.
pub const SYS: Run = Run { name: "SYS", first: 204_800, sectors: 204_800 };
pub const GUI: Run = Run { name: "GUI", first: 409_600, sectors: 204_800 };
/// The stock firmware's drive.
pub const USR: Run = Run { name: "USR", first: 614_400, sectors: 6_862_080 };

/// Where wrist-rs keeps its archive.
pub const ARCHIVE: Run = GUI;
const _: () = assert!(ARCHIVE.first >= SYS.end() && ARCHIVE.end() <= USR.first);

pub const RUNS: [Run; 4] = [UPD, SYS, GUI, USR];

/// What a run's first sector looks like, of what the stock firmware puts there.
#[must_use]
pub fn describe(first: &Sector) -> &'static str {
    match first.0 {
        _ if first.is_blank() => "blank",
        [.., 0x55, 0xAA] if first.0.get(450) == Some(&0x07) => "a partition table: exFAT",
        [.., 0x55, 0xAA] => "a partition table",
        _ => "data",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runs_follow_one_another() {
        let mut at = 0;
        for run in RUNS {
            assert_eq!(run.first, at, "{}", run.name);
            at = run.end();
        }
        assert_eq!(at, 7_476_480);
    }

    #[test]
    fn a_place_stays_in_its_run() {
        for run in RUNS {
            assert_eq!(run.place(run.sectors - 1, 1), Some((run.end() - 1, 1)));
            assert_eq!(run.place(run.sectors - 8, 8), Some((run.end() - 8, 8)));
            for (at, count) in [
                (run.sectors - 1, 2),
                (run.sectors, 1),
                (u32::MAX, 1),
                (u32::MAX - 1, 8),
                (0, 0),
                (0, 65_536),
            ] {
                assert_eq!(run.place(at, count), None, "{at} {count}");
            }
        }
    }

    #[test]
    fn a_first_sector_of_one_byte_over_and_over_is_blank_only_if_erased() {
        assert_eq!(describe(&Sector::ZERO), "blank");
        assert_eq!(describe(&Sector([0xFF; 512])), "blank");
        assert_eq!(describe(&Sector([0x42; 512])), "data");
        let mut table = Sector::ZERO;
        table.0[510..].copy_from_slice(&[0x55, 0xAA]);
        assert_eq!(describe(&table), "a partition table");
        table.0[450] = 7;
        assert_eq!(describe(&table), "a partition table: exFAT");
    }
}

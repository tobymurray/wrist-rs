//! Every flash page's owner, with the mirror rule checked at compile time: an erase that loses
//! its bank select erases the same page of the other bank (RM0456 7.3.6).

use core::marker::PhantomData;
use core::ops::Range;

use crate::plan::{BANK1_BASE, BANK2_BASE, PAGE_SIZE_U32};
use crate::survey::Area;

pub const PAGES_PER_BANK: u16 = 256;

/// A bank, as a type, so that one bank's pages cannot stand for the other's.
pub trait Bank: Copy {
    const AREA: Area;
    const BASE: u32;
    /// What an erase here reaches if it loses its bank select.
    type Other: Bank;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bank1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bank2;

impl Bank for Bank1 {
    const AREA: Area = Area::Bank1;
    const BASE: u32 = BANK1_BASE;
    type Other = Bank2;
}

impl Bank for Bank2 {
    const AREA: Area = Area::Bank2;
    const BASE: u32 = BANK2_BASE;
    type Other = Bank1;
}

/// A run of pages of bank `B`, numbered within the bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pages<B: Bank> {
    start: u16,
    end: u16,
    bank: PhantomData<B>,
}

impl<B: Bank> Pages<B> {
    /// Pages `start` up to `end`.
    ///
    /// # Panics
    /// Unless there is at least one, inside the bank.
    #[must_use]
    pub const fn new(start: u16, end: u16) -> Self {
        assert!(start < end && end <= PAGES_PER_BANK);
        Self { start, end, bank: PhantomData }
    }

    #[must_use]
    pub const fn page(page: u16) -> Self {
        Self::new(page, page + 1)
    }

    #[must_use]
    pub const fn start(&self) -> u16 {
        self.start
    }

    #[must_use]
    pub const fn end(&self) -> u16 {
        self.end
    }

    #[must_use]
    pub const fn range(&self) -> Range<u16> {
        self.start..self.end
    }

    #[must_use]
    pub const fn len(&self) -> u16 {
        self.end - self.start
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }

    #[must_use]
    pub const fn contains(&self, page: u16) -> bool {
        page >= self.start && page < self.end
    }

    /// The `i`th page, 0 first, as a page of the bank; `None` past the end.
    #[must_use]
    pub const fn nth(&self, i: u16) -> Option<u16> {
        if i < self.len() {
            Some(self.start + i)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn area(&self) -> Area {
        B::AREA
    }

    /// Where page `page` of the bank is mapped.
    #[must_use]
    pub const fn address(&self, page: u16) -> u32 {
        B::BASE + page as u32 * PAGE_SIZE_U32
    }

    #[must_use]
    pub const fn base(&self) -> u32 {
        self.address(self.start)
    }

    /// In bytes.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.len() as u32 * PAGE_SIZE_U32
    }

    /// The same page numbers in the other bank.
    #[must_use]
    pub const fn opposite(&self) -> Pages<B::Other> {
        Pages::new(self.start, self.end)
    }

    #[must_use]
    pub const fn within(&self, outer: &Self) -> bool {
        self.start >= outer.start && self.end <= outer.end
    }

    #[must_use]
    pub const fn disjoint(&self, other: &Self) -> bool {
        self.end <= other.start || other.end <= self.start
    }
}

pub mod bank1 {
    use super::{Bank1, Pages};

    /// The vendor bootloader; never written.
    pub const BOOTLOADER: Pages<Bank1> = Pages::new(0, 20);
    /// UNA's shared C library (`HARDWARE.md`); never written.
    pub const LIBRARY: Pages<Bank1> = Pages::new(20, 48);
    pub const LOADER: Pages<Bank1> = Pages::new(48, 52);
    /// As many pages as one state page can count through a swap and a revert.
    pub const ACTIVE: Pages<Bank1> = Pages::new(52, 179);
    /// embassy-boot's swap and revert state.
    pub const STATE: u16 = 179;
    /// Never written by wrist-rs.
    pub const UNUSED: Pages<Bank1> = Pages::new(180, 198);
    /// Language packs, never executed.
    pub const GLYPH_STORE: Pages<Bank1> = Pages::new(198, 256);
}

pub mod bank2 {
    use super::{Bank2, Pages};

    /// The stock kernel's last pages, under stock.
    pub const STOCK_SPILL: Pages<Bank2> = Pages::new(0, 24);
    /// Never written by wrist-rs, being opposite the library.
    pub const RESERVE: Pages<Bank2> = Pages::new(24, 48);
    /// The next application, and after a swap the one it replaced: one page more than active.
    pub const DFU: Pages<Bank2> = Pages::new(48, 176);
    /// Never written, being opposite active's last pages and the state.
    pub const GUARD: Pages<Bank2> = Pages::new(176, 180);
    pub const SETTINGS: Pages<Bank2> = Pages::new(180, 182);
    /// `wrist-workout`'s log.
    pub const WORKOUT_LOG: Pages<Bank2> = Pages::new(182, 246);
    pub const ALARMS: Pages<Bank2> = Pages::new(246, 248);
    /// The archive's failures.
    pub const FAILURES: Pages<Bank2> = Pages::new(248, 250);
    /// Never written.
    pub const SPARE: Pages<Bank2> = Pages::new(250, 256);
}

/// Every bank 1 region, in page order.
const BANK1: [Pages<Bank1>; 7] = [
    bank1::BOOTLOADER,
    bank1::LIBRARY,
    bank1::LOADER,
    bank1::ACTIVE,
    Pages::page(bank1::STATE),
    bank1::UNUSED,
    bank1::GLYPH_STORE,
];

const _: () = assert!(bank2::DFU.len() == bank1::ACTIVE.len() + 1);
/// embassy-boot's `assert_partitions`: two words, then four a page, each a quad-word.
const _: () = assert!(2 + 4 * bank1::ACTIVE.len() as usize <= crate::plan::PAGE_SIZE / crate::plan::QUADWORD);

/// Every bank 2 region, in page order.
const BANK2: [Pages<Bank2>; 9] = [
    bank2::STOCK_SPILL,
    bank2::RESERVE,
    bank2::DFU,
    bank2::GUARD,
    bank2::SETTINGS,
    bank2::WORKOUT_LOG,
    bank2::ALARMS,
    bank2::FAILURES,
    bank2::SPARE,
];

/// Pages whose erase, should it lose its bank select, reaches nothing UNA or wrist-rs keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtAnyTime;

/// Pages erased only while an update is written or swapped, opposite the loader and active,
/// never UNA's code or the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByAnUpdate;

/// A bank 2 region wrist-rs erases, and when. Only this module makes one, so these are all there
/// are, and a front end that erases at any time cannot be handed dfu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Erasable<When>(Pages<Bank2>, PhantomData<When>);

impl Erasable<AtAnyTime> {
    pub const SETTINGS: Self = Self::at_any_time(bank2::SETTINGS);
    pub const WORKOUT_LOG: Self = Self::at_any_time(bank2::WORKOUT_LOG);
    pub const ALARMS: Self = Self::at_any_time(bank2::ALARMS);
    pub const FAILURES: Self = Self::at_any_time(bank2::FAILURES);

    const fn at_any_time(pages: Pages<Bank2>) -> Self {
        assert!(!mirror_endangers_boot(pages));
        Self(pages, PhantomData)
    }
}

impl Erasable<ByAnUpdate> {
    pub const DFU: Self = Self::by_an_update(bank2::DFU);

    const fn by_an_update(pages: Pages<Bank2>) -> Self {
        assert!(!mirror_endangers_una(pages) && pages.opposite().disjoint(&Pages::page(bank1::STATE)));
        Self(pages, PhantomData)
    }
}

impl<When> Erasable<When> {
    #[must_use]
    pub const fn pages(&self) -> Pages<Bank2> {
        self.0
    }
}

const _: [Erasable<AtAnyTime>; 4] = [Erasable::SETTINGS, Erasable::WORKOUT_LOG, Erasable::ALARMS, Erasable::FAILURES];
const _: Erasable<ByAnUpdate> = Erasable::DFU;

/// Whether the regions cover the bank, each page once.
const fn tiles<B: Bank>(regions: &[Pages<B>]) -> bool {
    let mut next = 0;
    let mut i = 0;
    while i < regions.len() {
        if regions[i].start != next {
            return false;
        }
        next = regions[i].end;
        i += 1;
    }
    next == PAGES_PER_BANK
}

const _: () = assert!(tiles(&BANK1));
const _: () = assert!(tiles(&BANK2));

/// Whether erasing bank 2 `pages` could, with a lost bank select, erase a bank 1 page of UNA's.
const fn mirror_endangers_una(pages: Pages<Bank2>) -> bool {
    let p = pages.opposite();
    !(p.disjoint(&bank1::BOOTLOADER) && p.disjoint(&bank1::LIBRARY))
}

/// Whether erasing bank 2 `pages` under wrist-rs could, with a lost bank select, erase a bank 1
/// page that UNA or wrist-rs keeps.
const fn mirror_endangers_boot(pages: Pages<Bank2>) -> bool {
    let p = pages.opposite();
    mirror_endangers_una(pages)
        || !(p.disjoint(&bank1::LOADER) && p.disjoint(&bank1::ACTIVE) && p.disjoint(&Pages::page(bank1::STATE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_each_bank_2_erase_has_opposite_it() {
        let page = Pages::<Bank2>::page;
        assert!(!mirror_endangers_boot(bank2::WORKOUT_LOG));
        assert!(!mirror_endangers_boot(bank2::SETTINGS));
        assert!(!mirror_endangers_boot(bank2::ALARMS));
        assert!(!mirror_endangers_boot(bank2::FAILURES));
        assert!(mirror_endangers_una(page(bank1::LIBRARY.end() - 1)));
        assert!(mirror_endangers_una(bank2::STOCK_SPILL));
        assert!(mirror_endangers_una(bank2::RESERVE));
        assert!(mirror_endangers_boot(bank2::DFU) && !mirror_endangers_una(bank2::DFU));
        assert!(mirror_endangers_boot(bank2::GUARD));
        assert!(!mirror_endangers_boot(bank2::SPARE));
    }

    #[test]
    fn a_region_s_pages_are_its_own_and_no_others() {
        let log = bank2::WORKOUT_LOG;
        let mapped: Vec<u16> = (0..=u16::MAX).filter_map(|i| log.nth(i)).collect();
        assert_eq!(mapped, log.range().collect::<Vec<_>>());
        assert_eq!(log.nth(0), Some(182));
        assert_eq!(log.nth(log.len()), None);
        assert!(log.contains(182) && log.contains(245) && !log.contains(181) && !log.contains(246));
        assert_eq!((log.base(), log.size()), (0x0836_C000, 64 * 8192));
        assert_eq!(bank1::GLYPH_STORE.base(), 0x0818_C000);
        assert_eq!(log.area(), Area::Bank2);
        assert_eq!(bank1::GLYPH_STORE.area(), Area::Bank1);
    }

    fn page_ranges(cell: &str) -> Vec<Range<u16>> {
        cell.split(", ")
            .map(|part| {
                let (first, last) = part.split_once('–').unwrap_or((part, part));
                first.parse().unwrap()..last.parse::<u16>().unwrap() + 1
            })
            .collect()
    }

    fn bank2_rows() -> Vec<(Vec<Range<u16>>, String, String)> {
        let md = include_str!("../../../apps/wrist-loader/LAYOUT.md");
        let table = md.split("## Bank 2").nth(1).unwrap().split("\n\n").find(|t| t.starts_with('|')).unwrap();
        table
            .lines()
            .skip(2)
            .map(|row| {
                let cells: Vec<&str> = row.split('|').map(str::trim).collect();
                (page_ranges(cells[2]), cells[3].to_owned(), cells[5].to_owned())
            })
            .collect()
    }

    #[test]
    fn layout_md_s_bank_2_table_is_bank2() {
        let mut rows: Vec<Range<u16>> = Vec::new();
        for (ranges, address, _) in bank2_rows() {
            let address = u32::from_str_radix(address.trim_matches('`').trim_start_matches("0x"), 16).unwrap();
            assert_eq!(address, bank2::STOCK_SPILL.address(ranges[0].start), "{ranges:?}");
            rows.extend(ranges);
        }
        rows.sort_by_key(|r| r.start);
        assert_eq!(rows, BANK2.map(|p| p.range()));
    }

    /// LAYOUT.md's names for [`BANK1`].
    const BANK1_NAMES: [&str; 7] = ["bootloader", "library", "loader", "active", "state", "unused", "glyph store"];

    #[test]
    fn layout_md_names_what_each_bank_2_region_has_opposite_it() {
        for (ranges, _, opposite) in bank2_rows() {
            let cell = format!(" {} ", opposite.replace([',', ';'], " "));
            for (region, name) in BANK1.iter().zip(BANK1_NAMES) {
                let faces = ranges.iter().any(|r| r.start < region.end() && region.start() < r.end);
                assert_eq!(cell.contains(&format!(" {name} ")), faces, "{ranges:?} and {name}: {opposite}");
            }
        }
    }

    #[test]
    fn layout_md_s_bank_1_table_is_bank1() {
        let md = include_str!("../../../apps/wrist-loader/LAYOUT.md");
        let table = md.split("\n\n").find(|t| t.starts_with("| Region | Address")).unwrap();
        let rows: Vec<(Range<u16>, String)> = table
            .lines()
            .skip(2)
            .map(|row| {
                let cells: Vec<&str> = row.split('|').map(str::trim).collect();
                let address = u32::from_str_radix(cells[2].trim_matches('`').trim_start_matches("0x"), 16).unwrap();
                let size: u32 = cells[3].trim_end_matches(" KiB").parse().unwrap();
                let first = u16::try_from((address - BANK1_BASE) / 8192).unwrap();
                (first..first + u16::try_from(size / 8).unwrap(), cells[1].to_owned())
            })
            .collect();
        let want: Vec<(Range<u16>, String)> = BANK1.iter().zip(BANK1_NAMES).map(|(p, n)| (p.range(), n.to_owned())).collect();
        assert_eq!(rows, want);
    }

    /// `name : ORIGIN = 0x..., LENGTH = nK` as a page range of the bank at `base`.
    fn region(memory_x: &str, name: &str, base: u32) -> Range<u16> {
        let line = memory_x
            .lines()
            .find(|l| l.split(':').next().is_some_and(|n| n.trim() == name))
            .unwrap_or_else(|| panic!("no {name}"));
        let origin = line.split("ORIGIN = 0x").nth(1).unwrap().split(',').next().unwrap();
        let length = line.split("LENGTH = ").nth(1).unwrap().trim().trim_end_matches('K');
        let origin = u32::from_str_radix(origin.trim(), 16).unwrap();
        let length: u32 = length.parse().unwrap();
        assert_eq!(origin & 0x1FFF, 0, "{name} is not page-aligned");
        let first = u16::try_from((origin - base) / 8192).unwrap();
        first..first + u16::try_from(length * 1024 / 8192).unwrap()
    }

    #[test]
    fn the_linker_scripts_agree() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/");
        let loader = std::fs::read_to_string(format!("{root}wrist-loader/memory.x")).unwrap();
        let app = std::fs::read_to_string(format!("{root}standalone-boot/memory.x")).unwrap();
        for (text, own, active) in [(&loader, "FLASH", "ACTIVE"), (&app, "LOADER", "FLASH")] {
            assert_eq!(region(text, own, BANK1_BASE), bank1::LOADER.range());
            assert_eq!(region(text, active, BANK1_BASE), bank1::ACTIVE.range());
            assert_eq!(region(text, "DFU", BANK2_BASE), bank2::DFU.range());
            assert_eq!(region(text, "BOOTLOADER_STATE", BANK1_BASE), Pages::<Bank1>::page(bank1::STATE).range());
            // embassy-boot takes each partition's symbols as offsets into its own bank.
            assert!(text.contains("__bootloader_dfu_start"));
            for line in text.lines().filter(|l| l.starts_with("__bootloader_")) {
                let base = if line.contains("_dfu_") { "0x08200000" } else { "0x08000000" };
                assert!(line.trim_end().ends_with(&format!("- {base};")), "{line}");
            }
        }
    }
}

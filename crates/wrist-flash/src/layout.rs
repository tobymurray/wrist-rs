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
    /// UNA's shared C library (`HARDWARE.md`); wrist-rs writes only [`RECORD_PAGE`] in it.
    pub const LIBRARY: Pages<Bank1> = Pages::new(20, 48);
    /// Blank in the library image UNA publishes (`HARDWARE.md`).
    pub const LIBRARY_BLANK: Pages<Bank1> = Pages::new(38, 47);
    /// The installer's outcome record.
    pub const RECORD_PAGE: u16 = 45;
    pub const LOADER: Pages<Bank1> = Pages::new(48, 52);
    pub const ACTIVE: Pages<Bank1> = Pages::new(52, 116);
    /// One page more than active, for the swap.
    pub const DFU: Pages<Bank1> = Pages::new(116, 181);
    /// embassy-boot's swap and revert state.
    pub const STATE: u16 = 181;
    /// Never written by wrist-rs: a guard next to the state page, opposite staging's tail and
    /// settings.
    pub const UNUSED: Pages<Bank1> = Pages::new(182, 198);
    /// Language packs, never executed, opposite the workout log.
    pub const GLYPH_STORE: Pages<Bank1> = Pages::new(198, 256);
}

/// Bank 2: nothing here is part of an update.
pub mod bank2 {
    use super::{Bank2, Pages};

    /// The stock kernel's pages in bank 2, as `plan::STOCK_KERNEL_BANK2_PAGES` bounds them.
    pub const STOCK_SPILL: Pages<Bank2> = Pages::new(0, 24);
    /// Never erased by wrist-rs, being opposite the library, either side of the self-test.
    pub const UNERASED_LOW: Pages<Bank2> = Pages::new(24, 46);
    pub const UNERASED_HIGH: Pages<Bank2> = Pages::new(47, 48);
    /// The installer's erase self-test, opposite a blank library page that is not the record,
    /// so a lost bank select erases only blank flash.
    pub const SELF_TEST: u16 = 46;
    /// Unused; a lost bank select here would break the image, never UNA's code.
    pub const RESERVE: Pages<Bank2> = Pages::new(48, 128);
    /// The installer's staged image, written under stock, opposite the running stock kernel;
    /// a stale copy stays after an install.
    pub const STAGING: Pages<Bank2> = Pages::new(128, 196);
    /// Opposite unused bank 1 pages, so written at any time.
    pub const SETTINGS: Pages<Bank2> = Pages::new(196, 198);
    /// `wrist-workout`'s log.
    pub const WORKOUT_LOG: Pages<Bank2> = Pages::new(198, 256);
}

/// Every bank 1 region, in page order.
const BANK1: [Pages<Bank1>; 8] = [
    bank1::BOOTLOADER,
    bank1::LIBRARY,
    bank1::LOADER,
    bank1::ACTIVE,
    bank1::DFU,
    Pages::page(bank1::STATE),
    bank1::UNUSED,
    bank1::GLYPH_STORE,
];

const _: () = assert!(bank1::DFU.len() == bank1::ACTIVE.len() + 1);
const _: () = assert!(bank1::LIBRARY_BLANK.within(&bank1::LIBRARY));
const _: () = assert!(Pages::page(bank1::RECORD_PAGE).within(&bank1::LIBRARY_BLANK));

/// Who may erase a bank 2 region, and so what a lost bank select may reach opposite it.
#[derive(Clone, Copy)]
enum Erased {
    /// Nobody here.
    Never,
    /// The installer under stock, or nothing yet: never UNA's code.
    SparingUna,
    /// wrist-rs at any time: nothing UNA or wrist-rs keeps.
    SparingBoot,
}

/// Every bank 2 region, in page order.
const BANK2: [(Pages<Bank2>, Erased); 8] = [
    (bank2::STOCK_SPILL, Erased::Never),
    (bank2::UNERASED_LOW, Erased::Never),
    (Pages::page(bank2::SELF_TEST), Erased::SparingUna),
    (bank2::UNERASED_HIGH, Erased::Never),
    (bank2::RESERVE, Erased::SparingUna),
    (bank2::STAGING, Erased::SparingUna),
    (bank2::SETTINGS, Erased::SparingBoot),
    (bank2::WORKOUT_LOG, Erased::SparingBoot),
];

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

const fn bank2_regions() -> [Pages<Bank2>; BANK2.len()] {
    let mut out = [bank2::STOCK_SPILL; BANK2.len()];
    let mut i = 0;
    while i < BANK2.len() {
        out[i] = BANK2[i].0;
        i += 1;
    }
    out
}

/// Whether no bank 2 region's erase can reach what its eraser must spare.
const fn mirror_holds() -> bool {
    let mut i = 0;
    while i < BANK2.len() {
        let (pages, erased) = BANK2[i];
        let ok = match erased {
            Erased::Never => true,
            Erased::SparingUna => !mirror_endangers_una(pages),
            Erased::SparingBoot => !mirror_endangers_boot(pages),
        };
        if !ok {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(tiles(&BANK1));
const _: () = assert!(tiles(&bank2_regions()));
const _: () = assert!(mirror_holds());
const _: () = assert!(bank2::STAGING.len() == bank1::LOADER.len() + bank1::ACTIVE.len());
/// The store and the log opposite each other: a cache and data, never code.
const _: () = assert!(bank1::GLYPH_STORE.opposite().within(&bank2::WORKOUT_LOG));

// The installer's plan, held to these numbers.
const _: () = assert!(crate::plan::FIRST_KERNEL_PAGE as u16 == bank1::LOADER.start());
const _: () = assert!(crate::plan::DFU_FIRST_PAGE as u16 == bank1::DFU.start());
const _: () = assert!(crate::plan::MAX_PAGES as u16 == bank1::LOADER.len() + bank1::ACTIVE.len());
const _: () = assert!(crate::plan::STAGING_FIRST_PAGE as u16 == bank2::STAGING.start());
const _: () = assert!(crate::plan::SELF_TEST_PAGE as u16 == bank2::SELF_TEST);
const _: () = assert!(crate::plan::STOCK_KERNEL_BANK2_PAGES as u16 == bank2::STOCK_SPILL.end());
const _: () = assert!(crate::plan::PAST_STOCK_END_PAGE as u16 == bank2::UNERASED_HIGH.end());

/// Whether erasing bank 2 `pages` could, with a lost bank select, erase a bank 1 page of UNA's.
const fn mirror_endangers_una(pages: Pages<Bank2>) -> bool {
    let p = pages.opposite();
    !(p.disjoint(&bank1::BOOTLOADER)
        && p.disjoint(&Pages::new(bank1::LIBRARY.start(), bank1::LIBRARY_BLANK.start()))
        && p.disjoint(&Pages::new(bank1::LIBRARY_BLANK.end(), bank1::LIBRARY.end()))
        && p.disjoint(&Pages::page(bank1::RECORD_PAGE)))
}

/// Whether erasing bank 2 `pages` under wrist-rs could, with a lost bank select, erase a bank 1
/// page that UNA or wrist-rs keeps.
#[must_use]
pub const fn mirror_endangers_boot(pages: Pages<Bank2>) -> bool {
    let p = pages.opposite();
    mirror_endangers_una(pages)
        || !(p.disjoint(&bank1::LOADER) && p.disjoint(&bank1::ACTIVE) && p.disjoint(&Pages::page(bank1::STATE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_self_test_is_bank_2_page_46() {
        assert_eq!(bank2::SELF_TEST, 46);
        assert_eq!(crate::plan::bank2_page_address(crate::plan::SELF_TEST_PAGE), 0x0825_C000);
        assert_eq!(bank2::STOCK_SPILL.address(bank2::SELF_TEST), 0x0825_C000);
    }

    #[test]
    fn what_each_bank_2_erase_has_opposite_it() {
        let page = Pages::<Bank2>::page;
        assert!(!mirror_endangers_boot(bank2::WORKOUT_LOG));
        assert!(!mirror_endangers_boot(bank2::SETTINGS));
        assert!(!mirror_endangers_una(page(bank2::SELF_TEST)));
        assert!(mirror_endangers_una(page(bank1::RECORD_PAGE)));
        assert!(mirror_endangers_una(page(bank1::LIBRARY.end() - 1)));
        assert!(mirror_endangers_una(bank2::STOCK_SPILL));
        assert!(mirror_endangers_una(bank2::UNERASED_LOW));
        assert!(!mirror_endangers_una(bank2::RESERVE));
        assert!(mirror_endangers_boot(bank2::RESERVE));
        // Written only under stock, but under wrist-rs it would reach the state page.
        assert!(mirror_endangers_boot(bank2::STAGING));
        assert!(!mirror_endangers_boot(Pages::new(bank2::STAGING.start(), bank1::STATE)));
    }

    #[test]
    fn a_region_s_pages_are_its_own_and_no_others() {
        let log = bank2::WORKOUT_LOG;
        let mapped: Vec<u16> = (0..=u16::MAX).filter_map(|i| log.nth(i)).collect();
        assert_eq!(mapped, log.range().collect::<Vec<_>>());
        assert_eq!(log.nth(0), Some(198));
        assert_eq!(log.nth(log.len()), None);
        assert!(log.contains(198) && log.contains(255) && !log.contains(197));
        assert_eq!((log.base(), log.size()), (0x0838_C000, 58 * 8192));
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
        assert_eq!(rows, bank2_regions().map(|p| p.range()));
    }

    /// LAYOUT.md's names for [`BANK1`].
    const BANK1_NAMES: [&str; 8] = ["bootloader", "library", "loader", "active", "dfu", "state", "unused", "glyph store"];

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

    /// `name : ORIGIN = 0x..., LENGTH = nK` as a page range.
    fn region(memory_x: &str, name: &str) -> Range<u16> {
        let line = memory_x
            .lines()
            .find(|l| l.split(':').next().is_some_and(|n| n.trim() == name))
            .unwrap_or_else(|| panic!("no {name}"));
        let origin = line.split("ORIGIN = 0x").nth(1).unwrap().split(',').next().unwrap();
        let length = line.split("LENGTH = ").nth(1).unwrap().trim().trim_end_matches('K');
        let origin = u32::from_str_radix(origin.trim(), 16).unwrap();
        let length: u32 = length.parse().unwrap();
        assert_eq!(origin & 0x1FFF, 0, "{name} is not page-aligned");
        let first = u16::try_from((origin - BANK1_BASE) / 8192).unwrap();
        first..first + u16::try_from(length * 1024 / 8192).unwrap()
    }

    #[test]
    fn the_linker_scripts_agree() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/");
        let loader = std::fs::read_to_string(format!("{root}wrist-loader/memory.x")).unwrap();
        let app = std::fs::read_to_string(format!("{root}standalone-boot/memory.x")).unwrap();
        for (text, own, active) in [(&loader, "FLASH", "ACTIVE"), (&app, "LOADER", "FLASH")] {
            assert_eq!(region(text, own), bank1::LOADER.range());
            assert_eq!(region(text, active), bank1::ACTIVE.range());
            assert_eq!(region(text, "DFU"), bank1::DFU.range());
            assert_eq!(region(text, "BOOTLOADER_STATE"), Pages::<Bank1>::page(bank1::STATE).range());
        }
    }
}

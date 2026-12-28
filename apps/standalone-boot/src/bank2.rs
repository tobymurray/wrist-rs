//! Bank 2's regions that wrist-rs writes, each written only within its own pages, through
//! the one owner of the bank's flash handle.

use core::cell::RefCell;

use embassy_stm32::flash::{Bank2Region, Error};
use embassy_stm32::mode::Blocking;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash};
use wrist_flash::layout::{self, Bank, Pages};
use wrist_flash::nor::{Flash, Unreadable, QUADS_PER_PAGE};
use wrist_flash::plan::{PAGE_SIZE_U32, QUADWORD};

const QUAD_BYTES: u32 = 16;
const _: () = assert!(QUAD_BYTES as usize == QUADWORD);
const _: () = assert!(WORKOUT_LOG.0.pages().len() <= wrist_workout::MAX_PAGES);
const _: () = assert!(SETTINGS.0.pages().len() == 2 && ALARMS.0.pages().len() == 2 && layout::Erasable::FAILURES.pages().len() == 2);

static REGION: Mutex<CriticalSectionRawMutex, RefCell<Option<Bank2Region<'static, Blocking>>>> =
    Mutex::new(RefCell::new(None));

pub fn init(region: Bank2Region<'static, Blocking>) {
    REGION.lock(|r| r.replace(Some(region)));
}

#[derive(Clone, Copy, Debug)]
pub enum Fault {
    /// A page or quad-word past the region's.
    Outside,
    Uninitialised,
    Flash(Error),
}

fn with<R>(f: impl FnOnce(&mut Bank2Region<'static, Blocking>) -> Result<R, Error>) -> Result<R, Fault> {
    REGION.lock(|r| match r.borrow_mut().as_mut() {
        Some(region) => f(region).map_err(Fault::Flash),
        None => Err(Fault::Uninitialised),
    })
}

/// Where bank 2's page `page` starts, from the start of bank 2.
fn offset(page: u16) -> u32 {
    Pages::<layout::Bank2>::page(page).base() - layout::Bank2::BASE
}

/// A region's pages, numbered from 0.
#[derive(Clone, Copy)]
pub struct Region(layout::Erasable<layout::AtAnyTime>);

pub const SETTINGS: Region = Region(layout::Erasable::SETTINGS);

pub const WORKOUT_LOG: Region = Region(layout::Erasable::WORKOUT_LOG);

pub const ALARMS: Region = Region(layout::Erasable::ALARMS);

#[cfg(feature = "emmc-write")]
pub const FAILURES: Region = Region(layout::Erasable::FAILURES);

impl Region {
    /// Page `page` of the region as a page of bank 2.
    pub fn bank_page(self, page: u16) -> Option<u16> {
        self.0.pages().nth(page)
    }
}

impl Flash for Region {
    type Error = Fault;

    fn pages(&self) -> u16 {
        self.0.pages().len()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUADWORD], Unreadable> {
        let page = self.bank_page(page).filter(|_| quad < QUADS_PER_PAGE).ok_or(Unreadable)?;
        crate::flash::read_bank2_quad(page, quad).ok_or(Unreadable)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUADWORD]) -> Result<(), Fault> {
        if quad >= QUADS_PER_PAGE {
            return Err(Fault::Outside);
        }
        let page = self.bank_page(page).ok_or(Fault::Outside)?;
        let at = offset(page) + u32::from(quad) * QUAD_BYTES;
        with(|r| r.blocking_write(at, data))
    }

    fn erase(&mut self, page: u16) -> Result<(), Fault> {
        let from = offset(self.bank_page(page).ok_or(Fault::Outside)?);
        with(|r| r.blocking_erase(from, from + PAGE_SIZE_U32))
    }
}

/// Bank 2 as embassy-boot's flash for dfu: offsets from the bank's base, and nothing outside dfu.
pub struct Dfu;

const DFU: Pages<layout::Bank2> = layout::Erasable::<layout::ByAnUpdate>::DFU.pages();
const DFU_OFFSET: u32 = DFU.base() - layout::Bank2::BASE;
/// What dfu programs with interrupts off at once.
const DFU_WRITE: u32 = 16 * QUAD_BYTES;

impl Dfu {
    fn at(offset: u32, len: u32) -> Result<u32, Fault> {
        match offset.checked_add(len) {
            Some(end) if offset >= DFU_OFFSET && end <= DFU_OFFSET + DFU.size() => Ok(offset),
            _ => Err(Fault::Outside),
        }
    }
}

impl NorFlashError for Fault {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Fault::Outside => NorFlashErrorKind::OutOfBounds,
            Fault::Uninitialised => NorFlashErrorKind::Other,
            Fault::Flash(e) => e.kind(),
        }
    }
}

impl ErrorType for Dfu {
    type Error = Fault;
}

impl ReadNorFlash for Dfu {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Fault> {
        let at = Self::at(offset, u32::try_from(bytes.len()).map_err(|_| Fault::Outside)?)?;
        with(|r| r.blocking_read(at, bytes))
    }

    fn capacity(&self) -> usize {
        (DFU_OFFSET + DFU.size()) as usize
    }
}

impl NorFlash for Dfu {
    const WRITE_SIZE: usize = QUADWORD;
    const ERASE_SIZE: usize = wrist_flash::plan::PAGE_SIZE;

    /// A page at a time, so interrupts are off for one page's erase and the watchdog is fed.
    fn erase(&mut self, from: u32, to: u32) -> Result<(), Fault> {
        let at = Self::at(from, to.checked_sub(from).ok_or(Fault::Outside)?)?;
        for page in (at..at + (to - from)).step_by(wrist_flash::plan::PAGE_SIZE) {
            crate::watchdog::refresh();
            with(|r| r.blocking_erase(page, page + PAGE_SIZE_U32))?;
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Fault> {
        let mut at = Self::at(offset, u32::try_from(bytes.len()).map_err(|_| Fault::Outside)?)?;
        for piece in bytes.chunks(DFU_WRITE as usize) {
            with(|r| r.blocking_write(at, piece))?;
            at += DFU_WRITE;
        }
        Ok(())
    }
}

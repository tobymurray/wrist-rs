//! Bank 2's regions that wrist-rs writes, each written only within its own pages.

use core::cell::RefCell;

use embassy_stm32::flash::{Bank2Region, Error};
use embassy_stm32::mode::Blocking;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use wrist_flash::layout::{self, Bank, Pages};
use wrist_flash::nor::{Flash, Unreadable, QUADS_PER_PAGE};
use wrist_flash::plan::{PAGE_SIZE_U32, QUADWORD};

const QUAD_BYTES: u32 = 16;
const _: () = assert!(QUAD_BYTES as usize == QUADWORD);
const _: () = assert!(WORKOUT_LOG.0.len() <= wrist_workout::MAX_PAGES);
const _: () = assert!(SETTINGS.0.len() == 2);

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
pub struct Region(Pages<layout::Bank2>);

pub const SETTINGS: Region = Region(layout::bank2::SETTINGS);

pub const WORKOUT_LOG: Region = Region(layout::bank2::WORKOUT_LOG);

impl Region {
    /// Page `page` of the region as a page of bank 2.
    pub fn bank_page(self, page: u16) -> Option<u16> {
        self.0.nth(page)
    }
}

impl Flash for Region {
    type Error = Fault;

    fn pages(&self) -> u16 {
        self.0.len()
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

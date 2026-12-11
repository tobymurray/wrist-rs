//! The workout log's pages in bank 2, and no others.

use core::cell::RefCell;

use embassy_stm32::flash::{Bank2Region, Error};
use embassy_stm32::mode::Blocking;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use wrist_flash::layout::bank2::{workout_log_page, WORKOUT_LOG};
use wrist_flash::plan::{PAGE_SIZE, PAGE_SIZE_U32, QUADWORD};
use wrist_workout::format::{PAGE_BYTES, QUAD, QUADS_PER_PAGE};
use wrist_workout::Unreadable;

const QUAD_BYTES: u32 = 16;
const _: () = assert!(QUAD_BYTES as usize == QUADWORD && QUADWORD == QUAD);
const _: () = assert!(PAGE_BYTES == PAGE_SIZE && QUADS_PER_PAGE as usize * QUAD == PAGE_SIZE);
const _: () = assert!(WORKOUT_LOG.end - WORKOUT_LOG.start <= wrist_workout::MAX_PAGES);

static REGION: Mutex<CriticalSectionRawMutex, RefCell<Option<Bank2Region<'static, Blocking>>>> =
    Mutex::new(RefCell::new(None));

pub fn init(region: Bank2Region<'static, Blocking>) {
    REGION.lock(|r| r.replace(Some(region)));
}

#[derive(Clone, Copy, Debug)]
pub enum Fault {
    /// A page or quad-word past the log's.
    Outside,
    Uninitialised,
    Flash(Error),
}

fn bank2_page(page: u16) -> Result<u16, Fault> {
    workout_log_page(page).ok_or(Fault::Outside)
}

fn with<R>(f: impl FnOnce(&mut Bank2Region<'static, Blocking>) -> Result<R, Error>) -> Result<R, Fault> {
    REGION.lock(|r| match r.borrow_mut().as_mut() {
        Some(region) => f(region).map_err(Fault::Flash),
        None => Err(Fault::Uninitialised),
    })
}

pub fn erase(page: u16) -> Result<(), Fault> {
    let from = u32::from(bank2_page(page)?) * PAGE_SIZE_U32;
    with(|r| r.blocking_erase(from, from + PAGE_SIZE_U32))
}

pub fn program(page: u16, quad: u16, data: &[u8; QUADWORD]) -> Result<(), Fault> {
    if u32::from(quad) >= PAGE_SIZE_U32 / QUAD_BYTES {
        return Err(Fault::Outside);
    }
    let at = u32::from(bank2_page(page)?) * PAGE_SIZE_U32 + u32::from(quad) * QUAD_BYTES;
    with(|r| r.blocking_write(at, data))
}

/// The log's pages, as `wrist-workout` reads and writes them.
pub struct Pages;

impl wrist_workout::Flash for Pages {
    type Error = Fault;

    fn pages(&self) -> u16 {
        WORKOUT_LOG.end - WORKOUT_LOG.start
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        let page = workout_log_page(page).filter(|_| quad < QUADS_PER_PAGE).ok_or(Unreadable)?;
        crate::flash::read_bank2_quad(page, quad).ok_or(Unreadable)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), Fault> {
        program(page, quad, data)
    }

    fn erase(&mut self, page: u16) -> Result<(), Fault> {
        erase(page)
    }
}

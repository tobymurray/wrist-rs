//! A NOR flash in memory for tests: it refuses what the STM32U5's flash refuses, counts
//! erases, and tears the operation it is told to, as a reset would.

// Test support on the host, never on the watch: a bad index here is a bug in a test.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::vec;
use std::vec::Vec;

use super::{Flash, Unreadable, QUADS_PER_PAGE};
use crate::plan::QUADWORD as QUAD;

/// How a torn operation leaves flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tear {
    /// The reset came just before the operation: flash is as it was.
    Clean,
    /// The operation got part of the way: a program clears some of its bits and may leave the
    /// quad-word unreadable, counted as programmed either way; an erase clears some
    /// quad-words, leaves others and garbles a few.
    Partial,
    /// A program got under way and changed no bit, leaving the quad-word reading erased and
    /// refusing another; an erase is left as [`Tear::Clean`] leaves it.
    Blank,
}

/// Why a [`FakeFlash`] operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakeError {
    /// The watch reset during or before this operation; nothing works until
    /// [`FakeFlash::power_cycle`].
    Reset,
    /// The quad-word had been programmed since its page's erase.
    Reprogrammed,
    /// No such page or quad-word.
    OutOfRange,
    /// The flash reported an error, as [`FakeFlash::fail_after`] asked: a program leaves its
    /// quad-word reading erased and refusing another, an erase leaves the page as it was. Or as
    /// [`FakeFlash::misreport_after`] did, the program done.
    Failed,
}

#[derive(Clone)]
struct Page {
    data: Vec<[u8; QUAD]>,
    programmed: Vec<bool>,
    unreadable: Vec<bool>,
    erases: u32,
}

impl Page {
    fn erased() -> Self {
        let n = usize::from(QUADS_PER_PAGE);
        Self {
            data: vec![[0xFF; QUAD]; n],
            programmed: vec![false; n],
            unreadable: vec![false; n],
            erases: 0,
        }
    }
}

/// NOR flash in memory.
#[derive(Clone)]
pub struct FakeFlash {
    pages: Vec<Page>,
    ops: u64,
    reads: u64,
    tear_at: Option<u64>,
    tear: Tear,
    dead: bool,
    rng: u64,
    reprograms: u32,
    failing: Vec<u64>,
    misreporting: Vec<u64>,
}

impl core::fmt::Debug for FakeFlash {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FakeFlash")
            .field("pages", &self.pages.len())
            .field("ops", &self.ops)
            .finish_non_exhaustive()
    }
}

impl FakeFlash {
    /// `pages` erased pages; `seed` drives what a partial tear leaves.
    #[must_use]
    pub fn new(pages: u16, seed: u64) -> Self {
        Self {
            pages: vec![Page::erased(); usize::from(pages)],
            ops: 0,
            reads: 0,
            tear_at: None,
            tear: Tear::Partial,
            dead: false,
            rng: seed | 1,
            reprograms: 0,
            failing: Vec::new(),
            misreporting: Vec::new(),
        }
    }

    /// Fills `page` with `byte`, as stale data of someone else's, programmed.
    pub fn fill(&mut self, page: u16, byte: u8) {
        if let Some(p) = self.pages.get_mut(usize::from(page)) {
            p.data.iter_mut().for_each(|q| *q = [byte; QUAD]);
            p.programmed.iter_mut().for_each(|b| *b = byte != 0xFF);
        }
    }

    /// The quad-word's bytes, to damage on purpose.
    pub fn raw(&mut self, page: u16, quad: u16) -> Option<&mut [u8; QUAD]> {
        self.pages.get_mut(usize::from(page))?.data.get_mut(usize::from(quad))
    }

    /// Counts the quad-word as programmed, so programming it fails.
    pub fn mark_programmed(&mut self, page: u16, quad: u16) {
        if let Some(p) = self
            .pages
            .get_mut(usize::from(page))
            .and_then(|p| p.programmed.get_mut(usize::from(quad)))
        {
            *p = true;
        }
    }

    /// Makes the quad-word's reads fail, as an ECC error.
    pub fn make_unreadable(&mut self, page: u16, quad: u16) {
        if let Some(u) = self
            .pages
            .get_mut(usize::from(page))
            .and_then(|p| p.unreadable.get_mut(usize::from(quad)))
        {
            *u = true;
        }
    }

    /// Tears the `n`th program or erase from now (1 is the next), as `tear` says; it and every
    /// one after fail with [`FakeError::Reset`] until [`FakeFlash::power_cycle`].
    pub fn tear_after(&mut self, n: u64, tear: Tear) {
        self.tear_at = Some(self.ops.saturating_add(n.max(1)));
        self.tear = tear;
    }

    /// Fails the `n`th program or erase from now (1 is the next) with [`FakeError::Failed`],
    /// with no reset; each call adds one.
    pub fn fail_after(&mut self, n: u64) {
        self.failing.push(self.ops.saturating_add(n.max(1)));
    }

    /// Programs the `n`th program or erase from now (1 is the next), if a program, whole, and
    /// reports [`FakeError::Failed`] all the same; each call adds one.
    pub fn misreport_after(&mut self, n: u64) {
        self.misreporting.push(self.ops.saturating_add(n.max(1)));
    }

    /// Whether a tear has happened and the watch is waiting to restart.
    #[must_use]
    pub fn is_reset(&self) -> bool {
        self.dead
    }

    /// The watch restarts: operations work again.
    pub fn power_cycle(&mut self) {
        self.dead = false;
        self.tear_at = None;
    }

    /// Programs and erases so far, including refused and torn ones.
    #[must_use]
    pub fn ops(&self) -> u64 {
        self.ops
    }

    /// Quad-words read so far.
    #[must_use]
    pub fn reads(&self) -> u64 {
        self.reads
    }

    /// Erases of `page` so far.
    #[must_use]
    pub fn erases(&self, page: u16) -> u32 {
        self.pages.get(usize::from(page)).map_or(0, |p| p.erases)
    }

    /// Programs refused because the quad-word was already programmed.
    #[must_use]
    pub fn reprograms(&self) -> u32 {
        self.reprograms
    }

    fn random(&mut self) -> u64 {
        // xorshift64
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    /// Counts an operation; true if this one tears.
    fn step(&mut self) -> Result<bool, FakeError> {
        if self.dead {
            return Err(FakeError::Reset);
        }
        self.ops += 1;
        Ok(self.tear_at == Some(self.ops))
    }
}

impl Flash for FakeFlash {
    type Error = FakeError;

    fn pages(&self) -> u16 {
        u16::try_from(self.pages.len()).unwrap_or(u16::MAX)
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        self.reads += 1;
        let p = self.pages.get(usize::from(page)).ok_or(Unreadable)?;
        let i = usize::from(quad);
        if p.unreadable.get(i).copied().unwrap_or(true) {
            return Err(Unreadable);
        }
        p.data.get(i).copied().ok_or(Unreadable)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), FakeError> {
        let tears = self.step()?;
        let i = usize::from(quad);
        if self.pages.get(usize::from(page)).and_then(|p| p.data.get(i)).is_none() {
            return Err(FakeError::OutOfRange);
        }
        let (mask, ecc) = (self.random(), self.random());
        let p = &mut self.pages[usize::from(page)];
        if tears {
            self.dead = true;
            if self.tear == Tear::Partial {
                // Some of the bits it was clearing stay set.
                let mut torn = *data;
                for (k, b) in torn.iter_mut().enumerate() {
                    *b |= (mask >> (k * 4 % 64)).to_le_bytes()[0];
                }
                let old = p.data[i];
                p.data[i] = core::array::from_fn(|k| old[k] & torn[k]);
                p.programmed[i] = true;
                p.unreadable[i] = ecc % 3 == 0;
            }
            p.programmed[i] |= self.tear == Tear::Blank;
            return Err(FakeError::Reset);
        }
        if p.programmed[i] {
            self.reprograms += 1;
            return Err(FakeError::Reprogrammed);
        }
        if self.failing.contains(&self.ops) {
            p.programmed[i] = true;
            return Err(FakeError::Failed);
        }
        let old = p.data[i];
        p.data[i] = core::array::from_fn(|k| old[k] & data[k]);
        p.programmed[i] = true;
        if self.misreporting.contains(&self.ops) {
            return Err(FakeError::Failed);
        }
        Ok(())
    }

    fn erase(&mut self, page: u16) -> Result<(), FakeError> {
        let tears = self.step()?;
        if usize::from(page) >= self.pages.len() {
            return Err(FakeError::OutOfRange);
        }
        if self.failing.contains(&self.ops) && !tears {
            return Err(FakeError::Failed);
        }
        self.pages[usize::from(page)].erases += 1;
        if tears {
            self.dead = true;
            if self.tear == Tear::Partial {
                for i in 0..usize::from(QUADS_PER_PAGE) {
                    let r = self.random();
                    let p = &mut self.pages[usize::from(page)];
                    match r % 8 {
                        0..=3 => {
                            p.data[i] = [0xFF; QUAD];
                            p.programmed[i] = false;
                            p.unreadable[i] = false;
                        }
                        4 => {
                            p.data[i] = r.to_le_bytes().repeat(2).try_into().unwrap_or([0; QUAD]);
                            p.programmed[i] = true;
                        }
                        5 => p.unreadable[i] = true,
                        _ => {}
                    }
                }
            }
            return Err(FakeError::Reset);
        }
        let erases = self.pages[usize::from(page)].erases;
        self.pages[usize::from(page)] = Page { erases, ..Page::erased() };
        Ok(())
    }
}

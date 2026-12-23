//! What the journals share: where in their two pages a record goes, and its writing in steps.

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};

use crate::Error;

/// A record's place, in quad-words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selected {
    pub page: u16,
    pub quad: u16,
    pub sequence: u64,
}

pub(crate) struct Journal {
    selected: Option<Selected>,
    sequence: u64,
    // Never append to a page recovered after reset: even erased-looking data may have ECC programmed.
    next: Option<(u16, u16)>,
    // Flash may hold a newer record than the one selected: a write did not read back, or a place did not.
    uncertain: bool,
    damaged: u16,
}

impl Journal {
    pub(crate) const fn new() -> Self {
        Self { selected: None, sequence: 0, next: None, uncertain: false, damaged: 0 }
    }

    pub(crate) const fn selected(&self) -> Option<Selected> {
        self.selected
    }

    pub(crate) const fn damaged(&self) -> u16 {
        self.damaged
    }

    /// A place recovery found programmed but could not use.
    pub(crate) const fn unreadable(&mut self) {
        self.damaged += 1;
    }

    /// A record recovery read: true when it is the newest yet.
    pub(crate) fn found(&mut self, record: Selected) -> bool {
        self.sequence = self.sequence.max(record.sequence.wrapping_add(1));
        let newest = self.selected.is_none_or(|old| record.sequence > old.sequence);
        if newest {
            self.selected = Some(record);
        }
        newest
    }

    /// Recovery has read both pages.
    pub(crate) fn recovered(&mut self) {
        // An unreadable record is at most `damaged` newer, or on a page the first write erases.
        self.sequence = self.sequence.wrapping_add(u64::from(self.damaged));
        self.uncertain = self.damaged > 0;
    }

    /// Flash is known to hold the record selected as its newest.
    pub(crate) const fn settled(&self) -> bool {
        !self.uncertain
    }

    /// Places a record of `len` quad-words.
    pub(crate) fn begin(&mut self, len: u16) -> Writing {
        let (page, quad, erase) = match self.next.filter(|&(_, quad)| len <= QUADS_PER_PAGE - quad) {
            Some((page, quad)) => (page, quad, false),
            None => (self.selected.map_or(0, |s| 1 - s.page), 0, true),
        };
        let selected = Selected { page, quad, sequence: self.sequence };
        let also_erase = (self.selected.is_none() && self.damaged > 0).then_some(1 - page);
        // A failed write may still have committed: neither its sequence nor its place is reused.
        self.sequence = self.sequence.wrapping_add(1);
        self.next = None;
        self.uncertain = true;
        Writing { selected, len, also_erase, phase: if erase { Phase::Erase } else { Phase::Program(0) } }
    }
}

enum Phase {
    Erase,
    Blank(u16),
    Program(u16),
    Verify(u16),
    Done,
}

/// One erase, or one quad-word's read or program, per step.
pub(crate) struct Writing {
    selected: Selected,
    len: u16,
    also_erase: Option<u16>,
    phase: Phase,
}

impl Writing {
    pub(crate) const fn sequence(&self) -> u64 {
        self.selected.sequence
    }

    /// True once the whole record has read back. `record` gives its quad-words, asked for in order
    /// to program them and again to verify them.
    pub(crate) fn step<F: Flash>(&mut self, journal: &mut Journal, flash: &mut F, record: impl FnOnce(u16) -> [u8; 16]) -> Result<bool, Error<F::Error>> {
        let s = self.selected;
        self.phase = match self.phase {
            Phase::Erase => {
                let also = self.also_erase.take();
                flash.erase(also.unwrap_or(s.page)).map_err(Error::Flash)?;
                if also.is_some() { Phase::Erase } else { Phase::Blank(0) }
            }
            Phase::Blank(q) => {
                if flash.read(s.page, q).ok() != Some([0xFF; 16]) {
                    return Err(Error::Verify);
                }
                if q + 1 == QUADS_PER_PAGE { Phase::Program(0) } else { Phase::Blank(q + 1) }
            }
            Phase::Program(q) => {
                flash.program(s.page, s.quad + q, &record(q)).map_err(Error::Flash)?;
                if q + 1 == self.len { Phase::Verify(0) } else { Phase::Program(q + 1) }
            }
            Phase::Verify(q) => {
                if flash.read(s.page, s.quad + q).ok() != Some(record(q)) {
                    return Err(Error::Verify);
                }
                if q + 1 == self.len {
                    journal.selected = Some(s);
                    journal.next = Some((s.page, s.quad + self.len));
                    journal.uncertain = false;
                    Phase::Done
                } else {
                    Phase::Verify(q + 1)
                }
            }
            Phase::Done => Phase::Done,
        };
        Ok(matches!(self.phase, Phase::Done))
    }
}

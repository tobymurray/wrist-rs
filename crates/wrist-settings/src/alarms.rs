//! The alarms' journal: like the settings', but its records are as long as the list.

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};
use wrist_flash::plan::crc32_continue;
use wrist_logic::time::alarms::{Alarm, Alarms, Days, DAY};

pub use crate::journal::Selected;
use crate::journal::{Journal, Writing};
use crate::{Error, COMMIT};

pub const VERSION: u16 = 1;
const MAGIC: &[u8; 4] = b"WRAL";
const PER_QUAD: u16 = 4;
/// The largest record, an alarm at every minute, still fits a page.
const _: () = assert!(quads(DAY) <= QUADS_PER_PAGE);

/// Quad-words in a record of `count` alarms: its header, the alarms and its commit.
#[must_use]
pub const fn quads(count: u16) -> u16 {
    2 + count.div_ceil(PER_QUAD)
}

fn header(count: u16, sequence: u64) -> [u8; 16] {
    let mut b = [0; 16];
    b[..4].copy_from_slice(MAGIC);
    b[4..6].copy_from_slice(&VERSION.to_le_bytes());
    b[6..8].copy_from_slice(&count.to_le_bytes());
    b[8..].copy_from_slice(&sequence.to_le_bytes());
    b
}

fn commit(crc: u32) -> [u8; 16] {
    let mut b = [0; 16];
    b[..8].copy_from_slice(COMMIT);
    b[8..12].copy_from_slice(&(!crc).to_le_bytes());
    b[12..].copy_from_slice(&crc.to_le_bytes());
    b
}

const fn alarm_bytes(a: Alarm) -> [u8; 4] {
    let [low, high] = a.at.to_le_bytes();
    [low, high, a.on as u8, a.days.bits()]
}

fn alarm_from(b: [u8; 4]) -> Option<Alarm> {
    let a = Alarm { at: u16::from_le_bytes([b[0], b[1]]), on: b[2] == 1, days: Days::from_bits(b[3])? };
    (a.at < DAY && alarm_bytes(a) == b).then_some(a)
}

/// Reads the record at quad-word `quad` of `page` into `into`: its sequence and length.
fn read_record<F: Flash>(flash: &mut F, page: u16, quad: u16, into: &mut Alarms) -> Option<(u64, u16)> {
    let head = flash.read(page, quad).ok()?;
    let count = u16::from_le_bytes([head[6], head[7]]);
    let sequence = u64::from_le_bytes(head[8..].try_into().ok()?);
    if head != header(count, sequence) || count > DAY || quads(count) > QUADS_PER_PAGE - quad {
        return None;
    }
    into.clear();
    let mut crc = crc32_continue(0xFFFF_FFFF, &head);
    let mut last = None;
    for q in 0..count.div_ceil(PER_QUAD) {
        let b = flash.read(page, quad + 1 + q).ok()?;
        crc = crc32_continue(crc, &b);
        for (i, &entry) in (q * PER_QUAD..).zip(b.as_chunks::<4>().0) {
            if i >= count {
                if entry != [0; 4] {
                    return None;
                }
                continue;
            }
            let alarm = alarm_from(entry).filter(|a| last.is_none_or(|l| a.at > l))?;
            last = Some(alarm.at);
            into.set(alarm);
        }
    }
    let len = quads(count);
    (flash.read(page, quad + len - 1).ok()? == commit(crc)).then_some((sequence, len))
}

/// Holds two whole lists: too much for a stack.
pub struct Store {
    value: Alarms,
    /// The list a [`Write`] is writing; scratch otherwise.
    pending: Alarms,
    journal: Journal,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    #[must_use]
    pub const fn new() -> Self {
        Self { value: Alarms::new(), pending: Alarms::new(), journal: Journal::new() }
    }

    /// Takes the newest readable record, or no alarms; writes nothing.
    pub fn recover<F: Flash>(&mut self, flash: &mut F) {
        self.value.clear();
        self.journal = Journal::new();
        for page in 0..2 {
            let mut quad = 0;
            while quad < QUADS_PER_PAGE {
                if flash.read(page, quad) == Ok([0xFF; 16]) {
                    quad += 1;
                    continue;
                }
                let Some((sequence, len)) = read_record(flash, page, quad, &mut self.pending) else {
                    // A record may start at any quad-word, so the next is tried.
                    self.journal.unreadable();
                    quad += 1;
                    continue;
                };
                if self.journal.found(Selected { page, quad, sequence }) {
                    self.value.copy_from(&self.pending);
                }
                quad += len;
            }
        }
        self.journal.recovered();
    }

    #[must_use]
    pub const fn value(&self) -> &Alarms {
        &self.value
    }
    #[must_use]
    pub const fn selected(&self) -> Option<Selected> {
        self.journal.selected()
    }
    /// Quad-words recovery found programmed but in no record.
    #[must_use]
    pub const fn damaged(&self) -> u16 {
        self.journal.damaged()
    }

    /// `None` when flash is known to hold `value` already.
    pub fn begin(&mut self, value: &Alarms) -> Option<Write> {
        if *value == self.value && self.journal.settled() {
            return None;
        }
        self.pending.copy_from(value);
        let count = u16::try_from(self.pending.len()).unwrap_or(DAY);
        let writing = self.journal.begin(quads(count));
        Some(Write { record: Record { count, sequence: writing.sequence(), crc: 0xFFFF_FFFF }, writing })
    }
}

/// The record being written, encoded a quad-word at a time.
struct Record {
    count: u16,
    sequence: u64,
    /// Over its quad-words so far, in the pass being made.
    crc: u32,
}

impl Record {
    /// Its quad-word `q`; asked for in order, each pass.
    fn quad(&mut self, alarms: &Alarms, q: u16) -> [u8; 16] {
        if q == quads(self.count) - 1 {
            return commit(self.crc);
        }
        let b = if q == 0 {
            self.crc = 0xFFFF_FFFF;
            header(self.count, self.sequence)
        } else {
            let mut b = [0; 16];
            let from = usize::from((q - 1) * PER_QUAD);
            for (entry, a) in b.as_chunks_mut::<4>().0.iter_mut().zip(alarms.iter().skip(from)) {
                *entry = alarm_bytes(a);
            }
            b
        };
        self.crc = crc32_continue(self.crc, &b);
        b
    }
}

/// One erase, or one quad-word's read or program, per step.
pub struct Write {
    record: Record,
    writing: Writing,
}

impl Write {
    /// True once the whole record has read back.
    /// # Errors
    /// The flash's own error, or a page or record that did not read back as written.
    pub fn step<F: Flash>(&mut self, store: &mut Store, flash: &mut F) -> Result<bool, Error<F::Error>> {
        let done = self.writing.step(&mut store.journal, flash, |q| self.record.quad(&store.pending, q))?;
        if done {
            store.value.copy_from(&store.pending);
        }
        Ok(done)
    }
}

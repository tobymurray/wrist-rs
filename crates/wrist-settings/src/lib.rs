//! Two-page settings journal, written in bounded steps the caller yields between.
#![no_std]

pub mod alarms;
pub mod failures;
mod journal;

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};
use wrist_logic::tuning::{self, Tuning};
use wrist_logic::wear::WearOrientation;

use crate::journal::{Frame, Journal, Writing};

pub const VERSION: u32 = 6;
pub const RECORD_QUADS: u16 = 6;
pub const SLOTS: u16 = QUADS_PER_PAGE / RECORD_QUADS;
const PAYLOAD: usize = 64;
/// Where in the payload [`Tuning::encode`]'s bytes are.
const TUNING: core::ops::Range<usize> = 16..16 + tuning::BYTES;
const _: () = assert!(TUNING.end <= PAYLOAD && PAYLOAD == 16 * (RECORD_QUADS as usize - 2));
const MAGIC: &[u8; 4] = b"WRST";
const COMMIT: &[u8; 8] = b"SETDONE!";

/// A heart-rate strap's address, least significant byte first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strap {
    pub addr: [u8; 6],
    pub random: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub radio: bool,
    pub strap: Option<Strap>,
    pub wear: WearOrientation,
    /// A raise of the wrist lights the face.
    pub raise: bool,
    /// The GATT table every bond was last told of, as `wrist_bluenrg2::gatt::fingerprint` gives it.
    pub table: u32,
    pub tuning: Tuning,
}

fn payload(p: Preferences) -> [u8; PAYLOAD] {
    let mut b = [0; PAYLOAD];
    b[0] = u8::from(p.radio);
    if let Some(s) = p.strap {
        b[1] = if s.random { 2 } else { 1 };
        b[2..8].copy_from_slice(&s.addr);
    }
    b[8] = p.wear.to_u8();
    b[9] = u8::from(p.raise);
    b[10..14].copy_from_slice(&p.table.to_le_bytes());
    b[TUNING].copy_from_slice(&p.tuning.encode());
    b
}

fn decode_payload(b: &[u8; PAYLOAD]) -> Option<Preferences> {
    let strap = match b[1] {
        0 => None,
        k => Some(Strap { addr: b[2..8].try_into().ok()?, random: k == 2 }),
    };
    let p = Preferences {
        radio: b[0] == 1,
        strap,
        wear: WearOrientation::from_u8(b[8]),
        raise: b[9] == 1,
        table: u32::from_le_bytes(b[10..14].try_into().ok()?),
        tuning: Tuning::decode(b[TUNING].try_into().ok()?)?,
    };
    // Only the canonical encoding of a value is a record, but for the tuning, which is its own judge.
    let mut again = payload(p);
    again[TUNING].copy_from_slice(&b[TUNING]);
    (again == *b).then_some(p)
}

const FRAME: Frame = Frame { magic: *MAGIC, version: VERSION };

fn encode(p: Preferences, sequence: u64) -> [[u8; 16]; RECORD_QUADS as usize] {
    let mut record = [[0; 16]; RECORD_QUADS as usize];
    record.as_flattened_mut()[16..16 + PAYLOAD].copy_from_slice(&payload(p));
    FRAME.seal(&mut record, sequence);
    record
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selected {
    pub page: u16,
    pub slot: u16,
    pub sequence: u64,
}

pub struct Store {
    value: Preferences,
    journal: Journal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Flash(E),
    Verify,
}

impl Store {
    /// The newest readable record of this version, or `otherwise`; writes nothing.
    pub fn recover<F: Flash>(flash: &mut F, otherwise: Preferences) -> Self {
        let mut value = otherwise;
        let journal = FRAME.recover(flash, &mut [[0; 16]; RECORD_QUADS as usize], &mut |payload| {
            payload.as_flattened().try_into().ok().and_then(decode_payload).map(|p| value = p).is_some()
        });
        Self { value, journal }
    }

    #[must_use]
    pub fn value(&self) -> Preferences {
        self.value
    }
    #[must_use]
    pub fn selected(&self) -> Option<Selected> {
        self.journal.selected().map(|s| Selected { page: s.page, slot: s.quad / RECORD_QUADS, sequence: s.sequence })
    }
    /// Slots recovery found occupied but could not use.
    #[must_use]
    pub fn damaged(&self) -> u16 {
        self.journal.damaged()
    }

    /// `None` when flash is known to hold the value already, or nothing where it is the default.
    pub fn begin(&mut self, value: Preferences) -> Option<Write> {
        let held = self.journal.selected().is_some() || value == Preferences::default();
        if value == self.value && held && self.journal.settled() {
            return None;
        }
        let writing = self.journal.begin(RECORD_QUADS);
        Some(Write { record: encode(value, writing.sequence()), value, writing })
    }
}

/// One erase, or one quad-word's read or program, per step.
pub struct Write {
    record: [[u8; 16]; RECORD_QUADS as usize],
    value: Preferences,
    writing: Writing,
}

impl Write {
    /// True once the whole record has read back.
    /// # Errors
    /// The flash's own error, or a page or record that did not read back as written.
    pub fn step<F: Flash>(&mut self, store: &mut Store, flash: &mut F) -> Result<bool, Error<F::Error>> {
        let done = self.writing.step(&mut store.journal, flash, |q| self.record[usize::from(q)])?;
        if done {
            store.value = self.value;
        }
        Ok(done)
    }
}

//! Two-page settings journal, written in bounded steps the caller yields between.
#![no_std]

pub mod alarms;
mod journal;

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};
use wrist_flash::plan::crc32;
use wrist_logic::gnss::Band;
use wrist_logic::wear::WearOrientation;

use crate::journal::{Journal, Writing};

pub const VERSION: u32 = 3;
pub const RECORD_QUADS: u16 = 3;
pub const SLOTS: u16 = QUADS_PER_PAGE / RECORD_QUADS;
const BYTES: usize = RECORD_QUADS as usize * 16;
const PAYLOAD: usize = 16;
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
    pub band: Band,
    /// The GATT table every bond was last told of, as `wrist_bluenrg2::gatt::fingerprint` gives it.
    pub table: u32,
}

fn payload(p: Preferences) -> [u8; PAYLOAD] {
    let mut b = [0; PAYLOAD];
    b[0] = u8::from(p.radio);
    if let Some(s) = p.strap {
        b[1] = if s.random { 2 } else { 1 };
        b[2..8].copy_from_slice(&s.addr);
    }
    b[8] = p.wear.to_u8();
    b[9] = p.band.to_u8();
    b[10..14].copy_from_slice(&p.table.to_le_bytes());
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
        band: Band::from_u8(b[9]),
        table: u32::from_le_bytes(b[10..14].try_into().ok()?),
    };
    // Only the canonical encoding of a value is a record.
    (payload(p) == *b).then_some(p)
}

fn encode(p: Preferences, sequence: u64) -> [u8; BYTES] {
    let mut b = [0; BYTES];
    b[..4].copy_from_slice(MAGIC);
    b[4..8].copy_from_slice(&VERSION.to_le_bytes());
    b[8..16].copy_from_slice(&sequence.to_le_bytes());
    b[16..32].copy_from_slice(&payload(p));
    b[32..40].copy_from_slice(COMMIT);
    let crc = crc32(&b[..32]);
    b[40..44].copy_from_slice(&crc.to_le_bytes());
    b[44..48].copy_from_slice(&(!crc).to_le_bytes());
    b
}

fn decode(b: &[u8; BYTES]) -> Option<(u64, Preferences)> {
    let crc = crc32(&b[..32]);
    if &b[..4] != MAGIC
        || b[4..8] != VERSION.to_le_bytes()
        || &b[32..40] != COMMIT
        || b[40..44] != crc.to_le_bytes()
        || b[44..48] != (!crc).to_le_bytes()
    {
        return None;
    }
    let sequence = u64::from_le_bytes(b[8..16].try_into().ok()?);
    Some((sequence, decode_payload(b[16..32].try_into().ok()?)?))
}

fn read_record<F: Flash>(flash: &mut F, page: u16, slot: u16) -> Option<[u8; BYTES]> {
    let mut b = [0; BYTES];
    for (i, quad) in (0..RECORD_QUADS).zip(b.as_chunks_mut::<16>().0) {
        *quad = flash.read(page, slot * RECORD_QUADS + i).ok()?;
    }
    Some(b)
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
        let mut s = Self { value: otherwise, journal: Journal::new() };
        for page in 0..2 {
            for slot in 0..SLOTS {
                let read = read_record(flash, page, slot);
                if read == Some([0xFF; BYTES]) {
                    continue;
                }
                match read.and_then(|b| decode(&b)) {
                    None => s.journal.unreadable(),
                    Some((sequence, value)) => {
                        if s.journal.found(journal::Selected { page, quad: slot * RECORD_QUADS, sequence }) {
                            s.value = value;
                        }
                    }
                }
            }
        }
        s.journal.recovered();
        s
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
        Some(Write { bytes: encode(value, writing.sequence()), value, writing })
    }
}

/// One erase, or one quad-word's read or program, per step.
pub struct Write {
    bytes: [u8; BYTES],
    value: Preferences,
    writing: Writing,
}

impl Write {
    /// True once the whole record has read back.
    /// # Errors
    /// The flash's own error, or a page or record that did not read back as written.
    pub fn step<F: Flash>(&mut self, store: &mut Store, flash: &mut F) -> Result<bool, Error<F::Error>> {
        let done = self.writing.step(&mut store.journal, flash, |q| self.bytes.as_chunks().0[usize::from(q)])?;
        if done {
            store.value = self.value;
        }
        Ok(done)
    }
}

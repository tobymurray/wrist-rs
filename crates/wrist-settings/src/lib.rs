//! Two-page settings journal, written in bounded steps the caller yields between.
#![no_std]

pub mod alarms;
mod journal;

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};
use wrist_flash::plan::crc32;
use wrist_logic::time::alarm::{Alarm, DAY};
use wrist_logic::wear::WearOrientation;

use crate::journal::{Journal, Writing};

pub const VERSION: u32 = 2;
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

/// An alarm's configuration, without its live spent and missed flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlarmPreference {
    pub at: u16,
    pub on: bool,
}

impl From<Alarm> for AlarmPreference {
    fn from(a: Alarm) -> Self {
        Self { at: a.at, on: a.on }
    }
}

impl AlarmPreference {
    /// The alarm as newly set with the clock at `minute`: spent if that is inside its window.
    #[must_use]
    pub fn live(self, minute: Option<u16>) -> Alarm {
        let a = Alarm { at: self.at, on: self.on, spent: false, missed: false };
        minute.map_or(a, |m| a.settled(m))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub radio: bool,
    pub strap: Option<Strap>,
    pub alarm: Option<AlarmPreference>,
    pub wear: WearOrientation,
}

impl Preferences {
    /// Keep the retained alarm's live flags while it still matches the saved configuration.
    #[must_use]
    pub fn live_alarm(self, retained: Option<Alarm>, minute: Option<u16>) -> Option<Alarm> {
        let p = self.alarm?;
        Some(retained.filter(|a| AlarmPreference::from(*a) == p).unwrap_or_else(|| p.live(minute)))
    }
}

fn payload(p: Preferences) -> Option<[u8; PAYLOAD]> {
    let mut b = [0; PAYLOAD];
    b[0] = u8::from(p.radio);
    if let Some(s) = p.strap {
        b[1] = if s.random { 2 } else { 1 };
        b[2..8].copy_from_slice(&s.addr);
    }
    if let Some(a) = p.alarm {
        if a.at >= DAY {
            return None;
        }
        b[8] = 1;
        b[9] = u8::from(a.on);
        b[10..12].copy_from_slice(&a.at.to_le_bytes());
    }
    b[12] = p.wear.to_u8();
    Some(b)
}

fn decode_payload(b: &[u8; PAYLOAD]) -> Option<Preferences> {
    let strap = match b[1] {
        0 => None,
        k => Some(Strap { addr: b[2..8].try_into().ok()?, random: k == 2 }),
    };
    let alarm = (b[8] != 0)
        .then(|| AlarmPreference { at: u16::from_le_bytes([b[10], b[11]]), on: b[9] == 1 });
    let p = Preferences { radio: b[0] == 1, strap, alarm, wear: WearOrientation::from_u8(b[12]) };
    // Only the canonical encoding of a value is a record.
    (payload(p)? == *b).then_some(p)
}

fn encode(p: Preferences, sequence: u64) -> Option<[u8; BYTES]> {
    let mut b = [0; BYTES];
    b[..4].copy_from_slice(MAGIC);
    b[4..8].copy_from_slice(&VERSION.to_le_bytes());
    b[8..16].copy_from_slice(&sequence.to_le_bytes());
    b[16..32].copy_from_slice(&payload(p)?);
    b[32..40].copy_from_slice(COMMIT);
    let crc = crc32(&b[..32]);
    b[40..44].copy_from_slice(&crc.to_le_bytes());
    b[44..48].copy_from_slice(&(!crc).to_le_bytes());
    Some(b)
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
    Invalid,
    Flash(E),
    Verify,
}

impl Store {
    /// The newest readable record of this version, or defaults; writes nothing.
    pub fn recover<F: Flash>(flash: &mut F) -> Self {
        let mut s = Self { value: Preferences::default(), journal: Journal::new() };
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

    /// `None` when flash is known to hold the value already.
    /// # Errors
    /// Refuses an alarm minute outside the day.
    pub fn begin<E>(&mut self, value: Preferences) -> Result<Option<Write>, Error<E>> {
        if value == self.value && self.journal.settled() {
            return Ok(None);
        }
        payload(value).ok_or(Error::Invalid)?;
        let writing = self.journal.begin(RECORD_QUADS);
        let bytes = encode(value, writing.sequence()).ok_or(Error::Invalid)?;
        Ok(Some(Write { bytes, value, writing }))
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

//! Two-page settings journal, written in bounded steps the caller yields between.
#![no_std]

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};
use wrist_flash::plan::crc32;
use wrist_logic::time::alarm::{Alarm, DAY};
use wrist_logic::wear::WearOrientation;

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
    selected: Option<Selected>,
    sequence: u64,
    // Never append to a page recovered after reset: even erased-looking data may have ECC programmed.
    next: Option<(u16, u16)>,
    // Flash may hold a newer record than `value`: a write did not read back, or a slot did not.
    uncertain: bool,
    damaged: u16,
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
        let mut s = Self {
            value: Preferences::default(),
            selected: None,
            sequence: 0,
            next: None,
            uncertain: false,
            damaged: 0,
        };
        for page in 0..2 {
            for slot in 0..SLOTS {
                let Some(b) = read_record(flash, page, slot) else {
                    s.damaged += 1;
                    continue;
                };
                if b == [0xFF; BYTES] {
                    continue;
                }
                let Some((sequence, value)) = decode(&b) else {
                    s.damaged += 1;
                    continue;
                };
                s.sequence = s.sequence.max(sequence.wrapping_add(1));
                if s.selected.is_none_or(|old| sequence > old.sequence) {
                    s.selected = Some(Selected { page, slot, sequence });
                    s.value = value;
                }
            }
        }
        // An unreadable record is at most `damaged` newer, or on a page the first write erases.
        s.sequence = s.sequence.wrapping_add(u64::from(s.damaged));
        s.uncertain = s.damaged > 0;

        s
    }

    #[must_use]
    pub fn value(&self) -> Preferences {
        self.value
    }
    #[must_use]
    pub fn selected(&self) -> Option<Selected> {
        self.selected
    }
    /// Slots recovery found occupied but could not use.
    #[must_use]
    pub fn damaged(&self) -> u16 {
        self.damaged
    }

    /// `None` when flash is known to hold the value already.
    /// # Errors
    /// Refuses an alarm minute outside the day.
    pub fn begin<E>(&mut self, value: Preferences) -> Result<Option<Write>, Error<E>> {
        if value == self.value && !self.uncertain {
            return Ok(None);
        }
        let bytes = encode(value, self.sequence).ok_or(Error::Invalid)?;
        let (page, slot, erase) = match self.next.filter(|(_, slot)| *slot < SLOTS) {
            Some((p, s)) => (p, s, false),
            None => (self.selected.map_or(0, |s| 1 - s.page), 0, true),
        };
        let selected = Selected { page, slot, sequence: self.sequence };
        let also_erase = (self.selected.is_none() && self.damaged > 0).then_some(1 - page);
        // A failed write may still have committed: neither its sequence nor its slot is reused.
        self.sequence = self.sequence.wrapping_add(1);
        self.next = None;
        self.uncertain = true;
        Ok(Some(Write {
            bytes,
            value,
            selected,
            also_erase,
            phase: if erase { Phase::Erase } else { Phase::Program(0) },
        }))
    }
}

enum Phase {
    Erase,
    Blank(u16),
    Program(u16),
    Verify,
    Done,
}

/// One erase, quad-word read or program, or record readback per step.
pub struct Write {
    bytes: [u8; BYTES],
    value: Preferences,
    selected: Selected,
    also_erase: Option<u16>,
    phase: Phase,
}

impl Write {
    /// True once the whole record has read back.
    /// # Errors
    /// The flash's own error, or a page or record that did not read back as written.
    pub fn step<F: Flash>(
        &mut self,
        store: &mut Store,
        flash: &mut F,
    ) -> Result<bool, Error<F::Error>> {
        let s = self.selected;
        match self.phase {
            Phase::Erase => {
                if let Some(page) = self.also_erase.take() {
                    flash.erase(page).map_err(Error::Flash)?;
                } else {
                    flash.erase(s.page).map_err(Error::Flash)?;
                    self.phase = Phase::Blank(0);
                }
            }
            Phase::Blank(q) => {
                if flash.read(s.page, q).ok() != Some([0xFF; 16]) {
                    return Err(Error::Verify);
                }
                self.phase =
                    if q + 1 == QUADS_PER_PAGE { Phase::Program(0) } else { Phase::Blank(q + 1) };
            }
            Phase::Program(q) => {
                let data = &self.bytes.as_chunks::<16>().0[usize::from(q)];
                flash.program(s.page, s.slot * RECORD_QUADS + q, data).map_err(Error::Flash)?;
                self.phase =
                    if q + 1 == RECORD_QUADS { Phase::Verify } else { Phase::Program(q + 1) };
            }
            Phase::Verify => {
                if read_record(flash, s.page, s.slot) != Some(self.bytes) {
                    return Err(Error::Verify);
                }
                store.value = self.value;
                store.selected = Some(s);
                store.next = Some((s.page, s.slot + 1));
                store.uncertain = false;
                self.phase = Phase::Done;
                return Ok(true);
            }
            Phase::Done => return Ok(true),
        }
        Ok(false)
    }
}

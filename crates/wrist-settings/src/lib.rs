//! Two-page settings journal. The byte envelope is stable across payload versions.
//! Recovery and writes advance in bounded steps; callers yield between them.
#![no_std]

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};
use wrist_flash::plan::crc32;
use wrist_logic::time::{
    alarm::Alarm,
    backup::{Flags, Strap},
    zone::Zone,
};

pub const VERSION: u16 = 1;
pub const RECORD_QUADS: u16 = 5;
pub const SLOTS: u16 = QUADS_PER_PAGE / RECORD_QUADS;
const BYTES_U16: u16 = 80;
const BYTES: usize = BYTES_U16 as usize;
const MAGIC: &[u8; 4] = b"WRST";
const COMMIT: &[u8; 8] = b"SETDONE!";

/// Configuration only: alarm ring/spent/missed, clock validity and provenance are live state.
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub radio: bool,
    pub strap: Option<Strap>,
    pub alarm: Option<AlarmPreference>,
    pub zone: Option<Zone>,
}

impl Preferences {
    /// Import only the legacy decoders' valid preferences, never their live flags.
    #[must_use]
    pub fn legacy(flags: [u32; 2], alarm: u32, zone: [u32; 5]) -> Self {
        let flags = Flags::decode(flags).unwrap_or_default();
        let zone = Zone::decode(zone).filter(valid_zone);
        Self {
            radio: flags.radio,
            strap: flags.strap,
            alarm: Alarm::decode(alarm).map(Into::into),
            zone,
        }
    }

    /// Retain the live cursor only if it can result from consuming this saved schedule.
    #[must_use]
    pub fn live_zone(self, retained: Option<Zone>) -> Option<Zone> {
        let mut saved = self.zone?;
        loop {
            if retained == Some(saved) {
                return retained;
            }
            let Some(change) = saved.next[0] else { return self.zone };
            saved = Zone { offset: change.offset, next: [saved.next[1], None] };
        }
    }

    /// Preserve matching live alarm flags; otherwise settle conservatively through this window.
    #[must_use]
    pub fn live_alarm(self, retained: Option<Alarm>, minute: Option<u16>) -> Option<Alarm> {
        let p = self.alarm?;
        if let Some(a) = retained.filter(|a| AlarmPreference::from(*a) == p) {
            return Some(a);
        }
        let a = Alarm { at: p.at, on: p.on, spent: true, missed: false };
        Some(minute.map_or(a, |m| a.settled(m)))
    }
}

fn valid_zone(z: &Zone) -> bool {
    wrist_logic::time::zone::in_zone_range(z.offset)
        && z.next.iter().flatten().all(|c| wrist_logic::time::zone::in_zone_range(c.offset))
        && !(z.next[0].is_none() && z.next[1].is_some())
        && !matches!(z.next, [Some(a), Some(b)] if a.at >= b.at)
}

fn payload(p: Preferences) -> Option<[u8; 48]> {
    if p.alarm.is_some_and(|a| a.at >= 1440) || p.zone.is_some_and(|z| !valid_zone(&z)) {
        return None;
    }
    let mut b = [0; 48];
    b[0] = u8::from(p.radio);
    if let Some(s) = p.strap {
        b[1] = if s.random { 2 } else { 1 };
        b[2..8].copy_from_slice(&s.addr);
    }
    if let Some(a) = p.alarm {
        b[8] = 1;
        b[9] = u8::from(a.on);
        b[10..12].copy_from_slice(&a.at.to_le_bytes());
    }
    if let Some(z) = p.zone {
        b[12] = 1;
        for (to, word) in b[16..36].as_chunks_mut::<4>().0.iter_mut().zip(z.encode()) {
            to.copy_from_slice(&word.to_le_bytes());
        }
    }
    Some(b)
}

fn decode_payload(b: &[u8]) -> Option<Preferences> {
    let radio = match b[0] {
        0 => false,
        1 => true,
        _ => return None,
    };
    let strap = match b[1] {
        0 => None,
        1 | 2 => Some(Strap { addr: b[2..8].try_into().ok()?, random: b[1] == 2 }),
        _ => return None,
    };
    let alarm = match b[8] {
        0 => None,
        1 if b[9] <= 1 => Some(AlarmPreference {
            at: u16::from_le_bytes(b[10..12].try_into().ok()?),
            on: b[9] == 1,
        }),
        _ => return None,
    };
    let zone = match b[12] {
        0 => None,
        1 => Some(Zone::decode(core::array::from_fn(|i| {
            u32::from_le_bytes(b[16 + i * 4..20 + i * 4].try_into().unwrap_or_default())
        }))?),
        _ => return None,
    };
    let p = Preferences { radio, strap, alarm, zone };
    // Canonical bytes reject reserved bits, absent fields with data and invalid zone slots.
    (payload(p)?.as_slice() == b).then_some(p)
}

fn encode(p: Preferences, sequence: u64) -> Option<[u8; BYTES]> {
    let mut b = [0; BYTES];
    b[..4].copy_from_slice(MAGIC);
    b[4..6].copy_from_slice(&VERSION.to_le_bytes());
    b[6..8].copy_from_slice(&BYTES_U16.to_le_bytes());
    b[8..16].copy_from_slice(&sequence.to_le_bytes());
    b[16..64].copy_from_slice(&payload(p)?);
    b[64..72].copy_from_slice(COMMIT);
    let crc = crc32(&b[..64]);
    b[72..76].copy_from_slice(&crc.to_le_bytes());
    b[76..80].copy_from_slice(&(!crc).to_le_bytes());
    Some(b)
}

fn envelope(b: &[u8; BYTES]) -> Option<(u16, u64)> {
    let crc = crc32(&b[..64]);
    if &b[..4] != MAGIC
        || b[6..8] != BYTES_U16.to_le_bytes()
        || &b[64..72] != COMMIT
        || b[72..76] != crc.to_le_bytes()
        || b[76..80] != (!crc).to_le_bytes()
    {
        return None;
    }
    Some((
        u16::from_le_bytes(b[4..6].try_into().ok()?),
        u64::from_le_bytes(b[8..16].try_into().ok()?),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selected {
    pub page: u16,
    pub slot: u16,
    pub sequence: u64,
    pub version: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    Corrupt,
    Unsupported(u16),
    Ambiguous,
}

/// Read-only scanning. One step reads one 80-byte slot, including its integrity check.
#[derive(Default)]
pub struct Recovery {
    at: u16,
    selected: Option<Selected>,
    value: Preferences,
    dirty: bool,
    blocked: Option<Blocked>,
    pub damaged: u16,
}

impl Recovery {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true when all slots have been inspected. No writes, even for unsupported data.
    pub fn step<F: Flash>(&mut self, flash: &mut F) -> bool {
        if self.at >= 2 * SLOTS {
            return true;
        }
        let (page, slot) = (self.at / SLOTS, self.at % SLOTS);
        self.at += 1;
        let Some(b) = read_record(flash, page, slot) else {
            self.dirty = true;
            self.damaged += 1;
            return self.at == 2 * SLOTS;
        };
        if b == [0xFF; BYTES] {
            return self.at == 2 * SLOTS;
        }
        self.dirty = true;
        if let Some((version, sequence)) = envelope(&b) {
            if version != VERSION {
                self.blocked = Some(Blocked::Unsupported(version));
            } else if let Some(value) = decode_payload(&b[16..64]) {
                let selected = Selected { page, slot, sequence, version };
                match self.selected {
                    None => {
                        self.selected = Some(selected);
                        self.value = value;
                    }
                    Some(old) => {
                        let distance = sequence.wrapping_sub(old.sequence);
                        if distance == 1 << 63 || (distance == 0 && value != self.value) {
                            if self.blocked.is_none() {
                                self.blocked = Some(Blocked::Ambiguous);
                            }
                        } else if distance != 0 && distance < 1 << 63 {
                            self.selected = Some(selected);
                            self.value = value;
                        }
                    }
                }
            } else {
                self.damaged += 1;
            }
        } else {
            self.damaged += 1;
        }
        self.at == 2 * SLOTS
    }

    /// Use legacy preferences only on a blank journal, never as a fallback for damaged records.
    #[must_use]
    pub fn finish(self, legacy: Preferences) -> Store {
        let blocked =
            self.blocked.or((self.selected.is_none() && self.dirty).then_some(Blocked::Corrupt));
        Store {
            value: if self.selected.is_some() {
                self.value
            } else if !self.dirty {
                legacy
            } else {
                Preferences::default()
            },
            selected: self.selected,
            blocked,
            next: None,
        }
    }
}

fn read_record<F: Flash>(flash: &mut F, page: u16, slot: u16) -> Option<[u8; BYTES]> {
    let mut b = [0; BYTES];
    for i in 0..RECORD_QUADS {
        let at = usize::from(i) * 16;
        b[at..at + 16].copy_from_slice(&flash.read(page, slot * RECORD_QUADS + i).ok()?);
    }
    Some(b)
}

pub struct Store {
    value: Preferences,
    selected: Option<Selected>,
    blocked: Option<Blocked>,
    // Never append to a page recovered after reset: even erased-looking data may have ECC programmed.
    next: Option<(u16, u16)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Blocked(Blocked),
    Invalid,
    Flash(E),
    Verify,
}

impl Store {
    #[must_use]
    pub fn value(&self) -> Preferences {
        self.value
    }
    #[must_use]
    pub fn selected(&self) -> Option<Selected> {
        self.selected
    }
    #[must_use]
    pub fn blocked(&self) -> Option<Blocked> {
        self.blocked
    }

    /// None means already committed and unchanged. A new/recovered page is always erased first.
    /// # Errors
    /// Refuses blocked stores and invalid preferences.
    pub fn begin<E>(&mut self, value: Preferences) -> Result<Option<Write>, Error<E>> {
        if self.selected.is_some() && value == self.value {
            return Ok(None);
        }
        if let Some(b) = self.blocked {
            return Err(Error::Blocked(b));
        }
        let sequence = self.selected.map_or(0, |s| s.sequence.wrapping_add(1));
        let bytes = encode(value, sequence).ok_or(Error::Invalid)?;
        let (page, slot, erase) = match self.next.filter(|(_, slot)| *slot < SLOTS) {
            Some((p, s)) => (p, s, false),
            None => (self.selected.map_or(0, |s| 1 - s.page), 0, true),
        };
        // A cancelled write cannot leave an append position usable by a later write.
        self.next = None;
        Ok(Some(Write {
            bytes,
            value,
            selected: Selected { page, slot, sequence, version: VERSION },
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

/// At most one erase, one quad-word read/program, or one record verification per step.
/// Hold exclusive access to the store until completion; on error remount before writing again.
pub struct Write {
    bytes: [u8; BYTES],
    value: Preferences,
    selected: Selected,
    phase: Phase,
}

impl Write {
    /// True only after the commit quad-word was read back with all bytes and CRC intact.
    /// # Errors
    /// A flash/verification failure blocks further writes until recovery.
    pub fn step<F: Flash>(
        &mut self,
        store: &mut Store,
        flash: &mut F,
    ) -> Result<bool, Error<F::Error>> {
        let result = self.advance(store, flash);
        if result.is_err() {
            store.blocked = Some(Blocked::Corrupt);
        }
        result
    }

    fn advance<F: Flash>(
        &mut self,
        store: &mut Store,
        flash: &mut F,
    ) -> Result<bool, Error<F::Error>> {
        let s = self.selected;
        match self.phase {
            Phase::Erase => {
                flash.erase(s.page).map_err(Error::Flash)?;
                self.phase = Phase::Blank(0);
            }
            Phase::Blank(q) => {
                if flash.read(s.page, q).ok() != Some([0xFF; 16]) {
                    return Err(Error::Verify);
                }
                self.phase =
                    if q + 1 == QUADS_PER_PAGE { Phase::Program(0) } else { Phase::Blank(q + 1) };
            }
            Phase::Program(q) => {
                let at = usize::from(q) * 16;
                let data = self.bytes[at..at + 16].try_into().map_err(|_| Error::Invalid)?;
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
                self.phase = Phase::Done;
                return Ok(true);
            }
            Phase::Done => return Ok(true),
        }
        Ok(false)
    }
}

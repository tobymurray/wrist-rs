//! The archive's failures: how many, the last, and what keeps its place from being claimed. Their
//! journal is like the settings'.

use core::fmt;

use wrist_flash::nor::{Flash, QUADS_PER_PAGE};

use crate::journal::{Frame, Journal, Writing};
use crate::Error;

pub const VERSION: u32 = 1;
pub const RECORD_QUADS: u16 = 8;
pub const SLOTS: u16 = QUADS_PER_PAGE / RECORD_QUADS;
/// The longest [`Text`].
pub const TEXT: usize = 80;
const BYTES: usize = RECORD_QUADS as usize * 16;
const CHECKED: usize = BYTES - 16;
const MAGIC: &[u8; 4] = b"WRAF";
const _: () = assert!(32 + TEXT == CHECKED && SLOTS * RECORD_QUADS == QUADS_PER_PAGE);

/// A line's worth of printable ASCII: what is past [`TEXT`] is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Text([u8; TEXT]);

impl Text {
    pub const EMPTY: Self = Self([0; TEXT]);

    fn len(&self) -> usize {
        self.0.iter().position(|&b| b == 0).unwrap_or(TEXT)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0[..self.len()]).unwrap_or("")
    }
}

impl fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let from = self.len();
        for (to, c) in self.0[from..].iter_mut().zip(s.chars()) {
            *to = u8::try_from(c).ok().filter(|b| matches!(b, b' '..=b'~')).unwrap_or(b'?');
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failures {
    pub count: u32,
    /// The last one's local time, seconds since 1970, or 0 with the clock not set.
    pub at: u32,
    pub last: Text,
    /// The sector of its place last found not blank, or not to read.
    pub in_the_way: Option<u32>,
}

impl Failures {
    pub const NONE: Self = Self { count: 0, at: 0, last: Text::EMPTY, in_the_way: None };
}

const FRAME: Frame = Frame { magic: *MAGIC, version: VERSION };

type Encoded = [[u8; 16]; RECORD_QUADS as usize];

fn encode(f: &Failures, sequence: u64) -> Encoded {
    let mut record = [[0; 16]; RECORD_QUADS as usize];
    let b = record.as_flattened_mut();
    b[16..20].copy_from_slice(&f.count.to_le_bytes());
    b[20..24].copy_from_slice(&f.at.to_le_bytes());
    b[24..28].copy_from_slice(&f.in_the_way.map_or(0, |at| at.saturating_add(1)).to_le_bytes());
    b[32..CHECKED].copy_from_slice(&f.last.0);
    FRAME.seal(&mut record, sequence);
    record
}

fn decode(payload: &[[u8; 16]]) -> Option<Failures> {
    let (head, last) = payload.split_first()?;
    let [count, at, in_the_way, _] = head.as_chunks::<4>().0 else { return None };
    let last = Text(last.as_flattened().try_into().ok()?);
    // The console prints it as it is.
    let printable = last.0[..last.len()].iter().all(|b| matches!(b, b' '..=b'~'));
    printable.then_some(Failures {
        count: u32::from_le_bytes(*count),
        at: u32::from_le_bytes(*at),
        last,
        in_the_way: u32::from_le_bytes(*in_the_way).checked_sub(1),
    })
}

pub struct Store {
    value: Failures,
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
        Self { value: Failures::NONE, journal: Journal::new() }
    }

    /// The newest readable record, or none failed; writes nothing.
    pub fn recover<F: Flash>(flash: &mut F) -> Self {
        let mut value = Failures::NONE;
        let journal = FRAME.recover(flash, &mut [[0; 16]; RECORD_QUADS as usize], &mut |payload| {
            decode(payload).map(|f| value = f).is_some()
        });
        Self { value, journal }
    }

    #[must_use]
    pub const fn value(&self) -> &Failures {
        &self.value
    }

    /// `count` more, the last of them `last` at `at`.
    pub fn begin(&mut self, count: u32, at: u32, last: Text) -> Write {
        self.write(Failures { count: self.value.count.saturating_add(count), at, last, ..self.value })
    }

    /// Sector `at` is in the way of a claim, or none is.
    pub fn begin_in_the_way(&mut self, at: Option<u32>) -> Write {
        self.write(Failures { in_the_way: at, ..self.value })
    }

    fn write(&mut self, value: Failures) -> Write {
        let writing = self.journal.begin(RECORD_QUADS);
        // What flash does not take is still told until a restart.
        self.value = value;
        Write { record: encode(&value, writing.sequence()), writing }
    }
}

/// One erase, or one quad-word's read or program, per step.
pub struct Write {
    record: Encoded,
    writing: Writing,
}

impl Write {
    /// True once the whole record has read back.
    /// # Errors
    /// The flash's own error, or a page or record that did not read back as written.
    pub fn step<F: Flash>(&mut self, store: &mut Store, flash: &mut F) -> Result<bool, Error<F::Error>> {
        self.writing.step(&mut store.journal, flash, |q| self.record[usize::from(q)])
    }
}

//! The up-case table, checked as it streams past: its checksum, and its mapping of the ASCII
//! range, which is all the crate up-cases.

use crate::checksum::add32;
use crate::Refusal;

/// The largest table: one 16-bit mapping for each of the 65,536 UTF-16 code units.
pub(crate) const MAX_LEN: u64 = 2 * 65_536;

/// The specification's mapping of an ASCII code point.
pub(crate) fn ascii_upcase(c: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&c) {
        c.saturating_sub(0x20)
    } else {
        c
    }
}

/// Checks a table fed a byte at a time.
///
/// The table is a list of mappings, one 16-bit value for each code point in turn, compressed:
/// 0xFFFF followed by a count skips that many code points, each mapped to itself.
pub(crate) struct Check {
    sum: u32,
    /// The first byte of a 16-bit value, waiting for the second.
    low: Option<u8>,
    /// The next code point the table maps.
    next: u32,
    /// The value just read was 0xFFFF, so the next one is a count.
    count_next: bool,
    ascii_ok: bool,
}

impl Check {
    pub(crate) fn new() -> Self {
        Check { sum: 0, low: None, next: 0, count_next: false, ascii_ok: true }
    }

    pub(crate) fn feed(&mut self, byte: u8) {
        self.sum = add32(self.sum, byte);
        match self.low.take() {
            None => self.low = Some(byte),
            Some(low) => self.value(u16::from_le_bytes([low, byte])),
        }
    }

    fn value(&mut self, v: u16) {
        if self.count_next {
            self.count_next = false;
            // Each skipped code point maps to itself, which is wrong for a lowercase letter.
            let end = self.next.saturating_add(v.into());
            let skipped_letter =
                (u32::from(b'a')..=u32::from(b'z')).any(|c| (self.next..end).contains(&c));
            if skipped_letter {
                self.ascii_ok = false;
            }
            self.next = end;
        } else if v == 0xFFFF {
            self.count_next = true;
        } else {
            if let Ok(c) = u16::try_from(self.next) {
                if c < 0x80 && v != ascii_upcase(c) {
                    self.ascii_ok = false;
                }
            }
            self.next = self.next.saturating_add(1);
        }
    }

    /// Checks the table's checksum against `expected`, then that it mapped the whole ASCII
    /// range as the specification's table does.
    pub(crate) fn finish(&self, expected: u32) -> Result<(), Refusal> {
        if self.sum != expected {
            return Err(Refusal::UpcaseChecksum);
        }
        if !self.ascii_ok || self.next < 0x80 {
            return Err(Refusal::UpcaseAscii);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::vec::Vec;

    /// A table's bytes and the checksum it carries.
    pub(crate) fn table(entries: &[u16]) -> (Vec<u8>, u32) {
        let bytes: Vec<u8> = entries.iter().flat_map(|e| e.to_le_bytes()).collect();
        let sum = bytes.iter().fold(0, |s, &b| add32(s, b));
        (bytes, sum)
    }

    /// The specification's compressed table over ASCII: up-cased, the rest skipped as identity.
    pub(crate) fn standard_ascii() -> Vec<u16> {
        let mut t = Vec::new();
        // 0x00..0x61 map to themselves, as a run.
        t.extend([0xFFFF, 0x61]);
        t.extend((u16::from(b'A'))..=u16::from(b'Z'));
        t.extend([0xFFFF, 0x80 - 0x7B]);
        // A few non-ASCII mappings the crate does not look at.
        t.extend([0x00C0, 0x00C1]);
        t
    }

    fn check(bytes: &[u8], sum: u32) -> Result<(), Refusal> {
        let mut c = Check::new();
        for &b in bytes {
            c.feed(b);
        }
        c.finish(sum)
    }

    #[test]
    fn accepts_the_standard_ascii_range_compressed_or_not() {
        let (b, s) = table(&standard_ascii());
        assert_eq!(check(&b, s), Ok(()));
        let plain: Vec<u16> = (0..0x80).map(ascii_upcase).collect();
        let (b, s) = table(&plain);
        assert_eq!(check(&b, s), Ok(()));
    }

    #[test]
    fn refuses_a_wrong_checksum() {
        let (b, s) = table(&standard_ascii());
        assert_eq!(check(&b, s ^ 1), Err(Refusal::UpcaseChecksum));
    }

    #[test]
    fn refuses_any_wrong_ascii_mapping() {
        // Each code point in turn maps one off.
        for c in 0..0x80u16 {
            let mut plain: Vec<u16> = (0..0x80).map(ascii_upcase).collect();
            plain[usize::from(c)] ^= 1;
            let (b, s) = table(&plain);
            assert_eq!(check(&b, s), Err(Refusal::UpcaseAscii), "{c:#x}");
        }
        // A run of identity mappings over a lowercase letter.
        for (start, len) in [(0u16, 0x62u16), (0x7A, 6), (0x60, 2), (0, 0x80)] {
            let mut t: Vec<u16> = (0..start).map(ascii_upcase).collect();
            t.extend([0xFFFF, len]);
            t.extend((start + len..0x80).map(ascii_upcase));
            let (b, s) = table(&t);
            assert_eq!(check(&b, s), Err(Refusal::UpcaseAscii), "{start} {len}");
        }
    }

    #[test]
    fn refuses_a_table_that_stops_inside_ascii() {
        let short: Vec<u16> = (0..0x7F).map(ascii_upcase).collect();
        let (b, s) = table(&short);
        assert_eq!(check(&b, s), Err(Refusal::UpcaseAscii));
        let (b, s) = table(&[0xFFFF]);
        assert_eq!(check(&b, s), Err(Refusal::UpcaseAscii));
    }
}

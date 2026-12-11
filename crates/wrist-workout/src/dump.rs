//! The log as `workout dump` prints it: a line for each quad-word that is not erased, then an end
//! line with how many, the activity being recorded, and a CRC-32 over all of it.
//!
//! ```text
//! [dump] 0 1 0102...10
//! [dump] 0 2 unreadable
//! [dump] end 2 crc 0x1A2B3C4D recording 4
//! ```

use core::fmt::Write as _;

use wrist_flash::plan::crc32_continue;

use crate::format::QUAD;
use crate::Unreadable;

const PREFIX: &str = "[dump] ";

/// One line of the dump, without its line ending.
#[derive(Clone, Copy)]
pub struct Line {
    buf: [u8; 64],
    len: usize,
}

impl Line {
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.buf.get(..self.len).and_then(|b| core::str::from_utf8(b).ok()).unwrap_or("")
    }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len.checked_add(s.len()).ok_or(core::fmt::Error)?;
        self.buf.get_mut(self.len..end).ok_or(core::fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

fn line(args: core::fmt::Arguments) -> Line {
    let mut l = Line { buf: [0; 64], len: 0 };
    let _ = l.write_str(PREFIX);
    let _ = l.write_fmt(args);
    l
}

/// The count and CRC of the quad-words dumped so far, as the watch writes them and the host reads
/// them back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    count: u32,
    crc: u32,
}

impl Default for Tally {
    fn default() -> Self {
        Self::new()
    }
}

impl Tally {
    #[must_use]
    pub const fn new() -> Self {
        Self { count: 0, crc: 0xFFFF_FFFF }
    }

    /// The line for the quad-word at `page` and `quad`, `read` from flash, counted; none for one
    /// erased.
    pub fn quad(
        &mut self,
        page: u16,
        quad: u16,
        read: Result<[u8; QUAD], Unreadable>,
    ) -> Option<Line> {
        if read == Ok([0xFF; QUAD]) {
            return None;
        }
        self.count = self.count.saturating_add(1);
        self.crc =
            crc32_continue(crc32_continue(self.crc, &page.to_le_bytes()), &quad.to_le_bytes());
        let Ok(q) = read else { return Some(line(format_args!("{page} {quad} unreadable"))) };
        self.crc = crc32_continue(self.crc, &q);
        let mut l = line(format_args!("{page} {quad} "));
        for b in q {
            let _ = write!(l, "{b:02X}");
        }
        Some(l)
    }

    /// The quad-words counted.
    #[must_use]
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// The CRC of what was counted and `recording`.
    #[must_use]
    pub fn crc(&self, recording: Option<u32>) -> u32 {
        let crc = match recording {
            Some(id) => crc32_continue(crc32_continue(self.crc, &[1]), &id.to_le_bytes()),
            None => crc32_continue(self.crc, &[0]),
        };
        !crc
    }

    /// The end line, `recording` the activity being recorded.
    #[must_use]
    pub fn end(&self, recording: Option<u32>) -> Line {
        let crc = self.crc(recording);
        match recording {
            Some(id) => line(format_args!("end {} crc 0x{crc:08X} recording {id}", self.count)),
            None => line(format_args!("end {} crc 0x{crc:08X} recording none", self.count)),
        }
    }
}

/// A line of the dump read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parsed {
    Quad { page: u16, quad: u16, read: Result<[u8; QUAD], Unreadable> },
    End { count: u32, crc: u32, recording: Option<u32> },
}

/// `text` read as a line of the dump: none if it is not one, `Err` if it is one that does not read.
#[must_use]
pub fn parse(text: &str) -> Option<Result<Parsed, ()>> {
    let rest = text.trim_end().strip_prefix(PREFIX)?;
    Some(parse_rest(rest).ok_or(()))
}

fn parse_rest(rest: &str) -> Option<Parsed> {
    let mut words = rest.split(' ');
    let first = words.next()?;
    let parsed = if first == "end" {
        let count = words.next()?.parse().ok()?;
        if words.next()? != "crc" {
            return None;
        }
        let crc = u32::from_str_radix(words.next()?.strip_prefix("0x")?, 16).ok()?;
        if words.next()? != "recording" {
            return None;
        }
        let recording = match words.next()? {
            "none" => None,
            id => Some(id.parse().ok()?),
        };
        Parsed::End { count, crc, recording }
    } else {
        let page = first.parse().ok()?;
        let quad = words.next()?.parse().ok()?;
        let read = match words.next()? {
            "unreadable" => Err(Unreadable),
            bytes => Ok(hex(bytes)?),
        };
        Parsed::Quad { page, quad, read }
    };
    words.next().is_none().then_some(parsed)
}

fn hex(s: &str) -> Option<[u8; QUAD]> {
    let (pairs, rest) = s.as_bytes().as_chunks::<2>();
    if pairs.len() != QUAD || !rest.is_empty() {
        return None;
    }
    let mut q = [0u8; QUAD];
    for (b, pair) in q.iter_mut().zip(pairs) {
        *b = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(q)
}

#[cfg(test)]
mod tests {
    use std::format;

    use super::*;

    const Q: [u8; QUAD] =
        [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0, 1, 2, 3, 4, 5, 6, 0xFE];

    #[test]
    fn each_line_reads_back_as_written() {
        let mut t = Tally::new();
        assert!(t.quad(0, 0, Ok([0xFF; QUAD])).is_none(), "erased");
        let quad = t.quad(3, 511, Ok(Q)).unwrap();
        assert_eq!(quad.as_str(), "[dump] 3 511 0123456789ABCDEF00010203040506FE");
        assert_eq!(
            parse(quad.as_str()),
            Some(Ok(Parsed::Quad { page: 3, quad: 511, read: Ok(Q) }))
        );
        let unreadable = t.quad(65_535, 65_535, Err(Unreadable)).unwrap();
        assert_eq!(unreadable.as_str(), "[dump] 65535 65535 unreadable");
        assert_eq!(
            parse(unreadable.as_str()),
            Some(Ok(Parsed::Quad { page: 65_535, quad: 65_535, read: Err(Unreadable) }))
        );
        assert_eq!(t.count(), 2);
        for recording in [None, Some(4), Some(u32::MAX)] {
            let end = t.end(recording);
            assert_eq!(
                parse(end.as_str()),
                Some(Ok(Parsed::End { count: 2, crc: t.crc(recording), recording })),
                "{}",
                end.as_str()
            );
        }
        assert_eq!(
            t.end(Some(4)).as_str(),
            format!("[dump] end 2 crc 0x{:08X} recording 4", t.crc(Some(4)))
        );
        assert_eq!(
            t.end(None).as_str(),
            format!("[dump] end 2 crc 0x{:08X} recording none", t.crc(None))
        );
    }

    /// The CRC covers each place, each byte, and whether and what is being recorded.
    #[test]
    fn the_crc_covers_every_part() {
        type Read = Result<[u8; QUAD], Unreadable>;
        let tally = |quads: &[(u16, u16, Read)]| {
            let mut t = Tally::new();
            for &(p, q, r) in quads {
                t.quad(p, q, r);
            }
            t
        };
        let base = tally(&[(0, 1, Ok(Q))]).crc(None);
        let mut flipped = Q;
        flipped[15] ^= 1;
        for other in [
            tally(&[(1, 1, Ok(Q))]).crc(None),
            tally(&[(0, 2, Ok(Q))]).crc(None),
            tally(&[(0, 1, Ok(flipped))]).crc(None),
            tally(&[(0, 1, Err(Unreadable))]).crc(None),
            tally(&[(0, 1, Ok(Q))]).crc(Some(0)),
            tally(&[(0, 1, Ok(Q))]).crc(Some(1)),
        ] {
            assert_ne!(other, base);
        }
        assert_ne!(tally(&[(0, 1, Ok(Q))]).crc(Some(1)), tally(&[(0, 1, Ok(Q))]).crc(Some(2)));
        assert_eq!(Tally::new().crc(None), !crc32_continue(0xFFFF_FFFF, &[0]));
    }

    #[test]
    fn other_lines_and_broken_ones_are_told_apart() {
        assert_eq!(parse("[hb] 7  uptime 9 s"), None);
        for broken in [
            "[dump] end 2 crc 0x0000000A",
            "[dump] end 2 crc 0000000A recording none",
            "[dump] end 2 crc 0x0000000A recording",
            "[dump] end 2 crc 0x0000000A recording x",
            "[dump] end 2 crc 0x0000000A recorded none",
            "[dump] end 2 sum 0x0000000A recording none",
            "[dump] end x crc 0x0000000A recording none",
            "[dump] end 2 crc 0x0000000A recording none more",
            "[dump] 0 1 0123",
            "[dump] 0 1 0123456789ABCDEF00010203040506FG",
            "[dump] 0 1 0123456789ABCDEF00010203040506FE00",
            "[dump] 0 1",
            "[dump] 0 x unreadable",
            "[dump] x 1 unreadable",
            "[dump] 0 1 unreadable more",
        ] {
            assert_eq!(parse(broken), Some(Err(())), "{broken}");
        }
        assert_eq!(
            parse("[dump] end 0 crc 0x0000000A recording none  \r"),
            Some(Ok(Parsed::End { count: 0, crc: 10, recording: None }))
        );
    }
}

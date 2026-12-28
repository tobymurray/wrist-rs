//! The log as `workout dump` prints it: a line for each quad-word that is not erased, then an end
//! line with how many, the activity being recorded, the log's pages, and a CRC-32 over all of it.
//!
//! ```text
//! [dump] 0 1 0102...10
//! [dump] 0 2 unreadable
//! [dump] end 2 crc 0x1A2B3C4D recording 3fa9c01b pages 58
//! ```

use core::fmt::Write as _;

use wrist_flash::plan::crc32_continue;

use crate::format::QUAD;
use crate::{Nonce, Prefix, Unreadable};

const PREFIX: &str = "[dump] ";

/// One line of the dump, without its line ending.
#[derive(Clone, Copy)]
pub struct Line {
    buf: [u8; 80],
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
    let mut l = Line { buf: [0; 80], len: 0 };
    let _ = l.write_str(PREFIX);
    let _ = l.write_fmt(args);
    l
}

/// The count and CRC of the quad-words dumped so far from a log of `pages`, as the watch writes
/// them and the host reads them back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    count: u32,
    crc: u32,
    pages: u16,
}

impl Tally {
    #[must_use]
    pub const fn new(pages: u16) -> Self {
        Self { count: 0, crc: 0xFFFF_FFFF, pages }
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

    /// The CRC of what was counted, `recording` and the pages.
    #[must_use]
    pub fn crc(&self, recording: Option<Nonce>) -> u32 {
        let crc = match recording {
            Some(nonce) => {
                crc32_continue(crc32_continue(self.crc, &[1]), &nonce.get().to_le_bytes())
            }
            None => crc32_continue(self.crc, &[0]),
        };
        !crc32_continue(crc, &self.pages.to_le_bytes())
    }

    /// The end line, `recording` the activity being recorded.
    #[must_use]
    pub fn end(&self, recording: Option<Nonce>) -> Line {
        let (crc, count, pages) = (self.crc(recording), self.count, self.pages);
        match recording {
            Some(nonce) => {
                line(format_args!("end {count} crc 0x{crc:08X} recording {nonce} pages {pages}"))
            }
            None => line(format_args!("end {count} crc 0x{crc:08X} recording none pages {pages}")),
        }
    }
}

/// A line of the dump read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parsed {
    Quad { page: u16, quad: u16, read: Result<[u8; QUAD], Unreadable> },
    End { count: u32, crc: u32, recording: Option<Nonce>, pages: u16 },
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
            nonce => Some(nonce.parse::<Prefix>().ok()?.whole()?),
        };
        if words.next()? != "pages" {
            return None;
        }
        let pages = words.next()?.parse().ok()?;
        Parsed::End { count, crc, recording, pages }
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
        let mut t = Tally::new(58);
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
        for recording in [None, Nonce::new(4), Nonce::new(u32::MAX - 1)] {
            let end = t.end(recording);
            assert_eq!(
                parse(end.as_str()),
                Some(Ok(Parsed::End { count: 2, crc: t.crc(recording), recording, pages: 58 })),
                "{}",
                end.as_str()
            );
        }
        assert_eq!(
            t.end(Nonce::new(4)).as_str(),
            format!("[dump] end 2 crc 0x{:08X} recording 00000004 pages 58", t.crc(Nonce::new(4)))
        );
        assert_eq!(
            t.end(None).as_str(),
            format!("[dump] end 2 crc 0x{:08X} recording none pages 58", t.crc(None))
        );
        let widest = Tally { count: u32::MAX, crc: 0, pages: u16::MAX };
        assert_eq!(
            parse(widest.end(Nonce::new(u32::MAX - 1)).as_str()),
            Some(Ok(Parsed::End {
                count: u32::MAX,
                crc: widest.crc(Nonce::new(u32::MAX - 1)),
                recording: Nonce::new(u32::MAX - 1),
                pages: u16::MAX
            }))
        );
    }

    /// The CRC covers each place, each byte, whether and what is being recorded, and the pages.
    #[test]
    fn the_crc_covers_every_part() {
        type Read = Result<[u8; QUAD], Unreadable>;
        let tally = |quads: &[(u16, u16, Read)]| {
            let mut t = Tally::new(4);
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
            tally(&[(0, 1, Ok(Q))]).crc(Nonce::new(0x0100_0000)),
            tally(&[(0, 1, Ok(Q))]).crc(Nonce::new(1)),
            Tally { pages: 5, ..tally(&[(0, 1, Ok(Q))]) }.crc(None),
        ] {
            assert_ne!(other, base);
        }
        assert_ne!(
            tally(&[(0, 1, Ok(Q))]).crc(Nonce::new(1)),
            tally(&[(0, 1, Ok(Q))]).crc(Nonce::new(2))
        );
        assert_eq!(
            Tally::new(4).crc(None),
            !crc32_continue(crc32_continue(0xFFFF_FFFF, &[0]), &[4, 0])
        );
    }

    #[test]
    fn other_lines_and_broken_ones_are_told_apart() {
        assert_eq!(parse("[hb] 7  uptime 9 s"), None);
        for broken in [
            "[dump] end 2 crc 0x0000000A recording none",
            "[dump] end 2 crc 0x0000000A recording none pages",
            "[dump] end 2 crc 0x0000000A recording none page 4",
            "[dump] end 2 crc 0x0000000A recording none pages x",
            "[dump] end 2 crc 0x0000000A recording none pages 65536",
            "[dump] end 2 crc 0x0000000A recording none pages 4 more",
            "[dump] end 2 crc 0x0000000A",
            "[dump] end 2 crc 0000000A recording none pages 4",
            "[dump] end 2 crc 0x0000000A recording",
            "[dump] end 2 crc 0x0000000A recording x pages 4",
            "[dump] end 2 crc 0x0000000A recording 00000000 pages 4",
            "[dump] end 2 crc 0x0000000A recording 3fa9c01 pages 4",
            "[dump] end 2 crc 0x0000000A recorded none pages 4",
            "[dump] end 2 sum 0x0000000A recording none pages 4",
            "[dump] end x crc 0x0000000A recording none pages 4",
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
            parse("[dump] end 0 crc 0x0000000A recording none pages 4  \r"),
            Some(Ok(Parsed::End { count: 0, crc: 10, recording: None, pages: 4 }))
        );
    }
}

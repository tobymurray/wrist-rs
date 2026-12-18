//! Bluetooth device addresses written as text, found so that a capture can be shared without them.

use core::ops::Range;

/// Each address written in `text`, as byte ranges in order: six or more whole bytes of hex digits
/// untouched by another, bare or with one of `:`, `-`, `_` or `.` between groups, or single bytes
/// all joined by one space or all by `, `; or three or more joined bytes just after a `_`, a
/// vendor's name standing for the first half (`IntelCor_dd:ee:ff`).
pub fn in_text(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let b = text.as_bytes();
    let mut from = 0;
    (0..b.len()).filter_map(move |i| {
        if i < from {
            return None;
        }
        let end = written(b, i)?;
        from = end;
        Some(i..end)
    })
}

/// Whether `text` holds an address ([`in_text`]).
#[must_use]
pub fn holds(text: &str) -> bool {
    in_text(text).next().is_some()
}

/// The end of the longest address that starts at `i`.
fn written(b: &[u8], i: usize) -> Option<usize> {
    let run = |j: usize| b[j..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
    if i > 0 && b[i - 1].is_ascii_hexdigit() {
        return None;
    }
    let first = run(i);
    if first == 0 || first % 2 != 0 {
        return None;
    }
    let vendor = i > 0 && b[i - 1] == b'_';
    let (mut end, mut bytes, mut groups) = (i + first, first / 2, 1);
    let (mut spaced, mut plain) = (None, false);
    let mut found = None;
    loop {
        if bytes >= 6 || (vendor && groups > 1 && bytes >= 3) {
            found = Some(end);
        }
        let joiner: &[u8] = match b.get(end) {
            Some(b':' | b'-' | b'_' | b'.') => &b[end..=end],
            Some(b',') if b.get(end + 1) == Some(&b' ') => b", ",
            Some(b' ') => b" ",
            _ => break,
        };
        let n = run(end + joiner.len());
        if n == 0 || n % 2 != 0 {
            break;
        }
        if joiner[0] == b' ' || joiner[0] == b',' {
            if n != 2 || first != 2 || plain || spaced.is_some_and(|s| s != joiner) {
                break;
            }
            spaced = Some(joiner);
        } else if spaced.is_some() {
            break;
        } else {
            plain = true;
        }
        groups += 1;
        end += joiner.len() + n;
        bytes += n / 2;
    }
    found
}

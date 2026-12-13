//! NMEA 0183, the subset a watch needs, decoded without floats or allocation.
//!
//! A sentence is `$` + talker (2) + kind (3) + fields + `*` + checksum (2 hex
//! digits); the checksum is the XOR of every byte between `$` and `*`. Only
//! sentences whose checksum verifies are decoded. Coordinates come as
//! `ddmm.mmmm`; they are returned in units of 1e-7 degrees so that a `i32`
//! holds them exactly and sign carries the hemisphere.

#![no_std]

/// What [`parse`] can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No `$` first, or no `*` followed by two hex digits.
    Framing,
    /// The XOR of the body does not match the two digits after `*`.
    Checksum,
    /// A field that should have been a number was not.
    Field,
}

/// `$--GGA`: a fix, if any, with its quality.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gga {
    /// UTC `(hh, mm, ss)`, if the field was present.
    pub time: Option<(u8, u8, u8)>,
    /// Latitude in 1e-7 degrees, north positive.
    pub lat_e7: Option<i32>,
    /// Longitude in 1e-7 degrees, east positive.
    pub lon_e7: Option<i32>,
    /// 0 none, 1 GPS, 2 differential, 6 estimated; others per the talker.
    pub quality: u8,
    /// Satellites used in the fix.
    pub sats: u8,
    /// Horizontal dilution of precision, in tenths.
    pub hdop_x10: Option<u16>,
    /// Altitude above mean sea level, in centimetres.
    pub alt_cm: Option<i32>,
}

/// `$--RMC`: the recommended minimum, with date, speed and course.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rmc {
    pub time: Option<(u8, u8, u8)>,
    /// `A` valid, `V` void.
    pub valid: bool,
    pub lat_e7: Option<i32>,
    pub lon_e7: Option<i32>,
    /// Speed over ground in hundredths of a knot.
    pub speed_knots_x100: Option<u32>,
    /// Course over ground in hundredths of a degree.
    pub course_x100: Option<u32>,
    /// `(dd, mm, yyyy)`.
    pub date: Option<(u8, u8, u16)>,
}

/// One checked sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sentence {
    Gga(Gga),
    Rmc(Rmc),
    /// `$--GSV`: satellites in view, from the first field after the counts.
    Gsv {
        in_view: u8,
    },
    /// Anything else that verified; its talker and kind.
    Other {
        talker: [u8; 2],
        kind: [u8; 3],
    },
}

/// Check the framing and checksum, then decode what is known.
///
/// # Errors
/// [`Error`] for a sentence that is not framed or checksummed as NMEA 0183,
/// or whose numeric fields do not parse.
pub fn parse(line: &[u8]) -> Result<Sentence, Error> {
    let line = trim_line(line);
    if line.len() < 9 || line[0] != b'$' {
        return Err(Error::Framing);
    }
    let star = line.len() - 3;
    if line[star] != b'*' {
        return Err(Error::Framing);
    }
    let body = &line[1..star];
    let want = hex_byte(line[star + 1], line[star + 2]).ok_or(Error::Framing)?;
    let got = body.iter().fold(0u8, |acc, b| acc ^ b);
    if got != want {
        return Err(Error::Checksum);
    }
    if body.len() < 5 {
        return Err(Error::Framing);
    }
    let talker = [body[0], body[1]];
    let kind = [body[2], body[3], body[4]];
    let mut fields = Fields::new(&body[5..]);
    match &kind {
        b"GGA" => Ok(Sentence::Gga(parse_gga(&mut fields)?)),
        b"RMC" => Ok(Sentence::Rmc(parse_rmc(&mut fields)?)),
        b"GSV" => {
            fields.next(); // total messages
            fields.next(); // this message
            let in_view = fields.next().and_then(num_u32).ok_or(Error::Field)?;
            Ok(Sentence::Gsv { in_view: u8::try_from(in_view).unwrap_or(u8::MAX) })
        }
        _ => Ok(Sentence::Other { talker, kind }),
    }
}

fn trim_line(mut line: &[u8]) -> &[u8] {
    while let Some((&last, rest)) = line.split_last() {
        if last == b'\r' || last == b'\n' || last == b' ' {
            line = rest;
        } else {
            break;
        }
    }
    line
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some(hex_digit(hi)? << 4 | hex_digit(lo)?)
}

/// The comma-separated fields after the kind; the first call yields the
/// field after the first comma.
struct Fields<'a> {
    rest: &'a [u8],
}

impl<'a> Fields<'a> {
    fn new(after_kind: &'a [u8]) -> Self {
        Self { rest: after_kind }
    }

    /// The next field, empty if two commas were adjacent; `None` once the
    /// body is exhausted.
    fn next(&mut self) -> Option<&'a [u8]> {
        if self.rest.is_empty() {
            return None;
        }
        // Every field is introduced by a comma.
        if self.rest[0] != b',' {
            return None;
        }
        let body = &self.rest[1..];
        let end = body.iter().position(|&b| b == b',').unwrap_or(body.len());
        self.rest = &body[end..];
        Some(&body[..end])
    }
}

fn num_u32(f: &[u8]) -> Option<u32> {
    if f.is_empty() {
        return None;
    }
    let mut v: u32 = 0;
    for &d in f {
        if !d.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(u32::from(d - b'0'))?;
    }
    Some(v)
}

/// `iii.fff` as an integer scaled by `10^decimals`, truncating extra
/// fraction digits and padding missing ones. `None` for an empty field.
fn fixed(f: &[u8], decimals: u32) -> Option<u32> {
    if f.is_empty() {
        return None;
    }
    let (whole, frac) = match f.iter().position(|&b| b == b'.') {
        Some(p) => (&f[..p], &f[p + 1..]),
        None => (f, &b""[..]),
    };
    let mut v = if whole.is_empty() { 0 } else { num_u32(whole)? };
    for i in 0..decimals as usize {
        v = v.checked_mul(10)?;
        if let Some(&d) = frac.get(i) {
            if !d.is_ascii_digit() {
                return None;
            }
            v = v.checked_add(u32::from(d - b'0'))?;
        }
    }
    Some(v)
}

/// `hhmmss[.sss]`.
fn time(f: &[u8]) -> Option<(u8, u8, u8)> {
    if f.len() < 6 {
        return None;
    }
    let n = |a: usize| -> Option<u8> { num_u32(&f[a..a + 2]).and_then(|v| u8::try_from(v).ok()) };
    Some((n(0)?, n(2)?, n(4)?))
}

/// `ddmm.mmmm` or `dddmm.mmmm` with its hemisphere, to 1e-7 degrees.
fn coordinate(f: &[u8], hemi: &[u8], degree_digits: usize) -> Option<i32> {
    if f.len() < degree_digits + 2 {
        return None;
    }
    let degrees = num_u32(&f[..degree_digits])?;
    // Minutes to 1e-5 (five decimals carried), then to degrees ×1e7:
    // minutes ×1e5 ÷ 60 ×1e2.
    let minutes_e5 = fixed(&f[degree_digits..], 5)?;
    let value = i64::from(degrees) * 10_000_000 + i64::from(minutes_e5) * 100 / 60;
    let value = i32::try_from(value).ok()?;
    match hemi.first() {
        Some(b'N' | b'E') => Some(value),
        Some(b'S' | b'W') => Some(-value),
        _ => None,
    }
}

fn parse_gga(fields: &mut Fields<'_>) -> Result<Gga, Error> {
    let time = fields.next().and_then(time);
    let lat = fields.next().ok_or(Error::Field)?;
    let ns = fields.next().ok_or(Error::Field)?;
    let lon = fields.next().ok_or(Error::Field)?;
    let ew = fields.next().ok_or(Error::Field)?;
    let small = |f: Option<&[u8]>| f.and_then(num_u32).and_then(|v| u8::try_from(v).ok());
    let quality = small(fields.next()).unwrap_or(0);
    let sats = small(fields.next()).unwrap_or(0);
    let hdop_x10 = fields.next().and_then(|f| fixed(f, 1)).and_then(|v| u16::try_from(v).ok());
    let alt_cm = fields.next().and_then(|f| signed_fixed(f, 2));
    Ok(Gga {
        time,
        lat_e7: coordinate(lat, ns, 2),
        lon_e7: coordinate(lon, ew, 3),
        quality,
        sats,
        hdop_x10,
        alt_cm,
    })
}

/// A possibly negative `iii.ff`, scaled.
fn signed_fixed(f: &[u8], decimals: u32) -> Option<i32> {
    let (neg, digits) = match f.first() {
        Some(b'-') => (true, &f[1..]),
        _ => (false, f),
    };
    let v = i32::try_from(fixed(digits, decimals)?).ok()?;
    Some(if neg { -v } else { v })
}

fn parse_rmc(fields: &mut Fields<'_>) -> Result<Rmc, Error> {
    let time = fields.next().and_then(time);
    let valid = fields.next().and_then(|f| f.first().copied()) == Some(b'A');
    let lat = fields.next().ok_or(Error::Field)?;
    let ns = fields.next().ok_or(Error::Field)?;
    let lon = fields.next().ok_or(Error::Field)?;
    let ew = fields.next().ok_or(Error::Field)?;
    let speed_knots_x100 = fields.next().and_then(|f| fixed(f, 2));
    let course_x100 = fields.next().and_then(|f| fixed(f, 2));
    let date = fields.next().and_then(|f| {
        if f.len() < 6 {
            return None;
        }
        let n = |a: usize| num_u32(&f[a..a + 2]);
        let yy = n(4)?;
        // Two-digit years: NMEA predates 2000, and 80 is the usual pivot.
        let year = if yy >= 80 { 1900 + yy } else { 2000 + yy };
        Some((u8::try_from(n(0)?).ok()?, u8::try_from(n(2)?).ok()?, u16::try_from(year).ok()?))
    });
    Ok(Rmc {
        time,
        valid,
        lat_e7: coordinate(lat, ns, 2),
        lon_e7: coordinate(lon, ew, 3),
        speed_knots_x100,
        course_x100,
        date,
    })
}

/// The checksum a sentence body needs, for the host tools and the tests.
#[must_use]
pub fn checksum(body: &[u8]) -> u8 {
    body.iter().fold(0u8, |acc, b| acc ^ b)
}

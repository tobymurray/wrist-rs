//! NMEA 0183 sentences, checksum-verified and decoded to integers without floats or allocation.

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
    /// The fix quality indicator, 0 for no fix.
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
    /// `$--GSV`: satellites in view.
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
    let got = checksum(body);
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

/// The checksum a sentence body needs.
#[must_use]
pub fn checksum(body: &[u8]) -> u8 {
    body.iter().fold(0u8, |acc, b| acc ^ b)
}

/// How long a position stays current with no newer one, so that a missed update leaves a gap
/// rather than the same point again.
pub const FIX_MAX_AGE_MS: u64 = 1200;

/// What the receiver's sentences have said: the last position while it holds, and the
/// satellites.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fix {
    /// The last GGA's fix quality, 0 for none.
    pub quality: u8,
    /// Satellites the last GGA used.
    pub sats: u8,
    /// The last GGA's horizontal dilution of precision, in tenths.
    pub hdop_x10: Option<u16>,
    /// The position and when it came.
    last: Option<((i32, i32), u64)>,
}

impl Fix {
    /// Nothing heard yet.
    pub const NONE: Self = Self { quality: 0, sats: 0, hdop_x10: None, last: None };

    /// `sentence`, arrived at `now_ms`, taken in.
    pub fn note(&mut self, sentence: &Sentence, now_ms: u64) {
        match sentence {
            Sentence::Gga(gga) => {
                self.quality = gga.quality;
                self.sats = gga.sats;
                self.hdop_x10 = gga.hdop_x10;
                self.last = match (gga.quality, gga.lat_e7, gga.lon_e7) {
                    (1.., Some(lat), Some(lon)) => Some(((lat, lon), now_ms)),
                    _ => None,
                };
            }
            Sentence::Rmc(rmc) if !rmc.valid => self.last = None,
            _ => {}
        }
    }

    /// The position at `now_ms`, if one came within [`FIX_MAX_AGE_MS`].
    #[must_use]
    pub fn position(&self, now_ms: u64) -> Option<(i32, i32)> {
        self.current(now_ms).map(|(position, _)| position)
    }

    /// The position at `now_ms` and when it came.
    fn current(&self, now_ms: u64) -> Option<((i32, i32), u64)> {
        self.last.filter(|&(_, at)| now_ms.saturating_sub(at) <= FIX_MAX_AGE_MS)
    }
}

/// What [`Taker::take`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// A position not taken before.
    New((i32, i32)),
    /// Only the position taken last time: the receiver missed an update.
    Again,
    /// No current position.
    Nothing,
}

impl Taken {
    /// The position to record, if any.
    #[must_use]
    pub const fn position(self) -> Option<(i32, i32)> {
        match self {
            Self::New(position) => Some(position),
            Self::Again | Self::Nothing => None,
        }
    }
}

/// Takes each position a [`Fix`] holds once, so that a missed update is a gap and never the
/// same point again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Taker {
    taken: Option<u64>,
}

impl Taker {
    /// `fix`'s position at `now_ms`, unless it was taken already.
    pub fn take(&mut self, fix: &Fix, now_ms: u64) -> Taken {
        match fix.current(now_ms) {
            None => Taken::Nothing,
            Some((_, at)) if self.taken == Some(at) => Taken::Again,
            Some((position, at)) => {
                self.taken = Some(at);
                Taken::New(position)
            }
        }
    }
}

/// The longest line [`Lines`] keeps.
pub const LINE_MAX: usize = 128;

/// Bytes from the receiver, cut into lines; a line longer than [`LINE_MAX`] is dropped whole.
#[derive(Clone, Copy, Debug)]
pub struct Lines {
    line: [u8; LINE_MAX],
    len: usize,
    overflow: bool,
}

impl Default for Lines {
    fn default() -> Self {
        Self { line: [0; LINE_MAX], len: 0, overflow: false }
    }
}

impl Lines {
    /// `byte` taken in: the line it ends, if it ends one that is neither empty nor too long.
    pub fn push(&mut self, byte: u8) -> Option<&[u8]> {
        if byte == b'\n' {
            let len = core::mem::take(&mut self.len);
            let whole = !core::mem::take(&mut self.overflow) && len != 0;
            return whole.then(|| self.line.get(..len)).flatten();
        }
        match self.line.get_mut(self.len) {
            Some(slot) => {
                *slot = byte;
                self.len = self.len.saturating_add(1);
            }
            None => self.overflow = true,
        }
        None
    }
}

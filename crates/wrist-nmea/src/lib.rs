//! NMEA 0183 sentences, checksum-verified and decoded to integers without floats or allocation.

#![no_std]

use core::fmt;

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

impl Gga {
    /// Its position, if it has a fix.
    #[must_use]
    pub const fn position(&self) -> Option<(i32, i32)> {
        match (self.quality, self.lat_e7, self.lon_e7) {
            (1.., Some(lat), Some(lon)) => Some((lat, lon)),
            _ => None,
        }
    }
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
    /// `$PAIR010`: the receiver asks for aiding.
    Wants(Want),
    /// `$PAIR001`: the receiver's answer to a command, 0 for done.
    Ack {
        command: u16,
        result: u8,
    },
    /// Anything else that verified; its talker and kind.
    Other {
        talker: [u8; 2],
        kind: [u8; 3],
    },
}

/// Aiding the receiver asks for at power-on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Time,
    Location,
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
    if let Some(pair) = body.strip_prefix(b"PAIR") {
        if let Some(sentence) = parse_pair(pair)? {
            return Ok(sentence);
        }
    }
    let talker = [body[0], body[1]];
    let kind = [body[2], body[3], body[4]];
    let mut fields = Fields::new(&body[5..]);
    match &kind {
        b"GGA" => Ok(Sentence::Gga(parse_gga(&mut fields)?)),
        b"RMC" => Ok(Sentence::Rmc(parse_rmc(&mut fields)?)),
        _ => Ok(Sentence::Other { talker, kind }),
    }
}

/// The Airoha `PAIR` sentences the watch acts on, after `PAIR`; `None` for any other.
fn parse_pair(pair: &[u8]) -> Result<Option<Sentence>, Error> {
    let (Some(id), rest) = (pair.get(..3), pair.get(3..).unwrap_or_default()) else { return Ok(None) };
    let mut fields = Fields::new(rest);
    let mut number = || fields.next().and_then(num_u32).ok_or(Error::Field);
    Ok(match id {
        b"010" => match number() {
            Ok(1) => Some(Sentence::Wants(Want::Time)),
            Ok(2) => Some(Sentence::Wants(Want::Location)),
            _ => None,
        },
        b"001" => {
            let command = u16::try_from(number()?).map_err(|_| Error::Field)?;
            let result = u8::try_from(number()?).map_err(|_| Error::Field)?;
            Some(Sentence::Ack { command, result })
        }
        _ => None,
    })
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

/// The standard sentences, as `$PAIR062` numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gga = 0,
    Gll = 1,
    Gsa = 2,
    Gsv = 3,
    Rmc = 4,
    Vtg = 5,
    Zda = 6,
}

impl Kind {
    pub const ALL: [Self; 7] = [Self::Gga, Self::Gll, Self::Gsa, Self::Gsv, Self::Rmc, Self::Vtg, Self::Zda];

    /// The sentences [`Fix`] does not read.
    pub const UNREAD: [Self; Self::ALL.len() - Fix::READS.len()] = {
        let mut unread = [Self::Gga; Self::ALL.len() - Fix::READS.len()];
        let (mut i, mut n) = (0, 0);
        while i < Self::ALL.len() {
            let mut r = 0;
            while r < Fix::READS.len() && Fix::READS[r] as u8 != Self::ALL[i] as u8 {
                r += 1;
            }
            if r == Fix::READS.len() {
                unread[n] = Self::ALL[i];
                n += 1;
            }
            i += 1;
        }
        unread
    };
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
    /// When the first position came.
    first_at: Option<u64>,
    /// When the last position came, kept once the fix is lost.
    fixed_at: Option<u64>,
}

impl Fix {
    /// Nothing heard yet.
    pub const NONE: Self = Self { quality: 0, sats: 0, hdop_x10: None, last: None, first_at: None, fixed_at: None };

    /// The sentences [`Fix::note`] reads.
    pub const READS: [Kind; 2] = [Kind::Gga, Kind::Rmc];

    /// `sentence`, arrived at `now_ms`, taken in.
    pub fn note(&mut self, sentence: &Sentence, now_ms: u64) {
        match sentence {
            Sentence::Gga(gga) => {
                self.quality = gga.quality;
                self.sats = gga.sats;
                self.hdop_x10 = gga.hdop_x10;
                self.last = gga.position().map(|position| (position, now_ms));
                self.fixed_at = self.last.map_or(self.fixed_at, |(_, at)| Some(at));
                self.first_at = self.first_at.or(self.fixed_at);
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

    /// When the first position came, current or not.
    #[must_use]
    pub const fn first_at(&self) -> Option<u64> {
        self.first_at
    }

    /// When the last position came, current or not.
    #[must_use]
    pub const fn fixed_at(&self) -> Option<u64> {
        self.fixed_at
    }

    /// When the last position came, until a sentence says there is none.
    #[must_use]
    pub fn last_at(&self) -> Option<u64> {
        self.last.map(|(_, at)| at)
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

/// `$PAIR` command numbers: those [`Command`] sends, and the one [`Aiding`] waits on.
pub mod pair {
    /// Powers the receiver's GNSS on; its acknowledgement says the receiver takes aiding.
    pub const POWER_ON: u16 = 2;
    pub const POWER_OFF: u16 = 3;
    pub const HOT_START: u16 = 4;
    /// The weakest signal used.
    pub const SIGNAL: u16 = 58;
    /// 1 for L1 and L5, 0 for L1 alone.
    pub const DUAL_BAND: u16 = 104;
    /// 1 keeps the receiver out of its own sleep.
    pub const SLEEP_LOCK: u16 = 382;
    pub const RATE: u16 = 62;
    /// The lowest satellite used.
    pub const HORIZON: u16 = 72;
    /// What the receiver takes the wearer to be doing.
    pub const MOVEMENT: u16 = 80;
    /// Those a setting sends, whose every answer is told.
    pub const SET: [u16; 3] = [SIGNAL, HORIZON, MOVEMENT];
    pub const TIME: u16 = 590;
    pub const LOCATION: u16 = 600;
}

/// `$PAIR001`'s result while the receiver is still carrying the command out.
const PROCESSING: u8 = 1;

impl Want {
    /// Every request, in the order [`Aiding::due`] answers them.
    pub const ALL: [Self; 2] = [Self::Time, Self::Location];

    /// The command that answers it.
    #[must_use]
    pub const fn command(self) -> u16 {
        match self {
            Self::Time => pair::TIME,
            Self::Location => pair::LOCATION,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Off,
    /// On, with the sentences not read still to turn off.
    On,
    /// Those sentences turned off, the acknowledgements still to come, and whether all so far
    /// were done.
    Trimmed { waiting: usize, ok: bool },
}

/// A step of [`Aiding`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Turn off each of [`Kind::UNREAD`].
    Trim,
    Aid(Want),
}

/// What [`Aiding::note`] finds worth telling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// A command's acknowledgement: a failure, or how the receiver took aiding or a setting.
    Answer { command: u16, result: u8 },
    /// Every sentence not read is off.
    Trimmed,
}

/// What the receiver is sent once it says it is on: the sentences the watch does not read
/// turned off, then the aiding it asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aiding {
    stage: Stage,
    /// Asked for and not sent yet, in [`Want::ALL`]'s order.
    pending: [bool; Want::ALL.len()],
}

impl Aiding {
    /// `sentence` taken in, and what it says worth telling.
    pub fn note(&mut self, sentence: &Sentence) -> Option<Told> {
        let (command, result) = match *sentence {
            Sentence::Wants(want) => {
                self.pending[want as usize] = true;
                return None;
            }
            Sentence::Ack { command, result } if result != PROCESSING => (command, result),
            _ => return None,
        };
        match (command, &mut self.stage) {
            (pair::POWER_ON, stage @ Stage::Off) if result == 0 => *stage = Stage::On,
            (pair::RATE, Stage::Trimmed { waiting: waiting @ 1.., ok }) => {
                *waiting -= 1;
                *ok &= result == 0;
                if *waiting == 0 && *ok {
                    return Some(Told::Trimmed);
                }
            }
            _ => {}
        }
        (result != 0 || Want::ALL.iter().any(|w| w.command() == command) || pair::SET.contains(&command)).then_some(Told::Answer { command, result })
    }

    /// The next step to take now, once each.
    pub fn due(&mut self) -> Option<Due> {
        match self.stage {
            Stage::Off => None,
            Stage::On => {
                self.stage = Stage::Trimmed { waiting: Kind::UNREAD.len(), ok: true };
                Some(Due::Trim)
            }
            Stage::Trimmed { .. } => {
                let i = self.pending.iter().position(|&p| p)?;
                self.pending[i] = false;
                Some(Due::Aid(Want::ALL[i]))
            }
        }
    }
}

/// A command of a [`Startup`]'s setup, and how long its acknowledgement is waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub command: u16,
    pub value: Option<u8>,
    pub wait_ms: u64,
}

/// How long the receiver's own acknowledgement of its power-on is waited for, as stock's
/// `AirohaBase::powerOn` does.
pub const POWER_ON_WAIT_MS: u64 = 1000;

/// Stock's single-band setup (`GpsAiroha::enable`), with the waits of `AirohaAG3335M.cpp`, keeping
/// the sleep lock, since a receiver asleep on L1 takes no command.
pub const L1_ONLY: [Step; 5] = [
    Step { command: pair::SLEEP_LOCK, value: Some(1), wait_ms: 500 },
    Step { command: pair::POWER_OFF, value: None, wait_ms: 1000 },
    Step { command: pair::DUAL_BAND, value: Some(0), wait_ms: 500 },
    Step { command: pair::POWER_ON, value: None, wait_ms: 1000 },
    Step { command: pair::HOT_START, value: None, wait_ms: 5000 },
];

/// The band set while the receiver runs: its GNSS off, the band, and on again.
const fn switch(dual: bool) -> [Step; 4] {
    [
        Step { command: pair::SLEEP_LOCK, value: Some(1), wait_ms: 500 },
        Step { command: pair::POWER_OFF, value: None, wait_ms: 1000 },
        Step { command: pair::DUAL_BAND, value: Some(dual as u8), wait_ms: 500 },
        Step { command: pair::POWER_ON, value: None, wait_ms: 3000 },
    ]
}

const TO_L1: [Step; 4] = switch(false);
const TO_DUAL: [Step; 4] = switch(true);

/// What [`Startup::note`] finds worth telling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// The acknowledgement the setup waited for, or the band command's however late; `sent` false
    /// for the receiver's own at power-on.
    Answered { command: u16, result: u8, sent: bool },
    /// What the aiding found worth telling.
    Told(Told),
}

/// What [`Startup::next`] has the watch do or tell now.
#[derive(Clone, Copy, Debug)]
pub enum Next {
    /// The setup's wait ran out with no acknowledgement.
    GaveUp { command: u16, sent: bool },
    /// The setup's next command to send.
    Send(Command),
    /// Every command of a setup sent and answered or given up on.
    SetupDone,
    /// The settings to send: after the trim, a switch, or [`Startup::retune`].
    Tune,
    /// The trim or aiding to send.
    Due(Due),
}

/// The acknowledgement a setup waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wait {
    command: u16,
    sent: bool,
    until_ms: u64,
}

/// What the receiver is sent once it says it is on: a setup's commands one at a time, each after
/// the last one's acknowledgement or its wait running out, then the trim and the aiding, and a
/// switch's commands whenever another band is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "each is one fact the start-up keeps between steps")]
pub struct Startup {
    steps: &'static [Step],
    next: usize,
    waiting: Option<Wait>,
    told_done: bool,
    dual_band: bool,
    /// The band command sent and not yet answered, whose answer counts however late it comes.
    band_sent: Option<u8>,
    /// Whether L1 and L5 are wanted, and whether that band has been tried: one that failed waits
    /// for the other to be asked for.
    wanted: bool,
    tried: bool,
    /// Whether the steps under way, or last sent, set L1 and L5.
    steps_dual: bool,
    /// The settings are due once nothing is being sent.
    tune: bool,
    aiding: Aiding,
}

impl Startup {
    /// Powered on at `now_ms` for L1 and L5, or L1 alone: for L1 the receiver's acknowledgement
    /// first, then [`L1_ONLY`].
    #[must_use]
    pub const fn new(dual: bool, now_ms: u64) -> Self {
        let steps: &'static [Step] = if dual { &[] } else { &L1_ONLY };
        let waiting = if steps.is_empty() {
            None
        } else {
            Some(Wait { command: pair::POWER_ON, sent: false, until_ms: now_ms.saturating_add(POWER_ON_WAIT_MS) })
        };
        let aiding = Aiding { stage: Stage::Off, pending: [false; Want::ALL.len()] };
        Self {
            steps,
            next: 0,
            waiting,
            told_done: steps.is_empty(),
            dual_band: true,
            band_sent: None,
            wanted: dual,
            tried: true,
            steps_dual: dual,
            tune: false,
            aiding,
        }
    }

    /// Asks for L1 and L5, or L1 alone, set once the receiver has said it is on and nothing else
    /// is being sent.
    pub fn want(&mut self, dual: bool) {
        if dual != self.wanted {
            self.wanted = dual;
            self.tried = false;
        }
    }

    /// Asks for the settings to be sent again, once nothing else is being sent.
    pub fn retune(&mut self) {
        self.tune = true;
    }

    /// `sentence` taken in: an acknowledgement the setup waits on is the setup's, and anything
    /// else is the aiding's to tell.
    pub fn note(&mut self, sentence: &Sentence) -> Option<Note> {
        let told = self.aiding.note(sentence);
        if let Sentence::Ack { command, result } = *sentence {
            let band = if command == pair::DUAL_BAND && result != PROCESSING { self.band_sent.take() } else { None };
            if let Some(value) = band.filter(|_| result == 0) {
                self.dual_band = value != 0;
            }
            if let Some(wait) = self.waiting.filter(|w| w.command == command && result != PROCESSING) {
                self.waiting = None;
                return Some(Note::Answered { command, result, sent: wait.sent });
            }
            if band.is_some() {
                return Some(Note::Answered { command, result, sent: true });
            }
        }
        told.map(Note::Told)
    }

    /// The next thing to do or tell at `now_ms`, once each: nothing while the setup waits, the
    /// trim and aiding only once it is done.
    pub fn next(&mut self, now_ms: u64) -> Option<Next> {
        if let Some(wait) = self.waiting {
            if now_ms < wait.until_ms {
                return None;
            }
            self.waiting = None;
            return Some(Next::GaveUp { command: wait.command, sent: wait.sent });
        }
        if let Some(step) = self.steps.get(self.next) {
            self.next += 1;
            if step.command == pair::DUAL_BAND {
                self.band_sent = step.value;
            }
            self.waiting = Some(Wait { command: step.command, sent: true, until_ms: now_ms.saturating_add(step.wait_ms) });
            return Some(Next::Send(match step.value {
                Some(v) => Command::new(step.command, format_args!(",{v}")),
                None => Command::new(step.command, format_args!("")),
            }));
        }
        if !self.told_done {
            self.told_done = true;
            return Some(Next::SetupDone);
        }
        if self.wanted != self.dual_band && !self.tried && !matches!(self.aiding.stage, Stage::Off) {
            self.tried = true;
            self.steps_dual = self.wanted;
            self.steps = if self.wanted { &TO_DUAL } else { &TO_L1 };
            self.next = 0;
            self.told_done = false;
            self.aiding.stage = Stage::On;
            return self.next(now_ms);
        }
        if self.tune && matches!(self.aiding.stage, Stage::Trimmed { .. }) {
            self.tune = false;
            return Some(Next::Tune);
        }
        let due = self.aiding.due();
        if due == Some(Due::Trim) {
            self.tune = true;
        }
        due.map(Next::Due)
    }

    /// Whether the steps under way, or last sent, set L1 and L5.
    #[must_use]
    pub const fn steps_dual_band(&self) -> bool {
        self.steps_dual
    }

    /// When the setup's wait runs out.
    #[must_use]
    pub fn until_ms(&self) -> Option<u64> {
        self.waiting.map(|w| w.until_ms)
    }

    /// Whether the receiver tracks L1 and L5: as it does at power-on, then as the last `PAIR104`
    /// acknowledged 0 set.
    #[must_use]
    pub const fn dual_band(&self) -> bool {
        self.dual_band
    }
}

/// A position in 1e-7 degrees, written in decimal degrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Degrees(pub i32);

impl fmt::Display for Degrees {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let a = self.0.unsigned_abs();
        write!(f, "{sign}{}.{:07}", a / 10_000_000, a % 10_000_000)
    }
}

/// The longest command [`Command`] builds.
pub const COMMAND_MAX: usize = 96;

/// A `$PAIR` command to the receiver, checksummed and ended.
#[derive(Clone, Copy, Debug)]
pub struct Command {
    buf: [u8; COMMAND_MAX],
    len: usize,
}

impl fmt::Write for Command {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        self.buf.get_mut(self.len..end).ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }

    /// Only ever a fill digit or space, so ASCII alone.
    fn write_char(&mut self, c: char) -> fmt::Result {
        let byte = u8::try_from(c).ok().filter(u8::is_ascii).ok_or(fmt::Error)?;
        *self.buf.get_mut(self.len).ok_or(fmt::Error)? = byte;
        self.len += 1;
        Ok(())
    }
}

impl Command {
    /// `$PAIR<id>` with `fields` after it, checksummed and ended.
    fn new(id: u16, fields: fmt::Arguments<'_>) -> Self {
        use fmt::Write as _;
        let mut c = Self { buf: [0; COMMAND_MAX], len: 0 };
        let _ = write!(c, "$PAIR{id:03}{fields}");
        let sum = checksum(c.buf.get(1..c.len).unwrap_or_default());
        let _ = write!(c, "*{sum:02X}\r\n");
        c
    }

    /// `$PAIR062`: sentences of `kind` once every `every` fixes, 0 for never.
    #[must_use]
    pub fn rate(kind: Kind, every: u8) -> Self {
        Self::new(pair::RATE, format_args!(",{},{every}", kind as u8))
    }

    /// `$PAIR058`: satellites weaker than `db` are not used, from 9 to 37.
    #[must_use]
    pub fn signal(db: u8) -> Self {
        Self::new(pair::SIGNAL, format_args!(",{}", db.clamp(9, 37)))
    }

    /// `$PAIR072`: satellites lower than `degrees` above the horizon are not used.
    #[must_use]
    pub fn horizon(degrees: u8) -> Self {
        Self::new(pair::HORIZON, format_args!(",{}", degrees.min(90)))
    }

    /// `$PAIR080`: the navigation mode, 0 for any movement and 1 for a run or a walk.
    #[must_use]
    pub fn movement(mode: u8) -> Self {
        Self::new(pair::MOVEMENT, format_args!(",{mode}"))
    }

    /// `$PAIR590`: the UTC date and time, `(year, month, day, hour, minute, second)`.
    #[must_use]
    pub fn time(utc: (u16, u8, u8, u8, u8, u8)) -> Self {
        let (year, month, day, hour, minute, second) = utc;
        Self::new(pair::TIME, format_args!(",{year:04},{month:02},{day:02},{hour:02},{minute:02},{second:02}"))
    }

    /// `$PAIR600`: a reference position in 1e-7 degrees, `accuracy_m` either way, height unknown.
    #[must_use]
    pub fn location(lat_e7: i32, lon_e7: i32, accuracy_m: u32) -> Self {
        let (lat, lon, a) = (Degrees(lat_e7), Degrees(lon_e7), accuracy_m);
        Self::new(pair::LOCATION, format_args!(",{lat},{lon},0.0,{a}.0,{a}.0,0,{a}.0"))
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or_default()
    }
}

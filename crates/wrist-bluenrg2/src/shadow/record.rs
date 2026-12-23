//! The flight recorder: every input the shadow takes, as `ble-trace` writes it, kept in a RAM
//! ring on every image and read back as `[trace]` lines the replay reads.

use core::fmt::{self, Write};

use wrist_ble::policy::engine;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, ScanGoal, Want, MAX_PERIPHERALS};
use wrist_ble::policy::phone::MAX_PHONES;
use wrist_ble::policy::profile::{self, Kind, Machine};
use wrist_ble::{AddrKind, BdAddr, ConnHandle, Millis, PeerAddr, ScanDuty, SixDigits};

/// The most of a record's bytes kept; the rest is only counted.
pub const KEPT: usize = 40;

/// The longest line [`Record::write`] or [`DumpEnd::write`] writes, with its `\r\n`.
pub const LINE_MAX: usize = 176;

/// The bytes kept of a console notification: its command's header, link and handles. The core
/// reads no more of it, and the console's own traffic would otherwise fill the ring.
pub const NOTIFY_KEPT: usize = 10;

/// A record's header: its length, its time in ms, its kind, and its bytes before cutting.
const HEADER: usize = 1 + 8 + 1 + 2;

/// What a record's bytes are, which its kind says ([`RECORDS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// A packet to or from the chip, in the chip's own format.
    Chip,
    /// No bytes: the kind says it all.
    Empty,
    /// [`encode_flag`].
    Flag,
    /// [`encode_timing`].
    Timing,
    /// [`encode_interval`].
    Interval,
    /// [`encode_answer`].
    Answer,
    /// [`encode_passkey`].
    Passkey,
    /// [`encode_link`].
    Link,
    /// [`encode_bonds`].
    Bonds,
    /// [`encode_slot`].
    Slot,
    /// [`encode_gap`].
    Gap,
    /// [`encode_goals`].
    Goals,
    /// A snapshot as [`super::trace::encode`] writes it; a [`SNAPSHOT`] with none failed.
    Snapshot,
    /// The core's own record of a phone's link, a peripheral's or its pairing window, which only
    /// the core reads back.
    Core,
}

/// Each kind of record, named once with its codec: a kind has no other way to be named.
macro_rules! records {
    ($($(#[$doc:meta])* $name:ident = $kind:literal => $codec:ident,)*) => {
        $($(#[$doc])* pub const $name: u8 = $kind;)*

        /// Every kind of record and what its bytes are: the recorder keeps no other kind, and the
        /// replay reads each by its codec.
        pub const RECORDS: [(u8, Codec); [$($kind),*].len()] = [$(($kind, Codec::$codec)),*];
    };
}

records! {
    /// A command to the chip, an event from it, its reset and the boot that reset asked for,
    /// whether the core drives, a lost read, a snapshot, as `ble-trace` names them.
    COMMAND = b'c' => Chip,
    EVENT = b'e' => Chip,
    RESET = b'r' => Empty,
    BOOT = b'b' => Chip,
    MODE = b'm' => Flag,
    LOST = b'l' => Empty,
    SNAPSHOT = b's' => Snapshot,
    /// The core's goals, its timing, the radio on or off, the comparison's answer, the driver's
    /// passkey, `ble interval now`, `ble disconnect`, and a link's pairing refused.
    GOALS = b'G' => Goals,
    TIMING = b'g' => Timing,
    RADIO = b'o' => Flag,
    ANSWER = b'a' => Answer,
    PASSKEY = b'k' => Passkey,
    INTERVAL_NOW = b'i' => Interval,
    DISCONNECT = b'd' => Empty,
    REFUSE = b'n' => Link,
    /// The core's whitelist and pairing window ([`wrist_ble::policy::engine::Core::pairing_record`]),
    /// and how many bonds the driver read the chip keeps.
    PAIRING = b'w' => Core,
    BONDS = b'B' => Bonds,
    /// Records the ring refused while a dump read it: the core's inputs are not whole across it.
    GAP = b'x' => Gap,
    /// The driver's bring-up stopped short, and the user's ask for the radio again after a fault.
    START_FAILED = b'f' => Empty,
    RETRY = b'y' => Empty,
    /// The user asked to try a stopped peripheral again.
    PEER_RETRY = b'p' => Slot,
    /// `ble selftest` or a probe takes the chip or gives it back: [`crate::shadow::Shadow::testing`].
    SELFTEST = b't' => Flag,
    /// The core's own view of the chip, and of each slot's phone link
    /// ([`wrist_ble::policy::engine::Core::phone_record`]), each as it changes.
    VIEW = b'v' => Snapshot,
    PHONE_0 = b'P' => Core,
    PHONE_1 = b'Q' => Core,
    /// Each slot's wanted peripheral's link ([`wrist_ble::policy::engine::Core::central_record`]).
    CENTRAL_0 = b'C' => Core,
    CENTRAL_1 = b'D' => Core,
    CENTRAL_2 = b'E' => Core,
}

/// Each phone slot's link record.
pub const PHONES: [u8; MAX_PHONES] = [PHONE_0, PHONE_1];
/// Each peripheral slot's link record.
pub const CENTRALS: [u8; MAX_PERIPHERALS] = [CENTRAL_0, CENTRAL_1, CENTRAL_2];

/// What the bytes of a record of `kind` are; `None` for a kind no record has.
#[must_use]
pub fn codec(kind: u8) -> Option<Codec> {
    RECORDS.iter().find(|&&(k, _)| k == kind).map(|&(_, c)| c)
}

/// Whether `bytes` are a record of `kind` as its codec writes it, and a record of the core's own
/// as the core writes it, whatever it holds; a packet of the chip's is the chip's to read.
#[must_use]
pub fn reads(kind: u8, bytes: &[u8]) -> bool {
    let Some(codec) = codec(kind) else { return false };
    match codec {
        Codec::Chip => true,
        Codec::Empty => decode_empty(bytes).is_some(),
        Codec::Flag => decode_flag(bytes).is_some(),
        Codec::Timing => decode_timing(bytes).is_some(),
        Codec::Interval => decode_interval(bytes).is_some(),
        Codec::Answer => decode_answer(bytes).is_some(),
        Codec::Passkey => decode_passkey(bytes).is_some(),
        Codec::Link => decode_link(bytes).is_some(),
        Codec::Bonds => decode_bonds(bytes).is_some(),
        Codec::Slot => decode_slot(bytes).is_some(),
        Codec::Gap => decode_gap(bytes).is_some(),
        Codec::Goals => decode_goals(bytes).is_some(),
        Codec::Snapshot => (bytes.is_empty() && kind == SNAPSHOT) || super::trace::decode(wrist_ble::Instant(0), bytes).is_some(),
        Codec::Core if PHONES.contains(&kind) => engine::phone_record_reads(bytes),
        Codec::Core if CENTRALS.contains(&kind) => engine::central_record_reads(bytes),
        Codec::Core => engine::pairing_record_reads(bytes),
    }
}

/// Where a record's line comes from, which the line's last word says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The live mirror's, unmarked.
    Live,
    /// A [`Dump`]'s, of a record the live mirror may have carried before.
    Dump,
    /// A [`Dump`]'s checkpoint, standing for records lost before it.
    Checkpoint,
}

impl Mark {
    /// The word a line so marked ends with.
    #[must_use]
    pub const fn word(self) -> Option<&'static str> {
        match self {
            Self::Live => None,
            Self::Dump => Some("dump"),
            Self::Checkpoint => Some("checkpoint"),
        }
    }

    /// The mark a line's last word is.
    #[must_use]
    pub fn of(word: &str) -> Self {
        [Self::Dump, Self::Checkpoint].into_iter().find(|m| m.word() == Some(word)).unwrap_or(Self::Live)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub ms: u64,
    pub kind: u8,
    /// The bytes' length before they were cut to [`KEPT`].
    pub total: u16,
    bytes: [u8; KEPT],
    kept: u8,
    mark: Mark,
}

impl Record {
    /// `bytes` at `ms`, of which only the first `keep` are kept.
    #[must_use]
    pub fn new(ms: u64, kind: u8, bytes: &[u8], keep: usize) -> Self {
        let kept = bytes.len().min(keep).min(KEPT);
        let mut b = [0; KEPT];
        b[..kept].copy_from_slice(&bytes[..kept]);
        let total = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        Self { ms, kind, total, bytes: b, kept: u8::try_from(kept).unwrap_or(0), mark: Mark::Live }
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.kept)]
    }

    #[must_use]
    pub fn mark(&self) -> Mark {
        self.mark
    }

    /// Whether bytes were cut from it.
    #[must_use]
    pub fn cut(&self) -> bool {
        usize::from(self.total) > self.bytes().len()
    }

    /// The same record with `bytes` for its own, as many again cut from them as were from its own.
    #[must_use]
    pub fn with_bytes(self, bytes: &[u8]) -> Self {
        let rest = self.total - u16::from(self.kept);
        let total = u16::try_from(bytes.len()).unwrap_or(u16::MAX).saturating_add(rest);
        Self { total, mark: self.mark, ..Self::new(self.ms, self.kind, bytes, KEPT) }
    }

    /// `[trace] <ms> <kind> <hex>[ +<bytes not kept>][ dump| checkpoint]`, without the line's end.
    ///
    /// # Errors
    ///
    /// Only those of `w`.
    pub fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        write!(w, "[trace] {} {}", self.ms, char::from(self.kind))?;
        if !self.bytes().is_empty() {
            w.write_char(' ')?;
        }
        for b in self.bytes() {
            write!(w, "{b:02X}")?;
        }
        let rest = usize::from(self.total) - self.bytes().len();
        if rest > 0 {
            write!(w, " +{rest}")?;
        }
        if let Some(mark) = self.mark.word() {
            write!(w, " {mark}")?;
        }
        Ok(())
    }

    /// The record [`Self::write`] wrote as `line`, whatever text follows its bytes and their
    /// count; `None` if `line` is not one.
    #[must_use]
    pub fn read(line: &str) -> Option<Self> {
        let rest = line.trim().strip_prefix("[trace] ")?;
        let mut words = rest.split_whitespace();
        let ms = words.next()?.parse().ok()?;
        let &[kind] = words.next()?.as_bytes() else { return None };
        let mark = rest.split_whitespace().next_back().map_or(Mark::Live, Mark::of);
        let mut words = words.peekable();
        let mut bytes = [0; KEPT];
        let mut kept = 0;
        if let Some(hex) = words.next_if(|w| !w.starts_with('+') && Some(*w) != mark.word()) {
            if hex.len() % 2 != 0 || hex.len() > 2 * KEPT || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            for (b, pair) in bytes.iter_mut().zip(hex.as_bytes().chunks(2)) {
                *b = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
            }
            kept = hex.len() / 2;
        }
        let cut = match words.next_if(|w| w.starts_with('+')) {
            Some(w) => w[1..].parse::<u16>().ok()?,
            None => 0,
        };
        let kept = u8::try_from(kept).ok()?;
        Some(Self { ms, kind, total: u16::from(kept).checked_add(cut)?, bytes, kept, mark })
    }
}

/// What [`Ring::next`] finds at a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Record(Record, u64),
    /// The position was overwritten; the oldest record kept starts here.
    Lost(u64),
    End,
}

/// The kinds whose latest record stands for every one before it, in the order a checkpoint
/// writes them: the core's goals, a selftest, the core's view of the chip, of each phone's
/// link and of each peripheral's, one for each slot, then the bonds, and the whitelist and pairing
/// window kept against them.
pub const FOLDED: [u8; 5 + MAX_PHONES + MAX_PERIPHERALS] = [GOALS, SELFTEST, VIEW, PHONES[0], PHONES[1], CENTRALS[0], CENTRALS[1], CENTRALS[2], BONDS, PAIRING];

/// What records left of each [`FOLDED`] kind, as the shadow takes them; all zero when empty, so a
/// ring holding one takes no flash.
#[derive(Clone, Copy)]
struct State([Latest; FOLDED.len()]);

/// A kind's latest bytes.
#[derive(Clone, Copy)]
struct Latest {
    bytes: [u8; KEPT],
    /// One more than their length; none while 0.
    len: u8,
}

impl Latest {
    const NONE: Self = Self { bytes: [0; KEPT], len: 0 };
}

/// The parts of a [`State`] a kind's records set, one bit for each of [`FOLDED`].
fn part(kind: u8) -> u16 {
    FOLDED.iter().position(|&k| k == kind).map_or(0, |i| 1 << i)
}

/// The parts of the core's view: the chip's and the links', each read against the others.
const VIEW_PARTS: u16 = 0b00_1111_1100;
const _: () = assert!(FOLDED[2] == VIEW && FOLDED[7] == CENTRALS[2] && FOLDED.len() == 10);

impl State {
    const NONE: Self = Self([Latest::NONE; FOLDED.len()]);

    fn take(&mut self, kind: u8, bytes: &[u8]) {
        if let Some(latest) = FOLDED.iter().position(|&k| k == kind).and_then(|i| self.0.get_mut(i)) {
            latest.bytes[..bytes.len()].copy_from_slice(bytes);
            latest.len = u8::try_from(bytes.len() + 1).unwrap_or(0);
        }
    }

    /// Only the parts ([`part`]) in `parts`.
    fn only(mut self, parts: u16) -> Self {
        for (i, latest) in self.0.iter_mut().enumerate() {
            if parts & (1 << i) == 0 {
                latest.len = 0;
            }
        }
        self
    }

    /// The next of its records at `ms`, taken from it, in [`FOLDED`]'s order.
    fn pop(&mut self, ms: u64) -> Option<Record> {
        let (latest, &kind) = self.0.iter_mut().zip(&FOLDED).find(|(l, _)| l.len > 0)?;
        let len = usize::from(core::mem::take(&mut latest.len)) - 1;
        Some(Record::new(ms, kind, &latest.bytes[..len], KEPT))
    }
}

/// The newest records that fit in `N` bytes, each at its byte position from boot.
pub struct Ring<const N: usize> {
    buf: [u8; N],
    start: u64,
    end: u64,
    /// Held while a reader goes through it: a record that would push out an older one, and every
    /// one after it, is not kept, and counted.
    held: bool,
    refused: u32,
    /// What the records pushed out left, for a reader that starts after them.
    checkpoint: State,
    /// What every record so far left, refused ones too.
    latest: State,
    /// The parts of a [`State`] ([`part`]) records refused while held set.
    refused_parts: u16,
    /// The latest record's time.
    last: u64,
}

impl<const N: usize> Ring<N> {
    #[allow(clippy::large_stack_arrays)]
    pub const NEW: Self = Self { buf: [0; N], start: 0, end: 0, held: false, refused: 0, checkpoint: State::NONE, latest: State::NONE, refused_parts: 0, last: 0 };

    /// Hold the records kept, for a reader going through them.
    pub fn hold(&mut self) {
        self.held = true;
    }

    /// Let the records go again at `ms`, writing a [`GAP`] record and what the records refused left
    /// of each [`FOLDED`] kind; how many were refused.
    pub fn release(&mut self, ms: u64) -> u32 {
        self.held = false;
        let refused = core::mem::take(&mut self.refused);
        let mut parts = core::mem::take(&mut self.refused_parts);
        // The links are read against the view, so none goes without the others.
        if parts & VIEW_PARTS != 0 {
            parts |= VIEW_PARTS;
        }
        if refused > 0 {
            self.push(ms, GAP, &encode_gap(refused));
            let mut left = self.latest.only(parts);
            while let Some(r) = left.pop(ms) {
                self.push(ms, r.kind, r.bytes());
            }
        }
        refused
    }

    /// Where the next record will be written.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.end
    }

    /// The latest record's time, refused or not.
    #[must_use]
    pub fn latest(&self) -> u64 {
        self.last
    }

    /// One record at `ms`, dropping the oldest to make room, its bytes cut as [`kept`] says: the
    /// record as kept, also when a held ring refused it; `None` for a kind not in [`RECORDS`],
    /// which would end every read at it.
    #[allow(clippy::cast_possible_truncation)]
    pub fn push(&mut self, ms: u64, kind: u8, bytes: &[u8]) -> Option<Record> {
        codec(kind)?;
        self.last = ms;
        let record = Record::new(ms, kind, bytes, kept(kind, bytes));
        let kept = record.bytes();
        self.latest.take(kind, kept);
        let len = HEADER + kept.len();
        if self.held && (self.refused > 0 || self.end + len as u64 - self.start > N as u64) {
            self.refused += 1;
            self.refused_parts |= part(kind);
            return Some(record);
        }
        // Bounded by the ring's size, so a corrupt length cannot hold the task.
        for _ in 0..N {
            if self.end + len as u64 - self.start <= N as u64 {
                break;
            }
            if let Next::Record(r, _) = self.next(self.start) {
                self.checkpoint.take(r.kind, r.bytes());
            }
            self.start += u64::from(self.byte(self.start)).max(1);
        }
        let mut header = [0; HEADER];
        header[0] = len as u8;
        header[1..9].copy_from_slice(&ms.to_le_bytes());
        header[9] = kind;
        header[10..12].copy_from_slice(&record.total.to_le_bytes());
        for &b in header.iter().chain(kept) {
            self.buf[(self.end % N as u64) as usize] = b;
            self.end += 1;
        }
        Some(record)
    }

    #[allow(clippy::cast_possible_truncation)]
    fn byte(&self, at: u64) -> u8 {
        self.buf[(at % N as u64) as usize]
    }

    /// The first record's position at or after `at`, whatever `at` is: a reader's own position
    /// may fall inside a record, whose bytes can read as one.
    #[must_use]
    pub fn align(&self, at: u64) -> u64 {
        let mut p = self.start;
        for _ in 0..N {
            if p >= at || p >= self.end {
                break;
            }
            p += u64::from(self.byte(p)).max(1);
        }
        p.min(self.end)
    }

    /// The record at `at`, a position [`Self::align`], [`Self::end`] or an earlier
    /// [`Next::Record`] gave.
    #[must_use]
    pub fn next(&self, at: u64) -> Next {
        if at < self.start {
            return Next::Lost(self.start);
        }
        if at >= self.end {
            return Next::End;
        }
        let len = usize::from(self.byte(at));
        let kind = self.byte(at + 9);
        if !(HEADER..=HEADER + KEPT).contains(&len) || codec(kind).is_none() || at + len as u64 > self.end {
            return Next::End;
        }
        let mut header = [0; HEADER];
        for (i, b) in header.iter_mut().enumerate() {
            *b = self.byte(at + i as u64);
        }
        let kept = len - HEADER;
        let mut bytes = [0; KEPT];
        for (i, b) in bytes.iter_mut().take(kept).enumerate() {
            *b = self.byte(at + (HEADER + i) as u64);
        }
        let mut ms = [0; 8];
        ms.copy_from_slice(&header[1..9]);
        let record = Record {
            ms: u64::from_le_bytes(ms),
            kind,
            total: u16::from_le_bytes([header[10], header[11]]),
            bytes,
            kept: u8::try_from(kept).unwrap_or(0),
            mark: Mark::Live,
        };
        Next::Record(record, at + len as u64)
    }
}

/// A reader's way through a [`Ring`] held ([`Ring::hold`]) from a position: when records before
/// the oldest kept were lost to it, first what they left of each [`FOLDED`] kind, at the oldest's
/// time and marked [`Mark::Checkpoint`]; then each record up to the ring's end when it began,
/// marked [`Mark::Dump`].
pub struct Dump {
    at: u64,
    end: u64,
    lost: u64,
    checkpoint: State,
    /// The oldest record's time.
    oldest: u64,
}

impl Dump {
    /// From `since`, or from the oldest record kept when `since` is past the ring's end.
    #[must_use]
    pub fn new<const N: usize>(ring: &Ring<N>, since: u64) -> Self {
        let since = if since > ring.end { 0 } else { since };
        let at = ring.align(since);
        let lost = ring.start.saturating_sub(since);
        let (checkpoint, oldest) = match ring.next(at) {
            Next::Record(r, _) if lost > 0 => (ring.checkpoint, r.ms),
            _ => (State::NONE, 0),
        };
        Self { at, end: ring.end, lost, checkpoint, oldest }
    }

    /// The next record to write, if any is left.
    pub fn next<const N: usize>(&mut self, ring: &Ring<N>) -> Option<Record> {
        if let Some(r) = self.checkpoint.pop(self.oldest) {
            return Some(Record { mark: Mark::Checkpoint, ..r });
        }
        if self.at >= self.end {
            return None;
        }
        let Next::Record(r, after) = ring.next(self.at) else { return None };
        self.at = after;
        Some(Record { mark: Mark::Dump, ..r })
    }

    /// The ring let go again at `ms` ([`Ring::release`]), and the dump's last line, with `dropped`
    /// of its lines lost on the way out.
    pub fn end<const N: usize>(&self, ring: &mut Ring<N>, ms: u64, dropped: u32) -> DumpEnd {
        DumpEnd { next: self.at, at_ms: ms, lost: self.lost, refused: ring.release(ms), dropped }
    }
}

/// The most bytes [`encode_goals`] writes.
pub const GOALS_MAX: usize = 1 + SCAN_LEN + 1 + MAX_PERIPHERALS * WANT_LEN;
const _: () = assert!(GOALS_MAX <= KEPT);

/// A scan's length in ms, then its interval and window in 0.625 ms.
const SCAN_LEN: usize = 8;
/// A wanted peripheral: its slot, its kind, its address's type and the address, its priority.
const WANT_LEN: usize = 1 + 1 + 1 + 6 + 1;

/// The digits answered, then yes (1) or no (0).
#[must_use]
pub fn encode_answer(value: SixDigits, yes: bool) -> [u8; 5] {
    let [a, b, c, d] = value.get().to_le_bytes();
    [a, b, c, d, u8::from(yes)]
}

/// The answer [`encode_answer`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_answer(bytes: &[u8]) -> Option<(SixDigits, bool)> {
    match *bytes {
        [a, b, c, d, yes @ (0 | 1)] => Some((digits([a, b, c, d])?, yes == 1)),
        _ => None,
    }
}

/// The link, then the passkey for its pairing.
#[must_use]
pub fn encode_passkey(link: ConnHandle, key: SixDigits) -> [u8; 6] {
    let mut out = [0; 6];
    out[..2].copy_from_slice(&encode_link(link));
    out[2..].copy_from_slice(&key.get().to_le_bytes());
    out
}

/// The link and passkey [`encode_passkey`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_passkey(bytes: &[u8]) -> Option<(ConnHandle, SixDigits)> {
    let (link, key) = bytes.split_first_chunk::<2>()?;
    Some((decode_link(link)?, digits(key.try_into().ok()?)?))
}

#[must_use]
pub fn encode_link(link: ConnHandle) -> [u8; 2] {
    link.raw().to_le_bytes()
}

/// The link [`encode_link`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_link(bytes: &[u8]) -> Option<ConnHandle> {
    bluenrg2::conn_handle(u16::from_le_bytes(bytes.try_into().ok()?))
}

/// On (1) or off (0).
#[must_use]
pub fn encode_flag(on: bool) -> [u8; 1] {
    [u8::from(on)]
}

/// The flag [`encode_flag`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_flag(bytes: &[u8]) -> Option<bool> {
    match *bytes {
        [on @ (0 | 1)] => Some(on == 1),
        _ => None,
    }
}

/// The core's timing: battery (1) or cable (0), then an image coming over the air (1) or not.
#[must_use]
pub fn encode_timing(power: Power, transfer: bool) -> [u8; 2] {
    [u8::from(power == Power::Battery), u8::from(transfer)]
}

/// The timing [`encode_timing`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_timing(bytes: &[u8]) -> Option<(Power, bool)> {
    match *bytes {
        [power @ (0 | 1), transfer @ (0 | 1)] => Some((if power == 1 { Power::Battery } else { Power::Cable }, transfer == 1)),
        _ => None,
    }
}

/// `ble interval now`'s least and most interval, in 1.25 ms.
#[must_use]
pub fn encode_interval(min: u16, max: u16) -> [u8; 4] {
    let ([a, b], [c, d]) = (min.to_le_bytes(), max.to_le_bytes());
    [a, b, c, d]
}

/// The interval [`encode_interval`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_interval(bytes: &[u8]) -> Option<(u16, u16)> {
    match *bytes {
        [a, b, c, d] => Some((u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]))),
        _ => None,
    }
}

/// How many bonds the chip keeps, in `out`, or nothing for a read that failed.
#[must_use]
pub fn encode_bonds(kept: Option<u8>, out: &mut [u8; 1]) -> &[u8] {
    match kept {
        Some(n) => {
            out[0] = n;
            out
        }
        None => &[],
    }
}

/// The bonds [`encode_bonds`] wrote, `Some(None)` for a failed read; `None` if `bytes` are not
/// some.
#[must_use]
pub fn decode_bonds(bytes: &[u8]) -> Option<Option<u8>> {
    match *bytes {
        [n] => Some(Some(n)),
        [] => Some(None),
        _ => None,
    }
}

/// A wanted peripheral's slot.
#[must_use]
pub fn encode_slot(slot: usize) -> [u8; 1] {
    [u8::try_from(slot).unwrap_or(u8::MAX)]
}

/// The slot [`encode_slot`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_slot(bytes: &[u8]) -> Option<usize> {
    match *bytes {
        [slot] if usize::from(slot) < MAX_PERIPHERALS => Some(usize::from(slot)),
        _ => None,
    }
}

/// How many records a held ring refused.
#[must_use]
pub fn encode_gap(refused: u32) -> [u8; 4] {
    refused.to_le_bytes()
}

/// The count [`encode_gap`] wrote; `None` if `bytes` are not one.
#[must_use]
pub fn decode_gap(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// No bytes; `None` if `bytes` are some.
#[must_use]
pub fn decode_empty(bytes: &[u8]) -> Option<()> {
    bytes.is_empty().then_some(())
}

/// A dump's last line: where the next dump should start, the uptime it was written at, and the
/// bytes it lost to the ring wrapping, the records the ring refused while it was held, and the
/// lines dropped on the way out, each written only when there are some.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DumpEnd {
    pub next: u64,
    pub at_ms: u64,
    pub lost: u64,
    pub refused: u32,
    pub dropped: u32,
}

impl DumpEnd {
    /// How the line starts, read or not.
    pub const START: &str = "[ble] dump next ";
    const LOST: &str = " bytes lost";
    const REFUSED: &str = " records not kept while dumping";
    const DROPPED: &str = " lines dropped on the way";

    /// `[ble] dump next <n> at <s>.<ms>[, <n> bytes lost][, <n> records not kept while
    /// dumping][, <n> lines dropped on the way]`, without the line's end.
    ///
    /// # Errors
    ///
    /// Only those of `w`.
    pub fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        write!(w, "{}{} at {}.{:03}", Self::START, self.next, self.at_ms / 1000, self.at_ms % 1000)?;
        if self.lost > 0 {
            write!(w, ", {}{}", self.lost, Self::LOST)?;
        }
        if self.refused > 0 {
            write!(w, ", {}{}", self.refused, Self::REFUSED)?;
        }
        if self.dropped > 0 {
            write!(w, ", {}{}", self.dropped, Self::DROPPED)?;
        }
        Ok(())
    }

    /// Whether `line` is meant as a dump's last line, read or not.
    #[must_use]
    pub fn is(line: &str) -> bool {
        line.trim().starts_with(Self::START)
    }

    /// The dump's end [`Self::write`] wrote as `line`; `None` if it is not one.
    #[must_use]
    pub fn read(line: &str) -> Option<Self> {
        let mut parts = line.trim().strip_prefix(Self::START)?.split(", ");
        let (next, at) = parts.next()?.split_once(" at ")?;
        let (s, ms) = at.split_once('.')?;
        let ms = ms.parse::<u64>().ok().filter(|_| ms.len() == 3)?;
        let mut end = Self { next: next.parse().ok()?, at_ms: s.parse::<u64>().ok()?.checked_mul(1000)?.checked_add(ms)?, ..Self::default() };
        // Each part at most once, in the order written.
        let mut part = parts.next();
        let mut take = |suffix: &str| {
            let n = part?.strip_suffix(suffix)?;
            part = parts.next();
            Some(n)
        };
        if let Some(n) = take(Self::LOST) {
            end.lost = n.parse().ok()?;
        }
        if let Some(n) = take(Self::REFUSED) {
            end.refused = n.parse().ok()?;
        }
        if let Some(n) = take(Self::DROPPED) {
            end.dropped = n.parse().ok()?;
        }
        part.is_none().then_some(end)
    }
}

/// How many trace lines the live mirror dropped since it last said so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirrorDropped(pub u32);

impl MirrorDropped {
    /// How the line starts, read or not.
    pub const START: &str = "[ble] trace lines dropped ";

    /// `[ble] trace lines dropped <n>`, without the line's end.
    ///
    /// # Errors
    ///
    /// Only those of `w`.
    pub fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        write!(w, "{}{}", Self::START, self.0)
    }

    /// Whether `line` is meant as the mirror's count, read or not.
    #[must_use]
    pub fn is(line: &str) -> bool {
        line.trim().starts_with(Self::START)
    }

    /// The count [`Self::write`] wrote as `line`; `None` if it is not one.
    #[must_use]
    pub fn read(line: &str) -> Option<Self> {
        line.trim().strip_prefix(Self::START)?.parse().ok().map(Self)
    }
}

/// Whether records of `kind` are part of the core's view: the chip's, a phone link's or a
/// peripheral's.
#[must_use]
pub fn of_view(kind: u8) -> bool {
    part(kind) & VIEW_PARTS != 0
}

fn digits(bytes: [u8; 4]) -> Option<SixDigits> {
    let n = u32::from_le_bytes(bytes);
    (n < 1_000_000).then(|| SixDigits::from_low_digits(n))
}

/// The goals the app gives the core: radio, discoverable, a second phone beside the first, the
/// phone's link and the power on battery, and workout as bits, a scan if one is wanted
/// ([`SCAN_LEN`]), and the peripherals wanted, if any, as their count and each in [`WANT_LEN`].
#[must_use]
pub fn encode_goals(g: &Goals, out: &mut [u8; GOALS_MAX]) -> usize {
    let wanted = g.peripherals.iter().filter(|w| w.is_some()).count();
    let bits = [g.radio_on, g.phone.discoverable, g.phone.beside, g.phone.link == Power::Battery, g.power == Power::Battery, g.workout, g.scan.is_some(), wanted > 0];
    out[0] = bits.iter().enumerate().map(|(i, &b)| u8::from(b) << i).sum();
    let mut n = 1;
    if let Some(s) = g.scan {
        out[n..n + 4].copy_from_slice(&s.duration.0.to_le_bytes());
        out[n + 4..n + 6].copy_from_slice(&s.duty.interval().as_u16().to_le_bytes());
        out[n + 6..n + 8].copy_from_slice(&s.duty.window().as_u16().to_le_bytes());
        n += SCAN_LEN;
    }
    if wanted > 0 {
        out[n] = u8::try_from(wanted).unwrap_or(0);
        n += 1;
        for (slot, w) in g.peripherals.iter().enumerate() {
            let Some(w) = w else { continue };
            out[n] = u8::try_from(slot).unwrap_or(u8::MAX);
            out[n + 1] = kind_code(w.profile.kind);
            out[n + 2] = w.peer.kind.as_raw();
            out[n + 3..n + 9].copy_from_slice(w.peer.addr.raw());
            out[n + 9] = w.priority;
            n += WANT_LEN;
        }
    }
    n
}

/// The goals [`encode_goals`] wrote; `None` if `bytes` are not some.
#[must_use]
pub fn decode_goals(bytes: &[u8]) -> Option<Goals> {
    let (&bits, mut rest) = bytes.split_first()?;
    let bit = |i: u8| bits & (1 << i) != 0;
    let mut take = |n: usize| {
        let (head, tail) = rest.split_at_checked(n)?;
        rest = tail;
        Some(head)
    };
    let scan = if bit(6) {
        let s = take(SCAN_LEN)?;
        let u16_at = |i: usize| u16::from_le_bytes([s[i], s[i + 1]]);
        Some(ScanGoal { duration: Millis(u32::from_le_bytes([s[0], s[1], s[2], s[3]])), duty: ScanDuty::new(u16_at(4), u16_at(6))? })
    } else {
        None
    };
    let mut peripherals = [None; MAX_PERIPHERALS];
    if bit(7) {
        let &[count] = take(1)? else { return None };
        for _ in 0..count {
            let w = take(WANT_LEN)?;
            let slot = peripherals.get_mut(usize::from(w[0]))?;
            let profile = profile::of(kind_of(w[1])?)?;
            let peer = PeerAddr { kind: AddrKind::new(w[2]), addr: BdAddr::new([w[3], w[4], w[5], w[6], w[7], w[8]]) };
            *slot = Some(Want { profile, peer, priority: w[9] });
        }
    }
    if !rest.is_empty() {
        return None;
    }
    Some(Goals {
        radio_on: bit(0),
        phone: PhoneGoal { discoverable: bit(1), beside: bit(2), link: if bit(3) { Power::Battery } else { Power::Cable } },
        peripherals,
        power: if bit(4) { Power::Battery } else { Power::Cable },
        workout: bit(5),
        scan,
    })
}

const KIND_CODES: [Kind; 7] = [Kind::HeartRate, Kind::Ftms(Machine::Rower), Kind::Ftms(Machine::IndoorBike), Kind::Ftms(Machine::Treadmill), Kind::Csc, Kind::Cps, Kind::Concept2];

fn kind_code(kind: Kind) -> u8 {
    KIND_CODES.iter().position(|&k| k == kind).and_then(|i| u8::try_from(i).ok()).unwrap_or(u8::MAX)
}

fn kind_of(code: u8) -> Option<Kind> {
    KIND_CODES.get(usize::from(code)).copied()
}

/// How many bytes of a record of `kind` to keep: a console notification's header only.
#[must_use]
pub fn kept(kind: u8, bytes: &[u8]) -> usize {
    let notify = kind == COMMAND && bytes.get(1..3) == Some(&bluenrg2::opcode::ACI_GATT_UPDATE_CHAR_VALUE_EXT.to_le_bytes()[..]);
    if notify {
        NOTIFY_KEPT
    } else {
        KEPT
    }
}

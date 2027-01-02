//! The console's output: held, let out a line at a time, and logged for a later replay.

use core::fmt::{self, Write as _};

use wrist_ble::Uptime;

/// Room a line let out into a slow sink leaves for output that cannot wait.
pub const HEADROOM: usize = 2048;

/// Whether a line of `len` bytes may go into a sink of `capacity` holding `free` now: it
/// leaves [`HEADROOM`], or the sink is empty.
#[must_use]
pub const fn room(free: usize, capacity: usize, len: usize) -> bool {
    free >= len + HEADROOM || free == capacity
}

/// What follows `word` in a command: `None` if the command only begins with the word's letters.
#[must_use]
pub fn after<'a>(command: &'a [u8], word: &[u8]) -> Option<&'a [u8]> {
    let rest = command.strip_prefix(word)?;
    (rest.is_empty() || rest.starts_with(b" ")).then(|| rest.trim_ascii())
}

/// How long a packet may sit offered and untaken before the host counts as no longer reading.
pub const STALL_MS: u64 = 1000;

/// Whether the host is taking the packets offered to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outlet {
    offered: Option<u64>,
}

impl Outlet {
    #[must_use]
    pub const fn new() -> Self {
        Self { offered: None }
    }

    pub fn offer(&mut self, now_ms: u64) {
        self.offered = Some(now_ms);
    }

    pub fn taken(&mut self) {
        self.offered = None;
    }

    /// A packet has waited [`STALL_MS`] or longer for the host.
    #[must_use]
    pub fn stopped(&self, now_ms: u64) -> bool {
        self.offered.is_some_and(|at| now_ms.saturating_sub(at) >= STALL_MS)
    }
}

/// How long a host may leave a link addressed and never configured before the link is rebuilt.
const UNCONFIGURED_MS: u32 = 5_000;
/// How many times that wait doubles.
const UNCONFIGURED_DOUBLINGS: u32 = 4;

/// Whether a host has addressed the link and left it unconfigured, for how long, and how many
/// links in a row were rebuilt for that.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unconfigured {
    waiting: bool,
    waited_ms: u32,
    rebuilds: u32,
}

impl Unconfigured {
    #[must_use]
    pub const fn new() -> Self {
        Self { waiting: false, waited_ms: 0, rebuilds: 0 }
    }

    /// A link is built, which no host has reset yet.
    pub fn built(&mut self) {
        self.waiting = false;
        self.waited_ms = 0;
    }

    pub fn reset(&mut self) {
        self.waiting = false;
    }

    /// The host gave the link `addr`; `configured` if it had a configuration already.
    pub fn addressed(&mut self, addr: u8, configured: bool) {
        self.waiting = addr != 0 && !configured;
    }

    /// A host that takes the configuration away again means to.
    pub fn configured(&mut self, configured: bool) {
        self.waiting = false;
        if configured {
            self.rebuilds = 0;
        }
    }

    /// The next host is not held to the links the last one left unconfigured.
    pub fn cable_out(&mut self) {
        self.rebuilds = 0;
    }

    /// A look at the link, `ms` after the last. How long its host has left it addressed and
    /// unconfigured, if that is long enough to rebuild it: each rebuild in a row that no
    /// configuration followed doubles the wait.
    pub fn waited(&mut self, ms: u32) -> Option<u32> {
        if !self.waiting {
            self.waited_ms = 0;
            return None;
        }
        self.waited_ms = self.waited_ms.saturating_add(ms);
        if self.waited_ms < UNCONFIGURED_MS << self.rebuilds.min(UNCONFIGURED_DOUBLINGS) {
            return None;
        }
        self.rebuilds = self.rebuilds.saturating_add(1);
        Some(self.waited_ms)
    }
}

/// A note came again `times` after it was written, last at `ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Again {
    pub ms: u64,
    pub times: u32,
}

/// What a log writes for a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Noted {
    /// Nothing: it is the last note again, and is counted.
    Counted,
    /// The note, after the count owed for the one before it.
    Written(Option<Again>),
}

/// Counts a note the same as the last in place of writing it again, so one that recurs for hours
/// leaves the rest of a log alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    last: Option<(&'static str, u32)>,
    again: u32,
    again_ms: u64,
}

impl Notes {
    #[must_use]
    pub const fn new() -> Self {
        Self { last: None, again: 0, again_ms: 0 }
    }

    pub fn note(&mut self, ms: u64, what: &'static str, value: u32) -> Noted {
        if self.last == Some((what, value)) {
            self.again = self.again.saturating_add(1);
            self.again_ms = ms;
            return Noted::Counted;
        }
        let owed = self.settle();
        self.last = Some((what, value));
        Noted::Written(owed)
    }

    /// The count not yet written, for a log about to be read or to take another's line. It ends
    /// the run: the next note is written, so a count always follows the note it counts.
    pub fn settle(&mut self) -> Option<Again> {
        self.last = None;
        let times = core::mem::take(&mut self.again);
        (times > 0).then_some(Again { ms: self.again_ms, times })
    }
}

pub struct Held<const N: usize> {
    buf: [u8; N],
    len: usize,
    out: usize,
}

impl<const N: usize> Default for Held<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Held<N> {
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: [0; N], len: 0, out: 0 }
    }

    /// Keeps all of `bytes`, or none if they do not fit.
    pub fn hold(&mut self, bytes: &[u8]) -> bool {
        let end = self.len + bytes.len();
        if end > N {
            return false;
        }
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        true
    }

    /// A whole line is held.
    #[must_use]
    pub fn whole_line(&self) -> bool {
        self.buf[self.out..self.len].contains(&b'\n')
    }

    /// What [`Held::take`] lets out with a large enough piece: up to and including the next
    /// `\n`, else all that is held.
    #[must_use]
    pub fn next_len(&self) -> usize {
        line_len(&self.buf[self.out..self.len])
    }

    /// Copies out what is held up to and including its next `\n`, at most `piece.len()` bytes;
    /// how many, and whether more is held.
    pub fn take(&mut self, piece: &mut [u8]) -> (usize, bool) {
        let rest = &self.buf[self.out..self.len];
        let rest = &rest[..rest.len().min(piece.len())];
        let n = line_len(rest);
        piece[..n].copy_from_slice(&rest[..n]);
        self.out += n;
        if self.out == self.len {
            (self.out, self.len) = (0, 0);
        }
        (n, self.len > 0)
    }
}

/// How much of `bytes` is its first line: up to and including its first `\n`, or all of it when
/// it has none.
fn line_len(bytes: &[u8]) -> usize {
    bytes.iter().position(|&b| b == b'\n').map_or(bytes.len(), |i| i + 1)
}

/// How much of `bytes` is whole lines: up to and including its last `\n`, or all of it when it
/// has none.
#[must_use]
pub fn whole_lines(bytes: &[u8]) -> usize {
    bytes.iter().rposition(|&b| b == b'\n').map_or(bytes.len(), |i| i + 1)
}

/// Where [`Cut`] puts output: a pipe to a host.
pub trait Sink {
    /// Queues a prefix of `bytes`, which may be short of what fits; how many.
    fn write(&mut self, bytes: &[u8]) -> usize;
}

fn write_all(sink: &mut impl Sink, mut bytes: &[u8]) -> usize {
    let len = bytes.len();
    while !bytes.is_empty() {
        match sink.write(bytes) {
            0 => break,
            n => bytes = &bytes[n..],
        }
    }
    len - bytes.len()
}

/// Output into a sink that drops what does not fit: the rest of a line cut short goes with it,
/// and the next line to go starts on a new one.
#[derive(Default)]
pub struct Cut {
    /// The sink ends inside a line.
    mid: bool,
    /// The current line is being dropped up to its `\n`.
    dropping: bool,
    /// A line was cut short, and the sink ends inside it.
    open: bool,
}

impl Cut {
    #[must_use]
    pub const fn new() -> Self {
        Self { mid: false, dropping: false, open: false }
    }

    /// Writes what fits of `bytes`; how many it dropped.
    pub fn feed(&mut self, bytes: &[u8], sink: &mut impl Sink) -> usize {
        let mut dropped = 0;
        for piece in bytes.split_inclusive(|&b| b == b'\n') {
            let ends = piece.last() == Some(&b'\n');
            if self.open {
                if write_all(sink, b"\r\n") == 2 {
                    (self.open, self.mid) = (false, false);
                } else {
                    self.dropping = true;
                }
            }
            if self.dropping {
                dropped += piece.len();
                self.dropping = !ends;
                continue;
            }
            let n = write_all(sink, piece);
            if n > 0 {
                self.mid = piece[n - 1] != b'\n';
            }
            if n < piece.len() {
                dropped += piece.len() - n;
                self.dropping = !ends;
                self.open = self.mid;
            }
        }
        dropped
    }
}

/// The furthest [`Log::read`] looks for the end of a line it lost the start of.
pub const SKIP_MAX: u64 = 512;

/// The line that says the watch still runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    pub count: u32,
    pub uptime_s: u32,
    pub buttons: u32,
    pub dropped: u32,
}

impl Heartbeat {
    /// The uptime in the heartbeat `line`, which may be cut after it.
    #[must_use]
    pub fn read_uptime(line: &str) -> Option<u32> {
        line.strip_prefix("[hb]")?.split_once(" uptime ")?.1.split_once(" s")?.0.parse().ok()
    }
}

impl fmt::Display for Heartbeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[hb] {}  uptime {} s  buttons {}  dropped {}", self.count, self.uptime_s, self.buttons, self.dropped)
    }
}

/// The answer to `uptime`, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Up(pub u32);

impl Up {
    /// The answer `line` starts with.
    #[must_use]
    pub fn read(line: &str) -> Option<Self> {
        line.strip_prefix("[usb] uptime ")?.split_once(" s")?.0.parse().ok().map(Self)
    }
}

impl fmt::Display for Up {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[usb] uptime {} s", self.0)
    }
}

/// The console's output, each line stamped with the uptime it began at; positions count every
/// byte ever kept.
pub struct Log<const N: usize> {
    buf: [u8; N],
    end: u64,
    line_end: u64,
    mid_line: bool,
}

/// Writes into a [`Log`] with no stamp of its own.
struct Stamp<'a, const N: usize>(&'a mut Log<N>);

impl<const N: usize> fmt::Write for Stamp<'_, N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.push_all(s.as_bytes());
        Ok(())
    }
}

/// What [`Log::read`] copied: `len` bytes from position `from`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Read {
    pub from: u64,
    pub len: usize,
}

impl<const N: usize> Default for Log<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Log<N> {
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: [0; N], end: 0, line_end: 0, mid_line: false }
    }

    #[must_use]
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// The position after the last whole line.
    #[must_use]
    pub const fn line_end(&self) -> u64 {
        self.line_end
    }

    /// The oldest position still kept.
    #[must_use]
    pub fn start(&self) -> u64 {
        self.end.saturating_sub(N as u64)
    }

    fn push_all(&mut self, bytes: &[u8]) {
        let skip = bytes.len().saturating_sub(N);
        self.end += skip as u64;
        let bytes = &bytes[skip..];
        let at = usize::try_from(self.end % N as u64).unwrap_or(0);
        let (first, wrapped) = bytes.split_at(bytes.len().min(N - at));
        self.buf[at..at + first.len()].copy_from_slice(first);
        self.buf[..wrapped.len()].copy_from_slice(wrapped);
        self.end += bytes.len() as u64;
    }

    /// Keeps `bytes`, dropping `\r`, with `now_ms` as `seconds.millis ` before each line.
    pub fn record(&mut self, now_ms: u64, bytes: &[u8]) {
        for run in bytes.split_inclusive(|&b| b == b'\n') {
            for part in run.split(|&b| b == b'\r').filter(|p| !p.is_empty()) {
                if !self.mid_line {
                    let _ = write!(Stamp(self), "{} ", Uptime(now_ms));
                }
                self.push_all(part);
                self.mid_line = part.last() != Some(&b'\n');
                if !self.mid_line {
                    self.line_end = self.end;
                }
            }
        }
    }

    fn at(&self, pos: u64) -> u8 {
        self.buf[usize::try_from(pos % N as u64).unwrap_or(0)]
    }

    /// Copies from `at` towards `until` the whole lines that fit in `out`, or a piece of a line
    /// longer than `out`. From before [`Log::start`] it begins at the first whole line kept, looking
    /// no further than [`SKIP_MAX`] bytes for it.
    pub fn read(&self, at: u64, until: u64, out: &mut [u8]) -> Read {
        let until = until.min(self.end);
        let mut from = at;
        if at < self.start() {
            from = self.start();
            let limit = until.min(from + SKIP_MAX);
            if let Some(nl) = (from..limit).find(|&p| self.at(p) == b'\n') {
                from = nl + 1;
            }
        }
        if from >= until {
            return Read { from: until.max(at), len: 0 };
        }
        let n = usize::try_from(until - from).unwrap_or(usize::MAX).min(out.len());
        for (i, b) in out[..n].iter_mut().enumerate() {
            *b = self.at(from + i as u64);
        }
        let len = if from + (n as u64) < until { whole_lines(&out[..n]) } else { n };
        Read { from, len }
    }
}

/// The position a command's `args` ask to start from: 0 for none, `n` for `since <n>`, and `None`
/// for anything else.
#[must_use]
pub fn since(args: &[u8]) -> Option<u64> {
    let text = core::str::from_utf8(args).ok()?.trim();
    if text.is_empty() {
        return Some(0);
    }
    text.strip_prefix("since")?.trim().parse().ok()
}

/// `log since <n>`'s answer: what a [`Log`] keeps from `n` to its last line end as it was asked,
/// between the lines [`Replay::head`] and [`Replay::tail`].
pub struct Replay {
    asked: u64,
    at: u64,
    end: u64,
    lost: u64,
    mid_line: bool,
}

/// A piece of a [`Replay`], and where it falls in its line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub len: usize,
    pub starts_line: bool,
    pub ends_line: bool,
}

impl Replay {
    /// From the start when `asked` is past the end, as after a restart.
    #[must_use]
    pub fn new<const N: usize>(log: &Log<N>, asked: u64) -> Self {
        let end = log.line_end();
        Self { asked, at: if asked > end { 0 } else { asked }, end, lost: 0, mid_line: false }
    }

    /// Copies the next piece to the start of `out`; `None` once all of it has gone.
    pub fn next<const N: usize>(&mut self, log: &Log<N>, out: &mut [u8]) -> Option<Piece> {
        if self.at >= self.end {
            return None;
        }
        let r = log.read(self.at, self.end, out);
        self.lost += r.from.saturating_sub(self.at);
        self.at = r.from + r.len as u64;
        let last = out[..r.len].last()?;
        let starts_line = !self.mid_line;
        self.mid_line = *last != b'\n';
        Some(Piece { len: r.len, starts_line, ends_line: !self.mid_line })
    }

    /// The answer's first line, without its end.
    #[must_use]
    pub fn head(&self) -> impl fmt::Display {
        Head { asked: self.asked, restarted: self.asked > self.end }
    }

    /// The answer's last line, without its end; `dropped` is how many lines the caller saw lost on
    /// the way.
    #[must_use]
    pub fn tail(&self, now_ms: u64, dropped: u32) -> impl fmt::Display {
        Tail { next: self.end, at: Uptime(now_ms), lost: self.lost, dropped }
    }
}

struct Head {
    asked: u64,
    restarted: bool,
}

impl fmt::Display for Head {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[log] since {}", self.asked)?;
        f.write_str(if self.restarted { ": past the end, so from the start (the watch restarted)" } else { "" })
    }
}

struct Tail {
    next: u64,
    at: Uptime,
    lost: u64,
    dropped: u32,
}

impl fmt::Display for Tail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[log] next {} at {}", self.next, self.at)?;
        if self.lost > 0 {
            write!(f, ", {} bytes lost", self.lost)?;
        }
        if self.dropped > 0 {
            write!(f, ", {} lines dropped on the way", self.dropped)?;
        }
        Ok(())
    }
}

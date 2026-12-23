//! Frames: how a message crosses ATT writes and notifications.
//!
//! A frame is a five-byte header and up to `len` bytes of one message:
//!
//! | Bytes | Field | |
//! |---|---|---|
//! | 0–1 | `seq` | u16 LE, one more than the sender's previous frame, wrapping |
//! | 2 | `flags` | bit 0 [`MORE`]: the message goes on in the next frame; bit 1 [`CONTINUES`]: this frame goes on from the previous one; the rest 0 |
//! | 3–4 | `len` | u16 LE, the payload's length |
//!
//! A write or notification holds one or more whole frames, and a frame never spans two. ATT
//! delivers in order, so a receiver takes a frame only if its `seq` comes after the last one it
//! took, within half the number space; anything else is a write delivered twice, as a BLE stack
//! may. Numbering starts anywhere at each connection and never restarts within one.

/// The header's length.
pub const HEADER: usize = 5;
/// `flags` bit: the message goes on in the next frame.
pub const MORE: u8 = 0x01;
/// `flags` bit: this frame goes on from the previous one.
pub const CONTINUES: u8 = 0x02;
/// `flags` bits that must be 0: all but [`MORE`] and [`CONTINUES`].
pub const RESERVED: u8 = 0xFC;

/// One frame, borrowing its payload; only [`Sender::frames`] and [`parse`] make one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    seq: u16,
    flags: u8,
    payload: &'a [u8],
}

impl<'a> Frame<'a> {
    #[must_use]
    pub fn seq(&self) -> u16 {
        self.seq
    }

    /// Whether the message goes on in the next frame.
    #[must_use]
    pub fn more(&self) -> bool {
        self.flags & MORE != 0
    }

    /// Whether this frame goes on from the previous one.
    #[must_use]
    pub fn continues(&self) -> bool {
        self.flags & CONTINUES != 0
    }

    #[must_use]
    pub fn payload(&self) -> &'a [u8] {
        self.payload
    }

    /// The frame's encoded length.
    #[must_use]
    pub fn len(&self) -> usize {
        HEADER + self.payload.len()
    }

    /// Whether the frame holds no payload; its header is still [`HEADER`] bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.payload.is_empty()
    }

    /// Writes the frame to the start of `out`, returning its length, or `None` if `out` is shorter.
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        let out = out.get_mut(..self.len())?;
        #[allow(clippy::cast_possible_truncation)] // both makers bound a payload by u16
        let len = self.payload.len() as u16;
        out[..2].copy_from_slice(&self.seq.to_le_bytes());
        out[2] = self.flags;
        out[3..HEADER].copy_from_slice(&len.to_le_bytes());
        out[HEADER..].copy_from_slice(self.payload);
        Some(out.len())
    }
}

/// `room` leaves no byte for a payload after the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomTooSmall;

/// Numbers the frames one side sends. One per direction per connection.
#[derive(Clone, Debug, Default)]
pub struct Sender {
    next: u16,
}

impl Sender {
    /// A sender whose first frame is `seq`.
    #[must_use]
    pub const fn starting_at(seq: u16) -> Self {
        Self { next: seq }
    }

    /// Splits `message` into frames of at most `room` bytes each, numbering them as they are taken.
    /// An empty message is one frame. The sender is borrowed until the last frame is taken, so two
    /// messages' frames cannot interleave.
    ///
    /// # Errors
    ///
    /// [`RoomTooSmall`] if `room` is [`HEADER`] or less.
    pub fn frames<'s, 'm>(
        &'s mut self,
        message: &'m [u8],
        room: usize,
    ) -> Result<Frames<'s, 'm>, RoomTooSmall> {
        let per_frame = payload_room(room)?;
        Ok(Frames { sender: self, message, per_frame, cursor: Cursor::new() })
    }
}

/// The most payload a frame of `room` bytes carries.
pub(crate) fn payload_room(room: usize) -> Result<usize, RoomTooSmall> {
    room.checked_sub(HEADER)
        .filter(|&n| n > 0)
        .map(|n| n.min(usize::from(u16::MAX)))
        .ok_or(RoomTooSmall)
}

/// How far through one message's frames a sender is, kept apart from the message.
#[derive(Clone, Debug)]
pub(crate) struct Cursor {
    sent: usize,
    started: bool,
}

impl Cursor {
    pub(crate) const fn new() -> Self {
        Self { sent: 0, started: false }
    }

    /// Where the next frame of a `len`-byte message ends, or `None` once all of it is sent.
    pub(crate) fn next_end(&self, len: usize, per_frame: usize) -> Option<usize> {
        (!self.started || self.sent < len).then(|| (self.sent + per_frame).min(len))
    }

    pub(crate) fn frame<'m>(&self, sender: &Sender, message: &'m [u8], end: usize) -> Frame<'m> {
        let mut flags = 0;
        if self.started {
            flags |= CONTINUES;
        }
        if end < message.len() {
            flags |= MORE;
        }
        Frame { seq: sender.next, flags, payload: &message[self.sent..end] }
    }

    /// The frame ending at `end` has gone.
    pub(crate) fn sent(&mut self, sender: &mut Sender, end: usize) {
        sender.next = sender.next.wrapping_add(1);
        self.sent = end;
        self.started = true;
    }

    pub(crate) fn started(&self) -> bool {
        self.started
    }

    fn left(&self, len: usize, per_frame: usize) -> usize {
        if self.started {
            (len - self.sent).div_ceil(per_frame)
        } else {
            len.div_ceil(per_frame).max(1)
        }
    }
}

/// The frames of one message, in order; from [`Sender::frames`].
#[derive(Debug)]
pub struct Frames<'s, 'm> {
    sender: &'s mut Sender,
    message: &'m [u8],
    per_frame: usize,
    cursor: Cursor,
}

impl<'m> Iterator for Frames<'_, 'm> {
    type Item = Frame<'m>;

    fn next(&mut self) -> Option<Frame<'m>> {
        let end = self.cursor.next_end(self.message.len(), self.per_frame)?;
        let frame = self.cursor.frame(self.sender, self.message, end);
        self.cursor.sent(self.sender, end);
        Some(frame)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.cursor.left(self.message.len(), self.per_frame);
        (left, Some(left))
    }
}

impl ExactSizeIterator for Frames<'_, '_> {}

/// What a [`Receiver`] makes of a write.
#[derive(Debug, PartialEq, Eq)]
pub enum Received<'a> {
    /// A whole message.
    Message(&'a [u8]),
    /// Something it threw away.
    Dropped(Dropped),
}

/// Why a [`Receiver`] threw something away: worth a log line, never an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// A frame whose `seq` is not after the last taken: a write delivered twice.
    Repeat { seq: u16 },
    /// The rest of the write, shorter than a header or than the header's `len`.
    Truncated,
    /// A frame with a reserved flag set.
    Flags { seq: u16 },
    /// A frame that continues a message this receiver is not building.
    Orphan { seq: u16 },
    /// A message whose next frame never came: a new message began instead.
    Unfinished { seq: u16 },
    /// A message longer than the receiver holds; its later frames are dropped quietly.
    TooLong { seq: u16 },
}

#[derive(Clone, Copy, Debug)]
enum State {
    Idle,
    /// Building a message; the last frame taken.
    Building(u16),
    /// Dropping a message already reported; the last frame seen.
    Skipping(u16),
}

/// Takes frames on one side of a connection and gives back whole messages of up to `N` bytes. One
/// per connection: frames numbered by an earlier connection's sender would be taken as repeats.
#[derive(Debug)]
pub struct Receiver<const N: usize> {
    buf: heapless::Vec<u8, N>,
    state: State,
    last: Option<u16>,
}

impl<const N: usize> Default for Receiver<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Receiver<N> {
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: heapless::Vec::new(), state: State::Idle, last: None }
    }

    /// Takes one write's frames, calling `on` for each message finished and each thing dropped, in
    /// order.
    pub fn receive(&mut self, write: &[u8], mut on: impl FnMut(Received<'_>)) {
        let mut rest = write;
        while !rest.is_empty() {
            let Some((frame, after)) = parse(rest) else {
                on(Received::Dropped(Dropped::Truncated));
                return;
            };
            rest = after;
            self.take(frame, &mut on);
        }
    }

    fn take(&mut self, frame: Frame<'_>, on: &mut impl FnMut(Received<'_>)) {
        let seq = frame.seq;
        if self.last.is_some_and(|last| !is_after(seq, last)) {
            on(Received::Dropped(Dropped::Repeat { seq }));
            return;
        }
        self.last = Some(seq);
        if frame.flags & RESERVED != 0 {
            on(Received::Dropped(Dropped::Flags { seq }));
            return;
        }
        let more = frame.flags & MORE != 0;
        if frame.flags & CONTINUES != 0 {
            match self.state {
                State::Building(last) if seq == last.wrapping_add(1) => {
                    self.extend(frame.payload, seq, more, on);
                }
                State::Skipping(last) if seq == last.wrapping_add(1) => {
                    self.state = if more { State::Skipping(seq) } else { State::Idle };
                }
                State::Building(last) => {
                    on(Received::Dropped(Dropped::Unfinished { seq: last }));
                    self.orphan(seq, more, on);
                }
                State::Idle | State::Skipping(_) => self.orphan(seq, more, on),
            }
            return;
        }
        if let State::Building(last) = self.state {
            on(Received::Dropped(Dropped::Unfinished { seq: last }));
        }
        self.buf.clear();
        self.extend(frame.payload, seq, more, on);
    }

    fn extend(&mut self, payload: &[u8], seq: u16, more: bool, on: &mut impl FnMut(Received<'_>)) {
        if self.buf.extend_from_slice(payload).is_err() {
            on(Received::Dropped(Dropped::TooLong { seq }));
            self.state = if more { State::Skipping(seq) } else { State::Idle };
        } else if more {
            self.state = State::Building(seq);
        } else {
            self.state = State::Idle;
            on(Received::Message(&self.buf));
        }
    }

    fn orphan(&mut self, seq: u16, more: bool, on: &mut impl FnMut(Received<'_>)) {
        on(Received::Dropped(Dropped::Orphan { seq }));
        self.state = if more { State::Skipping(seq) } else { State::Idle };
    }
}

/// Whether `seq` comes after `last`, in serial-number arithmetic over half the number space.
fn is_after(seq: u16, last: u16) -> bool {
    (1..0x8000).contains(&seq.wrapping_sub(last))
}

/// The first frame in `bytes` and what follows it, or `None` if `bytes` is shorter than the frame.
#[must_use]
pub fn parse(bytes: &[u8]) -> Option<(Frame<'_>, &[u8])> {
    let header = bytes.get(..HEADER)?;
    let seq = u16::from_le_bytes([header[0], header[1]]);
    let flags = header[2];
    let len = usize::from(u16::from_le_bytes([header[3], header[4]]));
    let payload = bytes.get(HEADER..HEADER + len)?;
    Some((Frame { seq, flags, payload }, &bytes[HEADER + len..]))
}

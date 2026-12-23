//! One end of one connection: [`Watch`] or [`Phone`], made when the link comes up and dropped when
//! it goes. Neither does any I/O: hand each write or notification to `receive`, and send what
//! `poll_transmit` gives until it gives nothing.

use core::convert::Infallible;

use heapless::{Deque, Vec};
use micropb::{DecodeError, MessageEncode};

use crate::frame::{payload_room, Cursor, Dropped, Received, Receiver, RoomTooSmall, Sender};
use crate::{
    decode, encode, Error, ErrorCode, Event, Event_, FromWatch, FromWatch_, Malformed, Reply,
    Reply_, ToWatch, ToWatch_,
};

/// The longest encoded [`ToWatch`], with every bound the schema states filled.
pub const MAX_TO_WATCH: usize = max_size(<ToWatch as MessageEncode>::MAX_SIZE);
/// The longest encoded [`FromWatch`], with every bound the schema states filled.
pub const MAX_FROM_WATCH: usize = max_size(<FromWatch as MessageEncode>::MAX_SIZE);
/// Messages each end holds, queued to send or received and not yet taken; also the requests a
/// phone may have unanswered.
pub const QUEUE: usize = 4;

const fn max_size(size: Result<usize, &str>) -> usize {
    match size {
        Ok(n) => n,
        Err(_) => panic!("a field without a bound"),
    }
}

/// A request's number on this connection, as the watch answers it; the watch's can be used once.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct RequestId(u32);

impl RequestId {
    /// The number, for a log line.
    #[must_use]
    pub fn get(&self) -> u32 {
        self.0
    }
}

/// The queue is full; send what [`Watch::poll_transmit`] or [`Phone::poll_transmit`] gives first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// Something an end threw away; worth a log line, never an answer.
#[derive(Debug, PartialEq)]
pub enum Discarded {
    /// A frame, by the rules of [`frame`](crate::frame).
    Frame(Dropped),
    /// A whole message that did not decode.
    Malformed(DecodeError<Infallible>),
    /// A message of a kind this crate does not know, from a newer peer.
    Unknown,
    /// A reply to no request this phone has waiting.
    Unasked { to: u32 },
    /// A message that came while the queue of those not yet taken was full. A watch answers the
    /// request [`ErrorCode::Busy`].
    Overflow,
    /// An answer the watch gives by itself, not sent because the queue to send was full.
    Unanswered,
}

/// Messages waiting to be sent, and how far the first one has gone.
#[derive(Debug)]
struct Outbox<const N: usize> {
    sender: Sender,
    queue: Deque<Vec<u8, N>, QUEUE>,
    cursor: Cursor,
}

impl<const N: usize> Outbox<N> {
    const fn new() -> Self {
        Self { sender: Sender::starting_at(0), queue: Deque::new(), cursor: Cursor::new() }
    }

    fn push<M: MessageEncode>(&mut self, message: &M) -> Result<(), Full> {
        let mut bytes = Vec::new();
        let Ok(()) = bytes.resize(message.compute_size(), 0) else { unreachable!() };
        let Ok(_) = encode(message, &mut bytes) else { unreachable!() };
        self.queue.push_back(bytes).map_err(|_| Full)
    }

    fn poll_transmit(&mut self, out: &mut [u8]) -> Result<Option<usize>, RoomTooSmall> {
        let per_frame = payload_room(out.len())?;
        let Some(message) = self.queue.front() else { return Ok(None) };
        let Some(frame) = self.cursor.next(&mut self.sender, message, per_frame) else {
            unreachable!()
        };
        let Some(n) = frame.write(out) else { unreachable!() };
        if !frame.more() {
            self.queue.pop_front();
            self.cursor = Cursor::new();
        }
        Ok(Some(n))
    }
}

/// A request the watch has taken; answer it with [`Watch::reply`].
#[derive(Debug, PartialEq)]
pub struct Request {
    pub id: RequestId,
    pub body: ToWatch_::Request,
}

/// The watch's end. It answers by itself what needs no firmware: a request it does not know
/// ([`ErrorCode::Unsupported`]), one past its queue ([`ErrorCode::Busy`]), and a message that does
/// not decode ([`Malformed`]).
#[derive(Debug)]
pub struct Watch {
    receiver: Receiver<MAX_TO_WATCH>,
    outbox: Outbox<MAX_FROM_WATCH>,
    requests: Deque<Request, QUEUE>,
}

impl Default for Watch {
    fn default() -> Self {
        Self::new()
    }
}

impl Watch {
    #[must_use]
    pub const fn new() -> Self {
        Self { receiver: Receiver::new(), outbox: Outbox::new(), requests: Deque::new() }
    }

    /// Takes one write to the control characteristic.
    pub fn receive(&mut self, write: &[u8], mut discarded: impl FnMut(Discarded)) {
        let Self { receiver, outbox, requests } = self;
        receiver.receive(write, |received| {
            let message = match received {
                Received::Dropped(d) => return discarded(Discarded::Frame(d)),
                Received::Message(bytes) => decode::<ToWatch>(bytes),
            };
            let answer = match message {
                Err(e) => {
                    discarded(Discarded::Malformed(e));
                    event(Event_::Body::Malformed(Malformed {}))
                }
                Ok(ToWatch { id, request: None }) => error(id, ErrorCode::Unsupported),
                Ok(ToWatch { id, request: Some(body) }) => {
                    if requests.push_back(Request { id: RequestId(id), body }).is_ok() {
                        return;
                    }
                    discarded(Discarded::Overflow);
                    error(id, ErrorCode::Busy)
                }
            };
            if outbox.push(&answer).is_err() {
                discarded(Discarded::Unanswered);
            }
        });
    }

    /// The oldest request not yet taken.
    pub fn next_request(&mut self) -> Option<Request> {
        self.requests.pop_front()
    }

    /// Queues the answer to a request.
    ///
    /// # Errors
    ///
    /// [`Full`], giving the request back to answer later.
    pub fn reply(&mut self, to: RequestId, body: Reply_::Body) -> Result<(), (Full, RequestId)> {
        let message =
            FromWatch { kind: Some(FromWatch_::Kind::Reply(Reply { to: to.0, body: Some(body) })) };
        self.outbox.push(&message).map_err(|full| (full, to))
    }

    /// Queues something the watch says unasked.
    ///
    /// # Errors
    ///
    /// [`Full`].
    pub fn event(&mut self, body: Event_::Body) -> Result<(), Full> {
        self.outbox.push(&event(body))
    }

    /// Writes the next frame to notify into `out`, sized to what one notification carries, and
    /// returns its length; `None` when there is nothing to send.
    ///
    /// # Errors
    ///
    /// [`RoomTooSmall`] if `out` leaves no byte after a frame header.
    pub fn poll_transmit(&mut self, out: &mut [u8]) -> Result<Option<usize>, RoomTooSmall> {
        self.outbox.poll_transmit(out)
    }
}

fn event(body: Event_::Body) -> FromWatch {
    FromWatch { kind: Some(FromWatch_::Kind::Event(Event { body: Some(body) })) }
}

fn error(to: u32, code: ErrorCode) -> FromWatch {
    FromWatch {
        kind: Some(FromWatch_::Kind::Reply(Reply {
            to,
            body: Some(Reply_::Body::Error(Error { code })),
        })),
    }
}

/// What a phone takes from the watch.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // no allocator to box into
pub enum Incoming {
    /// The answer to the request [`Phone::request`] numbered `to`.
    Reply {
        to: RequestId,
        body: Reply_::Body,
    },
    Event(Event_::Body),
}

/// The phone's end. It passes on only replies to its own requests, each once.
#[derive(Debug)]
pub struct Phone {
    receiver: Receiver<MAX_FROM_WATCH>,
    outbox: Outbox<MAX_TO_WATCH>,
    next_id: u32,
    waiting: Vec<u32, QUEUE>,
    incoming: Deque<Incoming, QUEUE>,
}

impl Default for Phone {
    fn default() -> Self {
        Self::new()
    }
}

impl Phone {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            receiver: Receiver::new(),
            outbox: Outbox::new(),
            next_id: 1,
            waiting: Vec::new(),
            incoming: Deque::new(),
        }
    }

    /// Queues a request, returning the number its reply will carry.
    ///
    /// # Errors
    ///
    /// [`Full`] if [`QUEUE`] requests are unanswered or queued to send.
    pub fn request(&mut self, body: ToWatch_::Request) -> Result<RequestId, Full> {
        let id = self.next_id;
        if self.waiting.is_full() {
            return Err(Full);
        }
        self.outbox.push(&ToWatch { id, request: Some(body) })?;
        let Ok(()) = self.waiting.push(id) else { unreachable!() };
        self.next_id = id.wrapping_add(1);
        Ok(RequestId(id))
    }

    /// Takes one notification from the events characteristic.
    pub fn receive(&mut self, notification: &[u8], mut discarded: impl FnMut(Discarded)) {
        let Self { receiver, waiting, incoming, .. } = self;
        receiver.receive(notification, |received| {
            let message = match received {
                Received::Dropped(d) => return discarded(Discarded::Frame(d)),
                Received::Message(bytes) => match decode::<FromWatch>(bytes) {
                    Ok(message) => message,
                    Err(e) => return discarded(Discarded::Malformed(e)),
                },
            };
            let taken = match message.kind {
                Some(FromWatch_::Kind::Reply(Reply { to, body })) => {
                    let Some(at) = waiting.iter().position(|&w| w == to) else {
                        return discarded(Discarded::Unasked { to });
                    };
                    waiting.swap_remove(at);
                    match body {
                        Some(body) => Incoming::Reply { to: RequestId(to), body },
                        None => return discarded(Discarded::Unknown),
                    }
                }
                Some(FromWatch_::Kind::Event(Event { body: Some(body) })) => Incoming::Event(body),
                Some(FromWatch_::Kind::Event(Event { body: None })) | None => {
                    return discarded(Discarded::Unknown)
                }
            };
            if incoming.push_back(taken).is_err() {
                discarded(Discarded::Overflow);
            }
        });
    }

    /// The oldest reply or event not yet taken.
    pub fn next_incoming(&mut self) -> Option<Incoming> {
        self.incoming.pop_front()
    }

    /// Writes the next frame to write into `out`, sized to what one write carries, and returns its
    /// length; `None` when there is nothing to send.
    ///
    /// # Errors
    ///
    /// [`RoomTooSmall`] if `out` leaves no byte after a frame header.
    pub fn poll_transmit(&mut self, out: &mut [u8]) -> Result<Option<usize>, RoomTooSmall> {
        self.outbox.poll_transmit(out)
    }
}

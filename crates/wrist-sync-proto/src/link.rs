//! The two ends of a connection: a [`Watch`] for as long as the link is up, and a [`Phone`] for each
//! `Hello` a client begins with. Neither does any I/O: hand each write or notification to `receive`, take what comes of
//! it, and hand `transmit` a way to send.

use core::convert::Infallible;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicU32, Ordering};

use heapless::{Deque, String, Vec};
use micropb::{DecodeError, MessageEncode, PbDecoder, WIRE_TYPE_LEN, WIRE_TYPE_VARINT};

use crate::frame::{
    payload_room, Cursor, Dropped, Received, Receiver, RoomTooSmall, Sender, HEADER,
};
use crate::{
    decode, encode, AckFile, Error, ErrorCode, Event, Event_, FileAcked, FileChunk, FileList,
    FilesChanged, FromWatch, FromWatch_, Hello, HelloReply, ListFiles, Malformed, Pong, ReadFile,
    Reply, Reply_, ToWatch, ToWatch_, PROTOCOL,
};

/// The most bytes any message encodes to, by the schema's rule; each end takes messages this long.
pub const MAX_MESSAGE: usize = 512;
/// The requests a phone may have unanswered, by the schema's rule.
pub const QUEUE: usize = 4;

const MAX_TO_WATCH: usize = max_size(<ToWatch as MessageEncode>::MAX_SIZE);
const MAX_FROM_WATCH: usize = max_size(<FromWatch as MessageEncode>::MAX_SIZE);
const _: () = assert!(MAX_TO_WATCH <= MAX_MESSAGE && MAX_FROM_WATCH <= MAX_MESSAGE);

/// Room for an answer to every request a phone may have unanswered, as many events, and an answer
/// whose last frame was delivered and reported refused.
const OUTBOX: usize = 2 * QUEUE + 1;

/// The `ToWatch.request` field numbers a [`Watch`] always handles and those [`Serves::files`] adds,
/// and the `Event.body` field numbers it always sends and those [`Serves::files`] adds.
const SESSION_FIELDS: [u32; 2] = [2, 3];
const FILE_FIELDS: [u32; 3] = [4, 5, 6];
const EVENT_FIELDS: [u32; 1] = [15];
const CHANGE_FIELDS: [u32; 1] = [1];

const fn max_size(size: Result<usize, &str>) -> usize {
    match size {
        Ok(n) => n,
        Err(_) => panic!("a field without a bound"),
    }
}

/// Something an end threw away; worth a log line.
#[derive(Debug, PartialEq)]
pub enum Discarded {
    /// A frame, by the rules of [`frame`](crate::frame).
    Frame(Dropped),
    /// A whole message that did not decode.
    Malformed(DecodeError<Infallible>),
    /// A message of a kind this crate does not know, from a newer peer.
    Unknown,
    /// An answer to no request this phone is waiting on.
    Unasked { to: u32 },
    /// A message past what this end holds for its peer.
    Overflow,
}

/// Events have a cap of their own, [`QUEUE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Other,
    /// The answer to a `Hello`.
    Hello,
    Event,
}

/// Why `transmit` sent nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum TransmitError<E> {
    /// `out` leaves no byte after a frame header, or is shorter than the frame handed out.
    RoomTooSmall,
    /// What `send` returned. The same frame goes next time.
    Refused(E),
}

/// Messages waiting to be sent.
#[derive(Debug)]
struct Outbox<const N: usize> {
    sender: Sender,
    queue: Deque<(Vec<u8, N>, Kind), OUTBOX>,
    cursor: Cursor,
    /// What was handed out and is not yet known sent.
    handed: Option<Handed>,
    /// A start frame goes before anything else.
    starts: bool,
}

#[derive(Clone, Copy, Debug)]
struct Handed {
    start: bool,
    /// Where the frame of the first message ends, if there is one.
    end: Option<usize>,
}

impl<const N: usize> Outbox<N> {
    const fn new(sender: Sender, starts: bool) -> Self {
        Self { sender, queue: Deque::new(), cursor: Cursor::new(), handed: None, starts }
    }

    fn has_room(&self, kind: Kind) -> bool {
        !self.queue.is_full()
            && (kind != Kind::Event
                || self.queue.iter().filter(|(_, k)| *k == Kind::Event).count() < QUEUE)
    }

    fn push<M: MessageEncode>(&mut self, message: &M, kind: Kind) -> bool {
        if !self.has_room(kind) {
            return false;
        }
        let mut bytes = Vec::new();
        let Ok(()) = bytes.resize(message.compute_size(), 0) else { unreachable!() };
        let Ok(_) = encode(message, &mut bytes) else { unreachable!() };
        let Ok(()) = self.queue.push_back((bytes, kind)) else { unreachable!() };
        true
    }

    /// Takes back a request no frame of which has been handed to `send`.
    fn withdraw(&mut self, id: u32) -> bool {
        let started = self.cursor.started() || self.handed.is_some();
        if started && self.queue.front().is_some_and(|(m, _)| self::id(m) == Some(id)) {
            return false;
        }
        let len = self.queue.len();
        self.queue.retain(|(m, _)| self::id(m) != Some(id));
        self.queue.len() < len
    }

    /// The next frame, or a start frame and, if there is room for all of it, the message after it.
    fn frame(&mut self, out: &mut [u8]) -> Result<Option<usize>, RoomTooSmall> {
        let Some((message, _)) = self.queue.front() else { return Ok(None) };
        let handed = if let Some(handed) = self.handed {
            handed
        } else {
            let room = payload_room(out.len())?;
            let end = if self.starts {
                (message.len() + HEADER <= room).then_some(message.len())
            } else {
                self.cursor.next_end(message.len(), room)
            };
            Handed { start: self.starts, end }
        };
        let (mut len, mut sender) = (0, self.sender.clone());
        if handed.start {
            len = sender.start(out).ok_or(RoomTooSmall)?;
            sender.started();
        }
        if let Some(end) = handed.end {
            let frame = self.cursor.frame(&sender, message, end);
            len += frame.write(&mut out[len..]).ok_or(RoomTooSmall)?;
        }
        self.handed = Some(handed);
        Ok(Some(len))
    }

    /// Drops what waits but a message part sent, which goes on to its end, and the newest answers to
    /// `Hello`s: by their order a client can tell whether another came before it or after.
    fn start_over(&mut self) {
        let part = self.cursor.started() || self.handed.is_some();
        let hellos = self.queue.iter().skip(part.into()).filter(|(_, k)| *k == Kind::Hello).count();
        let (mut first, mut old) = (part, hellos.saturating_sub(QUEUE - 1));
        self.queue.retain(|(_, kind)| {
            if core::mem::take(&mut first) {
                return true;
            }
            if *kind != Kind::Hello {
                return false;
            }
            let keep = old == 0;
            old = old.saturating_sub(1);
            keep
        });
    }

    fn sent(&mut self) {
        let Some(Handed { start, end }) = self.handed.take() else { return };
        if start {
            self.sender.started();
            self.starts = false;
        }
        let Some(end) = end else { return };
        self.cursor.sent(&mut self.sender, end);
        if self.queue.front().is_some_and(|(m, _)| m.len() == end) {
            self.queue.pop_front();
            self.cursor = Cursor::new();
        }
    }

    fn transmit<E>(
        &mut self,
        out: &mut [u8],
        send: impl FnOnce(&[u8]) -> Result<(), E>,
    ) -> Result<bool, TransmitError<E>> {
        let Some(len) = self.frame(out).map_err(|RoomTooSmall| TransmitError::RoomTooSmall)? else {
            return Ok(false);
        };
        send(&out[..len]).map_err(TransmitError::Refused)?;
        self.sent();
        Ok(true)
    }
}

/// The last field 1 of a message, whether or not the rest decodes.
enum FieldOne<'a> {
    /// Its value and what follows.
    At(&'a [u8]),
    /// The message reads whole without one.
    Absent,
    Unreadable,
}

fn field_one(bytes: &[u8], wire_type: u8) -> FieldOne<'_> {
    let mut decoder = PbDecoder::new(bytes);
    let (mut last, mut whole) = (None, true);
    while decoder.bytes_read() < bytes.len() {
        let Ok(tag) = decoder.decode_tag() else {
            whole = false;
            break;
        };
        if tag.field_num() == 1 && tag.wire_type() == wire_type {
            last = Some(decoder.bytes_read());
        }
        if decoder.skip_wire_value(tag.wire_type()).is_err() {
            whole = false;
            break;
        }
    }
    match (last.map(|at| &bytes[at..]), whole) {
        (Some(value), _) => FieldOne::At(value),
        (None, true) => FieldOne::Absent,
        (None, false) => FieldOne::Unreadable,
    }
}

/// A [`ToWatch`]'s `id`, or a [`Reply`]'s `to`, whether or not the rest decodes.
fn id(bytes: &[u8]) -> Option<u32> {
    match field_one(bytes, WIRE_TYPE_VARINT) {
        FieldOne::At(value) => PbDecoder::new(value).decode_varint32().ok(),
        FieldOne::Absent => Some(0),
        FieldOne::Unreadable => None,
    }
}

/// A [`FromWatch`] reply's `to`, whether or not the rest decodes.
fn reply_to(bytes: &[u8]) -> Option<u32> {
    let FieldOne::At(reply) = field_one(bytes, WIRE_TYPE_LEN) else { return None };
    let mut decoder = PbDecoder::new(reply);
    let len = usize::try_from(decoder.decode_varint32().ok()?).ok()?;
    id(decoder.into_reader().get(..len)?)
}

static WATCHES: AtomicU32 = AtomicU32::new(0);

/// Where the answer to one request goes, and what kind it must be. Only the [`Watch`] that took the
/// request makes one, and [`Watch::reply`] uses it up.
#[derive(Debug, PartialEq, Eq)]
#[must_use = "a request not answered leaves the phone waiting"]
pub struct ReplyTo<T> {
    watch: u32,
    id: u32,
    at: u64,
    answer: PhantomData<fn() -> T>,
}

/// What answers a kind of request.
pub trait Answer {
    #[doc(hidden)]
    fn body(self) -> Reply_::Body;
}

impl Answer for Pong {
    fn body(self) -> Reply_::Body {
        Reply_::Body::Pong(self)
    }
}

impl Answer for FileList {
    fn body(self) -> Reply_::Body {
        Reply_::Body::Files(self)
    }
}

impl Answer for FileChunk {
    fn body(self) -> Reply_::Body {
        Reply_::Body::Chunk(self)
    }
}

impl Answer for FileAcked {
    fn body(self) -> Reply_::Body {
        Reply_::Body::Acked(self)
    }
}

/// What a firmware does past `Hello` and `Ping`, as its `HelloReply` names it; a [`Watch`] answers
/// the requests not served `UNSUPPORTED` itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Serves {
    /// `ListFiles`, `ReadFile` and `AckFile`, and `FilesChanged` by [`Watch::files_changed`].
    pub files: bool,
}

/// A request for the firmware to answer.
#[derive(Debug, PartialEq)]
#[must_use = "a request not answered leaves the phone waiting"]
pub enum Request {
    Ping(ReplyTo<Pong>),
    ListFiles(ReplyTo<FileList>, ListFiles),
    ReadFile(ReplyTo<FileChunk>, ReadFile),
    AckFile(ReplyTo<FileAcked>, AckFile),
}

/// What [`Watch::reply`] was given.
type Answering<T> = (ReplyTo<T>, Result<T, ErrorCode>);

/// Why [`Watch::reply`] or [`Watch::refuse`] queued nothing.
#[derive(Debug, PartialEq)]
pub enum Unsent<T> {
    /// The queue to send is full; what was given comes back to send later.
    Full(T),
    /// The request came on an earlier connection, or before the last `Hello`.
    Stale,
}

/// The watch's end. It answers by itself what needs no firmware.
#[derive(Debug)]
pub struct Watch {
    id: u32,
    firmware: String<64>,
    serves: Serves,
    greeted: bool,
    receiver: Receiver<MAX_MESSAGE>,
    outbox: Outbox<MAX_FROM_WATCH>,
    requests: Deque<Request, QUEUE>,
    /// Files changed, and the phone is yet to be told or to begin a list.
    changed: bool,
}

impl Watch {
    /// The end of a new connection, for firmware whose version is `firmware` and that answers
    /// what `serves` names.
    #[must_use]
    pub fn new(firmware: String<64>, serves: Serves) -> Self {
        Self {
            id: WATCHES.fetch_add(1, Ordering::Relaxed),
            firmware,
            serves,
            greeted: false,
            receiver: Receiver::new(),
            outbox: Outbox::new(Sender::starting_at(0), false),
            requests: Deque::new(),
            changed: false,
        }
    }

    /// Takes one write to the control characteristic, which came at `now`, for [`ReplyTo::at`].
    pub fn receive(&mut self, now: u64, write: &[u8], mut discarded: impl FnMut(Discarded)) {
        let Self { id: watch, firmware, serves, greeted, receiver, outbox, requests, changed } =
            self;
        receiver.receive(write, |received| {
            let answer = match received {
                Received::Dropped(d @ Dropped::TooLong { .. }) => {
                    discarded(Discarded::Frame(d));
                    malformed()
                }
                Received::Dropped(d) => return discarded(Discarded::Frame(d)),
                Received::Message(bytes) => match decode::<ToWatch>(bytes) {
                    Err(e) => {
                        discarded(Discarded::Malformed(e));
                        id(bytes).map_or_else(malformed, |id| error(id, ErrorCode::Malformed))
                    }
                    Ok(ToWatch { id, request: Some(ToWatch_::Request::Hello(hello)) }) => {
                        let answer = greet(&hello, firmware, *serves);
                        // Perhaps another program: what the last one asked is not its.
                        *watch = WATCHES.fetch_add(1, Ordering::Relaxed);
                        requests.clear();
                        outbox.start_over();
                        *changed = false;
                        *greeted = !matches!(answer, Reply_::Body::Error(_));
                        if !outbox.push(&reply(id, answer), Kind::Hello) {
                            discarded(Discarded::Overflow);
                        }
                        return;
                    }
                    Ok(ToWatch { id, .. }) if !*greeted => error(id, ErrorCode::NoHello),
                    Ok(ToWatch { id, request }) => {
                        let Some(request) =
                            request.and_then(|r| taken(ReplyTo::new(*watch, id, now), r, *serves))
                        else {
                            return queue(
                                outbox,
                                &error(id, ErrorCode::Unsupported),
                                &mut discarded,
                            );
                        };
                        if requests.push_back(request).is_ok() {
                            return;
                        }
                        error(id, ErrorCode::Busy)
                    }
                },
            };
            queue(outbox, &answer, &mut discarded);
        });
    }

    /// Whether an answer to `to` would go to who asked: nobody has said `Hello` since.
    #[must_use]
    pub fn awaits<T>(&self, to: &ReplyTo<T>) -> bool {
        to.watch == self.id
    }

    /// The oldest request not yet taken.
    pub fn next_request(&mut self) -> Option<Request> {
        let request = self.requests.pop_front();
        if matches!(request, Some(Request::ListFiles(..))) {
            // What changed until now is in the list; a client whose list fails asks again.
            self.changed = false;
        }
        request
    }

    /// Files became `READY`, and a list begun now would give them. A phone that has said `Hello` is
    /// told once, however often this is said, unless it begins a list first.
    pub fn files_changed(&mut self) {
        self.changed |= self.greeted && self.serves.files;
    }

    /// Queues the answer to a request: what it asked for, or why not.
    ///
    /// # Errors
    ///
    /// [`Unsent`].
    pub fn reply<T: Answer>(
        &mut self,
        to: ReplyTo<T>,
        answer: Result<T, ErrorCode>,
    ) -> Result<(), Unsent<Answering<T>>> {
        if !self.awaits(&to) {
            return Err(Unsent::Stale);
        }
        if !self.outbox.has_room(Kind::Other) {
            return Err(Unsent::Full((to, answer)));
        }
        let body = match answer {
            Ok(answer) => answer.body(),
            Err(code) => Reply_::Body::Error(Error { code }),
        };
        self.outbox.push(&reply(to.id, body), Kind::Other);
        Ok(())
    }

    /// Answers `request` with `code`, whatever it asked for.
    ///
    /// # Errors
    ///
    /// [`Unsent`].
    pub fn refuse(&mut self, request: Request, code: ErrorCode) -> Result<(), Unsent<Request>> {
        fn back<T>(
            unsent: Unsent<Answering<T>>,
            request: impl FnOnce(ReplyTo<T>) -> Request,
        ) -> Unsent<Request> {
            match unsent {
                Unsent::Full((to, _)) => Unsent::Full(request(to)),
                Unsent::Stale => Unsent::Stale,
            }
        }
        match request {
            Request::Ping(to) => self.reply(to, Err(code)).map_err(|u| back(u, Request::Ping)),
            Request::ListFiles(to, r) => {
                self.reply(to, Err(code)).map_err(|u| back(u, |to| Request::ListFiles(to, r)))
            }
            Request::ReadFile(to, r) => {
                self.reply(to, Err(code)).map_err(|u| back(u, |to| Request::ReadFile(to, r)))
            }
            Request::AckFile(to, r) => {
                self.reply(to, Err(code)).map_err(|u| back(u, |to| Request::AckFile(to, r)))
            }
        }
    }

    /// Queues something the watch says unasked.
    ///
    /// # Errors
    ///
    /// The event back, if [`QUEUE`] events are already waiting to be sent.
    pub fn event(&mut self, body: Event_::Body) -> Result<(), Event_::Body> {
        if self.outbox.push(&event(body), Kind::Event) {
            Ok(())
        } else {
            Err(body)
        }
    }

    /// Writes the next frame into `out`, sized to what one notification carries, and hands it to `send`.
    /// Returns whether there was one.
    ///
    /// # Errors
    ///
    /// [`TransmitError`]; nothing is lost.
    pub fn transmit<E>(
        &mut self,
        out: &mut [u8],
        send: impl FnOnce(&[u8]) -> Result<(), E>,
    ) -> Result<bool, TransmitError<E>> {
        self.say_changed();
        self.outbox.transmit(out, send)
    }

    /// Queues that files changed, if there is room; if not, what fills it goes first.
    fn say_changed(&mut self) {
        let said = event(Event_::Body::FilesChanged(FilesChanged {}));
        self.changed = self.changed && !self.outbox.push(&said, Kind::Event);
    }

    /// Writes the next frame into `out`, sized to what one notification carries, for a transport
    /// that learns later whether it went; its length, `None` with nothing to send. The same frame
    /// comes again until [`Watch::sent`].
    ///
    /// # Errors
    ///
    /// [`RoomTooSmall`] if `out` leaves no byte after a frame header, or is shorter than the frame
    /// handed out.
    pub fn frame(&mut self, out: &mut [u8]) -> Result<Option<usize>, RoomTooSmall> {
        self.say_changed();
        self.outbox.frame(out)
    }

    /// The frame [`Watch::frame`] wrote went.
    pub fn sent(&mut self) {
        self.outbox.sent();
    }

    /// Whether a frame waits to be sent.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.changed || !self.outbox.queue.is_empty()
    }
}

impl<T> ReplyTo<T> {
    fn new(watch: u32, id: u32, at: u64) -> Self {
        Self { watch, id, at, answer: PhantomData }
    }

    /// When the request came, as [`Watch::receive_at`] was told.
    #[must_use]
    pub fn at(&self) -> u64 {
        self.at
    }
}

/// `request` ready for the firmware to answer through `to`; `None` for `Hello` and for one it does
/// not serve.
fn taken(
    ReplyTo { watch, id, at, .. }: ReplyTo<()>,
    request: ToWatch_::Request,
    serves: Serves,
) -> Option<Request> {
    use ToWatch_::Request as R;
    Some(match request {
        R::Ping(_) => Request::Ping(ReplyTo::new(watch, id, at)),
        R::ListFiles(r) if serves.files => Request::ListFiles(ReplyTo::new(watch, id, at), r),
        R::ReadFile(r) if serves.files => Request::ReadFile(ReplyTo::new(watch, id, at), r),
        R::AckFile(r) if serves.files => Request::AckFile(ReplyTo::new(watch, id, at), r),
        R::Hello(_) | R::ListFiles(_) | R::ReadFile(_) | R::AckFile(_) => return None,
    })
}

fn queue(
    outbox: &mut Outbox<MAX_FROM_WATCH>,
    answer: &FromWatch,
    discarded: &mut impl FnMut(Discarded),
) {
    let kind = match answer.kind {
        Some(FromWatch_::Kind::Event(_)) => Kind::Event,
        _ => Kind::Other,
    };
    if !outbox.push(answer, kind) {
        discarded(Discarded::Overflow);
    }
}

fn greet(hello: &Hello, firmware: &String<64>, serves: Serves) -> Reply_::Body {
    if !(hello.protocol_min..=hello.protocol_max).contains(&PROTOCOL) {
        return Reply_::Body::Error(Error { code: ErrorCode::Protocol });
    }
    let mut requests = Vec::from_slice(&SESSION_FIELDS).unwrap_or_default();
    if serves.files {
        let Ok(()) = requests.extend_from_slice(&FILE_FIELDS) else { unreachable!() };
    }
    let mut events = Vec::new();
    if serves.files {
        let Ok(()) = events.extend_from_slice(&CHANGE_FIELDS) else { unreachable!() };
    }
    let Ok(()) = events.extend_from_slice(&EVENT_FIELDS) else { unreachable!() };
    Reply_::Body::Hello(HelloReply {
        protocol: PROTOCOL,
        firmware: firmware.clone(),
        requests,
        events,
    })
}

fn reply(to: u32, body: Reply_::Body) -> FromWatch {
    FromWatch { kind: Some(FromWatch_::Kind::Reply(Reply { to, body: Some(body) })) }
}

fn error(to: u32, code: ErrorCode) -> FromWatch {
    reply(to, Reply_::Body::Error(Error { code }))
}

fn event(body: Event_::Body) -> FromWatch {
    FromWatch { kind: Some(FromWatch_::Kind::Event(Event { body: Some(body) })) }
}

fn malformed() -> FromWatch {
    event(Event_::Body::Malformed(Malformed {}))
}

/// A request's number on this phone's connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(u32);

impl RequestId {
    /// The number, for a log line.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

/// No room for a request: [`QUEUE`] are unanswered, answered and not yet taken, or given up after
/// they went, or the queue to send is full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// What a phone takes from the watch.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // no allocator to box into
pub enum Incoming {
    /// The answer to the request numbered `to`.
    Reply {
        to: RequestId,
        body: Reply_::Body,
    },
    /// An answer to `to` that did not decode or is of a kind this crate does not know.
    Unreadable {
        to: RequestId,
    },
    Event(Event_::Body),
    /// Another program has said `Hello` since on this connection, and is the one answered now: this
    /// one stops.
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Waiting,
    /// Answered, and the answer not yet taken.
    Answered,
    /// Given up, and the answer not yet come.
    Abandoned,
}

/// The phone's end. Each request ends in one [`Incoming`] that names it, unless given up or
/// [`Incoming::Replaced`]. To begin again on the same connection, make another.
#[derive(Debug)]
pub struct Phone {
    receiver: Receiver<MAX_MESSAGE>,
    outbox: Outbox<MAX_TO_WATCH>,
    hello: RequestId,
    greeted: bool,
    replaced: bool,
    next_id: u32,
    requests: Vec<(u32, Wait), QUEUE>,
    incoming: Deque<Incoming, { 2 * QUEUE + 1 }>,
}

impl Phone {
    /// The end of a connection; its first request is `hello`. `frame` and `id`, the first frame's
    /// number and `hello`'s, are drawn at random: another program may have used the connection.
    #[must_use]
    pub fn new(hello: Hello, frame: u16, id: u32) -> Self {
        let id = id.max(1);
        let mut phone = Self {
            receiver: Receiver::new(),
            outbox: Outbox::new(Sender::starting_at(frame), true),
            hello: RequestId(id),
            greeted: false,
            replaced: false,
            next_id: id,
            requests: Vec::new(),
            incoming: Deque::new(),
        };
        let Ok(_) = phone.request(ToWatch_::Request::Hello(hello)) else { unreachable!() };
        phone
    }

    /// The number of the `Hello`.
    #[must_use]
    pub fn hello(&self) -> RequestId {
        self.hello
    }

    /// Queues a request, returning the number its answer will carry.
    ///
    /// # Errors
    ///
    /// [`Full`].
    pub fn request(&mut self, body: ToWatch_::Request) -> Result<RequestId, Full> {
        if self.requests.is_full() || !self.outbox.has_room(Kind::Other) {
            return Err(Full);
        }
        let mut id = self.next_id;
        for _ in 0..QUEUE {
            if self.requests.iter().all(|&(w, _)| w != id) {
                break;
            }
            id = after(id);
        }
        self.next_id = after(id);
        let true = self.outbox.push(&ToWatch { id, request: Some(body) }, Kind::Other) else {
            unreachable!()
        };
        let Ok(()) = self.requests.push((id, Wait::Waiting)) else { unreachable!() };
        Ok(RequestId(id))
    }

    /// Stops waiting for `id`'s answer, as after a timeout: a request not yet sent is not sent,
    /// and an answer that comes later is [`Discarded::Unasked`]. Returns whether it was waiting.
    pub fn give_up(&mut self, id: RequestId) -> bool {
        let Some(at) =
            self.requests.iter().position(|&(w, wait)| w == id.0 && wait == Wait::Waiting)
        else {
            return false;
        };
        if self.outbox.withdraw(id.0) {
            self.requests.swap_remove(at);
        } else {
            self.requests[at].1 = Wait::Abandoned;
        }
        true
    }

    /// Takes one notification from the events characteristic.
    pub fn receive(&mut self, notification: &[u8], mut discarded: impl FnMut(Discarded)) {
        let Self { receiver, requests, incoming, hello, greeted, replaced, .. } = self;
        receiver.receive(notification, |received| {
            let bytes = match received {
                Received::Dropped(d) => return discarded(Discarded::Frame(d)),
                Received::Message(bytes) => bytes,
            };
            let (to, body) = match decode::<FromWatch>(bytes) {
                Ok(FromWatch { kind: Some(FromWatch_::Kind::Reply(Reply { to, body })) }) => {
                    (to, body)
                }
                Ok(FromWatch {
                    kind: Some(FromWatch_::Kind::Event(Event { body: Some(body) })),
                }) => {
                    if incoming.iter().filter(|i| matches!(i, Incoming::Event(_))).count() == QUEUE
                    {
                        return discarded(Discarded::Overflow);
                    }
                    let Ok(()) = incoming.push_back(Incoming::Event(body)) else { unreachable!() };
                    return;
                }
                Ok(_) => return discarded(Discarded::Unknown),
                Err(e) => {
                    discarded(Discarded::Malformed(e));
                    let Some(to) = reply_to(bytes) else { return };
                    (to, None)
                }
            };
            // Before its own is answered, another's came before it.
            if *greeted && to != hello.0 && matches!(body, Some(Reply_::Body::Hello(_))) {
                if !*replaced {
                    *replaced = true;
                    let Ok(()) = incoming.push_back(Incoming::Replaced) else { unreachable!() };
                }
                return;
            }
            *greeted |= to == hello.0;
            let Some(at) = requests.iter().position(|&(w, wait)| w == to && wait != Wait::Answered)
            else {
                return discarded(Discarded::Unasked { to });
            };
            if requests[at].1 == Wait::Abandoned {
                requests.swap_remove(at);
                return discarded(Discarded::Unasked { to });
            }
            requests[at].1 = Wait::Answered;
            let to = RequestId(to);
            let taken = match body {
                Some(body) => Incoming::Reply { to, body },
                None => Incoming::Unreadable { to },
            };
            let Ok(()) = incoming.push_back(taken) else { unreachable!() };
        });
    }

    /// The oldest answer or event not yet taken.
    pub fn next_incoming(&mut self) -> Option<Incoming> {
        let next = self.incoming.pop_front()?;
        if let Incoming::Reply { to, .. } | Incoming::Unreadable { to } = next {
            self.requests.retain(|&(w, _)| w != to.0);
        }
        Some(next)
    }

    /// Writes the next frame into `out`, sized to what one write carries, and hands it to `send`.
    /// Returns whether there was one.
    ///
    /// # Errors
    ///
    /// [`TransmitError`]; nothing is lost.
    pub fn transmit<E>(
        &mut self,
        out: &mut [u8],
        send: impl FnOnce(&[u8]) -> Result<(), E>,
    ) -> Result<bool, TransmitError<E>> {
        self.outbox.transmit(out, send)
    }
}

/// The number after `id`, never 0.
fn after(id: u32) -> u32 {
    id.wrapping_add(1).max(1)
}

/// Misuse the types rule out.
///
/// An answer of the wrong kind:
///
/// ```compile_fail
/// # use wrist_sync_proto::link::{Request, Watch};
/// # let mut watch = Watch::new(Default::default(), Default::default());
/// let Some(Request::Ping(to)) = watch.next_request() else { return };
/// watch.reply(to, Ok(wrist_sync_proto::HelloReply::default()));
/// ```
///
/// Answering twice:
///
/// ```compile_fail
/// # use wrist_sync_proto::link::{Request, Watch};
/// # use wrist_sync_proto::Pong;
/// # let mut watch = Watch::new(Default::default(), Default::default());
/// let Some(Request::Ping(to)) = watch.next_request() else { return };
/// watch.reply(to, Ok(Pong {}));
/// watch.reply(to, Ok(Pong {}));
/// ```
///
/// Answering with a phone's number:
///
/// ```compile_fail
/// # use wrist_sync_proto::link::{Phone, Watch};
/// # use wrist_sync_proto::{Ping, Pong, ToWatch_};
/// # let mut watch = Watch::new(Default::default(), Default::default());
/// # let mut phone = Phone::new(Default::default(), 0, 1);
/// let id = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
/// watch.reply(id, Ok(Pong {}));
/// ```

#[cfg(doctest)]
struct Misuse;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ping;

    #[test]
    fn a_number_still_in_use_is_skipped_when_numbers_wrap() {
        let mut phone = Phone::new(Hello::default(), 0, 1);
        assert!(phone.give_up(phone.hello()));
        phone.next_id = u32::MAX;
        let ping = || ToWatch_::Request::Ping(Ping {});
        let ids: [_; 3] = core::array::from_fn(|_| phone.request(ping()).unwrap().get());
        assert_eq!(ids, [u32::MAX, 1, 2]);
        phone.next_id = 1;
        assert_eq!(phone.request(ping()).map(RequestId::get), Ok(3));
    }
}

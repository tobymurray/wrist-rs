use proptest::prelude::*;
use wrist_sync_proto::frame::{Dropped, Received, Receiver, RoomTooSmall, Sender, HEADER};
use wrist_sync_proto::link::{Discarded, Full, Incoming, Phone, Watch, QUEUE};
use wrist_sync_proto::{
    decode, encode, Error, ErrorCode, Event_, FromWatch, FromWatch_, Hello, Malformed, Ping, Pong,
    Reply, Reply_, ToWatch, ToWatch_,
};

/// Every frame `poll` gives, as values of at most `room` bytes.
fn drain(
    room: usize,
    mut poll: impl FnMut(&mut [u8]) -> Result<Option<usize>, RoomTooSmall>,
) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut value = vec![0; room];
    while let Some(n) = poll(&mut value).unwrap() {
        out.push(value[..n].to_vec());
    }
    out
}

fn to_watch(phone: &mut Phone, watch: &mut Watch) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    for write in drain(20, |out| phone.poll_transmit(out)) {
        watch.receive(&write, |d| discarded.push(d));
    }
    discarded
}

fn to_phone(watch: &mut Watch, phone: &mut Phone) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    for notification in drain(20, |out| watch.poll_transmit(out)) {
        phone.receive(&notification, |d| discarded.push(d));
    }
    discarded
}

fn hello() -> ToWatch_::Request {
    ToWatch_::Request::Hello(Hello {
        client: "Gadgetbridge".try_into().unwrap(),
        client_version: "0.89.0".try_into().unwrap(),
        protocol_min: 1,
        protocol_max: 1,
    })
}

fn error(code: ErrorCode) -> Reply_::Body {
    Reply_::Body::Error(Error { code })
}

fn reply(to: u32, body: Reply_::Body) -> FromWatch {
    FromWatch { kind: Some(FromWatch_::Kind::Reply(Reply { to, body: Some(body) })) }
}

fn ping(id: u32) -> ToWatch {
    ToWatch { id, request: Some(ToWatch_::Request::Ping(Ping {})) }
}

fn encoded(message: &ToWatch) -> Vec<u8> {
    let mut out = vec![0; 64];
    let n = encode(message, &mut out).unwrap();
    out.truncate(n);
    out
}

/// Writes `message`'s frames to the watch as a phone that bypasses [`Phone`] would.
fn write_raw(watch: &mut Watch, sender: &mut Sender, message: &[u8]) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    for frame in sender.frames(message, 20).unwrap() {
        let mut write = [0; 20];
        let n = frame.write(&mut write).unwrap();
        watch.receive(&write[..n], |d| discarded.push(d));
    }
    discarded
}

/// Everything the watch has queued to notify, decoded.
fn watch_said(watch: &mut Watch) -> Vec<FromWatch> {
    let mut receiver = Receiver::<512>::new();
    let mut said = Vec::new();
    for notification in drain(20, |out| watch.poll_transmit(out)) {
        receiver.receive(&notification, |r| match r {
            Received::Message(m) => said.push(decode(m).unwrap()),
            Received::Dropped(d) => panic!("{d:?}"),
        });
    }
    said
}

#[test]
fn a_request_and_its_reply_cross_in_frames_once_each() {
    let (mut phone, mut watch) = (Phone::new(), Watch::new());
    let id = phone.request(hello()).unwrap();
    let writes = drain(20, |out| phone.poll_transmit(out));
    assert!(writes.len() > 1);
    for write in writes.iter().chain(writes.iter()) {
        watch.receive(write, |d| assert!(matches!(d, Discarded::Frame(Dropped::Repeat { .. }))));
    }
    let request = watch.next_request().unwrap();
    assert_eq!((request.id.get(), request.body), (id.get(), hello()));
    assert_eq!(watch.next_request(), None);

    watch.reply(request.id, Reply_::Body::Pong(Pong {})).unwrap();
    assert_eq!(to_phone(&mut watch, &mut phone), []);
    assert_eq!(
        phone.next_incoming(),
        Some(Incoming::Reply { to: id, body: Reply_::Body::Pong(Pong {}) })
    );
    assert_eq!(phone.next_incoming(), None);
}

#[test]
fn the_watch_answers_a_request_it_does_not_know() {
    let mut watch = Watch::new();
    let discarded =
        write_raw(&mut watch, &mut Sender::default(), &[0x08, 0x07, 0x9A, 0x06, 0x01, b'x']);
    assert_eq!(discarded, []);
    assert_eq!(watch.next_request(), None);
    assert_eq!(watch_said(&mut watch), [reply(7, error(ErrorCode::Unsupported))]);
}

#[test]
fn the_watch_answers_a_write_that_does_not_decode() {
    let (mut phone, mut watch) = (Phone::new(), Watch::new());
    let mut discarded = Vec::new();
    watch.receive(&[0, 0, 0, 2, 0, 0x08, 0x80], |d| discarded.push(d));
    assert!(matches!(discarded[..], [Discarded::Malformed(_)]), "{discarded:?}");
    assert_eq!(to_phone(&mut watch, &mut phone), []);
    assert_eq!(phone.next_incoming(), Some(Incoming::Event(Event_::Body::Malformed(Malformed {}))));
}

#[test]
fn the_watch_answers_busy_past_its_queue() {
    let mut watch = Watch::new();
    let mut sender = Sender::default();
    for id in 1..=u32::try_from(QUEUE).unwrap() {
        assert_eq!(write_raw(&mut watch, &mut sender, &encoded(&ping(id))), []);
    }
    let past = u32::try_from(QUEUE).unwrap() + 1;
    assert_eq!(write_raw(&mut watch, &mut sender, &encoded(&ping(past))), [Discarded::Overflow]);
    assert_eq!(std::iter::from_fn(|| watch.next_request()).count(), QUEUE);
    assert_eq!(watch_said(&mut watch), [reply(past, error(ErrorCode::Busy))]);
}

#[test]
fn a_phone_waits_for_at_most_its_queue_and_drops_replies_it_never_asked() {
    let (mut phone, mut watch) = (Phone::new(), Watch::new());
    for _ in 0..QUEUE {
        phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    }
    assert_eq!(phone.request(ToWatch_::Request::Ping(Ping {})), Err(Full));
    write_raw(&mut watch, &mut Sender::default(), &encoded(&ping(99)));
    let request = watch.next_request().unwrap();
    watch.reply(request.id, Reply_::Body::Pong(Pong {})).unwrap();
    assert_eq!(to_phone(&mut watch, &mut phone), [Discarded::Unasked { to: 99 }]);
    assert_eq!(phone.next_incoming(), None);
}

#[test]
fn a_reply_comes_through_once_whatever_the_watch_repeats() {
    let (mut phone, mut watch) = (Phone::new(), Watch::new());
    let id = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    to_watch(&mut phone, &mut watch);
    let request = watch.next_request().unwrap();
    watch.reply(request.id, Reply_::Body::Pong(Pong {})).unwrap();
    let notifications = drain(20, |out| watch.poll_transmit(out));
    let mut discarded = Vec::new();
    for n in notifications.iter().chain(notifications.iter()) {
        phone.receive(n, |d| discarded.push(d));
    }
    assert!(discarded.iter().all(|d| matches!(d, Discarded::Frame(Dropped::Repeat { .. }))));
    assert_eq!(
        phone.next_incoming(),
        Some(Incoming::Reply { to: id, body: Reply_::Body::Pong(Pong {}) })
    );
    assert_eq!(phone.next_incoming(), None);
}

#[test]
fn a_full_outbox_gives_the_request_back() {
    let (mut phone, mut watch) = (Phone::new(), Watch::new());
    for _ in 0..QUEUE {
        phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    }
    to_watch(&mut phone, &mut watch);
    let mut requests: Vec<_> = std::iter::from_fn(|| watch.next_request()).collect();
    let last = requests.pop().unwrap();
    for request in requests {
        watch.reply(request.id, Reply_::Body::Pong(Pong {})).unwrap();
    }
    watch.event(Event_::Body::Malformed(Malformed {})).unwrap();
    let (full, id) = watch.reply(last.id, Reply_::Body::Pong(Pong {})).unwrap_err();
    assert_eq!((full, id.get()), (Full, 4));
}

#[test]
fn a_value_must_leave_room_after_the_header() {
    let mut phone = Phone::new();
    phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    assert_eq!(phone.poll_transmit(&mut [0; HEADER]), Err(RoomTooSmall));
    assert!(phone.poll_transmit(&mut [0; HEADER + 1]).unwrap().is_some());
}

proptest! {
    /// Whatever the value size, which may change between frames as the MTU does, a request crosses
    /// whole.
    #[test]
    fn a_request_crosses_at_any_value_sizes(rooms in proptest::collection::vec((HEADER + 1)..64usize, 1..64)) {
        let (mut phone, mut watch) = (Phone::new(), Watch::new());
        let id = phone.request(hello()).unwrap();
        let mut value = [0; 64];
        let mut i = 0;
        while let Some(n) = phone.poll_transmit(&mut value[..rooms[i % rooms.len()]]).unwrap() {
            watch.receive(&value[..n], |d| panic!("{d:?}"));
            i += 1;
        }
        let request = watch.next_request().unwrap();
        prop_assert_eq!((request.id.get(), request.body), (id.get(), hello()));
    }
}

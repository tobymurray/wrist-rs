use proptest::prelude::*;
use std::convert::Infallible;

use wrist_sync_proto::frame::{Dropped, Received, Receiver, Sender, HEADER};
use wrist_sync_proto::link::{
    Discarded, Full, Incoming, Phone, ReplyTo, Request, RequestId, Serves, TransmitError, Unsent,
    Watch, MAX_MESSAGE, QUEUE,
};
use wrist_sync_proto::{
    decode, encode, AckFile, Archive, Error, ErrorCode, Event, Event_, FileAcked, FileChunk,
    FileEnd, FileInfo, FileKind, FileList, FileState, FilesChanged, FromWatch, FromWatch_, Hello,
    HelloReply, ListFiles, Malformed, Ping, Pong, ReadFile, Reply, Reply_, ToWatch, ToWatch_,
    PROTOCOL,
};

const VALUE: usize = 20;
const SENT: Result<(), Infallible> = Ok(());
/// More frames than any test sends: a mutant that never runs out fails, not fills memory.
const FRAMES: usize = 4096;

/// Calls `transmit` until it has nothing to send.
fn pump<E: std::fmt::Debug>(mut transmit: impl FnMut() -> Result<bool, E>) {
    for _ in 0..FRAMES {
        if !transmit().unwrap() {
            return;
        }
    }
    panic!("frames without end");
}

fn watch() -> Watch {
    Watch::new("0.7.0".try_into().unwrap(), Serves::default())
}

fn hello() -> Hello {
    Hello {
        client: "Gadgetbridge".try_into().unwrap(),
        client_version: "0.89.0".try_into().unwrap(),
        protocol_min: PROTOCOL,
        protocol_max: PROTOCOL,
    }
}

/// A phone whose `Hello` is numbered 1.
fn new_phone(hello: Hello) -> Phone {
    Phone::new(hello, 0, 1)
}

/// Sends the start frame alone.
fn start(phone: &mut Phone, watch: &mut Watch) {
    let sent = phone.transmit(&mut [0; VALUE], |f| {
        assert_eq!(f.len(), HEADER);
        watch.receive(0, f, |d| panic!("{d:?}"));
        SENT
    });
    assert_eq!(sent, Ok(true));
}

#[test]
fn a_request_says_when_it_came() {
    let (mut phone, mut watch) = (new_phone(hello()), watch());
    for now in [5, 900] {
        if now == 900 {
            phone.request(ping()).unwrap();
        }
        pump(|| {
            phone.transmit(&mut [0; VALUE], |f| {
                watch.receive(now, f, |d| panic!("{d:?}"));
                SENT
            })
        });
    }
    let Some(Request::Ping(to)) = watch.next_request() else { panic!() };
    assert_eq!(to.at(), 900);
}

fn ping() -> ToWatch_::Request {
    ToWatch_::Request::Ping(Ping {})
}

fn pong(to: RequestId) -> Incoming {
    Incoming::Reply { to, body: Reply_::Body::Pong(Pong {}) }
}

fn phone_to_watch(phone: &mut Phone, watch: &mut Watch) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    let mut value = [0; VALUE];
    pump(|| {
        phone.transmit(&mut value, |f| SENT.map(|()| watch.receive(0, f, |d| discarded.push(d))))
    });
    discarded
}

fn watch_to_phone(watch: &mut Watch, phone: &mut Phone) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    let mut value = [0; VALUE];
    pump(|| watch.transmit(&mut value, |f| SENT.map(|()| phone.receive(f, |d| discarded.push(d)))));
    discarded
}

/// A connected pair, past `Hello`.
fn connected() -> (Phone, Watch) {
    let (mut phone, mut watch) = (new_phone(hello()), watch());
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
    assert_eq!(watch_to_phone(&mut watch, &mut phone), []);
    let Some(Incoming::Reply { to: _, body: Reply_::Body::Hello(_) }) = phone.next_incoming()
    else {
        panic!()
    };
    (phone, watch)
}

fn encoded<M: micropb::MessageEncode>(message: &M) -> Vec<u8> {
    let mut out = vec![0; MAX_MESSAGE];
    let n = encode(message, &mut out).unwrap();
    out.truncate(n);
    out
}

/// Sends `message` in frames as a peer other than this crate's would.
fn raw(sender: &mut Sender, message: &[u8], mut take: impl FnMut(&[u8])) {
    for frame in sender.frames(message, 244).unwrap().take(FRAMES) {
        let mut value = [0; 244];
        let n = frame.write(&mut value).unwrap();
        take(&value[..n]);
    }
}

fn write_raw(watch: &mut Watch, sender: &mut Sender, message: &[u8]) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    raw(sender, message, |w| watch.receive(0, w, |d| discarded.push(d)));
    discarded
}

fn notify_raw(phone: &mut Phone, sender: &mut Sender, message: &[u8]) -> Vec<Discarded> {
    let mut discarded = Vec::new();
    raw(sender, message, |n| phone.receive(n, |d| discarded.push(d)));
    discarded
}

/// Everything the watch has to notify, decoded.
fn watch_said(watch: &mut Watch) -> Vec<FromWatch> {
    let mut receiver = Receiver::<MAX_MESSAGE>::new();
    let mut said = Vec::new();
    let mut value = [0; VALUE];
    let mut take = |f: &[u8]| {
        receiver.receive(f, |r| match r {
            Received::Message(m) => said.push(decode(m).unwrap()),
            Received::Dropped(d) => panic!("{d:?}"),
        });
        SENT
    };
    pump(|| watch.transmit(&mut value, &mut take));
    said
}

fn answer(to: u32, body: Reply_::Body) -> FromWatch {
    FromWatch { kind: Some(FromWatch_::Kind::Reply(Reply { to, body: Some(body) })) }
}

fn refusal(to: u32, code: ErrorCode) -> FromWatch {
    answer(to, Reply_::Body::Error(Error { code }))
}

fn malformed_event() -> FromWatch {
    FromWatch {
        kind: Some(FromWatch_::Kind::Event(Event {
            body: Some(Event_::Body::Malformed(Malformed {})),
        })),
    }
}

/// A watch greeted by a client other than [`Phone`], with its sender.
fn greeted() -> (Watch, Sender) {
    let (mut watch, mut sender) = (watch(), Sender::default());
    let hello = ToWatch { id: 100, request: Some(ToWatch_::Request::Hello(hello())) };
    assert_eq!(write_raw(&mut watch, &mut sender, &encoded(&hello)), []);
    let [said] = &watch_said(&mut watch)[..] else { panic!() };
    assert!(matches!(said.kind, Some(FromWatch_::Kind::Reply(Reply { to: 100, .. }))));
    (watch, sender)
}

#[test]
fn the_watch_answers_hello_with_its_protocol_and_firmware() {
    let (mut phone, mut watch) = (new_phone(hello()), watch());
    phone_to_watch(&mut phone, &mut watch);
    watch_to_phone(&mut watch, &mut phone);
    let Some(Incoming::Reply { to: _, body: Reply_::Body::Hello(reply) }) = phone.next_incoming()
    else {
        panic!()
    };
    assert_eq!((reply.protocol, reply.firmware.as_str()), (PROTOCOL, "0.7.0"));
    assert_eq!(watch.next_request(), None);
}

#[test]
fn a_hello_refused_leaves_the_watch_answering_no_hello() {
    let (mut phone, mut watch) =
        (new_phone(Hello { protocol_min: 3, protocol_max: 4, ..hello() }), watch());
    let ping = phone.request(ping()).unwrap();
    phone_to_watch(&mut phone, &mut watch);
    watch_to_phone(&mut watch, &mut phone);
    let refused = |code| Reply_::Body::Error(Error { code });
    let hello_refused = Incoming::Reply { to: phone.hello(), body: refused(ErrorCode::Protocol) };
    assert_eq!(phone.next_incoming(), Some(hello_refused));
    let ping_refused = Incoming::Reply { to: ping, body: refused(ErrorCode::NoHello) };
    assert_eq!(phone.next_incoming(), Some(ping_refused));
    assert_eq!(watch.next_request(), None);
}

#[test]
fn a_request_and_its_answer_cross_once_each_whatever_is_repeated() {
    let (mut phone, mut watch) = connected();
    let id = phone.request(ping()).unwrap();
    let mut value = [0; VALUE];
    let mut writes = Vec::new();
    pump(|| phone.transmit(&mut value, |f| SENT.map(|()| writes.push(f.to_vec()))));
    for write in writes.iter().chain(&writes) {
        watch.receive(0, write, |d| assert!(matches!(d, Discarded::Frame(Dropped::Repeat { .. }))));
    }
    let Some(Request::Ping(to)) = watch.next_request() else { panic!() };
    assert_eq!(watch.next_request(), None);
    watch.reply(to, Ok(Pong {})).unwrap();
    let mut notifications = Vec::new();
    pump(|| watch.transmit(&mut value, |f| SENT.map(|()| notifications.push(f.to_vec()))));
    for n in notifications.iter().chain(&notifications) {
        phone.receive(n, |d| assert!(matches!(d, Discarded::Frame(Dropped::Repeat { .. }))));
    }
    assert_eq!(phone.next_incoming(), Some(pong(id)));
    assert_eq!(phone.next_incoming(), None);
}

#[test]
fn the_watch_answers_any_request_before_hello_no_hello() {
    let (mut watch, mut sender) = (watch(), Sender::default());
    let ping = ToWatch { id: 5, request: Some(ping()) };
    assert_eq!(write_raw(&mut watch, &mut sender, &encoded(&ping)), []);
    assert_eq!(write_raw(&mut watch, &mut sender, &[0x08, 0x06, 0x9A, 0x06, 0x00]), []);
    assert_eq!(watch.next_request(), None);
    let said = watch_said(&mut watch);
    assert_eq!(said, [refusal(5, ErrorCode::NoHello), refusal(6, ErrorCode::NoHello)]);
}

#[test]
fn the_watch_answers_a_request_it_does_not_know_unsupported() {
    let (mut watch, mut sender) = greeted();
    let mut unknown = vec![0x08, 0x07, 0x9A, 0x06, 0xAC, 0x02];
    unknown.extend([b'x'; 300]);
    assert_eq!(write_raw(&mut watch, &mut sender, &unknown), []);
    assert_eq!(watch_said(&mut watch), [refusal(7, ErrorCode::Unsupported)]);
}

#[test]
fn the_watch_answers_a_request_past_a_bound_malformed_to_its_last_id() {
    let (mut watch, mut sender) = greeted();
    let mut long = vec![0x08, 0x05, 0x12, 67, 0x0A, 65];
    long.extend([b'a'; 65]);
    long.extend([0x08, 9, 0x0A, 0x00]);
    let discarded = write_raw(&mut watch, &mut sender, &long);
    assert!(matches!(discarded[..], [Discarded::Malformed(_)]), "{discarded:?}");
    assert_eq!(watch_said(&mut watch), [refusal(9, ErrorCode::Malformed)]);
    let numbered_0 = &long[2..long.len() - 4];
    let discarded = write_raw(&mut watch, &mut sender, numbered_0);
    assert!(matches!(discarded[..], [Discarded::Malformed(_)]), "{discarded:?}");
    assert_eq!(watch_said(&mut watch), [refusal(0, ErrorCode::Malformed)]);
}

#[test]
fn the_watch_answers_what_it_cannot_read_or_hold_with_the_malformed_event() {
    let (mut watch, mut sender) = (watch(), Sender::default());
    let discarded = write_raw(&mut watch, &mut sender, &[0x08, 0x80]);
    assert!(matches!(discarded[..], [Discarded::Malformed(_)]), "{discarded:?}");
    let discarded = write_raw(&mut watch, &mut sender, &[0; MAX_MESSAGE + 1]);
    assert!(matches!(discarded[..], [Discarded::Frame(Dropped::TooLong { .. })]), "{discarded:?}");
    assert_eq!(watch_said(&mut watch), [malformed_event(), malformed_event()]);
}

#[test]
fn the_watch_holds_no_more_malformed_events_than_events() {
    let (mut watch, mut sender) = greeted();
    for _ in 0..QUEUE {
        let discarded = write_raw(&mut watch, &mut sender, &[0x08, 0x80]);
        assert!(matches!(discarded[..], [Discarded::Malformed(_)]), "{discarded:?}");
    }
    let discarded = write_raw(&mut watch, &mut sender, &[0x08, 0x80]);
    assert!(
        matches!(discarded[..], [Discarded::Malformed(_), Discarded::Overflow]),
        "{discarded:?}"
    );
    assert_eq!(watch_said(&mut watch).len(), QUEUE);
}

#[test]
fn the_watch_answers_busy_past_its_queue() {
    let (mut watch, mut sender) = greeted();
    let past = u32::try_from(QUEUE).unwrap() + 1;
    for id in 1..=past {
        let ping = ToWatch { id, request: Some(ping()) };
        assert_eq!(write_raw(&mut watch, &mut sender, &encoded(&ping)), []);
    }
    assert_eq!(std::iter::from_fn(|| watch.next_request()).count(), QUEUE);
    assert_eq!(watch_said(&mut watch), [refusal(past, ErrorCode::Busy)]);
}

#[test]
fn the_watch_answers_by_itself_when_the_firmware_has_filled_its_events() {
    let (mut watch, mut sender) = greeted();
    for _ in 0..QUEUE {
        watch.event(Event_::Body::Malformed(Malformed {})).unwrap();
    }
    let body = Event_::Body::Malformed(Malformed {});
    assert_eq!(watch.event(body), Err(body));
    for id in 1..=u8::try_from(QUEUE).unwrap() {
        assert_eq!(write_raw(&mut watch, &mut sender, &[0x08, id, 0x9A, 0x06, 0x00]), []);
    }
    let said = watch_said(&mut watch);
    let refused = said.iter().filter(|m| matches!(m.kind, Some(FromWatch_::Kind::Reply(_))));
    assert_eq!(refused.count(), QUEUE);
    for _ in 0..QUEUE {
        watch.event(Event_::Body::Malformed(Malformed {})).unwrap();
    }
}

#[test]
fn an_answer_finds_room_while_the_last_frame_of_another_is_unconfirmed() {
    let (mut phone, mut watch) = connected();
    let ids: Vec<_> = (0..QUEUE).map(|_| phone.request(ping()).unwrap()).collect();
    phone_to_watch(&mut phone, &mut watch);
    while let Some(Request::Ping(to)) = watch.next_request() {
        watch.reply(to, Ok(Pong {})).unwrap();
    }
    for _ in 0..QUEUE {
        watch.event(Event_::Body::Malformed(Malformed {})).unwrap();
    }
    let mut value = [0; VALUE];
    // The stack delivers the first answer's last frame and reports it refused.
    loop {
        let sent = watch.transmit(&mut value, |f| {
            phone.receive(f, |d| panic!("{d:?}"));
            let first = std::iter::from_fn(|| phone.next_incoming()).any(|i| i == pong(ids[0]));
            if first {
                Err(())
            } else {
                Ok(())
            }
        });
        if sent == Err(TransmitError::Refused(())) {
            break;
        }
        assert_eq!(sent, Ok(true));
    }
    phone.request(ping()).unwrap();
    phone_to_watch(&mut phone, &mut watch);
    let Some(Request::Ping(to)) = watch.next_request() else { panic!() };
    assert_eq!(watch.reply(to, Ok(Pong {})), Ok(()));
}

#[test]
fn a_phone_drops_events_past_its_queue_but_never_an_answer() {
    let (mut phone, _) = connected();
    let ids: Vec<_> = (0..QUEUE).map(|_| phone.request(ping()).unwrap()).collect();
    let mut sender = Sender::starting_at(1000);
    for round in 0..2 {
        for _ in 0..QUEUE {
            assert_eq!(notify_raw(&mut phone, &mut sender, &encoded(&malformed_event())), []);
        }
        let past = notify_raw(&mut phone, &mut sender, &encoded(&malformed_event()));
        assert_eq!(past, [Discarded::Overflow]);
        if round == 0 {
            for id in &ids {
                let reply = encoded(&answer(id.get(), Reply_::Body::Pong(Pong {})));
                assert_eq!(notify_raw(&mut phone, &mut sender, &reply), []);
                let again = notify_raw(&mut phone, &mut sender, &reply);
                assert_eq!(again, [Discarded::Unasked { to: id.get() }]);
            }
        }
        let incoming: Vec<_> = std::iter::from_fn(|| phone.next_incoming()).collect();
        let answers: Vec<_> =
            incoming.iter().filter(|i| !matches!(i, Incoming::Event(_))).collect();
        assert_eq!(incoming.len() - answers.len(), QUEUE);
        if round == 0 {
            assert_eq!(
                answers,
                ids.iter().map(|&id| pong(id)).collect::<Vec<_>>().iter().collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn a_phone_holds_a_slot_until_its_answer_is_taken() {
    let (mut phone, mut watch) = connected();
    for _ in 0..3 {
        for _ in 0..QUEUE {
            phone.request(ping()).unwrap();
        }
        phone_to_watch(&mut phone, &mut watch);
        while let Some(Request::Ping(to)) = watch.next_request() {
            watch.reply(to, Ok(Pong {})).unwrap();
        }
        assert_eq!(watch_to_phone(&mut watch, &mut phone), []);
        assert_eq!(phone.request(ping()), Err(Full));
        while phone.next_incoming().is_some() {}
    }
}

#[test]
fn a_phone_answered_before_it_sends_refuses_requests_it_cannot_hold() {
    let mut phone = new_phone(hello());
    let mut sender = Sender::starting_at(1000);
    let mut to = phone.hello();
    let mut refused = 0;
    for _ in 0..20 {
        let sent = phone.transmit(&mut [0; VALUE], |_| Err(()));
        assert_eq!(sent, Err(TransmitError::Refused(())));
        let early = encoded(&answer(to.get(), Reply_::Body::Pong(Pong {})));
        if notify_raw(&mut phone, &mut sender, &early).is_empty() {
            phone.next_incoming().unwrap();
        }
        match phone.request(ping()) {
            Ok(id) => to = id,
            Err(Full) => refused += 1,
        }
    }
    assert!(refused > 0);
}

#[test]
fn an_answer_the_phone_cannot_read_still_ends_its_request() {
    let (mut phone, _) = connected();
    let (unknown, past) = (phone.request(ping()).unwrap(), phone.request(ping()).unwrap());
    let mut sender = Sender::starting_at(1000);
    let unknown_body = [0x0A, 0x04, 0x08, u8::try_from(unknown.get()).unwrap(), 0x3A, 0x00];
    assert_eq!(notify_raw(&mut phone, &mut sender, &unknown_body), []);
    let mut past_bound =
        vec![0x0A, 71, 0x08, u8::try_from(past.get()).unwrap(), 0x12, 67, 0x12, 65];
    past_bound.extend([b'v'; 65]);
    let discarded = notify_raw(&mut phone, &mut sender, &past_bound);
    assert!(matches!(discarded[..], [Discarded::Malformed(_)]), "{discarded:?}");
    assert_eq!(phone.next_incoming(), Some(Incoming::Unreadable { to: unknown }));
    assert_eq!(phone.next_incoming(), Some(Incoming::Unreadable { to: past }));
}

#[test]
fn a_phone_takes_an_answer_as_long_as_any_message_may_be() {
    let (mut phone, _) = connected();
    let id = phone.request(ping()).unwrap();
    let mut long = vec![0x0A, 0xFD, 0x03, 0x08, u8::try_from(id.get()).unwrap(), 0x1A, 0x00];
    long.extend([0x9A, 0x06, 0xF5, 0x03]);
    long.extend([b'n'; 501]);
    assert_eq!(long.len(), MAX_MESSAGE);
    assert_eq!(notify_raw(&mut phone, &mut Sender::starting_at(1000), &long), []);
    assert_eq!(phone.next_incoming(), Some(pong(id)));
}

#[test]
fn a_request_given_up_before_it_goes_is_never_sent() {
    let (mut phone, mut watch) = connected();
    for _ in 0..3 {
        let round: Vec<_> = (0..QUEUE).map(|_| phone.request(ping()).unwrap()).collect();
        assert_eq!(phone.request(ping()), Err(Full));
        for id in round {
            assert!(phone.give_up(id));
        }
    }
    let kept = phone.request(ping()).unwrap();
    phone_to_watch(&mut phone, &mut watch);
    let Some(Request::Ping(to)) = watch.next_request() else { panic!() };
    assert_eq!(watch.next_request(), None);
    watch.reply(to, Ok(Pong {})).unwrap();
    watch_to_phone(&mut watch, &mut phone);
    assert_eq!(phone.next_incoming(), Some(pong(kept)));
}

#[test]
fn giving_up_one_request_sends_the_others() {
    let (mut phone, mut watch) = connected();
    let [a, b, c] = [(); 3].map(|()| phone.request(ping()).unwrap());
    assert!(phone.give_up(b));
    phone_to_watch(&mut phone, &mut watch);
    while let Some(Request::Ping(to)) = watch.next_request() {
        watch.reply(to, Ok(Pong {})).unwrap();
    }
    watch_to_phone(&mut watch, &mut phone);
    assert_eq!(phone.next_incoming(), Some(pong(a)));
    assert_eq!(phone.next_incoming(), Some(pong(c)));
    assert_eq!(phone.next_incoming(), None);
}

#[test]
fn a_request_given_up_once_a_frame_is_handed_over_is_still_sent_whole() {
    for keep in [false, true] {
        let (mut phone, mut watch) = (new_phone(hello()), watch());
        let mut value = [0; VALUE];
        start(&mut phone, &mut watch);
        let sent = phone.transmit(&mut value, |f| {
            if keep {
                return Err(());
            }
            watch.receive(0, f, |d| panic!("{d:?}"));
            Ok(())
        });
        assert_eq!(sent.is_ok(), !keep);
        assert!(phone.give_up(phone.hello()));
        assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
        assert_eq!(watch_said(&mut watch).len(), 1, "kept: {keep}");
    }
}

#[test]
fn a_request_given_up_after_it_went_keeps_its_slot_until_the_late_answer() {
    let (mut phone, mut watch) = connected();
    let ids: Vec<_> = (0..QUEUE).map(|_| phone.request(ping()).unwrap()).collect();
    phone_to_watch(&mut phone, &mut watch);
    for id in &ids {
        assert!(phone.give_up(*id));
        assert!(!phone.give_up(*id));
    }
    assert_eq!(phone.request(ping()), Err(Full));
    while let Some(Request::Ping(to)) = watch.next_request() {
        watch.reply(to, Ok(Pong {})).unwrap();
    }
    let late: Vec<_> = ids.iter().map(|id| Discarded::Unasked { to: id.get() }).collect();
    assert_eq!(watch_to_phone(&mut watch, &mut phone), late);
    assert_eq!(phone.next_incoming(), None);
    assert!(phone.request(ping()).is_ok());
}

#[test]
fn an_answer_cannot_go_to_another_connection() {
    let (mut phone, mut old) = connected();
    phone.request(ping()).unwrap();
    phone_to_watch(&mut phone, &mut old);
    let Some(Request::Ping(stale)) = old.next_request() else { panic!() };
    let mut new = watch();
    assert_eq!(new.reply(stale, Ok(Pong {})), Err(Unsent::Stale));
    assert_eq!(watch_said(&mut new), []);
}

#[test]
fn a_refused_frame_goes_again_the_same() {
    let (mut phone, mut watch) = (new_phone(hello()), watch());
    start(&mut phone, &mut watch);
    let mut refused = Vec::new();
    let sent = phone.transmit(&mut [0; VALUE], |f| {
        refused.extend_from_slice(f);
        Err(())
    });
    assert_eq!(sent, Err(TransmitError::Refused(())));
    let sent = phone.transmit(&mut [0; HEADER + 1], |_| SENT);
    assert_eq!(sent, Err(TransmitError::RoomTooSmall));
    let mut again = Vec::new();
    phone.transmit(&mut [0; 64], |f| SENT.map(|()| again.extend_from_slice(f))).unwrap();
    assert_eq!(again, refused);
    watch.receive(0, &again, |d| panic!("{d:?}"));
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
    assert_eq!(watch_said(&mut watch).len(), 1);
}

#[test]
fn a_value_must_leave_room_after_the_header() {
    let mut phone = new_phone(hello());
    assert_eq!(phone.transmit(&mut [0; HEADER], |_| SENT), Err(TransmitError::RoomTooSmall));
    assert_eq!(phone.transmit(&mut [0; HEADER + 1], |_| SENT), Ok(true));
}

proptest! {
    /// Whatever the value size, which may change between frames as the MTU does, and whichever
    /// frames are refused, a request crosses whole.
    #[test]
    fn a_request_crosses_at_any_value_sizes_and_refusals(
        rooms in proptest::collection::vec((HEADER + 1)..64usize, 1..64),
        refused in proptest::collection::vec(any::<bool>(), 1..64),
    ) {
        let (mut phone, mut watch) = (new_phone(hello()), watch());
        let mut value = [0; 64];
        let (mut i, mut was_refused) = (0, false);
        loop {
            prop_assert!(i < FRAMES);
            let room = if was_refused { value.len() } else { rooms[i % rooms.len()] };
            let refuse = refused[i % refused.len()] && !was_refused;
            let sent = phone.transmit(&mut value[..room], |f| {
                if refuse {
                    return Err(());
                }
                watch.receive(0, f, |d| panic!("{d:?}"));
                Ok(())
            });
            match sent {
                Ok(false) => break,
                Ok(true) => prop_assert!(!refuse),
                Err(e) => prop_assert_eq!((e, refuse), (TransmitError::Refused(()), true)),
            }
            was_refused = refuse;
            i += 1;
        }
        prop_assert_eq!(watch_said(&mut watch).len(), 1);
    }
}

/// A transport that learns later whether a frame went: the same frame until it did, then the next.
#[test]
fn a_frame_handed_out_comes_again_until_it_is_sent() {
    let (mut phone, mut watch) = connected();
    assert!(!watch.pending());
    assert_eq!(watch.frame(&mut [0; VALUE]), Ok(None));
    let ping = phone.request(ping()).unwrap();
    phone_to_watch(&mut phone, &mut watch);
    let Some(Request::Ping(to)) = watch.next_request() else { panic!() };
    watch.reply(to, Ok(Pong {})).unwrap();
    assert!(watch.pending());
    let mut out = [0; VALUE];
    let len = watch.frame(&mut out).unwrap().unwrap();
    let first = out[..len].to_vec();
    let mut again = [0; VALUE];
    assert_eq!(watch.frame(&mut again).unwrap(), Some(len));
    assert_eq!(again[..len], first[..], "not yet sent");
    assert_eq!(watch.frame(&mut [0; HEADER]), Err(wrist_sync_proto::frame::RoomTooSmall));
    while let Some(len) = watch.frame(&mut out).unwrap() {
        phone.receive(&out[..len], |d| panic!("{d:?}"));
        watch.sent();
    }
    assert!(!watch.pending());
    assert_eq!(phone.next_incoming(), Some(pong(ping)));
    watch.sent();
    assert_eq!(watch.frame(&mut out), Ok(None), "nothing was handed out");
}

const FILES: Serves = Serves { files: true };
const READ: ReadFile = ReadFile { id: 7, record: 3, offset: 1 };
const ACK: AckFile = AckFile { id: 7, record: 3, size: 3, crc32: 0x3524_41C2 };

fn chunk(data: &[u8]) -> FileChunk {
    FileChunk { data: heapless::Vec::from_slice(data).unwrap(), ..FileChunk::default() }
}

fn longest() -> FileInfo {
    FileInfo {
        id: u64::MAX,
        kind: FileKind::Activity,
        state: FileState::OnDemand,
        start: u32::MAX,
        size: u32::MAX,
        crc32: u32::MAX,
        record: u32::MAX,
        synced: true,
        sport: u32::MAX,
        sub_sport: u32::MAX,
    }
}

/// A connected pair whose watch serves what `serves` names, and the watch's `HelloReply`.
fn connected_serving(serves: Serves) -> (Phone, Watch, HelloReply) {
    let (mut phone, mut watch) =
        (new_phone(hello()), Watch::new("0.7.0".try_into().unwrap(), serves));
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
    assert_eq!(watch_to_phone(&mut watch, &mut phone), []);
    let Some(Incoming::Reply { to: _, body: Reply_::Body::Hello(reply) }) = phone.next_incoming()
    else {
        panic!()
    };
    (phone, watch, reply)
}

#[test]
fn a_watch_names_and_hands_on_file_requests_only_if_it_serves_them() {
    let (mut phone, mut watch, reply) = connected_serving(Serves::default());
    assert_eq!(reply.requests[..], [2, 3]);
    let ids = [
        ToWatch_::Request::ListFiles(ListFiles::default()),
        ToWatch_::Request::ReadFile(ReadFile { id: 7, record: 3, offset: 0 }),
        ToWatch_::Request::AckFile(ACK),
    ]
    .map(|r| phone.request(r).unwrap());
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
    assert_eq!(watch.next_request(), None, "answered without the firmware");
    assert_eq!(watch_to_phone(&mut watch, &mut phone), []);
    let unsupported = Reply_::Body::Error(Error { code: ErrorCode::Unsupported });
    for to in ids {
        assert_eq!(phone.next_incoming(), Some(Incoming::Reply { to, body: unsupported.clone() }));
    }

    let (_, _, reply) = connected_serving(FILES);
    assert_eq!(reply.requests[..], [2, 3, 4, 5, 6]);
}

#[test]
fn a_file_is_listed_read_and_acknowledged() {
    let (mut phone, mut watch, _) = connected_serving(FILES);
    let info = FileInfo {
        id: 7,
        kind: FileKind::Activity,
        start: 1_766_000_000,
        size: 3,
        crc32: 0x3524_41C2,
        synced: false,
        ..longest()
    };
    let list = phone.request(ToWatch_::Request::ListFiles(ListFiles::default())).unwrap();
    let read = phone.request(ToWatch_::Request::ReadFile(READ)).unwrap();
    let ack = phone.request(ToWatch_::Request::AckFile(ACK)).unwrap();
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);

    let Some(Request::ListFiles(to, _)) = watch.next_request() else { panic!() };
    watch
        .reply(
            to,
            Ok(FileList {
                files: heapless::Vec::from_slice(std::slice::from_ref(&info)).unwrap(),
                ..FileList::default()
            }),
        )
        .unwrap();
    let Some(Request::ReadFile(to, READ)) = watch.next_request() else { panic!() };
    watch.reply(to, Ok(chunk(b"bc"))).unwrap();
    let Some(Request::AckFile(to, ACK)) = watch.next_request() else { panic!() };
    watch.reply(to, Ok(FileAcked {})).unwrap();
    assert_eq!(watch_to_phone(&mut watch, &mut phone), []);

    let Some(Incoming::Reply { to, body: Reply_::Body::Files(files) }) = phone.next_incoming()
    else {
        panic!()
    };
    assert_eq!((to, &files.files[..]), (list, &[info][..]));
    assert_eq!(
        phone.next_incoming(),
        Some(Incoming::Reply { to: read, body: Reply_::Body::Chunk(chunk(b"bc")) })
    );
    assert_eq!(
        phone.next_incoming(),
        Some(Incoming::Reply { to: ack, body: Reply_::Body::Acked(FileAcked {}) })
    );
}

/// How many times `phone` is told that files changed; the rest of what it is told is dropped.
fn told(watch: &mut Watch, phone: &mut Phone) -> usize {
    assert_eq!(watch_to_phone(watch, phone), []);
    let event = Incoming::Event(Event_::Body::FilesChanged(FilesChanged {}));
    std::iter::from_fn(|| phone.next_incoming()).filter(|i| *i == event).count()
}

/// `phone` asks for a list, which the firmware takes up.
fn begin_list(phone: &mut Phone, watch: &mut Watch) -> ReplyTo<FileList> {
    phone.request(ToWatch_::Request::ListFiles(ListFiles::default())).unwrap();
    assert_eq!(phone_to_watch(phone, watch), []);
    let Some(Request::ListFiles(to, _)) = watch.next_request() else { panic!() };
    to
}

#[test]
fn a_phone_is_told_once_that_files_changed() {
    let (mut phone, mut watch, _) = connected_serving(FILES);
    for _ in 0..2 {
        assert!(!watch.pending());
        watch.files_changed();
        watch.files_changed();
        assert!(watch.pending());
        assert_eq!(told(&mut watch, &mut phone), 1);
        assert_eq!(told(&mut watch, &mut phone), 0);
    }
}

#[test]
fn a_watch_that_says_nothing_of_changes_names_no_event_for_them() {
    let (mut phone, mut watch, reply) = connected_serving(Serves::default());
    assert_eq!(reply.events[..], [15]);
    watch.files_changed();
    assert_eq!(told(&mut watch, &mut phone), 0);
}

#[test]
fn only_a_phone_that_said_hello_since_is_told_that_files_changed() {
    let mut watch = Watch::new("0.7.0".try_into().unwrap(), FILES);
    watch.files_changed();
    assert!(!watch.pending());
    let mut phone = new_phone(hello());
    phone_to_watch(&mut phone, &mut watch);
    assert_eq!(told(&mut watch, &mut phone), 0);

    watch.files_changed();
    let to = begin_list(&mut phone, &mut watch);
    watch.files_changed();
    let refused = Hello { protocol_min: 99, protocol_max: 99, ..hello() };
    for (id, hello) in [(100, hello()), (200, refused)] {
        let mut phone = Phone::new(hello, u16::try_from(id).unwrap() * 100, id);
        phone_to_watch(&mut phone, &mut watch);
        assert_eq!(told(&mut watch, &mut phone), 0);
    }
    assert_eq!(watch.reply(to, Err(ErrorCode::Busy)), Err(Unsent::Stale));
    watch.files_changed();
    assert!(!watch.pending());
}

#[test]
fn a_list_has_what_changed_before_it_and_not_after() {
    let (mut phone, mut watch, _) = connected_serving(FILES);
    watch.files_changed();
    let to = begin_list(&mut phone, &mut watch);
    assert!(!watch.pending());
    watch.reply(to, Ok(FileList::default())).unwrap();
    assert_eq!(told(&mut watch, &mut phone), 0);

    let to = begin_list(&mut phone, &mut watch);
    watch.files_changed();
    watch.reply(to, Ok(FileList::default())).unwrap();
    assert_eq!(told(&mut watch, &mut phone), 1);
}

#[test]
fn a_change_waits_for_room() {
    let (_, mut watch, _) = connected_serving(FILES);
    for _ in 0..QUEUE {
        watch.event(Event_::Body::Malformed(Malformed {})).unwrap();
    }
    watch.files_changed();
    let said = watch_said(&mut watch);
    let changed = Event { body: Some(Event_::Body::FilesChanged(FilesChanged {})) };
    assert_eq!(said.len(), QUEUE + 1);
    assert_eq!(said[QUEUE], FromWatch { kind: Some(FromWatch_::Kind::Event(changed)) });
    assert!(!watch.pending());
}

#[test]
fn a_full_chunk_and_a_full_list_fit_a_message() {
    let (mut phone, mut watch, _) = connected_serving(FILES);
    let read = ReadFile { id: u64::MAX, record: u32::MAX, offset: u32::MAX };
    let read = phone.request(ToWatch_::Request::ReadFile(read)).unwrap();
    let list = ListFiles { cursor: heapless::Vec::from_slice(&[0xA5; 40]).unwrap() };
    let list = phone.request(ToWatch_::Request::ListFiles(list)).unwrap();
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
    let mut end = chunk(&[0xA5; 448]);
    end.set_end(FileEnd { size: u32::MAX, crc32: u32::MAX });
    let Some(Request::ReadFile(to, _)) = watch.next_request() else { panic!() };
    watch.reply(to, Ok(end.clone())).unwrap();
    let files = FileList {
        files: core::iter::repeat_n(longest(), 5).collect(),
        cursor: heapless::Vec::from_slice(&[0xA5; 40]).unwrap(),
        more: true,
        archive: Archive::Failing,
        unread: u32::MAX,
    };
    let Some(Request::ListFiles(to, _)) = watch.next_request() else { panic!() };
    watch.reply(to, Ok(files.clone())).unwrap();
    assert_eq!(watch_to_phone(&mut watch, &mut phone), []);
    let end = Reply_::Body::Chunk(end);
    assert_eq!(phone.next_incoming(), Some(Incoming::Reply { to: read, body: end }));
    let files = Reply_::Body::Files(files);
    assert_eq!(phone.next_incoming(), Some(Incoming::Reply { to: list, body: files }));
}

#[test]
fn any_request_may_be_refused_with_a_code() {
    let (mut phone, mut watch, _) = connected_serving(FILES);
    let read = phone.request(ToWatch_::Request::ReadFile(ReadFile { id: 9, ..READ })).unwrap();
    let ping = phone.request(ping()).unwrap();
    assert_eq!(phone_to_watch(&mut phone, &mut watch), []);
    let request = watch.next_request().unwrap();
    assert!(matches!(request, Request::ReadFile(..)));
    watch.refuse(request, ErrorCode::NotFound).unwrap();
    let request = watch.next_request().unwrap();
    watch.refuse(request, ErrorCode::Busy).unwrap();
    assert_eq!(watch_to_phone(&mut watch, &mut phone), []);
    let refused = |to, code| Incoming::Reply { to, body: Reply_::Body::Error(Error { code }) };
    assert_eq!(phone.next_incoming(), Some(refused(read, ErrorCode::NotFound)));
    assert_eq!(phone.next_incoming(), Some(refused(ping, ErrorCode::Busy)));
}

#[test]
fn a_request_from_an_earlier_connection_is_refused_as_stale() {
    let (mut phone, mut old, _) = connected_serving(FILES);
    phone.request(ping()).unwrap();
    assert_eq!(phone_to_watch(&mut phone, &mut old), []);
    let request = old.next_request().unwrap();
    let (_, mut new, _) = connected_serving(FILES);
    assert_eq!(new.refuse(request, ErrorCode::Busy), Err(Unsent::Stale));
    assert!(!new.pending());
}

#[test]
fn a_refusal_comes_back_when_the_queue_is_full() {
    let (mut watch, mut sender) = greeted();
    for id in 1..=40 {
        let ping = ToWatch { id, request: Some(ping()) };
        let _ = write_raw(&mut watch, &mut sender, &encoded(&ping));
    }
    let request = watch.next_request().unwrap();
    let Err(Unsent::Full(back)) = watch.refuse(request, ErrorCode::Busy) else { panic!("queued") };
    assert!(matches!(back, Request::Ping(_)));
}

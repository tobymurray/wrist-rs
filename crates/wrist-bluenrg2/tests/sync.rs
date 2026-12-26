use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::phone::Slot;
use wrist_ble::policy::State;
use wrist_ble::{Cccd, ConnHandle, Instant, Payload, RadioEvent};
use wrist_bluenrg2::driver::Unanswered;
use wrist_bluenrg2::shadow::Shadow;
use wrist_bluenrg2::wake::ble::server::{CONTROL, EVENTS};
use wrist_bluenrg2::wake::ble::sync::{FileRequest, Sessions};
use wrist_bluenrg2::INFO;
use wrist_sync_proto::link::{Incoming, Phone, Serves};
use wrist_sync_proto::{ErrorCode, FileList, Hello, ListFiles, Ping, Reply_, ToWatch_, PROTOCOL};

const ROOM: usize = 20;
const SUCCESS: Result<u8, Unanswered> = Ok(0x00);
const BOOTED: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x01];

fn handle(n: u8) -> ConnHandle {
    ConnHandle::new(0x0800 | u16::from(n))
}

fn up() -> Shadow<()> {
    let goals = Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Cable, ..Goals::OFF };
    let mut s = Shadow::new(INFO, goals, ());
    s.set_goals(Instant(0), goals);
    s.boot(Instant(100), BOOTED);
    s.command(Instant(100), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    s
}

fn connect(s: &mut Shadow<()>, at: u64, n: u8) {
    s.event(Instant(at), &[0x04, 0x3E, 0x13, 0x01, 0x00, n, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00]);
    s.event(Instant(at + 1), &[0x04, 0x08, 0x04, 0x00, n, 0x08, 0x01]);
}

fn disconnect(s: &mut Shadow<()>, at: u64, n: u8) {
    s.event(Instant(at), &[0x04, 0x05, 0x04, 0x00, n, 0x08, 0x13]);
}

fn hello() -> Hello {
    Hello { client: "test".try_into().unwrap(), client_version: "1".try_into().unwrap(), protocol_min: PROTOCOL, protocol_max: PROTOCOL }
}

fn sessions() -> Sessions {
    Sessions::new("0.7.0+probe", Serves::default())
}

fn subscribe(sync: &mut Sessions, state: &State, link: ConnHandle, cccd: Cccd) {
    sync.saw(state, &RadioEvent::ServerSubscribe { link, attr: EVENTS, cccd }, |_| {});
}

/// Every frame `phone` has to send, written to control on `link`.
fn send(sync: &mut Sessions, state: &State, phone: &mut Phone, link: ConnHandle) {
    let mut out = [0; ROOM];
    let mut writes = Vec::new();
    while phone
        .transmit(&mut out, |f| {
            writes.push(f.to_vec());
            Ok::<(), ()>(())
        })
        .unwrap()
    {}
    for w in writes {
        let event = RadioEvent::ServerWrite { link, attr: CONTROL, offset: 0, more: false, data: Payload::new(&w).unwrap() };
        sync.saw(state, &event, |d| panic!("{d:?}"));
    }
}

/// Every frame the watch has for `link`, notified to `phone` as the chip took each.
fn deliver(sync: &mut Sessions, state: &State, phone: &mut Phone, link: ConnHandle) -> usize {
    let mut frames = 0;
    while let Some(f) = sync.frame(state, |_| ROOM) {
        assert_eq!(f.link, link);
        phone.receive(f.value, |d| panic!("{d:?}"));
        assert!(sync.sent(SUCCESS));
        frames += 1;
    }
    frames
}

fn incoming(phone: &mut Phone) -> Vec<Incoming> {
    std::iter::from_fn(|| phone.next_incoming()).collect()
}

fn greeted(phone: &mut Phone) -> bool {
    matches!(&incoming(phone)[..], [Incoming::Reply { body: Reply_::Body::Hello(_), .. }])
}

#[test]
fn a_phone_is_greeted_with_the_firmware_then_ponged() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    assert!(sync.pending(s.state()));
    assert!(deliver(&mut sync, s.state(), &mut phone, handle(1)) > 1, "a reply longer than one frame");
    assert!(!sync.pending(s.state()));
    let [Incoming::Reply { to, body: Reply_::Body::Hello(reply) }] = &incoming(&mut phone)[..] else { panic!() };
    assert_eq!((*to, reply.protocol, reply.firmware.as_str()), (Phone::HELLO, PROTOCOL, "0.7.0+probe"));

    let ping = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    send(&mut sync, s.state(), &mut phone, handle(1));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert_eq!(incoming(&mut phone), [Incoming::Reply { to: ping, body: Reply_::Body::Pong(wrist_sync_proto::Pong {}) }]);
}

#[test]
fn a_firmware_too_long_is_cut_on_a_character() {
    let (mut s, mut phone) = (up(), Phone::new(hello()));
    let mut sync = Sessions::new(&format!("{}é", "x".repeat(63)), Serves::default());
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    let [Incoming::Reply { body: Reply_::Body::Hello(reply), .. }] = &incoming(&mut phone)[..] else { panic!() };
    assert_eq!(reply.firmware.as_str(), "x".repeat(63));
}

#[test]
fn a_frame_the_chip_refused_goes_again_and_a_repeat_is_dropped() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    let first = sync.frame(s.state(), |_| ROOM).unwrap().value.to_vec();
    assert!(!sync.sent(Ok(0x64)));
    assert!(sync.waits_for_pool(s.state()), "out of TX buffers");
    sync.pool_available();
    assert!(!sync.waits_for_pool(s.state()));
    assert_eq!(sync.frame(s.state(), |_| ROOM).unwrap().value, first, "the same frame");
    assert!(!sync.sent(Err(Unanswered::NoReply)));
    assert!(!sync.waits_for_pool(s.state()));
    assert_eq!(sync.frame(s.state(), |_| ROOM).unwrap().value, first, "the same frame");
    // It went, but the chip's answer was lost: the phone sees it twice.
    phone.receive(&first, |d| panic!("{d:?}"));
    let mut dropped = Vec::new();
    phone.receive(&first, |d| dropped.push(d));
    assert_eq!(dropped.len(), 1, "the repeat");
    assert!(sync.sent(SUCCESS));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert!(greeted(&mut phone));
}

#[test]
fn nothing_is_notified_to_a_phone_not_subscribed() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    send(&mut sync, s.state(), &mut phone, handle(1));
    assert!(!sync.pending(s.state()));
    assert_eq!(deliver(&mut sync, s.state(), &mut phone, handle(1)), 0);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Off);
    assert_eq!(deliver(&mut sync, s.state(), &mut phone, handle(1)), 0);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    assert!(deliver(&mut sync, s.state(), &mut phone, handle(1)) > 0, "the reply waited");
}

const PACE: u64 = 50;
const POOL: u64 = 1_000;

#[test]
fn the_next_frame_waits_by_how_the_last_was_answered() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    let next_at = |sync: &Sessions, s: &Shadow<()>| sync.next_at(s.state(), 300, PACE, POOL);
    sync.frame(s.state(), |_| ROOM).unwrap();
    assert!(sync.sent(SUCCESS));
    assert_eq!(next_at(&sync, &s), 300, "one that went: at once");
    sync.frame(s.state(), |_| ROOM).unwrap();
    assert!(!sync.sent(Err(Unanswered::NoReply)));
    assert_eq!(next_at(&sync, &s), 300 + PACE);
    sync.frame(s.state(), |_| ROOM).unwrap();
    assert!(!sync.sent(Ok(0x64)));
    assert_eq!(next_at(&sync, &s), 300 + POOL);
    sync.pool_available();
    assert_eq!(next_at(&sync, &s), 300 + PACE);
}

#[test]
fn buffers_freed_before_the_refusal_is_taken_end_its_wait() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    sync.frame(s.state(), |_| ROOM).unwrap();
    sync.pool_available();
    assert!(!sync.sent(Ok(0x64)));
    assert!(!sync.waits_for_pool(s.state()));
    assert_eq!(sync.next_at(s.state(), 300, PACE, POOL), 300 + PACE);
    sync.frame(s.state(), |_| ROOM).unwrap();
    assert!(!sync.sent(Ok(0x64)));
    assert!(sync.waits_for_pool(s.state()), "told for the frame before, not this one");
}

#[test]
fn a_refusal_wait_ends_with_its_session() {
    let (mut s, mut sync, mut first) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut first, handle(1));
    sync.frame(s.state(), |_| ROOM).unwrap();
    assert!(!sync.sent(Ok(0x64)));
    disconnect(&mut s, 300, 1);
    assert!(!sync.waits_for_pool(s.state()));
    let mut second = Phone::new(hello());
    connect(&mut s, 400, 2);
    subscribe(&mut sync, s.state(), handle(2), Cccd::Notify);
    send(&mut sync, s.state(), &mut second, handle(2));
    assert_eq!(sync.next_at(s.state(), 300, PACE, POOL), 300, "the next phone waits for none");
}

#[test]
fn a_central_not_a_phone_is_not_served() {
    let (s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    assert!(!sync.pending(s.state()));
    assert!(sync.frame(s.state(), |_| ROOM).is_none());
}

#[test]
fn a_session_goes_with_its_link() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    disconnect(&mut s, 300, 1);
    assert!(!sync.pending(s.state()), "the reply went with the link, unseen by the sessions");
    sync.saw(s.state(), &RadioEvent::LinkDown { link: handle(1), reason: wrist_ble::Reason(0x13) }, |_| {});

    // The next link's phone numbers its frames from the start again.
    let mut phone = Phone::new(hello());
    connect(&mut s, 400, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert!(greeted(&mut phone));
}

/// A chip that restarts reports no link down, and gives the next link the same handle.
#[test]
fn a_link_on_a_handle_given_again_after_a_restart_has_a_new_session() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert!(greeted(&mut phone));
    s.boot(Instant(1_000), &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05]);
    s.command(Instant(1_000), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    connect(&mut s, 2_000, 1);
    let mut phone = Phone::new(hello());
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert!(greeted(&mut phone));
}

#[test]
fn each_phone_has_its_own_session() {
    let (mut s, mut sync) = (up(), sessions());
    let (mut first, mut second) = (Phone::new(hello()), Phone::new(hello()));
    connect(&mut s, 200, 1);
    connect(&mut s, 300, 2);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    subscribe(&mut sync, s.state(), handle(2), Cccd::Notify);
    send(&mut sync, s.state(), &mut first, handle(1));
    let f = sync.frame(s.state(), |_| ROOM).unwrap();
    assert_eq!(f.link, handle(1));
    first.receive(f.value, |d| panic!("{d:?}"));
    send(&mut sync, s.state(), &mut second, handle(2));
    assert!(sync.sent(SUCCESS));
    deliver_both(&mut sync, s.state(), &mut first, &mut second);
    assert!(greeted(&mut first));
    assert!(greeted(&mut second));
}

fn deliver_both(sync: &mut Sessions, state: &State, first: &mut Phone, second: &mut Phone) {
    while let Some(f) = sync.frame(state, |_| ROOM) {
        let phone = if f.link == handle(1) { &mut *first } else { &mut *second };
        phone.receive(f.value, |d| panic!("{d:?}"));
        assert!(sync.sent(SUCCESS));
    }
}

/// A frame whose session ended while the chip had it is not taken as the next session's.
#[test]
fn a_frame_from_a_session_since_ended_is_not_counted_against_the_next() {
    let (mut s, mut sync, mut phone) = (up(), sessions(), Phone::new(hello()));
    connect(&mut s, 200, 1);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    assert!(sync.frame(s.state(), |_| ROOM).is_some());
    disconnect(&mut s, 300, 1);
    connect(&mut s, 400, 1);
    let mut phone = Phone::new(hello());
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    send(&mut sync, s.state(), &mut phone, handle(1));
    assert!(sync.sent(SUCCESS), "the old session's frame");
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert!(greeted(&mut phone), "the new session's first frame was not skipped");
}

/// A refusal that is not for want of TX buffers, and that never ends.
#[test]
fn a_phone_refused_on_and_on_leaves_the_other_served() {
    let (mut s, mut sync) = (up(), sessions());
    let (mut first, mut second) = (Phone::new(hello()), Phone::new(hello()));
    connect(&mut s, 200, 1);
    connect(&mut s, 300, 2);
    subscribe(&mut sync, s.state(), handle(1), Cccd::Notify);
    subscribe(&mut sync, s.state(), handle(2), Cccd::Notify);
    send(&mut sync, s.state(), &mut first, handle(1));
    send(&mut sync, s.state(), &mut second, handle(2));
    for _ in 0..64 {
        let Some(f) = sync.frame(s.state(), |_| ROOM) else { break };
        if f.link == handle(1) {
            assert!(!sync.sent(Ok(0x46)));
        } else {
            second.receive(f.value, |d| panic!("{d:?}"));
            assert!(sync.sent(SUCCESS));
        }
    }
    assert!(greeted(&mut second));
}

fn serving() -> Sessions {
    Sessions::new("0.7.0+probe", Serves { files: true })
}

/// A phone on `n`, subscribed and greeted.
fn greeted_on(s: &Shadow<()>, sync: &mut Sessions, n: u8) -> Phone {
    let mut phone = Phone::new(hello());
    subscribe(sync, s.state(), handle(n), Cccd::Notify);
    send(sync, s.state(), &mut phone, handle(n));
    deliver(sync, s.state(), &mut phone, handle(n));
    assert!(greeted(&mut phone));
    phone
}

#[test]
fn a_file_request_is_the_firmwares_to_answer_and_what_came_after_it_waits() {
    let (mut s, mut sync) = (up(), serving());
    connect(&mut s, 200, 1);
    let mut phone = greeted_on(&s, &mut sync, 1);
    let list = phone.request(ToWatch_::Request::ListFiles(ListFiles { after: 0 })).unwrap();
    let ping = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    send(&mut sync, s.state(), &mut phone, handle(1));
    assert!(!sync.pending(s.state()), "the ping waits behind the list");

    assert!(sync.asking(s.state()));
    let Some(FileRequest::List(ticket, ListFiles { after: 0 })) = sync.take(s.state()) else { panic!() };
    assert_eq!(ticket.slot(), Slot::ALL[0]);
    assert!(!sync.asking(s.state()));
    assert!(sync.take(s.state()).is_none(), "taken once");
    sync.reply(s.state(), ticket.answer(Ok(FileList::default())));
    deliver(&mut sync, s.state(), &mut phone, handle(1));
    assert_eq!(
        incoming(&mut phone),
        [Incoming::Reply { to: list, body: Reply_::Body::Files(FileList::default()) }, Incoming::Reply { to: ping, body: Reply_::Body::Pong(wrist_sync_proto::Pong {}) }]
    );
}

#[test]
fn a_reply_for_a_session_since_ended_goes_to_no_one() {
    let (mut s, mut sync) = (up(), serving());
    connect(&mut s, 200, 1);
    let mut first = greeted_on(&s, &mut sync, 1);
    first.request(ToWatch_::Request::ListFiles(ListFiles { after: 0 })).unwrap();
    send(&mut sync, s.state(), &mut first, handle(1));
    let Some(FileRequest::List(ticket, _)) = sync.take(s.state()) else { panic!() };
    disconnect(&mut s, 300, 1);
    connect(&mut s, 400, 1);

    let mut second = greeted_on(&s, &mut sync, 1);
    let list = second.request(ToWatch_::Request::ListFiles(ListFiles { after: 7 })).unwrap();
    send(&mut sync, s.state(), &mut second, handle(1));
    sync.reply(s.state(), ticket.answer(Err(ErrorCode::Busy)));
    assert!(!sync.pending(s.state()));
    let Some(FileRequest::List(ticket, ListFiles { after: 7 })) = sync.take(s.state()) else { panic!() };
    sync.reply(s.state(), ticket.answer(Ok(FileList::default())));
    deliver(&mut sync, s.state(), &mut second, handle(1));
    assert_eq!(incoming(&mut second), [Incoming::Reply { to: list, body: Reply_::Body::Files(FileList::default()) }]);
}

#[test]
fn the_phones_requests_are_taken_in_turn() {
    let (mut s, mut sync) = (up(), serving());
    connect(&mut s, 200, 1);
    connect(&mut s, 210, 2);
    let mut phones = [greeted_on(&s, &mut sync, 1), greeted_on(&s, &mut sync, 2)];
    let mut ask = |sync: &mut Sessions, i: usize| {
        let after = u32::try_from(i).unwrap();
        phones[i].request(ToWatch_::Request::ListFiles(ListFiles { after })).unwrap();
        send(sync, s.state(), &mut phones[i], handle(u8::try_from(i).unwrap() + 1));
    };
    ask(&mut sync, 1);
    let mut taken = Vec::new();
    for round in 0..5 {
        let Some(FileRequest::List(ticket, ListFiles { after })) = sync.take(s.state()) else { panic!() };
        assert_eq!(ticket.slot(), Slot::ALL[usize::try_from(after).unwrap()]);
        taken.push(after);
        sync.reply(s.state(), ticket.answer(Ok(FileList::default())));
        if round == 0 {
            ask(&mut sync, 0);
        }
        ask(&mut sync, usize::try_from(after).unwrap());
    }
    assert_eq!(taken, [1, 0, 1, 0, 1]);
}

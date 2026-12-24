use wrist_ble::{Cccd, ConnHandle, Payload, RadioEvent, Reason};
use wrist_bluenrg2::wake::ble::server::{CONTROL, EVENTS};
use wrist_bluenrg2::wake::ble::sync::Sync;
use wrist_sync_proto::link::{Incoming, Phone};
use wrist_sync_proto::{Hello, Ping, Reply_, ToWatch_, PROTOCOL};

const ROOM: usize = 20;

fn link() -> ConnHandle {
    ConnHandle::new(0x0801)
}

fn hello() -> Hello {
    Hello { client: "test".try_into().unwrap(), client_version: "1".try_into().unwrap(), protocol_min: PROTOCOL, protocol_max: PROTOCOL }
}

fn subscribe(sync: &mut Sync, link: ConnHandle, cccd: Cccd, phone: bool) {
    sync.saw(&RadioEvent::ServerSubscribe { link, attr: EVENTS, cccd }, phone, "0.7.0", |_| {});
}

/// Every frame `phone` has to send, written to control on `link`.
fn send(sync: &mut Sync, phone: &mut Phone, link: ConnHandle, is_phone: bool) {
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
        sync.saw(&event, is_phone, "0.7.0", |d| panic!("{d:?}"));
    }
}

/// Every frame the watch has, notified to `phone` as the chip took each.
fn deliver(sync: &mut Sync, phone: &mut Phone) -> usize {
    sync.answer();
    let mut frames = 0;
    while let Some(f) = sync.frame(ROOM) {
        assert_eq!(f.link, link());
        phone.receive(f.value, |d| panic!("{d:?}"));
        sync.sent(true);
        frames += 1;
    }
    frames
}

fn incoming(phone: &mut Phone) -> Vec<Incoming> {
    std::iter::from_fn(|| phone.next_incoming()).collect()
}

#[test]
fn a_phone_is_greeted_then_ponged() {
    let (mut sync, mut phone) = (Sync::default(), Phone::new(hello()));
    subscribe(&mut sync, link(), Cccd::Notify, true);
    send(&mut sync, &mut phone, link(), true);
    assert!(deliver(&mut sync, &mut phone) > 1, "a reply longer than one frame");
    let [Incoming::Reply { to, body: Reply_::Body::Hello(reply) }] = &incoming(&mut phone)[..] else { panic!() };
    assert_eq!((*to, reply.protocol, reply.firmware.as_str()), (Phone::HELLO, PROTOCOL, "0.7.0"));

    let ping = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    send(&mut sync, &mut phone, link(), true);
    deliver(&mut sync, &mut phone);
    assert_eq!(incoming(&mut phone), [Incoming::Reply { to: ping, body: Reply_::Body::Pong(wrist_sync_proto::Pong {}) }]);
}

#[test]
fn a_frame_the_chip_refused_goes_again_and_a_repeat_is_dropped() {
    let (mut sync, mut phone) = (Sync::default(), Phone::new(hello()));
    subscribe(&mut sync, link(), Cccd::Notify, true);
    send(&mut sync, &mut phone, link(), true);
    sync.answer();
    let first = sync.frame(ROOM).unwrap().value.to_vec();
    sync.sent(false);
    assert!(sync.held());
    assert_eq!(sync.frame(ROOM).unwrap().value, first, "the same frame");
    // It went, but the chip's answer was lost: the phone sees it twice.
    phone.receive(&first, |d| panic!("{d:?}"));
    let mut dropped = Vec::new();
    phone.receive(&first, |d| dropped.push(d));
    assert_eq!(dropped.len(), 1, "the repeat");
    sync.sent(true);
    assert!(!sync.held());
    deliver(&mut sync, &mut phone);
    assert!(matches!(&incoming(&mut phone)[..], [Incoming::Reply { body: Reply_::Body::Hello(_), .. }]));
}

#[test]
fn nothing_is_notified_to_a_phone_not_subscribed() {
    let (mut sync, mut phone) = (Sync::default(), Phone::new(hello()));
    send(&mut sync, &mut phone, link(), true);
    assert_eq!(deliver(&mut sync, &mut phone), 0);
    subscribe(&mut sync, link(), Cccd::Notify, true);
    subscribe(&mut sync, link(), Cccd::Off, true);
    assert_eq!(deliver(&mut sync, &mut phone), 0);
    subscribe(&mut sync, link(), Cccd::Notify, true);
    assert!(deliver(&mut sync, &mut phone) > 0, "the reply waited");
}

#[test]
fn only_the_phones_link_is_served() {
    let (mut sync, mut phone) = (Sync::default(), Phone::new(hello()));
    subscribe(&mut sync, link(), Cccd::Notify, false);
    send(&mut sync, &mut phone, link(), false);
    assert_eq!(deliver(&mut sync, &mut phone), 0);
}

#[test]
fn a_new_connection_starts_a_new_session() {
    let (mut sync, mut phone) = (Sync::default(), Phone::new(hello()));
    subscribe(&mut sync, link(), Cccd::Notify, true);
    send(&mut sync, &mut phone, link(), true);
    sync.saw(&RadioEvent::LinkDown { link: link(), reason: Reason(0x13) }, true, "0.7.0", |_| {});
    assert!(sync.frame(ROOM).is_none(), "the reply went with the link");

    // The next connection's phone numbers its frames from the start again.
    let mut phone = Phone::new(hello());
    subscribe(&mut sync, link(), Cccd::Notify, true);
    send(&mut sync, &mut phone, link(), true);
    deliver(&mut sync, &mut phone);
    assert!(matches!(&incoming(&mut phone)[..], [Incoming::Reply { body: Reply_::Body::Hello(_), .. }]));
}

#[test]
fn another_link_replaces_the_session() {
    let (mut sync, mut phone) = (Sync::default(), Phone::new(hello()));
    let other = ConnHandle::new(0x0802);
    subscribe(&mut sync, other, Cccd::Notify, true);
    send(&mut sync, &mut phone, other, true);
    subscribe(&mut sync, link(), Cccd::Notify, true);
    let mut phone = Phone::new(hello());
    send(&mut sync, &mut phone, link(), true);
    deliver(&mut sync, &mut phone);
    assert!(matches!(&incoming(&mut phone)[..], [Incoming::Reply { body: Reply_::Body::Hello(_), .. }]));
}

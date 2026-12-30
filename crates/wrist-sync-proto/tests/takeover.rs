//! Programs that use one connection in turn, or at once.

use std::collections::VecDeque;

use proptest::prelude::*;
use serde_json::Value;
use wrist_sync_proto::frame::{parse, Dropped, Received, Receiver, Sender, START, WINDOW};
use wrist_sync_proto::link::{Discarded, Incoming, Phone, Request, Serves, Unsent, Watch, QUEUE};
use wrist_sync_proto::{
    decode, encode, Error, ErrorCode, Event, Event_, FileList, FilesChanged, FromWatch, FromWatch_,
    Hello, HelloReply, ListFiles, Ping, Pong, Reply, Reply_, ToWatch, ToWatch_, PROTOCOL,
};

fn hex(s: &Value) -> Vec<u8> {
    let s = s.as_str().unwrap();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../vectors/takeover.json")).unwrap()
}

fn hello(protocol: u32) -> Hello {
    Hello {
        client: "a client".try_into().unwrap(),
        protocol_min: protocol,
        protocol_max: protocol,
        ..Hello::default()
    }
}

fn phone(frame: u16, id: u32) -> Phone {
    Phone::new(hello(PROTOCOL), frame, id)
}

fn watch() -> Watch {
    Watch::new("0.8.0".try_into().unwrap(), Serves { files: true })
}

/// All `phone` has to write, in writes of at most `room` bytes.
fn writes(phone: &mut Phone, room: usize) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    while phone
        .transmit(&mut vec![0; room], |w| {
            all.push(w.to_vec());
            Ok::<_, ()>(())
        })
        .unwrap()
    {
        assert!(all.len() < 1000);
    }
    all
}

fn give(watch: &mut Watch, phone: &mut Phone, room: usize) {
    for w in writes(phone, room) {
        watch.receive(0, &w, |d| panic!("{d:?}"));
    }
}

/// All the watch has to say, as messages.
fn said(watch: &mut Watch, to: &mut Receiver<512>) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    while watch
        .transmit(&mut [0; 64], |n| {
            to.receive(n, |r| match r {
                Received::Message(m) => all.push(m.to_vec()),
                Received::Dropped(d) => panic!("{d:?}"),
            });
            Ok::<_, ()>(())
        })
        .unwrap()
    {
        assert!(all.len() < 1000);
    }
    all
}

fn replies(messages: &[Vec<u8>]) -> Vec<Reply> {
    let reply = |m: &Vec<u8>| match decode::<FromWatch>(m).unwrap().kind {
        Some(FromWatch_::Kind::Reply(r)) => r,
        other => panic!("{other:?}"),
    };
    messages.iter().map(reply).collect()
}

fn greets(replies: &[Reply], id: u32) -> bool {
    matches!(replies, [Reply { to, body: Some(Reply_::Body::Hello(_)) }] if *to == id)
}

#[test]
fn watch_vectors() {
    for case in vectors()["watch"].as_array().unwrap() {
        let mut w = Watch::new("0.8.0".try_into().unwrap(), Serves::default());
        for write in case["writes"].as_array().unwrap() {
            w.receive(0, &hex(write), |_| ());
        }
        while let Some(Request::Ping(to)) = w.next_request() {
            w.reply(to, Ok(Pong {})).unwrap();
        }
        let want: Vec<_> = case["notifies"].as_array().unwrap().iter().map(hex).collect();
        assert_eq!(said(&mut w, &mut Receiver::new()), want, "{}", case["name"]);
    }
}

#[test]
fn client_vectors() {
    for case in vectors()["client"].as_array().unwrap() {
        let id = u32::try_from(case["hello"].as_u64().unwrap()).unwrap();
        let mut p = phone(0, id);
        writes(&mut p, 64);
        let mut sender = Sender::default();
        let mut replaced = None;
        for (n, message) in case["notified"].as_array().unwrap().iter().enumerate() {
            for frame in sender.frames(&hex(message), 20).unwrap() {
                let mut value = [0; 20];
                let len = frame.write(&mut value).unwrap();
                p.receive(&value[..len], |_| ());
            }
            while let Some(incoming) = p.next_incoming() {
                if incoming == Incoming::Replaced {
                    assert_eq!(replaced.replace(n), None, "{}: said twice", case["name"]);
                }
            }
        }
        let want = case["replaced"].as_u64().map(|n| usize::try_from(n).unwrap());
        assert_eq!(replaced, want, "{}", case["name"]);
    }
}

/// All that may come before a client takes any of it.
#[test]
fn a_client_with_all_there_may_be_to_take_is_still_told() {
    let mut p = phone(0, 100);
    let mut sender = Sender::default();
    let mut say = |p: &mut Phone, kind| {
        let mut message = [0; 512];
        let n = encode(&FromWatch { kind: Some(kind) }, &mut message).unwrap();
        for frame in sender.frames(&message[..n], 64).unwrap() {
            let mut value = [0; 64];
            let n = frame.write(&mut value).unwrap();
            p.receive(&value[..n], |d| panic!("{d:?}"));
        }
    };
    let reply = |to, body| FromWatch_::Kind::Reply(Reply { to, body: Some(body) });
    let greeting = || Reply_::Body::Hello(HelloReply::default());
    writes(&mut p, 64);
    say(&mut p, reply(100, greeting()));
    assert!(p.next_incoming().is_some());
    for _ in 0..QUEUE {
        p.request(ToWatch_::Request::Ping(Ping {})).unwrap();
    }
    writes(&mut p, 64);
    for (to, _) in (101..).zip(0..QUEUE) {
        let body = Event_::Body::FilesChanged(FilesChanged::default());
        say(&mut p, reply(to, Reply_::Body::Pong(Pong {})));
        say(&mut p, FromWatch_::Kind::Event(Event { body: Some(body) }));
    }
    say(&mut p, reply(7, greeting()));
    let got: Vec<_> = std::iter::from_fn(|| p.next_incoming()).collect();
    assert_eq!((got.len(), got.last()), (2 * QUEUE + 1, Some(&Incoming::Replaced)));
}

#[test]
fn a_client_replaced_again_is_told_once() {
    let mut p = phone(0, 100);
    let (mut w, mut others) = (watch(), [phone(500, 200), phone(900, 300)]);
    give(&mut w, &mut p, 64);
    for other in &mut others {
        give(&mut w, other, 64);
    }
    while w
        .transmit(&mut [0; 64], |n| {
            p.receive(n, |d| panic!("{d:?}"));
            Ok::<_, ()>(())
        })
        .unwrap()
    {}
    let got: Vec<_> = std::iter::from_fn(|| p.next_incoming()).collect();
    assert!(matches!(got[..], [Incoming::Reply { .. }, Incoming::Replaced]), "{got:?}");
}

/// Unless it drew the number of the last one's start, which is then taken for a copy.
#[test]
fn a_program_that_takes_over_a_connection_is_answered() {
    for left in (0..=u16::MAX).step_by(2997) {
        for seq in (0..=u16::MAX).step_by(1009) {
            let mut w = watch();
            give(&mut w, &mut phone(left, 1), 20);
            assert!(greets(&replies(&said(&mut w, &mut Receiver::new())), 1));
            for write in writes(&mut phone(seq, 2), 20) {
                w.receive(0, &write, |_| ());
            }
            let answered = greets(&replies(&said(&mut w, &mut Receiver::new())), 2);
            assert_eq!(answered, seq != left, "{left} {seq}");
        }
    }
}

/// Unless the late one's number is among those the next program is about to use.
#[test]
fn a_late_frame_of_the_program_before_does_not_hold_up_the_next() {
    for room in [20, 200] {
        let hello = writes(&mut phone(0, 200), room).concat();
        let (mut rest, mut frames) = (&hello[..], 0);
        while let Some((_, after)) = parse(rest) {
            (rest, frames) = (after, frames + 1);
        }
        for on in (0..=u16::MAX).step_by(97).chain([WINDOW - 1, WINDOW, WINDOW + 1]) {
            let (mut w, mut old) = (watch(), phone(500, 100));
            give(&mut w, &mut old, room);
            old.request(ToWatch_::Request::Ping(Ping {})).unwrap();
            let late = writes(&mut old, room).concat();
            // `on` after the last frame of the next one's `Hello`.
            let last = u16::from_le_bytes([late[0], late[1]]).wrapping_sub(on);
            let mut new = phone(last.wrapping_sub(frames - 1), 200);
            give(&mut w, &mut new, room);
            w.receive(0, &late, |_| ());
            new.request(ToWatch_::Request::Ping(Ping {})).unwrap();
            for write in writes(&mut new, room) {
                w.receive(0, &write, |_| ());
            }
            while let Some(Request::Ping(to)) = w.next_request() {
                w.reply(to, Ok(Pong {})).unwrap();
            }
            let answered = replies(&said(&mut w, &mut Receiver::new())).iter().any(|r| r.to == 201);
            assert_eq!(answered, !(1..=WINDOW).contains(&on), "{room} {on}");
        }
    }
}

#[test]
fn the_start_and_the_hello_are_one_write_if_they_fit() {
    let one = writes(&mut phone(9, 100), 64);
    assert_eq!((one.len(), &one[0][..8]), (1, &[9, 0, START, 0, 0, 10, 0, 0][..]));
    let fits = one[0].len();
    assert_eq!(writes(&mut phone(9, 100), fits), one);
    let split = writes(&mut phone(9, 100), fits - 1);
    assert_eq!((split.len(), &split[0][..]), (2, &[9, 0, START, 0, 0][..]));
    assert_eq!(split.concat(), one[0]);
}

#[test]
fn a_start_refused_goes_again_the_same() {
    for room in [20, 64] {
        let mut p = phone(9, 100);
        let mut first = Vec::new();
        p.transmit(&mut vec![0; room], |w| {
            first.extend_from_slice(w);
            Err(())
        })
        .unwrap_err();
        assert_eq!(writes(&mut p, 64)[0], first);
    }
}

/// An answer part sent goes on to its end, so that its frames stay whole.
#[test]
fn a_second_hello_ends_the_session_there_was() {
    let (mut w, mut old) = (watch(), phone(7, 100));
    let mut heard = Receiver::new();
    give(&mut w, &mut old, 64);
    said(&mut w, &mut heard);
    for _ in 0..3 {
        old.request(ToWatch_::Request::ListFiles(ListFiles::default())).unwrap();
    }
    give(&mut w, &mut old, 64);
    let Some(Request::ListFiles(first, _)) = w.next_request() else { panic!() };
    let Some(Request::ListFiles(second, _)) = w.next_request() else { panic!() };
    let list = FileList { cursor: [7; 37].into_iter().collect(), ..FileList::default() };
    w.reply(first, Ok(list)).unwrap();
    w.reply(second, Ok(FileList::default())).unwrap();
    let Some(Request::ListFiles(third, _)) = w.next_request() else { panic!() };
    let mut out = [0; 20];
    let n = w.frame(&mut out).unwrap().unwrap();
    heard.receive(&out[..n], |r| panic!("{r:?}"));

    give(&mut w, &mut phone(7000, 200), 64);
    w.sent();
    let got = replies(&said(&mut w, &mut heard));
    assert!(got.len() == 2 && got[0].to == 101 && greets(&got[1..], 200), "{got:?}");
    assert_eq!(w.next_request(), None);
    assert_eq!(w.reply(third, Ok(FileList::default())), Err(Unsent::Stale));
}

/// With as many `Hello`s as there may be, the last are answered, in order.
#[test]
fn many_hellos_leave_the_last_answered() {
    let mut w = watch();
    for n in 1..=9 {
        give(&mut w, &mut phone(n * 1000, n.into()), 64);
    }
    let got: Vec<_> =
        replies(&said(&mut w, &mut Receiver::new())).into_iter().map(|r| r.to).collect();
    assert_eq!(got, [6, 7, 8, 9]);
}

/// The rest of the message the start cut off never joins the next one.
#[test]
fn a_start_does_not_mix_two_messages() {
    let frames = |seq: u16, message: &[u8]| -> Vec<Vec<u8>> {
        let mut sender = Sender::starting_at(seq);
        let frame = |f: wrist_sync_proto::frame::Frame<'_>| {
            let mut value = vec![0; f.len()];
            f.write(&mut value).unwrap();
            value
        };
        sender.frames(message, 20).unwrap().map(frame).collect()
    };
    let start = |seq: u16| [&seq.to_le_bytes()[..], &[START, 0, 0]].concat();
    let old = frames(9, &[0xAA; 60]);
    for cut in 1..old.len() {
        let next = 9 + u16::try_from(cut).unwrap();
        for seq in [0, next - 1, next, next + 1, 60_000] {
            let mut r = Receiver::<512>::new();
            let mut got = Vec::new();
            let mut on = |m: Received<'_>| {
                if let Received::Message(m) = m {
                    got.push(m.to_vec());
                }
            };
            let again = seq ^ 0x5555;
            let after = frames(again.wrapping_add(1), &[0xBB; 60]);
            let (before, late) = old.split_at(cut);
            for f in before.iter().chain([&start(seq)]).chain(late) {
                r.receive(f, &mut on);
            }
            for f in [start(again)].iter().chain(&after) {
                r.receive(f, &mut on);
            }
            assert_eq!(got, [[0xBB; 60]], "{cut} {seq}");
        }
    }
}

/// Every version answers a `Hello` of another `PROTOCOL`.
#[test]
fn a_client_of_another_version_is_told() {
    let mut w = watch();
    let old = ToWatch { id: 1, request: Some(ToWatch_::Request::Hello(hello(1))) };
    let mut message = [0; 64];
    let n = encode(&old, &mut message).unwrap();
    // Another version's client may send no start frame.
    for f in Sender::default().frames(&message[..n], 64).unwrap() {
        let mut value = [0; 64];
        let n = f.write(&mut value).unwrap();
        w.receive(0, &value[..n], |d| panic!("{d:?}"));
    }
    let refused = Reply_::Body::Error(Error { code: ErrorCode::Protocol });
    let want = Reply { to: 1, body: Some(refused) };
    assert_eq!(replies(&said(&mut w, &mut Receiver::new())), [want]);
}

proptest! {
    /// Frames packed into writes any way, and any write given twice.
    #[test]
    fn a_copy_of_a_start_is_a_copy(
        seqs: (u16, u16),
        room in 6usize..80,
        cuts in prop::collection::vec(any::<bool>(), 60),
        twice in prop::collection::vec(any::<bool>(), 60),
    ) {
        prop_assume!(seqs.0 != seqs.1);
        let mut w = watch();
        let mut heard = Receiver::new();
        let (mut cuts, mut twice) = (cuts.into_iter().cycle(), twice.into_iter().cycle());
        for (seq, id) in [(seqs.0, 70), (seqs.1, 71)] {
            let mut packed: Vec<Vec<u8>> = vec![Vec::new()];
            for f in writes(&mut phone(seq, id), room) {
                if cuts.next().unwrap() {
                    packed.push(Vec::new());
                }
                packed.last_mut().unwrap().extend(f);
            }
            for write in packed {
                for _ in 0..=usize::from(twice.next().unwrap()) {
                    w.receive(0, &write, |d| {
                        assert!(matches!(d, Discarded::Frame(Dropped::Repeat { .. })), "{d:?}");
                    });
                }
            }
            prop_assert!(greets(&replies(&said(&mut w, &mut heard)), id));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Out,
    Asked,
    In,
    Replaced,
    Ended,
}

/// A client that keeps the schema's rules: it begins at most twice.
struct Client {
    phone: Phone,
    at: At,
    begun: u32,
    random: u32,
}

impl Client {
    fn new(random: u32) -> Self {
        Self { phone: phone(0, 1), at: At::Out, begun: 0, random }
    }

    fn draw(&mut self) -> u32 {
        self.random = self.random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.random >> 3
    }

    fn begin(&mut self) {
        if self.begun == 2 {
            self.at = At::Ended;
            return;
        }
        self.begun += 1;
        let (frame, id) = (self.draw().to_le_bytes(), self.draw());
        self.phone = phone(u16::from_le_bytes([frame[0], frame[1]]), id);
        self.at = At::Asked;
    }

    fn hears(&mut self, notification: &[u8]) {
        if !matches!(self.at, At::Asked | At::In) {
            return;
        }
        self.phone.receive(notification, |_| ());
        while let Some(incoming) = self.phone.next_incoming() {
            match incoming {
                Incoming::Replaced => {
                    self.at = At::Replaced;
                    return;
                }
                Incoming::Reply { body: Reply_::Body::Error(e), .. }
                    if e.code == ErrorCode::NoHello =>
                {
                    return self.begin();
                }
                _ => self.at = At::In,
            }
        }
    }
}

/// Two programs with `choices` for what happens next, then until nothing does: where each ends,
/// and how often one had no answer for ten seconds.
fn two(choices: &[u8], room: usize, pings: bool, seeds: [u32; 2]) -> ([At; 2], u32) {
    let mut w = watch();
    let mut c = seeds.map(Client::new);
    let (mut up, mut down) = (VecDeque::<Vec<u8>>::new(), VecDeque::<Vec<u8>>::new());
    let mut choices = choices.iter().copied();
    let (mut idle, mut waits) = (0, 0);
    for n in 0u32.. {
        assert!(n < 100_000, "without end");
        // Once they run out, each thing in turn.
        let chosen = choices.next();
        let choice = chosen.unwrap_or(n.to_le_bytes()[0]) % 8;
        let did = match choice {
            0 | 1 => {
                let c = &mut c[usize::from(choice)];
                match c.at {
                    At::Out => c.begin(),
                    At::In
                        if pings
                            && n < 200
                            && c.phone.request(ToWatch_::Request::Ping(Ping {})).is_ok() =>
                    {
                        c.at = At::Asked;
                    }
                    _ => {}
                }
                matches!(c.at, At::Asked) && n < 200
            }
            2 | 3 => {
                let c = &mut c[usize::from(choice - 2)];
                matches!(c.at, At::Asked | At::In)
                    && c.phone
                        .transmit(&mut vec![0; room], |f| {
                            up.push_back(f.to_vec());
                            Ok::<_, ()>(())
                        })
                        .unwrap()
            }
            4 => up.pop_front().map(|f| w.receive(0, &f, |_| ())).is_some(),
            5 => match w.next_request() {
                Some(Request::Ping(to)) => w.reply(to, Ok(Pong {})).is_ok(),
                _ => false,
            },
            6 => w
                .transmit(&mut vec![0; room], |f| {
                    down.push_back(f.to_vec());
                    Ok::<_, ()>(())
                })
                .unwrap(),
            _ => down.pop_front().map(|f| c.iter_mut().for_each(|c| c.hears(&f))).is_some(),
        };
        idle = if did || chosen.is_some() { 0 } else { idle + 1 };
        if idle > 16 && c.iter().all(|c| c.at != At::Out) {
            let Some(waiting) = c.iter_mut().find(|c| c.at == At::Asked) else { break };
            waits += 1;
            waiting.begin();
            idle = 0;
        }
    }
    (c.map(|c| c.at), waits)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, ..ProptestConfig::default() })]

    /// They do not keep displacing each other. With a start and a `Hello` in one write and nothing
    /// else asked, one has the connection, the other knows it has not, and neither had to wait.
    #[test]
    fn two_programs_come_to_rest_with_one_at_most_in_session(
        choices in prop::collection::vec(any::<u8>(), 0..160),
        room in prop::sample::select(vec![20usize, 200]),
        pings: bool,
    ) {
        let (at, waits) = two(&choices, room, pings, [77, 9_999]);
        prop_assert!(at.iter().filter(|a| **a == At::In).count() <= 1, "{:?}", at);
        if room == 200 && !pings {
            prop_assert!(at.contains(&At::In) && at.contains(&At::Replaced), "{:?}", at);
            prop_assert_eq!(waits, 0);
        }
    }
}

/// With a start and a `Hello` in one write, only a late frame numbered by chance as one of the next
/// program's keeps that one waiting.
#[test]
fn a_busy_program_seldom_keeps_the_next_waiting() {
    let mut random = Client::new(1);
    let runs = 2000;
    let waited = (0..runs).filter(|_| {
        let n = random.draw() % 160;
        let choices: Vec<_> = (0..n).map(|_| random.draw().to_le_bytes()[2]).collect();
        two(&choices, 200, true, [random.draw(), random.draw()]).1 > 0
    });
    let waited = waited.count();
    assert!(waited < runs / 50, "{waited}");
}

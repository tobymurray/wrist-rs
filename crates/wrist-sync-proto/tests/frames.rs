use std::fmt::Write as _;

use proptest::prelude::*;
use serde_json::{json, Value};
use wrist_sync_proto::frame::{
    Dropped, Received, Receiver, RoomTooSmall, Sender, CONTINUES, HEADER, MORE, RESERVED,
};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn unhex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    })
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../vectors/frames.json")).unwrap()
}

fn encoded(sender: &mut Sender, message: &[u8], room: usize) -> Vec<Vec<u8>> {
    sender
        .frames(message, room)
        .unwrap()
        .map(|frame| {
            let mut out = vec![0; frame.len()];
            assert_eq!(frame.write(&mut out), Some(frame.len()));
            out
        })
        .collect()
}

fn as_json(received: &Received<'_>) -> Value {
    match received {
        Received::Message(m) => json!({ "message": unhex(m) }),
        Received::Dropped(Dropped::Truncated) => json!({ "dropped": "truncated" }),
        Received::Dropped(d) => {
            let (name, seq) = match *d {
                Dropped::Repeat { seq } => ("repeat", seq),
                Dropped::Flags { seq } => ("flags", seq),
                Dropped::Orphan { seq } => ("orphan", seq),
                Dropped::Unfinished { seq } => ("unfinished", seq),
                Dropped::TooLong { seq } => ("too_long", seq),
                Dropped::Truncated => unreachable!(),
            };
            json!({ "dropped": name, "seq": seq })
        }
    }
}

#[test]
fn send_vectors() {
    for case in vectors()["send"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut sender =
            Sender::starting_at(u16::try_from(case["first_seq"].as_u64().unwrap()).unwrap());
        let room = usize::try_from(case["room"].as_u64().unwrap()).unwrap();
        let frames: Vec<String> =
            encoded(&mut sender, &hex(case["message"].as_str().unwrap()), room)
                .iter()
                .map(|f| unhex(f))
                .collect();
        let expected: Vec<&str> =
            case["frames"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
        assert_eq!(frames, expected, "{name}");
    }
}

#[test]
fn receive_vectors() {
    for case in vectors()["receive"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        assert_eq!(case["capacity"], 16, "{name}");
        let mut receiver = Receiver::<16>::new();
        let mut out = Vec::new();
        for write in case["writes"].as_array().unwrap() {
            receiver.receive(&hex(write.as_str().unwrap()), |r| out.push(as_json(&r)));
        }
        assert_eq!(Value::Array(out), case["out"], "{name}");
    }
}

#[test]
fn reserved_is_every_bit_but_the_two_flags() {
    assert_eq!(RESERVED, !(MORE | CONTINUES));
}

#[test]
fn frames_know_their_count_and_length() {
    let frames = Sender::default().frames(&[0; 7], HEADER + 3).unwrap();
    assert_eq!(frames.len(), 3);
    let lens: Vec<(usize, bool)> = frames.map(|f| (f.len(), f.is_empty())).collect();
    assert_eq!(lens, [(HEADER + 3, false), (HEADER + 3, false), (HEADER + 1, false)]);
    let mut empty = Sender::default().frames(b"", HEADER + 1).unwrap();
    let frame = empty.next().unwrap();
    assert_eq!((frame.len(), frame.is_empty(), empty.len()), (HEADER, true, 0));
}

#[test]
fn room_must_leave_a_byte_after_the_header() {
    assert_eq!(Sender::default().frames(b"x", HEADER).err(), Some(RoomTooSmall));
    assert_eq!(Sender::default().frames(b"x", HEADER + 1).map(Iterator::count), Ok(1));
}

#[test]
fn the_next_message_numbers_on_from_the_last() {
    let mut sender = Sender::starting_at(10);
    assert_eq!(sender.frames(&[0; 7], HEADER + 3).unwrap().count(), 3);
    assert_eq!(sender.frames(b"", 64).unwrap().next().unwrap().seq, 13);
}

#[test]
fn reset_forgets_a_message_in_progress_and_the_recent_seqs() {
    let mut receiver = Receiver::<16>::new();
    let mut out = Vec::new();
    receiver.receive(&hex("0000010100aa"), |r| out.push(as_json(&r)));
    receiver.reset();
    receiver.receive(&hex("0000000100bb"), |r| out.push(as_json(&r)));
    assert_eq!(out, [json!({ "message": "bb" })]);
}

proptest! {
    /// Any message split at any room, its frames packed into writes any way and any write delivered
    /// twice, comes out whole and once.
    #[test]
    fn a_message_survives_splitting_packing_and_doubled_writes(
        message in proptest::collection::vec(any::<u8>(), 0..200),
        room in (HEADER + 1)..64,
        first_seq: u16,
        cuts in proptest::collection::vec(any::<bool>(), 0..64),
        doubles in proptest::collection::vec(any::<bool>(), 0..64),
    ) {
        let frames = encoded(&mut Sender::starting_at(first_seq), &message, room);
        let mut writes: Vec<Vec<u8>> = vec![Vec::new()];
        for (i, frame) in frames.iter().enumerate() {
            if i > 0 && cuts.get(i).copied().unwrap_or(true) {
                writes.push(Vec::new());
            }
            writes.last_mut().unwrap().extend_from_slice(frame);
        }
        let mut receiver = Receiver::<256>::new();
        let mut messages = Vec::new();
        let mut drops = Vec::new();
        for (i, write) in writes.iter().enumerate() {
            let times = if doubles.get(i).copied().unwrap_or(false) { 2 } else { 1 };
            for _ in 0..times {
                receiver.receive(write, |r| match r {
                    Received::Message(m) => messages.push(m.to_vec()),
                    Received::Dropped(d) => drops.push(d),
                });
            }
        }
        prop_assert_eq!(messages, vec![message]);
        prop_assert!(drops.iter().all(|d| matches!(d, Dropped::Repeat { .. })), "{:?}", drops);
    }

    /// Whatever bytes arrive, the receiver neither panics nor gives back a message longer than it holds.
    #[test]
    fn any_bytes_are_safe(writes in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 0..16)) {
        let mut receiver = Receiver::<16>::new();
        for write in &writes {
            receiver.receive(write, |r| if let Received::Message(m) = r { assert!(m.len() <= 16) });
        }
    }
}

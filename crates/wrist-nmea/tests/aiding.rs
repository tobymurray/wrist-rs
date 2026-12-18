//! The receiver's requests for aiding at power-on, and the commands that answer them.

use wrist_nmea::{checksum, parse, pair, Aiding, Command, Degrees, Sentence, Want};

fn line(body: &str) -> Vec<u8> {
    format!("${body}*{:02X}\r\n", checksum(body.as_bytes())).into_bytes()
}

/// What the receiver said after its enable went high, in order.
const POWER_ON: [&str; 7] = [
    "PAIR001,002,1",
    "PAIR001,021,0",
    "PAIR011,001",
    "PAIR010,1,-1",
    "PAIR010,2,-1",
    "PAIR001,002,0",
    "PAIR001,021,0",
];

#[test]
fn requests_and_acknowledgements_decode() {
    let got: Vec<Sentence> = POWER_ON.iter().map(|b| parse(&line(b)).unwrap()).collect();
    assert_eq!(got[0], Sentence::Ack { command: 2, result: 1 });
    assert_eq!(got[2], Sentence::Other { talker: *b"PA", kind: *b"IR0" });
    assert_eq!(got[3], Sentence::Wants(Want::Time));
    assert_eq!(got[4], Sentence::Wants(Want::Location));
    assert_eq!(got[5], Sentence::Ack { command: 2, result: 0 });
    assert!(matches!(parse(&line("PAIR010,6,-1,2350,1,45,-75")), Ok(Sentence::Other { .. })), "a request not answered");
    assert!(parse(&line("PAIR001,002")).is_err());
}

#[test]
fn aiding_asked_for_is_sent_once_the_receiver_is_on() {
    let mut aiding = Aiding::default();
    let mut sent = Vec::new();
    for body in POWER_ON {
        assert_eq!(aiding.note(&parse(&line(body)).unwrap()), None, "{body}");
        while let Some(want) = aiding.due() {
            sent.push((body, want));
        }
    }
    assert_eq!(sent, [("PAIR001,002,0", Want::Time), ("PAIR001,002,0", Want::Location)]);
    aiding.note(&parse(&line("PAIR001,002,0")).unwrap());
    assert_eq!(aiding.due(), None, "each once");
    aiding.note(&Sentence::Wants(Want::Location));
    assert_eq!(aiding.due(), Some(Want::Location), "asked again once on");
}

#[test]
fn each_request_has_its_place_and_its_answer() {
    for (i, want) in Want::ALL.into_iter().enumerate() {
        assert_eq!(want as usize, i);
    }
    assert_eq!(Want::ALL.map(Want::command), [pair::TIME, pair::LOCATION]);
    assert!(Command::time((2026, 1, 1, 0, 0, 0)).bytes().starts_with(b"$PAIR590,"));
    assert!(Command::location(0, 0, 1).bytes().starts_with(b"$PAIR600,"));
}

#[test]
fn a_failed_power_on_sends_nothing() {
    let mut aiding = Aiding::default();
    aiding.note(&Sentence::Wants(Want::Time));
    aiding.note(&parse(&line("PAIR001,002,2")).unwrap());
    assert_eq!(aiding.due(), None);
}

#[test]
fn a_failure_and_the_answers_to_aiding_are_told() {
    let mut aiding = Aiding::default();
    let mut told = |body: &str| aiding.note(&parse(&line(body)).unwrap());
    assert_eq!(told("PAIR001,590,1"), None, "still processing");
    assert_eq!(told("PAIR001,590,0"), Some((590, 0)));
    assert_eq!(told("PAIR001,600,4"), Some((600, 4)));
    assert_eq!(told("PAIR001,021,0"), None);
    assert_eq!(told("PAIR001,021,3"), Some((21, 3)));
}

#[test]
fn the_commands_are_framed_and_checksummed() {
    let time = Command::time((2026, 12, 7, 9, 5, 58));
    assert_eq!(time.bytes(), line("PAIR590,2026,12,07,09,05,58"));
    let location = Command::location(454_215_296, -756_971_931, 10_000);
    assert_eq!(location.bytes(), line("PAIR600,45.4215296,-75.6971931,0.0,10000.0,10000.0,0,10000.0"));
    assert_eq!(Command::location(-5, 0, 1).bytes(), line("PAIR600,-0.0000005,0.0000000,0.0,1.0,1.0,0,1.0"));
    let widest = Command::location(-900_000_000, -1_800_000_000, u32::MAX);
    assert_eq!(
        widest.bytes(),
        line("PAIR600,-90.0000000,-180.0000000,0.0,4294967295.0,4294967295.0,0,4294967295.0"),
        "never cut short"
    );
    assert_eq!(Degrees(1_800_000_000).to_string(), "180.0000000");
    // The example in the stock kernel's `AirohaBase.cpp`.
    assert!(line("PAIR600,45.000000,-30.000000,175.0,50.0,50.0,0,100.0").ends_with(b"*0D\r\n"));
}

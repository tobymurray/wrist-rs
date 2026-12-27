//! Stock's single-band setup, sent once the receiver is on, ahead of the trim and the aiding.

use wrist_nmea::{
    checksum, pair, parse, Due, Kind, Next, Note, Sentence, Startup, Told, Want, L1_ONLY,
    POWER_ON_WAIT_MS,
};

fn line(body: &str) -> Vec<u8> {
    format!("${body}*{:02X}\r\n", checksum(body.as_bytes())).into_bytes()
}

fn ack(body: &str) -> Sentence {
    parse(&line(body)).unwrap()
}

/// What `startup` has due at `now_ms`, as the bytes sent or a word for the rest.
fn drain(startup: &mut Startup, now_ms: u64) -> Vec<String> {
    (0..16)
        .map_while(|_| startup.next(now_ms))
        .map(|next| match next {
            Next::Send(c) => String::from_utf8(c.bytes().to_vec()).unwrap(),
            other => format!("{other:?}"),
        })
        .collect()
}

/// Nothing due.
const NOTHING: [String; 0] = [];

fn sent(bodies: &[&str]) -> Vec<String> {
    bodies.iter().map(|b| String::from_utf8(line(b)).unwrap()).collect()
}

fn due(d: Due) -> String {
    format!("{:?}", Next::Due(d))
}

#[test]
fn each_command_waits_for_the_last_ones_acknowledgement() {
    let mut startup = Startup::new(&L1_ONLY, 0);
    assert_eq!(drain(&mut startup, 0), NOTHING, "not before the receiver is on");
    assert_eq!(startup.note(&ack("PAIR001,002,1")), None, "still processing");
    assert_eq!(startup.note(&ack("PAIR010,1,-1")), None);
    assert_eq!(
        startup.note(&ack("PAIR001,002,0")),
        Some(Note::Answered { command: pair::POWER_ON, result: 0, sent: false })
    );
    let mut all = Vec::new();
    for (at, answer) in [
        (10, "PAIR001,382,0"),
        (20, "PAIR001,003,0"),
        (30, "PAIR001,104,0"),
        (40, "PAIR001,002,0"),
        (50, "PAIR001,382,0"),
    ] {
        let now = drain(&mut startup, at);
        assert_eq!(now.len(), 1, "one at a time: {now:?}");
        all.extend(now);
        assert_eq!(startup.note(&ack("PAIR001,062,0")), None, "another command's");
        let Some(Note::Answered { sent: true, result: 0, .. }) = startup.note(&ack(answer)) else {
            panic!("{answer}")
        };
    }
    all.extend(drain(&mut startup, 60));
    assert_eq!(
        startup.note(&ack("PAIR001,004,0")),
        Some(Note::Answered { command: pair::HOT_START, result: 0, sent: true })
    );
    assert_eq!(
        all,
        sent(&["PAIR382,1", "PAIR003", "PAIR104,0", "PAIR002", "PAIR382,0", "PAIR004"])
    );
    assert_eq!(
        drain(&mut startup, 70),
        ["SetupDone".to_owned(), due(Due::Trim), due(Due::Aid(Want::Time))]
    );
    assert_eq!(drain(&mut startup, 80), NOTHING);
}

#[test]
fn a_command_not_answered_in_time_is_given_up_and_the_next_sent() {
    let mut startup = Startup::new(&L1_ONLY, 100);
    assert_eq!(startup.until_ms(), Some(100 + POWER_ON_WAIT_MS));
    assert_eq!(drain(&mut startup, 100 + POWER_ON_WAIT_MS - 1), NOTHING);
    let gave_up = |command: u16, sent: bool| format!("{:?}", Next::GaveUp { command, sent });
    assert_eq!(
        drain(&mut startup, 100 + POWER_ON_WAIT_MS),
        [gave_up(pair::POWER_ON, false), sent(&["PAIR382,1"])[0].clone()]
    );
    assert_eq!(startup.until_ms(), Some(100 + POWER_ON_WAIT_MS + 500));
    assert_eq!(
        drain(&mut startup, 1_600),
        [gave_up(pair::SLEEP_LOCK, true), sent(&["PAIR003"])[0].clone()]
    );
    assert_eq!(startup.note(&ack("PAIR001,382,0")), None, "too late");
    assert_eq!(
        startup.note(&ack("PAIR001,003,3")),
        Some(Note::Answered { command: pair::POWER_OFF, result: 3, sent: true })
    );
    assert_eq!(startup.until_ms(), None);
}

#[test]
fn the_trim_and_aiding_follow_the_setup_and_a_request_after_it_is_answered() {
    let mut startup = Startup::new(&L1_ONLY, 0);
    let mut all = Vec::new();
    for body in [
        "PAIR001,002,1",
        "PAIR010,1,-1",
        "PAIR010,2,-1",
        "PAIR001,002,0",
        "PAIR001,382,0",
        "PAIR001,003,0",
        "PAIR001,104,0",
        "PAIR001,002,0",
        "PAIR001,382,0",
        "PAIR010,1,-1",
    ] {
        startup.note(&ack(body));
        all.extend(drain(&mut startup, 0));
    }
    assert!(all.iter().all(|o| o.starts_with('$')), "nothing else before the setup ends: {all:?}");
    assert_eq!(all.len(), L1_ONLY.len());
    startup.note(&ack("PAIR001,004,0"));
    assert_eq!(
        drain(&mut startup, 0),
        [
            "SetupDone".to_owned(),
            due(Due::Trim),
            due(Due::Aid(Want::Time)),
            due(Due::Aid(Want::Location))
        ]
    );
    for _ in 1..Kind::UNREAD.len() {
        assert_eq!(startup.note(&ack("PAIR001,062,0")), None);
    }
    assert_eq!(startup.note(&ack("PAIR001,062,0")), Some(Note::Told(Told::Trimmed)));
    assert_eq!(
        startup.note(&ack("PAIR001,600,0")),
        Some(Note::Told(Told::Answer { command: pair::LOCATION, result: 0 }))
    );
    startup.note(&ack("PAIR010,2,-1"));
    assert_eq!(drain(&mut startup, 0), [due(Due::Aid(Want::Location))], "asked again after the setup");
}

#[test]
fn no_steps_send_nothing_and_leave_every_answer_to_the_aiding() {
    let mut startup = Startup::new(&[], 0);
    assert_eq!(startup.until_ms(), None);
    assert_eq!(drain(&mut startup, u64::MAX), NOTHING);
    assert_eq!(startup.note(&ack("PAIR001,002,0")), None);
    startup.note(&ack("PAIR010,1,-1"));
    assert_eq!(drain(&mut startup, 0), [due(Due::Trim), due(Due::Aid(Want::Time))]);
    assert_eq!(
        startup.note(&ack("PAIR001,002,4")),
        Some(Note::Told(Told::Answer { command: pair::POWER_ON, result: 4 })),
        "not the setup's"
    );
    assert!(startup.dual_band());
}

#[test]
fn the_receiver_tracks_l1_alone_only_once_the_band_command_is_acknowledged_zero() {
    for (answer, dual_band) in [
        (Some("PAIR001,104,0"), false),
        (Some("PAIR001,104,2"), true),
        (Some("PAIR001,104,3"), true),
        (None, true),
    ] {
        let mut startup = Startup::new(&L1_ONLY, 0);
        let mut at = 0;
        startup.note(&ack("PAIR001,002,0"));
        for body in ["PAIR001,382,0", "PAIR001,003,0"] {
            drain(&mut startup, at);
            startup.note(&ack(body));
            at += 10;
        }
        assert!(startup.dual_band());
        let band = drain(&mut startup, at);
        assert_eq!(band, sent(&["PAIR104,0"]));
        startup.note(&ack("PAIR001,104,1"));
        assert!(startup.dual_band(), "still processing");
        match answer {
            Some(body) => {
                startup.note(&ack(body));
            }
            None => at = startup.until_ms().unwrap(),
        }
        drain(&mut startup, at);
        assert_eq!(startup.dual_band(), dual_band, "{answer:?}");
        let late = startup.note(&ack("PAIR001,104,0"));
        let taken = answer.is_none();
        assert_eq!(late, taken.then_some(Note::Answered { command: pair::DUAL_BAND, result: 0, sent: true }), "{answer:?}");
        assert_eq!(startup.dual_band(), dual_band && !taken, "{answer:?}: an answer after the wait still counts, once");
        assert_eq!(startup.note(&ack("PAIR001,104,0")), None, "{answer:?}");
    }
}

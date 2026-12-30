//! The receiver's requests for aiding at power-on, and the commands that answer them.

use wrist_nmea::{checksum, parse, pair, Aiding, Command, Degrees, Due, Fix, Kind, Sentence, Told, Want};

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
fn the_sentences_are_trimmed_and_aiding_asked_for_sent_once_the_receiver_is_on() {
    let mut aiding = Aiding::default();
    let mut sent = Vec::new();
    for body in POWER_ON {
        assert_eq!(aiding.note(&parse(&line(body)).unwrap()), None, "{body}");
        while let Some(due) = aiding.due() {
            sent.push((body, due));
        }
    }
    let on = "PAIR001,002,0";
    assert_eq!(sent, [(on, Due::Trim), (on, Due::Aid(Want::Time)), (on, Due::Aid(Want::Location))]);
    aiding.note(&parse(&line(on)).unwrap());
    assert_eq!(aiding.due(), None, "each once");
    aiding.note(&Sentence::Wants(Want::Location));
    assert_eq!(aiding.due(), Some(Due::Aid(Want::Location)), "asked again once on");
}

/// A receiver on, its sentences trimmed.
fn trimmed() -> Aiding {
    let mut aiding = Aiding::default();
    aiding.note(&Sentence::Ack { command: pair::POWER_ON, result: 0 });
    assert_eq!(aiding.due(), Some(Due::Trim));
    aiding
}

#[test]
fn the_trim_is_told_once_every_rate_is_acknowledged_done() {
    let mut aiding = trimmed();
    let rate = |result| Sentence::Ack { command: pair::RATE, result };
    let unread = Kind::UNREAD.len();
    for _ in 1..unread {
        assert_eq!(aiding.note(&rate(1)), None, "still processing");
        assert_eq!(aiding.note(&rate(0)), None);
    }
    assert_eq!(aiding.note(&rate(0)), Some(Told::Trimmed));
    assert_eq!(aiding.note(&rate(0)), None, "told once");

    let mut aiding = trimmed();
    assert_eq!(aiding.note(&rate(2)), Some(Told::Answer { command: pair::RATE, result: 2 }));
    for _ in 1..unread {
        assert_eq!(aiding.note(&rate(0)), None, "not all done");
    }
}

#[test]
fn only_the_sentences_the_fix_reads_stay_on() {
    for (i, kind) in Kind::ALL.into_iter().enumerate() {
        assert_eq!(kind as usize, i);
    }
    assert_eq!(Kind::UNREAD, [Kind::Gll, Kind::Gsa, Kind::Gsv, Kind::Vtg, Kind::Zda]);
    assert_eq!(Fix::READS, [Kind::Gga, Kind::Rmc]);
    for body in [
        "GPGLL,4916.45,N,12311.12,W,225444,A",
        "GNGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1",
        "GPGSV,3,1,11,03,03,111,00,04,15,270,00,06,01,010,00,13,06,292,00",
        "GPVTG,054.7,T,034.4,M,005.5,N,010.2,K",
        "GPZDA,201530.00,04,07,2002,00,00",
    ] {
        let mut fix = Fix::NONE;
        fix.note(&parse(&line(body)).unwrap(), 0);
        assert_eq!(fix, Fix::NONE, "{body} is not read");
    }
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
    let answer = |command, result| Some(Told::Answer { command, result });
    assert_eq!(told("PAIR001,590,1"), None, "still processing");
    assert_eq!(told("PAIR001,590,0"), answer(590, 0));
    assert_eq!(told("PAIR001,600,4"), answer(600, 4));
    assert_eq!(told("PAIR001,021,0"), None);
    assert_eq!(told("PAIR001,021,3"), answer(21, 3));
    assert_eq!(told("PAIR001,062,0"), None, "a rate not asked for");
}

#[test]
fn the_commands_are_framed_and_checksummed() {
    assert!(Command::rate(Kind::Gga, 3).bytes().ends_with(b"$PAIR062,0,3*3D\r\n"), "the specification's example");
    assert_eq!(Command::rate(Kind::Zda, 0).bytes(), line("PAIR062,6,0"));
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

/// The published protocol's examples, and every answer to a setting told.
#[test]
fn a_setting_is_sent_as_specified_and_its_answer_told() {
    assert_eq!(Command::signal(15).bytes(), b"$PAIR058,15*1F\r\n");
    assert_eq!(Command::horizon(5).bytes(), b"$PAIR072,5*26\r\n");
    assert_eq!(Command::movement(1).bytes(), b"$PAIR080,1*2F\r\n");
    let mut aiding = Aiding::default();
    for (command, result) in [(58, 0), (72, 0), (80, 0), (80, 4)] {
        let told = aiding.note(&parse(&line(&format!("PAIR001,{command:03},{result}"))).unwrap());
        assert_eq!(told, Some(Told::Answer { command, result }));
    }
}

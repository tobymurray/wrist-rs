//! The band set while the receiver runs: its GNSS off, the band, and on again.

use wrist_nmea::{checksum, pair, parse, Next, Note, Sentence, Startup};

fn line(body: &str) -> Vec<u8> {
    format!("${body}*{:02X}\r\n", checksum(body.as_bytes())).into_bytes()
}

fn ack(body: &str) -> Sentence {
    parse(&line(body)).unwrap()
}

/// The commands `startup` sends at `now_ms`, and whether it then says the setup is done.
fn drain(startup: &mut Startup, now_ms: u64) -> (Vec<String>, bool) {
    let mut sent = Vec::new();
    let mut done = false;
    while let Some(next) = startup.next(now_ms) {
        match next {
            Next::Send(c) => sent.push(String::from_utf8(c.bytes().to_vec()).unwrap()),
            Next::SetupDone => done = true,
            Next::GaveUp { .. } | Next::Due(_) | Next::Tune => {}
        }
    }
    (sent, done)
}

fn sent(bodies: &[&str]) -> Vec<String> {
    bodies.iter().map(|b| String::from_utf8(line(b)).unwrap()).collect()
}

/// Answers each command as it is sent, `band_result` for the band command, until nothing more is sent.
fn answer_all(startup: &mut Startup, band_result: u8) -> Vec<String> {
    answer_all_tuned(startup, band_result).0
}

/// [`answer_all`], and whether the settings came due at its end.
fn answer_all_tuned(startup: &mut Startup, band_result: u8) -> (Vec<String>, bool) {
    let mut all = Vec::new();
    loop {
        let mut tuned = false;
        let mut now = Vec::new();
        while let Some(next) = startup.next(0) {
            match next {
                Next::Send(c) => now.push(String::from_utf8(c.bytes().to_vec()).unwrap()),
                Next::Tune => tuned = true,
                _ => {}
            }
        }
        let Some(last) = now.last() else { return (all, tuned) };
        let id = &last[5..8];
        let result = if id == "104" { band_result } else { 0 };
        startup.note(&ack(&format!("PAIR001,{id},{result}")));
        all.extend(now);
    }
}

/// Whether `startup` has the settings due at `now_ms`, everything else due taken too.
fn tunes(startup: &mut Startup, now_ms: u64) -> bool {
    (0..16).map_while(|_| startup.next(now_ms)).any(|n| matches!(n, Next::Tune))
}

/// A receiver on L1 and L5 that has said it is on, its trim and settings sent.
fn running_dual() -> Startup {
    let mut startup = Startup::new(true, 0);
    startup.note(&ack("PAIR001,002,0"));
    assert!(tunes(&mut startup, 0));
    startup
}

const TO_L1: [&str; 4] = ["PAIR382,1", "PAIR003", "PAIR104,0", "PAIR002"];
const TO_DUAL: [&str; 4] = ["PAIR382,1", "PAIR003", "PAIR104,1", "PAIR002"];

#[test]
fn a_running_receiver_switches_band_by_commands_alone() {
    let mut startup = running_dual();
    startup.want(false);
    assert_eq!(answer_all(&mut startup, 0), sent(&TO_L1));
    assert!(!startup.dual_band());
    startup.want(true);
    assert_eq!(answer_all(&mut startup, 0), sent(&TO_DUAL));
    assert!(startup.dual_band());
}

#[test]
fn a_switch_is_sent_one_command_at_a_time_and_says_when_it_is_done() {
    let mut startup = running_dual();
    startup.want(false);
    for (body, answer) in TO_L1.iter().zip(["PAIR001,382,0", "PAIR001,003,0", "PAIR001,104,0", "PAIR001,002,0"]) {
        assert_eq!(drain(&mut startup, 0), (sent(&[body]), false));
        assert_eq!(drain(&mut startup, 0), (vec![], false), "waits for {body}'s answer");
        assert!(matches!(startup.note(&ack(answer)), Some(Note::Answered { sent: true, result: 0, .. })));
    }
    assert_eq!(drain(&mut startup, 0), (vec![], true));
}

#[test]
fn the_power_on_of_a_switch_waits_out_a_busy_answer() {
    let mut startup = running_dual();
    startup.want(false);
    for answer in ["PAIR001,382,0", "PAIR001,003,0", "PAIR001,104,0"] {
        drain(&mut startup, 0);
        startup.note(&ack(answer));
    }
    assert_eq!(drain(&mut startup, 0).0, sent(&["PAIR002"]));
    assert_eq!(startup.note(&ack("PAIR001,002,1")), None, "busy");
    assert_eq!(drain(&mut startup, 2_999), (vec![], false), "busy, then done over two seconds later");
    assert_eq!(
        startup.note(&ack("PAIR001,002,0")),
        Some(Note::Answered { command: pair::POWER_ON, result: 0, sent: true })
    );
    assert_eq!(drain(&mut startup, 2_999), (vec![], true));
}

#[test]
fn a_band_asked_for_during_the_setup_is_set_once_the_setup_is_done() {
    let mut startup = Startup::new(false, 0);
    startup.note(&ack("PAIR001,002,0"));
    let (first, _) = drain(&mut startup, 0);
    startup.want(true);
    startup.note(&ack("PAIR001,382,0"));
    let mut all = first;
    all.extend(answer_all(&mut startup, 0));
    let l1: Vec<&str> = ["PAIR382,1", "PAIR003", "PAIR104,0", "PAIR002", "PAIR004"].into();
    assert_eq!(all, sent(&[l1, TO_DUAL.into()].concat()));
    assert!(startup.dual_band());
}

#[test]
fn a_band_asked_for_during_a_switch_follows_it() {
    let mut startup = running_dual();
    startup.want(false);
    let (first, _) = drain(&mut startup, 0);
    startup.want(true);
    startup.note(&ack("PAIR001,382,0"));
    let mut all = first;
    all.extend(answer_all(&mut startup, 0));
    assert_eq!(all, sent(&[TO_L1, TO_DUAL].concat()), "the switch under way is finished, then undone");
    assert!(startup.dual_band());
}

#[test]
fn a_band_asked_for_and_back_before_it_is_sent_sends_nothing() {
    let mut startup = running_dual();
    startup.want(false);
    startup.want(true);
    assert_eq!(drain(&mut startup, 0), (vec![], false));
}

#[test]
fn a_switch_refused_is_not_tried_again_until_another_band_is_asked_for() {
    let mut startup = running_dual();
    startup.want(false);
    assert_eq!(answer_all(&mut startup, 2), sent(&TO_L1), "powered on again, whatever the band's answer");
    assert!(startup.dual_band());
    assert_eq!(drain(&mut startup, 10_000), (vec![], false));
    startup.want(false);
    assert_eq!(drain(&mut startup, 10_000), (vec![], false), "the same band again");
    startup.want(true);
    startup.want(false);
    assert_eq!(answer_all(&mut startup, 0), sent(&TO_L1));
    assert!(!startup.dual_band());
}

#[test]
fn a_switch_waits_for_the_receiver_to_say_it_is_on() {
    let mut startup = Startup::new(true, 0);
    startup.want(false);
    assert_eq!(drain(&mut startup, 10_000), (vec![], false), "nothing heard from it yet");
    startup.note(&ack("PAIR001,002,0"));
    assert_eq!(answer_all(&mut startup, 0), sent(&TO_L1));
    assert!(!startup.dual_band());
}

#[test]
fn settings_asked_for_during_a_switch_are_sent_once_it_is_done() {
    let mut startup = running_dual();
    startup.want(false);
    let (first, _) = drain(&mut startup, 0);
    assert_eq!(first, sent(&["PAIR382,1"]));
    startup.retune();
    assert!(!tunes(&mut startup, 0), "not while the switch waits");
    startup.note(&ack("PAIR001,382,0"));
    assert!(answer_all_tuned(&mut startup, 0).1);
    assert!(!tunes(&mut startup, 0), "once");
}

#[test]
fn settings_are_sent_again_after_every_switch() {
    let mut startup = running_dual();
    startup.want(false);
    assert!(answer_all_tuned(&mut startup, 0).1);
}

#[test]
fn settings_follow_the_trim_and_any_ask_for_them_again() {
    let mut startup = Startup::new(true, 0);
    startup.retune();
    assert!(!tunes(&mut startup, 0), "not before the receiver is on");
    assert!(running_dual().next(0).is_none());
    let mut running = running_dual();
    running.retune();
    assert!(tunes(&mut running, 0));
}

#[test]
fn the_band_logged_is_that_of_the_steps_under_way() {
    let mut startup = running_dual();
    assert!(startup.steps_dual_band());
    startup.want(false);
    drain(&mut startup, 0);
    startup.want(true);
    assert!(!startup.steps_dual_band(), "the switch to L1 is still going out");
    assert!(!Startup::new(false, 0).steps_dual_band());
}

#[test]
fn the_trim_and_settings_are_sent_again_after_every_switch() {
    let mut startup = running_dual();
    startup.want(false);
    for answer in ["PAIR001,382,0", "PAIR001,003,0", "PAIR001,104,0", "PAIR001,002,0"] {
        drain(&mut startup, 0);
        startup.note(&ack(answer));
    }
    let after: Vec<String> = (0..16).map_while(|_| startup.next(0)).map(|n| format!("{n:?}")).collect();
    assert_eq!(after, ["SetupDone", "Due(Trim)", "Tune"]);
}

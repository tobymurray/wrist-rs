use core::num::NonZeroU8;

use wrist_logic::gnss::{Band, Gps, Heard, State, FIX_HOLDS_MS, SILENT_MS};
use wrist_nmea::{checksum, parse, Fix, Sentence, Startup, FIX_MAX_AGE_MS, L1_ONLY};

const ON_AT: u64 = 10_000;
const EIGHT: State = State::Fixed { sats: NonZeroU8::new(8) };

fn sentence(body: &str) -> Sentence {
    parse(format!("${body}*{:02X}", checksum(body.as_bytes())).as_bytes()).unwrap()
}

fn fixed() -> Sentence {
    sentence("GNGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,")
}

fn no_fix() -> Sentence {
    sentence("GNGGA,123519,,,,,0,00,,,M,,M,,")
}

fn heard(sentences: &[(Sentence, u64)]) -> Heard {
    let mut fix = Fix::NONE;
    for (s, at) in sentences {
        fix.note(s, *at);
    }
    Heard { on_since_ms: ON_AT, last_heard_ms: sentences.last().map(|&(_, at)| at), fix }
}

#[test]
fn nothing_heard_is_starting_until_the_receiver_has_had_its_time() {
    let quiet = heard(&[]);
    assert_eq!(quiet.state(ON_AT), State::Starting);
    assert_eq!(quiet.state(ON_AT + SILENT_MS - 1), State::Starting);
    assert_eq!(quiet.state(ON_AT + SILENT_MS), State::Silent);
    assert_eq!(quiet.state(ON_AT + 3_600_000), State::Silent);
    assert_eq!(quiet.next_change(ON_AT), Some(ON_AT + SILENT_MS));
    assert_eq!(quiet.next_change(ON_AT + SILENT_MS - 1), Some(ON_AT + SILENT_MS));
    assert_eq!(quiet.next_change(ON_AT + SILENT_MS), None, "silent already");
}

#[test]
fn the_first_sentence_starts_the_search_counted_from_power_on() {
    let talking = heard(&[(no_fix(), ON_AT + 900)]);
    assert_eq!(talking.state(ON_AT + 900), State::Searching { s: 0 });
    assert_eq!(talking.state(ON_AT + 3_999), State::Searching { s: 3 });
    assert_eq!(talking.state(ON_AT + 4_000), State::Searching { s: 4 });
    let bad = Heard { last_heard_ms: Some(ON_AT + 900), ..heard(&[]) };
    assert_eq!(bad.state(ON_AT + SILENT_MS), State::Searching { s: 5 }, "a bad sentence is still an answer");
}

#[test]
fn a_receiver_quiet_since_its_last_sentence_is_silent() {
    let quiet = ON_AT + 83_000;
    let searching = heard(&[(no_fix(), ON_AT + 900), (no_fix(), quiet)]);
    assert_eq!(searching.state(quiet + SILENT_MS - 1), State::Searching { s: 87 });
    assert_eq!(searching.next_change(quiet), Some(quiet + SILENT_MS));
    assert_eq!(searching.state(quiet + SILENT_MS), State::Silent);
    assert_eq!(searching.next_change(quiet + SILENT_MS), None);
    let lost = heard(&[(fixed(), ON_AT + 900), (no_fix(), quiet)]);
    assert_eq!(lost.state(quiet + SILENT_MS - 1), State::Lost { s: 87 });
    assert_eq!(lost.next_change(quiet + SILENT_MS - 1), Some(quiet + SILENT_MS));
    assert_eq!(lost.state(quiet + SILENT_MS), State::Silent);
    let fixed_then_quiet = heard(&[(fixed(), quiet)]);
    assert_eq!(fixed_then_quiet.state(quiet + SILENT_MS), State::Silent, "not answering, whatever it last said");
}

#[test]
fn a_fix_holds_through_a_missed_sentence() {
    let at = ON_AT + 124_000;
    let first = heard(&[(no_fix(), ON_AT + 900), (fixed(), at)]);
    assert_eq!(first.state(at), EIGHT);
    assert_eq!(first.state(at + FIX_MAX_AGE_MS + 1), EIGHT, "past the log's position");
    assert_eq!(first.state(at + 2_000), EIGHT, "the next sentence at one a second was missed");
    assert_eq!(first.state(at + FIX_HOLDS_MS - 1), EIGHT);
    assert_eq!(first.next_change(at), Some(at + FIX_HOLDS_MS));
    assert_eq!(first.state(at + FIX_HOLDS_MS), State::Lost { s: 3 });
    assert_eq!(first.next_change(at + FIX_HOLDS_MS), Some(at + SILENT_MS));
}

#[test]
fn a_lost_fix_counts_from_its_last_position_and_a_new_one_ends_it() {
    let at = ON_AT + 124_000;
    let lost = heard(&[(fixed(), at), (no_fix(), at + 1_000)]);
    assert_eq!(lost.state(at + 1_000), State::Lost { s: 1 });
    assert_eq!(lost.state(at + 5_999), State::Lost { s: 5 });
    let back = heard(&[(fixed(), at), (no_fix(), at + 1_000), (fixed(), at + 30_000)]);
    assert_eq!(back.state(at + 30_000), EIGHT);
}

#[test]
fn a_fix_with_no_satellites_said_has_no_count() {
    let at = ON_AT + 1_000;
    let uncounted = heard(&[(sentence("GNGGA,123519,4807.038,N,01131.000,E,6,,,,M,,M,,"), at)]);
    assert_eq!(uncounted.state(at), State::Fixed { sats: None });
}

#[test]
fn a_clock_behind_power_on_reads_as_nothing_elapsed() {
    let early = heard(&[(no_fix(), ON_AT)]);
    assert_eq!(early.state(ON_AT - 1), State::Searching { s: 0 });
    assert_eq!(heard(&[]).state(ON_AT - 1), State::Starting);
}

#[test]
fn the_default_band_sends_nothing_at_power_on_and_l1_sends_the_single_band_setup() {
    assert_eq!(Band::default(), Band::Dual);
    let mut dual = Startup::new(Band::Dual.setup(), 0);
    assert_eq!(dual.until_ms(), None);
    assert!(dual.next(u64::MAX).is_none());
    assert_eq!(Band::L1.setup(), &L1_ONLY);
    assert_eq!(Startup::new(Band::L1.setup(), 0).until_ms(), Some(wrist_nmea::POWER_ON_WAIT_MS));
}

/// The receiver acknowledging `answers` in turn, each a command sent or the one before given up.
fn started(band: Band, answers: &[Option<&str>]) -> Startup {
    let mut startup = Startup::new(band.setup(), 0);
    let mut at = 0;
    for answer in answers {
        match answer {
            Some(body) => {
                startup.note(&sentence(body));
            }
            None => at = startup.until_ms().unwrap(),
        }
        let _ = (0..8).map_while(|_| startup.next(at)).count();
    }
    startup
}

#[test]
fn l1_is_tracked_only_once_the_receiver_takes_it() {
    let before = ["PAIR001,002,0", "PAIR001,382,0", "PAIR001,003,0"].map(Some);
    assert_eq!(Band::tracked(&started(Band::L1, &before)), Band::Dual, "while the setup runs");
    for (answer, tracked) in [(Some("PAIR001,104,0"), Band::L1), (Some("PAIR001,104,3"), Band::Dual), (None, Band::Dual)] {
        let answers: Vec<_> = before.into_iter().chain([answer]).collect();
        assert_eq!(Band::tracked(&started(Band::L1, &answers)), tracked, "{answer:?}");
    }
    assert_eq!(Band::tracked(&started(Band::Dual, &[Some("PAIR001,104,0")])), Band::Dual);
}

#[test]
fn the_band_chosen_is_taken_later_only_while_the_receiver_tracks_another() {
    for chosen in Band::ALL {
        assert!(!Gps { chosen, tracking: None }.later());
        assert!(!Gps { chosen, tracking: Some(chosen) }.later());
        assert!(Gps { chosen, tracking: Some(chosen.other()) }.later());
    }
}

#[test]
fn a_band_reads_back_as_written_and_by_name() {
    for band in Band::ALL {
        assert_eq!(Band::from_u8(band.to_u8()), band);
        assert_eq!(Band::parse(band.name()), Some(band));
        assert_eq!(Band::parse(&band.name().to_lowercase()), Some(band));
        assert_ne!(band.other(), band);
        assert_eq!(band.other().other(), band);
    }
    assert_eq!(Band::L1.to_u8(), 1);
    assert_eq!(Band::from_u8(2), Band::Dual);
    assert_eq!(Band::parse("L5"), None);
    assert_eq!(Band::parse(""), None);
}

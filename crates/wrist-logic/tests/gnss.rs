use core::num::NonZeroU8;

use wrist_logic::gnss::{Heard, State, FIX_HOLDS_MS, SILENT_MS};
use wrist_nmea::{checksum, parse, Fix, Sentence, FIX_MAX_AGE_MS};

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

//! A log dumped as the watch's `workout dump` prints it renders as the watch's own `write_fit`.

use fit_encoder::VecSink;
use wrist_workout::dump::Tally;
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::{QUAD, QUADS_PER_PAGE};
use wrist_workout::record::{Kind, LapBy, Plan};
use wrist_workout::{Flash, Log, Nonce, Prefix, Start, WorkoutId, MAX_PAGES};

const START_UTC: u32 = 1_765_405_223;

fn nonce(n: u32) -> Nonce {
    Nonce::new(n).unwrap()
}

/// Nonce `n` typed whole.
fn named(n: u32) -> Prefix {
    nonce(n).to_string().parse().unwrap()
}

/// `f`'s pages as the watch prints them while recording `recording`.
fn dump(f: &mut FakeFlash, recording: Option<Nonce>) -> String {
    let mut out = String::from("[workout] noise before the dump\n");
    let mut tally = Tally::new(f.pages());
    for page in 0..f.pages() {
        for quad in 0..QUADS_PER_PAGE {
            if let Some(line) = tally.quad(page, quad, f.read(page, quad)) {
                out += line.as_str();
                out += "\n";
            }
        }
    }
    out + "[hb] 7  uptime 9 s\n" + tally.end(recording).as_str() + "\n"
}

/// Two activities, the first stopped with a lap and the second still recording.
fn log() -> Log<FakeFlash> {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 7)).unwrap();
    let start = Plan::from(Kind::Cardio).start(START_UTC, Some(-20));
    log.begin(start).unwrap();
    for s in 0..100 {
        log.heart_rate(s, (s % 7 != 3).then_some(120 + (s % 40) as u8)).unwrap();
        if s == 50 {
            log.lap(s + 1, LapBy::Wearer).unwrap();
        }
    }
    log.stop(100).unwrap();
    log.begin(Start { utc: START_UTC + 3600, ..start }).unwrap();
    log.heart_rate(0, Some(90)).unwrap();
    log
}

#[test]
fn a_dump_renders_byte_for_byte_as_the_watch_would() {
    let mut log = log();
    let text = dump(log.flash(), Nonce::new(2));
    let o = FitOptions::new(Creator::una_watch(Some(60)));
    let VecSink(want) = write_fit(log.flash(), WorkoutId { start_utc: START_UTC, nonce: nonce(1) }, &o, VecSink::default()).unwrap();
    let mut parsed = wrist_fit::parse(&text).unwrap();
    let (got, summary) = wrist_fit::render(&mut parsed, named(1), 60).unwrap();
    assert_eq!(got, want);
    assert_eq!(wrist_fit::file_name(&summary), "2025-12-10-1720-cardio-00000001.fit");
}

#[test]
fn a_volleyball_dump_exports_with_the_sport_in_its_name() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 7)).unwrap();
    let id = log.begin(Plan::from(Kind::Volleyball).start(START_UTC, Some(-20))).unwrap();
    log.heart_rate(0, Some(125)).unwrap();
    log.stop(1).unwrap();

    let mut parsed = wrist_fit::parse(&dump(log.flash(), None)).unwrap();
    let (_, summary) = wrist_fit::render(&mut parsed, id.nonce.to_string().parse().unwrap(), 60).unwrap();
    assert_eq!((summary.header.sport, summary.header.sub_sport), (75, 0));
    assert_eq!(wrist_fit::file_name(&summary), "2025-12-10-1720-volleyball-00000001.fit");
}

/// The drive goes by the sport too, so one workout has one name whatever it recorded.
#[test]
fn a_file_is_named_by_its_sport_whatever_channels_it_has() {
    for (sport, sub_sport, file) in [
        (15, 14, "2025-12-10-1720-rowing-00000001.fit"),
        (2, 0, "2025-12-10-1720-workout-00000001.fit"),
    ] {
        let (mut log, _) = Log::mount(FakeFlash::new(4, 7)).unwrap();
        let start = Plan::from(Kind::Cardio).start(START_UTC, Some(-20));
        log.begin(Start { sport, sub_sport, ..start }).unwrap();
        log.stop(1).unwrap();
        let mut parsed = wrist_fit::parse(&dump(log.flash(), None)).unwrap();
        let (_, summary) = wrist_fit::render(&mut parsed, named(1), 60).unwrap();
        assert_eq!(wrist_fit::file_name(&summary), file);
    }
}

#[test]
fn activities_started_in_one_minute_have_a_file_each() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 7)).unwrap();
    let start = Plan::from(Kind::Cardio).start(START_UTC, Some(-20));
    log.begin(start).unwrap();
    log.stop(5).unwrap();
    log.begin(Start { utc: START_UTC + 9, ..start }).unwrap();
    log.stop(5).unwrap();
    let mut parsed = wrist_fit::parse(&dump(log.flash(), None)).unwrap();
    let (_, first) = wrist_fit::render(&mut parsed, named(1), 60).unwrap();
    let (_, second) = wrist_fit::render(&mut parsed, named(2), 60).unwrap();
    assert_ne!(wrist_fit::file_name(&first), wrist_fit::file_name(&second));
}

#[test]
fn the_activity_being_recorded_or_one_missing_is_refused() {
    let mut log = log();
    let mut parsed = wrist_fit::parse(&dump(log.flash(), Nonce::new(2))).unwrap();
    assert!(wrist_fit::render(&mut parsed, named(2), 60).unwrap_err().contains("being recorded"));
    assert!(wrist_fit::render(&mut parsed, named(1), 60).is_ok());
    assert!(wrist_fit::render(&mut parsed, named(3), 60).unwrap_err().contains("no activity 00000003"));
}

#[test]
fn digits_that_start_two_activities_pick_neither() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 7)).unwrap();
    let start = Plan::from(Kind::Cardio).start(START_UTC, None);
    for (n, after) in [(0x1234_5678, 0), (0x1234_9ABC, 60), (0x0000_1234, 120)] {
        log.start(nonce(n), Start { utc: START_UTC + after, ..start }).unwrap();
        log.stop(5).unwrap();
    }
    let mut parsed = wrist_fit::parse(&dump(log.flash(), None)).unwrap();
    let mut render = |digits: &str| wrist_fit::render(&mut parsed, digits.parse().unwrap(), 60);
    assert!(render("1234").unwrap_err().contains("several activities start with 1234"));
    for (digits, n) in [("12345", 0x1234_5678), ("12349abc", 0x1234_9ABC), ("0000", 0x0000_1234)] {
        assert_eq!(render(digits).unwrap().1.header.nonce, nonce(n));
    }
}

/// One a reset left open whose close was never programmed is not being recorded: it renders.
#[test]
fn an_activity_left_open_with_nothing_recording_renders() {
    let mut log = log();
    let mut parsed = wrist_fit::parse(&dump(log.flash(), None)).unwrap();
    let (_, summary) = wrist_fit::render(&mut parsed, named(2), 60).unwrap();
    assert_eq!(summary.ending, wrist_workout::Ending::Open);
}

/// A line lost, changed, doubled or cut short, or no end line, and nothing is rendered.
#[test]
fn a_dump_that_did_not_arrive_whole_is_refused() {
    let mut log = log();
    let text = dump(log.flash(), Nonce::new(2));
    let lines: Vec<&str> = text.lines().collect();
    let joined = |l: Vec<&str>| l.join("\n");
    let dropped = joined(lines.iter().copied().enumerate().filter(|&(i, _)| i != 3).map(|(_, l)| l).collect());
    assert!(wrist_fit::parse(&dropped).err().unwrap().contains("arrived of"));
    let changed = text.replacen("[dump] 0 1 ", "[dump] 0 2 ", 1);
    assert!(wrist_fit::parse(&changed).is_err());
    let flipped = {
        let l = lines[2];
        let last = if l.ends_with('0') { '1' } else { '0' };
        text.replacen(l, &format!("{}{last}", &l[..l.len() - 1]), 1)
    };
    assert!(wrist_fit::parse(&flipped).err().unwrap().contains("CRC"));
    let doubled = joined([&lines[..3], &lines[2..]].concat());
    assert!(wrist_fit::parse(&doubled).err().unwrap().contains("twice"));
    let cut = text.replacen(&lines[2][lines[2].len() - 2..], "", 1);
    assert!(wrist_fit::parse(&cut).is_err());
    assert!(wrist_fit::parse(&joined(lines[..lines.len() - 1].to_vec())).err().unwrap().contains("did not end"));
    let other = text.replacen("recording 00000002", "recording none", 1);
    assert!(wrist_fit::parse(&other).err().unwrap().contains("CRC"), "what is recorded is under the CRC");
    let unrecorded = text.replacen(" recording 00000002", "", 1);
    assert!(wrist_fit::parse(&unrecorded).err().unwrap().contains("a bad line"), "an end line of before");
    let no_size = text.replacen(" pages 4", "", 1);
    assert!(wrist_fit::parse(&no_size).err().unwrap().contains("a bad line"), "an end line without the log's size");
    let resized = text.replacen(" pages 4", " pages 5", 1);
    assert!(wrist_fit::parse(&resized).err().unwrap().contains("CRC"), "the log's size is under the CRC");
    for pages in [0, 1, MAX_PAGES + 1, u16::MAX] {
        let tally = Tally::new(pages);
        let empty = format!("{}\n", tally.end(None).as_str());
        assert_eq!(wrist_fit::parse(&empty).err().unwrap(), format!("a log of {pages} pages"));
    }
}

#[test]
fn a_version_is_in_hundredths_unless_they_cannot_hold_it() {
    assert_eq!(wrist_fit::software_version("[usb] standalone-boot 0.6.0+local build b2bb899c80a9 crc B0071C5C"), Some(60));
    assert_eq!(wrist_fit::software_version("standalone-boot 1.2.3"), Some(123));
    assert_eq!(wrist_fit::software_version("standalone-boot 9.9.9-rc1"), Some(999));
    for refused in ["standalone-boot 0.10.0", "standalone-boot 0.6.10", "standalone-boot 1.0", "standalone-boot 1.0.0.1", "standalone-boot 656.0.0", "standalone-boot x", "boot 0.6.0"] {
        assert_eq!(wrist_fit::software_version(refused), None, "{refused}");
    }
    assert_eq!(wrist_fit::software_version("standalone-boot 655.3.5"), Some(65_535));
}

/// A quad-word the watch could not read is unreadable here too, and the CRC still holds.
#[test]
fn an_unreadable_quad_word_stays_unreadable() {
    let mut log = log();
    log.flash().make_unreadable(0, 5);
    let mut parsed = wrist_fit::parse(&dump(log.flash(), Nonce::new(2))).unwrap();
    assert!(parsed.read(0, 5).is_err());
    assert_eq!(parsed.read(3, QUADS_PER_PAGE - 1), Ok([0xFF; QUAD]));
}

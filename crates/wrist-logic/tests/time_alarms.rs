use wrist_logic::pages::{LogicalButton, Press};
use wrist_logic::time::alarms::{parse_hhmm, Alarm, Alarms, Checked, Days, Found, Minute, DAY, GRACE, LATE, REPEAT, Summary};
use wrist_logic::time::zone::Zone;
use wrist_logic::time::{civil_of_seconds, parse_civil, seconds_of, Civil};

fn at(text: &str) -> i64 {
    seconds_of(parse_civil(text).unwrap())
}

fn civil(text: &str) -> Civil {
    parse_civil(text).unwrap()
}

fn minute(clock: i64) -> Minute {
    Minute::of(civil_of_seconds(clock)).unwrap()
}

fn daily(h: u8, m: u8) -> Alarm {
    Alarm::new(h, m, Days::EVERY_DAY).unwrap()
}

/// Minutes across the day, never the same past the hour twice running, and the edges
/// of the day and of London's changes.
fn minutes() -> impl Iterator<Item = u16> {
    (0..DAY).step_by(37).chain([1, 59, 60, 61, 119, 120, 121, 420, 1439])
}

fn once(h: u8, m: u8) -> Alarm {
    Alarm::new(h, m, Days::ONCE).unwrap()
}

/// The UK from summer 2026: back to GMT on 25 October, forward on 28 March.
fn london() -> Zone {
    Zone::parse(&format!("60 {} 0 {} 60", at("2026-10-25 01:00:00"), at("2027-03-28 01:00:00"))).unwrap()
}

/// The watch: its alarms, the register kept across every check as its word, and the calendar.
struct Watch {
    alarms: Alarms,
    word: u32,
    zone: Option<Zone>,
    clock: i64,
    /// The local time and the offset in force at each ring.
    rang: Vec<(Civil, i32)>,
    wakes: u32,
}

impl Watch {
    /// With `alarms` set at `from`.
    fn set(alarms: &[Alarm], zone: Option<Zone>, from: &str) -> Self {
        let clock = at(from);
        let mut set = Alarms::new();
        for &a in alarms {
            assert!(set.set(a));
        }
        Self { alarms: set, word: Checked::settled(None, minute(clock)).encode(), zone, clock, rang: Vec::new(), wakes: 0 }
    }

    fn kept(&self) -> Checked {
        Checked::decode(self.word).unwrap()
    }

    fn check(&mut self, jumped: i32) -> Found {
        let (found, after) = self.alarms.check(Checked::decode(self.word), minute(self.clock), u16::try_from(jumped.max(0)).unwrap());
        self.word = after.encode();
        if found == Found::Ring {
            self.rang.push((civil_of_seconds(self.clock), self.zone.map_or(0, |z| z.offset)));
        }
        found
    }

    fn change(&mut self, f: impl FnOnce(&mut Alarms)) -> Found {
        let (found, after) = self.alarms.change(Checked::decode(self.word), minute(self.clock), 0, f);
        self.word = after.encode();
        found
    }

    /// `time set`.
    fn set_clock(&mut self, to: &str) {
        let before = minute(self.clock);
        self.clock = at(to);
        self.word = self.alarms.calendar_set(Checked::decode(self.word), Some(before), minute(self.clock)).encode();
    }

    /// The zone's change, if due: the minutes it moved the calendar.
    fn change_zone(&mut self) -> i32 {
        let Some((shift, after)) = self.zone.and_then(|z| z.due(self.clock)) else { return 0 };
        self.clock += i64::from(shift) * 60;
        self.zone = Some(after);
        shift
    }

    /// A check every `step` seconds for `seconds`.
    fn run(mut self, seconds: i64, step: i64) -> Self {
        let end = self.clock + seconds;
        while self.clock < end {
            let shift = self.change_zone();
            self.check(shift);
            self.clock += step;
        }
        self
    }

    /// The image's own checks only, for `seconds`: one now, one when RTC alarm A matches the time
    /// of day of the minute [`Alarms::next_check`] named, and one after each change of zone. Each
    /// applies a change that is due, and the display does `lag` seconds after its instant.
    fn run_woken(mut self, seconds: i64, lag: i64) -> Self {
        let end = self.clock + seconds;
        loop {
            let shift = self.change_zone();
            self.check(shift);
            let now = minute(self.clock);
            let wake = self.alarms.next_check(self.kept(), now).map(|m| {
                assert!(m > 0, "a check named its own minute");
                // Alarm A has no date: it matches the first such time of day.
                let m = (m - 1) % u32::from(DAY) + 1;
                self.clock.div_euclid(60) * 60 + i64::from(m) * 60
            });
            let change = self.zone.and_then(|z| z.next[0].map(|c| i64::from(c.at) + i64::from(z.offset) * 60 + lag));
            match (wake, change) {
                (_, Some(t)) if wake.is_none_or(|w| t <= w) => {
                    self.clock = t.max(self.clock);
                }
                (Some(w), _) => {
                    self.clock = w;
                    self.wakes += 1;
                }
                (None, _) => break,
            }
            if self.clock >= end {
                break;
            }
        }
        self
    }

    fn times(&self) -> Vec<String> {
        self.rang.iter().map(|(c, _)| format!("{:02} {:02}:{:02}", c.day, c.hour, c.minute)).collect()
    }
}

#[test]
fn the_register_round_trips_and_reads_as_documented() {
    let checked = Checked { to: minute(at("2026-12-22 07:00:00")), missed: false };
    assert_eq!(checked.encode(), 0xA8D8_7B24);
    assert_eq!(Checked { missed: true, ..checked }.encode(), 0xACD8_7B24);
    for text in ["2000-01-01 00:00:00", "2026-12-22 07:00:00", "2099-12-31 23:59:00"] {
        for missed in [false, true] {
            let c = Checked { to: minute(at(text)), missed };
            assert_eq!(Checked::decode(c.encode()), Some(c));
        }
    }
    // Nothing, all ones, and the single alarm's record this register held before.
    for w in [0, 0xFFFF_FFFF, 0x414C_09A4] {
        assert_eq!(Checked::decode(w), None, "{w:#010x}");
    }
    assert_eq!(Minute::of(civil("1999-12-31 23:59:59")), None);
    assert_eq!(minute(at("2026-12-22 07:05:59")).of_day(), 425);
    assert_eq!(minute(at("2026-12-22 07:05:59")).civil(), civil("2026-12-22 07:05:00"));
}

#[test]
fn a_missed_alarm_is_seen_by_a_press_on_the_face_but_the_rest_of_a_held_back() {
    let to = minute(at("2026-12-22 07:00:00"));
    for (button, long, missed) in LogicalButton::ALL.into_iter().flat_map(|b| [(b, false, false), (b, false, true), (b, true, false), (b, true, true)]) {
        let press = Press { button, long };
        assert_eq!(Checked { to, missed }.pressed(press, false), Checked { to, missed });
        let kept = missed && press == Press { button: LogicalButton::Back, long: true };
        assert_eq!(Checked { to, missed }.pressed(press, true), Checked { to, missed: kept }, "{press:?}");
    }
}

#[test]
fn times_parse_exactly() {
    assert_eq!(parse_hhmm("07:00"), Some((7, 0)));
    assert_eq!(parse_hhmm(" 23:59\r\n"), Some((23, 59)));
    assert_eq!(parse_hhmm("0:00"), Some((0, 0)));
    for text in ["", "24:00", "7:60", "0700", "7:0", "07:000", "07:00:00", "+7:00", "7:+0", "a7:00", "07 00", "007:00"] {
        assert_eq!(parse_hhmm(text), None, "{text:?}");
    }
    let a = daily(13, 47);
    assert_eq!((a.at, a.hour(), a.minute()), (827, 13, 47));
}

#[test]
fn any_number_of_alarms_stay_in_the_order_of_the_day() {
    let mut alarms = Alarms::new();
    assert!(alarms.is_empty());
    // 7 and 1440 share no factor: every minute, out of order.
    for i in 0..DAY {
        assert!(alarms.set(Alarm { at: i * 7 % DAY, on: true, days: Days::ONCE }));
    }
    assert_eq!(alarms.len(), usize::from(DAY));
    assert!(alarms.iter().map(|a| a.at).eq(0..DAY));
    assert!(!alarms.set(Alarm { at: DAY, on: true, days: Days::ONCE }));

    let again = Alarm { at: 420, on: false, days: Days::WEEKENDS };
    alarms.set(again);
    assert_eq!((alarms.len(), alarms.get(420)), (usize::from(DAY), Some(again)), "a minute has one alarm");
    assert!(alarms.remove(420) && !alarms.remove(420) && !alarms.remove(DAY));
    assert_eq!(alarms.get(420), None);

    let mut copy = Alarms::new();
    copy.copy_from(&alarms);
    assert_eq!(copy, alarms);
    assert!(!copy.is_empty());
    copy.clear();
    assert_eq!(copy.len(), 0);
}

#[test]
fn the_alarms_are_those_at_each_minute_in_turn() {
    let mut seed = 0x2545_F491_u32;
    let mut random = move |below: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % below
    };
    let now = minute(at("2026-10-25 01:10:00"));
    for count in (0..200).map(|i| [0, 1, 2, 3, 30, 1440, 4000][i % 7]) {
        let mut alarms = Alarms::new();
        // Checked to the end of an hour now repeated, so that the alarms set in it are marked.
        let kept = Some(Checked { to: minute(at("2026-10-25 01:59:00")), missed: false });
        let _ = alarms.change(kept, now, 0, |alarms| {
            for _ in 0..count {
                let at = u16::try_from(random(u32::from(DAY))).unwrap();
                let days = Days::from_bits(u8::try_from(random(128)).unwrap()).unwrap();
                if random(5) == 0 { alarms.remove(at); } else { alarms.set(Alarm { at, on: random(2) == 0, days }); }
            }
        });
        let plain: Vec<Alarm> = (0..DAY).filter_map(|at| alarms.get(at)).collect();
        assert!(alarms.iter().eq(plain.iter().copied()), "{plain:?}");
        assert_eq!((alarms.len(), alarms.is_empty()), (plain.len(), plain.is_empty()));
    }
    let mut ends = Alarms::new();
    ends.set(once(0, 0));
    ends.set(once(23, 59));
    assert!(ends.iter().map(|a| a.at).eq([0, DAY - 1]));
}

#[test]
fn a_daily_alarm_rings_once_in_its_minute_however_often_it_is_checked() {
    let w = Watch::set(&[daily(7, 0)], None, "2026-11-02 06:58:00").run(600, 1).run(2 * 86_400, 20);
    assert_eq!(w.times(), ["02 07:00", "03 07:00", "04 07:00"]);
}

#[test]
fn one_that_rings_once_turns_off_and_stays_listed() {
    let w = Watch::set(&[once(7, 0)], None, "2026-11-02 08:00:00").run(3 * 86_400, 60);
    assert_eq!(w.times(), ["03 07:00"]);
    assert_eq!(w.alarms.get(420), Some(Alarm { on: false, ..once(7, 0) }));
    assert_eq!(w.alarms.next_check(w.kept(), minute(w.clock)), None);
}

#[test]
fn repeats_ring_on_their_days_only() {
    // 2026-11-02 is a Monday.
    for (days, rings) in [
        (Days::WEEKDAYS, vec!["02 07:00", "03 07:00", "04 07:00", "05 07:00", "06 07:00", "09 07:00"]),
        (Days::WEEKENDS, vec!["07 07:00", "08 07:00"]),
        (Days::from_bits(1 << 2).unwrap(), vec!["04 07:00"]),
    ] {
        let alarm = Alarm::new(7, 0, days).unwrap();
        let set = || Watch::set(&[alarm], None, "2026-11-02 06:00:00");
        assert_eq!(set().run(7 * 86_400 + 7200, 60).times(), rings);
        assert_eq!(set().run_woken(7 * 86_400 + 7200, 0).times(), rings);
    }
    assert_eq!(Days::from_bits(0x80), None);
    assert_eq!(Days::from_bits(0x55).map(Days::bits), Some(0x55));
    for (days, word) in Days::CHOICES {
        assert_eq!((days.word(), Days::parse(word)), (Some(word), Some(days)));
    }
}

#[test]
fn one_day_a_week_wakes_the_watch_every_week() {
    let wednesdays = Alarm::new(7, 0, Days::from_bits(1 << 2).unwrap()).unwrap();
    let w = Watch::set(&[wednesdays], None, "2026-11-02 06:00:00").run_woken(15 * 86_400, 0);
    assert_eq!(w.times(), ["04 07:00", "11 07:00"]);
}

#[test]
fn a_boot_most_of_a_week_after_a_weekly_alarm_finds_it_missed() {
    let mut w = Watch::set(&[Alarm::new(7, 0, Days::from_bits(1).unwrap()).unwrap()], None, "2026-11-02 06:00:00");
    w.clock = at("2026-11-09 06:30:00");
    assert_eq!(w.check(0), Found::Missed);
}

#[test]
fn several_alarms_each_ring() {
    let alarms = [once(6, 30), daily(6, 31), Alarm::new(9, 0, Days::WEEKENDS).unwrap(), Alarm { on: false, ..daily(6, 45) }];
    let w = Watch::set(&alarms, None, "2026-11-06 06:00:00").run_woken(2 * 86_400, 0);
    assert_eq!(w.times(), ["06 06:30", "06 06:31", "07 06:31", "07 09:00"]);
}

#[test]
fn setting_one_in_its_minute_waits_for_the_next() {
    for alarm in [daily(7, 0), once(7, 0)] {
        let w = Watch::set(&[alarm], None, "2026-11-02 07:00:30");
        assert_eq!(w.alarms.minutes_to_ring(alarm, w.kept(), minute(w.clock)), Some(1440));
        assert_eq!(w.run(86_400, 30).times(), ["03 07:00"]);
    }
}

#[test]
fn a_reset_in_the_minute_it_rang_does_not_ring_it_again() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-11-02 06:59:00").run(61, 60);
    assert_eq!(w.rang.len(), 1);
    w.clock = at("2026-11-02 07:00:40");
    assert_eq!(w.run(3600, 10).rang.len(), 1);
}

#[test]
fn a_boot_after_the_watch_was_down_over_an_alarm() {
    for past in (0..10).chain((10..3 * i64::from(DAY)).step_by(7)) {
        let mut w = Watch::set(&[once(7, 0)], None, "2026-11-02 06:58:00");
        w.clock = at("2026-11-02 07:00:20") + past * 60;
        let expect = if past < i64::from(GRACE) { Found::Ring } else { Found::Missed };
        assert_eq!(w.check(0), expect, "{past}");
        assert_eq!(w.kept().missed, expect == Found::Missed, "{past}");
        assert_eq!(w.alarms.get(420).map(|a| a.on), Some(false), "{past}: found either way");
        assert_eq!(w.check(0), Found::Nothing, "{past}");
    }
}

#[test]
fn a_ring_clears_an_earlier_miss_but_not_one_found_with_it() {
    let mut w = Watch::set(&[daily(7, 0), daily(8, 0)], None, "2026-11-02 06:58:00");
    w.clock = at("2026-11-02 08:01:00");
    assert_eq!((w.check(0), w.kept().missed), (Found::Ring, true));
    w.clock = at("2026-11-03 07:00:00");
    assert_eq!((w.check(0), w.kept().missed), (Found::Ring, false));
}

#[test]
fn a_calendar_set_back_neither_silences_nor_rings_at_once() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-11-02 06:58:00").run(300, 60);
    w.clock = at("2026-11-02 04:00:00");
    assert_eq!(w.alarms.next_check(w.kept(), minute(w.clock)), Some(0));
    assert_eq!(w.alarms.next_ring(w.kept(), minute(w.clock)), Some((daily(7, 0), 180)));
    assert_eq!(w.run(4 * 3600, 60).times(), ["02 07:00", "02 07:00"]);
}

#[test]
fn a_calendar_a_whole_hour_behind_repeats_it() {
    let w = Watch::set(&[daily(8, 0)], None, "2026-11-02 08:00:00");
    assert_eq!(w.alarms.next_check(w.kept(), minute(at("2026-11-02 07:00:00"))), Some(1500));
}

#[test]
fn without_a_record_nothing_already_past_rings() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-11-02 07:01:00");
    w.word = 0;
    assert_eq!(w.run(86_400, 60).times(), ["03 07:00"]);
}

#[test]
fn the_time_to_ring_is_what_the_checks_find() {
    for days in [Days::ONCE, Days::EVERY_DAY, Days::WEEKDAYS, Days::WEEKENDS] {
        for a in [0, 420, 1439] {
            let alarm = Alarm { at: a, on: true, days };
            for (day, past) in (0..7).flat_map(|day| [-1, 0, 2, 4, 5, 29, 700].map(|past| (day, past))) {
                for behind in [0, 3, 30] {
                    let mut w = Watch::set(&[alarm], None, "2026-11-02 00:00:00");
                    w.clock += (day * i64::from(DAY) + i64::from(a) + past) * 60;
                    w.word = Checked::settled(None, minute(w.clock - behind * 60)).encode();
                    let from = w.clock;
                    let said = w.alarms.next_ring(w.kept(), minute(from)).map(|(_, m)| i64::from(m));
                    while w.rang.is_empty() && w.clock < from + 8 * 86_400 {
                        w = w.run(1800, 60);
                    }
                    let rang = w.rang.first().map(|(c, _)| (seconds_of(*c) - from) / 60);
                    assert_eq!(said, rang, "{alarm:?} {past} past on day {day}, checked {behind} before");
                }
            }
        }
    }
}

#[test]
fn waking_only_for_alarm_a_rings_as_checking_every_minute_does() {
    for a in minutes() {
        for days in [Days::ONCE, Days::EVERY_DAY, Days::WEEKENDS] {
            let set = || Watch::set(&[Alarm { at: a, on: true, days }], None, "2026-11-01 12:00:00");
            let woken = set().run_woken(4 * 86_400, 0);
            assert_eq!(woken.rang, set().run(4 * 86_400, 60).rang, "{a} {days:?}");
            // The last is past the end.
            assert!(woken.wakes <= 4 + 1, "{a} {days:?}: {} wakes", woken.wakes);
        }
    }
}

/// Each of [`minutes`] as an alarm, set at noon the day before `day` and run to its end: the
/// rings on `day`.
fn alarms_across(day: &str, run: impl Fn(Watch) -> Watch) -> Vec<(u16, Vec<(Civil, i32)>)> {
    let on_day = civil(&format!("{day} 00:00:00")).day;
    let noon = civil_of_seconds(at(&format!("{day} 00:00:00")) - 12 * 3600);
    let from = format!("{}-{:02}-{:02} 12:00:00", noon.year, noon.month, noon.day);
    minutes()
        .map(|a| {
            let w = run(Watch::set(&[Alarm { at: a, on: true, days: Days::EVERY_DAY }], Some(london()), &from));
            assert!(!w.kept().missed, "{day} {a}");
            (a, w.rang.into_iter().filter(|(c, _)| c.day == on_day).collect())
        })
        .collect()
}

fn of_day(c: Civil) -> u16 {
    u16::from(c.hour) * 60 + u16::from(c.minute)
}

#[test]
fn a_skipped_spring_hour_rings_its_alarms_at_the_change() {
    for step in [10, 60] {
        for (a, rang) in alarms_across("2027-03-28", |w| w.run(36 * 3600, step)) {
            assert_eq!(rang.len(), 1, "{a} every {step} s: {rang:?}");
            // 01:00 to 01:59 GMT never shows: the calendar goes from 00:59 to 02:00.
            let expect = if (60..120).contains(&a) { 120 } else { a };
            assert_eq!(of_day(rang[0].0), expect, "{a}");
        }
    }
}

#[test]
fn a_repeated_autumn_hour_rings_its_alarms_once_the_first_time_round() {
    for step in [10, 60] {
        for (a, rang) in alarms_across("2026-10-25", |w| w.run(36 * 3600, step)) {
            assert_eq!(rang.len(), 1, "{a} every {step} s: {rang:?}");
            assert_eq!(of_day(rang[0].0), a);
            if (60..120).contains(&a) {
                assert_eq!(rang[0].1, 60, "{a} rang in the second 01:xx, GMT");
            }
        }
    }
}

#[test]
fn waking_only_for_alarm_a_rings_once_across_each_change_of_zone() {
    for day in ["2027-03-28", "2026-10-25"] {
        // USB applies the change within 10 s, battery within the minute.
        for lag in [0, 10, 59] {
            for (a, rang) in alarms_across(day, |w| w.run_woken(36 * 3600, lag)) {
                assert_eq!(rang.len(), 1, "{day} {a}, lag {lag}: {rang:?}");
                let at = of_day(rang[0].0);
                let skipped = day == "2027-03-28" && (60..120).contains(&a);
                assert!(at == a || skipped && at == 120, "{day} {a}, lag {lag}: {rang:?}");
                if day == "2026-10-25" {
                    assert_eq!(rang[0].1, if a < 120 { 60 } else { 0 }, "{a} rang an hour out, lag {lag}");
                }
            }
        }
    }
}

/// London's repeated hour at its second 01:10, 01:30 having rung the first time round.
fn second_ten_past_one(alarms: &[Alarm]) -> Watch {
    let mut w = Watch::set(alarms, Some(london()), "2026-10-25 01:00:00").run(3600, 10);
    assert_eq!((w.change_zone(), w.times()), (-60, vec!["25 01:30".to_owned()]));
    w.run(600, 10)
}

#[test]
fn an_edit_in_the_repeated_hour_does_not_ring_again_what_rang() {
    for edit in [
        |a: &mut Alarms| assert!(a.set(once(9, 0))),
        |a: &mut Alarms| assert!(a.set(once(1, 5))),
        |a: &mut Alarms| assert!(a.set(daily(1, 30))),
        |a: &mut Alarms| assert!(a.remove(22 * 60)),
        |a: &mut Alarms| assert!(a.set(Alarm { on: false, ..daily(1, 40) })),
        // It is a Sunday.
        |a: &mut Alarms| assert!(a.set(Alarm::new(1, 20, Days::WEEKDAYS).unwrap())),
        |a: &mut Alarms| assert!(a.set(once(1, 20)) && a.remove(80)),
    ] {
        let mut w = second_ten_past_one(&[daily(1, 30), daily(22, 0)]);
        assert_eq!(w.change(edit), Found::Nothing);
        assert_eq!(w.run(3600, 10).times(), ["25 01:30"]);
    }
}

#[test]
fn one_set_in_the_repeated_hour_rings_in_it_and_no_other_does() {
    let mut w = second_ten_past_one(&[daily(1, 30)]);
    w.change(|a| assert!(a.set(daily(1, 20))));
    assert_eq!(w.alarms.next_ring(w.kept(), minute(w.clock)), Some((daily(1, 20), 10)));
    assert_eq!(w.run(26 * 3600, 10).times(), ["25 01:30", "25 01:20", "26 01:20", "26 01:30"]);

    let weekdays = Alarm::new(1, 20, Days::WEEKDAYS).unwrap();
    let mut w = second_ten_past_one(&[daily(1, 30), weekdays]);
    w.change(|a| assert!(a.set(daily(1, 20))));
    assert_eq!(w.run(3600, 10).times(), ["25 01:30", "25 01:20"], "its days changed, on throughout");
}

/// Two set the first time round for the next day, and one between them the second.
#[test]
fn one_set_in_the_repeated_hour_leaves_the_others_for_their_day() {
    let mut w = Watch::set(&[], Some(london()), "2026-10-25 01:50:00");
    w.change(|a| assert!(a.set(once(1, 20)) && a.set(once(1, 40))));
    let mut w = w.run(600, 10);
    assert_eq!(w.change_zone(), -60);
    let mut w = w.run(600, 10);
    w.change(|a| assert!(a.set(once(1, 35))));
    assert_eq!(w.alarms.next_check(w.kept(), minute(w.clock)), Some(25));
    // A later edit keeps it.
    w.change(|a| assert!(a.set(once(12, 0))));
    assert_eq!(w.run_woken(26 * 3600, 0).times(), ["25 01:35", "25 12:00", "26 01:20", "26 01:40"]);
}

/// The hour before midnight repeated: what is ahead goes on into the next day.
#[test]
fn an_edit_sees_past_midnight() {
    let checked = Checked { to: minute(at("2026-10-26 00:20:00")), missed: false };
    let now = minute(at("2026-10-25 23:40:00"));
    for (m, rings_in) in [(10, 30), (20, 40), (21, 41)] {
        let mut alarms = Alarms::new();
        let (_, after) = alarms.change(Some(checked), now, 0, |a| assert!(a.set(once(0, m))));
        assert_eq!((after, alarms.next_check(after, now)), (checked, Some(rings_in)));
    }
}

/// The watch off from 01:57 until its calendar shows 02:20, which is 01:20 again.
#[test]
fn a_restart_across_the_change_back_leaves_the_next_hour_s_alarms_to_ring() {
    let w = Watch::set(&[once(2, 10)], Some(london()), "2026-10-25 01:57:00");
    let w = Watch { clock: at("2026-10-25 02:20:00"), ..w }.run_woken(3 * 3600, 59);
    assert_eq!(w.rang, [(civil("2026-10-25 02:10:00"), 0)]);
    assert!(!w.kept().missed);
}

/// Checked first at 01:02 by the old clock: 02:02.
#[test]
fn one_due_just_before_a_change_forward_still_rings_after_it() {
    for (m, rings) in [(57, false), (58, true), (59, true)] {
        let w = Watch::set(&[daily(0, m)], Some(forced(0, "2027-03-28 01:00:00", 60)), "2027-03-28 00:50:00");
        let w = Watch { clock: at("2027-03-28 01:02:00"), ..w }.run_woken(3600, 59);
        assert_eq!((w.rang.len() == 1, w.kept().missed), (rings, !rings), "00:{m}");
    }
}

#[test]
fn one_due_rings_before_an_edit_takes_it_away() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-07-01 06:59:00");
    w.clock += 60;
    assert_eq!(w.change(Alarms::clear), Found::Ring);
    assert_eq!(w.change(|a| assert!(a.set(daily(7, 0)))), Found::Nothing, "set in its minute, it waits for the next");
    assert_eq!(w.run(60, 10).times(), [""; 0]);
}

#[test]
fn one_set_just_after_its_minute_waits_for_the_next() {
    let mut w = Watch::set(&[daily(23, 0)], None, "2026-07-01 06:00:00");
    w.clock = at("2026-07-01 07:02:00");
    w.change(|a| assert!(a.set(once(7, 0))));
    assert_eq!(w.check(0), Found::Nothing);
}

#[test]
fn an_edit_keeps_an_alarm_marked_missed() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-07-01 06:00:00");
    w.clock = at("2026-07-01 08:00:00");
    assert_eq!(w.check(0), Found::Missed);
    w.change(Alarms::clear);
    assert!(w.kept().missed);
}

#[test]
fn an_edit_first_after_a_change_forward_rings_the_skipped() {
    let checked = Checked::settled(None, minute(at("2027-03-28 00:59:00")));
    let mut alarms = Alarms::new();
    alarms.set(daily(1, 30));
    let (found, _) = alarms.change(Some(checked), minute(at("2027-03-28 02:00:00")), 60, Alarms::clear);
    assert_eq!(found, Found::Ring);
}

#[test]
fn a_small_step_on_over_an_alarm_still_rings_it() {
    for (to, rings) in [("07:00:20", true), ("07:03:00", true), ("07:04:00", false), ("09:00:00", false)] {
        let mut w = Watch::set(&[once(7, 0)], None, "2026-07-01 06:59:50");
        w.set_clock(&format!("2026-07-01 {to}"));
        let w = w.run(600, 10);
        assert_eq!((w.rang.len() == 1, w.kept().missed), (rings, false), "{to}");
    }
}

/// Setting it back may ring one again, never lose it.
#[test]
fn a_step_back_leaves_every_alarm_ahead_to_ring() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-07-01 03:00:00");
    w.set_clock("2026-07-01 07:02:00");
    w.set_clock("2026-07-01 06:59:00");
    assert_eq!(w.run(600, 10).times(), ["01 07:00"]);
    assert_eq!(Alarms::new().calendar_set(None, None, minute(at("2026-07-01 07:00:00"))), Checked::settled(None, minute(at("2026-07-01 07:00:00"))));
}

/// 01:50 has rung once, and 01:20 is set at the second 01:10.
#[test]
fn setting_the_clock_past_one_set_in_the_repeated_hour_settles_it() {
    for (to, rings) in [("2026-10-25 01:50:00", 0), ("2026-10-25 01:30:00", 1)] {
        let mut w = Watch { clock: at("2026-10-25 01:10:00"), ..Watch::set(&[daily(1, 50)], None, "2026-10-25 01:50:00") };
        w.change(|a| assert!(a.set(once(1, 20))));
        w.set_clock(to);
        let w = w.run(3600, 10);
        assert_eq!((w.times(), w.kept().missed), (vec!["25 01:50".to_owned(); rings], false), "{to}");
        assert!(w.alarms.get(80).unwrap().on);
    }
}

#[test]
fn a_small_step_on_keeps_one_set_in_the_repeated_hour() {
    let mut w = Watch { clock: at("2026-10-25 01:10:00"), ..Watch::set(&[daily(1, 50)], None, "2026-10-25 01:50:00") };
    w.change(|a| assert!(a.set(once(1, 20))));
    w.set_clock("2026-10-25 01:13:00");
    assert_eq!(w.run(3600, 10).times(), ["25 01:20"]);
}

/// Or flash is written for nothing.
#[test]
fn setting_the_same_alarm_again_leaves_the_list_equal() {
    let mut w = Watch::set(&[daily(7, 0)], None, "2026-11-02 06:00:00");
    let mut flash = Alarms::new();
    flash.copy_from(&w.alarms);
    w.change(|a| assert!(a.set(daily(7, 0))));
    assert_eq!(w.alarms, flash);
    w.change(|a| assert!(a.set(once(7, 0))));
    assert_ne!(w.alarms, flash);

    let mut w = second_ten_past_one(&[daily(1, 30)]);
    w.change(|a| assert!(a.set(daily(1, 20))));
    flash.copy_from(&w.alarms);
    assert_eq!(w.run(1200, 10).alarms, flash);
}

/// The console's forced change: `time zone <offset> T <offset + shift>`.
fn forced(offset: i32, local: &str, shift: i32) -> Zone {
    let t = at(local) - i64::from(offset) * 60;
    Zone::parse(&format!("{offset} {t} {}", offset + shift)).unwrap()
}

#[test]
fn a_forced_change_forward_over_an_alarm_rings_it_at_once() {
    let zone = forced(-300, "2026-11-02 14:00:15", 60);
    let w = Watch::set(&[daily(14, 30)], Some(zone), "2026-11-02 13:59:55").run(600, 10);
    assert_eq!(w.rang, [(civil("2026-11-02 15:00:15"), -240)]);
}

#[test]
fn a_forced_change_back_after_the_ring_does_not_ring_it_again() {
    for shift in [-i32::try_from(REPEAT).unwrap(), -2] {
        let zone = forced(60, "2026-11-02 14:31:15", shift);
        let w = Watch::set(&[daily(14, 30)], Some(zone), "2026-11-02 14:29:55").run(3 * 3600, 10);
        assert_eq!(w.rang, [(civil("2026-11-02 14:30:05"), 60)], "{shift}");
    }
}

#[test]
fn a_jump_forward_of_late_still_rings_the_alarm() {
    let zone = forced(0, "2026-11-02 05:00:00", i32::try_from(LATE).unwrap());
    let w = Watch::set(&[daily(6, 0)], Some(zone), "2026-11-02 04:59:00").run(3600, 60);
    assert_eq!(w.times(), ["02 07:00"]);
}

#[test]
fn a_jump_forward_of_more_than_late_misses_the_alarm() {
    let zone = forced(0, "2026-11-02 05:00:00", i32::try_from(LATE).unwrap() + 60);
    let w = Watch::set(&[daily(6, 0)], Some(zone), "2026-11-02 04:59:00").run(3600, 60);
    assert_eq!(w.rang, []);
    assert!(w.kept().missed);

    let w = Watch::set(&[daily(5, 0)], Some(zone), "2026-11-02 04:59:00").run(3600, 60);
    assert_eq!(w.times(), ["02 08:00"], "in the minute it came to as it jumped");
}

/// The row's word: some alarms are not none, and one days away is still the next.
#[test]
fn a_summary_tells_no_alarms_from_none_that_will_ring() {
    let mut alarms = Alarms::new();
    let friday = Civil { year: 2026, month: 12, day: 25, hour: 8, minute: 0, second: 0 };
    let now = Minute::of(friday).unwrap();
    let at = Some((Checked::settled(None, now), now));
    assert_eq!(alarms.summary(at), Summary::NoneSet);
    let weekdays = Alarm::new(7, 0, Days::WEEKDAYS).unwrap();
    alarms.set(weekdays);
    assert_eq!(alarms.summary(at), Summary::Next(weekdays), "on Monday");
    assert_eq!(alarms.summary(None), Summary::NoneDue, "with no clock");
    alarms.set(Alarm { on: false, ..weekdays });
    assert_eq!(alarms.summary(at), Summary::NoneDue);
}

//! What a recording decides apart from the flash and the clocks it reads: what kind of workout it
//! is, when a second is sampled, whether a reading is fresh, whether the wall clock stepped, and
//! the room a recording has.

use fit_encoder::{Sport, SubSport};

use crate::format::{Channels, Header, NO_READING};
use crate::Start;

/// A kind of workout: what FIT calls it, what each second records, and the word a file name
/// gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    pub sport: u8,
    pub sub_sport: u8,
    pub channels: Channels,
    pub word: &'static str,
}

/// Heart rate alone, as FIT's training and cardio training.
pub const CARDIO: Kind = Kind {
    sport: Sport::TRAINING.get(),
    sub_sport: SubSport::CARDIO_TRAINING.get(),
    channels: Channels::HEART_RATE,
    word: "cardio",
};

/// Heart rate alone, as FIT's racket and squash.
pub const SQUASH: Kind = Kind {
    sport: Sport::RACKET.get(),
    sub_sport: SubSport::SQUASH.get(),
    channels: Channels::HEART_RATE,
    word: "squash",
};

/// Heart rate alone, as FIT's volleyball with the generic sub-sport.
pub const VOLLEYBALL: Kind = Kind {
    sport: Sport::VOLLEYBALL.get(),
    sub_sport: SubSport::GENERIC.get(),
    channels: Channels::HEART_RATE,
    word: "volleyball",
};

/// Every kind the watch records.
pub const KINDS: &[Kind] = &[CARDIO, SQUASH, VOLLEYBALL];

impl Kind {
    /// A start of this kind at `utc`, in the zone `zone_quarters` east.
    #[must_use]
    pub const fn start(&self, utc: u32, zone_quarters: Option<i8>) -> Start {
        Start {
            utc,
            sport: self.sport,
            sub_sport: self.sub_sport,
            channels: self.channels,
            zone_quarters,
        }
    }

    /// Seconds of this kind that `headroom` entries ([`crate::Log::headroom`]) hold once a start
    /// and its stop are placed.
    #[must_use]
    pub fn room(&self, headroom: u32) -> u32 {
        seconds_of_room(headroom, self.channels)
    }

    /// Entries of [`crate::Log::headroom`] that `seconds` of this kind take with a start and its
    /// stop: none for channels this crate cannot record.
    #[must_use]
    pub fn entries(&self, seconds: u32) -> u32 {
        match self.channels.frames_per_quad().map(u32::from) {
            Some(per_quad @ 1..) => seconds.div_ceil(per_quad).saturating_add(START_AND_STOP),
            _ => 0,
        }
    }

    /// Entries a workout of this kind takes until the log holds one to size: an hour's.
    #[must_use]
    pub fn typical(&self) -> u32 {
        self.entries(TYPICAL_SECONDS)
    }

    /// The kind in `kinds` an activity's `header` records.
    #[must_use]
    pub fn of<'a>(header: &Header, kinds: &'a [Kind]) -> Option<&'a Kind> {
        kinds.iter().find(|k| {
            (k.sport, k.sub_sport, k.channels) == (header.sport, header.sub_sport, header.channels)
        })
    }

    /// The stored activity's label, including activities outside the watch's catalog.
    #[must_use]
    pub fn label(header: &Header) -> &'static str {
        Self::of(header, KINDS).map_or("activity", |kind| kind.word)
    }
}

/// What a start and its stop take of [`crate::Log::headroom`].
const START_AND_STOP: u32 = 4;

const TYPICAL_SECONDS: u32 = 3600;

/// The newest workouts whose sizes judge the room left.
pub const RECENT: usize = 4;

/// The sizes of the newest workouts, in whatever unit their room is counted, and the page each
/// starts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    sizes: [(u32, u16); RECENT],
    kept: usize,
}

impl Recent {
    #[must_use]
    pub const fn new() -> Self {
        Self { sizes: [(0, 0); RECENT], kept: 0 }
    }

    /// A workout newer than those kept, `size` in size and starting on `page`: the oldest kept
    /// goes once there are [`RECENT`].
    pub fn push(&mut self, size: u32, page: u16) {
        self.sizes.rotate_left(1);
        if let Some(newest) = self.sizes.last_mut() {
            *newest = (size, page);
        }
        self.kept = self.kept.saturating_add(1).min(RECENT);
    }

    /// Those starting on `page` gone, as the log drops them.
    pub fn forget(&mut self, page: u16) {
        let all = *self;
        *self = Self::new();
        for &(size, p) in all.kept() {
            if p != page {
                self.push(size, p);
            }
        }
    }

    fn kept(&self) -> &[(u32, u16)] {
        self.sizes.get(RECENT.saturating_sub(self.kept)..).unwrap_or_default()
    }

    /// Workouts that `room` holds, each the mean of those kept rounded up, or `typical` with
    /// none kept.
    #[must_use]
    pub fn room_left(&self, room: u32, typical: u32) -> u32 {
        let kept = self.kept();
        let mean = match u64::try_from(kept.len()) {
            Ok(n @ 1..) => {
                let sum: u64 = kept.iter().map(|&(s, _)| u64::from(s)).sum();
                u32::try_from(sum.div_ceil(n)).unwrap_or(u32::MAX)
            }
            _ => typical,
        };
        room.checked_div(mean).unwrap_or(u32::MAX)
    }
}

fn seconds_of_room(headroom: u32, channels: Channels) -> u32 {
    let per_quad = channels.frames_per_quad().map_or(0, u32::from);
    headroom.saturating_sub(START_AND_STOP).saturating_mul(per_quad)
}

/// One sample a second, counted from a start on a clock in milliseconds that never steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cadence {
    start_ms: u64,
    /// Seconds before this one are sampled or passed over.
    next: u32,
}

impl Cadence {
    #[must_use]
    pub const fn new(start_ms: u64) -> Self {
        Self { start_ms, next: 0 }
    }

    /// Whole seconds since the start at `now_ms`.
    #[must_use]
    pub fn elapsed(&self, now_ms: u64) -> u32 {
        let seconds = now_ms.saturating_sub(self.start_ms) / 1000;
        u32::try_from(seconds).unwrap_or(u32::MAX)
    }

    /// The second to sample at `now_ms`: the last one to have ended, if not sampled yet. Seconds
    /// between it and the last sampled are passed over, a gap in the log.
    pub fn due(&mut self, now_ms: u64) -> Option<u32> {
        let ended = self.elapsed(now_ms);
        if ended <= self.next {
            return None;
        }
        self.next = ended;
        ended.checked_sub(1)
    }

    /// When the next second to sample ends.
    #[must_use]
    pub fn deadline_ms(&self) -> u64 {
        let seconds = u64::from(self.next).saturating_add(1);
        self.start_ms.saturating_add(seconds.saturating_mul(1000))
    }
}

/// The latest reading, `(at_ms, bpm)`, as the sample at `now_ms`: `None` once it is older than
/// `fresh_ms`, or for a value the frame's byte cannot hold beside [`NO_READING`].
#[must_use]
pub fn heart_rate(latest: Option<(u64, u16)>, now_ms: u64, fresh_ms: u64) -> Option<u8> {
    let (at, bpm) = latest?;
    if now_ms.saturating_sub(at) > fresh_ms {
        return None;
    }
    u8::try_from(bpm).ok().filter(|&b| b != NO_READING)
}

/// The wall clock as a recording expects it: where it was once, and the seconds elapsed since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallClock {
    utc: i64,
    at_ms: u64,
}

impl WallClock {
    /// The clock read as `utc`, in whole seconds, at `at_ms`.
    #[must_use]
    pub const fn new(utc: i64, at_ms: u64) -> Self {
        Self { utc, at_ms }
    }

    /// The step, in seconds, if the clock read as `utc` at `now_ms` is not where it ran to from
    /// the reading kept, which it then becomes; read in whole seconds, a clock that did not step
    /// is up to a second ahead, never behind.
    pub fn step(&mut self, utc: i64, now_ms: u64) -> Option<i32> {
        let ran = now_ms.saturating_sub(self.at_ms) / 1000;
        let expected = self.utc.saturating_add(i64::try_from(ran).unwrap_or(i64::MAX));
        let delta = utc.saturating_sub(expected);
        if (0..=1).contains(&delta) {
            return None;
        }
        *self = Self::new(utc, now_ms);
        Some(i32::try_from(delta.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0))
    }
}

/// UTC from local seconds and the zone's offset in minutes east.
#[must_use]
pub fn utc_of(local: i64, zone_minutes: i32) -> i64 {
    local.saturating_sub(i64::from(zone_minutes).saturating_mul(60))
}

/// A zone's offset in minutes east as [`crate::Start::zone_quarters`]: `None` for one not in
/// whole quarter hours or out of the header's range.
#[must_use]
pub fn zone_quarters(minutes: i32) -> Option<i8> {
    if minutes.checked_rem(15) != Some(0) {
        return None;
    }
    i8::try_from(minutes.checked_div(15)?).ok().filter(|&q| q != i8::MIN)
}

/// An activity's start as local seconds: by its zone if the header has one, else as UTC.
#[must_use]
pub fn local_start(start_utc: u32, zone_quarters: Option<i8>) -> i64 {
    let offset = zone_quarters.map_or(0, |q| i64::from(q).saturating_mul(15 * 60));
    i64::from(start_utc).saturating_add(offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ENTRIES_PER_PAGE;

    #[test]
    fn each_kind_is_a_sport_and_sub_sport_fit_takes() {
        for k in KINDS {
            let leg = fit_encoder::Leg::new(Sport::new(k.sport), SubSport::new(k.sub_sport));
            assert!(leg.check().is_ok(), "{}", k.word);
        }
        assert_eq!((CARDIO.sport, CARDIO.sub_sport), (10, 26));
        assert_eq!((SQUASH.sport, SQUASH.sub_sport), (64, 94));
        assert_eq!((VOLLEYBALL.sport, VOLLEYBALL.sub_sport), (75, 0));
    }

    #[test]
    fn a_kind_starts_and_is_found_again_from_its_header() {
        let start = CARDIO.start(7, Some(-20));
        assert_eq!(
            start,
            Start {
                utc: 7,
                sport: 10,
                sub_sport: 26,
                channels: Channels::HEART_RATE,
                zone_quarters: Some(-20)
            }
        );
        let header = Header {
            id: 1,
            start_utc: 7,
            sport: 10,
            sub_sport: 26,
            channels: Channels::HEART_RATE,
            zone_quarters: None,
        };
        assert_eq!(Kind::of(&header, KINDS), Some(&CARDIO));
        assert_eq!(Kind::label(&header), "cardio");
        let squash = Header { sport: 64, sub_sport: 94, ..header };
        assert_eq!(Kind::of(&squash, KINDS), Some(&SQUASH));
        assert_eq!(Kind::label(&squash), "squash");
        assert_eq!(
            SQUASH.start(7, None),
            Start { sport: 64, sub_sport: 94, zone_quarters: None, ..start }
        );
        for other in [
            Header { sport: 1, ..header },
            Header { sub_sport: 0, ..header },
            Header { channels: Channels::from_bits(3), ..header },
        ] {
            assert_eq!(Kind::of(&other, KINDS), None, "{other:?}");
            assert_eq!(Kind::label(&other), "activity", "{other:?}");
        }
        assert_eq!(CARDIO.room(5), seconds_of_room(5, Channels::HEART_RATE));
    }

    /// An hour of heart rate takes the quad-words its seconds fill, the last partly, and a start's
    /// and stop's; the room of what it takes holds that hour.
    #[test]
    fn entries_are_the_room_a_recording_takes() {
        assert_eq!(CARDIO.entries(0), 4);
        assert_eq!(CARDIO.entries(1), 5);
        assert_eq!(CARDIO.entries(11), 5);
        assert_eq!(CARDIO.entries(12), 6);
        assert_eq!(CARDIO.entries(3600), 328 + 4);
        assert_eq!(CARDIO.room(CARDIO.entries(3600)), 3608);
        assert_eq!(CARDIO.entries(u32::MAX), u32::MAX.div_ceil(11) + 4);
        let unknown = Kind { channels: Channels::from_bits(0x8000), ..CARDIO };
        assert_eq!(unknown.entries(3600), 0);
    }

    #[test]
    fn a_typical_workout_is_an_hour() {
        assert_eq!(CARDIO.typical(), CARDIO.entries(3600));
    }

    #[test]
    fn the_room_left_is_the_room_over_the_newest_workouts_mean() {
        let mut r = Recent::new();
        assert_eq!(r.room_left(1_000, 300), 3, "none kept: the typical size");
        assert_eq!(r.room_left(1_000, 0), u32::MAX);
        r.push(100, 0);
        assert_eq!(r.room_left(1_000, 300), 10);
        r.push(201, 0);
        assert_eq!(r.room_left(1_000, 300), 6, "a mean of 150.5 rounded up");
        assert_eq!(r.room_left(150, 300), 0);
        assert_eq!(r.room_left(151, 300), 1);
        for _ in 0..RECENT {
            r.push(50, 0);
        }
        assert_eq!(r.room_left(1_000, 300), 20, "the oldest gone");
        r.push(250, 0);
        assert_eq!(r.room_left(1_000, 300), 10, "the newest kept: 50, 50, 50 and 250");
        r.push(0, 0);
        r.push(0, 0);
        r.push(0, 0);
        r.push(0, 0);
        assert_eq!(r.room_left(1_000, 300), u32::MAX, "workouts of no size");
        r.push(u32::MAX, 0);
        r.push(u32::MAX, 0);
        assert_eq!(r.room_left(u32::MAX, 300), 1, "the sum does not overflow");
    }

    #[test]
    fn a_dropped_page_forgets_the_workouts_starting_there() {
        let mut r = Recent::new();
        for (size, page) in [(100, 1), (200, 2), (300, 1), (400, 3)] {
            r.push(size, page);
        }
        r.forget(1);
        assert_eq!(r.room_left(3_000, 0), 10, "200 and 400 kept, in order");
        r.push(600, 4);
        r.push(800, 5);
        assert_eq!(r.room_left(5_000, 0), 10, "room for the newest again: 200, 400, 600, 800");
        r.push(1_000, 6);
        assert_eq!(r.room_left(7_000, 0), 10, "200 the oldest kept: 400, 600, 800, 1000");
        r.forget(9);
        assert_eq!(r.room_left(7_000, 0), 10, "none there");
        for page in [3, 4, 5, 6] {
            r.forget(page);
        }
        assert_eq!(r.room_left(3_000, 300), 10, "none kept: the typical size");
    }

    #[test]
    fn room_is_the_headroom_past_a_start_and_a_stop() {
        let hr = Channels::HEART_RATE;
        let per_quad = u32::from(hr.frames_per_quad().unwrap());
        assert_eq!(seconds_of_room(0, hr), 0);
        assert_eq!(seconds_of_room(4, hr), 0);
        assert_eq!(seconds_of_room(5, hr), per_quad);
        let page = u32::from(ENTRIES_PER_PAGE);
        assert_eq!(seconds_of_room(page, hr), (page - 4) * per_quad);
        assert_eq!(seconds_of_room(u32::MAX, hr), u32::MAX);
        assert_eq!(seconds_of_room(100, Channels::from_bits(0x8000)), 0);
    }

    #[test]
    fn each_second_is_sampled_once_as_it_ends() {
        let mut c = Cadence::new(5_000);
        assert_eq!(c.deadline_ms(), 6_000);
        assert_eq!(c.due(5_999), None);
        assert_eq!(c.due(6_000), Some(0));
        assert_eq!(c.due(6_500), None);
        assert_eq!(c.deadline_ms(), 7_000);
        assert_eq!(c.due(7_003), Some(1));
        assert_eq!(c.due(7_900), None);
        assert_eq!(c.elapsed(7_900), 2);
    }

    #[test]
    fn a_late_tick_samples_the_last_second_and_leaves_a_gap() {
        let mut c = Cadence::new(0);
        assert_eq!(c.due(1_000), Some(0));
        assert_eq!(c.due(4_200), Some(3));
        assert_eq!(c.deadline_ms(), 5_000);
        assert_eq!(c.due(5_000), Some(4));
    }

    #[test]
    fn a_clock_before_the_start_samples_nothing() {
        let mut c = Cadence::new(10_000);
        assert_eq!(c.due(0), None);
        assert_eq!(c.elapsed(0), 0);
    }

    #[test]
    fn a_reading_is_fresh_for_the_window_only() {
        assert_eq!(heart_rate(None, 10_000, 2_000), None);
        assert_eq!(heart_rate(Some((8_000, 120)), 10_000, 2_000), Some(120));
        assert_eq!(heart_rate(Some((7_999, 120)), 10_000, 2_000), None);
        // A reading stamped after now, as a race between tasks can leave it.
        assert_eq!(heart_rate(Some((10_001, 120)), 10_000, 2_000), Some(120));
    }

    #[test]
    fn a_reading_the_byte_cannot_hold_is_none() {
        assert_eq!(heart_rate(Some((0, 0)), 0, 1), Some(0));
        assert_eq!(heart_rate(Some((0, 254)), 0, 1), Some(254));
        assert_eq!(heart_rate(Some((0, 255)), 0, 1), None);
        assert_eq!(heart_rate(Some((0, 300)), 0, 1), None);
    }

    #[test]
    fn a_running_clock_read_in_whole_seconds_is_no_step() {
        let mut w = WallClock::new(1_000, 500);
        assert_eq!(w.step(1_000, 900), None);
        assert_eq!(w.step(1_001, 900), None);
        assert_eq!(w.step(1_010, 10_500), None);
        assert_eq!(w.step(1_011, 10_500), None);
    }

    #[test]
    fn a_set_clock_is_a_step_from_where_it_was_then() {
        let mut w = WallClock::new(1_000, 0);
        assert_eq!(w.step(4_610, 10_000), Some(3_600));
        assert_eq!(w.step(4_615, 15_000), None);
        assert_eq!(w.step(4_600, 16_000), Some(-16));
        assert_eq!(w.step(4_600, 16_999), None);
    }

    #[test]
    fn a_huge_step_saturates() {
        let mut w = WallClock::new(0, 0);
        assert_eq!(w.step(i64::MAX, 0), Some(i32::MAX));
        assert_eq!(w.step(i64::MIN, 0), Some(i32::MIN));
    }

    #[test]
    fn zones_in_quarter_hours() {
        assert_eq!(zone_quarters(0), Some(0));
        assert_eq!(zone_quarters(60), Some(4));
        assert_eq!(zone_quarters(-300), Some(-20));
        assert_eq!(zone_quarters(345), Some(23));
        assert_eq!(zone_quarters(50), None);
        assert_eq!(zone_quarters(-15 * 128), None);
        assert_eq!(zone_quarters(-15 * 127), Some(-127));
        assert_eq!(zone_quarters(15 * 127), Some(127));
        assert_eq!(zone_quarters(15 * 128), None);
    }

    #[test]
    fn utc_and_local_undo_each_other() {
        assert_eq!(utc_of(10_000, 60), 6_400);
        assert_eq!(utc_of(10_000, -90), 15_400);
        assert_eq!(local_start(6_400, zone_quarters(60)), 10_000);
        assert_eq!(local_start(15_400, zone_quarters(-90)), 10_000);
        assert_eq!(local_start(6_400, None), 6_400);
    }
}

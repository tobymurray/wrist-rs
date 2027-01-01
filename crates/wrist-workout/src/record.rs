//! What a recording decides apart from the flash and the clocks it reads: what kind of workout it
//! is, when a second is sampled, whether a reading is fresh, whether the wall clock stepped, and
//! the room a recording has.

use fit_encoder::{Sport, SubSport};

use crate::format::{Channels, NO_READING, START_QUADS};
use crate::Start;

/// A workout the watch can start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// The first of [`Kind::ALL`].
    #[default]
    Cardio,
    Running,
    Squash,
    Volleyball,
    Rowing,
    Walking,
}

/// What ended a lap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LapBy {
    Wearer,
    /// It came to [`crate::track::AUTO_LAP_M`].
    Distance,
}

/// A route from the GPS receiver, for a sport.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    /// It stays in one place.
    None,
    /// The wearer can turn it on.
    Offered,
    /// It is of little use without one.
    Expected,
}

struct Profile {
    sport: Sport,
    sub_sport: SubSport,
    channels: Channels,
    route: Route,
    takes_auto_lap: bool,
    word: &'static str,
}

impl Kind {
    /// Every kind the watch records, in the order they are listed.
    pub const ALL: [Self; 6] =
        [Self::Cardio, Self::Running, Self::Walking, Self::Squash, Self::Volleyball, Self::Rowing];

    const fn profile(self) -> Profile {
        match self {
            Self::Cardio => Profile {
                sport: Sport::TRAINING,
                sub_sport: SubSport::CARDIO_TRAINING,
                channels: Channels::HEART_RATE,
                route: Route::Offered,
                takes_auto_lap: false,
                word: "cardio",
            },
            Self::Running => Profile {
                sport: Sport::RUNNING,
                sub_sport: SubSport::GENERIC,
                channels: Channels::HEART_RATE,
                route: Route::Expected,
                takes_auto_lap: true,
                word: "run",
            },
            Self::Walking => Profile {
                sport: Sport::WALKING,
                sub_sport: SubSport::GENERIC,
                channels: Channels::HEART_RATE,
                route: Route::Expected,
                takes_auto_lap: true,
                word: "walk",
            },
            Self::Squash => Profile {
                sport: Sport::RACKET,
                sub_sport: SubSport::SQUASH,
                channels: Channels::HEART_RATE,
                route: Route::None,
                takes_auto_lap: false,
                word: "squash",
            },
            Self::Volleyball => Profile {
                sport: Sport::VOLLEYBALL,
                sub_sport: SubSport::GENERIC,
                channels: Channels::HEART_RATE,
                route: Route::None,
                takes_auto_lap: false,
                word: "volleyball",
            },
            Self::Rowing => Profile {
                sport: Sport::ROWING,
                sub_sport: SubSport::INDOOR_ROWING,
                channels: Channels::HEART_RATE.and(Channels::ROWER),
                route: Route::None,
                takes_auto_lap: false,
                word: "row",
            },
        }
    }

    /// The word used in console commands and filenames.
    #[must_use]
    pub const fn word(self) -> &'static str {
        self.profile().word
    }

    /// The kind a stored sport is, `None` for one the watch does not record.
    #[must_use]
    pub fn stored(sport: u8, sub_sport: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| {
            let p = kind.profile();
            (p.sport.get(), p.sub_sport.get()) == (sport, sub_sport)
        })
    }

    /// The word for a stored sport, wherever people see it: `workout` for one the watch does not
    /// record.
    #[must_use]
    pub fn name_of(sport: u8, sub_sport: u8) -> &'static str {
        Self::stored(sport, sub_sport).map_or("workout", Self::word)
    }

    /// Whether this kind records a rower ([`Channels::ROWER`]).
    #[must_use]
    pub const fn records_rower(self) -> bool {
        self.profile().channels.has(Channels::ROWER)
    }

    /// The workout kind named by a console command.
    #[must_use]
    pub fn from_word(word: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.word().as_bytes() == word)
    }

    /// Whether a workout of this kind is of little use without its route.
    #[must_use]
    pub const fn wants_gps(self) -> bool {
        matches!(self.profile().route, Route::Expected)
    }

    /// Whether a workout of this kind may have [`Plan::auto_lap`].
    #[must_use]
    pub const fn takes_auto_lap(self) -> bool {
        self.profile().takes_auto_lap
    }

    /// Whether this kind can record a route from the GPS receiver: those that move about.
    #[must_use]
    pub const fn takes_gps(self) -> bool {
        !matches!(self.profile().route, Route::None)
    }
}

/// A workout to start, with no more than its kind takes ([`Kind::takes_gps`],
/// [`Kind::takes_auto_lap`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    kind: Kind,
    gps: bool,
    auto_lap: bool,
}

impl Plan {
    /// `kind`, with a route if `gps` and the kind takes one.
    #[must_use]
    pub const fn new(kind: Kind, gps: bool) -> Self {
        Self { kind, gps: gps && kind.takes_gps(), auto_lap: false }
    }

    /// Marking its own laps if `on`, the kind takes it and there is a distance to mark them by.
    #[must_use]
    pub const fn with_auto_lap(self, on: bool) -> Self {
        Self { auto_lap: on && self.measures() && self.kind.takes_auto_lap(), ..self }
    }

    #[must_use]
    pub const fn kind(self) -> Kind {
        self.kind
    }

    /// Whether each second records a position as well as heart rate.
    #[must_use]
    pub const fn gps(self) -> bool {
        self.gps
    }

    /// Whether it has a distance, from the receiver or a rower.
    #[must_use]
    pub const fn measures(self) -> bool {
        self.gps || self.kind.records_rower()
    }

    /// Whether it marks a lap by itself each [`crate::track::AUTO_LAP_M`].
    #[must_use]
    pub const fn auto_lap(self) -> bool {
        self.auto_lap
    }

    /// What each second records.
    #[must_use]
    pub const fn channels(self) -> Channels {
        if self.gps {
            self.kind.profile().channels.and(Channels::POSITION)
        } else {
            self.kind.profile().channels
        }
    }

    /// A start of this plan at `utc`, in the zone `zone_quarters` east.
    #[must_use]
    pub const fn start(self, utc: u32, zone_quarters: Option<i8>) -> Start {
        let profile = self.kind.profile();
        Start {
            utc,
            sport: profile.sport.get(),
            sub_sport: profile.sub_sport.get(),
            channels: self.channels(),
            zone_quarters,
        }
    }

    /// Seconds of this plan that `headroom` entries ([`crate::Log::headroom`]) hold once a start
    /// and its stop are placed.
    #[must_use]
    pub fn room(self, headroom: u32) -> u32 {
        seconds_of_room(headroom, self.channels())
    }

    /// Entries of [`crate::Log::headroom`] that `seconds` of this plan take with a start and its
    /// stop: none for channels this crate cannot record.
    #[must_use]
    pub fn entries(self, seconds: u32) -> u32 {
        match self.channels().frames_per_quad().map(u32::from) {
            Some(per_quad @ 1..) => seconds.div_ceil(per_quad).saturating_add(START_AND_STOP),
            _ => 0,
        }
    }

    /// Entries a workout of this plan takes until the log holds one to size: an hour's.
    #[must_use]
    pub fn typical(self) -> u32 {
        self.entries(TYPICAL_SECONDS)
    }
}

impl From<Kind> for Plan {
    fn from(kind: Kind) -> Self {
        Self::new(kind, false)
    }
}

/// What a start and its stop take of [`crate::Log::headroom`].
const START_AND_STOP: u32 = START_QUADS as u32 + 2;

const TYPICAL_SECONDS: u32 = 3600;

/// The newest workouts whose sizes judge the room left.
pub const RECENT: usize = 4;

/// The seconds sampled of the newest workouts, and the page each starts on.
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

    /// A workout newer than those kept, `seconds` of it sampled and starting on `page`: the oldest kept
    /// goes once there are [`RECENT`].
    pub fn push(&mut self, seconds: u32, page: u16) {
        self.sizes.rotate_left(1);
        if let Some(newest) = self.sizes.last_mut() {
            *newest = (seconds, page);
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

    /// Workouts of `plan` that `room` entries hold, each as long as the mean of those kept
    /// rounded up, or [`Plan::typical`] with none kept.
    #[must_use]
    pub fn room_left(&self, room: u32, plan: Plan) -> u32 {
        let kept = self.kept();
        let size = match u64::try_from(kept.len()) {
            Ok(n @ 1..) => {
                let sum: u64 = kept.iter().map(|&(s, _)| u64::from(s)).sum();
                plan.entries(u32::try_from(sum.div_ceil(n)).unwrap_or(u32::MAX))
            }
            _ => plan.typical(),
        };
        room.checked_div(size).unwrap_or(u32::MAX)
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

    /// The second a mark made at `at_ms` goes at: the one it was made in, or the next to sample if
    /// that one already was, as the log takes nothing before what it holds.
    #[must_use]
    pub fn marked(&self, at_ms: u64) -> u32 {
        self.elapsed(at_ms).max(self.next)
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
        for kind in Kind::ALL {
            let profile = kind.profile();
            let leg = fit_encoder::Leg::new(profile.sport, profile.sub_sport);
            assert!(leg.check().is_ok(), "{}", kind.word());
        }
    }

    #[test]
    fn only_rowing_records_a_rower() {
        for kind in Kind::ALL {
            assert_eq!(kind.records_rower(), kind == Kind::Rowing, "{kind:?}");
        }
    }

    #[test]
    fn each_kind_round_trips_through_its_word_and_sport() {
        for (kind, word, sport, sub_sport, channels) in [
            (Kind::Cardio, "cardio", 10, 26, Channels::HEART_RATE),
            (Kind::Running, "run", 1, 0, Channels::HEART_RATE),
            (Kind::Walking, "walk", 11, 0, Channels::HEART_RATE),
            (Kind::Squash, "squash", 64, 94, Channels::HEART_RATE),
            (Kind::Volleyball, "volleyball", 75, 0, Channels::HEART_RATE),
            (Kind::Rowing, "row", 15, 14, Channels::HEART_RATE.and(Channels::ROWER)),
        ] {
            assert_eq!(Kind::name_of(sport, sub_sport), word);
            assert_eq!(Kind::from_word(word.as_bytes()), Some(kind));
            let start = Plan::from(kind).start(7, Some(-20));
            assert_eq!(
                start,
                Start { utc: 7, sport, sub_sport, channels, zone_quarters: Some(-20) }
            );
        }
        assert_eq!(Kind::from_word(b"unknown"), None);
    }

    #[test]
    fn a_sport_outside_the_catalog_is_a_workout() {
        for (sport, sub_sport) in [(1, 26), (10, 0), (0, 0)] {
            assert_eq!(Kind::name_of(sport, sub_sport), "workout");
        }
    }

    /// An hour of heart rate takes the quad-words its seconds fill, the last partly, and a start's
    /// and stop's; the room of what it takes holds that hour.
    #[test]
    fn entries_are_the_room_a_recording_takes() {
        let kind = Plan::from(Kind::Cardio);
        assert_eq!(kind.room(5), seconds_of_room(5, Channels::HEART_RATE));
        assert_eq!(kind.entries(0), 7);
        assert_eq!(kind.entries(1), 8);
        assert_eq!(kind.entries(11), 8);
        assert_eq!(kind.entries(12), 9);
        assert_eq!(kind.entries(3600), 328 + 7);
        assert_eq!(kind.room(kind.entries(3600)), 3608);
        assert_eq!(kind.entries(u32::MAX), u32::MAX.div_ceil(11) + 7);
    }

    /// A route's seconds take more room.
    #[test]
    fn a_route_is_cardio_a_run_or_a_walk() {
        for kind in Kind::ALL {
            let plan = Plan::new(kind, true);
            let on_foot = matches!(kind, Kind::Running | Kind::Walking);
            assert_eq!(plan.gps(), on_foot || kind == Kind::Cardio, "{kind:?}");
            assert_eq!(kind.wants_gps(), on_foot, "{kind:?}");
            assert_eq!(kind.takes_auto_lap(), on_foot, "{kind:?}");
            assert!(!plan.auto_lap() && !plan.with_auto_lap(false).auto_lap(), "{kind:?}");
            assert_eq!(plan.with_auto_lap(true).auto_lap(), on_foot, "{kind:?}");
            assert!(
                !Plan::new(kind, false).with_auto_lap(true).auto_lap(),
                "{kind:?} without a distance"
            );
            assert_eq!(plan.kind(), kind);
            assert_eq!(Plan::from(kind), Plan::new(kind, false));
        }
        let route = Plan::new(Kind::Cardio, true);
        assert_eq!(route.channels(), Channels::HEART_RATE.and(Channels::POSITION));
        let plain = Plan::from(Kind::Cardio);
        assert!(route.typical() > plain.typical());
        assert!(route.room(1_000) < plain.room(1_000));
    }

    #[test]
    fn a_typical_workout_is_an_hour() {
        let plan = Plan::from(Kind::Cardio);
        assert_eq!(plan.typical(), plan.entries(3600));
    }

    #[test]
    fn the_room_left_is_the_room_over_the_newest_workouts_mean() {
        let plan = Plan::from(Kind::Cardio);
        let mut r = Recent::new();
        assert_eq!(r.room_left(1_000, plan), 1_000 / plan.typical(), "none kept: the typical size");
        r.push(110, 0);
        assert_eq!(plan.entries(110), 17);
        assert_eq!(r.room_left(1_000, plan), 58);
        r.push(221, 0);
        assert_eq!(
            r.room_left(1_000, plan),
            1_000 / plan.entries(166),
            "a mean of 165.5 rounded up"
        );
        assert_eq!(r.room_left(plan.entries(166) - 1, plan), 0);
        assert_eq!(r.room_left(plan.entries(166), plan), 1);
        for _ in 0..RECENT {
            r.push(55, 0);
        }
        assert_eq!(r.room_left(1_000, plan), 1_000 / plan.entries(55), "the oldest gone");
        r.push(275, 0);
        assert_eq!(
            r.room_left(1_000, plan),
            1_000 / plan.entries(110),
            "the newest kept: 55, 55, 55 and 275"
        );
        for _ in 0..RECENT {
            r.push(0, 0);
        }
        assert_eq!(r.room_left(1_000, plan), 1_000 / START_AND_STOP, "workouts of no length");
        r.push(u32::MAX, 0);
        r.push(u32::MAX, 0);
        assert_eq!(
            r.room_left(u32::MAX, plan),
            u32::MAX / plan.entries(u32::MAX.div_ceil(2)),
            "the sum does not overflow"
        );
    }

    /// The same history holds fewer workouts of a plan whose seconds take more room.
    #[test]
    fn the_room_left_sizes_the_newest_workouts_as_the_plan_records() {
        let mut r = Recent::new();
        for _ in 0..RECENT {
            r.push(3_600, 0);
        }
        let (cardio, rowing) = (Plan::from(Kind::Cardio), Plan::from(Kind::Rowing));
        assert_eq!(r.room_left(2_030, cardio), 6);
        assert_eq!(r.room_left(2_030, rowing), 0);
        assert_eq!(r.room_left(3_607 * 5, rowing), 5);
    }

    #[test]
    fn a_dropped_page_forgets_the_workouts_starting_there() {
        let plan = Plan::from(Kind::Rowing);
        let mut r = Recent::new();
        for (seconds, page) in [(100, 1), (200, 2), (300, 1), (400, 3)] {
            r.push(seconds, page);
        }
        r.forget(1);
        assert_eq!(r.room_left(3_070, plan), 10, "200 and 400 kept, in order");
        r.push(600, 4);
        r.push(800, 5);
        assert_eq!(r.room_left(5_070, plan), 10, "room for the newest again: 200, 400, 600, 800");
        r.push(1_000, 6);
        assert_eq!(r.room_left(7_070, plan), 10, "200 the oldest kept: 400, 600, 800, 1000");
        r.forget(9);
        assert_eq!(r.room_left(7_070, plan), 10, "none there");
        for page in [3, 4, 5, 6] {
            r.forget(page);
        }
        assert_eq!(r.room_left(plan.typical() * 10, plan), 10, "none kept: the typical size");
    }

    #[test]
    fn room_is_the_headroom_past_a_start_and_a_stop() {
        let hr = Channels::HEART_RATE;
        let per_quad = u32::from(hr.frames_per_quad().unwrap());
        assert_eq!(seconds_of_room(0, hr), 0);
        assert_eq!(seconds_of_room(7, hr), 0);
        assert_eq!(seconds_of_room(8, hr), per_quad);
        let page = u32::from(ENTRIES_PER_PAGE);
        assert_eq!(seconds_of_room(page, hr), (page - 7) * per_quad);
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
    fn a_mark_goes_at_its_second_or_the_next_to_sample() {
        let mut c = Cadence::new(5_000);
        assert_eq!((c.marked(5_900), c.marked(8_100)), (0, 3));
        assert_eq!(c.due(9_000), Some(3));
        assert_eq!((c.marked(8_100), c.marked(9_000), c.marked(10_500)), (4, 4, 5));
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

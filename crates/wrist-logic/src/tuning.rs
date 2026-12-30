//! The settings, each defined once: its console words, choices, default and cost.
//!
//! A sport keeps what was chosen for it and follows the default for every sport in the rest.

use wrist_workout::record::Plan;

use crate::gnss::Band;
use crate::pages::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Whether a workout records its route by GPS.
    Route,
    /// What the receiver takes the wearer to be doing.
    Movement,
    /// The signals the receiver tracks ([`Band`]).
    Band,
    /// How high above the horizon a satellite must be to be used, in degrees.
    Horizon,
    /// The weakest satellite signal used, in dB.
    Signal,
}

/// How far in a setting is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Set by the named choices at set-up ([`Mode`]), and under Advanced too.
    SetUp,
    /// Under Advanced alone.
    Advanced,
}

/// One of a setting's choices: its console word, and what the part is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub word: &'static str,
    pub value: u8,
    /// What it costs the battery; `None` while not measured.
    pub cost_ua: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct Definition {
    /// Its console word.
    pub word: &'static str,
    pub choices: &'static [Choice],
    /// The choice the watch is supplied with.
    pub supplied: u8,
    pub level: Level,
}

const fn choice(word: &'static str, value: u8) -> Choice {
    Choice { word, value, cost_ua: None }
}

/// [`Setting::Movement`]'s choices, each `$PAIR080`'s mode for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Movement {
    /// The slow movement of a run or a walk.
    #[default]
    OnFoot = 1,
    Faster = 0,
}

impl Movement {
    pub const ALL: [Self; 2] = [Self::OnFoot, Self::Faster];

    /// The one a choice's `value` is.
    #[must_use]
    pub fn of(value: u8) -> Self {
        Self::ALL.into_iter().find(|&m| m as u8 == value).unwrap_or_default()
    }
}

const ROUTE: Definition =
    Definition { word: "gps", choices: &[choice("off", 0), choice("on", 1)], supplied: 0, level: Level::SetUp };
const MOVEMENT: Definition =
    Definition { word: "movement", choices: &[choice("foot", Movement::OnFoot as u8), choice("faster", Movement::Faster as u8)], supplied: 0, level: Level::SetUp };
const BAND: Definition = Definition {
    word: "band",
    choices: &[choice(Band::Dual.name(), Band::Dual.to_u8()), choice(Band::L1.name(), Band::L1.to_u8())],
    supplied: 0,
    level: Level::Advanced,
};
const HORIZON: Definition = Definition {
    word: "horizon",
    choices: &[choice("0", 0), choice("5", 5), choice("10", 10), choice("15", 15), choice("20", 20)],
    supplied: 1,
    level: Level::Advanced,
};
const SIGNAL: Definition = Definition {
    word: "signal",
    choices: &[choice("9", 9), choice("15", 15), choice("20", 20), choice("25", 25), choice("30", 30)],
    supplied: 0,
    level: Level::Advanced,
};

impl Setting {
    pub const ALL: [Self; 5] = [Self::Route, Self::Movement, Self::Band, Self::Horizon, Self::Signal];

    #[must_use]
    pub const fn definition(self) -> &'static Definition {
        match self {
            Self::Route => &ROUTE,
            Self::Movement => &MOVEMENT,
            Self::Band => &BAND,
            Self::Horizon => &HORIZON,
            Self::Signal => &SIGNAL,
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.definition().word == word)
    }
}

impl Definition {
    #[must_use]
    pub fn parse(&self, word: &str) -> Option<u8> {
        self.choices.iter().position(|c| c.word.eq_ignore_ascii_case(word)).and_then(|at| u8::try_from(at).ok())
    }

    /// The choice `at`, or the supplied one for one it does not have.
    #[must_use]
    pub fn choice(&self, at: u8) -> Choice {
        self.choices.get(usize::from(at)).copied().unwrap_or(self.choices[usize::from(self.supplied)])
    }
}

/// What a change is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The default, for every sport that does not change it.
    Every,
    Sport(Kind),
}

impl Scope {
    /// Whether `setting` does anything for it.
    #[must_use]
    pub const fn takes(self, setting: Setting) -> bool {
        match (self, setting) {
            (Self::Every, _) => true,
            (Self::Sport(kind), Setting::Route | Setting::Movement | Setting::Band | Setting::Horizon | Setting::Signal) => kind.takes_gps(),
        }
    }
}

/// The named choices of GPS at set-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    OnFoot,
    Faster,
    /// On, with an advanced setting other than as supplied.
    Custom,
}

/// What was chosen, over the layer under it: a choice plus one, or 0 for nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Layer([u8; Setting::ALL.len()]);

impl Layer {
    fn get(self, s: Setting) -> Option<u8> {
        self.0[s as usize].checked_sub(1)
    }
}

const SPORTS: usize = Kind::ALL.len();
const LAYER_BYTES: usize = Setting::ALL.len().div_ceil(2);
/// The bytes [`Tuning::encode`] gives.
pub const BYTES: usize = (1 + SPORTS) * LAYER_BYTES;

/// Every setting, for every sport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tuning {
    every: Layer,
    sports: [Layer; SPORTS],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// GPS's next [`Mode`]: off, on foot, faster and round, or off and custom while an advanced
    /// setting is not as supplied.
    NextMode(Scope),
    /// GPS for a sport, on or off.
    ToggleRoute(Kind),
    Set(Scope, Setting, u8),
    /// One setting back to its default.
    Clear(Scope, Setting),
    /// Every setting back to its default.
    UseDefault(Scope),
}

impl Tuning {
    /// As the watch is supplied.
    pub const SUPPLIED: Self = Self { every: Layer([0; Setting::ALL.len()]), sports: [Layer([0; Setting::ALL.len()]); SPORTS] };

    fn layer(&mut self, scope: Scope) -> &mut Layer {
        match scope {
            Scope::Every => &mut self.every,
            Scope::Sport(kind) => &mut self.sports[kind as usize],
        }
    }

    /// The choice of `setting` in force for `scope`.
    #[must_use]
    pub fn choice(&self, scope: Scope, setting: Setting) -> u8 {
        let own = match scope {
            Scope::Every => None,
            Scope::Sport(kind) => self.sports[kind as usize].get(setting),
        };
        own.or(self.every.get(setting)).unwrap_or(setting.definition().supplied)
    }

    /// What `scope` would have if it changed nothing.
    #[must_use]
    pub fn default_of(&self, scope: Scope, setting: Setting) -> u8 {
        match scope {
            Scope::Every => setting.definition().supplied,
            Scope::Sport(_) => self.choice(Scope::Every, setting),
        }
    }

    /// What the part is given for `setting` in `scope`.
    #[must_use]
    pub fn value(&self, scope: Scope, setting: Setting) -> u8 {
        setting.definition().choice(self.choice(scope, setting)).value
    }

    /// The band the receiver is to track for `scope`.
    #[must_use]
    pub fn band(&self, scope: Scope) -> Band {
        Band::from_u8(self.value(scope, Setting::Band))
    }

    /// What a workout of `kind` records, on a watch with a GPS `receiver` or not.
    #[must_use]
    pub fn plan(&self, kind: Kind, receiver: bool) -> Plan {
        Plan::new(kind, receiver && self.value(Scope::Sport(kind), Setting::Route) != 0)
    }

    /// Something was chosen for `scope`, for [`Change::UseDefault`] to give up.
    #[must_use]
    pub fn differs(&self, scope: Scope) -> bool {
        let layer = match scope {
            Scope::Every => self.every,
            Scope::Sport(kind) => self.sports[kind as usize],
        };
        layer != Layer::default()
    }

    #[must_use]
    pub fn mode(&self, scope: Scope) -> Mode {
        if self.value(scope, Setting::Route) == 0 { Mode::Off } else { self.mode_on(scope) }
    }

    /// The mode with GPS on, whether it is or not.
    fn mode_on(&self, scope: Scope) -> Mode {
        let advanced = Setting::ALL.into_iter().filter(|s| s.definition().level == Level::Advanced);
        if advanced.into_iter().any(|s| self.choice(scope, s) != s.definition().supplied) {
            return Mode::Custom;
        }
        match Movement::of(self.value(scope, Setting::Movement)) {
            Movement::OnFoot => Mode::OnFoot,
            Movement::Faster => Mode::Faster,
        }
    }

    fn set(&mut self, scope: Scope, setting: Setting, choice: u8) {
        let d = setting.definition();
        if scope.takes(setting) && usize::from(choice) < d.choices.len() {
            // How the watch is supplied does not change, so choosing it is no choice.
            let kept = if scope == Scope::Every && choice == d.supplied { 0 } else { choice + 1 };
            self.layer(scope).0[setting as usize] = kept;
        }
    }

    pub fn apply(&mut self, change: Change) {
        match change {
            Change::Set(scope, setting, choice) => self.set(scope, setting, choice),
            Change::Clear(scope, setting) => self.layer(scope).0[setting as usize] = 0,
            Change::UseDefault(scope) => *self.layer(scope) = Layer::default(),
            Change::ToggleRoute(kind) => {
                let scope = Scope::Sport(kind);
                self.set_value(scope, Setting::Route, u8::from(self.value(scope, Setting::Route) == 0));
            }
            // The advanced settings are left as they are: a look at the choices loses none.
            Change::NextMode(scope) => match (self.mode(scope), self.mode_on(scope)) {
                (Mode::Off, on) => {
                    if on != Mode::Custom {
                        self.set_value(scope, Setting::Movement, Movement::OnFoot as u8);
                    }
                    self.set_value(scope, Setting::Route, 1);
                }
                (Mode::OnFoot, _) => {
                    self.set_value(scope, Setting::Movement, Movement::Faster as u8);
                    // On by the default until now: a named choice for a sport is both settings.
                    self.set_value(scope, Setting::Route, 1);
                }
                (Mode::Faster | Mode::Custom, _) => self.set_value(scope, Setting::Route, 0),
            },
        }
    }

    /// [`Tuning::set`] by what the part is given.
    fn set_value(&mut self, scope: Scope, setting: Setting, value: u8) {
        let at = setting.definition().choices.iter().position(|c| c.value == value);
        if let Some(at) = at.and_then(|at| u8::try_from(at).ok()) {
            self.set(scope, setting, at);
        }
    }

    /// Two settings a byte, a layer after another.
    #[must_use]
    pub fn encode(&self) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        let layers = core::iter::once(&self.every).chain(&self.sports);
        for (bytes, layer) in out.as_chunks_mut::<LAYER_BYTES>().0.iter_mut().zip(layers) {
            for (byte, two) in bytes.iter_mut().zip(layer.0.chunks(2)) {
                *byte = two[0] | two.get(1).map_or(0, |b| b << 4);
            }
        }
        out
    }

    /// `None` for bytes that name a choice there is not.
    #[must_use]
    pub fn decode(bytes: &[u8; BYTES]) -> Option<Self> {
        let mut out = Self::default();
        let layers = core::iter::once(&mut out.every).chain(&mut out.sports);
        for (bytes, layer) in bytes.as_chunks::<LAYER_BYTES>().0.iter().zip(layers) {
            for s in Setting::ALL {
                let at = s as usize;
                let kept = bytes[at / 2] >> (4 * (at % 2)) & 0xF;
                if usize::from(kept) > s.definition().choices.len() {
                    return None;
                }
                layer.0[at] = kept;
            }
        }
        (out.encode() == *bytes).then_some(out)
    }
}

/// The console's `set` command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// Every setting of a scope.
    List(Scope),
    /// One, with its choices.
    Show(Scope, Setting),
    Change(Change),
}

/// `[sport] [setting [choice|default] | default]`, `None` for anything else.
#[must_use]
pub fn parse(args: &str) -> Option<Asked> {
    let mut words = args.split_ascii_whitespace().peekable();
    let sport = words.peek().and_then(|w| Kind::ALL.into_iter().find(|k| k.word() == *w));
    let scope = sport.map_or(Scope::Every, |kind| {
        words.next();
        Scope::Sport(kind)
    });
    let asked = match (words.next(), words.next()) {
        (None, _) => Asked::List(scope),
        (Some("default"), None) => Asked::Change(Change::UseDefault(scope)),
        (Some(name), None) => Asked::Show(scope, Setting::parse(name).filter(|&s| scope.takes(s))?),
        (Some(name), Some(word)) => {
            let setting = Setting::parse(name).filter(|&s| scope.takes(s))?;
            Asked::Change(if word == "default" { Change::Clear(scope, setting) } else { Change::Set(scope, setting, setting.definition().parse(word)?) })
        }
    };
    words.next().is_none().then_some(asked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARDIO: Scope = Scope::Sport(Kind::Cardio);

    #[test]
    fn every_definition_holds_together() {
        for s in Setting::ALL {
            let d = s.definition();
            assert!(usize::from(d.supplied) < d.choices.len() && d.choices.len() <= crate::pages::MOST_ITEMS, "{s:?}");
            assert_eq!(Setting::parse(d.word), Some(s));
            assert!(d.word != "default" && Kind::ALL.iter().all(|k| k.word() != d.word), "{s:?} is not taken for a sport");
            for (i, c) in d.choices.iter().enumerate() {
                assert_eq!(d.parse(c.word).map(usize::from), Some(i));
                assert!(c.word != "default" && d.choices[..i].iter().all(|b| b.value != c.value), "{s:?} {}", c.word);
            }
        }
    }

    #[test]
    fn a_sport_keeps_what_was_chosen_for_it() {
        let mut t = Tuning::default();
        t.apply(Change::Set(CARDIO, Setting::Horizon, 3));
        assert!(t.differs(CARDIO) && !t.differs(Scope::Every) && !t.differs(Scope::Sport(Kind::Rowing)));
        t.apply(Change::Set(Scope::Every, Setting::Signal, 2));
        assert_eq!((t.value(CARDIO, Setting::Signal), t.value(CARDIO, Setting::Horizon)), (20, 15), "it follows what it does not change");
        t.apply(Change::Set(CARDIO, Setting::Horizon, t.default_of(CARDIO, Setting::Horizon)));
        t.apply(Change::Set(Scope::Every, Setting::Horizon, 4));
        assert_eq!(t.value(CARDIO, Setting::Horizon), 5, "chosen, though it was the default");
        t.apply(Change::UseDefault(CARDIO));
        t.apply(Change::Set(CARDIO, Setting::Signal, 200));
        t.apply(Change::Set(Scope::Sport(Kind::Rowing), Setting::Route, 1));
        assert!(!t.differs(CARDIO) && !t.differs(Scope::Sport(Kind::Rowing)), "neither a choice there is not, nor one it cannot use");
        t.apply(Change::Set(CARDIO, Setting::Signal, 0));
        t.apply(Change::UseDefault(CARDIO));
        assert_eq!((t.differs(CARDIO), t.value(CARDIO, Setting::Signal)), (false, 20));
        for s in Setting::ALL {
            t.apply(Change::Set(Scope::Every, s, s.definition().supplied));
        }
        assert!(!t.differs(Scope::Every), "as the watch is supplied");
    }

    #[test]
    fn the_named_choices_go_round_and_custom_is_what_none_of_them_is() {
        for scope in [Scope::Every, CARDIO] {
            let mut t = Tuning::default();
            let mut seen = [Mode::Custom; 4];
            for mode in &mut seen {
                *mode = t.mode(scope);
                t.apply(Change::NextMode(scope));
            }
            assert_eq!(seen, [Mode::Off, Mode::OnFoot, Mode::Faster, Mode::Off], "{scope:?}");
            t.apply(Change::UseDefault(scope));
            t.apply(Change::Set(scope, Setting::Signal, 3));
            t.apply(Change::Set(scope, Setting::Movement, 1));
            assert_eq!(t.mode(scope), Mode::Off);
            t.apply(Change::NextMode(scope));
            assert_eq!((t.mode(scope), t.value(scope, Setting::Signal)), (Mode::Custom, 25), "as it was left");
            t.apply(Change::NextMode(scope));
            assert_eq!((t.mode(scope), t.value(scope, Setting::Signal)), (Mode::Off, 25), "and off loses nothing");
            assert_eq!(t.value(scope, Setting::Movement), Movement::Faster as u8);
        }
    }

    #[test]
    fn a_named_choice_for_a_sport_holds_whatever_the_default_becomes() {
        for before in 0..3 {
            for presses in 1..=3 {
                let mut t = Tuning::default();
                for _ in 0..before {
                    t.apply(Change::NextMode(Scope::Every));
                }
                for _ in 0..presses {
                    t.apply(Change::NextMode(CARDIO));
                }
                let wanted = t.mode(CARDIO);
                for _ in 0..3 {
                    t.apply(Change::NextMode(Scope::Every));
                    assert_eq!(t.mode(CARDIO), wanted, "{before} {presses}");
                }
            }
        }
    }

    #[test]
    fn the_shortcut_turns_a_sports_route_on_and_off() {
        let mut t = Tuning::default();
        for on in [true, false] {
            t.apply(Change::ToggleRoute(Kind::Cardio));
            assert_eq!((t.plan(Kind::Cardio, true).gps(), t.plan(Kind::Cardio, false).gps()), (on, false));
        }
        t.apply(Change::Set(Scope::Every, Setting::Route, 1));
        assert!(!t.plan(Kind::Rowing, true).gps(), "a sport with no route");
        assert!(!t.plan(Kind::Cardio, true).gps(), "turned off by the wearer");
    }

    #[test]
    fn every_choice_of_every_scope_is_kept() {
        let scopes = core::iter::once(Scope::Every).chain(Kind::ALL.map(Scope::Sport));
        for scope in scopes {
            for s in Setting::ALL {
                for at in 0..u8::try_from(s.definition().choices.len()).unwrap() {
                    let mut t = Tuning::default();
                    t.apply(Change::Set(scope, s, at));
                    assert_eq!(t.choice(scope, s), if scope.takes(s) { at } else { s.definition().supplied });
                    assert_eq!(Tuning::decode(&t.encode()), Some(t));
                }
            }
        }
        assert_eq!(Tuning::decode(&[0; BYTES]), Some(Tuning::default()));
        assert_eq!(Tuning::decode(&[0xFF; BYTES]), None);
    }

    #[test]
    fn a_sport_tracks_its_own_band_or_the_default() {
        let mut t = Tuning::default();
        assert_eq!((t.band(CARDIO), t.band(Scope::Every)), (Band::Dual, Band::Dual));
        for (ask, every, cardio) in [("band l1", Band::L1, Band::L1), ("cardio band L1+L5", Band::L1, Band::Dual), ("cardio band default", Band::L1, Band::L1)] {
            let Some(Asked::Change(change)) = parse(ask) else { panic!("{ask}") };
            t.apply(change);
            assert_eq!((t.band(Scope::Every), t.band(CARDIO)), (every, cardio), "{ask}");
            assert_eq!(Tuning::decode(&t.encode()), Some(t), "{ask}");
        }
    }

    #[test]
    fn the_console_reaches_every_setting_by_its_definition() {
        assert_eq!(parse(""), Some(Asked::List(Scope::Every)));
        assert_eq!(parse(" cardio"), Some(Asked::List(CARDIO)));
        assert_eq!(parse("cardio default"), Some(Asked::Change(Change::UseDefault(CARDIO))));
        for s in Setting::ALL {
            let d = s.definition();
            assert_eq!(parse(d.word), Some(Asked::Show(Scope::Every, s)));
            assert_eq!(parse(&std::format!("cardio {} default", d.word)), Some(Asked::Change(Change::Clear(CARDIO, s))));
            for (at, c) in (0..).zip(d.choices) {
                assert_eq!(parse(&std::format!("cardio {} {}", d.word, c.word)), Some(Asked::Change(Change::Set(CARDIO, s, at))));
            }
        }
        for no in ["golf", "gps maybe", "cardio gps on now", "signal 10", "gps cardio", "rowing gps on", "rowing gps"] {
            assert_eq!(parse(no), None, "{no}");
        }
    }
}

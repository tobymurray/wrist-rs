//! The settings, each defined once: its console words, choices, default and cost.
//!
//! A sport keeps what was chosen for it and follows the default for every sport in the rest.

use wrist_workout::record::Plan;

use crate::app::ScreenId;
use crate::gnss::Band;
use crate::pages::Kind;
use crate::screens::{self, Arrange, Chosen, Screens};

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
    /// Whether a workout marks a lap by itself each [`crate::workout::AUTO_LAP_M`].
    AutoLap,
    /// The wearer's highest heart rate, for [`crate::workout::zone`].
    MaxHeart,
    /// Which face the watch wears.
    Face,
    /// What the screens are written on.
    Ground,
    /// The places' colours.
    Colours,
    /// Fewer and larger lines.
    Text,
}

/// How far in a setting is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Set without Advanced: by the named choices at set-up ([`Mode`]), or as a row of its own.
    SetUp,
    /// Under Advanced alone.
    Advanced,
}

/// One of a setting's choices: its console word, and what the part is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub word: &'static str,
    pub value: u8,
    /// What it costs the battery, 0 for one that powers nothing more; `None` while not measured.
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

const fn free(word: &'static str, value: u8) -> Choice {
    Choice { word, value, cost_ua: Some(0) }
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

const AUTO_LAP: Definition =
    Definition { word: "auto-lap", choices: &[free("off", 0), free("on", 1)], supplied: 0, level: Level::SetUp };

const MAX_HEART: Definition = Definition {
    word: "max-heart",
    choices: &[
        free("150", 150),
        free("155", 155),
        free("160", 160),
        free("165", 165),
        free("170", 170),
        free("175", 175),
        free("180", 180),
        free("185", 185),
        free("190", 190),
        free("195", 195),
        free("200", 200),
        free("205", 205),
        free("210", 210),
        free("215", 215),
        free("220", 220),
    ],
    supplied: 8,
    level: Level::SetUp,
};

/// The faces there are, [`Setting::Face`]'s choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Worn {
    #[default]
    Rail,
    Horizon,
    Swiss,
}

impl Worn {
    pub const ALL: [Self; 3] = [Self::Rail, Self::Horizon, Self::Swiss];

    /// The one a choice's `value` is.
    #[must_use]
    pub fn of(value: u8) -> Self {
        Self::ALL.into_iter().find(|&w| w as u8 == value).unwrap_or_default()
    }
}

/// [`Setting::Ground`]'s choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ground {
    #[default]
    Dark,
    White,
}

impl Ground {
    pub const ALL: [Self; 2] = [Self::Dark, Self::White];

    /// The one a choice's `value` is.
    #[must_use]
    pub fn of(value: u8) -> Self {
        Self::ALL.into_iter().find(|&g| g as u8 == value).unwrap_or_default()
    }
}

/// [`Setting::Colours`]' choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colours {
    #[default]
    Coral,
    Distinct,
}

impl Colours {
    pub const ALL: [Self; 2] = [Self::Coral, Self::Distinct];

    /// The one a choice's `value` is.
    #[must_use]
    pub fn of(value: u8) -> Self {
        Self::ALL.into_iter().find(|&c| c as u8 == value).unwrap_or_default()
    }
}

/// [`Setting::Text`]'s choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextSize {
    #[default]
    Normal,
    Large,
}

impl TextSize {
    pub const ALL: [Self; 2] = [Self::Normal, Self::Large];

    /// The one a choice's `value` is.
    #[must_use]
    pub fn of(value: u8) -> Self {
        Self::ALL.into_iter().find(|&t| t as u8 == value).unwrap_or_default()
    }
}

/// One that changes only what is on the glass.
const fn look(word: &'static str, choices: &'static [Choice]) -> Definition {
    Definition { word, choices, supplied: 0, level: Level::SetUp }
}

const FACE: Definition = look("face", &[free("rail", Worn::Rail as u8), free("horizon", Worn::Horizon as u8), free("swiss", Worn::Swiss as u8)]);
const GROUND: Definition = look("ground", &[free("dark", Ground::Dark as u8), free("white", Ground::White as u8)]);
const COLOURS: Definition = look("colours", &[free("coral", Colours::Coral as u8), free("distinct", Colours::Distinct as u8)]);
const TEXT: Definition = look("text", &[free("normal", TextSize::Normal as u8), free("large", TextSize::Large as u8)]);

impl Setting {
    pub const ALL: [Self; 11] =
        [Self::Route, Self::Movement, Self::Band, Self::Horizon, Self::Signal, Self::AutoLap, Self::MaxHeart, Self::Face, Self::Ground, Self::Colours, Self::Text];
    /// The receiver's.
    pub const GPS: [Self; 5] = [Self::Route, Self::Movement, Self::Band, Self::Horizon, Self::Signal];
    /// Those a sport may have its own of.
    pub const SPORT: [Self; 6] = [Self::Route, Self::Movement, Self::Band, Self::Horizon, Self::Signal, Self::AutoLap];
    /// How the watch looks.
    pub const LOOK: [Self; 4] = [Self::Face, Self::Ground, Self::Colours, Self::Text];

    #[must_use]
    pub const fn definition(self) -> &'static Definition {
        match self {
            Self::Route => &ROUTE,
            Self::Movement => &MOVEMENT,
            Self::Band => &BAND,
            Self::Horizon => &HORIZON,
            Self::Signal => &SIGNAL,
            Self::AutoLap => &AUTO_LAP,
            Self::MaxHeart => &MAX_HEART,
            Self::Face => &FACE,
            Self::Ground => &GROUND,
            Self::Colours => &COLOURS,
            Self::Text => &TEXT,
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.definition().word == word)
    }

    /// Whether it does nothing on a watch without the GPS receiver.
    #[must_use]
    pub const fn needs_receiver(self) -> bool {
        match self {
            Self::Route | Self::Movement | Self::Band | Self::Horizon | Self::Signal | Self::AutoLap => true,
            Self::MaxHeart | Self::Face | Self::Ground | Self::Colours | Self::Text => false,
        }
    }

    /// Two choices that cost the battery nothing: its row changes from one to the other, with no
    /// page of its own.
    #[must_use]
    pub fn switches(self) -> bool {
        let d = self.definition();
        d.choices.len() == 2 && d.free()
    }
}

impl Definition {
    #[must_use]
    pub fn parse(&self, word: &str) -> Option<u8> {
        self.choices.iter().position(|c| c.word.eq_ignore_ascii_case(word)).and_then(|at| u8::try_from(at).ok())
    }

    /// Whether no choice costs the battery anything.
    #[must_use]
    pub fn free(&self) -> bool {
        self.choices.iter().all(|c| c.cost_ua == Some(0))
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
            (Self::Sport(kind), Setting::AutoLap) => kind.takes_auto_lap(),
            (Self::Sport(_), _) => false,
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
/// The bytes [`Tuning::encode`] gives.
pub const BYTES: usize = KEPT + screens::BYTES;
/// Of those, the settings': a sport keeps only [`Setting::SPORT`].
const KEPT: usize = (Setting::ALL.len() + SPORTS * Setting::SPORT.len()).div_ceil(2);
// A sport's are numbered first, as `Tuning::place` has them.
const _: () = {
    let mut at = 0;
    while at < Setting::SPORT.len() {
        assert!((Setting::SPORT[at] as usize) < Setting::SPORT.len());
        at += 1;
    }
};

/// Every setting and each sport's screens, as the wearer has them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tuning {
    every: Layer,
    sports: [Layer; SPORTS],
    screens: Screens,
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
    /// The receiver's settings back to their defaults.
    UseDefault(Scope),
    /// One of a sport's screens shown, hidden or moved.
    Arrange(Kind, ScreenId, Arrange),
    /// Those named, in their order.
    Screens(Kind, Chosen),
    /// A sport's screens as it is supplied.
    OwnScreens(Kind),
}

impl Tuning {
    /// The face worn.
    #[must_use]
    pub fn face(&self) -> Worn {
        Worn::of(self.value(Scope::Every, Setting::Face))
    }

    #[must_use]
    pub fn ground(&self) -> Ground {
        Ground::of(self.value(Scope::Every, Setting::Ground))
    }

    #[must_use]
    pub fn colours(&self) -> Colours {
        Colours::of(self.value(Scope::Every, Setting::Colours))
    }

    #[must_use]
    pub fn text(&self) -> TextSize {
        TextSize::of(self.value(Scope::Every, Setting::Text))
    }

    /// As the watch is supplied.
    pub const SUPPLIED: Self = Self { every: Layer([0; Setting::ALL.len()]), sports: [Layer([0; Setting::ALL.len()]); SPORTS], screens: Screens::SUPPLIED };

    fn layer(&mut self, scope: Scope) -> &mut Layer {
        match scope {
            Scope::Every => &mut self.every,
            Scope::Sport(kind) => &mut self.sports[kind as usize],
        }
    }

    #[must_use]
    pub const fn screens(&self) -> &Screens {
        &self.screens
    }

    /// The choice of `setting` in force for `scope`.
    #[must_use]
    pub fn choice(&self, scope: Scope, setting: Setting) -> u8 {
        let kept = match scope {
            Scope::Every => self.every.get(setting),
            Scope::Sport(kind) => self.sports[kind as usize].get(setting),
        };
        kept.unwrap_or_else(|| self.default_of(scope, setting))
    }

    /// What `scope` would have if it changed nothing.
    #[must_use]
    pub fn default_of(&self, scope: Scope, setting: Setting) -> u8 {
        match scope {
            Scope::Every => setting.definition().supplied,
            Scope::Sport(kind) if setting == Setting::Route && kind.wants_gps() => 1,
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
        let on = |setting| self.value(Scope::Sport(kind), setting) != 0;
        Plan::new(kind, receiver && on(Setting::Route)).with_auto_lap(on(Setting::AutoLap))
    }

    /// Something was chosen for `scope`, for [`Change::UseDefault`] to give up.
    #[must_use]
    pub fn differs(&self, scope: Scope) -> bool {
        let layer = match scope {
            Scope::Every => self.every,
            Scope::Sport(kind) => self.sports[kind as usize],
        };
        Setting::GPS.into_iter().any(|s| layer.get(s).is_some())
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
            // Choosing a default that never changes is no choice; one that follows the others' is kept.
            let fixed = match scope {
                Scope::Every => true,
                Scope::Sport(kind) => setting == Setting::Route && kind.wants_gps(),
            };
            let kept = if fixed && choice == self.default_of(scope, setting) { 0 } else { choice + 1 };
            self.layer(scope).0[setting as usize] = kept;
        }
    }

    pub fn apply(&mut self, change: Change) {
        match change {
            Change::Set(scope, setting, choice) => self.set(scope, setting, choice),
            Change::Clear(scope, setting) => self.layer(scope).0[setting as usize] = 0,
            Change::Arrange(kind, id, how) => self.screens.arrange(kind, id, how),
            Change::Screens(kind, ids) => self.screens.set(kind, ids.ids()),
            Change::OwnScreens(kind) => self.screens.set(kind, &[]),
            Change::UseDefault(scope) => Setting::GPS.into_iter().for_each(|s| self.layer(scope).0[s as usize] = 0),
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
                (mode @ (Mode::Faster | Mode::Custom), _) => {
                    // Else a sport that wants GPS would still take it from here.
                    if mode == Mode::Faster && scope == Scope::Every {
                        self.set_value(scope, Setting::Movement, Movement::OnFoot as u8);
                    }
                    self.set_value(scope, Setting::Route, 0);
                }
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

    /// Each scope with each setting it can have of its own, in the order they are kept.
    fn kept() -> impl Iterator<Item = (Scope, Setting)> {
        let every = Setting::ALL.into_iter().map(|s| (Scope::Every, s));
        every.chain(Kind::ALL.into_iter().flat_map(|kind| Setting::SPORT.into_iter().map(move |s| (Scope::Sport(kind), s))))
    }

    /// Where a record keeps `s` for `scope`, in half bytes: by their numbers, whatever order the
    /// pages list them in.
    const fn place(scope: Scope, s: Setting) -> usize {
        match scope {
            Scope::Every => s as usize,
            Scope::Sport(kind) => Setting::ALL.len() + kind as usize * Setting::SPORT.len() + s as usize,
        }
    }

    /// Two settings a byte, a layer after another, then the screens.
    #[must_use]
    pub fn encode(&self) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        for (scope, s) in Self::kept() {
            let at = Self::place(scope, s);
            let layer = match scope {
                Scope::Every => &self.every,
                Scope::Sport(kind) => &self.sports[kind as usize],
            };
            out[at / 2] |= layer.0[s as usize] << (4 * (at % 2));
        }
        out[KEPT..].copy_from_slice(&self.screens.encode());
        out
    }

    /// `None` for bytes that name a choice there is not. The screens are never why.
    #[must_use]
    pub fn decode(bytes: &[u8; BYTES]) -> Option<Self> {
        let mut out = Self { screens: Screens::decode(bytes[KEPT..].try_into().ok()?), ..Self::default() };
        for (scope, s) in Self::kept() {
            let at = Self::place(scope, s);
            let kept = bytes[at / 2] >> (4 * (at % 2)) & 0xF;
            if usize::from(kept) > s.definition().choices.len() {
                return None;
            }
            out.layer(scope).0[s as usize] = kept;
        }
        (out.encode()[..KEPT] == bytes[..KEPT]).then_some(out)
    }
}

/// The console's `set` command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// Every setting of a scope.
    List(Scope),
    /// One, with its choices.
    Show(Scope, Setting),
    /// A sport's screens.
    Screens(Kind),
    Change(Change),
}

/// `<sport> screens [<screen>...|default]`, or
/// `[sport] [setting [choice|default] | default]`, `None` for anything else.
#[must_use]
pub fn parse(args: &str) -> Option<Asked> {
    let mut words = args.split_ascii_whitespace().peekable();
    let sport = words.peek().and_then(|w| Kind::ALL.into_iter().find(|k| k.word() == *w));
    let scope = sport.map_or(Scope::Every, |kind| {
        words.next();
        Scope::Sport(kind)
    });
    if let Some(kind) = sport.filter(|_| words.peek() == Some(&"screens")) {
        words.next();
        return match words.peek() {
            None => Some(Asked::Screens(kind)),
            Some(&"default") => words.nth(1).is_none().then_some(Asked::Change(Change::OwnScreens(kind))),
            Some(_) => Chosen::named(kind, words).map(|ids| Asked::Change(Change::Screens(kind, ids))),
        };
    }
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
    use crate::workout::HEART;

    const CARDIO: Scope = Scope::Sport(Kind::Cardio);

    #[test]
    fn each_choice_of_face_is_another() {
        assert!(Setting::Face.definition().choices.iter().map(|c| Worn::of(c.value)).eq(Worn::ALL));
    }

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

    /// A run's GPS turned off and on again leaves nothing to reset. A choice that every sport's would
    /// otherwise change does, though it is the same for now.
    #[test]
    fn a_reset_gives_up_whatever_the_sport_would_keep() {
        let run = Scope::Sport(Kind::Running);
        let mut t = Tuning::default();
        t.apply(Change::ToggleRoute(Kind::Running));
        assert!(t.differs(run));
        t.apply(Change::ToggleRoute(Kind::Running));
        assert!(!t.differs(run));
        for _ in 0..3 {
            t.apply(Change::NextMode(run));
        }
        assert_eq!((t.mode(run), t.differs(run)), (Tuning::default().mode(run), true));
        t.apply(Change::ToggleRoute(Kind::Cardio));
        t.apply(Change::ToggleRoute(Kind::Cardio));
        assert!(t.differs(CARDIO), "off, whatever the others are");
        t.apply(Change::UseDefault(CARDIO));
        t.apply(Change::UseDefault(run));
        assert_eq!(t, Tuning::default());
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

    /// A run takes the shared choices its own page does not change, though the shared GPS is off.
    #[test]
    fn a_look_round_the_named_choices_ends_where_it_began() {
        let mut t = Tuning::SUPPLIED;
        for _ in 0..3 {
            t.apply(Change::NextMode(Scope::Every));
        }
        assert_eq!(t, Tuning::SUPPLIED);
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
    fn a_sports_screens_are_named_on_the_console() {
        use crate::workout::{LAP, RUN};
        let run = Kind::Running;
        assert_eq!(parse("run screens"), Some(Asked::Screens(run)));
        assert_eq!(parse("run screens default"), Some(Asked::Change(Change::OwnScreens(run))));
        let Some(Asked::Change(change)) = parse("run screens lap heart pace") else { panic!("a list") };
        let mut t = Tuning::default();
        t.apply(change);
        assert_eq!(t.screens().shown(run), [LAP, HEART, RUN]);
        for bad in ["screens", "run screens lap lap", "run screens hop", "squash screens route", "run screens default lap", "run screens lap default"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_sport_has_of_its_own_only_what_it_does_something_with() {
        for kind in Kind::ALL {
            for s in Setting::ALL {
                let does = if s == Setting::AutoLap { kind.takes_auto_lap() } else { kind.takes_gps() && Setting::GPS.contains(&s) };
                assert_eq!(Scope::Sport(kind).takes(s), does, "{kind:?} {s:?}");
            }
        }
        assert!(Setting::ALL.into_iter().all(|s| Scope::Sport(Kind::Running).takes(s) == Setting::SPORT.contains(&s)));
    }

    #[test]
    fn a_sport_laps_itself_only_when_told_to() {
        let laps = |t: &Tuning| Kind::ALL.into_iter().filter(|&k| t.plan(k, true).auto_lap()).collect::<std::vec::Vec<_>>();
        let mut t = Tuning::default();
        let steps: [(&str, &[Kind]); 6] = [
            ("auto-lap off", &[]),
            ("run auto-lap on", &[Kind::Running]),
            ("auto-lap on", &[Kind::Running, Kind::Walking]),
            ("run auto-lap off", &[Kind::Walking]),
            ("run auto-lap default", &[Kind::Running, Kind::Walking]),
            ("auto-lap default", &[]),
        ];
        assert_eq!(laps(&t), []);
        for (ask, lapping) in steps {
            let Some(Asked::Change(change)) = parse(ask) else { panic!("{ask}") };
            t.apply(change);
            assert_eq!(laps(&t), lapping, "{ask}");
            assert_eq!(Tuning::decode(&t.encode()), Some(t), "{ask}");
        }
        assert_eq!(t, Tuning::default());
        for no in ["cardio auto-lap on", "row auto-lap", "run auto-lap maybe"] {
            assert_eq!(parse(no), None, "{no}");
        }
    }

    #[test]
    fn a_reset_of_gps_leaves_a_sports_own_laps() {
        let run = Scope::Sport(Kind::Running);
        let mut t = Tuning::default();
        t.apply(Change::Set(run, Setting::AutoLap, 1));
        assert_eq!((t.differs(run), t.mode(run)), (false, Mode::OnFoot));
        t.apply(Change::UseDefault(run));
        assert!(t.plan(Kind::Running, true).auto_lap());
    }

    #[test]
    fn a_sports_screens_are_kept_with_the_settings_and_given_up_apart() {
        let run = Scope::Sport(Kind::Running);
        let mut t = Tuning::default();
        t.apply(Change::Set(run, Setting::Signal, 2));
        t.apply(Change::Arrange(Kind::Running, HEART, Arrange::Hide));
        assert_eq!(Tuning::decode(&t.encode()), Some(t));
        t.apply(Change::UseDefault(run));
        assert_eq!((t.differs(run), t.screens().place(Kind::Running, HEART)), (false, None));
        t.apply(Change::OwnScreens(Kind::Running));
        assert_eq!(t, Tuning::default());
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
    fn a_run_records_its_route_unless_told_not_to() {
        let (mut t, run) = (Tuning::default(), Scope::Sport(Kind::Running));
        assert!(t.plan(Kind::Running, true).gps() && !t.plan(Kind::Running, false).gps() && !t.plan(Kind::Cardio, true).gps());
        t.apply(Change::Set(Scope::Every, Setting::Movement, 1));
        assert_eq!((t.mode(run), t.differs(run)), (Mode::Faster, false), "and follows the rest");
        t.apply(Change::ToggleRoute(Kind::Running));
        assert!(!t.plan(Kind::Running, true).gps());
        t.apply(Change::UseDefault(run));
        assert!(t.plan(Kind::Running, true).gps());
    }

    /// The highest heart rate is no part of GPS, whose defaults leave it.
    #[test]
    fn the_highest_heart_rate_is_the_wearers_alone() {
        let mut t = Tuning::default();
        assert_eq!(t.value(Scope::Every, Setting::MaxHeart), 190);
        t.apply(Change::Set(Scope::Every, Setting::MaxHeart, 5));
        assert_eq!((t.differs(Scope::Every), t.mode(Scope::Every)), (false, Mode::Off));
        t.apply(Change::UseDefault(Scope::Every));
        assert_eq!(t.value(Scope::Every, Setting::MaxHeart), 175);
        t.apply(Change::Clear(Scope::Every, Setting::MaxHeart));
        assert_eq!(t, Tuning::default());
    }

    #[test]
    fn the_console_reaches_every_setting_by_its_definition() {
        assert_eq!(parse(""), Some(Asked::List(Scope::Every)));
        assert_eq!(parse(" cardio"), Some(Asked::List(CARDIO)));
        assert_eq!(parse("cardio default"), Some(Asked::Change(Change::UseDefault(CARDIO))));
        for s in Setting::ALL {
            let d = s.definition();
            assert_eq!(parse(d.word), Some(Asked::Show(Scope::Every, s)));
            if !CARDIO.takes(s) {
                assert_eq!(parse(&std::format!("cardio {}", d.word)), None, "the wearer's, whatever they do");
                continue;
            }
            assert_eq!(parse(&std::format!("cardio {} default", d.word)), Some(Asked::Change(Change::Clear(CARDIO, s))));
            for (at, c) in (0..).zip(d.choices) {
                assert_eq!(parse(&std::format!("cardio {} {}", d.word, c.word)), Some(Asked::Change(Change::Set(CARDIO, s, at))));
            }
        }
        for no in ["golf", "gps maybe", "cardio gps on now", "signal 10", "gps cardio", "row gps on", "row gps"] {
            assert_eq!(parse(no), None, "{no}");
        }
    }
}

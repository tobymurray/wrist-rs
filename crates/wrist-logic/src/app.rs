//! What an activity, a utility or an app brings once it is open: its screens, what the buttons do
//! on each, and its menu.

use crate::pages::{LogicalButton, Press};
use crate::path::Path;
pub use crate::path::MOST_DEEP;

/// A screen of an app, by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenId(pub u16);

/// A press an app may give a meaning to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Select,
    Back,
    HeldSelect,
}

impl Key {
    pub const ALL: [Self; 5] = [Self::Up, Self::Down, Self::Select, Self::Back, Self::HeldSelect];

    /// `None` for a hold that is the watch's.
    #[must_use]
    pub const fn of(press: Press) -> Option<Self> {
        match (press.button, press.long) {
            (LogicalButton::Up, false) => Some(Self::Up),
            (LogicalButton::Down, false) => Some(Self::Down),
            (LogicalButton::Select, false) => Some(Self::Select),
            (LogicalButton::Back, false) => Some(Self::Back),
            (LogicalButton::Select, true) => Some(Self::HeldSelect),
            (LogicalButton::Up | LogicalButton::Down | LogicalButton::Back, true) => None,
        }
    }

    /// What a key does where the app does not say.
    const fn usual(self) -> Go {
        match self {
            Self::Up => Go::Previous,
            Self::Down => Go::Next,
            Self::Select => Go::Menu,
            Self::Back => Go::Back,
            Self::HeldSelect => Go::Nowhere,
        }
    }
}

/// A move within an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Nowhere,
    /// Round the screens shown, in order.
    Previous,
    Next,
    /// To any screen the app has, in the order or not, such as a navigation screen of its own.
    /// [`Go::Back`] returns from it.
    To(ScreenId),
    /// Open the menu.
    Menu,
    /// Back one step: from a screen opened by [`Go::To`], else out of the app.
    Back,
    /// Back to where the app was opened from, however deep.
    Leave,
}

/// What a key or a row of the menu does in an app whose own commands are `C`; a row closes the
/// menu first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does<C> {
    Go(Go),
    /// The app's own, which it may answer with a move ([`Visit::go`]).
    Do(C),
}

/// The most screens of an app's order asked for.
pub const MOST_SCREENS: usize = 32;

/// The most rows of a menu asked for.
pub const MOST_ROWS: usize = 32;

/// How long an open menu waits for a press before it closes, so that a stray press later picks
/// nothing.
pub const MENU_WAITS_MS: u64 = 10_000;

/// An activity, a utility or an app, answering as things stand now.
pub trait App {
    type Command: Copy + PartialEq;

    /// Whether it has `screen` now.
    fn has(&self, screen: ScreenId) -> bool;

    /// The screen `at` of those Up and Down go round, `None` past the last; one it does not have
    /// now, or has named already, is passed over.
    fn order(&self, at: usize) -> Option<ScreenId>;

    /// What `key` does on `screen`, `None` for the usual.
    fn key(&self, screen: ScreenId, key: Key) -> Option<Does<Self::Command>> {
        let _ = (screen, key);
        None
    }

    /// The menu's row `at` on `screen`, `None` past the last. No two of them are the same.
    fn row(&self, screen: ScreenId, at: usize) -> Option<Does<Self::Command>> {
        let _ = (screen, at);
        None
    }
}

/// A screen of a [`Table`] and the keys it changes.
#[derive(Clone, Copy, Debug)]
pub struct Screen<'a, C> {
    pub id: ScreenId,
    pub keys: &'a [(Key, Does<C>)],
}

impl<C> Screen<'_, C> {
    /// A screen with the usual keys.
    #[must_use]
    pub const fn new(id: ScreenId) -> Self {
        Self { id, keys: &[] }
    }
}

/// An app whose navigation never changes, or the unchanging part of one that defers to it.
#[derive(Clone, Copy, Debug)]
pub struct Table<'a, C> {
    pub screens: &'a [Screen<'a, C>],
    /// The screens Up and Down go round, `None` for all of them as listed.
    pub order: Option<&'a [ScreenId]>,
    /// The keys it changes on every screen that does not change them itself.
    pub keys: &'a [(Key, Does<C>)],
    pub menu: &'a [Does<C>],
}

impl<'a, C> Table<'a, C> {
    /// Screens to scroll through, the usual keys and no menu.
    #[must_use]
    pub const fn scrolling(screens: &'a [Screen<'a, C>]) -> Self {
        Self { screens, order: None, keys: &[], menu: &[] }
    }
}

impl<C: Copy + PartialEq> App for Table<'_, C> {
    type Command = C;

    fn has(&self, screen: ScreenId) -> bool {
        self.screens.iter().any(|s| s.id == screen)
    }

    fn order(&self, at: usize) -> Option<ScreenId> {
        match self.order {
            Some(order) => order.get(at).copied(),
            None => self.screens.get(at).map(|s| s.id),
        }
    }

    fn key(&self, screen: ScreenId, key: Key) -> Option<Does<C>> {
        let own = self.screens.iter().find(|s| s.id == screen).map_or(&[][..], |s| s.keys);
        own.iter().chain(self.keys).find(|(k, _)| *k == key).map(|&(_, does)| does)
    }

    fn row(&self, _: ScreenId, at: usize) -> Option<Does<C>> {
        self.menu.get(at).copied()
    }
}

/// The screens Up and Down go round: `app`'s order without those it does not have now, each once.
pub fn shown<A: App>(app: &A) -> impl Iterator<Item = ScreenId> + '_ {
    let order = || (0..MOST_SCREENS).map_while(|at| app.order(at));
    order().enumerate().filter(move |&(at, id)| app.has(id) && !order().take(at).any(|before| before == id)).map(|(_, id)| id)
}

/// What a key does now, menu and all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now<C> {
    Does(Does<C>),
    PreviousRow,
    NextRow,
    PickRow,
    CloseMenu,
}

/// What a press came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Came<C> {
    Nothing,
    /// Another screen or row, or the menu opened or closed.
    Moved,
    /// Out of the app; the screen is still remembered.
    Left,
    /// For the app to do, and then [`Visit::go`] where it answers.
    Do(C),
}

/// What is up in an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Up {
    pub screen: ScreenId,
    /// Its place among the screens Up and Down go round, from 0, and how many; `None` for one
    /// opened by [`Go::To`].
    pub place: Option<(usize, usize)>,
    /// The row marked, while the menu is open.
    pub row: Option<usize>,
}

/// An open menu: the screen it is for, the row marked, and when it was last pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Menu<C> {
    screen: ScreenId,
    row: Does<C>,
    pressed_ms: u64,
}

/// Where the wearer is in an app: screens and the marked row are remembered as what they are and
/// not by their place, so an app that changes does not put another under the wearer's finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Visit<C> {
    /// The one last up of those Up and Down go round.
    screen: Option<ScreenId>,
    /// Those opened over it, the latest last.
    over: Path<ScreenId>,
    menu: Option<Menu<C>>,
}

impl<C: Copy + PartialEq> Default for Visit<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Copy + PartialEq> Visit<C> {
    #[must_use]
    pub const fn new() -> Self {
        Self { screen: None, over: Path::new(), menu: None }
    }

    /// What is up of `app` at `now_ms`: a screen it no longer has gives way to the one under it,
    /// and at the bottom to the first. The menu is closed once its screen or the row marked has
    /// gone, or [`MENU_WAITS_MS`] after its last press. `None` for an app with no screen.
    #[must_use]
    pub fn up<A: App<Command = C>>(&self, app: &A, now_ms: u64) -> Option<Up> {
        let (screen, place) = if let Some(id) = self.over.latest_first().find(|&id| app.has(id)) {
            (id, None)
        } else {
            let at = shown(app).position(|id| Some(id) == self.screen).unwrap_or(0);
            (shown(app).nth(at)?, Some((at, shown(app).count())))
        };
        let open = self.menu.filter(|menu| menu.screen == screen && now_ms < menu.pressed_ms.saturating_add(MENU_WAITS_MS));
        let row = open.and_then(|menu| Self::rows(app, screen, place).position(|row| row == menu.row));
        Some(Up { screen, place, row })
    }

    /// The menu's rows on `screen`. Where no key and no row moves on, the way to the
    /// next screen is added.
    fn rows<A: App<Command = C>>(app: &A, screen: ScreenId, place: Option<(usize, usize)>) -> impl Iterator<Item = Does<C>> + use<'_, A, C> {
        let own = move || (0..MOST_ROWS).map_while(move |at| app.row(screen, at));
        let moves = |go: Go| matches!(go, Go::Previous | Go::Next | Go::To(_));
        let stuck = place.is_some_and(|(_, of)| of > 1)
            && !Key::ALL.into_iter().any(|key| matches!(Self::does(app, screen, key), Does::Go(go) if moves(go)))
            && !own().any(|row| matches!(row, Does::Go(go) if moves(go)));
        own().chain(stuck.then_some(Does::Go(Go::Next)))
    }

    fn does<A: App<Command = C>>(app: &A, screen: ScreenId, key: Key) -> Does<C> {
        app.key(screen, key).unwrap_or(Does::Go(key.usual()))
    }

    /// The menu's rows on the screen up, whether it is open or not.
    pub fn menu<'a, A: App<Command = C>>(&self, app: &'a A, now_ms: u64) -> impl Iterator<Item = Does<C>> + use<'a, A, C> {
        self.up(app, now_ms).into_iter().flat_map(move |up| Self::rows(app, up.screen, up.place))
    }

    /// What `key` does at `now_ms`; `None` for an app with no screen.
    #[must_use]
    pub fn now<A: App<Command = C>>(&self, app: &A, key: Key, now_ms: u64) -> Option<Now<C>> {
        let up = self.up(app, now_ms)?;
        if up.row.is_some() {
            return Some(match key {
                Key::Up => Now::PreviousRow,
                Key::Down => Now::NextRow,
                Key::Select => Now::PickRow,
                Key::Back => Now::CloseMenu,
                Key::HeldSelect => Now::Does(Does::Go(Go::Nowhere)),
            });
        }
        let does = Self::does(app, up.screen, key);
        let idle = match does {
            Does::Go(Go::Menu) => self.menu(app, now_ms).next().is_none(),
            Does::Go(Go::Previous | Go::Next) => up.place.is_none_or(|(_, of)| of == 1),
            Does::Go(Go::To(id)) => !app.has(id),
            _ => false,
        };
        Some(Now::Does(if idle { Does::Go(Go::Nowhere) } else { does }))
    }

    /// `key` pressed at `now_ms`.
    pub fn press<A: App<Command = C>>(&mut self, app: &A, key: Key, now_ms: u64) -> Came<C> {
        let (Some(up), Some(now)) = (self.up(app, now_ms), self.now(app, key, now_ms)) else { return Came::Nothing };
        let row = up.row.unwrap_or(0);
        let rows = self.menu(app, now_ms).count().max(1);
        match now {
            Now::Does(Does::Do(command)) => return Came::Do(command),
            Now::Does(Does::Go(go)) => return self.go(app, go, now_ms),
            Now::NextRow => self.mark(app, up, (row + 1) % rows, now_ms),
            Now::PreviousRow => self.mark(app, up, (row + rows - 1) % rows, now_ms),
            Now::CloseMenu => self.menu = None,
            Now::PickRow => {
                let picked = self.menu(app, now_ms).nth(row);
                self.menu = None;
                match picked {
                    Some(Does::Do(command)) => return Came::Do(command),
                    Some(Does::Go(go)) => {
                        if let Came::Left = self.go(app, go, now_ms) {
                            return Came::Left;
                        }
                    }
                    None => {}
                }
            }
        }
        Came::Moved
    }

    /// The menu of the screen up, open on its row `at`.
    fn mark<A: App<Command = C>>(&mut self, app: &A, up: Up, at: usize, now_ms: u64) {
        self.menu = Self::rows(app, up.screen, up.place).nth(at).map(|row| Menu { screen: up.screen, row, pressed_ms: now_ms });
    }

    /// Makes a move at `now_ms`, for a key or for the app's answer to a command.
    pub fn go<A: App<Command = C>>(&mut self, app: &A, go: Go, now_ms: u64) -> Came<C> {
        let Some(up) = self.up(app, now_ms) else { return Came::Nothing };
        match (go, up.place) {
            (Go::Nowhere, _) | (Go::Previous | Go::Next, None) => return Came::Nothing,
            (Go::Next, Some((at, of))) => self.turn(shown(app).nth((at + 1) % of)),
            (Go::Previous, Some((at, of))) => self.turn(shown(app).nth((at + of - 1) % of)),
            (Go::To(id), _) => return self.open(app, id, up),
            (Go::Menu, _) => {
                self.mark(app, up, 0, now_ms);
                if self.menu.is_none() {
                    return Came::Nothing;
                }
            }
            (Go::Back, None) => self.close(up.screen),
            (Go::Back, Some(_)) | (Go::Leave, _) => {
                *self = Self { screen: self.screen, ..Self::new() };
                return Came::Left;
            }
        }
        Came::Moved
    }

    fn turn(&mut self, to: Option<ScreenId>) {
        (self.screen, self.menu) = (to, None);
    }

    /// `id` over what is up; one already open is returned to, so screens that open each other
    /// make no longer way back.
    fn open<A: App<Command = C>>(&mut self, app: &A, id: ScreenId, up: Up) -> Came<C> {
        if !app.has(id) || id == up.screen {
            return Came::Nothing;
        }
        self.menu = None;
        if up.place.is_some() {
            self.over = Path::new();
            self.screen = Some(up.screen);
        }
        if Some(id) == self.screen {
            self.over = Path::new();
        } else if self.over.latest_first().any(|under| under == id) {
            while self.over.top() != Some(id) {
                self.over.pop();
            }
        } else {
            self.over.push(id);
        }
        Came::Moved
    }

    /// Back from `id`, and from any over it the app no longer has.
    fn close(&mut self, id: ScreenId) {
        self.menu = None;
        while self.over.pop().is_some_and(|dropped| dropped != id) {}
    }

    /// When the open menu closes by itself; `None` with none open at `now_ms`.
    #[must_use]
    pub fn closes_ms<A: App<Command = C>>(&self, app: &A, now_ms: u64) -> Option<u64> {
        self.up(app, now_ms)?.row?;
        self.menu.map(|menu| menu.pressed_ms.saturating_add(MENU_WAITS_MS))
    }

    /// Gone to the face: the menu closed, the screen remembered.
    pub fn away(&mut self) {
        self.menu = None;
    }
}

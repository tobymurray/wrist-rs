//! The screens of each sport the wearer chose, in their order.

use crate::app::ScreenId;
use crate::pages::Kind;
use crate::workout::Activity;

/// The most screens a sport can be given: what a record keeps for each.
pub const MOST: usize = 12;
const SPORTS: usize = Kind::ALL.len();
/// The bytes [`Screens::encode`] gives: a screen's number in half of one.
pub const BYTES: usize = SPORTS * MOST.div_ceil(2);
/// No screen has this number.
const NONE: ScreenId = ScreenId(0);

/// What the wearer does to a screen of a sport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrange {
    /// After the others.
    Show,
    Hide,
    Earlier,
    Later,
}

impl Arrange {
    pub const ALL: [Self; 4] = [Self::Show, Self::Earlier, Self::Later, Self::Hide];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Hide => "hide",
            Self::Earlier => "earlier",
            Self::Later => "later",
        }
    }
}

/// The wearer's screens for one sport, in order; none for a sport left as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chosen([ScreenId; MOST]);

impl Chosen {
    pub const NONE: Self = Self([NONE; MOST]);

    #[must_use]
    pub fn ids(&self) -> &[ScreenId] {
        let n = self.0.iter().position(|&id| id == NONE).unwrap_or(MOST);
        &self.0[..n]
    }

    /// These, or `kind`'s own for a list with none.
    #[must_use]
    pub fn or_own(&self, kind: Kind) -> &[ScreenId] {
        match self.ids() {
            [] => Activity::screens(kind),
            chosen => chosen,
        }
    }

    /// `words`, each a screen of `kind` and none twice.
    pub fn named<'a>(kind: Kind, words: impl Iterator<Item = &'a str>) -> Option<Self> {
        let mut out = Self::NONE;
        for word in words {
            let id = crate::workout::screen_named(word).filter(|&id| takes(kind, out.ids(), id))?;
            out.0[out.ids().len()] = id;
        }
        Some(out)
    }
}

/// Whether `list` can have `id` too: a screen of `kind`'s that is not in it yet.
fn takes(kind: Kind, list: &[ScreenId], id: ScreenId) -> bool {
    list.len() < MOST && Activity::screens(kind).contains(&id) && !list.contains(&id)
}

/// Every sport's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screens([Chosen; SPORTS]);

impl Default for Screens {
    fn default() -> Self {
        Self::SUPPLIED
    }
}

impl Screens {
    pub const SUPPLIED: Self = Self([Chosen::NONE; SPORTS]);

    /// The wearer's list for `kind`, empty for one they left as it was.
    #[must_use]
    pub const fn list(&self, kind: Kind) -> Chosen {
        self.0[kind as usize]
    }

    /// The screens of `kind` that are shown, in order, whether there is anything for them or not.
    #[must_use]
    pub fn shown(&self, kind: Kind) -> &[ScreenId] {
        self.0[kind as usize].or_own(kind)
    }

    /// The screens `kind` has that are not shown.
    pub fn hidden(&self, kind: Kind) -> impl Iterator<Item = ScreenId> + '_ {
        Activity::screens(kind).iter().copied().filter(move |id| !self.shown(kind).contains(id))
    }

    /// Where `id` is among those shown.
    #[must_use]
    pub fn place(&self, kind: Kind, id: ScreenId) -> Option<usize> {
        self.shown(kind).iter().position(|&s| s == id)
    }

    /// `how` can be done to `id` now: the last screen shown cannot be hidden.
    #[must_use]
    pub fn can(&self, kind: Kind, id: ScreenId, how: Arrange) -> bool {
        let n = self.shown(kind).len();
        match (how, self.place(kind, id)) {
            (Arrange::Show, _) => takes(kind, self.shown(kind), id),
            (Arrange::Hide, at) => at.is_some() && n > 1,
            (Arrange::Earlier, at) => at.is_some_and(|at| at > 0),
            (Arrange::Later, at) => at.is_some_and(|at| at + 1 < n),
        }
    }

    /// What the wearer is offered for `id`: a move at either end too, where it does nothing, so
    /// that a press too many there does not do something else.
    pub fn offers(&self, kind: Kind, id: ScreenId) -> impl Iterator<Item = Arrange> + '_ {
        let shown = self.place(kind, id).is_some();
        Arrange::ALL.into_iter().filter(move |&how| match how {
            Arrange::Earlier | Arrange::Later => shown,
            Arrange::Show | Arrange::Hide => self.can(kind, id, how),
        })
    }

    /// Does `how` to `id`, or nothing where it cannot be done.
    pub fn arrange(&mut self, kind: Kind, id: ScreenId, how: Arrange) {
        if !self.can(kind, id, how) {
            return;
        }
        let mut list = [NONE; MOST];
        let n = self.shown(kind).len();
        list[..n].copy_from_slice(self.shown(kind));
        match (how, self.place(kind, id)) {
            (Arrange::Show, _) => list[n] = id,
            (Arrange::Hide, Some(at)) => {
                list.copy_within(at + 1.., at);
                list[MOST - 1] = NONE;
            }
            (Arrange::Earlier, Some(at)) => list.swap(at - 1, at),
            (Arrange::Later, Some(at)) => list.swap(at, at + 1),
            _ => return,
        }
        self.set(kind, Chosen(list).ids());
    }

    /// `kind` shows `ids`, each once and only those it has; none of them, or its own order, is its
    /// list given up.
    pub fn set(&mut self, kind: Kind, ids: &[ScreenId]) {
        let mut list = Chosen::NONE;
        for &id in ids {
            if takes(kind, list.ids(), id) {
                list.0[list.ids().len()] = id;
            }
        }
        self.0[kind as usize] = if list.ids() == Activity::screens(kind) { Chosen::NONE } else { list };
    }

    /// Two screens a byte, a sport after another.
    #[must_use]
    pub fn encode(&self) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        for (at, id) in self.0.iter().flat_map(|c| c.0).enumerate() {
            // Every sport's numbers are under 16: a test holds them to it.
            #[allow(clippy::cast_possible_truncation, reason = "four bits")]
            let id = id.0 as u8 & 0xF;
            out[at / 2] |= id << (4 * (at % 2));
        }
        out
    }

    /// Any bytes are a list: a screen a sport has not is left out of what is shown.
    #[must_use]
    pub fn decode(bytes: &[u8; BYTES]) -> Self {
        let mut out = Self::SUPPLIED;
        for (at, id) in out.0.iter_mut().flat_map(|c| &mut c.0).enumerate() {
            *id = ScreenId(u16::from(bytes[at / 2] >> (4 * (at % 2)) & 0xF));
        }
        for kind in Kind::ALL {
            let list = out.list(kind);
            out.set(kind, list.ids());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workout::{CLOCK, HEART, LAP, LAPS, ROUTE, RUN, WHOLE};
    use std::vec::Vec;

    const KIND: Kind = Kind::Running;

    #[test]
    fn a_sport_left_alone_has_all_its_own() {
        let s = Screens::default();
        for kind in Kind::ALL {
            let own = Activity::screens(kind);
            assert!(own.len() <= MOST && own.iter().all(|id| (1..16).contains(&id.0)), "{kind:?} fits in a record");
            assert_eq!((s.list(kind), s.shown(kind), s.hidden(kind).count()), (Chosen::NONE, own, 0));
        }
    }

    #[test]
    fn a_sport_has_a_route_and_a_distance_if_it_takes_them() {
        for kind in Kind::ALL {
            let own = Activity::screens(kind);
            assert_eq!((own.contains(&ROUTE), own.contains(&WHOLE)), (kind.takes_gps(), kind.takes_gps() || kind.records_rower()), "{kind:?}");
        }
    }

    #[test]
    fn a_screen_is_moved_hidden_and_shown_again_last() {
        let mut s = Screens::default();
        s.arrange(KIND, HEART, Arrange::Earlier);
        assert_eq!(s.shown(KIND), [RUN, LAP, HEART, LAPS, WHOLE, ROUTE, CLOCK]);
        s.arrange(KIND, RUN, Arrange::Later);
        s.arrange(KIND, LAPS, Arrange::Hide);
        assert_eq!(s.shown(KIND), [LAP, RUN, HEART, WHOLE, ROUTE, CLOCK]);
        assert_eq!(s.hidden(KIND).collect::<Vec<_>>(), [LAPS]);
        assert_eq!(s.shown(Kind::Rowing), Activity::screens(Kind::Rowing), "another sport keeps its own");
        s.arrange(KIND, LAPS, Arrange::Show);
        assert_eq!(s.shown(KIND), [LAP, RUN, HEART, WHOLE, ROUTE, CLOCK, LAPS]);
    }

    #[test]
    fn its_own_order_again_is_no_list() {
        let mut s = Screens::default();
        s.arrange(KIND, HEART, Arrange::Earlier);
        s.arrange(KIND, HEART, Arrange::Later);
        assert_eq!(s, Screens::default());
        s.set(KIND, &[ROUTE]);
        s.set(KIND, &[]);
        assert_eq!(s, Screens::default());
    }

    #[test]
    fn what_cannot_be_done_changes_nothing() {
        let mut s = Screens::default();
        s.set(KIND, &[RUN]);
        for (id, how) in [(RUN, Arrange::Hide), (RUN, Arrange::Earlier), (RUN, Arrange::Later), (RUN, Arrange::Show), (LAP, Arrange::Hide), (LAP, Arrange::Earlier), (ScreenId(9), Arrange::Show)] {
            let before = s;
            assert!(!s.can(KIND, id, how), "{id:?} {how:?}");
            s.arrange(KIND, id, how);
            assert_eq!(s, before, "{id:?} {how:?}");
        }
    }

    /// A list reached by moving, hiding and showing has each screen once, and comes back from its
    /// record.
    #[test]
    fn an_arrangement_is_kept() {
        let (mut seen, mut next) = (std::vec![Screens::default()], 0);
        while next < seen.len() && seen.len() < 400 {
            let from = seen[next];
            next += 1;
            for &id in Activity::screens(KIND) {
                for how in Arrange::ALL {
                    let mut to = from;
                    to.arrange(KIND, id, how);
                    assert_eq!(to != from, from.can(KIND, id, how), "{from:?} {id:?} {how:?}");
                    let mut all: Vec<_> = to.shown(KIND).iter().copied().chain(to.hidden(KIND)).map(|id| id.0).collect();
                    all.sort_unstable();
                    let mut own: Vec<_> = Activity::screens(KIND).iter().map(|id| id.0).collect();
                    own.sort_unstable();
                    assert_eq!(all, own);
                    assert_ne!(to.shown(KIND), []);
                    assert_eq!(Screens::decode(&to.encode()), to);
                    if !seen.contains(&to) {
                        seen.push(to);
                    }
                }
            }
        }
    }

    #[test]
    fn a_record_of_screens_a_sport_has_not_leaves_them_out() {
        let mut bytes = [0; BYTES];
        // A screen of another sport, one there is not, then the run's own route twice.
        bytes[KIND as usize * MOST / 2] = 0xF1;
        bytes[KIND as usize * MOST / 2 + 1] = 0x88;
        assert_eq!(Screens::decode(&bytes).list(KIND).ids(), [ROUTE]);
        assert_eq!(Screens::decode(&[0xFF; BYTES]), Screens::default());
    }
}

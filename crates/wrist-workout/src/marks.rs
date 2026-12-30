//! What is known of an activity besides what it recorded: where else it is, and whether that still
//! holds.

use core::fmt;

use crate::format::MARKS;

/// An archive, by a digest of what tells it from every other: one claimed anew is another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area(pub [u8; 8]);

/// The record an archive keeps an activity as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub area: Area,
    pub seq: u32,
}

/// One fact, programmed once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// An archive has it. True for as long as that archive is the one there is and holds the record
    /// ([`Standing::holds`]).
    Kept(Kept),
    /// It was copied off the watch.
    Saved,
    /// It is not to be archived, and may be lost.
    GivenUp,
}

/// Every mark of an activity that reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// By the newest that says so.
    pub kept: Option<Kept>,
    pub saved: bool,
    pub given_up: bool,
    /// The places up to the last that is not erased: a reset may have spoiled some.
    pub(crate) used: u16,
}

/// What the log is told of the archive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Standing {
    /// Not read yet, or it does not read: a mark that says it has an activity is believed.
    #[default]
    Unread,
    /// There is none, or it is empty.
    Nothing,
    /// It holds the records numbered `first` to `last`.
    Holds { area: Area, first: u32, last: u32 },
}

impl Standing {
    #[must_use]
    pub fn holds(&self, kept: &Kept) -> bool {
        match *self {
            Self::Unread => true,
            Self::Nothing => false,
            Self::Holds { area, first, last } => {
                kept.area == area && (first..=last).contains(&kept.seq)
            }
        }
    }
}

impl Marks {
    /// Whether the archive has it, as far as `archive` tells.
    #[must_use]
    pub fn archived(&self, archive: &Standing) -> bool {
        self.kept.is_some_and(|kept| archive.holds(&kept))
    }

    /// Whether it is to be archived.
    #[must_use]
    pub fn waits(&self, archive: &Standing) -> bool {
        !self.given_up && !self.archived(archive)
    }

    /// Whether the log has the only copy, and dropping it loses it.
    #[must_use]
    pub fn alone(&self, archive: &Standing) -> bool {
        !self.saved && self.waits(archive)
    }

    /// What applies, in words for the console.
    #[must_use]
    pub fn told(self, archive: Standing) -> Told {
        Told { marks: self, archive }
    }

    /// Whether `mark` would say nothing new.
    pub(crate) fn has(&self, mark: Mark) -> bool {
        match mark {
            Mark::Kept(kept) => self.kept == Some(kept),
            Mark::Saved => self.saved,
            Mark::GivenUp => self.given_up,
        }
    }

    /// Takes what place `n` holds, not erased: `None` for no mark that reads.
    pub(crate) fn take(&mut self, n: u16, mark: Option<Mark>) {
        self.used = n.saturating_add(1);
        match mark {
            Some(Mark::Kept(kept)) => self.kept = Some(kept),
            Some(Mark::Saved) => self.saved = true,
            Some(Mark::GivenUp) => self.given_up = true,
            None => {}
        }
    }

    /// The places `mark` may take. One that says the archive has it leaves the last: without it the
    /// archive can be searched, while nothing else tells the other two.
    pub(crate) fn places(&self, mark: Mark) -> core::ops::Range<u16> {
        let left = u16::from(matches!(mark, Mark::Kept(_)));
        self.used..MARKS.saturating_sub(left)
    }
}

/// See [`Marks::told`].
#[derive(Clone, Copy, Debug)]
pub struct Told {
    marks: Marks,
    archive: Standing,
}

impl fmt::Display for Told {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { marks, archive } = self;
        match marks.kept.filter(|kept| archive.holds(kept)) {
            Some(kept) => {
                write!(f, "archived as {}", kept.seq)?;
                if *archive == Standing::Unread {
                    f.write_str(" by its mark alone")?;
                }
            }
            None if marks.places(Mark::Kept(Kept { area: Area([0; 8]), seq: 0 })).is_empty() => {
                f.write_str("not known to be archived, its marks spent")?;
            }
            None => f.write_str("not marked archived")?,
        }
        if marks.saved {
            f.write_str(", saved")?;
        }
        if marks.given_up {
            f.write_str(", given up")?;
        }
        Ok(())
    }
}

/// The marks of the activities with their header on one page, as far as [`Tally::alone`] needs
/// them whatever the archive comes to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Those no mark covers.
    bare: u16,
    /// Of those only an archive covers: the lowest record and the highest, or two of different
    /// archives, which no one archive holds.
    kept: Option<(Kept, Kept)>,
}

impl Tally {
    pub(crate) fn add(&mut self, marks: &Marks) {
        if marks.alone(&Standing::Unread) {
            self.bare = self.bare.saturating_add(1);
        }
        let Some(kept) = marks.kept.filter(|_| marks.alone(&Standing::Nothing)) else { return };
        let (low, high) = self.kept.unwrap_or((kept, kept));
        self.kept = Some(if low.area != high.area {
            (low, high)
        } else if low.area != kept.area {
            (low, kept)
        } else {
            let seq = |seq| Kept { area: kept.area, seq };
            (seq(low.seq.min(kept.seq)), seq(high.seq.max(kept.seq)))
        });
    }

    /// Takes `mark`, just made on one added with `marks`. It may tell of a record none names any
    /// more, and so `None` where the page added up again would tell how many, but never wrong.
    pub(crate) fn mark(&mut self, marks: &Marks, mark: Mark) {
        self.bare = self.bare.saturating_sub(marks.alone(&Standing::Unread).into());
        let mut marked = *marks;
        marked.take(marks.used, Some(mark));
        self.add(&marked);
    }

    /// How many the log alone has, or `None` if only their marks tell.
    pub(crate) fn alone(&self, archive: &Standing) -> Option<u16> {
        let held = self.kept.is_none_or(|(low, high)| archive.holds(&low) && archive.holds(&high));
        held.then_some(self.bare)
    }
}

#[cfg(test)]
mod tests {
    use std::string::ToString;

    use super::*;

    const A: Area = Area([1; 8]);
    const B: Area = Area([2; 8]);

    fn kept(area: Area, seq: u32) -> Marks {
        Marks { kept: Some(Kept { area, seq }), used: 1, ..Marks::default() }
    }

    #[test]
    fn a_kept_mark_holds_only_in_its_own_archive_and_while_that_has_the_record() {
        let holds = Standing::Holds { area: A, first: 5, last: 9 };
        for (marks, archived) in [
            (kept(A, 5), true),
            (kept(A, 9), true),
            (kept(A, 4), false),
            (kept(A, 10), false),
            (kept(B, 7), false),
            (Marks::default(), false),
        ] {
            assert_eq!(marks.archived(&holds), archived, "{marks:?}");
            assert_eq!((marks.waits(&holds), marks.alone(&holds)), (!archived, !archived));
            assert!(!marks.archived(&Standing::Nothing));
            assert_eq!(marks.archived(&Standing::Unread), marks.kept.is_some(), "believed");
        }
    }

    /// One saved goes to the archive all the same; one given up does not. Neither is a loss.
    #[test]
    fn a_saved_one_waits_still_and_a_given_up_one_does_not() {
        let saved = Marks { saved: true, ..Marks::default() };
        let given_up = Marks { given_up: true, ..Marks::default() };
        assert!(saved.waits(&Standing::Nothing) && !saved.alone(&Standing::Nothing));
        assert!(!given_up.waits(&Standing::Nothing) && !given_up.alone(&Standing::Nothing));
    }

    #[test]
    fn what_applies_is_told() {
        let holds = Standing::Holds { area: A, first: 5, last: 9 };
        let spent = |used| Marks { used, ..Marks::default() };
        for (marks, archive, told) in [
            (Marks::default(), holds, "not marked archived"),
            (kept(A, 7), holds, "archived as 7"),
            (kept(A, 7), Standing::Unread, "archived as 7 by its mark alone"),
            (kept(A, 4), holds, "not marked archived"),
            (kept(B, 7), holds, "not marked archived"),
            (Marks { saved: true, ..kept(A, 7) }, holds, "archived as 7, saved"),
            (Marks { saved: true, ..Marks::default() }, holds, "not marked archived, saved"),
            (Marks { given_up: true, ..Marks::default() }, holds, "not marked archived, given up"),
            (spent(MARKS - 2), holds, "not marked archived"),
            (spent(MARKS - 1), holds, "not known to be archived, its marks spent"),
        ] {
            assert_eq!(marks.told(archive).to_string(), told);
        }
    }

    /// Whatever the archive comes to hold, a tally tells as many as its marks do, or that it cannot.
    #[test]
    fn a_tally_tells_what_its_marks_do() {
        let one = [
            Marks::default(),
            Marks { saved: true, ..kept(B, 1) },
            Marks { given_up: true, ..Marks::default() },
            kept(A, 3),
            kept(A, 6),
            kept(A, 4),
            kept(B, 4),
        ];
        let mut archives = std::vec![Standing::Unread, Standing::Nothing];
        for area in [A, B] {
            for first in 1..8 {
                archives.extend((first..8).map(|last| Standing::Holds { area, first, last }));
            }
        }
        for picked in 0..7usize.pow(4) {
            let marks = [0, 1, 2, 3].map(|n| one[picked / 7usize.pow(n) % 7]);
            let mut tally = Tally::default();
            for m in &marks {
                tally.add(m);
            }
            for archive in &archives {
                let alone = marks.iter().filter(|m| m.alone(archive)).count();
                let any_let_go = marks.iter().any(|m| {
                    !(m.saved || m.given_up) && m.kept.is_some_and(|k| !archive.holds(&k))
                });
                let told = tally.alone(archive).map(usize::from);
                assert_eq!(told, (!any_let_go).then_some(alone), "{marks:?} {archive:?}");
            }
        }
    }

    /// A page may be taken before its marks are added up again.
    #[test]
    fn a_tally_told_of_a_mark_tells_right_or_not_at_all() {
        let known = [
            Marks::default(),
            Marks { saved: true, ..kept(A, 3) },
            Marks { given_up: true, ..Marks::default() },
            kept(A, 3),
            kept(A, 6),
            kept(B, 4),
        ];
        let places = |seq| [Mark::Kept(Kept { area: A, seq }), Mark::Kept(Kept { area: B, seq })];
        let news = [places(1), places(5), [Mark::Saved, Mark::GivenUp]].concat();
        for (one, other) in known.iter().flat_map(|a| known.iter().map(move |b| (a, b))) {
            for new in &news {
                let (mut told, mut again) = (Tally::default(), Tally::default());
                told.add(one);
                told.add(other);
                told.mark(one, *new);
                let mut marked = *one;
                marked.take(one.used, Some(*new));
                again.add(&marked);
                again.add(other);
                for archive in [Standing::Unread, Standing::Nothing]
                    .into_iter()
                    .chain([A, B].map(|area| Standing::Holds { area, first: 2, last: 5 }))
                {
                    let alone = [&marked, other].iter().filter(|m| m.alone(&archive)).count();
                    let is = told.alone(&archive).map(usize::from);
                    assert!(is.is_none_or(|n| n == alone), "{one:?} {other:?} {new:?} {archive:?}");
                    if one.kept.is_none() {
                        assert_eq!(told.alone(&archive), again.alone(&archive), "{one:?} {new:?}");
                    }
                }
            }
        }
    }
}

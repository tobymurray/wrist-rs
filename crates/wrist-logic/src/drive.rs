//! What the USB link shows its host as a drive, and until when.

use core::future::Future;
use core::sync::atomic::{AtomicU8, Ordering};

use embassy_futures::select::{select, Either};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Nothing,
    /// The files of the archive.
    Archive,
    /// The stock firmware's `USR`, as it stands.
    Usr,
}

/// What the link shows, for anyone to read and only its [`Link`] to change.
#[derive(Debug)]
pub struct Shows(AtomicU8);

impl Shows {
    #[must_use]
    pub const fn nothing() -> Self {
        Self(AtomicU8::new(0))
    }

    pub fn get(&self) -> Shown {
        match self.0.load(Ordering::Relaxed) {
            1 => Shown::Archive,
            2 => Shown::Usr,
            _ => Shown::Nothing,
        }
    }
}

/// The link's drive, held by whoever builds the link. It outlasts a rebuild and not its cable.
#[derive(Debug)]
pub struct Link<'a>(&'a Shows);

impl<'a> Link<'a> {
    /// The one link of `shows`.
    #[must_use]
    pub const fn new(shows: &'a Shows) -> Self {
        Self(shows)
    }

    fn set(&mut self, what: Shown) {
        self.0 .0.store(what as u8, Ordering::Relaxed);
    }

    /// What to build the link with: what was `asked` for since, or what it had.
    pub fn next(&mut self, asked: Option<Shown>) -> Shown {
        if let Some(what) = asked {
            self.set(what);
        }
        self.0.get()
    }

    pub fn unplugged(&mut self) {
        self.set(Shown::Nothing);
    }

    /// Runs `serve` until it ends, which ends the drive, or until something else is `asked` for,
    /// which drops it. The link is then to be built again; what with.
    pub async fn run(
        &mut self,
        asked: impl Future<Output = Shown>,
        serve: impl Future<Output = ()>,
    ) -> Shown {
        let what = match select(asked, serve).await {
            Either::First(what) => what,
            Either::Second(()) => Shown::Nothing,
        };
        self.set(what);
        what
    }
}

//! An activity's own quad-words, copied out of the log: what a file can be rendered from again.

use wrist_flash::plan::crc32_continue;

use crate::flash::Flash;
use crate::format::QUAD;
use crate::read::{Follow, Followed, Loc, Summary};

/// Why a [`copy`] stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyError<E> {
    /// The activity is not there, or no longer is.
    Gone,
    /// `each`'s.
    Sink(E),
}

/// Hands `each` the quad-words of the activity `s` lists, in order: its header, then each that is
/// not erased but its marks, with zeros for one that does not read. Awaits `pace` after each.
///
/// # Errors
///
/// See [`CopyError`]: what was handed over is then not the whole.
pub async fn copy<F: Flash, E>(
    f: &mut F,
    s: &Summary,
    pace: impl AsyncFn(),
    mut each: impl AsyncFnMut(&[u8; QUAD]) -> Result<(), E>,
) -> Result<(), CopyError<E>> {
    let mut follow = Follow::new(f, s);
    loop {
        let (own, ended) = match follow.step(f, &mut |_| Ok(()))? {
            Followed::Own(at) => (Some(at), false),
            Followed::Nothing => (None, false),
            Followed::Ended(at) => (at, true),
            Followed::Gone => return Err(CopyError::Gone),
        };
        if let Some(Loc { page, quad }) = own {
            each(&f.read(page, quad).unwrap_or([0; QUAD])).await.map_err(CopyError::Sink)?;
        }
        pace().await;
        if ended {
            return Ok(());
        }
    }
}

/// The length and CRC-32 of what [`copy`] hands over, or `None` for an activity no longer there.
pub async fn digest<F: Flash>(f: &mut F, s: &Summary, pace: impl AsyncFn()) -> Option<(u32, u32)> {
    let (mut len, mut crc) = (0u32, u32::MAX);
    copy(f, s, pace, async |quad| -> Result<(), core::convert::Infallible> {
        len = len.saturating_add(16);
        crc = crc32_continue(crc, quad);
        Ok(())
    })
    .await
    .ok()?;
    Some((len, !crc))
}

/// A log that holds only the activity `raw` is a [`copy`] of, or `None` for bytes that are not.
#[cfg(any(test, feature = "std"))]
#[must_use]
pub fn log_of(raw: &[u8]) -> Option<Copied> {
    use crate::format::{Entry, Quad, FIRST_ENTRY, LAST_ENTRY, MARKS, QUADS_PER_PAGE, START_QUADS};

    let (quads, []) = raw.as_chunks::<QUAD>() else { return None };
    let (first, rest) = quads.split_first()?;
    let entries = usize::from(LAST_ENTRY.checked_sub(FIRST_ENTRY)?.checked_add(1)?);
    let ring =
        u16::try_from(rest.len().checked_add(START_QUADS.into())?.div_ceil(entries).max(2)).ok()?;
    let Quad::Entry(Entry::Activity(header)) = Quad::decode(first, ring) else { return None };
    let marks = core::iter::repeat_n([0xFF; QUAD], MARKS.into());
    let mut entry = core::iter::once(*first).chain(marks).chain(rest.iter().copied());
    let mut pages = std::vec::Vec::new();
    for seq in 1..=u32::from(ring) {
        let mut page = std::vec![[0xFF; QUAD]; usize::from(QUADS_PER_PAGE)];
        let continuing = (seq > 1).then_some(header.nonce);
        *page.first_mut()? = Entry::Page { seq, continuing, ring }.encode();
        for (to, from) in page.iter_mut().skip(1).take(entries).zip(&mut entry) {
            *to = from;
        }
        pages.push(page);
    }
    Some(Copied(pages))
}

/// See [`log_of`].
#[cfg(any(test, feature = "std"))]
#[derive(Clone, Debug)]
pub struct Copied(std::vec::Vec<std::vec::Vec<[u8; QUAD]>>);

#[cfg(any(test, feature = "std"))]
impl Flash for Copied {
    type Error = ();

    fn pages(&self) -> u16 {
        u16::try_from(self.0.len()).unwrap_or(0)
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], crate::Unreadable> {
        let quads = self.0.get(usize::from(page)).ok_or(crate::Unreadable)?;
        quads.get(usize::from(quad)).copied().ok_or(crate::Unreadable)
    }

    fn program(&mut self, _: u16, _: u16, _: &[u8; QUAD]) -> Result<(), ()> {
        Err(())
    }

    fn erase(&mut self, _: u16) -> Result<(), ()> {
        Err(())
    }
}

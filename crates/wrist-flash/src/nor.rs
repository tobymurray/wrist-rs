//! NOR pages, programmed a quad-word at a time: what a store in flash needs of it.

use crate::plan::{PAGE_SIZE, QUADWORD as QUAD};

#[cfg(feature = "fake")]
pub mod fake;

/// Quad-words in a page.
#[allow(clippy::cast_possible_truncation)]
pub const QUADS_PER_PAGE: u16 = (PAGE_SIZE / QUAD) as u16;

/// A quad-word could not be read: on the watch, an ECC error the read caught.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// The pages a store owns, numbered from 0, with NOR semantics: an erase sets a page to `0xFF`,
/// a program only clears bits, and a quad-word is programmed at most once between erases.
///
/// On the watch each call is one flash operation (DS13543 Table 80 times them).
pub trait Flash {
    /// Why a program or erase failed.
    type Error: Copy;

    /// How many pages the store owns, the same on every call.
    fn pages(&self) -> u16;

    /// Reads quad-word `quad` of `page`.
    ///
    /// # Errors
    ///
    /// [`Unreadable`] when the read failed.
    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable>;

    /// Programs quad-word `quad` of `page`, which must not have been programmed since the
    /// page's last erase.
    ///
    /// # Errors
    ///
    /// Whatever stopped the program.
    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), Self::Error>;

    /// Erases `page` to `0xFF`.
    ///
    /// # Errors
    ///
    /// Whatever stopped the erase, which leaves the page as it was.
    fn erase(&mut self, page: u16) -> Result<(), Self::Error>;
}

impl<F: Flash + ?Sized> Flash for &mut F {
    type Error = F::Error;

    fn pages(&self) -> u16 {
        (**self).pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        (**self).read(page, quad)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), Self::Error> {
        (**self).program(page, quad, data)
    }

    fn erase(&mut self, page: u16) -> Result<(), Self::Error> {
        (**self).erase(page)
    }
}

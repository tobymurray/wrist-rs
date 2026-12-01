//! What the log needs of flash: NOR pages, programmed a quad-word at a time.

use crate::format::QUAD;

/// A quad-word could not be read: on the watch, an ECC error the read caught.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// The pages the log owns, numbered from 0, with NOR semantics: an erase sets a page to `0xFF`,
/// a program only clears bits, and a quad-word is programmed at most once between erases.
///
/// On the watch each call is one flash operation (DS13543 Table 80 times them); the log erases
/// at most once per call it is given, and only when it moves to a new page.
pub trait Flash {
    /// Why a program or erase failed.
    type Error;

    /// How many pages the log owns. The log works with one, and rotates with two or more.
    fn pages(&self) -> u16;

    /// Reads quad-word `quad` of `page`.
    ///
    /// # Errors
    ///
    /// [`Unreadable`] when the read failed; the log treats the quad-word as damaged.
    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable>;

    /// Programs quad-word `quad` of `page`, which must not have been programmed since the
    /// page's last erase.
    ///
    /// # Errors
    ///
    /// Whatever stopped the program; the log moves past that quad-word.
    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), Self::Error>;

    /// Erases `page` to `0xFF`.
    ///
    /// # Errors
    ///
    /// Whatever stopped the erase.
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

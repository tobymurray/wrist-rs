/// Bytes in a sector.
pub const SECTOR: usize = 512;

/// A sector's bytes, aligned for the card's DMA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, align(4))]
pub struct Sector(pub [u8; SECTOR]);

impl Sector {
    pub const ZERO: Self = Self([0; SECTOR]);
}

impl Default for Sector {
    fn default() -> Self {
        Self::ZERO
    }
}

/// A unit of data in RAM.
pub type Unit = [Sector; 8];

/// The archive's area of the card, its sectors numbered from 0.
#[allow(async_fn_in_trait, reason = "one executor, one thread")]
pub trait Card {
    type Error;

    /// Reads `out.len()` sectors from `at`.
    ///
    /// # Errors
    ///
    /// The card's: nothing in `out` is then to be used.
    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Self::Error>;

    /// Writes `data` from sector `at`, done once the card has it for good.
    ///
    /// # Errors
    ///
    /// The card's: each sector of `data` may then hold anything.
    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Self::Error>;
}

impl<C: Card + ?Sized> Card for &mut C {
    type Error = C::Error;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), C::Error> {
        (**self).read(at, out).await
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), C::Error> {
        (**self).write(at, data).await
    }
}

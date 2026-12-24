//! A card in RAM that a power cut can tear.

use std::collections::BTreeMap;

use crate::card::{Card, Sector, SECTOR};

/// What the sector being written holds after the cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tear {
    /// What it held.
    Old,
    /// All of what was written.
    New,
    /// The first half of what was written, then what it held.
    Half,
    /// Neither.
    Noise,
}

impl Tear {
    pub const ALL: [Self; 4] = [Self::Old, Self::New, Self::Half, Self::Noise];
}

/// The power is off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Off;

/// Each sector holds noise until written, as a card that was someone else's does.
#[derive(Clone, Debug)]
pub struct FakeCard {
    sectors: u32,
    held: BTreeMap<u32, [u8; SECTOR]>,
    cut: Option<(u32, Tear)>,
    off: bool,
    /// Writes a sector other than as told, once, after this many.
    pub misprint: Option<u32>,
    /// Sectors written and read since the start.
    pub writes: u32,
    pub reads: u32,
}

fn noise(at: u32, salt: u32) -> [u8; SECTOR] {
    let mut x = (u64::from(at) << 32 | u64::from(salt)) ^ 0x9E37_79B9_7F4A_7C15;
    core::array::from_fn(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()[3]
    })
}

impl FakeCard {
    #[must_use]
    pub fn new(sectors: u32) -> Self {
        Self {
            sectors,
            held: BTreeMap::new(),
            cut: None,
            off: false,
            misprint: None,
            writes: 0,
            reads: 0,
        }
    }

    /// Cuts the power in the sector write after the next `writes`, which `tear` says the end of.
    pub fn cut_after(&mut self, writes: u32, tear: Tear) {
        self.cut = Some((writes, tear));
    }

    /// The power back; whether a cut had come.
    pub fn power_on(&mut self) -> bool {
        self.cut = None;
        core::mem::take(&mut self.off)
    }

    /// Spoils sector `at`.
    pub fn spoil(&mut self, at: u32) {
        self.held.insert(at, noise(at, 7));
    }

    /// What sector `at` holds.
    ///
    /// # Panics
    ///
    /// For one outside the area.
    #[must_use]
    pub fn sector(&self, at: u32) -> [u8; SECTOR] {
        assert!(at < self.sectors, "sector {at} is outside the area");
        self.held.get(&at).copied().unwrap_or_else(|| noise(at, 0))
    }

    fn write_one(&mut self, at: u32, new: &[u8; SECTOR]) -> Result<(), Off> {
        let old = self.sector(at);
        if let Some((left, tear)) = &mut self.cut {
            if *left == 0 {
                let mut torn = old;
                match tear {
                    Tear::Old => {}
                    Tear::New => torn = *new,
                    Tear::Half => torn[..SECTOR / 2].copy_from_slice(&new[..SECTOR / 2]),
                    Tear::Noise => torn = noise(at, 99),
                }
                self.held.insert(at, torn);
                self.off = true;
                return Err(Off);
            }
            *left -= 1;
        }
        self.writes += 1;
        let mut new = *new;
        if let Some(left) = &mut self.misprint {
            if *left == 0 {
                new[100] ^= 1;
                self.misprint = None;
            } else {
                *left -= 1;
            }
        }
        self.held.insert(at, new);
        Ok(())
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "it never waits")]
impl Card for FakeCard {
    type Error = Off;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Off> {
        if self.off {
            return Err(Off);
        }
        for (at, s) in (at..).zip(out) {
            self.reads += 1;
            s.0 = self.sector(at);
        }
        Ok(())
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Off> {
        if self.off {
            return Err(Off);
        }
        (at..).zip(data).try_for_each(|(at, s)| self.write_one(at, &s.0))
    }
}

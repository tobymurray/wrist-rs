//! What the card can be sent (JESD84-B51 6.10). Commands are made only here, one for each the watch
//! uses, and there is none that changes a register the card keeps, or that erases, protects or
//! locks.

use crate::area::Run;
use crate::sector::Sector;

/// What a command is answered with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Nothing,
    /// R1: the card's status.
    Status,
    /// R2: a register.
    Register,
    /// R3: its operating conditions, without a CRC.
    Conditions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    index: u8,
    argument: u32,
    answer: Answer,
    moves: bool,
}

/// The address the watch gives the card.
const ADDRESS: u32 = 1 << 16;

impl Command {
    /// `GO_IDLE_STATE`.
    pub const RESET: Self = Self::new(0, 0, Answer::Nothing);
    /// `SEND_OP_COND`: sector addressing, 2.7-3.6 V and 1.70-1.95 V.
    pub const CONDITIONS: Self = Self::new(1, 0x40FF_8080, Answer::Conditions);
    /// `ALL_SEND_CID`.
    pub const IDENTIFY: Self = Self::new(2, 0, Answer::Register);
    /// `SET_RELATIVE_ADDR`.
    pub const ADDRESS: Self = Self::new(3, ADDRESS, Answer::Status);
    /// `SELECT_CARD`.
    pub const SELECT: Self = Self::new(7, ADDRESS, Answer::Status);
    /// `STOP_TRANSMISSION`.
    pub const STOP: Self = Self::new(12, 0, Answer::Status);
    /// `SEND_STATUS`.
    pub const STATUS: Self = Self::new(13, ADDRESS, Answer::Status);

    const fn new(index: u8, argument: u32, answer: Answer) -> Self {
        Self { index, argument, answer, moves: false }
    }

    /// One that moves sectors.
    const fn moving(index: u8, argument: u32) -> Self {
        Self { index, argument, answer: Answer::Status, moves: true }
    }

    #[must_use]
    pub const fn index(self) -> u8 {
        self.index
    }

    #[must_use]
    pub const fn argument(self) -> u32 {
        self.argument
    }

    #[must_use]
    pub const fn answer(self) -> Answer {
        self.answer
    }

    /// Whether sectors move after it.
    #[must_use]
    pub const fn moves(self) -> bool {
        self.moves
    }

    /// Whether it ends a move.
    #[must_use]
    pub const fn stops(self) -> bool {
        self.index == Self::STOP.index
    }
}

/// Sectors to move between the card and the RAM it borrows, whose length is how many.
#[derive(Debug, PartialEq, Eq)]
pub struct Move<'a> {
    command: Command,
    sectors: u16,
    ram: &'a mut [Sector],
}

impl<'a> Move<'a> {
    /// `SEND_EXT_CSD`.
    pub fn ext_csd(out: &'a mut [Sector; 1]) -> Self {
        Self { command: Command::moving(8, 0), sectors: 1, ram: out }
    }

    /// Reads `run` from its own sector `at`, or `None` if `out` is empty or past the run's end.
    pub fn read(run: Run, at: u32, out: &'a mut [Sector]) -> Option<Self> {
        let (first, sectors) = run.place(at, out.len())?;
        let index = if sectors == 1 { 17 } else { 18 };
        Some(Self { command: Command::moving(index, first), sectors, ram: out })
    }

    /// `SET_BLOCK_COUNT`, to be sent before [`Self::command`] of more than one.
    #[must_use]
    pub fn count(&self) -> Option<Command> {
        (self.sectors > 1).then(|| Command::new(23, u32::from(self.sectors), Answer::Status))
    }

    #[must_use]
    pub const fn command(&self) -> Command {
        self.command
    }

    #[must_use]
    pub const fn bytes(&self) -> u32 {
        (self.sectors as u32).saturating_mul(512)
    }

    /// Where in RAM they go, [`Self::bytes`] long.
    pub fn ram(&mut self) -> *const Sector {
        self.ram.as_mut_ptr().cast_const()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::area::{RUNS, UPD, USR};

    #[test]
    fn only_what_is_used_can_be_sent() {
        let mut two = [Sector::ZERO; 2];
        let [mut one, _] = two.map(|s| [s]);
        let ext_csd = Move::ext_csd(&mut one).command();
        let read = Move::read(USR, 0, &mut one).unwrap().command();
        let reads = Move::read(USR, 0, &mut two).unwrap();
        let sent = [
            Command::RESET,
            Command::CONDITIONS,
            Command::IDENTIFY,
            Command::ADDRESS,
            Command::SELECT,
            Command::STOP,
            Command::STATUS,
            ext_csd,
            read,
            reads.count().unwrap(),
            reads.command(),
        ];
        let indices = sent.map(Command::index);
        assert_eq!(indices, [0, 1, 2, 3, 7, 12, 13, 8, 17, 23, 18]);
        for c in sent {
            assert_eq!(c.stops(), c.index() == 12);
            assert_eq!(c.moves(), [8, 17, 18].contains(&c.index()));
        }
    }

    #[test]
    fn a_read_is_as_long_as_its_ram_and_stays_in_its_run() {
        let mut out = [Sector::ZERO; 9];
        for run in RUNS {
            for n in 1..=out.len() {
                let last = run.sectors - u32::try_from(n).unwrap();
                let from = out.as_ptr();
                let mut read = Move::read(run, last, &mut out[..n]).unwrap();
                assert_eq!(read.command().argument(), run.first + last);
                assert_eq!(read.bytes() as usize, n * 512);
                assert_eq!(read.ram(), from);
                let count = read.count().map(Command::argument);
                assert_eq!(count, (n > 1).then_some(u32::try_from(n).unwrap()));
                assert_eq!(Move::read(run, last + 1, &mut out[..n]), None);
            }
        }
        assert_eq!(Move::read(UPD, 0, &mut []), None);
        assert_eq!(Move::read(UPD, u32::MAX, &mut out), None);
    }
}

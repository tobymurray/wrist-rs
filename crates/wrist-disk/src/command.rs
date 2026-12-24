//! What the card can be sent (JESD84-B51 6.10). Commands are made only here, one for each the watch
//! uses, and there is none that changes a register the card keeps, or that erases, protects or
//! locks.

use crate::area::Run;
#[cfg(feature = "write")]
use crate::area::ARCHIVE;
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
    ram: Ram<'a>,
}

#[derive(Debug, PartialEq, Eq)]
enum Ram<'a> {
    To(&'a mut [Sector]),
    #[cfg(feature = "write")]
    From(&'a [Sector]),
}

impl<'a> Move<'a> {
    /// `SEND_EXT_CSD`.
    pub fn ext_csd(out: &'a mut [Sector; 1]) -> Self {
        Self { command: Command::moving(8, 0), sectors: 1, ram: Ram::To(out) }
    }

    /// Reads `run` from its own sector `at`, or `None` if `out` is empty or past the run's end.
    pub fn read(run: Run, at: u32, out: &'a mut [Sector]) -> Option<Self> {
        let (first, sectors) = run.place(at, out.len())?;
        let index = if sectors == 1 { 17 } else { 18 };
        Some(Self { command: Command::moving(index, first), sectors, ram: Ram::To(out) })
    }

    /// Writes the archive's run from its own sector `at`, or `None` if `data` is empty or past the
    /// run's end: no write names another run.
    #[cfg(feature = "write")]
    #[must_use]
    pub fn write(at: u32, data: &'a [Sector]) -> Option<Self> {
        let (first, sectors) = ARCHIVE.place(at, data.len())?;
        let index = if sectors == 1 { 24 } else { 25 };
        Some(Self { command: Command::moving(index, first), sectors, ram: Ram::From(data) })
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
        match &mut self.ram {
            Ram::To(out) => out.as_mut_ptr().cast_const(),
            #[cfg(feature = "write")]
            Ram::From(data) => data.as_ptr(),
        }
    }

    /// Whether they go to the card.
    #[must_use]
    pub const fn writes(&self) -> bool {
        match self.ram {
            Ram::To(_) => false,
            #[cfg(feature = "write")]
            Ram::From(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::area::{RUNS, SYS, UPD, USR};

    #[test]
    fn only_what_is_used_can_be_sent() {
        let mut two = [Sector::ZERO; 2];
        let [mut one, _] = two.map(|s| [s]);
        let ext_csd = Move::ext_csd(&mut one).command();
        let read = Move::read(USR, 0, &mut one).unwrap().command();
        let write = Move::write(0, &one).unwrap().command();
        let writes = Move::write(0, &two).unwrap().command();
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
            write,
            writes,
        ];
        let indices = sent.map(Command::index);
        assert_eq!(indices, [0, 1, 2, 3, 7, 12, 13, 8, 17, 23, 18, 24, 25]);
        for c in sent {
            assert_eq!(c.stops(), c.index() == 12);
            assert_eq!(c.moves(), [8, 17, 18, 24, 25].contains(&c.index()));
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

    #[test]
    fn a_write_stays_in_the_archives_run() {
        let data = [Sector::ZERO; 32];
        for at in [0, 1, ARCHIVE.sectors - 32, ARCHIVE.sectors - 8, ARCHIVE.sectors - 1] {
            for n in 1..=data.len() {
                let Some(mut write) = Move::write(at, &data[..n]) else {
                    assert!(at as usize + n > ARCHIVE.sectors as usize);
                    continue;
                };
                let first = write.command().argument();
                let end = first + write.count().map_or(1, Command::argument);
                assert_eq!((first, end), (ARCHIVE.first + at, first + u32::try_from(n).unwrap()));
                assert!(first >= SYS.end() && end <= USR.first);
                assert_eq!((write.bytes() as usize, write.ram()), (n * 512, data.as_ptr()));
                assert!(write.writes());
            }
        }
        for at in [ARCHIVE.sectors, ARCHIVE.first, USR.first, u32::MAX - 1, u32::MAX] {
            assert_eq!(Move::write(at, &data[..1]), None, "{at}");
        }
        assert_eq!(Move::write(0, &[]), None);
    }
}

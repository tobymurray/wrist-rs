//! The archive of finished workouts and recordings on the eMMC ([`wrist_archive`]).

use core::fmt::Write as _;
#[cfg(not(feature = "emmc-write"))]
use core::future::{ready, Future};
use core::ops::DerefMut;

#[cfg(feature = "emmc-write")]
use wrist_archive::{AreaId, Shape};
use wrist_archive::{look, next, room, Archive, Card, End, Found, Listed, Lock, Locked, Record, Shared, Turns, What};
use wrist_disk::area::ARCHIVE as RUN;
use wrist_disk::Sector;
use wrist_logic::maybe::Maybe;
use wrist_workout::record::{local_start, Kind};

use crate::uart::Uart;
use crate::{disk, drive, rtc};

pub type Error = wrist_archive::Error<disk::Error>;

/// The archive's run, its sectors numbered from its first.
#[derive(Clone, Copy, Debug)]
pub struct Area;

impl Card for Area {
    type Error = disk::Error;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), disk::Error> {
        disk::read(RUN, at, out).await
    }

    #[cfg(feature = "emmc-write")]
    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), disk::Error> {
        disk::write(at, data).await
    }

    #[cfg(not(feature = "emmc-write"))]
    fn write(&mut self, _: u32, _: &[Sector]) -> impl Future<Output = Result<(), disk::Error>> {
        ready(Err(disk::Error::ReadOnly))
    }
}

pub static TURNS: Turns = Turns::new();

/// Held for one piece of work at a time.
static ARCHIVE: Lock<Maybe<Archive<Area>>> = Lock::new(Maybe::Empty);

pub type Held = Locked<'static, Archive<Area>>;

/// The archive, mounted if it is not yet.
pub async fn hold() -> Result<Held, Error> {
    let mut held = ARCHIVE.lock().await;
    if held.as_ref().is_none() {
        *held = Maybe::Full(Archive::mount(Area, RUN.first, RUN.sectors, &TURNS).await?);
    }
    Ok(held.map(|held| match held {
        Maybe::Full(archive) => archive,
        Maybe::Empty => unreachable!("mounted above"),
    }))
}

/// The archive, for what takes many pieces of work.
pub struct Watch;

impl Shared for Watch {
    type Card = Area;

    async fn hold(&self) -> Result<impl DerefMut<Target = Archive<Area>>, Error> {
        hold().await
    }

    fn turns(&self) -> &'static Turns {
        &TURNS
    }
}

/// Makes the run an empty archive, whatever it held: one mounted from it before is let go.
#[cfg(feature = "emmc-write")]
pub async fn claim(shape: Shape, area: AreaId) -> Result<(), Error> {
    let mut held = ARCHIVE.lock().await;
    *held = Maybe::Empty;
    wrist_archive::claim(&mut Area, RUN.first, shape, area, &mut [Sector::ZERO; 8]).await
}

pub async fn command(args: &[u8], uart: Uart) {
    if drive::wanted() == drive::Shown::Archive {
        return uart.write_line("[archive] it is the drive's (`drive off`)");
    }
    let done = match args.trim_ascii() {
        b"" => status(uart).await,
        b"list" => list(uart).await,
        #[cfg(feature = "emmc-write")]
        b"give up" => give_up(uart).await,
        #[cfg(feature = "emmc-write")]
        args => match wrist_logic::console::after(args, b"claim") {
            Some(word) => return crate::keep::command(word, uart).await,
            None => return write_usage(uart),
        },
        #[cfg(not(feature = "emmc-write"))]
        _ => return write_usage(uart),
    };
    if let Err(e) = done {
        write_error(uart, e);
    }
}

/// Lets go of what does not read and holds up the workouts after it.
#[cfg(feature = "emmc-write")]
async fn give_up(uart: Uart) -> Result<(), Error> {
    let turn = TURNS.workout().await;
    let gone = hold().await?.give_up_unread(turn).await?;
    let mut out = uart.lines();
    let _ = write!(out, "[archive] {gone} given up");
    out.write_line("");
    crate::keep::wake();
    Ok(())
}

pub fn write_usage(uart: Uart) {
    uart.write_line(if cfg!(feature = "emmc-write") { "[archive] usage: archive [list|claim|give up]" } else { "[archive] usage: archive [list]" });
}

pub fn write_error(uart: Uart, e: Error) {
    let mut out = uart.lines();
    let _ = match e {
        Error::Unclaimed => write!(out, "[archive] none yet"),
        Error::Version(v) => write!(out, "[archive] none: {}", words(&Found::Version(v))),
        #[cfg(feature = "emmc-write")]
        Error::Unread => {
            write!(out, "[archive] stopped at a record that does not read: `archive give up` loses it and goes on")
        }
        e => write!(out, "[archive] failed: {e:?}"),
    };
    out.write_line("");
}

/// What the archive's run holds.
pub fn words(found: &Found) -> &'static str {
    match found {
        Found::Archive(_) => "a wrist-rs archive",
        Found::Version(_) => "a wrist-rs archive of a format this build does not read",
        Found::Unread => "maybe an archive, but the sector that would say does not read",
        Found::Blank => "blank",
        Found::Other => "something else",
    }
}

async fn status(uart: Uart) -> Result<(), Error> {
    match hold().await {
        Ok(_) => {}
        Err(Error::Card(e)) => return Err(Error::Card(e)),
        Err(e) => {
            let found = look(&mut Area, RUN.first, RUN.sectors).await.map_err(Error::Card)?;
            if matches!(found, Found::Archive(_)) {
                return Err(e);
            }
            let mut out = uart.lines();
            let _ = write!(out, "[archive] none; its place holds: {}", words(&found));
            out.write_line("");
            return Ok(());
        }
    }
    let (mut last, mut count, mut unread) = (0, 0u32, 0u32);
    while let Some(listed) = next(&Watch, last).await? {
        match listed {
            Listed::Record(r) => (last, count) = (r.seq, count + 1),
            Listed::Unread(seq) => (last, unread) = (seq, unread + 1),
        }
    }
    let room = room(&Watch).await?;
    let mut out = uart.lines();
    let _ = write!(
        out,
        "[archive] {count} records and {unread} that do not read, the newest {last}; {} MiB or {} more before one not copied off goes",
        room.units / 256,
        room.records
    );
    out.write_line("");
    Ok(())
}

async fn list(uart: Uart) -> Result<(), Error> {
    let mut last = 0;
    while let Some(listed) = next(&Watch, last).await? {
        crate::console::make_room().await;
        let mut out = uart.lines();
        last = match listed {
            Listed::Record(r) => {
                let _ = describe(&mut out, &r);
                r.seq
            }
            Listed::Unread(seq) => {
                let _ = write!(out, "[archive] {seq}: does not read");
                seq
            }
        };
        out.write_line("");
        out.pace().await;
    }
    if last == 0 {
        uart.write_line("[archive] empty");
    }
    Ok(())
}

fn describe(out: &mut impl core::fmt::Write, r: &Record) -> core::fmt::Result {
    write!(out, "[archive] {}: ", r.seq)?;
    let (start_utc, zone) = match r.what {
        What::Workout { header: h, .. } => {
            write!(out, "workout {}, {}", h.id, Kind::name_of(h.sport, h.sub_sport))?;
            (h.start_utc, h.zone_quarters)
        }
        What::Capture { capture: c, .. } => {
            write!(out, "capture {} part {}, of kind {}", c.recording, c.part, c.kind)?;
            (c.start_utc, c.zone_quarters)
        }
    };
    let c = rtc::civil_of_seconds(local_start(start_utc, zone));
    write!(out, ", {:04}-{:02}-{:02} {:02}:{:02}:{:02}, ", c.year, c.month, c.day, c.hour, c.minute, c.second)?;
    match r.what {
        What::Workout { facts, raw, .. } => {
            write!(out, "{} s, {} bytes of FIT, {} of log", facts.duration, r.len, raw.len)
        }
        What::Capture { end: End::Closed { duration }, .. } => write!(out, "{duration} s, {} bytes", r.len),
        What::Capture { end: End::Cut, .. } => write!(out, "cut, {} bytes", r.len),
    }
}

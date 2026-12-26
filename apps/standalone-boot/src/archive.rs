//! The archive of finished workouts on the eMMC ([`wrist_archive`]).

use core::fmt::Write as _;
#[cfg(not(feature = "emmc-write"))]
use core::future::{ready, Future};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{MappedMutexGuard, Mutex, MutexGuard};
#[cfg(feature = "emmc-write")]
use wrist_archive::{AreaId, Shape};
use wrist_archive::{look, Archive, Card, Found, Listed};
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

/// Held by whatever reads or writes the archive, for as long as it must not change under it.
static ARCHIVE: Mutex<CriticalSectionRawMutex, Maybe<Archive<Area>>> = Mutex::new(Maybe::Empty);

pub type Held = MappedMutexGuard<'static, CriticalSectionRawMutex, Archive<Area>>;

/// The archive, mounted if it is not yet.
pub async fn hold() -> Result<Held, Error> {
    let mut held = ARCHIVE.lock().await;
    if held.as_ref().is_none() {
        *held = Maybe::Full(Archive::mount(Area, RUN.first, RUN.sectors).await?);
    }
    Ok(MutexGuard::map(held, |held| match held {
        Maybe::Full(archive) => archive,
        Maybe::Empty => unreachable!("mounted above"),
    }))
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
    let gone = hold().await?.give_up_unread().await?;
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
    // Held before anything else is awaited, or a drive could take it for as long as it is up.
    let mut a = match hold().await {
        Ok(a) => a,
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
    };
    let (mut last, mut count, mut unread) = (0, 0u32, 0u32);
    while let Some(listed) = a.next(last).await? {
        match listed {
            Listed::Record(r) => (last, count) = (r.seq, count + 1),
            Listed::Unread(seq) => (last, unread) = (seq, unread + 1),
        }
    }
    let room = a.room().await?;
    let mut out = uart.lines();
    let _ = write!(
        out,
        "[archive] {count} workouts and {unread} that do not read, the newest {last}; {} MiB or {} more before one not copied off goes",
        room.units / 256,
        room.records
    );
    out.write_line("");
    Ok(())
}

async fn list(uart: Uart) -> Result<(), Error> {
    let mut a = hold().await?;
    let mut last = 0;
    while let Some(listed) = a.next(last).await? {
        crate::console::make_room().await;
        let mut out = uart.lines();
        let r = match listed {
            Listed::Record(r) => r,
            Listed::Unread(seq) => {
                last = seq;
                let _ = write!(out, "[archive] {seq}: does not read");
                out.write_line("");
                continue;
            }
        };
        last = r.seq;
        let (id, commit) = (r.identity, r.commit);
        let c = rtc::civil_of_seconds(local_start(id.start_utc, id.zone_quarters));
        let _ = write!(
            out,
            "[archive] {}: workout {}, {}, {:04}-{:02}-{:02} {:02}:{:02}:{:02}, {} s, {} bytes of FIT, {} of log",
            r.seq,
            id.id,
            Kind::name_of(id.sport, id.sub_sport),
            c.year,
            c.month,
            c.day,
            c.hour,
            c.minute,
            c.second,
            commit.facts.duration,
            commit.fit_len,
            commit.raw_len
        );
        out.write_line("");
    }
    if last == 0 {
        uart.write_line("[archive] empty");
    }
    Ok(())
}

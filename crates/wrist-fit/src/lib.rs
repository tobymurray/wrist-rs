//! The watch's workout log as `workout dump` prints it, checked whole, and an activity in it
//! rendered as the FIT file the watch would write.

use fit_encoder::VecSink;
use wrist_logic::time::civil_of_seconds;
use wrist_workout::dump::{Parsed, Tally};
use wrist_workout::fit::{self, write_fit, Creator, FitOptions};
use wrist_workout::format::{QUAD, QUADS_PER_PAGE};
use wrist_workout::record::{local_start, Kind};
use wrist_workout::{Flash, Nonce, Summary, Unreadable, MAX_PAGES};

/// The log's pages as dumped, as many as the end line says: erased where the dump has nothing;
/// and the activity the watch was recording.
pub struct Dump {
    pages: u16,
    quads: Vec<Option<[u8; QUAD]>>,
    recording: Option<Nonce>,
}

impl Flash for Dump {
    type Error = ();

    fn pages(&self) -> u16 {
        self.pages
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        let i = index(self.pages, page, quad).ok_or(Unreadable)?;
        self.quads[i].ok_or(Unreadable)
    }

    fn program(&mut self, _: u16, _: u16, _: &[u8; QUAD]) -> Result<(), ()> {
        Err(())
    }

    fn erase(&mut self, _: u16) -> Result<(), ()> {
        Err(())
    }
}

fn index(pages: u16, page: u16, quad: u16) -> Option<usize> {
    (page < pages && quad < QUADS_PER_PAGE).then(|| usize::from(page) * usize::from(QUADS_PER_PAGE) + usize::from(quad))
}

/// The `[dump]` lines in `text` as the log, once their count and CRC match the end line's.
///
/// # Errors
///
/// What does not match, a line that does not read, or a log too small or too large.
pub fn parse(text: &str) -> Result<Dump, String> {
    let mut lines = Vec::new();
    for line in text.lines() {
        match wrist_workout::dump::parse(line) {
            None => {}
            Some(Err(())) => return Err(format!("a bad line: {line}")),
            Some(Ok(Parsed::End { count, crc, recording, pages })) => return log(&lines, count, crc, recording, pages),
            Some(Ok(Parsed::Quad { page, quad, read })) => lines.push((page, quad, read, line)),
        }
    }
    Err("the dump did not end".into())
}

type Line<'a> = (u16, u16, Result<[u8; QUAD], Unreadable>, &'a str);

fn log(lines: &[Line], count: u32, crc: u32, recording: Option<Nonce>, pages: u16) -> Result<Dump, String> {
    if !(2..=MAX_PAGES).contains(&pages) {
        return Err(format!("a log of {pages} pages"));
    }
    let mut quads = vec![Some([0xFF; QUAD]); usize::from(pages) * usize::from(QUADS_PER_PAGE)];
    let mut seen = vec![false; quads.len()];
    let mut tally = Tally::new(pages);
    for &(page, quad, read, line) in lines {
        let i = index(pages, page, quad).filter(|&i| !seen[i]).ok_or_else(|| format!("a place outside the log or twice: {line}"))?;
        seen[i] = true;
        tally.quad(page, quad, read).ok_or_else(|| format!("an erased quad-word dumped: {line}"))?;
        quads[i] = read.ok();
    }
    if count != tally.count() {
        return Err(format!("{} quad-words arrived of {count}", tally.count()));
    }
    if tally.crc(recording) != crc {
        return Err(format!("the dump's CRC is {:08X}, the watch's {crc:08X}", tally.crc(recording)));
    }
    Ok(Dump { pages, quads, recording })
}

/// Activity `nonce`'s FIT file as a watch running `software_version` (in hundredths) writes it,
/// and its summary.
///
/// # Errors
///
/// No such activity, the one the watch was recording, or one that does not render.
pub fn render(dump: &mut Dump, nonce: Nonce, software_version: u16) -> Result<(Vec<u8>, Summary), String> {
    if dump.recording == Some(nonce) {
        return Err(format!("activity {nonce} is being recorded: stop it first"));
    }
    let mut summary = None;
    wrist_workout::read::list(dump, |s| {
        if s.header.nonce == nonce {
            summary = Some(*s);
        }
    });
    let summary = summary.ok_or_else(|| format!("no activity {nonce} in the log"))?;
    let o = FitOptions::new(Creator::una_watch(Some(software_version)));
    let VecSink(bytes) = write_fit(dump, summary.header.id(), &o, VecSink::default()).map_err(|e| format!("activity {nonce} did not render: {e:?}"))?;
    Ok((bytes, summary))
}

/// The version in `reported`, the watch's `standalone-boot 0.6.0+local ...`, in FIT's hundredths
/// ([`fit::software_version`]).
#[must_use]
pub fn software_version(reported: &str) -> Option<u16> {
    let (_, rest) = reported.split_once("standalone-boot ")?;
    fit::software_version(rest.split(|c: char| c != '.' && !c.is_ascii_digit()).next()?)
}

/// `2026-12-10-1720-cardio-4.fit`: the activity's local start, its sport and its nonce.
#[must_use]
pub fn file_name(s: &Summary) -> String {
    let c = civil_of_seconds(local_start(s.header.start_utc, s.header.zone_quarters));
    let sport = Kind::label(&s.header);
    format!("{:04}-{:02}-{:02}-{:02}{:02}-{sport}-{}.fit", c.year, c.month, c.day, c.hour, c.minute, s.header.nonce)
}

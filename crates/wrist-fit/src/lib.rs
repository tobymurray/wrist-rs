//! The watch's workout log as `workout dump` prints it, checked whole, and an activity in it
//! rendered as the FIT file the watch would write.

use fit_encoder::VecSink;
use wrist_flash::layout::bank2::WORKOUT_LOG;
use wrist_logic::time::civil_of_seconds;
use wrist_workout::dump::{Parsed, Tally};
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::{QUAD, QUADS_PER_PAGE};
use wrist_workout::record::{local_start, Kind, KINDS};
use wrist_workout::{Flash, Summary, Unreadable};

const PAGES: u16 = WORKOUT_LOG.end - WORKOUT_LOG.start;

/// The log's pages as dumped: erased where the dump has nothing; and the activity the watch was
/// recording.
pub struct Dump {
    quads: Vec<Option<[u8; QUAD]>>,
    recording: Option<u32>,
}

impl Flash for Dump {
    type Error = ();

    fn pages(&self) -> u16 {
        PAGES
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        let i = index(page, quad).ok_or(Unreadable)?;
        self.quads[i].ok_or(Unreadable)
    }

    fn program(&mut self, _: u16, _: u16, _: &[u8; QUAD]) -> Result<(), ()> {
        Err(())
    }

    fn erase(&mut self, _: u16) -> Result<(), ()> {
        Err(())
    }
}

fn index(page: u16, quad: u16) -> Option<usize> {
    (page < PAGES && quad < QUADS_PER_PAGE).then(|| usize::from(page) * usize::from(QUADS_PER_PAGE) + usize::from(quad))
}

/// The `[dump]` lines in `text` as the log, once their count and CRC match the end line's.
///
/// # Errors
///
/// What does not match, or a line that does not read.
pub fn parse(text: &str) -> Result<Dump, String> {
    let mut quads = vec![Some([0xFF; QUAD]); usize::from(PAGES) * usize::from(QUADS_PER_PAGE)];
    let mut seen = vec![false; quads.len()];
    let mut tally = Tally::new();
    for line in text.lines() {
        match wrist_workout::dump::parse(line) {
            None => {}
            Some(Err(())) => return Err(format!("a bad line: {line}")),
            Some(Ok(Parsed::End { count, crc, recording })) => {
                if count != tally.count() {
                    return Err(format!("{} quad-words arrived of {count}", tally.count()));
                }
                if tally.crc(recording) != crc {
                    return Err(format!("the dump's CRC is {:08X}, the watch's {crc:08X}", tally.crc(recording)));
                }
                return Ok(Dump { quads, recording });
            }
            Some(Ok(Parsed::Quad { page, quad, read })) => {
                let i = index(page, quad).filter(|&i| !seen[i]).ok_or_else(|| format!("a place outside the log or twice: {line}"))?;
                seen[i] = true;
                tally.quad(page, quad, read).ok_or_else(|| format!("an erased quad-word dumped: {line}"))?;
                quads[i] = read.ok();
            }
        }
    }
    Err("the dump did not end".into())
}

/// Activity `id`'s FIT file as a watch running `software_version` (in hundredths) writes it,
/// and its summary.
///
/// # Errors
///
/// No such activity, the one the watch was recording, or one that does not render.
pub fn render(dump: &mut Dump, id: u32, software_version: u16) -> Result<(Vec<u8>, Summary), String> {
    if dump.recording == Some(id) {
        return Err(format!("activity {id} is being recorded: stop it first"));
    }
    let summary = wrist_workout::read::find(dump, id).ok_or_else(|| format!("no activity {id} in the log"))?;
    let o = FitOptions::new(Creator::una_watch(software_version));
    let VecSink(bytes) = write_fit(dump, id, &o, VecSink::default()).map_err(|e| format!("activity {id} did not render: {e:?}"))?;
    Ok((bytes, summary))
}

/// The version in `reported`, the watch's `standalone-boot 0.6.0+local ...`, in FIT's
/// hundredths: 0.6.0 is 60. None for one with a minor or patch above 9, which hundredths cannot
/// tell apart from another.
#[must_use]
pub fn software_version(reported: &str) -> Option<u16> {
    let (_, rest) = reported.split_once("standalone-boot ")?;
    let semver = rest.split(|c: char| c != '.' && !c.is_ascii_digit()).next()?;
    let mut parts = semver.split('.').map(|p| p.parse::<u16>().ok());
    let (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    if minor > 9 || patch > 9 {
        return None;
    }
    major.checked_mul(100)?.checked_add(minor * 10 + patch)
}

/// `2026-12-10-1720-cardio-4.fit`: the activity's local start, its sport and its number.
#[must_use]
pub fn file_name(s: &Summary) -> String {
    let c = civil_of_seconds(local_start(s.header.start_utc, s.header.zone_quarters));
    let sport = Kind::of(&s.header, KINDS).map_or("activity", |k| k.word);
    format!("{:04}-{:02}-{:02}-{:02}{:02}-{sport}-{}.fit", c.year, c.month, c.day, c.hour, c.minute, s.header.id)
}

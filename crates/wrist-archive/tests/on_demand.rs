//! Files made from the log while a phone reads them.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod watch;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::{pin, Pin};

use embassy_futures::block_on;
use fit_encoder::VecSink;
use watch::{over, Card, Stored, Watch};
use wrist_archive::on_demand::{make, Making, OnDemand, RECORD};
use wrist_archive::phone::list;
use wrist_flash::plan::crc32;
use wrist_sync_proto::{AckFile, ErrorCode, FileChunk, FileInfo, FileState, ListFiles, ReadFile};
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::QUAD;
use wrist_workout::{Channels, Flash, Mark, Nonce, Start, Unreadable, WorkoutId};

const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(Some(80)));
const CHUNK: u32 = 448;
/// Polls enough for any file here.
const LONG: usize = 200_000;

/// The log's own flash, read beside it, and how often.
#[derive(Clone)]
struct Beside<'a>(&'a Stored, &'a Cell<u32>);

impl Flash for Beside<'_> {
    type Error = ();

    fn pages(&self) -> u16 {
        self.0 .0.borrow_mut().flash().pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        self.1.set(self.1.get() + 1);
        self.0 .0.borrow_mut().flash().read(page, quad)
    }

    fn program(&mut self, _: u16, _: u16, _: &[u8; QUAD]) -> Result<(), ()> {
        panic!("a file is only read");
    }

    fn erase(&mut self, _: u16) -> Result<(), ()> {
        panic!("a file is only read");
    }
}

/// A watch with no archive, that has workouts of `seconds`.
fn unclaimed(pages: u16, seconds: &[u32]) -> Watch {
    let w = Watch::new(pages, common::shape(16, 600));
    let Some(Card::Mounted(a)) = w.archive.0.take() else { panic!() };
    *w.archive.0.borrow_mut() = Some(Card::Unclaimed(a.into_inner()));
    for &s in seconds {
        w.record(s);
    }
    w
}

fn file(w: &Watch, id: WorkoutId) -> Vec<u8> {
    write_fit(w.log.0.borrow_mut().flash(), id, &FIT, VecSink::default()).unwrap().0
}

type Made<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;
type Begin<'a> = &'a dyn Fn(&'a RefCell<Making>, u64) -> Made<'a>;

struct Client<'a, 'm> {
    made: RefCell<OnDemand<'a, 'm, Begin<'a>, Made<'a>>>,
    log: &'a Stored,
}

impl Client<'_, '_> {
    fn read_by(&self, id: WorkoutId, offset: u32, late: usize) -> Result<FileChunk, ErrorCode> {
        let r = ReadFile { id: id.to_u64(), record: RECORD, offset };
        let polls = Cell::new(0);
        block_on(self.made.borrow_mut().read(&r, over(late, &polls)))
    }

    fn read(&self, id: WorkoutId, offset: u32) -> Result<FileChunk, ErrorCode> {
        self.read_by(id, offset, LONG)
    }

    fn fetch(&self, id: WorkoutId) -> Result<Vec<u8>, ErrorCode> {
        let mut bytes = Vec::new();
        loop {
            let chunk = self.read(id, bytes.len() as u32)?;
            bytes.extend_from_slice(&chunk.data);
            if let Some(end) = chunk.end() {
                assert_eq!((end.size, end.crc32), (bytes.len() as u32, crc32(&bytes)));
                return Ok(bytes);
            }
            assert_eq!(chunk.data.len() as u32, CHUNK);
        }
    }

    fn ack_by(&self, id: WorkoutId, bytes: &[u8], late: usize) -> Result<(), ErrorCode> {
        let (size, crc32) = (bytes.len() as u32, crc32(bytes));
        let r = AckFile { id: id.to_u64(), record: RECORD, size, crc32 };
        let polls = Cell::new(0);
        block_on(self.made.borrow_mut().ack(self.log, &r, over(late, &polls))).map(drop)
    }

    fn ack(&self, id: WorkoutId, bytes: &[u8]) -> Result<(), ErrorCode> {
        self.ack_by(id, bytes, LONG)
    }
}

/// `check` with two phones, the names of the workouts, and how often the makers read the flash.
fn on(w: &Watch, check: impl FnOnce([Client; 2], &[WorkoutId], &Cell<u32>)) {
    let reads = Cell::new(0);
    let ids: Vec<_> = w.stored().iter().map(|s| s.header.id()).collect();
    let making = [0, 1].map(|_| RefCell::new(Making::new()));
    let begin =
        |making, id| -> Made { Box::pin(make(making, &w.log, Beside(&w.log, &reads), &FIT, id)) };
    let first = pin!(None);
    let second = pin!(None);
    let client = |making, made| Client {
        made: RefCell::new(OnDemand::new(making, made, &begin as Begin)),
        log: &w.log,
    };
    check([client(&making[0], first), client(&making[1], second)], &ids, &reads);
}

fn saved(w: &Watch, id: WorkoutId) -> bool {
    w.stored().iter().any(|s| s.header.id() == id && s.marks.saved)
}

#[test]
fn a_file_is_made_as_it_is_read_and_its_last_chunk_says_what_it_came_to() {
    let mut full = 0;
    for seconds in (1..200).chain([4000]) {
        let w = unclaimed(4, &[seconds]);
        on(&w, |[phone, _], ids, _| {
            let whole = file(&w, ids[0]);
            assert_eq!(phone.fetch(ids[0]).unwrap(), whole);
            full += u32::from((whole.len() as u32).is_multiple_of(CHUNK));
        });
    }
    assert!(full > 0, "one whose last chunk is full");
}

#[test]
fn a_read_that_goes_on_makes_nothing_twice() {
    let w = unclaimed(4, &[4000]);
    on(&w, |[phone, _], ids, reads| {
        let whole = phone.fetch(ids[0]).unwrap();
        let once = reads.replace(0);
        let last = whole.len() as u32 / CHUNK * CHUNK;
        assert_eq!(phone.read(ids[0], last).unwrap().data, whole[last as usize..]);
        assert_eq!(reads.get(), 0, "an answer that was lost");

        // To the end by leaps.
        for from in (0..whole.len()).step_by(3000) {
            let chunk = phone.read(ids[0], from as u32).unwrap();
            assert_eq!(chunk.data, whole[from..whole.len().min(from + CHUNK as usize)]);
        }
        let end = phone.read(ids[0], whole.len() as u32).unwrap();
        assert_eq!((end.data.len(), end.end().is_some()), (0, true));
        assert_eq!(reads.replace(0), once);
        assert_eq!(phone.read(ids[0], whole.len() as u32 + 1), Err(ErrorCode::Malformed));
        assert_eq!(reads.get(), 0);

        // Back, for which it begins again.
        assert_eq!(phone.read(ids[0], 1000).unwrap().data, whole[1000..1448]);
        assert!(reads.get() > once / 2);
        assert_eq!(phone.read(ids[0], 900).unwrap().data, whole[900..1348]);
        assert_eq!(phone.fetch(ids[0]).unwrap(), whole);
        assert_eq!(phone.read(ids[0], u32::MAX), Err(ErrorCode::Malformed));
    });
}

/// The request again goes on from there.
#[test]
fn what_is_not_made_in_time_is_busy_and_made_on() {
    let w = unclaimed(4, &[2000]);
    on(&w, |[phone, _], ids, reads| {
        let whole = file(&w, ids[0]);
        let mut tries = 0;
        let first = loop {
            match phone.read_by(ids[0], 0, 50) {
                Err(ErrorCode::Busy) if tries < 10_000 => tries += 1,
                read => break read.unwrap(),
            }
        };
        assert!(tries > 10, "{tries}");
        assert_eq!(first.data, whole[..448]);
        let sized = reads.get();
        phone.fetch(ids[0]).unwrap();
        assert!(reads.get() < 2 * sized + sized / 2, "{} {sized}", reads.get());
    });
}

/// None of the first file's bytes come in the second's, wherever the first was left.
#[test]
fn another_file_takes_the_place_of_the_one_being_made() {
    let w = unclaimed(4, &[40, 50]);
    let wholes: Vec<_> = w.stored().iter().map(|s| file(&w, s.header.id())).collect();
    let mut left = 0;
    for polls in 0..LONG {
        let mut done = false;
        on(&w, |[phone, _], ids, _| {
            done = phone.read_by(ids[0], 448, polls).is_ok();
            assert_eq!(phone.fetch(ids[1]).unwrap(), wholes[1], "after {polls}");
            assert_eq!(phone.ack(ids[0], &wholes[1]), Err(ErrorCode::Differs));
            assert_eq!(phone.ack(ids[0], &wholes[0]), Ok(()));
        });
        if done {
            break;
        }
        left += 1;
    }
    assert!(left > 100, "{left}");
}

#[test]
fn two_phones_read_at_once_and_neither_holds_the_other_back() {
    let w = unclaimed(4, &[2000, 1500]);
    let wholes: Vec<_> = w.stored().iter().map(|s| file(&w, s.header.id())).collect();
    for files in [[0, 0], [0, 1]] {
        on(&w, |phones, ids, reads| {
            phones[0].fetch(ids[0]).unwrap();
            let once = reads.replace(0);
            let mut got = [vec![], vec![]];
            // The second begins once the first is part way.
            for turn in 0..200 {
                for (n, phone) in phones.iter().enumerate().take(1 + usize::from(turn > 5)) {
                    let (id, whole) = (ids[files[n]], &wholes[files[n]]);
                    if got[n].len() < whole.len() {
                        let chunk = phone.read(id, got[n].len() as u32).unwrap();
                        got[n].extend_from_slice(&chunk.data);
                    }
                }
            }
            assert_eq!([&got[0], &got[1]], files.map(|n| &wholes[n]));
            assert!(reads.get() <= 2 * once, "{} {once}", reads.get());
            for (n, phone) in phones.iter().enumerate() {
                assert_eq!(phone.ack(ids[files[n]], &got[n]), Ok(()));
            }
        });
    }
}

#[test]
fn only_the_bytes_it_came_to_are_acknowledged() {
    let w = unclaimed(4, &[600, 60]);
    on(&w, |[phone, other], ids, reads| {
        let whole = phone.fetch(ids[0]).unwrap();
        let once = reads.replace(0);
        let mut changed = whole.clone();
        changed[20] ^= 1;
        for wrong in [&changed[..], &whole[1..]] {
            assert_eq!(phone.ack(ids[0], wrong), Err(ErrorCode::Differs));
        }
        let r = AckFile {
            id: ids[0].to_u64(),
            record: RECORD,
            size: whole.len() as u32 + 1,
            crc32: crc32(&whole),
        };
        let acked = block_on(phone.made.borrow_mut().ack(&w.log, &r, std::future::pending()));
        assert_eq!(acked, Err(ErrorCode::Differs));
        assert!(!saved(&w, ids[0]));
        for _ in 0..2 {
            assert_eq!(phone.ack(ids[0], &whole), Ok(()));
        }
        assert!(saved(&w, ids[0]) && !saved(&w, ids[1]));
        assert_eq!(reads.get(), 0, "known from the read");
        phone.read(ids[1], 0).unwrap();
        assert_eq!(phone.ack(ids[0], &whole), Ok(()));
        reads.set(0);

        // One that has not read it since the watch began.
        let mut tries = 0;
        let acked = loop {
            match other.ack_by(ids[0], &whole, 50) {
                Err(ErrorCode::Busy) if tries < 10_000 => tries += 1,
                acked => break acked,
            }
        };
        assert_eq!(acked, Ok(()));
        assert!(tries > 1 && reads.get() <= once, "{tries} {} {once}", reads.get());
        assert_eq!(other.fetch(ids[0]).unwrap(), whole);
    });
}

/// An acknowledgement while the same session is part way through the file.
#[test]
fn an_acknowledgement_part_way_has_the_rest_made() {
    let w = unclaimed(4, &[600]);
    let whole = file(&w, w.stored()[0].header.id());
    for polls in (0..2000).step_by(37) {
        on(&w, |[phone, _], ids, _| {
            let _ = phone.read_by(ids[0], 0, polls);
            assert_eq!(phone.ack(ids[0], &whole), Ok(()), "after {polls}");
            assert_eq!(phone.fetch(ids[0]).unwrap(), whole);
        });
    }
}

#[test]
fn a_mark_that_cannot_be_written_is_damaged() {
    let w = unclaimed(4, &[60]);
    on(&w, |[phone, _], ids, _| {
        let whole = phone.fetch(ids[0]).unwrap();
        let s = w.stored()[0];
        for seq in 1.. {
            let kept = wrist_workout::Kept { area: wrist_workout::marks::Area([9; 8]), seq };
            if w.log.0.borrow_mut().mark(&s, Mark::Kept(kept)).is_err() {
                break;
            }
        }
        // The last place is kept for `Saved` and `GivenUp`.
        w.log.0.borrow_mut().mark(&s, Mark::GivenUp).unwrap();
        assert_eq!(phone.ack(ids[0], &whole), Err(ErrorCode::Damaged));
        assert!(!saved(&w, ids[0]));
    });
}

#[test]
fn the_log_goes_on_recording_while_a_file_is_read() {
    let w = unclaimed(4, &[2000]);
    on(&w, |[phone, _], ids, _| {
        let whole = file(&w, ids[0]);
        let recorded = w.start();
        let (mut bytes, mut t) = (Vec::new(), 0);
        while bytes.len() < whole.len() {
            for _ in 0..5 {
                w.log.0.borrow_mut().heart_rate(t, Some(120)).unwrap();
                t += 1;
            }
            bytes.extend_from_slice(&phone.read(ids[0], bytes.len() as u32).unwrap().data);
        }
        assert_eq!(bytes, whole);
        assert_eq!(phone.read(recorded, 0), Err(ErrorCode::NotFound));
        assert_eq!(phone.ack(ids[0], &whole), Ok(()));
        w.log.0.borrow_mut().stop(t).unwrap();
        assert_eq!(phone.fetch(recorded).unwrap(), file(&w, recorded));
    });
}

#[test]
fn a_workout_the_log_drops_is_not_found_in_the_middle_of_its_file() {
    let w = unclaimed(2, &[2000]);
    on(&w, |[phone, other], ids, _| {
        let whole = other.fetch(ids[0]).unwrap();
        assert_eq!(phone.read(ids[0], 0).unwrap().data, whole[..448]);
        while w.stored().iter().any(|s| s.header.id() == ids[0]) {
            w.record(1000);
        }
        let mut from = 448;
        let gone = loop {
            match phone.read(ids[0], from) {
                Ok(chunk) => {
                    assert!(chunk.end().is_none());
                    let at = from as usize;
                    assert_eq!(chunk.data, whole[at..at + 448]);
                    from += CHUNK;
                }
                Err(e) => break e,
            }
        };
        assert_eq!(gone, ErrorCode::NotFound);
        assert_eq!(phone.read(ids[0], 0), Err(ErrorCode::NotFound));
        for phone in [&phone, &other] {
            assert_eq!(phone.ack(ids[0], &whole), Err(ErrorCode::NotFound));
        }
        let left = w.stored()[0].header.id();
        assert_eq!(phone.fetch(left).unwrap(), file(&w, left));
    });
}

#[test]
fn one_with_no_date_is_damaged() {
    let w = unclaimed(4, &[]);
    let start = Start {
        utc: 1,
        sport: 10,
        sub_sport: 26,
        channels: Channels::HEART_RATE,
        zone_quarters: None,
    };
    w.log.0.borrow_mut().start(Nonce::new(7).unwrap(), start).unwrap();
    w.log.0.borrow_mut().stop(1).unwrap();
    on(&w, |[phone, _], ids, _| {
        for _ in 0..2 {
            assert_eq!(phone.read(ids[0], 0), Err(ErrorCode::Damaged));
            assert_eq!(phone.ack(ids[0], &[1]), Err(ErrorCode::Damaged));
        }
    });
}

#[test]
fn one_archived_later_is_ready_once_whatever_was_read_before() {
    let w = unclaimed(4, &[60, 600]);
    let all = |cursor: &[u8]| {
        let (mut files, mut cursor) = (Vec::<FileInfo>::new(), cursor.to_vec());
        loop {
            let r = ListFiles { cursor: cursor.iter().copied().collect() };
            let page = block_on(list(&w.log, &w.archive, &r, std::future::pending())).unwrap();
            files.extend(page.files.iter().copied());
            cursor = page.cursor.to_vec();
            if !page.more {
                return (files, cursor);
            }
        }
    };
    on(&w, |[phone, _], ids, _| {
        let (files, cursor) = all(&[]);
        assert!(files.iter().all(|f| (f.state, f.synced) == (FileState::OnDemand, false)));
        let whole = phone.fetch(ids[0]).unwrap();
        phone.ack(ids[0], &whole).unwrap();
        assert!(all(&cursor).0[0].synced);
        phone.read(ids[1], 0).unwrap();

        w.claim();
        assert!(w.archive_one(true) && w.archive_one(true));
        let (files, cursor) = all(&cursor);
        let ready: Vec<_> = files.iter().map(|f| (f.id, f.state, f.synced)).collect();
        let want = [0, 1].map(|n| (ids[n].to_u64(), FileState::Ready, false));
        assert_eq!(ready, want);
        assert_eq!(all(&cursor).0, []);
        // What was offered can still be read to its end.
        assert_eq!(phone.read(ids[1], 448).unwrap().data, file(&w, ids[1])[448..896]);
    });
}

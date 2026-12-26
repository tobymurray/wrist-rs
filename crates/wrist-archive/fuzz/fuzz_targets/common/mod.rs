//! What the targets share: a card that stops at a read or write outside the area or more reads
//! than a call may make, the archive's sectors encoded apart from the crate's own encoder, and a
//! FAT32 reader that trusts nothing it reads.

#![allow(dead_code, clippy::cast_possible_truncation)]

use std::cell::RefCell;
use std::convert::Infallible;
use std::future::Future;
use std::ops::Range;
use std::rc::Rc;

use embassy_futures::block_on;
use wrist_archive::{
    claim, look, Archive, AreaId, Card, Error, Facts, File, Found, Holds, Identity, Listed, New,
    Record, Sector, Shape, Volume, SECTOR,
};
use wrist_flash::plan::crc32;

pub const PLACE: u32 = 409_600;
pub const AREA: [u8; 16] = [3; 16];
pub const SUPERBLOCKS: [u32; 2] = [0, 1024];
pub const INDEX: u32 = 2048;
/// Bytes of an input that say the area's size and what is done to it.
pub const HEAD: usize = 24;

/// The input's bytes in turn, then zeros.
pub struct In<'a>(pub &'a [u8]);

impl In<'_> {
    pub fn u8(&mut self) -> u8 {
        match self.0.split_first() {
            Some((b, rest)) => {
                self.0 = rest;
                *b
            }
            None => 0,
        }
    }

    pub fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub slots: u32,
    pub units: u32,
}

impl Geometry {
    pub fn data(self) -> u32 {
        (INDEX + 5 * self.slots).next_multiple_of(8)
    }

    pub fn sectors(self) -> u32 {
        self.data() + 8 * self.units
    }

    pub fn shape(self) -> Shape {
        Shape::new(self.sectors(), self.slots).unwrap()
    }
}

struct Inner {
    held: Vec<[u8; SECTOR]>,
    reads: u32,
    budget: u32,
    within: Range<u32>,
    written: Vec<u32>,
}

/// A card in RAM. It panics at a sector outside the area or outside what the call may touch, and
/// at more reads than the call may make.
#[derive(Clone)]
pub struct Guard(Rc<RefCell<Inner>>);

fn noise(at: u32) -> [u8; SECTOR] {
    let mut x = u64::from(at) << 32 ^ 0x9E37_79B9_7F4A_7C15;
    core::array::from_fn(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()[3]
    })
}

thread_local! {
    /// What a card holds before it is written, made once.
    static NOISE: RefCell<Vec<[u8; SECTOR]>> = const { RefCell::new(Vec::new()) };
}

impl Guard {
    pub fn new(sectors: u32) -> Self {
        Self(Rc::new(RefCell::new(Inner {
            held: NOISE.with(|all| {
                let mut all = all.borrow_mut();
                let held = all.len() as u32;
                all.extend((held..sectors).map(noise));
                all[..sectors as usize].to_vec()
            }),
            reads: 0,
            budget: u32::MAX,
            within: 0..sectors,
            written: Vec::new(),
        })))
    }

    pub fn sectors(&self) -> u32 {
        self.0.borrow().held.len() as u32
    }

    pub fn set(&self, at: u32, s: [u8; SECTOR]) {
        self.0.borrow_mut().held[at as usize] = s;
    }

    pub fn get(&self, at: u32) -> [u8; SECTOR] {
        self.0.borrow().held[at as usize]
    }

    /// The sectors written since this was last asked.
    pub fn written(&self) -> Vec<u32> {
        std::mem::take(&mut self.0.borrow_mut().written)
    }

    /// Runs one call, which may read `budget` sectors and touch only those `within`.
    pub fn run<T>(&self, budget: u32, within: Range<u32>, call: impl Future<Output = T>) -> T {
        {
            let mut inner = self.0.borrow_mut();
            (inner.reads, inner.budget, inner.within) = (0, budget, within);
        }
        block_on(call)
    }
}

impl Card for Guard {
    type Error = Infallible;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Infallible> {
        let mut inner = self.0.borrow_mut();
        for (at, s) in (u64::from(at)..).zip(out) {
            assert!(
                inner.within.contains(&(at.min(u64::from(u32::MAX)) as u32))
                    && at < inner.held.len() as u64,
                "sector {at} read outside {:?}",
                inner.within
            );
            inner.reads += 1;
            assert!(
                inner.reads <= inner.budget,
                "more than {} sectors read in a call",
                inner.budget
            );
            s.0 = inner.held[at as usize];
        }
        Ok(())
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Infallible> {
        let mut inner = self.0.borrow_mut();
        for (at, s) in (u64::from(at)..).zip(data) {
            assert!(
                inner.within.contains(&(at.min(u64::from(u32::MAX)) as u32))
                    && at < inner.held.len() as u64,
                "sector {at} written outside {:?}",
                inner.within
            );
            inner.held[at as usize] = s.0;
            inner.written.push(at as u32);
        }
        Ok(())
    }
}

/// A sector as the archive writes one: the magic, kind, version, area, number and fields, with
/// the CRC-32 of all before it at the end.
pub fn sector(kind: u8, version: u8, area: [u8; 16], seq: u32, fields: &[u8]) -> [u8; SECTOR] {
    let mut s = [0; SECTOR];
    let head = [&b"WRAR"[..], &[kind, version], &area, &seq.to_le_bytes(), fields].concat();
    s[..head.len()].copy_from_slice(&head);
    seal(&mut s);
    s
}

pub fn seal(s: &mut [u8; SECTOR]) {
    let crc = crc32(&s[..SECTOR - 4]);
    s[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
}

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn superblock_fields(place: u32, sectors: u32, slots: u32) -> Vec<u8> {
    words(&[place, sectors, slots])
}

pub fn intent_fields(start: u32, units: u32, tail: u32, id: u32) -> Vec<u8> {
    // The activity's number, its start, channels, sport, sub-sport and zone.
    [
        &words(&[start, units, tail, id, 1_790_000_000u32.wrapping_add(id)])[..],
        &[1, 0, 10, 26, 0xEC],
    ]
    .concat()
}

pub fn commit_fields(
    intent: u32,
    start: u32,
    units: u32,
    tail: u32,
    fit_len: u32,
    raw_len: u32,
) -> Vec<u8> {
    [&words(&[intent, start, units, tail, fit_len, 0, raw_len, 0, 60, 1])[..], &[1, 100, 150]]
        .concat()
}

pub fn crc_at_end(s: &[u8; SECTOR]) -> u32 {
    le(&s[SECTOR - 4..])
}

fn flat(sectors: &[Sector]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(sectors.len() * SECTOR);
    for s in sectors {
        bytes.extend_from_slice(&s.0);
    }
    bytes
}

pub fn le(b: &[u8]) -> u32 {
    b.iter().rev().fold(0, |v, &b| v << 8 | u32::from(b))
}

fn sport(_: u8, _: u8) -> &'static str {
    "row"
}

fn data_of(shape: Shape) -> u32 {
    (INDEX + 5 * shape.slots()).next_multiple_of(8)
}

/// Where record `seq` has the two copies of its intent.
pub fn intents(slots: u32, seq: u32) -> [u32; 2] {
    [INDEX + 4 * (seq % slots), INDEX + 4 * slots + seq % slots]
}

/// The most sectors one call that is not a listing or a read of data may read.
fn some(card: &Guard) -> u32 {
    8 * ((card.sectors() - INDEX) / 4) + 64
}

/// The same for a call that may first tell what a record never finished wrote over.
fn more(card: &Guard) -> u32 {
    some(card) + card.sectors()
}

/// Looks, mounts, lists and reads everything, the drive too with a table of `table` files: the
/// archive and its records, if there is one. Nothing may be written.
pub fn reading(card: &Guard, table: usize) -> Option<(Archive<Guard>, Vec<Record>)> {
    let sectors = card.sectors();
    let (some, more) = (some(card), more(card));
    card.written();
    // Both copies of the superblock, and what is beside the first.
    let found = card.run(2 + 63, 0..INDEX, look(&mut card.clone(), PLACE, sectors)).unwrap();
    let Ok(mut a) = card.run(more, 0..sectors, Archive::mount(card.clone(), PLACE, sectors)) else {
        assert!(card.written().is_empty(), "a mount wrote");
        return None;
    };
    assert_eq!(found, Found::Archive(a.area()));
    let (slots, units) = (a.shape().slots(), a.shape().units());
    let data = data_of(a.shape());
    assert!(data + 8 * units <= sectors);
    let index = INDEX..data;

    let (mut list, mut unread): (Vec<Record>, Vec<u32>) = (Vec::new(), Vec::new());
    let mut last = 0;
    while let Some(listed) = card.run(some, index.clone(), a.next(last)).unwrap() {
        let seq = match listed {
            Listed::Record(r) => {
                list.push(r);
                r.seq
            }
            Listed::Unread(seq) => {
                assert_eq!(card.run(some, index.clone(), a.record(seq)), Err(Error::Unread));
                unread.push(seq);
                seq
            }
        };
        assert!(seq > last, "record {seq} is listed twice");
        last = seq;
        // The next number's too, if nothing reads in the slot it shares with the oldest.
        assert!(list.len() + unread.len() <= slots as usize + 1, "more records than slots");
    }
    for seq in [0, 1, u32::MAX - 1, u32::MAX] {
        match card.run(some, index.clone(), a.record(seq)) {
            Ok(Some(r)) => assert!(list.contains(&r), "record {seq} is held and not listed"),
            Ok(None) => {}
            Err(e) => assert!(e == Error::Unread && unread.contains(&seq), "{e:?}"),
        }
    }
    let room = card.run(some, index.clone(), a.room()).unwrap();
    assert!(room.units <= units && room.records <= slots);
    for r in &list {
        assert_eq!(card.run(some, index.clone(), a.record(r.seq)).unwrap(), Some(*r));
        let raw = (r.commit.raw_len, r.commit.raw_crc);
        match card.run(more, 0..sectors, a.holds(&r.identity, raw.0, raw.1)) {
            Ok(Holds::Record(h)) => assert!(h.seq >= r.seq),
            // There may be a newer record.
            Err(Error::Unread) => {}
            other => panic!("record {} is not held: {other:?}", r.seq),
        }
        for (raw, len) in [(false, r.commit.fit_len), (true, r.commit.raw_len)] {
            let n = len.div_ceil(4096) * 8;
            let mut out = vec![Sector::ZERO; n as usize];
            card.run(n, data..sectors, a.read(r, raw, 0, &mut out)).unwrap();
            let past = card.run(0, 0..0, a.read(r, raw, n, &mut [Sector::ZERO]));
            assert_eq!(past, Err(Error::Length));
        }
    }

    let mut files = vec![File::default(); table];
    let volume =
        card.run((slots + 2) * some, index, Volume::open(&mut a, &mut files, sport)).unwrap();
    walk(card, &mut a, &volume, &list);
    assert!(card.written().is_empty(), "reading wrote");
    Some((a, list))
}

struct Reader<'a> {
    card: &'a Guard,
    archive: &'a mut Archive<Guard>,
    volume: &'a Volume<'a>,
    data: Range<u32>,
}

impl Reader<'_> {
    fn sectors(&mut self, at: u32, n: u32) -> Vec<u8> {
        let mut out = vec![Sector([0xAA; SECTOR]); n as usize];
        self.card.run(n, self.data.clone(), self.volume.read(self.archive, at, &mut out)).unwrap();
        flat(&out)
    }
}

/// Reads the drive as a computer would, by what its own sectors say: no chain may leave the
/// volume, loop, share a cluster or be shorter than its file, and each file is its record's.
pub fn walk(card: &Guard, archive: &mut Archive<Guard>, volume: &Volume<'_>, list: &[Record]) {
    let data = data_of(archive.shape())..card.sectors();
    let total = volume.sectors();
    let mut r = Reader { card, archive, volume, data: data.clone() };
    let boot = r.sectors(0, 1);
    assert_eq!((le(&boot[11..13]), boot[13], boot[16]), (512, 8, 2));
    let (reserved, table) = (le(&boot[14..16]), le(&boot[36..40]));
    assert_eq!(le(&boot[32..36]), total);
    let first = reserved + 2 * table;
    assert!(first < total);
    let clusters = (total - first) / 8;
    assert!(clusters >= 65_525 && (clusters + 2) * 4 <= table * 512);
    let fat = r.sectors(reserved, table);
    for sector in [0, 1, table / 2, table - 1] {
        let at = sector as usize * SECTOR;
        assert!(
            fat[at..at + SECTOR] == r.sectors(reserved + table + sector, 1),
            "the tables differ"
        );
    }
    let next = |c: u32| le(&fat[c as usize * 4..][..4]) & 0x0FFF_FFFF;
    let mut seen = vec![false; clusters as usize + 2];
    let mut chain = |mut c: u32| {
        let mut all = Vec::new();
        loop {
            assert!((2..clusters + 2).contains(&c), "cluster {c} is outside the volume");
            assert!(
                !std::mem::replace(&mut seen[c as usize], true),
                "cluster {c} is in two chains"
            );
            all.push(c);
            match next(c) {
                0x0FFF_FFF8.. => return all,
                n => c = n,
            }
        }
    };
    let bytes = |r: &mut Reader, chain: &[u32]| {
        let mut all = Vec::new();
        for c in chain {
            all.extend_from_slice(&r.sectors(first + (c - 2) * 8, 8));
        }
        all
    };
    let start = |e: &[u8]| le(&e[20..22]) << 16 | le(&e[26..28]);

    let root = chain(le(&boot[44..48]));
    let root = bytes(&mut r, &root);
    assert_eq!(root[32 + 11], 0x10);
    let folder = chain(start(&root[32..]));
    let folder = bytes(&mut r, &folder);
    let mut files = 0;
    let mut ended = false;
    for e in folder.chunks(32) {
        if e[0] == 0 {
            ended = true;
            break;
        }
        if e[0] == 0xE5 || e[11] == 0x0F || e[11] & 0x10 != 0 {
            continue;
        }
        files += 1;
        let len = le(&e[28..32]);
        let clusters = chain(start(e));
        assert_eq!(clusters.len() as u32, len.div_ceil(4096), "a file's chain is not its length");
        let seq = u32::from_str_radix(std::str::from_utf8(&e[1..8]).unwrap(), 16).unwrap();
        let record = list.iter().find(|r| r.seq & 0x0FFF_FFFF == seq).expect("a file of no record");
        assert_eq!(record.commit.fit_len, len);
        let mut held = vec![Sector::ZERO; clusters.len() * 8];
        card.run(u32::MAX, data.clone(), r.archive.read(record, false, 0, &mut held)).unwrap();
        let held = flat(&held);
        assert!(bytes(&mut r, &clusters) == held, "file {seq} is not its record");
    }
    assert!(ended || folder.len() % 4096 == 0);
    assert_eq!(files, volume.files());
    assert!(files <= list.len());
    let mut last = 2;
    for ((c, word), seen) in (0..).zip(fat.chunks_exact(4)).zip(&seen).skip(2) {
        assert_eq!(word != [0; 4], *seen, "cluster {c} is used by no file, or free in one");
        if *seen {
            last = c;
        }
    }

    // The sectors before the tables, and from the tables' end to the last file's, alone and
    // among others.
    for (from, to) in [(0, reserved + 2), (first - 3, (first + (last + 2) * 8).min(total))] {
        let mut one = Vec::new();
        for at in from..to {
            one.extend_from_slice(&r.sectors(at, 1));
        }
        for n in [7, 64] {
            let mut many = Vec::new();
            for at in (from..to).step_by(n) {
                many.extend_from_slice(&r.sectors(at, (n as u32).min(to - at)));
            }
            assert!(many == one, "{n} sectors at a time read otherwise");
        }
    }
    assert!(r.sectors(total - 9, 9).iter().all(|&b| b == 0));
    for (at, n) in [(total - 1, 2), (total, 1), (u32::MAX, 1)] {
        let mut out = vec![Sector::ZERO; n];
        assert_eq!(card.run(0, 0..0, volume.read(r.archive, at, &mut out)), Err(Error::Length));
    }
}

fn pattern(n: u32, salt: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u8 ^ salt) | 1).collect()
}

fn new(id: u32, fit: &[u8], raw: &[u8]) -> New {
    New {
        identity: Identity {
            id,
            start_utc: 1_790_000_000u32.wrapping_add(id),
            zone_quarters: Some(-20),
            sport: 10,
            sub_sport: 26,
            channels: 1,
        },
        facts: Facts { duration: 60, laps: 1, heart_rate: Some((100, 150)) },
        fit_len: fit.len() as u32,
        raw_len: raw.len() as u32,
        raw_crc: crc32(raw),
    }
}

/// Appends as the watch does. It may fail, and may write only its slot and its run.
fn append(
    card: &Guard,
    a: &mut Archive<Guard>,
    new: New,
    bytes: &[u8],
) -> Result<u32, Error<Infallible>> {
    let (slots, data) = (a.shape().slots(), data_of(a.shape()));
    let (index, all) = (INDEX..data, 0..card.sectors());
    let mut unit = [Sector::ZERO; 8];
    card.written();
    let mut w = card.run(more(card), 0..card.sectors(), a.begin(&mut unit, new))?;
    let begun = card.written();
    for piece in bytes.chunks(300) {
        card.run(0, data..card.sectors(), w.write(piece))?;
    }
    let seq = card.run(card.sectors(), all, w.finish())?;
    // Its own intent, and what a spoiled copy of the one before or of the superblock is made.
    let may = [SUPERBLOCKS, intents(slots, seq), intents(slots, seq - 1)].concat();
    assert!(begun.iter().all(|at| may.contains(at)), "{begun:?}");
    assert!(card.written().iter().all(|&at| at >= data || at == intents(slots, seq)[0] + 1));
    let held = card.run(some(card), index, a.record(seq)).unwrap();
    assert!(
        held.is_some_and(|r| r.identity == new.identity),
        "record {seq} was kept and is not held"
    );
    Ok(seq)
}

/// Confirms record `seq` as `new`: only its commit may be written.
fn confirm(card: &Guard, a: &mut Archive<Guard>, seq: u32, new: New, bytes: &[u8]) {
    let commit = intents(a.shape().slots(), seq)[0] + 1;
    let mut unit = [Sector::ZERO; 8];
    card.written();
    let done = card.run(u32::MAX, 0..card.sectors(), async {
        let mut w = a.confirm(&mut unit, seq, new).await?;
        w.write(bytes).await?;
        w.finish().await
    });
    assert!(done.is_err() || done == Ok(seq));
    assert!(card.written().iter().all(|&at| done.is_ok() && at == commit));
}

fn len(how: u8, v: u32) -> u32 {
    match how % 8 {
        0 => 0,
        n @ 1..=5 => u32::from(n) * 4096 - v % 4096,
        6 => v,
        _ => u32::MAX - v % 4096,
    }
}

/// Appends, marks and repairs as `head` says, then reads everything again.
pub fn writing(
    card: &Guard,
    mut a: Archive<Guard>,
    list: &[Record],
    head: &mut In<'_>,
    table: usize,
) {
    let sectors = card.sectors();
    for _ in 0..3 {
        let (op, x, y, z, v) = (head.u8(), head.u8(), head.u8(), head.u8(), head.u32());
        card.written();
        match op % 4 {
            0 => {}
            1 => {
                let (fit_len, raw_len) = (len(x, v), len(y, v >> 12));
                let whole = fit_len.checked_add(raw_len).is_some_and(|n| n <= 8 * 4096 * 24);
                let (fit, raw) = if whole {
                    (pattern(fit_len, x), pattern(raw_len, y))
                } else {
                    (Vec::new(), Vec::new())
                };
                let mut new = New { fit_len, raw_len, ..new(v, &fit, &raw) };
                new.raw_crc ^= u32::from(z & 1);
                let mut bytes = [fit, raw].concat();
                match z >> 1 & 3 {
                    1 => drop(bytes.pop()),
                    2 => bytes.push(0),
                    _ => {}
                }
                if op & 0x80 != 0 {
                    let seq = list.get(usize::from(op >> 2 & 31)).map_or(v, |r| r.seq);
                    if let Some(r) = list.iter().find(|r| r.seq == seq) {
                        new.identity = r.identity;
                    }
                    confirm(card, &mut a, seq, new, &bytes);
                } else if append(card, &mut a, new, &bytes).is_err() {
                    match card.run(
                        more(card),
                        0..sectors,
                        Archive::mount(card.clone(), PLACE, sectors),
                    ) {
                        Ok(again) => a = again,
                        Err(_) => return,
                    }
                }
            }
            2 => {
                let seq = match list.get(usize::from(x)) {
                    Some(r) => r.seq,
                    None => v,
                };
                let slot = INDEX + 4 * (seq % a.shape().slots());
                let done = card.run(more(card), 0..sectors, a.mark_exported(seq));
                assert!(card.written().iter().all(|&at| done.is_ok() && at == slot + 2));
            }
            _ => {
                let give_up = op & 0x80 != 0;
                if give_up {
                    let _ = card.run(2 * more(card), 0..sectors, a.give_up_unread());
                } else {
                    let _ = card.run(more(card), 0..sectors, a.repair());
                }
                let slots = a.shape().slots();
                assert!(card.written().iter().all(|&at| {
                    SUPERBLOCKS.contains(&at)
                        || (0..slots).any(|slot| {
                            let [first, copy] = intents(slots, slot);
                            [first, copy].contains(&at) || (give_up && at == first + 1)
                        })
                }));
            }
        }
    }
    reading(card, table);
}

/// What a field of an entry is: any number, or one near where the archive's own sums turn.
fn val(input: &mut In<'_>, g: Geometry, top: u32, slot: u32) -> u32 {
    let (how, v) = (input.u8(), input.u32());
    match how % 8 {
        0 => v,
        1 => u32::MAX - [0, 0, 1, 2][v as usize % 4],
        2 => v % 16,
        3 => top.wrapping_add(v % 16).wrapping_sub(8),
        4 => g.slots.wrapping_mul(v % 4).wrapping_add(v / 4 % 5).wrapping_sub(2),
        5 => g.units.wrapping_add(v % 8).wrapping_sub(4),
        6 => (v % 8 * 4096).wrapping_add(v / 8 % 5).wrapping_sub(2),
        // A number that goes in `slot`.
        _ => {
            let lap =
                [0, top / g.slots, u32::MAX / g.slots - 1, u32::MAX / g.slots][v as usize % 4];
            lap.wrapping_mul(g.slots).wrapping_add(slot)
        }
    }
}

/// An area the archive's own code claimed and filled as `head` and `body` say, with the entries
/// `body` then lists put over it, each under a CRC that holds unless it asks otherwise.
pub fn built(head: &mut In<'_>, body: &mut In<'_>) -> (Guard, usize) {
    let g = Geometry { slots: 2 + u32::from(head.u8()) % 39, units: 1 + u32::from(head.u8()) % 24 };
    let table = usize::from(head.u8() % 12);
    let card = Guard::new(g.sectors());
    let mut unit = [Sector::ZERO; 8];
    block_on(claim(&mut card.clone(), PLACE, g.shape(), AreaId(AREA), &mut unit)).unwrap();
    let mut a = block_on(Archive::mount(card.clone(), PLACE, g.sectors())).unwrap();
    let mut top = 0;
    for id in 1..=u32::from(body.u8() % 64) {
        let how = body.u8();
        let fit = pattern(u32::from(how % 4) * 4096 + 4096 - u32::from(how >> 4), how);
        let raw = pattern(u32::from(how >> 2 & 3) * 2048, !how);
        let Ok(seq) = append(&card, &mut a, new(id, &fit, &raw), &[fit, raw].concat()) else {
            break;
        };
        top = seq;
        if how & 0x80 != 0 {
            block_on(a.mark_exported(seq)).unwrap();
        }
    }
    drop(a);

    for _ in 0..body.u8() % 32 {
        let (kind, at, odd) = (body.u8(), body.u8(), body.u8());
        let slot = u32::from(at) % g.slots;
        let seq = val(body, g, top, slot);
        let slot_at = |seq: u32| INDEX + 4 * if odd & 1 == 0 { seq % g.slots } else { slot };
        let within = |natural: u32| if odd & 2 == 0 { natural } else { u32::from(at >> 6) };
        let area = if odd >> 2 & 7 == 7 { [4; 16] } else { AREA };
        let version = if odd >> 5 & 3 == 3 { 1 } else { 2 };
        // The copy of what goes in a slot's first sector, unless one alone is asked for.
        let copy = |at: u32| {
            let slot = (at - INDEX) / 4;
            (at < INDEX + 4 * g.slots && at.is_multiple_of(4) && odd & 0x20 == 0)
                .then_some(INDEX + 4 * g.slots + slot)
        };
        let put = |at: u32, mut s: [u8; SECTOR]| {
            if odd >> 7 != 0 && kind & 0x80 != 0 {
                s[SECTOR - 1] ^= 1;
            }
            card.set(at, s);
            if let Some(copy) = at.checked_sub(INDEX).and_then(|_| copy(at)) {
                card.set(copy, s);
            }
            s
        };
        match kind % 8 {
            0 => {
                put(slot_at(seq) + within(0), noise(seq));
            }
            1 => {
                let (place, sectors, slots) = match at % 4 {
                    0 => (PLACE, g.sectors(), val(body, g, top, slot)),
                    1 => (PLACE, val(body, g, top, slot), g.slots),
                    2 => (val(body, g, top, slot), g.sectors(), g.slots),
                    _ => (PLACE, g.sectors(), g.slots),
                };
                let seq = if odd & 1 == 0 { 0 } else { seq };
                let fields = superblock_fields(place, sectors, slots);
                put(SUPERBLOCKS[usize::from(at >> 7)], sector(1, version, area, seq, &fields));
            }
            2 => {
                let (start, units, tail) =
                    (val(body, g, top, slot), val(body, g, top, slot), val(body, g, top, slot));
                let fields = intent_fields(start, units, tail, seq);
                put(slot_at(seq) + within(0), sector(2, version, area, seq, &fields));
            }
            3 => {
                let intent = match body.u8() % 4 {
                    0 => body.u32(),
                    _ => crc_at_end(&card.get(slot_at(seq))),
                };
                let (start, units, tail) =
                    (val(body, g, top, slot), val(body, g, top, slot), val(body, g, top, slot));
                let (fit_len, raw_len) = (val(body, g, top, slot), val(body, g, top, slot));
                let fields = commit_fields(intent, start, units, tail, fit_len, raw_len);
                put(slot_at(seq) + within(1), sector(3, version, area, seq, &fields));
            }
            4 => {
                put(slot_at(seq) + within(2), sector(4, version, area, seq, &[]));
            }
            5 => {
                put(slot_at(seq) + within(3), sector(9, version, area, seq, &[]));
            }
            // A whole record: an intent, its commit, and the mark if asked.
            _ => {
                let (how, back) = (body.u8(), body.u8());
                let (fit, raw) = (u32::from(how % 4), u32::from(how >> 2 & 3));
                let start = val(body, g, top, slot);
                let units = if how & 0x40 == 0 { fit + raw } else { val(body, g, top, slot) };
                let tail = if how & 0x80 == 0 {
                    seq.wrapping_sub(u32::from(back) % (g.slots + 2))
                } else {
                    val(body, g, top, slot)
                };
                let (fit_len, raw_len) =
                    ((fit * 4096).saturating_sub(u32::from(back >> 4)), raw * 4096);
                let intent = put(
                    slot_at(seq) + within(0),
                    sector(2, version, area, seq, &intent_fields(start, units, tail, seq)),
                );
                let fields =
                    commit_fields(crc_at_end(&intent), start, units, tail, fit_len, raw_len);
                put(slot_at(seq) + within(1), sector(3, version, area, seq, &fields));
                if back & 8 != 0 {
                    put(slot_at(seq) + within(2), sector(4, version, area, seq, &[]));
                }
            }
        }
    }
    (card, table)
}

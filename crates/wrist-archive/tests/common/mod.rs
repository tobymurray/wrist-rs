//! The archive used as the watch does, and its sectors encoded apart from the crate: what a card
//! made on purpose could hold.

#![allow(dead_code)]

use std::cell::RefCell;

use embassy_futures::block_on;
use wrist_archive::fake::Alone;
use wrist_archive::{
    Archive, AreaId, Card, Draft, Error, Facts, File, Holds, Listed, New, Part, Raw, Record, Room,
    Search, Sector, Shape, Turns, Volume, What, SECTOR,
};
use wrist_flash::plan::crc32;
use wrist_workout::Header;

const NO_UNIT: [Sector; 8] = [Sector::ZERO; 8];

/// What the captures' part takes of the areas [`shape`] gives.
const CAPTURES: u32 = 1024 + 16 + 8;

/// An area whose first part has `slots` and `units`, and the captures' the least it can.
pub fn shape(slots: u32, units: u32) -> Shape {
    let s = Shape::new(end(slots, units) + CAPTURES, slots, 2, 1).unwrap();
    assert_eq!(Shape::new(s.sectors() - 8, slots, 2, 1).is_some(), units > 1);
    s
}

/// An area of two parts, each of `slots` and `units`.
pub fn halves(slots: u32, units: u32) -> Shape {
    let index = data(slots) - 2048;
    let sectors = end(slots, units) + 1024 + index + 8 * units;
    Shape::new(sectors, slots, slots, units).unwrap()
}

/// Where the first part of the area ends.
pub fn end(slots: u32, units: u32) -> u32 {
    data(slots) + 8 * units
}

pub fn claim<C: Card>(
    card: &mut C,
    place: u32,
    shape: Shape,
    area: AreaId,
) -> Result<(), Error<C::Error>> {
    block_on(wrist_archive::claim(card, place, shape, area, &mut { NO_UNIT }))
}

/// Where the first part's data starts, after an index of `slots`.
pub fn data(slots: u32) -> u32 {
    (2048 + 5 * slots).next_multiple_of(8)
}

/// Where record `seq` has the first and the second copy of its intent.
pub fn intents(slots: u32, seq: u32) -> [u32; 2] {
    [2048 + 4 * (seq % slots), 2048 + 4 * slots + seq % slots]
}

thread_local! {
    static TURNS: &'static Turns = wrist_archive::fake::turns();
}

/// This test's, for every archive it mounts: they outlive a mount as they do on the watch.
pub fn turns() -> &'static Turns {
    TURNS.with(|t| *t)
}

pub fn mount_part<C: Card>(
    card: C,
    place: u32,
    sectors: u32,
    part: Part,
    turns: &'static Turns,
) -> Result<Archive<C>, Error<C::Error>> {
    block_on(Archive::mount(card, place, sectors, part, turns))
}

/// The first part, which takes captures too.
pub fn mount<C: Card>(card: C, place: u32, sectors: u32) -> Result<Archive<C>, Error<C::Error>> {
    block_on(Archive::mount(card, place, sectors, Part::Mixed, turns()))
}

/// What a workout's record says of it.
pub trait Workout {
    fn header(&self) -> Header;
    fn facts(&self) -> Facts;
    fn raw(&self) -> Raw;
}

impl Workout for Record {
    fn header(&self) -> Header {
        let What::Workout { header, .. } = self.what else { panic!("{self:?} is no workout") };
        header
    }

    fn facts(&self) -> Facts {
        let What::Workout { facts, .. } = self.what else { panic!("{self:?} is no workout") };
        facts
    }

    fn raw(&self) -> Raw {
        let What::Workout { raw, .. } = self.what else { panic!("{self:?} is no workout") };
        raw
    }
}

/// Gives a draft its bytes, in pieces that fall across sectors and the parts' ends, and commits it.
pub async fn finish<C: Card>(
    a: &mut Archive<C>,
    mut d: Draft<'_>,
    bytes: &[u8],
) -> Result<u32, Error<C::Error>> {
    for piece in bytes.chunks(300) {
        a.write(&mut d, piece).await?;
    }
    while !a.verify(&mut d).await? {}
    a.commit(d).await
}

/// Begins a record and writes it whole.
pub fn append<C: Card>(a: &mut Archive<C>, new: New, bytes: &[u8]) -> Result<u32, Error<C::Error>> {
    append_with(a, new, bytes, || {})
}

/// As [`append`], with something done once it has begun.
pub fn append_with<C: Card>(
    a: &mut Archive<C>,
    new: New,
    bytes: &[u8],
    begun: impl FnOnce(),
) -> Result<u32, Error<C::Error>> {
    let mut unit = NO_UNIT;
    block_on(async {
        let turn = a.turns().turn().await;
        let d = a.draft(turn, &mut unit, new).await?;
        begun();
        finish(a, d, bytes).await
    })
}

/// As [`append`], against what record `seq` holds.
pub fn confirm<C: Card>(
    a: &mut Archive<C>,
    seq: u32,
    new: New,
    bytes: &[u8],
) -> Result<u32, Error<C::Error>> {
    let mut unit = NO_UNIT;
    block_on(async {
        let turn = a.turns().turn().await;
        let d = a.confirm(turn, &mut unit, seq, new).await?;
        finish(a, d, bytes).await
    })
}

pub fn holds<C: Card>(a: &mut Archive<C>, header: Header) -> Result<Holds, Error<C::Error>> {
    let mut search = Search::new(header);
    loop {
        if let Some(held) = block_on(a.holds_step(&mut search))? {
            return Ok(held);
        }
    }
}

/// Keeps a workout as the watch does: once, whatever a cut left of it.
pub fn keep<C: Card>(a: &mut Archive<C>, new: New, bytes: &[u8]) -> Result<u32, Error<C::Error>> {
    match holds(a, new.header)? {
        Holds::Record(r) => Ok(r.seq),
        Holds::Unread(seq) => match confirm(a, seq, new, bytes) {
            Err(Error::Differs) => append(a, new, bytes),
            other => other,
        },
        Holds::No => append(a, new, bytes),
    }
}

pub fn next<C: Card>(a: &mut Archive<C>, seq: u32) -> Result<Option<Listed>, Error<C::Error>> {
    let listed = block_on(wrist_archive::next(&Alone::new(a), seq))?;
    if let Some(Listed::Record(r)) = listed {
        if let Err(why) = wrist_archive::fake::sound(a.part(), r.seq) {
            panic!("{why}");
        }
    }
    let broken = wrist_archive::fake::broken();
    assert!(broken.is_empty(), "{broken:?}");
    Ok(listed)
}

pub fn room<C: Card>(a: &mut Archive<C>) -> Result<Room, Error<C::Error>> {
    block_on(wrist_archive::room(&Alone::new(a)))
}

/// The drive over an archive's two parts, the captures' mounted on a copy of the card.
pub struct Drive<'a, C: Card> {
    volume: Volume<'a>,
    captures: RefCell<Archive<C>>,
}

impl<C: Card> Drive<'_, C> {
    pub fn files(&self) -> usize {
        self.volume.files()
    }

    pub fn sectors(&self) -> u32 {
        self.volume.sectors()
    }

    #[allow(clippy::await_holding_refcell_ref, reason = "no other task has it")]
    pub async fn read(
        &self,
        a: &mut Archive<C>,
        at: u32,
        out: &mut [Sector],
    ) -> Result<(), Error<C::Error>> {
        let mut captures = self.captures.borrow_mut();
        self.volume.read(&Alone::new(a), &Alone::new(&mut captures), at, out).await
    }
}

pub fn volume<'a, C: Card + Clone>(
    a: &mut Archive<C>,
    table: &'a mut [File],
) -> Result<Drive<'a, C>, Error<C::Error>> {
    let card = wrist_archive::fake::card(a).clone();
    let (sectors, turns) = (a.shape().sectors(), wrist_archive::fake::turns());
    let mut captures = mount_part(card, 409_600, sectors, Part::Captures, turns)?;
    let volume = block_on(Volume::open(&Alone::new(a), &Alone::new(&mut captures), table))?;
    Ok(Drive { volume, captures: RefCell::new(captures) })
}

pub fn give_up<C: Card>(a: &mut Archive<C>) -> Result<u32, Error<C::Error>> {
    let turn = block_on(a.turns().turn());
    block_on(a.give_up_unread(turn))
}

/// Marks record `seq`, as it is, copied off.
pub fn export<C: Card>(a: &mut Archive<C>, seq: u32) -> Result<(), Error<C::Error>> {
    let r = block_on(a.record(seq))?.ok_or(Error::NoSuchRecord)?;
    block_on(a.mark_exported(&r))
}

/// The records listed, in turn, and those that do not read.
pub fn list<C: Card<Error = E>, E: std::fmt::Debug>(a: &mut Archive<C>) -> (Vec<Record>, Vec<u32>) {
    let (mut all, mut unread) = (Vec::new(), Vec::new());
    let mut last = 0;
    while let Some(listed) = next(a, last).unwrap() {
        let seq = match listed {
            Listed::Record(r) => {
                all.push(r);
                r.seq
            }
            Listed::Unread(seq, _) => {
                unread.push(seq);
                seq
            }
        };
        assert!(seq > last, "record {seq} is listed twice");
        last = seq;
    }
    (all, unread)
}

/// A sector of `kind` with `fields`, under a CRC that holds.
pub fn sector(kind: u8, area: [u8; 16], seq: u32, fields: &[u32], rest: &[u8]) -> Sector {
    let fields: Vec<u8> = fields.iter().flat_map(|v| v.to_le_bytes()).collect();
    let head = [&b"WRAR"[..], &[kind, 3], &area, &seq.to_le_bytes(), &fields, rest].concat();
    let mut s = [0; SECTOR];
    s[..head.len()].copy_from_slice(&head);
    let crc = crc32(&s[..SECTOR - 4]);
    s[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
    Sector(s)
}

pub fn superblock(area: [u8; 16], place: u32, sectors: u32, slots: u32) -> Sector {
    sector(1, area, 0, &[place, sectors, slots, 2, 1], &[])
}

/// A row's of nonce `seq`, or of the last nonce if `seq` is past it, in the zone five hours behind.
pub fn intent(area: [u8; 16], seq: u32, run: (u32, u32), tail: u32) -> Sector {
    sector(
        2,
        area,
        seq,
        &[run.0, run.1, tail, seq.min(u32::MAX - 1), 1_798_057_805],
        &[1, 0, 15, 14, 0xEC],
    )
}

pub fn commit(
    area: [u8; 16],
    seq: u32,
    intent: &Sector,
    run: (u32, u32),
    tail: u32,
    lens: (u32, u32),
) -> Sector {
    let of = u32::from_le_bytes(*intent.0.last_chunk().unwrap());
    sector(3, area, seq, &[of, run.0, run.1, tail, lens.0, 0, lens.1, 0, 60, 1], &[0, 0, 0])
}

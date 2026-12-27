//! The archive used as the watch does, and its sectors encoded apart from the crate: what a card
//! made on purpose could hold.

#![allow(dead_code)]

use embassy_futures::block_on;
use wrist_archive::{
    Archive, AreaId, Card, Error, Holds, Listed, New, Record, Sector, Shape, SECTOR,
};
use wrist_flash::plan::crc32;

const NO_UNIT: [Sector; 8] = [Sector::ZERO; 8];

/// An area whose data begins after an index of `slots` and has `units`.
pub fn shape(slots: u32, units: u32) -> Shape {
    let s = Shape::new(data(slots) + 8 * units, slots).unwrap();
    assert_eq!(s.units(), units);
    s
}

pub fn claim<C: Card>(
    card: &mut C,
    place: u32,
    shape: Shape,
    area: AreaId,
) -> Result<(), Error<C::Error>> {
    block_on(wrist_archive::claim(card, place, shape, area, &mut { NO_UNIT }))
}

/// Where the data of an area of `slots` starts.
pub fn data(slots: u32) -> u32 {
    (2048 + 5 * slots).next_multiple_of(8)
}

/// Where record `seq` has the first and the second copy of its intent.
pub fn intents(slots: u32, seq: u32) -> [u32; 2] {
    [2048 + 4 * (seq % slots), 2048 + 4 * slots + seq % slots]
}

/// Begins a record and writes it whole, in pieces that fall across sectors and the parts' ends.
pub fn append<C: Card>(a: &mut Archive<C>, new: New, bytes: &[u8]) -> Result<u32, Error<C::Error>> {
    let mut unit = NO_UNIT;
    block_on(async {
        let mut w = a.begin(&mut unit, new).await?;
        for piece in bytes.chunks(300) {
            w.write(piece).await?;
        }
        w.finish().await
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
        let mut w = a.confirm(&mut unit, seq, new).await?;
        for piece in bytes.chunks(300) {
            w.write(piece).await?;
        }
        w.finish().await
    })
}

/// Keeps a workout as the watch does: once, whatever a cut left of it.
pub fn keep<C: Card>(a: &mut Archive<C>, new: New, bytes: &[u8]) -> Result<u32, Error<C::Error>> {
    match block_on(a.holds(&new.identity, new.raw_len, new.raw_crc))? {
        Holds::Record(r) => Ok(r.seq),
        Holds::Unread(seq) => match confirm(a, seq, new, bytes) {
            Err(Error::Differs) => append(a, new, bytes),
            other => other,
        },
        Holds::No => append(a, new, bytes),
    }
}

/// The records listed, in turn, and those that do not read.
pub fn list<C: Card<Error = E>, E: std::fmt::Debug>(a: &mut Archive<C>) -> (Vec<Record>, Vec<u32>) {
    let (mut all, mut unread) = (Vec::new(), Vec::new());
    let mut last = 0;
    while let Some(listed) = block_on(a.next(last)).unwrap() {
        let seq = match listed {
            Listed::Record(r) => {
                all.push(r);
                r.seq
            }
            Listed::Unread(seq) => {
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
    let head = [&b"WRAR"[..], &[kind, 2], &area, &seq.to_le_bytes(), &fields, rest].concat();
    let mut s = [0; SECTOR];
    s[..head.len()].copy_from_slice(&head);
    let crc = crc32(&s[..SECTOR - 4]);
    s[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
    Sector(s)
}

pub fn superblock(area: [u8; 16], place: u32, sectors: u32, slots: u32) -> Sector {
    sector(1, area, 0, &[place, sectors, slots], &[])
}

/// Activity `seq`'s, a row in the zone five hours behind.
pub fn intent(area: [u8; 16], seq: u32, run: (u32, u32), tail: u32) -> Sector {
    sector(2, area, seq, &[run.0, run.1, tail, seq, 1_798_057_805], &[1, 0, 15, 14, 0xEC])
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

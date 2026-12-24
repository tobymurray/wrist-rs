//! The archive's sectors, encoded apart from the crate: what a card made on purpose could hold.

#![allow(dead_code)]

use wrist_archive::{Sector, SECTOR};
use wrist_flash::plan::crc32;

/// A sector of `kind` with `fields`, under a CRC that holds.
pub fn sector(kind: u8, area: [u8; 16], seq: u32, fields: &[u32], rest: &[u8]) -> Sector {
    let fields: Vec<u8> = fields.iter().flat_map(|v| v.to_le_bytes()).collect();
    let head = [&b"WRAR"[..], &[kind, 1], &area, &seq.to_le_bytes(), &fields, rest].concat();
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

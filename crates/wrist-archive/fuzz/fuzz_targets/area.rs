//! Any bytes in a small area's superblocks and indexes, each sector as it comes or with its CRC
//! made to hold, a commit's of its intent with it, and an intent's copy as it is: looking, mounting, listing and reading,
//! the drive too, may not panic, read without bound, leave the area or write; appending, marking
//! and repairing may fail and no more.

#![no_main]

mod common;

use common::{reading, seal, writing, Geometry, Guard, In, HEAD, INDEX, SUPERBLOCKS};
use libfuzzer_sys::fuzz_target;
use wrist_archive::SECTOR;

fuzz_target!(|data: &[u8]| {
    let (head, body) = data.split_at(data.len().min(HEAD));
    let (mut head, mut body) = (In(head), In(body));
    let g = Geometry { slots: 2 + u32::from(head.u8()) % 7, units: 1 + u32::from(head.u8()) % 24 };
    let table = usize::from(head.u8() % 12);
    let card = Guard::new(g.sectors());
    let index = (INDEX..INDEX + 5 * g.slots).chain(g.captures());
    for at in SUPERBLOCKS.into_iter().chain(index) {
        let how = body.u8();
        let mut s = core::array::from_fn(|_| body.u8());
        // A slot's second sector with the CRC of its first where a commit has its intent's.
        if how & 2 == 0 && (INDEX..INDEX + 4 * g.slots).contains(&at) && at % 4 == 1 {
            s[26..30].copy_from_slice(&card.get(at - 1)[SECTOR - 4..]);
        }
        if how & 1 == 0 {
            seal(&mut s);
        }
        if let Some(slot) =
            at.checked_sub(INDEX + 4 * g.slots).filter(|&n| n < g.slots && how & 4 == 0)
        {
            s = card.get(INDEX + 4 * slot);
        }
        card.set(at, s);
    }
    if let Some((archive, list)) = reading(&card, table) {
        writing(&card, archive, &list, &mut head, table);
    }
});

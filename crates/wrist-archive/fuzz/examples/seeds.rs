//! Writes each target a corpus to start from: archives the crate's own code wrote, new, part
//! full and gone round.

#[path = "../fuzz_targets/common/mod.rs"]
mod common;

use std::fs;

use common::{built, Geometry, In, HEAD, INDEX, SUPERBLOCKS};

fn main() {
    for target in ["area", "entries", "volume"] {
        fs::create_dir_all(format!("corpus/{target}")).unwrap();
    }
    for (n, appends) in [0u8, 3, 11, 40].into_iter().enumerate() {
        // Seven slots and twenty units, a table of nine, and an append, a mark and a repair.
        let mut head = [0u8; HEAD];
        head[..3].copy_from_slice(&[5, 19, 9]);
        head[3..11].copy_from_slice(&[1, 2, 1, 0, 9, 0, 0, 0]);
        head[11..13].copy_from_slice(&[2, 0]);
        head[19] = 3;
        let mut body = vec![appends];
        body.extend((0..appends).map(|i| i.wrapping_mul(37)));
        // One in three of what follows is a recording, of several chunks.
        body.extend([0xEF, 200, 0x34, 0xEF, 90, 0x7D].repeat(usize::from(appends) / 3));
        body[0] += appends / 3 * 2;
        // Some in the captures' part.
        body.extend([31, 200].repeat(usize::from(appends) / 5));
        body[0] += appends / 5;
        body.push(0);
        for target in ["entries", "volume"] {
            fs::write(format!("corpus/{target}/seed-{n}"), [&head[..], &body].concat()).unwrap();
        }
        // A record put there whole, one past the newest.
        let whole =
            [&body[..body.len() - 1], &[1, 6, 0, 0, 3, 9, 0, 0, 0, 1, 0, 2, 0, 0, 0, 0]].concat();
        for target in ["entries", "volume"] {
            fs::write(format!("corpus/{target}/seed-whole-{n}"), [&head[..], &whole].concat())
                .unwrap();
        }
        let (card, _) = built(&mut In(&head), &mut In(&body));
        let g = Geometry { slots: 7, units: 20 };
        let mut area = head.to_vec();
        let index = (INDEX..INDEX + 5 * g.slots).chain(g.captures());
        for at in SUPERBLOCKS.into_iter().chain(index) {
            area.push(0);
            area.extend(card.get(at));
        }
        fs::write(format!("corpus/area/seed-{n}"), area).unwrap();
    }
}

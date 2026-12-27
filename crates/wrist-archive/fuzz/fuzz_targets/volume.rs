//! The drive served from an archive with entries of any fields put over it, read by what its own
//! sectors say: no chain may leave the volume, loop, share a cluster or be shorter than its file.

#![no_main]

mod common;

use common::{built, reading, In, HEAD};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let (head, body) = data.split_at(data.len().min(HEAD));
    let (mut head, mut body) = (In(head), In(body));
    let (card, table) = built(&mut head, &mut body);
    reading(&card, table);
});

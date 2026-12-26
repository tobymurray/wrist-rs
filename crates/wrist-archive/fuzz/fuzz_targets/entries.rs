//! An archive the crate's own code wrote, with entries of any fields put over it under CRCs that
//! hold: what `area` asks, of sectors only a card made on purpose could hold.

#![no_main]

mod common;

use common::{built, reading, writing, In, HEAD};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let (head, body) = data.split_at(data.len().min(HEAD));
    let (mut head, mut body) = (In(head), In(body));
    let (card, table) = built(&mut head, &mut body);
    if let Some((archive, list)) = reading(&card, table) {
        writing(&card, archive, &list, &mut head, table);
    }
});

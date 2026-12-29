use wrist_logic::time::backup::{Flags, Reference, OWNED, STOCK};
use wrist_logic::workout::{EndedBy, Notice};

#[test]
fn every_register_written_is_one_stock_never_touches() {
    for n in OWNED {
        assert!(n < 32 && !STOCK.contains(&n), "BKP{n}R");
    }
    assert!(STOCK.contains(&5));
    let mut owned = OWNED.to_vec();
    owned.sort_unstable();
    owned.dedup();
    assert_eq!(owned.len(), OWNED.len());
}

#[test]
fn flags_read_only_a_tagged_word() {
    for source in 0..=3 {
        for radio in [false, true] {
            let unseen = [EndedBy::Full, EndedBy::Lost, EndedBy::Cut].map(Notice::Unseen);
            for notice in unseen.into_iter().chain([Notice::Open, Notice::Seen]) {
                let f = Flags { source, radio, notice };
                assert_eq!(Flags::decode(f.encode()), Some(f));
            }
        }
    }
    assert_eq!(Flags::decode(Flags { source: 1, radio: true, notice: Notice::Open }.encode() ^ 1 << 28), None);
    assert_eq!(Flags::decode(0x5700_0010), Some(Flags { source: 1, radio: false, notice: Notice::Open }));
    assert_eq!(Flags::decode(0), None);
    assert_eq!(Flags::decode(0x424C_0001), None);
}

#[test]
fn a_reference_keeps_a_position_to_a_hundredth_of_a_degree() {
    for (lat, lon, want) in [
        (454_215_296, -756_971_931, (454_200_000, -757_000_000)),
        (-339_249_000, 1_512_049_999, (-339_200_000, 1_512_000_000)),
        (900_000_000, 1_799_960_000, (900_000_000, -1_800_000_000)),
        (-900_000_000, -1_800_000_000, (-900_000_000, -1_800_000_000)),
        (49_999, -50_000, (0, -100_000)),
        (0, 0, (0, 0)),
        (0, 2_140_000_000, (0, -1_800_000_000)),
        (i32::MIN, i32::MAX, (-900_000_000, -1_800_000_000)),
    ] {
        let r = Reference::of(lat, lon);
        assert_eq!(r.e7(), want, "{lat} {lon}");
        assert_eq!(Reference::decode(r.encode()), Some(r));
    }
}

#[test]
fn a_reference_reads_only_a_set_word_in_range() {
    let r = Reference::of(454_215_296, -756_971_931).encode();
    assert_eq!(Reference::decode(0), None, "the backup domain reset");
    assert_eq!(Reference::decode(r & !(1 << 31)), None);
    assert_eq!(Reference::decode(1 << 31 | 18_001 << 16), None);
    assert_eq!(Reference::decode(1 << 31 | 0x8CA0), None, "36000, a longitude out of range");
    assert_eq!(Reference::decode(1 << 31).map(Reference::e7), Some((-900_000_000, -1_800_000_000)));
}

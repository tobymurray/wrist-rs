use wrist_logic::time::backup::{Flags, Strap, OWNED, STOCK};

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
    let strap = Some(Strap { addr: [0x4D, 0x49, 0x53, 0x52, 0x48, 0xC2], random: true });
    let public = Some(Strap { addr: [1, 2, 3, 4, 5, 6], random: false });
    for f in [
        Flags::default(),
        Flags { radio: true, source: 2, strap: None },
        Flags { radio: false, source: 1, strap },
        Flags { radio: true, source: 0, strap: public },
        Flags { radio: true, source: 2, strap: Some(Strap { addr: [0xFF; 6], random: true }) },
    ] {
        assert_eq!(Flags::decode(f.encode()), Some(f));
    }
    let on = Flags { radio: true, source: 1, strap }.encode();
    assert_eq!(Flags::decode([on[0] ^ 1 << 28, on[1]]), None);
    assert_eq!(Flags::decode([0, 0]), None);
    assert_eq!(Flags::decode([0x424C_0001, 0]), None);
}

#[test]
fn a_record_from_before_the_strap_reads_as_it_did_with_none() {
    // `BKP29R` as written before the strap was kept, beside whatever `BKP30R` held.
    let old = 0x5752_0000 | 1 | 1 << 4;
    for low in [0, 0xDEAD_BEEF] {
        assert_eq!(Flags::decode([old, low]), Some(Flags { radio: true, source: 1, strap: None }));
    }
}

#[test]
fn no_strap_writes_the_record_earlier_builds_read() {
    assert_eq!(Flags { radio: true, source: 1, strap: None }.encode(), [0x5752_0011, 0]);
}

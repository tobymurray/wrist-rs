//! Addresses written as text.

use bluenrg2::addresses::{holds, in_text};
use proptest::prelude::*;

fn found(text: &str) -> Vec<(usize, usize)> {
    in_text(text).map(|r| (r.start, r.end)).collect()
}

#[test]
fn every_written_form_of_an_address_is_found() {
    for text in [
        "C2:3D:4E:5F:60:71",
        "c2-3d-4e-5f-60-71",
        "C2_3D_4E_5F_60_71",
        "C23D4E5F6071",
        "AABB.CCDD.EEFF",
        "aabb:ccdd:eeff",
        "AA BB CC DD EE FF",
        "D9, 5B, 7A, EB, 29, 82",
        "C2:3D-4E_5F.6071",
    ] {
        assert_eq!(found(text), [(0, text.len())], "{text}");
    }
}

#[test]
fn a_vendor_s_name_for_the_first_half_leaves_the_last_three_bytes() {
    assert_eq!(found("peer IntelCor_dd:ee:ff"), [(14, 22)]);
    assert_eq!(found("peer Apple_dd-ee-ff."), [(11, 19)]);
    assert!(!holds("peer IntelCor_ddeeff"));
    assert!(!holds("peer dd:ee:ff"));
}

#[test]
fn only_whole_bytes_untouched_by_another_hex_digit_are_an_address() {
    for text in [
        "C2:3D:4E:5F:60",
        "C2:3D:4E:5F:60:7",
        "C2::3D:4E:5F:60:71",
        "build 77df27bcf274a",
        "0C2:3D:4E:5F:60:71",
        "C2 3D:4E 5F:60 71",
        "C2 3D, 4E 5F, 60 71",
        "AABB CCDD EEFF",
        "AABB CC DD EE FF",
        "AA BBCC DD EE FF",
    ] {
        assert!(!holds(text), "{text}");
    }
}

#[test]
fn times_dates_numbers_and_words_are_no_address() {
    for text in [
        "12:34:56.78 reconnect at 2026-12-17, handle 0e01",
        "dead beef cafe, a be ad",
        "conn_handle 0x0e01 at 30 ms",
        "btmon -w on hci1, AX200",
        "[pwr] CHG_STATUS F0 C0 55",
        "P1 try 2: phone B connect at 235.269, reason 13, 0x3E",
    ] {
        assert!(!holds(text), "{text}");
    }
}

#[test]
fn each_address_in_a_line_is_found_once_and_whole() {
    assert_eq!(found("x C2:3D:4E:5F:60:71:82y"), [(2, 22)]);
    assert_eq!(found("C2:3D:4E:5F:60:71 then 0102030405060708"), [(0, 17), (23, 39)]);
    assert_eq!(found("é0102030405060708é"), [(2, 18)]);
    assert_eq!(found("C2:3D:4E:5F:60:71:8"), [(0, 17)]);
    assert_eq!(found("peer C2:3D:4E:5F:60:71,"), [(5, 22)]);
}

proptest! {
    #[test]
    fn each_address_found_is_whole_bytes_between_non_hex(text in "[0-9a-fA-F:_.,x -]{0,40}") {
        let b = text.as_bytes();
        let mut last = 0;
        for r in in_text(&text) {
            prop_assert!(r.start >= last && r.start < r.end);
            prop_assert!(r.start == 0 || !b[r.start - 1].is_ascii_hexdigit());
            prop_assert!(b.get(r.end).is_none_or(|c| !c.is_ascii_hexdigit()));
            prop_assert!(b[r.start].is_ascii_hexdigit() && b[r.end - 1].is_ascii_hexdigit());
            last = r.end;
        }
    }
}

use super::super::{OnePass, Options, VecSink};
use super::*;
use crate::developer::{InLap, InRecord, InSession, LapField, RecordField, SessionField};
use crate::messages::Record;
use crate::raw::{RawField, RAW_FIELDS_MAX};
use crate::types::BaseType;
use crate::types::{Manufacturer, Sport, SubSport, Timestamp};
use crate::Device;
use std::cell::Cell;
use std::vec::Vec;

fn at(s: u32) -> Timestamp {
    Timestamp::from_fit(0x1122_3340 + s)
}

const APP: [u8; 16] = [7; 16];

fn started(w: &mut Writer<'_>) -> Result<Dev, Error> {
    w.start(at(0), &Device::new(Manufacturer::DEVELOPMENT, 1))?;
    w.developer(&Developer::new(APP))
}

/// Runs `f` on a started activity in one pass, returning the bytes it wrote and its result.
fn after_start<R>(f: impl FnOnce(&mut Writer<'_>, Dev) -> R) -> (Vec<u8>, R) {
    let mut one = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut w = one.writer();
    let dev = started(&mut w).unwrap();
    w.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    let before = one.out.sink.0.len();
    let r = f(&mut one.writer(), dev);
    let VecSink(bytes) = one.into_sink();
    (bytes[before..].to_vec(), r)
}

#[test]
fn definitions_carry_developer_fields() {
    let (bytes, ()) = after_start(|w, dev| {
        let a: RecordField<u16> = w.declare(&dev.field(4, "a")).unwrap();
        let b: RecordField<str> = w.declare(&dev.string(9, "b", 3)).unwrap();
        let start = w.st.written;
        let r = Record::new(at(1));
        w.record_with(&r, &[b.value("xy"), a.value(0x0102)]).unwrap();
        w.record_with(&r, &[a.value(0x0304), b.value("z")]).unwrap();
        w.record_with(&r, &[a.value(0x0506)]).unwrap();
        w.record(&r).unwrap();
        assert_eq!(w.st.written - start, 16 + 11 + 11 + 13 + 7 + 9 + 5);
    });
    #[rustfmt::skip]
    let tail = [
        0x60, 0, 0, 20, 0, 1, 253, 4, 0x86, 2, 4, 2, 0, 9, 4, 0, // both fields
        0x00, 0x41, 0x33, 0x22, 0x11, 2, 1, b'x', b'y', 0, 0,
        0x00, 0x41, 0x33, 0x22, 0x11, 4, 3, b'z', 0, 0, 0,
        0x61, 0, 0, 20, 0, 1, 253, 4, 0x86, 1, 4, 2, 0, // a alone
        0x01, 0x41, 0x33, 0x22, 0x11, 6, 5,
        0x42, 0, 0, 20, 0, 1, 253, 4, 0x86, // neither
        0x02, 0x41, 0x33, 0x22, 0x11,
    ];
    assert_eq!(bytes[bytes.len() - tail.len()..], tail);
}

#[test]
fn descriptions_follow_their_developer() {
    let mut one = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut w = one.writer();
    w.start(at(0), &Device::new(Manufacturer::DEVELOPMENT, 1)).unwrap();
    let before = w.st.written;
    let dev = w
        .developer(&Developer::new(APP).manufacturer(Manufacturer::new(1)).application_version(3))
        .unwrap();
    let _: LapField<i8> =
        w.declare(&dev.field(2, "n").units("u").scale(10).offset(-1).native_field(7)).unwrap();
    let written = usize::try_from(w.st.written - before).unwrap();
    let VecSink(bytes) = one.into_sink();
    let msgs = &bytes[bytes.len() - written..];
    #[rustfmt::skip]
    let id = [
        0x46, 0, 0, 207, 0, 4, 1, 16, 0x0D, 2, 2, 0x84, 3, 1, 0x02, 4, 4, 0x86,
        0x06, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 1, 0, 0, 3, 0, 0, 0,
    ];
    assert_eq!(msgs[..id.len()], id);
    let desc = &msgs[id.len()..];
    assert_eq!(desc[..6], [0x47, 0, 0, 206, 0, 9]);
    assert_eq!(
        desc[6..33],
        [0, 1, 2, 1, 1, 2, 2, 1, 2, 3, 64, 7, 6, 1, 2, 7, 1, 1, 8, 16, 7, 14, 2, 0x84, 15, 1, 2]
    );
    let data = &desc[33..];
    assert_eq!(data[..5], [0x07, 0, 2, 0x01, b'n']);
    assert_eq!(data[68..], [10, 0xFF, b'u', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 19, 0, 7]);
}

#[test]
fn declarations_need_an_activity() {
    let mut one = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut w = one.writer();
    assert_eq!(w.developer(&Developer::new(APP)), Err(Error::OutOfOrder));
    let dev = started(&mut w).unwrap();
    w.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    let f: LapField<u8> = w.declare(&dev.field(0, "f")).unwrap();
    w.end(at(1)).unwrap();
    let written = w.st.written;
    assert_eq!(w.developer(&Developer::new([1; 16])), Err(Error::OutOfOrder));
    assert_eq!(w.declare::<u8, InRecord>(&dev.field(1, "g")).map(|_| ()), Err(Error::OutOfOrder));
    assert_eq!(w.developer_value(&f, 1), Err(Error::OutOfOrder));
    assert_eq!(w.st.written, written);
}

#[test]
fn a_field_needs_a_session_to_be_set() {
    let mut one = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut w = one.writer();
    let dev = started(&mut w).unwrap();
    let f: SessionField<u8> = w.declare(&dev.field(0, "f")).unwrap();
    assert_eq!(w.developer_value(&f, 1), Err(Error::OutOfOrder));
    assert_eq!(w.st.dev.staged, 0);
}

#[test]
fn handles_from_another_file_are_refused() {
    let mut one = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut a = one.writer();
    let dev_a = started(&mut a).unwrap();
    a.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    let fa: RecordField<u8> = a.declare(&dev_a.field(0, "same")).unwrap();
    let la: LapField<u8> = a.declare(&dev_a.field(1, "lap")).unwrap();

    let mut other = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut b = other.writer();
    let dev_b = b
        .start(at(0), &Device::new(Manufacturer::DEVELOPMENT, 1))
        .and_then(|()| b.developer(&Developer::new([8; 16])));
    let dev_b = dev_b.unwrap();
    assert_ne!(dev_a, dev_b);
    b.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    let written = b.st.written;
    // A developer, a field, or a value from the other file.
    assert_eq!(b.declare::<u8, InRecord>(&dev_a.field(5, "x")).map(|_| ()), Err(Error::Undeclared));
    assert_eq!(b.record_with(&Record::new(at(1)), &[fa.value(1)]), Err(Error::Undeclared));
    assert_eq!(b.developer_value(&la, 1), Err(Error::Undeclared));
    // The same slot, number and type, but another name.
    let fb: RecordField<u8> = b.declare(&dev_b.field(0, "other")).unwrap();
    assert_eq!(fb.handle.slot, fa.handle.slot);
    let written = b.st.written.max(written);
    assert_eq!(b.record_with(&Record::new(at(1)), &[fa.value(1)]), Err(Error::Undeclared));
    assert_eq!(b.st.written, written);
    b.record_with(&Record::new(at(1)), &[fb.value(1)]).unwrap();

    // A file that declared the same, the same way, refuses it too.
    let mut same = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut c = same.writer();
    let dev_c = started(&mut c).unwrap();
    assert_ne!(dev_c, dev_a);
    c.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    let fc: RecordField<u8> = c.declare(&dev_c.field(0, "same")).unwrap();
    assert_ne!(fc, fa);
    assert_eq!(fc, fc.clone());
    assert_eq!(
        std::format!("{fb:?} {:?}", dev_c.field::<u8, InLap>(3, "name")),
        "DevField { developer_data_index: 0, field_definition_number: 0, .. } \
         FieldDescription { num: 3, name: \"name\", .. }"
    );
    let written = c.st.written;
    assert_eq!(c.record_with(&Record::new(at(1)), &[fa.value(1)]), Err(Error::Undeclared));
    assert_eq!(c.declare::<u8, InRecord>(&dev_a.field(5, "x")).map(|_| ()), Err(Error::Undeclared));
    assert_eq!(c.st.written, written);
    c.record_with(&Record::new(at(1)), &[fc.value(1)]).unwrap();
}

#[test]
fn a_second_pass_must_use_its_own_handles() {
    // Declared again the same way, but the first pass's handle used.
    let kept: Cell<Option<RecordField<u8>>> = Cell::new(None);
    let r = super::super::write(VecSink::default(), Options::new(), |w| {
        let dev = started(w)?;
        w.session(at(0), Sport::RUNNING, SubSport::GENERIC)?;
        let f = w.declare(&dev.field(0, "f"))?;
        let f = kept.get().unwrap_or(f);
        kept.set(Some(f));
        w.record_with(&Record::new(at(1)), &[f.value(1)])?;
        w.end(at(1))
    });
    assert_eq!(r.map(|_| ()), Err(super::super::WriteError::Source(Error::Undeclared)));
}

#[test]
fn duplicates_are_refused() {
    after_start(|w, dev| {
        assert_eq!(w.developer(&Developer::new(APP)), Err(Error::Duplicate));
        let f: RecordField<u8> = w.declare(&dev.field(0, "f")).unwrap();
        let again = w.declare::<u16, InRecord>(&dev.field(0, "g"));
        assert_eq!(again.map(|_| ()), Err(Error::Duplicate));
        let other = w.developer(&Developer::new([9; 16])).unwrap();
        assert_eq!(other.index, 1);
        let _: RecordField<u8> = w.declare(&other.field(0, "f")).unwrap();
        let written = w.st.written;
        let r = Record::new(at(1));
        assert_eq!(w.record_with(&r, &[f.value(1), f.value(2)]), Err(Error::Duplicate));
        assert_eq!(w.st.written, written);
    });
}

#[test]
fn capacities() {
    after_start(|w, dev| {
        for i in 1..DEVELOPERS_MAX {
            w.developer(&Developer::new([u8::try_from(100 + i).unwrap(); 16])).unwrap();
        }
        assert_eq!(w.developer(&Developer::new([99; 16])), Err(Error::TooMany));
        let big: LapField<str> = w.declare(&dev.string(0, "big", 100)).unwrap();
        let rest = u8::try_from(SUMMARY_BYTES_MAX - 101).unwrap();
        let too_big = w.declare::<str, InSession>(&dev.string(1, "s", rest));
        assert_eq!(too_big.map(|_| ()), Err(Error::TooMany));
        let fits: SessionField<str> = w.declare(&dev.string(1, "s", rest - 1)).unwrap();
        w.developer_value(&big, "b").unwrap();
        w.developer_value(&fits, "f").unwrap();
        for n in 2..DEVELOPER_FIELDS_MAX {
            let _: RecordField<u8> = w.declare(&dev.field(u8::try_from(n).unwrap(), "r")).unwrap();
        }
        let one_more = w.declare::<u8, InRecord>(&dev.field(200, "r"));
        assert_eq!(one_more.map(|_| ()), Err(Error::TooMany));
        w.end(at(1)).unwrap();
    });
}

#[test]
fn descriptions_out_of_range_are_refused() {
    after_start(|w, dev| {
        let written = w.st.written;
        let refused = |r: Result<DevField<u8, InRecord>, Error>| r.map(|_| ());
        assert_eq!(refused(w.declare(&dev.field(0, ""))), Err(Error::OutOfRange));
        assert_eq!(refused(w.declare(&dev.field(0, "x").scale(0))), Err(Error::OutOfRange));
        assert_eq!(refused(w.declare(&dev.field(0, "x").scale(255))), Err(Error::OutOfRange));
        assert_eq!(refused(w.declare(&dev.field(0, "x").offset(127))), Err(Error::OutOfRange));
        assert_eq!(refused(w.declare(&dev.field(0, "x\0y"))), Err(Error::OutOfRange));
        assert_eq!(refused(w.declare(&dev.field(0, "x").units("\0"))), Err(Error::OutOfRange));
        assert_eq!(refused(w.declare(&dev.field(255, "x"))), Err(Error::OutOfRange));
        let long = "0123456789012345678901234567890123456789012345678901234567890123";
        assert_eq!(refused(w.declare(&dev.field(0, long))), Err(Error::StringTooLong));
        assert_eq!(
            refused(w.declare(&dev.field(0, "x").units("0123456789abcdef"))),
            Err(Error::StringTooLong)
        );
        let mut string =
            |max_len| w.declare::<str, InRecord>(&dev.string(0, "s", max_len)).map(|_| ());
        assert_eq!(string(0), Err(Error::OutOfRange));
        assert_eq!(string(255), Err(Error::OutOfRange));
        assert_eq!(w.st.written, written);
        let _ = w.declare::<str, InRecord>(&dev.string(0, "s", 254)).unwrap();
        let _: RecordField<u8> =
            w.declare(&dev.field(1, &long[1..]).units("0123456789abcde")).unwrap();
        let _: RecordField<u8> = w.declare(&dev.field(2, "x").scale(254).offset(-128)).unwrap();
    });
}

#[test]
#[allow(clippy::many_single_char_names, reason = "one field of each type")]
fn values_out_of_range_are_refused() {
    after_start(|w, dev| {
        let a: RecordField<u8> = w.declare(&dev.field(0, "a")).unwrap();
        let b: RecordField<i16> = w.declare(&dev.field(1, "b")).unwrap();
        let c: RecordField<f32> = w.declare(&dev.field(2, "c")).unwrap();
        let d: RecordField<f64> = w.declare(&dev.field(3, "d")).unwrap();
        let s: RecordField<str> = w.declare(&dev.string(4, "s", 2)).unwrap();
        let e: LapField<i64> = w.declare(&dev.field(5, "e")).unwrap();
        let written = w.st.written;
        let r = Record::new(at(1));
        let mut refuse = |v: Extra<'_>, e: Error| assert_eq!(w.record_with(&r, &[v]), Err(e));
        refuse(a.value(255), Error::OutOfRange);
        refuse(b.value(i16::MAX), Error::OutOfRange);
        refuse(c.value(f32::NAN), Error::OutOfRange);
        refuse(d.value(f64::NAN), Error::OutOfRange);
        refuse(s.value(""), Error::OutOfRange);
        refuse(s.value("a\0"), Error::OutOfRange);
        refuse(s.value("abc"), Error::StringTooLong);
        assert_eq!(w.developer_value(&e, i64::MAX), Err(Error::OutOfRange));
        assert_eq!(w.st.dev.staged, 0);
        assert_eq!(w.st.written, written);
        let values =
            [a.value(254), b.value(-1), c.value(f32::INFINITY), d.value(-0.5), s.value("a")];
        w.record_with(&r, &values).unwrap();
        w.developer_value(&e, i64::MIN).unwrap();
    });
}

#[test]
fn lap_and_session_values_belong_to_theirs() {
    let (bytes, ()) = after_start(|w, dev| {
        let l: LapField<u8> = w.declare(&dev.field(40, "l")).unwrap();
        let s: SessionField<u16> = w.declare(&dev.field(41, "s")).unwrap();
        w.developer_value(&l, 1).unwrap();
        w.developer_value(&l, 2).unwrap();
        w.developer_value(&s, 0x0304).unwrap();
        assert_eq!(w.st.dev.staged, 0b11);
        w.lap(at(1)).unwrap();
        assert_eq!(w.st.dev.staged, 0b10, "the lap's value went with it");
        w.end(at(2)).unwrap();
        assert_eq!(w.st.dev.staged, 0);
    });
    // The first lap's definition carries its field, the last lap's not.
    let defines = |needle: [u8; 4]| bytes.windows(4).filter(|x| *x == needle).count();
    assert_eq!((defines([1, 40, 1, 0]), defines([1, 41, 2, 0])), (1, 1));
    let laps: Vec<u8> = bytes
        .windows(6)
        .filter(|x| x[0] & 0x40 != 0 && x[1..] == [0, 0, 19, 0, 10])
        .map(|x| x[0] & 0x60)
        .collect();
    assert_eq!(laps, [0x60, 0x40], "developer fields, then none");
}

#[test]
fn errors_display() {
    use std::string::ToString;
    assert_eq!(
        [Error::Undeclared, Error::Duplicate, Error::Reserved, Error::TooMany]
            .map(|e| e.to_string()),
        [
            "a developer or field this file did not declare",
            "given twice",
            "a message or field the encoder writes itself",
            "more developers or fields than the encoder holds",
        ]
    );
}

fn raw_ok(w: &mut Writer<'_>, global: u16, fields: &[RawField<'_>]) {
    w.raw_message(global, fields).unwrap();
}

#[test]
fn raw_messages_are_laid_out_like_any_other() {
    let (bytes, ()) = after_start(|w, _| {
        let name = RawField::string(3, "Hill reps", 16);
        let sport = [RawField::enumeration(0, 1), name];
        raw_ok(w, 26, &sport);
        raw_ok(w, 26, &[RawField::enumeration(0, 2), name]);
        raw_ok(w, 0xFF00, &[RawField::bytes(1, BaseType::UINT16, &[1, 0, 2, 0])]);
    });
    #[rustfmt::skip]
    let want = [
        0x49, 0, 0, 26, 0, 2, 0, 1, 0x00, 3, 16, 0x07,
        0x09, 1, b'H', b'i', b'l', b'l', b' ', b'r', b'e', b'p', b's', 0, 0, 0, 0, 0, 0, 0,
        0x09, 2, b'H', b'i', b'l', b'l', b' ', b'r', b'e', b'p', b's', 0, 0, 0, 0, 0, 0, 0,
        0x4A, 0, 0, 0x00, 0xFF, 1, 1, 4, 0x84,
        0x0A, 1, 0, 2, 0,
    ];
    assert_eq!(bytes, want);
}

#[test]
fn raw_messages_the_encoder_writes_are_refused() {
    after_start(|w, _| {
        let written = w.st.written;
        let any = [RawField::number(1, 1u8)];
        for global in [0, 12, 18, 19, 20, 23, 34, 78, 101, 206, 207, 225, u16::MAX] {
            assert_eq!(w.raw_message(global, &any), Err(Error::Reserved), "{global}");
        }
        for event in [0, 8, 9, 26] {
            let e = [RawField::enumeration(0, event), RawField::enumeration(1, 0)];
            assert_eq!(w.raw_message(21, &e), Err(Error::Reserved), "event {event}");
        }
        assert_eq!(w.raw_message(21, &any), Err(Error::Reserved), "an event with no event");
        assert_eq!(w.st.written, written);
        raw_ok(w, 21, &[RawField::enumeration(0, 43), RawField::enumeration(1, 3)]);
        raw_ok(w, 1, &any);
        raw_ok(w, 0xFFFE, &[]);
    });
}

#[test]
fn raw_messages_need_an_activity() {
    let mut one = OnePass::new(VecSink::default(), Options::new()).unwrap();
    let mut w = one.writer();
    let f = [RawField::number(1, 1u8)];
    assert_eq!(w.raw_message(26, &f), Err(Error::OutOfOrder));
    started(&mut w).unwrap();
    raw_ok(&mut w, 26, &f);
    w.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    w.end(at(1)).unwrap();
    assert_eq!(w.raw_message(26, &f), Err(Error::OutOfOrder));
}

#[test]
fn a_raw_timestamp_keeps_time() {
    let mut one =
        OnePass::new(VecSink::default(), Options::new().compressed_timestamps(true)).unwrap();
    let mut w = one.writer();
    started(&mut w).unwrap();
    w.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
    let t = |s: u32| RawField::number(253, at(s).fit());
    assert_eq!(
        w.raw_message(26, &[RawField::number(253, at(0).fit().cast_signed())]),
        Err(Error::OutOfRange)
    );
    let wide = RawField::bytes(253, BaseType::UINT32, &[1, 0, 0, 0x11, 2, 0, 0, 0x11]);
    assert_eq!(w.raw_message(26, &[wide]), Err(Error::OutOfRange));
    raw_ok(&mut w, 26, &[t(40)]);
    assert_eq!(w.st.last_timestamp, Some(at(40)));
    assert_eq!(w.raw_message(26, &[t(39)]), Err(Error::TimeWentBack));
    // The same, given as bytes.
    let early = at(39).fit().to_le_bytes();
    let early = RawField::bytes(253, BaseType::UINT32, &early);
    assert_eq!(w.raw_message(26, &[early]), Err(Error::TimeWentBack));
    assert_eq!(w.record(&Record::new(at(39)).heart_rate(1)), Err(Error::TimeWentBack));
    // A record a second later counts from it.
    let before = w.st.written;
    w.record(&Record::new(at(41)).heart_rate(1)).unwrap();
    assert_eq!(w.st.written - before, 6 + 3 + 2, "a definition, then a compressed record");
    w.raw_message(26, &[t(41)]).unwrap();
    // A time the activity could not end at, its lap too long for milliseconds.
    let late = RawField::number(253, at(41).fit() + 50 * 86_400);
    assert_eq!(w.raw_message(26, &[late]), Err(Error::OutOfRange));
    w.end(at(41)).unwrap();
}

#[test]
fn raw_values_out_of_range_are_refused() {
    after_start(|w, _| {
        let written = w.st.written;
        let mut refuse = |f: RawField<'_>, e: Error| assert_eq!(w.raw_message(26, &[f]), Err(e));
        refuse(RawField::number(0, u8::MAX), Error::OutOfRange);
        refuse(RawField::number(0, i32::MAX), Error::OutOfRange);
        refuse(RawField::number(0, f64::NAN), Error::OutOfRange);
        refuse(RawField::enumeration(0, 0xFF), Error::OutOfRange);
        refuse(RawField::bytes(0, BaseType::UINT8Z, &[0, 0]), Error::OutOfRange);
        refuse(RawField::bytes(0, BaseType::UINT16, &[1, 0, 2]), Error::OutOfRange);
        refuse(RawField::bytes(0, BaseType::BYTE, &[]), Error::OutOfRange);
        refuse(RawField::bytes(0, BaseType::BYTE, &[1; 256]), Error::OutOfRange);
        refuse(RawField::string(0, "", 4), Error::OutOfRange);
        refuse(RawField::string(0, "abcd", 4), Error::StringTooLong);
        refuse(RawField::string(0, "a\0b", 4), Error::OutOfRange);
        refuse(RawField::string(0, "ab\0", 4), Error::OutOfRange);
        refuse(RawField::bytes(0, BaseType::STRING, b"a\0b\0"), Error::OutOfRange);
        refuse(RawField::string(0, "a", 0), Error::OutOfRange);
        let two = [RawField::number(0, 1u8), RawField::number(0, 2u16)];
        assert_eq!(w.raw_message(26, &two), Err(Error::Duplicate));
        let many: Vec<RawField<'_>> =
            (0..=RAW_FIELDS_MAX).map(|n| RawField::number(u8::try_from(n).unwrap(), 1u8)).collect();
        assert_eq!(w.raw_message(26, &many), Err(Error::TooMany));
        assert_eq!(w.st.written, written);
        raw_ok(w, 26, &many[..RAW_FIELDS_MAX]);
        raw_ok(w, 26, &[RawField::bytes(0, BaseType::UINT8, &[0xFF, 3, 0xFF])]);
        raw_ok(w, 26, &[RawField::bytes(0, BaseType::BYTE, &[1; 255])]);
        raw_ok(w, 26, &[RawField::string(0, "abc", 4)]);
        raw_ok(w, 26, &[RawField::bytes(0, BaseType::STRING, b"ab\0\0")]);
    });
}

#[test]
fn records_take_raw_fields_the_encoder_does_not_write() {
    let (bytes, ()) = after_start(|w, dev| {
        let r = Record::new(at(1)).heart_rate(60);
        let written = w.st.written;
        for num in [0, 1, 2, 3, 4, 5, 6, 7, 8, 13, 73, 78, 253] {
            let f = RawField::number(num, 1u8).into();
            assert_eq!(w.record_with(&r, &[f]), Err(Error::Reserved), "{num}");
        }
        let twice = [RawField::number(99, 1u8).into(), RawField::number(99, 2u8).into()];
        assert_eq!(w.record_with(&r, &twice), Err(Error::Duplicate));
        assert_eq!(w.st.written, written);
        let smo2: RecordField<u8> = w.declare(&dev.field(0, "SmO2")).unwrap();
        let start = w.st.written;
        let extras = [smo2.value(55), RawField::number(108, 1850u16).into()];
        w.record_with(&r, &extras).unwrap();
        assert_eq!(w.st.written - start, 6 + 9 + 1 + 3 + 1 + 4 + 1 + 2 + 1);
    });
    #[rustfmt::skip]
    let want = [
        0x60, 0, 0, 20, 0, 3, 253, 4, 0x86, 3, 1, 0x02, 108, 2, 0x84, 1, 0, 1, 0,
        0x00, 0x41, 0x33, 0x22, 0x11, 60, 0x3A, 0x07, 55,
    ];
    assert_eq!(bytes[bytes.len() - want.len()..], want);
}

#[test]
fn files_made_at_once_without_compare_and_swap_take_their_own_identities() {
    let threads: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(|| {
                (0..1000).map(|_| next_file_in_critical_section()).collect::<Vec<_>>()
            })
        })
        .collect();
    let mut files: Vec<u32> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    files.sort_unstable();
    files.dedup();
    assert_eq!(files.len(), 4000);
    assert_eq!(files.last().unwrap() - files[0], 3999, "in turn");
}

//! Sentences decoded to the integers the watch keeps.

use wrist_nmea::{checksum, parse, Error, Fix, Lines, Sentence, Taken, Taker, FIX_MAX_AGE_MS, LINE_MAX};

#[test]
fn the_classic_gga_decodes() {
    let s =
        parse(b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n").unwrap();
    let Sentence::Gga(g) = s else { panic!("not GGA: {s:?}") };
    assert_eq!(g.time, Some((12, 35, 19)));
    assert_eq!(g.lat_e7, Some(481_173_000)); // 48° 07.038' = 48.1173°
    assert_eq!(g.lon_e7, Some(115_166_666)); // 11° 31.000' = 11.516666…°
    assert_eq!(g.quality, 1);
    assert_eq!(g.sats, 8);
    assert_eq!(g.hdop_x10, Some(9));
    assert_eq!(g.alt_cm, Some(54_540));
}

#[test]
fn the_classic_rmc_decodes_with_hemispheres_and_date() {
    let s = parse(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A").unwrap();
    let Sentence::Rmc(r) = s else { panic!("not RMC: {s:?}") };
    assert!(r.valid);
    assert_eq!(r.lat_e7, Some(481_173_000));
    assert_eq!(r.speed_knots_x100, Some(2_240));
    assert_eq!(r.course_x100, Some(8_440));
    assert_eq!(r.date, Some((23, 3, 1994)));
}

#[test]
fn south_and_west_are_negative() {
    let body = b"GNRMC,010203.00,A,3352.1234,S,15112.5678,W,0.00,0.00,151026,,,A";
    let line = format!("${}*{:02X}", std::str::from_utf8(body).unwrap(), checksum(body));
    let Sentence::Rmc(r) = parse(line.as_bytes()).unwrap() else { panic!() };
    assert_eq!(r.lat_e7, Some(-338_687_233)); // 33° 52.1234' S
    assert_eq!(r.lon_e7, Some(-1_512_094_633)); // 151° 12.5678' W
    assert_eq!(r.date, Some((15, 10, 2026)));
}

#[test]
fn no_fix_leaves_coordinates_absent_and_quality_zero() {
    let body = b"GNGGA,000000.000,,,,,0,00,,,M,,M,,";
    let line = format!("${}*{:02X}", std::str::from_utf8(body).unwrap(), checksum(body));
    let Sentence::Gga(g) = parse(line.as_bytes()).unwrap() else { panic!() };
    assert_eq!(g.lat_e7, None);
    assert_eq!(g.quality, 0);
    assert_eq!(g.sats, 0);
    assert_eq!(g.alt_cm, None);
}

#[test]
fn a_gsv_still_verifies() {
    let body = b"GPGSV,3,1,11,03,03,111,00,04,15,270,00,06,01,010,00,13,06,292,00";
    let line = format!("${}*{:02X}", std::str::from_utf8(body).unwrap(), checksum(body));
    assert_eq!(parse(line.as_bytes()).unwrap(), Sentence::Other { talker: *b"GP", kind: *b"GSV" });
}

#[test]
fn a_bad_checksum_is_refused_and_so_is_bad_framing() {
    assert_eq!(
        parse(b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*48"),
        Err(Error::Checksum)
    );
    assert_eq!(parse(b"GPGGA,123519*47"), Err(Error::Framing));
    assert_eq!(parse(b"$GPGGA,123519"), Err(Error::Framing));
    assert_eq!(parse(b""), Err(Error::Framing));
}

#[test]
fn unknown_kinds_still_verify() {
    let body = b"PAIR011,001";
    let line = format!("${}*{:02X}", std::str::from_utf8(body).unwrap(), checksum(body));
    assert_eq!(parse(line.as_bytes()).unwrap(), Sentence::Other { talker: *b"PA", kind: *b"IR0" });
}

fn sentence(body: &[u8]) -> Sentence {
    let line = format!("${}*{:02X}", std::str::from_utf8(body).unwrap(), checksum(body));
    parse(line.as_bytes()).unwrap()
}

#[test]
fn a_fix_holds_until_it_ages_or_a_sentence_says_it_is_lost() {
    let fixed = sentence(b"GNGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,");
    let mut fix = Fix::default();
    assert_eq!((fix.position(0), fix.fixed_at(), fix.first_at()), (None, None, None));
    let at = 60 * 24 * 3_600_000;
    fix.note(&fixed, at);
    assert_eq!((fix.quality, fix.sats, fix.hdop_x10), (1, 8, Some(9)));
    assert_eq!(fix.position(at + FIX_MAX_AGE_MS), Some((481_173_000, 115_166_666)));
    assert_eq!(fix.position(at + FIX_MAX_AGE_MS + 1), None, "too old");
    fix.note(&sentence(b"GNRMC,123520,V,,,,,,,230394,,,N"), at);
    assert_eq!(fix.position(at), None, "a void RMC loses it");
    assert_eq!((fix.fixed_at(), fix.last_at()), (Some(at), None), "when the lost fix came is kept");
    fix.note(&fixed, at + 1);
    assert_eq!((fix.first_at(), fix.last_at()), (Some(at), Some(at + 1)));
    assert_eq!((fix.position(at + 1 + FIX_MAX_AGE_MS + 1), fix.last_at()), (None, Some(at + 1)), "held, though too old for the log");
    fix.note(&sentence(b"GNGGA,000000.000,,,,,0,00,,,M,,M,,"), at + 2);
    assert_eq!((fix.position(at + 2), fix.quality, fix.hdop_x10), (None, 0, None), "no fix in GGA");
    assert_eq!((fix.fixed_at(), fix.last_at()), (Some(at + 1), None));
}

fn gga_at(second: u32, lat_minutes_e3: u32) -> Sentence {
    let body = format!("GNGGA,1606{second:02},4807.{lat_minutes_e3:03},N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,");
    sentence(body.as_bytes())
}

/// The receiver skipped updates just after its first fix: a recording that samples each second
/// stores every fix once, and a gap where an update was missed, never the last fix again.
#[test]
fn each_fix_is_taken_once_and_a_missed_update_is_a_gap() {
    let mut fix = Fix::default();
    let mut taker = Taker::default();
    let mut seconds = Vec::new();
    // Fixes come 900 ms into seconds 0, 1, 3 and 6; the watch samples on each whole second.
    for second in 1..8u64 {
        let came = second - 1;
        if [0, 1, 3, 6].contains(&came) {
            fix.note(&gga_at(u32::try_from(came).unwrap(), u32::try_from(came).unwrap()), came * 1000 + 900);
        }
        let now = second * 1000;
        if second == 3 {
            assert!(fix.position(now).is_some(), "still current for the page");
        }
        seconds.push(taker.take(&fix, now));
    }
    let new = |m: i32| Taken::New((480_000_000 + (7_000 + m) * 10_000 / 60, 115_166_666));
    let stored = [new(0), new(1), Taken::Again, new(3), Taken::Again, Taken::Nothing, new(6)];
    assert_eq!(seconds, stored, "a missed update is told from no fix at all");
    assert_eq!(seconds.iter().filter_map(|t| t.position()).count(), 4);
}

#[test]
fn lines_are_cut_at_newlines_and_a_long_one_is_dropped() {
    let mut lines = Lines::default();
    let mut got = Vec::new();
    let long = vec![b'x'; LINE_MAX + 1];
    for chunk in [&b"$A*00\r\n\n$B"[..], &b"C*00\r\n"[..], &long, &b"\n$D*00\n"[..]] {
        for &byte in chunk {
            if let Some(line) = lines.push(byte) {
                got.push(line.to_vec());
            }
        }
    }
    assert_eq!(got, [b"$A*00\r".to_vec(), b"$BC*00\r".to_vec(), b"$D*00".to_vec()]);
    let exact = [b'y'; LINE_MAX];
    let mut lines = Lines::default();
    let mut last = None;
    for &byte in exact.iter().chain(b"\n") {
        last = lines.push(byte).map(<[u8]>::len);
    }
    assert_eq!(last, Some(LINE_MAX));
}

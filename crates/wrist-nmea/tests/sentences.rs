//! Sentences decoded to the integers the watch keeps.

use wrist_nmea::{checksum, parse, Error, Fix, Sentence, FIX_MAX_AGE_MS};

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
fn gsv_reports_satellites_in_view() {
    let body = b"GPGSV,3,1,11,03,03,111,00,04,15,270,00,06,01,010,00,13,06,292,00";
    let line = format!("${}*{:02X}", std::str::from_utf8(body).unwrap(), checksum(body));
    assert_eq!(parse(line.as_bytes()).unwrap(), Sentence::Gsv { in_view: 11 });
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
    let body = b"PAIR001,020,0";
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
    assert_eq!(fix.position(0), None);
    let at = 60 * 24 * 3_600_000;
    fix.note(&fixed, at);
    assert_eq!((fix.quality, fix.sats), (1, 8));
    assert_eq!(fix.position(at + FIX_MAX_AGE_MS), Some((481_173_000, 115_166_666)));
    assert_eq!(fix.position(at + FIX_MAX_AGE_MS + 1), None, "too old");
    fix.note(&sentence(b"GNRMC,123520,V,,,,,,,230394,,,N"), at);
    assert_eq!(fix.position(at), None, "a void RMC loses it");
    fix.note(&fixed, at);
    fix.note(&sentence(b"GNGGA,000000.000,,,,,0,00,,,M,,M,,"), at);
    assert_eq!((fix.position(at), fix.quality), (None, 0), "no fix in GGA");
    fix.note(&sentence(b"GPGSV,3,1,11,03,03,111,00"), at);
    assert_eq!(fix.in_view, 11);
}

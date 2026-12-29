use fit_encoder::Sink;
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::record::Kind;
use wrist_workout::record::Plan;
use wrist_workout::rowing::Distance;
use wrist_workout::sample::{Rower, Sample};
use wrist_workout::{Channels, Log};

/// What indoor rowing records each second.
fn rowing() -> Channels {
    Plan::from(Kind::Rowing).channels()
}

fn row(heart_rate: Option<u8>, rower: Rower) -> Sample {
    Sample { heart_rate, rower, ..Sample::default() }
}

#[test]
fn cardio_and_rowing_share_one_log_and_export_after_remount() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 1)).unwrap();
    let mut previous_room = log.headroom();
    let kinds = [Kind::Cardio, Kind::Rowing, Kind::Cardio];
    let mut ids = Vec::new();
    for (i, kind) in kinds.iter().enumerate() {
        let id = log
            .begin(
                Plan::from(*kind).start(1_764_590_400 + u32::try_from(i).unwrap() * 60, Some(-20)),
            )
            .unwrap();
        log.record(0, row(Some(150), Rower { distance_cm: Some(1200), ..Rower::default() }))
            .unwrap();
        log.stop(1).unwrap();
        assert!(log.headroom() < previous_room, "each sport consumes the same pool");
        previous_room = log.headroom();
        ids.push(id);
    }
    let (mut log, _) = Log::mount(log.into_inner()).unwrap();
    let mut listed = Vec::new();
    log.activities(|s| listed.push(s.header.id()));
    assert_eq!(listed, ids);
    for (id, expected) in ids.into_iter().zip(["training", "rowing", "training"]) {
        let bytes = write_fit(
            log.flash(),
            id,
            &FitOptions::new(Creator::una_watch(Some(60))),
            Bytes::default(),
        )
        .unwrap()
        .0;
        let messages = fitparser::from_bytes(&bytes).unwrap();
        let session =
            messages.iter().find(|m| m.kind() == fitparser::profile::MesgNum::Session).unwrap();
        let sport =
            session.fields().iter().find(|f| f.name() == "sport").unwrap().value().to_string();
        assert_eq!(sport, expected);
    }
}

#[test]
fn a_row_tells_missing_values_from_idle_and_keeps_full_distance() {
    let channels = rowing();
    assert_eq!(channels, Channels::HEART_RATE.and(Channels::ROWER));
    assert_eq!((channels.frame_len(), channels.frames_per_quad()), (Some(10), Some(1)));
    let missing = Sample::default();
    assert_eq!(missing.encode(channels).unwrap().bytes(), [255; 10]);
    let full = row(
        Some(150),
        Rower {
            distance_cm: Some(0x1234_5678),
            speed_mm_s: Some(3614),
            watts: Some(112),
            strokes_min: Some(27),
        },
    );
    let idle = row(
        None,
        Rower {
            distance_cm: Some(11780),
            speed_mm_s: Some(0),
            watts: Some(0),
            strokes_min: Some(0),
        },
    );
    for sample in [missing, full, idle] {
        let frame = sample.encode(channels).unwrap();
        assert_eq!(Sample::decode(channels, frame.bytes()), Some(sample));
    }
    let frame = full.encode(channels).unwrap();
    for len in 0..10 {
        assert_eq!(Sample::decode(channels, &frame.bytes()[..len]), None);
    }
}

#[test]
fn distance_starts_at_zero_and_counts_a_restarted_piece_once() {
    let mut distance = Distance::new(1178, 6_000);
    assert_eq!(distance.update(1178, 6_000), 0);
    assert_eq!(distance.update(1200, 6_100), 220);
    assert_eq!(distance.update(1200, 6_200), 220);
    assert_eq!(distance.update(0, 0), 220);
    assert_eq!(distance.update(30, 100), 520);
    assert_eq!(distance.update(30, 200), 520);
}

/// A piece restarted while no reading came, and rowed past where the last one ended, counts from
/// its start rather than from that last reading.
#[test]
fn a_piece_restarted_in_a_gap_counts_all_its_distance() {
    let mut distance = Distance::new(0, 0);
    assert_eq!(distance.update(12_000, 30_000), 120_000);
    assert_eq!(distance.update(15_000, 20_000), 270_000);
    assert_eq!(distance.update(15_100, 20_100), 271_000);
}

/// Metres rowed in a pause are not the recording's, nor is a piece begun in it.
#[test]
fn a_pause_leaves_its_distance_out() {
    let mut distance = Distance::new(0, 0);
    assert_eq!(distance.update(10_000, 24_000), 100_000);
    distance.resumed(None);
    assert_eq!(distance.update(12_000, 29_000), 100_000);
    assert_eq!(distance.update(12_100, 29_200), 101_000);
    distance.resumed(None);
    assert_eq!(distance.update(300, 700), 101_000);
    assert_eq!(distance.update(310, 720), 101_100);
    // With a reading as it resumes, all from there counts.
    distance.resumed(Some((900, 2_000)));
    assert_eq!(distance.update(1_500, 8_000), 107_100);
}

#[derive(Default)]
struct Bytes(Vec<u8>);
impl Sink for Bytes {
    type Error = core::convert::Infallible;
    fn begin(&mut self, _: u32) -> Result<(), Self::Error> {
        Ok(())
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn a_rowing_activity_survives_remount_and_exports_as_indoor_rowing() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 1)).unwrap();
    let id = log.begin(Plan::from(Kind::Rowing).start(1_764_590_400, Some(-20))).unwrap();
    let moving = Rower {
        distance_cm: Some(11780),
        speed_mm_s: Some(3614),
        watts: Some(112),
        strokes_min: Some(27),
    };
    log.record(0, row(Some(150), moving)).unwrap();
    // A disconnected second has missing fields rather than made-up rowing or heart rate.
    log.record(1, Sample::default()).unwrap();
    let idle = Rower { speed_mm_s: Some(0), watts: Some(0), strokes_min: Some(0), ..moving };
    log.record(2, row(None, idle)).unwrap();
    log.stop(3).unwrap();
    let (mut log, _) = Log::mount(log.into_inner()).unwrap();
    let output = write_fit(
        log.flash(),
        id,
        &FitOptions::new(Creator::una_watch(Some(60))),
        Bytes::default(),
    )
    .unwrap()
    .0;
    let messages = fitparser::from_bytes(&output).unwrap();
    let record_type = fitparser::profile::MesgNum::Record;
    let records: Vec<_> = messages.iter().filter(|m| m.kind() == record_type).collect();
    assert_eq!(records.len(), 2);
    let value = |m: &fitparser::FitDataRecord, name: &str| {
        m.fields()
            .iter()
            .find(|f| f.name() == name)
            .unwrap_or_else(|| panic!("missing {name}: {:?}", m.fields()))
            .value()
            .to_string()
    };
    assert_eq!(value(records[0], "distance"), "117.8");
    assert_eq!(value(records[0], "cadence"), "27");
    assert_eq!(value(records[0], "power"), "112");
    assert_eq!(value(records[0], "heart_rate"), "150");
    assert_eq!(value(records[1], "enhanced_speed"), "0");
    assert_eq!(value(records[1], "power"), "0");
    assert_eq!(value(records[1], "cadence"), "0");
    let session =
        messages.iter().find(|m| m.kind() == fitparser::profile::MesgNum::Session).unwrap();
    assert_eq!(value(session, "sport"), "rowing");
    assert_eq!(value(session, "sub_sport"), "indoor_rowing");
    assert_eq!(value(session, "total_distance"), "117.8");
}

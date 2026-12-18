use fit_encoder::Sink;
use fitparser::profile::MesgNum;
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::Channels;
use wrist_workout::record::{Kind, Plan};
use wrist_workout::sample::Sample;
use wrist_workout::{DropUnarchived, Log};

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
fn gps_survives_remount_and_exports_positions_and_hr_with_gaps() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 1), DropUnarchived::Refuse).unwrap();
    let old = log.start(Plan::from(Kind::Cardio).start(1_764_590_400, Some(-20))).unwrap();
    log.heart_rate(0, Some(120)).unwrap();
    log.stop(1).unwrap();
    let id = log.start(Plan::new(Kind::Cardio, true).start(1_764_590_500, Some(-20))).unwrap();
    let frames = [
        Sample {
            heart_rate: Some(150),
            position: Some((450_000_000, -750_000_000)),
            ..Sample::default()
        },
        Sample::default(),
        Sample { heart_rate: Some(151), position: None, ..Sample::default() },
        Sample {
            heart_rate: None,
            position: Some((-450_001_000, 750_001_000)),
            ..Sample::default()
        },
    ];
    let route = Plan::new(Kind::Cardio, true).channels();
    for (second, sample) in frames.iter().enumerate() {
        let frame = sample.encode(route).unwrap();
        assert_eq!(Sample::decode(route, frame.bytes()), Some(*sample));
        log.record(u32::try_from(second).unwrap(), *sample).unwrap();
    }
    log.stop(4).unwrap();
    let (mut log, _) = Log::mount(log.into_inner(), DropUnarchived::Refuse).unwrap();
    for activity in [old, id] {
        let data = write_fit(
            log.flash(),
            activity,
            &FitOptions::new(Creator::una_watch(60)),
            Bytes::default(),
        )
        .unwrap()
        .0;
        let messages = fitparser::from_bytes(&data).unwrap();
        let records: Vec<_> = messages.iter().filter(|m| m.kind() == MesgNum::Record).collect();
        if activity == old {
            assert_eq!(records.len(), 1);
            continue;
        }
        assert_eq!(records.len(), 3, "a completely missing second is omitted");
        let field = |i: usize, name: &str| records[i].fields().iter().find(|f| f.name() == name);
        assert!(field(0, "position_lat").is_some());
        assert!(field(0, "position_long").is_some());
        assert!(field(0, "heart_rate").is_some());
        assert!(field(1, "position_lat").is_none(), "a missing fix is never repeated");
        assert!(field(1, "heart_rate").is_some());
        assert!(field(2, "position_lat").is_some());
        assert!(field(2, "heart_rate").is_none());
    }
}

#[test]
fn invalid_coordinates_and_truncated_frames_never_become_positions() {
    let route = Plan::new(Kind::Cardio, true).channels();
    for position in [None, Some((i32::MAX, 0)), Some((0, i32::MIN))] {
        let frame = Sample { position, ..Sample::default() }.encode(route).unwrap();
        let bytes = frame.bytes();
        assert_eq!(Sample::decode(route, bytes).unwrap().position, None);
        for len in 0..bytes.len() {
            assert!(Sample::decode(route, &bytes[..len]).is_none());
        }
    }
}

#[test]
fn heart_rate_alone_stores_no_position_and_a_strap_zero_is_no_reading() {
    let sample = Sample { heart_rate: Some(0), position: Some((1, 2)), ..Sample::default() };
    let frame = sample.encode(Channels::HEART_RATE).unwrap();
    assert_eq!(frame.bytes(), [0]);
    assert_eq!(Sample::decode(Channels::HEART_RATE, frame.bytes()), Some(Sample::default()));
}

#[test]
fn a_frame_is_its_channels_widths_and_unknown_channels_hold_none() {
    let route = Channels::HEART_RATE.and(Channels::POSITION);
    assert_eq!(
        (Channels::HEART_RATE.frame_len(), Channels::HEART_RATE.frames_per_quad()),
        (Some(1), Some(11))
    );
    assert_eq!((route.frame_len(), route.frames_per_quad()), (Some(9), Some(1)));
    assert_eq!(route.and(Channels::POSITION), route, "a channel already there is not added again");
    for unknown in
        [Channels::from_bits(0), Channels::from_bits(8), route.and(Channels::from_bits(16))]
    {
        assert_eq!(unknown.frames_per_quad(), None, "{unknown:?}");
        assert_eq!(Sample::default().encode(unknown), None, "{unknown:?}");
    }
}

/// A route north, east across a missed second, then south-east: each record's distance spans
/// any gap and the summary carries the total.
#[test]
fn a_route_exports_its_distance_into_records_and_the_summary() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 1), DropUnarchived::Refuse).unwrap();
    let id = log.start(Plan::new(Kind::Cardio, true).start(1_764_590_500, None)).unwrap();
    let at = |lat: i32, lon: i32| Some((450_000_000 + lat * 10_000, -750_000_000 + lon * 10_000));
    for (second, position) in [at(0, 0), at(1, 0), None, at(1, 2), at(0, 3)].into_iter().enumerate()
    {
        log.record(
            u32::try_from(second).unwrap(),
            Sample { heart_rate: Some(140), position, ..Sample::default() },
        )
        .unwrap();
    }
    log.stop(5).unwrap();
    let data =
        write_fit(log.flash(), id, &FitOptions::new(Creator::una_watch(60)), Bytes::default())
            .unwrap()
            .0;
    let messages = fitparser::from_bytes(&data).unwrap();
    let metres = |kind, name: &str| -> Vec<f64> {
        messages
            .iter()
            .filter(|m| m.kind() == kind)
            .filter_map(|m| m.fields().iter().find(|f| f.name() == name))
            .map(|f| match *f.value() {
                fitparser::Value::Float64(x) => x,
                ref v => panic!("not a scaled value: {v:?}"),
            })
            .collect()
    };
    // Haversine over the Earth's mean radius, worked out apart from the exporter.
    let total = [0.0, 111.195_08, 268.445_93, 404.631_13];
    let near = |got: &[f64], want: &[f64]| {
        assert_eq!(got.len(), want.len(), "{got:?}");
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.02),
            "{got:?} against {want:?}"
        );
    };
    near(&metres(MesgNum::Record, "distance"), &total);
    near(&metres(MesgNum::Lap, "total_distance"), &total[3..]);
    near(&metres(MesgNum::Session, "total_distance"), &total[3..]);
}

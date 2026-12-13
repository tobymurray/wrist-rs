use fit_encoder::Sink;
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::gps::Frame;
use wrist_workout::record::{Kind, Plan};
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
    let old = log.start(Kind::Cardio.start(1_764_590_400, Some(-20))).unwrap();
    log.heart_rate(0, Some(120)).unwrap();
    log.stop(1).unwrap();
    let id = log.start(Plan::new(Kind::Cardio, true).start(1_764_590_500, Some(-20))).unwrap();
    let frames = [
        Frame { heart_rate: Some(150), position: Some((450_000_000, -750_000_000)) },
        Frame::default(),
        Frame { heart_rate: Some(151), position: None },
        Frame { heart_rate: None, position: Some((-450_001_000, 750_001_000)) },
    ];
    for (second, frame) in frames.iter().enumerate() {
        let bytes = frame.encode();
        assert_eq!(Frame::decode(&bytes), Some(*frame));
        log.sample(u32::try_from(second).unwrap(), &bytes).unwrap();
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
        let records: Vec<_> =
            messages.iter().filter(|m| m.kind() == fitparser::profile::MesgNum::Record).collect();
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
    for position in [None, Some((i32::MAX, 0)), Some((0, i32::MIN))] {
        let bytes = Frame { position, heart_rate: None }.encode();
        assert_eq!(Frame::decode(&bytes).unwrap().position, None);
        for len in 0..9 {
            assert!(Frame::decode(&bytes[..len]).is_none());
        }
    }
}

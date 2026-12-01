//! Writes an hour of indoor cardio with heart rate only, ending now, to a FIT file.
//!
//! ```sh
//! cargo run --example hr_activity -- out.fit
//! ```
//!
//! The heart rate is made up.

use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::time::SystemTime;

use fit_encoder::{
    Activity, DeviceInfo, Error, Event, FileId, FileType, IoSink, Lap, Manufacturer, OnePass,
    Options, Record, Session, Sport, SubSport, Timestamp, Writer,
};

const SECONDS: u32 = 3600;

fn heart_rate(t: u32) -> u8 {
    let bpm = match t {
        0..600 => 90 + t * 40 / 600, // warm-up
        600..3000 if (t - 600) % 480 < 240 => 150 + (t - 600) % 480 / 20, // interval
        600..3000 => 135,            // recovery
        _ => 130 - (t - 3000) * 30 / 600, // cool-down
    };
    u8::try_from(bpm + t % 3).unwrap_or(u8::MAX - 1)
}

fn activity(enc: &mut Writer<'_>, start: Timestamp) -> Result<(), Error> {
    let at = |s: u32| start.checked_add(s).expect("in range");
    let end = at(SECONDS);
    enc.file_id(
        &FileId::new(FileType::ACTIVITY, Manufacturer::DEVELOPMENT, 1, start).serial_number(1),
    )?;
    enc.device_info(
        &DeviceInfo::new(start)
            .manufacturer(Manufacturer::DEVELOPMENT)
            .product(1)
            .serial_number(1)
            .software_version(10)
            .product_name("fit-encoder example"),
    )?;
    enc.event(&Event::timer_start(start))?;
    let (mut sum, mut max) = (0u32, 0u8);
    for s in 0..SECONDS {
        let bpm = heart_rate(s);
        sum += u32::from(bpm);
        max = max.max(bpm);
        enc.record(&Record::new(at(s)).heart_rate(bpm))?;
    }
    let avg = u8::try_from(sum / SECONDS).expect("an average of u8s");
    let ms = SECONDS * 1000;
    let sport = (Sport::TRAINING, SubSport::CARDIO_TRAINING);
    enc.event(&Event::timer_stop_all(end))?;
    enc.lap(&Lap::new(start, end, ms, ms).heart_rate(avg, max).sport(sport.0, sport.1))?;
    enc.session(&Session::new(start, end, ms, ms).heart_rate(avg, max).sport(sport.0, sport.1))?;
    enc.activity(&Activity::new(end, ms))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).unwrap_or_else(|| "hr-activity.fit".into());
    let now = Timestamp::from_system_time(SystemTime::now()).ok_or("time")?;
    let start = Timestamp::from_fit(now.fit().checked_sub(SECONDS).ok_or("time")?);

    let mut file = OnePass::new(IoSink(BufWriter::new(File::create(&path)?)), Options::new())?;
    activity(&mut file.writer(), start)?;
    let IoSink(mut out) = file.finish()?;
    out.flush()?;
    println!("{path}: {} bytes", out.stream_position()?);
    Ok(())
}

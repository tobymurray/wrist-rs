//! Writes an hour of indoor cardio with heart rate and beat intervals, ending now, to a FIT file
//! in one pass.
//!
//! ```sh
//! cargo run --example hr_activity -- out.fit
//! ```
//!
//! The heart rate is made up, and the beats are evenly spaced at it.

use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::time::SystemTime;

use fit_encoder::{
    Device, Error, IoSink, Manufacturer, OnePass, Options, Record, Sport, SubSport, Timestamp,
    Writer,
};

const SECONDS: u32 = 3600;
const PAUSE: (u32, u32) = (1800, 1860);

fn heart_rate(t: u32) -> u8 {
    let bpm = match t {
        0..600 => 90 + t * 40 / 600, // warm-up
        600..3000 if (t - 600) % 480 < 240 => 150 + (t - 600) % 480 / 20, // interval
        600..3000 => 135,            // recovery
        _ => 130 - (t - 3000) * 30 / 600, // cool-down
    };
    u8::try_from(bpm + t % 3).unwrap_or(u8::MAX - 1)
}

fn activity(w: &mut Writer<'_>, start: Timestamp) -> Result<(), Error> {
    let at = |s: u32| start.checked_add(s).expect("in range");
    let watch = Device::new(Manufacturer::DEVELOPMENT, 1)
        .serial_number(1)
        .software_version(10)
        .product_name("fit-encoder example");
    w.start(start, &watch)?;
    w.session(start, Sport::TRAINING, SubSport::CARDIO_TRAINING)?;
    // Where the next beat falls, in milliseconds from this second.
    let mut next_beat = 0;
    for s in 0..SECONDS {
        if s == PAUSE.0 {
            w.pause(at(s))?;
        }
        if s == PAUSE.1 {
            w.resume(at(s))?;
        }
        if (600..=3000).contains(&s) && (s - 600) % 480 == 0 {
            w.lap(at(s))?;
        }
        if !(PAUSE.0..PAUSE.1).contains(&s) {
            w.record(&Record::new(at(s)).heart_rate(heart_rate(s)))?;
        }
        let interval = 60_000 / u16::from(heart_rate(s));
        let mut n = 0;
        while next_beat < 1000 {
            next_beat += interval;
            n += 1;
        }
        next_beat -= 1000;
        w.beat_intervals_ms(&[interval; 5][..n])?;
    }
    w.end(at(SECONDS))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).unwrap_or_else(|| "hr-activity.fit".into());
    let now = Timestamp::from_system_time(SystemTime::now()).ok_or("time")?;
    let start = Timestamp::from_fit(now.fit().checked_sub(SECONDS).ok_or("time")?);

    let options = Options::new().compressed_timestamps(true);
    let mut file = OnePass::new(IoSink(BufWriter::new(File::create(&path)?)), options)?;
    activity(&mut file.writer(), start)?;
    let IoSink(mut out) = file.finish()?;
    out.flush()?;
    println!("{path}: {} bytes", out.stream_position()?);
    Ok(())
}

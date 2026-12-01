# fit-encoder

Writes FIT activity files, the binary format that sports watches and bike computers record
activities in and that training services import. `no_std`, no allocation, no panics on the write
path, and no seeking: the header goes out first, the CRC last, so a file can be streamed to a
serial port, a radio link or append-only flash.

An activity is written as it happened, as timed calls: it starts, a session starts for each
sport (a triathlon has five, with its transitions), records arrive, laps end, the timer pauses
and resumes, and it ends. The encoder writes the rest: timer events, each lap, session and
activity message with its times, timer totals and heart rate summary, and their numbering and
counts. A call out of order, or a time before one already written, is refused.

```rust
use fit_encoder::*;

// A swim, a transition and a run, from a stored log of heart rates at 1 Hz per leg.
fn triathlon(w: &mut Writer, start: Timestamp, legs: &[(Sport, SubSport, &[u8])]) -> Result<(), Error> {
    let at = |s: u32| start.checked_add(s).unwrap();
    w.start(start, &Device::new(Manufacturer::DEVELOPMENT, 1).product_name("My watch"))?;
    let mut t = 0;
    for &(sport, sub_sport, hr) in legs {
        w.session(at(t), sport, sub_sport)?;
        for &bpm in hr {
            w.record(&Record::new(at(t)).heart_rate(bpm))?;
            t += 1;
        }
    }
    w.end(at(t))
}

let start = Timestamp::from_unix(1_764_590_400).unwrap();
let legs: [(Sport, SubSport, &[u8]); 3] = [
    (Sport::SWIMMING, SubSport::OPEN_WATER, &[120, 131, 140]),
    (Sport::TRANSITION, SubSport::SWIM_TO_BIKE_TRANSITION, &[142]),
    (Sport::RUNNING, SubSport::STREET, &[150, 155]),
];
let options = Options::new().compressed_timestamps(true).utc_offset(-5 * 3600);

let mut buf = [0u8; 2048];
let file = write(SliceSink::new(&mut buf), options, |w| triathlon(w, start, &legs)).unwrap();
assert_eq!(&file.written()[8..12], b".FIT");
```

The header holds the length of the messages after it, so `write` runs the source twice: once
to size the file, then to write it. It must make the same calls both times, as one reading a
stored log does; the second pass checks that it did.

A sink that can go back over what it wrote, such as a file or memory, takes a file in one pass
instead, as its calls arrive: a live recording, or a conversion read once. The bytes are the
same.

```rust
use fit_encoder::*;

let start = Timestamp::from_unix(1_764_590_400).unwrap();
let mut buf = [0u8; 2048];
let mut file = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
let mut w = file.writer();
w.start(start, &Device::new(Manufacturer::DEVELOPMENT, 1)).unwrap();
w.session(start, Sport::WALKING, SubSport::GENERIC).unwrap();
for (s, bpm) in (0..).zip([118, 120, 121]) {
    w.record(&Record::new(start.checked_add(s).unwrap()).heart_rate(bpm)).unwrap();
}
w.end(start.checked_add(3).unwrap()).unwrap();
let sink = file.finish().unwrap();
assert_eq!(&sink.written()[8..12], b".FIT");
```

Without features it is `no_std` and allocates nothing. `alloc` adds `to_vec` and `Vec<u8>` as a
sink; `std` adds `IoSink`, for any `std::io::Write` and, with `Seek`, one pass, and
`Timestamp::from_system_time`.

## What it writes

- Messages: `file_id`, `device_info` (the creator and any sensors), `event` (timer start, stop
  and stop-all), `record`, `lap`, `session` and `activity`.
- Records with any of position, altitude, heart rate, cadence, distance, speed, power and
  temperature, each set in its unit (`distance_meters`, `speed_meters_per_second`, ...).
- Laps and sessions with their times, timer totals, sport, and what their records add up to:
  distance, average speed, average and maximum heart rate, cadence and power, maximum speed,
  ascent and descent, average and maximum temperature, start and end positions and bounding
  box; and the lap and session counts.
- The header with its CRC, protocol 2.0, and the file CRC.
- Normal record headers, or compressed timestamp headers for records within 31 s of the
  previous timestamp.
- Only the fields a message has values for: its layout is those fields, and each layout's
  definition is written before its first message, and again when another layout has taken its
  local message type. A value that means "none", such as a heart rate of 255, is refused
  rather than written.

The sink is a one-method trait, `Sink`, so a UART, a flash writer or an `embedded_io::Write`
takes a few lines; it can also be told the file's length before the first byte. `PatchSink`
adds the one method one pass needs. `SliceSink` and `FnSink` come with the crate, and `size`
gives a file's length without writing it.

It does not read FIT files: [`fitparser`](https://crates.io/crates/fitparser) and
[`rustyfit`](https://crates.io/crates/rustyfit) do, and this crate's tests read every file they
write with both.

`examples/hr_activity.rs` writes an hour of made-up indoor cardio to a file in one pass.

## FIT and Garmin

FIT, the Flexible and Interoperable Data Transfer protocol, is Garmin's. This crate is an
independent implementation, written from Garmin's public documentation:

- [FIT Protocol](https://developer.garmin.com/fit/protocol/): the file header, record headers,
  definition and data messages, base types and the CRC;
- [Activity File](https://developer.garmin.com/fit/file-types/activity/) and
  [Encoding FIT Activity Files](https://developer.garmin.com/fit/cookbook/encoding-activity-files/):
  which messages an activity holds, in what order, and which fields each needs;
- [Working with Date Time Values](https://developer.garmin.com/fit/cookbook/datetime/): the
  FIT epoch.

Those pages give the file layout but only a few message and field numbers; the protocol page
leaves the rest to the SDK's profile. The few dozen numbers this crate needs are written by hand,
as interoperability facts that every FIT decoder shares, and its tests check each one by name
against two independent open-source decoders. It contains no part of the FIT SDK: no code, no
profile spreadsheet, nothing generated from either, and no example files. It is not affiliated
with or endorsed by Garmin. Files it writes carry the manufacturer ID you give;
`Manufacturer::DEVELOPMENT` (255) is the one Garmin's documentation uses for devices without an
assigned ID.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.

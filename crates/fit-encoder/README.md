# fit-encoder

Writes FIT activity files, the binary format that sports watches and bike computers record
activities in and that training services import. `no_std`, no allocation, no panics on the write
path, and no seeking: the header goes out first, the CRC last, so a file can be streamed to a
serial port, a radio link or append-only flash.

The header holds the length of the messages after it, so a file is written twice: once to a
sizer, which only counts, then to the real sink. Every message has a fixed layout, so with
normal headers the counting pass needs the same messages, not the same values; with compressed
timestamps it needs the same timestamps too, since a record's size depends on the gap before it.

```rust
use fit_encoder::*;

fn activity<S: Sink>(enc: &mut Encoder<S>, start: Timestamp, hr: &[u8]) -> Result<(), Error<S::Error>> {
    let n = hr.len() as u32;
    let end = start.checked_add(n).unwrap();
    let (ms, sport) = (n * 1000, (Sport::Training, SubSport::CardioTraining));
    enc.file_id(&FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, start))?;
    enc.event(&Event::timer_start(start))?;
    for (s, &bpm) in (0..).zip(hr) {
        enc.record(&Record::new(start.checked_add(s).unwrap()).heart_rate(bpm))?;
    }
    enc.event(&Event::timer_stop_all(end))?;
    enc.lap(&Lap::new(start, end, ms, ms).heart_rate(121, 125).sport(sport.0, sport.1))?;
    enc.session(&Session::new(start, end, ms, ms).heart_rate(121, 125).sport(sport.0, sport.1))?;
    enc.activity(&Activity::new(end, ms).utc_offset(-5 * 3600))
}

let start = Timestamp::from_unix(1_764_590_400).unwrap();
let hr = [118, 120, 121, 123, 125];
let options = Options::new().compressed_timestamps(true);

let mut sizer = Encoder::sizer(options);
activity(&mut sizer, start, &hr).unwrap();

let mut buf = [0u8; 512];
let mut enc = Encoder::new(SliceSink::new(&mut buf), options, sizer.data_size()).unwrap();
activity(&mut enc, start, &hr).unwrap();
let file = enc.finish().unwrap();
assert_eq!(&file.written()[8..12], b".FIT");
```

## What it writes

- Messages: `file_id`, `device_info`, `event` (timer start, stop and stop-all), `record`
  (timestamp and heart rate), `lap`, `session` and `activity`, with the fields a single- or
  multi-lap activity needs: times, average and maximum heart rate, sport and sub-sport.
- The header with its CRC, protocol 2.0, and the file CRC.
- Normal record headers, or compressed timestamp headers for records within 31 s of the
  previous timestamp.
- Invalid values for anything left unset.

The sink is a one-method trait, `Sink`, so a UART, a flash writer, a `std::io::Write` or an
`embedded_io::Write` takes a few lines. `SliceSink`, `FnSink` and the counting `Sizer` come with
the crate.

It does not read FIT files: [`fitparser`](https://crates.io/crates/fitparser) and
[`rustyfit`](https://crates.io/crates/rustyfit) do, and this crate's tests read every file they
write with both.

`examples/hr_activity.rs` writes an hour of made-up indoor cardio to a file.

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

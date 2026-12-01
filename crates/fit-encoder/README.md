# fit-encoder

Writes FIT activity files, the binary format that sports watches and bike computers record
activities in and that training services import. `no_std`, no allocation, no panics on the write
path, and no seeking: the header goes out first, the CRC last, so a file can be streamed to a
serial port, a radio link or append-only flash.

The header holds the length of the messages after it, so the source that describes a file runs
twice: once to size it, then to write it. It must write the same messages both times, as one
reading a stored log does; the second pass checks that it did.

```rust
use fit_encoder::*;

fn activity(w: &mut Writer, start: Timestamp, hr: &[u8]) -> Result<(), Error> {
    let n = hr.len() as u32;
    let end = start.checked_add(n).unwrap();
    let (ms, sport) = (n * 1000, (Sport::TRAINING, SubSport::CARDIO_TRAINING));
    w.file_id(&FileId::new(FileType::ACTIVITY, Manufacturer::DEVELOPMENT, 1, start))?;
    w.event(&Event::timer_start(start))?;
    for (s, &bpm) in (0..).zip(hr) {
        w.record(&Record::new(start.checked_add(s).unwrap()).heart_rate(bpm))?;
    }
    w.event(&Event::timer_stop_all(end))?;
    w.lap(&Lap::new(start, end, ms, ms).heart_rate(121, 125).sport(sport.0, sport.1))?;
    w.session(&Session::new(start, end, ms, ms).heart_rate(121, 125).sport(sport.0, sport.1))?;
    w.activity(&Activity::new(end, ms).utc_offset(-5 * 3600))
}

let start = Timestamp::from_unix(1_764_590_400).unwrap();
let hr = [118, 120, 121, 123, 125];
let options = Options::new().compressed_timestamps(true);

let mut buf = [0u8; 512];
let file = write(SliceSink::new(&mut buf), options, |w| activity(w, start, &hr)).unwrap();
assert_eq!(&file.written()[8..12], b".FIT");
```

A sink that can go back over what it wrote, such as a file or memory, takes a file in one pass
instead, as its messages arrive: a live recording, or a conversion read once. The bytes are the
same.

```rust
use fit_encoder::*;

let start = Timestamp::from_unix(1_764_590_400).unwrap();
let mut buf = [0u8; 256];
let mut file = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
let id = FileId::new(FileType::ACTIVITY, Manufacturer::DEVELOPMENT, 1, start);
file.writer().file_id(&id).unwrap();
for (s, bpm) in (0..).zip([118, 120, 121]) {
    file.writer().record(&Record::new(start.checked_add(s).unwrap()).heart_rate(bpm)).unwrap();
}
let sink = file.finish().unwrap();
assert_eq!(&sink.written()[8..12], b".FIT");
```

Without features it is `no_std` and allocates nothing. `alloc` adds `to_vec` and `Vec<u8>` as a
sink; `std` adds `IoSink`, for any `std::io::Write` and, with `Seek`, one pass, and
`Timestamp::from_system_time`.

## What it writes

- Messages: `file_id`, `device_info`, `event` (timer start, stop and stop-all), `record`
  (timestamp and heart rate), `lap`, `session` and `activity`, with the fields a single- or
  multi-lap activity needs: times, average and maximum heart rate, sport and sub-sport.
- The header with its CRC, protocol 2.0, and the file CRC.
- Normal record headers, or compressed timestamp headers for records within 31 s of the
  previous timestamp.
- FIT's "none" for anything left unset; a value that means "none", such as a heart rate of
  255, is refused rather than written.
- Each layout's definition before its first message, and again when another layout has taken
  its local message type: a record's layout is the fields it has values for.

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

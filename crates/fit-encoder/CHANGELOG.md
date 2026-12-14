# Changelog

All notable changes to this crate are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this crate adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] – 2026-12-14

### Added

- Every value of FIT profile 21.223's `sport`, `sub_sport`, `swim_stroke` and
  `exercise_category` as a constant, such as `Sport::RACKET`, `SubSport::SQUASH` and
  `SwimStroke::IM_BY_ROUND`, with its name, except `all` (254), which only goals carry.
- `SubSport::sports`: the sports the profile lists a sub-sport under, such as `racket` for
  `squash`, as `Sports`: any sport, those listed, or none stated.
- `from_name` and `FromStr` on `Sport`, `SubSport`, `SwimStroke` and `ExerciseCategory`, which
  read exactly what `Display` writes: the profile's name, or the number of a value it does not
  name; `UnknownName` is their error.
- `Leg::from_name`, the session a profile name gives: `volleyball` is `volleyball`/`generic`,
  `squash` is `racket`/`squash`, and `running/treadmill` names both; a name that gives no one
  session, or a pool swim without its pool, is a `NameError`. `Leg::sport` and `Leg::sub_sport`
  read a leg's back.

### Changed

- `Display` writes the profile's name for the values 0.1.2 wrote as numbers, such as
  `virtual_activity` for sub-sport 58.
- `Leg::check`, and so `Writer::leg` and `Writer::session`, refuse a sport or sub-sport of 254,
  the profile's `all`, which only goals carry.

## [0.1.2] – 2026-12-03

### Fixed

- The limits of `Pool::meters`, `Pool::yards`, `Record::speed_meters_per_second`,
  `Record::distance_meters`, `Record::distance_advanced_meters`, `Set::weight_kilograms` and
  `Set::weight_pounds` are stated as they hold on what the field keeps.
- Rounding no longer adds a half and truncates, which took 0.49999999999999994 of a field's unit
  up to 1. Positions too.

## [0.1.1] – 2026-12-03

### Added

- `Leg::check`, which refuses a leg that `Writer::leg` could never start, whatever the
  activity: `lap_swimming` without a pool, a pool of no length or too long, a sport or
  sub-sport of FIT's "none", or a name too long or holding a NUL. `leg` and `session` refuse
  through it.
- `LAPS_MAX`, `SESSIONS_MAX`, `LENGTHS_MAX`, `SETS_MAX` and `SENSORS_MAX`, the most of each an
  activity holds, and `DURATION_SECONDS_MAX` and `DISTANCE_METERS_MAX`, the longest a lap,
  session, length, set or timer lasts and the farthest an activity goes: the limits the
  encoder refuses past, so a recorder can refuse them first.

## [0.1.0] – 2026-12-02

### Added

- Writing FIT activity files as a stream, header first and CRC last, with no seeking: `write`
  runs a source twice to size the file, and `OnePass` writes one as its calls arrive and
  patches the length in at the end. `no_std`, with no allocation and no panics.
- An activity as timed calls on `Writer`: start, sensors, sessions and multisport legs with
  their transitions (`session`, `pool_swim`, `leg`), records, laps, pauses and resumes, pool
  lengths, strength sets and rests, heartbeat intervals, and the end. Calls out of order or
  back in time are refused and write nothing, and an activity that has started can always
  end.
- `LapTrigger`, a closed set of what ends a lap, for `Writer::lap_by`, with its profile name
  (`name`, `Display`); its number is the encoder's to write.
- Derived timer events and lap, session and activity messages: times, timer totals, distance,
  speed, heart rate, cadence, power, ascent and descent, temperature, positions and bounding
  box, pool swim lengths and strokes, strength repetitions, and their indexes and counts.
  Ascent and descent count sustained climbs of averaged altitude, each session's from where
  it starts.
- Developer fields of any number type or a string on records, laps and sessions, declared
  with their developer and checked against the file that declared them.
- `DevType`, `Scalar`, `Kind` and `Summary` are sealed: only the crate implements them, and
  they add no methods to the number types.
- Raw messages and raw record fields for what the crate does not model, refused where they
  would touch what it derives.
- Options for compressed timestamp headers, the UTC offset, automatic multisport and the
  profile version.
- Sinks: `Sink` and `PatchSink`, with `SliceSink` and `FnSink`, and `size` for a file's
  length; `alloc` adds `to_vec` and `VecSink`, `std` adds `IoSink`. A `Vec<u8>` is not a
  sink itself, so `Sink` adds no methods to it.
- `Timestamp::from_system_time`, with `std`.
- `async`: `AsyncSink`, `AsyncPatchSink`, `write_async` and `AsyncOnePass`, which write the
  same bytes and await the sink only between calls.
- `embedded-io` and `embedded-io-async`: `EmbeddedIo`, a sink of either crate's `Write`, and
  with `Seek` a patch sink. Its `EmbeddedIoError` is an `embedded_io::Error`.
- `Error` and `EmbeddedIoError` are non-exhaustive, and a `WriteError`'s chain names each
  cause once.

[0.2.0]: https://github.com/tobymurray/wrist-rs/compare/fit-encoder-v0.1.2...fit-encoder-v0.2.0
[0.1.2]: https://github.com/tobymurray/wrist-rs/compare/fit-encoder-v0.1.1...fit-encoder-v0.1.2
[0.1.1]: https://github.com/tobymurray/wrist-rs/compare/fit-encoder-v0.1.0...fit-encoder-v0.1.1
[0.1.0]: https://github.com/tobymurray/wrist-rs/tree/fit-encoder-v0.1.0/crates/fit-encoder

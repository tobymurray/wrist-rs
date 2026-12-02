use super::*;

fn write<S: Sink, E: From<Error>>(
    sink: S,
    options: Options,
    source: impl FnMut(&mut Writer<'_>) -> Result<(), E>,
) -> Result<S, WriteError<S::Error, E>> {
    write_with(sink, options, source, false)
}

fn size<E: From<Error>>(
    options: Options,
    mut source: impl FnMut(&mut Writer<'_>) -> Result<(), E>,
) -> Result<u32, E> {
    Ok(plan(options, &mut source, false)?.file_size)
}

/// A short activity.
fn tiny(w: &mut Writer<'_>) -> Result<(), Error> {
    w.start(T, &crate::Device::new(Manufacturer::DEVELOPMENT, 1))?;
    w.session(T, Sport::RUNNING, SubSport::GENERIC)?;
    w.record(&Record::new(T).heart_rate(80))?;
    w.end(T)
}

/// A one-pass file that needs no activity.
fn one_pass_raw<S: PatchSink>(sink: S) -> Result<OnePass<S>, S::Error> {
    let mut one = OnePass::new(sink, Options::new())?;
    one.st.require_end = false;
    Ok(one)
}
use crate::types::{FileType, Manufacturer, Sport, SubSport};
use std::cell::Cell;
use std::vec;
use std::vec::Vec;

#[derive(Default)]
struct VecSink {
    bytes: Vec<u8>,
    writes: Vec<usize>,
    begun: Option<u32>,
}

impl Sink for VecSink {
    type Error = ();

    fn begin(&mut self, file_size: u32) -> Result<(), ()> {
        self.begun = Some(file_size);
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), ()> {
        self.bytes.extend_from_slice(bytes);
        self.writes.push(bytes.len());
        Ok(())
    }
}

const T: Timestamp = Timestamp::from_fit(0x1122_3344);

fn at(s: u32) -> Timestamp {
    Timestamp::from_fit(0x1122_3340 + s)
}

fn crc(bytes: &[u8]) -> u16 {
    let mut c = Crc::new();
    c.update(bytes);
    c.value()
}

/// A `file_id` with every field, 13 bytes of data.
fn file_id() -> FileId {
    FileId::new(FileType::ACTIVITY, Manufacturer::DEVELOPMENT, 1, T).serial_number(7)
}

/// The file a source writes, checked against its size.
fn file(options: Options, mut f: impl FnMut(&mut Writer<'_>) -> Result<(), Error>) -> Vec<u8> {
    let size = size(options, &mut f).unwrap();
    let out = write(VecSink::default(), options, f).unwrap();
    assert_eq!(out.begun, Some(size));
    assert_eq!(out.bytes.len(), size as usize);
    assert_eq!(crc(&out.bytes), 0, "the file CRC covers header and messages");
    out.bytes
}

fn data(file: &[u8]) -> &[u8] {
    &file[14..file.len() - 2]
}

#[test]
fn header() {
    let out = file(Options::new().profile_version(0x0809), |w| w.raw_file_id(&file_id()));
    assert_eq!(out[..12], [14, 0x20, 0x09, 0x08, 35, 0, 0, 0, b'.', b'F', b'I', b'T']);
    assert_eq!(u16::from_le_bytes([out[12], out[13]]), crc(&out[..12]));
    assert_eq!(Options::default(), Options::new());
    assert_eq!(Options::new().profile_version, 2100);
}

#[test]
fn empty_file() {
    let out = file(Options::new(), |_| Ok(()));
    assert_eq!(out.len(), 16);
}

#[test]
fn definition_then_data_then_only_data() {
    let out = file(Options::new(), |w| {
        w.raw_file_id(&file_id())?;
        w.raw_file_id(&file_id())
    });
    let data = data(&out);
    assert_eq!(data.len(), 21 + 14 + 14);
    assert_eq!(
        data[..21],
        [0x44, 0, 0, 0, 0, 5, 0, 1, 0x00, 1, 2, 0x84, 2, 2, 0x84, 3, 4, 0x8C, 4, 4, 0x86]
    );
    assert_eq!((data[21], data[35]), (0x04, 0x04));
}

/// Each definition in a file: its header byte, global number and field count.
fn definitions(out: &[u8]) -> Vec<(u8, u16, u8)> {
    let mut defs = Vec::new();
    let mut sizes = [0usize; 16];
    let data = data(out);
    let mut i = 0;
    while i < data.len() {
        let h = data[i];
        if h & 0x40 != 0 {
            let n = data[i + 5] as usize;
            let fields = &data[i + 6..i + 6 + 3 * n];
            sizes[(h & 0x0F) as usize] = fields.chunks(3).map(|f| f[1] as usize).sum();
            defs.push((h, u16::from_le_bytes([data[i + 3], data[i + 4]]), data[i + 5]));
            i += 6 + 3 * n;
        } else if h & 0x80 != 0 {
            i += 1 + sizes[((h >> 5) & 0x03) as usize];
        } else {
            i += 1 + sizes[(h & 0x0F) as usize];
        }
    }
    defs
}

#[test]
fn global_numbers_and_local_types() {
    let out = file(Options::new(), |w| {
        w.raw_file_id(&file_id())?;
        w.raw_device_info(&DeviceInfo::new(T))?;
        w.raw_event(Event::timer_start(T))?;
        w.raw_record(Record::new(T).heart_rate(1))?;
        w.raw_lap(&Lap::new(T, T, 0, 0))?;
        w.raw_session(&Session::new(T, T, 0, 0))?;
        w.raw_activity(&Activity::new(T, 0))
    });
    assert_eq!(
        definitions(&out),
        [
            (0x44, 0, 5),
            (0x45, 23, 2),
            (0x46, 21, 3),
            (0x40, 20, 2),
            (0x47, 19, 8),
            (0x48, 18, 10),
            (0x49, 34, 6)
        ]
    );
}

#[test]
fn record_definitions() {
    let out = file(Options::new().compressed_timestamps(true), |w| {
        w.raw_record(Record::new(at(0)).heart_rate(60))?;
        w.raw_record(Record::new(at(1)).heart_rate(61))
    });
    #[rustfmt::skip]
    let want = [
        0x40, 0, 0, 20, 0, 2, 253, 4, 0x86, 3, 1, 0x02, // record, full
        0x00, 0x40, 0x33, 0x22, 0x11, 60,
        0x41, 0, 0, 20, 0, 1, 3, 1, 0x02, // record, compressed
        0x80 | 0x20 | 1, 61,
    ];
    assert_eq!(data(&out), want);
}

#[test]
fn each_record_layout_is_its_own() {
    let out = file(Options::new(), |w| {
        w.raw_record(Record::new(at(0)).heart_rate(60))?;
        w.raw_record(Record::new(at(1)))?;
        w.raw_record(Record::new(at(2)).heart_rate(62))?;
        w.raw_record(Record::new(at(3)))
    });
    assert_eq!(definitions(&out), [(0x40, 20, 2), (0x41, 20, 1)]);
    // Records with heart rate use type 0, records without use type 1.
    let data = data(&out);
    assert_eq!((data[12], data[18 + 9]), (0x00, 0x01));
}

#[test]
fn a_message_after_one_that_takes_its_local_type_is_defined_again() {
    let shape = Shape::Record { fields: RecordFields(0), compressed: false };
    let layout = Layout { global: RECORD_GLOBAL, shape, raw: extra::RawDefs::NONE, dev: 0 };
    let planned = |local, definition| Planned {
        layout,
        keep: Mask::ALL,
        local,
        count: 2,
        definition,
        body: 9,
    };
    let held = planned(5, 0);
    assert_eq!(held.after(&planned(5, 15)), 12 + 9, "its type taken");
    assert_eq!(held.after(&planned(6, 15)), 9, "another type");
    assert_eq!(held.after(&planned(5, 0)), 9, "nothing defined");
    assert_eq!(planned(5, 12).after(&planned(5, 15)), 12 + 9, "defined anyway");
}

#[test]
fn a_layout_evicted_is_defined_again() {
    let mut locals = Locals::new();
    let record = |hr: bool, compressed: bool| Layout {
        global: RECORD_GLOBAL,
        shape: Shape::Record {
            fields: if hr { RecordFields::HEART_RATE } else { RecordFields(0) },
            compressed,
        },
        raw: extra::RawDefs::NONE,
        dev: 0,
    };
    let layouts =
        [record(true, true), record(false, true), record(true, false), record(false, false)];
    for (i, l) in (0..).zip(layouts) {
        assert_eq!(locals.find(l), (i, true));
        locals.hold(i, l);
    }
    // Using 0 again makes 1 the oldest.
    assert_eq!(locals.find(layouts[0]), (0, false));
    locals.hold(0, layouts[0]);
    let fifth = Layout {
        global: RECORD_GLOBAL,
        shape: Shape::Record { fields: RecordFields(2), compressed: false },
        raw: extra::RawDefs::NONE,
        dev: 0,
    };
    assert_eq!(locals.find(fifth), (1, true));
    locals.hold(1, fifth);
    assert_eq!(locals.find(layouts[1]), (2, true));

    // Other messages never take a record's types.
    let msg = |global| Layout {
        global,
        shape: Shape::Message { fields: FileId::FIELDS, keep: Mask::ALL },
        raw: extra::RawDefs::NONE,
        dev: 0,
    };
    for (local, g) in (4..).zip(0..12) {
        assert_eq!(locals.find(msg(g)), (local, true));
        locals.hold(local, msg(g));
    }
    assert_eq!(locals.find(msg(12)), (4, true));
    assert_eq!(locals.find(msg(11)), (15, false));
}

#[test]
fn compressed_timestamps() {
    let headers = |options: Options, steps: &[(u32, bool)]| {
        let out = file(options, |w| {
            for &(s, is_event) in steps {
                if is_event {
                    w.raw_event(Event::timer_start(at(s)))?;
                } else {
                    w.raw_record(Record::new(at(s)).heart_rate(70))?;
                }
            }
            Ok(())
        });
        let mut h = Vec::new();
        let mut i = 14;
        while i < out.len() - 2 {
            let b = out[i];
            h.push(b);
            i += match b {
                b if b & 0x40 != 0 => 6 + 3 * out[i + 5] as usize,
                b if b & 0x80 != 0 => 2,
                0x00 => 6,
                0x04 => 7,
                b => panic!("{b:#x}"),
            };
        }
        h.into_iter().filter(|b| b & 0x40 == 0).collect::<Vec<_>>()
    };
    let on = Options::new().compressed_timestamps(true);
    // The first record has nothing to count from; then offsets wrap every 32 s.
    assert_eq!(
        headers(on, &[(0, false), (1, false), (31, false), (32, false), (32, false), (63, false)]),
        [0x00, 0xA1, 0xA0 | 31, 0xA0, 0xA0, 0xA0 | 31]
    );
    // A gap of 32 s or a step back writes the full timestamp.
    assert_eq!(headers(on, &[(0, false), (32, false), (31, false)]), [0x00, 0x00, 0x00]);
    // Any message's timestamp is a reference; the compressed layout, first here, takes type 0.
    assert_eq!(
        headers(on, &[(5, true), (6, false), (40, true), (41, false)]),
        [0x04, 0x86, 0x04, 0x89]
    );
    // Off, every record is full.
    assert_eq!(headers(Options::new(), &[(0, false), (1, false)]), [0x00, 0x00]);
}

#[test]
fn message_indexes_count_up() {
    let out = file(Options::new(), |w| {
        w.raw_lap(&Lap::new(T, T, 0, 0))?;
        w.raw_lap(&Lap::new(T, T, 0, 0))?;
        w.raw_session(&Session::new(T, T, 0, 0))?;
        w.raw_lap(&Lap::new(T, T, 0, 0))?;
        w.raw_session(&Session::new(T, T, 0, 0))
    });
    let data = data(&out);
    // With no sport, heart rate or totals, a lap has 8 fields and a session 10.
    let (lap_def, session_def) = (6 + 3 * 8, 6 + 3 * 10);
    let index = |at: usize| u16::from_le_bytes([data[at + 1], data[at + 2]]);
    let lap1 = lap_def;
    let lap2 = lap1 + 22;
    let session1 = lap2 + 22 + session_def;
    let lap3 = session1 + 26;
    let session2 = lap3 + 22;
    assert_eq!(
        [index(lap1), index(lap2), index(session1), index(lap3), index(session2)],
        [0, 1, 0, 2, 1]
    );
    assert_eq!(session2 + 26, data.len());
}

#[test]
fn message_indexes_run_out_before_the_mask() {
    let mut st = State::new(Options::new(), None);
    let mut w = Writer { out: &mut Counter, st: &mut st };
    w.st.laps = 0x0FFE;
    w.st.sessions = 0x0FFF;
    w.raw_lap(&Lap::new(T, T, 0, 0)).unwrap();
    assert_eq!(w.raw_lap(&Lap::new(T, T, 0, 0)), Err(Error::IndexFull));
    assert_eq!(w.raw_session(&Session::new(T, T, 0, 0)), Err(Error::IndexFull));
}

type Change = fn(&mut Writer<'_>) -> Result<(), Error>;

#[test]
fn a_source_that_changes_is_caught() {
    // More on the second pass: refused before any of the extra message is written.
    let pass = Cell::new(0);
    let r = write(VecSink::default(), Options::new(), |w| {
        pass.set(pass.get() + 1);
        w.raw_file_id(&file_id())?;
        if pass.get() == 2 {
            assert_eq!(w.raw_record(Record::new(T)), Err(Error::SourceChanged));
        }
        Ok::<_, Error>(())
    });
    assert!(r.is_ok(), "the source chose to go on, and wrote what was sized");

    // Less, or the same length with other values: refused at the end, with no CRC.
    let changes: [Change; 2] = [|_| Ok(()), |w| w.raw_event(Event::timer_stop(T))];
    for change in changes {
        let pass = Cell::new(0);
        let mut sink = VecSink::default();
        let r = write(&mut sink, Options::new(), |w| {
            pass.set(pass.get() + 1);
            w.raw_file_id(&file_id())?;
            if pass.get() == 1 {
                w.raw_event(Event::timer_stop_all(T))
            } else {
                change(w)
            }
        });
        assert_eq!(r.map(|_| ()), Err(WriteError::Source(Error::SourceChanged)));
        let sized = 14 + 35 + 6 + 3 * 3 + 7;
        assert!(sink.bytes.len() <= sized, "no CRC");
    }
}

#[test]
fn a_source_error_on_the_first_pass_writes_nothing() {
    #[derive(Debug, PartialEq)]
    enum Mine {
        Flash,
        Fit(Error),
    }
    impl From<Error> for Mine {
        fn from(e: Error) -> Self {
            Self::Fit(e)
        }
    }
    let mut sink = VecSink::default();
    let r = write(&mut sink, Options::new(), |w| {
        w.raw_file_id(&file_id())?;
        Err(Mine::Flash)
    });
    assert_eq!(r.map(|_| ()), Err(WriteError::Source(Mine::Flash)));
    assert_eq!((sink.begun, sink.bytes.len()), (None, 0));

    let r = write(&mut sink, Options::new(), |w| -> Result<(), Mine> {
        w.raw_device_info(&DeviceInfo::new(T).product_name("01234567890123456789"))?;
        Ok(())
    });
    assert_eq!(r.map(|_| ()), Err(WriteError::Source(Mine::Fit(Error::StringTooLong))));
}

#[test]
fn strings_too_long_write_nothing() {
    let out = file(Options::new(), |w| {
        let long = DeviceInfo::new(T).product_name("0123456789abcdefghij");
        assert_eq!(w.raw_device_info(&long), Err(Error::StringTooLong));
        w.raw_file_id(&file_id())
    });
    assert_eq!(definitions(&out), [(0x44, 0, 5)]);
}

#[test]
fn values_that_mean_none_write_nothing() {
    let out = file(Options::new(), |w| {
        assert_eq!(w.raw_record(Record::new(T).heart_rate(255)), Err(Error::OutOfRange));
        let lap = Lap::new(T, T, 0, 0).sport(Sport::new(255), SubSport::GENERIC);
        assert_eq!(w.raw_lap(&lap), Err(Error::OutOfRange));
        w.raw_lap(&Lap::new(T, T, 0, 0))
    });
    assert_eq!(definitions(&out), [(0x44, 19, 8)]);
    let index = u16::from_le_bytes([out[14 + 30 + 1], out[14 + 30 + 2]]);
    assert_eq!(index, 0, "a refused lap takes no index");
}

#[test]
fn sink_errors() {
    struct Fails(usize);
    impl Sink for Fails {
        type Error = usize;
        fn write(&mut self, bytes: &[u8]) -> Result<(), usize> {
            if self.0 < bytes.len() {
                return Err(self.0);
            }
            self.0 -= bytes.len();
            Ok(())
        }
    }
    let seen = Cell::new(Vec::new());
    let source = |w: &mut Writer<'_>| {
        let mut got = seen.take();
        got.push(w.raw_file_id(&file_id()));
        got.push(w.raw_event(Event::timer_start(T)));
        seen.set(got);
        Ok::<_, Error>(())
    };
    // The header fails.
    assert_eq!(write(Fails(13), Options::new(), source).map(|_| ()), Err(WriteError::Sink(13)));
    // A message fails; later ones are refused, and the source's own result is not what is
    // reported.
    seen.take();
    assert_eq!(write(Fails(20), Options::new(), source).map(|_| ()), Err(WriteError::Sink(6)));
    assert_eq!(seen.take()[2..], [Err(Error::Sink), Err(Error::Sink)]);
    // The CRC fails.
    let size = size(Options::new(), source).unwrap() as usize;
    assert_eq!(
        write(Fails(size - 1), Options::new(), source).map(|_| ()),
        Err(WriteError::Sink(1))
    );
    // begin can refuse.
    let mut small = [0u8; 15];
    assert_eq!(
        write(SliceSink::new(&mut small), Options::new(), |_| Ok::<_, Error>(())).map(|_| ()),
        Err(WriteError::Sink(Full))
    );
}

#[test]
fn bytes_reach_the_sink_in_stages() {
    let out = write(VecSink::default(), Options::new(), |w| {
        w.raw_device_info(&DeviceInfo::new(T).product_name("Watch"))?;
        w.raw_file_id(&file_id())
    })
    .unwrap();
    // Header, then the device_info's 41 bytes (timestamp, index and name) in stages, then
    // the file_id's 35, then the CRC.
    assert_eq!(out.writes, [14, 32, 9, 32, 3, 2]);
}

#[test]
fn too_large() {
    let mut st = State::new(Options::new(), None);
    let mut w = Writer { out: &mut Counter, st: &mut st };
    w.st.written = u32::MAX - FRAMING - 34;
    assert_eq!(w.raw_file_id(&file_id()), Err(Error::TooLarge));
    w.st.written = u32::MAX - FRAMING - 35;
    assert_eq!(w.raw_file_id(&file_id()), Ok(()));
    assert_eq!(w.st.written, u32::MAX - FRAMING);
}

#[test]
fn a_borrowed_sink_is_told_the_size() {
    let mut sink = VecSink::default();
    write(&mut sink, Options::new(), |w| w.raw_file_id(&file_id())).unwrap();
    assert_eq!(sink.begun, Some(14 + 35 + 2));
    let mut fns = FnSink(|_: &[u8]| Ok::<_, ()>(()));
    assert_eq!(fns.begin(7), Ok(()));
}

#[test]
fn writers_debug() {
    let mut st = State::new(Options::new(), None);
    let mut w = Writer { out: &mut Counter, st: &mut st };
    w.raw_file_id(&file_id()).unwrap();
    assert_eq!(std::format!("{w:?}"), "Writer { written: 35, .. }");
}

#[test]
fn slice_sink() {
    let mut buf = [0u8; 4];
    let mut s = SliceSink::new(&mut buf);
    assert_eq!(s.begin(4), Ok(()));
    assert_eq!(s.begin(5), Err(Full));
    s.write(&[1, 2]).unwrap();
    assert_eq!(s.begin(3), Err(Full));
    assert_eq!(s.write(&[3, 4, 5]), Err(Full));
    s.write(&[3, 4]).unwrap();
    assert_eq!(s.written(), [1, 2, 3, 4]);
}

#[test]
fn errors_display() {
    use std::string::ToString;
    assert_eq!(Error::Sink.to_string(), "the sink failed");
    assert_eq!(
        WriteError::<u8, Error>::Source(Error::IndexFull).to_string(),
        "no message_index left for another lap or session"
    );
    assert_eq!(
        WriteError::<Full, Error>::Sink(Full).to_string(),
        "sink failed: no room in the slice, or a patch outside what it holds"
    );
    assert_eq!(
        [Error::SourceChanged, Error::TooLarge, Error::StringTooLong, Error::OutOfRange]
            .map(|e| e.to_string()),
        [
            "the source wrote different messages on the second pass",
            "the file would be 4 GiB or more",
            "string longer than its field",
            "value out of its field's range",
        ]
    );
}

/// Writes the messages both ways, checking one pass gives the same bytes as two.
fn one_pass(mut f: impl FnMut(&mut Writer<'_>) -> Result<(), Error>) -> Vec<u8> {
    let two = file(Options::new(), &mut f);
    let mut buf = [0u8; 2048];
    let mut one = one_pass_raw(SliceSink::new(&mut buf)).unwrap();
    f(&mut one.writer()).unwrap();
    assert_eq!(one.finish().unwrap().written(), two);
    two
}

#[test]
fn one_pass_writes_what_two_do() {
    one_pass(|_| Ok(()));
    one_pass(|w| w.raw_file_id(&file_id()));
    let out = one_pass(|w| {
        w.raw_file_id(&file_id())?;
        w.raw_device_info(&DeviceInfo::new(T).product_name("Watch"))?;
        for s in 0..40 {
            w.raw_record(Record::new(at(s)).heart_rate(60))?;
        }
        w.raw_lap(&Lap::new(T, T, 0, 0))?;
        w.raw_activity(&Activity::new(T, 0))
    });
    assert!(out.len() > 40 * 6);
}

#[test]
fn one_pass_sink_errors() {
    // The header.
    let mut tiny = [0u8; 13];
    assert_eq!(OnePass::new(SliceSink::new(&mut tiny), Options::new()).map(|_| ()), Err(Full));
    // A message: refused then and after, and finish reports the sink's error.
    let mut small = [0u8; 40];
    let mut one = one_pass_raw(SliceSink::new(&mut small)).unwrap();
    assert_eq!(one.writer().raw_file_id(&file_id()), Err(Error::Sink));
    assert_eq!(one.writer().raw_file_id(&file_id()), Err(Error::Sink));
    let failed = one.finish().map(|_| ()).unwrap_err();
    let source = core::error::Error::source(&failed).map(std::string::ToString::to_string);
    assert_eq!(source, Some(std::string::ToString::to_string(&Full)));
    assert_eq!(failed.into_parts().0, WriteError::Sink(Full));
    // The CRC.
    let mut exact = [0u8; 14 + 35 + 1];
    let mut one = one_pass_raw(SliceSink::new(&mut exact)).unwrap();
    one.writer().raw_file_id(&file_id()).unwrap();
    let (error, one) = one.finish().map(|_| ()).unwrap_err().into_parts();
    assert_eq!(error, WriteError::Sink(Full));
    assert_eq!(one.into_sink().written()[4..8], [0; 4], "a header claiming no messages");
}

#[test]
fn one_pass_debug() {
    let mut buf = [0u8; 64];
    let one = one_pass_raw(SliceSink::new(&mut buf)).unwrap();
    assert_eq!(std::format!("{one:?}"), "OnePass { written: 0, .. }");
}

fn patch_through<P: PatchSink>(mut sink: P) -> Result<(), P::Error> {
    sink.patch(2, &[5])
}

#[test]
fn slice_sink_patches_only_what_it_wrote() {
    let mut buf = [0u8; 6];
    let mut s = SliceSink::new(&mut buf);
    s.write(&[1, 2, 3, 4]).unwrap();
    s.patch(3, &[9, 8]).unwrap();
    assert_eq!(s.written(), [1, 9, 8, 4]);
    s.patch(4, &[7]).unwrap();
    s.patch(1, &[6]).unwrap();
    assert_eq!(s.written(), [7, 9, 8, 6]);
    assert_eq!(s.patch(5, &[0]), Err(Full));
    assert_eq!(s.patch(1, &[0, 0]), Err(Full));
    assert_eq!(s.written(), [7, 9, 8, 6]);
    patch_through(&mut s).unwrap();
    assert_eq!(s.written(), [7, 9, 5, 6]);
}

#[test]
fn vec_and_io_sinks() {
    let source = tiny;
    let two = super::write(Vec::new(), Options::new(), source).unwrap();
    assert_eq!(crate::to_vec(Options::new(), source).unwrap(), two);
    assert_eq!(super::size(Options::new(), source).unwrap() as usize, two.len());

    let mut cursor = std::io::Cursor::new(vec![0xEE; 3]);
    cursor.set_position(3);
    let mut one = OnePass::new(IoSink(&mut cursor), Options::new()).unwrap();
    source(&mut one.writer()).unwrap();
    one.finish().unwrap();
    assert_eq!(cursor.get_ref()[..3], [0xEE; 3], "what came before the file is kept");
    assert_eq!(cursor.get_ref()[3..], two);
    assert_eq!(cursor.position(), 3 + two.len() as u64);

    let mut io = IoSink(std::io::Cursor::new(vec![0; 4]));
    io.0.set_position(4);
    assert_eq!(io.patch(2, &[1, 2, 3]).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    io.patch(4, &[1, 2]).unwrap();
    assert_eq!((io.0.get_ref().as_slice(), io.0.position()), (&[1, 2, 0, 0][..], 4));

    let mut v = vec![1, 2, 3];
    v.patch(2, &[9]).unwrap();
    v.patch(9, &[9]).unwrap();
    assert_eq!(v, [1, 9, 3], "a patch out of range changes nothing");
}

#[test]
fn a_file_opened_to_append_is_not_patched() {
    let path = std::env::temp_dir().join(std::format!("fit-encoder-{}.fit", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
    let mut one = OnePass::new(IoSink(file), Options::new()).unwrap();
    tiny(&mut one.writer()).unwrap();
    let result = one.finish().map_err(|e| e.into_parts().0);
    std::fs::remove_file(&path).unwrap();
    let Err(WriteError::Sink(e)) = result else { panic!("patched") };
    assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
}

#[test]
fn to_vec_passes_errors_on() {
    let long = DeviceInfo::new(T).product_name("0123456789abcdefghij");
    assert_eq!(
        crate::to_vec(Options::new(), |w| w.raw_device_info(&long)),
        Err(Error::StringTooLong)
    );
}

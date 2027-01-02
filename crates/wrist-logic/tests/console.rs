use wrist_logic::console::{
    after, room, since, Again, Heartbeat, Held, Log, Noted, Notes, Outlet, Piece, Read, Replay, Unconfigured, Up, HEADROOM, SKIP_MAX,
    STALL_MS,
};

/// Each line let out, taken in pieces of at most `piece` bytes.
fn releases<const N: usize>(held: &mut Held<N>, piece: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; piece];
    let mut line = Vec::new();
    for _ in 0..=N {
        let (n, more) = held.take(&mut buf);
        line.extend(&buf[..n]);
        if n == 0 || buf[n - 1] == b'\n' || !more {
            if !line.is_empty() {
                out.push(core::mem::take(&mut line));
            }
            if !more {
                return out;
            }
        }
    }
    panic!("the held output never emptied");
}

#[test]
fn output_comes_out_a_line_at_a_time() {
    let mut held = Held::<64>::new();
    for part in ["[usb] ", "pong\r\n", "[busy] a", " b\r\n", "tail"] {
        assert!(held.hold(part.as_bytes()));
    }
    assert_eq!(releases(&mut held, 128), [&b"[usb] pong\r\n"[..], b"[busy] a b\r\n", b"tail"]);
    assert_eq!(held.take(&mut [0; 8]), (0, false));
}

#[test]
fn a_line_longer_than_a_piece_comes_out_in_pieces() {
    let mut held = Held::<64>::new();
    assert!(held.hold(b"abcdefghij\r\nk\r\n"));
    let mut piece = [0u8; 4];
    let mut got = Vec::new();
    for _ in 0..64 {
        let (n, more) = held.take(&mut piece);
        assert!(n <= 4);
        got.push(piece[..n].to_vec());
        if !more {
            break;
        }
    }
    assert_eq!(got, [&b"abcd"[..], b"efgh", b"ij\r\n", b"k\r\n"]);
}

#[test]
fn what_does_not_fit_is_refused_whole_and_emptying_makes_room() {
    let mut held = Held::<8>::new();
    assert!(held.hold(b"12345\n"));
    assert!(!held.hold(b"abc"));
    assert!(held.hold(b"ab"));
    assert!(!held.hold(b"x"));
    assert_eq!(releases(&mut held, 8), [&b"12345\n"[..], b"ab"]);
    assert!(held.hold(b"12345678"));
    assert!(!held.hold(b"9"));
}

#[test]
fn a_line_still_being_written_is_not_whole() {
    let mut held = Held::<64>::new();
    assert!(!held.whole_line());
    assert!(held.hold(b"[ble] advertising, events 9"));
    assert!(!held.whole_line());
    assert!(held.hold(b", bonded 4\r\n[hb] 1"));
    assert!(held.whole_line());
    let mut piece = [0u8; 64];
    assert_eq!(held.take(&mut piece), (39, true));
    assert!(!held.whole_line());
}

#[test]
fn the_next_line_is_measured_with_its_end() {
    let mut held = Held::<64>::new();
    assert_eq!(held.next_len(), 0);
    assert!(held.hold(b"[usb] pong\r\n[hb] 1"));
    assert_eq!(held.next_len(), 12);
    held.take(&mut [0; 64]);
    assert_eq!(held.next_len(), 6);
}

#[test]
fn a_line_longer_than_the_headroom_allows_still_goes_into_an_empty_sink() {
    assert!(room(4096, 4096, 3000));
    assert!(!room(4095, 4096, 3000));
    assert!(room(HEADROOM + 100, 4096, 100));
    assert!(!room(HEADROOM + 99, 4096, 100));
}

/// A queue a line goes into whole or not at all.
struct Mirror {
    used: usize,
    dropped: usize,
}

impl Mirror {
    const CAPACITY: usize = 4096;

    fn put(&mut self, len: usize) {
        if self.used + len <= Self::CAPACITY {
            self.used += len;
        } else {
            self.dropped += 1;
        }
    }
}

/// About 2.5 KB of a command's output let out a line at a time, through [`room`] when
/// `paced`, over a battery-timed link that carries 220 bytes a connection event, behind a
/// `ble` line already queued; a full power report, which cannot wait, lands an event in.
/// The lines the mirror dropped.
fn long_output_beside_a_report(paced: bool) -> usize {
    let output = [287, 130, 101, 125, 186, 134, 151, 120, 121, 152, 108, 76, 92, 93, 146, 76, 110, 220, 64, 62];
    let report = [27, 48, 51, 18, 30, 51, 66, 121, 128, 76, 63, 84, 103, 69, 69, 91, 69, 154, 37];
    let mut mirror = Mirror { used: 760, dropped: 0 };
    let mut held = Held::<4096>::new();
    for len in output {
        let mut line = vec![b'x'; len - 2];
        line.extend(b"\r\n");
        assert!(held.hold(&line));
    }
    let mut piece = [0u8; 4096];
    let mut taken = 0;
    for event in 0..100 {
        while held.whole_line() && (!paced || room(Mirror::CAPACITY - mirror.used, Mirror::CAPACITY, held.next_len())) {
            let (n, _) = held.take(&mut piece);
            taken += 1;
            assert!(taken <= output.len(), "more came out than was held");
            mirror.put(n);
        }
        if event == 1 {
            for len in report {
                mirror.put(len);
            }
        }
        mirror.used = mirror.used.saturating_sub(220);
        if !held.whole_line() && mirror.used == 0 {
            return mirror.dropped;
        }
    }
    panic!("the output never drained");
}

#[test]
fn long_output_goes_at_the_links_pace_and_leaves_room_for_a_report() {
    assert!(long_output_beside_a_report(false) > 0);
    assert_eq!(long_output_beside_a_report(true), 0);
}

/// Every read from `at` to the end as it stands, in pieces of `piece` bytes, and where the first began.
fn read_all<const N: usize>(log: &Log<N>, at: u64, piece: usize) -> (Vec<u8>, u64) {
    let (mut out, mut buf, mut at, until) = (Vec::new(), vec![0u8; piece], at, log.end());
    let mut first = None;
    for _ in 0..=N {
        if at >= until {
            return (out, first.unwrap_or(at));
        }
        let r = log.read(at, until, &mut buf);
        first.get_or_insert(r.from);
        out.extend(&buf[..r.len]);
        assert!(r.from + r.len as u64 > at, "no progress from {at}");
        at = r.from + r.len as u64;
    }
    panic!("the log never ran out");
}

#[test]
fn each_line_carries_the_uptime_it_began_at() {
    let mut log = Log::<256>::new();
    log.record(5, b"[ble] conn");
    log.record(1_234_567, b"ected\r\n[pwr] 3900 mV\r\n");
    log.record(60_000, b"tail");
    assert_eq!(read_all(&log, 0, 256).0, b"0.005 [ble] connected\n1234.567 [pwr] 3900 mV\n60.000 tail");
    let mut buf = [0u8; 256];
    assert_eq!(log.read(0, log.end(), &mut buf).len as u64, log.end(), "to the end asked, a line in progress too");
}

#[test]
fn a_read_resumes_where_the_last_ended() {
    let mut log = Log::<256>::new();
    log.record(1000, b"a\n");
    let at = log.end();
    log.record(2000, b"b\n");
    assert_eq!(read_all(&log, at, 256).0, b"2.000 b\n");
    assert_eq!(read_all(&log, log.end(), 256).0, b"");
}

#[test]
fn pieces_end_at_a_line_s_end() {
    let mut log = Log::<256>::new();
    log.record(0, b"one\ntwo\nthree\n");
    let mut buf = [0u8; 16];
    let r = log.read(0, log.end(), &mut buf);
    assert_eq!(&buf[..r.len], b"0.000 one\n");
    assert_eq!(read_all(&log, 0, 16).0, b"0.000 one\n0.000 two\n0.000 three\n");
}

#[test]
fn a_line_longer_than_a_piece_still_comes_out() {
    let mut log = Log::<256>::new();
    log.record(0, b"abcdefghijklmnopqrstuvwxyz\n");
    assert_eq!(read_all(&log, 0, 8).0, b"0.000 abcdefghijklmnopqrstuvwxyz\n");
}

#[test]
fn a_read_from_what_was_overwritten_starts_at_a_whole_line() {
    let mut log = Log::<32>::new();
    for i in 0..10u8 {
        log.record(0, &vec![b'a' + i; 1 + usize::from(i % 2)]);
        log.record(0, b"\n");
    }
    assert_eq!(log.start(), log.end() - 32);
    let (got, from) = read_all(&log, 0, 64);
    assert_eq!(got, b"0.000 hh\n0.000 i\n0.000 jj\n");
    assert_eq!(log.end() - from, got.len() as u64);
    assert_eq!(read_all(&log, 0, 4).0, got);
}

#[test]
fn nothing_past_the_end_or_the_snapshot() {
    let mut log = Log::<64>::new();
    log.record(0, b"x\n");
    let until = log.end();
    log.record(0, b"y\n");
    let mut buf = [0u8; 64];
    let r = log.read(0, until, &mut buf);
    assert_eq!(&buf[..r.len], b"0.000 x\n");
    assert_eq!(log.read(until, until, &mut buf), Read { from: until, len: 0 });
    assert_eq!(log.read(500, 9999, &mut buf).len, 0);
}

#[test]
fn a_stamp_keeps_its_milliseconds_past_the_32_bit_count() {
    let mut log = Log::<64>::new();
    log.record(u64::from(u32::MAX), b"late\n");
    assert_eq!(read_all(&log, 0, 64).0, b"4294967.295 late\n");
}

#[test]
fn a_replay_to_the_last_line_end_leaves_a_line_in_progress_for_the_next() {
    let mut log = Log::<256>::new();
    log.record(0, b"done\r\n[ble] bonded devices: 1");
    let end = log.line_end();
    let mut buf = [0u8; 256];
    let r = log.read(0, end, &mut buf);
    assert_eq!(&buf[..r.len], b"0.000 done\n");
    log.record(0, b" AA:BB\r\n");
    assert_eq!(log.line_end(), log.end());
    let r = log.read(end, log.line_end(), &mut buf);
    assert_eq!(&buf[..r.len], b"0.000 [ble] bonded devices: 1 AA:BB\n");
}

struct Pipe {
    buf: Vec<u8>,
    cap: usize,
}

impl wrist_logic::console::Sink for Pipe {
    fn write(&mut self, bytes: &[u8]) -> usize {
        let n = bytes.len().min(self.cap - self.buf.len());
        self.buf.extend(&bytes[..n]);
        n
    }
}

#[test]
fn a_line_cut_short_drops_its_rest_and_the_next_starts_on_its_own() {
    let mut cut = wrist_logic::console::Cut::new();
    let mut pipe = Pipe { buf: Vec::new(), cap: 16 };
    assert_eq!(cut.feed(b"[hb] 1\r\n[hb] ", &mut pipe), 0);
    assert_eq!(cut.feed(b"2  uptime 9 s\r\n", &mut pipe), 12);
    assert_eq!(cut.feed(b"tail of nothing", &mut pipe), 15, "no room for the new line's lead");
    pipe.buf.clear();
    assert_eq!(cut.feed(b"\r\n[hb] 3\r\n", &mut pipe), 2);
    assert_eq!(pipe.buf, b"\r\n[hb] 3\r\n");
    pipe.buf.clear();
    assert_eq!(cut.feed(b"whole\r\n", &mut pipe), 0);
    assert_eq!(pipe.buf, b"whole\r\n");
}

#[test]
fn a_line_cut_short_at_its_end_still_ends_before_the_next() {
    let mut cut = wrist_logic::console::Cut::new();
    let mut pipe = Pipe { buf: Vec::new(), cap: 6 };
    assert_eq!(cut.feed(b"[hb] 1\r\n", &mut pipe), 2);
    pipe.cap = 64;
    assert_eq!(cut.feed(b"[hb] 2\r\n", &mut pipe), 0);
    assert_eq!(pipe.buf, b"[hb] 1\r\n[hb] 2\r\n");
}

#[test]
fn a_line_refused_whole_needs_no_lead() {
    let mut cut = wrist_logic::console::Cut::new();
    let mut pipe = Pipe { buf: b"x\r\n".to_vec(), cap: 4 };
    assert_eq!(cut.feed(b"", &mut pipe), 0);
    pipe.cap = 3;
    assert_eq!(cut.feed(b"[hb] 4\r\n", &mut pipe), 8);
    pipe.cap = 64;
    assert_eq!(cut.feed(b"[hb] 5\r\n", &mut pipe), 0);
    assert_eq!(pipe.buf, b"x\r\n[hb] 5\r\n");
}

#[test]
fn whole_lines_end_at_the_last_line_end() {
    use wrist_logic::console::whole_lines;
    assert_eq!(whole_lines(b"a\nb\nc"), 4);
    assert_eq!(whole_lines(b"abc"), 3);
    assert_eq!(whole_lines(b"a\n"), 2);
    assert_eq!(whole_lines(b""), 0);
}

#[test]
fn a_write_longer_than_the_log_keeps_its_end() {
    let mut log = Log::<16>::new();
    log.record(0, b"x\r\n");
    let text: Vec<u8> = (0..40u8).map(|i| b'a' + i % 26).chain(*b"\r\n").collect();
    log.record(0, &text);
    assert_eq!(log.end(), 8 + 6 + 41);
    assert_eq!(log.line_end(), log.end());
    let mut buf = [0u8; 16];
    let r = log.read(log.start(), log.end(), &mut buf);
    assert_eq!(&buf[..r.len], b"zabcdefghijklmn\n");
}

#[test]
fn a_host_that_stops_taking_packets_counts_as_stopped() {
    let mut outlet = Outlet::new();
    assert!(!outlet.stopped(1_000), "nothing offered");
    outlet.offer(1_000);
    assert!(!outlet.stopped(1_000 + STALL_MS - 1));
    assert!(outlet.stopped(1_000 + STALL_MS));
    assert!(outlet.stopped(60_000), "the port stays closed");
    outlet.taken();
    assert!(!outlet.stopped(60_000), "the port opened again");
}

/// Looks at `link` each millisecond for `for_ms`: what the first look to say so rebuilds it for.
fn rebuilt(link: &mut Unconfigured, for_ms: u32) -> Option<u32> {
    (0..for_ms).find_map(|_| link.waited(1))
}

/// A link just built, which its host has addressed and not configured.
fn left_addressed(link: &mut Unconfigured) {
    link.built();
    link.reset();
    link.addressed(1, false);
}

#[test]
fn a_link_addressed_and_not_configured_is_rebuilt_after_the_wait() {
    let mut link = Unconfigured::new();
    left_addressed(&mut link);
    assert_eq!(rebuilt(&mut link, 4_999), None);
    assert_eq!(link.waited(1), Some(5_000));
}

#[test]
fn each_rebuild_that_did_not_help_doubles_the_wait_up_to_the_longest() {
    let mut link = Unconfigured::new();
    for wait_ms in [5_000, 10_000, 20_000, 40_000, 80_000, 80_000, 80_000] {
        left_addressed(&mut link);
        assert_eq!(rebuilt(&mut link, 200_000), Some(wait_ms));
    }
}

#[test]
fn a_configuration_or_a_pulled_cable_forgives_the_rebuilds_before_it() {
    for forgive in [(|link| link.configured(true)) as fn(&mut Unconfigured), Unconfigured::cable_out] {
        let mut link = Unconfigured::new();
        left_addressed(&mut link);
        assert_eq!(rebuilt(&mut link, 200_000), Some(5_000));
        left_addressed(&mut link);
        forgive(&mut link);
        left_addressed(&mut link);
        assert_eq!(rebuilt(&mut link, 200_000), Some(5_000));
    }
}

#[test]
fn a_rebuild_for_anything_else_forgives_nothing() {
    let mut link = Unconfigured::new();
    left_addressed(&mut link);
    assert_eq!(rebuilt(&mut link, 200_000), Some(5_000));
    link.built();
    link.reset();
    link.configured(false);
    left_addressed(&mut link);
    assert_eq!(rebuilt(&mut link, 200_000), Some(10_000));
}

#[test]
fn only_a_link_addressed_and_not_configured_waits() {
    let not_waiting: [fn(&mut Unconfigured); 7] = [
        |_| {},
        |link| link.reset(),
        |link| link.addressed(0, false),
        |link| link.addressed(1, true),
        |link| {
            link.addressed(1, false);
            link.configured(true);
        },
        |link| {
            link.addressed(1, false);
            link.configured(false);
        },
        |link| {
            link.addressed(1, false);
            link.addressed(0, false);
        },
    ];
    for (case, host) in not_waiting.into_iter().enumerate() {
        let mut link = Unconfigured::new();
        link.built();
        host(&mut link);
        assert_eq!(rebuilt(&mut link, 200_000), None, "{case}");
    }
}

#[test]
fn a_wait_a_look_found_ended_starts_again_from_nothing() {
    for end in [Unconfigured::reset as fn(&mut Unconfigured), |link| link.configured(false), Unconfigured::built] {
        let mut link = Unconfigured::new();
        left_addressed(&mut link);
        assert_eq!(rebuilt(&mut link, 4_999), None);
        end(&mut link);
        assert_eq!(link.waited(1), None);
        link.addressed(1, false);
        assert_eq!(rebuilt(&mut link, 4_999), None);
        assert_eq!(link.waited(1), Some(5_000));
    }
}

#[test]
fn a_reset_and_a_new_address_between_two_looks_leave_the_wait_running() {
    let mut link = Unconfigured::new();
    left_addressed(&mut link);
    assert_eq!(rebuilt(&mut link, 4_999), None);
    link.reset();
    link.addressed(1, false);
    assert_eq!(link.waited(1), Some(5_000));
}

#[test]
fn any_address_waits_and_the_wait_is_the_time_between_looks() {
    for addr in 1..=127 {
        let mut link = Unconfigured::new();
        link.built();
        link.addressed(addr, false);
        assert_eq!((0..49).find_map(|_| link.waited(100)), None, "{addr}");
        assert_eq!(link.waited(100), Some(5_000), "{addr}");
    }
}

#[test]
fn a_note_the_same_as_the_last_is_counted_and_the_count_written_before_the_next() {
    let mut notes = Notes::new();
    assert_eq!(notes.note(1, "a", 0), Noted::Written(None));
    assert_eq!(notes.note(2, "a", 0), Noted::Counted);
    assert_eq!(notes.note(3, "a", 0), Noted::Counted);
    assert_eq!(notes.note(4, "b", 0), Noted::Written(Some(Again { ms: 3, times: 2 })));
    assert_eq!(notes.note(5, "b", 1), Noted::Written(None), "another value");
    assert_eq!(notes.note(6, "a", 1), Noted::Written(None), "another text");
}

#[test]
fn a_count_is_written_once() {
    let mut notes = Notes::new();
    assert_eq!(notes.settle(), None);
    notes.note(1, "a", 0);
    notes.note(2, "a", 0);
    assert_eq!(notes.settle(), Some(Again { ms: 2, times: 1 }));
    assert_eq!(notes.settle(), None);
}

#[test]
fn a_count_written_ends_the_run_and_the_note_is_written_when_it_next_comes() {
    let mut notes = Notes::new();
    notes.note(1, "a", 0);
    notes.note(2, "a", 0);
    assert_eq!(notes.settle(), Some(Again { ms: 2, times: 1 }));
    assert_eq!(notes.note(3, "a", 0), Noted::Written(None));
    assert_eq!(notes.settle(), None);
    assert_eq!(notes.note(4, "a", 0), Noted::Written(None), "with nothing counted too");
    assert_eq!(notes.note(5, "a", 0), Noted::Counted);
}

#[test]
fn a_host_reading_slowly_never_counts_as_stopped() {
    let mut outlet = Outlet::new();
    let mut now = 0;
    for _ in 0..100 {
        outlet.offer(now);
        now += STALL_MS - 1;
        assert!(!outlet.stopped(now));
        outlet.taken();
        now += 10 * STALL_MS;
        assert!(!outlet.stopped(now), "an idle pipe is not a stopped host");
    }
}

/// `log since <asked>`'s whole answer in pieces of at most `piece` bytes, `between` run on the log
/// after each piece, as other tasks write while a piece goes out.
fn answer<const N: usize>(log: &mut Log<N>, asked: u64, piece: usize, mut between: impl FnMut(&mut Log<N>)) -> (String, Vec<Piece>) {
    let mut replay = Replay::new(log, asked);
    let mut out = format!("{}\n", replay.head());
    let (mut buf, mut pieces) = (vec![0; piece], Vec::new());
    while let Some(p) = replay.next(log, &mut buf) {
        assert!(pieces.len() < N, "the replay never ended");
        out += core::str::from_utf8(&buf[..p.len]).unwrap();
        pieces.push(p);
        between(log);
    }
    (out + &replay.tail(61_005, 0).to_string(), pieces)
}

#[test]
fn a_replay_ends_at_the_last_line_end_when_it_was_asked() {
    let mut log = Log::<256>::new();
    log.record(1_000, b"one\r\ntwo\r\nhalf");
    let (text, pieces) = answer(&mut log, 0, 64, |log| log.record(2_000, b" more\r\n"));
    assert_eq!(text, "[log] since 0\n1.000 one\n1.000 two\n[log] next 20 at 61.005");
    assert_eq!(pieces, [Piece { len: 20, starts_line: true, ends_line: true }]);
    let (text, _) = answer(&mut log, 20, 64, |_| ());
    assert_eq!(text, "[log] since 20\n1.000 half more\n[log] next 36 at 61.005");
    let (text, pieces) = answer(&mut log, 36, 64, |_| ());
    assert_eq!((text.as_str(), pieces.len()), ("[log] since 36\n[log] next 36 at 61.005", 0));
}

#[test]
fn a_replay_asked_past_the_end_starts_over_and_says_so() {
    let mut log = Log::<64>::new();
    log.record(0, b"new boot\n");
    let (text, _) = answer(&mut log, 16, 64, |_| ());
    assert_eq!(text, "[log] since 16: past the end, so from the start (the watch restarted)\n0.000 new boot\n[log] next 15 at 61.005");
}

#[test]
fn a_line_longer_than_a_piece_says_where_it_starts_and_ends() {
    let mut log = Log::<256>::new();
    log.record(0, b"abcdefghijklmnop\nq\n");
    let (text, pieces) = answer(&mut log, 0, 10, |_| ());
    assert_eq!(text, "[log] since 0\n0.000 abcdefghijklmnop\n0.000 q\n[log] next 31 at 61.005");
    let at = |len, starts_line, ends_line| Piece { len, starts_line, ends_line };
    assert_eq!(pieces, [at(10, true, false), at(10, false, false), at(3, false, true), at(8, true, true)]);
}

#[test]
fn a_replay_counts_what_was_overwritten_before_it_was_read() {
    let mut log = Log::<32>::new();
    for c in *b"abcdef" {
        log.record(0, &[c, b'\n']);
    }
    let (text, _) = answer(&mut log, 0, 8, |_| ());
    assert_eq!(text, "[log] since 0\n0.000 d\n0.000 e\n0.000 f\n[log] next 48 at 61.005, 24 bytes lost");
    let mut grown = false;
    let (text, _) = answer(&mut log, 16, 8, |log| {
        if !core::mem::replace(&mut grown, true) {
            log.record(0, b"g\nh\n");
        }
    });
    assert_eq!(text, "[log] since 16\n0.000 c\n0.000 f\n[log] next 48 at 61.005, 16 bytes lost");
    grown = false;
    let (text, _) = answer(&mut log, 32, 8, |log| {
        if !core::mem::replace(&mut grown, true) {
            log.record(0, &[b'z'; 60]);
            log.record(0, b"\n");
        }
    });
    assert_eq!(text, "[log] since 32\n0.000 e\n[log] next 64 at 61.005, 24 bytes lost", "the rest gone meanwhile");
}

#[test]
fn a_read_from_what_is_gone_looks_only_so_far_for_a_whole_line() {
    const N: usize = 1_024;
    // The first line end kept, by how far it is from the oldest byte kept.
    let read = |newline: u64| {
        let mut log = Log::<N>::new();
        log.record(0, &[b'a'; 2 * N]);
        log.record(0, b"\n");
        log.record(0, &vec![b'b'; N - usize::try_from(newline).unwrap() - 1 - "0.000 ".len()]);
        let start = log.start();
        assert!(start > SKIP_MAX);
        let r = log.read(0, log.end(), &mut [0; 2 * N]);
        (r.from - start, r.len as u64)
    };
    let kept = N as u64;
    assert!(kept > SKIP_MAX);
    assert_eq!(read(SKIP_MAX - 1), (SKIP_MAX, kept - SKIP_MAX), "the last place looked at");
    assert_eq!(read(SKIP_MAX), (0, kept), "past it, from the oldest byte");
}

#[test]
fn a_replay_names_the_lines_dropped_on_the_way() {
    let replay = Replay::new(&Log::<32>::new(), 0);
    assert_eq!(replay.tail(16_500, 3).to_string(), "[log] next 0 at 16.500, 3 lines dropped on the way");
}

#[test]
fn a_position_is_asked_for_with_since_or_not_at_all() {
    assert_eq!(since(b""), Some(0));
    assert_eq!(since(b"  "), Some(0));
    assert_eq!(since(b"since 97"), Some(97));
    assert_eq!(since(b" since  18446744073709551615 "), Some(u64::MAX));
    for bad in [&b"since"[..], b"since x", b"since -1", b"97", b"until 97", b"\xff"] {
        assert_eq!(since(bad), None, "{bad:?}");
    }
}

/// As captures hold them.
#[test]
fn a_heartbeat_and_an_uptime_read_back_as_written() {
    let beat = Heartbeat { count: 17, uptime_s: 18, buttons: 5, dropped: 3 };
    assert_eq!(beat.to_string(), "[hb] 17  uptime 18 s  buttons 5  dropped 3");
    let most = Heartbeat { count: u32::MAX, uptime_s: u32::MAX, buttons: u32::MAX, dropped: u32::MAX };
    for beat in [beat, most] {
        assert_eq!(Heartbeat::read_uptime(&beat.to_string()), Some(beat.uptime_s));
    }
    for cut in ["[hb] 17  uptime 18 s  butt", "[hb] uptime 18 s  buttons 5  dropped 3"] {
        assert_eq!(Heartbeat::read_uptime(cut), Some(18), "{cut}");
    }
    assert_eq!(Heartbeat::read_uptime("[hb] 17  uptime 1"), None);
    assert_eq!(Up(18).to_string(), "[usb] uptime 18 s");
    assert_eq!(Up::read("[usb] uptime 18 s"), Some(Up(18)));
    assert_eq!(Up::read("[usb] uptime 18"), None);
}

/// The answers `tools/test-ble-suite.py` reads.
#[test]
fn the_answers_the_host_tools_tests_read_are_the_watchs() {
    let mut log = Log::<64>::new();
    log.record(12_500, b"[usb] console up\n");
    let restarted = answer(&mut log, 500, 64, |_| ()).0;
    log.record(13_000, b"[ble] advertising\n");
    log.record(13_250, b"[ble] connected\n");
    let lost = answer(&mut log, 0, 64, |_| ()).0;
    let replay = Replay::new(&log, 48);
    let dropped = format!("{}\n{}", replay.head(), replay.tail(61_005, 3));
    assert_eq!([restarted, lost, dropped, String::new()].join("\n"), include_str!("../../../tools/test-log-since.txt"));
}

#[test]
fn a_word_run_into_another_is_not_that_word() {
    let claim = |command: &'static [u8]| after(command, b"claim");
    assert_eq!(claim(b"claim"), Some(&b""[..]));
    assert_eq!(claim(b"claim discard"), Some(&b"discard"[..]));
    assert_eq!(claim(b"claim  discard "), Some(&b"discard"[..]));
    assert_eq!(claim(b"claimdiscard"), None);
    assert_eq!(claim(b"list"), None);
}

//! The BLE loop's deadlines: idle costs no wake, and everything it does by time has one.

use wrist_bluenrg2::wake::ble::{due, scan, timing, Paced, Power, State, Transfer};
use wrist_bluenrg2::driver::Unanswered;
use wrist_bluenrg2::wake::ble::{Outbox, Write, LOST, RESENDS};
use wrist_ble::AdvInterval;
use wrist_bluenrg2::wake::earliest;

const NOW: u64 = 1_000;

fn idle() -> State {
    State {
        now: NOW,
        work: false,
        transfer: Transfer::None,
        console: None,
        sync: Paced { pending: false, next_at: 0 },
        abandon_at: None,
    }
}

#[test]
fn earliest_ignores_the_missing() {
    assert_eq!(earliest([None, None]), None);
    assert_eq!(earliest([None, Some(5), Some(3), None]), Some(3));
    assert_eq!(earliest::<[Option<u64>; 0]>([]), None);
}

#[test]
fn idle_and_advertising_waits_for_events_only() {
    assert_eq!(due(&idle()), None);
    // No console subscriber, or nothing to send: still nothing.
    let s = State { console: Some(Paced { pending: false, next_at: 0 }), ..idle() };
    assert_eq!(due(&s), None);
}

#[test]
fn work_left_by_an_event_runs_on_the_next_pass() {
    let s = State { work: true, abandon_at: Some(61_000), ..idle() };
    assert_eq!(due(&s), Some(NOW));
}

#[test]
fn console_output_is_paced_and_quiet_during_a_transfer() {
    let c = Paced { pending: true, next_at: 1_010 };
    assert_eq!(due(&State { console: Some(c), ..idle() }), Some(1_010));
    let late = Paced { pending: true, next_at: 500 };
    assert_eq!(due(&State { console: Some(late), ..idle() }), Some(NOW), "never in the past");
    let s = State { console: Some(c), transfer: Transfer::Started, ..idle() };
    assert_eq!(due(&s), None, "the mirror waits while image bytes arrive");
    let s = State { console: Some(c), transfer: Transfer::Claimed, ..idle() };
    assert_eq!(due(&s), Some(1_010));
}

#[test]
fn sync_frames_are_paced_and_quiet_during_a_transfer() {
    let p = Paced { pending: true, next_at: 1_010 };
    assert_eq!(due(&State { sync: p, ..idle() }), Some(1_010));
    assert_eq!(due(&State { sync: Paced { next_at: 500, ..p }, ..idle() }), Some(NOW), "never in the past");
    assert_eq!(due(&State { sync: p, transfer: Transfer::Started, ..idle() }), None);
    assert_eq!(due(&State { sync: p, console: Some(Paced { pending: true, next_at: 1_020 }), ..idle() }), Some(1_010));
}

#[test]
fn the_earliest_wins() {
    let s = State { abandon_at: Some(61_000), console: Some(Paced { pending: true, next_at: 1_010 }), ..idle() };
    assert_eq!(due(&s), Some(1_010));
}

#[test]
fn a_quiet_transfer_is_abandoned_on_time() {
    let s = State { transfer: Transfer::Started, abandon_at: Some(6_000), ..idle() };
    assert_eq!(due(&s), Some(6_000));
}

#[test]
fn battery_is_slow_and_a_cable_is_fast() {
    let idle = timing(Power::Battery);
    let cable = timing(Power::Cable);
    assert!(idle.advertise.min().as_u16() >= 1_600, "about a second on battery");
    // An idle link wakes the radio at most about once a second.
    assert!(u32::from(idle.interval_min) * 125 / 100 * (1 + u32::from(idle.latency)) >= 500);
    assert!(cable.advertise.max().as_u16() <= 160 && cable.interval_max <= 24 && cable.latency == 0);
}

#[test]
fn interval_now_keeps_to_its_supervision_timeout() {
    use wrist_bluenrg2::shadow::menu::interval_now_ask;
    let ok = |min, max| interval_now_ask(min, max).is_some();
    assert!(ok(6, 6) && ok(12, 12) && ok(6, 1_999));
    // 2000 x 1.25 ms x 2 is the 5 s timeout itself.
    assert!(!ok(6, 2_000) && !ok(2_400, 3_200));
    assert!(!ok(5, 12) && !ok(24, 12));
}

#[test]
fn the_radio_survives_its_atomic() {
    use wrist_bluenrg2::wake::ble::Radio;
    for r in [Radio::Off, Radio::Starting, Radio::Idle, Radio::Advertising, Radio::Connected, Radio::Failed] {
        assert_eq!(Radio::from_u8(r as u8), r);
    }
}

/// `text` as the next chunk, of at most `most` bytes, after anything held or owed.
fn next_with(out: &mut Outbox<8>, most: usize, text: &[u8]) -> Vec<u8> {
    out.next(most, |b| {
        let n = text.len().min(b.len());
        b[..n].copy_from_slice(&text[..n]);
        n
    })
    .to_vec()
}

const BUFFERS: Result<u8, Unanswered> = Ok(0x64);
const SENT: Result<u8, Unanswered> = Ok(0);

#[test]
fn a_chunk_refused_for_want_of_buffers_goes_again_first() {
    let mut out = Outbox::<8>::default();
    assert_eq!(next_with(&mut out, 4, b"pong"), b"pong");
    for _ in 0..=RESENDS + 1 {
        assert!(!out.sent(BUFFERS));
        assert!(out.pending());
        assert_eq!(out.next(4, |_| panic!("the held chunk goes first")), b"pong");
    }
    assert!(!out.sent(SENT));
    assert!(!out.pending());
    assert_eq!(out.next(4, |_| 0), b"");
}

#[test]
fn a_chunk_refused_for_want_of_buffers_waits_for_the_pool() {
    let mut out = Outbox::<8>::default();
    assert_eq!(next_with(&mut out, 4, b"pong"), b"pong");
    assert!(!out.sent(BUFFERS));
    assert!(out.waits_for_pool());
    out.pool_available();
    assert!(!out.waits_for_pool());
    assert!(out.pending());
    assert_eq!(out.next(4, |_| panic!("the held chunk goes first")), b"pong");
    assert!(!out.sent(Ok(0x46)));
    assert!(!out.waits_for_pool(), "a definite refusal goes again on the timer");
    out.next(4, |_| panic!("held"));
    assert!(!out.sent(BUFFERS));
    out.clear();
    assert!(!out.waits_for_pool());
    // Nothing held: no pool to wait for.
    out.pool_available();
    assert!(!out.pending());
}

#[test]
fn a_wait_for_the_pool_ends_with_its_chunk() {
    let waiting = || {
        let mut out = Outbox::<8>::default();
        assert_eq!(next_with(&mut out, 4, b"pong"), b"pong");
        assert!(!out.sent(BUFFERS));
        assert_eq!(out.next_at(1_000, 10, 500), 1_500);
        out
    };
    let mut cleared = waiting();
    cleared.clear();
    assert_eq!(cleared.next_at(1_000, 10, 500), 1_010);
    let mut told = waiting();
    told.pool_available();
    assert_eq!(told.next_at(1_000, 10, 500), 1_010);
    assert_eq!(Outbox::<8>::default().next_at(1_000, 10, 500), 1_010);
}

/// A drain hands out what follows the refusal before the refusal is taken.
#[test]
fn a_pool_free_again_before_the_refusal_is_taken_is_not_waited_for() {
    let mut out = Outbox::<8>::default();
    assert_eq!(next_with(&mut out, 4, b"pong"), b"pong");
    out.pool_available();
    assert!(!out.sent(BUFFERS));
    assert_eq!(out.next_at(1_000, 10, 500), 1_010);
    // It says nothing of the next refusal.
    assert_eq!(next_with(&mut out, 4, b""), b"pong");
    assert!(!out.sent(BUFFERS));
    assert_eq!(out.next_at(1_000, 10, 500), 1_500);
}

#[test]
fn a_definite_refusal_sends_the_chunk_again() {
    let refusals = [Ok(0x0C), Ok(0x41), Ok(0x46), Ok(0x47), Err(Unanswered::NotTaken), Err(Unanswered::Restarted), Err(Unanswered::TooLong)];
    for refused in refusals {
        let mut out = Outbox::<8>::default();
        assert_eq!(next_with(&mut out, 8, b"ok\r\n"), b"ok\r\n");
        assert!(!out.sent(refused), "{refused:?}");
        assert!(out.pending());
        assert_eq!(out.next(8, |_| panic!("the refused chunk goes first")), b"ok\r\n");
        assert!(!out.sent(SENT));
        assert!(!out.pending());
    }
}

#[test]
fn a_chunk_refused_past_its_resends_is_marked_lost() {
    let mut out = Outbox::<64>::default();
    out.next(64, |b| {
        b[..6].copy_from_slice(b"[hb] 1");
        6
    });
    for _ in 0..RESENDS {
        assert!(!out.sent(Ok(0x46)));
        // Want of buffers is not counted against it.
        out.next(64, |_| panic!("held"));
        assert!(!out.sent(BUFFERS));
        out.next(64, |_| panic!("held"));
    }
    assert!(out.sent(Ok(0x46)));
    assert!(out.pending());
    // It never went, so the central is not inside a line.
    let got = out.next(64, |b| {
        b[..4].copy_from_slice(b"x\r\n_");
        4
    });
    assert_eq!(got, [&LOST[2..], b"x\r\n_"].concat());
}

/// A chunk of at most `most` from the pipe, answered `answer`; what the central has, if it
/// went.
fn notify<const N: usize>(out: &mut Outbox<8>, ring: &mut Ring<N>, most: usize, answer: Result<u8, Unanswered>) -> Vec<u8> {
    let chunk = out
        .next(most, |b| {
            let r = ring.read(b.len());
            b[..r.len()].copy_from_slice(&r);
            r.len()
        })
        .to_vec();
    let lost = out.sent(answer);
    assert_eq!(lost, answer == Err(Unanswered::NoReply));
    chunk
}

/// What the central reads as the outbox empties the pipe.
fn drain<const N: usize>(out: &mut Outbox<8>, ring: &mut Ring<N>) -> Vec<u8> {
    let mut central = Vec::new();
    for _ in 0..=N {
        if !out.pending() && ring.len() == 0 {
            return central;
        }
        central.extend(notify(out, ring, 8, SENT));
    }
    panic!("the outbox never emptied");
}

#[test]
fn a_chunk_that_may_have_gone_is_followed_by_a_line_saying_so() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(heartbeat(&mut lines, &mut ring, 97), 0);
    let mut central = notify(&mut out, &mut ring, 8, SENT);
    // No reply: " uptime " may or may not have reached it.
    notify(&mut out, &mut ring, 8, Err(Unanswered::NoReply));
    assert!(out.pending());
    central.extend(drain(&mut out, &mut ring));
    assert_eq!(central, [&b"[hb] 97 "[..], LOST, b"194 s\r\n"].concat());
}

#[test]
fn a_whole_line_that_may_have_gone_gets_the_marker_and_no_blank_line() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(lines.feed(b"[hb] 1\r\nnext\r\n", &mut ring), 0);
    notify(&mut out, &mut ring, 8, Err(Unanswered::NoReply));
    assert_eq!(drain(&mut out, &mut ring), [&LOST[2..], b"next\r\n"].concat());
}

#[test]
fn a_clear_while_a_chunk_is_in_flight_counts_that_chunk() {
    // Whether the central had the chunk across a detach and re-attach.
    for (answer, lead) in [(SENT, true), (Err(Unanswered::NoReply), true), (BUFFERS, false), (Ok(0x46), false)] {
        let mut ring = Ring::<64>::new();
        let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
        let mut out = Outbox::<8>::default();
        assert_eq!(lines.feed(b"ab\r\n[hb] 2 uptime\r\n", &mut ring), 0);
        let mut central = notify(&mut out, &mut ring, 4, SENT);
        let chunk = out.next(4, |b| {
            let r = ring.read(b.len());
            b[..r.len()].copy_from_slice(&r);
            r.len()
        });
        assert_eq!(chunk, b"[hb]");
        out.clear();
        ring.clear();
        lines.clear();
        assert_eq!(lines.feed(b"[ble] console attached\r\n", &mut ring), 0);
        assert!(!out.sent(answer), "{answer:?}");
        assert_eq!(out.pending(), lead, "{answer:?}: the stale chunk is not held");
        if answer == SENT {
            central.extend(b"[hb]");
        }
        central.extend(drain(&mut out, &mut ring));
        let expected: &[u8] = match (answer == SENT, lead) {
            (true, _) => b"ab\r\n[hb]\r\n[ble] console attached\r\n",
            (false, true) => b"ab\r\n\r\n[ble] console attached\r\n",
            (false, false) => b"ab\r\n[ble] console attached\r\n",
        };
        assert_eq!(central, expected, "{answer:?}");
    }
}

#[test]
fn a_whole_line_in_flight_at_a_clear_needs_no_new_line() {
    let mut out = Outbox::<8>::default();
    assert_eq!(next_with(&mut out, 8, b"[hb] 1\r\n"), b"[hb] 1\r\n");
    out.clear();
    assert!(!out.sent(SENT));
    assert!(!out.pending());
    assert_eq!(next_with(&mut out, 8, b"x"), b"x");
}

#[test]
fn a_line_ended_in_flight_at_a_clear_needs_no_new_line_after_a_cut_one() {
    let mut out = Outbox::<8>::default();
    assert_eq!(next_with(&mut out, 4, b"[hb] 1\r\n"), b"[hb]");
    assert!(!out.sent(SENT));
    assert_eq!(next_with(&mut out, 8, b" 1\r\n"), b" 1\r\n");
    out.clear();
    assert!(!out.sent(SENT));
    assert!(!out.pending());
}

#[test]
fn an_answer_with_nothing_in_flight_changes_nothing() {
    let mut out = Outbox::<8>::default();
    assert_eq!(out.next(8, |_| 0), b"");
    assert!(!out.sent(Err(Unanswered::NoReply)));
    assert!(!out.sent(Ok(0x46)));
    assert!(!out.pending());
    // A link's outbox replaced while a chunk was in flight.
    let mut out = Outbox::<8>::default();
    assert_eq!(next_with(&mut out, 8, b"[hb]"), b"[hb]");
    out = Outbox::default();
    assert!(!out.sent(BUFFERS));
    assert!(!out.pending());
}

/// embassy-sync's `Pipe` as the mirror uses it: a write fills only the contiguous span up
/// to the buffer's end, so it can be short even with room after the wrap.
struct Ring<const N: usize> {
    buf: [u8; N],
    start: usize,
    end: usize,
    full: bool,
}

impl<const N: usize> Ring<N> {
    fn new() -> Self {
        Self { buf: [0; N], start: 0, end: 0, full: false }
    }

    fn len(&self) -> usize {
        match (self.full, self.start <= self.end) {
            (true, _) => N,
            (false, true) => self.end - self.start,
            (false, false) => N - self.start + self.end,
        }
    }

    fn clear(&mut self) {
        self.start = self.end;
        self.full = false;
    }

    fn read(&mut self, most: usize) -> Vec<u8> {
        let n = self.len().min(most);
        let out = (0..n).map(|i| self.buf[(self.start + i) % N]).collect();
        self.start = (self.start + n) % N;
        self.full &= n == 0;
        out
    }
}

impl<const N: usize> wrist_bluenrg2::wake::ble::Sink for Ring<N> {
    fn free(&self) -> usize {
        N - self.len()
    }

    fn write(&mut self, bytes: &[u8]) -> usize {
        if self.full {
            return 0;
        }
        let span = if self.start <= self.end { N - self.end } else { self.start - self.end };
        let n = span.min(bytes.len());
        self.buf[self.end..self.end + n].copy_from_slice(&bytes[..n]);
        self.end = (self.end + n) % N;
        self.full = n > 0 && self.start == self.end;
        n
    }
}

/// A heartbeat line as the image writes it: in pieces.
fn heartbeat(lines: &mut wrist_bluenrg2::wake::ble::Lines<64>, ring: &mut Ring<64>, beat: u32) -> u32 {
    let mut lost = 0;
    for piece in ["[hb] ", &beat.to_string(), "  uptime ", &(beat * 2).to_string(), " s", "\r\n"] {
        lost += lines.feed(piece.as_bytes(), ring);
    }
    lost
}

#[test]
fn a_mirrored_line_crosses_the_pipes_end_whole() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    ring.end = 60;
    ring.start = 60;
    assert_eq!(heartbeat(&mut lines, &mut ring, 214), 0);
    assert_eq!(ring.read(64), b"[hb] 214  uptime 428 s\r\n");
}

#[test]
fn a_full_pipe_drops_whole_lines_and_counts_them() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut read = Vec::new();
    let mut lost = 0;
    for beat in 0..200 {
        lost += heartbeat(&mut lines, &mut ring, beat);
        if beat % 7 == 0 {
            read.extend(ring.read(20));
        }
    }
    read.extend(ring.read(64));
    let text = String::from_utf8(read).unwrap();
    let marker = core::str::from_utf8(&LOST[2..LOST.len() - 2]).unwrap();
    assert!(lost > 0, "the pipe never filled");
    let (mut previous, mut flagged, mut got) = (None, false, 0);
    for line in text.split_terminator("\r\n") {
        if line == marker {
            flagged = true;
            continue;
        }
        let beat: u32 = line.strip_prefix("[hb] ").and_then(|l| l.split(' ').next()).unwrap().parse().unwrap();
        assert_eq!(line, format!("[hb] {beat}  uptime {} s", beat * 2), "spliced");
        assert_eq!(flagged, previous.map_or(beat > 0, |p| beat > p + 1), "beat {beat}: a loss unmarked, or a mark with none");
        previous = Some(beat);
        flagged = false;
        got += 1;
    }
    assert_eq!(got + lost as usize, 200);
}

#[test]
fn a_line_dropped_for_want_of_room_is_marked_before_the_next() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    ring.end = 40;
    assert_eq!(lines.feed(b"[report] a line of thirty bytes\r\n", &mut ring), 1);
    ring.read(64);
    assert_eq!(lines.feed(b"next\r\n", &mut ring), 0);
    assert_eq!(ring.read(64), [&LOST[2..], b"next\r\n"].concat());
}

#[test]
fn two_lines_fed_together_go_or_drop_each_on_its_own() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    ring.end = 56;
    assert_eq!(lines.feed(b"[hb] 1\r\n[hb] 2\r\n", &mut ring), 1);
    ring.read(56);
    assert_eq!(ring.read(64), b"[hb] 1\r\n");
}

#[test]
fn the_suite_looks_for_the_line_a_loss_leaves() {
    let marker = core::str::from_utf8(&LOST[2..LOST.len() - 2]).unwrap();
    assert!(include_str!("../../../tools/ble-suite.py").contains(&format!("OUTPUT_LOST = '{marker}'")));
}

#[test]
fn a_line_longer_than_the_holder_cut_short_ends_before_the_next() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<16>::default();
    let long = [b'x'; 100];
    assert_eq!(lines.feed(&long, &mut ring), 1);
    assert_eq!(lines.feed(b"yy\r\n", &mut ring), 0);
    assert_eq!(ring.read(64), [b'x'; 64]);
    assert_eq!(lines.feed(b"next\r\n", &mut ring), 0);
    assert_eq!(ring.read(64), [LOST, b"next\r\n"].concat());
}

#[test]
fn a_detach_forgets_the_line_in_hand() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    assert_eq!(lines.feed(b"[hb] 3", &mut ring), 0);
    lines.clear();
    assert_eq!(lines.feed(b"[ble] console attached\r\n", &mut ring), 0);
    assert_eq!(ring.read(64), b"[ble] console attached\r\n");
}

#[test]
fn a_line_whose_only_refused_piece_is_its_end_is_not_counted_lost() {
    let mut ring = Ring::<300>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<256>::default();
    ring.end = 44;
    let body = [b'x'; 256];
    assert_eq!(lines.feed(&body, &mut ring) + lines.feed(b"\r\n", &mut ring), 0);
    ring.read(300);
    assert_eq!(lines.feed(b"next\r\n", &mut ring), 0);
    assert_eq!(ring.read(300), b"\r\nnext\r\n");
    // An empty line refused outright is lost.
    ring.full = true;
    assert_eq!(lines.feed(b"\r\n", &mut ring), 1);
}

/// An update's last byte is in: what was queued is stale, and its reader reads on.
fn discard<const N: usize, const M: usize>(lines: &mut wrist_bluenrg2::wake::ble::Lines<M>, out: &mut Outbox<8>, ring: &mut Ring<N>) {
    let missed = out.discard();
    let held = ring.len() > 0;
    ring.clear();
    lines.emptied(held || missed);
}

#[test]
fn a_line_half_sent_when_the_pipe_is_discarded_ends_before_the_marker() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(heartbeat(&mut lines, &mut ring, 97), 0);
    let mut central = notify(&mut out, &mut ring, 8, SENT);
    discard(&mut lines, &mut out, &mut ring);
    assert_eq!(lines.feed(b"[update] ok\r\n", &mut ring), 0);
    central.extend(drain(&mut out, &mut ring));
    assert_eq!(central, [b"[hb] 97 ", LOST, b"[update] ok\r\n"].concat());
}

#[test]
fn a_held_chunk_discarded_is_marked_and_a_whole_line_gets_no_blank_one() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(lines.feed(b"[hb] 1\r\nabcdef\r\n", &mut ring), 0);
    let mut central = notify(&mut out, &mut ring, 8, SENT);
    // Refused for want of buffers, held, and never sent.
    notify(&mut out, &mut ring, 8, BUFFERS);
    assert_eq!(ring.len(), 0);
    discard(&mut lines, &mut out, &mut ring);
    assert_eq!(lines.feed(b"[update] ok\r\n", &mut ring), 0);
    central.extend(drain(&mut out, &mut ring));
    assert_eq!(central, [b"[hb] 1\r\n", &LOST[2..], b"[update] ok\r\n"].concat());
}

/// A line lost before the discard, in the pipe or on the air, is marked after it.
#[test]
fn a_marker_owed_when_the_pipe_is_discarded_is_still_owed() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    ring.end = 40;
    assert_eq!(lines.feed(b"[report] a line of thirty bytes\r\n", &mut ring), 1);
    ring.read(64);
    discard(&mut lines, &mut out, &mut ring);
    assert_eq!(lines.feed(b"[update] ok\r\n", &mut ring), 0);
    assert_eq!(drain(&mut out, &mut ring), [&LOST[2..], b"[update] ok\r\n"].concat());

    assert_eq!(lines.feed(b"[hb] 1\r\n", &mut ring), 0);
    notify(&mut out, &mut ring, 8, Err(Unanswered::NoReply));
    discard(&mut lines, &mut out, &mut ring);
    assert_eq!(lines.feed(b"[update] ok\r\n", &mut ring), 0);
    assert_eq!(drain(&mut out, &mut ring), [&LOST[2..], b"[update] ok\r\n"].concat());
}

#[test]
fn a_discard_that_loses_nothing_is_not_marked() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    // The central has "[hb]", its line cleared since: only a line end is owed.
    assert_eq!(next_with(&mut out, 4, b"[hb]"), b"[hb]");
    assert!(!out.sent(SENT));
    out.clear();
    assert_eq!(lines.feed(b"a line in ", &mut ring), 0);
    discard(&mut lines, &mut out, &mut ring);
    assert_eq!(lines.feed(b"hand\r\n", &mut ring), 0);
    assert_eq!(drain(&mut out, &mut ring), b"\r\na line in hand\r\n");
}

#[test]
fn a_long_line_with_a_piece_discarded_is_dropped_to_its_end() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<16>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(lines.feed(&[b'x'; 20], &mut ring), 0);
    let mut central = notify(&mut out, &mut ring, 8, SENT);
    central.extend(notify(&mut out, &mut ring, 8, SENT));
    assert_eq!(ring.len(), 0);
    discard(&mut lines, &mut out, &mut ring);
    assert_eq!(lines.feed(b"xx\r\nnext\r\n", &mut ring), 0);
    central.extend(drain(&mut out, &mut ring));
    assert_eq!(central, [&[b'x'; 16][..], LOST, b"next\r\n"].concat());
}

#[test]
fn a_held_chunk_is_dropped_at_a_clear_and_a_whole_line_gets_no_blank_one() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(lines.feed(b"[hb] 1\r\nabcdefghij\r\n", &mut ring), 0);
    let mut central = notify(&mut out, &mut ring, 8, SENT);
    // Refused for want of buffers, held, and never sent.
    notify(&mut out, &mut ring, 8, BUFFERS);
    ring.clear();
    lines.clear();
    out.clear();
    assert_eq!(lines.feed(b"[update] ok\r\n", &mut ring), 0);
    central.extend(drain(&mut out, &mut ring));
    assert_eq!(central, b"[hb] 1\r\n[update] ok\r\n");
}

/// Another central, or the same one attaching again, is owed no marker for what it never read.
#[test]
fn a_clear_owes_no_marker() {
    let mut ring = Ring::<64>::new();
    let mut lines = wrist_bluenrg2::wake::ble::Lines::<64>::default();
    let mut out = Outbox::<8>::default();
    assert_eq!(lines.feed(b"[hb] 1\r\nabcdefghij\r\n", &mut ring), 0);
    notify(&mut out, &mut ring, 8, Err(Unanswered::NoReply));
    ring.end = (ring.start + 60) % 64;
    assert_eq!(lines.feed(b"dropped\r\n", &mut ring), 1);
    ring.clear();
    lines.clear();
    out.clear();
    assert_eq!(lines.feed(b"[ble] console attached\r\n", &mut ring), 0);
    assert_eq!(drain(&mut out, &mut ring), b"[ble] console attached\r\n");
}

/// A scan the wearer asks for listens through nine tenths of each advertising period, the
/// period that paces it, at every interval the watch advertises at.
#[test]
fn an_asked_for_scan_listens_through_each_advertising_period() {
    let periods = [Power::Cable, Power::Battery].map(|p| timing(p).advertise.min().as_u16());
    for i in periods.into_iter().chain([792, 0x20, 0x4000]) {
        let s = scan(AdvInterval::new(i, i));
        assert_eq!((s.interval().as_u16(), s.window().as_u16()), (i, i - i / 10), "{i}");
    }
    assert_eq!(scan(None), scan(Some(timing(Power::Battery).advertise)));
}

struct Rx(wrist_bluenrg2::wake::ble::Writes);

impl Rx {
    fn arrived<'a>(&mut self, link: (u16, u64), may_be_tagged: bool, data: &'a [u8], at: u64) -> Write<'a> {
        use wrist_ble::{ConnHandle, Instant};
        // FNV-1a: any hash of the bytes stands in for the firmware's CRC.
        let crc = data.iter().fold(0x811C_9DC5_u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        self.0.arrived((ConnHandle::new(link.0), Instant(link.1)), crc, may_be_tagged, data, at, 30)
    }

    /// What of `data` runs.
    fn take<'a>(&mut self, link: (u16, u64), may_be_tagged: bool, data: &'a [u8]) -> Option<&'a [u8]> {
        match self.arrived(link, may_be_tagged, data, 0) {
            Write::New(run) | Write::Doubled(run) | Write::Again(run) => Some(run),
            Write::Dropped => None,
        }
    }
}

fn rx() -> Rx {
    Rx(wrist_bluenrg2::wake::ble::Writes::default())
}

const LINK: (u16, u64) = (0x801, 1000);

#[test]
fn a_write_reported_twice_within_an_interval_is_doubled() {
    let mut rx = rx();
    let (short, long) = (&[7; 20][..], &[8; 21][..]);
    assert_eq!(rx.arrived(LINK, true, short, 100), Write::New(short));
    assert_eq!(rx.arrived(LINK, true, short, 102), Write::Doubled(short));
    assert_eq!(rx.arrived(LINK, true, short, 140), Write::New(short), "a short command sent again");
    assert_eq!(rx.arrived(LINK, true, short, 170), Write::New(short), "at one interval a central can follow it");
    assert_eq!(rx.arrived(LINK, true, long, 171), Write::New(long));
    assert_eq!(rx.arrived(LINK, true, long, 400), Write::Again(long));
    assert_eq!(rx.arrived(LINK, true, long, 401), Write::Doubled(long));
}

#[test]
fn a_tagged_repeat_is_dropped_however_late_and_long() {
    let mut rx = rx();
    for data in [&b"\x81press up"[..], &[0x82; 40]] {
        assert_eq!(rx.arrived(LINK, true, data, 100), Write::New(&data[1..]));
        for at in [102, 200, 1000] {
            assert_eq!(rx.arrived(LINK, true, data, at), Write::Dropped, "{at}");
        }
    }
    assert_eq!(rx.arrived(LINK, true, b"\x80ping", 100), Write::New(b"ping"));
    assert_eq!(rx.arrived(LINK, true, b"\x80ping", 102), Write::Doubled(b"ping"));
}

#[test]
fn a_repeated_tagged_command_runs_once_and_without_its_tag() {
    let mut rx = rx();
    assert_eq!(rx.take(LINK, true, b"\x81press up\r\n"), Some(&b"press up\r\n"[..]));
    assert_eq!(rx.take(LINK, true, b"\x81press up\r\n"), None);
    assert_eq!(rx.take(LINK, true, b"\x81press up\r\n"), None, "however often it comes");
    assert_eq!(rx.take(LINK, true, b"\x82press up\r\n"), Some(&b"press up\r\n"[..]), "sent again");
    assert_eq!(rx.take(LINK, true, b"\xBFpress up\r\n"), Some(&b"press up\r\n"[..]));
    assert_eq!(rx.take(LINK, true, b"\x81press up\r\n"), Some(&b"press up\r\n"[..]), "the sequence come round");
    assert_eq!(rx.take(LINK, true, b"\x81press down\r\n"), Some(&b"press down\r\n"[..]), "another client's, at the same sequence");
}

#[test]
fn an_untagged_write_is_taken_whole_every_time() {
    let mut rx = rx();
    for text in ["ping\r\n", "press up", "\u{e9}t\u{e9}", "\u{7f}", ""] {
        assert_eq!(rx.take(LINK, true, text.as_bytes()), Some(text.as_bytes()));
        assert_eq!(rx.take(LINK, true, text.as_bytes()), Some(text.as_bytes()), "{text:?}");
    }
}

#[test]
fn sequence_0_always_runs_and_starts_the_link_over() {
    let mut rx = rx();
    assert_eq!(rx.take(LINK, true, b"\x81ping"), Some(&b"ping"[..]));
    for _ in 0..2 {
        assert_eq!(rx.take(LINK, true, b"\x80ping"), Some(&b"ping"[..]));
    }
    assert_eq!(rx.take(LINK, true, b"\x81ping"), Some(&b"ping"[..]));
}

#[test]
fn a_tag_is_forgotten_with_its_link() {
    let mut rx = rx();
    for link in [LINK, (0x801, 2000), (0x802, 2000)] {
        assert_eq!(rx.take(link, true, b"\x81press up"), Some(&b"press up"[..]), "{link:?}");
    }
}

#[test]
fn an_image_keeps_every_byte_and_not_the_update_commands_repeat() {
    let mut rx = rx();
    assert_eq!(rx.take(LINK, true, b"\x81update 40 0\r\n"), Some(&b"update 40 0\r\n"[..]));
    assert_eq!(rx.take(LINK, false, b"\x81update 40 0\r\n"), None);
    for _ in 0..2 {
        assert_eq!(rx.take(LINK, false, &[0x81; 20]), Some(&[0x81; 20][..]));
    }
}

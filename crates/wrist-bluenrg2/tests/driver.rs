//! A command's exchange and a reset's boot against a scripted BlueNRG-2 on a virtual clock.

mod common;

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bluenrg2::{BleStatus, BootReason};
use common::{driver, driver_at, event, Shared, TestDriver};
use embassy_futures::block_on;
use wrist_ble::{ConnHandle, ConnParams, FailureKind, Op, OpId, OpKind, Outcome, RadioEvent, ResetCause, Reason};
use wrist_ble::Lost;
use wrist_bluenrg2::driver::{Got, Reply, Unanswered, BOOT_WITHIN_US, DRAIN_READS, RESET_MS, REPLY_WITHIN_US};
use wrist_bluenrg2::gatt::Handles;
use wrist_bluenrg2::{op_deadline, L2CAP_TIMEOUT};
use wrist_bluenrg2::transport::MAX_READ;

const OPCODE: u16 = 0xFC81;

/// Command Complete for `opcode`.
fn complete(opcode: u16, status: u8, params: &[u8]) -> Vec<u8> {
    event(0x0E, &[&[0x01][..], &opcode.to_le_bytes(), &[status], params].concat())
}

/// `ACI_BLUE_INITIALIZED` with `reason`.
fn boot(reason: u8) -> Vec<u8> {
    event(0xFF, &[0x01, 0x00, reason])
}

/// A link going down: a packet that is neither a reply nor a boot.
fn down(link: u8) -> Vec<u8> {
    event(0x05, &[0x00, link, 0x08, 0x13])
}

fn link_down(link: u8) -> RadioEvent {
    RadioEvent::LinkDown { link: ConnHandle::new(0x0800 | u16::from(link)), reason: Reason(0x13) }
}

/// What drains handed out, each with its bytes.
type Handed = Vec<(Vec<u8>, Got)>;

fn drained(d: &mut TestDriver) -> Handed {
    let mut out = [0u8; MAX_READ];
    let mut all = Vec::new();
    while let Some(got) = block_on(d.next(&mut out)) {
        let len = match got {
            Got::Packet { len, .. } | Got::Boot { len, .. } => len,
            Got::Unreadable { .. } | Got::Event(_) => 0,
        };
        all.push((out[..len].to_vec(), got));
    }
    all
}

/// A whole exchange as ble.rs runs it, the chip answering with `reads` once it has the command:
/// what the drains handed out meanwhile, and the reply.
fn exchange(c: &Shared, d: &mut TestDriver, reads: Vec<Vec<u8>>) -> (Handed, Result<Reply, Unanswered>) {
    block_on(d.send(OPCODE, &[])).unwrap();
    c.borrow_mut().queued.extend(reads);
    let mut all = Vec::new();
    for _ in 0..100 {
        if !block_on(d.awaiting()) {
            return (all, d.reply());
        }
        all.extend(drained(d));
    }
    panic!("the exchange never ended");
}

fn now(c: &Shared) -> u64 {
    c.borrow().now
}

#[test]
fn a_reply_ends_the_exchange_once_the_drain_that_brought_it_is_over() {
    let (c, mut d) = driver(128);
    let reply = complete(OPCODE, 0x00, &[0xAB, 0xCD]);
    let (got, r) = exchange(&c, &mut d, vec![down(1), [reply.clone(), down(2)].concat(), down(3)]);
    let bytes: Vec<Vec<u8>> = got.iter().map(|(b, _)| b.clone()).collect();
    assert_eq!(bytes, [down(1), reply, down(2), down(3)]);
    assert!(matches!(got[0].1, Got::Packet { event, .. } if event == Some(link_down(1))));
    assert!(matches!(got[1].1, Got::Packet { event: None, .. }), "a reply is no event");
    let r = r.unwrap();
    assert_eq!((r.status, &r.params[..r.len]), (BleStatus::SUCCESS, &[0xAB, 0xCD][..]));
    assert_eq!(drained(&mut d), [], "nothing is drained until asked");
}

/// The packets handed out before the reply came before it, and those after it after it.
#[test]
fn the_reply_is_known_at_its_place_in_the_stream() {
    let (c, mut d) = driver(128);
    let reply = complete(OPCODE, 0x00, &[]);
    block_on(d.send(OPCODE, &[])).unwrap();
    c.borrow_mut().queued.extend([[down(1), reply, down(2)].concat()]);
    assert!(!d.replied());
    assert!(block_on(d.awaiting()));
    let mut out = [0u8; MAX_READ];
    let mut seen = Vec::new();
    while let Some(got) = block_on(d.next(&mut out)) {
        seen.push((got, d.replied()));
    }
    let replied: Vec<bool> = seen.iter().map(|(_, r)| *r).collect();
    assert_eq!(replied, [false, true, true], "{seen:?}");
    assert!(matches!(seen[2].0, Got::Packet { event, .. } if event == Some(link_down(2))));
    assert!(!block_on(d.awaiting()));
    assert!(d.reply().is_ok());
    assert!(!d.replied(), "the reply taken ends it");
}

/// The first reply ends the wait: a second for the same command, in the same read, is handed out
/// and doesn't replace it.
#[test]
fn a_second_reply_to_the_command_does_not_replace_the_first() {
    let (c, mut d) = driver(128);
    let first = complete(OPCODE, 0x00, &[0xAB]);
    let (got, r) = exchange(&c, &mut d, vec![[first, complete(OPCODE, 0x12, &[])].concat()]);
    assert_eq!(got.len(), 2);
    let r = r.unwrap();
    assert_eq!((r.status, &r.params[..r.len]), (BleStatus::SUCCESS, &[0xAB][..]));
}

#[test]
fn a_command_status_is_a_reply_with_no_parameters() {
    let (c, mut d) = driver(128);
    let r = exchange(&c, &mut d, vec![event(0x0F, &[&[0x12, 0x01][..], &OPCODE.to_le_bytes()].concat())]).1.unwrap();
    assert_eq!((r.status, r.len), (BleStatus::INVALID_HCI_CMD_PARAMS, 0));
}

#[test]
fn another_commands_reply_is_handed_out_and_the_wait_goes_on_to_its_end() {
    let (c, mut d) = driver(128);
    let (got, r) = exchange(&c, &mut d, vec![complete(0xFC83, 0x00, &[])]);
    assert_eq!(got.len(), 1);
    assert_eq!(r, Err(Unanswered::NoReply));
    assert!(now(&c) >= REPLY_WITHIN_US, "{}", now(&c));
}

#[test]
fn another_commands_status_is_handed_out_and_the_wait_goes_on_to_its_end() {
    let (c, mut d) = driver(128);
    let (got, r) = exchange(&c, &mut d, vec![event(0x0F, &[&[0x00, 0x01][..], &0xFC83u16.to_le_bytes()].concat())]);
    assert_eq!(got.len(), 1);
    assert_eq!(r, Err(Unanswered::NoReply));
    assert!(now(&c) >= REPLY_WITHIN_US, "{}", now(&c));
}

#[test]
fn a_chip_that_restarts_ends_the_wait_once_the_rest_of_its_read_is_handed_out() {
    let (c, mut d) = driver(128);
    let (got, r) = exchange(&c, &mut d, vec![[boot(0x05), down(1)].concat()]);
    let events: Vec<Got> = got.iter().map(|(_, g)| *g).collect();
    assert_eq!(events, [Got::Packet { len: 6, event: Some(RadioEvent::ChipReset(ResetCause::Watchdog)) }, Got::Packet { len: 7, event: Some(link_down(1)) }]);
    assert_eq!(r, Err(Unanswered::NoReply));
    assert!(now(&c) < REPLY_WITHIN_US);
}

#[test]
fn a_command_the_chip_does_not_take_or_cannot_be_sent_has_no_exchange() {
    let (c, mut d) = driver(128);
    c.borrow_mut().never_ready = true;
    assert_eq!(block_on(d.send(OPCODE, &[])), Err(Unanswered::NotTaken));
    assert_eq!(d.reply(), Err(Unanswered::NoReply));
    let (c, mut d) = driver(512);
    assert_eq!(block_on(d.send(OPCODE, &[0; 256])), Err(Unanswered::TooLong));
    assert!(c.borrow().spans.is_empty(), "nothing clocked");
}

#[test]
fn a_reply_that_comes_after_the_deadline_is_not_waited_for() {
    let (c, mut d) = driver(128);
    block_on(d.send(OPCODE, &[])).unwrap();
    c.borrow_mut().now += REPLY_WITHIN_US;
    c.borrow_mut().queued.push(complete(OPCODE, 0x00, &[]));
    assert!(!block_on(d.awaiting()));
    assert_eq!(d.reply(), Err(Unanswered::NoReply));
}

#[test]
fn an_unanswered_exchange_ends_on_the_tick_its_second_is_up() {
    for start in 0..64 {
        for handling in 1..48 {
            let (c, mut d) = driver_at::<32_768>(128);
            c.borrow_mut().now = start;
            block_on(d.send(OPCODE, &[])).unwrap();
            c.borrow_mut().queued.push(down(1));
            let mut out = [0u8; MAX_READ];
            for round in 0.. {
                if !block_on(d.awaiting()) {
                    break;
                }
                assert!(round < 2, "the packet's drain, then the wait for the rest of the second");
                while block_on(d.next(&mut out)).is_some() {
                    c.borrow_mut().now += handling;
                }
            }
            assert_eq!(d.reply(), Err(Unanswered::NoReply));
            assert_eq!(now(&c) - start, 32_768, "sent on tick {start}, a packet handled in {handling} ticks");
        }
    }
}

#[test]
fn a_drain_reads_while_irq_stays_high_and_no_more_than_its_limit() {
    let (c, mut d) = driver(128);
    let reads = usize::try_from(DRAIN_READS).unwrap() + 2;
    c.borrow_mut().queued.extend((0..reads).map(|i| down(u8::try_from(i).unwrap())));
    d.drain();
    assert_eq!(drained(&mut d).len(), reads - 2);
    d.drain();
    assert_eq!(drained(&mut d).len(), 2);
    d.drain();
    assert_eq!(drained(&mut d), [], "IRQ low");
}

#[test]
fn an_unreadable_run_ends_the_drain() {
    let (c, mut d) = driver(128);
    c.borrow_mut().sticky_header = Some([0xFF; 5]);
    c.borrow_mut().queued.extend([down(1), down(2), down(3)]);
    d.drain();
    assert!(!d.backing_off());
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert!(d.backing_off());
    let lost = Got::Event(RadioEvent::EventsLost(Lost::Driver));
    assert_eq!(got, [Got::Packet { len: 7, event: Some(link_down(1)) }, lost, Got::Packet { len: 7, event: Some(link_down(2)) }, lost, Got::Unreadable { header: [0xFF; 5], first: true }], "each read's cut-short tail is lost");
    assert_eq!(drained(&mut d), [], "the drain is over");
}

#[test]
fn every_loss_is_one_to_the_caller() {
    let too_long = event(0xFF, &[&[0x0F, 0x0C, 0x01, 0x08, 0x12, 0x00, 245][..], &[b'x'; 245]].concat());
    let losses = [
        (event(0xFF, &[0x02, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]), Lost::Chip),
        (event(0xFF, &[0x0F, 0x0C, 0x01, 0x08]), Lost::Malformed),
        (too_long, Lost::TooLong),
    ];
    for (packet, why) in losses {
        let (c, mut d) = driver(128);
        c.borrow_mut().queued.extend([packet, down(1)]);
        d.drain();
        let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
        assert!(matches!(got[0], Got::Packet { event: Some(RadioEvent::EventsLost(w)), .. } if w == why), "{got:?}");
        assert_eq!(got.iter().map(Got::lost).collect::<Vec<_>>(), [true, false], "{why:?}");
    }
    assert!(Got::Event(RadioEvent::EventsLost(Lost::Driver)).lost());
    assert!(!Got::Event(RadioEvent::ScanDone).lost());
    assert!(!Got::Packet { len: 0, event: None }.lost());
    assert!(!Got::Boot { len: 0, reason: None }.lost());
    assert!(!Got::Unreadable { header: [0; 5], first: true }.lost());
}

#[test]
fn a_resets_own_boot_is_kept_back_and_what_was_read_before_it_dropped() {
    let (c, mut d) = driver(128);
    c.borrow_mut().queued.push([down(1), down(2)].concat());
    d.drain();
    let mut out = [0u8; MAX_READ];
    assert!(matches!(block_on(d.next(&mut out)), Some(Got::Packet { .. })), "the first of a read");
    c.borrow_mut().boot = Some([down(3), boot(0x01), down(4)].concat());
    block_on(d.reset());
    assert!(block_on(d.boot()));
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got, [Got::Boot { len: 6, reason: Some(BootReason::STARTED) }, Got::Packet { len: 7, event: Some(link_down(4)) }]);
    let pin: Vec<bool> = c.borrow().resets.iter().map(|&(_, high)| high).collect();
    assert_eq!(pin, [false, true]);
    let held = c.borrow().resets[1].0 - c.borrow().resets[0].0;
    assert_eq!(held, u64::from(RESET_MS) * 1_000);
}

#[test]
fn a_boot_after_the_resets_own_is_a_packet() {
    let (c, mut d) = driver(128);
    c.borrow_mut().boot = Some([boot(0x01), boot(0x07)].concat());
    block_on(d.reset());
    assert!(block_on(d.boot()));
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got, [Got::Boot { len: 6, reason: Some(BootReason::STARTED) }, Got::Packet { len: 6, event: Some(RadioEvent::ChipReset(ResetCause::Brownout)) }]);
}

/// Whether the chip restarted since the last reset: a boot nobody asked for sets it, a reset clears
/// it, and a reset's own boot leaves it clear.
#[test]
fn restarted_is_set_by_a_boot_nobody_asked_for_and_cleared_by_a_reset() {
    let (c, mut d) = driver(128);
    assert!(!d.restarted());
    c.borrow_mut().queued.push(boot(0x05));
    d.drain();
    drained(&mut d);
    assert!(d.restarted());
    block_on(d.reset());
    assert!(!d.restarted());
    c.borrow_mut().queued.push(boot(0x01));
    assert!(block_on(d.boot()));
    drained(&mut d);
    assert!(!d.restarted(), "the reset's own boot");
}

#[test]
fn a_reset_that_never_boots_ends_its_window() {
    let (c, mut d) = driver(128);
    block_on(d.reset());
    assert!(!block_on(d.boot()));
    assert!(now(&c) >= u64::from(BOOT_WITHIN_US));
    c.borrow_mut().queued.push(boot(0x01));
    d.drain();
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got, [Got::Packet { len: 6, event: Some(RadioEvent::ChipReset(ResetCause::PowerOn)) }], "a late boot is a restart");
}

/// The reset pin's last level.
fn released(c: &Shared) -> bool {
    c.borrow().resets.last().is_some_and(|&(_, high)| high)
}

#[test]
fn the_radio_off_leaves_the_chip_out_of_reset_with_its_boot_read() {
    let (c, mut d) = driver(128);
    c.borrow_mut().queued.push(down(1));
    c.borrow_mut().boot = Some([boot(0x01), down(2)].concat());
    assert!(block_on(d.sleep(&mut [0; MAX_READ])));
    let pin: Vec<bool> = c.borrow().resets.iter().map(|&(_, high)| high).collect();
    assert_eq!(pin, [false, true], "through a reset, then left out of it");
    assert_eq!(c.borrow().queued, Vec::<Vec<u8>>::new(), "nothing is left to hold IRQ high");
    assert!(!c.borrow().cs_low);
    assert!(!d.restarted());
}

/// Sets up the scripted chip for one case.
type Script = fn(&mut common::Chip);

#[test]
fn a_chip_that_does_not_come_up_idle_is_held_in_reset() {
    let silent = |_: &mut common::Chip| {};
    let updater = |c: &mut common::Chip| c.boot = Some(boot(0x04));
    let no_boot = |c: &mut common::Chip| c.boot = Some(down(1));
    let stuck = |c: &mut common::Chip| {
        c.boot = Some(boot(0x01));
        c.stuck = true;
    };
    let restarted = |c: &mut common::Chip| c.boot = Some([boot(0x01), boot(0x01)].concat());
    let cases: [(&str, Script); 5] =
        [("silent", silent), ("in its updater", updater), ("no boot among what it sent", no_boot), ("IRQ left high", stuck), ("restarted as its boot was read", restarted)];
    for (name, script) in cases {
        let (c, mut d) = driver(128);
        script(&mut c.borrow_mut());
        assert!(!block_on(d.sleep(&mut [0; MAX_READ])), "{name}");
        assert!(!released(&c), "{name}");
    }
}

#[test]
fn a_reset_forgets_the_command_it_cut_off() {
    let (c, mut d) = driver(128);
    block_on(d.send(OPCODE, &[])).unwrap();
    c.borrow_mut().boot = Some(boot(0x01));
    block_on(d.reset());
    c.borrow_mut().queued.push(complete(OPCODE, 0x00, &[]));
    d.drain();
    drained(&mut d);
    assert_eq!(d.reply(), Err(Unanswered::NoReply));
}

#[test]
fn waiting_for_the_chip_lasts_until_it_has_something() {
    let (c, mut d) = driver(128);
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut wait = pin!(d.wait_pending());
        assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
        c.borrow_mut().queued.push(down(1));
        assert_eq!(wait.as_mut().poll(&mut cx), Poll::Ready(()));
    }
}

#[test]
fn the_server_is_the_one_served_until_the_chip_boots() {
    let (c, mut d) = driver(128);
    assert_eq!(d.server(), None);
    let mut h = Handles::default();
    let tx = wrist_bluenrg2::wake::ble::server::CONSOLE.chars[1];
    assert!(h.push(0x0013, 0x0016, &tx));
    d.serve(h);
    assert_eq!(d.server(), Some(&h));
    c.borrow_mut().queued.push(boot(0x05));
    d.drain();
    drained(&mut d);
    assert_eq!(d.server(), None);
}

fn reply(status: u8) -> Reply {
    Reply { status: BleStatus::new(status), params: [0; bluenrg2::RETURN_PARAMS_MAX], len: 0 }
}

#[test]
fn an_operation_the_chip_took_ends_in_what_the_next_drain_hands_out() {
    let (c, mut d) = driver(128);
    assert_eq!(d.settle(&Op::Advertise(None), &Ok(reply(0x00))), Ok(OpId(0)));
    assert_eq!(d.settle(&Op::Advertise(None), &Ok(reply(0x0C))).map_err(|f| f.native), Err(0x0C), "refused, the chip's code kept");
    assert_eq!(d.settle(&Op::Advertise(None), &Err(Unanswered::NoReply)).map_err(|f| f.kind), Err(FailureKind::Timeout));
    let params = ConnParams::new(12, 24, 0, 500, 4).unwrap();
    assert_eq!(d.settle(&Op::UpdateParams(ConnHandle::new(0x0801), params), &Ok(reply(0x00))), Ok(OpId(1)));
    assert_eq!(d.due(), Some(u64::from(op_deadline(OpKind::UpdateParams).0) * 1_000), "the ask waits for the central");
    c.borrow_mut().queued.push(event(0xFF, &[0x00, 0x08, 0x01, 0x08, 0x00, 0x00]));
    d.drain();
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[0], Got::Event(RadioEvent::Done(OpId(0), Ok(Outcome::Done))));
    assert!(matches!(got[1], Got::Packet { len: 9, .. }), "the central's answer");
    assert_eq!(got[2], Got::Event(RadioEvent::Done(OpId(1), Ok(Outcome::Done))), "the ask it ends, next");
    assert_eq!(d.due(), None);
}

#[test]
fn an_operation_answered_around_a_restart_is_not_taken() {
    let (c, mut d) = driver(128);
    let (_, r) = exchange(&c, &mut d, vec![[complete(OPCODE, 0x00, &[]), boot(0x01)].concat()]);
    assert!(r.is_ok(), "the reply came before the restart");
    let params = ConnParams::new(12, 24, 0, 500, 4).unwrap();
    assert_eq!(d.settle(&Op::UpdateParams(ConnHandle::new(0x0801), params), &r).map_err(|f| f.kind), Err(FailureKind::NotTaken));
    assert_eq!(d.due(), None, "nothing waits on a chip that restarted");
    let refused = Ok(Reply { status: BleStatus::COMMAND_DISALLOWED, params: [0; bluenrg2::RETURN_PARAMS_MAX], len: 0 });
    assert_eq!(d.settle(&Op::UpdateParams(ConnHandle::new(0x0801), params), &refused).map_err(|f| f.native), Err(0x0C), "a refusal stays one");
    assert!(d.settle(&Op::AllowRebond(ConnHandle::new(0x0801)), &r).is_ok(), "what its answer ends is done");
}

#[test]
fn a_boot_cut_short_is_reported_lost() {
    let (c, mut d) = driver(128);
    c.borrow_mut().boot = Some(vec![0x04, 0xFF, 0x03, 0x01]);
    block_on(d.reset());
    assert!(block_on(d.boot()));
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got, [Got::Event(RadioEvent::EventsLost(Lost::Driver))]);
}

#[test]
fn a_read_cut_short_before_the_resets_boot_is_dropped_as_what_came_before_it_is() {
    let (c, mut d) = driver(128);
    c.borrow_mut().boot = Some(boot(0x01));
    block_on(d.reset());
    c.borrow_mut().queued.insert(0, vec![0x04, 0x3E, 0x05, 0x01]);
    assert!(block_on(d.boot()));
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got, [Got::Boot { len: 6, reason: Some(BootReason::new(0x01)) }]);
}

#[test]
fn a_loss_of_the_drivers_own_lets_go_of_the_links_seen_down() {
    let (c, mut d) = driver(128);
    c.borrow_mut().queued.extend([down(1), vec![0x04, 0x3E, 0x05, 0x01]]);
    d.drain();
    let got: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(got.last(), Some(&Got::Event(RadioEvent::EventsLost(Lost::Driver))));
    let params = ConnParams::new(12, 24, 0, 500, 4).unwrap();
    assert_eq!(d.settle(&Op::UpdateParams(ConnHandle::new(0x0801), params), &Ok(reply(0x00))), Ok(OpId(0)));
    assert!(d.due().is_some(), "after a loss the link isn't known to be down: the ask waits");
}

/// The fixture's lines: the time in ms, whether it is a command, and its bytes.
fn trace(fixture: &str) -> Vec<(u64, bool, Vec<u8>)> {
    let line = |l: &str| {
        let f: Vec<&str> = l.split(' ').collect();
        let bytes = (0..f[2].len()).step_by(2).map(|i| u8::from_str_radix(&f[2][i..i + 2], 16).unwrap()).collect();
        (f[0].parse().unwrap(), f[1] == "c", bytes)
    };
    fixture.lines().filter(|l| !l.starts_with('#')).map(line).collect()
}

/// `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ`'s packet as the operation it carries out.
fn interval_ask(packet: &[u8]) -> Op {
    let u = |i: usize| u16::from_le_bytes([packet[4 + i], packet[5 + i]]);
    let params = ConnParams::new(u(2), u(4), u(6), u(8), 4).unwrap();
    Op::UpdateParams(ConnHandle::new(u(0)), params)
}

/// The chip's answers to ten interval asks, settled as ble.rs settles them: it holds one at a
/// time, refusing the next busy until the central answers, and the update an earlier ask brought
/// does not end the one on air.
#[test]
fn ten_interval_asks_end_one_by_one_with_the_centrals_answers() {
    let (c, mut d) = driver(128);
    let mut settled = Vec::new();
    let mut ended = Vec::new();
    let mut lines = trace(include_str!("fixtures/f134-ten-asks.txt")).into_iter();
    while let Some((ms, command, bytes)) = lines.next() {
        c.borrow_mut().now = ms * 1_000;
        let got = if command {
            let (_, _, status) = lines.next().unwrap();
            block_on(d.send(u16::from_le_bytes([bytes[1], bytes[2]]), &bytes[4..])).unwrap();
            c.borrow_mut().queued.push(status);
            let mut got = Handed::new();
            while block_on(d.awaiting()) {
                got.extend(drained(&mut d));
            }
            let reply = d.reply();
            settled.push(d.settle(&interval_ask(&bytes), &reply).map_err(|f| (f.kind, f.native)));
            got
        } else {
            c.borrow_mut().queued.push(bytes);
            d.drain();
            drained(&mut d)
        };
        ended.extend(got.into_iter().filter_map(|(_, g)| match g {
            Got::Event(RadioEvent::Done(id, r)) => Some((ms, id, r)),
            _ => None,
        }));
    }
    let busy = Err((FailureKind::Busy, 0x46));
    let taken = |n| Ok(OpId(n));
    assert_eq!(settled, [taken(0), busy, taken(1), busy, taken(2), busy, taken(3), busy, taken(4), busy]);
    let answered = [77_136, 77_271, 77_406, 77_541, 77_676];
    let want: Vec<_> = answered.into_iter().zip(0..).map(|(ms, n)| (ms, OpId(n), Ok(Outcome::Done))).collect();
    assert_eq!(ended, want, "each at the central's answer, the last not at the update before it");
    assert_eq!(d.due(), None);
}

thread_local! {
    static WROTE: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[test]
fn each_command_is_told_as_the_bytes_written() {
    let (c, mut d) = driver(128);
    d.tell_writes(|p| WROTE.with(|w| w.borrow_mut().push(p.to_vec())));
    block_on(d.send(OPCODE, &[0x01, 0x02, 0x03])).unwrap();
    block_on(d.send(0xFC83, &[])).unwrap();
    let written: Vec<Vec<u8>> = c.borrow().spans.iter().filter(|s| s[0] == 0x0A && s.len() > 5).map(|s| s[5..].to_vec()).collect();
    assert_eq!(WROTE.with(|w| w.borrow().clone()), written);
    assert_eq!(written.len(), 2);
}

/// `HCI_ENCRYPTION_CHANGE`, on, for link 0x0801.
fn encrypted() -> Vec<u8> {
    event(0x08, &[0x00, 0x01, 0x08, 0x01])
}

/// The phone encrypting the link while the security request is on its way: the request has ended
/// once answered, where one encrypted before the command went out waits for its own end.
#[test]
fn a_security_request_whose_link_encrypts_before_the_answer_ends_with_it() {
    let op = Op::RequestSecurity(ConnHandle::new(0x0801));
    let status = event(0x0F, &[&[0x00, 0x01][..], &OPCODE.to_le_bytes()].concat());
    let (c, mut d) = driver(128);
    let (_, r) = exchange(&c, &mut d, vec![[encrypted(), status.clone()].concat()]);
    let id = d.settle(&op, &r).unwrap();
    let ended: Vec<Got> = drained(&mut d).into_iter().map(|(_, g)| g).collect();
    assert_eq!(ended, [Got::Event(RadioEvent::Done(id, Ok(Outcome::Done)))]);
    let (c, mut d) = driver(128);
    c.borrow_mut().queued.push(encrypted());
    d.drain();
    drained(&mut d);
    let (_, r) = exchange(&c, &mut d, vec![status]);
    d.settle(&op, &r).unwrap();
    assert_eq!(drained(&mut d), []);
    assert!(d.due().is_some());
}

/// The ask's request may wait a connection interval, at most 4 s (Core Vol 6 Part B §4.5.1), to go
/// on air: the chip's own timeout ends it before the core's deadline.
#[test]
fn a_parameter_ask_outlasts_the_chips_wait_by_the_longest_interval() {
    assert!(op_deadline(OpKind::UpdateParams).0 > L2CAP_TIMEOUT.0 + 4_000);
}

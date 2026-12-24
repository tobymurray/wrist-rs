//! The firmware's SPI exchange beside `bluenrg2`'s own, each against the same scripted chip.

mod common;

use bluenrg2::bt_hci::cmd::Cmd;
use bluenrg2::bt_hci::transport::Transport as _;
use bluenrg2::bt_hci::ControllerToHostPacket;
use bluenrg2::cmd::AciGapSetNonDiscoverable;
use bluenrg2::spi::{Error, SpiTransport};
use common::{chip, event, Bus, Chip, Clock, Cs, Irq, Shared};
use embassy_futures::block_on;
use wrist_bluenrg2::transport::{packets, Counts, Read, Transport, MAX_READ};

type Ours = Transport<'static, Bus, Cs, Irq, Clock>;
type Theirs = SpiTransport<Bus, Cs, Irq, Clock>;

/// Both transports, each with a chip that `script` set.
fn both(script: impl Fn(&mut Chip)) -> ((Shared, Ours), (Shared, Theirs)) {
    let (ours, t) = chip(128);
    let (theirs, _) = chip(128);
    script(&mut ours.borrow_mut());
    script(&mut theirs.borrow_mut());
    let spi = SpiTransport::new(Bus(theirs.clone()), Cs(theirs.clone()), Irq(theirs.clone()), Clock(theirs.clone())).unwrap();
    ((ours, t), (theirs, spi))
}

/// The bytes clocked under each chip select, and the time taken.
fn wire(c: &Shared) -> (Vec<Vec<u8>>, u64) {
    let c = c.borrow();
    (c.spans.clone(), c.now)
}

fn write_ours(t: &mut Ours) -> bool {
    let [low, high] = AciGapSetNonDiscoverable::OPCODE.to_raw().to_le_bytes();
    block_on(t.write(&[0x01, low, high, 0]))
}

fn write_theirs(t: &Theirs) -> Result<(), Error<core::convert::Infallible>> {
    block_on(t.write(&AciGapSetNonDiscoverable::new()))
}

fn read_ours(t: &mut Ours, n: usize) -> Vec<Vec<u8>> {
    let counts = Counts::new();
    let mut got = Vec::new();
    while got.len() < n {
        let mut buf = [0; MAX_READ];
        let Read::Bytes(len) = block_on(t.read(&mut buf)) else { panic!("{got:02X?}") };
        got.extend(packets(&buf[..len], &counts).map(<[u8]>::to_vec));
    }
    got
}

fn read_theirs(t: &Theirs, n: usize) -> Vec<Vec<u8>> {
    let next = || {
        let mut buf = [0; 258];
        match block_on(t.read(&mut buf)).unwrap() {
            ControllerToHostPacket::Event(e) => event(e.kind.0, e.data),
            _ => panic!("not an event"),
        }
    };
    (0..n).map(|_| next()).collect()
}

#[test]
fn a_command_goes_out_alike() {
    for (room, stuck) in [(128, false), (4, false), (128, true)] {
        let ((ours, mut t), (theirs, spi)) = both(|c| (c.room, c.stuck) = (room, stuck));
        assert!(write_ours(&mut t));
        write_theirs(&spi).unwrap();
        assert_eq!(wire(&ours), wire(&theirs), "room {room}, stuck {stuck}");
    }
}

#[test]
fn events_come_in_alike_with_room_for_a_command_or_none() {
    let read = [event(0x05, &[0, 1, 8, 0x13]), event(0x0E, &[1, 1, 0x10, 0])];
    for (room, stuck) in [(128, false), (0, false), (128, true)] {
        let ((ours, mut t), (theirs, spi)) = both(|c| {
            (c.room, c.stuck) = (room, stuck);
            c.queued = vec![read.concat(); 4];
        });
        assert_eq!(read_ours(&mut t, 8), [&read[..]; 4].concat(), "room {room}");
        assert_eq!(read_theirs(&spi, 8), [&read[..]; 4].concat(), "room {room}");
        assert_eq!(wire(&ours), wire(&theirs), "room {room}, stuck {stuck}");
    }
}

#[test]
fn a_line_nothing_drives_is_given_up_after_as_many_headers() {
    let ((ours, mut t), (theirs, spi)) = both(|c| {
        c.queued = vec![event(0x05, &[0, 1, 8, 0x13])];
        c.sticky_header = Some([0; 5]);
        c.stuck = true;
    });
    while !matches!(block_on(t.read(&mut [0; 8])), Read::Unreadable { .. }) {}
    assert!(matches!(block_on(spi.read::<ControllerToHostPacket>(&mut [0; 8])), Err(Error::NoAnswer)));
    let ((ours, took), (theirs, crate_took)) = (wire(&ours), wire(&theirs));
    assert_eq!(ours, theirs);
    assert_eq!(took + 10_000, crate_took, "bluenrg2 waits after its last header too");
}

/// As ST's driver does: left with the chip, they would hold IRQ high through each read's wait.
#[test]
fn bytes_behind_more_room_than_the_chip_has_are_taken_where_bluenrg2_leaves_them() {
    let packet = event(0x05, &[0, 1, 8, 0x13]);
    let ((_, mut t), (_, spi)) = both(|c| {
        c.queued = vec![packet.clone()];
        c.sticky_header = Some([0x02, 0x01, 0x04, 7, 0]);
    });
    assert_eq!(read_ours(&mut t, 1), [packet]);
    assert!(matches!(block_on(spi.read::<ControllerToHostPacket>(&mut [0; 8])), Err(Error::NoAnswer)));
}

#[test]
fn a_write_that_cannot_go_is_tried_five_times_where_bluenrg2_tries_ten_or_one() {
    let ((ours, mut t), (theirs, spi)) = both(|c| c.room = 3);
    assert!(!write_ours(&mut t));
    assert_eq!(write_theirs(&spi), Err(Error::NoRoom));
    assert_eq!((wire(&ours).0.len(), wire(&theirs).0.len()), (5, 10));

    let ((ours, mut t), (theirs, spi)) = both(|c| c.never_ready = true);
    assert!(!write_ours(&mut t));
    assert_eq!(write_theirs(&spi), Err(Error::NotReady));
    assert_eq!((wire(&ours).0.len(), wire(&theirs).0.len()), (5, 1));
}

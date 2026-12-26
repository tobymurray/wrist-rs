//! A `ble-trace` capture cut to what the replay reads, with no address and no console text.

use std::fmt::Write as _;

use bluenrg2::event_code::{COMMAND_COMPLETE, COMMAND_STATUS, LE_META, VENDOR};
use bluenrg2::le_subevent::{ADVERTISING_REPORT, CONNECTION_COMPLETE, ENHANCED_CONNECTION_COMPLETE};
use bluenrg2::packet::EVENT;
use bluenrg2::vendor::GATT_ATTRIBUTE_MODIFIED;
use wrist_ble::policy::engine::CENTRAL_ADDR;
use wrist_ble::{BdAddr, Uptime};
use wrist_bluenrg2::commands::{resolves, Carrier, CONNECT_PEER};
use wrist_bluenrg2::shadow::record::{Codec, DumpEnd, MirrorDropped, Record};
use wrist_bluenrg2::shadow::record;
use wrist_flash::update::{Line, Refused, Said};
use wrist_flash::vectors::Target;

use crate::capture::{command, scrub_addresses, stamped};

/// The capture's lines a fixture keeps, each as it keeps it.
#[must_use]
pub fn fixture(capture: &str) -> String {
    capture.lines().filter_map(keep).fold(String::new(), |mut out, line| {
        let _ = writeln!(out, "{line}");
        out
    })
}

/// `line` as a fixture keeps it: each record the replay reads, the chip's events less what
/// [`event`] drops and sensors' addresses zeroed, the console commands the replay acts on, a dump's
/// last line, the mirror's count of lines it dropped, an update's lines, less an error's words when
/// it is no refusal, and scenario marks with their addresses replaced.
#[must_use]
pub fn keep(line: &str) -> Option<String> {
    // A `ble dump` line has no host stamp: the watch's own milliseconds stand in for it. One that
    // cannot be read stands as one with no stamp, as the replay reads the capture's.
    let dumped;
    let (stamp, text) = if let Some(l) = stamped(line) {
        (l.stamp, l.text.trim())
    } else {
        let text = line.trim();
        let ms = Record::read(text).map(|r| r.ms).or_else(|| DumpEnd::read(text).map(|end| end.at_ms));
        let Some(ms) = ms else {
            let start = if MirrorDropped::is(text) {
                MirrorDropped::START
            } else if DumpEnd::is(text) {
                DumpEnd::START
            } else if text.starts_with("[trace] ") {
                "[trace] "
            } else {
                return None;
            };
            return Some(format!("{start}?"));
        };
        dumped = Uptime(ms).to_string();
        (dumped.as_str(), text)
    };
    // One that cannot be read stands as one, with none of its own text.
    if MirrorDropped::is(text) {
        return Some(if MirrorDropped::read(text).is_some() { format!("{stamp} {text}") } else { format!("{stamp} {}?", MirrorDropped::START) });
    }
    if DumpEnd::is(text) {
        return Some(if DumpEnd::read(text).is_some() { format!("{stamp} {text}") } else { format!("{stamp} {}?", DumpEnd::START) });
    }
    if let Some(mut line @ Line { target: Target::Application, said }) = Line::read(text) {
        if matches!(said, Said::Error(why) if Refused::read(why).is_none()) {
            line.said = Said::Error("?");
        }
        return Some(format!("{stamp} {line}"));
    }
    if text.starts_with("== ") {
        return Some(format!("{stamp} {}", scrub_addresses(text)));
    }
    if let Some(cmd) = text.strip_prefix(">> usb ") {
        return command(cmd.trim()).map(|c| format!("{stamp} >> usb {c}"));
    }
    if !text.starts_with("[trace] ") {
        return None;
    }
    // A line the replay cannot read as a record stands for one it counts unreadable.
    let Some(r) = Record::read(text) else { return Some(format!("{stamp} [trace] ?")) };
    let bytes = if record::codec(r.kind).is_some() { kept(&r)? } else { Vec::new() };
    let mut out = format!("{stamp} ");
    let _ = r.with_bytes(&bytes).write(&mut out);
    Some(out)
}

/// A record's bytes as a fixture keeps them, by its codec; an unreadable one stays unreadable, as it
/// is when too short to hold an address and otherwise as [`UNREADABLE`].
fn kept(r: &Record) -> Option<Vec<u8>> {
    let mut packet = r.bytes().to_vec();
    let codec = record::codec(r.kind)?;
    if codec != Codec::Chip && !record::reads(r.kind, &packet) {
        return Some(if packet.len() < BdAddr::new([0; 6]).raw().len() { packet } else { UNREADABLE.to_vec() });
    }
    match codec {
        // No address in any of these, nor in a record of no bytes.
        Codec::Empty | Codec::Flag | Codec::Timing | Codec::Interval | Codec::Answer | Codec::Passkey | Codec::Link | Codec::Bonds | Codec::Slot | Codec::Gap | Codec::Snapshot => Some(packet),
        _ if packet.is_empty() => Some(packet),
        Codec::Core if record::CENTRALS.contains(&r.kind) => {
            // None in the record of a search that stopped.
            if let Some(addr) = packet.get_mut(CENTRAL_ADDR) {
                addr.fill(0);
            }
            Some(packet)
        }
        Codec::Core => Some(packet),
        Codec::Goals => record::decode_goals(&packet).map(|mut g| {
            for w in g.peripherals.iter_mut().flatten() {
                w.peer.addr = BdAddr::new([0; 6]);
            }
            let mut out = [0; record::GOALS_MAX];
            let n = record::encode_goals(&g, &mut out);
            out[..n].to_vec()
        }),
        // An initiation's peer zeroed, as the goals' is; a command too short to name its operation
        // holds no address, and is no record the replay reads.
        Codec::Chip if r.kind == record::COMMAND => {
            let (Some(&lo), Some(&hi)) = (packet.get(1), packet.get(2)) else { return Some(packet) };
            let carrier = Carrier::of(u16::from_le_bytes([lo, hi]), packet.get(4..).unwrap_or_default())?;
            if carrier == Carrier::Connect {
                packet.get_mut(4 + CONNECT_PEER.start..4 + CONNECT_PEER.end)?.fill(0);
            }
            Some(packet)
        }
        Codec::Chip => event(packet, r.cut()),
    }
}

/// Bytes no codec reads ([`record::reads`]), for an unreadable record that could hold an address.
const UNREADABLE: [u8; 3] = [0xFF; 3];

/// The chip's event `p` as a fixture keeps it: a reply to an operation cut after its status (its
/// length left alone if the trace `cut` it), a connection's addresses zeroed, an unreadable packet
/// cut short of any address; `None` for an advertising report, a console write, a reply to another
/// command or a packet that is not an event.
fn event(mut p: Vec<u8>, cut: bool) -> Option<Vec<u8>> {
    if p.len() < 3 || p[0] != EVENT {
        let unreadable = matches!(bluenrg2::parse(&p), bluenrg2::Event::Malformed(_));
        p.truncate(2);
        return unreadable.then_some(p);
    }
    let u16_at = |i: usize| u16::from_le_bytes([p[i], p[i + 1]]);
    match p[1] {
        COMMAND_COMPLETE | COMMAND_STATUS => {
            // Complete: ncmd, opcode, status; Status: status, ncmd, opcode.
            if p.len() < 7 {
                return None;
            }
            let opcode = if p[1] == COMMAND_COMPLETE { u16_at(4) } else { u16_at(5) };
            if !Carrier::replies(opcode) && !resolves(opcode) {
                return None;
            }
            p.truncate(7);
            if !cut {
                p[2] = 4;
            }
        }
        VENDOR if p.len() >= 5 && u16_at(3) == GATT_ATTRIBUTE_MODIFIED => return None,
        LE_META if p.len() >= 4 => {
            // After the subevent: status, handle, role and the peer's kind, then its address and,
            // in the enhanced event, the local and peer resolvable addresses.
            let addresses = match p[3] {
                ADVERTISING_REPORT => return None,
                CONNECTION_COMPLETE => 9..15,
                ENHANCED_CONNECTION_COMPLETE => 9..27,
                _ => 0..0,
            };
            let end = addresses.end.min(p.len());
            p.get_mut(addresses.start..end).into_iter().flatten().for_each(|b| *b = 0);
        }
        _ => {}
    }
    Some(p)
}

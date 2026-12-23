//! A `ble-trace` capture cut to what the replay reads, with no address and no console text.

use std::fmt::Write as _;

use bluenrg2::event_code::{COMMAND_COMPLETE, COMMAND_STATUS, LE_META, VENDOR};
use bluenrg2::le_subevent::{ADVERTISING_REPORT, CONNECTION_COMPLETE, ENHANCED_CONNECTION_COMPLETE};
use bluenrg2::packet::EVENT;
use bluenrg2::vendor::GATT_ATTRIBUTE_MODIFIED;
use wrist_ble::policy::engine::CENTRAL_ADDR;
use wrist_ble::{BdAddr, Instant};
use wrist_bluenrg2::commands::{Carrier, CONNECT_PEER};
use wrist_bluenrg2::shadow::record::{Codec, DumpEnd, MirrorDropped};
use wrist_bluenrg2::shadow::{record, trace as snapshot};

use crate::capture::{command, scrub_addresses, stamped, trace, Trace};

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
/// last line, the mirror's count of lines it dropped, and scenario marks and `[update]` lines with
/// their addresses replaced.
#[must_use]
pub fn keep(line: &str) -> Option<String> {
    // A `ble dump` line has no host stamp: the watch's own milliseconds stand in for it.
    let dumped;
    let (stamp, text) = if let Some(l) = stamped(line) {
        (l.stamp, l.text.trim())
    } else {
        let ms = trace(line.trim()).map(|t| t.ms).or_else(|| DumpEnd::read(line).map(|end| end.at_ms))?;
        dumped = format!("{}.{:03}", ms / 1000, ms % 1000);
        (dumped.as_str(), line.trim())
    };
    if MirrorDropped::read(text).is_some() || DumpEnd::read(text).is_some() {
        return Some(format!("{stamp} {text}"));
    }
    if text.starts_with("== ") || text.starts_with("[update] ") {
        return Some(format!("{stamp} {}", scrub_addresses(text)));
    }
    if let Some(cmd) = text.strip_prefix(">> usb ") {
        return command(cmd.trim()).map(|c| format!("{stamp} >> usb {c}"));
    }
    let t = trace(text)?;
    let mut out = format!("{stamp} [trace] {} {}", t.ms, char::from(t.kind));
    for (i, b) in kept(&t)?.iter().enumerate() {
        let _ = write!(out, "{}{b:02X}", if i == 0 { " " } else { "" });
    }
    if let Some(mark) = t.mark.word() {
        out.push(' ');
        out.push_str(mark);
    }
    Some(out)
}

/// A record's bytes as a fixture keeps them, by its codec.
fn kept(t: &Trace) -> Option<Vec<u8>> {
    let codec = record::codec(t.kind)?;
    match (codec, t.packet.clone()) {
        // No address in any.
        (Codec::Empty | Codec::Flag | Codec::Timing | Codec::Interval | Codec::Answer | Codec::Passkey | Codec::Link | Codec::Bonds | Codec::Slot | Codec::Gap, packet) => Some(packet.unwrap_or_default()),
        // A core record of nothing, and a failed snapshot, say something with no bytes too.
        (Codec::Core, None) => Some(Vec::new()),
        (Codec::Snapshot, None) => (t.kind == record::SNAPSHOT).then(Vec::new),
        (Codec::Chip | Codec::Goals, None) => None,
        (Codec::Core, Some(mut packet)) if record::CENTRALS.contains(&t.kind) => {
            packet.get_mut(CENTRAL_ADDR)?.fill(0);
            Some(packet)
        }
        (Codec::Core, Some(packet)) => Some(packet),
        (Codec::Snapshot, Some(packet)) => snapshot::decode(Instant(0), &packet).is_some().then_some(packet),
        (Codec::Goals, Some(packet)) => record::decode_goals(&packet).map(|mut g| {
            for w in g.peripherals.iter_mut().flatten() {
                w.peer.addr = BdAddr::new([0; 6]);
            }
            let mut out = [0; record::GOALS_MAX];
            let n = record::encode_goals(&g, &mut out);
            out[..n].to_vec()
        }),
        // An initiation's peer zeroed, as the goals' is.
        (Codec::Chip, Some(mut packet)) if t.kind == record::COMMAND => {
            let carrier = Carrier::of(u16::from_le_bytes([*packet.get(1)?, *packet.get(2)?]), packet.get(4..).unwrap_or_default())?;
            if carrier == Carrier::Connect {
                packet.get_mut(4 + CONNECT_PEER.start..4 + CONNECT_PEER.end)?.fill(0);
            }
            Some(packet)
        }
        (Codec::Chip, Some(packet)) => event(packet),
    }
}

/// The chip's event `p` as a fixture keeps it: a reply to an operation cut after its status, a
/// connection's peer and resolvable addresses zeroed; `None` for an advertising report, a console
/// write or a reply to another command.
fn event(mut p: Vec<u8>) -> Option<Vec<u8>> {
    if p.len() < 3 || p[0] != EVENT {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([p[i], p[i + 1]]);
    match p[1] {
        COMMAND_COMPLETE | COMMAND_STATUS => {
            // Complete: ncmd, opcode, status; Status: status, ncmd, opcode.
            if p.len() < 7 || !Carrier::replies(if p[1] == COMMAND_COMPLETE { u16_at(4) } else { u16_at(5) }) {
                return None;
            }
            p.truncate(7);
            p[2] = 4;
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

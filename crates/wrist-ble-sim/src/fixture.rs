//! A `ble-trace` capture cut to what the replay reads, with no address and no console text.

use std::fmt::Write as _;

use bluenrg2::event_code::{COMMAND_COMPLETE, COMMAND_STATUS, LE_META, VENDOR};
use bluenrg2::le_subevent::{ADVERTISING_REPORT, CONNECTION_COMPLETE, ENHANCED_CONNECTION_COMPLETE};
use bluenrg2::packet::EVENT;
use bluenrg2::vendor::GATT_ATTRIBUTE_MODIFIED;
use wrist_ble::policy::engine::CENTRAL_ADDR;
use wrist_ble::{BdAddr, Instant, OpKind};
use wrist_bluenrg2::commands::CONNECT_PEER;
use wrist_bluenrg2::shadow::{driver_kind, record, replies_to_op, trace as snapshot};

use crate::capture::{command, scrub_addresses, stamped, trace, Trace};

/// The capture's lines a fixture keeps, each as it keeps it.
#[must_use]
pub fn fixture(capture: &str) -> String {
    capture.lines().filter_map(keep).fold(String::new(), |mut out, line| {
        let _ = writeln!(out, "{line}");
        out
    })
}

/// `line` as a fixture keeps it: chip resets, whether the core drives, the driver's lost reads,
/// snapshots and operations, the chip's events less what [`event`] drops, the console commands
/// the replay acts on, the core's view, goals and links with their sensors' addresses zeroed, the
/// mirror's count of lines it dropped, and scenario marks and `[update]` lines with their addresses
/// replaced.
#[must_use]
pub fn keep(line: &str) -> Option<String> {
    // A `ble dump` line has no host stamp: the watch's own milliseconds stand in for it.
    let dumped;
    let (stamp, text) = if let Some(l) = stamped(line) {
        (l.stamp, l.text.trim())
    } else {
        let t = trace(line.trim())?;
        dumped = format!("{}.{:03}", t.ms / 1000, t.ms % 1000);
        (dumped.as_str(), line.trim())
    };
    if text.starts_with("[ble] trace lines dropped ") {
        return Some(format!("{stamp} {text}"));
    }
    if text.starts_with("== ") || text.starts_with("[update] ") {
        return Some(format!("{stamp} {}", scrub_addresses(text)));
    }
    if let Some(cmd) = text.strip_prefix(">> usb ") {
        return command(cmd.trim()).map(|c| format!("{stamp} >> usb {c}"));
    }
    let t = trace(text)?;
    let mut out = kept(stamp, &t)?;
    if let Some(mark) = t.mark.word() {
        out.push(' ');
        out.push_str(mark);
    }
    Some(out)
}

/// A trace line as a fixture keeps it, unmarked.
fn kept(stamp: &str, t: &Trace<'_>) -> Option<String> {
    if matches!(t.kind, "s" | "C" | "D" | "E") && t.packet.is_none() {
        return Some(format!("{stamp} [trace] {} {}", t.ms, t.kind));
    }
    // The driver's reset and lost read, and the recorder's timing, radio, answer, passkey,
    // refusal, ask, hang-up, retry, selftest and phone link: no address in any.
    let phone = record::PHONES.iter().any(|k| t.kind.as_bytes() == [*k]);
    if phone || matches!(t.kind, "r" | "l" | "g" | "o" | "a" | "k" | "n" | "w" | "B" | "i" | "d" | "x" | "f" | "y" | "t" | "p") {
        let mut out = format!("{stamp} [trace] {} {}", t.ms, t.kind);
        for (i, b) in t.packet.iter().flatten().enumerate() {
            let _ = write!(out, "{}{b:02X}", if i == 0 { " " } else { "" });
        }
        return Some(out);
    }
    let packet = t.packet.clone()?;
    let packet = match t.kind {
        // An initiation's peer zeroed, as the goals' is.
        "c" => {
            let mut packet = packet;
            let kind = driver_kind(u16::from_le_bytes([*packet.get(1)?, *packet.get(2)?]), packet.get(4..).unwrap_or_default())?;
            if kind == OpKind::Connect {
                packet.get_mut(4 + CONNECT_PEER.start..4 + CONNECT_PEER.end)?.fill(0);
            }
            Some(packet)
        }
        "e" | "b" => event(packet),
        "s" | "v" => snapshot::decode(Instant(0), &packet).is_some().then_some(packet),
        "G" => record::decode_goals(&packet).map(|mut g| {
            for w in g.peripherals.iter_mut().flatten() {
                w.peer.addr = BdAddr::new([0; 6]);
            }
            let mut out = [0; record::GOALS_MAX];
            let n = record::encode_goals(&g, &mut out);
            out[..n].to_vec()
        }),
        "m" => matches!(packet[..], [0 | 1]).then_some(packet),
        // A peripheral's link: its address zeroed, as the goals' is.
        "C" | "D" | "E" => {
            let mut packet = packet;
            packet.get_mut(CENTRAL_ADDR)?.fill(0);
            Some(packet)
        }
        _ => None,
    }?;
    let mut out = format!("{stamp} [trace] {} {} ", t.ms, t.kind);
    for b in packet {
        let _ = write!(out, "{b:02X}");
    }
    Some(out)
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
            if p.len() < 7 || !replies_to_op(if p[1] == COMMAND_COMPLETE { u16_at(4) } else { u16_at(5) }) {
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

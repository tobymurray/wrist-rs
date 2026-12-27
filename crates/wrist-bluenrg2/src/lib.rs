#![no_std]

//! The BlueNRG-2 as the Bluetooth core sees it: what it can do, the link-layer scheduler ST
//! documents in PM0257 Rev 4 §4, the codes it refuses with, the SPI handshake its packets
//! travel by, the BLE task's decisions ([`wake`]), and the core run beside the driver ([`shadow`]).

pub mod bonds;
pub mod client;
pub mod commands;
pub mod console;
pub mod driver;
pub mod events;
pub mod gatt;
pub mod ops;
pub mod probe;
pub mod selftest;
pub mod shadow;
pub mod snapshot;
pub mod start;
pub mod transport;
pub mod wake;

use core::cmp::Ordering;

use bluenrg2::BleStatus;

use wrist_ble::{
    Activities, AdvParams, Admitted, Anchor, Capabilities, CentralSlot, Change, ChipInfo, ConnParams, CoreSpecificationVersion, Duration, Exclusion,
    GattLimits, Interval, LeConnRole, Micros, Millis, OpKind, ParamAnswer, RoleSet, SchedKind, Schedule, ScanParams, Slots, MAX_LINKS,
};

/// The chip as `ble version` reads it on the watch (HARDWARE.md).
pub const INFO: ChipInfo = ChipInfo {
    hci_version: CoreSpecificationVersion::VERSION_5_2,
    lmp_version: CoreSpecificationVersion::VERSION_5_2,
    manufacturer: 0x30,
    firmware: 2353,
};

pub const CAPABILITIES: Capabilities = Capabilities {
    max_links: 8,
    max_central: 8,
    // A peripheral of up to two centrals (PM0257 §4.4).
    max_peripheral: 2,
    roles_concurrent: RoleSet::ALL,
    adv_event_len: Micros(14_600),
    guard: Micros(1_500),
    discovery_max: Some(Millis(10_200)),
    peer_param_requests: ParamAnswer::RejectOnly,
    // ST's DTM_config.h; the 8 services measured by `ble probe gatt` (HARDWARE.md).
    gatt: GattLimits { services: 8, attributes: 68, mtu: 220 },
    op_deadline,
    exclusions: &[
        Exclusion::NoAdvertiseWhileInitiating,
        Exclusion::NoConnectableAdvertisingWithoutPeripheralSlot,
        Exclusion::NoInitiateWhileInitiating,
        Exclusion::NoScanWhileInitiating,
        Exclusion::NoInitiateWhileScanning,
        Exclusion::NoInitiateInAdvertisingsPlace,
    ],
    encryption_quiet: Millis(1_500),
    // Up within 3 s of reset (HARDWARE.md, the Bluetooth module), then configured.
    start_within: Millis::secs(5),
};

/// The chip's wait for a central to answer its parameter request before
/// `ACI_L2CAP_PROC_TIMEOUT_EVENT` (HARDWARE.md).
pub const L2CAP_TIMEOUT: Millis = Millis::secs(30);

/// The longest connection interval, 3200 units of 1.25 ms (Core Vol 6 Part B §4.5.1).
const LONGEST_INTERVAL: Millis = Millis::secs(4);

/// The longest supervision timeout (Core Vol 6 Part B §4.5.2), which ends a hang-up its peer never
/// acknowledges.
const LONGEST_SUPERVISION: Millis = Millis::secs(32);

/// The latest each kind of operation ends: a command's reply, or the procedure on air within the
/// Core Specification's own timeouts (Vol 3 Part F §3.3.3, Vol 3 Part H §3.4), and a parameter ask
/// or a hang-up past [`L2CAP_TIMEOUT`] or [`LONGEST_SUPERVISION`] by more than the longest
/// connection interval, before which its request may not be on air.
#[must_use]
pub const fn op_deadline(kind: OpKind) -> Millis {
    match kind {
        OpKind::Connect => Millis::secs(30),
        OpKind::Disconnect => Millis(LONGEST_SUPERVISION.0 + LONGEST_INTERVAL.0 + 1_000),
        OpKind::UpdateParams => Millis(L2CAP_TIMEOUT.0 + LONGEST_INTERVAL.0 + 1_000),
        OpKind::RequestSecurity | OpKind::Discover | OpKind::Read | OpKind::Write | OpKind::Subscribe => {
            Millis::secs(30)
        }
        OpKind::Advertise
        | OpKind::Scan
        | OpKind::CancelConnect
        | OpKind::AnswerParamRequest
        | OpKind::AllowRebond
        | OpKind::ConfirmNumeric
        | OpKind::Passkey
        | OpKind::Notify
        | OpKind::AnswerWrite
        | OpKind::Bonds => Millis::secs(1),
    }
}

/// The chip's own code for a scheduler refusal; with which it refuses a scan and an initiation
/// beside each other is unread.
#[must_use]
pub fn native(kind: SchedKind) -> u16 {
    let status = match kind {
        SchedKind::NoSlot => BleStatus::NO_VALID_SLOT,
        SchedKind::NewIntervalFailed => BleStatus::NEW_INTERVAL_FAILED,
        SchedKind::IntervalTooLarge => BleStatus::INTERVAL_TOO_LARGE,
        SchedKind::LengthFailed => BleStatus::LENGTH_FAILED,
        SchedKind::Excluded(Exclusion::NoInitiateWhileInitiating) => BleStatus::NOT_ALLOWED,
        SchedKind::Excluded(Exclusion::NoInitiateInAdvertisingsPlace) => BleStatus::FAILED,
        SchedKind::Excluded(
            Exclusion::NoAdvertiseWhileInitiating
            | Exclusion::NoConnectableAdvertisingWithoutPeripheralSlot
            | Exclusion::NoScanWhileInitiating
            | Exclusion::NoInitiateWhileScanning,
        ) => BleStatus::COMMAND_DISALLOWED,
    };
    u16::from(status.into_inner())
}

/// Time in the scheduler's arithmetic, in nanoseconds so that every period it meets is exact.
pub type Ns = u64;

const UNIT: Ns = 1_250_000;
const SLOT: Ns = 625_000;
const MS: Ns = 1_000_000;
/// Of a lone scan's interval, the time beyond its window that is not free (HARDWARE.md).
const SCAN_MARGIN: Ns = 3_125_000;

/// The interval the chip advertises at (PM0257 §4.2.3).
#[must_use]
pub fn adv_period(p: &AdvParams) -> Ns {
    (u64::from(p.interval.min().as_u16()) + u64::from(p.interval.max().as_u16())) * SLOT / 2 + 5 * MS
}

#[must_use]
pub fn interval_ns(i: Interval) -> Ns {
    u64::from(i.as_u16()) * UNIT
}

fn scan_ns(p: &ScanParams) -> Ns {
    u64::from(p.duty.interval().as_u16()) * SLOT
}

fn len_ns(s: Slots) -> Ns {
    u64::from(s.as_u16()) * SLOT
}

fn micros(m: Micros) -> Ns {
    u64::from(m.0) * 1_000
}

/// The period of the chip's time base (HARDWARE.md): the one it keeps or, where that is
/// unknown, the one advertising or a scan would have set alone.
#[must_use]
pub fn anchor(a: &Activities) -> Option<Ns> {
    a.time_base().map(micros).or_else(|| a.advertising.as_ref().map(adv_period)).or_else(|| a.scanning.as_ref().map(scan_ns))
}

fn kept(base: Ns) -> Admitted {
    Admitted { base: Some(us(base)), ..Admitted::AS_ASKED }
}

fn us(ns: Ns) -> Micros {
    Micros(u32::try_from(ns / 1_000).unwrap_or(u32::MAX))
}

/// What `ACI_HAL_GET_ANCHOR_PERIOD` reads beside `a`, a scan in another's time base taken to
/// leave no slot free, or `None` where it reads 0 for both (HARDWARE.md, `ble probe`).
#[must_use]
pub fn anchor_reading(a: &Activities) -> Option<Anchor> {
    let period = anchor(a)?;
    Some(Anchor { period: us(period), max_free_slot: us(free_slot(a, None, period)) })
}

/// PM0257 §4.2's slot allocator, taking `ce_len` as a slot's minimum and maximum length alike.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scheduler;

impl Schedule for Scheduler {
    fn admit(&self, a: &Activities, change: &Change) -> Result<Admitted, SchedKind> {
        let caps = &CAPABILITIES;
        match *change {
            Change::Advertise(Some(p)) => {
                if a.initiating.is_some() {
                    excluded(Exclusion::NoAdvertiseWhileInitiating)?;
                }
                if p.connectable() && !room_for_link(a, LeConnRole::Peripheral) {
                    excluded(Exclusion::NoConnectableAdvertisingWithoutPeripheralSlot)?;
                }
                let rest = Activities { advertising: None, ..*a };
                let Some(base) = anchor(&rest) else {
                    return Ok(kept(adv_period(&p)));
                };
                if !adv_period(&p).is_multiple_of(base) {
                    // Shorter is too large as well (HARDWARE.md).
                    return Err(SchedKind::IntervalTooLarge);
                }
                if free_slot(&rest, None, base) < micros(caps.adv_event_len).next_multiple_of(SLOT) {
                    return Err(SchedKind::LengthFailed);
                }
                Ok(kept(base))
            }
            Change::Scan(Some(p)) => {
                if a.initiating.is_some() {
                    excluded(Exclusion::NoScanWhileInitiating)?;
                }
                Ok(kept(anchor(a).unwrap_or_else(|| scan_ns(&p))))
            }
            Change::Advertise(None) | Change::Scan(None) | Change::Initiate(None) | Change::Close { .. } | Change::PeripheralDown => {
                Ok(Admitted::AS_ASKED)
            }
            Change::Initiate(Some(p)) => {
                if a.initiating.is_some() {
                    excluded(Exclusion::NoInitiateWhileInitiating)?;
                }
                if a.scanning.is_some() {
                    excluded(Exclusion::NoInitiateWhileScanning)?;
                }
                if !room_for_link(a, LeConnRole::Central) {
                    return Err(SchedKind::NoSlot);
                }
                // Advertising's place is the one a link in would take.
                let one_in = Activities { peripheral: a.peripheral.saturating_add(1), ..*a };
                if a.advertising.is_some_and(|p| p.connectable()) && !room_for_link(&one_in, LeConnRole::Central) {
                    excluded(Exclusion::NoInitiateInAdvertisingsPlace)?;
                }
                join(a, &p, None)
            }
            Change::Connected => {
                let p = a.initiating.ok_or(SchedKind::NoSlot)?;
                if !room_for_link(a, LeConnRole::Central) {
                    return Err(SchedKind::NoSlot);
                }
                join(a, &p, None)
            }
            Change::Retime { slot, params } => {
                let i = usize::from(slot);
                a.central.get(i).copied().flatten().ok_or(SchedKind::NoSlot)?;
                join(a, &params, Some(i))
            }
            Change::PeripheralUp => {
                if !room_for_link(a, LeConnRole::Peripheral) {
                    return Err(SchedKind::NoSlot);
                }
                Ok(Admitted::AS_ASKED)
            }
        }
    }
}

fn excluded(e: Exclusion) -> Result<(), SchedKind> {
    if CAPABILITIES.exclusions.contains(&e) {
        return Err(SchedKind::Excluded(e));
    }
    Ok(())
}

fn room_for_link(a: &Activities, role: LeConnRole) -> bool {
    let centrals = a.centrals();
    let peripherals = usize::from(a.peripheral);
    let (role_links, role_limit) = match role {
        LeConnRole::Central => (centrals, CAPABILITIES.max_central),
        LeConnRole::Peripheral => (peripherals, CAPABILITIES.max_peripheral),
    };
    role_links < usize::from(role_limit) && centrals + peripherals < usize::from(CAPABILITIES.max_links)
}

/// The time the slots in `a` take from each period, each with the guard after it; `except` a
/// link being re-timed.
fn occupied(a: &Activities, except: Option<usize>) -> Ns {
    let guard = micros(CAPABILITIES.guard);
    let links: Ns = a.central.iter().enumerate().filter(|&(i, _)| Some(i) != except).filter_map(|(_, s)| *s).map(|s| len_ns(s.ce_len) + guard).sum();
    let adv = a.advertising.map_or(0, |_| micros(CAPABILITIES.adv_event_len) + guard);
    links + adv
}

/// The longest slot free in each `period` beside `a` but link `except`, in whole slots; a scan
/// in another's time base is taken to leave none (HARDWARE.md).
fn free_slot(a: &Activities, except: Option<usize>, period: Ns) -> Ns {
    let free = match a.scanning {
        Some(s) if a.centrals() == 0 && a.advertising.is_none() && (a.scan_led || a.base.is_none()) => scan_ns(&s).saturating_sub(len_ns(s.duty.window()) + SCAN_MARGIN),
        Some(_) => 0,
        None => longest(a, except, period).min(free(period, occupied(a, except))),
    };
    free / SLOT * SLOT
}

/// The longest slot that still fits in `period`, with the guard after it.
fn free(period: Ns, occupied: Ns) -> Ns {
    period.saturating_sub(occupied + micros(CAPABILITIES.guard))
}

/// The slots in `a` but `except`, as start and end in order, and how many there are.
fn placed(a: &Activities, except: Option<usize>) -> ([(Ns, Ns); MAX_LINKS], usize) {
    let mut spans = [(0, 0); MAX_LINKS];
    let mut n = 0;
    for (i, s) in a.central.iter().enumerate() {
        if let Some(s) = s.filter(|_| Some(i) != except) {
            let start = micros(s.offset);
            spans[n] = (start, start + len_ns(s.ce_len));
            n += 1;
        }
    }
    spans[..n].sort_unstable();
    (spans, n)
}

/// The longest slot `place` finds room for in `period`: the widest gap or the time after the last.
fn longest(a: &Activities, except: Option<usize>, period: Ns) -> Ns {
    let guard = micros(CAPABILITIES.guard);
    let (spans, n) = placed(a, except);
    let (mut at, mut best) = (0, 0);
    for &(start, end) in &spans[..n] {
        best = best.max(start.saturating_sub(at + guard));
        at = end + guard;
    }
    best.max(period.saturating_sub(at + guard))
}

/// The offset and room for a slot of `want` (§4.2.2), or `None` when the slots already placed overrun `period`.
fn place(a: &Activities, except: Option<usize>, period: Ns, want: Ns) -> Option<(Ns, Ns)> {
    let guard = micros(CAPABILITIES.guard);
    let (spans, n) = placed(a, except);
    let spans = &spans[..n];
    if spans.last().is_some_and(|&(_, end)| end + guard > period) {
        return None;
    }
    let mut at = 0;
    for &(start, end) in spans {
        if at + want + guard <= start {
            return Some((at, want));
        }
        at = end + guard;
    }
    Some((at, period.saturating_sub(at + guard)))
}

/// A link with `p` joining the time base, or link `except` re-timed to `p` (§4.2.1, §4.2.2).
fn join(a: &Activities, p: &ConnParams, except: Option<usize>) -> Result<Admitted, SchedKind> {
    let (min, max) = (interval_ns(p.interval_min()), interval_ns(p.interval_max()));
    let others = a.central.iter().enumerate().any(|(i, s)| s.is_some() && Some(i) != except);
    let base = if except.is_some() && !others && a.advertising.is_none() && a.initiating.is_none() { None } else { anchor(a) };
    let (period, interval) = match base.map(|b| (b, b.cmp(&min))) {
        None => {
            let first = u64::midpoint(min, max) / UNIT * UNIT;
            (first, first)
        }
        Some((b, Ordering::Less)) => {
            let m = (min.div_ceil(b)..=max / b).find(|m| (b * m) % UNIT == 0).ok_or(SchedKind::IntervalTooLarge)?;
            (b, b * m)
        }
        // §4.2.2's first case, the anchor in range, is k = 1.
        Some((b, _)) => {
            let k = (b.div_ceil(max).max(1)..=b / min).find(|&k| b % k == 0 && (b / k) % UNIT == 0).ok_or(SchedKind::NewIntervalFailed)?;
            (b / k, b / k)
        }
    };
    let want = len_ns(p.ce_len());
    let (offset, room) = place(a, except, period, want).ok_or(SchedKind::LengthFailed)?;
    if room.min(free_slot(a, except, period)) < want {
        return Err(SchedKind::LengthFailed);
    }
    let slot = CentralSlot {
        interval: Duration::from_u16(u16::try_from(interval / UNIT).map_err(|_| SchedKind::IntervalTooLarge)?),
        ce_len: p.ce_len(),
        offset: Micros(u32::try_from(offset / 1_000).map_err(|_| SchedKind::LengthFailed)?),
    };
    Ok(Admitted { slot: Some(slot), base: Some(us(period)) })
}

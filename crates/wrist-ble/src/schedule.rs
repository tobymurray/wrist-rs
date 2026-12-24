use crate::{AdvParams, ConnParams, Interval, Micros, Millis, OpKind, ScanParams, Slots, MAX_LINKS};

/// What a chip can do, declared by its driver; fixed once the chip has started.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub max_links: u8,
    pub max_central: u8,
    pub max_peripheral: u8,
    /// The roles the chip runs at once.
    pub roles_concurrent: RoleSet,
    /// One advertising event, which no payload shortens.
    pub adv_event_len: Micros,
    /// Kept between central slots.
    pub guard: Micros,
    /// A general discovery the chip ends by itself after this long.
    pub discovery_max: Option<Millis>,
    pub peer_param_requests: ParamAnswer,
    pub gatt: GattLimits,
    /// The latest an accepted operation of each kind reaches its terminal outcome.
    pub op_deadline: fn(OpKind) -> Millis,
    pub exclusions: &'static [Exclusion],
    /// No link-layer procedure on a link this soon after it connects unless it has encrypted.
    pub encryption_quiet: Millis,
    /// From reset until the chip is up and configured, at the latest.
    pub start_within: Millis,
}

/// A set of radio roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RoleSet(pub u8);

impl RoleSet {
    pub const ADVERTISE: Self = Self(0x01);
    pub const SCAN: Self = Self(0x02);
    pub const CENTRAL: Self = Self(0x04);
    pub const PERIPHERAL: Self = Self(0x08);
    pub const ALL: Self = Self(0x0F);

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// How the chip answers a peer's connection parameter request as the central.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParamAnswer {
    Either,
    /// Every answer goes on air as a refusal; only the central's own update moves the link.
    RejectOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GattLimits {
    pub services: u8,
    pub attributes: u8,
    pub mtu: u16,
}

/// A combination the chip refuses, beyond its scheduler's arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Exclusion {
    NoAdvertiseWhileInitiating,
    NoConnectableAdvertisingWithoutPeripheralSlot,
    NoScanWhileInitiating,
    NoInitiateWhileScanning,
    NoInitiateWhileInitiating,
}

/// A pure model of the chip's scheduler, shared by the planner, the fake chip and the probe
/// fixture's check, from any thread.
pub trait Schedule: Sync {
    /// Whether the chip would accept `change` beside `current`, and what it would then set.
    ///
    /// # Errors
    ///
    /// The refusal the chip would give.
    fn admit(&self, current: &Activities, change: &Change) -> Result<Admitted, SchedKind>;
}

/// The radio's activities at one moment, as the scheduler sees them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Activities {
    pub advertising: Option<AdvParams>,
    pub scanning: Option<ScanParams>,
    pub initiating: Option<ConnParams>,
    pub central: [Option<CentralSlot>; MAX_LINKS],
    /// Links where this device is the peripheral, which run outside the time base.
    pub peripheral: u8,
    /// The time base's period, as the chip last set it; read by [`Self::time_base`].
    pub base: Option<Micros>,
    /// The scan running set that period, rather than joining one already kept.
    pub scan_led: bool,
}

/// A central link's place in the time base.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CentralSlot {
    pub interval: Interval,
    pub ce_len: Slots,
    /// Where the slot starts in each period.
    pub offset: Micros,
}

/// One step from one [`Activities`] to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    Advertise(Option<AdvParams>),
    Scan(Option<ScanParams>),
    Initiate(Option<ConnParams>),
    /// The pending initiation became a link, in the slot [`Admitted::slot`] gives.
    Connected,
    Retime { slot: u8, params: ConnParams },
    Close { slot: u8 },
    PeripheralUp,
    PeripheralDown,
}

/// What the chip sets when it accepts a [`Change`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Admitted {
    /// For `Initiate`, `Connected` and `Retime`: the slot the link takes.
    pub slot: Option<CentralSlot>,
    /// The time base's period from here on, if the change sets it.
    pub base: Option<Micros>,
}

impl Admitted {
    pub const AS_ASKED: Self = Self { slot: None, base: None };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SchedKind {
    /// No anchor-compatible interval in the range asked.
    NewIntervalFailed,
    IntervalTooLarge,
    /// The connection event length does not fit beside the other slots.
    LengthFailed,
    Excluded(Exclusion),
    /// No slot for the link: none is free, or there is no such link.
    NoSlot,
}

impl Activities {
    pub const IDLE: Self = Self { advertising: None, scanning: None, initiating: None, central: [None; MAX_LINKS], peripheral: 0, base: None, scan_led: false };

    #[must_use]
    pub fn centrals(&self) -> usize {
        self.central.iter().flatten().count()
    }

    /// The time base's period, which outlives the activity that set it for as long as any runs in
    /// it, and is never longer than a central link's interval.
    #[must_use]
    pub fn time_base(&self) -> Option<Micros> {
        let links = self.central.iter().flatten().map(|s| Micros(u32::from(s.interval.as_u16()) * 1_250));
        let kept = self.base.filter(|_| self.advertising.is_some() || self.scanning.is_some() || self.initiating.is_some() || self.centrals() > 0);
        links.chain(kept).min()
    }

    /// The activities after `change`, as the chip set them when it admitted it.
    ///
    /// # Errors
    ///
    /// [`SchedKind::NoSlot`] for a link the admission gave no slot, one with nowhere to go, or
    /// one that is not there.
    pub fn with(&self, change: &Change, admitted: &Admitted) -> Result<Self, SchedKind> {
        let mut next = *self;
        next.base = admitted.base.or(self.time_base());
        match *change {
            Change::Advertise(p) => next.advertising = p,
            Change::Scan(p) => {
                next.scanning = p;
                next.scan_led = p.is_some() && self.time_base().is_none();
            }
            Change::Initiate(p) => next.initiating = p,
            Change::Connected => {
                let slot = admitted.slot.ok_or(SchedKind::NoSlot)?;
                let free = next.central.iter().position(Option::is_none).ok_or(SchedKind::NoSlot)?;
                next.initiating = None;
                next.central[free] = Some(slot);
            }
            Change::Retime { slot, .. } => {
                let granted = admitted.slot.ok_or(SchedKind::NoSlot)?;
                let i = usize::from(slot);
                if next.central.get(i).copied().flatten().is_none() {
                    return Err(SchedKind::NoSlot);
                }
                next.central[i] = Some(granted);
            }
            Change::Close { slot } => {
                let s = next.central.get_mut(usize::from(slot)).filter(|s| s.is_some()).ok_or(SchedKind::NoSlot)?;
                *s = None;
            }
            Change::PeripheralUp => {
                // A connection ends advertising (PM0257 §4.2.3).
                next.advertising = None;
                next.peripheral = next.peripheral.saturating_add(1);
            }
            Change::PeripheralDown => next.peripheral = next.peripheral.checked_sub(1).ok_or(SchedKind::NoSlot)?,
        }
        next.base = next.time_base();
        Ok(next)
    }

    /// Apply `steps` in order, each admitted by `schedule` beside the state before it.
    ///
    /// # Errors
    ///
    /// The index of the first step refused, and the refusal.
    pub fn walk(&self, schedule: &dyn Schedule, steps: &[Change]) -> Result<Self, (usize, SchedKind)> {
        steps.iter().enumerate().try_fold(*self, |at, (i, step)| {
            let admitted = schedule.admit(&at, step).map_err(|e| (i, e))?;
            at.with(step, &admitted).map_err(|e| (i, e))
        })
    }
}

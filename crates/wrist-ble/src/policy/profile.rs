use crate::{Millis, BluetoothUuid};

/// What one kind of peripheral differs by; the peripheral machine is otherwise the same for all.
#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub kind: Kind,
    pub service: BluetoothUuid,
    pub subscribe: &'static [BluetoothUuid],
    pub security: SecurityNeed,
    pub cadence: Cadence,
    pub silence: Silence,
    /// The unit [`Reading::value`] is shown in.
    pub unit: &'static str,
    /// No reading for this long is a quiet spell.
    pub quiet: Millis,
    /// A link this quiet is dropped and the peripheral looked for again, if silence is a fault.
    pub stale: Millis,
    /// `None` for a notification that is not a reading.
    pub parse: fn(&[u8]) -> Option<Reading>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    HeartRate,
    Concept2,
    Ftms(Machine),
    Csc,
    Cps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Machine {
    Rower,
    IndoorBike,
    Treadmill,
}

impl Kind {
    /// The name in the console's status line.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Kind::HeartRate => "hr",
            Kind::Concept2 => "pm5",
            Kind::Ftms(Machine::Rower) => "rower",
            Kind::Ftms(Machine::IndoorBike) => "bike",
            Kind::Ftms(Machine::Treadmill) => "treadmill",
            Kind::Csc => "csc",
            Kind::Cps => "cps",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SecurityNeed {
    None,
    Encrypted,
}

/// How often a working peripheral sends a reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cadence {
    Every(Millis),
    /// Only when something happens, as a crank turning.
    Events,
}

/// What a peripheral that sends nothing is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Silence {
    /// Something is wrong: a heart-rate sensor always has a beat to send.
    Fault,
    /// Nothing is happening: a crank at rest, a machine paused.
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reading {
    pub value: u16,
    pub contact: Contact,
}

/// Skin contact, for sensors that report it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Contact {
    Unsupported,
    Lost,
    Detected,
}

/// The profile for peripherals of `kind`, where there is one.
#[must_use]
pub fn of(kind: Kind) -> Option<&'static Profile> {
    match kind {
        Kind::HeartRate => Some(&HEART_RATE),
        Kind::Concept2 => Some(&CONCEPT2),
        Kind::Ftms(_) | Kind::Csc | Kind::Cps => None,
    }
}

/// A heart-rate sensor (HRS 1.0): the Heart Rate Measurement notified about once a second,
/// silence a fault, no encryption needed.
pub static HEART_RATE: Profile = Profile {
    kind: Kind::HeartRate,
    service: BluetoothUuid::from_u16(crate::profiles::heart_rate::SERVICE),
    subscribe: &[BluetoothUuid::from_u16(crate::profiles::heart_rate::MEASUREMENT)],
    security: SecurityNeed::None,
    cadence: Cadence::Every(Millis::secs(1)),
    silence: Silence::Fault,
    unit: "bpm",
    quiet: Millis::secs(5),
    stale: Millis::secs(30),
    parse: heart_rate,
};

/// Concept2's multiplexed rowing stream, read as its stroke rate.
pub static CONCEPT2: Profile = Profile {
    kind: Kind::Concept2,
    service: crate::profiles::concept2::SERVICE,
    subscribe: &[crate::profiles::concept2::MULTIPLEXED],
    security: SecurityNeed::None,
    cadence: Cadence::Every(Millis::secs(1)),
    silence: Silence::Idle,
    unit: "strokes/min",
    quiet: Millis::secs(5),
    stale: Millis::secs(30),
    parse: concept2,
};

fn concept2(data: &[u8]) -> Option<Reading> {
    let crate::profiles::concept2::Measurement::Pace { strokes_min, .. } = crate::profiles::concept2::Measurement::decode(data)? else { return None };
    Some(Reading { value: u16::from(strokes_min), contact: Contact::Unsupported })
}

/// The rate and skin contact of one measurement; the energy and RR intervals are not readings.
fn heart_rate(data: &[u8]) -> Option<Reading> {
    use crate::profiles::heart_rate::{Contact as Hrs, Measurement};
    let m = Measurement::decode(data)?;
    let contact = match m.contact {
        Hrs::Unsupported => Contact::Unsupported,
        Hrs::Lost => Contact::Lost,
        Hrs::Detected => Contact::Detected,
    };
    Some(Reading { value: m.bpm, contact })
}

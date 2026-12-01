//! Values that FIT messages carry: times, sports and identities.

/// Seconds from the Unix epoch to the FIT epoch, 1989-12-31T00:00:00Z
/// (<https://developer.garmin.com/fit/cookbook/datetime/>).
pub const FIT_EPOCH_UNIX: i64 = 631_065_600;

/// A FIT `date_time`: whole seconds since 1989-12-31T00:00:00Z.
///
/// ```
/// use fit_encoder::Timestamp;
///
/// let t = Timestamp::from_unix(1_764_547_200).unwrap(); // 2025-12-01T00:00:00Z
/// assert_eq!(t.fit(), 1_133_481_600);
/// assert_eq!(t.unix(), 1_764_547_200);
/// assert_eq!(Timestamp::from_unix(0), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(u32);

impl Timestamp {
    /// A time as FIT seconds. `u32::MAX` is the field's invalid value, not a time.
    #[must_use]
    pub const fn from_fit(seconds: u32) -> Self {
        Self(seconds)
    }

    /// A Unix time in seconds, or `None` before the FIT epoch or from 2126-02-06T06:28:15Z, when
    /// FIT seconds reach `u32::MAX`, the invalid value.
    #[must_use]
    pub const fn from_unix(seconds: i64) -> Option<Self> {
        let Some(fit) = seconds.checked_sub(FIT_EPOCH_UNIX) else {
            return None;
        };
        if fit < 0 || fit >= u32::MAX as i64 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(Self(fit as u32))
    }

    /// A system time, to the second below it, or `None` outside [`Timestamp::from_unix`]'s
    /// range.
    #[cfg(feature = "std")]
    #[must_use]
    pub fn from_system_time(t: std::time::SystemTime) -> Option<Self> {
        let unix = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        Self::from_unix(i64::try_from(unix).ok()?)
    }

    /// The time as FIT seconds.
    #[must_use]
    pub const fn fit(self) -> u32 {
        self.0
    }

    /// The time as Unix seconds.
    #[must_use]
    pub const fn unix(self) -> i64 {
        (self.0 as i64).wrapping_add(FIT_EPOCH_UNIX)
    }

    /// The time `seconds` later, or `None` if that reaches `u32::MAX`, the invalid value.
    #[must_use]
    pub const fn checked_add(self, seconds: u32) -> Option<Self> {
        match self.0.checked_add(seconds) {
            Some(t) if t != u32::MAX => Some(Self(t)),
            _ => None,
        }
    }
}

/// A manufacturer ID, the FIT profile's `manufacturer` type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Manufacturer(u16);

impl Manufacturer {
    /// `development` (255), for devices without an assigned ID.
    pub const DEVELOPMENT: Self = Self(255);

    /// Any manufacturer ID.
    #[must_use]
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    /// The ID.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

/// What a file holds, the FIT profile's `file` type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FileType {
    /// An activity file (4).
    Activity,
    /// Any other `file` value.
    Other(u8),
}

impl FileType {
    pub(crate) const fn value(self) -> u8 {
        match self {
            Self::Activity => 4,
            Self::Other(v) => v,
        }
    }
}

/// A sport, the FIT profile's `sport` type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Sport {
    /// `generic` (0).
    Generic,
    /// `running` (1).
    Running,
    /// `cycling` (2).
    Cycling,
    /// `fitness_equipment` (4): treadmills, ellipticals, indoor rowers and the like.
    FitnessEquipment,
    /// `swimming` (5).
    Swimming,
    /// `training` (10).
    Training,
    /// `walking` (11).
    Walking,
    /// `rowing` (15).
    Rowing,
    /// `hiking` (17).
    Hiking,
    /// Any other `sport` value.
    Other(u8),
}

impl Sport {
    pub(crate) const fn value(self) -> u8 {
        match self {
            Self::Generic => 0,
            Self::Running => 1,
            Self::Cycling => 2,
            Self::FitnessEquipment => 4,
            Self::Swimming => 5,
            Self::Training => 10,
            Self::Walking => 11,
            Self::Rowing => 15,
            Self::Hiking => 17,
            Self::Other(v) => v,
        }
    }
}

/// A sport's variant, the FIT profile's `sub_sport` type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SubSport {
    /// `generic` (0).
    Generic,
    /// `treadmill` (1).
    Treadmill,
    /// `street` (2).
    Street,
    /// `trail` (3).
    Trail,
    /// `track` (4).
    Track,
    /// `spin` (5).
    Spin,
    /// `indoor_cycling` (6).
    IndoorCycling,
    /// `road` (7).
    Road,
    /// `mountain` (8).
    Mountain,
    /// `indoor_rowing` (14).
    IndoorRowing,
    /// `elliptical` (15).
    Elliptical,
    /// `stair_climbing` (16).
    StairClimbing,
    /// `strength_training` (20).
    StrengthTraining,
    /// `cardio_training` (26).
    CardioTraining,
    /// `indoor_walking` (27).
    IndoorWalking,
    /// `indoor_running` (45).
    IndoorRunning,
    /// Any other `sub_sport` value.
    Other(u8),
}

impl SubSport {
    pub(crate) const fn value(self) -> u8 {
        match self {
            Self::Generic => 0,
            Self::Treadmill => 1,
            Self::Street => 2,
            Self::Trail => 3,
            Self::Track => 4,
            Self::Spin => 5,
            Self::IndoorCycling => 6,
            Self::Road => 7,
            Self::Mountain => 8,
            Self::IndoorRowing => 14,
            Self::Elliptical => 15,
            Self::StairClimbing => 16,
            Self::StrengthTraining => 20,
            Self::CardioTraining => 26,
            Self::IndoorWalking => 27,
            Self::IndoorRunning => 45,
            Self::Other(v) => v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_and_fit_epochs() {
        assert_eq!(Timestamp::from_unix(FIT_EPOCH_UNIX), Some(Timestamp::from_fit(0)));
        assert_eq!(Timestamp::from_unix(FIT_EPOCH_UNIX - 1), None);
        assert_eq!(Timestamp::from_unix(i64::MIN), None);
        let last = FIT_EPOCH_UNIX + i64::from(u32::MAX - 1);
        assert_eq!(Timestamp::from_unix(last), Some(Timestamp::from_fit(u32::MAX - 1)));
        assert_eq!(Timestamp::from_unix(last + 1), None);
        assert_eq!(Timestamp::from_fit(u32::MAX).unix(), last + 1);
        assert_eq!(Timestamp::from_fit(7).fit(), 7);
    }

    #[test]
    fn system_times() {
        use std::time::{Duration, UNIX_EPOCH};
        let t = UNIX_EPOCH + Duration::from_millis(1_764_547_200_999);
        assert_eq!(Timestamp::from_system_time(t), Timestamp::from_unix(1_764_547_200));
        assert_eq!(Timestamp::from_system_time(UNIX_EPOCH), None);
        assert_eq!(Timestamp::from_system_time(UNIX_EPOCH - Duration::from_secs(1)), None);
    }

    #[test]
    fn checked_add_stops_at_the_end() {
        assert_eq!(Timestamp::from_fit(1).checked_add(2), Some(Timestamp::from_fit(3)));
        assert_eq!(Timestamp::from_fit(u32::MAX).checked_add(1), None);
        assert_eq!(Timestamp::from_fit(u32::MAX - 1).checked_add(1), None);
        assert_eq!(
            Timestamp::from_fit(u32::MAX - 2).checked_add(1),
            Some(Timestamp::from_fit(u32::MAX - 1))
        );
    }

    #[test]
    fn identities() {
        assert_eq!(Manufacturer::DEVELOPMENT.get(), 255);
        assert_eq!(Manufacturer::new(1).get(), 1);
        assert_eq!(FileType::Activity.value(), 4);
        assert_eq!(FileType::Other(9).value(), 9);
        assert_eq!(Sport::Other(30).value(), 30);
        assert_eq!(SubSport::Other(58).value(), 58);
    }
}

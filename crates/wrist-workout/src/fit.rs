//! A stored activity as a FIT file, built while it is sent: the log is read twice, once to size
//! the file for its header and once to write it, so the sink never seeks.

pub use fit_encoder::{AsyncSink, WriteError};
use fit_encoder::{AsyncWriter, Device, Manufacturer, Options, Record, Sport, SubSport, Timestamp};

use crate::flash::Flash;
use crate::read::{Event, Follow, Followed, Summary, EVENTS_MAX};
use crate::sample::{Rower, Sample};

// UNA's identity for activity files: UNA's SDK, `Libs/Header/SDK/Fit/FitProfile.hpp`.

/// UNA's manufacturer number, the FIT profile's `una_watch`.
pub const UNA_WATCH_MANUFACTURER: Manufacturer = Manufacturer::new(351);
/// The product number of the UNA Watch under [`UNA_WATCH_MANUFACTURER`], as UNA's SDK
/// assigns it.
pub const UNA_WATCH_PRODUCT: u16 = 1;
/// The UNA Watch's product name, as UNA's SDK writes it.
pub const UNA_WATCH_NAME: &str = "UNA Watch";

/// The device that recorded the activity, as the file names it. [`Creator::una_watch`] is
/// this watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Creator<'a> {
    /// The manufacturer: [`UNA_WATCH_MANUFACTURER`] for this watch, or
    /// [`Manufacturer::DEVELOPMENT`] for a device with no ID of its own.
    pub manufacturer: Manufacturer,
    /// The product number under the manufacturer.
    pub product: u16,
    /// A serial number, not 0.
    pub serial_number: Option<u32>,
    /// The software version in hundredths: 123 is 1.23.
    pub software_version: Option<u16>,
    /// A name for display.
    pub product_name: &'a str,
}

impl Creator<'static> {
    /// The UNA Watch running wrist-rs `software_version` ([`software_version`]), with no serial
    /// number, named as UNA's own SDK names it.
    #[must_use]
    pub const fn una_watch(software_version: Option<u16>) -> Self {
        Self {
            manufacturer: UNA_WATCH_MANUFACTURER,
            product: UNA_WATCH_PRODUCT,
            serial_number: None,
            software_version,
            product_name: UNA_WATCH_NAME,
        }
    }
}

/// The version `semver` in FIT's hundredths: 0.6.0 is 60. `None` for one with a minor or patch above
/// 9, which hundredths cannot tell apart from another.
#[must_use]
pub fn software_version(semver: &str) -> Option<u16> {
    let mut parts = semver.split('.').map(|p| p.parse::<u16>().ok());
    let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || minor > 9 || patch > 9 {
        return None;
    }
    major.checked_mul(100)?.checked_add(minor.checked_mul(10)?.checked_add(patch)?)
}

/// Which wall clock places the activity when the clock was stepped during it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// The clock at the start, as recorded.
    Start,
    /// The clock after its last step, taken as the right one: a step is usually a correction.
    /// The default.
    AfterSteps,
}

/// How the file is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FitOptions<'a> {
    /// The recording device.
    pub creator: Creator<'a>,
    /// Which clock places the activity.
    pub anchor: Anchor,
    /// Compressed timestamp headers: about a third of the size.
    pub compressed_timestamps: bool,
}

impl<'a> FitOptions<'a> {
    /// The defaults for `creator`: placed by the clock after its steps, normal headers.
    #[must_use]
    pub const fn new(creator: Creator<'a>) -> Self {
        Self { creator, anchor: Anchor::AfterSteps, compressed_timestamps: false }
    }
}

/// Why an activity was not rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// No such activity is there, or it no longer is.
    NotFound,
    /// Its channels are not ones this crate reads.
    Unreadable,
    /// Its start or end is not a date FIT can hold: the clock was unset, say.
    NoDate,
    /// The encoder refused it.
    Fit(fit_encoder::Error),
}

impl From<fit_encoder::Error> for RenderError {
    fn from(e: fit_encoder::Error) -> Self {
        Self::Fit(e)
    }
}

impl core::fmt::Display for RenderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotFound => f.write_str("no such activity"),
            Self::Unreadable => f.write_str("the activity's channels are unknown"),
            Self::NoDate => f.write_str("the activity's times are not dates"),
            Self::Fit(e) => e.fmt(f),
        }
    }
}

impl core::error::Error for RenderError {}

struct Plan {
    summary: Summary,
    anchor: Timestamp,
    options: Options,
}

fn plan(summary: Summary, o: &FitOptions<'_>) -> Result<Plan, RenderError> {
    if !summary.readable() {
        return Err(RenderError::Unreadable);
    }
    let steps = match o.anchor {
        Anchor::Start => 0,
        Anchor::AfterSteps => summary.clock_steps,
    };
    let unix = i64::from(summary.header.start_utc).checked_add(steps).ok_or(RenderError::NoDate)?;
    let anchor = Timestamp::from_unix(unix).ok_or(RenderError::NoDate)?;
    let mut options = Options::new().compressed_timestamps(o.compressed_timestamps);
    if let Some(q) = summary.header.zone_quarters {
        options = options.utc_offset(i32::from(q).saturating_mul(900));
    }
    Ok(Plan { summary, anchor, options })
}

fn device<'a>(c: &Creator<'a>) -> Device<'a> {
    let mut d = Device::new(c.manufacturer, c.product).product_name(c.product_name);
    if let Some(s) = c.serial_number {
        d = d.serial_number(s);
    }
    if let Some(v) = c.software_version {
        d = d.software_version(v);
    }
    d
}

/// The Earth's mean radius (IUGG).
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// The great-circle distance between two positions in 1e-7 degrees.
fn metres_between(from: (i32, i32), to: (i32, i32)) -> f64 {
    let radians = |e7: i32| (f64::from(e7) * 1e-7).to_radians();
    let (lat0, lat1) = (radians(from.0), radians(to.0));
    let half_lat = (lat1 - lat0) / 2.0;
    let half_lon = (radians(to.1) - radians(from.1)) / 2.0;
    let (sin_lat, sin_lon) = (libm::sin(half_lat), libm::sin(half_lon));
    let h = sin_lat * sin_lat + libm::cos(lat0) * libm::cos(lat1) * sin_lon * sin_lon;
    2.0 * EARTH_RADIUS_M * libm::asin(libm::sqrt(h.min(1.0)))
}

/// What a quad-word told of, held while the sink takes it.
struct Batch {
    list: [Option<Event>; EVENTS_MAX],
    len: usize,
}

impl Batch {
    fn put(&mut self, event: Event) {
        if let Some(place) = self.list.get_mut(self.len) {
            *place = Some(event);
            self.len = self.len.saturating_add(1);
        }
    }
}

/// Writes the activity's messages: the start, a session of its sport, a record for each
/// second with a heart rate or a position (a strap's 0, no contact, is left out like no
/// reading) and with it the distance from the last position, the timer
/// stopping and starting with each pause, its laps, and the end. Awaits `pace` after each
/// message, and each quad-word.
async fn emit<F: Flash, S: AsyncSink>(
    f: &mut F,
    plan: &Plan,
    device: &Device<'_>,
    pace: &impl AsyncFn(),
    w: &mut AsyncWriter<'_, S>,
) -> Result<(), RenderError> {
    let anchor = plan.anchor;
    let at = |elapsed: u32| anchor.checked_add(elapsed).ok_or(RenderError::NoDate);
    let mut last_position = None;
    let mut follow = Follow::new(f, &plan.summary);
    loop {
        let mut batch = Batch { list: [None; EVENTS_MAX], len: 0 };
        let step = follow.step(f, &mut |e| -> Result<(), RenderError> {
            batch.put(e);
            Ok(())
        })?;
        for event in batch.list.iter().flatten() {
            match *event {
                Event::Start(h) => {
                    w.start(anchor, device).await?;
                    w.session(anchor, Sport::new(h.sport), SubSport::new(h.sub_sport)).await?;
                }
                Event::Sample { elapsed, sample } => {
                    if let Some(record) = record(at(elapsed)?, &sample, &mut last_position) {
                        w.record(&record).await?;
                    }
                }
                Event::Pause(t) => w.pause(at(t)?).await?,
                Event::Resume(t) => w.resume(at(t)?).await?,
                Event::Lap(t) => w.lap(at(t)?).await?,
                Event::ClockStep { .. } => continue,
                Event::End { elapsed, .. } => w.end(at(elapsed)?).await?,
            }
            pace().await;
        }
        pace().await;
        match step {
            Followed::Own(_) | Followed::Nothing => {}
            Followed::Ended(_) => return Ok(()),
            Followed::Gone => return Err(RenderError::NotFound),
        }
    }
}

/// The second at `at` as a record, if it has anything; `last_position` is the one before it.
fn record(
    at: Timestamp,
    sample: &Sample,
    last_position: &mut Option<(i32, i32)>,
) -> Option<Record> {
    let mut record = Record::new(at);
    if let Some(bpm) = sample.heart_rate {
        record = record.heart_rate(bpm);
    }
    let position = sample.position.and_then(|(lat, lon)| {
        fit_encoder::Position::from_degrees(f64::from(lat) / 1e7, f64::from(lon) / 1e7)
    });
    if let (Some(position), Some(here)) = (position, sample.position) {
        let step = last_position.map_or(0.0, |from| metres_between(from, here));
        record = record.position(position).distance_advanced_meters(step);
        *last_position = Some(here);
    }
    let rower = sample.rower;
    if let Some(cm) = rower.distance_cm {
        record = record.distance_meters(f64::from(cm) / 100.0);
    }
    if let Some(speed) = rower.speed_mm_s {
        record = record.speed_meters_per_second(f64::from(speed) / 1000.0);
    }
    if let Some(watts) = rower.watts {
        record = record.power_watts(watts);
    }
    if let Some(rate) = rower.strokes_min {
        record = record.cadence_rpm(rate);
    }
    (sample.heart_rate.is_some() || position.is_some() || rower != Rower::default())
        .then_some(record)
}

/// Writes the activity `s` lists to `sink` as a FIT file, header first and CRC last, reading the
/// log twice and never seeking. The sink is told the length first ([`AsyncSink::begin`]). Awaits
/// `pace` after each message: other tasks run meanwhile, and one of them may record. The file is
/// then still the whole one, or an error once the ring took a page of it.
///
/// Render a stopped activity, one not [`Summary::recording`]: its file is then the same
/// every time, so it can be marked archived ([`crate::Log::mark_archived_at`]) once it has been
/// sent whole.
///
/// # Errors
///
/// The sink's, or a [`RenderError`].
pub async fn write_fit_async<F: Flash, S: AsyncSink>(
    f: &mut F,
    s: &Summary,
    o: &FitOptions<'_>,
    pace: impl AsyncFn(),
    sink: S,
) -> Result<S, WriteError<S::Error, RenderError>> {
    let plan = plan(*s, o).map_err(WriteError::Source)?;
    let device = device(&o.creator);
    fit_encoder::write_async(sink, plan.options, async |w| emit(f, &plan, &device, &pace, w).await)
        .await
}

#[cfg(any(test, feature = "std"))]
pub use one_go::write_fit;

#[cfg(any(test, feature = "std"))]
mod one_go {
    use core::future::{ready, Future};

    use embassy_futures::block_on;
    use fit_encoder::{AsyncSink, Sink, WriteError};

    use super::{write_fit_async, FitOptions, RenderError};
    use crate::{read, Flash, WorkoutId};

    /// A sink that never waits.
    struct Ready<S>(S);

    impl<S: Sink> AsyncSink for Ready<S> {
        type Error = S::Error;

        fn begin(&mut self, file_size: u32) -> impl Future<Output = Result<(), S::Error>> {
            ready(self.0.begin(file_size))
        }

        fn write(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), S::Error>> {
            ready(self.0.write(bytes))
        }
    }

    /// [`write_fit_async`] of activity `id`, in one go.
    ///
    /// # Errors
    ///
    /// The sink's, or a [`RenderError`].
    pub fn write_fit<F: Flash, S: Sink>(
        f: &mut F,
        id: WorkoutId,
        o: &FitOptions<'_>,
        sink: S,
    ) -> Result<S, WriteError<S::Error, RenderError>> {
        let s = read::find(f, id).ok_or(WriteError::Source(RenderError::NotFound))?;
        block_on(write_fit_async(f, &s, o, async || {}, Ready(sink))).map(|Ready(sink)| sink)
    }
}

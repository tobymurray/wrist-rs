//! A stored activity as a FIT file, built while it is sent: the log is read twice, once to size
//! the file for its header and once to write it, so the sink never seeks.

use fit_encoder::{
    Device, Manufacturer, Options, Record, Sink, Sport, SubSport, Timestamp, WriteError, Writer,
};

use crate::flash::Flash;
use crate::read::{self, Event, Summary};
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
    /// The UNA Watch running wrist-rs `software_version` (in hundredths: 123 is 1.23), with
    /// no serial number, named as UNA's own SDK names it.
    #[must_use]
    pub const fn una_watch(software_version: u16) -> Self {
        Self {
            manufacturer: UNA_WATCH_MANUFACTURER,
            product: UNA_WATCH_PRODUCT,
            serial_number: None,
            software_version: Some(software_version),
            product_name: UNA_WATCH_NAME,
        }
    }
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
    /// No activity has that number.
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

fn plan<F: Flash>(f: &mut F, id: u32, o: &FitOptions<'_>) -> Result<Plan, RenderError> {
    let summary = read::find_in(f, id).ok_or(RenderError::NotFound)?;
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

/// Writes the activity's messages: the start, a session of its sport, a record for each
/// second with a heart rate or a position (a strap's 0, no contact, is left out like no
/// reading) and with it the distance from the last position, the timer
/// stopping and starting with each pause, its laps, and the end.
fn emit<F: Flash>(
    f: &mut F,
    plan: &Plan,
    device: &Device<'_>,
    w: &mut Writer<'_>,
) -> Result<(), RenderError> {
    let anchor = plan.anchor;
    let at = |elapsed: u32| anchor.checked_add(elapsed).ok_or(RenderError::NoDate);
    let mut last_position = None;
    let found = read::events(f, plan.summary.at, |event| -> Result<(), RenderError> {
        match event {
            Event::Start(h) => {
                w.start(anchor, device)?;
                w.session(anchor, Sport::new(h.sport), SubSport::new(h.sub_sport))?;
            }
            Event::Sample { elapsed, frame } => {
                if let Some(sample) = Sample::decode(plan.summary.header.channels, frame) {
                    let mut record = Record::new(at(elapsed)?);
                    if let Some(bpm) = sample.heart_rate {
                        record = record.heart_rate(bpm);
                    }
                    let position = sample.position.and_then(|(lat, lon)| {
                        fit_encoder::Position::from_degrees(
                            f64::from(lat) / 1e7,
                            f64::from(lon) / 1e7,
                        )
                    });
                    if let (Some(position), Some(here)) = (position, sample.position) {
                        let step = last_position.map_or(0.0, |from| metres_between(from, here));
                        record = record.position(position).distance_advanced_meters(step);
                        last_position = Some(here);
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
                    if sample.heart_rate.is_some()
                        || position.is_some()
                        || rower != Rower::default()
                    {
                        w.record(&record)?;
                    }
                }
            }
            Event::Pause(t) => w.pause(at(t)?)?,
            Event::Resume(t) => w.resume(at(t)?)?,
            Event::Lap(t) => w.lap(at(t)?)?,
            Event::ClockStep { .. } => {}
            Event::End { elapsed, .. } => w.end(at(elapsed)?)?,
        }
        Ok(())
    })?;
    found.map(|_| ()).ok_or(RenderError::NotFound)
}

/// The FIT file's length for activity `id`, to announce before sending it. Only for an
/// activity not being recorded ([`Summary::recording`]): one that is grows between this and
/// [`write_fit`], and only the length [`Sink::begin`] is given is the file's.
///
/// # Errors
///
/// See [`RenderError`].
pub fn fit_size<F: Flash>(f: &mut F, id: u32, o: &FitOptions<'_>) -> Result<u32, RenderError> {
    let plan = plan(f, id, o)?;
    let device = device(&o.creator);
    fit_encoder::size(plan.options, |w| emit(f, &plan, &device, w))
}

/// Writes activity `id` to `sink` as a FIT file, header first and CRC last, reading the log
/// twice and never seeking. The sink is told the length first ([`Sink::begin`]).
///
/// Render a stopped activity, one not [`Summary::recording`]: its file is then the same
/// every time, so it can be sized with [`fit_size`] beforehand and marked archived
/// ([`crate::Log::mark_archived_at`]) once it has been sent whole. Both passes run in this call,
/// which holds the flash.
///
/// # Errors
///
/// The sink's, or a [`RenderError`].
pub fn write_fit<F: Flash, S: Sink>(
    f: &mut F,
    id: u32,
    o: &FitOptions<'_>,
    sink: S,
) -> Result<S, WriteError<S::Error, RenderError>> {
    let plan = plan(f, id, o).map_err(WriteError::Source)?;
    let device = device(&o.creator);
    fit_encoder::write(sink, plan.options, |w| emit(f, &plan, &device, w))
}

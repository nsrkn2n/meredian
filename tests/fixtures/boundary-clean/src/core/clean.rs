//! FIXTURE: a plausible, legal core file. Never compiled.
//!
//! There is not one banned token on this page - not even in a comment. It is the
//! positive control for `boundary-clean`: a tree the gate must pass because there is
//! genuinely nothing to find, as distinct from `comment-only`, which it passes because
//! everything it names is prose.

use chrono::{DateTime, NaiveDate, Utc};
use sunrise::{Coordinates, SolarDay, SolarEvent};

/// Where we are, as plain data. Core is handed this; it never discovers it.
pub struct Location {
    pub lat: f64,
    pub lon: f64,
}

/// Sunrise and sunset for one date at one place, or the categorical polar answer.
///
/// A typed result, never a bare `f64`: above the polar circles the underlying
/// computation is NaN, and a NaN that can silently become a comparison result is how a
/// "the fade never started" bug reaches production as a mystery.
pub enum SunTimes {
    Crossing { rise: DateTime<Utc>, set: DateTime<Utc> },
    PolarDay,
    PolarNight,
}

pub fn sun_times(loc: &Location, date: NaiveDate) -> Option<SunTimes> {
    let day = SolarDay::new(Coordinates::new(loc.lat, loc.lon), date);
    match (day.event_time(SolarEvent::Sunrise), day.event_time(SolarEvent::Sunset)) {
        (Some(rise), Some(set)) => Some(SunTimes::Crossing { rise, set }),
        _ => Some(SunTimes::PolarNight),
    }
}

/// The day-night phase, as an enum. `chrono` types are DOMAIN VALUES here: they are how
/// a civil instant is carried, not how core reads a clock.
pub fn is_night(times: &SunTimes, at: DateTime<Utc>) -> bool {
    match times {
        SunTimes::Crossing { rise, set } => at < *rise || at >= *set,
        SunTimes::PolarNight => true,
        SunTimes::PolarDay => false,
    }
}

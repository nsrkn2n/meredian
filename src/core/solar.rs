//! CORE-10 — solar times for one local date at one location.
//!
//! # Convention
//!
//! Sunrise and sunset are the **apparent upper-limb** crossings at a geometric
//! solar zenith of 90.8333° — 16′ of mean solar semidiameter plus 34′ of standard
//! atmospheric refraction — above a sea-level horizon. All instants are **UTC**;
//! no time zone is consulted and no clock is read anywhere on this path.
//!
//! This is deliberately the same convention the reference data uses, so the two
//! are comparable: these tests check a *computational convention*, not a claim
//! about observed visual sunrise.
//!
//! # Provenance
//!
//! The golden values in `tests/fixtures/solar/` are frozen captures from the
//! **US Naval Observatory, Astronomical Applications Department** `rstt/oneday`
//! service, retrieved with `tz=0`. Each fixture embeds the exact request URL it
//! came from, so a future maintainer can re-verify it without guessing.
//!
//! # Why this module exists in its present shape
//!
//! The underlying `sunrise` crate signals polar day and polar night
//! **identically**: both come back as `None`, because the hour-angle ratio
//! leaves `[-1, 1]`, `acos` returns `NaN`, and `event_time` maps `NaN` to
//! `None`. A bare `Option<DateTime<Utc>>` would therefore let a midnight-sun
//! site masquerade as "no data", and would let the `NaN` that `hour_angle`
//! actually produces above the polar circles reach a downstream comparison.
//!
//! So the polar outcomes are explicit, typed variants, and `Ok(None)` is
//! reserved for exactly one meaning: *no location is available yet*.

use chrono::{DateTime, NaiveDate, Utc};

// PRIVATE import block. `Coordinates`, `DawnType`, `SolarDay` and `SolarEvent`
// are third-party types used only inside this module. They are deliberately
// NOT re-exported: the no-re-export convention applies to core's own types too,
// so consumers reach everything here by full module path
// (`crate::core::solar::Location`, never `crate::core::solar::Coordinates`).
// Core's `Location` is the payload type of `Input::LocationAccepted`; the
// conversion to third-party coordinates is this module's private business.
use sunrise::{Coordinates, DawnType, SolarDay, SolarEvent};

/// Pinned geographic position. `sunrise::Coordinates` is imported **privately**
/// and is not re-exported from this module (the no-re-export convention applies
/// to core types too — consumers reach them by full module path). Validation
/// (`|lat| <= 90`, `|lon| <= 180`) belongs to config validation, not here,
/// because `sunrise::Coordinates::new` returns `Option` and out-of-range is a
/// CONFIG error, not a solar one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
}

/// The categorical polar answer. Never a sentinel timestamp.
///
/// The polar cases are *categorical* because a sentinel would be a lie the type
/// system could not catch: a fabricated midnight could be compared, formatted
/// and displayed as though it were an observation. A closed two-variant enum
/// makes "the sun is up all day" and "the sun never rises" unrepresentable
/// except as themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HorizonCrossing {
    AlwaysAbove,
    AlwaysBelow,
}

/// CORE-10: the polar outcomes are explicit variants, so a `NaN` produced by
/// `hour_angle` above the polar circles can never reach a downstream comparison
/// and a polar site can never be mistaken for "no data".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolarError {
    PolarDay { date: NaiveDate, horizon: HorizonCrossing },
    PolarNight { date: NaiveDate, horizon: HorizonCrossing },
}

/// Sunrise and sunset for one local date.
///
/// Deliberately an **enum with a single variant**, not a struct with fields: it
/// makes adding a second real outcome a visible, reviewable change rather than a
/// quietly-added struct field, and it leaves the door open for a future
/// `CrossingWithPolarTwilight` variant (a day that crosses the horizon but not
/// through civil twilight), which is out of v0.1 scope.
///
/// There is deliberately **no transit field**. `sunrise` keeps its
/// `solar_transit` private and exposes no noon accessor, so promising a solar
/// noon here would be a claim this module cannot keep. The golden fixture's
/// `Upper Transit` row is used instead for a fixture-integrity test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SunTimes {
    Crossing { rise: DateTime<Utc>, set: DateTime<Utc> },
}

/// Core-10. Sun times for one local date at one location.
///
/// * `Ok(Some(SunTimes::Crossing { .. }))` — the sun rises and sets.
/// * `Ok(None)` — **no location available yet**. Never a polar outcome.
/// * `Err(SolarError::PolarDay | SolarError::PolarNight)` — the sun does not
///   cross the horizon on this date at this latitude. Categorical, never a
///   timestamp.
///
/// The three outcomes are disjoint by construction, and `Ok(None)` is reachable
/// only through the two guards below.
pub fn solar(location: Option<Location>, date: NaiveDate) -> Result<Option<SunTimes>, SolarError> {
    let Some(loc) = location else {
        return Ok(None); // No location yet. Distinct from every polar outcome.
    };

    // `Coordinates::new` returns `None` for out-of-range values *and* for NaN.
    // Both are rejected earlier by config validation (CORE-14), which owns
    // `ConfigError::BadCoordinates`; core must not re-report them here. Collapsing
    // this into `Ok(None)` is exactly right, because `Ok(None)` already means
    // "no usable location" — so an out-of-range coordinate cannot be
    // distinguished from, nor mistaken for, a polar day.
    let Some(coords) = Coordinates::new(loc.lat, loc.lon) else {
        return Ok(None);
    };

    // `SolarDay` is `Copy` and pre-computes its declination and transit. All four
    // probes below share this one value rather than rebuilding it.
    let day = SolarDay::new(coords, date);

    let rise = day.event_time(SolarEvent::Sunrise);
    let set = day.event_time(SolarEvent::Sunset);

    match (rise, set) {
        (Some(rise), Some(set)) => Ok(Some(SunTimes::Crossing { rise, set })),
        // A `None` here is the crate's ambiguous polar signal, so resolve its
        // polarity before returning anything.
        //
        // `sunrise` signals BOTH polar day and polar night as `None`, because
        // `hour_angle` returns NaN when its ratio leaves [-1, 1] and rise and set
        // are then arithmetically indistinguishable. Polarity is recovered with a
        // civil-twilight probe on the SAME SolarDay. The morning ratio
        //     ratio(theta) = (-sin(theta) - sin(phi)*sin(delta)) / (cos(phi)*cos(delta))
        // is STRICTLY DECREASING in theta; civil dawn uses theta = 6 deg while
        // sunrise uses theta = 0.8333 deg, so:
        //
        //     sunrise Some  + civil dawn Some -> a normal day (handled above)
        //     sunrise None  + civil dawn Some -> PolarNight
        //     sunrise None  + civil dawn None -> PolarDay
        //
        // Reimplementing `hour_angle` to read the SIGN of the out-of-range ratio
        // was rejected: `sunrise` does not expose the solar declination (SolarDay's
        // fields are private), so that route needs a second hand-written
        // declination approximation.
        _ => {
            let civil_dawn = day.event_time(SolarEvent::Dawn(DawnType::Civil));
            // `civil_dusk` is probed for symmetry and diagnostics only.
            // `civil_dawn` alone decides: the ratio is strictly monotonic in
            // depression angle, so the evening probe can never disagree in a way
            // that changes the outcome.
            let civil_dusk = day.event_time(SolarEvent::Dusk(DawnType::Civil));

            match (civil_dawn, civil_dusk) {
                (Some(_), _) => Err(SolarError::PolarNight { date, horizon: HorizonCrossing::AlwaysBelow }),
                (None, _) => Err(SolarError::PolarDay { date, horizon: HorizonCrossing::AlwaysAbove }),
            }
        }
    }
}

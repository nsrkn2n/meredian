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

// ===========================================================================
// The golden suite.
//
// The module MUST be named `golden`: the roadmap's phase exit gate runs
// `cargo test -p meredian --lib core::solar::golden`, which is a *library*
// test-path filter and therefore cannot reach anything in `tests/*.rs`. These
// tests are inline for that reason alone.
//
// Every fixture is embedded with `include_str!`, which resolves at COMPILE
// time. There is no runtime file read, no environment variable, no socket and
// no clock anywhere in this module. The suite is offline by construction, not
// by configuration.
// ===========================================================================

#[cfg(test)]
mod golden {
    use super::*;
    use serde::Deserialize;

    // -----------------------------------------------------------------------
    // Fixture DTOs.
    //
    // None of these carry `deny_unknown_fields`: the response's `data` object
    // has far more fields than this module reads (12 in the frozen captures),
    // and a strict DTO would reject the very reference data it exists to check.
    // -----------------------------------------------------------------------

    #[derive(Debug, Deserialize)]
    struct Fixture {
        /// Kept so a future maintainer can re-verify the capture without
        /// reconstructing the query. Never used for I/O.
        request_url: String,
        tolerance_seconds: i64,
        /// The coordinates the frozen request was actually made with. Asserted
        /// against the test's own coordinates so the golden's inputs cannot
        /// silently drift away from the inputs it is checking.
        expected_latitude: f64,
        expected_longitude: f64,
        raw_response: Response,
    }

    #[derive(Debug, Deserialize)]
    struct Response {
        properties: Props,
    }

    #[derive(Debug, Deserialize)]
    struct Props {
        data: Data,
    }

    #[derive(Debug, Deserialize)]
    struct Data {
        /// `sundata` ONLY. The response also carries `moondata`, which has its
        /// own `Rise` / `Set` / `Upper Transit` rows — reading it would silently
        /// assert the *moon's* times against the sun's fixtures.
        sundata: Vec<Sundatum>,
    }

    #[derive(Debug, Deserialize)]
    struct Sundatum {
        phen: String,
        /// `None` for the categorical polar rows. That `None` IS the polar
        /// answer, which is why the polar assertions check it.
        time: Option<String>,
    }

    /// USNO emits "HH:MM" at minute resolution. Each expected time therefore
    /// denotes a 60 s window, which is why comparison uses a 120 s absolute
    /// tolerance: 60 s of minute truncation plus the residual drift between
    /// two different implementations of the same convention.
    fn hhmm_utc(date: NaiveDate, hhmm: &str) -> DateTime<Utc> {
        let (h, m) = hhmm
            .split_once(':')
            .unwrap_or_else(|| panic!("USNO emits HH:MM, fixture has {hhmm:?}"));
        let h: u32 = h.parse().unwrap_or_else(|_| panic!("bad hour in {hhmm:?}"));
        let m: u32 = m.parse().unwrap_or_else(|_| panic!("bad minute in {hhmm:?}"));
        date.and_hms_opt(h, m, 0)
            .unwrap_or_else(|| panic!("{hhmm:?} is not a valid time on {date}"))
            .and_utc()
    }

    /// `sundata` ONLY — `moondata` also has "Rise"/"Set".
    fn sundatum<'a>(d: &'a Data, phen: &str) -> Option<&'a Sundatum> {
        d.sundata.iter().find(|s| s.phen == phen)
    }

    /// Pull `lat,lon` back out of a recorded request URL's `coords=` parameter.
    ///
    /// The fixtures record the exact query they were captured from, so that is
    /// the authority on what was actually asked. Recovering the coordinates from
    /// it numerically (rather than string-matching them) lets `golden_solar`
    /// prove the URL and the pinned coordinates agree, which closes a real gap:
    /// otherwise nothing would stop `expected_latitude` from being edited to a
    /// value the recorded request never used.
    fn coords_from_request_url(url: &str) -> Option<(f64, f64)> {
        let (_, rest) = url.split_once("coords=")?;
        // The coordinates are followed by another parameter (`&tz=0`), so the
        // pair has to be cut at the `&` before it can be split on the comma.
        let pair = rest.split('&').next()?;
        let (lat, lon) = pair.split_once(',')?;
        Some((lat.parse().ok()?, lon.parse().ok()?))
    }

    // -----------------------------------------------------------------------
    // The three golden cases.
    //
    // 1 January has no European DST transition, so local == UTC for the London
    // row and no timezone conversion belongs in this layer at all. Every
    // expected instant below is therefore a plain UTC wall clock read.
    // -----------------------------------------------------------------------

    #[test_case::test_case("mid_latitude_london", 2025, 1, 1, 51.5074, -0.1278)]
    #[test_case::test_case("polar_night_tromso", 2025, 12, 21, 69.65, 18.96)]
    // Reine is at 67.93 N, only ~2.07 degrees inside the Arctic Circle.
    // Near-boundary polar sites can flip between 'crossing' and 'no crossing'
    // under a small convention change, and this fixture tolerates exactly that
    // -- but it must NEVER be allowed to produce a bogus timestamp. That is why
    // the assertion below is categorical (`Err(PolarDay)`) rather than a
    // tolerance comparison: a crossing result would not match `Err(PolarDay)`,
    // and vice versa, so no fabricated instant can satisfy it either way.
    #[test_case::test_case("polar_day_reine", 2025, 6, 21, 67.93, 13.09)]
    fn golden_solar(id: &str, y: i32, mo: u32, d: u32, lat: f64, lon: f64) {
        // Embed at COMPILE time. No network, no env var, no runtime file read.
        let text = match id {
            "mid_latitude_london" => include_str!("../../tests/fixtures/solar/mid_latitude_london.json"),
            "polar_night_tromso" => include_str!("../../tests/fixtures/solar/polar_night_tromso.json"),
            "polar_day_reine" => include_str!("../../tests/fixtures/solar/polar_day_reine.json"),
            other => panic!("{other}: no embedded fixture for this id"),
        };
        let fx: Fixture = serde_json::from_str(text).expect("fixture parses");

        // Guard against the fixture's own inputs drifting from the test's: a
        // golden verified at the wrong coordinates is not a golden at all.
        assert_eq!(
            (fx.expected_latitude, fx.expected_longitude),
            (lat, lon),
            "{id}: pinned coordinates drifted from the frozen USNO request"
        );
        // ...and against the two halves of the fixture disagreeing with each
        // other: the recorded query must ask for the coordinates it pins.
        assert_eq!(
            coords_from_request_url(&fx.request_url),
            Some((lat, lon)),
            "{id}: recorded request_url does not ask for the pinned coordinates"
        );

        let tol = fx.tolerance_seconds; // 120
        let date = NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap_or_else(|| panic!("{id}: case date {y}-{mo}-{d} is not a valid date"));
        let result = solar(Some(Location { lat, lon }), date);

        match (id, result) {
            ("mid_latitude_london", Ok(Some(SunTimes::Crossing { rise, set }))) => {
                let data = &fx.raw_response.properties.data;
                let exp_rise = hhmm_utc(
                    date,
                    sundatum(data, "Rise")
                        .and_then(|s| s.time.as_deref())
                        .unwrap_or_else(|| panic!("London fixture has no Rise")),
                );
                let exp_set = hhmm_utc(
                    date,
                    sundatum(data, "Set")
                        .and_then(|s| s.time.as_deref())
                        .unwrap_or_else(|| panic!("London fixture has no Set")),
                );
                assert!(
                    (rise - exp_rise).num_seconds().abs() <= tol,
                    "sunrise {rise} vs USNO {exp_rise} exceeds {tol}s"
                );
                assert!(
                    (set - exp_set).num_seconds().abs() <= tol,
                    "sunset  {set} vs USNO {exp_set} exceeds {tol}s"
                );
                // Sunset precedes sunrise outside the polar cases => bug. The
                // Tromso fixture's own note calls this out: sunrise > sunset
                // outside the polar cases is itself a defect, not a tolerance
                // question, so it is asserted rather than documented.
                assert!(rise < set, "sunrise {rise} must precede sunset {set} on {date}");
            }

            ("polar_night_tromso", Err(SolarError::PolarNight { horizon, .. })) => {
                assert_eq!(
                    horizon,
                    HorizonCrossing::AlwaysBelow,
                    "polar night must carry the AlwaysBelow horizon crossing"
                );
                let data = &fx.raw_response.properties.data;
                let categorical = sundatum(data, "Object continuously below the Horizon")
                    .unwrap_or_else(|| {
                        panic!("fixture no longer encodes the categorical polar-night answer")
                    });
                assert_eq!(
                    categorical.time, None,
                    "fixture no longer encodes the categorical polar-night answer"
                );
            }

            ("polar_day_reine", Err(SolarError::PolarDay { horizon, .. })) => {
                assert_eq!(
                    horizon,
                    HorizonCrossing::AlwaysAbove,
                    "polar day must carry the AlwaysAbove horizon crossing"
                );
                let data = &fx.raw_response.properties.data;
                let categorical = sundatum(data, "Object continuously above the Horizon")
                    .unwrap_or_else(|| {
                        panic!("fixture no longer encodes the categorical polar-day answer")
                    });
                assert_eq!(
                    categorical.time, None,
                    "fixture no longer encodes the categorical polar-day answer"
                );
            }

            // The catch-all is LOAD-BEARING, not defensive padding. It is what
            // guarantees `Ok(None)` is unreachable for a polar site: an
            // `Ok(None)` matches neither polar arm above and therefore fails
            // HERE. Without it, silently returning `Ok(None)` for a polar date
            // -- the exact failure CORE-10 exists to prevent -- would pass.
            (other, r) => panic!("{other}: unexpected solar() outcome {r:?}"),
        }
    }

    /// Real value from frozen data, and the only use of the `Upper Transit` row.
    ///
    /// `sunrise` exposes no transit or noon accessor (`solar_transit` is
    /// private), which is why `SunTimes` deliberately promises no transit. The
    /// transit row is therefore spent here, where it does real work: proving the
    /// frozen rise/set pair is internally self-consistent — transit sits exactly
    /// midway — so the London golden is checking a coherent pair rather than two
    /// independently plausible timestamps.
    #[test]
    fn london_fixture_is_internally_consistent() {
        let text = include_str!("../../tests/fixtures/solar/mid_latitude_london.json");
        let fx: Fixture = serde_json::from_str(text).expect("fixture parses");
        let date = NaiveDate::from_ymd_opt(2025, 1, 1).expect("2025-01-01 is a valid date");
        let data = &fx.raw_response.properties.data;

        let at = |phen: &str| {
            hhmm_utc(
                date,
                sundatum(data, phen)
                    .and_then(|s| s.time.as_deref())
                    .unwrap_or_else(|| panic!("London fixture has no {phen:?}")),
            )
        };
        let (rise, transit, set) = (at("Rise"), at("Upper Transit"), at("Set"));

        // 12:04 - 08:06 == 3h58m and 16:02 - 12:04 == 3h58m.
        assert_eq!(
            transit - rise,
            set - transit,
            "transit {transit} is not midway between rise {rise} and set {set}"
        );
    }

    /// `Ok(None)` means "no location available yet", and nothing else.
    ///
    /// Asserted directly rather than implied, because this is the one `Ok(None)`
    /// that is legitimate. If core ever collapsed a polar outcome into it, this
    /// is the assertion that would still pass -- which is exactly why the polar
    /// cases get their own explicit test below.
    #[test]
    fn no_location_is_ok_none_not_an_error() {
        let date = NaiveDate::from_ymd_opt(2025, 6, 21).expect("2025-06-21 is a valid date");
        assert_eq!(solar(None, date), Ok(None), "no location must be Ok(None)");
    }

    /// The CORE-10 typing guarantee, asserted directly.
    ///
    /// `golden_solar`'s catch-all already fails an `Ok(None)` for these two
    /// dates, but only as a side effect of pattern matching. This test states
    /// the invariant on its own terms: for a polar site, the result is an `Err`,
    /// never `Ok(None)` and never a timestamp.
    #[test]
    fn ok_none_is_unreachable_for_the_polar_cases() {
        for (name, lat, lon, y, mo, d) in [
            ("polar_night_tromso", 69.65f64, 18.96f64, 2025i32, 12u32, 21u32),
            ("polar_day_reine", 67.93f64, 13.09f64, 2025, 6, 21),
        ] {
            let date = NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap_or_else(|| panic!("{name}: case date is not valid"));
            match solar(Some(Location { lat, lon }), date) {
                Err(_) => {} // the only acceptable polar outcome
                Ok(None) => panic!(
                    "{name}: polar site returned Ok(None) -- indistinguishable from 'no location'"
                ),
                Ok(Some(t)) => panic!("{name}: polar site returned a timestamp {t:?}"),
            }
        }
    }
}

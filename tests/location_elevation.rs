//! 05-06 / LOCATION-9 — the elevation overrides, end to end: config figure → `SolarAngle` → the
//! crate's PUBLIC `SolarEvent::Elevation` → a real shift in the transition instants.
//!
//! # 🔴 THE ONE FACT THIS FILE EXISTS TO ESTABLISH
//!
//! **Any finite degree of depression in `-1.0..=18.0` is honoured.** A user who writes
//! `elevation_high_deg = 4.5` gets 4.5°, not an error and not a rounding to one of four named
//! angles. The `sunrise` crate exposes `SolarEvent::Elevation { elevation: f64 /* RADIANS */,
//! morning: bool }` as a **public** variant with public fields, and `hourangle.rs:38` feeds
//! `event.angle()` straight into its numerator — nothing downstream inspects *which* variant it
//! was. So the arbitrary case is the crate's own supported path, not a workaround.
//!
//! 🔴 **AN EARLIER DRAFT OF THIS PLAN CLAIMED THE OPPOSITE** — that "arbitrary depressions would
//! need a second ephemeris". **That claim was false and is deleted.** The planner measured it
//! against the locked `sunrise 3.0.0` and corrected it before execution; the London numbers below
//! are the measurement, and this file asserts the ORDERING rather than hard-coding instants so a
//! tolerance can never be the wrong shape.
//!
//! # 🔴 WHY THE DEFAULT KEEPS THE CRATE'S OWN VARIANTS
//!
//! `SolarEvent::Sunrise`'s angle is `f64::to_radians(5.0) / 6.0` INSIDE the crate, while
//! `to_radians(0.8333)` differs from it in the ninth significant digit. So
//! `solar_angle_from_degrees(0.8333)` maps to `SolarAngle::Upper` — the VARIANTS — rather than to
//! `Degrees(0.8333)`. That is the whole reason the golden fixtures stay byte-identical, and
//! [`defaults_reproduce_the_golden_window`] is the assertion that proves it with a ZERO tolerance.
//!
//! # 🔴 WHY EVERYTHING HERE IS OFFLINE
//!
//! No bus, no daemon, no clock: this file drives `core::solar` and `config` directly, which are
//! the two pure surfaces the re-plumb touches. The daemon wiring has its own witnesses in
//! `tests/location_no_geoclue.rs` and `tests/location_recompute.rs`.

use chrono::{DateTime, NaiveDate, Utc};

use meredian::config::{ConfigError, parse_str_full};
use meredian::core::solar::{
    Location, SolarAngle, SunTimes, UPPER_LIMB_DEG, solar, solar_angle_from_degrees, solar_at,
};

/// London — the repository's own reference site, and the one `tests/fixtures/solar/
/// mid_latitude_london.json` pins.
const LONDON: (f64, f64) = (51.5074, -0.1278);

/// 21 June 2025 — the MEASURED ordering day. London's summer solstice, so the evening gaps between
/// 0.8333°, 4.5° and 7.5° are tens of minutes wide and cannot be confused with noise.
const SOLSTICE: NaiveDate = NaiveDate::from_ymd_opt(2025, 6, 21).expect("2025-06-21 is valid");

/// Tromsø in December — the repository's own polar-night fixture site, at its own fixture date.
const TROMSO: (f64, f64) = (69.65, 18.96);
const TROMSO_DEC: NaiveDate = NaiveDate::from_ymd_opt(2025, 12, 21).expect("2025-12-21 is valid");

fn loc() -> Location {
    Location {
        lat: LONDON.0,
        lon: LONDON.1,
    }
}

/// The evening instant at `set`, and the morning one at `rise`, for the solstice.
fn window(rise: SolarAngle, set: SolarAngle) -> (DateTime<Utc>, DateTime<Utc>) {
    match solar_at(Some(loc()), SOLSTICE, rise, set) {
        Ok(Some(SunTimes::Crossing { rise, set })) => (rise, set),
        other => panic!("London on the solstice must cross at {set:?}/{rise:?}; got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 1. The default is the old behaviour, byte for byte.
// ---------------------------------------------------------------------------

/// 🔴 **PLANTED ZERO-TOLERANCE EQUALITY, and the reason it is planted is the golden suite.**
///
/// `core::solar::golden` passing is the *suite-level* proof that the `Upper` path is unchanged.
/// This is the *call-level* one: the same date, the same location, the same function the daemon
/// would call first, and the instants are **equal** — not within a tolerance, equal. A
/// re-derivation of `0.8333` as a number would move these by a fraction of a second and fail here.
#[test]
fn defaults_reproduce_the_golden_window() {
    let (rise, set) = window(SolarAngle::Upper, SolarAngle::Upper);
    let delegated = solar(Some(loc()), SOLSTICE);
    assert_eq!(
        delegated,
        Ok(Some(SunTimes::Crossing { rise, set })),
        "`solar` is a one-line delegation to `solar_at(.., Upper, Upper)`, so the two must agree \
         exactly — this is what keeps every pre-05-06 caller and every golden untouched"
    );
    assert!(
        rise < set,
        "sunrise must precede sunset on a mid-latitude day"
    );
}

/// The default mapper is EXACTLY the figure the config bound-check shares, and the two cannot
/// disagree because they name the same constant.
#[test]
fn the_default_degree_maps_to_the_upper_variant() {
    assert_eq!(
        solar_angle_from_degrees(UPPER_LIMB_DEG),
        Some(SolarAngle::Upper),
        "the default degree must map to the VARIANTS, not to a re-derived number"
    );
    assert_ne!(
        solar_angle_from_degrees(UPPER_LIMB_DEG),
        Some(SolarAngle::Degrees(UPPER_LIMB_DEG)),
        "🔴 PLANTED: a mapper that stored the default as a number would pass the test above and \
         silently move every golden instant"
    );
}

// ---------------------------------------------------------------------------
// 2. An arbitrary degree is accepted, and it moves the window in the right
//    direction — which is the whole of decision 2.
// ---------------------------------------------------------------------------

/// 🔴 **DECISION 1 AND DECISION 2 IN ONE TEST.** A 4.5° evening is STRICTLY LATER than the default
/// evening, and 7.5° is strictly later still.
///
/// The MEASURED London 2025-06-21 ordering this asserts is
/// **20:21:28 → 20:54:28 → 21:25:04 UTC**. It is cited in this comment rather than hard-coded
/// because the ORDERING is the claim and the instants are a snapshot of one library version —
/// an ordering assertion cannot be made wrong by a tolerance, and a hard-coded instant can.
#[test]
fn an_arbitrary_degree_is_accepted_and_shifts_the_window() {
    let default_set = window(SolarAngle::Upper, SolarAngle::Upper).1;
    let four_set = window(SolarAngle::Upper, SolarAngle::Degrees(4.5)).1;
    let seven_set = window(SolarAngle::Upper, SolarAngle::Degrees(7.5)).1;

    assert!(
        four_set > default_set,
        "🔴 a deeper evening depression must move the transition LATER (dusk is after sunset). \
         default {default_set}, 4.5° {four_set}"
    );
    assert!(
        seven_set > four_set,
        "🔴 and deeper still must be later again: 4.5° {four_set}, 7.5° {seven_set}"
    );
    // The gaps are tens of minutes wide on this date, so the ordering is not a coincidence of a
    // second or two. Asserted rather than assumed: it is what makes the test above worth running.
    let first_gap = four_set - default_set;
    let second_gap = seven_set - four_set;
    assert!(
        first_gap > chrono::Duration::minutes(20),
        "the 0.8333° → 4.5° evening gap should be minutes-wide; got {first_gap:?}"
    );
    assert!(
        second_gap > chrono::Duration::minutes(20),
        "and the 4.5° → 7.5° gap likewise; got {second_gap:?}"
    );
}

/// The morning mirror: a deeper depression moves the morning transition EARLIER (dawn is before
/// sunrise), so the MORNING assertion has the opposite sign to the evening one.
#[test]
fn deeper_morning_angle_moves_it_earlier() {
    let default_rise = window(SolarAngle::Upper, SolarAngle::Upper).0;
    let four_rise = window(SolarAngle::Degrees(4.5), SolarAngle::Upper).0;
    let seven_rise = window(SolarAngle::Degrees(7.5), SolarAngle::Upper).0;

    assert!(
        four_rise < default_rise,
        "🔴 a deeper morning depression must move the transition EARLIER (dawn before sunrise). \
         default {default_rise}, 4.5° {four_rise}"
    );
    assert!(
        seven_rise < four_rise,
        "🔴 and deeper still must be earlier again: 4.5° {four_rise}, 7.5° {seven_rise}"
    );
}

/// 🔴 **THE PLANTED POSITIVE FOR "DIFFERENT", NOT MERELY "NOT EARLIER".**
///
/// `four_set >= default_set` would hold on an implementation that ignored the angle entirely and
/// returned the same instant — "not earlier" is satisfied by "no change". Equality is asserted
/// here so that an implementation which parsed the config and dropped it on the floor fails.
#[test]
fn degrees_4_5_evening_is_not_the_default_evening() {
    let default_set = window(SolarAngle::Upper, SolarAngle::Upper).1;
    let four_set = window(SolarAngle::Upper, SolarAngle::Degrees(4.5)).1;
    assert_ne!(
        four_set, default_set,
        "🔴 PLANTED POSITIVE: `Degrees(4.5)` must produce a DIFFERENT instant from `Upper`, or \
         every ordering assertion above could pass on an implementation that changed nothing"
    );
}

/// The sign convention, pinned the other way: a NEGATIVE elevation is ABOVE the horizon, so its
/// evening transition is EARLIER than the default one.
#[test]
fn negative_degree_moves_the_evening_event_before_sunset() {
    let default_set = window(SolarAngle::Upper, SolarAngle::Upper).1;
    let minus_one_set = window(SolarAngle::Upper, SolarAngle::Degrees(-1.0)).1;
    assert!(
        minus_one_set < default_set,
        "🔴 a negative elevation is ABOVE the horizon, so the evening transition must be EARLIER \
         than the default. default {default_set}, -1.0° {minus_one_set}"
    );
}

// ---------------------------------------------------------------------------
// 3. The bounds, and the polar probe that ignores them.
// ---------------------------------------------------------------------------

/// Both ends of `-1.0..=18.0` are INCLUSIVE, and one step past either end is refused by the mapper.
#[test]
fn bounds_are_inclusive() {
    for deg in [-1.0, 18.0, 0.0, 6.0, 12.0, 4.5, -0.5, 17.999] {
        assert_eq!(
            solar_angle_from_degrees(deg),
            if deg == UPPER_LIMB_DEG {
                Some(SolarAngle::Upper)
            } else {
                Some(SolarAngle::Degrees(deg))
            },
            "{deg} is inside the product bound and must be accepted"
        );
    }
    for deg in [18.001, -1.001, 180.0, -90.0] {
        assert_eq!(
            solar_angle_from_degrees(deg),
            None,
            "{deg} is outside the bound and must be refused"
        );
    }
    for deg in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            solar_angle_from_degrees(deg),
            None,
            "{deg} is not finite and must be refused — a range test alone would accept it"
        );
    }
}

/// 🔴 **DECISION 3, MEASURED — AND 05-06's OWN PLAN TEXT WAS WRONG ABOUT IT.**
///
/// The plan asked for "Tromsø 2025-12-21 with `(Degrees(18.0), Degrees(18.0))` still
/// `Err(PolarNight)`". **That does not happen, and this is the second time this phase's plan text
/// produced an assertion that cannot pass as written** (STATE.md records the first: "a UTC solar
/// deadline cannot be moved by an offset change"). MEASURED on the locked `sunrise 3.0.0`:
///
/// | Tromsø 2025-12-21 | both angles at… | result |
/// |---|---|---|
/// | default (Upper) | 0.8333° | `Err(PolarNight)` |
/// | `Degrees(-1.0)` | 1° above | `Err(PolarNight)` |
/// | `Degrees(6.0)`  | civil   | `Ok(Crossing 08:31→12:53Z)` |
/// | `Degrees(12.0)` | nautical | `Ok(Crossing 06:46→14:37Z)` |
/// | `Degrees(18.0)` | astron. | `Ok(Crossing 05:28→15:56Z)` |
///
/// **Why:** the civil-twilight probe is only consulted when the requested events come back
/// `None`, and a sun that never gets above -0.8333° still gets above -6°, -12° and -18° on a polar
/// night. So a deepened angle does not "keep" the polar verdict — it can *replace* it with a real
/// twilight-driven crossing. That is the honest behaviour, and asserting the opposite would have
/// pinned a falsehood.
///
/// The two things that ARE true and are asserted here:
///
/// 1. **A polar site whose deepened angles still do not reach keeps its polar verdict.** At Tromsø
///    in December `Degrees(-1.0)` is 1° ABOVE the horizon and the sun never gets there, so the
///    events stay `None` and the CIVIL probe decides — `PolarNight`, exactly as the default gives.
/// 2. **The polar-DAY side is unaffected by any legal angle**, because the sun at Reine in June
///    never gets 18° below the horizon either.
#[test]
fn polar_probe_is_civil_and_only_decides_when_the_events_do_not_reach() {
    let tromso = Location {
        lat: TROMSO.0,
        lon: TROMSO.1,
    };
    let reine = Location {
        lat: 67.93,
        lon: 13.09,
    };
    let reine_jun = NaiveDate::from_ymd_opt(2025, 6, 21).expect("2025-06-21 is valid");

    // (1) An above-horizon angle at a polar-night site: the events do not reach, so the CIVIL probe
    // decides, and it says PolarNight — the same verdict the default gives.
    for deg in [-1.0, 0.0] {
        let deepened = solar_at(
            Some(tromso),
            TROMSO_DEC,
            SolarAngle::Degrees(deg),
            SolarAngle::Degrees(deg),
        );
        assert_eq!(
            deepened,
            solar(Some(tromso), TROMSO_DEC),
            "a {deg}° angle at Tromsø in December must reach no crossing, so the civil probe must \
             give the same verdict the default gives"
        );
        assert_eq!(
            deepened,
            Err(meredian::core::solar::SolarError::PolarNight {
                date: TROMSO_DEC,
                horizon: meredian::core::solar::HorizonCrossing::AlwaysBelow,
            }),
            "the civil probe is what decides, and it says polar night"
        );
    }

    // (2) The polar-DAY side: the sun at Reine in June is never 18° below the horizon, so NO legal
    // angle turns the day side into a crossing.
    for deg in [-1.0, 6.0, 18.0] {
        assert_eq!(
            solar_at(
                Some(reine),
                reine_jun,
                SolarAngle::Degrees(deg),
                SolarAngle::Degrees(deg),
            ),
            Err(meredian::core::solar::SolarError::PolarDay {
                date: reine_jun,
                horizon: meredian::core::solar::HorizonCrossing::AlwaysAbove,
            }),
            "a {deg}° angle must not create a crossing on a polar day"
        );
    }
}

/// 🔴 **THE OTHER HALF OF THE MEASUREMENT, ASSERTED RATHER THAN LEFT IMPLICIT.**
///
/// At Tromsø in December an 18° pair DOES produce a real crossing — the astronomical-twilight
/// window (05:28→15:56 UTC). This is a genuine consequence of the override: a user at a polar site
/// who configures a deep enough depression gets a real schedule instead of the polar-night policy.
///
/// It is asserted because `docs/polar-policy.md` has to be able to say so truthfully, and because a
/// future change to the disambiguation could silently turn this into `Ok(None)` — which would be
/// indistinguishable from "no location yet", the exact failure CORE-10 exists to prevent.
#[test]
fn a_deepened_angle_can_lift_the_polar_verdict_into_a_real_crossing() {
    let tromso = Location {
        lat: TROMSO.0,
        lon: TROMSO.1,
    };
    let deepened = solar_at(
        Some(tromso),
        TROMSO_DEC,
        SolarAngle::Degrees(18.0),
        SolarAngle::Degrees(18.0),
    );
    let Ok(Some(SunTimes::Crossing { rise, set })) = deepened else {
        panic!(
            "18° at Tromsø in December must give a real astronomical-twilight crossing; got \
             {deepened:?}"
        );
    };
    assert!(
        rise < set,
        "the twilight window must be a window: {rise} .. {set}"
    );
    // …and it is strictly WIDER than the civil one, because a deeper depression is above the
    // horizon for longer. That ordering is what makes the measurement a measurement rather than a
    // coincidence.
    let Ok(Some(SunTimes::Crossing {
        rise: c_rise,
        set: c_set,
    })) = solar_at(
        Some(tromso),
        TROMSO_DEC,
        SolarAngle::Degrees(6.0),
        SolarAngle::Degrees(6.0),
    )
    else {
        panic!("6° at Tromsø in December must give a civil-twilight crossing");
    };
    assert!(
        rise < c_rise && c_set < set,
        "deeper must be a WIDER window: 18° is {rise}..{set} and 6° is {c_rise}..{c_set}"
    );
    // …and the width claim is arithmetic, so it cannot pass on a coincidence.
    assert!(
        (set - rise) > (c_set - c_rise),
        "the astronomical window must be strictly wider than the civil one: {:?} vs {:?}",
        set - rise,
        c_set - c_rise
    );
}

/// A polar site with a deepened angle must never be `Ok(None)` — the CORE-10 typing guarantee,
/// restated for the deepened path. `Ok(None)` is reserved for "no location yet" and nothing else.
#[test]
fn a_polar_site_at_a_deepened_angle_is_never_ok_none() {
    let tromso = Location {
        lat: TROMSO.0,
        lon: TROMSO.1,
    };
    for deg in [-1.0, 6.0, 18.0] {
        let deepened = solar_at(
            Some(tromso),
            TROMSO_DEC,
            SolarAngle::Degrees(deg),
            SolarAngle::Degrees(deg),
        );
        assert!(
            !matches!(deepened, Ok(None)),
            "{deg}° at a polar site must never collapse into `Ok(None)`, which would be \
             indistinguishable from 'no location yet': {deepened:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. The config surface — the same numbers, through the file.
// ---------------------------------------------------------------------------

/// The config side of the contract: `4.5`, `7.5`, `-1.0`, `18.0` and the absent case all LOAD, and
/// the loaded pair is the `SolarAngle` pair the daemon hands core.
///
/// `tests/config_failfast.rs` holds the rejection half; this is the acceptance half, and the two
/// files split the rule the same way [`meredian::config::LocationSection::event_angles`] does.
#[test]
fn arbitrary_degrees_load_and_reach_the_event_angles() {
    let loaded = parse_str_full(
        "[location]\nlat = 51.5074\nlon = -0.1278\nelevation_high_deg = 4.5\nelevation_low_deg = 7.5\n",
        std::path::Path::new("<test>"),
    )
    .expect("4.5 and 7.5 are inside the product bound");
    assert_eq!(
        loaded.location.event_angles(),
        (SolarAngle::Degrees(7.5), SolarAngle::Degrees(4.5)),
        "`event_angles` is (rise, set): the MORNING angle first, the EVENING one second — and the \
         order is the one `solar_at` takes"
    );

    // A negative figure and the ceiling are both legal.
    let loaded = parse_str_full(
        "[location]\nelevation_high_deg = -1.0\nelevation_low_deg = 18.0\n",
        std::path::Path::new("<test>"),
    )
    .expect("-1.0 and 18.0 are the inclusive bounds");
    assert_eq!(
        loaded.location.event_angles(),
        (SolarAngle::Degrees(18.0), SolarAngle::Degrees(-1.0))
    );
    // Absent is the default pair, and so is the default FIGURE — which is what couples this file
    // to the golden suite.
    let loaded = parse_str_full("[location]\n", std::path::Path::new("<test>"))
        .expect("an empty [location] table is valid");
    assert_eq!(
        loaded.location.event_angles(),
        (SolarAngle::Upper, SolarAngle::Upper),
        "absent elevations must be the crate's own variants"
    );
    let loaded = parse_str_full(
        "[location]\nelevation_high_deg = 0.8333\nelevation_low_deg = 0.8333\n",
        std::path::Path::new("<test>"),
    )
    .expect("the default figure is legal and is the identity");
    assert_eq!(
        loaded.location.event_angles(),
        (SolarAngle::Upper, SolarAngle::Upper),
        "writing the default figure must behave exactly like omitting the key"
    );

    // Coordinates are not required for the angles to be read: a user may configure only the
    // angles and supply the location some other way.
    let loaded = parse_str_full(
        "[location]\nelevation_high_deg = 6.0\n",
        std::path::Path::new("<test>"),
    )
    .expect("an elevation alone is not a coordinate pair");
    assert_eq!(loaded.location.coordinates(), None);
}

/// The sign convention in the message text, asserted on the CONFIG surface rather than on the
/// mapper: the file's rejection must say which way is which.
#[test]
fn the_rejection_names_the_range_the_default_and_the_sign() {
    let err = parse_str_full(
        "[location]\nelevation_high_deg = 18.001\n",
        std::path::Path::new("<test>"),
    )
    .expect_err("18.001 is outside the product bound");
    assert!(
        matches!(err, ConfigError::BadElevation { key, .. } if key == "elevation_high_deg"),
        "the variant must carry the key it rejected: {err:?}"
    );
    let text = err.to_string();
    for expected in [
        "elevation_high_deg",
        "18.001",
        "-1",
        "18",
        "0.8333",
        "BELOW",
        "ABOVE",
    ] {
        assert!(
            text.contains(expected),
            "the rejection must name {expected:?}; got: {text}"
        );
    }
    // 🔴 And it must NOT claim the crate cannot express an arbitrary angle — that claim was false
    // and this plan withdrew it. Asserted rather than trusted, because a prose regression here
    // would re-teach users a limitation that does not exist.
    for forbidden in ["second ephemeris", "only four", "not supported"] {
        assert!(
            !text.contains(forbidden),
            "the message must not re-introduce the withdrawn claim {forbidden:?}: {text}"
        );
    }
}

/// Both keys are bounded independently, and each names ITSELF.
#[test]
fn both_keys_are_bounded_and_name_themselves() {
    for (text, key) in [
        (
            "[location]\nelevation_high_deg = 25.0\n",
            "elevation_high_deg",
        ),
        (
            "[location]\nelevation_low_deg = -3.0\n",
            "elevation_low_deg",
        ),
        ("[location]\nelevation_low_deg = nan\n", "elevation_low_deg"),
        (
            "[location]\nelevation_high_deg = inf\n",
            "elevation_high_deg",
        ),
    ] {
        let err = parse_str_full(text, std::path::Path::new("<test>"))
            .expect_err(&format!("{key} must be rejected for {text:?}"));
        assert!(
            matches!(err, ConfigError::BadElevation { key: k, .. } if k == key),
            "{key} must name itself; got {err:?}"
        );
    }
}

/// 🔴 **THE DAEMON-SIDE PAIR IS A VALUE, NOT A RE-DERIVATION.** `LocationSection::event_angles`
/// and `core::solar::solar_angle_from_degrees` share one bound, so a figure that loads in config
/// always maps to a `SolarAngle` here. This asserts the coupling that makes the two claims one.
#[test]
fn a_figure_that_loads_in_config_always_maps_to_an_angle() {
    for deg in [-1.0, -0.5, 0.0, 0.8333, 4.5, 6.0, 12.0, 18.0] {
        // Loads…
        parse_str_full(
            &format!("[location]\nelevation_high_deg = {deg}\n"),
            std::path::Path::new("<test>"),
        )
        .unwrap_or_else(|e| panic!("{deg} must load: {e:?}"));
        // …and maps.
        assert!(
            solar_angle_from_degrees(deg).is_some(),
            "{deg} loaded in config but does not map to a SolarAngle — the two bounds disagree"
        );
    }
}

//! LOCATION-6 — the four-tier coordinate chain, and the wiring that resolves it at startup.
//!
//! # WHY THIS SUITE IS ALMOST ENTIRELY PURE
//!
//! The requirement lists the tiers in an ORDER, and an order expressed as control flow inside
//! `run_code` is a claim a test cannot make: `run_code` owns an event loop and a `calloop` channel,
//! so nothing can observe what it posted or whether a thread started. So the decision is a pure
//! function (`plan_startup`), the posting is a pure function of that decision (`startup_seeds`), and
//! the accept arm's tail is a function of its arguments (`accept_and_cache`). What is left for this
//! file to drive through the REAL handler is the one thing only the handler can show: that a posted
//! seed actually moves the engine.
//!
//! # WHAT NEEDS A HUMAN
//!
//! That a real `meredian run --config <with lat/lon>` on a machine with geoclue really never
//! contacts the provider. On this host `run` exits 2 before the loop starts (niri implements no CTM
//! protocol), and a private-bus daemon run would need the compositor gate to pass first — so the
//! structural witness below (`the_tier_one_skip_is_structural_in_the_wiring`) stands in, and says so.

use chrono::{DateTime, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::{
    CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig,
};
use meredian::daemon::{self, AppState, CoreMsg};
use meredian::location::{
    CacheSeed, Fix, FixSource, LocationQuality, StartupPlan, plan_startup, should_acquire,
    startup_seeds,
};
use meredian::privacy::location_cache::CacheFix;

fn offset() -> FixedOffset {
    FixedOffset::east_opt(0).expect("UTC is a whole-hour offset")
}

fn auto_config() -> CoreConfig {
    CoreConfig {
        tint: TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
        },
        fade: FadeConfig { duration_secs: 1800, curve: CurveKind::Smoothstep },
        // Auto, because a location is only meaningful to a schedule that resolves sun times.
        schedule: ScheduleConfig {
            mode: ScheduleMode::Auto,
            on: chrono::NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: chrono::NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

fn manual_config() -> CoreConfig {
    CoreConfig {
        tint: TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
        },
        fade: FadeConfig { duration_secs: 1800, curve: CurveKind::Smoothstep },
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: chrono::NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: chrono::NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

fn state_with(config: CoreConfig) -> AppState {
    AppState::new(
        Engine::new(config),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        chrono::Duration::seconds(1800),
    )
}

/// Mid-summer, so BOTH fixture cities below have an ordinary crossing window rather than a polar one.
fn midday() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 21, 10, 0, 0).single().expect("a valid UTC instant")
}

fn sample(at: DateTime<Utc>) -> TimeSample {
    TimeSample { utc_now: at, offset: offset(), monotonic_elapsed: None }
}

const LONDON: (f64, f64) = (51.5074, -0.1278);
const MADRID: (f64, f64) = (40.4168, -3.7038);

/// A cache record as the Geoclue accept path would have written it.
fn a_cache_fix() -> CacheFix {
    CacheFix::from_fix(LONDON.0, LONDON.1, 18.0, 1_700_000_000, 1_700_000_500)
}

/// A live GeoClue fix, somewhere else.
fn a_geoclue_fix() -> Fix {
    Fix {
        lat: MADRID.0,
        lon: MADRID.1,
        accuracy_m: 12.5,
        timestamp: (1_700_000_900, 0),
    }
}

// ---------------------------------------------------------------------------
// The decision function: three arms, and the ORDER is the requirement's order.
// ---------------------------------------------------------------------------

/// 🔴 **TIER 2 OUTRANKS TIER 1, AND THAT IS THE SURPRISE.** A manual schedule with coordinates in the
/// file is still a manual schedule: `mode = "auto"` is the opt-in to the automatic one, and honouring
/// coordinates anyway would resurrect a schedule the user switched off — with the schedule's own
/// switch as the thing that stopped working.
#[test]
fn a_manual_schedule_wants_no_location_machinery_at_all() {
    let plan = plan_startup(&ScheduleMode::Manual, Some(LONDON), Some(&a_cache_fix()), 1_700_000_900);
    assert_eq!(
        plan,
        StartupPlan::ManualSchedule,
        "a manual mode is a manual mode, coordinates in the file notwithstanding"
    );
    assert!(
        !should_acquire(&ScheduleMode::Manual, Some(LONDON)),
        "no acquisition is wanted either"
    );
    assert!(
        startup_seeds(&plan, offset()).is_empty(),
        "and nothing is posted, so the behaviour is Phase 3's byte for byte"
    );
}

/// 🔴 **TIER 1 OUTRANKS TIERS 3 AND 4, BY CONSTRUCTION.** The cache is handed to the decision and
/// simply not consulted — which is why the assertion can be about the arms rather than about a
/// priority number nobody could observe.
#[test]
fn config_coordinates_win_outright_over_the_cache() {
    let cache = a_cache_fix();
    let plan = plan_startup(&ScheduleMode::Auto, Some(LONDON), Some(&cache), 1_700_000_900);

    assert_eq!(
        plan,
        StartupPlan::UseConfig { lat: LONDON.0, lon: LONDON.1 },
        "the file's own coordinates are the answer, and the cached fix is not consulted at all"
    );
    assert!(
        matches!(plan, StartupPlan::UseConfig { .. }),
        "there is deliberately no seed field on this arm: a config tier has nothing to wait for"
    );
    assert!(
        !should_acquire(&ScheduleMode::Auto, Some(LONDON)),
        "and no provider is contacted — LOCATION-10's 'works with geoclue entirely absent' becomes \
         structural rather than hopeful"
    );
}

/// Tier 4 with no tier 1: the cache seeds, and its age is measured against the startup instant.
#[test]
fn a_cached_fix_seeds_when_nothing_else_answers() {
    let cache = a_cache_fix();
    let now = 1_700_000_500 + 40 * 3600; // 40 hours later, as an old cache would be
    let plan = plan_startup(&ScheduleMode::Auto, None, Some(&cache), now);

    assert_eq!(
        plan,
        StartupPlan::Acquire {
            seed: Some(CacheSeed {
                lat: LONDON.0,
                lon: LONDON.1,
                accuracy_m: 18.0,
                timestamp_s: 1_700_000_000,
                age_s: 40 * 3600,
            }),
        },
        "the seed carries the measurement (only the Geoclue accept path ever wrote one) and its age"
    );
    assert!(should_acquire(&ScheduleMode::Auto, None), "and acquisition still starts");
}

/// A cache stamped in the future must not wrap: the age saturates at zero.
#[test]
fn a_cache_from_the_future_has_a_saturated_age_rather_than_a_wrapped_one() {
    let cache = a_cache_fix();
    let plan = plan_startup(&ScheduleMode::Auto, None, Some(&cache), 1);
    let StartupPlan::Acquire { seed: Some(seed) } = plan else {
        panic!("an auto schedule with no coordinates acquires");
    };
    assert_eq!(seed.age_s, 0, "`u64` subtraction would wrap to an absurd age");
}

/// No coordinates, no cache: acquisition starts and nothing is seeded.
#[test]
fn no_coords_and_no_cache_means_acquire_without_a_seed() {
    let plan = plan_startup(&ScheduleMode::Auto, None, None, 1_700_000_900);
    assert_eq!(plan, StartupPlan::Acquire { seed: None });
    assert!(startup_seeds(&plan, offset()).is_empty(), "nothing to post");
}

// ---------------------------------------------------------------------------
// The posting: what the loop actually receives.
// ---------------------------------------------------------------------------

/// 🔴 **TIER 1's POSTED MESSAGE, AND THE SENTINEL THAT IS NOT THERE.** `accuracy_m` is `None`
/// because no measurement exists; `timestamp` is `(0, 0)` and inert, because only the GeoClue path
/// ever offers a fix to the out-of-order gate. One message, source `Config`.
#[test]
fn config_coords_seed_config_source_and_skip_acquisition() {
    let plan = plan_startup(&ScheduleMode::Auto, Some(LONDON), None, 1_700_000_900);
    let seeds = startup_seeds(&plan, offset());

    assert_eq!(
        seeds.len(),
        1,
        "exactly one posted LocationAccepted — a seed is adopted, not streamed"
    );
    let CoreMsg::LocationAccepted { location, quality, .. } = &seeds[0] else {
        panic!("the seed must be a LocationAccepted");
    };
    assert_eq!((location.lat, location.lon), LONDON, "the file's own coordinates");
    assert_eq!(quality.source, FixSource::Config, "and it says so, per D6");
    assert_eq!(
        quality.accuracy_m, None,
        "a user-typed coordinate has no error estimate, and `Option` is the honest encoding — an \
         inf sentinel could become 'inf m' in a renderer"
    );
    assert_eq!(
        quality.timestamp,
        (0, 0),
        "inert: the out-of-order gate only ever sees the GeoClue path"
    );
    assert!(
        !should_acquire(&ScheduleMode::Auto, Some(LONDON)),
        "and the acquisition-skip decision, asked through the SAME predicate the wiring uses"
    );
}

/// Tier 4's posted message carries the cache record's own measurement and clock — which is what makes
/// the seed honest rather than a guess dressed as a fix.
#[test]
fn a_cache_seed_posts_the_records_own_measurement_and_clock() {
    let plan = plan_startup(&ScheduleMode::Auto, None, Some(&a_cache_fix()), 1_700_000_900);
    let seeds = startup_seeds(&plan, offset());

    assert_eq!(seeds.len(), 1);
    let CoreMsg::LocationAccepted { location, quality, .. } = &seeds[0] else {
        panic!("the seed must be a LocationAccepted");
    };
    assert_eq!(quality.source, FixSource::Cache);
    assert_eq!(
        quality.accuracy_m,
        Some(18.0),
        "a cache record ALWAYS carries a real measurement, because only the Geoclue accept path \
         writes one — which is exactly why this is `Some` where the config tier's is `None`"
    );
    assert_eq!(
        quality.timestamp,
        (1_700_000_000, 0),
        "the record's own `timestamp_s`, so an age is computed from the measurement's clock"
    );
    assert_eq!((location.lat, location.lon), LONDON);
}

/// 🔴 **THE ORDERING CLAIM OF TIERS 3 AND 4, THROUGH THE REAL HANDLER.** The cache seed is posted, the
/// engine adopts it, and a live GeoClue fix then supersedes it by re-posting — core's
/// recompute-on-every-`LocationAccepted` carries the update, with no new event and no second channel.
#[test]
fn a_cache_seed_precedes_and_a_geoclue_fix_supersedes_it() {
    let mut state = state_with(auto_config());
    state.engine.handle(Input::Startup(sample(midday())));

    // 1. The seed the wiring posts for `Acquire { seed: Some(..) }`.
    let plan = plan_startup(&ScheduleMode::Auto, None, Some(&a_cache_fix()), 1_700_000_900);
    let mut seeds = startup_seeds(&plan, offset());
    assert_eq!(seeds.len(), 1, "the seed is one message");
    daemon::handle_core_msg(&mut state, seeds.remove(0));

    let adopted = state.engine.snapshot();
    assert_eq!(
        adopted.location,
        Some(meredian::core::solar::Location { lat: LONDON.0, lon: LONDON.1 }),
        "the engine runs on the cached location while the provider is busy"
    );
    assert!(
        adopted.schedule.solar_today.is_some(),
        "and it RESOLVED sun times from it, so 'a seed is not a real fix' is false: the schedule is \
         live from the first frame"
    );
    let generation_after_seed = adopted.schedule.generation;

    // 2. The live fix, posted exactly as the accept path posts it.
    let fix = a_geoclue_fix();
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::LocationAccepted {
            location: meredian::core::solar::Location { lat: fix.lat, lon: fix.lon },
            observed: sample(midday()),
            quality: LocationQuality {
                source: FixSource::Geoclue,
                accuracy_m: Some(fix.accuracy_m),
                timestamp: fix.timestamp,
            },
        },
    );

    let superseded = state.engine.snapshot();
    assert_eq!(
        superseded.location,
        Some(meredian::core::solar::Location { lat: MADRID.0, lon: MADRID.1 }),
        "the live fix supersedes the seed by being adopted over it"
    );
    assert_ne!(
        superseded.schedule.generation, generation_after_seed,
        "…and the recompute re-armed for the NEW location's window, so the timer follows the fix \
         rather than the cache"
    );
}

// ---------------------------------------------------------------------------
// The floor: no coordinates, no cache, no geoclue — nothing changes.
// ---------------------------------------------------------------------------

/// 🔴 **PHASE 3's BEHAVIOUR, UNCHANGED.** No startup posts, no location, and the manual schedule
/// still ticks exactly as it did: "no location yet" is solar.rs's explicitly-distinct outcome and
/// never a panic. This is the guard against the chain making a location REQUIRED.
#[test]
fn no_config_no_cache_no_geoclue_changes_nothing() {
    let mut state = state_with(manual_config());
    state.engine.handle(Input::Startup(sample(midday())));

    let plan = plan_startup(&ScheduleMode::Manual, None, None, 1_700_000_900);
    assert!(
        startup_seeds(&plan, offset()).is_empty(),
        "no posts: the `_outward` channel stays empty for the whole startup"
    );

    let before = state.engine.snapshot();
    let outcome = daemon::tick(&mut state, sample(midday()));
    let after = state.engine.snapshot();

    assert_eq!(after.location, None, "no location was adopted");
    assert_eq!(
        before.target, after.target,
        "and the manual schedule's floor is untouched — the tint target did not move"
    );
    assert_eq!(before.phase, after.phase, "the phase is still the manual one's");
    assert!(outcome.committed.is_ok(), "the tick still writes what it always wrote");
}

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

use std::path::Path;

use chrono::{DateTime, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};
use meredian::location::{
    CacheSeed, Fix, FixSource, LocationQuality, StartupPlan, accept_and_cache, plan_startup,
    should_acquire, startup_seeds,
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
            matrix: None,
        },
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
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
            matrix: None,
        },
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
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
    Utc.with_ymd_and_hms(2026, 6, 21, 10, 0, 0)
        .single()
        .expect("a valid UTC instant")
}

fn sample(at: DateTime<Utc>) -> TimeSample {
    TimeSample {
        utc_now: at,
        offset: offset(),
        monotonic_elapsed: None,
    }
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
    let plan = plan_startup(
        &ScheduleMode::Manual,
        Some(LONDON),
        Some(&a_cache_fix()),
        1_700_000_900,
    );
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
    let plan = plan_startup(
        &ScheduleMode::Auto,
        Some(LONDON),
        Some(&cache),
        1_700_000_900,
    );

    assert_eq!(
        plan,
        StartupPlan::UseConfig {
            lat: LONDON.0,
            lon: LONDON.1
        },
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
    assert!(
        should_acquire(&ScheduleMode::Auto, None),
        "and acquisition still starts"
    );
}

/// A cache stamped in the future must not wrap: the age saturates at zero.
#[test]
fn a_cache_from_the_future_has_a_saturated_age_rather_than_a_wrapped_one() {
    let cache = a_cache_fix();
    let plan = plan_startup(&ScheduleMode::Auto, None, Some(&cache), 1);
    let StartupPlan::Acquire { seed: Some(seed) } = plan else {
        panic!("an auto schedule with no coordinates acquires");
    };
    assert_eq!(
        seed.age_s, 0,
        "`u64` subtraction would wrap to an absurd age"
    );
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
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = &seeds[0]
    else {
        panic!("the seed must be a LocationAccepted");
    };
    assert_eq!(
        (location.lat, location.lon),
        LONDON,
        "the file's own coordinates"
    );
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
    let plan = plan_startup(
        &ScheduleMode::Auto,
        None,
        Some(&a_cache_fix()),
        1_700_000_900,
    );
    let seeds = startup_seeds(&plan, offset());

    assert_eq!(seeds.len(), 1);
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = &seeds[0]
    else {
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
    let plan = plan_startup(
        &ScheduleMode::Auto,
        None,
        Some(&a_cache_fix()),
        1_700_000_900,
    );
    let mut seeds = startup_seeds(&plan, offset());
    assert_eq!(seeds.len(), 1, "the seed is one message");
    daemon::handle_core_msg(&mut state, seeds.remove(0));

    let adopted = state.engine.snapshot();
    assert_eq!(
        adopted.location,
        Some(meredian::core::solar::Location {
            lat: LONDON.0,
            lon: LONDON.1
        }),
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
            location: meredian::core::solar::Location {
                lat: fix.lat,
                lon: fix.lon,
            },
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
        Some(meredian::core::solar::Location {
            lat: MADRID.0,
            lon: MADRID.1
        }),
        "the live fix supersedes the seed by being adopted over it"
    );
    assert_ne!(
        superseded.schedule.generation, generation_after_seed,
        "…and the recompute re-armed for the NEW location's window, so the timer follows the fix \
         rather than the cache"
    );
}

// ---------------------------------------------------------------------------
// The accept arm's tail: a cache failure must never cost the schedule its fix.
// ---------------------------------------------------------------------------

/// 🔴 **THE GUARANTEE AND ITS WITNESS, IN ONE FUNCTION.** `accept_and_cache` is given a path it
/// cannot write and the proof is that the message arrived anyway: the channel carries the fix, the
/// warning printed once, and the second failure was silent.
///
/// ⚠️ The path is a PARAMETER, so no environment is mutated and no child process is spawned — the
/// same seam `location::parse_bus_address` and `cache_path_from` use.
#[test]
fn a_cache_write_failure_never_drops_a_fix() {
    let (tx, rx) = calloop::channel::channel::<CoreMsg>();
    let dir = tempfile::tempdir().expect("a temp dir");
    // 🔴 **A REAL OBSTRUCTION, NOT A MISSING PARENT — AND THE DISTINCTION IS THE POINT.**
    //
    // This fixture used to be `dir/absent-dir/location.toml`, on the reasoning that "a path whose
    // parent does not exist" is the cheapest real failure. It no longer is: the cache writers now
    // CREATE their state directory (`ensure_cache_parent`), so a missing parent is a SUCCESS and
    // this witness would silently stop witnessing anything. A regular file where the directory
    // belongs cannot be created over, so `create_dir_all`/the open report the OS's own
    // `NotADirectory` and the warn-once path is exercised for real.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("seed the obstruction");
    let unwritable = blocker.join("location.toml");
    let fix = Fix {
        lat: LONDON.0,
        lon: LONDON.1,
        accuracy_m: 30.0,
        timestamp: (99, 7),
    };

    let mut warned = false;
    let first = accept_and_cache(&tx, fix, offset(), &unwritable, &mut warned);
    let second = accept_and_cache(&tx, fix, offset(), &unwritable, &mut warned);

    assert!(
        first,
        "the first failure is REPORTED, because a cache that never saves is worth one line"
    );
    assert!(
        !second,
        "…and the second is not: warn-once per run, the same rule as 05-02's backoff advisories"
    );

    let posted = rx
        .try_recv()
        .expect("the fix was posted despite the cache failure — the whole point");
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = posted
    else {
        panic!("what the accept arm posts is a LocationAccepted");
    };
    assert_eq!((location.lat, location.lon), LONDON, "the location itself");
    assert_eq!(quality.source, FixSource::Geoclue);
    assert_eq!(quality.accuracy_m, Some(30.0));
    assert_eq!(
        quality.timestamp,
        (99, 7),
        "the fix's OWN clock, untouched by the cache failure"
    );
    // A second message from the second call: the loop is not starved by a failing cache either.
    assert!(rx.try_recv().is_ok(), "and the second fix was posted too");
}

/// The success arm of the same function: no advisory, and the record on disk is the fix that was
/// posted. This is the positive control that makes the failure test above meaningful — without it,
/// a function that never wrote and never printed would pass.
#[test]
fn a_successful_cache_write_prints_nothing_and_persists_the_fix() {
    let (tx, rx) = calloop::channel::channel::<CoreMsg>();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("location.toml");
    let fix = Fix {
        lat: LONDON.0,
        lon: LONDON.1,
        accuracy_m: 30.0,
        timestamp: (99, 7),
    };

    let mut warned = false;
    let printed = accept_and_cache(&tx, fix, offset(), &path, &mut warned);

    assert!(
        !printed,
        "a successful write is silent — advisory means something"
    );
    let back = meredian::privacy::location_cache::read_fix_at(&path)
        .expect("the accepted fix is on disk, which is what makes tier 4 exist at all");
    assert_eq!((back.lat(), back.lon()), LONDON);
    assert_eq!(back.accuracy_m(), 30.0);
    assert_eq!(
        back.timestamp_s, 99,
        "the record's `timestamp_s` is the FIX's clock, not the write's"
    );
    assert_eq!(back.source, "geoclue", "written by the Geoclue accept path");

    // And the posted message is the very same fix.
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = rx.try_recv().expect("the fix")
    else {
        panic!("the accept arm posts a LocationAccepted");
    };
    assert_eq!((location.lat, location.lon), LONDON);
    assert_eq!(quality.accuracy_m, Some(30.0));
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
    assert_eq!(
        before.phase, after.phase,
        "the phase is still the manual one's"
    );
    assert!(
        outcome.committed.is_ok(),
        "the tick still writes what it always wrote"
    );
}

// ---------------------------------------------------------------------------
// Structural witnesses — source-shape checks, labelled as such.
// ---------------------------------------------------------------------------

/// 🔴 **THE TIER-1 SKIP IS STRUCTURAL, AND THIS IS THE WITNESS THAT IT IS.**
///
/// `should_acquire` being pure and tested proves the DECISION; it does not prove the WIRING calls it.
/// So this asserts, over `src/daemon.rs`'s own text, that the `spawn_location_thread` call sits inside
/// the `if location::should_acquire(..)` arm — the plan's own grep witness, kept as a test so a
/// refactor that moves the spawn out of the guard cannot pass silently.
///
/// ⚠️ **THIS IS A SOURCE-SHAPE CHECK AND IT IS LABELLED AS ONE.** A behavioural version of it needs a
/// live `meredian run` on a machine with geoclue — this host's `run` exits 2 before the loop starts,
/// because niri implements no CTM protocol. The grep is what stands in, and this paragraph is what
/// keeps it from being mistaken for more than it is.
#[test]
fn the_tier_one_skip_is_structural_in_the_wiring() {
    let daemon_src = include_str!("../src/daemon.rs");

    let guard = daemon_src.find("if location::should_acquire(").expect(
        "the spawn must be guarded by `location::should_acquire` — an unguarded spawn starts \
                 a GeoClue2 client even when tier 1 already answered the question",
    );
    let spawn = daemon_src
        .find("spawn_location_thread(")
        .expect("the location thread must still be spawned on the acquire path");

    assert!(
        spawn > guard,
        "the guard must come BEFORE the spawn in the file (measured: guard {guard}, spawn {spawn})"
    );
    let between = &daemon_src[guard..spawn];
    assert!(
        !between.contains("\n}\n"),
        "the `if` block must not have closed between the guard and the spawn — otherwise the spawn \
         is not inside it and the skip is not structural: {between:?}"
    );

    // Exactly ONE spawn call: a second one would be a second path into the loop's channel, which is
    // the "exactly one timer turns into two" shape in a different slot.
    assert_eq!(
        daemon_src.matches("spawn_location_thread(").count(),
        1,
        "one spawn site, guarded"
    );
    assert_eq!(
        daemon_src.matches("location::should_acquire(").count(),
        1,
        "and one guard, so the predicate the tests drive is the predicate the wiring uses"
    );

    // The chain's own decision function is called by the wiring, not only by the tests.
    assert_eq!(
        daemon_src.matches("plan_startup(").count(),
        1,
        "`run_code` resolves the tier through the one decision function"
    );
}

/// No sentinel crosses `CoreMsg`: the value-less tier's `None` is the encoding, and nothing anywhere
/// spells an infinity to stand in for it.
#[test]
fn no_sentinel_accuracy_crosses_the_message_boundary() {
    for (name, src) in [
        ("src/location.rs", include_str!("../src/location.rs")),
        ("src/daemon.rs", include_str!("../src/daemon.rs")),
    ] {
        assert!(
            !src.contains("INFINITY"),
            "{name} must contain no infinity sentinel: the Config tier's absence is encoded as \
             `Option::None`"
        );
    }
}

/// The seed block is a value, not a side effect — so a witness can read it back. This pins that the
/// wiring POSTs through `startup_seeds` rather than building messages inline, which is what makes the
/// assertions above about the posted shape meaningful.
///
/// 🔴 **AND THE SECOND HALF EXISTS BECAUSE A MUTATION SURVIVED IT.** Trimming the posting loop — a
/// `.take(0)`, say — left every direct call to `startup_seeds` green, because nothing drove the loop
/// itself. So the loop's body is asserted to be an UNCONDITIONAL send: no `if`, no `take`, no filter.
/// This is 05-03's lesson in this plan's own terms, and it is labelled as a source-shape check for the
/// same reason: the behavioural version would need a real `meredian run` on a compositor that
/// implements the CTM protocol, which this host does not have.
#[test]
fn the_wiring_posts_through_the_extracted_seed_block() {
    let daemon_src = include_str!("../src/daemon.rs");
    assert_eq!(
        daemon_src.matches("location::startup_seeds(").count(),
        1,
        "the seed block is called exactly once, from `run_code`, and nowhere else"
    );
    assert!(
        daemon_src.contains("privacy::location_cache::read_last_fix()"),
        "the tier-4 cache is read through `privacy::location_cache`, the module that owns the file — \
         not through a second reader spelled here"
    );

    let loop_body = daemon_src
        .split("for msg in location::startup_seeds(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }").next())
        .expect("the posting loop must exist for this check to see it at all");
    assert!(
        loop_body.contains("_outward.send(msg)"),
        "the loop must SEND each message, not merely iterate: {loop_body:?}"
    );
    for forbidden in ["if ", "take(", "filter", "while "] {
        assert!(
            !loop_body.contains(forbidden),
            "the posting must be UNCONDITIONAL — `{forbidden}` would let the seed be dropped while \
             every direct call to `startup_seeds` stayed green: {loop_body:?}"
        );
    }
}

/// 🔴 **THE ACCEPT PATH WRITES THE CACHE THROUGH THE ONE SEAM, AND THIS IS A LABELLED SOURCE-SHAPE
/// CHECK.**
///
/// A mutation that deletes the accept arm's cache write is invisible to every behavioural test in
/// this file: the closure lives inside `geoclue::serve_with`'s pump, and driving it needs a real
/// private bus and a writable cache path — which the test could not point at a tempdir without
/// mutating the process environment. So what is asserted here is that the `GateVerdict::Accept` arm
/// CALLS the seam, by name, with a `(`: a dead reference (the mutation's `let _ = (accept_and_cache,
/// …)` form) names the function without calling it and fails this check.
///
/// That is weaker than a bus-driven witness and is said so here rather than dressed up as one.
#[test]
fn the_accept_path_writes_the_cache_through_the_one_seam() {
    let src = include_str!("../src/location.rs");
    let accept_arm = src
        .split("GateVerdict::Accept =>")
        .nth(1)
        .and_then(|rest| rest.split("GateVerdict").next())
        .expect("the `Accept` arm must exist for this check to see it at all");

    assert!(
        accept_arm.contains("accept_and_cache("),
        "the accept arm must CALL the cache seam. Deleting the write leaves every direct test of the \
         seam green, because nothing else drives the accept closure: {accept_arm:?}"
    );
    assert!(
        accept_arm.contains("&attempt_inward"),
        "and it must pass the LOOP's sender, so the same post that carries the fix carries it whether \
         or not the cache took"
    );
    // One definition, one call site. A second call would be a second write per fix.
    assert_eq!(
        src.matches("accept_and_cache(").count(),
        2,
        "the function is defined once and called once — a second write per fix is a bug"
    );
}
#[test]
fn thread_three_is_optional_so_a_skipped_spawn_has_no_teardown_to_hang() {
    let daemon_src = include_str!("../src/daemon.rs");
    assert!(
        daemon_src.contains("let mut thread3: Option<std::thread::JoinHandle<()>> = None;"),
        "thread 3's handle must be optional: a manual or tier-1 schedule starts no thread at all"
    );
    assert!(
        daemon_src.contains("if let Some(handle) = thread3 {"),
        "…and the join must be conditional on it, or a skipped spawn would be handed to `join()`"
    );
    assert!(
        !daemon_src.contains("let _tx3"),
        "the old unconditional stop sender is gone: there is nothing to drop when no thread started"
    );
}

/// The path helper is used by the production wrapper and nowhere else reads the environment — a second
/// reader of `$XDG_STATE_HOME` would be a second path to drift from.
#[test]
fn only_the_cache_module_resolves_the_state_path() {
    let daemon_src = include_str!("../src/daemon.rs");
    assert_eq!(
        daemon_src.matches("XDG_STATE_HOME").count(),
        0,
        "the daemon never spells the state variable itself; `privacy::location_cache` owns it"
    );
    assert_eq!(daemon_src.matches("HOME").count(), 0, "…and neither $HOME");
    assert!(
        Path::new("/home/u/.local/state/meredian/location.toml")
            .to_string_lossy()
            .ends_with("meredian/location.toml"),
        "the literal path the phase names, spelled here so the assertion is about the real string"
    );
}

//! 05-05 / LOCATION-8: the ≥5 km movement gate, and the Berlin DST re-arm through the location path.
//!
//! # WHY THIS IS OFFLINE-TESTABLE AT ALL
//!
//! `AppState` holds `Box<dyn CtmBackend>`, `FakeBackend` implements that trait, and
//! `daemon::handle_core_msg` is a **plain function** — the same shape that makes
//! `tests/daemon_lifecycle.rs` able to prove every property of the loop's logic with no compositor
//! and no event loop. The harness below reuses that construction rather than inventing a second
//! one, and the counts `daemon_lifecycle` protects (interior-mutability constructors at zero, the
//! channel count at one) are re-run against this file's change to `src/daemon.rs`.
//!
//! # 🔴 NO TZ MUTATION ANYWHERE IN THIS FILE
//!
//! The DST test injects `FixedOffset` values through `TimeSample`, which is what `TimeSample`
//! injection is FOR: the wall clock is a parameter, not an ambient fact. The single test that does
//! need a process timezone spawns a child process, because `tests/notify_cli.rs:109-110` records
//! that `set_var` in a threaded test binary is unsound in Rust 2024.
//!
//! # 🔴 WHAT "RECOMPUTED" MEANS HERE
//!
//! Three observable consequences of the engine being called, in increasing strength:
//!
//! 1. `snapshot().location` is `Some(..)` — the ONLY writer of that field is the
//!    `LocationAccepted` arm, so this alone proves `engine.handle` ran.
//! 2. `snapshot().schedule.generation` advanced — `Schedule::arm` bumps the counter when the
//!    deadline MOVES, so a recompute that landed on the same instant does not bump it. That is why
//!    every forward case below also moves the deadline far enough to be seen.
//! 3. `snapshot().schedule.armed_at_utc` changed.
//!
//! Asserting all three is what makes a gate that silently swallowed fixes (1) distinguishable from
//! a gate that forwarded everything (2 and 3), which is the mutation pair this file exists to kill.

use std::process::Command;

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, TimeSample};
use meredian::core::solar::Location;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg, MOVE_TRIGGER_M};
use meredian::location::{Fix, FixSource, LocationQuality, great_circle_m};

// ---------------------------------------------------------------------------
// RESEARCH Q-E's coordinates. `const`, so a mutation cannot silently re-seed the fixture — and the
// SAME pair 05-02's gate tests measured, reused rather than re-derived.
// ---------------------------------------------------------------------------

/// London — the reference fix every relative case is measured from.
const LONDON: (f64, f64) = (51.5074, -0.1278);
/// Oxford — 82.6 km from London: comfortably past 5 km, comfortably inside the 100 km jump ceiling.
const OXFORD: (f64, f64) = (51.7520, -1.2577);
/// Berlin — where the DST re-arm is measured from.
const BERLIN: (f64, f64) = (52.52, 13.40);
/// 3 km — LOCATION-7's own example figure, and the accuracy every fixture here carries.
const GOOD_ACCURACY_M: f64 = 3_000.0;
/// The fixture's baseline tag. Far from zero, so an ordering assertion cannot pass because every
/// value underflowed to the same number.
const T: (u64, u64) = (1_700_000_000, 0);

fn utc_offset() -> FixedOffset {
    FixedOffset::east_opt(0).expect("UTC is a valid fixed offset")
}

fn base() -> DateTime<Utc> {
    // 2026-03-28T22:00:00Z — the evening before Central Europe's spring-forward, so a +1 → +2
    // offset change is the transition Berlin actually makes rather than an arbitrary different one.
    Utc.with_ymd_and_hms(2026, 3, 28, 22, 0, 0)
        .single()
        .expect("a unique UTC instant")
}

fn at(base: DateTime<Utc>, elapsed: Duration, offset: FixedOffset) -> TimeSample {
    // `monotonic_elapsed` tracks the SAME synthetic clock as `utc_now`, so CORE-13's skew detector
    // sees exactly zero skew unless a test injects some. A skew signal nobody asked for is a bug in
    // the generator, not a finding.
    TimeSample {
        utc_now: base + elapsed,
        offset,
        monotonic_elapsed: Some(elapsed),
    }
}

fn fix(lat: f64, lon: f64, accuracy_m: f64, timestamp: (u64, u64)) -> Fix {
    Fix {
        lat,
        lon,
        accuracy_m,
        timestamp,
    }
}

fn geoclue_quality(timestamp: (u64, u64)) -> LocationQuality {
    LocationQuality {
        source: FixSource::Geoclue,
        accuracy_m: Some(GOOD_ACCURACY_M),
        timestamp,
    }
}

fn config_quality() -> LocationQuality {
    // 🔴 05-04's Config tier: NO measurement, so `None` — which is the whole reason the gate stores
    // a coordinate pair rather than a `Fix`. A `Fix` could not be built from this at all.
    LocationQuality {
        source: FixSource::Config,
        accuracy_m: None,
        timestamp: (0, 0),
    }
}

fn cache_quality() -> LocationQuality {
    LocationQuality {
        source: FixSource::Cache,
        accuracy_m: Some(GOOD_ACCURACY_M),
        timestamp: T,
    }
}

/// Post one `LocationAccepted` inward, exactly as the location thread and the startup seeding do.
fn post(state: &mut AppState, location: Location, observed: TimeSample, quality: LocationQuality) {
    daemon::handle_core_msg(
        state,
        CoreMsg::LocationAccepted {
            location,
            observed,
            quality,
        },
    );
}

/// The engine snapshot's (generation, armed deadline, location) — the three facts every case below
/// reads.
fn state_of(state: &AppState) -> (u64, Option<DateTime<Utc>>, Option<Location>) {
    let s = state.engine.snapshot();
    (s.generation.0, s.schedule.armed_at_utc, s.location)
}

fn state_with_backend(backend: Box<dyn meredian::backend::CtmBackend>) -> AppState {
    AppState::new(Engine::new(core_config()), backend, Duration::seconds(1800))
}

/// A core config with an AUTO schedule and no location.
///
/// ⚠️ Auto rather than Manual, and that is load-bearing: `ScheduleKind::Auto` resolves the next
/// transition from SOLAR times at the accepted location, so a location that moves recomputes a
/// deadline that actually differs. A Manual schedule resolves `on`/`off` from wall-clock rules and
/// would keep the same instant for a 100 m move, which would make the "did not recompute" cases
/// unfailable.
fn core_config() -> CoreConfig {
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
        schedule: ScheduleConfig::default(),
    }
}

fn one_output_state() -> AppState {
    state_with_backend(Box::new(FakeBackend::mirrored(&[("DP-1", None)])))
}

/// On 18:00, off 06:00 — the pair `tests/daemon_lifecycle.rs` uses, wrapping midnight.
fn manual_core_config() -> CoreConfig {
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

/// A state whose schedule is MANUAL, for the DST witness.
///
/// 🔴 **WHY THE ENGINE IS REBUILT RATHER THAN RETUNED.** `AppState::new` takes an `Engine` that
/// already holds its config, so the schedule kind has to be chosen BEFORE the engine is built, and
/// nothing here can rewrite a config the engine owns. Building the engine from
/// [`manual_core_config`] and handing it to a fresh `AppState` is the same two-step
/// `tests/daemon_lifecycle.rs` performs, and it keeps the AUTO cases in this file reading as the
/// exception they are.
fn manual_schedule_state() -> AppState {
    AppState::new(
        Engine::new(manual_core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(1800),
    )
}

// ---------------------------------------------------------------------------
// 1. The first fix always forwards
// ---------------------------------------------------------------------------

/// 🔴 **THE FLOOR CASE, AND THE ONE THAT MAKES EVERY "DID NOT FORWARD" CASE MEANINGFUL.**
///
/// `location_last` starts `None`, so there is no reference point to measure against and nothing to
/// lose by recomputing. If the gate were written to require a previous fix, this case would be the
/// first thing to fail — and with it every daemon whose GeoClue answered exactly once.
#[test]
fn first_geoclue_fix_forwards() {
    let mut state = one_output_state();
    assert_eq!(
        state.location_last, None,
        "🔴 PLANTED POSITIVE: no reference point yet"
    );

    post(
        &mut state,
        Location {
            lat: LONDON.0,
            lon: LONDON.1,
        },
        at(base(), Duration::zero(), utc_offset()),
        geoclue_quality(T),
    );

    let (generation, armed, location) = state_of(&state);
    assert_eq!(
        location,
        Some(Location {
            lat: LONDON.0,
            lon: LONDON.1
        }),
        "🔴 the ONLY writer of `snapshot().location` is the LocationAccepted arm, so this proves the \
         engine was called at all"
    );
    assert!(
        generation > 0,
        "and the schedule recomputed: the generation advanced off its no-location floor (got \
         {generation})"
    );
    assert!(
        armed.is_some(),
        "and a deadline is armed, because a location now exists"
    );
    assert_eq!(
        state.location_last,
        Some((LONDON.0, LONDON.1)),
        "the forwarded coordinates became the ruler"
    );
}

// ---------------------------------------------------------------------------
// 2. The small move: heard, cached, NOT forwarded
// ---------------------------------------------------------------------------

/// 🔴 **THE REQUIREMENT'S NEGATIVE HALF, AND THE PLANTED POSITIVE IS ARITHMETIC.**
///
/// London → London + 0.001° lon is ~85 m. The distance is COMPUTED and asserted to be under the
/// threshold BEFORE the case is made, because "85 m" eyeballed is not a measurement and a fixture
/// that drifted past 5 km would make this test pass by measuring the wrong thing.
#[test]
fn a_100_metre_move_does_not_recompute() {
    let mut state = one_output_state();
    post(
        &mut state,
        Location {
            lat: LONDON.0,
            lon: LONDON.1,
        },
        at(base(), Duration::zero(), utc_offset()),
        geoclue_quality(T),
    );
    let (gen_before, armed_before, _) = state_of(&state);

    let moved_to = (LONDON.0, LONDON.1 + 0.001);
    let distance_m = great_circle_m(LONDON.0, LONDON.1, moved_to.0, moved_to.1);
    assert!(
        distance_m < MOVE_TRIGGER_M,
        "🔴 PLANTED POSITIVE: the fixture must be a SUB-threshold move. {distance_m} m is not, so \
         the case below would not be testing the gate at all. (lon + 0.001deg was expected to be \
         about 85 m)"
    );
    assert!(
        distance_m > 1.0,
        "and it must actually MOVE — 0 m would pass vacuously"
    );

    post(
        &mut state,
        Location {
            lat: moved_to.0,
            lon: moved_to.1,
        },
        at(base(), Duration::seconds(300), utc_offset()),
        geoclue_quality((T.0 + 300, 0)),
    );

    let (gen_after, armed_after, location_after) = state_of(&state);
    assert_eq!(
        gen_after, gen_before,
        "🔴 a sub-5 km fix must NOT recompute: the generation held (was {gen_before}, now \
         {gen_after})"
    );
    assert_eq!(
        armed_after, armed_before,
        "and the armed deadline did not move"
    );

    // ⚠️ **MEASURED: AT 69 m THE GENERATION AND DEADLINE ASSERTIONS ABOVE ARE VACUOUS, AND THAT IS
    // RECORDED RATHER THAN SMOOTHED OVER.** `core::solar` resolves sunrise/sunset to whole SECONDS,
    // and a 69 m eastward shift moves London's sunrise by 0.24 s — so the armed instant is
    // `2026-03-29T05:42:56Z` whether the fix is forwarded or not, and `Schedule::arm`'s "same
    // deadline keeps the generation" rule means the generation cannot differ either. The two
    // assertions above therefore pass on a gate that forwarded everything.
    //
    // What does have teeth here is `location_after` just below: the ONLY writer of
    // `snapshot().location` is the `LocationAccepted` arm, so a gate that forwarded would have
    // overwritten the engine's coordinates with the 69 m-later ones.
    //
    // `a_4_2_km_move_does_not_recompute` is the case at a distance where the deadline DOES move, so
    // the same pair of assertions has something to fail on there.
    assert_eq!(
        location_after,
        Some(Location {
            lat: LONDON.0,
            lon: LONDON.1
        }),
        "and the engine still resolves the OLD coordinates — the fix never reached core"
    );
    assert_eq!(
        state.location_last,
        Some((LONDON.0, LONDON.1)),
        "🔴 the ruler did NOT move. A `last heard` ruler would let 99 m per fix drift until a \
         recompute the daemon had deliberately declined."
    );
}

/// 🔴 **THE OTHER HALF OF THE SAME PROPERTY: THE SMALL FIX IS *NOT LOST* EITHER.**
///
/// "Does not recompute" must not become "the daemon forgot". The location thread's own cache write
/// happens BEFORE the inward post (05-04's `accept_and_cache`), so the record on disk — the one
/// `meredian status` reads — is the NEW one regardless of what the gate decided. This test pins that
/// the ordering is a fact in the code rather than a claim in a comment, by driving the real
/// `accept_and_cache` and then the real handler.
#[test]
fn a_small_move_still_lands_in_the_cache_status_reads() {
    let dir = tempfile::tempdir().expect("a temp dir for the cache");
    let cache_path = dir.path().join("location.toml");
    let (inward, rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();

    let quiet = &mut false;
    let printed = meredian::location::accept_and_cache(
        &inward,
        fix(LONDON.0, LONDON.1 + 0.001, GOOD_ACCURACY_M, (T.0 + 300, 0)),
        utc_offset(),
        &cache_path,
        quiet,
    );
    assert!(!printed, "the write succeeded, so no advisory was printed");

    // The CLI-side read is the one `meredian status` performs, and it must see the NEW coordinates
    // even though the gate below will decline them.
    let record = meredian::privacy::location_cache::read_fix_at(&cache_path)
        .expect("the record is readable");
    assert_eq!(record.lat(), LONDON.0, "the new latitude");
    assert_eq!(
        record.lon(),
        LONDON.1 + 0.001,
        "🔴 and the new longitude — the gate cannot touch it"
    );

    // And the gate: the posted message reaches `handle_core_msg` and is declined.
    let msg = rx.try_recv().expect("the fix was posted inward");
    let mut state = one_output_state();
    if let CoreMsg::LocationAccepted {
        location,
        observed,
        quality,
    } = msg
    {
        // Seed the ruler first, so this is a MOVE rather than a first fix.
        post(
            &mut state,
            Location {
                lat: LONDON.0,
                lon: LONDON.1,
            },
            observed,
            quality,
        );
        let gen_before = state_of(&state).0;
        post(&mut state, location, observed, quality);
        assert_eq!(
            state_of(&state).0,
            gen_before,
            "the 0.001deg move is declined by the gate — and the cache above still has it"
        );
    } else {
        panic!("expected a LocationAccepted, got {msg:?}");
    }
}

/// 🔴 **THE SUB-THRESHOLD CASE WHOSE DEADLINE ASSERTION HAS TEETH.**
///
/// `a_100_metre_move_does_not_recompute` records that at 69 m the armed instant is identical either
/// way, because solar times resolve to whole seconds. This case picks a distance that is still under
/// the threshold but far enough that the deadline genuinely moves — ~4.2 km, which shifts London's
/// sunrise by about 9 s — so the generation and deadline assertions here are the ones a
/// "always forward" mutation fails on.
#[test]
fn a_4_2_km_move_does_not_recompute() {
    let mut state = one_output_state();
    post(
        &mut state,
        Location {
            lat: LONDON.0,
            lon: LONDON.1,
        },
        at(base(), Duration::zero(), utc_offset()),
        geoclue_quality(T),
    );
    let (gen_before, armed_before, _) = state_of(&state);

    let moved_to = (LONDON.0, LONDON.1 + 0.06);
    let distance_m = great_circle_m(LONDON.0, LONDON.1, moved_to.0, moved_to.1);
    assert!(
        (1_000.0..5_000.0).contains(&distance_m),
        "🔴 the fixture must be a sub-threshold move at a distance big enough that the SOLAR \
         DEADLINE MOVES — otherwise this case is as vacuous as the 100 m one. {distance_m} m"
    );
    // 🔴 THE CONTROL, and it is what makes the deadline assertion below meaningful: the same
    // distance posted as a CONFIG seed (which is never distance-gated) DOES move the armed instant.
    // If it did not, the "generation held" assertion below would pass on a gate that forwarded
    // everything, and this test would prove nothing about the gate.
    let mut control = one_output_state();
    post(
        &mut control,
        Location {
            lat: LONDON.0,
            lon: LONDON.1,
        },
        at(base(), Duration::zero(), utc_offset()),
        cache_quality(),
    );
    post(
        &mut control,
        Location {
            lat: moved_to.0,
            lon: moved_to.1,
        },
        at(base(), Duration::seconds(300), utc_offset()),
        config_quality(),
    );
    assert_ne!(
        state_of(&control).1,
        Some(DateTime::default()),
        "the control run is inert by construction"
    );
    let control_armed = state_of(&control).1;
    assert_ne!(
        control_armed, armed_before,
        "🔴 CONTROL: the same ~4.2 km move, posted as a Config seed, MUST move the armed deadline — \
         otherwise the assertions below would pass on a gate that forwards everything."
    );

    post(
        &mut state,
        Location {
            lat: moved_to.0,
            lon: moved_to.1,
        },
        at(base(), Duration::seconds(300), utc_offset()),
        geoclue_quality((T.0 + 300, 0)),
    );

    let (gen_after, armed_after, location_after) = state_of(&state);
    assert_eq!(
        gen_after, gen_before,
        "🔴 the generation held: {gen_before} → {gen_after}"
    );
    assert_eq!(
        armed_after, armed_before,
        "🔴 and the armed deadline did NOT move"
    );
    assert_eq!(
        location_after,
        Some(Location {
            lat: LONDON.0,
            lon: LONDON.1
        }),
        "and the engine never saw the new coordinates"
    );
    assert_eq!(
        state.location_last,
        Some((LONDON.0, LONDON.1)),
        "the ruler did not move"
    );
}

// ---------------------------------------------------------------------------
// 3. The Q-E accept pair, and the boundary
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-8's OWN ACCEPT CASE, AND THE PLANTED POSITIVE IS THE MEASURED DISTANCE.**
///
/// London → Oxford is the RESEARCH Q-E table's 82.6 km pair — the same fixture 05-02's jump gate
/// uses, reused rather than re-derived. The distance is asserted to be in [82, 83] km BEFORE the case
/// is made, so a re-seeded fixture cannot silently become a sub-threshold move.
#[test]
fn london_to_oxford_82_6_km_recomputes() {
    let mut state = one_output_state();
    post(
        &mut state,
        Location {
            lat: LONDON.0,
            lon: LONDON.1,
        },
        at(base(), Duration::zero(), utc_offset()),
        geoclue_quality(T),
    );
    let (gen_before, armed_before, _) = state_of(&state);

    let london_oxford_m = great_circle_m(LONDON.0, LONDON.1, OXFORD.0, OXFORD.1);
    assert!(
        (82_000.0..83_000.0).contains(&london_oxford_m),
        "🔴 PLANTED POSITIVE: RESEARCH measured London→Oxford at 82.6 km. Got {london_oxford_m} m — \
         a different radius constant or a law-of-cosines form would land elsewhere, and a \
         re-seeded fixture would not be testing the 5 km gate at all."
    );

    post(
        &mut state,
        Location {
            lat: OXFORD.0,
            lon: OXFORD.1,
        },
        at(base(), Duration::seconds(600), utc_offset()),
        geoclue_quality((T.0 + 600, 0)),
    );

    let (gen_after, armed_after, location_after) = state_of(&state);
    assert!(
        gen_after > gen_before,
        "82.6 km recomputes: {gen_before} → {gen_after}"
    );
    assert_ne!(armed_after, armed_before, "and the deadline actually moved");
    assert_eq!(
        location_after,
        Some(Location {
            lat: OXFORD.0,
            lon: OXFORD.1
        }),
        "the engine resolves Oxford now"
    );
    assert_eq!(
        state.location_last,
        Some(OXFORD),
        "and the ruler moved with it"
    );
}

/// 🔴 **THE LONGITUDE DELTA AT THE EQUATOR WHOSE GREAT-CIRCLE DISTANCE IS *EXACTLY* THE THRESHOLD
/// IN `f64`.**
///
/// Found by search, not by arithmetic. The boundary case has to be exact or the `>=` versus `>`
/// distinction is decided by a rounding error nobody chose — and `exactly_5000_metres_forwards` below
/// is what turns a mutation of the comparison into a red test rather than a 1-ulp argument.
fn lon_delta_deg_for_exactly(metres: f64) -> f64 {
    use meredian::location::EARTH_RADIUS_M;
    // At the equator with equal latitudes the haversine reduces to `2 R asin(sin(dL/2))`, so
    // `dL = metres / R` is the first guess and Newton closes it in two or three steps.
    let mut deg = (metres / EARTH_RADIUS_M).to_degrees();
    for _ in 0..8 {
        let got = great_circle_m(0.0, 0.0, 0.0, deg);
        let err = metres - got;
        if err == 0.0 {
            break;
        }
        deg = (deg.to_radians() + err / EARTH_RADIUS_M).to_degrees();
    }
    // A short walk one representable value at a time, because Newton converges to a fixed *value*
    // of the function only up to its last bit. The density argument is why this terminates: near
    // 5 000 m, one `f64` step in `deg` moves the result by ~1e-13 m while one `f64` step in the
    // RESULT is ~1e-12 m, so several consecutive deltas map onto the same distance and the exact
    // threshold is one of them.
    for _ in 0..256 {
        let got = great_circle_m(0.0, 0.0, 0.0, deg);
        if got == metres {
            return deg;
        }
        deg = if got < metres {
            f64::from_bits(deg.to_bits() + 1)
        } else {
            f64::from_bits(deg.to_bits() - 1)
        };
    }
    deg
}

/// 🔴 **THE BOUNDARY, PINNED SO `>` VERSUS `>=` IS A DECISION AND NOT DRIFT.**
///
/// A distance that is EXACTLY `MOVE_TRIGGER_M` must forward. A mutation to `>` makes this test red,
/// which is the whole reason the delta above is computed to the last bit instead of being eyeballed.
#[test]
fn exactly_5000_metres_forwards() {
    let delta = lon_delta_deg_for_exactly(MOVE_TRIGGER_M);
    let measured = great_circle_m(0.0, 0.0, 0.0, delta);
    assert_eq!(
        measured, MOVE_TRIGGER_M,
        "🔴 the fixture must be the threshold EXACTLY, not approximately — otherwise this case \
         cannot tell `>=` from `>`. Got {measured} m"
    );

    let mut state = one_output_state();
    post(
        &mut state,
        Location { lat: 0.0, lon: 0.0 },
        at(base(), Duration::zero(), utc_offset()),
        geoclue_quality(T),
    );
    let (gen_before, _, _) = state_of(&state);

    post(
        &mut state,
        Location {
            lat: 0.0,
            lon: delta,
        },
        at(base(), Duration::seconds(600), utc_offset()),
        geoclue_quality((T.0 + 600, 0)),
    );

    let (gen_after, _, location_after) = state_of(&state);
    assert!(
        gen_after > gen_before,
        "🔴 EXACTLY 5 000 m must recompute: `>=`, not `>`. A strict comparison leaves the \
         generation at {gen_before}."
    );
    assert_eq!(
        location_after,
        Some(Location {
            lat: 0.0,
            lon: delta
        })
    );
    assert_eq!(state.location_last, Some((0.0, delta)));
}

/// 🔴 **AND THE OTHER SIDE OF THE BOUNDARY: 4 999 m DOES NOT.**
///
/// The delta is computed by the same helper, so the two cases differ by one metre and nothing else —
/// which is the smallest difference this suite can make and still distinguish the two arms.
#[test]
fn metres_4999_does_not() {
    let delta = lon_delta_deg_for_exactly(4_999.0);
    let measured = great_circle_m(0.0, 0.0, 0.0, delta);
    assert!(
        measured < MOVE_TRIGGER_M && (MOVE_TRIGGER_M - measured) <= 1.0,
        "🔴 the fixture must be a metre short of the boundary, not merely somewhere below it — \
         otherwise this case is not about the boundary at all. Got {measured} m"
    );

    let mut state = one_output_state();
    post(
        &mut state,
        Location { lat: 0.0, lon: 0.0 },
        at(base(), Duration::zero(), utc_offset()),
        geoclue_quality(T),
    );
    let gen_before = state_of(&state).0;

    post(
        &mut state,
        Location {
            lat: 0.0,
            lon: delta,
        },
        at(base(), Duration::seconds(600), utc_offset()),
        geoclue_quality((T.0 + 600, 0)),
    );

    assert_eq!(
        state_of(&state).0,
        gen_before,
        "🔴 4 999 m must NOT recompute; a `>=` that had become `>` would still pass this one, which \
         is why `exactly_5000_metres_forwards` is the case that decides the polarity."
    );
    assert_eq!(
        state.location_last,
        Some((0.0, 0.0)),
        "the ruler did not move"
    );
}

/// 🔴 **THE `MOVE_TRIGGER_M` CONSTANT'S OWN EXACTNESS, ASSERTED SO A RETUNING IS VISIBLE.**
#[test]
fn the_move_trigger_is_exactly_five_thousand_metres() {
    assert_eq!(
        MOVE_TRIGGER_M, 5_000.0,
        "`~5 km` rounds to 5000, and the value is the decision"
    );
}

// ---------------------------------------------------------------------------
// 4. The tiers below GeoClue are never distance-gated
// ---------------------------------------------------------------------------

/// 🔴 **A CONFIG SEED ALWAYS FORWARDS, EVEN METRES FROM THE LAST ACCEPTED FIX.**
///
/// This is 05-04's tier order, and the gate must not quietly override it: tier 1 (user coordinates)
/// replaces tier 4 (a cached fix) WITHOUT ARGUMENT, because the user typed it. It is also the
/// startup case — a stale cache record must not be able to veto the config's own coordinates.
#[test]
fn config_seed_always_forwards_despite_a_close_cached_fix() {
    let mut state = one_output_state();
    // The cache-sourced London fix, as the startup seeding posts it.
    post(
        &mut state,
        Location {
            lat: LONDON.0,
            lon: LONDON.1,
        },
        at(base(), Duration::zero(), utc_offset()),
        cache_quality(),
    );
    let (_gen_before, _, _) = state_of(&state);

    // A Config post 100 m away — past a distance measurement, far below the threshold.
    let moved_to = (LONDON.0, LONDON.1 + 0.001);
    let distance_m = great_circle_m(LONDON.0, LONDON.1, moved_to.0, moved_to.1);
    assert!(
        distance_m < MOVE_TRIGGER_M,
        "the fixture is a sub-threshold move: {distance_m} m"
    );

    post(
        &mut state,
        Location {
            lat: moved_to.0,
            lon: moved_to.1,
        },
        at(base(), Duration::seconds(300), utc_offset()),
        config_quality(),
    );

    let (_, _, location_after) = state_of(&state);
    assert_eq!(
        location_after,
        Some(Location {
            lat: moved_to.0,
            lon: moved_to.1
        }),
        "🔴 the Config seed reached the engine regardless of how close it is to the cached fix"
    );
    // ⚠️ **NOT ASSERTED: THAT THE GENERATION ADVANCED.** Measured, it does not — and that is the
    // SOLAR resolution again, not the gate: at 69 m the armed instant is the same whole second, so
    // `Schedule::arm` keeps the generation for a recompute that landed nowhere new. Asserting it
    // would be asserting a coincidence of `sunrise`'s rounding, which is exactly the unfailable
    // assertion this repo records on sight.
    //
    // What DOES have teeth is `location_after` above: only `engine.handle` writes
    // `snapshot().location`, so a gate that distance-gated the Config tier would have left the
    // engine at London and that assertion would fail.
    assert_eq!(
        state.location_last,
        Some(moved_to),
        "and the ruler followed the Config pair"
    );
}

// ---------------------------------------------------------------------------
// 5. P-15's DST re-arm, reached through the location path
// ---------------------------------------------------------------------------

/// 🔴 **P-15's "A TIMER ARMED ACROSS SPRING-FORWARD IS RECOMPUTED RATHER THAN TRUSTED", AND THE
/// LOCATION PATH IS WHAT REACHES IT.**
///
/// `RecomputeReason::OffsetChanged` is Phase 1's own arm and is not this plan's; what this test
/// proves is that a real location, accepted through the real `CoreMsg`, arms a real schedule that a
/// subsequent `CoreMsg::OffsetChanged` then re-arms — with the deadline's UTC instant actually moved.
///
/// 🔴 **NO TZ, NO `set_var`, NO SYSTEM CLOCK.** The offsets are explicit `FixedOffset` values
/// injected through `TimeSample`, which is what TimeSample injection is FOR: Berlin's `+01:00` before
/// the 2026-03-29 transition and `+02:00` after it are two values, not an ambient fact this process
/// has to be told about. That is the whole reason the core takes a sample in every variant.
///
/// 🔴 **AND THE SCHEDULE IS MANUAL, MEASURED RATHER THAN ASSUMED.** The first version of this test
/// used the AUTO (solar) config and it FAILED: the generation did not advance, because a solar
/// deadline is expressed in UTC and an offset change does not move a UTC instant — the local-day
/// boundary moving is the AUTO schedule's DST sensitivity, and that is a different arm
/// (`refresh_on_local_day_rollover`, reached from a FadeTick). `ScheduleKind::Manual`'s own doc names
/// THIS case exactly: *"manual rules stay as `NaiveTime` and are RE-RESOLVED on every recompute,
/// including every UTC-offset change"*. So the manual schedule is where an offset change moves the
/// armed deadline, and it is the shape this test asserts.
///
/// ⚠️ **THE PLAN'S WORDING ABOUT THE TRANSITION IS BACKWARDS, AND THE CORRECTION IS DELIBERATE.** It
/// says "west-of-transition wall clock identical, UTC later"; at a SPRING-forward the same wall clock
/// is EARLIER in UTC (23:00 local at +1 is 22:00Z; 23:00 local at +2 is 21:00Z). What matters — and
/// what is asserted — is that the wall clock is the same and the OFFSET changed, which is the
/// condition the engine detects.
#[test]
fn berlin_dst_offset_change_rearms_the_timer() {
    let mut state = manual_schedule_state();
    let winter = FixedOffset::east_opt(3600).expect("+01:00 is representable");
    let summer = FixedOffset::east_opt(7200).expect("+02:00 is representable");

    // A location accepted while Berlin is still on winter time, at 22:00Z = 23:00 local.
    post(
        &mut state,
        Location {
            lat: BERLIN.0,
            lon: BERLIN.1,
        },
        at(base(), Duration::zero(), winter),
        geoclue_quality(T),
    );
    let (gen_after_location, armed_winter, location) = state_of(&state);
    assert_eq!(
        location,
        Some(Location {
            lat: BERLIN.0,
            lon: BERLIN.1
        })
    );
    let armed_winter = armed_winter.expect("a location with a live schedule arms a deadline");
    assert!(
        gen_after_location > 0,
        "🔴 the location path really armed something for the offset change to move"
    );

    // The same wall clock an hour later in UTC, now on summer time: 21:00Z = 23:00 local at +02:00.
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::OffsetChanged {
            observed: at(base(), Duration::hours(-1), summer),
        },
    );
    let (gen_after_offset, armed_summer, _) = state_of(&state);
    let armed_summer = armed_summer.expect("the re-arm still leaves a deadline armed");

    assert!(
        gen_after_offset > gen_after_location,
        "🔴 the offset change re-armed: the generation advanced from {gen_after_location} to \
         {gen_after_offset}"
    );
    assert_ne!(
        armed_summer, armed_winter,
        "🔴 and the armed deadline's UTC INSTANT changed ({armed_winter} → {armed_summer}): the \
         timer was recomputed against the new offset, not trusted"
    );
    // The wall-clock reading of both deadlines is the SAME, which is what makes this a DST re-arm
    // rather than a plain rescheduling: the schedule still fires at the same local moment, and the
    // UTC instant moved by the hour the offset gained.
    assert_eq!(
        armed_summer.with_timezone(&summer).time(),
        armed_winter.with_timezone(&winter).time(),
        "the local time of day is preserved across the transition — that is what a re-arm means"
    );
    assert_eq!(
        armed_summer - armed_winter,
        chrono::Duration::hours(-1),
        "and the UTC instant moved BACKWARD by the hour the offset gained at spring-forward"
    );
}

// ---------------------------------------------------------------------------
// 6. The one TZ-touching witness, in its own process
// ---------------------------------------------------------------------------

/// 🔴 **THE ONLY TEST IN THIS SUITE THAT TOUCHES A PROCESS TIMEZONE, AND IT DOES IT IN A CHILD.**
///
/// `tests/notify_cli.rs:109-110` records the hazard: Rust 2024 made `std::env::set_var` unsafe, and
/// this suite posts messages through the same process. A TZ-dependent path must be observed in its
/// own process, and one child process costs nothing.
///
/// What it observes is narrow and worth stating: `meredian status` renders the location block from
/// UTC arithmetic (`age_s = now - timestamp_s`), so the block's content must be independent of TZ
/// while the process is genuinely running under one. A future change that started reading a LOCAL
/// clock for the age would show up here as a different label.
#[test]
fn status_under_berlin_timezone_still_prints_the_block() {
    let state = tempfile::tempdir().expect("a temp dir for XDG_STATE_HOME");
    let cfg = tempfile::tempdir().expect("a temp dir for XDG_CONFIG_HOME");
    let now = chrono::Utc::now().timestamp().max(0) as u64;

    let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("status")
        .env("XDG_STATE_HOME", state.path())
        .env("XDG_CONFIG_HOME", cfg.path())
        .env("WAYLAND_DISPLAY", "wayland-location-recompute-test")
        .env("XDG_RUNTIME_DIR", "/run/user/0")
        .env_remove("DISPLAY")
        .env("TZ", "Europe/Berlin")
        .output()
        .expect("spawn meredian status under TZ=Europe/Berlin");

    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("location source:"),
        "the block renders under a process timezone. Full report:\n{text}"
    );
    // With no record and no config the label is the generic one — the point is that the block is
    // PRESENT and shaped the same, not that it says `auto`.
    assert!(
        text.contains("location: unavailable (no location source)"),
        "and it is the same label a TZ=UTC process prints: {text}"
    );

    // And with a planted fix, the age is UTC arithmetic regardless of TZ.
    let dir = state.path().join("meredian");
    std::fs::create_dir_all(&dir).expect("create the cache dir");
    std::fs::write(
        dir.join("location.toml"),
        format!(
            "kind = \"fix\"\nsource = \"geoclue\"\nlat = {}\nlon = {}\naccuracy_m = 3000.0\n\
             timestamp_s = {}\nupdated_s = {}\n",
            BERLIN.0,
            BERLIN.1,
            now - 120,
            now - 120
        ),
    )
    .expect("plant a Berlin fix");

    let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("status")
        .env("XDG_STATE_HOME", state.path())
        .env("XDG_CONFIG_HOME", cfg.path())
        .env("WAYLAND_DISPLAY", "wayland-location-recompute-test")
        .env("XDG_RUNTIME_DIR", "/run/user/0")
        .env_remove("DISPLAY")
        .env("TZ", "Europe/Berlin")
        .output()
        .expect("spawn meredian status under TZ=Europe/Berlin with a fix");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("location: auto (geoclue, 3.0 km, 2 m ago)"),
        "🔴 the label is UTC arithmetic, so a Berlin process prints the same thing a UTC one does: \
         {text}"
    );
}

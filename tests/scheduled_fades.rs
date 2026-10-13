//! 09-02 / audit F2 — the SCHEDULED fade DIRECTION, witnessed at the engine level.
//!
//! Run with `cargo test --test scheduled_fades`. NEVER `--lib`: this is an integration target and
//! `--lib` would silently skip it (the trap `tests/control_client.rs` and `tests/control_interface.rs`
//! record).
//!
//! # WHAT THIS FILE PROVES, AND WHY IT IS A FILE OF ITS OWN
//!
//! Audit F2: `TransitionTimerFired` faded toward `tint_target` UNCONDITIONALLY, so the `off`
//! boundary never cooled the screen; and the manual schedule's stored phase was INVERTED relative
//! to the wall clock (measured: a bare `Startup` at noon local read `Night`; after the `on`
//! boundary fired it read `Day`). 09-02 fixed both halves together — the arm now chooses its
//! target by phase (`(Override::None, Night) => tint_target`, else `Mat3::IDENTITY`), and
//! `resolve_next`'s Manual arm derives the phase from the wall-clock rules on every
//! recompute/advance — because applying a phase table to an inverted phase would have inverted
//! every manual fade.
//!
//! These are the ENGINE-level direction witnesses. Each drives a real [`Engine`] through
//! `Input::Startup` and the schedule's REAL armed deadline, read back out of `snapshot()` rather
//! than hard-coded, through the PUBLIC core API only. `tests/status_honesty.rs` owns the
//! daemon-status half of the same claim; this file owns the screen half.
//!
//! # THE FIXTURE, AND WHY EVERY DEADLINE IS READ FROM THE ENGINE
//!
//! Manual `on` = 18:00 / `off` = 06:00 at a fixed −04:00 offset, a 30-minute smoothstep fade to
//! 3500 K. `Startup` at 12:00 local is the Day half, so the first armed deadline is today's `on`
//! = 2026-10-05T22:00Z; firing it enters Night and arms tomorrow's `off` = 2026-10-06T10:00Z.
//!
//! ⚠️ **A STALE FIRE IS SILENTLY IGNORED** (`src/core/engine.rs`'s stale arm: no error, no frame,
//! no re-arm), so a hard-coded `TimerGeneration` that happened to be stale would make every
//! assertion below a green test of an engine that never advanced. `fire_the_armed_deadline` reads
//! `schedule.{armed_at_utc, generation}` from the snapshot for exactly that reason, and the phase
//! preconditions below are what catch a fixture that drifted.

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::fade::FadeState;
use meredian::core::mat3::Mat3;
use meredian::core::phase::Phase;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState};

/// The fade length every fixture shares, so the mid-fade arithmetic cannot drift.
const FADE_SECS: i64 = 1800;

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

fn utc_at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
        .single()
        .expect("a unique UTC instant")
}

fn sample(utc: DateTime<Utc>) -> TimeSample {
    TimeSample {
        utc_now: utc,
        offset: offset(),
        // `None` keeps CORE-13's skew detector out of these fixtures: the fades here are driven
        // by civil instants alone, and a monotonic reading would make the long jumps between
        // boundaries (12 h from the on-fade to the off boundary) look like suspend/resume.
        monotonic_elapsed: None,
    }
}

/// 2026-10-05 12:00 local — a DAY instant (the manual rule's `on`/`off` bracket it).
fn noon_local() -> DateTime<Utc> {
    utc_at(2026, 10, 5, 16, 0)
}

/// 2026-10-05 18:00 local — the `on` boundary, the fade START to Night.
fn on_local() -> DateTime<Utc> {
    utc_at(2026, 10, 5, 22, 0)
}

/// 2026-10-06 06:00 local — the next `off` boundary, the fade START to Day.
fn off_local() -> DateTime<Utc> {
    utc_at(2026, 10, 6, 10, 0)
}

/// 3500 K at intensity 1.0 over a manual 18:00/06:00 schedule, a 30-minute smoothstep fade.
fn core_config() -> CoreConfig {
    CoreConfig {
        tint: TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
        },
        fade: FadeConfig {
            duration_secs: FADE_SECS as u32,
            curve: CurveKind::Smoothstep,
        },
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

/// A real [`Engine`] that has just started at `now`.
fn engine_at(now: DateTime<Utc>) -> Engine {
    let mut engine = Engine::new(core_config());
    engine.handle(Input::Startup(sample(now)));
    engine
}

/// Fire the schedule's REAL armed deadline, and return its instant.
///
/// Both fields come from the snapshot, never from a literal — see the module doc's stale-fire
/// warning. A fire at the observed instant is what a live daemon does: the callback carries the
/// instant it was delivered at, not a pre-computed midpoint.
fn fire_the_armed_deadline(engine: &mut Engine) -> DateTime<Utc> {
    let snapshot = engine.snapshot();
    let armed = snapshot
        .schedule
        .armed_at_utc
        .expect("the schedule has an armed deadline");
    engine.handle(Input::TransitionTimerFired {
        generation: snapshot.schedule.generation,
        observed: sample(armed),
    });
    armed
}

/// One fade tick at `at`.
fn tick(engine: &mut Engine, at: DateTime<Utc>) {
    let _ = engine.handle(Input::FadeTick {
        observed: sample(at),
    });
}

// ---------------------------------------------------------------------------
// 1. The `on` boundary warms
// ---------------------------------------------------------------------------

/// 🔴 **A SCHEDULED `on` TRANSITION FADES TOWARD THE TINT — F2's first direction.**
///
/// A fire at the schedule's own armed `on` deadline must start a fade TOWARD the tint: mid-fade the
/// matrix is neither endpoint, `progress` is strictly inside `(0, 1)`, and the daemon's own
/// predicate reads the direction as `"warm"`. The preconditions make the claim non-vacuous: before
/// the fire the screen is the IDENTITY and the armed deadline is the `on` boundary.
#[test]
fn a_scheduled_on_transition_fades_toward_the_tint() {
    let mut engine = engine_at(noon_local());

    // PRECONDITIONS: the Day half, a neutral screen, and the `on` boundary armed.
    let before = engine.snapshot();
    assert_eq!(
        before.schedule.phase,
        Phase::Day,
        "12:00 local is the Day half — 09-02's derivation"
    );
    assert_eq!(before.current, Mat3::IDENTITY, "nothing has tinted yet");
    assert_eq!(
        before.schedule.armed_at_utc,
        Some(on_local()),
        "the first deadline is the `on` boundary"
    );

    let at = fire_the_armed_deadline(&mut engine);
    assert_eq!(
        at,
        on_local(),
        "the armed deadline really was the `on` boundary"
    );

    // MID-FADE: half of FADE_SECS in.
    tick(&mut engine, at + Duration::seconds(FADE_SECS / 2));
    let mid = engine.snapshot();
    assert_eq!(
        mid.fade,
        FadeState::FadingIn,
        "the fade is heading toward the tint"
    );
    assert!(
        mid.progress > 0.0 && mid.progress < 1.0,
        "strictly inside the ramp; got {}",
        mid.progress
    );
    assert_ne!(
        mid.current,
        Mat3::IDENTITY,
        "the fade has left the neutral endpoint"
    );
    assert_ne!(
        mid.current, mid.target,
        "and has not arrived at the tint yet"
    );
    assert_eq!(
        daemon::describe_matrix(&mid.target),
        "warm",
        "the endpoint it is moving toward is the configured tint"
    );
    assert_eq!(
        daemon::describe_matrix(&mid.current),
        "warm",
        "🔴 THE DIRECTION: the screen is moving TOWARD the tint, not away from it"
    );
}

// ---------------------------------------------------------------------------
// 2. The `off` boundary cools — the direction F2 broke
// ---------------------------------------------------------------------------

/// 🔴 **A SCHEDULED `off` TRANSITION COOLS TO IDENTITY — F2's second direction, the one that was
/// BROKEN.**
///
/// Continue past the on-fade, then fire the schedule's NEXT armed deadline (tomorrow's `off`): the
/// fade must run toward the IDENTITY — `FadingOut` mid-flight, terminal `Idle` at the end, and a
/// neutral matrix. Before 09-02 this fire faded toward the tint like every other one, so the
/// screen never cooled at all.
#[test]
fn a_scheduled_off_transition_cools_to_identity() {
    let mut engine = engine_at(noon_local());

    // Drive the on-fade to completion, so the screen really is warm before the off boundary.
    let on_at = fire_the_armed_deadline(&mut engine);
    tick(&mut engine, on_at + Duration::seconds(FADE_SECS));
    let warm = engine.snapshot();
    assert_eq!(
        warm.current, warm.target,
        "the on-fade has arrived at the tint"
    );
    assert_ne!(
        warm.current,
        Mat3::IDENTITY,
        "sanity: the tint is not the identity"
    );

    let off_at = fire_the_armed_deadline(&mut engine);
    assert_eq!(off_at, off_local(), "the next boundary is `off`");

    // MID-FADE: the direction is OUT.
    tick(&mut engine, off_at + Duration::seconds(FADE_SECS / 2));
    let mid = engine.snapshot();
    assert_eq!(
        mid.fade,
        FadeState::FadingOut,
        "the fade is heading toward the identity"
    );
    assert!(
        mid.progress > 0.0 && mid.progress < 1.0,
        "strictly inside the ramp; got {}",
        mid.progress
    );
    assert_ne!(mid.current, Mat3::IDENTITY, "still on the way out");
    assert_ne!(mid.current, mid.target, "and no longer at the tint");

    // PAST THE FADE: cooled and terminal.
    tick(&mut engine, off_at + Duration::seconds(FADE_SECS));
    let after = engine.snapshot();
    assert_eq!(
        after.current,
        Mat3::IDENTITY,
        "🔴 THE FIX: the `off` boundary COOLED the screen to the identity"
    );
    assert_eq!(
        after.fade,
        FadeState::Idle,
        "and the fade is terminal — Idle is the tint-off resting state"
    );
    assert_eq!(daemon::describe_matrix(&after.current), "neutral");
}

// ---------------------------------------------------------------------------
// 3. The manual phase is not inverted
// ---------------------------------------------------------------------------

/// 🔴 **THE MANUAL PHASE IS NOT INVERTED — the measured claim 09-02's probe recorded.**
///
/// Three instants, one property: the STORED phase the schedule derives must be TRUE at the wall
/// clock. Pre-09-02, `Startup` at 12:00 local read `Night` (the seed) and a fire at the `on`
/// boundary flipped it to `Day` (the inversion); both are asserted against here, and the next
/// armed deadline after the `on` fire is the evidence that the derivation and the boundary
/// mapping compose correctly (it must be `off`, the boundary that ENDS the half just entered).
#[test]
fn the_manual_phase_is_not_inverted() {
    // 12:00 local — the Day half, at a BARE `Startup`.
    let noon = engine_at(noon_local());
    assert_eq!(
        noon.snapshot().schedule.phase,
        Phase::Day,
        "🔴 a bare Startup at 12:00 local DERIVES Day (the pre-09-02 seed read Night)"
    );
    assert_eq!(
        noon.snapshot().phase,
        Phase::Day,
        "and the computed phase agrees — for a Manual rule the two are one field"
    );

    // 19:00 local — the Night half, at a bare `Startup`.
    let evening = engine_at(utc_at(2026, 10, 5, 23, 0));
    assert_eq!(
        evening.snapshot().schedule.phase,
        Phase::Night,
        "19:00 local is inside the 18:00→06:00 Night half"
    );

    // A fire at the `on` boundary: we are ALREADY Night there (half-open, as `phase_at` is), and
    // the next boundary is `off` — the one that ends the half the fire just entered.
    let mut engine = engine_at(noon_local());
    let at = fire_the_armed_deadline(&mut engine);
    assert_eq!(at, on_local(), "sanity: the fire is the `on` boundary");
    let after = engine.snapshot();
    assert_eq!(
        after.schedule.phase,
        Phase::Night,
        "🔴 at the `on` instant we are ALREADY Night — the pre-09-02 flip left Day here"
    );
    assert_eq!(
        after.schedule.armed_at_utc,
        Some(off_local()),
        "and the next deadline is `off`, the boundary that ENDS the Night half"
    );
}

// ---------------------------------------------------------------------------
// 4. `desired` follows the screen through a scheduled transition
// ---------------------------------------------------------------------------

/// 🔴 **`desired` FOLLOWS THE SCREEN THROUGH A SCHEDULED TRANSITION — RESILIENCE-4's latent half
/// (F2).**
///
/// The same two boundaries, read through the daemon's own word: an `AppState` around the engine
/// (the shape `tests/status_honesty.rs` established) and `status_extras().desired` after each fade
/// settles. After the on-fade the screen is warm and the daemon says `"warm"`; after the off-fade
/// the screen is the identity and the daemon says `"neutral"`. Before 09-02 `desired` read `"warm"`
/// for the whole day, because the phase never reached Day and the fade never cooled.
#[test]
fn desired_follows_the_screen_through_a_scheduled_transition() {
    let mut state = AppState::new(
        Engine::new(core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(FADE_SECS),
    );
    state.engine.handle(Input::Startup(sample(noon_local())));
    assert_eq!(
        state.status_extras().desired,
        "neutral",
        "precondition: the Day half aims neutral"
    );

    // --- the `on` boundary: the screen warms, and the daemon's word agrees ---
    let on_at = fire_the_armed_deadline(&mut state.engine);
    tick(&mut state.engine, on_at + Duration::seconds(FADE_SECS));
    assert_eq!(
        daemon::describe_matrix(&state.engine.snapshot().current),
        "warm",
        "the screen is warm after the on-fade"
    );
    assert_eq!(
        state.status_extras().desired,
        "warm",
        "🔴 and `desired` agrees with the screen after an ON transition"
    );
    assert_eq!(
        state.status_extras().desired,
        daemon::describe_matrix(&state.engine.snapshot().current),
        "desired follows the SCREEN, not the configuration"
    );

    // --- the `off` boundary: the screen cools, and the daemon's word agrees ---
    let off_at = fire_the_armed_deadline(&mut state.engine);
    tick(&mut state.engine, off_at + Duration::seconds(FADE_SECS));
    assert_eq!(
        state.engine.snapshot().current,
        Mat3::IDENTITY,
        "the screen is the identity after the off-fade"
    );
    assert_eq!(
        state.status_extras().desired,
        "neutral",
        "🔴 and `desired` agrees with the screen after an OFF transition — the half F2 broke"
    );
}

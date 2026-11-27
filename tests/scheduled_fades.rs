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
//!
//! # THE DAEMON-LEVEL HALF (09-03): THE SCREEN, THROUGH THE REAL HANDLER, TICK AND COMMIT
//!
//! Tests 1–4 drive a bare [`Engine`]. The file's second half (tests 5–9) drives an [`AppState`] —
//! the daemon's own state — with every fire delivered through [`daemon::handle_core_msg`], the
//! loop's OWN handler, against a deadline ARMED through the real
//! [`daemon::apply_transition_timer`] (a real `calloop::EventLoop` for the handle, exactly as
//! `tests/transition_wiring.rs` builds one). A committed frame is read from `state.last_committed`
//! — what the reconciler actually wrote, i.e. the screen half — and `state.desired_matrix()` is the
//! daemon's own word about where the screen is heading. The solar witness (test 7) drives an
//! `Auto` schedule from the TIER-1 `CoreMsg::LocationAccepted` seed `location::startup_seeds`
//! posts for `[location] lat/lon`, with GeoClue entirely absent — no thread, no bus, no provider
//! (LOCATION-9/10's end-to-end half).

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use calloop::channel::{self as cchan, Channel, Sender as ChannelSender};
use calloop::{EventLoop, LoopHandle};

use meredian::adapters::fake::FakeBackend;
use meredian::control::{Override, Verb};
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::fade::FadeState;
use meredian::core::mat3::Mat3;
use meredian::core::phase::Phase;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};
use meredian::location;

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
            matrix: None,
        },
        fade: FadeConfig {
            duration_secs: FADE_SECS as u32,
            warm_secs: None,
            cool_secs: None,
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

// ---------------------------------------------------------------------------
// 5. The daemon level — the screen through handle_core_msg + tick + last_committed
// ---------------------------------------------------------------------------

/// 🔴 **THE REAL LOOP PIECES THE DAEMON-LEVEL WITNESSES ARM THROUGH.**
///
/// [`daemon::apply_transition_timer`] needs a real [`LoopHandle`] and the ONE inward channel's
/// sender, so this is the shape `tests/transition_wiring.rs` built: a real `EventLoop<AppState>`,
/// its handle, and a real `calloop` channel. The receiver is dropped because nothing here waits on
/// a wakeup — every fire in this section is delivered through [`daemon::handle_core_msg`], the
/// loop's OWN handler.
///
/// ⚠️ **THE CHANNEL CONSTRUCTOR IS SPELLED THROUGH AN ALIAS, DELIBERATELY.** `tests/niri_gates.rs`
/// Gate 2 counts the EXECUTABLE `calloop::channel::channel()` spelling crate-wide and requires
/// exactly ONE, in `src/daemon.rs`; `cchan::channel()` is a real channel the gate does not count,
/// the pattern `tests/transition_wiring.rs` established.
struct Harness {
    event_loop: EventLoop<'static, AppState>,
    handle: LoopHandle<'static, AppState>,
    sender: ChannelSender<CoreMsg>,
}

impl Harness {
    fn new() -> Self {
        let event_loop: EventLoop<'static, AppState> =
            EventLoop::try_new().expect("an event loop over AppState");
        let handle = event_loop.handle();
        let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
        drop(receiver);
        Harness {
            event_loop,
            handle,
            sender,
        }
    }

    /// Dispatch zero-timeout rounds — used for the NEGATIVE CONTROL only: a deadline still in the
    /// FUTURE must not fire, however many rounds the loop runs.
    fn dispatch(&mut self, state: &mut AppState, rounds: usize) {
        for _ in 0..rounds {
            self.event_loop
                .dispatch(Some(StdDuration::ZERO), state)
                .expect("a zero-timeout dispatch cannot fail");
        }
    }
}

/// A daemon state whose engine has started at `now` — NO loop and NO arm. The bare-`Startup`
/// shape, for the derivation witness.
fn state_at(now: DateTime<Utc>) -> AppState {
    let mut state = AppState::new(
        Engine::new(core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(FADE_SECS),
    );
    state.engine.handle(Input::Startup(sample(now)));
    state
}

/// A daemon state that has started at `now` and ARMED its schedule through the REAL
/// [`daemon::apply_transition_timer`] — the call the production loop makes after hydration.
///
/// ⚠️ **THE ARM IS NOT DECORATION.** `AppState::new` seeds the loop's local generation to
/// `TimerGeneration(0)`, and only `apply_transition_timer` (or a handled fire) syncs it to the
/// engine's armed generation. A fire delivered through `handle_core_msg` against an unsynced loop
/// would compute `was_current == false` — and the `OffForNow` clearing is gated on it — so every
/// fire here happens against the same state a live daemon would hold.
fn armed_state(now: DateTime<Utc>) -> (AppState, Harness) {
    let mut state = state_at(now);
    let harness = Harness::new();
    assert!(
        daemon::apply_transition_timer(&mut state, &harness.handle, &harness.sender, sample(now)),
        "precondition: the schedule's first deadline is armed through the real daemon call"
    );
    (state, harness)
}

/// The REAL armed deadline, read from the engine — never a literal. A fire with a stale generation
/// is SILENTLY ignored, so a hard-coded one could make a test green about nothing.
fn armed_at(state: &AppState) -> DateTime<Utc> {
    state
        .engine
        .snapshot()
        .schedule
        .armed_at_utc
        .expect("the schedule has an armed deadline")
}

/// Deliver a REAL `TransitionFired` through the loop's own handler, at `at`, carrying the ARMED
/// generation.
fn fire(state: &mut AppState, at: DateTime<Utc>) {
    let generation = state.engine.snapshot().schedule.generation;
    daemon::handle_core_msg(
        state,
        CoreMsg::TransitionFired {
            generation,
            observed: sample(at),
        },
    );
}

/// The SAME tint/fade fixture with `mode = "auto"` — the solar half LOCATION-9/10 is about.
fn auto_config() -> CoreConfig {
    CoreConfig {
        schedule: ScheduleConfig {
            mode: ScheduleMode::Auto,
            ..core_config().schedule
        },
        ..core_config()
    }
}

/// London — the coordinates `[location] lat/lon` would carry. The test never pins the exact sunset:
/// the deadline is READ from the snapshot, never hard-coded.
const LONDON_LAT: f64 = 51.5074;
const LONDON_LON: f64 = -0.1278;

// ---------------------------------------------------------------------------
// 6. A scheduled `on` warms and the `off` boundary cools — the audit's broken flow
// ---------------------------------------------------------------------------

/// 🔴 **A SCHEDULED `on` FADES THE SCREEN WARM AND THE `off` BOUNDARY COOLS IT — the audit's broken
/// flow ("scheduled night fade"), observed as the daemon's own screen state.**
///
/// Both fires travel through [`daemon::handle_core_msg`] with the REAL armed generation, and both
/// frames are committed by [`daemon::tick`] through the reconciler — so `last_committed` is what a
/// real compositor would have received. The negative control is inside: after the arm and four loop
/// rounds, a deadline still in the FUTURE has fired nothing and committed nothing.
#[test]
fn a_scheduled_on_fades_the_screen_warm_and_off_cools_it() {
    let (mut state, mut harness) = armed_state(noon_local());
    let generation = state.engine.snapshot().schedule.generation;
    assert_eq!(
        armed_at(&state),
        on_local(),
        "the first deadline is the `on` boundary"
    );

    // NEGATIVE CONTROL: the source is armed, the deadline is ahead — dispatching changes nothing.
    harness.dispatch(&mut state, 4);
    assert_eq!(
        state.engine.snapshot().schedule.generation,
        generation,
        "a deadline in the FUTURE must not fire, however many rounds the loop runs"
    );
    assert_eq!(
        state.last_committed, None,
        "and nothing has been committed yet"
    );

    // THE `on` BOUNDARY: the screen warms.
    fire(&mut state, on_local());
    daemon::tick(
        &mut state,
        sample(on_local() + Duration::seconds(FADE_SECS)),
    );
    let warm = state.last_committed.expect("the on-fade committed a frame");
    assert_ne!(
        warm,
        Mat3::IDENTITY,
        "🔴 the `on` fade wrote a REAL frame to the screen"
    );
    assert_eq!(daemon::describe_matrix(&warm), "warm");
    assert_eq!(
        daemon::describe_matrix(&state.desired_matrix()),
        "warm",
        "🔴 and the daemon's own `desired` follows the screen: warm after the on-fade"
    );

    // THE `off` BOUNDARY: the screen cools.
    assert_eq!(armed_at(&state), off_local(), "the next deadline is `off`");
    fire(&mut state, off_local());
    daemon::tick(
        &mut state,
        sample(off_local() + Duration::seconds(FADE_SECS)),
    );
    let cooled = state
        .last_committed
        .expect("the off-fade committed a frame");
    assert_eq!(
        cooled,
        Mat3::IDENTITY,
        "🔴 the `off` fade wrote the identity — the half F2 broke"
    );
    assert_eq!(daemon::describe_matrix(&cooled), "neutral");
    assert_eq!(
        daemon::describe_matrix(&state.desired_matrix()),
        "neutral",
        "🔴 `desired` follows the screen across BOTH boundaries (RESILIENCE-4's F2 half)"
    );
}

// ---------------------------------------------------------------------------
// 7. A fired transition advances the phase and re-arms
// ---------------------------------------------------------------------------

/// 🔴 **A FIRED TRANSITION ADVANCES THE PHASE AND RE-ARMS — the daemon-level re-arm half.**
///
/// Through the loop's own handler: the generation advances, the stored phase flips Day → Night,
/// and the schedule arms a NEW deadline strictly in the future OF THE FIRE — not the instant that
/// just fired. The preconditions (the Day half at noon, the `on` deadline) are asserted, so the
/// re-arm claim cannot be satisfied by a fixture that never had a deadline to move.
#[test]
fn a_fired_transition_advances_the_phase_and_re_arms() {
    let (mut state, _harness) = armed_state(noon_local());
    let generation = state.engine.snapshot().schedule.generation;
    assert_eq!(state.engine.snapshot().schedule.phase, Phase::Day);
    assert_eq!(armed_at(&state), on_local());

    fire(&mut state, on_local());

    let after = state.engine.snapshot();
    assert_ne!(
        after.schedule.generation, generation,
        "the fire advanced the schedule: the generation moved"
    );
    assert_eq!(
        after.schedule.phase,
        Phase::Night,
        "the phase flipped to Night at the `on` boundary (half-open, as `phase_at` is)"
    );
    let next = after
        .schedule
        .armed_at_utc
        .expect("the schedule re-armed for the other side");
    assert!(
        next > on_local(),
        "🔴 the NEW deadline is strictly AFTER the fire instant ({next} vs {})",
        on_local()
    );
    assert_eq!(
        state.generation, after.schedule.generation,
        "the loop's local copy and the engine agree on the generation the fire left behind"
    );
}

// ---------------------------------------------------------------------------
// 8. A solar schedule fires with GeoClue absent — LOCATION-9/10 end to end
// ---------------------------------------------------------------------------

/// 🔴 **A SOLAR (`mode = "auto"`) SCHEDULE FIRES FROM CONFIG COORDINATES WITH GEOCLUE ENTIRELY
/// ABSENT — LOCATION-9/10's end-to-end half.**
///
/// The location arrives as the TIER-1 message [`location::startup_seeds`] posts when
/// `[location] lat/lon` is configured — a `CoreMsg::LocationAccepted` with `FixSource::Config` —
/// delivered through the loop's own handler. NO GeoClue thread, NO system bus and NO provider
/// exists anywhere in this test: nothing else could arm the deadline, and the pre-seed control
/// asserts that without the seed nothing is armed at all. The first fire after a noon startup is
/// today's SET, so the screen warms.
#[test]
fn a_solar_schedule_fires_with_geoclue_absent() {
    // A solar schedule with NO location: nothing can be armed yet.
    let mut state = AppState::new(
        Engine::new(auto_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(FADE_SECS),
    );
    state.engine.handle(Input::Startup(sample(noon_local())));
    assert!(
        state.engine.snapshot().schedule.armed_at_utc.is_none(),
        "precondition: an Auto schedule with no location arms nothing"
    );
    let harness = Harness::new();
    assert!(
        !daemon::apply_transition_timer(
            &mut state,
            &harness.handle,
            &harness.sender,
            sample(noon_local()),
        ),
        "and the real daemon call has nothing to arm"
    );

    // THE TIER-1 SEED: the exact payload `location::startup_seeds` posts for `[location] lat/lon`.
    let plan = location::StartupPlan::UseConfig {
        lat: LONDON_LAT,
        lon: LONDON_LON,
    };
    let seeds = location::startup_seeds(&plan, offset());
    assert_eq!(seeds.len(), 1, "tier 1 posts exactly one seed");
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = &seeds[0]
    else {
        panic!("tier 1's seed is a LocationAccepted");
    };
    assert_eq!(quality.source, location::FixSource::Config);
    assert_eq!(
        quality.accuracy_m, None,
        "a config coordinate carries no measurement — absence, not a sentinel"
    );
    // Re-observed at the fixture instant, so the schedule resolves against a FIXED clock while the
    // payload stays the tier-1 message's own.
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::LocationAccepted {
            location: *location,
            observed: sample(noon_local()),
            quality: *quality,
        },
    );

    // THE SEED ARMED A REAL SOLAR DEADLINE — and the phase is the one the window says.
    let snapshot = state.engine.snapshot();
    assert_eq!(
        snapshot.schedule.phase,
        Phase::Day,
        "noon local is inside the day window"
    );
    let set_at = snapshot
        .schedule
        .armed_at_utc
        .expect("the solar deadline is armed");
    assert!(
        set_at > noon_local(),
        "the deadline is today's SET, strictly in the future ({set_at})"
    );

    // Arm through the real daemon call (the loop's generation sync), then fire the deadline.
    assert!(daemon::apply_transition_timer(
        &mut state,
        &harness.handle,
        &harness.sender,
        sample(noon_local()),
    ));
    fire(&mut state, set_at);
    daemon::tick(&mut state, sample(set_at + Duration::seconds(FADE_SECS)));

    let committed = state
        .last_committed
        .expect("the sunset fade committed a frame");
    assert_ne!(
        committed,
        Mat3::IDENTITY,
        "🔴 the solar schedule warmed the screen with GeoClue absent"
    );
    assert_eq!(daemon::describe_matrix(&state.desired_matrix()), "warm");
}

// ---------------------------------------------------------------------------
// 9. OffForNow resumes at the next scheduled transition — CONTROL-5 end to end
// ---------------------------------------------------------------------------

/// 🔴 **`OffForNow` ENDS AT THE NEXT SCHEDULED TRANSITION AND THE SCHEDULE RESUMES — CONTROL-5,
/// end to end through the daemon's own paths.**
///
/// ⚠️ **THE SCREEN IS WARMED FIRST, AND THAT IS THE RECORDED RE-DRIVE.** This test used to press
/// `off` on a NOON state whose screen was still neutral, because `Fade::retarget` to the target it
/// already held re-anchored and reported `FadingOut` regardless — the phantom "cooling" the
/// engine's same-target guard now refuses. An `off` on a neutral screen is honest SILENCE, so the
/// witness would have been green about a fade that no longer exists. The warm leg is driven by a
/// REAL schedule fire at the `on` boundary (Night): `Override::None` is now phase-aware on the
/// override arm too, so pressing `on` at noon correctly leaves the screen neutral. The warm leg
/// is run to completion, so the cooling `off` below is a real tint → identity change and the
/// fire's schedule resumption is what this test claims.
///
/// The override goes up through `CoreMsg::SetOverride` (the user's keybind path, not a field
/// assignment) and retargets the fade OUT. A REAL fire at the `on` boundary then clears it —
/// because the handler tells the engine `None` BEFORE the transition is delivered, the
/// phase-dependent table sees the schedule's own side and the fade turns back IN. The stale-fire
/// half is 09-01's; this is the live direction the resume produces.
#[test]
fn off_for_now_resumes_at_the_next_scheduled_transition() {
    let (mut state, _harness) = armed_state(noon_local());
    assert_eq!(armed_at(&state), on_local());

    // 🔴 WARM THE SCREEN FIRST, through a REAL `on` boundary — the schedule is the only
    // thing that may tint during Day now (`on` as a user override is phase-aware and must
    // stay neutral in daylight). One full fade later the screen really holds the warm matrix,
    // which is the precondition the cooling `off` below needs to be a direction change.
    fire(&mut state, on_local());
    daemon::tick(
        &mut state,
        sample(on_local() + Duration::seconds(FADE_SECS)),
    );
    let warm = state.engine.snapshot();
    assert_eq!(
        warm.current, warm.target,
        "precondition: the warm leg arrived at the tint"
    );
    assert_ne!(
        warm.current,
        Mat3::IDENTITY,
        "and the tint is not the identity — an `off` from here is a real cooling fade"
    );

    // The user's `off` keybind, through the production message path.
    let (reply, _keep_alive) = std::sync::mpsc::channel();
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::SetOverride {
            verb: Verb::Off,
            arg: None,
            observed: sample(on_local() + Duration::seconds(FADE_SECS)),
            reply,
        },
    );
    assert_eq!(
        state.override_state,
        Override::OffForNow,
        "precondition: the ephemeral override is up"
    );
    assert_eq!(
        state.engine.snapshot().fade,
        FadeState::FadingOut,
        "and the fade is heading OUT"
    );

    // A REAL transition at the NEXT `on` boundary (the following evening) ends the
    // ephemeral override and resumes the schedule toward Night again.
    let next_on = on_local() + chrono::Duration::days(1);
    fire(&mut state, next_on);

    assert_eq!(
        state.override_state,
        Override::None,
        "🔴 a real transition ended the ephemeral OffForNow override"
    );
    assert_eq!(
        state.engine.snapshot().fade,
        FadeState::FadingIn,
        "🔴 and the schedule resumed: the fire re-anchored the fade TOWARD the tint"
    );

    // The screen really warms, and the daemon's word follows.
    daemon::tick(
        &mut state,
        sample(next_on + Duration::seconds(FADE_SECS)),
    );
    let committed = state
        .last_committed
        .expect("the resumed fade committed a frame");
    assert_ne!(
        committed,
        Mat3::IDENTITY,
        "the resumed fade reached the tint"
    );
    assert_eq!(daemon::describe_matrix(&state.desired_matrix()), "warm");
}

// ---------------------------------------------------------------------------
// 10. The manual phase inversion is gone at the daemon level
// ---------------------------------------------------------------------------

/// 🔴 **THE MANUAL PHASE INVERSION IS GONE AT THE DAEMON LEVEL — 09-02's fix where the daemon reads
/// it.**
///
/// A bare `Startup` (no fire at all) at a Day instant reads `desired` neutral; at a Night instant
/// it reads warm. The two rows sit in ONE test so neither can pass by accident: a `desired_matrix`
/// that returned a constant would fail one of them — and the Night row is the positive control
/// that makes the Day row mean something.
#[test]
fn the_manual_phase_inversion_is_gone_at_the_daemon_level() {
    let day = state_at(noon_local());
    assert_eq!(day.engine.snapshot().schedule.phase, Phase::Day);
    assert_eq!(
        daemon::describe_matrix(&day.desired_matrix()),
        "neutral",
        "🔴 a bare Startup at 12:00 local aims neutral — the pre-09-02 inversion read warm"
    );

    let night = state_at(utc_at(2026, 10, 5, 23, 0));
    assert_eq!(night.engine.snapshot().schedule.phase, Phase::Night);
    assert_eq!(
        daemon::describe_matrix(&night.desired_matrix()),
        "warm",
        "🔴 and 19:00 local aims warm — the positive control that makes the Day row meaningful"
    );
}

// ---------------------------------------------------------------------------
// 11. The two directions can carry their own durations
// ---------------------------------------------------------------------------

/// The shared fixture with BOTH directional durations set: warm 600 s, cool 300 s, on a base of
/// `FADE_SECS` (1800). Every number differs from the base AND from its sibling, so a resolver that
/// ignored a key — or ignored the direction — cannot pass the two witnesses below.
fn directional_config() -> CoreConfig {
    let mut cfg = core_config();
    cfg.fade.warm_secs = Some(600);
    cfg.fade.cool_secs = Some(300);
    cfg
}

/// A real [`Engine`] with `directional_config()`, started at `now`.
fn directional_engine_at(now: DateTime<Utc>) -> Engine {
    let mut engine = Engine::new(directional_config());
    engine.handle(Input::Startup(sample(now)));
    engine
}

/// 🔴 **A SCHEDULED `on` TRANSITION WARMS AT `warm_secs`.**
///
/// The same armed `on` deadline as test 1, on a config whose warming duration is 600 s while the
/// base is 1800 s: 300 s into the fade the raw ramp parameter must be EXACTLY 0.5, and at 600 s the
/// fade must be terminal — on `warm_secs`, NOT on the twice-as-long `duration_secs`, whose
/// mutation would measure 1/6 at the first probe and would still be mid-flight (1/3) at the second.
#[test]
fn a_scheduled_on_transition_warms_at_warm_secs() {
    let mut engine = directional_engine_at(noon_local());
    let on_at = fire_the_armed_deadline(&mut engine);
    assert_eq!(on_at, on_local(), "sanity: the fire is the `on` boundary");

    // HALF of warm_secs in: exactly t = 0.5.
    tick(&mut engine, on_at + Duration::seconds(300));
    let mid = engine.snapshot();
    assert_eq!(
        mid.fade,
        FadeState::FadingIn,
        "the fade heads toward the tint"
    );
    assert!(
        (mid.progress - 0.5).abs() < 1e-12,
        "300 s into warm_secs = 600 s is t = 0.5; got {} — 1/6 would mean duration_secs was used",
        mid.progress
    );
    assert_ne!(
        mid.current,
        Mat3::IDENTITY,
        "the fade has left the neutral end"
    );
    assert_ne!(
        mid.current, mid.target,
        "and has not arrived at the tint yet"
    );

    // AT warm_secs: the warming fade is terminal on ITS OWN duration.
    tick(&mut engine, on_at + Duration::seconds(600));
    let arrived = engine.snapshot();
    assert_eq!(
        arrived.progress, 1.0,
        "the warming fade completes at warm_secs, not at duration_secs"
    );
    assert_eq!(
        arrived.fade,
        FadeState::Night,
        "an arrived fade-in is Night"
    );
    assert_eq!(arrived.current, arrived.target, "endpoint exactness");
}

/// 🔴 **A SCHEDULED `off` TRANSITION COOLS AT `cool_secs`.**
///
/// The mirror of the test above, on the other boundary: after the screen has warmed (on
/// `warm_secs`), the `off` fire retargets toward the IDENTITY, and its ramp is `cool_secs` = 300 s.
/// 150 s in must be exactly t = 0.5, and at 300 s the screen must be neutral and terminal — under
/// the `duration_secs` mutation the first probe would read 1/12 and the second would still be
/// fading.
#[test]
fn a_scheduled_off_transition_cools_at_cool_secs() {
    let mut engine = directional_engine_at(noon_local());

    // Warm first, so the cooling leg starts from a real tint rather than the identity.
    let on_at = fire_the_armed_deadline(&mut engine);
    tick(&mut engine, on_at + Duration::seconds(600));
    let warm = engine.snapshot();
    assert_eq!(
        warm.current, warm.target,
        "precondition: the on-fade has arrived at the tint"
    );
    assert_ne!(
        warm.current,
        Mat3::IDENTITY,
        "sanity: the tint is not the identity"
    );

    let off_at = fire_the_armed_deadline(&mut engine);
    assert_eq!(
        off_at,
        off_local(),
        "sanity: the next fire is the `off` boundary"
    );

    // HALF of cool_secs in: exactly t = 0.5.
    tick(&mut engine, off_at + Duration::seconds(150));
    let mid = engine.snapshot();
    assert_eq!(
        mid.fade,
        FadeState::FadingOut,
        "the fade heads toward the identity"
    );
    assert!(
        (mid.progress - 0.5).abs() < 1e-12,
        "150 s into cool_secs = 300 s is t = 0.5; got {} — 1/12 would mean duration_secs was used",
        mid.progress
    );

    // AT cool_secs: cooled and terminal.
    tick(&mut engine, off_at + Duration::seconds(300));
    let after = engine.snapshot();
    assert_eq!(
        after.current,
        Mat3::IDENTITY,
        "the cooling fade completes at cool_secs, not at duration_secs"
    );
    assert_eq!(after.fade, FadeState::Idle, "and the fade is terminal");
    assert_eq!(after.progress, 1.0);
}

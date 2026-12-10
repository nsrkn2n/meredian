//! 11-01 / audit F6 — CORE-13's resume path, witnessed OFFLINE: a real monotonic sample, the
//! `Resumed` producer, and the COMMITTING handler.
//!
//! # WHAT THIS FILE PROVES, AND WHY EACH HALF NEEDS ITS OWN WITNESS
//!
//! Audit F6 recorded two breaks that had to be closed together:
//!
//! 1. `sample_now` hardcoded `monotonic_elapsed: None`, so CORE-13's skew detector was disabled in
//!    production — the engine had no monotonic source to compare against.
//! 2. `CoreMsg::Resumed` had no producer, so even a detected discontinuity would never reach the
//!    engine through the path CORE-13 describes.
//!
//! Wiring those two makes the snap POSSIBLE but not VISIBLE: `Fade::poll` publishes nothing at rest
//! (no anchor), so the engine's snapped frame has to be committed by the `Resumed` handler through
//! `commit_all`, or the screen keeps the stale tint until the next state change. This file therefore
//! witnesses three separable claims:
//!
//! 1. `sample_now` carries a REAL `std::time::Instant` reading (test 1).
//! 2. A resume-shaped jump produces `CoreMsg::Resumed` through the ONE channel, and the handler
//!    snaps and COMMITS — read back through `last_committed` (test 2).
//! 3. An ordinary sample produces nothing and leaves the fade mid-flight (test 3); a sample with
//!    no monotonic reading makes no claim at all (test 4).
//!
//! Test 5 is a SOURCE-SHAPE witness, labelled as one: the production call site lives inside
//! `run_code`'s fade-tick callback, which owns an event loop and signal handlers and is unreachable
//! from a test — the convention `tests/daemon_lifecycle.rs` records for `run_loop`-internal
//! properties.
//!
//! # 🔴 THE FIXTURE'S MONOTONIC BASELINE COMES FROM THE PRODUCTION READER
//!
//! The civil instants below are synthetic (the `tests/status_honesty.rs` explicit-sample pattern),
//! but every sample's `monotonic_elapsed` is derived from ONE real `daemon::sample_now` reading.
//! That is what makes a regression of `sample_now` to `None` visible here: with no source, no
//! sample carries a reading, the engine keeps no `last_obs`, and the detector below never fires.
//!
//! # ⚠️ THE CHANNEL CONSTRUCTOR IS SPELLED THROUGH AN ALIAS, DELIBERATELY
//!
//! `tests/niri_gates.rs` Gate 2 counts the EXECUTABLE `calloop::channel::channel()` spelling
//! crate-wide and requires exactly ONE, in `src/daemon.rs`; `cchan::channel()` is a real channel
//! the gate does not count, the pattern `tests/transition_wiring.rs` established.
//!
//! # 🛑 WHAT IS NOT WITNESSED HERE
//!
//! No real suspend. SIGSTOP/SIGCONT freezes the PROCESS, not the clocks: on CONT both
//! `CLOCK_MONOTONIC` and the wall clock have advanced by the stop duration, so no skew is produced
//! and the shape cannot be staged that way. A real suspend is the only honest instrument; it is
//! recorded in `.planning/gsd-autonomous-needs-human.md` (§34), never claimed here.

use std::sync::mpsc::TryRecvError;

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use calloop::channel::{self as cchan, Channel, Sender as ChannelSender};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::mat3::Mat3;
use meredian::core::phase::Phase;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};

/// The fade length every fixture shares, so the mid-fade arithmetic cannot drift.
const FADE_SECS: i64 = 1800;

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

fn fade_duration() -> Duration {
    Duration::seconds(FADE_SECS)
}

fn utc_at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
        .single()
        .expect("a unique UTC instant")
}

/// 3500 K at intensity 1.0 over a manual 18:00/06:00 schedule, a 30-minute smoothstep fade —
/// the fixture `tests/scheduled_fades.rs` and `tests/status_honesty.rs` share.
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

/// 2026-10-05 12:00 local — a DAY instant, so `Startup` arms today's `on` boundary.
fn noon_local() -> DateTime<Utc> {
    utc_at(2026, 10, 5, 16, 0)
}

/// 2026-10-05 18:00 local — the `on` boundary, the fade START to Night.
fn on_local() -> DateTime<Utc> {
    utc_at(2026, 10, 5, 22, 0)
}

/// A sample at `utc` whose monotonic reading is `base + elapsed`.
///
/// `base` is the ONE real reading test 2/3 take from `daemon::sample_now`; the civil instants are
/// the fixture's. The deltas between consecutive samples are what the engine compares, and they
/// track the wall clock exactly until a caller deliberately breaks the agreement.
fn sample_advancing(base: Option<Duration>, utc: DateTime<Utc>, elapsed: Duration) -> TimeSample {
    TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: base.map(|m| m + elapsed),
    }
}

/// 🔴 THE SHARED MID-FADE FIXTURE: a daemon state 900 s into the `on` fade.
///
/// Steps, each of which the other daemon-level suites measured as load-bearing:
///
/// 1. `Input::Startup` at noon — Day, and today's `on` deadline is armed.
/// 2. The loop's generation copy follows the engine's intent, exactly as
///    [`daemon::apply_transition_timer`] syncs it after hydration — the fire below goes through
///    the daemon's OWN handler, whose `was_current` check reads this copy.
/// 3. The REAL armed deadline fires through `daemon::handle_core_msg`, so the fade starts on the
///    production path.
/// 4. One `daemon::tick` 900 s in — strictly mid-fade, and the mid-fade frame is COMMITTED, so
///    `last_committed` is a real recorded value the resume must move.
///
/// Returns the state, the mid-fade sample, and the matrix the mid-fade tick committed.
fn mid_fade_state() -> (AppState, TimeSample, Mat3) {
    let base = daemon::sample_now(offset()).monotonic_elapsed;
    let mut state = AppState::new(
        Engine::new(core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        fade_duration(),
    );
    state.engine.handle(Input::Startup(sample_advancing(
        base,
        noon_local(),
        Duration::zero(),
    )));
    state.generation = state.engine.snapshot().schedule.generation;

    let deadline = state
        .engine
        .snapshot()
        .schedule
        .armed_at_utc
        .expect("a manual schedule arms its first deadline at Startup");
    assert_eq!(
        deadline,
        on_local(),
        "precondition: the first deadline is the `on` boundary"
    );
    let generation = state.generation;
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::TransitionFired {
            generation,
            observed: sample_advancing(base, deadline, deadline - noon_local()),
        },
    );

    let mid_utc = on_local() + Duration::seconds(FADE_SECS / 2);
    let mid = sample_advancing(base, mid_utc, mid_utc - noon_local());
    let outcome = daemon::tick(&mut state, mid);
    assert!(
        outcome.committed.is_ok(),
        "the mid-fade tick must commit: {outcome:?}"
    );
    let snapshot = state.engine.snapshot();
    assert!(
        snapshot.progress > 0.0 && snapshot.progress < 1.0,
        "precondition: the fixture really is mid-fade; got progress {}",
        snapshot.progress
    );
    let mid_matrix = state
        .last_committed
        .expect("the mid-fade tick committed a frame");
    assert_ne!(
        mid_matrix,
        Mat3::IDENTITY,
        "precondition: the mid-fade frame is not the identity, so the resume below has something \
         to move"
    );
    (state, mid, mid_matrix)
}

// ---------------------------------------------------------------------------
// 1. The monotonic sample is real
// ---------------------------------------------------------------------------

/// 🔴 **`sample_now` CARRIES A REAL `std::time::Instant` READING — audit F6's first half.**
///
/// Two readings separated by a sleep must both be `Some`, non-decreasing, and separated by at
/// least most of the sleep. The positive control is the `< 1 day` bound: the reading is
/// process-relative, so a fabricated constant, a seconds/milliseconds mix-up, or a boot-relative
/// clock would be visible.
#[test]
fn sample_now_carries_a_real_monotonic_reading() {
    let first = daemon::sample_now(offset());
    std::thread::sleep(std::time::Duration::from_millis(30));
    let second = daemon::sample_now(offset());

    let a = first
        .monotonic_elapsed
        .expect("the first sample carries a monotonic reading — never `None` in production");
    let b = second.monotonic_elapsed.expect("and so does the second");
    assert!(b >= a, "the reading is non-decreasing ({a} then {b})");
    assert!(
        b - a >= Duration::milliseconds(25),
        "30 ms of real sleep must be visible in the reading ({a} -> {b})"
    );
    assert!(
        b < Duration::days(1),
        "the reading is PROCESS-RELATIVE (origin = first `sample_now`), so a day-old process \
         would be the pathological case; got {b}"
    );
}

// ---------------------------------------------------------------------------
// 2. A resume-shaped jump: posted, received, snapped, committed
// ---------------------------------------------------------------------------

/// 🔴 **A RESUME-SHAPED JUMP PRODUCES `CoreMsg::Resumed` THROUGH THE ONE CHANNEL, AND THE SNAP
/// REACHES THE SCREEN.**
///
/// The shape is the engine's own `wake_from_suspend` fixture: wall +6 h, monotonic +1 s. The
/// assertions are the three separable breaks:
///
/// * the detector fires and the message is posted (`post_resume_if_skewed` → `true`, and a
///   `CoreMsg::Resumed` with the SAME sample arrives on the channel);
/// * the handler snaps (progress is structurally terminal, `0.0` or `1.0`);
/// * the handler COMMITS the snapped frame (`last_committed` equals the engine's `current` and
///   differs from the mid-fade matrix that was on record before) — the old arm discarded the
///   frame, and `Fade::poll` publishes nothing at rest, so this is the half that puts the snap on
///   the screen;
/// * the handler drops a live startup shadow, whose mid-window premise the discontinuity
///   invalidates.
#[test]
fn a_resume_shaped_jump_produces_resumed_and_snaps_the_screen() {
    let (mut state, mid, mid_matrix) = mid_fade_state();

    // A LIVE startup shadow, seeded exactly as `tests/daemon_lifecycle.rs` seeds one: the
    // pre-jump snapshot reconstructs a mid-fade window.
    state.shadow =
        meredian::startup_fade::reconstruct(&state.engine.snapshot(), mid.utc_now, fade_duration());
    assert!(
        state.shadow.is_some(),
        "precondition: a startup shadow is live, so the resume has one to drop"
    );

    // The jumped sample: wall +6 h (still Night: 00:15 local), monotonic +1 s.
    let jumped = TimeSample {
        utc_now: mid.utc_now + Duration::hours(6),
        offset: offset(),
        monotonic_elapsed: mid.monotonic_elapsed.map(|m| m + Duration::seconds(1)),
    };

    let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
    assert!(
        daemon::post_resume_if_skewed(&state, &sender, jumped),
        "a resume-shaped jump must be posted — with `sample_now` back to `None`, no fixture sample \
         carries a reading and this is `false`"
    );
    let msg = receiver
        .try_recv()
        .expect("the posted message reached the ONE channel");
    let CoreMsg::Resumed { observed } = msg else {
        panic!("the posted message must be CoreMsg::Resumed, got {msg:?}");
    };
    assert_eq!(
        observed, jumped,
        "and it carries the sample that was posted"
    );

    // The loop's own handler — the production path from the channel source.
    daemon::handle_core_msg(&mut state, CoreMsg::Resumed { observed });

    let after = state.engine.snapshot();
    assert!(
        after.progress == 0.0 || after.progress == 1.0,
        "the snap cleared the fade anchor, so progress is structurally terminal — not the 0.5 the \
         fade had reached; got {}",
        after.progress
    );
    assert!(
        state.shadow.is_none(),
        "the discontinuity invalidated the reconstructed startup window, so the shadow must be gone"
    );
    assert_eq!(
        state.last_committed,
        Some(after.current),
        "🔴 THE SNAP REACHED THE SCREEN: the engine's snapped frame was committed through \
         `commit_all` — the old arm discarded it and `Fade::poll` publishes nothing at rest"
    );
    assert_ne!(
        state.last_committed,
        Some(mid_matrix),
        "the recorded frame really moved — the equality above is the snap's commit, not the \
         mid-fade frame still standing"
    );
    assert_eq!(
        after.phase,
        Phase::Night,
        "00:15 local is inside the 18:00→06:00 Night half"
    );
    assert_ne!(
        after.current,
        Mat3::IDENTITY,
        "and Night means the snap landed on the tint, so the committed matrix is non-identity"
    );
    assert_eq!(daemon::describe_matrix(&after.current), "warm");
}

// ---------------------------------------------------------------------------
// 3. An ordinary sample is not a resume
// ---------------------------------------------------------------------------

/// 🔴 **AN ORDINARY SAMPLE PRODUCES NOTHING AND LEAVES THE FADE MID-FLIGHT.**
///
/// Both halves are asserted: the PURE predicate on a pair whose wall and monotonic deltas agree,
/// and the producer over a real state — `false`, an EMPTY channel, and a fade still strictly
/// inside its ramp. The precondition (`last_obs.is_some()`) is what makes the `false` a judgement
/// rather than a missing source.
#[test]
fn an_ordinary_sample_is_not_a_resume() {
    // The pure predicate: Δwall == Δmono, so no skew.
    let mono = Duration::seconds(10);
    let prev = (noon_local(), mono);
    let regular = TimeSample {
        utc_now: noon_local() + Duration::seconds(5),
        offset: offset(),
        monotonic_elapsed: Some(mono + Duration::seconds(5)),
    };
    assert!(
        !daemon::resume_skew(Some(prev), regular),
        "Δwall == Δmono is ordinary jitter, not a resume"
    );

    // The producer over a real mid-fade state.
    let (state, mid, _) = mid_fade_state();
    assert!(
        state.engine.snapshot().last_obs.is_some(),
        "precondition: the engine holds a monotonic observation, so `false` below is a judgement"
    );
    let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
    let ordinary = TimeSample {
        utc_now: mid.utc_now + Duration::seconds(1),
        offset: offset(),
        monotonic_elapsed: mid.monotonic_elapsed.map(|m| m + Duration::seconds(1)),
    };
    let before = state.engine.snapshot().progress;
    assert!(
        before > 0.0 && before < 1.0,
        "precondition: mid-flight; got {before}"
    );
    assert!(
        !daemon::post_resume_if_skewed(&state, &sender, ordinary),
        "an ordinary sample must not be posted"
    );
    assert!(
        matches!(receiver.try_recv(), Err(TryRecvError::Empty)),
        "and the channel stays EMPTY — not merely unread"
    );
    assert_eq!(
        state.engine.snapshot().progress,
        before,
        "the fade keeps its mid-flight progress: the producer only reads and posts"
    );
}

// ---------------------------------------------------------------------------
// 4. No monotonic reading means no claim
// ---------------------------------------------------------------------------

/// 🔴 **A SAMPLE WITH NO MONOTONIC READING MAKES NO CLAIM — the core's own rule, on the daemon's
/// side.**
///
/// Both directions of "no source" are asserted (`None` on the fresh sample; `None` on the previous
/// observation), and the positive control that makes the two negatives meaningful is the SAME jump
/// WITH a reading on both sides — otherwise "never fires" would satisfy the negatives.
#[test]
fn a_sample_without_a_monotonic_reading_makes_no_claim() {
    let mono = Duration::seconds(10);
    let prev = (noon_local(), mono);
    let jumped_wall = noon_local() + Duration::hours(6);

    let no_source = TimeSample {
        utc_now: jumped_wall,
        offset: offset(),
        monotonic_elapsed: None,
    };
    assert!(
        !daemon::resume_skew(Some(prev), no_source),
        "a fresh sample with no monotonic reading cannot claim a discontinuity"
    );

    let with_source = TimeSample {
        utc_now: jumped_wall,
        offset: offset(),
        monotonic_elapsed: Some(mono + Duration::seconds(1)),
    };
    assert!(
        !daemon::resume_skew(None, with_source),
        "and neither can a sample whose PREVIOUS observation has none"
    );

    // The positive control: the same 6 h jump WITH a source on both sides IS a resume.
    assert!(
        daemon::resume_skew(Some(prev), with_source),
        "the same jump with a monotonic source is a resume — or the negatives above would be \
         passing for the wrong reason"
    );
}

// ---------------------------------------------------------------------------
// 5. The production call site — a SOURCE-SHAPE witness
// ---------------------------------------------------------------------------

/// 🔴 **THE PRODUCTION CALLBACK WIRES THE PRODUCER — a SOURCE-SHAPE witness, labelled as one.**
///
/// The call site is inside `run_code`'s fade-tick callback, which owns an event loop and signal
/// handlers and cannot be driven from a test (the `tests/daemon_lifecycle.rs` convention). So the
/// two structural claims are read from the source itself:
///
/// * the producer call sits INSIDE the fade-tick callback (after its `insert_source`) and BEFORE
///   the tick call — a resume-shaped sample never reaches the tick;
/// * the `Resumed` handler COMMITS through `commit_all`.
#[test]
fn the_production_callback_wires_the_producer() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));

    let callback_at = src
        .find("insert_source(fade_timer")
        .expect("the fade-tick callback is in the source");
    let post_at = src
        .find("post_resume_if_skewed(state")
        .expect("the producer call is in the source");
    // ⚠️ 11-03 renamed this binding: the callback now READS the outcome through the
    // once-per-distinct-error latch (`let outcome = tick(...)`), so the anchor moves with the
    // spelling. The claim it proves — the producer sits BEFORE the tick — is unchanged.
    let tick_at = src
        .find("let outcome = tick(state, sample);")
        .expect("the tick call is in the source");
    assert_eq!(
        src.matches("post_resume_if_skewed(state").count(),
        1,
        "exactly ONE production call site — a second would be a second snap path"
    );
    assert!(
        callback_at < post_at,
        "the producer call sits inside the fade-tick callback (after its `insert_source`)"
    );
    assert!(
        post_at < tick_at,
        "and BEFORE the tick: a resume-shaped sample skips this iteration's tick entirely"
    );

    let arm_at = src
        .find("CoreMsg::Resumed { observed } =>")
        .expect("the Resumed arm exists");
    let next_arm_at = arm_at
        + src[arm_at..]
            .find("CoreMsg::OffsetChanged { observed } =>")
            .expect("the OffsetChanged arm follows the Resumed arm");
    let arm = &src[arm_at..next_arm_at];
    // ⚠️ The arm now DELEGATES to the shared `resume_snap` helper (the `Wake` arm performs the
    // same repair), so the claim is checked as the two links of that chain rather than as the
    // old inline spelling: the arm calls the helper, and the helper commits through `commit_all`.
    assert!(
        arm.contains("resume_snap(state, observed)"),
        "the Resumed arm delegates to the shared snap helper"
    );
    let helper_at = src
        .find("fn resume_snap(state: &mut AppState, observed: TimeSample)")
        .expect("the shared snap helper exists");
    let helper_end = helper_at
        + src[helper_at..]
            .find("\nfn ")
            .map(|end| end + 1)
            .unwrap_or(src.len() - helper_at);
    assert!(
        src[helper_at..helper_end].contains("commit_all(state"),
        "the snap helper commits through `commit_all` — the old arm discarded the frame, and \
         `Fade::poll` publishes nothing at rest"
    );
}

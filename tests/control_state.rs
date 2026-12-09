//! 04-04 — CONTROL-5 (`disabled` vs `off-for-now`), CONTROL-6 (never persisted), CONTROL-9
//! (two rapid toggles do not jump), verified OFFLINE: no compositor, no clock, no thread.
//!
//! # THE FIXTURE IS COPIED, NOT RE-DERIVED
//!
//! `core_config()`, `offset()`, `fade_duration()` and `sample()` are byte-for-byte the harness
//! `tests/daemon_lifecycle.rs` already uses. Re-deriving a second config here would mean two
//! answers to "what is a normal day", and the point of these tests is the OVERRIDE, not the
//! config. Every instant is fabricated, so the suite is deterministic and never sleeps.
//!
//! # `t` RESETTING IS NOT A JUMP — READ THIS BEFORE WRITING A TEST FOR CONTROL-9
//!
//! `Fade::retarget` sets `from = matrix_at(now)`: it starts a NEW ramp whose origin is the
//! CURRENT INTERPOLATED MATRIX. So `Snapshot::progress` legitimately drops to 0 at the new
//! anchor. Asserting `progress` is continuous would assert the bug, not the requirement.
//! What must not move is the **matrix** — the thing the compositor is actually told to apply.
//! `two_rapid_toggles_do_not_jump` therefore compares `Snapshot::current` either side of the
//! second toggle. That is also why M88 (`snap_to` instead of `retarget`) is the honest naive
//! defect: `snap_to` jumps to an end immediately, which is precisely the visible flash.

use std::sync::mpsc::channel;

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::control::{Override, Verb};
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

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
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: chrono::NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: chrono::NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

fn fade_duration() -> Duration {
    Duration::seconds(1800)
}

fn sample(utc: DateTime<Utc>) -> TimeSample {
    TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

fn at(h: u32, m: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, h, m, 0)
        .single()
        .expect("valid UTC instant")
}

fn fresh_state() -> AppState {
    AppState::new(
        Engine::new(core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        fade_duration(),
    )
}

/// Push one `SetOverride` through the real handler and read the reply back.
fn set_override(
    state: &mut AppState,
    verb: Verb,
    arg: Option<bool>,
    observed: TimeSample,
) -> Override {
    let (tx, rx) = channel();
    daemon::handle_core_msg(
        state,
        CoreMsg::SetOverride {
            verb,
            arg,
            observed,
            reply: tx,
        },
    );
    rx.recv().expect("the loop answers every SetOverride")
}

/// An engine that has resolved its schedule and has a timer armed, so "suppressed" is
/// distinguishable from "was never armed".
fn armed_engine() -> Engine {
    let mut engine = Engine::new(core_config());
    let out = engine.handle(Input::Startup(sample(at(22, 0))));
    assert!(
        out.transition_timer.is_some(),
        "PRECONDITION: Startup must arm the schedule timer, otherwise 'Disabled suppressed it' \
         is satisfied by an engine that never armed anything"
    );
    engine
}

// ---------------------------------------------------------------------------
// CONTROL-5 — the two override states differ in exactly ONE engine output
// ---------------------------------------------------------------------------

#[test]
fn none_leaves_the_fade_and_arms_the_transition_timer() {
    let mut engine = armed_engine();
    let out = engine.handle(Input::OverrideChanged {
        override_state: Override::None,
        observed: sample(at(22, 15)),
    });
    assert!(
        out.transition_timer.is_some(),
        "CONTROL-5: `None` hands control back to the schedule, so the timer must still be armed"
    );
}

#[test]
fn off_for_now_fades_to_neutral_and_still_arms_the_transition_timer() {
    let mut engine = armed_engine();
    let out = engine.handle(Input::OverrideChanged {
        override_state: Override::OffForNow,
        observed: sample(at(22, 15)),
    });
    assert!(
        out.transition_timer.is_some(),
        "🔴 CONTROL-5 is the whole content of this test. `off-for-now` means \"fade out, then \
         RESUME THE SCHEDULE AT THE NEXT TRANSITION\" — so the timer MUST stay armed. If this \
         goes red, `off-for-now` and `disabled` have become two names for one behaviour, which \
         is exactly what the requirement forbids"
    );
}

#[test]
fn disabled_fades_to_neutral_and_suppresses_the_transition_timer() {
    let mut engine = armed_engine();
    let out = engine.handle(Input::OverrideChanged {
        override_state: Override::Disabled,
        observed: sample(at(22, 15)),
    });
    assert!(
        out.transition_timer.is_none(),
        "CONTROL-5: `disabled` means the schedule is IGNORED, so no deadline may be armed. \
         `None` here is the MEANINGFUL value CORE-11 depends on (\"cancel your slot\"), not \
         \"nothing happened\""
    );
}

#[test]
fn both_ephemeral_and_standing_overrides_fade_to_the_same_neutral() {
    // The decided table says `OffForNow` and `Disabled` differ in ONE output only, so the
    // FRAME they produce at the same instant must be identical.
    let mut a = armed_engine();
    let mut b = armed_engine();
    let fa = a
        .handle(Input::OverrideChanged {
            override_state: Override::OffForNow,
            observed: sample(at(22, 15)),
        })
        .frame;
    let fb = b
        .handle(Input::OverrideChanged {
            override_state: Override::Disabled,
            observed: sample(at(22, 15)),
        })
        .frame;
    match (fa, fb) {
        (Some(x), Some(y)) => assert_eq!(
            x.matrix.c, y.matrix.c,
            "CONTROL-5: the two override states are supposed to differ ONLY in whether the timer \
             is armed — the fade target must be identical"
        ),
        _ => panic!("both overrides must emit a frame at the override instant"),
    }
}

// ---------------------------------------------------------------------------
// CONTROL-6 — never persisted
// ---------------------------------------------------------------------------

#[test]
fn a_fresh_state_starts_at_none() {
    let state = fresh_state();
    assert_eq!(
        state.override_state,
        Override::None,
        "CONTROL-6: a process that has just started has no user override"
    );
}

#[test]
fn an_override_does_not_survive_a_restart() {
    let mut first = fresh_state();
    // Drive it to a STANDING override and prove it stuck, so the second half of this test is
    // not vacuous — an assertion that never ran would pass just as well.
    let got = set_override(
        &mut first,
        Verb::SetEnabled,
        Some(false),
        sample(at(22, 15)),
    );
    assert_eq!(
        got,
        Override::Disabled,
        "SetEnabled(false) must land on `disabled`"
    );
    assert_eq!(
        first.override_state,
        Override::Disabled,
        "and it must be STORED on the state"
    );

    // ... and now the "restart": a brand new state, built exactly as the daemon builds it at
    // startup, sharing nothing with `first`.
    let after_restart = fresh_state();
    assert_eq!(
        after_restart.override_state,
        Override::None,
        "CONTROL-6: `Enabled` is not persisted across restarts. A restart must never leave the \
         screen warm at 9am, so a fresh state cannot inherit `disabled`"
    );
}

#[test]
fn toggle_through_the_handler_returns_the_new_state_and_stores_it() {
    let mut state = fresh_state();
    let got = set_override(&mut state, Verb::Toggle, None, sample(at(22, 15)));
    // 22:15 UTC at -04:00 is 18:15 local, i.e. NIGHT. Toggle pins the schedule's OPPOSITE for
    // one transition, so at night it lands on the neutral ephemeral pin the old model called
    // `off-for-now`; standing is reachable only through an explicit `SetEnabled(false)`.
    assert_eq!(
        got,
        Override::OffForNow,
        "toggle from `none` at night lands on the neutral ephemeral pin"
    );
    assert_eq!(
        state.override_state, got,
        "the reply and the stored state must agree"
    );
}

#[test]
fn the_forbidden_direction_is_silently_refused_by_the_handler() {
    // `off-for-now -> disabled` is forbidden through `Toggle`. The handler must not error, and
    // the reply must not claim a standing pin was taken.
    //
    // ⚠️ `SetEnabled(false)` is NOT the forbidden direction any more: it is an EXPLICIT request
    // for the standing pin and honestly produces one. The direction CONTROL-5 forbids is an
    // EPHEMERAL command silently becoming STANDING, which only `Toggle` could do.
    let mut state = fresh_state();
    set_override(&mut state, Verb::Off, None, sample(at(22, 15)));
    assert_eq!(state.override_state, Override::OffForNow, "precondition");
    let got = set_override(&mut state, Verb::Toggle, None, sample(at(22, 15)));
    assert!(
        !got.is_standing(),
        "the forbidden direction must never produce a standing pin; got {got:?}"
    );
    assert_eq!(
        got,
        Override::None,
        "at night the flipped pin agrees with the schedule, so Toggle resumes it"
    );
    assert_eq!(
        state.override_state, got,
        "and the reply is the stored state"
    );
}

// ---------------------------------------------------------------------------
// CONTROL-9 — two rapid toggles produce no visible jump
// ---------------------------------------------------------------------------

#[test]
fn two_rapid_toggles_do_not_jump() {
    let mut engine = armed_engine();
    // Begin a real fade: the schedule transition at 22:00 starts one toward the tint.
    let fired = engine.handle(Input::TransitionTimerFired {
        generation: engine_snapshot_generation(&engine),
        observed: sample(at(22, 0)),
    });
    assert!(
        fired.frame.is_some(),
        "PRECONDITION: the transition must produce a frame so there is a fade to interrupt"
    );

    // Halfway through a 1800 s fade, `t` is strictly between 0 and 1.
    let mid = sample(at(22, 15));
    engine.handle(Input::FadeTick { observed: mid });
    let before = engine.snapshot();
    assert!(
        before.progress > 0.0 && before.progress < 1.0,
        "PRECONDITION: the fade must be genuinely mid-flight (progress was {}) or 'no jump' is \
         trivially true because nothing is moving",
        before.progress
    );
    let matrix_before = before.current.c;

    // THE SECOND TOGGLE, AT THE **SAME INSTANT** as `before`.
    //
    // ``Snapshot::progress` WILL reset to 0 here, because `retarget` starts a new ramp anchored
    // at `now` — that is correct and is NOT the jump. What must not move is the matrix.
    //
    // ⚠️ THE SAME INSTANT IS LOAD-BEARING, and measuring this the obvious way got it wrong
    // first: sampling 1 ms later made the matrix move by 3.7e-7 — which is simply what 1 ms of a
    // 1800 s fade is worth. The assertion then failed while the CODE was right, i.e. it was
    // measuring the clock instead of the retarget. Reusing `mid` makes the retarget the only
    // thing that CAN move the matrix, so the tolerance can be zero.
    let out = engine.handle(Input::OverrideChanged {
        override_state: Override::Disabled,
        observed: mid,
    });
    assert!(out.frame.is_some(), "the retarget must emit a frame");

    let after = engine.snapshot();
    let delta: f64 = after
        .current
        .c
        .iter()
        .zip(matrix_before.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(
        delta == 0.0,
        "CONTROL-9: two rapid toggles must produce NO VISIBLE JUMP — the fade retargets from its \
         current interpolated matrix, so the applied matrix may not move across the toggle \
         (max component delta was {delta:e}, expected exactly 0)"
    );
}

fn engine_snapshot_generation(engine: &Engine) -> meredian::core::engine::TimerGeneration {
    engine.snapshot().generation
}

// ---------------------------------------------------------------------------
// CONTROL-6 — ⚠️ THIS IS A SOURCE-SHAPE CHECK, LABELLED AS ONE
// ---------------------------------------------------------------------------

/// Asserts a predicate that a source file must never satisfy.
///
/// Exists so the negative case below is not "grep found nothing", which is not evidence of
/// absence: a matcher that is always false, or a path that resolves to an empty string, both
/// pass a naive absence check. `planted_positive_must_be_caught` is what makes it real.
fn rejects(src: &str, needle: &str) -> bool {
    src.contains(needle)
}

#[test]
fn planted_positive_must_be_caught() {
    // The planted positive, spelled in a way that cannot collide with the real source: it
    // names a file this project does not have.
    let synthetic = String::from("let _ = fs::write(\"override-state.json\", \"\");");
    assert!(
        rejects(&synthetic, "fs::write"),
        "🔴 THE MATCHER IS BROKEN. A control-plane source file that DOES write override state to \
         disk must be rejected, otherwise `the_override_is_never_written_to_disk` is vacuous"
    );
}

#[test]
fn the_override_is_never_written_to_disk() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"))
        .expect("daemon.rs is readable from the test");

    // The needles are ASSEMBLED AT RUNTIME, deliberately. A literal spelled anywhere in a file
    // — INCLUDING IN ITS OWN COMMENT — matches itself; `src/main.rs:1113-1119` records that trap
    // being measured twice. Splitting the string is the in-repo precedent for it.
    let write = format!("fs::{}", "write");
    let save = format!("to_{}", "toml");
    let persist = format!("override_{}", "persist");
    for needle in [&write, &save, &persist] {
        assert!(
            !rejects(&src, needle),
            "CONTROL-6: daemon.rs must not write or persist override state (found `{needle}`)"
        );
    }

    // The POSITIVE half: `new()` really does seed it, so the absence above is not absence of code.
    assert!(
        src.contains("override_state: Override::None"),
        "CONTROL-6: `AppState::new` must seed `override_state: Override::None` — that literal IS \
         the restart behaviour, and without it the check above passes on an empty implementation"
    );
}

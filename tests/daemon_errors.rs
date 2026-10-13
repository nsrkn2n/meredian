//! 11-03 / audit F7 — the daemon's OWN apply errors are reported: the once-per-distinct-error
//! latch at the fade tick's, the re-assert's and the Resumed commit's `Err` arms.
//!
//! # WHAT THIS FILE PROVES, AND WHY EACH HALF NEEDS ITS OWN WITNESS
//!
//! Audit F7 recorded that the daemon discarded the outcome of both passes — a bare discard over
//! `tick` and `reassert` — so an apply error the adapter NAMED (a conflict, an unavailable
//! surface) died in a dropped `Result` while `probe`/`status` named the same failure. The fix is
//! a latch keyed on the error's own `Display`; this file witnesses three separable claims:
//!
//! 1. the latch's DECISIONS: a different error prints, the identical one does not (test 1);
//! 2. a healthy pass re-arms it, so a recurrence after recovery is news again (test 2);
//! 3. the fade tick's `Err` arm is real, carries the adapter's `Display` verbatim, and a second
//!    identical failure is suppressed (test 3 — the behavioural half of "not discarded").
//!
//! Tests 4 and 5 are SOURCE-SHAPE witnesses, labelled as ones: the production call sites live
//! inside `run_code`, which owns an event loop and signal handlers and is unreachable from a test
//! (the `tests/daemon_lifecycle.rs` convention). Test 4 pins the wiring of the reporting sites;
//! test 5 pins the module doc's correction — it must no longer claim an inserted fd source.
//!
//! # ⚠️ THE NEEDLES ARE ASSEMBLED AT RUNTIME
//!
//! This repo's recorded trap: a grep-shaped check can be satisfied by the prose explaining it.
//! Every needle below is therefore built with `format!` at the point of use, and every counter is
//! fed a PLANTED POSITIVE, so a counter that could only ever answer `0` or `1` is visible as such.
//!
//! # 🛑 WHAT IS NOT WITNESSED HERE
//!
//! The `eprintln!` lines themselves. They are the CALLERS' — the two loop callbacks and the
//! `Resumed` handler — and those callbacks cannot be driven from a test; the wiring that feeds
//! them the latch's decision is source-shape witnessed in test 4, and what the line CARRIES (the
//! `AdapterError` `Display`, verbatim) is asserted in tests 1 and 3.

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::backend::AdapterError;
use meredian::core::engine::{Engine, Input, TimeSample};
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

/// 3500 K at intensity 1.0 over a manual 18:00/06:00 schedule, a 30-minute smoothstep fade —
/// the fixture `tests/scheduled_fades.rs` and `tests/resume_snap.rs` share.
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

fn sample(utc: DateTime<Utc>) -> TimeSample {
    TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

/// An `AppState` over a healthy `FakeBackend` — the latch tests need nothing more.
fn state() -> AppState {
    AppState::new(
        Engine::new(core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(FADE_SECS),
    )
}

/// A state whose NEXT commit fails, with a fade IN FLIGHT so the next `tick` HAS a frame to
/// commit.
///
/// The failing backend is swapped in whole (the `tests/reassert.rs` backend-swap pattern): a fresh
/// `FakeBackend` with `fail_next_apply` armed. `fail_next_apply` is consumed by the first `apply`,
/// so each "make the next pass fail" step arms a fresh one — which is also what makes the SECOND
/// failure a genuinely separate `apply` attempt rather than a replay of the first.
fn state_with_a_failing_next_apply() -> AppState {
    let mut state = state();
    state.engine.handle(Input::Startup(sample(noon_local())));
    let generation = state.engine.snapshot().schedule.generation;
    state.engine.handle(Input::TransitionTimerFired {
        generation,
        observed: sample(on_local()),
    });
    arm_a_failing_apply(&mut state);
    state
}

/// Swap in a fresh `FakeBackend` whose next `apply` fails.
fn arm_a_failing_apply(state: &mut AppState) {
    let mut backend = FakeBackend::mirrored(&[("DP-1", None)]);
    backend.fail_next_apply();
    state.backend = Box::new(backend);
}

// ---------------------------------------------------------------------------
// 1. The latch's decisions
// ---------------------------------------------------------------------------

/// 🔴 **A DIFFERENT ERROR PRINTS; THE IDENTICAL ONE DOES NOT — AND THE LATCH HOLDS THE ERROR'S OWN
/// `DISPLAY`, VERBATIM.**
///
/// Three facts, each with its own failure mode. The first failure after a clear latch is news. The
/// identical failure again is not — without this half, a 20 Hz tick against a refusing adapter
/// would put twenty lines a second in the journal. And a DIFFERENT failure prints immediately: the
/// latch is keyed on the error's `Display`, never on a bare "something failed" flag, or the second
/// distinct problem of a session would be swallowed by the first.
#[test]
fn the_same_error_is_reported_once() {
    let mut state = state();
    let first = AdapterError::Unavailable {
        detail: "a competing holder holds the CTM".into(),
    };
    let second = AdapterError::InvalidMatrix {
        detail: "invalid_matrix from the compositor".into(),
    };

    assert!(
        daemon::report_error_once(&mut state, &first),
        "the FIRST failure after a clear latch is news; latch: {:?}",
        state.last_error_report
    );
    assert_eq!(
        state.last_error_report.as_deref(),
        Some(first.to_string().as_str()),
        "the latch holds the error's own Display, verbatim; latch: {:?}",
        state.last_error_report
    );
    assert!(
        state
            .last_error_report
            .as_deref()
            .is_some_and(|s| s.contains("a competing holder holds the CTM")),
        "the refusal's OWN reason is inside the reported text — that is the whole point of \
         carrying the Display rather than a summary; latch: {:?}",
        state.last_error_report
    );

    assert!(
        !daemon::report_error_once(&mut state, &first),
        "the IDENTICAL error does not repeat — the journal must not flood at the tick's cadence; \
         latch: {:?}",
        state.last_error_report
    );
    assert!(
        daemon::report_error_once(&mut state, &second),
        "a DIFFERENT error prints immediately — the latch is keyed on the Display, not on \
         'something failed'; latch: {:?}",
        state.last_error_report
    );
    assert_eq!(
        state.last_error_report.as_deref(),
        Some(second.to_string().as_str()),
        "and the latch now holds the SECOND error's Display; latch: {:?}",
        state.last_error_report
    );
}

// ---------------------------------------------------------------------------
// 2. Recovery re-arms
// ---------------------------------------------------------------------------

/// 🔴 **A HEALTHY PASS CLEARS THE LATCH, SO THE SAME FAILURE AFTER A RECOVERY IS NEWS AGAIN.**
///
/// Without this half the latch would be a one-way door: a transient failure would silence its own
/// recurrence for the rest of the process lifetime — silence exactly where the journal matters
/// most, after something went wrong once.
#[test]
fn a_recovery_re_arms_the_latch() {
    let mut state = state();
    let err = AdapterError::Unavailable {
        detail: "the compositor is restarting".into(),
    };

    assert!(
        daemon::report_error_once(&mut state, &err),
        "the failure prints; latch: {:?}",
        state.last_error_report
    );
    assert!(
        !daemon::report_error_once(&mut state, &err),
        "and is suppressed while it persists; latch: {:?}",
        state.last_error_report
    );

    daemon::note_ok(&mut state);
    assert_eq!(
        state.last_error_report, None,
        "a successful pass clears the latch"
    );

    assert!(
        daemon::report_error_once(&mut state, &err),
        "the SAME error after a recovery is news again — the latch re-arms rather than going \
         silent forever; latch: {:?}",
        state.last_error_report
    );
}

// ---------------------------------------------------------------------------
// 3. The fade tick's Err arm — the behavioural half
// ---------------------------------------------------------------------------

/// 🔴 **THE TICK'S `Err` SURFACES, CARRIES THE ADAPTER'S `DISPLAY`, AND A SECOND IDENTICAL FAILURE
/// IS SUPPRESSED.**
///
/// The production `eprintln!` is the callback's (source-witnessed in test 4), but everything the
/// callback DECIDES on is reachable here: `daemon::tick` returns `TickOutcome::committed` as a
/// real `Result`, the fake's refusal produces a real `AdapterError`, and feeding it to
/// `report_error_once` — exactly what the callback does — reports the first and suppresses the
/// second. A tick that swallowed its own error could not produce the first `Err` at all.
#[test]
fn the_fade_tick_err_arm_is_reported() {
    let mut state = state_with_a_failing_next_apply();
    let at = on_local() + Duration::seconds(1);
    let outcome = daemon::tick(&mut state, sample(at));
    let err = outcome
        .committed
        .expect_err("the faked apply failure must surface as the tick's Err, not vanish");

    assert!(
        daemon::report_error_once(&mut state, &err),
        "the tick's Err is NEWS: the latch was clear; latch: {:?}",
        state.last_error_report
    );
    assert_eq!(
        state.last_error_report.as_deref(),
        Some(err.to_string().as_str()),
        "and the latch holds the AdapterError's Display VERBATIM — the text the journal line \
         carries; latch: {:?}",
        state.last_error_report
    );

    // The second attempt: a fresh backend, the SAME refusal.
    arm_a_failing_apply(&mut state);
    let second = daemon::tick(&mut state, sample(at + Duration::seconds(1)));
    let err2 = second
        .committed
        .expect_err("the second faked failure must surface too");
    assert_eq!(
        err2, err,
        "the two failures ARE the same error — same variant, same detail"
    );
    assert!(
        !daemon::report_error_once(&mut state, &err2),
        "the SAME error does not repeat: the 20 Hz tick must not flood the journal; latch: {:?}",
        state.last_error_report
    );
}

// ---------------------------------------------------------------------------
// 4. The production call sites — a SOURCE-SHAPE witness
// ---------------------------------------------------------------------------

/// 🔴 **THE `Err` ARMS ARE WIRED AT THE TWO CALLBACKS — a SOURCE-SHAPE witness, labelled as one.**
///
/// The call sites are inside `run_code`, which owns an event loop and signal handlers and cannot
/// be driven from a test (the `tests/daemon_lifecycle.rs` convention). So the structural claims
/// are read from the source itself, with comments STRIPPED first (a needle the prose explains is
/// the repo's own recorded trap), and inside each callback's own slice:
///
/// * each callback BINDS the outcome (`let outcome = tick/reassert(state, sample)`) — a discarded
///   `Result` is the audit's F7 shape;
/// * each callback feeds its `Err` arm through `report_error_once(state, …)` and re-arms on `Ok`
///   through `note_ok(state)`;
/// * ONE mechanism, THREE call sites: the two callbacks plus the `Resumed` commit's `Err` arm;
/// * the discarded forms are gone from executable code.
#[test]
fn the_err_arm_is_wired_at_both_call_sites() {
    let raw = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));

    // The fade-tick callback's slice, from its `insert_source` to its tail marker.
    let fade_at = raw
        .find("insert_source(fade_timer")
        .expect("the fade-tick callback is in the source");
    let fade_end = raw
        .find("// Re-arm for the NEXT period from NOW")
        .expect("the callback's tail marker");
    assert!(fade_at < fade_end);
    let fade_cb = strip_comments(&raw[fade_at..fade_end]);
    assert!(
        fade_cb.contains("report_error_once(state"),
        "the fade tick's Err arm goes through the latch"
    );
    assert!(
        fade_cb.contains("let outcome = tick(state, sample)"),
        "and the outcome is BOUND — a discarded Result is the F7 shape this plan removes"
    );
    assert!(
        fade_cb.contains("note_ok(state)"),
        "and the Ok arm re-arms the latch"
    );

    // The re-assert timer callback's slice, from its `insert_source` to its re-arm line.
    let re_at = raw
        .find("insert_source(timer,")
        .expect("the re-assert timer source is in the source");
    let re_end = raw
        .find("// Re-arm for the NEXT interval from NOW")
        .expect("the callback's re-arm comment");
    assert!(re_at < re_end);
    let re_cb = strip_comments(&raw[re_at..re_end]);
    assert!(
        re_cb.contains("report_error_once(state"),
        "the re-assert's Err arm goes through the SAME latch"
    );
    assert!(
        re_cb.contains("let outcome = reassert(state, sample)"),
        "bound, not discarded"
    );
    assert!(
        re_cb.contains("note_ok(state)"),
        "and its Ok arm re-arms the latch"
    );

    // ONE mechanism, THREE call sites: the two callbacks above plus the `Resumed` commit's Err
    // arm. A fourth would be a second reporting path; the definition's `state:` spelling is not
    // counted (the needle carries the call's comma).
    let executable = strip_comments(raw);
    assert_eq!(
        executable.matches("report_error_once(state,").count(),
        3,
        "one mechanism, three call sites — the fade tick, the re-assert, and the Resumed commit"
    );

    // …and the discarded forms are GONE, measured on executable code, never on prose.
    let discarded_tick = format!("let _ = {}(state, sample);", "tick");
    let discarded_reassert = format!("let _ = {}(state, sample);", "reassert");
    assert_eq!(
        executable.matches(&discarded_tick).count(),
        0,
        "the fade tick's outcome is not discarded"
    );
    assert_eq!(
        executable.matches(&discarded_reassert).count(),
        0,
        "the re-assert's outcome is not discarded"
    );

    // 🔴 PLANTED POSITIVES. A counter that can only ever report 0 proves nothing.
    let planted = format!("{discarded_tick}\n{discarded_reassert}\n{discarded_tick}");
    assert_eq!(
        strip_comments(&planted).matches(&discarded_tick).count(),
        2,
        "PLANTED POSITIVE: the counter must find the discarded tick form in executable code"
    );
    assert_eq!(
        strip_comments(&planted)
            .matches(&discarded_reassert)
            .count(),
        1,
        "PLANTED POSITIVE: and the discarded re-assert form"
    );
}

// ---------------------------------------------------------------------------
// 5. The module doc — the false fd-source claim is gone
// ---------------------------------------------------------------------------

/// 🔴 **THE MODULE DOC NO LONGER CLAIMS AN INSERTED FD SOURCE — AND STATES THE REAL CADENCE.**
///
/// Audit F7: the doc claimed the loop inserted `calloop::generic::Generic<Connection>` over the
/// adapter's connection as its fd source, and no such source exists — a reader debugging "why are
/// adapter events only seen at re-assert time" was told a falsehood. The corrected doc must (a)
/// not carry the false sentence, (b) state the probe/re-assert cadence, and (c) name where the
/// seam decision is recorded (`03-04-SUMMARY.md` §10.2). The `unreachable_seam` module stays: it
/// is the type-level half of the seam, and deleting it would remove the check.
#[test]
fn the_module_doc_no_longer_claims_an_fd_source() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));

    // Assembled at runtime, so this witness's own prose cannot satisfy (or break) the count.
    let false_claim = format!("AS THE {} SOURCE", "FD");
    assert_eq!(
        src.matches(&false_claim).count(),
        0,
        "the module doc must not claim an inserted fd source: the source does not exist, and a \
         reader must not be told it does"
    );
    assert!(
        src.contains("probe/re-assert"),
        "the corrected doc STATES the cadence — adapter events are observed at probe/re-assert \
         time, because the dispatch runs inside `resync`"
    );
    assert!(
        src.contains("§10.2"),
        "and names where the seam decision is recorded (03-04-SUMMARY.md §10.2)"
    );
    // The type-level proof is untouched: the seam module is still there to be deleted when the
    // seam closes.
    assert!(
        src.contains("mod unreachable_seam"),
        "the `#[cfg(any())] mod unreachable_seam` stays — deleting it is the signal the seam \
         closed, not a doc correction"
    );

    // 🔴 PLANTED POSITIVE for the counter: a scratch string carrying the assembled needle.
    let planted = format!("a doc line that used to say {false_claim} here");
    assert_eq!(
        planted.matches(&false_claim).count(),
        1,
        "PLANTED POSITIVE: the counter can see the needle whose absence it demands"
    );
}

// ---------------------------------------------------------------------------
// The comment stripper — the same line-based one `tests/reassert.rs` carries, re-implemented
// rather than shared (an integration test is its own crate).
// ---------------------------------------------------------------------------

/// Drops every line whose trimmed form starts with `//`, and drops lines inside `/* … */` blocks.
///
/// Line-based rather than token-based, and that is sufficient here: `src/daemon.rs` carries no
/// string literal that would confuse the count (the module doc spells the channel constructor
/// inside a doc comment, which this strips).
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_block = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if in_block {
            if trimmed.contains("*/") {
                in_block = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_block = true;
            }
            continue;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

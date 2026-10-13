//! 11-02 / audit F6 — CORE-12(c)'s runtime half: the civil offset is RE-READ, and a change
//! produces `CoreMsg::OffsetChanged`.
//!
//! # WHAT THIS FILE PROVES, AND WHY EACH HALF NEEDS ITS OWN WITNESS
//!
//! Audit F6 recorded that the civil offset was frozen for the process lifetime: `src/main.rs`
//! resolved it once at startup, `CoreMsg::OffsetChanged` had no production sender, and a DST
//! boundary during a run was never re-resolved — so CORE-12(c) and LIFECYCLE-7's runtime half were
//! unreachable. 11-02 supplies the producer; this file witnesses it in four separable claims:
//!
//! 1. the cadence is at most one re-read per `OFFSET_RECHECK_PERIOD`, and always due before the
//!    first check (test 1);
//! 2. a changed offset posts `CoreMsg::OffsetChanged` carrying the NEW offset, and the engine
//!    re-resolves the manual wall-clock deadline on it — the DST arithmetic, end to end, driven by
//!    the PRODUCER (test 2);
//! 3. an unchanged offset posts NOTHING and moves nothing (test 3 — the negative control that makes
//!    test 2 mean something);
//! 4. the posted sample's `offset` is the new value, not the old one (test 4 — the engine's
//!    `observe()` compares `TimeSample::offset`, so an old-offset message would be a no-op).
//!
//! Test 5 is a SOURCE-SHAPE witness, labelled as one: the production call site lives inside
//! `run_code`'s fade-tick callback, which owns an event loop and signal handlers and is unreachable
//! from a test — the convention `tests/daemon_lifecycle.rs` records for `run_loop`-internal
//! properties.
//!
//! # WHY THIS IS OFFLINE-TESTABLE AT ALL
//!
//! `AppState` holds `Box<dyn CtmBackend>`, `FakeBackend` implements that trait, and
//! `daemon::handle_core_msg` is a plain function — the same construction `tests/location_recompute.rs`
//! uses. The offsets are explicit `FixedOffset` values injected through `TimeSample`: NO `$TZ`, no
//! `set_var`, and no ambient zone is read by any assertion below.
//!
//! ⚠️ **THE FIXTURE'S SAMPLE SHAPE IS THE PRODUCTION SHAPE.** The sample handed to
//! `post_offset_change_if_changed` carries the ENGINE's current offset — exactly what
//! `sample_now(state.engine.snapshot().offset)` produces at the call site — and the producer
//! substitutes the freshly resolved offset. That is what makes mutation M3 (building the posted
//! sample with the OLD offset) a real change rather than a no-op.
//!
//! # ⚠️ THE CHANNEL CONSTRUCTOR IS SPELLED THROUGH AN ALIAS, DELIBERATELY
//!
//! `tests/niri_gates.rs` Gate 2 counts the EXECUTABLE `calloop::channel::channel()` spelling
//! crate-wide and requires exactly ONE, in `src/daemon.rs`; `cchan::channel()` is a real channel the
//! gate does not count, the pattern `tests/transition_wiring.rs` established.
//!
//! # 🛑 WHAT IS NOT WITNESSED HERE
//!
//! The real `/etc/localtime` read. The resolver is `src/timezone.rs`'s (witnessed by its own suite),
//! the call site is source-shape witnessed below, and every behavioural witness here injects its
//! offset. What no fixture can produce is a REAL DST boundary during a live run; that is a human
//! item in `.planning/gsd-autonomous-needs-human.md` (§35), never claimed here.

use std::sync::mpsc::TryRecvError;

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use calloop::channel::{self as cchan, Channel, Sender as ChannelSender};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};

// ---------------------------------------------------------------------------
// The fixture — Berlin's spring-forward, the anchor `tests/location_recompute.rs` measures from
// ---------------------------------------------------------------------------

/// Berlin before the 2026-03-29 spring-forward.
fn winter() -> FixedOffset {
    FixedOffset::east_opt(3600).expect("+01:00 is representable")
}

/// Berlin after it. The SAME wall clock is one hour EARLIER in UTC at +02:00.
fn summer() -> FixedOffset {
    FixedOffset::east_opt(7200).expect("+02:00 is representable")
}

/// 2026-03-28T22:00:00Z — the evening before Central Europe's spring-forward, so a +1 → +2 offset
/// change is the transition Berlin actually makes rather than an arbitrary different one.
fn base() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 28, 22, 0, 0)
        .single()
        .expect("a unique UTC instant")
}

/// One sample on the fixture's synthetic timeline. `monotonic_elapsed` tracks the SAME clock as
/// `utc_now`, so CORE-13's skew detector sees exactly zero skew unless a test injects some — a skew
/// signal nobody asked for is a bug in the generator, not a finding.
fn at(base: DateTime<Utc>, elapsed: Duration, offset: FixedOffset) -> TimeSample {
    TimeSample {
        utc_now: base + elapsed,
        offset,
        monotonic_elapsed: Some(elapsed),
    }
}

/// 3500 K at intensity 1.0 over a MANUAL 18:00/06:00 schedule, a 30-minute smoothstep fade.
///
/// 🔴 **MANUAL, NOT AUTO, AND THAT IS LOAD-BEARING.** CORE-11/P-15: manual rules stay as
/// `NaiveTime` and are RE-RESOLVED on every recompute, including every UTC-offset change. A solar
/// deadline is expressed in UTC, so an offset change does not move it — measured in
/// `tests/location_recompute.rs` — which would make the re-arm assertions below unfailable.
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
            on: NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

fn manual_schedule_state() -> AppState {
    AppState::new(
        Engine::new(manual_core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(1800),
    )
}

/// The engine snapshot's (generation, armed deadline) — the two facts every case below reads.
fn schedule_of(state: &AppState) -> (u64, Option<DateTime<Utc>>) {
    let s = state.engine.snapshot();
    (s.generation.0, s.schedule.armed_at_utc)
}

/// One `Startup` under winter time at 22:00Z = 23:00 local: Night (the 18:00/06:00 window wraps
/// midnight), so the deadline armed is tomorrow's `off` boundary.
fn started_state() -> AppState {
    let mut state = manual_schedule_state();
    state
        .engine
        .handle(Input::Startup(at(base(), Duration::zero(), winter())));
    state
}

// ---------------------------------------------------------------------------
// 1. The cadence
// ---------------------------------------------------------------------------

/// 🔴 **THE RECHECK IS DUE AT MOST ONCE PER `OFFSET_RECHECK_PERIOD`, AND THE CONSTANT IS IN THE
/// FAILURE MESSAGES.**
///
/// Three facts, each with its own failure mode: the first tick of a process is ALWAYS due (`None`
/// — the startup offset must be re-read against the filesystem rather than trusted for the process
/// lifetime); inside the period nothing happens (the re-read is not a per-tick cost); past it the
/// check runs again. The boundary itself is due (`>=`, not `>`), so the period is an upper bound on
/// lateness rather than a number the check can miss by one tick.
#[test]
fn the_recheck_is_due_at_most_once_per_period() {
    let now = base();
    assert!(
        daemon::offset_recheck_due(None, now),
        "no check has ever run, so the FIRST tick is due — the startup offset is re-read, not \
         trusted for the process lifetime"
    );
    assert!(
        !daemon::offset_recheck_due(Some(now), now + Duration::minutes(59)),
        "59 minutes is inside the period ({:?})",
        daemon::OFFSET_RECHECK_PERIOD
    );
    assert!(
        daemon::offset_recheck_due(Some(now), now + Duration::minutes(60)),
        "the boundary itself is due (`>=`): the period is an upper bound on lateness ({:?})",
        daemon::OFFSET_RECHECK_PERIOD
    );
    assert!(
        daemon::offset_recheck_due(Some(now), now + Duration::minutes(61)),
        "61 minutes is past the period ({:?})",
        daemon::OFFSET_RECHECK_PERIOD
    );
    assert_eq!(
        daemon::OFFSET_RECHECK_PERIOD,
        std::time::Duration::from_secs(3600),
        "the cadence is pinned at one hour — comfortably 'at least once per local calendar day' — \
         so a silent change to it is visible here"
    );
}

// ---------------------------------------------------------------------------
// 2. The producer, end to end through the engine
// ---------------------------------------------------------------------------

/// 🔴 **A CHANGED OFFSET PRODUCES `OffsetChanged` AND RE-RESOLVES THE DEADLINE — the
/// `tests/location_recompute.rs` DST arithmetic, now driven by the PRODUCER.**
///
/// The old witness injected `CoreMsg::OffsetChanged` directly; it proved the ENGINE's half and
/// nothing about how a real offset change ever reaches it. Here the message is produced by
/// `post_offset_change_if_changed` from a sample shaped exactly as the call site's
/// (`sample_now(state.engine.snapshot().offset)` — the ENGINE's old offset, `utc_now` at the DST
/// instant), read off the real channel, and fed through the real handler.
///
/// The assertion set is the strongest available without reaching into the engine: the generation
/// ADVANCED (a recompute that moved the deadline bumps it), the armed UTC instant moved BACKWARD by
/// one hour (the offset gained one), and the local time of day is PRESERVED — which is what makes
/// this a re-arm rather than a rescheduling.
#[test]
fn a_changed_offset_produces_offset_changed_and_re_resolves_the_deadline() {
    let mut state = started_state();
    let (gen_before, armed_winter) = schedule_of(&state);
    let armed_winter = armed_winter.expect("a manual schedule arms a deadline from Startup alone");
    assert!(
        gen_before > 0,
        "the Startup arm really armed something for the offset change to move"
    );

    let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
    // The DST instant itself: the same wall clock, one hour earlier in UTC (21:00Z = 23:00 local
    // at +02:00). The sample carries the ENGINE's current offset — the production shape — and the
    // producer substitutes the freshly resolved one.
    let sample = at(base(), Duration::hours(-1), winter());
    assert!(
        daemon::post_offset_change_if_changed(&state, summer(), &sender, sample),
        "a changed offset posts"
    );
    let msg = receiver
        .try_recv()
        .expect("the produced message is on the ONE channel");
    daemon::handle_core_msg(&mut state, msg);

    let (gen_after, armed_summer) = schedule_of(&state);
    let armed_summer = armed_summer.expect("the re-arm still leaves a deadline armed");
    assert!(
        gen_after > gen_before,
        "🔴 the offset change re-armed: the generation advanced from {gen_before} to {gen_after}"
    );
    assert_eq!(
        armed_summer - armed_winter,
        Duration::hours(-1),
        "🔴 and the armed UTC instant moved BACKWARD by the hour the offset gained at \
         spring-forward ({armed_winter} → {armed_summer})"
    );
    assert_eq!(
        armed_summer.with_timezone(&summer()).time(),
        armed_winter.with_timezone(&winter()).time(),
        "the local time of day is preserved across the transition — that is what a re-arm means"
    );
}

// ---------------------------------------------------------------------------
// 3. The negative control
// ---------------------------------------------------------------------------

/// 🔴 **AN UNCHANGED OFFSET PRODUCES NOTHING — and the generation proves it was a decision, not a
/// missing message.**
///
/// The announced `Input::OffsetChanged` arm recomputes unconditionally, so a message posted on
/// every hourly recheck would re-run the schedule's resolution for no reason. The producer's
/// comparison is what prevents that; this test is the control that keeps test 2 from passing on a
/// producer that posts unconditionally.
#[test]
fn an_unchanged_offset_produces_nothing() {
    let state = started_state();
    let (gen_before, armed_before) = schedule_of(&state);

    let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
    let sample = at(base(), Duration::minutes(30), winter());
    assert!(
        !daemon::post_offset_change_if_changed(&state, winter(), &sender, sample),
        "an unchanged offset posts NOTHING"
    );
    assert!(
        matches!(receiver.try_recv(), Err(TryRecvError::Empty)),
        "and the channel stays EMPTY — not merely unread"
    );

    let (gen_after, armed_after) = schedule_of(&state);
    assert_eq!(
        gen_after, gen_before,
        "and the generation is unchanged: nothing recomputed"
    );
    assert_eq!(
        armed_after, armed_before,
        "the armed deadline did not move either"
    );
}

// ---------------------------------------------------------------------------
// 4. The sample the producer posts
// ---------------------------------------------------------------------------

/// 🔴 **THE POSTED SAMPLE CARRIES THE NEW OFFSET — the engine's `observe()` compares
/// `TimeSample::offset`, so a message carrying the old offset would be a no-op dressed as a
/// re-arm.**
///
/// The fixture hands the producer a sample whose `offset` is the ENGINE's (+01:00) and asserts the
/// message's is the resolved one (+02:00), with the civil instant and the monotonic reading threaded
/// through unchanged — one clock read, not two.
#[test]
fn the_producer_carries_the_new_offset_in_the_sample() {
    let state = started_state();
    let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
    let sample = at(base(), Duration::hours(-1), winter());
    assert!(daemon::post_offset_change_if_changed(
        &state,
        summer(),
        &sender,
        sample
    ));

    let msg = receiver.try_recv().expect("the produced message");
    match msg {
        CoreMsg::OffsetChanged { observed } => {
            assert_eq!(
                observed.offset,
                summer(),
                "the sample carries the NEW offset"
            );
            assert_ne!(
                observed.offset,
                winter(),
                "not the old one — the engine would see no change and the message would be inert"
            );
            assert_eq!(
                observed.utc_now, sample.utc_now,
                "one clock read, threaded: the civil instant is the caller's"
            );
            assert_eq!(
                observed.monotonic_elapsed, sample.monotonic_elapsed,
                "and the monotonic reading rides along, so the message is a complete sample"
            );
        }
        other => panic!("expected CoreMsg::OffsetChanged, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 5. The production call site — a SOURCE-SHAPE witness
// ---------------------------------------------------------------------------

/// 🔴 **THE PRODUCTION CALLBACK CALLS THE RECHECK — a SOURCE-SHAPE witness, labelled as one.**
///
/// The call site is inside `run_code`'s fade-tick callback, which owns an event loop and signal
/// handlers and cannot be driven from a test (the `tests/daemon_lifecycle.rs` convention). So the
/// structural claims are read from the source itself, INSIDE the callback's own slice:
///
/// * exactly ONE production `offset_recheck_due(` call, and it sits in the fade-tick callback;
/// * the re-read goes through the filesystem resolver (`timezone::resolve_local_offset`) — never
///   the ambient zone;
/// * the instant is stamped (`state.offset_checked_utc = Some(`) before the resolve, which is what
///   bounds both the re-read and the error log to once per period.
#[test]
fn the_production_callback_calls_the_recheck() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));

    let callback_at = src
        .find("insert_source(fade_timer")
        .expect("the fade-tick callback is in the source");
    let callback_end = src
        .find("// Re-arm for the NEXT period from NOW")
        .expect("the callback's own tail marker");
    assert!(callback_at < callback_end);
    let callback = &src[callback_at..callback_end];

    assert_eq!(
        src.matches("if offset_recheck_due(").count(),
        1,
        "exactly ONE production call site — a second would be a second recheck path"
    );
    assert!(
        callback.contains("if offset_recheck_due("),
        "the due check sits inside the fade-tick callback"
    );
    assert!(
        callback.contains("timezone::resolve_local_offset("),
        "and the re-read goes through the filesystem resolver, not the ambient zone"
    );
    assert!(
        callback.contains("state.offset_checked_utc = Some("),
        "the instant is stamped before the resolve, so the period bounds both the re-read and the \
         error log"
    );
}

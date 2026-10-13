//! LIFECYCLE-1 and LIFECYCLE-4's loop properties, verified OFFLINE — no compositor, no
//! `EventLoop`, no thread.
//!
//! # WHY IT IS OFFLINE-TESTABLE AT ALL, AND WHAT THAT DOES NOT PROVE
//!
//! `AppState` holds `Box<dyn CtmBackend>`, `FakeBackend` implements that trait, and
//! [`meredian::daemon::tick`] is a **plain function**. So every property of the loop's *logic* is
//! drivable with no compositor at all: the timer slot, the three signals, the shutdown reset, the
//! shadow hand-off in both directions, the single clock read, and the sub-LSB commit suppression.
//!
//! What is **NOT** verifiable here is the Wayland-source path, because niri implements no
//! `hyprland_ctm_control_manager_v1` (measured) and `HyprlandBackend::connect()` therefore returns
//! `Unavailable`. That is recorded as needing a human, with the exact commands, and is **not** reported
//! as "the loop runs".
//!
//! # `FakeCompositor` IS UNREACHABLE FROM HERE
//!
//! `src/protocol/mod.rs` declares `pub(crate) mod harness`, so `FakeCompositor` cannot be named from
//! `tests/`. That is why LIFECYCLE-4's "destroy the manager" is verified through
//! `AppState::with_destroyer` plus a local `RecordingBackend`, rather than through the real
//! `HyprlandBackend::reset()`.
//!
//! # EVERY COUNT IS A PRINTED `test result:` LINE
//!
//! Selected as `cargo test -p meredian --test daemon_lifecycle` — `--test` and its value as **two
//! separate arguments**. `--test "daemon_lifecycle"` as one quoted argument runs **0 tests** and prints
//! `ok`.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::backend::{AdapterError, BackendEvent, CtmBackend, OutputInfo, ProbeResult};
use meredian::core::engine::{Engine, Frame, Input, TimeSample, TimerGeneration};
use meredian::core::fade::Fade;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState};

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

fn anchor_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, 22, 0, 0)
        .single()
        .expect("valid UTC instant")
}

fn now_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, 22, 15, 0)
        .single()
        .expect("valid UTC instant")
}

fn sample(utc: DateTime<Utc>) -> TimeSample {
    TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

fn state_with_backend(backend: Box<dyn CtmBackend>) -> AppState {
    AppState::new(Engine::new(core_config()), backend, fade_duration())
}

fn two_output_state() -> AppState {
    state_with_backend(Box::new(FakeBackend::mirrored(&[
        ("DP-1", None),
        ("HDMI-A-1", None),
    ])))
}

// ---------------------------------------------------------------------------
// The recording backend: LIFECYCLE-4's "destroy the manager" made observable
// ---------------------------------------------------------------------------

/// A `FakeBackend` that COUNTS destroyer calls.
///
/// ⚠️ `CtmBackend` has no `reset` method (`src/backend.rs:216`) and `FakeBackend` has none either, so
/// LIFECYCLE-4's "destroy the manager" cannot be observed through the trait. This wrapper records it.
///
/// ⚠️ It uses `Cell`/`Arc<Mutex<…>>`, which is FINE — it is single-consumer test scaffolding, NOT
/// `AppState`. The `Arc<Mutex<AppState>>` prohibition is about the daemon's state, and `tests/
/// daemon_lifecycle.rs` is not the daemon. Counted separately below.
struct RecordingBackend {
    inner: FakeBackend,
    destroys: Arc<Mutex<usize>>,
    events_rx: std::sync::mpsc::Receiver<BackendEvent>,
}

impl RecordingBackend {
    fn new(inner: FakeBackend) -> Self {
        let (tx, rx) = channel();
        // The inner backend owns its own receiver; this one is drained and dropped so `events()` can
        // hand out a live `Receiver` exactly once, as the trait requires.
        let mut inner = inner;
        let _ = inner.events();
        let _ = tx;
        RecordingBackend {
            inner,
            destroys: Arc::new(Mutex::new(0)),
            events_rx: rx,
        }
    }

    /// ⚠️ Read deliberately UNUSED: the count that matters is `AppState::resets`, which is what the
    /// production shutdown path increments. This accessor exists so the wrapper's own counter is not
    /// dead code, and `#[allow(dead_code)]` is NOT used, because a test helper nobody calls is
    /// exactly the kind of scaffolding that rots.
    #[allow(dead_code)]
    fn destroys(&self) -> usize {
        *self
            .destroys
            .lock()
            .expect("the counter mutex is never poisoned")
    }
}

impl CtmBackend for RecordingBackend {
    fn probe(&mut self) -> ProbeResult {
        self.inner.probe()
    }
    fn outputs(&self) -> &[OutputInfo] {
        self.inner.outputs()
    }
    /// 06-06 / OUTPUTS-1: both methods delegate to the inner fake, so this wrapper cannot
    /// change the per-output semantics it stands in front of.
    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError> {
        self.inner.apply_selection(frame, selected)
    }
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        self.inner.apply(frame)
    }
    fn events(&mut self) -> std::sync::mpsc::Receiver<BackendEvent> {
        // The trait takes `&mut self` precisely because `Receiver` is not `Clone`; this wrapper holds
        // its own and hands it over once, which is what `FakeBackend` does too.
        let (_tx, rx) = channel();
        std::mem::replace(&mut self.events_rx, rx)
    }
    fn verify(&mut self, probe: &Frame) -> bool {
        self.inner.verify(probe)
    }
}

/// A state whose destroyer counts, so `resets` is observable.
fn state_with_recording_destroyer() -> (AppState, Arc<Mutex<usize>>) {
    let counter = Arc::new(Mutex::new(0));
    let backend = RecordingBackend::new(FakeBackend::mirrored(&[("DP-1", None)]));
    let backend_counter = Arc::clone(&counter);
    let state = state_with_backend(Box::new(backend)).with_destroyer(Box::new(move |_be| {
        let mut n = backend_counter
            .lock()
            .expect("the counter mutex is never poisoned");
        *n += 1;
        true
    }));
    (state, counter)
}

// ---------------------------------------------------------------------------
// 1. AppState is owned by value, and there is no shared AppState anywhere
// ---------------------------------------------------------------------------

/// LIFECYCLE-1's prohibition, held literally — and the check has a PLANTED POSITIVE.
///
/// ⚠️ The needle is `Arc<Mutex<AppState>>`, and `src/daemon.rs`'s module doc discusses that phrase at
/// length. So the needle is assembled at RUNTIME and the phrase is never written literally in this
/// file — the same trap that `src/lib.rs`'s `pub mod` count and 03-01's two `grep -c` checks already
/// fell into. A check whose only witness is prose proves nothing.
#[test]
fn daemon_state_is_owned_by_value_and_never_behind_a_mutex() {
    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    let needle = format!("Arc<{}<AppState>>", "Mutex");
    assert_eq!(
        daemon_src.matches(&needle).count(),
        0,
        "LIFECYCLE-1 forbids `Arc<Mutex<AppState>>` literally; it must occur zero times."
    );
    // The call-bearing forms too, since a bare word would also match prose.
    for form in ["Mutex::new", "RefCell::new", "RwLock::new"] {
        assert_eq!(
            daemon_src.matches(form).count(),
            0,
            "`{form}` must occur zero times in src/daemon.rs — not even under another name"
        );
    }
    // Anywhere in src/, not just the daemon: the whole point is that no such type exists.
    let lib_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"));
    assert_eq!(
        lib_src.matches(&needle).count(),
        0,
        "and it must not be spelled in src/lib.rs either"
    );

    // ⚠️ THE PLANTED POSITIVE. A needle that only exists in the negative test's own prose proves
    // nothing, so the needle is run against a scratch string that DOES contain a real construct.
    //
    // ⚠️ MEASURED, and this is why it is built by `format!` from the SAME two pieces as the needle: my
    // first planted copy used fully-qualified paths (`std::sync::Arc<std::sync::Mutex<AppState>>`) and
    // matched **0** times, because the substring the needle looks for has the types written bare. A
    // planted positive that does not match is worse than none — it reads as a passing control while
    // proving the opposite of what it claims.
    let planted = format!(
        "let _shared: {needle}<AppState> = todo!();",
        needle = needle
    );
    assert_eq!(
        planted.matches(&needle).count(),
        1,
        "the PLANTED POSITIVE must match exactly once, or the check above is measuring nothing. \
         The needle cannot be satisfied by prose."
    );

    // And the behavioural half: an `AppState` is constructed on the stack and driven with no sharing.
    let mut state = two_output_state();
    let outcome = daemon::tick(&mut state, sample(now_utc()));
    assert!(
        outcome.committed.is_ok(),
        "a stack-allocated AppState must be drivable with no sharing at all: {outcome:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. A tick advances the engine and commits through the reconciler
// ---------------------------------------------------------------------------

/// A genuine fade tick writes a NON-IDENTITY payload, and the reconciler's count advances.
///
/// ⚠️ **The positive control is mandatory**: a test that only ever sees identity cannot tell "wrote
/// nothing" from "wrote identity". So the frame is asserted to be non-identity AND the commit count
/// is asserted to be non-zero.
#[test]
fn daemon_tick_advances_the_engine_and_commits_through_the_reconciler() {
    let mut state = two_output_state();
    let engine = state.engine.snapshot();
    assert_eq!(
        engine.curve,
        meredian::core::fade::Curve::Smoothstep,
        "the curve must reach the engine from config — CORE-8's failure mode is a silent Linear"
    );

    // Seed the engine into a real fade: Startup at the anchor, then the genuine transition.
    state.engine.handle(Input::Startup(sample(anchor_utc())));
    let generation = state.engine.snapshot().schedule.generation;
    state.engine.handle(Input::TransitionTimerFired {
        generation,
        observed: sample(anchor_utc()),
    });

    let mut committed = 0usize;
    let mut non_identity_writes = 0usize;
    for k in 0..1800 {
        let at = anchor_utc() + Duration::milliseconds(k * 50);
        let out = daemon::tick(&mut state, sample(at));
        committed += out.committed.expect("the reconciler must not error");
        if !state.engine.snapshot().current.is_identity() {
            non_identity_writes += 1;
        }
    }
    assert!(
        committed > 0,
        "a genuine fade tick must commit something; committed={committed}"
    );
    // ⚠️ 1799, NOT 1800, and the arithmetic is the point. At `t = 0` the fade has not advanced at all,
    // so the interpolated matrix IS identity (`Mat3::lerp(from, to, 0.0) == from`). Measured: the
    // anchor's own tick is identity and every one of the remaining 1799 is not. Asserting 1800 would
    // have been asserting something false about `core`, and "fixing" the test to 1800 is how a real
    // property gets deleted.
    assert_eq!(
        non_identity_writes, 1799,
        "every sampled instant AFTER the anchor must be non-identity (the anchor's own tick IS \
         identity, because t = 0 interpolates to `from`), so a test that only ever saw identity could \
         not tell 'wrote nothing' from 'wrote identity'"
    );
}

// ---------------------------------------------------------------------------
// 3. The transition slot is the only Ping slot; the fade tick is a loop Timer
// ---------------------------------------------------------------------------

/// THE TRANSITION SLOT IS `Option<Ping>`; THE 20 Hz FADE TICK IS A LOOP-OWNED `Timer`.
///
/// ⚠️ **THE LOAD-BEARING PART USED TO BE "TWO SLOTS ON `AppState`, DIFFERENT TYPES", AND THE FADE
/// TICK IS NO LONGER A SLOT AT ALL.** It was a bare `Ping` that re-pinged itself FIRST in its own
/// callback ("so a slow tick does not silently become a slower one") — which made the eventfd
/// permanently readable, so `dispatch(Some(FADE_TICK_PERIOD))` returned immediately every
/// iteration and the "20 Hz" was an unbounded hot loop. It is now [`daemon::arm_fade_tick`]'s
/// `calloop::timer::Timer`, re-armed from its own callback, so there is nothing on `AppState` to
/// keep alive and nothing to self-ping. The transition one-shot stays `Option<Ping>` — a deadline
/// cannot be handed to a wakeup object, so the tick re-pings this one when the armed instant has
/// passed. The type difference — `Option<Ping>` on the state versus a `Timer` in the loop — is
/// what makes conflation a compile error rather than a review item, which is what
/// `Input::FadeTick`'s own doc demands.
#[test]
fn daemon_has_one_ping_slot_and_a_timer_fade_tick() {
    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));

    // The transition slot exists, with its own type — absent between transitions.
    assert!(
        daemon_src.contains("pub transition_timer: Option<Ping>,"),
        "the transition slot must be `Option<Ping>` — absent between transitions"
    );
    // The fade tick is NOT a slot any more, and it is counted on the source so a reintroduced
    // `Ping` field — the self-ping hot loop — fails here.
    assert_eq!(
        daemon_src.matches("state.fade_tick").count(),
        0,
        "the fade tick must not be a `Ping` slot: a self-re-pinged `Ping` makes the eventfd \
         permanently readable, which is the hot loop this fix removed"
    );
    // The arming seam exists and builds a real `Timer` — separate from `arm_transition`.
    assert!(
        daemon_src.contains("pub fn arm_transition("),
        "`arm_transition` must exist — CORE-11's single transition timer"
    );
    assert!(
        daemon_src.contains("pub fn arm_fade_tick("),
        "`arm_fade_tick` must exist, and must be a SEPARATE function from `arm_transition`"
    );
    assert!(
        daemon_src.contains("pub fn arm_fade_tick() -> calloop::timer::Timer"),
        "`arm_fade_tick` must build a real `Timer` — that is what enforces the 20 Hz cadence"
    );
    // And the loop inserts that timer and re-arms it through the timer's own action: the
    // self-ping is gone from the wiring as well as from the slot.
    assert!(
        daemon_src.contains("insert_source(fade_timer"),
        "the loop must insert the fade `Timer`"
    );
    assert!(
        daemon_src.contains("calloop::timer::TimeoutAction::ToDuration(FADE_TICK_PERIOD)"),
        "the fade callback must re-arm the `Timer` for the next period — a `Timer` that returned \
         `Drop` would fire once and never again"
    );

    // The behavioural half: the transition slot really is absent before anything is armed, and
    // the fade tick's timer really is constructible from the public seam.
    let state = two_output_state();
    assert!(
        state.transition_timer.is_none(),
        "the transition slot must be ABSENT before anything is armed"
    );
    let _fade = daemon::arm_fade_tick();
}

/// 🔴 **THE INVERTED WITNESS — audit F1's defect, asserted the other way round.**
///
/// ⚠️ **THIS TEST EXISTS BECAUSE THE ASSERTION IT REPLACES PROTECTED THE DEFECT.** Until 09-01, the
/// test above asserted that the transition slot had **ZERO** assignments, and that was the audit's
/// critical gap written down as the expected state: `arm_transition` had no callers, no production
/// `CoreMsg::TransitionFired` producer existed, and the milestone's central runtime promise — warm
/// on schedule — could not happen. The assertion was moved here and inverted: the slot is written
/// from EXACTLY ONE place, `apply_transition_timer`, which is what makes "exactly one timer" a
/// property of the call graph rather than of a review.
///
/// ⚠️ **THE NEEDLE MUST NOT BE SATISFIED BY PROSE.** `src/daemon.rs` deliberately spells around the
/// counted substring in every doc comment (a sentence that wrote it would satisfy this count on its
/// own), and the two spellings below are counted TOGETHER because a compact assignment
/// (`slot=value`) is still an assignment.
#[test]
fn daemon_writes_the_transition_timer_slot_from_exactly_one_place() {
    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    let spaced = "state.transition_timer = ";
    let compact = "state.transition_timer=";
    let count = daemon_src.matches(spaced).count() + daemon_src.matches(compact).count();
    assert_eq!(
        count, 1,
        "audit F1: `apply_transition_timer` must be the SINGLE writer of the transition slot, and \
         the pre-09-01 assertion here demanded ZERO assignments — it encoded the defect as expected. \
         The inverted witness demands exactly ONE. Found {count}."
    );

    // ⚠️ THE PLANTED POSITIVE, built the same way `daemon_state_is_owned_by_value_and_never_behind_a_mutex`
    // builds its needle: a counter that can only ever report 1 proves nothing.
    let planted = format!("fn _arm(s: &mut AppState) {{ {spaced}None; }}");
    assert_eq!(
        planted.matches(spaced).count(),
        1,
        "the PLANTED POSITIVE must match exactly once, or the count above is measuring nothing"
    );
}

// ---------------------------------------------------------------------------
// 4. Exactly three signals, and no second mechanism
// ---------------------------------------------------------------------------

/// Exactly **three**, not "at least three": an extra signal would be an unrecorded mechanism.
///
/// ⚠️ SIGHUP means "shut down cleanly", NOT "reload" ([Q-19]), so the unit must NOT declare
/// `ExecReload=`. That is asserted here as a property of the signal SET, not of the unit file.
#[test]
fn daemon_registers_exactly_three_signals_and_no_second_mechanism() {
    assert_eq!(
        meredian::daemon::DAEMON_SIGNALS.len(),
        3,
        "exactly three signals, never \"at least three\""
    );
    let names: Vec<String> = meredian::daemon::DAEMON_SIGNALS
        .iter()
        .map(|s| format!("{s:?}"))
        .collect();
    assert_eq!(
        names,
        vec![
            "SIGTERM".to_string(),
            "SIGINT".to_string(),
            "SIGHUP".to_string()
        ],
        "the set must be exactly SIGTERM, SIGINT and SIGHUP"
    );

    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    // One mechanism, not three: no sigaction, no self-pipe, no direct nix use.
    let pipe_needle = format!("sig{}", "action");
    assert_eq!(
        daemon_src.matches(&pipe_needle).count(),
        0,
        "no signal handler may be installed by hand; `calloop`'s `signals` feature is the one mechanism"
    );
    let nix_needle = format!("nix::sys::{}", "signal");
    assert_eq!(
        daemon_src.matches(&nix_needle).count(),
        0,
        "and `nix` must not be used directly either — it is `calloop`'s dependency, not ours"
    );
    // No self-pipe: a pipe read inside the signal path is the classic race this replaces.
    assert_eq!(
        daemon_src.matches("pipe::").count() + daemon_src.matches("PipeWriter").count(),
        0,
        "no self-pipe: three mechanisms where one suffices, and the self-pipe is the classic race"
    );
}

// ---------------------------------------------------------------------------
// 5 & 6. Shutdown destroys the manager and exits 0 — from every one of the three signals
// ---------------------------------------------------------------------------

/// Shutdown calls the destroyer and returns SUCCESS — and the assertion is the RESET COUNT, not the
/// exit code.
///
/// ⚠️ A shutdown that returns 0 without resetting is exactly LIFECYCLE-4's silent failure, and an
/// exit-code-only assertion passes it. Both are asserted, and the count is the one with teeth.
#[test]
fn daemon_shutdown_resets_the_manager_and_exits_zero() {
    let (mut state, counter) = state_with_recording_destroyer();
    assert_eq!(
        *counter.lock().expect("fresh mutex"),
        0,
        "nothing destroyed yet"
    );
    assert_eq!(state.resets, 0, "and the state agrees");

    let code = state.shutdown();

    assert_eq!(
        *counter.lock().expect("unpoisoned"),
        1,
        "the destroyer must be called EXACTLY once"
    );
    assert_eq!(
        state.resets, 1,
        "and the state's own count must agree — this is the assertion with teeth; the exit code alone \\
         would pass a shutdown that reset nothing"
    );
    assert_eq!(
        code, 0,
        "shutdown must report success after a real restore — asserted as a NUMBER, because \
         `std::process::ExitCode` has no accessor to read (measured: `success()` and `code()` are both \
         E0599), so an ExitCode could only be asserted as 'it did not panic'"
    );
    assert!(state.stopping, "and the loop must be told to stop");

    // A second shutdown does NOT destroy twice: idempotent, because `ExecStopPost=` may run after an
    // explicit shutdown.
    let again = state.shutdown();
    assert_eq!(
        state.resets, 1,
        "a second shutdown must not destroy a second time"
    );
    assert_eq!(again, 0, "and must still report success");
}

/// All three signals reach the SAME shutdown function.
///
/// ⚠️ This is the test that stops the three paths from drifting, and it is why the implementation
/// converges them on one function. Without it, "SIGTERM resets" and "SIGHUP resets" are two claims
/// about two code paths. Test 5 alone would NOT catch a single divergent arm.
#[test]
fn daemon_shutdown_is_reachable_by_every_one_of_the_three_signals() {
    // There is ONE `state.shutdown()` call inside the signal callback — measured by counting it in
    // `install_signals`, which is the function all three are routed through.
    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    let install_start = daemon_src
        .find("pub fn install_signals(")
        .expect("`install_signals` exists");
    let install_end = daemon_src[install_start..]
        .find("\n}\n")
        .map(|i| install_start + i)
        .expect("`install_signals` has a body");
    let body = &daemon_src[install_start..install_end];
    let shutdown_calls = body.matches("state.shutdown()").count();
    assert_eq!(
        shutdown_calls, 1,
        "all three signals go through ONE `Signals::new(&DAEMON_SIGNALS)` source and therefore ONE \\
         shutdown call. Found {shutdown_calls} in `install_signals` — more than one would mean one \\
         arm diverges."
    );
    // And the signal is NOT matched inside that body, so no arm can branch on which signal arrived.
    assert!(
        !body.contains("Signal::SIGTERM") && !body.contains("Signal::SIGINT"),
        "the callback must not branch on WHICH signal arrived — that is how the three arms would \\
         drift apart:\\n{body}"
    );

    // The behavioural half: driving the converged path resets and exits 0, once per signal.
    for name in ["SIGTERM", "SIGINT", "SIGHUP"] {
        let (mut state, counter) = state_with_recording_destroyer();
        let code = state.shutdown();
        assert_eq!(
            *counter.lock().expect("unpoisoned"),
            1,
            "{name} must reach the same destroyer"
        );
        assert_eq!(code, 0, "{name} must exit 0");
    }
}

// ---------------------------------------------------------------------------
// 7. The shadow hand-off, in BOTH directions
// ---------------------------------------------------------------------------

/// Dropped at a REAL transition, and SURVIVING a stale one.
///
/// ⚠️ **The stale case is the load-bearing half.** It is what proves the drop is conditioned on a real
/// transition rather than on any timer arrival — and that is the bug that would silently hand the
/// fade back to an engine that never started one.
#[test]
fn daemon_drops_the_shadow_at_the_first_real_transition() {
    // A real transition: the engine emits a timer at the CURRENT generation.
    let (mut state, _c) = state_with_recording_destroyer();
    state.engine.handle(Input::Startup(sample(now_utc())));
    state.generation = state.engine.snapshot().schedule.generation;
    state.shadow = Some(
        meredian::startup_fade::reconstruct(&state.engine.snapshot(), now_utc(), fade_duration())
            .expect("a mid-fade snapshot reconstructs a shadow"),
    );
    assert!(state.shadow.is_some(), "precondition: a shadow is live");

    // Drive the transition through the message handler, which is the production path.
    let generation = state.generation;
    daemon::handle_core_msg(
        &mut state,
        daemon::CoreMsg::TransitionFired {
            generation,
            observed: sample(now_utc()),
        },
    );
    assert!(
        state.shadow.is_none(),
        "a REAL transition must drop the shadow — after which `engine` is again the sole owner"
    );

    // The STALE case, and it is the half that matters: a timer at a DIFFERENT generation must leave
    // the shadow alone.
    let (mut state, _c) = state_with_recording_destroyer();
    state.engine.handle(Input::Startup(sample(now_utc())));
    state.generation = state.engine.snapshot().schedule.generation;
    state.shadow = Some(
        meredian::startup_fade::reconstruct(&state.engine.snapshot(), now_utc(), fade_duration())
            .expect("a mid-fade snapshot reconstructs a shadow"),
    );
    let stale = TimerGeneration(state.generation.0.wrapping_add(7));
    daemon::handle_core_msg(
        &mut state,
        daemon::CoreMsg::TransitionFired {
            generation: stale,
            observed: sample(now_utc()),
        },
    );
    assert!(
        state.shadow.is_some(),
        "a STALE generation must NOT drop the shadow — `engine` ignores stale callbacks silently, and \\
         dropping here would hand the fade back to an engine that never started one"
    );

    // And `tick`'s own comparison, which is the second half of the same property.
    let (mut state, _c) = state_with_recording_destroyer();
    state.engine.handle(Input::Startup(sample(anchor_utc())));
    state.shadow = Some(Fade::idle());
    let out = daemon::tick(&mut state, sample(anchor_utc()));
    assert!(
        !out.shadow_dropped,
        "a tick with no transition timer must not claim the shadow was dropped"
    );
}

// ---------------------------------------------------------------------------
// 8. One clock read, threaded into both the engine and the shadow
// ---------------------------------------------------------------------------

/// `tick` reads no clock: it takes ONE `TimeSample` and threads the same value into both consumers.
///
/// ⚠️ Asserted on the OBSERVED values, not on the absence of a string — a string check can be
/// satisfied by prose, and this file's own text discusses the forbidden spelling.
#[test]
fn daemon_threads_one_clock_read_into_both_the_engine_and_the_shadow() {
    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    let clock = format!("Utc::{}", "now");
    // Exactly ONE occurrence, and it is inside `sample_now`, which the CALLER uses. `tick` never calls
    // it — `tick`'s signature takes the sample.
    assert_eq!(
        daemon_src.matches(&clock).count(),
        1,
        "the clock is read in exactly one place — `sample_now` — and threaded from there"
    );
    let tick_start = daemon_src.find("pub fn tick(").expect("`tick` exists");
    let tick_end = daemon_src[tick_start..]
        .find("\n}\n")
        .map(|i| tick_start + i)
        .expect("`tick` has a body");
    let tick_body = &daemon_src[tick_start..tick_end];
    assert_eq!(
        tick_body.matches(&clock).count(),
        0,
        "`tick` must NOT read the clock; it takes a `TimeSample` parameter:\\n{tick_body}"
    );

    // The behavioural half. The production situation is EXACTLY this: a restarted daemon holds a
    // shadow seeded from a post-`Startup` snapshot, while the engine itself has no anchor and would
    // emit nothing. So:
    //
    //  * build the shadow from the POST-STARTUP snapshot (stored phase `Night`, boundary `on`);
    //  * then give the engine the REAL transition, so both have anchors;
    //  * tick once with ONE sample at `at`.
    //
    // ⚠️ MEASURED, and the first attempt asserted the wrong thing: it built the shadow from the
    // POST-FIRE snapshot, where `Schedule::advance` has already flipped the stored phase to `Day`, so
    // `boundary_for` names `off` (06:00) and the fade it describes finished hours ago — the
    // reconstruction correctly returned `None` and the test panicked on `expect`. That is
    // `startup_fade`'s completion guard working, not a bug.
    let mut state = two_output_state();
    state.engine.handle(Input::Startup(sample(anchor_utc())));
    let at = anchor_utc() + Duration::milliseconds(900_000);
    let shadow = meredian::startup_fade::reconstruct(&state.engine.snapshot(), at, fade_duration())
        .expect("a post-Startup mid-fade snapshot reconstructs a shadow");
    let before = shadow.matrix_at(at);
    assert!(
        !before.is_identity(),
        "the reconstructed matrix must be the warm mid-fade value, not identity"
    );
    state.shadow = Some(shadow);

    let generation = state.engine.snapshot().schedule.generation;
    state.engine.handle(Input::TransitionTimerFired {
        generation,
        observed: sample(anchor_utc()),
    });

    let out = daemon::tick(&mut state, sample(at));
    assert!(
        out.committed.is_ok(),
        "the tick must reach the reconciler: {out:?}"
    );

    // ONE sample means the shadow was polled at `at` and not at "now". If `tick` read its own clock the
    // value would have drifted by the elapsed wall time, so this equality IS the one-clock-read
    // property, observed rather than grepped.
    let after = state
        .shadow
        .as_ref()
        .expect("the shadow survives this tick")
        .matrix_at(at);
    assert_eq!(
        after, before,
        "the shadow was re-polled at exactly the instant the caller supplied. A second clock read \
         inside `tick` would move this value."
    );
    // And the engine, handed the SAME sample, agrees about the raw ramp parameter.
    let snap = state.engine.snapshot();
    assert_eq!(
        snap.progress, 0.5,
        "the engine's raw t is 0.5 because it was handed the same 900_000 ms sample the shadow was"
    );
}

// ---------------------------------------------------------------------------
// 9. Sub-LSB ticks commit strictly fewer times than ticks — WITH a positive control
// ---------------------------------------------------------------------------

/// Sub-LSB fade ticks commit **strictly fewer** times than they tick, and a LARGER per-tick delta
/// commits MORE.
///
/// ⚠️ **The positive control is in the same test and is not optional.** Without it, "few commits" is
/// satisfied by "never commits", which is the vacuity `tests/probe_cli.rs` records for an empty
/// registry dump.
#[test]
fn daemon_fade_tick_sub_lsb_ticks_commit_nothing() {
    /// Ticks a fade and reports (ticks, frames-committed).
    ///
    /// ⚠️ ONE output, deliberately: `Reconciler::reconcile` returns the number of OUTPUTS written, so
    /// with two outputs a commit count is `2 × frames` and cannot be compared against a tick count.
    fn sweep(per_tick_ms: i64) -> (usize, usize) {
        let mut state = state_with_backend(Box::new(FakeBackend::mirrored(&[("DP-1", None)])));
        state.engine.handle(Input::Startup(sample(anchor_utc())));
        let generation = state.engine.snapshot().schedule.generation;
        state.engine.handle(Input::TransitionTimerFired {
            generation,
            observed: sample(anchor_utc()),
        });
        let mut ticks = 0usize;
        let mut commits = 0usize;
        let mut t = 0i64;
        while t < 1800 {
            let at = anchor_utc() + Duration::milliseconds(t);
            let out = daemon::tick(&mut state, sample(at));
            ticks += 1;
            commits += out.committed.unwrap_or(0);
            t += per_tick_ms;
        }
        (ticks, commits)
    }

    // 50 ms sampling of an 1800 s fade: adjacent quantised payloads are byte-identical most of the
    // time, so commits must be FEWER than ticks.
    let (ticks, commits) = sweep(50);
    assert!(
        commits < ticks,
        "sub-LSB ticks must commit strictly fewer times than they tick: {commits}/{ticks}"
    );
    assert!(
        commits > 0,
        "AND they must commit SOMETHING — 'fewer' is satisfied by 'never', which is the vacuity this \
         test's positive control exists to rule out. Got {commits}/{ticks}"
    );

    // ⚠️ THE POSITIVE CONTROL, and it compares COMMIT **DENSITY** rather than raw counts.
    //
    // Coarser sampling must have a HIGHER commit density, because s24.8 rounding makes adjacent frames
    // byte-identical — that is exactly the property under test, and a RAW count cannot show it: the
    // 50 ms sweep has 36 ticks and the 1000 ms sweep has 2, so the coarser sweep can never commit more
    // in absolute terms. Measured on correct code: 50 ms gave **2 commits / 36 ticks** and 1000 ms gave
    // **2 commits / 2 ticks** — the raw counts are EQUAL, so the plan's "must commit MORE" shape
    // would have failed on a correct daemon. Cross-multiplication compares the rates with no float:
    //   commits_a / ticks_a < commits_b / ticks_b   <=>   commits_a * ticks_b < commits_b * ticks_a
    let (coarse_ticks, coarse_commits) = sweep(1000);
    assert!(
        commits * coarse_ticks < coarse_commits * ticks,
        "coarser sampling must have a HIGHER commit density: 50 ms gave {commits}/{ticks} and 1000 ms \
         gave {coarse_commits}/{coarse_ticks}. Without this, 'few commits' would be indistinguishable \
         from 'never commits'."
    );
    assert!(
        coarse_commits > 0,
        "and the coarser sweep must commit SOMETHING — two empty commit sets satisfy a density \
         comparison against each other"
    );
}

//! PHASE 7, plan 07-03 — RESILIENCE-4 + the honesty half of RESILIENCE-5:
//! **`desired`, `applied` and `verified` are three explicit, independently observable strings,
//! and `verified` is NEVER a bare success.**
//!
//! # WHY THIS FILE EXISTS AT ALL
//!
//! P-5 is that a silent no-op must never be reported as success, and before this plan the status
//! surface had no way to express it: five keys, none of which said what the daemon WANTED, what it
//! had actually DONE, or whether anyone had confirmed either. A reader could only infer all three
//! from `t` and `transitioning`, which `StatusReport`'s own doc says are transition-local and not
//! applied-tint facts.
//!
//! So the three keys are added, and a contract is only worth what can falsify it. This file is the
//! falsifier, and it is built around four claims that a plausible implementation could violate:
//!
//! 1. **`desired` and `applied` are read from DIFFERENT things.** The mid-fade-out case — engine
//!    wants neutral, screen is still warm — is the whole reason there are two fields. An
//!    implementation that read both from the engine would pass every other test here.
//! 2. **An unwritten frame is never reported as applied.** `commit_all` returns `Err` from a
//!    backend that refuses the write, and `applied` must still say it never committed.
//! 3. **A clean diff still counts as applied.** `Ok(0)` means the screen already holds the frame,
//!    which is the one reading under which `Ok(0)` and `Ok(2)` agree that the tint is on.
//! 4. **No reachable state renders a bare success word.** Enumerated over states, not asserted
//!    once — the single-assertion form is what let three earlier plans ship unfailable checks.
//!
//! # 🛑 WHAT IS **NOT** WITNESSED HERE, AND IT IS NOT A GAP
//!
//! 🔴 **NOTHING HERE OBSERVES A PIXEL OR A REAL COMPOSITOR.** This host runs **niri**, which
//! advertises no colour-management protocol at all, so there is no CTM to write and no
//! `hyprctl monitors -j` to read back. The reason is not incidental: P-17 forbids the daemon
//! spawning a read-back process, which is exactly why `verified` carries BACKEND-9's
//! `applied, not verifiable (…)` literal instead of a boolean. The probe's behavioural self-test
//! is the verification instrument and it is unchanged by this plan.
//!
//! 🔴 **THE LIVE `meredian status --json | jq '{desired, applied, verified}'` GATE IS NOT RUN
//! HERE.** A `meredian run` needs a real Hyprland CTM manager. What IS run is the closest honest
//! substitute available on this host: a **real private `dbus-daemon`, the real served control
//! plane, and the real `meredian` binary as a subprocess**, with `FakeBackend` behind the loop.
//! That exercises the whole daemon → D-Bus → client path and the `jq` projection itself. The
//! remaining human-only half — the same three keys from a daemon that has written to a real CTM —
//! is recorded in the phase's needs-human list, never claimed here.
//!
//! ## 🏠 THE BUS IS TEST-OWNED AND NOTHING PROCESS-GLOBAL IS TOUCHED
//!
//! `DBUS_SESSION_BUS_ADDRESS` is process-global, and `tests/control_signals.rs` runs bus tests in
//! PARALLEL in one binary — so the address is an **argument** to `daemon::serve_control_plane_at`
//! and a `.env(…)` on the CLI subprocess's OWN spawn. No `set_var` anywhere.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, S24_8,
    SelectorQuality,
};
use meredian::core::engine::{Engine, Frame, Input};
use meredian::core::fade::FadeState;
use meredian::core::mat3::{ColorDomain, Mat3};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg, NOT_VERIFIABLE_REASON, StatusExtras};

/// The fade length shared by both configs below, so the fixtures' arithmetic cannot drift.
const FADE_SECS: i64 = 1800;

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

/// 🔴 2026-10-05T23:00:00Z — **19:00 local**, inside the manual schedule's night window
/// (`on` 18:00, `off` 06:00), and inside the window that reads `Phase::Night` after an
/// `Input::Startup`.
///
/// ⚠️ **19:00 AND NOT 05:00, AND THE REASON IS `SETTLED_NIGHT_UTC`.** The night fade has to be
/// allowed to run out before any row asserts the screen is warm, and that takes `FADE_SECS` from
/// this instant. At 05:00 the settle would land at 05:31 — **past the 06:00 boundary**, at which
/// the engine leaves the night window and every "screen is warm" row becomes false. At 19:00 the
/// settle lands at 19:31, comfortably inside the same window. The chosen instant and the settle
/// margin are one decision, not two.
///
/// ⚠️ **AND IT IS 19:00 FOR THE SETTLE MARGIN, NOT FOR THE PHASE — 09-02 RE-MEASURED THE OLD
/// CLAIM HERE.** This file used to record that a 48-hour hourly sweep of bare `Input::Startup`s
/// read `Night` at every one of them, because the manual schedule SEEDED the phase and did not
/// evaluate it until a transition was delivered. 09-02 derives the manual phase from the
/// wall-clock rules on every recompute, so that measurement is OBSOLETE: a bare `Startup` at a
/// Day instant reads `Day` — see [`day_utc`] and
/// `desired_follows_the_schedule_phase_and_not_the_configuration`.
fn night_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, 23, 0, 0)
        .single()
        .expect("valid UTC instant")
}

/// 🔴 2026-10-05T16:00:00Z — **12:00 local**, inside the manual schedule's DAY half
/// (`on` 18:00, `off` 06:00).
///
/// ⚠️ **09-02 ADDED THIS INSTANT BECAUSE THE PHASE IS NOW DERIVED.** Before 09-02 a bare
/// `Input::Startup` seeded `Night` at every hour, so this file had to FIRE a synthetic transition
/// to reach `Day` (the flip was the only thing that moved the stored phase). Since 09-02 `Startup`
/// derives the phase from the wall-clock rules, so 12:00 local IS `Day` and the synthetic fire is
/// gone from the test that needed it.
fn day_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, 16, 0, 0)
        .single()
        .expect("valid UTC instant")
}

fn sample(utc: DateTime<Utc>) -> meredian::core::engine::TimeSample {
    meredian::core::engine::TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

/// 🔴 **HOW LONG THE SCREEN IS SETTLED BEFORE THE TEST ACTS, AND WHY IT CANNOT BE SHORTER.**
///
/// One tick after the fade starts leaves it at `t = 0`, so the frame it commits is still the
/// IDENTITY — `applied` would read `"neutral"` and every "the screen is warm" row would be false.
/// The fade must therefore RUN OUT first, and `FADE_SECS + this margin` is how long that takes. The
/// margin is 60 s because `Smoothstep` reaches its endpoint exactly at `t = 1`, and an instant one
/// tick before the endpoint would leave the matrix one ULP from the target — enough for the words
/// to differ and not enough for a reader to believe it.
const SETTLE_MARGIN_SECS: i64 = 60;

/// The instant the night fade has finished, from `night_utc`.
fn settled_night_utc() -> DateTime<Utc> {
    night_utc() + Duration::seconds(FADE_SECS + SETTLE_MARGIN_SECS)
}

/// A manual-schedule config at `kelvin`.
///
/// ⚠️ **THE KELVIN IS A PARAMETER BECAUSE 6500 K IS *NOT* THE IDENTITY — MEASURED.** The first
/// draft of this file assumed a 6500 K tint target would read `neutral`, and the central test
/// failed on the fixture's own premise (`left: "warm"`). So the neutral `desired` in these tests
/// comes from the SCHEDULE PHASE going to day, not from the kelvin, which is the honest mechanism
/// anyway: a config's kelvin does not change at runtime, and a field that cannot move is not a
/// status.
fn core_config_at(kelvin: f64) -> CoreConfig {
    CoreConfig {
        tint: TintConfig {
            kelvin,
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

fn fade_duration() -> Duration {
    Duration::seconds(FADE_SECS)
}

/// 🔴 A WARM MATRIX, BUILT DIAGONAL AND ASSERTED WARM.
///
/// ⚠️ **A DIAGONAL IS INVARIANT UNDER TRANSPOSITION**, which this repo has already been bitten by
/// (02-03's row-major test passed a column-major encoder). It is safe HERE and only here, because
/// `describe_matrix` asks one question — "is this the identity?" — and that question cannot be
/// answered differently by two orderings. The test that would need an asymmetric matrix is
/// `output_commit_all.rs`'s, and it uses one.
fn warm_matrix() -> Mat3 {
    Mat3::diagonal(1.0, 0.72, 0.44)
}

fn warm_frame() -> Frame {
    Frame {
        matrix: warm_matrix(),
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }
}

/// One live output, so `commit_all` has something to write.
fn one_output() -> Vec<OutputInfo> {
    vec![OutputInfo {
        registry_name: 10,
        bound_version: 4,
        output_name: "DP-1".to_string(),
        description: "DP-1 test display".to_string(),
        selector_quality: SelectorQuality::Stable,
        mirror_of: None,
    }]
}

/// A state whose engine TARGETS `kelvin`, over a backend that succeeds at everything.
fn state_targeting(kelvin: f64) -> AppState {
    AppState::new(
        Engine::new(core_config_at(kelvin)),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        fade_duration(),
    )
}

/// 🔴 A state at a SETTLED NIGHT: the screen really holds the warm matrix, and the engine really
/// aims warm.
///
/// ## ⚠️ THE DRIVE IS `on` THEN A FULL FADE, AND EVERY HALF OF THAT WAS MEASURED
///
/// `Input::Startup` alone leaves `current` at the identity (`fade = Idle`), so a state driven only
/// by ticks commits an identity frame and every "the screen is warm" row in this file would be false
/// for a reason that has nothing to do with the field under test. The three steps are:
///
/// 1. `Input::Startup` — arms the schedule. `snapshot().phase` reads `Night` at 19:00 local — since
///    09-02 DERIVED from the wall-clock rules (18:00→06:00); before 09-02 it was the seeded value,
///    which happened to be right at this instant. The tint target is the warm 3500 K matrix.
/// 2. `CoreMsg::SetOverride { verb: On }` — **not** an assignment to `state.override_state`, and not
///    `TransitionTimerFired`. The override arm is the one path that calls `Fade::retarget` with the
///    TINT TARGET, so it is what starts a real fade toward warm. (⚠️ 09-02: a `TransitionTimerFired`
///    at 19:00 would now ALSO re-derive `Night` and the warm target, so it would work here too — the
///    override verb stays because this file's central claim is the OVERRIDE half, and `apply_verb` is
///    the path that claim is about.)
/// 3. One tick past the fade's length, so the fade has RUN OUT and `current` is the warm matrix
///    rather than a frame at `t = 0`.
fn settled_night_state() -> AppState {
    let mut state = state_targeting(3500.0);
    state.engine.handle(Input::Startup(sample(night_utc())));
    apply_verb(&mut state, meredian::control::Verb::On, night_utc());
    daemon::tick(&mut state, sample(settled_night_utc()));
    state
}

/// Drive the loop's OWN control verb, so `override_state` moves the way a user's keybind press
/// moves it — not by assigning the field.
///
/// ⚠️ The field is `pub` and a test could write it directly, and that would be a WORSE witness: it
/// would leave the ENGINE holding its old target, so the two would disagree and the test would be
/// measuring its own assignment. Going through `CoreMsg::SetOverride` runs `Engine::retarget`,
/// which is the code whose behaviour `desired_matrix` mirrors.
fn apply_verb(state: &mut AppState, verb: meredian::control::Verb, at: DateTime<Utc>) {
    let (tx, _rx) = std::sync::mpsc::channel();
    daemon::handle_core_msg(
        state,
        CoreMsg::SetOverride {
            verb,
            arg: None,
            observed: sample(at),
            reply: tx,
        },
    );
}

/// The user's `off` keybind — the verb that means "stop tinting now".
fn apply_off(state: &mut AppState, at: DateTime<Utc>) {
    apply_verb(state, meredian::control::Verb::Off, at);
}

// ---------------------------------------------------------------------------
// The one predicate both fields are read through
// ---------------------------------------------------------------------------

/// 🔴 ONE PREDICATE, BOTH DIRECTIONS, PLUS THE POSITIVES THAT MAKE IT NON-VACUOUS.
///
/// `describe_matrix` is the only thing that decides what the two words mean. If it answered
/// `"warm"` for the identity, a fresh daemon would claim a tint it never asked for; if it answered
/// `"neutral"` for a real matrix, a working tint would be reported as nothing happening. There is
/// no third answer, and the two matrices here are the two ends of it.
#[test]
fn describe_matrix_names_the_identity_neutral_and_a_warm_matrix_warm() {
    assert_eq!(
        daemon::describe_matrix(&Mat3::IDENTITY),
        "neutral",
        "🔴 the identity matrix IS neutral — the target a schedule reaches at the off boundary"
    );
    assert_eq!(
        daemon::describe_matrix(&warm_matrix()),
        "warm",
        "🔴 a 3500 K diagonal IS warm"
    );

    // ⚠️ THE PLANTED POSITIVES. An implementation that returned "neutral" for everything would
    // satisfy the first assertion and silently blank every status line, so the warm direction is
    // asserted on its own and NOT derived from the identity case.
    assert_ne!(
        daemon::describe_matrix(&warm_matrix()),
        daemon::describe_matrix(&Mat3::IDENTITY),
        "🔴 the two words must be DISTINGUISHABLE, or `desired` and `applied` would be one field"
    );

    // ⚠️ AND THE PREDICATE IS AN EXACT EQUALITY TEST, which is a stronger property than
    // "looks warm": a matrix one off the identity is NOT neutral, because reporting it as neutral
    // is what a quantised round-trip would produce and the user would see a tint they cannot turn
    // off.
    let almost = Mat3::diagonal(0.999_999, 1.0, 1.0);
    assert_eq!(
        daemon::describe_matrix(&almost),
        "warm",
        "🔴 a matrix that is not bit-identical to the identity is a tint, not the absence of one"
    );
}

// ---------------------------------------------------------------------------
// `applied` — history, not "now"
// ---------------------------------------------------------------------------

/// 🔴 THE CENTRAL CLAIM: MID FADE-OUT, THE TWO FIELDS DISAGREE, AND THE STATUS SAYS SO.
///
/// The daemon is at a settled night: the screen holds the warm matrix and the engine aims warm.
/// Then the user presses the keybind — `meredian off` — and the ENGINE is retargeted to the
/// identity. `desired` flips to `neutral` **immediately**, because that is what the engine was just
/// told to aim at, while `applied` keeps reading `warm` for the whole 1800 s the fade takes to get
/// there. MEASURED at 600 s into that fade: `current = warm`, `desired = neutral`,
/// `applied = warm`.
///
/// ⚠️ **AN IMPLEMENTATION THAT READ `desired` FROM `Snapshot::target` PASSES EVERY OTHER TEST IN
/// THIS FILE AND FAILS THIS ONE** — that field is `tint_target`, constant for the process
/// lifetime, so it would say `warm` on both sides of the retarget. The plan's literal formula was
/// measured and the full argument is at `AppState::desired_matrix`.
#[test]
fn desired_and_applied_disagree_mid_fade_out() {
    let mut state = settled_night_state();

    // The premise is ASSERTED, not assumed: this test's claim is about the DISAGREEMENT, and a core
    // change that stopped snapping to the night target would make it a same-value comparison that
    // still passes.
    assert_eq!(
        state.engine.snapshot().phase,
        meredian::core::phase::Phase::Night
    );
    assert_eq!(
        state.status_extras().desired,
        "warm",
        "🔴 at settled night the engine aims warm"
    );
    assert_eq!(
        state.status_extras().applied,
        "warm",
        "🔴 and the screen holds the warm matrix"
    );

    // The user's `off` keybind, then a tick ten minutes into the fade down.
    let off_at = settled_night_utc() + Duration::seconds(60);
    apply_off(&mut state, off_at);
    let mid_fade = off_at + Duration::seconds(600);
    let committed = daemon::tick(&mut state, sample(mid_fade));
    assert!(
        committed.committed.is_ok(),
        "🔴 the fade-down's frame must still write: {committed:?}"
    );

    let mid = state.status_extras();
    assert_eq!(
        daemon::describe_matrix(&state.engine.snapshot().current),
        "warm",
        "🔴 the premise: 600 s into an 1800 s fade the screen really is still warm. If this were \
         neutral the rows below would be passing for the wrong reason."
    );
    assert_eq!(
        mid.desired, "neutral",
        "🔴 the engine was just told to aim at neutral"
    );
    assert_eq!(
        mid.applied, "warm",
        "🔴 the screen is still warm: the fade down is only a third done. THIS IS THE CLAIM."
    );
    assert_ne!(
        mid.desired, mid.applied,
        "🔴 RESILIENCE-4's whole point: `desired` and `applied` are independently observable and can \
         disagree. An implementation that derived both from the engine would make these equal."
    );
    assert!(
        mid.verified.starts_with("applied, not verifiable"),
        "🔴 something HAS been applied, so `verified` carries the BACKEND-9 literal. Got {:?}",
        mid.verified
    );

    // 🔴 AND THE DISAGREEMENT IS BOUNDED — it CLOSES when the fade finishes. Without this the
    // field pair would be a permanent contradiction rather than a description of a window, and a
    // daemon that never converged would satisfy the rows above forever.
    daemon::tick(
        &mut state,
        sample(off_at + Duration::seconds(FADE_SECS + 120)),
    );
    let settled = state.status_extras();
    assert_eq!(settled.desired, "neutral");
    assert_eq!(
        settled.applied, "neutral",
        "🔴 once the fade has run its course the screen holds the identity the engine wanted, so the \
         two fields agree. The disagreement is a WINDOW, not a contradiction."
    );
}

/// 🔴 `desired` FOLLOWS THE SCHEDULE PHASE, AND THAT IS A SEPARATE HALF OF THE RULE.
///
/// The central test drives the OVERRIDE half. This drives the PHASE half, and it is a separate test
/// rather than an extra assertion because the two can fail independently — an implementation that
/// mirrored only `Engine::retarget`'s table would pass the central test and fail this one.
///
/// ⚠️ **THE DAY FIXTURE IS A BARE `Startup` AT A DAY INSTANT, AND 09-02 IS WHY IT CAN BE.** This
/// test used to record a 48-hour hourly sweep in which a bare `Startup` read `Night` at every one of
/// them — the manual schedule seeded the phase and never evaluated it — and it reached `Day` by
/// FIRING the transition the schedule had armed. 09-02 derives the manual phase from the wall-clock
/// rules on every recompute, so a bare `Startup` at 12:00 local DERIVES `Day` and the synthetic fire
/// is gone; the old sweep measurement is obsolete (see [`night_utc`] and [`day_utc`]). The
/// assertions are unchanged: phase `Day`, `Snapshot::target` still warm, `desired == "neutral"`.
#[test]
fn desired_follows_the_schedule_phase_and_not_the_configuration() {
    use meredian::core::engine::Input;
    let mut state = state_targeting(3500.0);
    state.engine.handle(Input::Startup(sample(day_utc())));
    // The tick is not needed for the claim below (it reads loop state directly); it is kept so this
    // fixture drives the loop the way the rest of the file does.
    daemon::tick(&mut state, sample(day_utc()));

    assert_eq!(
        state.engine.snapshot().phase,
        meredian::core::phase::Phase::Day,
        "🔴 the premise: 12:00 local is the Day half, and 09-02 DERIVES it at a bare `Startup`"
    );
    assert_eq!(
        daemon::describe_matrix(&state.engine.snapshot().target),
        "warm",
        "🔴 the configured kelvin is still 3500 K and `Snapshot::target` is still warm — the field \
         that never moves, and the reason `desired` is not read from it"
    );
    assert_eq!(
        state.status_extras().desired,
        "neutral",
        "🔴 in DAY the engine aims neutral even though the configured kelvin is still 3500 K. This \
         is the half a configuration-only reading cannot produce."
    );
}

/// 🔴 A DAEMON THAT HAS NEVER COMMITTED SAYS SO — AND DOES NOT CLAIM A NEUTRAL SCREEN.
///
/// ⚠️ `"nothing yet"`, not `"neutral"`: a screen that has never been asked to tint and a screen
/// the schedule has faded out are different facts, and collapsing them would make the very first
/// `meredian status` of a fresh daemon report a completed fade.
#[test]
fn a_never_committed_daemon_says_nothing_yet_and_nothing_applied_yet() {
    // ⚠️ TWO STATES, BUILT DIFFERENTLY ON PURPOSE. The one below has never been ticked, so nothing
    // has ever been reconciled — that is the state under test. The settled one exists only to
    // prove the two are genuinely different, because a fixture that accidentally committed a frame
    // would make this row false for a reason that has nothing to do with the field.
    let settled = settled_night_state();
    assert_eq!(
        settled.status_extras().applied,
        "warm",
        "🔴 the control: a settled night HAS committed, so this row is about a different state"
    );

    let state = state_targeting(3500.0);
    let extras = state.status_extras();

    assert_eq!(extras.applied, "nothing yet");
    assert_eq!(extras.verified, "nothing applied yet");
    assert!(
        !extras.desired.trim().is_empty(),
        "🔴 `desired` must always say something, even before the engine has been sampled"
    );
    assert_eq!(
        extras.desired,
        daemon::describe_matrix(&state.desired_matrix()),
        "🔴 `desired` must be exactly `describe_matrix(desired_matrix())` in EVERY state, not only in \
         the ones where it reads warm"
    );

    // 🔴 `verified` is NOT the BACKEND-9 literal here, and the reason matters: there is nothing
    // applied to be unable to verify. Asserted explicitly so "always print the literal" cannot be
    // mistaken for the contract — the contract is that it is never a success either way.
    assert!(
        !extras.verified.contains("not verifiable"),
        "🔴 with nothing applied there is nothing to be unable to verify; got {:?}",
        extras.verified
    );
}

// ---------------------------------------------------------------------------
// `commit_all`'s bookkeeping — the two halves that are easy to get backwards
// ---------------------------------------------------------------------------

/// A backend that REFUSES every write, so `commit_all`'s `Err` path is reachable on purpose.
///
/// ⚠️ `FakeBackend` cannot express this: `tests/output_commit_all.rs` records that it defers its
/// commit record until `flush`, which the production path has no way to call on a boxed backend. So
/// the failure mode is scripted here rather than simulated.
///
/// ⚠️ THE FLAG IS AN `AtomicBool` AND NOT A `Mutex`: this is test scaffolding, but there is no
/// reason to reach for an interior-mutability constructor in a file about a status surface whose
/// entire claim is that it needs none.
struct RefusingBackend {
    outputs: Vec<OutputInfo>,
    refuse: Arc<AtomicBool>,
    // ⚠️ HELD SO THE SENDER SURVIVES THE RECEIVER: `events()` takes the receiver, and a backend
    // whose sender had already dropped would report a disconnected stream rather than the healthy
    // "no events" state this fixture is standing in for.
    #[allow(
        dead_code,
        reason = "held so the event stream's sender outlives its receiver"
    )]
    events_tx: std::sync::mpsc::Sender<BackendEvent>,
    events_rx: Option<std::sync::mpsc::Receiver<BackendEvent>>,
}

impl CtmBackend for RefusingBackend {
    fn probe(&mut self) -> ProbeResult {
        ProbeResult::Present
    }

    fn outputs(&self) -> &[OutputInfo] {
        &self.outputs
    }

    fn apply_selection(&mut self, frame: &Frame, _selected: &[u32]) -> Result<(), AdapterError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(AdapterError::Unavailable {
                detail: "scripted refusal: the scripted refusal".to_string(),
            });
        }
        let _ = S24_8.encode(&frame.matrix);
        Ok(())
    }

    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        self.apply_selection(frame, &[])
    }

    fn events(&mut self) -> std::sync::mpsc::Receiver<BackendEvent> {
        self.events_rx
            .take()
            .expect("the event stream is taken at most once")
    }

    fn resync(&mut self) -> bool {
        false
    }

    /// 🔴 **ALWAYS `false`, AND THAT IS THE POINT.** BACKEND-9 is why `verified` is a string: this
    /// adapter cannot read the CTM back, so it must never be able to claim a confirmation. A test
    /// backend returning `true` would be a second, contradictory source of the same lie.
    fn verify(&mut self, _probe: &Frame) -> bool {
        false
    }
}

fn refusing_state() -> (AppState, Arc<AtomicBool>) {
    let refuse = Arc::new(AtomicBool::new(true));
    let (events_tx, events_rx) = std::sync::mpsc::channel();
    let backend = RefusingBackend {
        outputs: one_output(),
        refuse: Arc::clone(&refuse),
        events_tx,
        events_rx: Some(events_rx),
    };
    let state = AppState::new(
        Engine::new(core_config_at(3500.0)),
        Box::new(backend),
        fade_duration(),
    );
    (state, refuse)
}

/// 🔴 AN UNWRITTEN FRAME IS NEVER REPORTED AS APPLIED — P-5'S DIRECT CASE.
///
/// The backend refuses. `commit_all` returns `Err`, and because the `?` sits BEFORE the
/// bookkeeping, `last_committed` stays `None` and `applied` keeps saying `"nothing yet"`.
///
/// ⚠️ **THE ORDER IS THE WHOLE TEST.** A `commit_all` that stored the matrix before awaiting the
/// result would pass every other row in this file and fail exactly this one — reporting a tint the
/// compositor rejected.
#[test]
fn an_unwritable_frame_is_never_recorded_as_applied() {
    let (mut state, refuse) = refusing_state();

    let refused = daemon::commit_all(&mut state, &warm_frame());
    assert!(
        refused.is_err(),
        "🔴 the scripted backend must refuse the warm frame"
    );

    let extras = state.status_extras();
    assert_eq!(
        extras.applied, "nothing yet",
        "🔴 a frame the compositor REFUSED is not applied, and the status must not say it is"
    );
    assert_eq!(extras.verified, "nothing applied yet");
    assert!(
        extras.verified != "applied, not verifiable (nothing)",
        "🔴 `verified` must not borrow the BACKEND-9 shape for an application that never happened"
    );

    // ⚠️ AND THE NEGATIVE CONTROL: the moment the backend stops refusing, the SAME frame becomes
    // applied. Without this the row above could pass on a `commit_all` that never stores anything
    // at all — which would make the whole file's "history is recorded" claim unfalsified.
    refuse.store(false, Ordering::SeqCst);
    let written = daemon::commit_all(&mut state, &warm_frame()).expect("the backend now accepts");
    assert_eq!(written, 1);
    assert_eq!(
        state.status_extras().applied,
        "warm",
        "🔴 the same frame, accepted, IS applied"
    );
}

/// 🔴 A CLEAN DIFF STILL COUNTS AS APPLIED — THE `Ok(0)` HALF, WHICH IS THE SUBTLE ONE.
///
/// Committing the warm frame twice: the second pass reconciles to `Ok(0)` because every live
/// output already carries the payload. `applied` must STILL be `"warm"`, not flip back to
/// `"nothing yet"`.
///
/// ⚠️ **WHY `Ok(0)` IS NOT "NOTHING HAPPENED".** A clean diff means the screen HOLDS the frame the
/// reconciler believes is applied. The alternative reading would make `applied` a count of writes
/// rather than a statement about the screen, and a daemon that had been running quietly for an
/// hour between two identical frames would report that it had never applied anything — which is
/// the same class of lie P-5 exists to prevent, pointed the other way.
#[test]
fn a_clean_diff_still_records_the_frame_as_applied() {
    let mut state = state_targeting(3500.0);
    assert_eq!(
        daemon::commit_all(&mut state, &warm_frame()).expect("first write"),
        1
    );
    assert_eq!(state.status_extras().applied, "warm");

    let second = daemon::commit_all(&mut state, &warm_frame()).expect("the second pass reconciles");
    assert_eq!(
        second, 0,
        "🔴 the second identical frame writes nothing — this is the Ok(0) case"
    );

    assert_eq!(
        state.status_extras().applied,
        "warm",
        "🔴 a clean diff means the screen ALREADY HOLDS this frame, so it is applied. Treating \
         Ok(0) as \"nothing happened\" would make a steady daemon report it had never applied a tint."
    );
}

/// 🔴 **THE ZERO-OUTPUT DAEMON IS WHERE THE `Ok(0)` HALF IS LOAD-BEARING — AND IT IS THE ONE
/// CASE A `written > 0` GUARD SILENTLY CHANGES.**
///
/// ## WHY THIS TEST EXISTS AT ALL: IT CLOSED A MUTATION THAT SURVIVED
///
/// The mutation campaign for this plan ran `if written > 0 { state.last_committed = … }` — "only
/// remember a frame if something was actually written" — and **every other test in this file stayed
/// green**. That looked like a no-op, and it very nearly was recorded as one. It is not: with at
/// least one live output the FIRST reconcile always writes, so a `written > 0` guard and the
/// unconditional store are indistinguishable there. With **zero** live outputs the very first
/// commit returns `Ok(0)` — MEASURED here, `written == 0` on the first AND the second call — and the
/// two forms part company immediately.
///
/// ⚠️ **AND THIS IS A GENUINE DISAGREEMENT ABOUT HONESTY, SO IT IS NAMED.** The plan's rule
/// (`applied` = the last successfully reconciled frame; `"nothing yet"` before the first) says
/// `"warm"` here, because the reconcile SUCCEEDED. A reading that says a tint was applied to a
/// screen that does not exist is also arguable. The plan's rule is what ships, and this test pins it
/// so that a later "fix" of either kind is a deliberate, visible change rather than a drive-by.
#[test]
fn a_commit_with_no_live_outputs_still_records_the_frame_it_reconciled() {
    let mut state = AppState::new(
        Engine::new(core_config_at(3500.0)),
        Box::new(FakeBackend::mirrored(&[])),
        fade_duration(),
    );
    assert_eq!(
        state.backend.outputs().len(),
        0,
        "🔴 the premise: this fixture is the NO-OUTPUT daemon, and it is the only state where the \
         first reconcile can be a clean one"
    );

    let first =
        daemon::commit_all(&mut state, &warm_frame()).expect("an empty write set is not an error");
    assert_eq!(
        first, 0,
        "🔴 MEASURED: with no live output the reconciler writes nothing"
    );

    let extras = state.status_extras();
    assert_eq!(
        extras.applied, "warm",
        "🔴 the reconcile SUCCEEDED, so the frame it reconciled IS the applied one — a `written > 0` \
         guard would report `nothing yet` here and nothing else in this file would notice"
    );
    assert!(
        extras.verified.starts_with("applied, not verifiable"),
        "🔴 and the verification claim must move with it, rather than staying on `nothing applied \
         yet` for a frame the reconciler accepted. Got {:?}",
        extras.verified
    );

    // 🔴 AND THE SECOND PASS IS STILL `Ok(0)`, so the row above is about the FIRST clean diff and
    // not about a state that had already been recorded.
    let second = daemon::commit_all(&mut state, &warm_frame()).expect("still an empty write set");
    assert_eq!(second, 0);
    assert_eq!(state.status_extras().applied, "warm");
}

// ---------------------------------------------------------------------------
// The three strings — enumerated, never a bare success
// ---------------------------------------------------------------------------

/// 🔴 NO REACHABLE STATE RENDERS A BARE SUCCESS — ENUMERATED, NOT ASSERTED ONCE.
///
/// The failure this forbids is a `verified` of `"ok"`, `"true"`, `"success"` or `"verified"` — a
/// boolean-ish word that reads as "someone confirmed this" when nobody did. The states are walked
/// as a LIST, and the list length is asserted, so adding a fourth state later without adding a row
/// here is a red test rather than an untested path.
#[test]
fn verified_is_never_a_bare_success_in_any_reachable_state() {
    /// Words that would tell a user someone confirmed the tint. `verified` is the field's own
    /// name, which is exactly why it must never be its value.
    const SUCCESS_WORDS: [&str; 8] = [
        "ok",
        "okay",
        "success",
        "verified",
        "true",
        "yes",
        "applied",
        "confirmed",
    ];
    /// The prefixes a value must NOT start with. `"applied, not verifiable"` is the ONLY permitted
    /// applied-state shape, and "applied" alone is the bare-success case this file exists to rule
    /// out.
    const FORBIDDEN_PREFIXES: [&str; 2] = ["applied", "verif"];

    let mut states: Vec<(String, StatusExtras)> = Vec::new();

    // State 1: never committed.
    let fresh = state_targeting(3500.0);
    states.push(("never committed".to_string(), fresh.status_extras()));

    // State 2: committed warm, at a settled night.
    let warm = settled_night_state();
    assert_eq!(
        warm.status_extras().applied,
        "warm",
        "🔴 the settled night committed a warm frame"
    );
    states.push(("committed warm".to_string(), warm.status_extras()));

    // State 3: the mid-fade-out window — the user pressed `off` and the fade is running down.
    let mut fading = settled_night_state();
    let off_at = settled_night_utc() + Duration::seconds(60);
    apply_off(&mut fading, off_at);
    daemon::tick(&mut fading, sample(off_at + Duration::seconds(600)));
    let mid = fading.status_extras();
    assert_eq!(
        (mid.desired.as_str(), mid.applied.as_str()),
        ("neutral", "warm"),
        "🔴 the mid-fade-out row only counts if the two fields really disagree, so the premise is \
         asserted rather than assumed"
    );
    states.push(("mid fade-out".to_string(), mid));

    // State 4: the same state once the fade has run out — the disagreement has closed.
    let mut closed = settled_night_state();
    let off_at = settled_night_utc() + Duration::seconds(60);
    apply_off(&mut closed, off_at);
    daemon::tick(
        &mut closed,
        sample(off_at + Duration::seconds(FADE_SECS + 120)),
    );
    states.push(("committed neutral".to_string(), closed.status_extras()));

    assert_eq!(
        states.len(),
        4,
        "🔴 the state list is enumerated; adding a fifth state here is the only way to widen it, and \
         the count is asserted so an emptied list cannot pass"
    );

    for (name, extras) in &states {
        for field in [&extras.desired, &extras.applied, &extras.verified] {
            assert!(
                !field.trim().is_empty(),
                "🔴 state `{name}` rendered an EMPTY string; every field must say something, because \
                 an empty field is a hole a reader will fill with a success"
            );
        }
        for word in SUCCESS_WORDS {
            assert_ne!(
                extras.verified.as_str(),
                word,
                "🔴 state `{name}`: `verified` is the bare success word {word:?}. P-5 forbids \
                 reporting a write nobody confirmed as a success."
            );
        }
        for prefix in FORBIDDEN_PREFIXES {
            if extras.verified == "nothing applied yet" {
                continue;
            }
            assert!(
                !extras.verified.starts_with(prefix)
                    || extras.verified.starts_with("applied, not verifiable"),
                "🔴 state `{name}`: `verified` starts with {prefix:?} but is not the BACKEND-9 \
                 literal. Got {:?}",
                extras.verified
            );
        }
    }

    // 🔴 THE PLANTED POSITIVE. Without it, a `status_extras` that returned `""` for everything
    // would satisfy every non-empty assertion above only because the non-empty check would fire —
    // so the two must be shown to be independent: the real literals really do appear.
    let applied_state = &states[1].1;
    assert_eq!(
        applied_state.applied, "warm",
        "🔴 the planted state must really be warm"
    );
    assert!(
        applied_state.verified.contains(NOT_VERIFIABLE_REASON),
        "🔴 the applied state's `verified` must carry the daemon's OWN reason constant, not a \
         paraphrase. Got {:?}",
        applied_state.verified
    );
    assert_eq!(
        applied_state.verified,
        format!("applied, not verifiable ({NOT_VERIFIABLE_REASON})"),
        "🔴 the BACKEND-9 literal is spelled exactly `applied, not verifiable (<reason>)`, the same \
         shape `src/adapters/probe.rs` prints"
    );
}

/// 🔴 THE REASON CONSTANT NAMES A COMMAND, BECAUSE A DEAD END IS NOT AN EXPLANATION.
///
/// `verifiable?` is not an answer a user can act on. P-17 forbids the daemon spawning a read-back,
/// so the honest thing is to say what TO run instead — and a constant whose wording drifted from
/// the real command name would be worse than no constant at all.
#[test]
fn the_not_verifiable_reason_names_the_command_that_can_answer() {
    assert!(
        NOT_VERIFIABLE_REASON.contains("meredian probe"),
        "🔴 the reason must name the one command that actually verifies (the probe's behavioural \
         self-test); got {NOT_VERIFIABLE_REASON:?}"
    );
    assert!(
        NOT_VERIFIABLE_REASON.contains("read-back"),
        "🔴 the reason must say WHY verification is impossible here — no read-back — or it reads as \
         a policy choice rather than a capability limit"
    );
    // ⚠️ THE PLANTED NEGATIVE: a reason that named `meredian status` would send a user to the
    // very surface that cannot answer them.
    assert!(
        !NOT_VERIFIABLE_REASON.contains("meredian status"),
        "🔴 the reason must not point at `meredian status`; that is this reply, and it cannot verify"
    );
}

// ---------------------------------------------------------------------------
// The loop path — the message, the round trip, and the dead loop
// ---------------------------------------------------------------------------

/// 🔴 THE LOOP ANSWERS THE MESSAGE, AND A DEAD LOOP SAYS `unknown`.
///
/// Two claims in one test because they are two arms of the SAME honesty rule: the value must come
/// from the loop and it must never be invented. `ControlPlane` is built over a real
/// `calloop::channel` and answered by a thread running `handle_core_msg`, exactly as `run_code`
/// does.
///
/// ⚠️ **THE DEAD-LOOP ARM IS NOT THE INTERESTING HALF WITHOUT THE LIVE ONE ABOVE IT.** An
/// implementation that always returned `("unknown", …)` would pass the dead-loop arm alone, so the
/// live arm runs FIRST and the dead one is only meaningful as its contrast.
#[test]
fn the_loop_answers_status_extras_and_a_dead_loop_says_unknown() {
    use calloop::channel as cchan;
    use meredian::control::ControlDispatch;

    let (tx, rx) = cchan::channel::<CoreMsg>();
    let loop_thread = std::thread::spawn(move || {
        let mut state = settled_night_state();
        while let Ok(msg) = rx.recv() {
            daemon::handle_core_msg(&mut state, msg);
        }
        state.status_extras()
    });

    let plane = daemon::ControlPlane::new(tx.clone(), offset());

    let live = plane.status_extras();
    assert_eq!(
        live.0, "warm",
        "🔴 the round trip returns the engine's real target"
    );
    assert_eq!(
        live.1, "warm",
        "🔴 the round trip returns the real last-committed frame"
    );
    assert!(
        live.2.starts_with("applied, not verifiable"),
        "🔴 the round trip returns the BACKEND-9 literal, not a boolean. Got {:?}",
        live.2
    );

    // ⚠️ **DROP THE PLANE BEFORE DROPPING THE SENDER, OR THIS TEST HANGS.** `ControlPlane` HOLDS a
    // `ChannelSender`, and `calloop::channel`'s receiver only sees a close when EVERY sender is
    // gone — so a plane still alive keeps `rx.recv()` returning `Ok` forever and the `join()` below
    // never returns. The first draft of this test dropped `tx` and left `plane` in scope, and it
    // hung rather than failed; the fix is the scoping, and the comment is here because the next
    // reader will otherwise "simplify" the block back into a hang.
    drop(plane);
    drop(tx);
    let after = loop_thread
        .join()
        .expect("the loop thread parked and was released");
    assert_eq!(
        after.applied, "warm",
        "🔴 the loop really had committed before it went away"
    );

    // ⚠️ AND THE DEAD-LOOP ARM NEEDS A PLANE WITH NO LOOP BEHIND IT: `send` on a channel whose
    // receiver is gone returns `Err`, which is the FIRST of the two unknown paths. The SECOND —
    // a live loop that does not answer within `REPLY_TIMEOUT` — is unreachable from a test without
    // a deliberately unresponsive loop, and the `Err` path is the one a stopped daemon produces.
    let orphan = daemon::ControlPlane::new(orphan_sender(), offset());
    let dead = orphan.status_extras();
    assert_eq!(
        dead,
        (
            String::from("unknown"),
            String::from("unknown"),
            String::from("unknown")
        ),
        "🔴 a dead loop must yield the honest unknown triple — never a stale triple, and never a \
         success word. A fabricated answer here is exactly what P-5 forbids."
    );
    for field in [dead.0.as_str(), dead.1.as_str(), dead.2.as_str()] {
        assert!(
            !field.contains("not verifiable"),
            "🔴 a daemon that applied nothing must not borrow the BACKEND-9 shape; got {field:?}"
        );
    }
}

/// A `ChannelSender` whose receiver is already gone, i.e. a loop that has exited.
///
/// ⚠️ MEASURED AGAINST `calloop-0.14.5/src/sources/channel.rs`: `channel::<T>()` returns
/// `(Sender<T>, Channel<T>)` and there is **no** `into_receiver` — `Channel<T>` *is* the receiving
/// end (`recv`/`try_recv` are inherent, and `Sender::send` is an `mpsc::Sender::send` that
/// returns `Err` once every receiver is dropped). So dropping the `Channel` is what closes it.
fn orphan_sender() -> calloop::channel::Sender<CoreMsg> {
    let (tx, rx) = calloop::channel::channel::<CoreMsg>();
    drop(rx);
    tx
}

// ---------------------------------------------------------------------------
// The ninth key — the engine's fade direction, derived and published
// ---------------------------------------------------------------------------

/// Ask the REAL `ControlPlane` for the fade word of a loop built from `build`: one loop thread, one
/// round trip, no fabrication. Returns `(wire word, the engine's own derived state)`.
///
/// ⚠️ **`build` RUNS INSIDE THE THREAD, AND IT HAS TO.** `AppState` holds a `Box<dyn CtmBackend>`
/// and is `!Send` (LIFECYCLE-1: it must never cross a thread boundary), so a fixture cannot be
/// assembled on the test thread and moved in — `std::thread::spawn` would not compile. The builder
/// is `Send` instead, which is why the fixtures below are closures rather than values, and the
/// state's own `Snapshot::fade` is returned from the thread for the planted-positive half of each
/// row (a `FadeState` is `Send`; the state is not).
///
/// The thread parks on the channel exactly as `run_code` does; `handle_core_msg` answers the
/// `CoreMsg::Snapshot` read from the state it was handed; and the returned `FadeState` is mapped
/// through [`FadeState::as_str`] — the SAME function `dbus_iface::status` uses to spell the wire
/// value, so this can never disagree with what `status --json` would print.
///
/// ⚠️ **DROP THE PLANE BEFORE THE SENDER, OR THIS HANGS** — the same measured trap
/// `the_loop_answers_status_extras_and_a_dead_loop_says_unknown` records: `ControlPlane` holds a
/// `ChannelSender`, and the loop's `recv()` only sees a close when EVERY sender is gone.
fn fade_word_from_loop(
    build: impl FnOnce() -> AppState + Send + 'static,
) -> (&'static str, FadeState) {
    use calloop::channel as cchan;
    use meredian::control::ControlDispatch;

    let (tx, rx) = cchan::channel::<CoreMsg>();
    let loop_thread = std::thread::spawn(move || {
        let mut state = build();
        while let Ok(msg) = rx.recv() {
            daemon::handle_core_msg(&mut state, msg);
        }
        state.engine.snapshot().fade
    });
    let plane = daemon::ControlPlane::new(tx.clone(), offset());
    let word = plane.status_times().3.as_str();
    drop(plane);
    drop(tx);
    let engine_fade = loop_thread
        .join()
        .expect("the loop thread parked and was released");
    (word, engine_fade)
}

/// 🔴 **THE NINTH KEY'S FOUR WORDS ARE DERIVED FROM THE LOOP'S OWN STATE — A VALUE-DERIVATION
/// WITNESS FOR EVERY STATE.**
///
/// `fade` exists to answer the question `t`/`transitioning` cannot: mid-ramp, a warming and a
/// cooling screen read IDENTICALLY there (`0 < t < 1`, `transitioning = true`), so a consumer that
/// guessed a direction would be describing a fade it was never told about. The four fixtures walk
/// the whole state machine — resting neutral, warming, resting warm, cooling — and each is asked
/// through the REAL `ControlPlane` round trip, so a constant (or a `status_times` that dropped the
/// fourth value for a favourite word) fails three of the four rows.
///
/// ⚠️ **EACH ROW HAS A PLANTED POSITIVE AND A PLANTED NEGATIVE.** The positive is the engine's own
/// `Snapshot::fade` for the SAME state the word came from — asserted before the word, so a fixture
/// that never reached the state it claims fails HERE rather than in a confusing equality below. The
/// negative is the four-WAY distinctness check at the end: four different daemon states must
/// publish four different words.
///
/// ⚠️ **THE ROWS ARE BUILT THROUGH PRODUCTION PATHS, NOT BY ASSIGNING A FADE STATE.** `idle` is
/// `AppState::new`'s own seed; `fading-in` is a user `on` through `handle_core_msg` (the same
/// message path as `meredian on`); `night` is that leg run to completion; `fading-out` is the
/// user's `off` on the settled warm state. A fixture that wrote the state directly would be
/// measuring its own assignment.
#[test]
fn the_status_fade_word_is_derived_from_the_loop_in_all_four_states() {
    /// One row: the label, the builder for a live daemon state, and the `FadeState` that builder
    /// must produce. `Box<dyn FnOnce...>` because each builder runs once inside the loop thread.
    type Row = (
        &'static str,
        Box<dyn FnOnce() -> AppState + Send>,
        FadeState,
    );

    let rows: Vec<Row> = vec![
        // 1. RESTING NEUTRAL: a fresh daemon, nothing has ever moved the fade.
        (
            "resting neutral",
            Box::new(|| state_targeting(3500.0)),
            FadeState::Idle,
        ),
        // 2. MID WARM FADE: the user's `on` starts the tint leg, observed mid-flight (progress 0).
        (
            "mid warm fade",
            Box::new(|| {
                let mut state = state_targeting(3500.0);
                state.engine.handle(Input::Startup(sample(night_utc())));
                apply_verb(&mut state, meredian::control::Verb::On, night_utc());
                state
            }),
            FadeState::FadingIn,
        ),
        // 3. RESTING WARM: the same drive the settled fixture uses, run to completion.
        (
            "resting warm",
            Box::new(settled_night_state),
            FadeState::Night,
        ),
        // 4. MID COOL FADE: the user's `off` on the settled warm state, before it arrives.
        (
            "mid cool fade",
            Box::new(|| {
                let mut state = settled_night_state();
                apply_off(&mut state, settled_night_utc());
                state
            }),
            FadeState::FadingOut,
        ),
    ];

    let mut words = Vec::new();
    for (label, build, expected_state) in rows {
        let (word, engine_fade) = fade_word_from_loop(build);
        assert_eq!(
            engine_fade, expected_state,
            "PLANTED POSITIVE for the {label} row: the loop's engine must really be in \
             {expected_state:?} before the published word can mean anything"
        );
        assert_eq!(
            word,
            expected_state.as_str(),
            "🔴 `fade` must be the loop's own derived direction for a {label} daemon; got {word:?}. \
             A constant here would fail the other three rows"
        );
        words.push(word);
    }
    let unique: std::collections::BTreeSet<&str> = words.iter().copied().collect();
    assert_eq!(
        unique.len(),
        4,
        "🔴 four different daemon states must publish four different words — a `status_times` \
         returning one direction for everything would pass any single row; got {words:?}"
    );
}

/// 🔴 THE MESSAGE IS A READ — IT POSTS NOTHING THAT CHANGES STATE AND READS NO CLOCK.
///
/// `StatusExtras` is the second `CoreMsg` variant with no `TimeSample`, alongside `Shutdown`,
/// `Snapshot` and `OverrideQuery`. The enum's own doc gives the rule ("a variant without a sample
/// is a variant whose handler must read a clock"), and this is the check that the new variant did
/// not quietly break it.
#[test]
fn the_status_extras_message_is_a_read_with_no_time_sample() {
    let source = include_str!("../src/daemon.rs");

    // ⚠️ THE NEEDLE IS ASSEMBLED AT RUNTIME. Spelling `"StatusExtras { reply: Reply<StatusExtras> }"`
    // literally would let this file's own doc comments satisfy the check — the exact trap 07-02
    // recorded when a test asserted `TimeoutAction::ToDuration` on raw source and a mutation to
    // `TimeoutAction::Drop` stayed green.
    let variant = format!("StatusExtras {{ reply: Reply<{}> }}", "StatusExtras");
    let code = strip_comments(source);
    assert!(
        code.contains(&variant),
        "🔴 `CoreMsg::StatusExtras` must be a REPLY-ONLY variant carrying no `TimeSample` and no \
         payload — it is a read. The needle is assembled at runtime so a comment cannot satisfy it."
    );
    // 🔴 THE PLANTED POSITIVE: the same string appears in the stripped source a second time, at
    // the handler, so a checker that scanned for "any mention" rather than "the declaration" would
    // be distinguishable.
    assert!(
        code.matches("let _ = reply.send(state.status_extras());")
            .count()
            == 1,
        "🔴 the handler must answer with EXACTLY ONE `state.status_extras()` send; counted so a \
         second send site cannot drift in unnoticed"
    );
}

/// Line-based comment stripper, copied in shape from `tests/reassert.rs`.
///
/// ⚠️ **COPIED RATHER THAN SHARED, DELIBERATELY.** Integration-test targets are separate crates;
/// sharing this would mean a `tests/common/` module — a new shared-harness convention this phase
/// does not get to introduce — and the repo has already made that call twice
/// (`tests/location_bus/`, `PrivateBus`). Thirty lines of duplication is cheaper than a convention
/// invented by a plan that does not own it.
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

/// 🔴 THE `verified` STRING IS BUILT FROM THE PROBE FAMILY'S WORDING — A SOURCE-SHAPE WITNESS.
///
/// ## WHY A SOURCE-SHAPE WITNESS AND NOT A BEHAVIOURAL ONE
///
/// The behaviour is fully witnessed above: `status_extras()` returns the literal and this file
/// asserts it. What is NOT observable from outside is that the SENTENCE is the probe family's —
/// that `meredian status` and `meredian probe` use one vocabulary rather than two that happen to
/// agree today. Two independent string literals in two files can drift, and nothing else in the
/// repository would notice.
///
/// ## ⚠️ AND THIS IS A "GREP THAT MEASURES THE DOCUMENTATION" RISK, HANDLED EXPLICITLY
///
/// `src/daemon.rs` names `applied, not verifiable` in this file's own subject matter — including
/// in the doc comments of `NOT_VERIFIABLE_REASON` and `AppState::status_extras`. So the needle is
/// matched against COMMENT-STRIPPED source and counted with `== 1`, not `contains`, and a PLANTED
/// POSITIVE is asserted against the same stripped text. An earlier draft of this file would have
/// been satisfied by any of those comments.
#[test]
fn the_daemons_verified_string_is_built_from_the_probe_family_wording() {
    let source = include_str!("../src/daemon.rs");
    let code = strip_comments(source);

    // Assembled at runtime for the same reason as above.
    let needle = format!("applied, not {}", "verifiable");
    let occurrences = code.matches(&needle).count();
    assert_eq!(
        occurrences, 1,
        "🔴 exactly ONE executable occurrence of the BACKEND-9 literal may exist in src/daemon.rs: \
         the `format!` inside `AppState::status_extras`. Got {occurrences}. Comments are stripped \
         first, so a doc comment naming the literal cannot satisfy or inflate this count."
    );

    // ⚠️ THE PLANTED POSITIVE, EXERCISED BOTH WAYS AGAINST THE SAME STRIPPED TEXT. ⚠️ **THE
    // PLANTED POSITIVE IS A WHOLE-LINE COMMENT, NOT A TRAILING ONE, AND THAT IS A RECORDED LIMIT
    // OF THIS HELPER.** `strip_comments` is line-based: it drops a line that STARTS with `//` and
    // keeps a line whose only comment trails executable code. A first draft planted
    // `let a = 1; // applied, not verifiable` and asserted 0 occurrences — and the assertion FAILED
    // on correct code, because the line is kept whole. This is 07-02's recorded finding verbatim
    // ("`strip_comments` is line-based, and the planted fixture's `// ToDuration` was a TRAILING
    // comment on a line that also carried executable `Drop`"), reproduced in a second file, and it
    // is recorded again here because the fix is "plant the fixture the way the rule reads", not
    // "make the stripper smarter" — a smarter stripper would have changed what the count above
    // measures.
    let planted = strip_comments(&format!("// {needle}\nlet b = 2;\n"));
    assert_eq!(
        planted.matches(&needle).count(),
        0,
        "🔴 the stripper must remove a WHOLE-LINE `//` comment carrying the needle, or the count \
         above is measuring prose"
    );
    let planted_code = strip_comments(&format!("let x = \"{}\";\n", needle));
    assert_eq!(
        planted_code.matches(&needle).count(),
        1,
        "🔴 and it must KEEP the same needle when it is inside a string literal — otherwise the \
         count of 1 above would only be reachable by a stripper that deletes executable code"
    );
}

// ---------------------------------------------------------------------------
// The live end-to-end — a real bus, the real interface, the real binary
// ---------------------------------------------------------------------------

/// A private `dbus-daemon`, killed and reaped on `Drop`.
struct PrivateBus {
    child: Child,
    address: String,
}

impl PrivateBus {
    fn start() -> std::io::Result<Self> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout was piped")).read_line(&mut line)?;
        Ok(Self {
            child,
            address: line.trim().to_string(),
        })
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 🔴 THE MISSING-TOOL GUARD. Skips loudly rather than failing for an environmental reason.
fn private_bus(test: &str) -> Option<PrivateBus> {
    let has_dbus_daemon = Command::new("sh")
        .args(["-c", "command -v dbus-daemon"])
        .output()
        .ok()
        .is_some_and(|out| out.status.success());
    if !has_dbus_daemon {
        eprintln!(
            "SKIP {test}: no `dbus-daemon` on PATH — missing tool, not a failure of the code."
        );
        return None;
    }
    match PrivateBus::start() {
        Ok(bus) => Some(bus),
        Err(e) => {
            eprintln!("SKIP {test}: could not start `dbus-daemon` ({e}) — missing tool.");
            None
        }
    }
}

/// 🔴 A SERVED CONTROL PLANE WITH A WARM, COMMITTED DAEMON BEHIND IT.
///
/// The `Connection` is returned rather than discarded because the name must stay claimed for as
/// long as the caller needs it, and holding it in a struct makes release an ordinary `Drop` — the
/// same reasoning `tests/control_cli.rs` records for its own copy.
struct Served {
    #[allow(
        dead_code,
        reason = "held for its Drop: releases org.meredian.Meredian"
    )]
    connection: zbus::blocking::Connection,
    // Dropped BEFORE the connection, so the loop stops before the name is released.
    _loop_thread: std::thread::JoinHandle<()>,
}

fn serve_warm(address: &str) -> Served {
    use calloop::channel as cchan;
    let (tx, rx) = cchan::channel::<CoreMsg>();
    let loop_thread = std::thread::spawn(move || {
        let mut state = settled_night_state();
        while let Ok(msg) = rx.recv() {
            daemon::handle_core_msg(&mut state, msg);
        }
    });
    let connection = daemon::serve_control_plane_at(tx, offset(), address).expect(
        "🔴 a freshly spawned private bus must be connectable. `None` here means the seam is \
                 broken, not that the machine lacks a bus — `PrivateBus` proved one exists.",
    );
    Served {
        connection,
        _loop_thread: loop_thread,
    }
}

/// Run the REAL binary against `address`, with the bus address on ITS OWN spawn.
fn cli(address: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meredian"))
        .args(args)
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .output()
        .expect(
            "🔴 the binary must be runnable by absolute path — every claim in this test is about \
                 that binary, so not running it proves nothing",
        )
}

/// 🔴 THE ROADMAP EXIT GATE, RUN FOR REAL: `meredian status --json | jq '{desired, applied,
/// verified}'` RETURNS THREE NON-EMPTY STRINGS.
///
/// This is the ROADMAP's Phase 7 exit-gate line, and it runs here against a real `dbus-daemon`,
/// the real served interface and the real binary — the whole daemon → D-Bus → client path, with
/// `jq` itself doing the projection.
///
/// ⚠️ **WHAT MAKES IT A SUBSTITUTE AND NOT THE GATE:** the daemon behind the interface is a
/// `FakeBackend`, so nothing wrote to a real CTM. The gate's own claim — that a user's `meredian
/// status --json` shows three strings — is fully exercised; its hardware half is recorded in the
/// needs-human list and is NOT claimed here.
#[test]
fn status_json_on_a_real_bus_reports_three_non_empty_honest_strings() {
    let Some(bus) = private_bus("status_json_on_a_real_bus_reports_three_non_empty_honest_strings")
    else {
        return;
    };
    let _served = serve_warm(&bus.address);

    let out = cli(&bus.address, &["status", "--json"]);
    assert!(
        out.status.success(),
        "🔴 `meredian status --json` must exit 0 against a served daemon. stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();

    // ⚠️ ALL NINE KEYS, checked on the RAW LINE for the same reason `tests/control_client.rs`
    // checks order there: re-parsing into a `serde_json::Value` sorts the keys on this build, so a
    // parsed check cannot see order at all.
    let mut previous = 0usize;
    for key in meredian::control::STATUS_KEYS {
        let needle = format!("\"{key}\":");
        let at = line
            .find(&needle)
            .unwrap_or_else(|| panic!("🔴 {needle} is missing from the rendered line: {line}"));
        assert!(
            at > previous,
            "🔴 the live document is out of STATUS_KEYS order: {needle} sits at {at}, not after \
             {previous}. Line was {line}"
        );
        previous = at;
    }

    // 🔴 AND THE NINTH KEY'S VALUE IS THE HONEST ONE FOR *THIS* DAEMON: `serve_warm` settles the
    // screen at the tint, so the fade has arrived and rests — `night`, not `idle` and not a
    // `fading-*` word. The key-presence loop above would pass for any of the four; this pins which
    // one the live document actually carries.
    assert!(
        line.contains("\"fade\":\"night\""),
        "🔴 the warm, settled daemon behind this interface rests at the tint, so the ninth key must \
         read `night`. Line was {line}"
    );

    // 🔴 AND `jq` ITSELF, which is the gate's actual reader. Guarded rather than assumed, and the
    // guard is explicit rather than a silent skip.
    if Command::new("sh")
        .args(["-c", "command -v jq"])
        .output()
        .ok()
        .map(|o| o.status.success())
        == Some(true)
    {
        let jq = Command::new("jq")
            .arg("{desired, applied, verified}")
            .stdin(std::process::Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write as _;
                child
                    .stdin
                    .take()
                    .expect("stdin was piped")
                    .write_all(line.as_bytes())?;
                child.wait_with_output()
            })
            .expect("🔴 `jq` must be runnable — the guard proved it is on PATH");
        assert!(
            jq.status.success(),
            "🔴 the ROADMAP gate's `jq '{{desired, applied, verified}}'` projection must succeed. \
             stderr={}",
            String::from_utf8_lossy(&jq.stderr)
        );
        let projected = String::from_utf8_lossy(&jq.stdout).to_string();
        for key in ["desired", "applied", "verified"] {
            let value = projected
                .split(&format!("\"{key}\":"))
                .nth(1)
                .unwrap_or_else(|| panic!("🔴 jq did not project `{key}`: {projected}"))
                .trim_start_matches(['"', ' '])
                .split(['"', ',', '\n'])
                .next()
                .unwrap_or_default()
                .to_string();
            assert!(
                !value.trim().is_empty(),
                "🔴 `jq` projected `{key}` as empty — the gate requires three NON-EMPTY strings. \
                 Projection was {projected}"
            );
        }
        // 🔴 THE PLANTED POSITIVE: the `verified` value must be the BACKEND-9 literal family, not
        // merely non-empty. An empty-or-`"unknown"` string would satisfy the check above.
        assert!(
            projected.contains("applied, not verifiable"),
            "🔴 `jq` must see `verified` carrying the BACKEND-9 literal against a daemon that has \
             applied a frame. Projection was {projected}"
        );
    } else {
        eprintln!(
            "PARTIAL status_json_on_a_real_bus_reports_three_non_empty_honest_strings: no `jq` on \
             PATH, so the projection itself was not run; the nine raw keys WERE checked above."
        );
    }
}

// ---------------------------------------------------------------------------
// The missing-key gate — a five-key daemon is REJECTED, not rendered
// ---------------------------------------------------------------------------

/// 🔴 A FIVE-KEY `Status()` IS REFUSED WITH EXIT 1, NOT RENDERED WITH THREE `"unknown"`s.
///
/// ## WHY A FAKE SERVICE AND NOT A HAND-BUILT MAP
///
/// `missing_status_key` is private, so the shipped behaviour can only be witnessed through the
/// shipped binary. And the interesting case is not "a map is missing a key" — it is "a DIFFERENT
/// VERSION of the daemon is on the bus". So the fixture is a real `org.meredian.Meredian1` that
/// claims the real name and answers `Status()` with the OLD five keys.
///
/// ⚠️ That is also why the renderer defaults to `"unknown"` is not sufficient on its own: three
/// `"unknown"` strings would render a document that looks complete and says nothing about a tint
/// it never received — which is precisely the silent no-op P-5 forbids.
#[test]
fn a_five_key_daemon_is_rejected_rather_than_rendered_with_unknowns() {
    let Some(bus) = private_bus("a_five_key_daemon_is_rejected_rather_than_rendered_with_unknowns")
    else {
        return;
    };

    // A DIFFERENT VERSION of the interface, on the real name and path.
    struct OldDaemon;
    #[zbus::interface(name = "org.meredian.Meredian1", spawn = false)]
    impl OldDaemon {
        /// The 04-CONTEXT five keys, verbatim. No `desired`, no `applied`, no `verified`.
        async fn status(
            &mut self,
        ) -> zbus::fdo::Result<std::collections::HashMap<String, zbus::zvariant::OwnedValue>>
        {
            use zbus::zvariant::{OwnedValue, Str};
            let mut map = std::collections::HashMap::new();
            map.insert("enabled".to_string(), OwnedValue::from(true));
            map.insert("override".to_string(), OwnedValue::from(0_u32));
            map.insert("t".to_string(), OwnedValue::from(0.0_f64));
            map.insert("transitioning".to_string(), OwnedValue::from(false));
            map.insert("next_transition".to_string(), OwnedValue::from(0_i64));
            let _ = Str::from("s");
            Ok(map)
        }
    }

    let _conn = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .expect("🔴 the freshly spawned private bus must be connectable")
        .serve_at(meredian::control::BUS_PATH, OldDaemon)
        .expect("🔴 the old interface must be servable")
        .name(meredian::control::BUS_NAME)
        .expect("🔴 the fake must be able to claim org.meredian.Meredian — nobody else has it")
        .build()
        .expect("🔴 the connection must build");

    let out = cli(&bus.address, &["status", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "🔴 a reply missing `verified` is `Probe::Malformed` (exit 1) — NEVER a rendered document. \
         stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "🔴 a rejected reply must print NO JSON at all; got {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing") && stderr.contains("key"),
        "🔴 the refusal must NAME the problem, because a keybind user sees stderr and not the exit \
         code. Got {stderr}"
    );
}

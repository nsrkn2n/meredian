//! PHASE 7, plan 07-02 — RESILIENCE-2/3: the periodic re-assert, driven through
//! `meredian::daemon`'s PUBLIC surface.
//!
//! # WHAT THIS FILE WITNESSES
//!
//! P-7 is that the CTM resets **silently** on DPMS off/on, a modeset, or a compositor restart,
//! and only Hyprland tells us anything. `resilience.reassert_secs` (default 300, `0` disables)
//! is the backstop, and it has two halves that must be pinned separately because either can be
//! true while the other is a lie:
//!
//! 1. **A clean diff SKIPS.** The reconciler's own `desired == applied` diff IS the skip
//!    mechanism — `reassert` forces nothing. A backstop that rewrote the screen unconditionally
//!    would be a no-op that costs a full commit to the wire every 300 s forever.
//! 2. **A manager reset REWRITES EVERYTHING IN FULL.** When the CTM manager's global is removed
//!    and re-bound, the compositor's applied state went with it, so the daemon's `applied` map
//!    is a lie and every live output must be written again.
//!
//! # WHAT IT CANNOT WITNESS — AND WHY THAT IS NOT A GAP
//!
//! 🔴 **NOTHING HERE OBSERVES A PIXEL, A REAL CTM MANAGER, OR A REAL COMPOSITOR RESTART.** This
//! host runs niri and advertises no colour-management protocol at all, so there is no CTM to
//! reset. What IS provable offline is everything the mechanism actually decides: the interval
//! mapping, the skip, the rewrite, the config hand-off, and — as source-shape witnesses — that
//! the backstop costs no second channel and no interior mutability.
//!
//! The wire half (a real `wl_registry` `global_remove` re-bound to a fresh v2 manager) is
//! witnessed by `src/adapters/hyprland.rs`'s in-file tests against the in-process
//! `FakeCompositor`, which now has `withdraw_manager`/`readvertise_manager`. The DPMS / modeset /
//! compositor-restart RECOVERY — a real compositor silently dropping its CTM and meredian
//! bringing the tint back within ~300 s with no daemon restart — is hardware-only and is recorded
//! as a needs-human item, never claimed here.
//!
//! # WHY A LOCAL `WitnessBackend` AND NOT `FakeBackend`
//!
//! Two reasons, and the second is the load-bearing one. `FakeBackend` DEFERS its commit record
//! until `flush`, which the production path (`daemon::reassert`) has no way to call on a boxed
//! backend — `tests/output_commit_all.rs` records exactly this. And the manager-reset witness
//! needs a backend whose `resync()` reports a reset ONCE and then goes quiet, which is a
//! behaviour `FakeBackend` has no seam for. So the record lives OUTSIDE the backend (an
//! `Arc<Mutex<_>>` the test holds) and survives anything.
//!
//! ⚠️ The `Arc<Mutex<_>>` is TEST SCAFFOLDING, not `AppState` — the same shape
//! `tests/output_commit_all.rs` uses, and the prohibition `tests/daemon_lifecycle.rs` enforces is
//! about the daemon's own state, which spells none of the forbidden constructors.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};

use meredian::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, S24_8,
    SelectorQuality,
};
use meredian::config::SelectionSet;
use meredian::core::engine::{Engine, Frame, Input, TimeSample};
use meredian::core::mat3::{ColorDomain, Mat3};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState};

// ---------------------------------------------------------------------------
// The witness backend
// ---------------------------------------------------------------------------

/// One recorded commit: the ordered `(registry name, payload)` pairs one `apply` wrote.
///
/// Ascending registry-name order BY CONSTRUCTION ([`WitnessBackend::apply`] walks its own
/// ascending list), so `writes()[0].0` is the lowest live name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Commit {
    writes: Vec<(u32, [i32; 9])>,
}

#[derive(Debug, Default)]
struct Record {
    commits: Vec<Commit>,
    /// How many times `resync` was CALLED, and how many of those reported a reset. Kept apart
    /// because "the caller asked" and "the caller was told" are different claims.
    resync_calls: usize,
    resync_resets: usize,
}

/// A `CtmBackend` that records every commit synchronously, and whose `resync` is scripted.
struct WitnessBackend {
    outputs: Vec<OutputInfo>,
    record: Arc<Mutex<Record>>,
    /// How many MORE `resync` calls should report a reset. `0` ⇒ `resync` is a quiet no-op,
    /// which is the healthy case and the default.
    resets_to_report: usize,
    events_tx: Sender<BackendEvent>,
    events_rx: Option<Receiver<BackendEvent>>,
}

impl WitnessBackend {
    fn new(outputs: Vec<OutputInfo>, record: Arc<Mutex<Record>>) -> Self {
        let (events_tx, events_rx) = channel();
        Self {
            outputs,
            record,
            resets_to_report: 0,
            events_tx,
            events_rx: Some(events_rx),
        }
    }

    /// Script the manager-reset the next `resync` reports — the manager-loss path, scripted.
    fn report_resets(mut self, n: usize) -> Self {
        self.resets_to_report = n;
        self
    }
}

impl CtmBackend for WitnessBackend {
    fn probe(&mut self) -> ProbeResult {
        ProbeResult::Present
    }

    fn outputs(&self) -> &[OutputInfo] {
        &self.outputs
    }

    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError> {
        if frame.domain != ColorDomain::LinearLight {
            return Err(AdapterError::UnsupportedDomain { got: frame.domain });
        }
        let payload = S24_8.encode(&frame.matrix);
        let identity = S24_8.encode(&Mat3::IDENTITY);
        let writes: Vec<(u32, [i32; 9])> = self
            .outputs
            .iter()
            .map(|o| {
                (
                    o.registry_name,
                    if selected.contains(&o.registry_name) {
                        payload
                    } else {
                        identity
                    },
                )
            })
            .collect();
        self.record
            .lock()
            .expect("the record mutex is never poisoned")
            .commits
            .push(Commit { writes });
        Ok(())
    }

    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        let all: Vec<u32> = self.outputs.iter().map(|o| o.registry_name).collect();
        self.apply_selection(frame, &all)
    }

    fn events(&mut self) -> Receiver<BackendEvent> {
        self.events_rx.take().unwrap_or_else(|| {
            let (tx, rx) = channel();
            self.events_tx = tx;
            rx
        })
    }

    fn verify(&mut self, _probe: &Frame) -> bool {
        // P-5 / BACKEND-9: never a claim of success without observing the compositor.
        false
    }

    /// The scripted half of the manager-loss path: report `resets_to_report` resets, then go
    /// quiet — which is exactly what a real adapter does, because it clears `manager_lost` on a
    /// successful rebind and has nothing to report on the next call.
    fn resync(&mut self) -> bool {
        let mut guard = self
            .record
            .lock()
            .expect("the record mutex is never poisoned");
        guard.resync_calls += 1;
        if self.resets_to_report > 0 {
            self.resets_to_report -= 1;
            guard.resync_resets += 1;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

/// The fade length in `core_config()` below, so the fixture's own arithmetic cannot drift.
const FADE_SECS: i64 = 1800;

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

/// 2026-10-05T22:00:00Z — 18:00 local, the manual schedule's `on` boundary. The same timeline
/// `tests/output_commit_all.rs` and `tests/daemon_lifecycle.rs` use, so a failure here reads
/// against the same clock they do.
fn anchor_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, 22, 0, 0)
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
            on: chrono::NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: chrono::NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

fn fade_duration() -> Duration {
    Duration::seconds(FADE_SECS)
}

/// One live output at `SelectorQuality::Stable`, so a name-based selection resolves exactly.
fn output(registry_name: u32, name: &str) -> OutputInfo {
    OutputInfo {
        registry_name,
        bound_version: 4,
        output_name: name.to_string(),
        description: format!("{name} test display"),
        selector_quality: SelectorQuality::Stable,
        mirror_of: None,
    }
}

/// Two independent outputs — enough that a commit covering "every live output" is distinguishable
/// from a commit covering one.
fn two_outputs() -> Vec<OutputInfo> {
    vec![output(10, "DP-1"), output(11, "HDMI-A-1")]
}

/// Both outputs selected, by name — so the fixture's resolved set is exactly `two_outputs` and a
/// clean diff is reachable.
fn both_selected() -> SelectionSet {
    SelectionSet {
        include: vec!["DP-1".to_string(), "HDMI-A-1".to_string()],
        exclude: Vec::new(),
    }
}

/// An `AppState` over `WitnessBackend`, with the record kept outside so it survives.
fn state_with(outputs: Vec<OutputInfo>, resets: usize) -> (AppState, Arc<Mutex<Record>>) {
    let record = Arc::new(Mutex::new(Record::default()));
    let backend = WitnessBackend::new(outputs, Arc::clone(&record)).report_resets(resets);
    let state = AppState::new(
        Engine::new(core_config()),
        Box::new(backend),
        fade_duration(),
    )
    .with_output_selection(both_selected());
    (state, record)
}

/// The number of commits recorded so far, read under the same lock the backend writes with.
fn commit_count(record: &Arc<Mutex<Record>>) -> usize {
    record
        .lock()
        .expect("the record mutex is never poisoned")
        .commits
        .len()
}

/// Drive a state to RESTING AT NIGHT **with a warm applied map**, so a re-assert's clean diff
/// has something real to agree with.
///
/// ⚠️ **THE APPLIED MAP IS DELIBERATELY LEFT WARM, AND THAT IS WHAT MAKES THESE TESTS NON-VACUOUS.**
/// The first draft cleared it with `invalidate()`, and every "a clean pass commits nothing"
/// assertion then failed with `Ok(2)` — correctly, because with an empty map every output is
/// genuinely unapplied and the pass MUST write them. Two readings of that failure are possible and
/// they are opposites: either the fixture was wrong, or the skip is a lie. The fixture was wrong.
/// A backstop that only "skips" because it has forgotten what it last wrote is not a backstop, and
/// RESILIENCE-2's criterion is `desired == applied` — which requires the daemon to REMEMBER.
///
/// The COMMIT RECORD is cleared instead, so the count assertions below are about the re-assert's
/// own writes rather than about the warm-up's. That is the right axis: the record is what reached
/// the wire, and the warm-up's writes are not under test.
fn drive_to_night_rest(state: &mut AppState, anchor: DateTime<Utc>, record: &Arc<Mutex<Record>>) {
    state.engine.handle(Input::Startup(sample(anchor)));
    let generation = state.engine.snapshot().schedule.generation;
    state.engine.handle(Input::TransitionTimerFired {
        generation,
        observed: sample(anchor),
    });

    let out = daemon::tick(state, sample(anchor));
    assert!(
        out.committed.is_ok(),
        "the identity frame must commit: {out:?}"
    );
    let out = daemon::tick(state, sample(anchor + Duration::seconds(FADE_SECS)));
    assert!(out.committed.is_ok(), "the warm frame must commit: {out:?}");

    let live = state.backend.outputs().len();
    assert_eq!(
        state.reconciler.applied_len(),
        live,
        "🔴 THE PRECONDITION: the warm-up must leave every live output applied. If it does not, \
         every 'a clean pass commits nothing' assertion below is VACUOUS — the reconciler would \
         skip because it forgot, not because the diff was clean."
    );

    record.lock().expect("unpoisoned").commits.clear();
}

// ---------------------------------------------------------------------------
// 1. The interval mapping — `0` disables, everything else is a real interval
// ---------------------------------------------------------------------------

/// 🔴 **RESILIENCE-2: `0` IS THE DISABLE VALUE, AND EVERY OTHER VALUE IS A REAL INTERVAL.**
///
/// The floor lives in `config::validate_resilience` — measured there, not here — so this
/// function is the RAW mapping and `reassert_interval(1) == Some(1s)` is the CORRECT answer.
/// Asserting a floor here would pin a second rule that does not exist and silently defeat the
/// config error that names the offending value.
#[test]
fn the_reassert_interval_is_the_raw_mapping_and_zero_disables_it() {
    assert_eq!(
        daemon::reassert_interval(0),
        None,
        "`0` is a first-class DISABLED value, not a missing one — it must map to no interval"
    );
    assert_eq!(
        daemon::reassert_interval(1),
        Some(StdDuration::from_secs(1))
    );
    assert_eq!(
        daemon::reassert_interval(10),
        Some(StdDuration::from_secs(10))
    );
    assert_eq!(
        daemon::reassert_interval(300),
        Some(StdDuration::from_secs(300)),
        "the documented default must be a 300-second interval"
    );
    // The DISABLED and the ARMED halves are genuinely different answers, not one being the other
    // plus a flag: `None` means no source is inserted at all.
    assert_ne!(daemon::reassert_interval(0), daemon::reassert_interval(1));
}

// ---------------------------------------------------------------------------
// 2. A clean diff SKIPS — the witness for "skips when desired == applied"
// ---------------------------------------------------------------------------

/// 🔴 **RESILIENCE-2's "SKIPS WHEN `desired == applied`", WITNESSED AS A COMMIT COUNT.**
///
/// A state at rest, warm, with every output already carrying the current matrix. The first
/// re-assert confirms it; the SECOND must write nothing at all — no commit, and therefore no
/// bytes on the wire. This is the whole justification for "the reconciler's own diff IS the skip"
/// rather than a forced rewrite: a forced rewrite would make this assertion fail immediately.
#[test]
fn a_clean_reassert_commits_nothing_at_all() {
    let (mut state, record) = state_with(two_outputs(), 0);
    drive_to_night_rest(&mut state, anchor_utc(), &record);
    assert_eq!(
        commit_count(&record),
        0,
        "the warm-up's commits were cleared, not observed"
    );

    // First pass: nothing changed, so it too must be a no-op — and that is the CONTROL for the
    // second pass, without which "the second did nothing" could mean "nothing ever happens here".
    let first = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(1)));
    assert_eq!(
        first.committed,
        Ok(0),
        "a clean pass commits nothing: the diff IS the skip"
    );
    assert_eq!(
        commit_count(&record),
        0,
        "and therefore writes nothing to the wire"
    );

    // The decisive assertion: the SECOND pass, with nothing changed in between.
    let second = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(2)));
    assert_eq!(
        second.committed,
        Ok(0),
        "a second clean pass is still a no-op"
    );
    assert_eq!(
        commit_count(&record),
        0,
        "🔴 THE LOAD-BEARING CLAIM: a clean re-assert adds NO commit. A backstop that forced a \
         rewrite would grow this record by one every pass, forever."
    );

    // The pass still ASKED the adapter — a no-op that skipped `resync` entirely would be a
    // different (and wrong) mechanism: the manager-loss observation point IS this call.
    assert_eq!(
        record.lock().expect("unpoisoned").resync_calls,
        2,
        "every pass must resync — that is how a lost manager is ever noticed"
    );
    assert_eq!(
        record.lock().expect("unpoisoned").resync_resets,
        0,
        "a backend with nothing to re-bind reports no reset"
    );
}

// ---------------------------------------------------------------------------
// 3. A manager reset REWRITES EVERY LIVE OUTPUT IN FULL
// ---------------------------------------------------------------------------

/// 🔴 **RESILIENCE-3: A REPORTED MANAGER RESET FORGETS THE APPLIED MAP, SO THE NEXT PASS WRITES
/// EVERY LIVE OUTPUT — AND ONLY THE NEXT ONE.**
///
/// The compositor's applied state went with its manager, so a surviving `applied` entry would
/// make the reconciler report every output as "already applied" and write nothing at all. That is
/// the silent-tint-loss this whole plan exists to prevent.
///
/// 🔴 **THIS AND `a_full_applied_map_does_not_survive_a_manager_reset` ASSERT DIFFERENT THINGS,
/// and neither substitutes for the other.** This one is about the RECOVERY — one full commit, then
/// back to a clean diff, so a reset is a recovery and never a mode (a backstop that rewrote the
/// screen on every pass would be a no-op costing a full commit every 300 s). The other is about
/// the INVALIDATION, and it is the one with teeth: it measures the counterfactual on a twin state
/// so "wrote 2" cannot be explained by anything but the reset.
#[test]
fn a_reported_manager_reset_rewrites_every_live_output_exactly_once() {
    // Script EXACTLY ONE reset: the real adapter clears `manager_lost` on a successful rebind, so
    // a backend that reported a reset forever would make "reported once" untestable.
    let (mut state, record) = state_with(two_outputs(), 1);
    drive_to_night_rest(&mut state, anchor_utc(), &record);

    let live: Vec<u32> = state
        .backend
        .outputs()
        .iter()
        .map(|o| o.registry_name)
        .collect();
    assert_eq!(live, vec![10, 11], "two live outputs, ascending");

    let before = state.reconciler.applied_len();
    assert_eq!(
        before,
        live.len(),
        "the warm-up left every output applied — so this pass writes ONLY because the reset \
         invalidated the map, never because it had nothing to write"
    );

    // The reset pass. The map was FULL going in, so every one of these writes is attributable to the
    // invalidation — and it also primes the map for the "reported exactly once" assertion below.
    let reset = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(1)));
    assert_eq!(
        reset.committed,
        Ok(live.len()),
        "a manager reset must write EVERY live output, in full"
    );
    assert_eq!(
        commit_count(&record),
        1,
        "exactly one commit, covering both outputs"
    );
    let commit = record.lock().expect("unpoisoned").commits[0].clone();
    assert_eq!(
        commit.writes.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        live,
        "the rewrite covers every live output and nobody else"
    );

    // 🔴 THE MAP WAS REBUILT BY THE WRITE, NOT LEFT EMPTY. This is what makes the NEXT assertion
    // mean something: a pass that left the map empty would also "write nothing" for the wrong
    // reason, and the skip would be an accident rather than a diff.
    assert_eq!(
        state.reconciler.applied_len(),
        live.len(),
        "the reset pass rebuilds the applied map from the outputs it wrote"
    );

    // The NEXT pass finds nothing changed — the reset is reported ONCE, not every pass.
    let after = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(2)));
    assert_eq!(
        after.committed,
        Ok(0),
        "🔴 THE RESET IS HONOURED EXACTLY ONCE: a pass after the rewrite is a clean diff again"
    );
    assert_eq!(
        commit_count(&record),
        1,
        "so no second commit reaches the wire — the rewrite is a recovery, not a mode"
    );
    assert_eq!(
        record.lock().expect("unpoisoned").resync_resets,
        1,
        "and the backend reported exactly one reset across two passes"
    );
}

/// 🔴 **THE DECISIVE WITNESS: A FULL APPLIED MAP MUST NOT SURVIVE A MANAGER RESET.**
///
/// This is the test that closes the gap the previous one cannot. A reset arriving with an EMPTY
/// map proves nothing about `invalidate()` — with nothing applied, a reconcile writes everything
/// whether or not the invalidation happened. The failure this file exists to prevent needs the
/// opposite precondition: **every output already recorded as applied**, so a reconciler that
/// trusted its own memory would diff `desired == applied`, skip, and leave the screen untouched
/// while the compositor holds no tint at all.
///
/// So the map is warmed to full FIRST, the reset is delivered SECOND, and the only thing that can
/// make the pass write is `Reconciler::invalidate()` running between them. Remove that line from
/// `reassert` and `committed` becomes `Ok(0)` — a silent tint loss on a real screen.
#[test]
fn a_full_applied_map_does_not_survive_a_manager_reset() {
    let record = Arc::new(Mutex::new(Record::default()));
    let backend = WitnessBackend::new(two_outputs(), Arc::clone(&record));
    let mut state = AppState::new(
        Engine::new(core_config()),
        Box::new(backend),
        fade_duration(),
    )
    .with_output_selection(both_selected());
    drive_to_night_rest(&mut state, anchor_utc(), &record);

    let live = state.backend.outputs().len();
    assert_eq!(
        state.reconciler.applied_len(),
        live,
        "the map is genuinely FULL going in"
    );
    assert_eq!(commit_count(&record), 0);

    // 🔴 THE COUNTERFACTUAL IS MEASURED, NOT ASSUMED. With the map full and NO reset pending, a
    // pass right now skips — so the ONLY difference between "wrote 2" and "wrote 0" below is the
    // reset, not the state of the fixture. Measured on a twin state, because `reassert` mutates
    // the one it is given.
    let twin_record = Arc::new(Mutex::new(Record::default()));
    let twin_backend = WitnessBackend::new(two_outputs(), Arc::clone(&twin_record));
    let mut twin = AppState::new(
        Engine::new(core_config()),
        Box::new(twin_backend),
        fade_duration(),
    )
    .with_output_selection(both_selected());
    drive_to_night_rest(&mut twin, anchor_utc(), &twin_record);
    assert_eq!(
        daemon::reassert(&mut twin, sample(anchor_utc() + Duration::seconds(1))).committed,
        Ok(0),
        "the CONTROL: the identical state with no reset pending skips"
    );
    assert_eq!(
        commit_count(&twin_record),
        0,
        "…and writes nothing to the wire"
    );

    // Deliver the reset. `invalidate` runs BEFORE the commit, so the commit sees an empty map.
    state.backend =
        Box::new(WitnessBackend::new(two_outputs(), Arc::clone(&record)).report_resets(1));
    let reset = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(1)));
    assert_eq!(
        reset.committed,
        Ok(live),
        "🔴 A FULL applied map must NOT survive a manager reset: every output's compositor-side \
         state died with the manager, so the daemon's copy is a lie and the diff must be empty"
    );
    assert_eq!(
        commit_count(&record),
        1,
        "the recovery commit reached the wire"
    );
    let commit = record.lock().expect("unpoisoned").commits[0].clone();
    assert_eq!(
        commit.writes.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![10, 11],
        "and it covered EVERY live output"
    );
}

// ---------------------------------------------------------------------------
// 4. Source-shape witnesses — the backstop's COST, which no behavioural test can observe
// ---------------------------------------------------------------------------

/// 🔴 **RESILIENCE-2's COST BOUNDARY: TIMERS, ONE CHANNEL, NO INTERIOR MUTABILITY.**
///
/// ⚠️ **THE TIMER COUNT IS 2, AND THE SECOND ONE IS THE FADE TICK'S.** The 20 Hz fade tick used
/// to be a self-re-pinged `Ping`; the self-ping made the eventfd permanently readable and turned
/// every dispatch into an immediate return — a hot loop, not a cadence — so it is now a `Timer`
/// like this one. The count pins both constructions; a third timer would still be a second cadence
/// for one job.
///
/// Every assertion above could stay green while the backstop was reimplemented as a second
/// `calloop` channel — which is exactly the shape `tests/location_thread.rs` exists to forbid and
/// exactly what LIFECYCLE-1 bans — because a channel carrying a periodic message is behaviourally
/// indistinguishable from a timer calling the same function. So the shape is pinned here, where
/// the plan's locked decision is recorded.
///
/// ⚠️ **COMMENTS ARE STRIPPED FIRST, AND THAT IS THE POINT OF THE WHOLE TEST.** A raw count of
/// `calloop::channel::channel()` in `src/daemon.rs` is **8**, not 1: the file's prose deliberately
/// names the constructor seven times — the module doc's "MUST NOT appear a second time in this
/// file", the `_outward` hand-off note, and so on. This is the repo's own recorded "a grep that
/// measures the documentation" trap, and `tests/location_thread.rs:567` already names it. Measuring
/// the raw count here would have been a test that can only ever fail.
#[test]
fn the_reassert_backstop_costs_no_second_channel_and_no_lock() {
    let src = include_str!("../src/daemon.rs");
    let executable = strip_comments(src);

    let channel_ctor = format!("calloop::channel::{}()", "channel");
    let timer_ctor = format!("calloop::timer::Timer::from_{}", "duration");

    assert_eq!(
        executable.matches(&channel_ctor).count(),
        1,
        "🔴 the executable calloop channel count must stay EXACTLY 1 — the backstop is a timer, \
         never a second inward channel"
    );
    assert_eq!(
        executable.matches(&timer_ctor).count(),
        2,
        "and there are exactly TWO timer constructions — the fade tick and the re-assert \
         backstop, one cadence each. A third would be a second cadence for one job"
    );
    // 🔴 AND EXACTLY ONE `Ping` REMAINS: THE TRANSITION'S ONE-SHOT. The fade tick's old source
    // was a `Ping` re-pinged by its own callback; a second construction would be that hot loop
    // returning (or a second wakeup path for one cadence).
    let ping_ctor = format!("make_{}()", "ping");
    assert_eq!(
        executable.matches(&ping_ctor).count(),
        1,
        "the transition's one-shot must be the ONLY `Ping` construction — the periodic sources \
         are `Timer`s, and a self-re-pinged `Ping` is the fade-tick hot loop this fix removed"
    );

    // 🔴 PLANTED POSITIVES, against SYNTHETIC strings. A counter that can only ever report `1`
    // proves nothing — the specific failure mode `tests/location_thread.rs:544` records. Each
    // counter is fed a doubled string and must report 2.
    let synthetic = format!("let _a = {channel_ctor};\nlet _b = {channel_ctor};");
    assert_eq!(
        strip_comments(&synthetic).matches(&channel_ctor).count(),
        2,
        "🔴 PLANTED POSITIVE: the channel counter must report 2 on a doubled string, or the \
         assertion above is measuring nothing"
    );
    let synthetic_timer = format!("let _a = {timer_ctor};\nlet _b = {timer_ctor};");
    assert_eq!(
        strip_comments(&synthetic_timer)
            .matches(&timer_ctor)
            .count(),
        2,
        "🔴 PLANTED POSITIVE: the timer counter must report 2 on a doubled string"
    );
    let synthetic_ping = format!("let _a = {ping_ctor};\nlet _b = {ping_ctor};");
    assert_eq!(
        strip_comments(&synthetic_ping).matches(&ping_ctor).count(),
        2,
        "🔴 PLANTED POSITIVE: the ping counter must report 2 on a doubled string"
    );
    // …and the stripper itself, planted: a doubled needle in a COMMENT must read as zero, which is
    // what makes the count above meaningful rather than merely smaller.
    let commented = format!("// {channel_ctor}\n// {channel_ctor}\nlet _x = 1;");
    assert_eq!(
        strip_comments(&commented).matches(&channel_ctor).count(),
        0,
        "🔴 PLANTED POSITIVE: comment stripping must actually strip — otherwise the 'raw count is 8' \
         trap this test is built around would go undetected"
    );

    // LIFECYCLE-1, counted BY NAME. Zero of each, which is what `tests/daemon_lifecycle.rs`
    // asserts about the same struct — repeated here because the backstop is new code in the same
    // file and a lock introduced for it would be invisible from the other test's fixtures.
    for forbidden in ["Mutex::new", "RefCell::new", "RwLock::new"] {
        assert_eq!(
            executable.matches(forbidden).count(),
            0,
            "LIFECYCLE-1: `{forbidden}` must not appear in src/daemon.rs"
        );
    }
}

/// Drops every line whose trimmed form starts with `//`, and drops lines inside `/* … */` blocks.
///
/// ⚠️ **THE SAME STRIPPER `tests/location_thread.rs` USES, re-implemented rather than shared.**
/// An integration test is its own crate and this file must not depend on another test's internals,
/// so the ~20 lines are carried rather than extracted — and the duplication is deliberate, because
/// a shared helper would make two files' channel counts depend on one edit. Line-based rather than
/// token-based, and that is sufficient AND necessary: a token stripper would also have to handle
/// string literals, and `src/daemon.rs` documents `calloop::channel::channel()` inside one.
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

/// The re-assert is a TIMER, and it re-arms itself from its own callback. A `Timer` that armed
/// once and dropped itself would fire exactly once and never again — a backstop that works
/// beautifully for five minutes and then stops, which is the worst shape for a guarantee that is
/// only ever exercised when something has already gone wrong.
#[test]
fn the_reassert_timer_re_arms_itself_rather_than_firing_once() {
    // 🔴 **THIS TEST HAD A SURVIVING MUTATION, AND ITS CAUSE IS THE REPO'S OWN RECORDED TRAP.**
    // The first draft asserted `src.contains("TimeoutAction::ToDuration")` on the RAW source —
    // and mutation M5, which replaced the callback's real `ToDuration(interval)` with
    // `TimeoutAction::Drop`, **stayed GREEN**. The needle was satisfied by the word `ToDuration`
    // in the module doc this plan added two hundred lines above the code, in prose explaining
    // why a `Timer` re-arms itself. A comment described the mechanism and the check read the
    // description as the mechanism. This is "a grep that measures the documentation", the same
    // failure `07-05-SUMMARY.md` records as surviving its first draft — so it is fixed here the
    // same way: strip the comments, assemble the needle at RUNTIME, and plant a positive.
    let executable = strip_comments(include_str!("../src/daemon.rs"));
    let rearm = format!("TimeoutAction::To{}", "Duration");
    let drop = format!("TimeoutAction::{}", "Drop");

    assert_eq!(
        executable.matches(&rearm).count(),
        2,
        "BOTH periodic timers must return ToDuration — the fade tick and the re-assert backstop. \
         A Timer that returned Drop would fire exactly once and never again, which is a backstop \
         that works beautifully until the first hour is over"
    );
    // ⚠️ AND EACH TIMER RE-ARMS WITH ITS OWN PERIOD. Counting only the action would accept a fade
    // tick that re-armed for the re-assert interval, so the two arguments are pinned separately.
    let fade_rearm = format!("{rearm}({})", "FADE_TICK_PERIOD");
    let reassert_rearm = format!("{rearm}({})", "interval");
    assert_eq!(
        executable.matches(&fade_rearm).count(),
        1,
        "the fade tick must re-arm for FADE_TICK_PERIOD — the 20 Hz cadence"
    );
    assert_eq!(
        executable.matches(&reassert_rearm).count(),
        1,
        "and the re-assert must re-arm for its configured interval"
    );
    assert_eq!(
        executable.matches(&drop).count(),
        0,
        "🔴 and neither must return Drop: dropping a timer is a one-shot, not a periodic source"
    );

    // 🔴 PLANTED POSITIVE. A needle that cannot be found cannot fail either — this proves the
    // counter CAN see `Drop`, which is what makes the assertion above meaningful.
    // ⚠️ THE COMMENT IS ON A LINE OF ITS OWN, and that is not decoration. `strip_comments` is
    // LINE-based (see its doc), so a trailing `// ToDuration` on a line that also carries
    // executable `Drop` is never dropped — the line is kept whole. Writing the fixture that way
    // produced a false positive against this very test, which is the clearest possible
    // demonstration that the planted positives have to be built from the same rule the assertion
    // uses. The first draft of this fixture put them on one line and failed the baseline.
    let planted = format!("let _x = {drop};\nlet _y = {drop};\n// {rearm}\n// {rearm}");
    assert_eq!(
        strip_comments(&planted).matches(&drop).count(),
        2,
        "🔴 PLANTED POSITIVE: the counter must find Drop in executable code"
    );
    assert_eq!(
        strip_comments(&planted).matches(&rearm).count(),
        0,
        "🔴 PLANTED POSITIVE: and a commented ToDuration must read as ZERO — this is the exact \
         survival that M5 exploited"
    );

    // The disable arm is a real decision the loop makes, rather than an interval of zero that a
    // `Timer` would treat as "fire immediately, forever". Assembled at runtime for the same reason.
    let consult = format!("reassert_interval({})", "state.reassert_secs");
    assert_eq!(
        executable.matches(&consult).count(),
        1,
        "the loop must consult the interval mapping, which is what turns `0` into no source"
    );
}

// ---------------------------------------------------------------------------
// 5. The config hand-off — the value reaches the daemon as a plain value
// ---------------------------------------------------------------------------

/// 🔴 **RESILIENCE-2's THREADING: THE CONFIG FILE'S VALUE ARRIVES, AND THE ABSENT CASE RESOLVES
/// TO THE DOCUMENTED DEFAULT.**
///
/// `[resilience]` is parsed by `config`, resolved at the hand-off (the `LocationSection`
/// convention), and handed across as a plain `u64` — no channel, no shared state. `meredian run`
/// builds the state during hydration, before the loop dispatches anything, so waiting for the
/// first tick would leave one pass arming the wrong interval.
#[test]
fn the_reassert_interval_is_threaded_from_the_config_onto_the_state() {
    // Absent ⇒ the documented default, resolved by `config`, not invented here. The FIELD is
    // `None` (absence is not `Some(0)`, and conflating the two is exactly what would make "0
    // disables" untestable); the RESOLVER is what turns absence into the default.
    let absent = meredian::config::ResilienceSection::default();
    assert_eq!(
        absent.reassert_secs, None,
        "an absent key is None, never Some(0)"
    );
    assert_eq!(
        absent.reassert_secs(),
        meredian::config::DEFAULT_REASSERT_SECS
    );
    assert_eq!(meredian::config::DEFAULT_REASSERT_SECS, 300);

    // A state built without a file behaves exactly like a file with no `[resilience]` table.
    let (default_state, _) = state_with(two_outputs(), 0);
    assert_eq!(
        default_state.reassert_secs,
        meredian::config::DEFAULT_REASSERT_SECS,
        "AppState::new must default to the config default, not to zero"
    );

    // An explicit `0` is OBSERVABLE — and it is the value that disables the backstop, so a
    // builder that ignored it would silently run a backstop the user turned off.
    let (disabled, _) = state_with(two_outputs(), 0);
    let disabled = disabled.with_reassert_secs(0);
    assert_eq!(
        disabled.reassert_secs, 0,
        "`with_reassert_secs(0)` must be observable on the state"
    );
    assert_eq!(
        daemon::reassert_interval(disabled.reassert_secs),
        None,
        "and a state configured with 0 arms NO source — that is what 'disabled' means"
    );

    // A user value is a plain value, not a clamp: the FLOOR is config validation's job
    // (measured there), so this only has to prove the value is carried, unaltered.
    let configured = meredian::config::ResilienceSection {
        reassert_secs: Some(45),
    };
    let (mut state, _) = state_with(two_outputs(), 0);
    state = state.with_reassert_secs(configured.reassert_secs());
    assert_eq!(state.reassert_secs, 45);
    assert_eq!(
        daemon::reassert_interval(state.reassert_secs),
        Some(StdDuration::from_secs(45))
    );
}

/// 🔴 **A PASS DOES NOT CONSUME THE ENGINE'S FADE STATE, AND A PASS WITH NO FRAME IN FLIGHT IS
/// NOT A TICK.**
///
/// `reassert` reconciles against the engine's CURRENT matrix — what the screen already holds —
/// rather than sampling the engine the way `tick` does. If it called `tick`, it would become a
/// second fade driver on a 300-second cadence: advancing the fade, consuming a transition, and
/// publishing fade BOUNDARIES at a rate nothing else publishes them at. The engine's own snapshot
/// is therefore compared across a pass, and must be untouched.
#[test]
fn a_reassert_does_not_advance_the_engine() {
    let (mut state, record) = state_with(two_outputs(), 0);
    drive_to_night_rest(&mut state, anchor_utc(), &record);

    let before = state.engine.snapshot();
    let _ = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(1)));
    let after = state.engine.snapshot();

    assert_eq!(
        before.current, after.current,
        "a re-assert reads the engine's current matrix; it never advances the fade"
    );
    assert_eq!(
        before.fade, after.fade,
        "🔴 the fade STATE must be identical across a pass — a pass that drove the fade would be a \
         second fade driver at a 300-second cadence"
    );
    assert_eq!(
        before.progress, after.progress,
        "nor may it advance the ramp"
    );
    // `shadow_dropped` is an honest `false` because the pass performs no hand-off. Asserted
    // because `TickOutcome`'s other field is exactly the kind of value a future edit would fill
    // in truthfully-looking-ly.
    let out = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(2)));
    assert!(
        !out.shadow_dropped,
        "a re-assert performs NO shadow hand-off, so it must not claim one"
    );
    assert_eq!(
        commit_count(&record),
        0,
        "and every pass here was a clean diff"
    );
}

/// The re-assert pass and the fade tick must go through the SAME commit path, or the tint could be
/// written two ways and the two could disagree. `commit_all` is the ONE named commit path in this
/// crate, and the observable is the write SET: a re-assert covers every live output, not the
/// resolved subset.
#[test]
fn a_reassert_commit_covers_every_live_output_not_just_the_selected_ones() {
    let record = Arc::new(Mutex::new(Record::default()));
    let backend = WitnessBackend::new(two_outputs(), Arc::clone(&record)).report_resets(1);
    let state = AppState::new(
        Engine::new(core_config()),
        Box::new(backend),
        fade_duration(),
    )
    .with_output_selection(SelectionSet {
        include: vec!["DP-1".to_string()],
        exclude: Vec::new(),
    });
    let mut state = state;
    drive_to_night_rest(&mut state, anchor_utc(), &record);

    let out = daemon::reassert(&mut state, sample(anchor_utc() + Duration::seconds(1)));
    assert_eq!(
        out.committed,
        Ok(2),
        "both outputs are in ONE commit, selected or not"
    );

    let commit = record.lock().expect("unpoisoned").commits[0].clone();
    assert_eq!(
        commit.writes.len(),
        2,
        "the commit is not narrowed to the selected set"
    );
    assert_eq!(commit.writes[0].0, 10);
    assert_eq!(commit.writes[1].0, 11);
    // And they carry DIFFERENT payloads: DP-1 is selected (warm) and HDMI-A-1 is the complement
    // (identity). A commit that wrote one payload to everything would be a different bug, and one
    // the count above cannot see.
    assert_ne!(
        commit.writes[0].1, commit.writes[1].1,
        "the selected output carries the frame and the complement carries IDENTITY"
    );
}

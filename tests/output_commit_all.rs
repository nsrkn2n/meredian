//! PHASE 6, plan 06-04 — OUTPUTS-7 / P-6, driven through `meredian::daemon`'s PUBLIC surface.
//!
//! # WHAT THIS FILE WITNESSES, AND WHAT IT CANNOT
//!
//! `06-CONTEXT.md` D7 and the roadmap's P-6 fix the two rules this file pins:
//!
//! 1. **Every commit enumerates all live outputs** — the write set is the adapter's live list
//!    read AT CALL TIME, never the previously-requested subset and never a cached snapshot of
//!    it. An output that appeared after the frame was built is written together with every
//!    other; an output that disappeared is written by nothing afterwards.
//! 2. **A hotplugged output receives the current frame immediately** (OUTPUTS-7) — the commit
//!    happens on the very tick that observes the topology change, with no wait for a fade
//!    boundary or the next state change, and it carries the matrix the screen currently holds.
//!
//! 🔴 **NOTHING HERE TINTS A PIXEL.** This host runs niri and advertises no colour-management
//! protocol, so the on-screen half of OUTPUTS-7 is a human-only item recorded in
//! `06-04-SUMMARY.md` (a real unplug/replug on a compositor that honours CTM). What is provable
//! offline is the WRITE RECORD: which outputs a commit covers, in what order, and with what
//! payload — observed synchronously on the tick that did the work, never via a timeout.
//!
//! # WHY A LOCAL `WitnessBackend` AND NOT `FakeBackend`
//!
//! `AppState` owns its backend as `Box<dyn CtmBackend>`, so once a `FakeBackend` is boxed there
//! is no way back to its concrete type — and a hotplug IS a change to the concrete topology.
//! `tests/output_selectors.rs` solves that by replacing the whole boxed backend; this file does
//! the same, with the commit RECORD kept OUTSIDE the backend (an `Arc<Mutex<Record>>` shared
//! with the test) so it survives the replacement. The `Arc<Mutex<_>>` is TEST SCAFFOLDING, not
//! `AppState` — the same shape `tests/daemon_lifecycle.rs`'s destroyer counter uses, and the
//! prohibition that test enforces is about the daemon's own state.
//!
//! ⚠️ `WitnessBackend::apply_selection` records the commit immediately (one `Commit` per
//! `apply_selection`), where `FakeBackend` defers until `flush`. That is not a contract
//! difference: the real adapter issues its single `commit` at the end of `apply_selection`, and
//! this file drives the production path (`daemon::tick`), which has no way to call `flush` on a
//! boxed backend.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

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
// The witness: a backend whose topology the test can change, and whose record survives it
// ---------------------------------------------------------------------------

/// One recorded commit: the ordered `(output registry name, payload)` pairs one `apply` wrote.
///
/// Ascending registry-name order BY CONSTRUCTION ([`WitnessBackend::apply`] walks its own
/// ascending list) exactly like `FakeBackend`'s record, so a test can index into it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Commit {
    writes: Vec<(u32, [i32; 9])>,
}

/// The commit record, shared between the test and whichever backend is currently boxed.
#[derive(Default)]
struct Record {
    commits: Vec<Commit>,
}

impl Record {
    fn count(&self) -> usize {
        self.commits.len()
    }

    fn last(&self) -> &Commit {
        self.commits
            .last()
            .expect("the test asserted a commit exists before reading one")
    }

    /// The payload of the most recent commit's first write — the "current frame" a test
    /// captured before a hotplug and compares the newcomer's payload against.
    fn last_payload(&self) -> [i32; 9] {
        self.last().writes[0].1
    }

    /// Every output registry name any commit after `from` has written.
    fn ids_written_since(&self, from: usize) -> Vec<u32> {
        self.commits[from..]
            .iter()
            .flat_map(|c| c.writes.iter().map(|(id, _)| *id))
            .collect()
    }
}

/// A `CtmBackend` that OWNS its output list (so `outputs()` can hand out a borrow) and pushes
/// one [`Commit`] into a record the test holds, on every `apply`.
struct WitnessBackend {
    outputs: Vec<OutputInfo>,
    record: Arc<Mutex<Record>>,
    events_tx: Sender<BackendEvent>,
    events_rx: Option<Receiver<BackendEvent>>,
}

impl WitnessBackend {
    fn new(outputs: Vec<OutputInfo>, record: Arc<Mutex<Record>>) -> Self {
        let (events_tx, events_rx) = channel();
        Self {
            outputs,
            record,
            events_tx,
            events_rx: Some(events_rx),
        }
    }
}

impl CtmBackend for WitnessBackend {
    fn probe(&mut self) -> ProbeResult {
        ProbeResult::Present
    }

    fn outputs(&self) -> &[OutputInfo] {
        &self.outputs
    }

    /// BACKEND-6's contract + 06-06 / OUTPUTS-1's seam, honoured exactly as the real adapter
    /// honours it: refuse a gamma-encoded frame (P-11), then write EVERY live output, ascending,
    /// with the frame's payload for the selected outputs and IDENTITY for the complement.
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

    /// The named all-selected case: every live output receives the frame's payload.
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
        // P-5: never a claim of success without a compositor observation.
        false
    }
}

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

/// The fade length in `core_config()` below, so `drive_to_night_rest`'s arithmetic cannot drift.
const FADE_SECS: i64 = 1800;

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

/// 2026-10-05T22:00:00Z — 18:00 local, the manual schedule's `on` boundary. The same timeline
/// `tests/daemon_lifecycle.rs` uses, so a failure here reads against the same clock.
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

/// One live output. `mirror_of` carries the clone GROUP id — the same value on every member of
/// the group, root included, exactly as 06-03's `OutputInfo` documents.
fn output(registry_name: u32, name: &str, mirror_of: Option<&str>) -> OutputInfo {
    OutputInfo {
        registry_name,
        bound_version: 4,
        output_name: name.to_string(),
        description: format!("{name} test display"),
        selector_quality: SelectorQuality::Stable,
        mirror_of: mirror_of.map(|g| g.to_string()),
    }
}

fn two_outputs() -> Vec<OutputInfo> {
    vec![output(10, "DP-1", None), output(11, "HDMI-A-1", None)]
}

/// The mirrored trio: `DP-2` shares `DP-1`'s CRTC, so both carry the group id `"DP-1"`.
fn mirrored_trio() -> Vec<OutputInfo> {
    vec![
        output(10, "DP-1", Some("DP-1")),
        output(11, "HDMI-A-1", None),
        output(12, "DP-2", Some("DP-1")),
    ]
}

fn selection(include: &[&str], exclude: &[&str]) -> SelectionSet {
    SelectionSet {
        include: include.iter().map(|s| (*s).to_string()).collect(),
        exclude: exclude.iter().map(|s| (*s).to_string()).collect(),
    }
}

/// An `AppState` whose backend records into a record this test keeps.
fn state_with(outputs: Vec<OutputInfo>, selection: SelectionSet) -> (AppState, Arc<Mutex<Record>>) {
    let record = Arc::new(Mutex::new(Record::default()));
    let backend = WitnessBackend::new(outputs, Arc::clone(&record));
    let state = AppState::new(
        Engine::new(core_config()),
        Box::new(backend),
        fade_duration(),
    )
    .with_output_selection(selection);
    (state, record)
}

/// Replace the boxed backend WHOLESALE — the only route a `Box<dyn CtmBackend>` leaves open.
///
/// This is how a hotplug and an unplug are expressed: `AppState::backend` is `pub` by design
/// ("`pub` lets the tests construct and inspect it without a constructor that exists only for
/// testing"), and the record rides along, so the history spans the replacement.
fn rewire(state: &mut AppState, outputs: Vec<OutputInfo>, record: &Arc<Mutex<Record>>) {
    state.backend = Box::new(WitnessBackend::new(outputs, Arc::clone(record)));
}

/// Drive a state to RESTING AT NIGHT: the sequence is `tests/daemon_lifecycle.rs`'s, and the
/// resting point is its point — `Fade::poll` returns `None` at rest, so every later commit can
/// only come from something OTHER than a fade tick.
///
/// Ticks: at the anchor (`t = 0`, the identity frame), past the fade (`t = 1`, the warm
/// target), and once more at rest (nothing to publish) — which is the state a hotplug has to
/// be handled from, and the only one in which "immediate" is a real question.
fn drive_to_night_rest(state: &mut AppState, anchor: DateTime<Utc>) {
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
    let out = daemon::tick(state, sample(anchor + Duration::seconds(FADE_SECS + 1)));
    assert!(
        out.committed.is_ok(),
        "the warm target must commit: {out:?}"
    );
    let out = daemon::tick(state, sample(anchor + Duration::seconds(FADE_SECS + 2)));
    assert_eq!(
        out.committed.expect("no error expected"),
        0,
        "at rest the engine publishes nothing, so this tick commits nothing"
    );
}

/// The identity payload, as a literal, so a positive control can assert a payload is NOT it.
const IDENTITY_WIRE: [i32; 9] = [256, 0, 0, 0, 256, 0, 0, 0, 256];

/// A matrix that is **ASYMMETRIC**, non-diagonal and all-non-negative, with the exact s24.8
/// payload it encodes to.
///
/// ⚠️ The asymmetry is load-bearing and it is BACKEND-6's own fixture rule: a diagonal is
/// invariant under transposition, so a mirrored-pair "identical payloads" assertion built on a
/// diagonal cannot tell a correct write from a transposed one. `ASYMMETRIC_WIRE` is written as
/// literals (`0.10 * 256 = 25.6 -> 25`, `0.30 * 256 = 76.8 -> 76`, …), not recomputed.
const ASYMMETRIC: Mat3 = Mat3 {
    c: [1.0, 0.10, 0.20, 0.05, 0.90, 0.30, 0.15, 0.25, 0.80],
};
const ASYMMETRIC_WIRE: [i32; 9] = [256, 25, 51, 12, 230, 76, 38, 64, 204];

fn linear(matrix: Mat3) -> Frame {
    Frame {
        matrix,
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }
}

// ---------------------------------------------------------------------------
// OUTPUTS-7: the hotplugged output is framed by the very next commit
// ---------------------------------------------------------------------------

/// 🔴 **THE PLAN'S TASK-2 WITNESS (06-04), RESTATED BY 06-06: a new output appears mid-run, at
/// rest, and is WRITTEN within the same commit cycle — never left to the compositor's reset.**
///
/// The daemon is at Night, at rest: the engine publishes nothing (`Fade::poll` has no anchor to
/// publish from), so the ONLY reason a commit can appear on the hotplug tick is the topology
/// change itself. The control tick immediately before — same state, no hotplug — proves the
/// commit is caused by the new output, not by the tick happening at all.
///
/// ⚠️ 06-06 restated the payload assertions, and the restatement is the point: under the NARROW
/// selection `{DP-1}` the SELECTED output carries the current frame and the newcomer carries
/// IDENTITY — written, as the selection's complement. A newcomer receiving the CURRENT frame is
/// the ALL-selection case, witnessed by
/// `a_returning_monitor_is_framed_immediately_even_when_its_registry_name_is_reused`.
#[test]
fn a_hotplugged_output_is_framed_by_the_very_next_commit() {
    let anchor = anchor_utc();
    // A selection NARROWER than the live set, deliberately: the resolved set here is {DP-1}
    // only, and the newcomer is named by nobody — yet a commit must still cover it (P-6 writes
    // every live output, because Hyprland's `commit` RESETS any output it does not set).
    let (mut state, record) = state_with(two_outputs(), selection(&["DP-1"], &[]));
    drive_to_night_rest(&mut state, anchor);

    let at_rest = { record.lock().expect("unpoisoned").count() };
    let warm = { record.lock().expect("unpoisoned").last_payload() };
    assert_ne!(
        warm, IDENTITY_WIRE,
        "positive control: at night the current frame is the warm target, not identity — a \
         newcomer 'receiving identity' must not be able to pass this test"
    );

    // CONTROL: one more tick with the SAME live set commits nothing.
    let out = daemon::tick(
        &mut state,
        sample(anchor + Duration::seconds(FADE_SECS + 3)),
    );
    assert_eq!(out.committed.expect("no error"), 0);
    assert_eq!(
        record.lock().expect("unpoisoned").count(),
        at_rest,
        "at rest, with no topology change, a tick must commit nothing — this is what makes the \
         hotplug commit below caused by the NEW OUTPUT rather than by the tick existing"
    );

    // THE HOTPLUG: DP-2 arrives, named by no selector, while nothing is moving.
    rewire(
        &mut state,
        vec![
            output(10, "DP-1", None),
            output(11, "HDMI-A-1", None),
            output(12, "DP-2", None),
        ],
        &record,
    );
    assert!(
        state.outputs_changed(),
        "precondition: the live set really did change"
    );

    let out = daemon::tick(
        &mut state,
        sample(anchor + Duration::seconds(FADE_SECS + 4)),
    );
    assert!(
        out.committed.is_ok(),
        "the hotplug tick must not error: {out:?}"
    );
    assert_eq!(
        out.committed.clone().expect("no error"),
        3,
        "and the daemon's own count for that commit is the LIVE output count — 3, not the \
         resolved subset's 1"
    );

    let record = record.lock().expect("unpoisoned");
    assert_eq!(
        record.count(),
        at_rest + 1,
        "the hotplug tick must produce EXACTLY ONE commit — `apply_selection` writes every live \
         output in one commit, and waiting for a later tick would fail this before it could pass"
    );
    let commit = record.last();
    assert_eq!(
        commit.writes.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        vec![10, 11, 12],
        "the commit enumerates ALL live outputs — the newcomer included"
    );
    assert_eq!(
        commit.writes[0],
        (10, warm),
        "the SELECTED output (DP-1) carries the CURRENT frame — the hotplug tick is what carried \
         it, and the selection is what keeps it the tint target"
    );
    assert_eq!(
        commit.writes[1],
        (11, IDENTITY_WIRE),
        "the unselected existing output (HDMI-A-1) carries IDENTITY, written inside the same commit"
    );
    assert_eq!(
        commit.writes[2],
        (12, IDENTITY_WIRE),
        "and the newcomer is WRITTEN — never omitted: omission is the compositor's reset, which \
         reaches the same pixels by a route P-6 forbids. The SELECTION, not the hotplug, is what \
         keeps it neutral here; under the all-selection \
         (`a_returning_monitor_...`) a newcomer receives the current frame."
    );
    assert!(
        !state
            .resolved_outputs
            .outputs
            .iter()
            .any(|o| o.registry_name == 12),
        "the newcomer was named by nobody, so the RESOLVED SET does not contain it — it is \
         written IDENTITY as the selection's complement: {:?}",
        state.resolved_outputs.outputs
    );
}

/// A hotplug MID-FADE goes through the engine's own frame — **one** commit, all live outputs.
///
/// The witness is the commit COUNT: the engine has a frame every tick while fading, and a daemon
/// that ALSO committed on the topology change would double-write the newcomer (two commits for
/// one tick). Exactly one commit is what "the same commit cycle" means.
#[test]
fn a_hotplug_mid_fade_joins_the_engine_frame_without_a_second_commit() {
    let anchor = anchor_utc();
    let (mut state, record) = state_with(two_outputs(), selection(&[], &[]));
    state.engine.handle(Input::Startup(sample(anchor)));
    let generation = state.engine.snapshot().schedule.generation;
    state.engine.handle(Input::TransitionTimerFired {
        generation,
        observed: sample(anchor),
    });

    // Mid-fade (half the fade in): the engine is publishing frames.
    let mid = anchor + Duration::seconds(FADE_SECS / 2);
    let out = daemon::tick(&mut state, sample(mid));
    assert!(
        out.committed.expect("no error") > 0,
        "precondition: the fade is committing"
    );

    rewire(&mut state, mirrored_trio(), &record);
    let before = { record.lock().expect("unpoisoned").count() };
    // ⚠️ 30 s, not "a tick or two", and the arithmetic is why: a frame changes a payload only
    // when a coefficient crosses an s24.8 bucket edge (1/256 ≈ 0.0039). Green moves ≈ 0.34 over
    // the fade, ≈ 0.00028 per second at the smoothstep's midpoint, so 50 ms is BELOW one LSB —
    // the reconciler would correctly skip the commit and this test would fail on correct code.
    let out = daemon::tick(&mut state, sample(mid + Duration::seconds(30)));
    assert!(out.committed.is_ok(), "{out:?}");
    assert_eq!(
        out.committed.clone().expect("no error"),
        3,
        "the engine's frame is committed to ALL live outputs at once — the newcomer included"
    );

    let recorded = record.lock().expect("unpoisoned");
    assert_eq!(
        recorded.count(),
        before + 1,
        "a hotplug mid-fade is ONE commit — the engine's frame, which the enumeration extends to \
         the newcomer; a second commit for the same tick would be a double write"
    );
    assert_eq!(
        recorded.last().writes.len(),
        3,
        "and it covers all three live outputs"
    );
}

// ---------------------------------------------------------------------------
// P-6: the per-frame COUNT, including the mirrored pair, on ONE commit
// ---------------------------------------------------------------------------

/// 🔴 **THE PLAN'S COUNT ASSERTION (06-04), RESTATED BY 06-06 AS A PER-OUTPUT PAYLOAD WITNESS:
/// ONE commit writes EXACTLY ONE PAYLOAD PER LIVE OUTPUT — each output's OWN payload, mirrored
/// pair included — and the count is the LIVE count, never the resolved subset's.**
///
/// The selection names only `DP-1`, which clone-expands to `{DP-1, DP-2}` (06-03), so the
/// resolved set is 2 outputs and the live set is 3. A commit that wrote the resolved subset
/// would record 2 writes and leave `HDMI-A-1` to the compositor's reset-to-identity — which is
/// the bug this count exists to catch. And the payloads are the SELECTION's: the pair carries
/// the frame's tint, the complement carries identity, written in the same commit.
#[test]
fn one_commit_writes_one_payload_per_live_output_including_the_mirrored_pair() {
    let (mut state, record) = state_with(mirrored_trio(), selection(&["DP-1"], &[]));

    // The fixture expresses what it claims: DP-1 and DP-2 share the group, and the selection is
    // clone-complete over them — 2 resolved of 3 live.
    let resolved: Vec<u32> = state
        .resolved_outputs
        .outputs
        .iter()
        .map(|o| o.registry_name)
        .collect();
    assert_eq!(
        resolved,
        vec![10, 12],
        "DP-1's request pulls DP-2 in by clone group"
    );
    assert_eq!(
        state.resolved_outputs.clone_expanded,
        vec!["DP-2".to_string()]
    );

    // Two frames through the daemon's commit path, so the count is not a one-shot accident.
    let mut r = daemon::commit_all(&mut state, &linear(Mat3::IDENTITY)).expect("first frame");
    assert_eq!(r, 3, "the return value is the live output count");
    r = daemon::commit_all(&mut state, &linear(ASYMMETRIC)).expect("second frame");
    assert_eq!(r, 3);

    let record = record.lock().expect("unpoisoned");
    assert_eq!(record.count(), 2, "one commit per frame");
    for (i, commit) in record.commits.iter().enumerate() {
        assert_eq!(
            commit.writes.len(),
            3,
            "commit {i} must write 3 outputs — the LIVE count, not the resolved 2: {commit:?}"
        );
        assert_eq!(
            commit.writes.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![10, 11, 12],
            "ascending registry-name order, so a test can index it"
        );
    }

    // The mirrored pair received BYTE-IDENTICAL payloads, on the asymmetric frame — where
    // "identical" can tell a correct write from a transposed one. And the payloads are the
    // SELECTION's: the pair carries the tint, the complement carries identity.
    let second = &record.commits[1];
    assert_eq!(
        second.writes[0],
        (10, ASYMMETRIC_WIRE),
        "output 10 (DP-1, selected) carries the quantised frame"
    );
    assert_eq!(
        second.writes[2],
        (12, ASYMMETRIC_WIRE),
        "output 12 (DP-2, pulled in by clone group) carries it too — the pair is never half-tinted"
    );
    assert_eq!(
        second.writes[0].1, second.writes[2].1,
        "the mirrored pair MUST receive identical matrices — one CRTC, one picture"
    );
    assert_eq!(
        second.writes[1],
        (11, IDENTITY_WIRE),
        "the complement (HDMI-A-1) carries IDENTITY — written inside the same commit, never omitted"
    );

    // The fixture's own falsifiability: the transpose of ASYMMETRIC encodes DIFFERENTLY, so the
    // equality above is a fact about the write and not an artefact of a symmetric matrix.
    let transposed = Mat3 {
        c: [
            ASYMMETRIC.c[0],
            ASYMMETRIC.c[3],
            ASYMMETRIC.c[6],
            ASYMMETRIC.c[1],
            ASYMMETRIC.c[4],
            ASYMMETRIC.c[7],
            ASYMMETRIC.c[2],
            ASYMMETRIC.c[5],
            ASYMMETRIC.c[8],
        ],
    };
    assert_ne!(
        S24_8.encode(&ASYMMETRIC),
        S24_8.encode(&transposed),
        "if these were equal, the mirrored-pair assertion could not distinguish a transposed write"
    );
}

// ---------------------------------------------------------------------------
// 06-06 / OUTPUTS-1: the SELECTION decides each output's payload
// ---------------------------------------------------------------------------

/// 🔴 **06-06's NEW WITNESS: the SAME frame writes DIFFERENT payloads under a different
/// selection.**
///
/// `commit_all` derives the selected registry names from `AppState::resolved_outputs`, so the
/// SELECTION — not the frame — decides each output's payload. Two states over the same
/// mirrored-trio topology, the SAME `linear(ASYMMETRIC)` frame, and two selections that name
/// different outputs: the recorded payload for a given output must FLIP. It can only pass if
/// `resolved_outputs` reaches the write path — the exact gap 06-06 closes — and it has a
/// positive control built in (under each selection, SOME output carries the same frame's tint,
/// so a build that wrote nothing or wrote identity everywhere cannot pass either half).
#[test]
fn the_same_frame_writes_different_payloads_under_a_different_selection() {
    let frame = linear(ASYMMETRIC);

    // Selection A: DP-1 — clone-expands to {10, 12}, complement {11}.
    let (mut state_a, record_a) = state_with(mirrored_trio(), selection(&["DP-1"], &[]));
    assert_eq!(
        daemon::commit_all(&mut state_a, &frame).expect("commit A"),
        3
    );
    {
        let a = record_a.lock().expect("unpoisoned");
        assert_eq!(a.count(), 1, "one commit per commit_all call");
        assert_eq!(
            a.last().writes[0],
            (10, ASYMMETRIC_WIRE),
            "DP-1 carries the tint under A"
        );
        assert_eq!(
            a.last().writes[1],
            (11, IDENTITY_WIRE),
            "HDMI-A-1 is the complement under A"
        );
        assert_eq!(
            a.last().writes[2],
            (12, ASYMMETRIC_WIRE),
            "the clone group carries it too"
        );
    }

    // Selection B: HDMI-A-1 — {11}, complement {10, 12}. The SAME frame.
    let (mut state_b, record_b) = state_with(mirrored_trio(), selection(&["HDMI-A-1"], &[]));
    assert_eq!(
        daemon::commit_all(&mut state_b, &frame).expect("commit B"),
        3
    );
    let b = record_b.lock().expect("unpoisoned");
    assert_eq!(b.count(), 1, "one commit per commit_all call");
    assert_eq!(
        b.last().writes[1],
        (11, ASYMMETRIC_WIRE),
        "HDMI-A-1 carries the SAME frame's tint under B — the positive control: the frame did not change"
    );
    assert_eq!(
        b.last().writes[0],
        (10, IDENTITY_WIRE),
        "DP-1's payload FLIPS from tint to identity with the selection — the frame is identical"
    );
    assert_eq!(
        b.last().writes[2],
        (12, IDENTITY_WIRE),
        "and so does the clone group's: the selection, not the frame, decides"
    );
    // The same frame's payload, one output over — asserted directly, so the two halves are known
    // to have seen one matrix and not two.
    assert_eq!(b.last().writes[1].1, ASYMMETRIC_WIRE);
    assert_eq!(b.last().writes[1].1, S24_8.encode(&frame.matrix));
}

// ---------------------------------------------------------------------------
// Disappearance: a removed output leaves the enumeration for good
// ---------------------------------------------------------------------------

/// 🔴 **AN OUTPUT THAT DISAPPEARS IS DROPPED — and no later commit writes it.**
///
/// Three properties, in the order they can be observed:
///
/// 1. the re-resolution follows the SHRUNKEN list (the resolved set no longer holds the
///    removed member, and `outputs_snapshot` the daemon compares against is the new list);
/// 2. the same event drops the reconciler's per-output `applied` cache, so the removal tick
///    RE-ASSERTS the current frame to exactly the survivors — every live output carries the
///    current tint after a topology change (OUTPUTS-7), and the removed name is not among them;
/// 3. the next REAL frame (a user override fading the tint out) writes exactly the survivors:
///    the removed registry name appears in no commit after the removal.
#[test]
fn a_removed_output_leaves_the_enumeration_and_no_later_commit_writes_it() {
    let anchor = anchor_utc();
    let (mut state, record) = state_with(mirrored_trio(), selection(&["DP-1"], &[]));
    drive_to_night_rest(&mut state, anchor);
    let after_rest = { record.lock().expect("unpoisoned").count() };
    let warm = { record.lock().expect("unpoisoned").last_payload() };

    // The unplug: DP-2 (registry name 12) goes away.
    rewire(
        &mut state,
        vec![
            output(10, "DP-1", Some("DP-1")),
            output(11, "HDMI-A-1", None),
        ],
        &record,
    );
    let removed_at = anchor + Duration::seconds(FADE_SECS + 3);
    let out = daemon::tick(&mut state, sample(removed_at));
    assert!(out.committed.is_ok(), "{out:?}");

    {
        let resolved: Vec<u32> = state
            .resolved_outputs
            .outputs
            .iter()
            .map(|o| o.registry_name)
            .collect();
        assert_eq!(
            resolved,
            vec![10],
            "the resolved set now holds only the survivor"
        );
        assert_eq!(
            state.outputs_snapshot,
            vec![10, 11],
            "and the daemon's comparison list is the NEW live list"
        );
    }

    // The removal tick re-asserts the survivors (the `applied` cache was dropped on the same
    // event), and writes NOTHING to the removed output.
    {
        let record = record.lock().expect("unpoisoned");
        assert_eq!(
            record.count(),
            after_rest + 1,
            "the topology change must re-assert the current frame to the live outputs"
        );
        assert_eq!(
            record
                .last()
                .writes
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![10, 11],
            "and exactly the survivors — the removed registry name is not written"
        );
        assert_eq!(
            record.last().writes[0].1,
            warm,
            "with the CURRENT frame, unchanged: a topology change re-asserts, it does not retint"
        );
    }

    // Force a real frame AFTER the removal — a user override fading the tint out — and check
    // what the commit covers. (`CoreMsg::SetOverride` is the production path for `meredian
    // off`; driving it through `handle_core_msg` is the same one the loop takes.)
    let (reply_tx, _reply_rx) = channel();
    daemon::handle_core_msg(
        &mut state,
        daemon::CoreMsg::SetOverride {
            verb: meredian::control::Verb::Off,
            arg: None,
            observed: sample(removed_at),
            reply: reply_tx,
        },
    );
    let out = daemon::tick(&mut state, sample(removed_at + Duration::seconds(900)));
    assert!(out.committed.is_ok(), "{out:?}");

    let record = record.lock().expect("unpoisoned");
    assert!(
        record.count() > after_rest + 1,
        "the fading override must commit something"
    );
    assert_eq!(
        record
            .last()
            .writes
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        vec![10, 11],
        "the later frame writes exactly the survivors"
    );
    assert_eq!(
        record.last().writes.len(),
        2,
        "one payload per live output, and no third"
    );
    assert!(
        !record.ids_written_since(after_rest).contains(&12),
        "registry name 12 must appear in NO commit after the removal: {:?}",
        record.ids_written_since(after_rest)
    );
}

// ---------------------------------------------------------------------------
// Return: a monitor that comes back is NEW, never a stale entry with the old CTM
// ---------------------------------------------------------------------------

/// 🔴 **THE PLAN'S TRUTH-3 WITNESS: a monitor that returns — here with its registry name REUSED,
/// the nasty case — is treated as new and framed immediately.**
///
/// `Reconciler::applied` is keyed by registry name, and a monitor that unplugs and plugs back in
/// can be handed the SAME `wl_registry` global name. Without the topology change dropping that
/// cache, the returning monitor would diff as "already applied" against its predecessor's
/// payload and the commit would SKIP it — the monitor comes back neutral, which is the exact
/// failure OUTPUTS-7 exists to prevent. The reuse is the point: registry name 12 is applied,
/// removed, and then applied-to again under the same name, so a surviving `applied[12]` entry
/// would be exactly the stale state the mutation below dies on.
#[test]
fn a_returning_monitor_is_framed_immediately_even_when_its_registry_name_is_reused() {
    let anchor = anchor_utc();
    let (mut state, record) = state_with(
        vec![
            output(10, "DP-1", None),
            output(11, "HDMI-A-1", None),
            output(12, "DP-2", None),
        ],
        selection(&[], &[]),
    );
    drive_to_night_rest(&mut state, anchor);
    let warm = { record.lock().expect("unpoisoned").last_payload() };
    assert_ne!(
        warm, IDENTITY_WIRE,
        "positive control: the current frame is the warm target"
    );

    // Unplug DP-2 — registry name 12 goes away having been APPLIED, which is what makes its
    // entry stale when the name comes back.
    rewire(&mut state, two_outputs(), &record);
    let removed_at = anchor + Duration::seconds(FADE_SECS + 3);
    let out = daemon::tick(&mut state, sample(removed_at));
    assert!(out.committed.is_ok(), "{out:?}");

    // ...and plug it back in under the SAME registry name 12.
    rewire(
        &mut state,
        vec![
            output(10, "DP-1", None),
            output(11, "HDMI-A-1", None),
            output(12, "DP-2", None),
        ],
        &record,
    );
    let before = { record.lock().expect("unpoisoned").count() };
    let out = daemon::tick(&mut state, sample(removed_at + Duration::seconds(1)));
    assert!(out.committed.is_ok(), "{out:?}");
    assert_eq!(
        out.committed.clone().expect("no error"),
        3,
        "all three live outputs are written"
    );

    let record = record.lock().expect("unpoisoned");
    assert_eq!(
        record.count(),
        before + 1,
        "the returning monitor MUST be framed by the very next commit — a skipped commit here is \
         the stale-entry bug: `applied[12]` from its predecessor made the diff say 'already \
         applied'"
    );
    assert_eq!(
        record
            .last()
            .writes
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        vec![10, 11, 12],
        "the re-added registry name is in the commit"
    );
    assert_eq!(
        record.last().writes[2],
        (12, warm),
        "and it carries the CURRENT frame, not its predecessor's stale value and not identity"
    );
}

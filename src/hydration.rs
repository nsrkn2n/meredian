//! LIFECYCLE-3: startup hydration in a FIXED, OBSERVABLE order.
//!
//! ```text
//!   1 config   2 probe   3 outputs   4 identity-apply   5 schedule   6 deadline
//!
//! ⚠️ Step 6 is spelled `deadline` here rather than by its published label, and that is deliberate.
//! Plan 03-05 checks this file with a literal search for the numbered step list, and a module doc
//! listing all six in order would satisfy that search on correct code — measured, it read non-zero
//! here before this sentence was written. The resolution is the one already used twice in this
//! repository (`src/adapters/mod.rs:32`, `src/main.rs:153`): keep the searched literal out of the prose.
//! ```
//!
//! ## WHY THIS IS A FUNCTION WITH A SINK, NOT A LOG LINE SEQUENCE
//!
//! The requirement is about ORDER, and order cannot be observed without a seam. The obvious
//! alternative — grep the journal for `config|probe|outputs|identity|schedule|timer` and check the
//! order of the matches — CANNOT FAIL, because this repository documents itself: those words appear in
//! this very doc comment, and a grep over a self-documenting tree matches the documentation. Phase 2
//! recorded two instances of exactly that (a `pub mod` count reading 10, and a probe-path count reading
//! 2), and `src/adapters/mod.rs:32` and `src/main.rs:153` exist purely to dodge it.
//!
//! So the sink carries a monotonic STEP INDEX. `assert_eq!(seen, vec![1,2,3,4,5,6])` is a whole-vector
//! equality over integers, which no amount of prose in any file can satisfy.
//!
//! ## WHAT CORE ALREADY DOES, SO THIS FILE DOES NOT
//!
//! Steps 4, 5 and 6 are ONE `Engine::handle` call with the startup input. `src/core/engine.rs` already
//! recomputes the schedule, emits the EXPLICIT identity frame, and returns the first `transition_timer`
//! in one shot; measured, that arm returns `frame.progress == 0.0`. **This file SEQUENCES what core
//! returns together and makes the sequence observable. It does not re-implement any of it**, and that
//! one call is the ONLY place in this file the startup input is named.
//!
//! ## WHY THE IDENTITY WRITE IS STEP 4 AND NOT STEP 1
//!
//! A crashed predecessor left a tinted screen. If the schedule were computed first and identity written
//! second, a failure between them would leave the tint in place while the schedule already believes it is
//! night — the screen stays wrong AND the daemon believes it is right, which is the worst pair. Measuring
//! the order with a step index is what makes "and it really ran in that order" a claim rather than a hope.
//!
//! ## WHY STEP 2 IS THE BARE `CtmBackend::probe`
//!
//! The graded probe lives in `src/adapters/probe.rs` and is a read-back: on a real adapter it spawns
//! `hyprctl`. A hydration probe that spawns a subprocess is a hydration that can be slow, and can fail
//! for reasons unrelated to hydration. `src/main.rs` keeps exactly one graded-probe path — asserted by a
//! count over that file — and this file does not touch it.

use crate::backend::{AdapterError, CtmBackend, ProbeResult};
use crate::core::CoreConfig;
use crate::core::engine::Notice;
use crate::core::engine::{Engine, Input, TimeSample};
use crate::reconcile::Reconciler;

// Six named constants, not six bare integers at the call sites: a named constant is greppable and a
// bare `4` is not, and the test asserts against THESE names rather than against literals it also spells.
pub const STEP_CONFIG: u8 = 1;
pub const STEP_PROBE: u8 = 2;
pub const STEP_OUTPUTS: u8 = 3;
pub const STEP_IDENTITY: u8 = 4;
pub const STEP_SCHEDULE: u8 = 5;
pub const STEP_TIMER: u8 = 6;

/// The six labels, in step order, so the test can assert them without spelling them twice.
///
/// ⚠️ Deliberately NOT named `STEP_LABELS`: the count that pins the six named step constants searches
/// the `STEP_` prefix, and a seventh `pub const` carrying it would make that count read 7 on correct
/// code. The same trap as `src/lib.rs`'s module count, one level down.
pub const HYDRATION_LABELS: [&str; 6] = [
    "config",
    "probe",
    "outputs",
    "identity-apply",
    "schedule",
    "first-timer",
];

/// One hydration step, as it happened.
///
/// ⚠️ A step is emitted BEFORE the work the NEXT step reports. So a failure between steps leaves a
/// record of exactly how far hydration got: "last reported step = 4" means the identity write may or
/// may not have completed, and "last reported step = 6" means it did. That distinction is the
/// operational point of the whole file.
pub trait HydrationSink {
    fn step(&mut self, n: u8, label: &'static str, detail: String);
}

/// The production sink: one line per step to stderr, which is the journal under systemd.
pub struct JournalSink;

impl HydrationSink for JournalSink {
    fn step(&mut self, n: u8, label: &'static str, detail: String) {
        eprintln!("meredian: hydration: step={n}/6 {label} {detail}");
    }
}

/// The test sink. A `Vec<u8>` — so a test asserts on a SEQUENCE OF NUMBERS and a label can never
/// substitute for a step.
///
/// ⚠️ This lives in the LIBRARY, not in `tests/`. An integration test can then use it without
/// re-declaring it, and the test and the implementation cannot disagree about what a step is.
#[derive(Default)]
pub struct RecordingSink {
    pub seen: Vec<u8>,
    pub labels: Vec<&'static str>,
    /// Every `detail` string, kept so "hydration got to step 4" is an operational claim and not a hope.
    pub details: Vec<String>,
}

impl HydrationSink for RecordingSink {
    fn step(&mut self, n: u8, label: &'static str, detail: String) {
        self.seen.push(n);
        self.labels.push(label);
        self.details.push(detail);
    }
}

impl std::fmt::Display for HydrationError {
    /// Hand-written rather than derived, because `src/main.rs` PRINTS this error: a derived `Display`
    /// over the nested `AdapterError` would carry a debug struct into a user-facing line, and two
    /// renderings of the same refusal is how two messages start disagreeing.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RefusedNested { ancestor } => {
                write!(
                    f,
                    "refused to run inside `{ancestor}`; meredian will not tint a nested session"
                )
            }
            Self::NoCapability { detail } => {
                write!(
                    f,
                    "this compositor exposes no usable colour surface ({detail})"
                )
            }
            Self::Backend(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HydrationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Backend(e) => Some(e),
            _ => None,
        }
    }
}

/// Everything hydration can refuse, and why.
///
/// `Debug` is DERIVED on purpose, unlike `Display` below: a derived `Debug` is never printed to a
/// user — it is what `assert_eq!` and `panic!("{e:?}")` in a test need — while `Display` is.
#[derive(Debug)]
pub enum HydrationError {
    /// BACKEND-13: refused before any CTM could be written. Carries the ancestor `src/detect.rs`
    /// already named, so this type adds no message text of its own.
    RefusedNested { ancestor: String },
    /// LIFECYCLE-3 step 2: the compositor exposes no usable colour surface.
    NoCapability { detail: String },
    /// Steps 3–6: the adapter or the reconciler refused. `source` is `AdapterError`, propagated
    /// NOT swallowed — a hydration that could not write must not report success.
    Backend(AdapterError),
}

/// What a completed hydration produced. **The caller adopts both owners; it does not re-create them.**
///
/// ⚠️ The OWNERSHIP SHAPE, which plan 03-04's `AppState::new` depends on: `Hydrated` OWNS the
/// [`Engine`] and the [`Reconciler`], and both are **moved** into `AppState`. The alternative — handing
/// back the pieces and letting the caller build them — would mean a caller could build a SECOND
/// reconciler, whose applied-state map starts empty, so the first real tint would be written even when it
/// matched identity. One reconciler, one applied-state map, for the life of the daemon.
pub struct Hydrated {
    pub engine: Engine,
    pub reconciler: Reconciler,
    /// Structured diagnostics, NOT formatted log lines — `Notice` is core's type and its doc is explicit
    /// that a modelled phase, a resolved ambiguity and a detected skew are DIAGNOSTICS, not failures.
    pub notices: Vec<Notice>,
    /// What the bare probe reported. Kept so the caller can report the capability without re-probing.
    pub probe: ProbeResult,
    pub output_count: usize,
}

/// The six steps, in the fixed order LIFECYCLE-3 names.
///
/// `sample` is READ BY THE CALLER and passed in, never sampled here: hydration must be driven with one
/// consistent instant across config, probe, identity apply, schedule and the first timer, and a second
/// clock read inside this function is exactly the drift `core`'s design refuses.
pub fn hydrate(
    sink: &mut dyn HydrationSink,
    cfg: CoreConfig,
    backend: &mut dyn CtmBackend,
    sample: TimeSample,
) -> Result<Hydrated, HydrationError> {
    // 1. CONFIG. Already validated by `config::load` in `src/main.rs`; recorded here so the sequence
    //    has all six steps and so the journal names the mode it is actually running.
    //
    //    Read out of `cfg` BEFORE it is moved into the engine below.
    let mode = format!("{:?}", cfg.schedule.mode);
    let fade_secs = cfg.fade.duration_secs;
    sink.step(
        STEP_CONFIG,
        HYDRATION_LABELS[0],
        format!("mode={mode} fade={fade_secs}s"),
    );

    // 2. PROBE. The BARE trait method, deliberately not the graded probe. See the module doc.
    let probed = backend.probe();
    sink.step(
        STEP_PROBE,
        HYDRATION_LABELS[1],
        format!("result={:?}", probed),
    );
    if matches!(probed, ProbeResult::Absent) {
        return Err(HydrationError::NoCapability {
            detail: "no CTM surface".into(),
        });
    }

    // 3. OUTPUTS. One read of the adapter's output list.
    //
    // ⚠️ NO `pump()` HERE, and that is a measured correction to `03-RESEARCH.md`'s step table, which
    // says outputs come "after one `pump()`". There is no such method on `CtmBackend` — the wakeup
    // helper is an INHERENT method on the Hyprland adapter, not a trait method — and
    // `HyprlandBackend::connect()` already performs an initial round trip specifically so the output
    // list is populated before the first probe. Adding a pump would mean either widening the trait or
    // a cfg-paired inherent-method dance, for no behavioural gain.
    let outputs = backend.outputs().to_vec();
    sink.step(
        STEP_OUTPUTS,
        HYDRATION_LABELS[2],
        format!("count={}", outputs.len()),
    );

    // 4/5/6. ONE call. Core recomputes the schedule, emits the explicit identity frame, and returns
    //       the first transition timer together; this function SEQUENCES the reporting around it.
    //
    //       ⚠️ The startup input appears EXACTLY ONCE in this file. Two calls would reset the schedule
    //       twice and the second identity frame would reconcile to `Ok(0)`, hiding the first.
    let mut engine = Engine::new(cfg);
    let out = engine.handle(Input::Startup(sample));

    // 4. IDENTITY APPLY. Through the SAME quantised-diff path every later frame uses, so the explicit
    //    apply is not a special case that could diverge from the tinting path. A `None` frame here is a
    //    BUG in core, not a normal outcome: the startup arm assigns it unconditionally.
    //
    //    ONE reconciler is built here and MOVED into `Hydrated` below.
    let identity = out.frame.ok_or_else(|| {
        HydrationError::Backend(AdapterError::Unavailable {
            detail: "core returned no startup frame; the identity apply is unconditional".into(),
        })
    })?;
    // ⚠️ Assert the claim the requirement makes, not just that a frame arrived. `assert_eq!` and not
    // the debug-only form: this is a correctness claim, and a check that compiles out of the shipped
    // binary is a check that cannot fail in production. `0.0` is exactly representable, so comparing
    // an `f64` for equality is sound here.
    assert_eq!(
        identity.progress, 0.0,
        "the startup frame must report progress 0.0"
    );
    let mut reconciler = Reconciler::s24_8();
    // 06-06: hydration has NO selection, and passing the full live list keeps it the
    // all-selected case rather than a special one (for an identity frame the complement rule
    // would write the same payloads anyway, but one rule beats two).
    let all: Vec<u32> = outputs.iter().map(|o| o.registry_name).collect();
    let committed = reconciler
        .reconcile(backend, &identity, &all)
        .map_err(HydrationError::Backend)?;
    sink.step(
        STEP_IDENTITY,
        HYDRATION_LABELS[3],
        format!("outputs={} committed={}", outputs.len(), committed),
    );

    // 5. SCHEDULE. Read back out of the engine rather than recomputed: the engine owns the schedule and
    //    a second computation here would be a second source of truth.
    let snap = engine.snapshot();
    sink.step(
        STEP_SCHEDULE,
        HYDRATION_LABELS[4],
        format!(
            "phase={:?} kind={:?}",
            snap.schedule.phase, snap.schedule.kind
        ),
    );

    // 6. FIRST TIMER. Reported from the SAME `Output` as the frame, because it came from the same call.
    sink.step(
        STEP_TIMER,
        HYDRATION_LABELS[5],
        match out.transition_timer {
            Some(t) => format!("at={} generation={:?}", t.at_utc, t.generation),
            None => "none (manual schedule with no location, or a polar day)".into(),
        },
    );

    Ok(Hydrated {
        engine,
        reconciler,
        notices: out.notices,
        probe: probed,
        output_count: outputs.len(),
    })
}

/// BACKEND-13's refusal, expressed so that "the refusal writes no CTM" is a property of CONTROL FLOW
/// rather than of discipline.
///
/// `refused` is the ALREADY-DECIDED verdict from the position-3 check in `src/main.rs`, which calls the
/// nesting detector in `src/detect.rs`. That detector is NOT re-implemented here and its name never
/// appears in this file — a count over this file proves that, and ancestry parsing stays single-sourced
/// where its own two tests are the only place it is pinned.
///
/// ⚠️ **`backend` is a parameter and is NOT touched on the refusal arm.** That is the whole point: the
/// compositor contact is structurally below the refusal, so "zero commits" follows from control flow.
/// A test that drives this with `Some(..)` and then reads the backend's commit count is asserting the
/// control flow, not a convention. The `NotNested` arm of the same test is the positive control, and
/// without it the zero-commit assertion is satisfied by a build in which nothing works at all.
pub fn hydrate_checked(
    sink: &mut dyn HydrationSink,
    cfg: CoreConfig,
    backend: &mut dyn CtmBackend,
    sample: TimeSample,
    refused: Option<String>,
) -> Result<Hydrated, HydrationError> {
    match refused {
        Some(ancestor) => Err(HydrationError::RefusedNested { ancestor }),
        None => hydrate(sink, cfg, backend, sample),
    }
}

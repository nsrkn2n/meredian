//! LIFECYCLE-4's PRODUCTION path — audit F3's closure, witnessed through the constructor the
//! daemon actually uses.
//!
//! # WHY THIS FILE EXISTS BESIDE `tests/daemon_lifecycle.rs`
//!
//! `daemon_lifecycle.rs` proves the shutdown PATH with `AppState::with_destroyer` — a closure the
//! test itself supplies. That seam was the whole story while `CtmBackend` had no destroy method:
//! `src/main.rs`'s `run_loop` holds a `Box<dyn CtmBackend>` and could not supply a destroyer, so
//! `AppState::destroyer` stayed `None` in production and the daemon's own shutdown never restored
//! the screen (audit F3: `shutdown resets 0`). 10-01 closed that: the trait carries
//! `destroy_ctm_manager`, and `AppState::new` — the constructor `run_loop` calls — defaults the
//! destroyer to the forwarder.
//!
//! These witnesses drive `AppState::new` and NEVER `with_destroyer`, so the production wiring and
//! the tested path are the same constructor. This file deliberately does not re-implement
//! `daemon_lifecycle.rs`'s seam tests; its subject is the DEFAULT.
//!
//! # ⚠️ WHAT THIS FILE DOES NOT PROVE
//!
//! `AppState::new` is drivable here, but `run_loop` is not: it builds a real adapter before
//! hydrating, and this host's niri advertises no CTM protocol. So the last link — that
//! `src/main.rs`'s `run_loop` calls this constructor — is a SOURCE-SHAPE witness (test 3,
//! labelled as one), in the shape `tests/notify_cli.rs` uses to pin the `seed_shadow` call site.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

use chrono::Duration;

use meredian::adapters::fake::FakeBackend;
use meredian::backend::{AdapterError, BackendEvent, CtmBackend, OutputInfo, ProbeResult};
use meredian::core::engine::{Engine, Frame};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::AppState;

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

// ---------------------------------------------------------------------------
// The witness backend: the trait method made observable, through the DEFAULT
// ---------------------------------------------------------------------------

/// A `FakeBackend` that COUNTS `destroy_ctm_manager` calls and reports `true`.
///
/// ⚠️ The shape is `tests/daemon_lifecycle.rs`'s `RecordingBackend`, re-implemented rather than
/// shared — two integration files are two crates. The counter is an `AtomicUsize` because it must
/// be readable AFTER the backend is boxed into `AppState`, and this is single-consumer test
/// scaffolding, not `AppState`.
struct WitnessBackend {
    inner: FakeBackend,
    destroys: Arc<AtomicUsize>,
    events_rx: Receiver<BackendEvent>,
}

impl WitnessBackend {
    fn new(inner: FakeBackend) -> Self {
        let mut inner = inner;
        // The inner backend owns its own receiver; this one is drained and dropped so `events()`
        // can hand out a live `Receiver` exactly once, as the trait requires.
        let _ = inner.events();
        let (tx, rx) = channel();
        let _ = tx;
        WitnessBackend {
            inner,
            destroys: Arc::new(AtomicUsize::new(0)),
            events_rx: rx,
        }
    }
}

impl CtmBackend for WitnessBackend {
    fn probe(&mut self) -> ProbeResult {
        self.inner.probe()
    }
    fn outputs(&self) -> &[OutputInfo] {
        self.inner.outputs()
    }
    /// Both write methods delegate to the inner fake, so this wrapper cannot change the semantics
    /// it stands in front of.
    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError> {
        self.inner.apply_selection(frame, selected)
    }
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        self.inner.apply(frame)
    }
    fn events(&mut self) -> Receiver<BackendEvent> {
        // `Receiver` is not `Clone`, which is why the trait takes `&mut self`; this wrapper holds
        // its own and hands it over once, which is what `FakeBackend` does too.
        let (_tx, rx) = channel();
        std::mem::replace(&mut self.events_rx, rx)
    }
    fn verify(&mut self, probe: &Frame) -> bool {
        self.inner.verify(probe)
    }
    /// The ONE override this file is about: count the call and report a real destroy.
    fn destroy_ctm_manager(&mut self) -> bool {
        self.destroys.fetch_add(1, Ordering::SeqCst);
        true
    }
}

// ---------------------------------------------------------------------------
// 1. The production constructor destroys the manager on shutdown
// ---------------------------------------------------------------------------

/// 🔴 **THE PRODUCTION PATH: `AppState::new` + `shutdown()` → the trait method runs, `resets == 1`.**
///
/// No `with_destroyer` anywhere: this is the default `run_loop` gets. The audit measured the
/// defect as `shutdown resets 0`; if this witness is green, F3 is closed at the level the audit
/// measured it.
#[test]
fn shutdown_destroys_through_the_trait_method() {
    let witness = WitnessBackend::new(FakeBackend::mirrored(&[("DP-1", None)]));
    let destroys = Arc::clone(&witness.destroys);
    let mut state = AppState::new(
        Engine::new(core_config()),
        Box::new(witness),
        fade_duration(),
    );

    assert_eq!(state.resets, 0, "nothing destroyed before shutdown");
    assert_eq!(destroys.load(Ordering::SeqCst), 0, "and the backend agrees");

    let code = state.shutdown();

    assert_eq!(
        destroys.load(Ordering::SeqCst),
        1,
        "the production constructor's forwarder must reach the backend's trait method EXACTLY once"
    );
    assert_eq!(
        state.resets, 1,
        "and the state's own count must agree — audit F3 measured `shutdown resets 0` as the defect"
    );
    assert_eq!(code, 0, "shutdown still reports success");
}

// ---------------------------------------------------------------------------
// 2. A backend with no manager honestly destroys nothing
// ---------------------------------------------------------------------------

/// 🔴 **THE DEFAULT `false` IS A REAL ANSWER, NOT A FAILURE.**
///
/// A plain `FakeBackend` inherits `destroy_ctm_manager`'s default: there is no manager to destroy.
/// The forwarder still runs (the destroyer IS installed), the trait method answers `false`, and
/// `resets` stays 0 — honestly, without an error. The rc stays 0 because "nothing to destroy" is
/// not a shutdown failure.
#[test]
fn a_backend_with_no_manager_honestly_destroys_nothing() {
    let mut state = AppState::new(
        Engine::new(core_config()),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        fade_duration(),
    );

    let code = state.shutdown();

    assert_eq!(
        state.resets, 0,
        "a manager-less backend must not claim a restore"
    );
    assert_eq!(
        code, 0,
        "and `false` from the trait is not a shutdown failure"
    );
    assert!(state.stopping, "the loop is still told to stop");
}

// ---------------------------------------------------------------------------
// 3. The production constructor is the one with the forwarder
// ---------------------------------------------------------------------------

/// 🔴 **SOURCE-SHAPE, LABELLED AS ONE: `AppState::new`'s body carries the forwarder, and
/// `src/main.rs` no longer claims the blocker is open.**
///
/// ⚠️ Why a source-shape witness: `run_loop` builds a real adapter before hydrating, so no test on
/// this host can drive it end to end — the same limit `tests/notify_cli.rs`'s `seed_shadow`
/// call-site witness records. The behavioural half is test 1; this pins the CALL SITE the way that
/// witness pins its own.
#[test]
fn the_production_constructor_supplies_a_destroyer() {
    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));

    let forwarder = "destroyer: Some(Box::new(|backend| backend.destroy_ctm_manager())),";
    let new_at = daemon_src
        .find("pub fn new(engine: Engine, backend: Box<dyn CtmBackend>")
        .expect("`AppState::new` must exist — it is the production constructor");
    let fwd_at = daemon_src.find(forwarder).expect(
        "`AppState::new` MUST default the destroyer to the trait forwarder — without it, \
         `shutdown resets 0` returns (audit F3)",
    );
    assert!(
        new_at < fwd_at,
        "the forwarder must sit AFTER `new`'s signature"
    );
    let next_fn = daemon_src[new_at + 1..]
        .find("\n    pub fn ")
        .map(|i| new_at + 1 + i)
        .expect("AppState has more methods after `new`");
    assert!(
        fwd_at < next_fn,
        "and INSIDE `new`'s body — a forwarder on some later method would leave the production \
         constructor empty-handed"
    );
    assert_eq!(
        daemon_src.matches(forwarder).count(),
        1,
        "the forwarder is installed EXACTLY ONCE — a second site would be a second wiring story"
    );

    // ⚠️ The needle is assembled at RUNTIME, because the repo's own rule is that a phrase written
    // literally in a witness can satisfy its own check.
    let stale = format!("stays `{}` in production", "None");
    let main_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    assert_eq!(
        main_src.matches(&stale).count(),
        0,
        "src/main.rs's recorded blocker (`{stale}`) must be corrected — the sentence became false \
         the moment the forwarder landed"
    );
    assert!(
        main_src.contains("destroy_ctm_manager"),
        "and main.rs must name where the wiring now lives"
    );
}

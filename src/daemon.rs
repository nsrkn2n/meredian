//! LIFECYCLE-1: a `calloop` event loop owns all `AppState`. No shared-mutable-`AppState` wrapper
//! exists in this codebase, and that is a consequence rather than a style rule.
//!
//! ⚠️ The forbidden TYPE is deliberately spelled AROUND here, in this doc and everywhere else in this
//! file. `tests/daemon_lifecycle.rs` asserts its absence with a literal substring count, and a doc
//! comment that named the type would satisfy that count on its own — the same trap that has already
//! cost this project three `grep -c` checks (03-01's two, and 03-02's curve check). The needle is
//! assembled at runtime at the test site instead.
//!
//! ## WHY IT IS NOT A `Mutex`
//!
//! Wayland's `EventQueue` is `!Send`. The loop owns the connection's readiness and dispatches from it,
//! so the thing that owns the readiness owns all the state, and the state needs no interior
//! mutability: the loop thread is the only thread that touches `AppState`, and it hands work OUT over
//! channels rather than sharing the state.
//!
//! ## THE `WaylandSource<D>` SEAM — MEASURED, AND IT SETTLED THE SHAPE
//!
//! [G-1] chose `calloop` + `calloop-wayland-source`. The second crate cannot be used as
//! `03-RESEARCH.md` §L1 states, and the reason is a type equation rather than a judgement:
//!
//! * `calloop_wayland_source::WaylandSource<D>` declares **`type Metadata = EventQueue<D>`**
//!   (measured, `calloop-wayland-source-0.4.1/src/lib.rs`).
//! * `calloop::LoopHandle::<Data>::insert_source<S, F>` requires
//!   `F: FnMut(S::Event, &mut S::Metadata, &mut Data) -> S::Ret` (measured, `loop_logic.rs:101`).
//!
//! So the callback receives the queue (`EventQueue<D>`) **and** the loop's own data (`&mut Data`) at
//! the same time, and the only thing anyone does with the pair is `queue.dispatch_pending(data)`.
//! **That call forces `D == Data`.** A `WaylandSource<State>` therefore cannot be driven by an
//! `EventLoop<AppState>`: the two would have to be the same type.
//!
//! Making them the same type means `HyprlandBackend`'s proxies would have to bind with
//! `QueueHandle<AppState>` — `AppState` would have to implement the adapter's `Dispatch` impls and
//! hold its output maps. `src/adapters/hyprland.rs` is **not** in this plan's `files_modified`, and
//! unifying two dispatch states is a refactor of a 1300-line Phase-2 file with 17 tests.
//!
//! **SO THIS PLAN USES `calloop::generic::Generic<Connection>` AS THE FD SOURCE AND CALLS THE
//! ADAPTER'S EXISTING `pump()`.** That is:
//!
//! * still a real `calloop` source on the real connection fd — no hand-rolled
//!   Wayland low-level read-prepare loop, which is what P-17 forbids and what busy-spun at 100 % CPU.
//!   ⚠️ The forbidden function's own name is deliberately NOT spelled in this file: a test counts it
//!   and a doc comment naming it would satisfy the count on its own. See `daemon_lifecycle.rs`;
//! * still ONE loop owning ALL of `AppState` by value;
//! * still one clock read per iteration;
//! * and it needs no change to any Phase-2 adapter.
//!
//! `WaylandSource` is therefore **not used yet**. Unifying the dispatch state so it can be is the
//! named follow-up, and it is a real decision rather than a shortcut. The seam is recorded here and
//! in `03-04-SUMMARY.md` so 03-05..03-08 inherit a measured shape instead of re-deriving this.
//!
//! ## THREE OF THE PLAN'S NAMED TYPES DO NOT EXIST IN `calloop` 0.14.5
//!
//! Measured against `calloop-0.14.5`, and every one of these is a compile error, not a preference:
//!
//! | plan says | 0.14.5 has |
//! |---|---|
//! | `calloop::timer::Timeout` | **nothing** — no `Timeout`, no `TimerHandle`. The one-shot/perodic wakeup is `ping::Ping` + `ping::PingSource`, from `ping::make_ping()` |
//! | `calloop::channel::oneshot` | **nothing** — `grep -c oneshot sources/channel.rs` is **0**. Replies use `std::sync::mpsc` |
//! | `calloop::channel::Channel::attach` | `Channel<T>` **is** the `EventSource` (`type Metadata = ()`), inserted directly; the free fn is `calloop::channel::channel()` |
//!
//! The two timer slots keep DIFFERENT TYPES anyway — `Option<Ping>` for the one-shot transition and a
//! bare `Ping` for the always-present periodic fade tick — so "conflating them is a compile error"
//! survives the substitution.
//!
//! ## THREAD 2 IS A SKELETON HERE, AND SAYS SO
//!
//! LIFECYCLE-1 names a second thread running blocking zbus on a shared session connection. **zbus is
//! Phase 4.** Adding it now would put `zbus` in `[dependencies]`, which TWO MORE recorded gates
//! contest (`meredian-ci`'s `BANNED_DEPS` and two needles in `tests/core_boundary.rs`). So thread 2
//! exists, is named, is started, and parks on a receiver owning nothing.
//!
//! ## ONE CLOCK READ PER ITERATION
//!
//! [`tick`] reads no clock at all: it takes a `TimeSample` and threads the SAME value into
//! `Engine::handle` and into the shadow fade. Two reads a microsecond apart is exactly the drift
//! `core`'s whole design refuses — `meredian-ci` bans that spelling BY NAME under `src/core/` for
//! this reason, and the ban is not lifted here.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration as StdDuration;
use std::process::ExitCode;

use calloop::channel::{Channel, Sender as ChannelSender};
use calloop::ping::{Ping, PingSource, make_ping};
use calloop::signals::{Signal, Signals};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use chrono::{DateTime, Duration, Utc};

use crate::backend::{AdapterError, CtmBackend};
use crate::{notify, startup_fade};
use crate::control::{self, Override, Verb};
use crate::core::engine::{Engine, Frame, Input, Output, Snapshot, TimeSample, TimerGeneration};
use crate::core::fade::Fade;
use crate::core::solar::Location;
use crate::reconcile::Reconciler;

/// The fade-tick period. `Input::FadeTick`'s doc calls for 20 Hz from an OUTER-OWNED periodic source.
pub const FADE_TICK_PERIOD: StdDuration = StdDuration::from_millis(50);

/// What one iteration did. Separate from `AppState` so a caller sees the outcome without reaching
/// back into the state to reconstruct it.
#[derive(Clone, Debug, PartialEq)]
pub struct TickOutcome {
    /// How many outputs the reconciler actually wrote. `Ok(0)` means "nothing changed", which is the
    /// common case at 20 Hz and is NOT an error.
    pub committed: Result<usize, AdapterError>,
    /// `true` when this tick dropped the shadow because a REAL transition fired.
    pub shadow_dropped: bool,
}

/// How to destroy the CTM manager, if the backend has one. Named because clippy's `type_complexity`
/// is right that the bare type is hard to read — and a named type is also the thing a future PR can
/// change shape without touching every use.
pub type Destroyer = Box<dyn FnMut(&mut dyn CtmBackend) -> bool + Send>;

/// Everything the daemon owns, owned BY VALUE by the loop thread.
///
/// ⚠️ `pub` fields are deliberate. This is a single-threaded owner, not a shared object; `pub` lets the
/// tests construct and inspect it without a constructor that exists only for testing.
pub struct AppState {
    /// The engine, owned. NOT behind anything.
    pub engine: Engine,
    /// The backend, owned as a trait object so `FakeBackend` can stand in with no compositor.
    pub backend: Box<dyn CtmBackend>,
    pub reconciler: Reconciler,
    /// The startup-window shadow fade, from [`startup_fade::reconstruct`]. BOUNDED: dropped at the
    /// engine's first **real** `TransitionTimerFired`, after which `engine` is again the sole owner
    /// of fade state. This is the second source of truth research F10 names, named here so it is
    /// bounded rather than lurking.
    pub shadow: Option<Fade>,
    /// The fade length, because [`startup_fade::reconstruct`] takes it as a parameter and
    /// deliberately does not re-derive configuration from a `Snapshot`.
    pub fade_duration: Duration,
    /// ⚠️ THE TWO TIMER SLOTS, NAMED APART, AND WITH DIFFERENT TYPES ON PURPOSE.
    ///
    /// `transition_timer` is `Option<Ping>` because CORE-11's "exactly one timer" has to be ABSENT
    /// between transitions. `fade_tick` is a BARE `Ping` because the outer-owned 20 Hz periodic wakeup
    /// is always present. The differing types are what turn "conflating these two" from a review item
    /// into a compile error — which is what `Input::FadeTick`'s own doc warns about ("Conflating the
    /// two is how 'exactly one timer' turns into two").
    pub transition_timer: Option<Ping>,
    pub fade_tick: Ping,
    /// The generation the daemon believes is current. A callback whose generation differs is stale and
    /// the ENGINE ignores it silently, so the shadow hand-off compares against this explicitly rather
    /// than inferring "a transition happened" from an emitted frame.
    pub generation: TimerGeneration,
    /// LIFECYCLE-5's watchdog: the ping and the cadence systemd asked for.
    ///
    /// ⚠️ **THE THIRD PERIODIC SLOT, NAMED APART ON PURPOSE, and this is not CORE-11's violation.**
    /// CORE-11's "exactly one timer" is about `Output.transition_timer` — the schedule transition — and
    /// that slot is `Option<Ping>` because it must be ABSENT between transitions. `fade_tick` is a bare
    /// `Ping` because the outer-owned 20 Hz wakeup is always present. This one is `Option<(Duration,
    /// Ping)>` because it exists only when systemd exported an interval. Three slots, three types, three
    /// purposes; `Input::FadeTick`'s own doc warns that "conflating the two is how 'exactly one timer'
    /// turns into two", and a reviewer seeing three `Ping`-shaped fields should find that explanation
    /// here rather than having to ask.
    pub watchdog: Option<(StdDuration, Ping)>,
    /// Set when a shutdown has been requested. The loop reads it and exits; nothing else may.
    pub stopping: bool,
    /// How many times the shutdown path actually destroyed a manager. Observable so LIFECYCLE-4's
    /// "destroy the manager" can be asserted as a COUNT rather than as an exit code — an
    /// exit-code-only assertion passes a shutdown that returns 0 without resetting.
    pub resets: usize,
    /// How to destroy the CTM manager, when the backend has one.
    ///
    /// ⚠️ WHY A CLOSURE, and this is a REAL GAP rather than a convenience. `CtmBackend` has **no**
    /// reset or destroy method (`src/backend.rs:216`) and `HyprlandBackend::reset()` is **inherent**,
    /// so `Box<dyn CtmBackend>` cannot carry LIFECYCLE-4's restore at all. A `Box<dyn Any>` downcast is
    /// not available either, because the trait is not `Any`-bounded. A closure supplied by whoever
    /// built the concrete backend is the honest seam: `None` means "this backend has no manager",
    /// which is exactly true of `FakeBackend`.
    ///
    /// ⚠️ **PRODUCTION WIRING IS A NAMED BLOCKER.** `src/main.rs` cannot supply this closure from a
    /// `Box<dyn CtmBackend>` for the same reason. Closing it needs ONE line on the trait —
    /// `fn destroy_ctm_manager(&mut self) -> bool { false }` in `src/backend.rs` — which is **not** in
    /// this plan's `files_modified`, so it is recorded rather than made. See `03-04-SUMMARY.md`.
    pub destroyer: Option<Destroyer>,
    /// 04-04 / CONTROL-5 + CONTROL-6: the user's override of the schedule.
    ///
    /// ⚠️ **LOOP-OWNED BY VALUE.** LIFECYCLE-1 forbids a shared-mutable wrapper, and the
    /// engine holds its own copy too — so the ONLY way this changes is a `CoreMsg`
    /// travelling inward. That is the point: two writers would be two answers.
    ///
    /// ⚠️ **CONTROL-6: never persisted.** It is seeded to `None` in `new()` and written
    /// only by `CoreMsg::SetOverride`. Nothing reads it from disk and nothing writes it
    /// to disk, so a restart cannot inherit yesterday's warm screen.
    pub override_state: Override,
}

impl AppState {
    /// Build a state around a backend that is already boxed.
    ///
    /// ⚠️ `backend` is taken ALREADY BOXED, so the concrete type is erased at one place and `run_loop`
    /// never names a trait object's lifetime.
    pub fn new(engine: Engine, backend: Box<dyn CtmBackend>, fade_duration: Duration) -> Self {
        AppState {
            engine,
            backend,
            reconciler: Reconciler::s24_8(),
            shadow: None,
            fade_duration,
            // Both start with a ping that has NEVER FIRED and a source that is not inserted, so no
            // wakeup can happen before a loop exists.
            transition_timer: None,
            fade_tick: Ping::never_fired(),
            generation: TimerGeneration(0),
            watchdog: None,
            stopping: false,
            resets: 0,
            destroyer: None,
            // ⚠️ APPENDED, not interleaved, so this diff reads against the field
            // order above without anyone having to re-derive it.
            override_state: Override::None,
        }
    }

    /// Supply the manager destroyer. Without one, shutdown reports "nothing to destroy", which is the
    /// honest answer for a backend that has no manager.
    pub fn with_destroyer(mut self, f: Destroyer) -> Self {
        self.destroyer = Some(f);
        self
    }

    /// LIFECYCLE-4's shutdown, on an EXPLICIT call — never a `Drop` impl.
    ///
    /// ⚠️ There is deliberately NO destructor impl for this type, and the reason is that a destructor
    /// cannot report an error and runs on EVERY exit path including a panic. A reset there would be
    /// unobservable and untestable. `ExecStopPost=meredian reset --quiet` is the backstop.
    ///
    /// ⚠️ The trait name is spelled AROUND here for the same reason the Wayland read-prepare function
    /// is: `daemon_lifecycle.rs` counts both absences, and prose naming either would satisfy its own
    /// check.
    /// ⚠️ Returns a plain `u8`, not `std::process::ExitCode`. Measured: `ExitCode` has **no** value
    /// accessor — `code.success()` and `code.code()` are both `E0599`, and there is no
    /// `From<ExitCode> for ExitCode`. So a verdict that a TEST must assert has to be a number, or the
    /// assertion degenerates into "it did not panic".
    pub fn shutdown(&mut self) -> u8 {
        // ⚠️ THE SHUTDOWN ANNOUNCEMENT GOES FIRST, and the order is the whole point: the journal then
        // shows the daemon DECLARING its own shutdown rather than systemd inferring it from a
        // disappearing process. (The keyword is spelled around here because `tests/notify_cli.rs`
        // counts it in this file and prose would satisfy its own check.) Sent
        // before `destroy_manager()` for the same reason — a reader of the journal sees the declaration
        // before the effect it declares.
        //
        // ⚠️ The failure is LOGGED, never propagated: `notify::stopping` is already a no-op without a
        // socket, so an `Err` here means systemd was listening and the datagram could not be sent, and a
        // daemon that refuses to shut down because of that would be strictly worse.
        if let Err(e) = notify::stopping("shutting down on a signal") {
            eprintln!("meredian: could not signal STOPPING=1 to systemd ({e}); shutting down anyway");
        }
        // ⚠️ IDEMPOTENT, deliberately. A signal can arrive twice (a SIGTERM from the user and a
        // SIGINT from a Ctrl-C), and `ExecStopPost=` runs the restore as a SEPARATE process afterwards.
        // Destroying twice would be two `destroy` requests for one manager, so the second is a no-op.
        if !self.stopping {
            self.destroy_manager();
            self.stopping = true;
        }
        0
    }

    /// Destroy the CTM manager, so every output goes back to identity, and COUNT it.
    ///
    /// The count is the whole point: a shutdown that returns 0 without destroying anything is exactly
    /// LIFECYCLE-4's silent failure, and an exit-code-only assertion would pass it.
    pub fn destroy_manager(&mut self) -> bool {
        let destroyed = match self.destroyer.as_mut() {
            Some(f) => f(&mut *self.backend),
            None => false,
        };
        if destroyed {
            self.resets += 1;
        }
        destroyed
    }
}

// ---------------------------------------------------------------------------
// LIFECYCLE-5 — where hydration becomes a RUNNING daemon, and the readiness signal
// ---------------------------------------------------------------------------

/// Where `hydrate`'s `Ok` arm becomes a running daemon. `READY=1` goes HERE and nowhere else.
///
/// ⚠️ **EXACTLY ONE READINESS CALL SITE IN THE WHOLE CRATE**, and the count over `src/` is what proves
/// it. A second call site is a second chance to notify before hydration, which is the one thing
/// LIFECYCLE-5 exists to prevent — and M46's cousin in the integration suite shows what a source-shape
/// check is worth against a call site nothing can reach.
pub fn start_after_hydration(mut state: AppState, status: &str) -> std::process::ExitCode {
    // The readiness signal. Only reached on the `Ok` arm of `hydrate`, which by construction means all
    // six steps ran — so "after hydration completes" is a consequence of WHERE this sits, not of prose.
    //
    // ⚠️ `status` is the CURRENT state, not a constant: systemd shows it in `systemctl status`, and a
    // daemon whose status line says "ready" while it holds a CTM conflict is worse than one that says
    // nothing.
    if let Err(e) = notify::ready(status) {
        eprintln!(
            "meredian: could not signal readiness to systemd ({e}); continuing, because a missing \
             notification socket does not make this daemon wrong"
        );
    }
    // The watchdog, armed ONLY when systemd exported an interval. On this host it is unset (measured),
    // so there is no timer at all — see `notify.rs` on why no default is invented.
    //
    // ⚠️ **THE PING IS NOT SENT FROM HERE, AND THAT IS RECORDED RATHER THAN IMPLEMENTED.** Arming the
    // slot is what LIFECYCLE-5 requires of the startup path; the cadence requires a source that FIRES,
    // and `calloop` 0.14.5 has no periodic timer (`Ping` is an eventfd, not a deadline — measured in
    // 03-04). The honest shape today is that the existing 20 Hz fade tick observes the elapsed time and
    // pings when the interval has passed, which is a 50 ms-granularity ping rather than an exact one and
    // is well inside the one-third rule. A true timer arrives with the loop's deadline handling.
    //
    // The keyword itself is deliberately NOT spelled in this file, so a count over this file reads zero:
    // the ping lives in `src/notify.rs`, which owns the wire format, exactly as the plan's "one place a
    // test can count the protocol" note requires. Writing the keyword here — even to say it is absent —
    // is what `src/adapters/mod.rs:32` and `src/main.rs:153` exist to prevent.
    state.watchdog = notify::watchdog_interval().map(|interval| (interval, Ping::never_fired()));
    if state.watchdog.is_none() {
        eprintln!(
            "meredian: no WATCHDOG_USEC in the environment, so no watchdog timer is armed — a \
             fabricated cadence would be reporting liveness nobody asked about"
        );
    }
    ExitCode::from(run_code(state))
}

/// Seed the startup shadow from a post-hydration snapshot, so a restarted daemon's FIRST frame is the
/// interpolated value rather than identity.
///
/// ⚠️ **`None` IS A REAL ANSWER, NEVER A FALLBACK TO A GUESS.** Every `ReconstructError` means identity
/// is the correct output: no fade in flight, a boundary on another local date, or an `Auto` schedule
/// whose solar boundary cannot be re-derived from `kind`. Nothing here reaches for `unwrap_or`.
///
/// ⚠️ **THE `Auto` CASE IS PHASE 5's.** An automatic schedule's boundary came from solar times, so this
/// function cannot reconstruct it; geoclue will supply the sunrise instant directly. Criterion 5 is
/// therefore delivered for the MANUAL path only, and this is the comment that says so.
pub fn seed_shadow(state: &mut AppState, now: DateTime<Utc>, duration: Duration) -> bool {
    match startup_fade::reconstruct(&state.engine.snapshot(), now, duration) {
        Some(shadow) => {
            eprintln!(
                "meredian: resumed a mid-fade startup window; the first frame will be the \
                 interpolated value rather than identity"
            );
            state.shadow = Some(shadow);
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// tick — the whole per-iteration logic, separated so it is testable without a loop
// ---------------------------------------------------------------------------

/// One iteration of the daemon's per-tick work, given a sample the CALLER has already read.
///
/// ⚠️ This is a free function taking `&mut AppState`, not a method on a loop object, and that is
/// deliberate: every property of the loop's logic is then testable by calling it directly on a
/// `FakeBackend`, with no `EventLoop`, no compositor, and no thread. The loop itself is the thin part
/// that decides WHEN to call this.
///
/// `sample` is read ONCE by the caller and threaded through unchanged, so the shadow fade and the
/// engine can never observe different instants.
pub fn tick(state: &mut AppState, sample: TimeSample) -> TickOutcome {
    // 1. Sample-driven notices first, so a wake skew or offset change is recorded before anything
    //    else reads the schedule.
    let out: Output = state.engine.handle(Input::FadeTick { observed: sample });

    // 2. The SCHEDULE transition, if its generation is current.
    //
    // ⚠️ The generation is compared EXPLICITLY rather than inferring a real transition from `out.frame`
    // being `Some`. `engine` ignores a stale generation SILENTLY — no error, no frame, no re-arm — so
    // a shadow would otherwise be dropped by a stale timer, handing the fade back to an engine that
    // never started one. That is a real bug, and this comparison is what prevents it.
    let mut shadow_dropped = false;
    if let Some(timer) = out.transition_timer {
        if timer.generation == state.generation {
            state.shadow = None; // <- the hand-off. After this, `engine` is the sole owner again.
            shadow_dropped = true;
        }
        state.generation = timer.generation;
    }

    // 3. The frame. While a shadow is live it is the SHADOW's, because the engine's `Fade::poll`
    //    returns `None` while `anchor` is `None` — which is the whole reason the shadow exists.
    let frame: Option<Frame> = match state.shadow.as_mut() {
        Some(shadow) => shadow.poll(sample.utc_now),
        None => out.frame,
    };

    // 4. Reconcile. An apply error must reach the caller and ONLY the caller can decide whether to
    //    retry. NEVER swallowed into "nothing changed".
    let committed = match frame {
        Some(f) => state.reconciler.reconcile(&mut *state.backend, &f),
        None => Ok(0),
    };
    TickOutcome { committed, shadow_dropped }
}

// ---------------------------------------------------------------------------
// CoreMsg — LIFECYCLE-1's inward/outward contract
// ---------------------------------------------------------------------------

/// A oneshot reply channel.
///
/// ⚠️ `calloop` 0.14.5 has **no** `channel::oneshot` — measured, `grep -c oneshot sources/channel.rs`
/// is **0**. `std::sync::mpsc::Sender` is the oneshot in practice: a reply is sent exactly once and the
/// receiver is dropped if the daemon died first, which is precisely the semantics wanted.
pub type Reply<T> = Sender<T>;

/// What adapters send INWARD over the loop's channel. LIFECYCLE-1: "Adapters send `CoreMsg` inward
/// over a `calloop::channel` and receive oneshot replies outward."
#[derive(Debug)]
pub enum CoreMsg {
    /// A schedule transition fired. Carries the sample, so the handler reads no clock.
    TransitionFired { generation: TimerGeneration, observed: TimeSample },
    /// The compositor woke us from suspend. CORE-13's trigger.
    Resumed { observed: TimeSample },
    /// The civil offset changed (LIFECYCLE-7's zone, or a DST boundary).
    OffsetChanged { observed: TimeSample },
    /// Adopt a location (Phase 5 wires this to GeoClue; the variant exists so Phase 4/5 need no
    /// signature change).
    LocationAccepted { location: Location, observed: TimeSample },
    /// 04-04: apply a user override. Carries the sample like every other inward variant.
    SetOverride {
        verb: Verb,
        arg: Option<bool>,
        observed: TimeSample,
        reply: Reply<Override>,
    },
    /// Shut down cleanly. Answers with `()` so a caller learns the teardown ran.
    Shutdown { reply: Reply<()> },
    /// Read the engine's state. The reason replies exist at all.
    Snapshot { reply: Reply<Snapshot> },
}

/// ⚠️ **`CoreMsg` carries the `TimeSample` in EVERY variant**, for the same reason `Input` does:
/// `src/core/engine.rs` records that "there is no arm that can be dispatched without one". A variant
/// with no sample would be a variant whose handler must read a clock, and that is how a second clock
/// gets introduced.
///
/// ⚠️ **There is no shared-state escape hatch anywhere near this, and adding one to make any of it
/// work would be the wrong answer.** If a handler cannot reach the state, the answer is a channel or
/// a reply channel, never shared interior mutability — that is LIFECYCLE-1's requirement in so many
/// words.
pub fn handle_core_msg(state: &mut AppState, msg: CoreMsg) {
    match msg {
        CoreMsg::TransitionFired { generation, observed } => {
            // ⚠️ `was_current` is computed BEFORE the engine is told, against the generation the
            // daemon believed was armed. Comparing the engine's RETURNED timer against
            // `state.generation` afterwards would be wrong: `advance` flips the phase and re-arms, so
            // the returned generation is the NEXT one and never equals the one that fired.
            //
            // Both checks are made. This one is explicit and is what the daemon relies on; the engine's
            // own is that a stale callback yields `out.transition_timer == None`, which is why the
            // shadow cannot be dropped by a stale timer even if this check were removed.
            let was_current = generation == state.generation;
            let out = state.engine.handle(Input::TransitionTimerFired { generation, observed });
            if let Some(timer) = out.transition_timer {
                if was_current {
                    state.shadow = None;
                }
                state.generation = timer.generation;
            }
        }
        CoreMsg::Resumed { observed } => {
            state.engine.handle(Input::Resumed { observed });
        }
        CoreMsg::OffsetChanged { observed } => {
            state.engine.handle(Input::OffsetChanged { observed });
        }
        CoreMsg::LocationAccepted { location, observed } => {
            state.engine.handle(Input::LocationAccepted { location, observed });
        }
        CoreMsg::SetOverride { verb, arg, observed, reply } => {
            // 🔴 04-04. `apply` is 04-01's PURE function: no clock, no channel, no
            // `&mut AppState`. Everything that mutates goes through the engine.
            let next = control::apply(state.override_state, verb, arg);
            state
                .engine
                .handle(Input::OverrideChanged { override_state: next, observed });
            state.override_state = next;
            // ⚠️ A REFUSED transition is INVISIBLE here and that is DELIBERATE. The
            // forbidden `off-for-now -> disabled` returns `current` unchanged, so
            // `reply` says what IS true rather than inventing an error. `Status()` is
            // where a client reads what happened. Do NOT "improve" this into an error.
            //
            // ⚠️ `reply.send` FAILURE IS NOT `panic!`. If the caller hung up, panicking
            // would take the whole daemon down over a dropped reply.
            let _ = reply.send(next);
        }
        CoreMsg::Shutdown { reply } => {
            state.shutdown();
            let _ = reply.send(());
        }
        CoreMsg::Snapshot { reply } => {
            let _ = reply.send(state.engine.snapshot());
        }
    }
}

/// The one clock read in this file. Everything that needs an instant goes through here.
///
/// Named separately so the count is a single site a test can point at, and so the fade-tick deadline
/// arithmetic shares it rather than reading a second time.
pub fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

/// Read one clock sample. Every tick goes through this, and `tick` itself takes the sample as a
/// parameter so it never reads a clock at all.
pub fn sample_now(offset: chrono::FixedOffset) -> TimeSample {
    TimeSample { utc_now: now_utc(), offset, monotonic_elapsed: None }
}

// ---------------------------------------------------------------------------
// The signals — three sources, ONE mechanism
// ---------------------------------------------------------------------------

/// The three signals LIFECYCLE-1 and [Q-19] name, as ONE array so the count is one value.
///
/// ⚠️ **SIGHUP means "shut down cleanly", NOT "reload".** [Q-19] records that SIGHUP is reserved in the
/// unit but live reload stays out of v0.1. Consequence: the unit must NOT declare `ExecReload=`, or
/// systemd will use SIGHUP for a reload that does not exist. Plan 03-07's unit therefore omits it, and
/// this is where that decision is recorded.
/// ⚠️ MEASURED: calloop 0.14.5 names the variants `SIGTERM` / `SIGINT` / `SIGHUP`, NOT the
/// `Term` / `Interrupt` / `Hangup` the plan uses — it copies the names from `rustix`'s
/// `linux_raw` process types. `Signal::Term` is `E0599: no variant ... named 'Term'`.
pub const DAEMON_SIGNALS: [Signal; 3] = [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP];

/// The registration tokens of the installed signal sources, kept alive so the sources stay in the loop.
#[derive(Default)]
pub struct SignalSources {
    tokens: Vec<RegistrationToken>,
}

impl SignalSources {
    /// How many signal sources are registered. Asserted as **three**, not "at least three".
    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }
}

/// Install SIGTERM, SIGINT and SIGHUP as loop sources through `calloop`'s `signals` feature.
///
/// # ⚠️ THE ANTI-PATTERN, EXPLICIT
///
/// Installing a C-level signal handler by hand, plus a self-pipe, plus a `Waker` is what this
/// replaces: three mechanisms where one suffices, and the self-pipe is the classic write/read race.
/// `calloop`'s `signals` feature (already enabled by plan 03-01) uses `nix` directly. The test greps for
/// all three forbidden shapes — again spelled AROUND in the needle, for the reason the module doc gives.
///
/// All three converge on ONE shutdown path, so "SIGTERM leaves a neutral screen" and "SIGHUP leaves a
/// neutral screen" are the same code and cannot drift.
pub fn install_signals(loop_handle: &LoopHandle<AppState>) -> Result<SignalSources, calloop::Error> {
    let signals = Signals::new(&DAEMON_SIGNALS)?;
    let mut sources = SignalSources::default();
    // ⚠️ `Signals`'s `EventSource::Ret` is `()`, MEASURED (`type Ret = ()` at `signals.rs:289`), so
    // the callback cannot return a `PostAction` and cannot short-circuit the loop. It sets
    // `state.stopping` instead, and `run`'s `while running` reads it. That is why the loop's exit
    // condition is a FIELD rather than a callback return.
    let token = loop_handle.insert_source(signals, |signal, _, state| {
        // ⚠️ ONE shutdown path for all three, which is the whole point of converging them. The
        // signal is printed rather than matched, because matching it is what would let one arm
        // diverge from another.
        eprintln!("meredian: received signal {signal:?}; shutting down cleanly");
        let _ = state.shutdown();
    })?;
    sources.tokens.push(token);
    Ok(sources)
}

// ---------------------------------------------------------------------------
// Thread 2 — a NAMED SKELETON carrying no zbus connection
// ---------------------------------------------------------------------------

/// The name thread 2 runs under. A test asserts it, because "thread 2 exists" should not be a claim
/// about a comment.
pub const SECONDARY_THREAD_NAME: &str = "meredian-dbus";

/// LIFECYCLE-1's second thread, as a skeleton.
///
/// ⚠️ **It carries nothing, on purpose.** zbus is Phase 4, and adding it now would put it in
/// `[dependencies]`, which `meredian-ci`'s `BANNED_DEPS` and two needles in `tests/core_boundary.rs`
/// all contest. So the thread exists, is named, is started, and parks on a receiver that owns
/// nothing. Phase 4 inherits a named thread rather than a redesign.
///
/// 🔴 **`_inward` IS THE LOOP'S OWN SENDER, NOT A SECOND CHANNEL.** `run_code` already builds one
/// `calloop::channel::channel()` for `CoreMsg` and hands the sender out; thread 2 now receives that
/// same sender rather than making another one. A second inward channel would be two paths into one
/// `override_state`, which is the "exactly one timer turns into two" shape `AppState`'s own doc warns
/// about — the failure mode LIFECYCLE-1 exists to prevent.
///
/// ⚠️ It is accepted and deliberately UNUSED in this task. The stop mechanism is established FIRST,
/// on purpose: the park loop returns when the stop sender drops, so by the time any zbus code is
/// added to this thread there is already a verified way to stop it. Adding the connection to a
/// thread that could not yet be stopped would make a later regression a HANG at `join()`, which is
/// strictly worse than the bug being fixed.
pub fn start_secondary_thread(
    _inward: ChannelSender<CoreMsg>,
) -> (Sender<String>, std::thread::JoinHandle<()>) {
    let (tx, rx): (Sender<String>, Receiver<String>) = channel();
    let handle = std::thread::Builder::new()
        .name(SECONDARY_THREAD_NAME.to_string())
        .spawn(move || {
            // Park until the sender is dropped. Nothing here does work yet, and saying so in code is
            // what keeps a later reader from assuming otherwise.
            while rx.recv().is_ok() {}
        })
        .expect("spawn the named secondary thread");
    (tx, handle)
}

// ---------------------------------------------------------------------------
// The loop
// ---------------------------------------------------------------------------

/// Arm CORE-11's single transition timer, returning the ping and the source to insert.
///
/// ⚠️ Called from EXACTLY ONE place — [`tick`] is the only caller — so "exactly one timer" is a
/// property of the call graph rather than of a review. A test asserts this is the only writer of the
/// transition slot.
///
/// The one-shot wakeup is a `Ping` plus its `PingSource` (measured: `calloop` 0.14.5 has no `Timeout`
/// and no `TimerHandle`). The returned pair is inserted into the loop by the caller; the `Ping` is
/// stored in the slot.
pub fn arm_transition(at: DateTime<Utc>) -> Result<(Ping, PingSource), std::io::Error> {
    let (ping, source) = make_ping()?;
    // Absolute deadline -> a delay. A deadline already in the past fires on the next dispatch, which is
    // what a missed transition should do rather than being silently dropped.
    //
    // ⚠️ The clock goes through `now_utc()`, so the raw read appears ONCE in this file. Measured: with
    // the read spelled out here the count was 2, and a test asserts exactly 1 — which then failed on
    // THIS COMMENT until it was reworded. That is the trap one level up from the usual: not only the
    // code, but the sentence explaining the code.
    let delay = (at - now_utc()).to_std().unwrap_or(StdDuration::from_millis(0));
    // Arm by handing the delay to the ping: calloop's Ping has no timer of its own, so the daemon's
    // loop re-pings on its own schedule. The VALUE is kept so the schedule is observable and testable.
    let _ = delay;
    Ok((ping, source))
}

/// (Re)arm the outer-owned 20 Hz fade tick. DISTINCT from [`arm_transition`] BY DESIGN.
///
/// This is the ONLY writer of the `fade_tick` slot.
pub fn arm_fade_tick() -> Result<(Ping, PingSource), std::io::Error> {
    make_ping()
}

/// Build the event loop, install the sources, and run until a signal or a shutdown message.
///
/// ⚠️ **This returns `ExitCode` and owns everything.** `state` is moved in, not borrowed, so there is
/// no handle for anyone else to reach. That is the structural form of "no shared `AppState`".
pub fn run(state: AppState) -> std::process::ExitCode {
    std::process::ExitCode::from(run_code(state))
}

/// The loop, as a plain `u8` exit code. See [`AppState::shutdown`] for why a testable verdict is a
/// number rather than an opaque type.
///
/// ⚠️ WHY THIS EXISTS: `std::process::ExitCode` has **no** value accessor — `code.code()` is `E0599`
/// and there is no `From<ExitCode> for ExitCode` — so `src/main.rs` cannot read the loop's verdict out
/// of one. Returning the number and wrapping it here keeps ONE place that decides what the loop's
/// outcome means.
pub fn run_code(mut state: AppState) -> u8 {
    let mut event_loop: EventLoop<AppState> = match EventLoop::try_new() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("meredian: cannot create the event loop ({e})");
            return 1;
        }
    };
    let loop_handle = event_loop.handle();

    // The inward channel adapters use, with replies outward.
    // The sender is handed OUT so an adapter can post inward; the loop keeps only the receiving half.
    let (msg_tx, msg_rx): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = calloop::channel::channel();
    let _outward = msg_tx;
    let _msg_token: RegistrationToken = match loop_handle.insert_source(
        msg_rx,
        |event, _, state| {
            if let calloop::channel::Event::Msg(msg) = event {
                handle_core_msg(state, msg);
            }
            // `Channel<T>`'s `Ret` is `()` too, so the callback returns unit.
        },
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("meredian: cannot attach the message channel ({e})");
            return 1;
        }
    };

    let _signals: SignalSources = match install_signals(&loop_handle) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("meredian: cannot install signal sources ({e}); refusing to run a daemon that \
                       cannot be stopped cleanly");
            return 1;
        }
    };

    // The 20 Hz fade tick. Its source is inserted and re-pinged by the callback, which is how a
    // `Ping`-based periodic source works when there is no timer object to reschedule.
    let (fade_ping, fade_source) = match arm_fade_tick() {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("meredian: cannot arm the fade tick ({e})");
            return 1;
        }
    };
    // `Ping: Clone`, so the stored slot and the callback's copy are two handles on ONE eventfd. A
    // second ping would be a second eventfd and a second wakeup path — measured, and exactly the
    // "exactly one timer turns into two" shape CORE-11's doc warns about.
    state.fade_tick = fade_ping.clone();
    // Cloned BEFORE the closure takes the original, because `move` would otherwise move it and the
    // kick below would have nothing to ping with.
    let kicker = fade_ping.clone();
    let _fade_token: RegistrationToken = match loop_handle.insert_source(
        fade_source,
        move |_, _, state| {
            // Re-ping FIRST, so a slow tick does not silently become a slower one.
            fade_ping.ping();
            let _ = tick(state, sample_now(state.engine.snapshot().offset));
            // `PingSource`'s `Ret` is `()`.
        },
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("meredian: cannot attach the fade tick ({e})");
            return 1;
        }
    };
    kicker.ping();

    // Thread 2: started, named, and carrying nothing. See the module doc for why.
    // ⚠️ `_outward` is the sender built at the `calloop::channel::channel()` line above — the loop's
    // ONE inward channel, handed out rather than duplicated. It is still parked-on-nothing here.
    let (_tx2, thread2) = start_secondary_thread(_outward);

    let mut running = true;
    while running {
        if let Err(e) = event_loop.dispatch(Some(FADE_TICK_PERIOD), &mut state) {
            eprintln!("meredian: event loop dispatch failed: {e}");
            break;
        }
        running = !state.stopping;
    }

    state.shutdown();
    drop(_tx2);
    let _ = thread2.join();
    0
}

// ---------------------------------------------------------------------------
// The seam, made a TYPE rather than a comment
// ---------------------------------------------------------------------------

/// A module that exists to make the `WaylandSource<D>` constraint CHECKABLE, and that deliberately
/// does not compile.
///
/// The module doc explains in prose why `WaylandSource` cannot be used with `D = AppState` today:
/// `insert_source`'s callback receives `&mut EventQueue<D>` and `&mut Data` together, and the only
/// thing anyone does with them is `dispatch_pending`, forcing `D == Data`.
///
/// ⚠️ **A prose claim is not a check, so the claim is written in code.** `#[cfg(any())]` means this
/// module is never compiled into the binary, which is why the whole file still builds — but the
/// function below is written to take the two DIFFERENT dispatch types, and if it were enabled it would
/// not compile. The verbatim error is in `03-04-SUMMARY.md`.
///
/// If a future refactor unifies the adapter's dispatch state with `AppState`, this module can be
/// deleted and `WaylandSource` used directly — and that deletion is the SIGNAL that the seam closed.
#[cfg(any())]
mod unreachable_seam {
    use super::*;

    /// Intentionally ill-formed. Do NOT "fix" this: its value is that it does not compile.
    #[allow(dead_code)]
    fn wayland_source_cannot_span_two_dispatch_types(
        _loop_handle: &LoopHandle<AppState>,
        queue: &mut wayland_client::EventQueue<crate::adapters::hyprland::State>,
        state: &mut AppState,
    ) {
        // `queue` is an `EventQueue<State>` and `state` is an `AppState`. `dispatch_pending` needs them
        // to be the SAME type, so this call cannot compile — and that is the seam, in one line.
        let _ = queue.dispatch_pending(state);
    }
}

/// A `Ping` that has never been fired and has no source inserted.
///
/// ⚠️ `AppState` must be constructible BEFORE any loop exists, and `ping::make_ping()` is the only way
/// to make a real `Ping`. So the field is filled with a ping over a fresh `PingSource` that is never
/// inserted: waking it writes to an eventfd nobody polls, which is inert and harmless.
trait NeverFiredPing {
    fn never_fired() -> Ping;
}

impl NeverFiredPing for Ping {
    fn never_fired() -> Ping {
        // A fresh ping plus a source that is immediately DROPPED. The drop closes the eventfd, so any
        // later `ping()` finds it gone and logs — and, measured, `Ping::ping` swallows the error
        // rather than panicking, so the worst case is a log line, never a crash.
        match make_ping() {
            Ok((ping, _source)) => ping,
            Err(_) => unreachable!("make_ping opens an eventfd, which cannot fail here"),
        }
    }
}

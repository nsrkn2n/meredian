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
//! ## 🔴 NO FD SOURCE IS INSERTED TODAY — THE DISPATCH RUNS AT PROBE/RE-ASSERT CADENCE
//!
//! ⚠️ **CORRECTED BY 11-03 (AUDIT F7).** An earlier version of this doc claimed the loop inserted
//! `calloop::generic::Generic<Connection>` over the adapter's connection as its fd source. **No
//! such source exists.** `Generic` is inserted nowhere in `run_code` — measured: the loop's sources
//! are the ONE message channel, the signals, the 20 Hz fade tick and the re-assert timer. `Generic`
//! over the connection is the DESIGNED shape, not a shipped one, and this doc now says so instead
//! of describing a source a reader would grep for and never find.
//!
//! What dispatches the adapter's pending Wayland events today is [`reassert`]'s first step:
//! `CtmBackend::resync` calls the adapter's own `pump()`, and `resync` has exactly one caller —
//! that re-assert pass — while `backend.events()` is drained only by `src/adapters/probe.rs` (a
//! reporting path, not the loop). So adapter events are observed at **probe/re-assert cadence**
//! and at no other time; [`AppState::outputs_changed`]'s own doc records the same measured fact.
//!
//! Closing the seam — a real fd source that dispatches adapter events BETWEEN passes — needs a new
//! trait dispatch method plus a feature-gated `Generic` source, which is a larger change than this
//! phase owns. The decision and its cost are recorded in `03-04-SUMMARY.md` **§10.2** and in the
//! needs-human ledger, so no later plan re-derives it. Until then this doc states the cadence, and
//! the `#[cfg(any())] mod unreachable_seam` below keeps the type-level half checkable.
//!
//! `WaylandSource` is therefore **not used yet**, and the rest of the shipped shape stands: ONE
//! loop owns ALL of `AppState` by value, one clock read per iteration, and no Phase-2 adapter
//! changes.
//!
//! ## THREE OF THE PLAN'S NAMED TYPES DO NOT EXIST IN `calloop` 0.14.5
//!
//! Measured against `calloop-0.14.5`, and every one of these is a compile error, not a preference:
//!
//! | plan says | 0.14.5 has |
//! |---|---|
//! | `calloop::timer::Timeout` | **nothing** — no `Timeout`, no `TimerHandle`. The one-shot/perodic wakeup is `ping::Ping` + `ping::PingSource`, from `ping::make_ping()` — **or** `calloop::timer::Timer`, which the crate DOES have: see below |
//! | `calloop::channel::oneshot` | **nothing** — `grep -c oneshot sources/channel.rs` is **0**. Replies use `std::sync::mpsc` |
//! | `calloop::channel::Channel::attach` | `Channel<T>` **is** the `EventSource` (`type Metadata = ()`), inserted directly; the free fn is `calloop::channel::channel()` |
//!
//! ### ⚠️ SUPERSEDED IN PART BY 07-02: `calloop::timer::Timer` EXISTS, AND THE CRATE NOW USES IT
//!
//! The first row above is still true **as written** — `calloop::timer::Timeout` really is nothing,
//! and `TimerHandle` really does not exist — but the *conclusion* drawn from it ("the one-shot/
//! periodic wakeup is `Ping` + `PingSource`") stopped being the whole truth in 07-02.
//! `calloop 0.14.5` also ships `calloop::timer::Timer::from_duration`, whose callback returns a
//! `calloop::timer::TimeoutAction`: `ToDuration(d)` re-arms the same timer `d` from now,
//! `Drop` removes it. **That is the crate's first `Timer` in this codebase, and it is the
//! re-assert backstop's** (`resilience.reassert_secs`).
//!
//! Why a real `Timer` for the periodic sources and `Ping` for the one-shot transition:
//! a `Ping` source must be re-pinged by its own callback, so it needs an owned handle kept alive
//! — which is why the transition's one-shot is a SLOT on `AppState`. A `Timer` re-arms from its
//! own callback with no handle, so it needs nothing on the state at all, and the configuration
//! (`reassert_secs`) is a bare `u64` rather than a timer slot.
//!
//! **The 20 Hz fade tick is now a `Timer` too, and that is a defect fix rather than a
//! substitution**: its `Ping` was re-pinged FIRST by its own callback, which left the eventfd
//! permanently readable, so `dispatch(Some(FADE_TICK_PERIOD))` returned immediately every
//! iteration and the "20 Hz" was an unbounded hot loop. `Timer::from_duration(FADE_TICK_PERIOD)`,
//! re-armed through `TimeoutAction::ToDuration(FADE_TICK_PERIOD)`, is the real cadence. **Neither
//! periodic source is a channel**: the executable `calloop::channel::channel()` count stays at
//! exactly 1, and `tests/location_thread.rs` proves it.
//!
//! The one-shot transition keeps `Option<Ping>`, and it can never be conflated with the loop's
//! `Timer`s — different type, different owner — so "conflating them is a compile error" survives
//! the substitution.
//!
//! ## THREADS 2 AND 3, AND WHAT EACH ONE CARRIES
//!
//! LIFECYCLE-1 named a second thread running blocking zbus on a shared session connection. When it
//! was written, **zbus was still Phase 4**, so thread 2 existed, was named, was started, and parked
//! on a receiver owning nothing.
//!
//! **zbus is Phase 5's now**, and this is where that lands:
//!
//! - **Thread 2** (`meredian-dbus`) is the **control plane's, and its own alone.** It gained no
//!   GeoClue work and no new name.
//! - **Thread 3** (`meredian-geoclue`) carries the GeoClue2 client. It lives in
//!   `crate::location::LOCATION_THREAD_NAME` — a **sibling** of thread 2's name, never a reuse of it,
//!   because `tests/control_thread.rs` asserts thread 2's name literally and
//!   `tests/location_thread.rs` asserts the two differ. One name serving both threads would make
//!   both assertions vacuous.
//!
//! 🔴 **THIS FILE GAINS NO `zbus` SPELLING, AND THAT IS THE POINT.** Every blocking call lives in
//! `crate::location`, on the location thread's own thread. A `zbus` symbol here would be an
//! invitation to move one back onto the event loop, which is the failure this whole arrangement
//! exists to prevent. `tests/core_boundary.rs`'s needles and `meredian-ci`'s banned-dependency list
//! both still hold.
//!
//! ## ONE CLOCK READ PER ITERATION
//!
//! [`tick`] reads no clock at all: it takes a `TimeSample` and threads the SAME value into
//! `Engine::handle` and into the shadow fade. Two reads a microsecond apart is exactly the drift
//! `core`'s whole design refuses — `meredian-ci` bans that spelling BY NAME under `src/core/` for
//! this reason, and the ban is not lifted here.

use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration as StdDuration;

use calloop::channel::{Channel, Sender as ChannelSender};
use calloop::ping::{Ping, PingSource, make_ping};
use calloop::signals::{Signal, Signals};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use chrono::{DateTime, Duration, FixedOffset, Utc};

use crate::backend::{AdapterError, CtmBackend, OutputInfo};
use crate::config::{SelectionSet, WakeMode};
use crate::control::{self, Override, Verb};
use crate::core::FadeConfig;
use crate::core::engine::{
    Engine, Frame, Input, Output, Snapshot, TimeSample, TimerGeneration, TransitionTimer,
};
use crate::core::fade::{Fade, FadeState};
use crate::core::mat3::{ColorDomain, Mat3};
use crate::core::solar::Location;
use crate::location;
use crate::logind;
use crate::outputs::{self, OutputWarning, ResolvedSet, WarningTarget};
use crate::reconcile::Reconciler;
use crate::timezone;
use crate::topology::{Availability, Divergence, OutputTopology, validate_no_divergent_clones};
use crate::{notify, privacy, startup_fade};

/// The fade-tick period. `Input::FadeTick`'s doc calls for 20 Hz from an OUTER-OWNED periodic source.
pub const FADE_TICK_PERIOD: StdDuration = StdDuration::from_millis(50);

/// 🔴 **CORE-12(c) / LIFECYCLE-7: HOW OFTEN THE CIVIL OFFSET IS RE-READ FROM THE FILESYSTEM.**
///
/// One hour is comfortably "at least once per local calendar day" and bounds a DST boundary's
/// lateness to the hour it happens in; the re-read is a few `readlink`s, never a subprocess.
///
/// ⚠️ **THE SAME RESOLVER THE STARTUP PATH USES, AND THAT IS WHAT MAKES THEM UNABLE TO DISAGREE
/// ABOUT THE ZONE.** `src/main.rs` resolves the process's offset at startup through `crate::timezone`
/// (the filesystem resolver in `src/timezone.rs`); the runtime recheck below re-reads through the
/// SAME resolver, and neither reads the ambient local zone (chrono's `Local` oracle) nor `$TZ`. The
/// startup value is only a seed: a DST boundary during the process lifetime is re-resolved from the
/// filesystem, never trusted.
pub const OFFSET_RECHECK_PERIOD: StdDuration = StdDuration::from_secs(3600);

/// 🔴 **05-05 / LOCATION-8: THE MOVEMENT TRIGGER, IN METRES.**
///
/// The requirement reads "an accepted fix that moves the schedule by more than ~5 km re-computes and
/// re-arms". `~5 km` rounds to **5000 m exactly**, and the exactness is documented here so the
/// comparison's polarity is a DECISION rather than drift:
///
/// - **`>=`, not `>`.** A fix exactly at the threshold recomputes. "More than 5 km" and "5 km" are
///   the same event at the precision a GPS fix carries, and picking the strict form would make the
///   boundary a coin flip on a value that cannot be measured that finely anyway.
/// - **The comparison is the DAEMON handler's, not core's.** Phase 1 wired recompute-on-every-
///   `LocationAccepted` (CORE-12(a)) and `src/core/` is frozen; the ≥5 km decision belongs where the
///   fix's PROVENANCE is visible, which is here — `quality.source` exists precisely so the loop can
///   attribute a fix enough to gate it.
///
/// ⚠️ **AND IT GATES ON `great_circle_m`, WHICH IS WHY THE STORED STATE IS A COORDINATE PAIR AND NOT
/// A `Fix`.** See [`AppState::location_last`].
pub const MOVE_TRIGGER_M: f64 = 5_000.0;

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
    /// ⚠️ THE TRANSITION SLOT, AND WHY IT IS STILL A `Ping` WHEN THE PERIODIC SOURCES ARE NOT.
    ///
    /// `transition_timer` is `Option<Ping>` because CORE-11's "exactly one timer" has to be ABSENT
    /// between transitions, and because a deadline cannot be handed to a wakeup object: the fade
    /// tick compares the armed instant against the sample it already read and re-pings this one.
    /// The 20 Hz periodic wakeup is NOT a slot any more — it is a `calloop::timer::Timer` owned by
    /// the loop and re-armed from its own callback — so a `Timer` can never be confused with this
    /// `Option<Ping>`: the types differ and only one of them is on `AppState`, which is what
    /// `Input::FadeTick`'s own doc demands ("Conflating the two is how 'exactly one timer' turns
    /// into two").
    pub transition_timer: Option<Ping>,
    /// The generation the daemon believes is current. A callback whose generation differs is stale and
    /// the ENGINE ignores it silently, so the shadow hand-off compares against this explicitly rather
    /// than inferring "a transition happened" from an emitted frame.
    pub generation: TimerGeneration,
    /// LIFECYCLE-5's watchdog: the cadence systemd asked for, and the instant of the last ping.
    ///
    /// ⚠️ **NOT A THIRD WAKEUP SLOT, AND THIS IS NOT CORE-11's violation.** CORE-11's "exactly one
    /// timer" is about `Output.transition_timer` — the schedule transition — and that slot is
    /// `Option<Ping>` because it must be ABSENT between transitions. The outer-owned 20 Hz wakeup
    /// is the loop's `calloop::timer::Timer`, not a slot on this struct. This one carries no wakeup
    /// at all: it
    /// is an interval and an instant, the notification is `notify::watchdog_ping()` — an sd_notify
    /// datagram, not an eventfd — and the cadence is observed by the 20 Hz fade tick, which hands its
    /// own already-read sample to [`service_watchdog`]. `None` means systemd exported no interval, and
    /// then NOTHING is pinged: a fabricated cadence would report liveness nobody asked about.
    pub watchdog: Option<(StdDuration, DateTime<Utc>)>,
    /// Set when a shutdown has been requested. The loop reads it and exits; nothing else may.
    pub stopping: bool,
    /// 🔴 **05-05 / LOCATION-8: THE COORDINATES OF THE LAST FIX THAT WAS FORWARDED TO THE ENGINE.**
    ///
    /// `None` until the first one goes through. This is the ruler the movement gate measures
    /// against, and three things about it are deliberate:
    ///
    /// ⚠️ **IT HOLDS ONLY WHAT WAS FORWARDED, NOT WHAT WAS HEARD.** A fix that arrives 100 m away is
    /// NOT forwarded, so it must also not move this — otherwise the next fix would be judged against
    /// a reference the schedule never used, and a slow drift of 99 m per fix would eventually
    /// trigger a recompute the daemon had deliberately declined. The schedule's reference point is
    /// what lives here, not the provider's latest word.
    ///
    /// ⚠️ **IT HOLDS A COORDINATE PAIR, NOT A [`crate::location::Fix`].** 05-04 made
    /// `LocationQuality::accuracy_m` an `Option`, and the Config tier posts `None` — a user-typed
    /// coordinate has no error estimate. So a `Fix` cannot be rebuilt from a Config post without
    /// inventing a value to fill its `accuracy_m`, and the gate reads `great_circle_m` and nothing
    /// else. A tuple of two `f64`s is therefore the WHOLE requirement, and it spells none of the
    /// interior-mutability constructors `tests/daemon_lifecycle.rs` counts.
    ///
    /// ⚠️ **A PLAIN FIELD, ON A SINGLE-OWNER STRUCT.** One writer (the loop thread, in the
    /// `LocationAccepted` handler) and one reader (the same thread, on the next message). That is not
    /// shared state, so it needs no lock — and LIFECYCLE-1 forbids one.
    pub location_last: Option<(f64, f64)>,
    /// 🔴 **11-02 / CORE-12(c) + LIFECYCLE-7: WHEN THE CIVIL OFFSET WAS LAST RE-READ.**
    ///
    /// `None` until the first recheck. The fade-tick callback compares it against
    /// [`OFFSET_RECHECK_PERIOD`] and re-resolves the zone through the filesystem resolver at most
    /// once per period — a DST boundary moves every manual wall-clock deadline by an hour, and
    /// nothing else in the process would ever notice.
    ///
    /// ⚠️ **A PLAIN FIELD ON A SINGLE-OWNER STRUCT**, for the reason `location_last` is one: one
    /// writer (the loop thread, in the fade-tick callback) and one reader (the same thread, on the
    /// next tick). That is not shared state, so it needs no lock — and LIFECYCLE-1 forbids one.
    /// It spells none of the interior-mutability constructors `tests/daemon_lifecycle.rs` counts.
    pub offset_checked_utc: Option<DateTime<Utc>>,
    /// How many times the shutdown path actually destroyed a manager. Observable so LIFECYCLE-4's
    /// "destroy the manager" can be asserted as a COUNT rather than as an exit code — an
    /// exit-code-only assertion passes a shutdown that returns 0 without resetting.
    pub resets: usize,
    /// How to destroy the CTM manager, when the backend has one.
    ///
    /// ⚠️ WHY A CLOSURE, and why it now forwards: the seam exists because `CtmBackend` originally
    /// had no reset or destroy method and `HyprlandBackend::reset()` is **inherent**, so a
    /// `Box<dyn CtmBackend>` could not carry LIFECYCLE-4's restore. **That blocker is CLOSED** —
    /// `CtmBackend::destroy_ctm_manager` (`src/backend.rs`) now provides the method with a default
    /// `false`, and `AppState::new` supplies the forwarder
    /// (`|backend| backend.destroy_ctm_manager()`), so the PRODUCTION path and the tested path are
    /// the SAME constructor. `None` remains the honest answer for a state built some other way; it
    /// is no longer what production gets. `with_destroyer` stays as the test override.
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

    /// 🔴 **WAKE POLICY (`manual` mode): THE LAST OVERRIDE THE USER SET BY HAND.**
    ///
    /// Written only by the `CoreMsg::SetOverride` arm, with the value that arm stored
    /// (`control::apply`'s normalized answer) — never with the raw request. A scheduled
    /// transition that ends an ephemeral pin does NOT touch it: the pin expired, but the user's
    /// last manual choice is still what `manual` means. In `time` mode nothing reads it.
    ///
    /// ⚠️ **A PLAIN FIELD ON A SINGLE-OWNER STRUCT**, for the reason `location_last` is one: one
    /// writer (the loop thread) and one reader (the same thread, on a wake edge). That is not
    /// shared state, so it needs no lock.
    pub last_user_override: Override,

    /// 🔴 04-06 / CONTROL-2's signal clause: the LOOP's own bus connection, handed INWARD from
    /// thread 2 as one `CoreMsg::ControlReady`, so `publish_fade_boundary` can broadcast
    /// `StateChanged` from the loop thread.
    ///
    /// ⚠️ **WHY A `blocking::Connection` AND NOT THE ASYNC ONE.** `blocking::Connection` has a
    /// SYNC `emit_signal` that internally `block_on`s, which is safe only on a thread that is not
    /// an async context. The calloop loop thread is exactly that. The D-Bus handlers run on zbus's
    /// executor thread and MUST use the async emitter instead — the reverse placement deadlocks
    /// (zbus's async-sandwich rule, `Cargo.toml:67-69`).
    ///
    /// ⚠️ **A PLAIN OWNED FIELD, NOT A LOCK.** LIFECYCLE-1 forbids interior mutability anywhere near
    /// `AppState`, and `tests/daemon_lifecycle.rs` counts the three forbidden CONSTRUCTORS by any
    /// name. One writer (the loop thread, via `CoreMsg::ControlReady`) and one reader (the same
    /// thread) is not shared state, so a plain owned `Option` passes and is the honest shape.
    #[cfg(feature = "dbus")]
    pub control_conn: Option<zbus::blocking::Connection>,

    /// 🔴 04-06: the fade machine's state as of the LAST boundary check, so the next one can be
    /// detected as an EDGE.
    ///
    /// ⚠️ **WHY THE FADE STATE IS STORED HERE AND NOT IN THE ENGINE.** `Fade::state` is derived,
    /// never stored, precisely so it cannot drift (`src/core/fade.rs:58`). This field does not
    /// reimplement it — it is a *previous observation* of a derived read, which is a different
    /// thing. The engine cannot hold it: an engine that remembered its own last state would be the
    /// stored-state defect its own design refuses, and `04-CONTEXT.md` freezes `src/core/` to two
    /// additions, neither of which is this.
    ///
    /// ⚠️ **NOT `#[cfg(feature = "dbus")]`.** This is a plain `FadeState` with no D-Bus in it, and
    /// the no-dbus closure still needs to advance it — `fade_edges` is pure and the boundary check
    /// is not dead code there. Gating it would make the whole `publish_fade_boundary` call sites
    /// cfg'd and the boundary logic untested in exactly the configuration that must still compile.
    pub last_fade: crate::core::fade::FadeState,

    /// 🔴 **06-02 / OUTPUTS-1: THE USER'S SELECTION, AS THE CONFIG FILE VALIDATED IT.**
    ///
    /// A plain owned `SelectionSet`, never a lock and never a second channel: LIFECYCLE-1 forbids
    /// interior mutability anywhere near `AppState`, and `tests/daemon_lifecycle.rs` counts the
    /// forbidden constructors BY NAME. One writer (whoever builds this state, through
    /// [`AppState::with_output_selection`]) and one reader (the same loop thread, on every
    /// re-resolution) is not shared state, so it needs none.
    pub output_selection: SelectionSet,

    /// 🔴 **06-02 / OUTPUTS-1: WHAT THE SELECTION RESOLVED TO AGAINST THE LIVE OUTPUT LIST.**
    ///
    /// The answer travels WITH the question. A daemon that stored only the selection would have to
    /// re-derive "did that name resolve?" from a compositor it cannot ask twice, and a daemon that
    /// cached only the answer would hold a stale set after a hotplug — which is why this is
    /// recomputed by [`AppState::reselect`] rather than carried across a topology change.
    pub resolved_outputs: ResolvedSet,

    /// 🔴 **06-02 / OUTPUTS-4: THE FALLBACK-WARNING STATE MACHINE, OWNED BY THE LOOP.**
    ///
    /// One latch, one remembered set. `reselect` feeds it one EVENT per call, never one per frame,
    /// so a warning cannot meet journald's rate limiting and disappear — 06-CONTEXT D2, and
    /// `src/outputs.rs` carries the full argument.
    pub output_warning: OutputWarning,

    /// 🔴 **06-02: THE LIVE REGISTRY NAMES THE CURRENT RESOLVED SET WAS COMPUTED AGAINST.**
    ///
    /// A plain `Vec<u32>`, owned by the loop, written in exactly one place
    /// ([`AppState::reselect`]). It exists because the resolved set cannot answer "did the topology
    /// change?" on its own: a selection that names ONE of three outputs holds one name and is NOT
    /// stale, while the same one name against a live set of two IS. Comparing the live list against
    /// the RESOLVED list would report a change on every tick of every non-empty selection — which
    /// would re-resolve (and allocate) 20 times a second to learn nothing.
    ///
    /// ⚠️ Names, not counts and not identities: a count would miss a swap, and storing whole
    /// `OutputInfo`s would duplicate the adapter's data on the loop's own heap for a question one
    /// `u32` per output answers.
    pub outputs_snapshot: Vec<u32>,

    /// 🔴 **RESILIENCE-2: THE PERIODIC RE-ASSERT'S INTERVAL, IN SECONDS — AND IT IS NOT A TIMER
    /// SLOT.**
    ///
    /// It is a plain `u64` read ONCE by [`run_code`] when it arms the loop's re-assert source; the
    /// TIMER itself lives in the loop, not on this struct. That is deliberate and it is the
    /// distinction the field docs above exist to keep legible: `transition_timer` is the one
    /// `Ping`-shaped SLOT the daemon owns and re-pings, whereas this is the configuration the
    /// loop's own `calloop::timer::Timer` is built from — and the 20 Hz fade tick is the loop's
    /// OTHER `Timer`, armed from [`FADE_TICK_PERIOD`] and re-armed from its own callback.
    /// `watchdog` is none of these, because it carries an interval and an instant and no wakeup at
    /// all. Adding another wakeup field here would be a second wakeup mechanism for one cadence,
    /// and CORE-11's "exactly one timer turns into two" is the shape that mistake wears.
    ///
    /// `0` means the backstop is DISABLED BY CONFIGURATION — a first-class choice, not an absent
    /// one; see `config::ResilienceSection`. The default is `config::DEFAULT_REASSERT_SECS`.
    pub reassert_secs: u64,

    /// 🔴 **WAKE POLICY: WHICH BASIS A WAKE OR LOCK EDGE RESETS THE STATUS AGAINST.**
    ///
    /// A plain `WakeMode` read by the `CoreMsg::Wake` handler, resolved from `[wake]` at the
    /// hand-off in `src/main.rs` and supplied through [`AppState::with_wake_mode`]. It is
    /// configuration held as data, not a timer and not a channel: the edge arrives as a
    /// `CoreMsg`, and this field only says what to do with it.
    pub wake_mode: WakeMode,

    /// 🔴 **RESILIENCE-4: THE MATRIX OF THE LAST SUCCESSFULLY RECONCILED FRAME — HISTORY, NOT "NOW".**
    ///
    /// `None` until [`commit_all`] has returned `Ok` at least once. It is what the `applied` status
    /// key reports, and the whole point of having it separately from `engine.snapshot().current` is
    /// that the two answer DIFFERENT questions:
    ///
    /// ⚠️ **IT IS NOT A CACHE OF THE CURRENT FRAME.** The current frame is derived from the clock on
    /// every tick and is deliberately never stored anywhere — that is the core's own rule, and
    /// this field is not an exception to it. What lives here is the last frame the reconciler was
    /// actually able to WRITE, which is a fact about the past and cannot be re-derived from a
    /// snapshot.
    ///
    /// ⚠️ **AN UNWRITTEN FRAME IS NOT APPLIED, SO `Err` LEAVES IT ALONE.** `commit_all` records on
    /// `Ok` — including `Ok(0)`, because a clean diff means the screen already holds the frame the
    /// reconciler believes is applied, which is the one reading under which "nothing to do" and
    /// "written" agree. An `Err` returns before the store, so a failed write can never make the
    /// status surface claim a tint the compositor never received.
    ///
    /// ⚠️ **A PLAIN FIELD ON A SINGLE-OWNER STRUCT**, for the reason `location_last` is one: one
    /// writer (the loop thread, inside `commit_all`) and one reader (the same thread, on the next
    /// `StatusExtras` message). It spells none of the interior-mutability constructors
    /// `tests/daemon_lifecycle.rs` counts by name.
    pub last_committed: Option<Mat3>,

    /// 🔴 A FRAME WHOSE COMMIT FAILED AND IS STILL OWED TO THE SCREEN.
    ///
    /// `commit_all` records here when the adapter reports an error (a niri IPC
    /// read can time out AFTER the write landed, so the outcome is genuinely
    /// unknown). The next [`tick`] retries it when the engine has no fresher
    /// frame to publish; a successful commit clears it. This is what makes the
    /// resume snap survive a transient apply failure — the engine emits a snapped
    /// frame ONCE, and `Fade::poll` publishes nothing at rest, so without this
    /// field the "next tick retries" message in `CoreMsg::Resumed` was a lie.
    ///
    /// ⚠️ NOT A SECOND `last_committed`: this is a WISH that failed to land, and
    /// it never changes what `applied` reports. It spells none of the forbidden
    /// interior-mutability constructors (`tests/daemon_lifecycle.rs`).
    pub pending_commit: Option<Frame>,

    /// 🔴 **09-01 / CORE-11 + AUDIT F1: THE DEADLINE THE INSERTED TRANSITION SOURCE IS ARMED FOR.**
    ///
    /// `Some((at_utc, generation))` while a one-shot source is live in the loop, `None` when
    /// nothing is armed. It exists because a `Ping` cannot carry a deadline — the loop must
    /// remember WHICH instant the source it inserted is for, so it can tell "the deadline moved"
    /// from "the deadline is the same one, still waiting", and so a due deadline can be compared
    /// against the loop's own sample.
    ///
    /// ⚠️ **A PLAIN FIELD ON A SINGLE-OWNER STRUCT**, like `location_last` and `last_committed`:
    /// one writer ([`apply_transition_timer`]) and one reader (the same loop thread, on the next
    /// tick). That is not shared state, so it needs no lock — and LIFECYCLE-1 forbids one. It
    /// spells none of the interior-mutability constructors `tests/daemon_lifecycle.rs` counts.
    pub transition_armed: Option<TransitionTimer>,

    /// The registration token of the inserted transition source, so a re-arm can remove it.
    ///
    /// ⚠️ **WHY THE TOKEN IS KEPT AT ALL.** A moved deadline must leave EXACTLY ONE live deadline
    /// behind: the replacement source is inserted only after the previous one is removed through
    /// `LoopHandle::remove(token)`. Dropping the old `Ping` is not enough — the source stays
    /// registered in the loop until its token is removed, which is the difference between "one
    /// timer" and "two eventfds, one of them unreachable".
    pub transition_token: Option<RegistrationToken>,

    /// A deadline fires ONCE: set when the due deadline is pinged, cleared when a fresh source is
    /// armed.
    ///
    /// ⚠️ **WHY A LATCH IS REQUIRED.** The ping and the message's delivery are separated by at
    /// least one dispatch, so several 20 Hz ticks can run between "the deadline passed" and "the
    /// fired message was handled". Without the latch each of those ticks would ping again, and
    /// the engine would be told to advance once per tick.
    pub transition_fired: bool,

    /// 🔴 **11-03 / AUDIT F7: THE LAST REPORTED DAEMON-SIDE ERROR'S `Display`, `None` WHEN THE
    /// LATCH IS CLEAR.**
    ///
    /// The daemon used to discard the outcome of the fade tick and of the re-assert, so an apply
    /// error the adapter NAMED — a conflict, an unavailable surface — died in a dropped `Result`
    /// while `probe`/`status` named the same failure. [`report_error_once`] keys on this string:
    /// a DIFFERENT error prints immediately, the SAME one stays quiet, and [`note_ok`] clears it
    /// so a recurrence after a healthy pass is news again.
    ///
    /// ⚠️ **A PLAIN FIELD ON A SINGLE-OWNER STRUCT**, for the reason `location_last` is one: one
    /// writer (the loop thread, at the three reporting sites) and one reader (the same thread, at
    /// the next site). That is not shared state, so it needs no lock — and LIFECYCLE-1 forbids
    /// one. It spells none of the interior-mutability constructors `tests/daemon_lifecycle.rs`
    /// counts.
    pub last_error_report: Option<String>,
}

impl AppState {
    /// Build a state around a backend that is already boxed.
    ///
    /// ⚠️ `backend` is taken ALREADY BOXED, so the concrete type is erased at one place and `run_loop`
    /// never names a trait object's lifetime.
    pub fn new(engine: Engine, backend: Box<dyn CtmBackend>, fade_duration: Duration) -> Self {
        // 🔴 Read ONCE, before the struct literal, because `snapshot()` borrows `engine` — and
        // `engine` is MOVED into the literal on the line below. This is a DERIVED read of
        // `(anchor, to, progress_at)` and reads NO clock: `Engine::new` has never been handed a
        // sample, so `last_utc` is the engine's own default and the answer is `Idle`.
        let last_fade = engine.snapshot().fade;
        // 🔴 **06-02: THE SELECTION IS RESOLVED HERE, BEFORE THE STATE EXISTS, SO THE STATE IS
        // NEVER IN A "NOT RESOLVED YET" LIE.** `backend` is passed in already enumerated —
        // `hydrate` walked it before `run_loop` builds this — so the first resolution is against
        // the real live list rather than an empty placeholder. It runs with the DEFAULT selection
        // (`SelectionSet::all()`, an empty include), which is the quiet case: the warning machine
        // is called with `resolved == total` and stands down without printing. The real selection
        // arrives through `with_output_selection` and re-resolves immediately.
        let mut output_warning = OutputWarning::new();
        let resolved_outputs = outputs::resolve_set(
            &SelectionSet::all(),
            backend.outputs(),
            &mut output_warning,
            WarningTarget::Startup,
        );
        let outputs_snapshot = backend.outputs().iter().map(|o| o.registry_name).collect();
        // ⚠️ NOTHING IS ARMED HERE. `AppState` is built before any loop exists, and the fade tick
        // is not a slot any more: it is the loop's own `calloop::timer::Timer`, armed ONCE by
        // `run_code` when the loop exists, so no wakeup can precede a listener.
        AppState {
            engine,
            backend,
            reconciler: Reconciler::s24_8(),
            shadow: None,
            fade_duration,
            // `transition_timer` starts ABSENT and is armed only when a deadline exists; the fade
            // tick is not a slot — it is the loop's own `Timer`, armed once by `run_code`.
            transition_timer: None,
            generation: TimerGeneration(0),
            watchdog: None,
            stopping: false,
            resets: 0,
            // 🔴 LIFECYCLE-4: THE PRODUCTION WIRING IS THIS DEFAULT, AND IT IS A DEFAULT ON PURPOSE.
            // `src/main.rs`'s `run_loop` is not reachable from a test (it builds a real adapter), so a
            // closure supplied there would be unwitnessable; defaulting here makes the production path
            // and the tested path the SAME constructor. `with_destroyer` stays as the test override.
            destroyer: Some(Box::new(|backend| backend.destroy_ctm_manager())),
            // 05-05 / LOCATION-8: nothing has been forwarded yet, so there is no reference point to
            // measure the first fix against — and "no reference point" is exactly why the first fix
            // always goes through.
            location_last: None,
            // 🔴 11-02 / CORE-12(c): no recheck has run yet, so the FIRST fade tick is due — the
            // offset the process started with is re-read against the filesystem within one tick of
            // the loop starting, not trusted for the process lifetime.
            offset_checked_utc: None,
            // ⚠️ APPENDED, not interleaved, so this diff reads against the field
            // order above without anyone having to re-derive it.
            override_state: Override::None,
            // Nothing has been set by hand yet, so `manual` mode's restore target is the
            // schedule's own default until the first click.
            last_user_override: Override::None,
            // ⚠️ APPENDED, same reason. Seeded to `None` because the loop has not been handed a
            // connection yet; the first `ControlReady` fills it, and until then
            // `publish_fade_boundary` is a pure state machine (which is what makes the
            // `tests/control_thread.rs` rows possible without a bus).
            #[cfg(feature = "dbus")]
            control_conn: None,
            last_fade,
            // 06-02 / OUTPUTS-1: the default selection and the resolution computed above. A file
            // with no `[outputs]` table produces exactly this, so `AppState::new` behaves like the
            // no-config-file case rather than like a special one.
            output_selection: SelectionSet::all(),
            resolved_outputs,
            output_warning,
            outputs_snapshot,
            // ⚠️ APPENDED, same reason. RESILIENCE-2's interval defaults to the config default so a
            // state built without a file behaves exactly like a file with no `[resilience]` table.
            reassert_secs: crate::config::DEFAULT_REASSERT_SECS,
            // ⚠️ APPENDED, same reason. A state built without a file behaves exactly like a file
            // with no `[wake]` table: the schedule decides on a wake edge.
            wake_mode: WakeMode::Time,
            // 🔴 RESILIENCE-4: nothing has been reconciled yet, so there is no "applied" to report.
            // A daemon that had never committed says `"nothing yet"`, which is the honest answer —
            // NOT a warm screen it never asked for.
            last_committed: None,
            // No commit has failed yet, so there is nothing owed to the screen.
            pending_commit: None,
            // 🔴 09-01 / F1: nothing is armed before a loop exists. The first fade tick is what
            // arms the schedule's first deadline, and the slot's doc above says why each field is
            // here rather than inside the engine.
            transition_armed: None,
            transition_token: None,
            transition_fired: false,
            // 🔴 11-03 / AUDIT F7: no error has been reported yet, so the latch is clear — the
            // first failing pass prints, and an identical failure after it stays quiet until a
            // healthy pass re-arms it.
            last_error_report: None,
        }
    }

    /// Supply the config's `[outputs]` selection, and re-resolve it against the live output list.
    ///
    /// 🔴 **A BUILDER, NOT A SETTER, AND THE ITERATION IS IMMEDIATE.** `meredian run` builds the
    /// state during hydration — before the loop dispatches anything — so the first tick already
    /// holds the selection the user wrote rather than the default `new()` seeded. Waiting for the
    /// first tick would mean one iteration that tints against the WRONG selection.
    ///
    /// ⚠️ **THIS IS WHERE THE SELECTION ENTERS THE DAEMON, AND IT ENTERS AS A PLAIN VALUE.** It is
    /// not a second channel, not shared state, and not a lock: `src/main.rs` resolves it from the
    /// file it already read (`config::Loaded::outputs`) and hands it across on the way to the loop,
    /// exactly as `[location]`'s tier inputs already travel. The ONE inward `calloop` channel is
    /// untouched — `tests/location_thread.rs` still counts it at exactly one.
    pub fn with_output_selection(mut self, selection: SelectionSet) -> Self {
        self.output_selection = selection;
        self.reselect(WarningTarget::Startup);
        self
    }

    /// 🔴 **RESILIENCE-2: SUPPLY THE CONFIGURED RE-ASSERT INTERVAL, AS A PLAIN VALUE.**
    ///
    /// A builder for the same reason [`AppState::with_output_selection`] is one: `meredian run`
    /// builds the state during hydration — before the loop exists — and the value arrives from the
    /// file it already read (`config::Loaded::resilience`), not from a second parse. It is not a
    /// channel, not shared state and not a lock; the ONE inward `calloop` channel is untouched, and
    /// the loop reads this field once when it arms the re-assert source.
    ///
    /// ⚠️ **NO VALIDATION HERE, AND THAT IS DELIBERATE.** The two legal shapes (`0`, or
    /// `>= MIN_REASSERT_SECS`) were enforced by `ConfigFile::validate` before the file was handed
    /// out, so a second check here would be a second spelling of one rule — and the state is also
    /// constructed directly by tests, where the raw mapping (see `reassert_interval`) is what is
    /// under test.
    pub fn with_reassert_secs(mut self, secs: u64) -> Self {
        self.reassert_secs = secs;
        self
    }

    /// 🔴 **WAKE POLICY: SUPPLY THE CONFIGURED `[wake]` MODE, AS A PLAIN VALUE.**
    ///
    /// A builder for the same reason [`AppState::with_reassert_secs`] is one: `meredian run`
    /// builds the state during hydration, before the loop exists, and the value arrives from the
    /// file it already read (`config::Loaded::wake`), not from a second parse. It is not a
    /// channel, not shared state and not a lock; the loop reads it when a wake edge arrives.
    ///
    /// ⚠️ **NO VALIDATION HERE, AND THAT IS DELIBERATE.** The enum refused every unknown
    /// spelling at parse time, so there is nothing left to check.
    pub fn with_wake_mode(mut self, mode: WakeMode) -> Self {
        self.wake_mode = mode;
        self
    }

    /// Re-resolve the selection against the backend's live output list, and note the outcome.
    ///
    /// THE ONE PLACE the selection is resolved at runtime, and the one writer of
    /// `resolved_outputs`: both entry points — [`AppState::with_output_selection`] at startup and
    /// [`tick`] on a topology change — funnel through here, so there is one spelling of the rule.
    ///
    /// It reads the backend directly rather than taking a `&[OutputInfo]` parameter because the
    /// three borrows (`&self.output_selection`, `self.backend.outputs()`,
    /// `&mut self.output_warning`) are DISJOINT FIELDS of one struct, which the borrow checker
    /// accepts — and a `.to_vec()` snapshot here would allocate a `String` per output per call for
    /// no reader.
    pub fn reselect(&mut self, target: WarningTarget) {
        self.resolved_outputs = outputs::resolve_set(
            &self.output_selection,
            self.backend.outputs(),
            &mut self.output_warning,
            target,
        );
        self.outputs_snapshot = self
            .backend
            .outputs()
            .iter()
            .map(|o| o.registry_name)
            .collect();
    }

    /// Whether the live output set differs from the one the current resolved set was computed
    /// against — i.e. whether a `BackendEvent::OutputsChanged` WOULD have fired.
    ///
    /// 🔴 **THIS IS THE DAEMON-SIDE STAND-IN FOR `BackendEvent::OutputsChanged`, AND THE
    /// SUBSTITUTION IS MEASURED RATHER THAN CHOSEN.** Nothing in `src/` produces that event: the
    /// real adapter sends only `Conflict` (`src/adapters/hyprland.rs:185`), and
    /// `FakeBackend::push_event` is a test seam. The daemon also pumps no adapter event stream at
    /// all — `.events()` has exactly one caller in `src/`, in `src/adapters/probe.rs`, which is a
    /// reporting path and not the loop. So waiting for the event would be waiting for a signal that
    /// never arrives, and answering it would need either a SECOND inward channel (forbidden —
    /// `tests/location_thread.rs` counts the constructor at one) or a new source type this plan
    /// does not own.
    ///
    /// What IS available is 06-CONTEXT D7's own rule — "every commit enumerates all live outputs
    /// every frame; no caching of the output set across commits" — so the comparison is the honest
    /// one: the live registry names against the ones the resolution used. It is EXACT rather than
    /// conservative, so a selection that names one of three outputs does not report a change on
    /// every tick, and `reselect` runs on a real topology change and at no other time.
    pub fn outputs_changed(&self) -> bool {
        let live = self.backend.outputs().iter().map(|o| o.registry_name);
        !live.eq(self.outputs_snapshot.iter().copied())
    }

    /// Override the manager destroyer [`AppState::new`] installs — the TEST seam.
    ///
    /// Production gets the `CtmBackend::destroy_ctm_manager` forwarder by default; this exists so
    /// an offline witness can supply its own closure (e.g. one that also drains a notify socket).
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
            eprintln!(
                "meredian: could not signal STOPPING=1 to systemd ({e}); shutting down anyway"
            );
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
pub fn start_after_hydration(
    mut state: AppState,
    status: &str,
    startup: location::StartupInputs,
) -> std::process::ExitCode {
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
    // so the slot stays `None` — see `notify.rs` on why no default is invented.
    //
    // ⚠️ **THE PING IS SENT FROM THE TICK, NOT FROM HERE.** This arms the slot: the interval
    // `WATCHDOG_USEC / 3` (the one-third rule) and the instant the clock was last read. The 20 Hz
    // fade tick services it — [`service_watchdog`] compares the tick's own already-read sample
    // against the stored instant and pings when the interval has passed — so the granularity is
    // 50 ms rather than exact, which is well inside the one-third rule.
    state.watchdog = notify::watchdog_interval().map(|interval| (interval, now_utc()));
    if state.watchdog.is_none() {
        eprintln!(
            "meredian: no WATCHDOG_USEC in the environment, so no watchdog timer is armed — a \
             fabricated cadence would be reporting liveness nobody asked about"
        );
    }
    ExitCode::from(run_code(state, startup))
}

/// 🔴 LIFECYCLE-5 / AUDIT F4: SERVE THE WATCHDOG FROM THE FADE TICK.
///
/// The interval is `WATCHDOG_USEC / 3` (the one-third rule), so a ping is due when the sample's
/// civil instant is at least that far past the last one. `None` means systemd exported no
/// interval: NOTHING is pinged, because a fabricated cadence would report liveness nobody asked
/// about. `sample` is the caller's already-read clock — this reads no clock of its own, which is
/// what lets [`tick`] call it without breaking "`tick` reads no clock".
///
/// Returns `true` exactly when a ping was due and attempted, so a caller (or a test) can count the
/// cadence without watching the transport.
pub fn service_watchdog(state: &mut AppState, sample: TimeSample) -> bool {
    let Some((interval, last)) = state.watchdog else {
        return false;
    };
    let due = sample
        .utc_now
        .signed_duration_since(last)
        .to_std()
        .map(|elapsed| elapsed >= interval)
        .unwrap_or(false);
    if !due {
        return false;
    }
    if let Err(e) = notify::watchdog_ping() {
        // The interval HAS passed and systemd is listening (NOTIFY_SOCKET was set, or the send
        // would have been a no-op) — a failed datagram is news, never silence.
        eprintln!("meredian: could not ping the watchdog ({e}); the daemon keeps running");
    }
    state.watchdog = Some((interval, sample.utc_now));
    true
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
///
/// 🔴 **THE DURATION FOLLOWS THE DIRECTION OF THE FADE THE SHADOW MIRRORS.** The shadow is rebuilt
/// from the snapshot a restart hands over, and the boundary that governs it is named by the STORED
/// phase — the same read `startup_fade::boundary_for` makes: `Night` ⇒ the `on` boundary ⇒ a WARMING
/// fade (`warm_secs`), `Day` ⇒ the `off` boundary ⇒ a COOLING fade (`cool_secs`), each falling back
/// to `duration_secs`. Without this the shadow would reconstruct an override-configured fade on the
/// base duration and resume at the wrong progress — the one way the resume could disagree with a
/// daemon that never restarted.
pub fn seed_shadow(state: &mut AppState, now: DateTime<Utc>, fade: FadeConfig) -> bool {
    let snapshot = state.engine.snapshot();
    let warm = snapshot.schedule.phase == crate::core::phase::Phase::Night;
    match startup_fade::reconstruct(&snapshot, now, fade.duration_for(warm)) {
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
// CONTROL-2's SIGNAL CLAUSE — the fade-boundary rule, as a PURE function
// ---------------------------------------------------------------------------

/// Classify the move from one fade state to the next as a boundary EDGE.
///
/// `Some(true)` = a fade STARTED (terminal → fading). `Some(false)` = a fade ENDED
/// (fading → terminal). `None` = nothing crossed.
///
/// ## 🔴 WHY A COMPARISON AND NOT A WATCH ON `Fading*`
///
/// The fade machine changes on **two different loop-thread sites**, and this was MEASURED by
/// reading every `Engine::handle` arm rather than inferred:
///
/// * **START** happens only inside `handle_core_msg` — `SetOverride` runs
///   `Input::OverrideChanged`, which calls `fade.retarget` at `src/core/engine.rs:769`, and
///   `TransitionFired` calls `fade.begin` at `:651`.
/// * **END** is observable only at the next read after `anchor + duration` — naturally inside
///   `tick`'s `FadeTick` handle.
///
/// So a before/after comparison around the `FadeTick` handle alone would see the END and **MISS
/// the START**. That is why this is a function of TWO states and why it is called after EVERY
/// `engine.handle` the loop runs.
///
/// ## 🔴 RECORDED NARROWING, DELIBERATE AND NOT AN OVERSIGHT
///
/// `04-CONTEXT.md:137` lists FOUR emission triggers: fade begins, fade completes, "once for an
/// immediate non-animated change", and not per tick. This function fires on the first two only.
/// The **third** — a `snap_to` discontinuity that lands while the machine is ALREADY resting
/// (`Idle → Night`, `Night → Idle`) — emits nothing, because no fade crossed anything.
///
/// That is a deliberate narrowing to the two triggers `04-VERIFICATION` gap 3 and `04-UAT` test 11
/// actually name ("fade start/end"). Widening it here would be new behaviour nobody measured, and
/// gap 3 does not ask for it. Recorded in `04-06-SUMMARY.md` too, so the next reader sees a
/// decision rather than an absence.
pub fn fade_edges(pre: FadeState, post: FadeState) -> Option<bool> {
    let pre_fading = matches!(pre, FadeState::FadingIn | FadeState::FadingOut);
    let post_fading = matches!(post, FadeState::FadingIn | FadeState::FadingOut);
    match (pre_fading, post_fading) {
        (false, true) => Some(true),  // terminal -> fading: a fade BEGAN
        (true, false) => Some(false), // fading -> terminal: a fade COMPLETED
        // Both fading (a retarget, including the mid-fade reversal CONTROL-9 is built on) or both
        // terminal (a snap that crossed nothing): no milestone, so no broadcast.
        _ => None,
    }
}

/// Broadcast `StateChanged(enabled, t)` when — and ONLY when — a fade boundary just crossed.
///
/// ⚠️ **A NO-OP TRANSITION IS SILENT, and that is the feature.** `fade_edges` returns `None` for
/// every non-crossing pair, and a `control_conn` of `None` (no bus yet) makes the whole helper a
/// pure state machine — which is exactly what lets `tests/control_thread.rs` exercise the boundary
/// rule with no bus at all.
///
/// ⚠️ **WHY `state.engine.snapshot()` IS NOT A SECOND CLOCK READ.** `snapshot()` derives `fade`
/// from `self.last_utc`, the sample the handler already carried into `engine.handle`. So the
/// one-sample rule (`src/daemon.rs:374-376`) holds: this helper reads no clock and introduces no
/// drift.
///
/// ⚠️ **WHY `Err` ONLY PRINTS.** A broadcast with no subscribers, or over a connection that has
/// gone away, must not stop the loop — the same posture M101 records for `serve_control_plane`
/// and the same one the `ask()` doc takes in `src/control/mod.rs`. The fade itself has already
/// happened either way, so failing here would report a completed transition as a failed one.
fn publish_fade_boundary(state: &mut AppState) {
    let post = state.engine.snapshot().fade;
    let edge = fade_edges(state.last_fade, post);
    // ⚠️ `last_fade` advances UNCONDITIONALLY and in BOTH feature configurations: it is a
    // `FadeState` with no D-Bus in it, and the no-dbus closure still has to advance it or the
    // first build with `dbus` enabled would see a bogus edge.
    state.last_fade = post;

    // ⚠️ THE cfg PAIR IS REQUIRED, not decorative: with `--no-default-features
    // --features backend-hyprland` the binding would be unused, and an unused binding is an ERROR
    // under `-D warnings`. Same shape as `start_secondary_thread`'s existing pair.
    #[cfg(feature = "dbus")]
    if let Some(edge) = edge {
        let t = if edge { 0.0 } else { 1.0 };
        // The declared signal's argument order is `(enabled, t)`.
        let body = (state.override_state.enabled(), t);
        if let Some(conn) = state.control_conn.as_ref()
            && let Err(e) = conn.emit_signal(
                None::<&str>,
                control::BUS_PATH,
                control::IFACE_NAME,
                control::SIGNAL_NAME,
                &body,
            )
        {
            eprintln!(
                "meredian: could not broadcast the fade boundary ({e}); the fade itself \
                       is unaffected"
            );
        }
    }
    // Nothing to broadcast: a crossing with no connection yet (the startup window — see the
    // `ControlReady` doc), a no-op transition, or a no-dbus build. `edge` is consumed above.
    #[cfg(not(feature = "dbus"))]
    let _ = edge;
}

// ---------------------------------------------------------------------------
// 06-03 / OUTPUTS-5 — D3's pre-mutation gate, as one decision before the first commit
// ---------------------------------------------------------------------------

/// What the clone-consistency check decided, and what the daemon must therefore do.
///
/// 🔴 **THE THREE ARMS ARE THREE DIFFERENT USER-FACING OUTCOMES, AND FOLDING ANY TWO OF THEM IS
/// THE FAILURE THIS PLAN EXISTS TO PREVENT.**
///
/// | Arm | What it means | What the daemon does |
/// |---|---|---|
/// | [`Validated`](Self::Validated) | the source was read and no group carries two requested members | run |
/// | [`Skipped`](Self::Skipped) | the source could not read the compositor's mirrors | run, **with a warning** |
/// | [`Divergent`](Self::Divergent) | one clone group carries more than one directly requested member | exit 4, **before any tint** |
///
/// [`Skipped`](Self::Skipped) is the arm that makes 06-CONTEXT.md D4 real: a host with no
/// `hyprctl` — niri, sway, GNOME, KDE, a container — is **accepted**, never silently passed
/// (the warning says the check did not run) and never rejected on a fabricated group (there is
/// no group to disagree with).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorGate {
    Validated,
    Skipped { reason: String },
    Divergent { group: String, members: Vec<String> },
}

impl MirrorGate {
    /// Whether the request may proceed.
    pub fn is_accepted(&self) -> bool {
        !matches!(self, Self::Divergent { .. })
    }

    /// Whether the check was skipped rather than run.
    pub fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped { .. })
    }

    /// The group and its members, when the request is divergent.
    pub fn divergent(&self) -> Option<(&str, &[String])> {
        match self {
            Self::Divergent { group, members } => Some((group, members)),
            _ => None,
        }
    }
}

/// Run D3's gate over the selection, the live output list and the injected topology.
///
/// # WHY IT IS A FUNCTION OF THREE THINGS AND NOT OF THE STATE
///
/// It is called before `AppState` exists — `merge_loop` calls it after the backend is built and
/// before hydration, which is the only position that satisfies "enumeration completes, then
/// validate, then mutate". So it takes exactly what it needs and holds nothing, which also makes
/// it a pure judgement a test can drive with an injected topology and no compositor.
///
/// # THE ORDER OF THE TWO CHECKS IS LOAD-BEARING
///
/// Availability is asked FIRST, and a source that could not look short-circuits to
/// [`MirrorGate::Skipped`] without ever consulting the group map. That is deliberate: an
/// unavailable source has an EMPTY map, so running the divergence check anyway would return
/// `Divergence::None` and produce the confident "validation passed" of a check that never ran —
/// which is a silent pass by another name.
pub fn mirror_gate(
    selection: &SelectionSet,
    outputs: &[OutputInfo],
    topology: &dyn OutputTopology,
) -> MirrorGate {
    match topology.availability() {
        Availability::Absent { reason } => MirrorGate::Skipped { reason },
        Availability::Reported => match validate_no_divergent_clones(
            &outputs::requested_names(selection, outputs),
            topology,
        ) {
            Divergence::None => MirrorGate::Validated,
            Divergence::Divergent { group, members } => MirrorGate::Divergent { group, members },
        },
    }
}

// ---------------------------------------------------------------------------
// 06-04 / 06-06 / OUTPUTS-7 / OUTPUTS-1 / P-6 — the commit path
// ---------------------------------------------------------------------------

/// 🔴 **06-04 / 06-06 / OUTPUTS-7 / OUTPUTS-1 / P-6 — THE COMMIT PATH. A FRAME REACHES THE
/// COMPOSITOR HERE; THE RESOLVED SET DECIDES EACH OUTPUT'S PAYLOAD AND THE ENUMERATION DECIDES
/// THE WRITE SET.**
///
/// # THE TWO QUESTIONS THE CODE MUST KEEP APART — AND WHICH ONE DECIDES WHAT
///
/// * the RESOLVED SET ([`AppState::resolved_outputs`], 06-02/06-03) decides each output's
///   **PAYLOAD**: an output in the set receives the frame's matrix, and every output NOT in the
///   set receives the IDENTITY matrix — inside ONE commit, so `include`/`exclude` are a pixel
///   fact and an excluded monitor stays neutral because identity is WRITTEN to it;
/// * the ENUMERATION (the reconciler and the adapter, on the far side of this call) decides the
///   **WRITE SET**: every live output the adapter reports AT THE MOMENT OF THE CALL. It is read
///   per commit and never cached.
///
/// A name in the resolved set that is not live is IGNORED: the write set is the adapter's live
/// enumeration, never the selection.
///
/// # THE ENUMERATION, AND WHERE IT ACTUALLY LIVES
///
/// "Every commit enumerates all live outputs" is P-6's sentence, and the enumeration it names
/// happens on the far side of [`Reconciler::reconcile`]: that function lists the adapter's live
/// outputs on EVERY call to decide whether anything needs writing, and the adapter iterates the
/// same live list to issue the writes. This function is therefore deliberately a thin
/// pass-through — a NAMED seam, not a second enumeration — and the property to hold onto is
/// NEGATIVE: nothing here may consult a CACHED output set for the WRITE SET. The selection is
/// derived here, per call, and it decides only each output's *payload*.
/// [`AppState::outputs_snapshot`] and [`AppState::resolved_outputs`] answer different questions
/// ("did the topology change?" / "which outputs did the user select?"), and neither may ever
/// decide what a commit *writes*. A stale set here is exactly how a hotplugged monitor is left
/// neutral, or how an unplugged one is written forever.
///
/// # "ABSENT ⇒ IDENTITY" (P-6) — THE PROTOCOL'S RULE, AND WHY WE NEVER RELY ON IT
///
/// Hyprland's `commit` resets any output not set in that frame to an **identity** matrix
/// (BACKEND-6, quoted in the adapter's `apply_selection`). So an output "absent" from a commit
/// does not keep a stale or arbitrary tint — it goes neutral, which is this phase's failure mode
/// wearing a different name. The rule is therefore: write every live output, every commit; the
/// "this output is not selected" case is spoken as the IDENTITY matrix written to it — never as
/// an omission. `tests/output_commit_all.rs` pins the per-frame count and the per-output
/// payloads.
pub fn commit_all(state: &mut AppState, frame: &Frame) -> Result<usize, AdapterError> {
    // The RESOLVED SET is the payload decision, derived HERE, per call: the reconciler turns it
    // into per-output payloads (selected → the frame, complement → identity) and the adapter
    // writes every live output in one commit.
    let selected: Vec<u32> = state
        .resolved_outputs
        .outputs
        .iter()
        .map(|o| o.registry_name)
        .collect();
    // ⚠️ `?` BEFORE the bookkeeping, and that ORDER IS THE HONESTY CONTRACT. An `Err` returns here,
    // so a frame the adapter could NOT write never reaches `last_committed` and can never be
    // reported as `applied`. That is the whole difference between this field and a cache of "what
    // the engine wanted": the wanted frame is a wish, and only the reconciled one is a fact.
    match state
        .reconciler
        .reconcile(&mut *state.backend, frame, &selected)
    {
        Ok(written) => {
            // 🔴 ON `Ok` — **INCLUDING `Ok(0)`** — AND THE `Ok(0)` HALF IS THE SUBTLE ONE. Zero writes
            // means the reconciler's diff found every live output already carrying this frame's payload:
            // the screen DOES hold the frame the daemon believes is applied, so "applied" is true and
            // recording it is correct. The reading where `Ok(0)` would mean "nothing happened, report
            // nothing yet" would make `applied` a count of writes rather than a statement about the screen,
            // and a daemon between two identical frames would flip back to `"nothing yet"` for no reason a
            // user could see.
            state.last_committed = Some(frame.matrix);
            // A frame that actually landed (or was confirmed already applied) supersedes any
            // older failed frame owed to the screen.
            state.pending_commit = None;
            Ok(written)
        }
        Err(e) => {
            // 🔴 KEEP THE FRAME. `Fade::poll` emits nothing at rest, so a failed resume snap
            // (or a failed override write) would otherwise be lost forever — the next tick
            // has no frame to retry with. `last_committed` stays untouched: a wish that
            // failed to land is still not a fact about the screen.
            state.pending_commit = Some(*frame);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// RESILIENCE-4 / RESILIENCE-5 — the three honest status strings
// ---------------------------------------------------------------------------

/// 🔴 **WHY `verified` IS A `String` AND NOT A `bool`.** P-5 forbids reporting a silent no-op as
/// success, and the only place a reader can learn that a write was NOT confirmed is the status
/// surface itself. A boolean can say `true` or `false`; `true` is indistinguishable from the very
/// success the requirement forbids, and `false` cannot name a reason. So the value carries BACKEND-9's
/// literal family — `applied, not verifiable (<reason>)`, the same wording
/// `src/adapters/probe.rs`'s `self_test` produces — and no value this type can hold is a bare
/// success word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusExtras {
    /// `"warm"` when the engine's TARGET matrix is non-identity, else `"neutral"`.
    pub desired: String,
    /// `"warm"` / `"neutral"` from the last successfully reconciled frame, or `"nothing yet"`.
    pub applied: String,
    /// BACKEND-9's `applied, not verifiable (<reason>)`, or `"nothing applied yet"`.
    pub verified: String,
}

/// 🔴 **BACKEND-9'S REASON, AS A CONSTANT, AND IT NAMES WHAT TO RUN INSTEAD.**
///
/// P-17 forbids the daemon spawning a read-back process per tick, so continuous verification is
/// not claimed and never implied. The probe's behavioural self-test IS the verification
/// instrument, and its outcome is what `meredian probe`'s `verify:` line reports
/// (`VerifyOutcome::summary()`, unchanged). A status string that said only "not verifiable" would
/// leave a user with a dead end; this one names the command.
pub const NOT_VERIFIABLE_REASON: &str =
    "the daemon never spawns a read-back; run `meredian probe` for the behavioural self-test";

/// "warm" when the matrix is not identity, "neutral" when it is.
///
/// ⚠️ **ONE FUNCTION, BOTH CALL SITES, AND THAT IS THE POINT.** `desired` and `applied` are read
/// from two DIFFERENT matrices — the engine's target and the last reconciled frame — and if each
/// spelled its own test they would eventually disagree about what "warm" means, which is precisely
/// the disagreement a user would then read as a tint state. One predicate means the two fields are
/// comparable by construction.
pub fn describe_matrix(m: &Mat3) -> &'static str {
    if m.is_identity() { "neutral" } else { "warm" }
}

impl AppState {
    /// 🔴 **THE MATRIX THE ENGINE IS CURRENTLY AIMING AT — AND THE PLAN'S LITERAL FORMULA WAS
    /// MEASURED WRONG, SO THIS IS NOT `snapshot().target`.**
    ///
    /// `07-03-PLAN.md` writes `desired` as `describe_matrix(&state.engine.snapshot().target)`, and
    /// `Snapshot::target` is — MEASURED, `src/core/engine.rs:834` — **always `self.tint_target`**, the
    /// matrix the CONFIGURATION produces. It is a constant for the whole process lifetime: it does not
    /// move when the schedule crosses sunrise or sunset, and it does not move when the user applies an
    /// override. Under that formula `desired` could never read `neutral` for a warm-tint config, so
    /// the plan's own must-have — *"mid fade-out, desired reads neutral while applied still reads
    /// warm"* — would have been **unreachable at runtime**, and the roadmap's success criterion for
    /// RESILIENCE-4 would have shipped unmeetable.
    ///
    /// ## WHAT IS READ INSTEAD, AND WHY IT IS THE SAME ENGINE'S OWN TABLE
    ///
    /// Two public fields, no `src/core/` change, and each is already loop-owned:
    ///
    /// - **`Snapshot::phase`** — the engine's own `schedule.phase_at(last_utc)`, the same read
    ///   `snap_after_discontinuity` uses to decide
    ///   `self.fade.snap_to(wants_tint(night), self.tint_target)`. G-5
    ///   fixes the phase to flip exactly when the fade BEGINS, so this is what "the engine wants warm
    ///   right now" means on the wire.
    /// - **`AppState::override_state`** — the loop's own copy, consulted through
    ///   [`Override::wants_tint`] (`src/core/engine.rs`), the SAME predicate every engine target
    ///   arm uses. `None` follows the phase; a pin imposes its own value in either lifetime.
    ///
    /// ⚠️ **THE PREDICATE IS SHARED PRECISELY BECAUSE THIS USED TO BE A RESTATEMENT.** The old
    /// version mirrored a `match` that lived in `src/core/`, which was a drift risk recorded rather
    /// than hidden. Calling the engine's own helper removes the second copy: a new pin combination
    /// changes `wants_tint`, and both the fade direction and `desired` move together.
    /// `status_honesty`'s state enumeration still walks override/phase combinations and asserts
    /// each field's word.
    pub fn desired_matrix(&self) -> Mat3 {
        let snapshot = self.engine.snapshot();
        // The pin model's one predicate: `None` follows the phase, a pin imposes its own
        // value in either lifetime. Shared with the engine's target arms, so `desired`
        // cannot drift from the fade direction.
        if self
            .override_state
            .wants_tint(snapshot.phase == crate::core::phase::Phase::Night)
        {
            snapshot.target
        } else {
            Mat3::IDENTITY
        }
    }

    /// RESILIENCE-4 / RESILIENCE-5's three honest strings, built in ONE place.
    ///
    /// 🔴 **THIS IS A PURE READ OF LOOP STATE.** It reads no clock, spawns nothing and touches no
    /// backend — `ControlPlane::status_extras` reaches it by posting [`CoreMsg::StatusExtras`], and
    /// `handle_core_msg` answers from the loop thread like `Snapshot` and `OverrideQuery` do. That is
    /// LIFECYCLE-1's rule: if a handler cannot reach the state, the answer is a channel.
    ///
    /// ⚠️ **THE FIELD PAIRS ARE READ FROM DIFFERENT SOURCES ON PURPOSE.** `desired` comes from
    /// [`AppState::desired_matrix`] — what the engine is aiming at NOW. `applied` comes from
    /// `last_committed`, the last frame the reconciler actually WROTE. Reading `applied` from
    /// `engine.snapshot().current` instead would make the two fields equal by construction and the
    /// distinction the roadmap's success criterion asks for — observable disagreement mid fade-out
    /// — would be unobservable.
    pub fn status_extras(&self) -> StatusExtras {
        let desired = describe_matrix(&self.desired_matrix()).to_string();
        let applied = self
            .last_committed
            .map(|m| describe_matrix(&m).to_string())
            // ⚠️ `"nothing yet"`, NOT `"neutral"`. A neutral screen and a screen nothing has ever
            // been asked to tint are different facts, and collapsing them would make the very first
            // `meredian status` of a fresh daemon claim the schedule had already faded out.
            .unwrap_or_else(|| String::from("nothing yet"));
        let verified = match self.last_committed {
            Some(_) => format!("applied, not verifiable ({NOT_VERIFIABLE_REASON})"),
            // ⚠️ `"nothing applied yet"`, NOT a bare success and NOT `"verified"`. Nothing was
            // applied, so there is nothing to be unable to verify.
            None => String::from("nothing applied yet"),
        };
        StatusExtras {
            desired,
            applied,
            verified,
        }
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
    // 0. 🔴 06-02 / OUTPUTS-1: REFRESH THE SELECTION BEFORE ANYTHING READS IT.
    //
    //    A hotplug changes which outputs exist, so the selection that was right 50 ms ago may now
    //    resolve to nothing — and a selection that resolves to nothing must fall back to ALL with
    //    a warning rather than leave the new monitor neutral.
    //
    //    ⚠️ GUARDED, NOT UNCONDITIONAL. `reselect` is called only when the live set actually
    //    differs, because the fallback warning is EVENT-DRIVEN (06-CONTEXT D2). The guard also
    //    keeps the common case at one allocation-free comparison instead of a resolve.
    //
    //    ⚠️ IT READS NO CLOCK. `daemon_lifecycle` asserts `tick` contains no clock read at all,
    //    and this step reads only the backend's own output list — which is precisely the "enumerate
    //    every frame, cache nothing" rule that makes the comparison possible.
    //
    //    🔴 **06-06: THE POSITION IS NOW WITNESSED — IT IS LOAD-BEARING, NOT DECORATION.** The
    //    resolved set is an INPUT to the work below: [`commit_all`] derives each output's PAYLOAD
    //    from it. If this re-resolution moved BELOW the reconcile, the commit would run against
    //    the STALE resolved set — a hotplug tick under the all-selection would write IDENTITY to
    //    the newcomer the fresh set names, which is exactly the neutral-monitor outcome OUTPUTS-7
    //    forbids. `a_returning_monitor_is_framed_immediately_even_when_its_registry_name_is_reused`
    //    asserts the newcomer's payload, so mutation M4 (the reselect/invalidate calls moved below
    //    the reconcile, the `topology_changed` capture kept in place) turns it RED: the recorded
    //    M24 survivor is closed.
    //
    //    (History, kept honest: until the seam landed, nothing in `tick` read the resolved set, so
    //    M24 — moving this whole block to the tail — left the suite GREEN. The position was a
    //    decision about where the consumer would be; 06-06 landed the consumer.)
    //
    //    🔴 **06-04: THE GUARD'S ANSWER GAINED A CONSUMER — STEP 3b'S COMMIT.** `topology_changed`
    //    is captured HERE, before `reselect` overwrites the snapshot it is computed from, and read
    //    again at step 3b, where a silent engine's frame is replaced by the CURRENT matrix so a
    //    newcomer is framed by THIS tick. That is also why the capture cannot simply move below the
    //    reconcile: the flag has to be known before the commit runs, and moving the whole block
    //    would put it after the step that reads it.
    let topology_changed = state.outputs_changed();
    if topology_changed {
        state.reselect(WarningTarget::ResolvedSetChanged);
        // 🔴 **06-04: AND THE PER-OUTPUT APPLIED CACHE DROPS WITH THE SAME EVENT.** A monitor
        // that unplugs and plugs back in can reuse its `wl_registry` global name — which is
        // exactly the key [`Reconciler`] diffs by — so a surviving `applied` entry would make
        // the returning monitor diff as "already applied" against its predecessor's payload,
        // and the commit would SKIP it. That is the one outcome OUTPUTS-7 forbids: a newcomer
        // "is treated as new ... never as a stale entry with the old CTM". `invalidate`'s own
        // doc names this call site ("used on reconnect and on `BackendEvent::OutputsChanged`");
        // this is the daemon-side half, wired to the daemon's own topology signal. The next
        // commit therefore rewrites every live output with the current frame — which is also
        // OUTPUTS-7's "after a hotplug every live output carries the current tint".
        state.reconciler.invalidate();
    }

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

    // 3b. 🔴 06-04 / OUTPUTS-7: A TOPOLOGY CHANGE FRAMES THE NEWCOMER **NOW**.
    //
    //     `Fade::poll` publishes only while something is moving. At rest — Night arrived, or Idle
    //     — the engine emits `None` on every tick, so a monitor that plugs in at that moment would
    //     keep whatever the compositor holds until the next state change, which is up to a whole
    //     day away. When the live set changed THIS tick and nothing else had a frame, the CURRENT
    //     matrix is committed instead.
    //
    //     ⚠️ THE SAME COMMIT PATH, NOT A SECOND ONE, and that is the load-bearing half: the frame
    //     goes through [`commit_all`], which enumerates the adapter's live outputs at call time —
    //     so the newcomer is written together with every existing output, and the protocol's
    //     reset-to-identity can never be what decides a monitor's colour. When the engine DID have
    //     a frame (a fade in flight), it is committed as usual: the reconciler sees the newcomer
    //     unapplied and the write covers every live output in ONE commit — no double write, which
    //     `tests/output_commit_all.rs` pins by count.
    let frame = match frame {
        Some(f) => Some(f),
        None if topology_changed => Some(current_frame(state, sample.utc_now)),
        // 🔴 A FAILED COMMIT IS RETRIED HERE. The engine publishes nothing at rest, so
        // without this branch a one-shot frame (the resume snap, or the frame an
        // override change emitted) disappears on error and "the next tick retries"
        // in the journal is false. `commit_all` re-stores the frame if this retry
        // fails too, and clears it on success.
        None => state.pending_commit.take(),
    };

    // 4. Reconcile — through [`commit_all`], the one named commit path. An apply error must reach
    //    the caller and ONLY the caller can decide whether to retry. NEVER swallowed into
    //    "nothing changed".
    let committed = match frame {
        Some(f) => commit_all(state, &f),
        None => Ok(0),
    };
    // 🔴 04-06: the fade END boundary is only ever observable HERE, at the poll that follows
    // `anchor + duration`. It is called AFTER the reconcile so a failing adapter write cannot
    // swallow the boundary — the fade DID complete either way.
    //
    // ⚠️ `TickOutcome` is DELIBERATELY UNCHANGED. `run_code`'s fade-tick callback reads
    // `outcome.committed` through the once-per-distinct-error latch ([`report_error_once`]) and
    // nothing else, so growing the struct would widen every construction site for a field nobody
    // reads.
    publish_fade_boundary(state);
    // 🔴 10-02 / LIFECYCLE-5 + AUDIT F4: THE WATCHDOG IS SERVED FROM THIS TICK.
    //
    //    Not from a timer: the slot is an interval and an instant, not a deadline, and `calloop`
    //    has no periodic timer object for this — the 20 Hz fade tick IS the crate's existing
    //    cadence observer, and a second wakeup mechanism for one cadence is the shape CORE-11's
    //    doc warns about. The ping's granularity is 50 ms, well inside the one-third rule.
    let _ = service_watchdog(state, sample);
    TickOutcome {
        committed,
        shadow_dropped,
    }
}

/// 🔴 **06-04 / OUTPUTS-7 — THE CURRENT MATRIX, AS A FRAME, WHEN NOTHING IS MOVING.**
///
/// [`Fade::poll`] returns `None` at rest (no anchor ⇒ no ramp ⇒ nothing to publish), so the
/// engine cannot hand [`tick`] the value the screen currently holds. A hotplug still owes the
/// newcomer that value, and this reads it from the same place `tick` reads a live frame from:
///
/// * while a startup shadow is live it OWNS the fade (`src/startup_fade.rs`), so the shadow's
///   own `matrix_at`/`progress` are the current values;
/// * otherwise the engine's [`Snapshot::current`](crate::core::engine::Snapshot) IS
///   `Fade::matrix_at(last_utc)`, and the raw ramp parameter is curve-applied here exactly as
///   `Fade::poll` applies it — `Frame.progress` is defined as the curve-applied value.
///
/// ⚠️ **NEVER STORED.** There is deliberately no "current frame" field on [`AppState`]: a stored
/// copy would be the cached snapshot P-6 forbids, and it would go stale the moment a fade moved
/// between writes. One read, one commit, dropped.
fn current_frame(state: &AppState, at: DateTime<Utc>) -> Frame {
    match state.shadow.as_ref() {
        Some(shadow) => Frame {
            matrix: shadow.matrix_at(at),
            domain: ColorDomain::LinearLight,
            progress: shadow.progress(at).clamp(0.0, 1.0),
        },
        None => {
            let snap = state.engine.snapshot();
            Frame {
                matrix: snap.current,
                domain: ColorDomain::LinearLight,
                progress: snap.curve.apply(snap.progress).clamp(0.0, 1.0),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// reassert — RESILIENCE-2/3, the periodic backstop
// ---------------------------------------------------------------------------

/// 🔴 **RESILIENCE-2: HOW MANY SECONDS THE RE-ASSERT BACKSTOP IS, OR WHETHER IT EXISTS AT ALL.**
///
/// `0` is the DISABLED value and it is a first-class answer rather than a missing one — a user
/// who does not want the periodic pass says so explicitly, in the config file, where a reviewer
/// can see it. Every other value is a real interval.
///
/// ⚠️ **THIS IS THE RAW MAPPING AND NOT THE VALIDATION.** There is deliberately NO floor here:
/// the floor lives in `config::validate_resilience`, where the error message can name
/// `resilience.reassert_secs`, the offending value and `MIN_REASSERT_SECS` together. A second
/// clamp here would be a second rule with no error message, and it would silently turn a typo into
/// a different interval instead of rejecting it. `reassert_interval(1) == Some(1s)` is therefore
/// the CORRECT answer and `tests/reassert.rs` pins it.
///
/// A pure function over a `u64` with no clock and no state — which is what makes the whole
/// enable/disable decision testable without an `EventLoop`.
pub fn reassert_interval(secs: u64) -> Option<StdDuration> {
    match secs {
        0 => None,
        n => Some(StdDuration::from_secs(n)),
    }
}

/// 🔴 **RESILIENCE-2: ONE RE-ASSERT PASS — RE-RESOLUTION + RE-ENUMERATION + RECONCILE.**
///
/// P-7 is that the CTM resets SILENTLY on DPMS/modeset/compositor restart, and only Hyprland
/// tells us anything. So the backstop does the only three things that can answer it: ask the
/// adapter what happened, re-derive what should be true, and reconcile the difference.
///
/// # ⚠️ THE DIFF IS THE SKIP
///
/// **This function never forces a write.** There is no "force", no "rewrite everything", and no
/// unconditional commit in this body: the reconcile goes through [`commit_all`], so a clean diff
/// (`desired == applied` for every live output) writes NOTHING and commits NOTHING. That is not an
/// optimisation — it IS RESILIENCE-2's "skips when `desired == applied`", implemented as the
/// reconciler's own behaviour rather than as a second code path that could disagree with it. A
/// re-assert that forced writes would put a full commit on the wire every 300 s forever, to a
/// screen that is already correct.
///
/// # THE THREE STEPS, AND WHY THAT ORDER
///
/// 1. **The manager-loss path FIRST.** [`CtmBackend::resync`] dispatches whatever the compositor
///    has already sent — that round trip is the ONLY thing that can deliver a `global_remove` —
///    and re-binds a manager that went away. A reported reset means the compositor's applied
///    state went with it, so the reconciler's applied map is a lie and must be dropped
///    ([`Reconciler::invalidate`]). This is 06-04's rule on a second signal, and it is the SAME
///    invalidation a topology change already performs — one mechanism, two callers.
///
/// 2. **Re-enumeration**, by exactly the comparison [`tick`] uses. A manager rebind also refreshes
///    the adapter's published output list, so the same `outputs_changed()` comparison now answers
///    HONESTLY about the post-resync world. A changed set re-resolves the selection and drops the
///    applied map (06-04 again, one call site each).
///
/// 3. **Re-resolution + reconcile through the ONE commit path.** `current_frame` is the same
///    never-stored derivation [`tick`] uses, so a re-assert cannot commit a frame that differs
///    from what the next tick would have committed.
///
/// ⚠️ **IT IS NOT [`tick`], AND THAT IS DELIBERATE.** `tick` samples the ENGINE (`Input::FadeTick`),
/// which is the 20 Hz fade driver; a re-assert must not become a second fade driver, and it must
/// not consume or advance the engine's transition state. This pass reads the engine's CURRENT
/// matrix — what the screen should already be holding — and reconciles against it. Calling `tick`
/// here would also publish fade boundaries on a 300 s cadence, which is a lie about cadence.
pub fn reassert(state: &mut AppState, sample: TimeSample) -> TickOutcome {
    // 1. Manager-loss path FIRST: resync dispatches pending registry events and re-binds a lost
    //    manager. A reported reset forgets the applied map.
    let manager_reset = state.backend.resync();
    if manager_reset {
        state.reconciler.invalidate();
    }
    // 2. Re-enumeration: after resync, the adapter's published list is fresh, so the SAME
    //    comparison tick() uses answers honestly. A change re-resolves the selection and drops
    //    the applied map (the 06-04 rule, one call site each).
    let topology_changed = state.outputs_changed();
    if topology_changed {
        state.reselect(WarningTarget::ResolvedSetChanged);
        state.reconciler.invalidate();
    }
    // 3. Re-resolution + reconcile through the ONE commit path. `current_frame` is the same
    //    never-stored derivation tick() uses.
    let frame = current_frame(state, sample.utc_now);
    let committed = commit_all(state, &frame);
    // ⚠️ `shadow_dropped` is FALSE and is not derived: this pass performs NO hand-off, so the field
    // would have no honest value to carry. `TickOutcome` is the shape the loop already consumes,
    // and an explicitly-wrong `true` would be worse than an honest `false`.
    TickOutcome {
        committed,
        shadow_dropped: false,
    }
}

/// 🔴 **11-03 / AUDIT F7: REPORT A DAEMON-SIDE APPLY ERROR ONCE PER DISTINCT ERROR — AND RE-ARM
/// THE LATCH ON RECOVERY.**
///
/// Audit F7: the daemon discarded the outcome of both passes, so a conflict or refusal the adapter
/// NAMES in its [`AdapterError`] `Display` died in a dropped `Result` — the journal was silent
/// about exactly the failures `probe`/`status` name. The journal line itself is the caller's; the
/// DECISION — print now or stay quiet — is this function's, and it is keyed on the error's own
/// `Display`:
///
/// * a DIFFERENT error prints immediately;
/// * the SAME error does not repeat — a 20 Hz tick against a refusing adapter must not turn the
///   journal into a flood;
/// * [`note_ok`] clears the latch, so the same failure after a healthy pass is news again rather
///   than silence forever.
///
/// Returns `true` when the caller should print.
pub fn report_error_once(state: &mut AppState, err: &AdapterError) -> bool {
    let text = err.to_string();
    if state.last_error_report.as_deref() == Some(text.as_str()) {
        return false;
    }
    state.last_error_report = Some(text);
    true
}

/// A successful pass clears the error latch, so a recurrence is reported again.
pub fn note_ok(state: &mut AppState) {
    state.last_error_report = None;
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
    TransitionFired {
        generation: TimerGeneration,
        observed: TimeSample,
    },
    /// The compositor woke us from suspend. CORE-13's trigger.
    Resumed { observed: TimeSample },
    /// A logind edge: the machine resumed from sleep/hibernation, or the session locked.
    ///
    /// It is `Resumed` with the `[wake]` policy applied first: the handler may reset the
    /// override (see `logind::restored_override`) before performing the same snap. Kept as its
    /// own variant rather than folded into `Resumed` because the policy needs a hook only this
    /// edge has, and because the source is a different thread.
    Wake { observed: TimeSample },
    /// The civil offset changed (LIFECYCLE-7's zone, or a DST boundary).
    OffsetChanged { observed: TimeSample },
    /// Adopt a location (Phase 5 wires this to GeoClue).
    ///
    /// 🔴 **D6, AND IT CHANGED THE SIGNATURE PHASE 3 SAID WOULD NOT CHANGE.** This variant's doc
    /// used to read "the variant exists so Phase 4/5 need no signature change" — and that was true
    /// until 05-02 asked what the loop could tell `status` about the fix it had just adopted. The
    /// answer was nothing: a `{ location, observed }` pair carries no accuracy, no age and no
    /// source, so LOCATION-4's gates, LOCATION-7's status block and LOCATION-8's movement threshold
    /// would all have been guessing. The provenance therefore travels BESIDE the location, in
    /// `crate::location::LocationQuality`, and `src/core/` stays untouched — `Location` remains
    /// `{ lat, lon }`, because the solar maths needs nothing else.
    ///
    /// ⚠️ **`quality` IS CONSUMED BY THE HANDLER, AND 05-05 IS WHY.** `quality.source` is what the
    /// movement gate keys on: only a GeoClue fix is measured against the last forwarded one, because
    /// a Config seed or a cache-sourced post is the tier chain's own decision and does not take
    /// direction from a distance. Everything else in the payload (accuracy, timestamp) is D6's
    /// provenance riding along for `status`, and the engine arm itself is exactly what it was in
    /// Phase 1 — `Input::LocationAccepted { location, observed }`, with `src/core/` untouched.
    LocationAccepted {
        location: Location,
        observed: TimeSample,
        quality: crate::location::LocationQuality,
    },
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
    /// 🔴 Read the loop's CURRENT override — the answer behind the `Enabled` and `Override`
    /// properties.
    ///
    /// It exists because LIFECYCLE-1 forbids interior mutability anywhere near `AppState`, and a
    /// cache of the last acknowledged value in `ControlPlane` was exactly that: a lock inside
    /// `src/daemon.rs`. `tests/daemon_lifecycle.rs` enforces that prohibition BY NAME — it counts
    /// the three interior-mutability CONSTRUCTORS this file must never spell, by any name — so
    /// swapping the primitive for a differently-spelled one would satisfy the letter and break the
    /// point. Asking the loop is not a workaround: it is MORE honest, because a cache could
    /// disagree with the loop and this cannot.
    ///
    /// ⚠️ A NOTE ON THIS COMMENT, because it cost a run: that witness greps RAW SOURCE TEXT, so a
    /// comment that NAMES one of those constructors fails the very check the comment is
    /// explaining. The prohibition is therefore described here in prose and the constructors are
    /// deliberately not written out.
    ///
    /// A READ, like `Snapshot`: it mutates nothing and cannot be observed as a state change.
    /// Every other variant carries a `TimeSample` because a variant without one is a variant whose
    /// handler must read a clock. This one reads no clock at all, so it carries none.
    OverrideQuery { reply: Reply<Override> },
    /// 🔴 **RESILIENCE-4 / RESILIENCE-5: READ THE THREE HONEST STATUS STRINGS.**
    ///
    /// It is a READ, exactly like `Snapshot` and `OverrideQuery`: it mutates nothing, spawns
    /// nothing, reads no clock and posts nothing onward, so it cannot be observed as a state change
    /// and `Status()` remains a pure read. That is also why it carries no `TimeSample` — the rule's
    /// real shape is "a variant without a sample is a variant whose handler must read a clock", and
    /// this one reads only in-memory fields.
    ///
    /// ⚠️ **IT EXISTS AS A MESSAGE RATHER THAN A SHARED CACHE BECAUSE A CACHE WOULD BE THE LIE.**
    /// `ControlPlane` could hold the last triple it saw and serve it without asking; that value
    /// could then disagree with the loop — which is the same defect LIFECYCLE-1 forbids for
    /// `OverrideQuery`, arriving on a field whose whole purpose is to report what the daemon
    /// actually did. `ControlPlane::status_extras` asks, and a loop that cannot answer yields
    /// `("unknown", "unknown", "unknown")` rather than a stale triple.
    StatusExtras { reply: Reply<StatusExtras> },
    /// 🔴 04-06: the loop receiving a bus connection it can BROADCAST ON, so
    /// `publish_fade_boundary` can emit `StateChanged` from a thread that is not an async context.
    ///
    /// ## WHY A NEW VARIANT RATHER THAN A SHARED CONNECTION
    ///
    /// `zbus::blocking::Connection` is `Clone` and its `emit_signal` is SYNC, so the loop *could*
    /// have been handed it directly — but thread 2 can only reach the loop over the channel that
    /// already exists, and LIFECYCLE-1's rule is that the answer to "a thread cannot reach the
    /// state" is a channel, never shared state. This variant IS that channel, and it uses the SAME
    /// channel as every other inward message rather than opening a second one.
    ///
    /// ## 🔴 WHY IT IS NOT A CLONE OF THE SERVING CONNECTION
    ///
    /// That was the first thing tried and it is wrong. The serving connection OWNS the object
    /// registry, which owns the plane, which owns the `ChannelSender<CoreMsg>` this loop parks on —
    /// so a clone held by the loop keeps the sender alive, so the loop never exits, so the clone is
    /// never dropped, so the well-known name is never released and a second daemon can never claim
    /// it. `open_broadcast_connection` carries the full argument; the short version is that this
    /// connection must own no name and no registry, or teardown can never complete.
    ///
    /// ⚠️ **NO `TimeSample`, AND THAT IS CONSISTENT, NOT A VIOLATION.** The rule's real shape is
    /// "a variant without a sample is a variant whose handler must read a clock" (see the enum
    /// doc). This handler only STORES the connection — it reads no clock, not even a derived one —
    /// so it carries none. `Shutdown`, `Snapshot` and `OverrideQuery` already reason this way.
    #[cfg(feature = "dbus")]
    ControlReady {
        connection: zbus::blocking::Connection,
    },
}

/// 🔴 **THE ONE WRITER OF `AppState::override_state` — AND THE ONE PLACE THE ENGINE IS TOLD.**
///
/// Both paths that change the override funnel through here:
///
/// * a user's `CoreMsg::SetOverride` (04-04), and
/// * a REAL scheduled transition ending an EPHEMERAL pin (09-01, in the
///   `TransitionFired` arm below).
///
/// ⚠️ **WHY ONE FUNCTION AND NOT TWO ASSIGNMENTS.** `tests/control_thread.rs`'s
/// `exactly_one_writer_of_appstate_override` counts assignment sites in this file and requires
/// exactly one — "one writer is what keeps the daemon's view and the loop's view the same value;
/// a second is how one override becomes two". Routing the transition-end through the same writer
/// keeps that invariant true in its LETTER and its POINT: every change to the daemon's copy also
/// tells the engine, in one order, from one place.
///
/// ⚠️ **THE ORDER IS LOAD-BEARING.** The engine hears about the change BEFORE the loop's copy
/// moves, so a reader of the engine can never observe a value the engine has not been given.
fn set_override(state: &mut AppState, next: Override, observed: TimeSample) {
    state.engine.handle(Input::OverrideChanged {
        override_state: next,
        observed,
    });
    state.override_state = next;
}

/// 🔴 **THE SNAP AFTER A DISCONTINUITY, SHARED BY `CoreMsg::Resumed` AND `CoreMsg::Wake`.**
///
/// Both edges mean the same thing to the engine — the clock jumped and the schedule must be
/// recomputed rather than advanced — so both must also perform the same commit:
///
/// * `Fade::poll` publishes nothing at rest (no anchor), so the engine's snapped frame has to be
///   committed HERE through the one commit path; an arm that discarded it would leave the stale
///   tint on screen until the next state change.
/// * A discontinuity invalidates a reconstructed startup window: the engine's snapped value is
///   the truth now, and the shadow's premise ("we resumed a mid-fade window") is gone.
/// * The generation is synced the way `tick`'s step 2 does it, so a later fired transition is not
///   misread as stale by `was_current` (which also gates 09-01's ephemeral clearing).
/// * A failed commit is reported through the SAME latch as every other apply error, and it must
///   not be able to repeat once per edge.
fn resume_snap(state: &mut AppState, observed: TimeSample) {
    let out = state.engine.handle(Input::Resumed { observed });
    state.shadow = None;
    if let Some(timer) = out.transition_timer {
        state.generation = timer.generation;
    }
    if let Some(frame) = out.frame
        && let Err(e) = commit_all(state, &frame)
        && report_error_once(state, &e)
    {
        eprintln!(
            "meredian: the resumed frame could not be committed ({e}); the next \
             tick retries"
        );
    }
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
        CoreMsg::TransitionFired {
            generation,
            observed,
        } => {
            // ⚠️ `was_current` is computed BEFORE the engine is told, against the generation the
            // daemon believed was armed. Comparing the engine's RETURNED timer against
            // `state.generation` afterwards would be wrong: `advance` flips the phase and re-arms, so
            // the returned generation is the NEXT one and never equals the one that fired.
            //
            // Both checks are made. This one is explicit and is what the daemon relies on; the engine's
            // own is that a stale callback yields `out.transition_timer == None`, which is why the
            // shadow cannot be dropped by a stale timer even if this check were removed.
            let was_current = generation == state.generation;

            // 🔴 **09-01 / CONTROL-5: A STANDING PIN SWALLOWS A LATE FIRE.**
            //
            // The source is removed when the standing pin arrives, but a message already in the
            // channel (or a ping already written to the eventfd) can still be delivered after it.
            // CONTROL-5's "no deadline may fire" is a promise about the DAEMON, not only about
            // the engine, so the late fire must advance nothing and move nothing: the engine is
            // not touched at all.
            //
            // ⚠️ THIS EARLY RETURN IS DELIBERATE AND IT IS SAFE. The only statement after the
            // match is `publish_fade_boundary`, and this arm changed nothing for it to observe —
            // `last_fade` was already advanced by the call that made the current state current.
            // What is being refused is touching the ENGINE, not the boundary check.
            //
            // ⚠️ A STANDING PIN IS STANDING: only the user lifts it (`Toggle`/`SetEnabled` or
            // `On`), and a scheduled instant must never do it for them. The lifetime, not the
            // value, is what decides this.
            if state.override_state.is_standing() {
                return;
            }

            // 🔴 **09-01: AN EPHEMERAL PIN ENDS AT THE NEXT SCHEDULED TRANSITION.** A standing pin
            // does not: the user said "stop" and only the user says "start again". An ephemeral
            // pin means "hold this value until the next scheduled transition", and the schedule
            // resumes HERE. The rule is about the LIFETIME: it applies to a warm ephemeral pin
            // exactly as it did to `OffForNow`, which is the neutral one.
            //
            // The engine is told BEFORE the transition is delivered, so the pin-model target
            // table in `TransitionTimerFired` sees `None` — the schedule's own side of the
            // boundary — rather than the exception's. The engine holds a MIRROR of the override
            // (`src/core/engine.rs`), and this is the only path that changes it outside
            // `SetOverride`.
            //
            // ⚠️ GATED ON `was_current`: a STALE fire must not clear a live pin.
            if was_current && state.override_state.is_ephemeral() {
                set_override(state, Override::None, observed);
            }

            let out = state.engine.handle(Input::TransitionTimerFired {
                generation,
                observed,
            });
            if let Some(timer) = out.transition_timer {
                if was_current {
                    state.shadow = None;
                }
                state.generation = timer.generation;
            }
        }
        CoreMsg::Resumed { observed } => resume_snap(state, observed),
        CoreMsg::Wake { observed } => {
            // 🔴 THE `[wake]` POLICY, THEN THE SAME SNAP `Resumed` PERFORMS.
            //
            // `restored_override` is pure (src/logind.rs): in `time` mode an ephemeral pin is
            // dropped so the schedule for the current time and timezone decides, while a
            // standing pin survives; in `manual` mode the last override the user set by hand is
            // re-applied. Either way the engine then gets `Input::Resumed`, which recomputes the
            // schedule and snaps to the target.
            let restored = logind::restored_override(
                state.wake_mode,
                state.override_state,
                state.last_user_override,
            );
            if restored != state.override_state {
                set_override(state, restored, observed);
            }
            resume_snap(state, observed);
        }
        CoreMsg::OffsetChanged { observed } => {
            state.engine.handle(Input::OffsetChanged { observed });
        }
        CoreMsg::LocationAccepted {
            location,
            observed,
            quality,
        } => {
            // 🔴 05-05 / LOCATION-8: THE MOVEMENT GATE, AND IT IS THIS HANDLER'S AND NOBODY ELSE'S.
            //
            // The comparison is `great_circle_m(prev, new) >= MOVE_TRIGGER_M`, evaluated only when a
            // previous ACCEPTED fix exists AND the fix came from GeoClue. Everything else forwards
            // unconditionally, and that asymmetry is the requirement:
            //
            //   * **First fix (`location_last == None`)** — there is no reference point, so there is
            //     nothing to compare against and nothing to lose by recomputing. Forward.
            //   * **A Config or Cache post** — 05-04's tier chain already decided this location is
            //     the best available, and tier 1 replacing tier 4 "without argument" is the tier
            //     order's own rule. A Config seed is also the startup case, where a stale cache
            //     record must not be able to veto the user's own coordinates. Forward.
            //   * **A GeoClue fix within 5 km of the last forwarded one** — the schedule's reference
            //     point has effectively not moved, so recomputing would re-arm a timer that is
            //     already correct. Do nothing.
            //
            // ⚠️ **AND WHAT "DO NOTHING" COSTS THE USER IS NOTHING.** The fix itself is not lost: the
            // location thread's own cache write happened BEFORE the post (05-04's
            // `accept_and_cache`), so `meredian status` reads the new coordinates and the new age
            // regardless. LOCATION-7's age display updates on a small move BECAUSE the record was
            // rewritten pre-handler — the gate is about the SCHEDULE, never about the record.
            let moved = match (quality.source, state.location_last) {
                (location::FixSource::Geoclue, Some((prev_lat, prev_lon))) => {
                    location::great_circle_m(prev_lat, prev_lon, location.lat, location.lon)
                        >= MOVE_TRIGGER_M
                }
                // First fix, or a Config/Cache post: both forward, for the two reasons above.
                _ => true,
            };
            if moved {
                // The core call is Phase 1's, unchanged: CORE-12(a) recomputes, re-arms and bumps
                // the generation. `src/core/` is not touched by this plan.
                state
                    .engine
                    .handle(Input::LocationAccepted { location, observed });
                // 🔴 **STORED ONLY WHEN FORWARDED**, and that is the load-bearing half of the gate —
                // see the field's own doc for what a "last heard" ruler would do to a slow drift.
                state.location_last = Some((location.lat, location.lon));
            }
        }
        CoreMsg::SetOverride {
            verb,
            arg,
            observed,
            reply,
        } => {
            // 🔴 04-04. `apply` is 04-01's PURE function: no clock, no channel, no
            // `&mut AppState`. The phase is DATA it needs for normalization, read from the
            // engine's own snapshot (`Snapshot::phase` is `schedule.phase_at(last_utc)`) so
            // this handler reads no clock of its own. Everything that mutates goes through the
            // engine — and through the ONE writer (`set_override`), which is what keeps the
            // loop's copy and the engine's mirror from ever being two answers.
            let night = state.engine.snapshot().phase == crate::core::phase::Phase::Night;
            let next = control::apply(state.override_state, verb, arg, night);
            set_override(state, next, observed);
            // 🔴 THE `manual` WAKE POLICY'S MEMORY, and it records the STORED value rather than
            // the request: `apply` can normalize an ephemeral pin that agrees with the schedule
            // back to `None`, and restoring a request the daemon already collapsed would make the
            // next wake disagree with the reply this caller just received.
            state.last_user_override = next;

            // 🔴 AN EXPLICIT CLICK MUST REACH THE SCREEN, even when the override value
            // did not change. The reconciler's applied map is a cache of what we last
            // wrote, and a niri IPC timeout can leave it believing "neutral" while
            // the compositor is still warm — in which case the diff in `reconcile`
            // would skip the write and the click would look refused. Dropping the
            // cache and queuing the CURRENT frame makes the next tick rewrite every
            // live output, which is the only honest way to honour the click without
            // a CTM read-back (niri's `verify` cannot answer).
            //
            // The write happens on the next 20 Hz tick, not inline: this handler is
            // also the D-Bus reply path, and the reply must stay a pure state change.
            state.reconciler.invalidate();
            state.pending_commit = Some(current_frame(state, observed.utc_now));

            // ⚠️ THE REPLY IS THE STORED VALUE, NOT THE REQUEST. `apply` can normalize
            // (an ephemeral pin that agrees with the schedule becomes `None`), so a
            // client that asked for a pin may read back `None`; `reply` says what IS
            // true rather than echoing the request. `Status()` is where a client reads
            // the rest. Do NOT "improve" this into an error.
            //
            // ⚠️ `reply.send` FAILURE IS NOT `panic!`. If the caller hung up, panicking
            // would take the whole daemon down over a dropped reply.
            let _ = reply.send(next);
        }
        CoreMsg::Shutdown { reply } => {
            state.shutdown();
            let _ = reply.send(());
        }
        CoreMsg::OverrideQuery { reply } => {
            // 🔴 A READ, and the only thing in this function that does not go through the engine:
            // the value already IS the loop's, so routing it through `apply` or `Input` would be
            // inventing a transition. `let _ =` because a client that hung up is not an error
            // worth a panic — see `ControlPlane::current`.
            let _ = reply.send(state.override_state);
        }
        CoreMsg::Snapshot { reply } => {
            let _ = reply.send(state.engine.snapshot());
        }
        CoreMsg::StatusExtras { reply } => {
            // 🔴 A PURE READ, like `OverrideQuery` above and for the same reason: the answer is
            // already the loop's, so routing it through `Input` would be inventing a transition.
            //
            // ⚠️ `let _ =` because a client that hung up is not an error worth a panic — a `panic!`
            // in a D-Bus reply path takes the WHOLE daemon down over one caller that walked away.
            let _ = reply.send(state.status_extras());
        }
        #[cfg(feature = "dbus")]
        CoreMsg::ControlReady { connection } => {
            // 🔴 The ONLY writer of `control_conn`. `take()` rather than assignment so a second
            // `ControlReady` (a test restarting its daemon on the same bus, say) cannot leave two
            // connections alive, and so the previous one is dropped HERE — on the loop thread —
            // which releases `org.meredian.Meredian` at a point the loop knows about.
            state.control_conn = Some(connection);
        }
    }

    // 🔴 04-06: the fade START boundary, and the ONLY site it can be observed.
    //
    // `SetOverride` reaches `Input::OverrideChanged` → `fade.retarget` (`src/core/engine.rs:769`)
    // and `TransitionFired` reaches `fade.begin` (`:651`), both SYNCHRONOUSLY inside this function.
    // `Input::FadeTick` never starts a fade (it polls, and `snap_after_discontinuity` uses
    // `snap_to` — a snap, not a ramp), so `tick()`'s call alone would miss every START.
    //
    // ⚠️ AFTER the match, not inside an arm: an arm-local call would need repeating in five arms
    // and would silently stop covering the sixth if someone added one.
    publish_fade_boundary(state);
}

/// The one clock read in this file. Everything that needs an instant goes through here.
///
/// Named separately so the count is a single site a test can point at, and so the fade-tick deadline
/// arithmetic shares it rather than reading a second time.
pub fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

/// 🔴 **CORE-13: THE PROCESS-WIDE MONOTONIC ORIGIN.**
///
/// `OnceLock` is initialised once and read forever: this is **CLOCK PLUMBING**, not daemon state —
/// it holds no `AppState`, is never written twice, and is not one of the three interior-mutability
/// constructors this crate counts by name. Every `sample_now` caller (the loop, thread 2, thread 3)
/// shares the one baseline, which is what makes the reading process-relative and comparable across
/// the threads that read it.
static MONOTONIC_ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// `std::time::Instant` since the process-wide origin, as a `chrono::Duration`.
///
/// The origin is initialised on the first call, so the first sample reads `Some(~0)` — never
/// `None`. `None` remains the core's "no monotonic source" value (see `TimeSample`'s own doc);
/// the daemon HAS a source and no longer produces it. The `unwrap_or_default` is the
/// unrepresentable case only (an elapsed value past `chrono`'s range, ~290,000 years), and it
/// degrades to `0` rather than panicking a daemon over a clock.
fn monotonic_elapsed() -> chrono::Duration {
    let origin = MONOTONIC_ORIGIN.get_or_init(std::time::Instant::now);
    chrono::Duration::from_std(origin.elapsed()).unwrap_or_default()
}

/// Read one clock sample. Every tick goes through this, and `tick` itself takes the sample as a
/// parameter so it never reads a clock at all.
///
/// CORE-13: `monotonic_elapsed` is a REAL reading from `std::time::Instant` against the one
/// process-wide origin — the first sample is `Some(~0)`, not `None`. `None` remains the core's
/// "no monotonic source" value; the daemon no longer produces it.
pub fn sample_now(offset: chrono::FixedOffset) -> TimeSample {
    TimeSample {
        utc_now: now_utc(),
        offset,
        monotonic_elapsed: Some(monotonic_elapsed()),
    }
}

/// 🔴 **CORE-13's resume shape: the wall clock moved much further than the monotonic clock between
/// two samples.**
///
/// `last` is the engine's previous observation — `Snapshot::last_obs`, the `(utc_now, monotonic)`
/// pair the core already keeps — and `sample` is the fresh one. The skew is
/// `(sample.utc_now − prev_utc) − (mono − prev_mono)`: a suspend advances the wall clock while the
/// monotonic clock stands still, so a resume is a large POSITIVE skew; an NTP step can be either
/// sign, which is why the comparison is `abs()`.
///
/// `false` when either side lacks a monotonic reading — no source means no claim, and claiming a
/// discontinuity on a machine that cannot know would fire the snap on ordinary jitter. The
/// threshold is `crate::core::engine::TOLERATED_SKEW`, the SAME constant the engine's own detector
/// uses, so the two cannot disagree about what a discontinuity is.
pub fn resume_skew(last: Option<(DateTime<Utc>, chrono::Duration)>, sample: TimeSample) -> bool {
    let (Some((prev_utc, prev_mono)), Some(mono)) = (last, sample.monotonic_elapsed) else {
        return false;
    };
    let skew = (sample.utc_now - prev_utc) - (mono - prev_mono);
    skew.num_milliseconds().abs() > crate::core::engine::TOLERATED_SKEW.num_milliseconds()
}

/// 🔴 **CORE-13's PRODUCER: post `CoreMsg::Resumed` into the ONE existing channel when `sample` is
/// a resume-shaped jump.**
///
/// Reads the engine's own previous observation (`Snapshot::last_obs`), calls [`resume_skew`], and
/// on `true` sends `CoreMsg::Resumed { observed: sample }`. The sender is a CLONE of the ONE
/// channel's sender at the production call site — a `ChannelSender` clone is a handle clone, never
/// a second `calloop::channel::channel()` — and `send` itself takes `&self`, so nothing here needs
/// to clone again.
///
/// `true` means the message was posted. A failed send means the loop is gone, in which case there
/// is nobody to tell and the daemon is shutting down; the message is not posted and the caller
/// carries on.
pub fn post_resume_if_skewed(
    state: &AppState,
    sender: &ChannelSender<CoreMsg>,
    sample: TimeSample,
) -> bool {
    if !resume_skew(state.engine.snapshot().last_obs, sample) {
        return false;
    }
    sender.send(CoreMsg::Resumed { observed: sample }).is_ok()
}

/// 🔴 **11-02 / CORE-12(c): IS THE CIVIL OFFSET DUE FOR A RE-READ?**
///
/// `true` when there has never been a check, or when `now` is at least [`OFFSET_RECHECK_PERIOD`]
/// past `last`. Pure — the clock is a parameter, exactly like [`resume_skew`]'s — so the cadence is
/// testable without a loop.
///
/// ⚠️ **THE `expect` IS THE CONSTANT'S OWN PROOF.** `Duration::from_std` can only fail past
/// chrono's ~290,000-year range; degrading to `0` on that failure would turn "never due" into
/// "always due" and re-read the filesystem every 50 ms tick. The conversion of the shipped 3600 s
/// constant cannot fail, so it is named here rather than smoothed over.
pub fn offset_recheck_due(last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    match last {
        None => true,
        Some(prev) => {
            now - prev
                >= Duration::from_std(OFFSET_RECHECK_PERIOD)
                    .expect("3600 s is far inside chrono's representable range")
        }
    }
}

/// 🔴 **11-02 / CORE-12(c) + LIFECYCLE-7: THE `OffsetChanged` PRODUCER.**
///
/// Compares a freshly resolved offset against the engine's current one (`Snapshot::offset`). When
/// they differ, posts `CoreMsg::OffsetChanged` carrying a sample whose `offset` is the NEW value —
/// the engine's `observe()` compares `TimeSample::offset`, so a message carrying the old offset
/// would be a no-op dressed as a re-arm. Returns whether a message was posted.
///
/// ⚠️ **AN UNCHANGED OFFSET POSTS NOTHING, AND THAT IS THE NEGATIVE CONTROL.** The announced
/// `Input::OffsetChanged` arm recomputes unconditionally, so an hourly message carrying the SAME
/// offset would re-run the schedule's resolution every hour for no reason. The comparison here is
/// what makes "a changed offset re-arms" a statement about the change.
///
/// ⚠️ **ONE CLOCK READ, THREADED.** The posted sample reuses `sample.utc_now` and
/// `sample.monotonic_elapsed` and substitutes only the resolved offset, so the caller's single
/// clock read stays single. The sender is a handle clone of the ONE channel taken at the production
/// call site — never a second `calloop::channel::channel()` — and `send` takes `&self`, so nothing
/// here clones again.
pub fn post_offset_change_if_changed(
    state: &AppState,
    resolved: FixedOffset,
    sender: &ChannelSender<CoreMsg>,
    sample: TimeSample,
) -> bool {
    if state.engine.snapshot().offset == resolved {
        return false;
    }
    let observed = TimeSample {
        utc_now: sample.utc_now,
        offset: resolved,
        monotonic_elapsed: sample.monotonic_elapsed,
    };
    sender.send(CoreMsg::OffsetChanged { observed }).is_ok()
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
pub fn install_signals(
    loop_handle: &LoopHandle<AppState>,
) -> Result<SignalSources, calloop::Error> {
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
// Thread 2 — the NAMED bus thread that owns the well-known name
// ---------------------------------------------------------------------------

/// The name thread 2 runs under. A test asserts it, because "thread 2 exists" should not be a claim
/// about a comment.
pub const SECONDARY_THREAD_NAME: &str = "meredian-dbus";

/// How often the secondary thread verifies that it still owns `org.meredian.Meredian`.
///
/// 🔴 zbus requests the name ONCE at `build()` and — with the default name flags — does NOT watch
/// `NameLost`: once the bus takes the name away (another client's `ReplaceExisting`, an explicit
/// `ReleaseName`, a reconnect that drops the name), zbus keeps believing it is still the owner and
/// every `meredian status|on|off` CLI call fails with "no daemon is running on this session bus".
/// A slow poll on the thread that HOLDS the name-holding connection is the recovery path: no new
/// `calloop` wakeup, no new slot on `AppState`, and no work while the name is healthy.
#[cfg(feature = "dbus")]
const NAME_OWNERSHIP_CHECK_PERIOD: std::time::Duration = std::time::Duration::from_secs(5);

/// LIFECYCLE-1's second thread, as a skeleton.
///
/// ⚠️ **It owns exactly one thing: the connection that holds `org.meredian.Meredian`.** That is
/// deliberate — zbus is an optional dependency behind the `dbus` feature, so a build without bus
/// support still gets the named skeleton thread, while a bus build keeps the name alive HERE.
/// `AppState` never owns the name-holding connection (its `control_conn` is the separate broadcast
/// connection), which is what keeps the teardown graph acyclic.
///
/// 🔴 **`_inward` IS THE LOOP'S OWN SENDER, NOT A SECOND CHANNEL.** `run_code` already builds one
/// `calloop::channel::channel()` for `CoreMsg` and hands the sender out; thread 2 now receives that
/// same sender rather than making another one. A second inward channel would be two paths into one
/// `override_state`, which is the "exactly one timer turns into two" shape `AppState`'s own doc warns
/// about — the failure mode LIFECYCLE-1 exists to prevent.
///
/// 🔴 zbus is an OPTIONAL dependency behind the `dbus` feature, so a build with no session-bus
/// support compiles the serve step away entirely and leaves a thread that only parks.
///
/// 🔴 THE BODY ORDER IS LOAD-BEARING: **STOP CHECK, THEN CONNECT, THEN PARK.** Two reasons, both
/// measured rather than assumed:
///
/// 1. Dropping a `zbus::blocking::Connection` RELEASES `org.meredian.Meredian`. A connection built
///    and then dropped would un-claim the name a `meredian toggle` keybind is about to probe for, so
///    the probe would answer "no owner" for a daemon that is running and listening.
/// 2. The park is what keeps the connection ALIVE. zbus dispatches incoming method calls on its own
///    `zbus::Connection executor` thread — `build()` spawns it and pumps `executor.tick()` — so
///    this thread has no dispatch loop to write. All it must do is stay alive and stay stoppable.
pub fn start_secondary_thread(
    inward: ChannelSender<CoreMsg>,
    offset: chrono::FixedOffset,
) -> (Sender<String>, std::thread::JoinHandle<()>) {
    let (tx, rx): (Sender<String>, Receiver<String>) = channel();
    let handle = std::thread::Builder::new()
        .name(SECONDARY_THREAD_NAME.to_string())
        .spawn(move || {
            // STEP 1 — the stop check, FIRST and non-blocking. A shutdown that arrived while this
            // thread was being spawned must not be missed: `try_recv` reports a dropped sender
            // without waiting, so the cost of checking is nil even when there is nothing to report.
            if rx.try_recv().is_ok() {
                return;
            }

            // STEP 2 — serve. The cfg PAIR is required, not decorative: with `--no-default-features
            // --features backend-hyprland` this compiles to `let _ = inward;` so the parameter is
            // still used, and an unused parameter is an ERROR under `-D warnings`.
            //
            // 🔴 04-06: THE `ControlReady` HANDOFF IS **NOT** HERE. It is inside
            // `serve_control_plane_on`, the body this reaches, because that is the one place both
            // the production path and the explicit-address test seam pass through — so a test can
            // never end up exercising a daemon whose loop was never told how to broadcast.
            //
            // `_connection` is still returned-and-held here, and that is still load-bearing: it is
            // the ONLY holder of `org.meredian.Meredian`, since the loop's broadcast connection is
            // a separate one. Dropping it is what lets the plane drop, which is what lets `inward`
            // drop, which is what stops this thread and the loop.
            #[cfg(feature = "dbus")]
            let _connection = serve_control_plane(inward, offset);
            #[cfg(feature = "dbus")]
            let mut name_problem: Option<String> = None;
            #[cfg(not(feature = "dbus"))]
            let _ = (inward, offset);

            // STEP 3 — park, holding `_connection` alive, until the stop sender drops.
            //
            // 🔴 The TIMED park is the name-recovery watchdog. A plain blocking `recv()` held the
            // name-holding connection alive but could never notice that the bus had taken
            // `org.meredian.Meredian` away (zbus's default name flags install no `NameLost`
            // watcher), leaving a healthy daemon that every CLI verb reported as "no daemon".
            // `recv_timeout` keeps the SAME stop contract: `Disconnected` breaks immediately, so
            // `drop(tx)` then `join()` still cannot hang. A timeout runs [`ensure_bus_name`] on
            // this thread — the one that OWNS the connection — and adds no timer to `AppState`.
            #[cfg(feature = "dbus")]
            loop {
                match rx.recv_timeout(NAME_OWNERSHIP_CHECK_PERIOD) {
                    Ok(_) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if let Some(connection) = _connection.as_ref() {
                            ensure_bus_name(connection, &mut name_problem);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            #[cfg(not(feature = "dbus"))]
            while rx.recv().is_ok() {}
        })
        .expect("spawn the named secondary thread");
    (tx, handle)
}

/// 🔴 D1: `ControlDispatch` is implemented HERE, beside `CoreMsg`, over the channel — and nowhere
/// else. Implementing it inside `src/control/` would let the zbus-facing layer construct daemon
/// messages, which is the dependency direction LIFECYCLE-1 forbids.
///
/// It holds NO `AppState`, NO `Engine`, NO backend, and NO clock. It cannot apply anything: the
/// only way it can change the world is to post a `CoreMsg` and wait for the loop to answer.
pub struct ControlPlane {
    /// 🔴 THE LOOP'S OWN SENDER. Not a second channel — see `start_secondary_thread`'s call site.
    inward: ChannelSender<CoreMsg>,
    /// The civil offset the loop already sampled. Carried, not re-derived: a second offset
    /// computed here would be a second source of truth for the same question.
    offset: chrono::FixedOffset,
}

impl ControlPlane {
    pub fn new(inward: ChannelSender<CoreMsg>, offset: chrono::FixedOffset) -> Self {
        ControlPlane { inward, offset }
    }
}

impl control::ControlDispatch for ControlPlane {
    /// 🔴 A PROPERTY READ, AND IT ASKS THE LOOP — it keeps NO cache.
    ///
    /// LIFECYCLE-1 forbids shared mutable state near `AppState`, and a cache of the last
    /// acknowledged override would have been exactly that. `tests/daemon_lifecycle.rs` enforces
    /// the prohibition BY NAME, so swapping the primitive for a differently-spelled one would
    /// satisfy the letter and break the point. Asking the loop satisfies both.
    ///
    /// ⚠️ IT BLOCKS, and that is safe only because of WHO calls it. `current()` is reached solely
    /// from `Meredian` — `Status()`, `enabled`, and the `Override` property — all of which zbus
    /// dispatches on its OWN thread. Calling it from the event loop would DEADLOCK: the loop would
    /// be waiting for an answer that only the loop can send. The bounded wait means even that
    /// mistake degrades to a neutral answer rather than a hang.
    fn current(&self) -> Override {
        let (tx, rx) = channel();
        if self
            .inward
            .send(CoreMsg::OverrideQuery { reply: tx })
            .is_err()
        {
            eprintln!("meredian: the control loop is gone; reporting `None`");
            return Override::None;
        }
        match rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(current) => current,
            Err(_) => {
                eprintln!(
                    "meredian: the control loop did not answer an override read within {REPLY_TIMEOUT:?}"
                );
                Override::None
            }
        }
    }

    fn dispatch(&self, verb: Verb, arg: Option<bool>, reply: Reply<(Override, bool, f64, bool)>) {
        // 🔴 ONE CLOCK READ for the whole event, captured HERE on thread 2 at call time. It is
        // never re-read inside the loop: a second read of the same instant is a different value,
        // and `Snapshot::progress` is defined against ONE anchor.
        let observed = sample_now(self.offset);

        // ROUND TRIP ONE — the transition. The loop applies it and answers with the value it
        // actually stored, so this reply cannot disagree with `AppState`.
        let (next_tx, next_rx) = channel();
        if self
            .inward
            .send(CoreMsg::SetOverride {
                verb,
                arg,
                observed,
                reply: next_tx,
            })
            .is_err()
        {
            eprintln!("meredian: the control loop is gone; not applying `{verb:?}`");
            return;
        }
        let next = match next_rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(next) => next,
            Err(_) => {
                // The loop did not answer in time. Say so and return WITHOUT replying: the caller
                // is already inside its own timeout, and inventing a value here would report a
                // transition that never happened.
                eprintln!(
                    "meredian: the control loop did not answer `{verb:?}` within {REPLY_TIMEOUT:?}"
                );
                return;
            }
        };

        // ROUND TRIP TWO — the read side of the status tuple. `next` is what the loop authorised.
        let (snap_tx, snap_rx) = channel();
        let (t, transitioning) = if self
            .inward
            .send(CoreMsg::Snapshot { reply: snap_tx })
            .is_ok()
        {
            match snap_rx.recv_timeout(REPLY_TIMEOUT) {
                Ok(snapshot) => {
                    // 🔴 `t` IS `Snapshot::progress`, whose own doc says it is "the RAW ramp
                    // parameter `t` … never curve-applied" — exactly what the `t` status key means.
                    // It is NOT the applied-tint fraction (that is `Frame.progress`).
                    //
                    // AI-resolved (repo-measured): `transitioning` is `0.0 < progress < 1.0`, i.e.
                    // literally mid-ramp. The alternative — comparing the armed deadline against a
                    // FRESH `now` — would need a SECOND clock read, which is the thing this whole
                    // design exists to avoid.
                    let t = snapshot.progress;
                    (t, t > 0.0 && t < 1.0)
                }
                Err(_) => (0.0, false),
            }
        } else {
            (0.0, false)
        };

        // 🔴 `send`'s `Result` is HANDLED, not discarded silently. If the caller already gave up
        // (its own timeout fired, or the client hung up) there is nobody to tell — and a `panic!`
        // in a D-Bus reply path would take the daemon DOWN over a client that walked away.
        let _ = reply.send((next, next.enabled(), t, transitioning));
    }

    /// 🔴 **RESILIENCE-4 / RESILIENCE-5: ONE BOUNDED ROUND TRIP, AND NO CACHE.**
    ///
    /// The shape is deliberately identical to [`ControlPlane::current`]: post one message, wait at
    /// most [`REPLY_TIMEOUT`], and on no answer say something true rather than something
    /// convenient. `ControlDispatch`'s own doc gives the reason a cache cannot be used — it could
    /// disagree with the loop — and this field's entire purpose is to report what the daemon
    /// actually did, so a stale copy here would be the defect rather than a performance win.
    ///
    /// ⚠️ **`("unknown", …)` IS THE ANSWER FOR A LOOP THAT CANNOT ANSWER, AND IT IS NOT A FALLBACK
    /// FOR AN ERROR.** The alternative spellings were all worse: repeating the last known triple
    /// would report a state the loop may have moved on from, and `"applied, not verifiable (…)"`
    /// would claim an application that never happened. A status surface that cannot tell the
    /// truth must say so.
    fn status_extras(&self) -> (String, String, String) {
        let unknown = || String::from("unknown");
        let (tx, rx) = channel();
        if self
            .inward
            .send(CoreMsg::StatusExtras { reply: tx })
            .is_err()
        {
            eprintln!("meredian: the control loop is gone; reporting the status as unknown");
            return (unknown(), unknown(), unknown());
        }
        match rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(extras) => (extras.desired, extras.applied, extras.verified),
            Err(_) => {
                eprintln!(
                    "meredian: the control loop did not answer a status read within {REPLY_TIMEOUT:?}"
                );
                (unknown(), unknown(), unknown())
            }
        }
    }

    /// 🔴 **CONTROL-2's LIVE TRANSITION NUMBERS AND THE FADE DIRECTION, FROM THE ENGINE'S OWN
    /// `Snapshot`.**
    ///
    /// The shape is deliberately identical to [`ControlPlane::current`] and
    /// [`ControlPlane::status_extras`]: post ONE message, wait at most [`REPLY_TIMEOUT`], and on
    /// no answer say something true rather than something convenient. `CoreMsg::Snapshot` is
    /// already a pure READ (it mutates nothing and reads no clock), so `Status()` stays a read.
    ///
    /// ⚠️ **`(0.0, false, None, FadeState::Idle)` IS THE ANSWER FOR A LOOP THAT CANNOT ANSWER —
    /// NEVER A FABRICATED NUMBER.** A vanished loop must not report a fade that is not happening;
    /// the honest zeros are the same posture `status_extras`' `"unknown"` triple takes, and
    /// `Idle` is the rest state consistent with `t = 0.0, transitioning = false` — it claims only
    /// that nothing is in flight.
    ///
    /// 🔴 `t` IS `Snapshot::progress` — the RAW ramp parameter, whose own doc says "never
    /// curve-applied" — and `transitioning` is `0.0 < t < 1.0`, i.e. literally mid-ramp. The
    /// alternative for `transitioning` — comparing the armed deadline against a FRESH `now` —
    /// would need a second clock read, which this whole design exists to avoid; the dispatch
    /// round trip at `src/daemon.rs`'s `dispatch` already made the same measured call.
    /// `next_transition` is `Snapshot::schedule.armed_at_utc`, the schedule's own armed intent.
    /// (The D-Bus layer nulls it under a STANDING pin, where the engine SUPPRESSES the
    /// timer and a deadline that will not fire must not be reported as one.)
    ///
    /// 🔴 **THE FOURTH VALUE IS THE RECORDED NINTH KEY, AND IT COMES OUT OF THE SAME SNAPSHOT.**
    /// `Snapshot::fade` is the engine's DERIVED direction (`Idle`/`FadingIn`/`Night`/`FadingOut`);
    /// the read was always in hand here and the direction was dropped, which is the exact
    /// "engine computes it, the surface discards it" shape audit F5 recorded for `t`. It is
    /// returned TYPED and `control::dbus_iface::status` spells it with `FadeState::as_str`, so
    /// the wire spelling lives in one place. One `CoreMsg::Snapshot` round trip serves all four
    /// values — the ninth key costs the loop nothing.
    fn status_times(&self) -> (f64, bool, Option<DateTime<Utc>>, FadeState) {
        let (tx, rx) = channel();
        if self.inward.send(CoreMsg::Snapshot { reply: tx }).is_err() {
            eprintln!(
                "meredian: the control loop is gone; reporting the transition numbers as unknown"
            );
            return (0.0, false, None, FadeState::Idle);
        }
        match rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(snapshot) => {
                let t = snapshot.progress;
                (
                    t,
                    t > 0.0 && t < 1.0,
                    snapshot.schedule.armed_at_utc,
                    snapshot.fade,
                )
            }
            Err(_) => {
                eprintln!(
                    "meredian: the control loop did not answer a status-times read within {REPLY_TIMEOUT:?}"
                );
                (0.0, false, None, FadeState::Idle)
            }
        }
    }
}

/// 🔴 CLAIM THE NAME, REGISTER THE INTERFACE, AND FAIL WITHOUT KILLING THE DAEMON.
///
/// ⚠️ THE ORDER OF THIS CHAIN IS ALSO LOAD-BEARING, and it is zbus's, not ours: `serve_at` makes
/// the interface available immediately after the connection is established, and `name` is requested
/// as part of connection setup, AFTER interfaces registered through `serve_at` are advertised. A
/// client that finds the name must find the interface already there.
///
/// `and_then` at EVERY link, not a trailing `.name().build()`: `serve_at` is fallible and returns a
/// `Result`, so the naive chain does not even compile. That is a small kindness from the type
/// system.
///
/// ⚠️ WHY A BUS FAILURE IS NOT FATAL. The daemon's job is the schedule and the fade; a machine with
/// no session bus must still dim on time. `start_after_hydration` takes the same posture for the
/// same reason. So a failure prints, returns `None`, and the loop keeps running with exit code 0 —
/// M101 is the mutation that turns this into `exit(1)` and must turn a test red.
///
/// ⚠️ THIS FUNCTION MUST NOT DRIVE ANYTHING. zbus spawns its own `zbus::Connection executor`
/// thread inside `build()` and pumps `executor.tick()` there, so incoming method calls are
/// dispatched WITHOUT `tokio` and without a loop here. (`Executor::run` is `pub(crate)` and
/// unreachable, which is why an earlier, wrong reading of this code concluded no serve loop
/// existed: the driver calls `.tick(`, not `.run(`.)
/// 🔴 WHY THIS IS `pub`. Its error path returning `None` instead of killing the daemon is a
/// CONTRACT, not an implementation detail, and a contract that cannot be called cannot be tested.
/// `tests/control_thread.rs::a_missing_session_bus_is_not_fatal` points the bus at an address that
/// cannot exist and asserts this returns `None`; under M101 (`std::process::exit(1)` in the error
/// arm) that test cannot even complete, because it would take the test binary down with it.
#[cfg(feature = "dbus")]
pub fn serve_control_plane(
    inward: ChannelSender<CoreMsg>,
    offset: chrono::FixedOffset,
) -> Option<zbus::blocking::Connection> {
    // 🔴 TWO LINES, AND THE PRODUCTION PATH IS EXACTLY TODAY'S. `session()` is zbus's own
    // resolution of `DBUS_SESSION_BUS_ADDRESS`, and handing the builder to the shared body leaves
    // every link of the chain — `serve_at`, `name`, `build`, and `and_then` at each — untouched.
    // The alternative, an `Option<&str>` address parameter here, would put a test-only concept
    // ("maybe use this address") into the function every production boot goes through.
    match zbus::blocking::connection::Builder::session() {
        Ok(builder) => serve_control_plane_on(inward, offset, builder, None),
        Err(e) => {
            report_bus_failure(&e);
            None
        }
    }
}

/// 🔴 THE EXPLICIT-ADDRESS SEAM: SERVE THE CONTROL PLANE ON A NAMED BUS.
///
/// ## WHY AN ARGUMENT AND NOT AN ENVIRONMENT VARIABLE
///
/// Same intent as `MEREDIAN_GEOCLUE_BUS_ADDRESS` (`src/location.rs:65`) and a much smaller diff:
/// **no new env var, no new const, no process-global state.** `tests/control_cli.rs` hands a
/// test-owned `dbus-daemon`'s address straight in, and the address reaches the CLI subprocesses as
/// `.env(...)` on THEIR spawn. Nothing in the test process is mutated.
///
/// 🔴 WHY A `set_var` SEAM WOULD HAVE BEEN WRONG HERE. `04-06` adds `tests/control_signals.rs`,
/// which runs several bus tests in PARALLEL inside one test binary. `DBUS_SESSION_BUS_ADDRESS` is
/// process-global: two tests setting it differently race, and whichever lost would silently probe the
/// other's bus. That is not a flake you can reproduce, it is a test that asserts about a stranger's
/// daemon. An argument cannot race.
///
/// The failure posture is IDENTICAL to [`serve_control_plane`], deliberately: a bad address prints
/// and returns `None`, because M101's contract — "a machine with no session bus must still dim on
/// time" — is about the daemon surviving, not about which address it failed on.
#[cfg(feature = "dbus")]
pub fn serve_control_plane_at(
    inward: ChannelSender<CoreMsg>,
    offset: chrono::FixedOffset,
    bus_address: &str,
) -> Option<zbus::blocking::Connection> {
    match zbus::blocking::connection::Builder::address(bus_address) {
        Ok(builder) => serve_control_plane_on(inward, offset, builder, Some(bus_address)),
        Err(e) => {
            report_bus_failure(&e);
            None
        }
    }
}

/// Print a name-ownership problem only when its text CHANGES, so a 5-second poll against a bus
/// that keeps refusing cannot fill the journal. `None` again means "healthy", which re-arms the
/// latch for the next failure.
#[cfg(feature = "dbus")]
fn report_name_problem(slot: &mut Option<String>, text: String) {
    if slot.as_deref() == Some(text.as_str()) {
        return;
    }
    eprintln!("meredian: {text}");
    *slot = Some(text);
}

/// Verify the well-known name is still ours; if it is not, ask the bus for it again.
///
/// 🔴 `release_name` BEFORE `request_name` is load-bearing. zbus caches `NameStatus::Owner` and
/// returns `AlreadyOwner` from `request_name_with_flags` without going to the bus at all when that
/// cache says we own it — which is exactly the state after the bus has taken the name away. The
/// release clears that cache (and tells the bus), so the subsequent request is a real `RequestName`.
///
/// ⚠️ NO `ReplaceExisting`. If another client owns the name we wait for it to go away rather than
/// steal it: stealing is what makes two daemons trade the name back and forth. A failure here is
/// logged through [`report_name_problem`] and retried on the next poll — the tint loop is untouched.
#[cfg(feature = "dbus")]
fn ensure_bus_name(connection: &zbus::blocking::Connection, last_problem: &mut Option<String>) {
    let bus_name = zbus::names::BusName::from_static_str(control::BUS_NAME)
        .expect("BUS_NAME is a valid well-known name");
    let owned = match zbus::blocking::fdo::DBusProxy::new(connection) {
        Ok(proxy) => match proxy.name_has_owner(bus_name) {
            Ok(owned) => owned,
            Err(e) => {
                report_name_problem(
                    last_problem,
                    format!(
                        "could not check ownership of {} ({e}); will retry",
                        control::BUS_NAME
                    ),
                );
                return;
            }
        },
        Err(e) => {
            report_name_problem(
                last_problem,
                format!(
                    "could not check ownership of {} ({e}); will retry",
                    control::BUS_NAME
                ),
            );
            return;
        }
    };
    if owned {
        if last_problem.take().is_some() {
            eprintln!("meredian: owns the D-Bus name {} again", control::BUS_NAME);
        }
        return;
    }
    let _ = connection.release_name(control::BUS_NAME);
    match connection.request_name(control::BUS_NAME) {
        Ok(()) => {
            last_problem.take();
            eprintln!("meredian: re-acquired the D-Bus name {}", control::BUS_NAME);
        }
        Err(e) => report_name_problem(
            last_problem,
            format!(
                "could not re-acquire {} ({e}); will retry",
                control::BUS_NAME
            ),
        ),
    }
}

/// The ONE body both entry points share: register the interface, claim the name, build, and hand
/// the loop its broadcast connection.
///
/// ⚠️ The chain and its `and_then`s are load-bearing and unchanged — see the note on
/// [`serve_control_plane`] about `serve_at` being fallible and about interfaces having to be
/// advertised before the name is claimed.
#[cfg(feature = "dbus")]
fn serve_control_plane_on(
    inward: ChannelSender<CoreMsg>,
    offset: chrono::FixedOffset,
    builder: zbus::blocking::connection::Builder<'_>,
    address: Option<&str>,
) -> Option<zbus::blocking::Connection> {
    // 🔴 04-06: THE HANDOFF LIVES HERE, NOT IN `start_secondary_thread`, AND THAT PLACEMENT IS THE
    // POINT.
    //
    // A `ChannelSender` clone clones the HANDLE, not the channel, and `ControlPlane::new` takes
    // `inward` BY VALUE — so this clone is taken first, or it is a use-after-move.
    //
    // ## WHY THIS BODY AND NOT THE CALLER
    //
    // This is the ONE body both entry points share, so placing the handoff here makes it
    // **unskippable**: `serve_control_plane` (production) and `serve_control_plane_at` (the
    // explicit-address seam `tests/control_cli.rs` and `tests/control_signals.rs` drive) both
    // broadcast. Had it gone in `start_secondary_thread`, the test seam would have needed to
    // replicate the production wiring by hand — and a test that hand-assembles the thing it is
    // testing witnesses the test, not the daemon. Worse, forgetting that line would not fail
    // loudly: it would simply make every signal test vacuously see zero signals and pass.
    let ready_tx = inward.clone();
    let plane = control::dbus_iface::Meredian::new(ControlPlane::new(inward, offset));
    match builder
        .serve_at(control::BUS_PATH, plane)
        // 🔴 Make the no-steal / no-yield guarantee EXPLICIT. These are zbus's defaults, but an
        // `AllowReplacement` request is what lets a rival's `ReplaceExisting` take the name away
        // from under us in the first place (Perplexity, CVE-2008-4311). `DoNotQueue` is always on.
        .map(|b| {
            b.allow_name_replacements(false)
                .replace_existing_names(false)
        })
        .and_then(|b| b.name(control::BUS_NAME))
        .and_then(|b| b.build())
    {
        Ok(connection) => {
            // 🔴 THE BROADCAST CONNECTION IS A SECOND ONE, NEVER A CLONE OF THIS. See
            // `open_broadcast_connection` for the full deadlock a clone would create: the loop
            // would hold the very `Arc` that owns the plane that owns the sender the loop is
            // parked on, so dropping the returned connection would release nothing and the daemon
            // would outlive its own teardown.
            //
            // 🔴 THE ORIGINAL IS RETURNED AND STAYS PUT. The caller keeps the connection that HOLDS
            // `org.meredian.Meredian` — dropping the last such `Connection` releases the well-known
            // name, which is how `tests/control_cli.rs` can serve, drop, and serve again on one bus.
            //
            // ⚠️ The `Result` is HANDLED, not discarded. A loop that has already stopped is not a
            // panic, and the honest outcome is a daemon that is serving but cannot broadcast —
            // exactly the same position as no bus at all, which is why `publish_fade_boundary`
            // treats `None` as silence rather than as an error.
            if let Some(broadcast) = open_broadcast_connection(address) {
                let _ = ready_tx.send(CoreMsg::ControlReady {
                    connection: broadcast,
                });
            }
            Some(connection)
        }
        Err(e) => {
            report_bus_failure(&e);
            None
        }
    }
}

/// 🔴 A SECOND, PLAIN CONNECTION FOR THE LOOP'S OWN BROADCASTS — AND IT MUST NOT BE THE SAME ONE.
///
/// ## THE DEADLOCK THIS EXISTS TO BREAK
///
/// `zbus::blocking::Connection` is an `Arc` around one connection, and that connection OWNS the
/// object registry, which owns the served plane, which owns the `ChannelSender<CoreMsg>` the loop
/// parks on. So handing the loop a **clone** makes a cycle that never breaks:
///
/// ```text
///   loop parks on rx.recv()
///        ▲ needs `inward` to drop
///        │
///   AppState.control_conn (a CLONE) ──holds──> the connection Arc
///        ▲ is dropped only when the loop exits
///        │
///        └── so neither ever happens
/// ```
///
/// The observable symptom is not a hang but a **silently immortal daemon**: dropping the returned
/// `Connection` releases only ONE `Arc`, the name `org.meredian.Meredian` stays claimed, `meredian
/// status` keeps answering from a daemon nobody is running, and a second daemon on that bus can
/// never claim the name. `tests/control_cli.rs::a_fresh_daemon_on_the_same_bus_hands_the_schedule_back`
/// is the witness, and it is a test 04-05 wrote BEFORE this problem existed.
///
/// ## WHY A SECOND CONNECTION AND NOT A WEAKNESS OR A CLOSE CALL
///
/// The loop needs something that can `emit_signal` and nothing else: no name, no registry, no
/// `inward`. A fresh connection to the same address has exactly those properties, and it is
/// released the moment the loop exits — which happens the moment `inward` drops, which happens the
/// moment the serving connection drops. Nothing else has to be coordinated.
///
/// ⚠️ The loop therefore still owns NO name and still cannot be reached BY NAME — it only
/// broadcasts. That asymmetry is the point, and it is why no `Drop` on `AppState` is needed.
#[cfg(feature = "dbus")]
fn open_broadcast_connection(address: Option<&str>) -> Option<zbus::blocking::Connection> {
    let builder = match address {
        Some(addr) => zbus::blocking::connection::Builder::address(addr),
        None => zbus::blocking::connection::Builder::session(),
    };
    match builder {
        Ok(b) => match b.build() {
            Ok(connection) => Some(connection),
            Err(e) => {
                // Not a serving failure, so it does NOT go through `report_bus_failure`: that
                // function's words are about `meredian toggle|on|off|status` not working, and the
                // methods DO work here. The daemon is serving; it is only silent.
                eprintln!(
                    "meredian: could not open the signal connection, so fade boundaries will \
                           not be broadcast ({e}); the control methods themselves are unaffected"
                );
                None
            }
        },
        Err(e) => {
            eprintln!(
                "meredian: could not open the signal connection, so fade boundaries will not \
                       be broadcast ({e}); the control methods themselves are unaffected"
            );
            None
        }
    }
}

/// 🔴 ONE place that reports a bus failure, so both entry points say the SAME words.
///
/// Before this existed the message lived inline in `serve_control_plane`'s error arm; duplicating
/// it would make the two entry points able to drift into saying different words about the same
/// failure, which is how a user ends up looking for a daemon that is serving fine.
#[cfg(feature = "dbus")]
fn report_bus_failure(e: &zbus::Error) {
    eprintln!("meredian: no session bus, so `meredian toggle|on|off|status` will not work");
    eprintln!("meredian: ({e}) — the schedule and the fade are unaffected");
}

/// 🔴 D2's BOUNDED WAIT, and it is a CEILING, never a target.
///
/// 250 ms is deliberately ~250× the sub-millisecond figure CONTROL-4 actually measures (see
/// `the_reply_resolves_under_one_millisecond`), because a ceiling set at the requirement's own
/// number would turn every scheduling hiccup — a busy machine, a GC pause, a compositor stall —
/// into a D-Bus error for a transition that DID happen. An unbounded `recv()` would be worse still:
/// if the loop had already stopped, thread 2 would never return and `join()` would hang forever,
/// which is the exact defect M100 exists to keep fixed.
///
/// A client that has already given up is not an error worth a panic: see `dispatch`.
pub const REPLY_TIMEOUT: StdDuration = StdDuration::from_millis(250);

// ---------------------------------------------------------------------------
// The loop
// ---------------------------------------------------------------------------

/// Arm CORE-11's single transition timer, returning the ping and the source to insert.
///
/// ⚠️ Called from EXACTLY ONE place — [`apply_transition_timer`], the single writer of the
/// transition slot — so "exactly one timer" is a property of the call graph rather than of a
/// review. A test asserts the slot is written from exactly one site.
///
/// The one-shot wakeup is a `Ping` plus its `PingSource` (measured: `calloop` 0.14.5 has no
/// `Timeout` and no `TimerHandle`). The returned pair is inserted into the loop by the caller; the
/// `Ping` is stored in the slot.
///
/// ⚠️ **THE PERIODIC WAKEUP IS NOT THIS PING, AND IT IS NO LONGER A PING AT ALL.** It is
/// [`arm_fade_tick`]'s `calloop::timer::Timer`, which re-arms itself; this `Ping` is the
/// ONE-SHOT that the timer's callback re-pings when the armed deadline has passed. The timer is
/// what enforces the 20 Hz cadence — a `Ping` that re-pinged itself made the eventfd permanently
/// readable and turned every dispatch into an immediate return.
///
/// ## 🔴 THE DEADLINE IS NOT HANDED TO THE PING, AND IT CANNOT BE
///
/// A `Ping` is an eventfd, not a timer: it has no notion of an instant, so there is nothing to
/// hand a deadline — or a delay — TO. The armed instant is therefore kept by the CALLER:
/// [`AppState::transition_armed`] holds the deadline and its generation, and the loop's 20 Hz
/// fade tick compares that deadline against the sample it already read and re-pings when it has
/// passed. A missed deadline fires on the next tick rather than being silently dropped, and the
/// comparison is made in SAMPLES — the same one-clock-read discipline the rest of this file
/// keeps.
///
/// ⚠️ **`at` IS DELIBERATELY NOT USED HERE, AND THAT IS THE MECHANISM RATHER THAN AN OMISSION.**
/// A delay computed in this function would come from the REAL clock, while the loop works in
/// samples — so the two could disagree, and a caller could not honour the value. (Measured: an
/// early draft pinged immediately when the deadline had passed, and every offline fixture whose
/// instants predate the host's wall clock fired on the first dispatch. The sample-based
/// comparison in [`apply_transition_timer`] is what makes the tests independent of today's date.)
/// The parameter stays because the caller arms FOR an instant and the call site should say so.
pub fn arm_transition(at: DateTime<Utc>) -> Result<(Ping, PingSource), std::io::Error> {
    let _ = at;
    make_ping()
}

/// Build the outer-owned 20 Hz fade tick: a self-re-arming `calloop::timer::Timer`.
///
/// DISTINCT from [`arm_transition`] BY DESIGN. The difference IS the fix: a `Timer` fires after
/// [`FADE_TICK_PERIOD`] and re-arms itself from its own callback through
/// `TimeoutAction::ToDuration(FADE_TICK_PERIOD)`, so nothing needs to keep a handle — whereas a
/// `Ping` source had to re-ping itself, and that made the eventfd permanently readable, so
/// `dispatch(Some(FADE_TICK_PERIOD))` returned immediately every iteration instead of sleeping
/// to the next tick.
///
/// This is the ONLY construction site of the fade tick's timer; `run_code` inserts it ONCE and
/// the callback re-arms it.
pub fn arm_fade_tick() -> calloop::timer::Timer {
    calloop::timer::Timer::from_duration(FADE_TICK_PERIOD)
}

/// 🔴 **09-01 / AUDIT F1 + CORE-11: THE SINGLE WRITER OF THE TRANSITION SLOT, AND THE FIRE PATH.**
///
/// Called from EXACTLY ONE place — the fade-tick callback in [`run_code`] — and it is the one
/// function that turns the engine's armed intent (`Snapshot::schedule.{armed_at_utc, generation}`)
/// into a live one-shot source on the loop. Three properties, each one a requirement:
///
/// * **Exactly one live deadline at any moment.** The slot is written ONCE, here; a deadline that
///   MOVED removes the previous source through `LoopHandle::remove` before inserting its
///   replacement, so two sources can never be armed for one schedule.
/// * **A deadline fires ONCE.** `transition_fired` latches the ping, so the ticks that run before
///   the fired message has been handled cannot ping again.
/// * **CONTROL-5: while the override is a STANDING pin, NOTHING is armed.** The desired deadline
///   is `None` and a previously armed source is removed — "no deadline may fire" is enforced on
///   the daemon side, not merely on the engine's. An ephemeral pin keeps the deadline: the next
///   transition is exactly what ends it.
///
/// The fired source sends [`CoreMsg::TransitionFired`] into a CLONE of the ONE channel built at
/// [`run_code`]'s single `calloop::channel::channel()` call — a `ChannelSender` clone is a handle
/// clone, never a second channel — carrying the ARMED generation (Copy) and a sample read at fire
/// time. The message travels inward through the real channel source, so the loop, not this
/// function, is what advances the engine.
///
/// Returns `true` when this call ARMED a fresh source or FIRED a due deadline; `false` otherwise
/// (including the DISARM that a standing pin performs — that is a removal, not an arming).
///
/// `sample` is the caller's one clock read, threaded in: this function reads no clock of its own,
/// and the one exception is [`arm_transition`]'s immediate-ping decision, which goes through the
/// same single [`now_utc`] site.
pub fn apply_transition_timer(
    state: &mut AppState,
    handle: &LoopHandle<AppState>,
    sender: &ChannelSender<CoreMsg>,
    sample: TimeSample,
) -> bool {
    // The engine's single intent, mapped to the slot's own type. `armed_at_utc` is `None` for a
    // schedule with nothing to arm (no location, a polar day/night), and that is a REAL answer
    // rather than an error.
    let snapshot = state.engine.snapshot();
    // Disarm on the LIFETIME, not the value: a standing pin is the only state where the
    // schedule is ignored. A warm standing pin suppresses exactly like `Disabled` does.
    let desired = if state.override_state.is_standing() {
        None
    } else {
        snapshot
            .schedule
            .armed_at_utc
            .map(|at_utc| TransitionTimer {
                at_utc,
                generation: snapshot.schedule.generation,
            })
    };

    let mut armed_now = false;
    if desired != state.transition_armed {
        // A moved (or cleared) deadline must leave no source behind: the previous token is removed
        // BEFORE the replacement is inserted, so the loop never holds two.
        if let Some(token) = state.transition_token.take() {
            handle.remove(token);
        }
        let mut ping: Option<Ping> = None;
        let mut token: Option<RegistrationToken> = None;
        if let Some(armed) = desired {
            match arm_transition(armed.at_utc) {
                Ok((p, source)) => {
                    // The callback captures the ARMED generation (`Copy`) and a CLONE of the
                    // channel sender. The clone is taken from the ONE channel — this file must
                    // never build a second one, and `tests/location_thread.rs` counts it.
                    let sender = sender.clone();
                    let generation = armed.generation;
                    match handle.insert_source(source, move |_, _, state| {
                        // One clock read per fire, through the file's single clock site. The
                        // offset is the engine's, exactly as the fade-tick callback reads it.
                        let observed = sample_now(state.engine.snapshot().offset);
                        let _ = sender.send(CoreMsg::TransitionFired {
                            generation,
                            observed,
                        });
                    }) {
                        Ok(t) => {
                            ping = Some(p);
                            token = Some(t);
                            armed_now = true;
                        }
                        Err(e) => {
                            eprintln!("meredian: cannot attach the schedule transition ({e})")
                        }
                    }
                }
                Err(e) => eprintln!("meredian: cannot arm the schedule transition ({e})"),
            }
        }
        // 🔴 THE ONE WRITE OF THE SLOT. Everything above computed; this assigns — and the
        // assignment is what `tests/daemon_lifecycle.rs` counts (exactly one).
        state.transition_timer = ping;
        state.transition_token = token;
        state.transition_armed = desired;
        state.transition_fired = false;
        if let Some(armed) = desired {
            // The loop's local copy follows the engine's intent, so the message this source is
            // about to deliver can never be rejected as stale because the loop lagged a handler
            // that bumped the generation.
            state.generation = armed.generation;
        }
    }

    // A deadline that has passed fires now, ONCE. `Ping::ping` takes `&self`; the latch is what
    // makes "once" true across the ticks that run before the fired message is handled.
    let fired = match state.transition_armed {
        Some(armed) if !state.transition_fired && sample.utc_now >= armed.at_utc => {
            if let Some(ping) = state.transition_timer.as_ref() {
                ping.ping();
            }
            state.transition_fired = true;
            true
        }
        _ => false,
    };
    armed_now || fired
}

/// Build the event loop, install the sources, and run until a signal or a shutdown message.
///
/// ⚠️ **This returns `ExitCode` and owns everything.** `state` is moved in, not borrowed, so there is
/// no handle for anyone else to reach. That is the structural form of "no shared `AppState`".
///
/// `startup` is LOCATION-6's resolved tier inputs; see [`run_code`].
pub fn run(state: AppState, startup: location::StartupInputs) -> std::process::ExitCode {
    std::process::ExitCode::from(run_code(state, startup))
}

/// The loop, as a plain `u8` exit code. See [`AppState::shutdown`] for why a testable verdict is a
/// number rather than an opaque type.
///
/// ⚠️ WHY THIS EXISTS: `std::process::ExitCode` has **no** value accessor — `code.code()` is `E0599`
/// and there is no `From<ExitCode> for ExitCode` — so `src/main.rs` cannot read the loop's verdict out
/// of one. Returning the number and wrapping it here keeps ONE place that decides what the loop's
/// outcome means.
///
/// 🔴 **`startup` IS WHAT THE CONFIG FILE KNEW THAT THIS FUNCTION CANNOT RE-DERIVE.** The engine's
/// snapshot carries the schedule MODE (the config threaded it in through `CoreConfig`), but nothing in
/// `AppState` carries `[location]`'s coordinates or its acquisition thresholds — core is frozen and
/// holds no such section. So the caller resolves them once and hands them across the boundary as a
/// plain value, exactly as the offset and the gate thresholds already are. This function reads no
/// configuration file of its own: `config::` stays the only filesystem READER, and the one file this
/// function touches is the tier-4 cache, read through `privacy::location_cache`.
pub fn run_code(mut state: AppState, startup: location::StartupInputs) -> u8 {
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
    let _msg_token: RegistrationToken =
        match loop_handle.insert_source(msg_rx, |event, _, state| {
            if let calloop::channel::Event::Msg(msg) = event {
                handle_core_msg(state, msg);
            }
            // `Channel<T>`'s `Ret` is `()` too, so the callback returns unit.
        }) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("meredian: cannot attach the message channel ({e})");
                return 1;
            }
        };

    let _signals: SignalSources = match install_signals(&loop_handle) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "meredian: cannot install signal sources ({e}); refusing to run a daemon that \
                       cannot be stopped cleanly"
            );
            return 1;
        }
    };

    // The 20 Hz fade tick. Its source is a `Timer` that re-arms itself from its own callback
    // through `TimeoutAction::ToDuration(FADE_TICK_PERIOD)` — the same mechanism the re-assert
    // backstop below uses, and the fix for the self-ping hot loop: a `Ping` source had to be
    // re-pinged by its own callback, which left the eventfd permanently readable and made every
    // `dispatch(Some(FADE_TICK_PERIOD))` return immediately instead of sleeping to the next tick.
    // There is NO kicker and no state slot: the `Timer` fires `FADE_TICK_PERIOD` after insertion
    // on its own, and it needs no handle to re-arm itself.
    let fade_timer = arm_fade_tick();
    // 🔴 09-01 / F1: THE TRANSITION SOURCE'S HANDLES, CLONED BEFORE THE FADE-TICK CLOSURE
    // CAPTURES THEM.
    //
    // * `transition_sender` is a clone of `_outward` — a `ChannelSender` clone is a HANDLE clone,
    //   so this is the SAME channel, never a second `calloop::channel::channel()`. It is taken
    //   HERE, before `start_secondary_thread(_outward, ..)` moves the original, which is the same
    //   discipline the `location_sender` clone below follows.
    // * `transition_handle` is a clone of the loop handle, because `apply_transition_timer`
    //   inserts (and removes) sources: `LoopHandle` is `Clone` with no bound on `Data` (measured,
    //   `loop_logic.rs:84`), so the closure can hold one without `AppState: Clone`.
    let transition_sender = _outward.clone();
    // 🔴 11-01 / CORE-13: THE RESUME PRODUCER'S SENDER — the same ONE channel, taken at the same
    // place. `post_resume_if_skewed` posts `CoreMsg::Resumed` into it when the tick's sample is a
    // resume-shaped jump; a `ChannelSender` clone is a HANDLE clone, so this is never a second
    // `calloop::channel::channel()`.
    let resume_sender = _outward.clone();
    // 🔴 11-02 / CORE-12(c): THE OFFSET RECHECK'S SENDER — the same ONE channel, taken at the same
    // place. The fade-tick callback posts `CoreMsg::OffsetChanged` into it when the filesystem
    // resolver answers a DIFFERENT offset than the engine holds; a `ChannelSender` clone is a HANDLE
    // clone, so this is never a second `calloop::channel::channel()`.
    let offset_sender = _outward.clone();
    let transition_handle = loop_handle.clone();
    let _fade_token: RegistrationToken =
        match loop_handle.insert_source(fade_timer, move |_, _, state| {
            // ⚠️ NO RE-PING HERE, AND THAT IS THE FIX. The old first statement was
            // `fade_ping.ping()`, which made the eventfd permanently readable: every
            // `dispatch(Some(FADE_TICK_PERIOD))` returned immediately and the "20 Hz" was an
            // unbounded hot loop. The `Timer` sleeps for the period, and this callback re-arms it
            // at its tail.
            // ONE sample for both consumers, exactly as `tick`'s own doc requires.
            let sample = sample_now(state.engine.snapshot().offset);
            // 🔴 11-01 / CORE-13: THE RESUME CHECK COMES FIRST, AND THE TICK IS SKIPPED WHEN IT
            // FIRES. ONE snap path, not two: the message's handler snaps and commits, and
            // skipping this iteration's tick also stops the engine's own FadeTick skew detector
            // from racing it. An ordinary sample takes the tick exactly as before.
            if post_resume_if_skewed(state, &resume_sender, sample) {
                // The handler does the work for this sample; nothing else may run for it.
            } else {
                // 🔴 11-03 / AUDIT F7: THE TICK'S OUTCOME IS READ, NOT DISCARDED. The `Ok` arm
                // re-arms the error latch; the `Err` arm's line carries the adapter's own
                // `Display` verbatim, so a named refusal reaches the journal instead of dying in
                // a dropped `Result` — and a repeated identical failure does not spam it.
                let outcome = tick(state, sample);
                match outcome.committed {
                    Ok(_) => note_ok(state),
                    Err(e) => {
                        if report_error_once(state, &e) {
                            eprintln!(
                                "meredian: the fade tick could not apply a frame ({e}); the next \
                                 tick retries"
                            );
                        }
                    }
                }
                // 🔴 09-01 / F1: THE SCHEDULE'S TRANSITION IS ARMED AND FIRED HERE. The 20 Hz
                // fade tick IS the timer CORE-11 describes: a `Ping` cannot carry a deadline, so
                // this callback compares the armed instant against the sample above and re-pings
                // the one-shot when it has passed. `apply_transition_timer` is the single writer
                // of the transition slot; the fired message reaches the engine through the
                // channel source.
                let _ =
                    apply_transition_timer(state, &transition_handle, &transition_sender, sample);
            }
            // 🔴 11-02 / CORE-12(c) + LIFECYCLE-7: THE RUNTIME OFFSET RECHECK.
            //
            // AFTER the tick and OUTSIDE the resume skip, because the recheck is about the CIVIL
            // ZONE, not about this iteration's fade work: a resume across a DST boundary must both
            // snap (the branch above) and re-arm (here), and the re-read is a few `readlink`s on the
            // loop thread once per `OFFSET_RECHECK_PERIOD` — never a subprocess, and never once per
            // tick.
            //
            // ⚠️ The `eprintln` is bounded by the period itself (at most once per hour, because the
            // instant is stamped BEFORE the resolve), so it needs no latch.
            if offset_recheck_due(state.offset_checked_utc, sample.utc_now) {
                state.offset_checked_utc = Some(sample.utc_now);
                match timezone::resolve_local_offset(sample.utc_now) {
                    Ok(resolved) => {
                        post_offset_change_if_changed(state, resolved, &offset_sender, sample);
                    }
                    Err(e) => eprintln!(
                        "meredian: could not re-read the timezone ({e}); keeping the last known \
                         offset"
                    ),
                }
            }
            // Re-arm for the NEXT period from NOW, exactly as the re-assert timer below does: a
            // tick that took longer than the period must not schedule the next one in the past,
            // which is how a periodic source becomes a busy loop. This return value IS the next
            // wakeup — there is no handle to ping.
            calloop::timer::TimeoutAction::ToDuration(FADE_TICK_PERIOD)
        }) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("meredian: cannot attach the fade tick ({e})");
                return 1;
            }
        };

    // 🔴 RESILIENCE-2: ONE SELF-REARMING CALLOOP TIMER, AND IT IS **NOT** A NEW CHANNEL.
    //
    // The `calloop::channel::channel()` count above stays exactly 1 — this source writes nothing
    // into the loop, because it CALLS the pass directly, on the loop thread. That is the whole
    // difference between a timer and a ping-backed periodic source: a `Timer` is armed ONCE and
    // re-arms itself from its own callback through `TimeoutAction::ToDuration`, whereas a `Ping`
    // source must be re-pinged by its own callback and therefore needs an owned handle to do it
    // (which is why the transition's one-shot is a slot and this is not — and why the fade tick,
    // once a `Ping` slot, is now a `Timer` in the loop like this one).
    //
    // ⚠️ THE TIMER LIVES IN THE LOOP, NOT ON `AppState`, for the same reason `AppState::reassert_secs`
    // is a bare `u64`: a `Timer` field would be another timer slot on the daemon's state, and
    // `transition_timer`/`watchdog` already carry the explanation that this field's own doc points
    // at. The configuration travels in; the mechanism stays in the loop.
    if let Some(interval) = reassert_interval(state.reassert_secs) {
        let timer = calloop::timer::Timer::from_duration(interval);
        let _reassert_token: RegistrationToken =
            match loop_handle.insert_source(timer, move |_, _, state| {
                let sample = sample_now(state.engine.snapshot().offset);
                // 🔴 11-03 / AUDIT F7: the re-assert's outcome is read through the SAME latch as
                // the fade tick's — one mechanism, so a refusal cannot be reported by one pass
                // and swallowed by the other.
                let outcome = reassert(state, sample);
                match outcome.committed {
                    Ok(_) => note_ok(state),
                    Err(e) => {
                        if report_error_once(state, &e) {
                            eprintln!(
                                "meredian: the re-assert pass could not apply a frame ({e}); the \
                                 next pass retries"
                            );
                        }
                    }
                }
                // Re-arm for the NEXT interval from NOW, not from the scheduled instant: a pass
                // that took longer than the interval must not schedule the next one in the past,
                // which is how a periodic source becomes a busy loop.
                calloop::timer::TimeoutAction::ToDuration(interval)
            }) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("meredian: cannot arm the re-assert backstop ({e})");
                    return 1;
                }
            };
    } else {
        // ⚠️ NOT AN ERROR. `0` is the documented disable value and a user chose it, so this is one
        // line naming the choice — never a warning, never a failure, and never a silent no-op that
        // would let a user believe a backstop is running when it is not.
        eprintln!(
            "meredian: `resilience.reassert_secs = 0`, so the periodic re-assert backstop is \
             disabled by configuration"
        );
    }

    // Thread 2: started, named, and carrying nothing. See the module doc for why.
    // ⚠️ `_outward` is the sender built at the `calloop::channel::channel()` line above — the loop's
    // ONE inward channel, handed out rather than duplicated. A SECOND inward channel would be two
    // paths into one `override_state`, which is the "exactly one timer turns into two" shape in a
    // different slot, and LIFECYCLE-1 forbids it.
    // ⚠️ The offset is the ENGINE's, not a second one computed here: `run_code` already samples
    // `state.engine.snapshot().offset`, and a thread that derived its own would be a second source
    // of truth for the same question.
    // ⚠️ ONE CHANNEL, TWO SENDERS (D2). `_outward` is the sender built at the
    // `calloop::channel::channel()` line above. `.clone()` on a `ChannelSender` clones the HANDLE,
    // not the channel, so this is the same channel with a second owner — NOT a second inward path.
    // `calloop::channel::channel()` MUST NOT appear a second time in this file, and
    // `tests/location_thread.rs::exactly_one_executable_calloop_channel_serves_core_msgs` proves the
    // executable count is still exactly one.
    //
    // 🔴 THE CLONE IS TAKEN **BEFORE** `start_secondary_thread`, AND THAT IS LOAD-BEARING: that
    // function takes its sender BY VALUE, so `_outward` is moved into thread 2 and any clone taken
    // afterwards would be a use-after-move (E0382). Thread 3 gets the clone and thread 2 keeps the
    // original — which of the two ends up holding the original is immaterial to D2, and both are the
    // same channel either way.
    let location_sender = _outward.clone();
    // The logind listener gets its own handle on the SAME channel, cloned before `_outward` is
    // moved into thread 2 for the same reason (E0382 otherwise). It is a clone of the handle,
    // not a second channel.
    let logind_sender = _outward.clone();

    // 🔴🔴🔴 LOCATION-6 — THE FOUR-TIER COORDINATE CHAIN, RESOLVED ONCE, BEFORE ANY THREAD STARTS.
    //
    // `location::plan_startup` is the decision and this is the wiring: read the tier-4 cache, ask
    // the decision, post whatever it says, and start the provider thread only when the decision
    // says so. Three properties of that order are load-bearing rather than tidy:
    //
    // 1. **THE CACHE IS READ BEFORE THE SEEDS ARE POSTED.** A seed that arrived after the first
    //    geoclue fix would be posted second and overwrite a live fix with a stale one.
    // 2. **THE SEEDS GO THROUGH THE SAME `CoreMsg` THE GEOCLUE PATH USES.** One message type for
    //    "adopt this location", so the loop's handler needs no arm per tier and a cache-sourced
    //    location is indistinguishable from a live one except by `quality.source` — which is the
    //    point of D6 carrying provenance at all.
    // 3. **THE POSTS HAPPEN BEFORE THE LOOP DISPATCHES.** Sending into a `calloop` channel before
    //    its source is served is QUEUING, not shared state: the messages sit in the channel's buffer
    //    and are handled in order on the first iteration. That is ordering, which is exactly what
    //    LIFECYCLE-1 wants — no interior mutability anywhere near this block.
    //
    // ⚠️ ONE CLOCK READ, and it is the same `sample_now` the fade-tick callback calls, not a second
    // derivation of "now" beside it. Its only job is the cache's age: how stale the seed is, as
    // opposed to how old the fix inside it is.
    let startup_sample = sample_now(state.engine.snapshot().offset);
    // 🔴 05-06 / LOCATION-9 — the ONE call site, at STARTUP only, and it sits BEFORE the seeds are
    // posted so the very first recompute already carries the configured angles.
    //
    // ⚠️ **WHY IT IS NOT IN `Input::LocationAccepted`'s HANDLER AND NOT PER FIX.** The angles are
    // configuration, and config is startup-loaded by design: a mid-run change is not a thing, so
    // installing them at the top of `run_code` (beside the other startup decisions) is both the
    // earliest legal moment and the only one that cannot arm an intermediate deadline at the
    // default angle. The call is set-only — it does not arm and emits no `Notice` — so the first
    // recompute's `Notice::ScheduleRecomputed { reason: Startup }` describes the angles it actually
    // used.
    //
    // `SolarAngle` reaches this file by full module path, exactly as `core::solar::Location` does.
    let (rise_angle, set_angle) = startup.event_angles;
    state.engine.set_event_angles(rise_angle, set_angle);
    let plan = location::plan_startup(
        &startup.mode,
        startup.coords,
        privacy::location_cache::read_last_fix().as_ref(),
        startup_sample.utc_now.timestamp().max(0) as u64,
    );
    for msg in location::startup_seeds(&plan, startup_sample.offset) {
        // A failed send means the loop is gone, in which case there is nobody to tell and the
        // daemon is shutting down. Nothing here may panic on that path.
        let _ = _outward.send(msg);
    }

    // Thread 3's stop sender and handle, held apart so a plan that starts NO thread leaves both
    // slots empty and the teardown below stays symmetric: dropping `None` and skipping a `None`
    // join are no-ops, so the drop-before-join discipline is preserved arm for arm rather than
    // being conditional on a shape that does not exist in the manual/`UseConfig` case.
    let mut thread3_stop: Option<Sender<String>> = None;
    let mut thread3: Option<std::thread::JoinHandle<()>> = None;

    let (_tx2, thread2) = start_secondary_thread(_outward, state.engine.snapshot().offset);

    // Thread 3: the GeoClue2 client, on its own named thread. See the module doc for what each
    // thread carries and why neither reuses the other's name.
    // ⚠️ THE ENGINE'S OFFSET AGAIN, for the same reason as thread 2: one sample, threaded through.
    //
    // 🔴 **THE THREAD STARTS IF AND ONLY IF `location::should_acquire` SAYS SO, AND THE SPAWN SITS
    // UNDER THAT CALL.** This is tier 1 and tier 2 of LOCATION-6, in code: `[location]` coordinates
    // in the config file mean there is nothing to ask a provider for, and a manual schedule means no
    // location machinery is wanted at all — so on both of those paths GeoClue is never contacted, no
    // acquisition is attempted, and the provider is never told this application exists. LOCATION-10's
    // "works with geoclue entirely absent" is therefore structural rather than hopeful, and a test
    // greps for exactly this shape (`tests/location_chain.rs`'s skip witness) so a future refactor
    // cannot quietly start the thread again.
    //
    // 🔴 05-02's hand-off, closed by this plan: the two thresholds are the FILE's values, resolved
    // once by `src/main.rs` through `LocationSection::gate_config`, not the built-in defaults. They
    // are handed across the thread boundary as a plain pair and never re-read on that thread, so a
    // threshold cannot move under a running gate.
    if location::should_acquire(&startup.mode, startup.coords) {
        let (stop, handle) = location::spawn_location_thread(
            location_sender,
            state.engine.snapshot().offset,
            startup.gate_config,
        );
        thread3_stop = Some(stop);
        thread3 = Some(handle);
    }

    // The logind listener: sleep/hibernate resumes and session lock edges, on its own named
    // thread. Unlike thread 3 it is never conditional: `[wake]` is a daemon behaviour, not a
    // location-provider one, and its default (`time`) is meaningful with a manual schedule too.
    // ⚠️ The ENGINE'S OFFSET again: one sample, threaded through, never re-derived on that thread.
    let (logind_stop, logind_thread) =
        logind::spawn_logind_thread(logind_sender, state.engine.snapshot().offset);

    let mut running = true;
    while running {
        if let Err(e) = event_loop.dispatch(Some(FADE_TICK_PERIOD), &mut state) {
            eprintln!("meredian: event loop dispatch failed: {e}");
            break;
        }
        running = !state.stopping;
    }

    state.shutdown();
    // 🔴 ORDER IS THE WHOLE POINT. `drop(stop)` must come BEFORE `join()` for BOTH threads:
    // `tests/control_thread.rs::shutdown_returns_even_while_a_call_is_in_flight` already carries the
    // message "`join()` did not return after the stop sender was dropped, so the daemon would hang on
    // shutdown". Joining a thread that is still waiting on its channel is a deadlock, not a slow
    // shutdown. Thread 3 is no exception — its pump re-checks its stop sender once per poll period,
    // so the wait is bounded rather than absent, which is why the same discipline applies.
    drop(_tx2);
    let _ = thread2.join();
    // Thread 3 may not exist: a manual schedule and a config-coordinates schedule start NO location
    // thread, so there is no sender to drop and no handle to join. Both no-ops are spelled out
    // rather than folded away, so the symmetry with thread 2 is visible on the page.
    drop(thread3_stop);
    if let Some(handle) = thread3 {
        let _ = handle.join();
    }
    // The logind listener follows the same discipline: its stop sender is dropped before the
    // join, and its watchdog closes the connection so the blocking iterator returns. No `Option`
    // here because the thread is never conditional.
    drop(logind_stop);
    let _ = logind_thread.join();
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

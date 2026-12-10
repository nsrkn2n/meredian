//! Meredian — pure colour / fade / schedule core, plus the config reader that
//! lives OUTSIDE the core boundary.
//!
//! Layering (enforced by `meredian-ci core-boundary`, CORE-15):
//!   core::    pure. Turns a validated `CoreConfig` + a `TimeSample` into a `Mat3`.
//!             No files, sockets, timers, or process reads. Ever.
//!   config::  the only module that reads the filesystem, and only at startup.

pub mod config;
pub mod core;

// PHASE 2 (BACKEND-1/2/3/11). Plan 02-02 owns this file: the module map is declared ONCE here
// so no later Phase 2 plan ever edits it. 02-02 also creates each of these files, so every
// line below has something to point at from this commit onward.
// Dependency direction, verbatim from 02-CONTEXT.md:
//   core/        -> pure math, tint, fade, scheduling
//   backend.rs   -> the backend-agnostic contract (BACKEND-1/2)          [02-02 Task 2]
//   reconcile.rs -> quantise -> compare quantised matrices -> invoke trait [02-06]
//   adapters/    -> protocol implementations                            [02-03/02-04/02-06]
//   detect.rs    -> runtime compositor detection + nesting refusal       [02-05]
//   backend_gate.rs -> compile-time feature selection (BACKEND-11)      [02-05]
//   status.rs    -> BACKEND-2's family capability table + the `status` reporting surface [02-07]
//
// ⚠️ This block is 02-02's ONE deliberate departure from "src/lib.rs stays frozen", recorded so
// `gsd-verifier` does not fail correct code. A new top-level module cannot exist without being
// declared, and 02-CONTEXT.md freezes only `src/core/mod.rs` — NOT this file. The two ORIGINAL
// lines above (`config`, `core`) are untouched; everything below is appended.
//
// ⚠️ `status` is a SECOND such departure, recorded the same way and for the same reason (02-07).
// BACKEND-2 names two reporting surfaces and only one shipped; `src/status.rs` holds the
// family-aware capability answer and the `status` subcommand's renderer. It is a top-level sibling
// of `core/`, NOT a member of it, and `src/adapters/mod.rs` stays frozen at exactly four module
// declarations — the feature gate is read at RUNTIME from `backend_gate::compiled_backends()`
// instead.
//
// ⚠️ `startup_fade` is a THIRD such departure (plan 03-02). It is a top-level sibling of `core/`, NOT
// a member of it: ROADMAP Phase-3 criterion 5's mechanism, reconstructing the in-fade state a
// restarted daemon must resume from, and `src/core/` is FROZEN so the shadow is built through
// `pub` core API rather than by editing core. Its absence from `src/core/mod.rs`'s module map is
// deliberate and re-verified by that plan.
//
// ⚠️ `daemon` is a FOURTH such departure (plan 03-04): LIFECYCLE-1's `calloop` loop, its `AppState`
// owned BY VALUE, and the two named timer slots. Also a top-level sibling of `core/`, NOT a member.
pub mod adapters;
pub mod backend;
pub mod backend_gate;
pub mod daemon;
pub mod detect;
pub mod protocol;
pub mod reconcile;
pub mod startup_fade;
pub mod status;

// ⚠️ `hydration` is a FIFTH such departure (plan 03-05): LIFECYCLE-3's six startup steps, with an
// injectable `HydrationSink` carrying a MONOTONIC STEP INDEX so the order is a whole-vector equality
// over integers rather than a journal grep a self-documenting tree would satisfy. Also a top-level
// sibling of `core/`, NOT a member, and it re-implements nothing core already does: steps 4/5/6 are ONE
// `Engine::handle` call.
pub mod hydration;

// ⚠️ `notify` is a SIXTH such departure (plan 03-06): LIFECYCLE-5's `READY=1` / watchdog / `STOPPING=1`
// surface. A top-level sibling of `core/`, NOT a member. It exists as its own module precisely so the
// "harmless when there is no systemd" policy is stated ONCE rather than at three call sites.
pub mod notify;

// ⚠️ `timezone` is a SEVENTH such departure (plan 03-07): LIFECYCLE-7's filesystem resolution of the
// system's zone. A top-level sibling of `core/`, NOT a member — and `src/core/localtime.rs` is right
// that it "performs no zoneinfo read", so the read lives here while the DST-ambiguity POLICY stays in
// core. The process-local type is used ONLY as a cross-check in one test, never as a source: it follows
// `$TZ`, and `$TZ` is unset on a machine whose localtime is America/Detroit.
pub mod privacy;
pub mod timezone;

// ⚠️ `control` is an EIGHTH such departure (plan 04-01): CONTROL-1's bus identity and CONTROL-2's fixed
// method set. A top-level sibling of `core/`, NOT a member — and the load-bearing detail is that only
// its `dbus_iface` submodule is `#[cfg(feature = "dbus")]`. The pure parts (the three constants,
// `Override`, `Verb`, `apply`, `STATUS_KEYS`, `StatusReport`, `ControlDispatch`) are unconditional, so
// the override state machine stays testable in the no-D-Bus closure that `tests/core_boundary.rs`
// guards, while `--features backend-hyprland` without `dbus` still compiles.
pub mod control;

// ⚠️ `location` is a NINTH such departure (plan 05-01): LOCATION-1's thread identity and
// LOCATION-3's GeoClue2 client. A top-level sibling of `core/`, NOT a member — and the load-bearing
// detail is the same one `control` sets: only its `geoclue` submodule is `#[cfg(feature = "dbus")]`,
// while `LOCATION_THREAD_NAME`, `GEOCLUE_BUS_ADDRESS_VAR`, `PATH_QUEUE_CAPACITY`, `PUMP_POLL`,
// `geoclue_bus_address`, `Fix`, `PumpReport`, `offer_path`, `pump`, `park` and
// `spawn_location_thread` are unconditional. So the bus-address switch and the whole bounded
// hand-off stay testable in the no-D-Bus closure that `tests/core_boundary.rs` guards, and
// `--features backend-hyprland` without `dbus` still compiles.
pub mod location;

// ⚠️ `topology` is an ELEVENTH such departure (plan 06-03): OUTPUTS-5's clone-group SOURCE. A
// top-level sibling of `core/`, NOT a member, and deliberately protocol-free (it reads
// `hyprctl`'s JSON through `serde_json` and touches no Wayland type) so it compiles and is
// testable in every feature combination. The load-bearing detail is the same one `outputs`
// sets: the subprocess lives in exactly ONE implementation — `HyprctlTopology`'s constructor —
// which the adapter never calls, so no frame path can reach it. `NoTopology` is the honest
// default wherever the compositor's tooling is absent, and `Availability` is what keeps "I
// found no mirrors" distinguishable from "I could not look". `src/core/` is untouched.
pub mod topology;

// ⚠️ `outputs` is a TENTH such departure (plan 06-01): OUTPUTS-2/3's pure selection chain — the
// four-step name → description → registry-index resolution, the `SelectorQuality` gate that keeps a
// below-v4 bind from silently claiming a name, and the event-driven fallback warning. A top-level
// sibling of `core/`, NOT a member, and deliberately protocol-free so it compiles and is testable in
// every feature combination: it reads `crate::backend::OutputInfo` and nothing else. The wire-level
// behaviour it depends on (which outputs exist, what their quality is) is the adapter's job, and the
// deliberate absence of the `zxdg_output_v1` step is recorded in the module's own doc.
pub mod outputs;

// ⚠️ `conflict` is a TWELFTH such departure (plan 07-01): RESILIENCE-1's GNOME/KDE half. A top-level
// sibling of `core/`, NOT a member, declared UNCONDITIONALLY like `status` — and the load-bearing
// detail is the same one `control` and `location` set: only the REAL session-bus read is
// `#[cfg(feature = "dbus")]`, while `ConflictState`, `PropertyRead`, `read_conflict_with`,
// `read_conflict` and `SessionBus` are unconditional. So the three-state decision stays testable in
// the no-D-Bus closure that `tests/core_boundary.rs` guards, and a build without `dbus` answers
// `Unknown` (never a false `Inactive`) rather than failing to compile. The Hyprland half of
// RESILIENCE-1 is SEEDED in `src/adapters/probe.rs` and deliberately untouched here.
pub mod conflict;

// ⚠️ 08-01 added NO top-level module, and none is needed: `adapters/niri.rs` is a SUBMODULE of the
// existing `adapters` map, so `lib.rs` needs no declaration at all. This line is the one-line
// pointer the plan asks for rather than a new paragraph — 08-01 shipped the fifth `CtmBackend`
// (the niri fork's newline-framed JSON IPC, ungated, no protocol crate) and `src/core/` is
// UNTOUCHED. The existing EIGHTH/NINTH/TENTH/ELEVENTH/TWELFTH notes above are NOT renumbered.

// ⚠️ `logind` is a THIRTEENTH such departure: the sleep/hibernate-resume and session-lock listener
// behind `[wake]`. A top-level sibling of `core/`, NOT a member, declared UNCONDITIONALLY like
// `location` and `conflict` — and the load-bearing detail is the same one they set: only the REAL
// system-bus pump is `#[cfg(feature = "dbus")]`, while `LOGIND_THREAD_NAME`, `restored_override`
// (the pure wake policy) and `spawn_logind_thread` are unconditional. So the policy stays testable
// in the no-D-Bus closure that `tests/core_boundary.rs` guards, and `--features backend-hyprland`
// without `dbus` still compiles and parks on the same stop sender.
pub mod logind;

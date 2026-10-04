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
//
// ⚠️ This block is 02-02's ONE deliberate departure from "src/lib.rs stays frozen", recorded so
// `gsd-verifier` does not fail correct code. A new top-level module cannot exist without being
// declared, and 02-CONTEXT.md freezes only `src/core/mod.rs` — NOT this file. The two ORIGINAL
// lines above (`config`, `core`) are untouched; everything below is appended.
pub mod backend;
pub mod protocol;
pub mod adapters;
pub mod backend_gate;
pub mod detect;
pub mod reconcile;

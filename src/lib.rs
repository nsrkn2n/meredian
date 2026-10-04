//! Meredian — pure colour / fade / schedule core, plus the config reader that
//! lives OUTSIDE the core boundary.
//!
//! Layering (enforced by `meredian-ci core-boundary`, CORE-15):
//!   core::    pure. Turns a validated `CoreConfig` + a `TimeSample` into a `Mat3`.
//!             No files, sockets, timers, or process reads. Ever.
//!   config::  the only module that reads the filesystem, and only at startup.

pub mod config;
pub mod core;

// PHASE 2 (BACKEND-3). Plan 02-02 owns this file: the module map is declared ONCE here so no
// later Phase 2 plan ever edits it. The remaining five lines are appended by 02-02 Task 3,
// which also creates each of their files as a named placeholder in the same commit.
// Dependency direction, verbatim from 02-CONTEXT.md:
//   core/        -> pure math, tint, fade, scheduling
//   backend.rs   -> the backend-agnostic contract (BACKEND-1/2)          [02-02 Task 2]
//   reconcile.rs -> quantise -> compare quantised matrices -> invoke trait [02-06]
//   adapters/    -> protocol implementations                            [02-03/02-04/02-06]
//   detect.rs    -> runtime compositor detection + nesting refusal       [02-05]
pub mod backend;
pub mod protocol;

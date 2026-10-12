//! The adapter layer — one protocol implementation per compositor family.
//!
//! This map is declared ONCE, by plan 02-02, and every submodule file is created in the same
//! commit as a named placeholder. No later Phase 2 plan edits this file: 02-03, 02-04, 02-05
//! and 02-06 each fill in their own submodule. That is the mechanical basis on which the
//! later waves are collision-free.
//!
//! Dependency direction, verbatim from 02-CONTEXT.md:
//!   `core/` -> `reconcile.rs` -> `adapters/`. Nothing here may be imported by `core/`; the
//!   `core-boundary` gate (CORE-15) enforces the first half of that mechanically.
//!
//! ## Why `hyprland` is gated and the others are not
//!
//! The gate is **the feature list**, not symmetry. `backend-hyprland` is the only feature in
//! `[features]` that names a `dep:`, so it is the only one that can pull a protocol crate into
//! the build. `wayland-client` is `optional = true` and is reachable ONLY through
//! `backend-hyprland`, so under any other combination the crate does not exist — while an
//! ungated `hyprland` declaration would still try to compile code importing it.
//!
//! Measured, with this crate's own `[features]` table (each line is
//! `cargo check --no-default-features --features <that>`, exit status and `E0433` count):
//!
//! | `hyprland` declaration | `--no-default-features --features …` | result |
//! |---|---|---|
//! | ungated | `backend-hyprland` | `rc=0` |
//! | ungated | `backend-gnome` | **`rc=101`, `error[E0433]`** |
//! | ungated | `backend-kwin` | **`rc=101`, `E0433`** |
//! | ungated | `backend-x11` | **`rc=101`, `E0433`** |
//! | gated on `backend-hyprland` | all seven non-empty combinations | `rc=0`, zero `E043x` |
//!
//! (The prose above deliberately never spells the declaration verbatim, so that no prose line in
//! this file can be mistaken for one.)
//!
//! So the declaration must agree with the bindings block it wraps. BACKEND-11's powerset is
//! additive and includes those three combinations, so an ungated declaration would fail
//! BACKEND-11 on correct code — and 02-05 CANNOT fix it, because its `files_modified` is
//! `src/detect.rs` + `src/backend_gate.rs` only, and 02-03's stop conditions forbid editing
//! this file. Hence the gate lives HERE, in the one plan that owns this file.
//!
//! The others are deliberately NOT gated:
//!
//! * `fake` imports only `crate::backend` and `crate::core`, with no protocol dependency
//!   (measured: compiles under `backend-x11` alone, where `wayland-client` is absent). 02-06's
//!   reconciler tests need it under **every** combination, so gating it would break the very
//!   tests BACKEND-14 is verified by.
//! * `inspect` spawns `hyprctl` through `std::process`; no protocol import. Backend detection
//!   (BACKEND-12/13, 02-05) has to work in a build with no backend feature at all, so an
//!   ungated inspector is **required**, not merely permitted.
//! * `probe` operates on `&RenderSettings` and `&dyn CtmBackend`, so it is backend-agnostic by
//!   construction. BACKEND-9's behavioural self-test decides for an *unknown* compositor and
//!   must be runnable in any combination; a `cfg` here would make it unrunnable exactly when
//!   it is needed.
//! * 🔴 **`niri` (08-01) joins them for the same reason, and the reason is the point.** It imports
//!   only `crate::backend`, `crate::core` and `serde_json` — the dependency the crate already
//!   carries for `meredian outputs --json` — with no protocol crate at all, because the fork's CTM
//!   surface is the compositor's own newline-framed JSON over `$NIRI_SOCKET` and there is no
//!   `niri-ipc` `ColorMatrix` to bind (D1). Measured: it compiles under `backend-x11` alone,
//!   where `wayland-client` is absent. It is also the second adapter that moves pixels, so
//!   gating it would make the write path unusable on the host this phase exists for.
//!
//! ## The SHAPE, and why this file no longer claims a count
//!
//! What this map records is one impl per surface, with the gating rationale stated per module —
//! **not a number.** Its original sentence asserted that a mechanical count of declaration lines
//! here would come to four, and 08-01 removed it precisely because a count is a promise a later
//! module addition silently falsifies: the next adapter would make the documentation wrong without
//! making any code wrong. A mechanical count of the declaration lines in this file is a
//! measurement a reader may take,
//! not an invariant this document makes — and no test asserts one (checked). The removed wording is
//! deliberately not restated here, because a witness greps this file's prose for the claim, and
//! quoting it to explain its own removal would defeat that witness.

pub mod fake; // 02-06  FakeBackend — records the per-commit (output, payload) sequence

pub mod niri; // 08-01  NiriBackend — the fifth adapter, and the second that moves pixels

#[cfg(feature = "backend-hyprland")]
pub mod hyprland; // 02-03  the one adapter that moves pixels

pub mod inspect; // 02-04  MonitorInspector — `hyprctl monitors -j`, one spawn per probe
pub mod probe; // 02-04  the graded probe + the exit-code contract

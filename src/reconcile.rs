//! PLACEHOLDER — owned by plan 02-06 (BACKEND-14). Do not implement in this plan.
//!
//! `QuantizedMatrix` and the diff loop: quantise, compare quantised payloads, invoke the trait
//! only when the payload actually changed. Two `f64` matrices that quantise to the same s24.8
//! payload are correctly treated as a no-op — that is the ONLY form in which CORE-7's deferred
//! "never emit two identical consecutive matrices after quantisation" clause is achievable.
//!
//! Deliberately a top-level sibling of `core/`, NOT `core/reconcile.rs`: `src/core/mod.rs` has
//! been single-owner since Phase 1 and declares exactly nine submodules, and adding a tenth
//! would edit a file Phase 1 made collision-free. `Quantization lives in the adapter, never in
//! core.`

//! PLACEHOLDER — owned by plan 02-05 (BACKEND-11). Do not implement in this plan.
//!
//! Compile-time feature selection. Features are ADDITIVE: no pairwise or "more than one" check,
//! because `cargo hack check --feature-powerset` must build every combination and Cargo's
//! union-based resolution conflicts with any such rule. The zero-feature build gets an explicit
//! `compile_error!` naming the missing feature; each impl is `#[cfg]`-gated; the `CtmBackend`
//! trait itself is not gated.

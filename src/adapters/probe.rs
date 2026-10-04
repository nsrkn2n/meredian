//! PLACEHOLDER — owned by plan 02-04 (BACKEND-7, BACKEND-9, BACKEND-10). Do not implement in this plan.
//!
//! The graded probe and the exit-code contract. Operates on `&RenderSettings` and
//! `&dyn CtmBackend`, so it is backend-agnostic by construction. Deliberately NOT gated:
//! BACKEND-9's behavioural self-test is the decider for an *unknown* compositor and must be
//! runnable in any feature combination; a `cfg` here would make it unrunnable exactly when it
//! is most needed.

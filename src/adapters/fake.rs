//! PLACEHOLDER — owned by plan 02-06 (BACKEND-6, BACKEND-14). Do not implement in this plan.
//!
//! `FakeBackend` implements `CtmBackend` with no protocol dependency, and records the ordered
//! list of (output, quantised payload) pairs per commit so a test can assert both the per-frame
//! output COUNT and that a mirrored pair received identical matrices. Deliberately NOT gated on
//! any feature: 02-06's reconciler tests need it under every combination, and gating it
//! would break the very tests BACKEND-14 is verified by.

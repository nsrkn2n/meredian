//! PLACEHOLDER — owned by plan 02-04. Do not implement in this plan.
//!
//! `MonitorInspector` runs `hyprctl monitors -j` through `std::process` — no protocol import —
//! behind a trait, so parsing, matching, retry policy and outcomes are testable from saved JSON
//! fixtures with no Hyprland session and no subprocess. Deliberately NOT gated: backend
//! detection (BACKEND-12/13, 02-05) must work in a build with no backend feature at all.

//! PLACEHOLDER — owned by plan 02-05 (BACKEND-12, BACKEND-13). Do not implement in this plan.
//!
//! Runtime compositor detection plus nesting refusal. BACKEND-13's proposed nesting signal is
//! known-wrong and must not be reproduced: `DISPLAY` is set by XWayland on ordinary sessions, so
//! "WAYLAND_DISPLAY and DISPLAY both set" would refuse to run almost everywhere. Process
//! ancestry is the signal. Phase 3 wires the refusal.

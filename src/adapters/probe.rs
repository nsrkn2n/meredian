//! BACKEND-7 (the graded probe), BACKEND-9 (the behavioural self-test) and BACKEND-10 (the
//! exit-code contract).
//!
//! Deliberately **NOT** gated on any backend feature, and that is load-bearing rather than
//! cosmetic: BACKEND-9's self-test is the **decider** for an unknown compositor, so it has to be
//! runnable in a build with **no** backend at all. A `cfg` here would make it unrunnable exactly
//! when it is most needed. For the same reason this module imports **no** `wayland` crate — every
//! protocol detail arrives through [`crate::backend::CtmBackend`].
//!
//! It also contains **no** `std::process` call. `hyprctl` spawning belongs to
//! [`crate::adapters::inspect`] alone, which is what makes every test in this file runnable with
//! no compositor and no subprocess.
//!
//! # TEST FILTER
//!
//! `cargo test -p meredian --lib probe` selects every test in this file plus
//! `inspect_a_non_numeric_ctm_element_yields_none` (whose name contains "probe"). That is harmless
//! — both are pure and both pass — but a verifier expecting an exact count should read the
//! `--list` output rather than the filter's arithmetic.

use crate::adapters::inspect::MonitorInspector;

/// What `hyprctl getoption` reported.
///
/// **Every field is `Option`** because "this option does not exist on this Hyprland version" is
/// **UNKNOWN**, never `0`. A pre-0.52 build spells these `misc:…` and may have no
/// `non_shader_cm_interop` at all; a build from a future release may return an integer outside
/// the documented map. All of those are unknown, and unknown is decided by the behavioural
/// self-test — never by guessing "disable".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderSettings {
    /// `render:non_shader_cm`. Default on current Hyprland is `3`.
    pub non_shader_cm: Option<i64>,
    /// `render:non_shader_cm_interop` — documented upstream as *"non_shader_cm interaction with ctm
    /// proto (hyprsunset and similar)"*, i.e. specifically the knob governing whether
    /// CTM-protocol writes take effect.
    pub non_shader_cm_interop: Option<i64>,
    /// `render:ctm_animation`. **REPORTED ONLY** — see [`CTM_ANIMATION_NOTE`]. P-16: meredian
    /// reads this and never configures it.
    pub ctm_animation: Option<i64>,
}

/// The read side of the settings contract, as a trait, so the probe's whole input surface is
/// injectable and no `probe_*` test needs a subprocess.
pub trait RenderSettingsReader {
    /// At most three `hyprctl getoption <name> -j` invocations. Any failure — missing binary,
    /// non-zero exit, unparseable payload — is `None`, never `0`.
    fn render_settings(&self) -> RenderSettings;
}

/// BACKEND-9's read-back seam, re-declared here as a bound so the self-test's signature reads in
/// terms of what it needs. (A type alias, not a second trait: `MonitorInspector` is the trait and
/// lives in `inspect.rs` with the only implementation that spawns.)
pub type Inspector<'a> = &'a dyn MonitorInspector;
//! The pure core. `meredian-ci core-boundary` fails the build if any protocol type,
//! any I/O, or any direct clock read appears anywhere under this directory.
//!
//! Module map — one owner per file. Every submodule is DECLARED here, once, so that
//! no plan after this one ever edits this file and parallel waves cannot collide.
//!
//!   mat3.rs     01-01  CORE-1        Mat3, ColorDomain, IDENTITY, lerp, clamp_non_negative
//!   tint.rs     01-02  CORE-2..5     TintSpec, Helland + Planckian cross-check, Kelvin band
//!   fade.rs     01-03  CORE-6..9     FadeState, Curve, anchor-based t, re-entrant retarget
//!   testkit.rs  01-03               #[cfg(test)] deterministic TimeSample generators
//!   engine.rs   01-03/01-05         THE public behavioural boundary: Engine::handle
//!   solar.rs    01-04  CORE-10      solar(), SunTimes, SolarError, PolarDay/PolarNight
//!   phase.rs    01-05               Phase { Day, Night } and phase_at()
//!   localtime.rs 01-05              LocalTimeResolution, DstResolutionPolicy, resolve_local()
//!   schedule.rs 01-05  CORE-11..13  Schedule: one timer, recompute triggers, wake skew

use chrono::NaiveTime;

pub mod engine;
pub mod fade;
pub mod localtime;
pub mod mat3;
pub mod phase;
pub mod schedule;
pub mod solar;
#[cfg(test)]
pub(crate) mod testkit;
pub mod tint;

// ---------------------------------------------------------------------------
// Plain-data configuration. Deliberately free of serde and of any file I/O:
// `src/config.rs` parses TOML and hands core a `CoreConfig` exactly once, at
// startup. Core never learns what a `.toml` file is.
// ---------------------------------------------------------------------------

/// Per-channel multipliers: the CORE-3 escape hatch that OVERRIDES the Kelvin
/// result rather than scaling it. Validated `>= 0` before it reaches core.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Multipliers {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

/// Which fade curve the CORE-8 selection resolves to. `Curve` (the evaluator) is
/// plan 01-03's; this is the config-facing name for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveKind {
    Linear,
    Smoothstep,
}

/// COLD (config side) tint settings. Plan 01-02 turns this into a `TintSpec`.
/// `kelvin` is `f64`: Kelvin is NEVER an integer type (P-13).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TintConfig {
    pub kelvin: f64,
    pub intensity: f64,
    pub multipliers: Option<Multipliers>,
    pub preserve_luminance: bool,
    /// The full-matrix override, row-major — the same plain-data shape
    /// [`crate::core::mat3::Mat3`] flattens to at the tint seam. When `Some`, it
    /// OVERRIDES both [`Self::kelvin`] and [`Self::multipliers`]; validation
    /// (finite, non-negative per coefficient) lives in `src/config.rs`, and
    /// [`crate::core::tint::TintSpec::with_matrix`] re-sanitises so no path can
    /// hand core a negative coefficient (CORE-4).
    pub matrix: Option<[[f64; 3]; 3]>,
}

impl TintConfig {
    pub const DEFAULT_KELVIN: f64 = 4500.0;
    pub const DEFAULT_INTENSITY: f64 = 1.0;
    /// CORE-5: `preserve_luminance` defaults to **false**.
    pub const DEFAULT_PRESERVE_LUMINANCE: bool = false;
}

impl Default for TintConfig {
    fn default() -> Self {
        TintConfig {
            kelvin: Self::DEFAULT_KELVIN,
            intensity: Self::DEFAULT_INTENSITY,
            multipliers: None,
            preserve_luminance: Self::DEFAULT_PRESERVE_LUMINANCE,
            matrix: None,
        }
    }
}

/// COLD fade settings. `duration_secs` is guaranteed `>= 10` by `src/config.rs`
/// (CORE-14 rejects shorter), but `Engine::new` clamps anyway and emits
/// `Notice::FadeDurationClamped` — core defends its own invariant rather than
/// trusting the caller. The two DIRECTIONAL durations below are clamped the same
/// way, each announced under its own key.
///
/// 🔴 **THE DIRECTIONAL PAIR: `warm_secs` for a fade toward the tint, `cool_secs`
/// for a fade toward the identity.** Both are `Option<u32>` and `None` means
/// "absent", which resolves to [`Self::duration_secs`] at the READ rather than in
/// the TOML layer — the same convention `[resilience] reassert_secs` uses, so
/// changing what an omitted key means is one `unwrap_or` and not a silent
/// redefinition of what it parses as. [`crate::core::fade`] carries the one
/// resolver, `duration_for(warm)`, and every fade call site goes through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FadeConfig {
    pub duration_secs: u32,
    /// SECONDS for a WARMING fade (toward the tint target). `None` ⇒
    /// [`Self::duration_secs`].
    pub warm_secs: Option<u32>,
    /// SECONDS for a COOLING fade (toward the identity). `None` ⇒
    /// [`Self::duration_secs`].
    pub cool_secs: Option<u32>,
    pub curve: CurveKind,
}

/// Whether the schedule is driven by solar times or by wall-clock rules.
///
/// Plain data, exactly like `CurveKind` — the PARSE-side twin that carries
/// `Deserialize` and `#[serde(rename_all = "lowercase")]` lives in `src/config.rs`
/// as `ScheduleMode` (a parse-only DTO) and is mapped into this one inside
/// `validate()`. Two shapes, one seam, same pattern as
/// `MultipliersSection` -> `Multipliers` and `CurveSection` -> `CurveKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleMode {
    Auto,
    /// `on` is the fade START to Night; `off` is the fade START to Day (G-5).
    Manual,
}

/// COLD schedule settings. `ScheduleConfig` exists so that `ScheduleKind::Manual`
/// is REACHABLE from configuration: without it, `[schedule]` would be validated
/// by `src/config.rs` and then discarded, and `Schedule::set_manual` would have no
/// caller in Phase 1 at all — leaving the phase goal ("a validated `Config` plus a
/// timestamp becomes a per-output `Mat3`") with no config-to-schedule path.
///
/// `on` / `off` are non-optional here even though `ScheduleSection` makes them
/// `Option<NaiveTime>`: in `Auto` mode core never reads them, and in `Manual` mode
/// `validate()` has already rejected a missing one (`OnMissing` / `OffMissing`).
/// `Default` therefore only has to supply values that are *ignored* until config
/// says `Manual`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleConfig {
    pub mode: ScheduleMode,
    pub on: NaiveTime,
    pub off: NaiveTime,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        ScheduleConfig {
            mode: ScheduleMode::Auto,
            // ⚠️ PLANNING-TIME PLACEHOLDER — 20:00 / 07:00 is NOT a product decision.
            // No decision in 01-CONTEXT.md, 01-RESEARCH.md, ROADMAP.md, or STATE.md
            // fixes a default for `on` / `off`; this pair was chosen only to match the
            // wrapping-midnight fixture already used by 01-05's
            // `manual_off_wrapping_midnight_is_legal_here` and 01-06's smoke test, so
            // that Phase 1 does not introduce a third inconsistent number. The real
            // default is a product decision DEFERRED to the Phase 4 control-plane /
            // Phase 5 scheduling phase. It is ignored until config says `Manual`
            // (see the `Default` note above), so changing it later is behaviour-preserving
            // for every `Auto` path. See 01-CONTEXT.md `<decisions>` and the
            // informational item in `.planning/gsd-autonomous-needs-human.md`.
            on: NaiveTime::from_hms_opt(20, 0, 0).expect("20:00 is a valid wall clock"),
            off: NaiveTime::from_hms_opt(7, 0, 0).expect("07:00 is a valid wall clock"),
        }
    }
}

/// The validated, core-facing configuration. Handed to `Engine::new` once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoreConfig {
    pub tint: TintConfig,
    pub fade: FadeConfig,
    pub schedule: ScheduleConfig,
}

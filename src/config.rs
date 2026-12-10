//! CORE-14 — the config schema, fail-fast validation, and the exit-code contract.
//!
//! This module is a **SIBLING** of `core/`, never a member of it, and there are
//! three independent reasons for that, each sufficient on its own:
//!
//! 1. **CORE-14 demands process exit code 4.** An exit code is a *process* concern.
//!    Core is a library of pure functions; it never spawns, never exits, and must
//!    stay testable without a subprocess.
//! 2. **Core never reads files at runtime.** The architecture boundary table states
//!    it and `meredian-ci core-boundary` (plan 01-07) enforces it by grepping
//!    `src/core/` for `std::fs`. This is the ONLY module permitted to read the
//!    filesystem, and only at startup.
//! 3. **Validation must complete before `Engine::new` ever sees a `CoreConfig`.**
//!    A validated `CoreConfig` is handed to core exactly once, at startup, so core
//!    never learns what a `.toml` file is.
//!
//! Everything here is *parse*-shaped and nothing here is *core*-shaped. Core's
//! [`Multipliers`], [`CurveKind`] and [`ScheduleMode`](crate::core::ScheduleMode) are
//! plain data with no `serde` derive — deliberately, because `src/core/mod.rs` is
//! frozen and core carries no serde dependency. So this module defines the
//! parse-only twins `MultipliersSection`, `CurveSection` and `ScheduleMode`, and
//! maps them into the core types in exactly one place: [`ConfigFile::validate`].
//!
//! Do NOT derive `Deserialize` on a core type, and do NOT add a `serde` import to
//! anything under `src/core/`. Do NOT put a quantiser here either: quantisation is
//! the Phase 2 adapter's job (the CORE-7 correction), never core's.

use std::path::{Path, PathBuf};

use chrono::NaiveTime;
use serde::Deserialize;
// REQUIRED, not decorative: `de_hhmm` below ends in `D::Error::custom(..)`, and
// `custom` is a method ON the `serde::de::Error` trait, not an inherent method of
// the associated type. Without the trait in scope that call is a hard `E0599`
// ("no associated function or constant named `custom` found for associated type
// `<D as Deserializer>::Error`"). Imported as `_` so the name `Error` is not bound
// and cannot collide with the `ConfigError` enum or `std::error::Error` below.
use serde::de::Error as _;

use crate::core::{
    CoreConfig,
    CurveKind,
    FadeConfig,
    Multipliers,
    ScheduleConfig,
    // Two distinct types with the same name in two modules — exactly like
    // `CurveSection` vs `CurveKind`. The alias makes it impossible to confuse them.
    ScheduleMode as CoreScheduleMode,
    TintConfig,
};

/// CORE-14: fades below this are **rejected** here.
///
/// The *clamp* is core's own defence in depth (`Notice::FadeDurationClamped` in
/// `engine.rs`, plan 01-03) — two separate mechanisms, two separate tests. What
/// the floor rules out is the degenerate case, not slowness: 0 has no ramp at
/// all (`progress = elapsed / duration` would divide by zero) and a sub-second
/// fade reads as a switch rather than a transition. Fades are meant to be
/// SHORT — a couple of seconds — so 1 s is the whole of the rule. (The s24.8
/// "shorter fades visibly step" claim that once justified a 10 s floor is
/// rebutted in `src/core/fade.rs` §B.3 and is not its justification.)
pub const MIN_FADE_SECS: u32 = 1;

/// The default transition length when `[fade]` configures nothing — squarely in
/// the 2–5 s band a transitionary effect should live in. Deliberately NOT
/// [`MIN_FADE_SECS`]: the floor is a rejection boundary, the default is a taste.
pub const DEFAULT_FADE_SECS: u32 = 3;

// ---------------------------------------------------------------------------
// The TOML document shape. SEVEN parse-shape structs carry
// `#[serde(deny_unknown_fields)]` — a struct missing it is a silent-accept bug,
// which is precisely the failure mode CORE-14 exists to prevent.
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)] // (a) unknown keys rejected, message names the key
pub struct ConfigFile {
    #[serde(default)]
    pub schedule: ScheduleSection,
    #[serde(default)]
    pub tint: TintSection,
    #[serde(default)]
    pub fade: FadeSection,
    #[serde(default)]
    pub outputs: OutputsSection,
    /// 🔴 LOCATION-4's two acquisition-side thresholds. **PARSE-ONLY**, like every section here: they
    /// are validated at deserialise time and then carried by [`LocationSection`], because the values
    /// that reach the gate are sampled ONCE at startup and never re-read.
    #[serde(default)]
    pub location: LocationSection,
    /// 🔴 **RESILIENCE-2: THE PERIODIC RE-ASSERT'S INTERVAL, IN SECONDS.** A per-concern section
    /// rather than a `[fade]` field or a CLI-only flag — that is this schema's established shape,
    /// and the decision is recorded in `07-CONTEXT.md`. See [`ResilienceSection`] for the `0`
    /// semantics and the floor.
    #[serde(default)]
    pub resilience: ResilienceSection,
    /// 🔴 **WAKE POLICY: THE BASIS FOR THE WARM/NEUTRAL RESET AFTER A WAKE OR A LOCK EDGE.**
    /// See [`WakeSection`] for the two modes and why absence means "follow the schedule".
    #[serde(default)]
    pub wake: WakeSection,
}

/// 🔴 **RESILIENCE-2's PERIODIC RE-ASSERT — THE WHOLE CONFIG SURFACE.**
///
/// The daemon arms ONE self-rearming calloop timer at this interval and, on each fire, performs a
/// re-resolution + re-enumeration + reconcile pass. The pass exists for the events the daemon
/// cannot observe: DPMS off→on, a modeset, a compositor restart, or a CTM manager that was
/// silently dropped — on those, the CTM is reset by the compositor and only a fresh write puts the
/// tint back.
///
/// 🔴 **`0` DISABLES THE BACKSTOP, AND THAT IS A FIRST-CLASS VALUE RATHER THAN AN ABSENT ONE.** A
/// user who does not want a periodic pass says so explicitly; absence is a different statement and
/// resolves to [`DEFAULT_REASSERT_SECS`]. The two are deliberately not conflated: a missing key
/// must not read as "off", because a backstop nobody asked about disappearing silently is exactly
/// the failure the backstop exists to prevent.
///
/// Every field is an `Option`, and `None` means "absent". Absence resolves at the HAND-OFF rather
/// than in the TOML layer — the [`LocationSection`] convention — through
/// [`ResilienceSection::reassert_secs`], so changing the default is one constant and not a silent
/// redefinition of what an omitted key parses as.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResilienceSection {
    /// SECONDS between re-assert passes. `None` ⇒ [`DEFAULT_REASSERT_SECS`]; `Some(0)` ⇒ disabled.
    #[serde(default)]
    pub reassert_secs: Option<u64>,
}

/// RESILIENCE-2's default re-assert interval, in seconds. The roadmap's "default 300 s".
pub const DEFAULT_REASSERT_SECS: u64 = 300;

/// 🔴 **THE FAIL-FAST FLOOR FOR A NON-ZERO INTERVAL.** A 1-second re-assert is a re-enumeration
/// and a reconcile per second — a hot loop dressed as a backstop, and the shape this constant
/// exists to reject. It is a *validation* rule and not a clamp: the file is refused with a message
/// naming the key, the value and the floor, so the user learns the rule instead of quietly getting
/// a different cadence than the one they wrote.
///
/// `0` is deliberately NOT below this floor: it is the documented disable value, checked before
/// the floor in [`validate_resilience`].
pub const MIN_REASSERT_SECS: u64 = 10;

impl ResilienceSection {
    /// The interval the daemon arms, resolved against [`DEFAULT_REASSERT_SECS`] at the hand-off.
    ///
    /// A METHOD rather than a bare field read for the same reason [`LocationSection::gate_config`]
    /// is one: every caller gets the same resolution rule, and absence can never be mistaken for
    /// `0` by a caller that forgot to `unwrap_or`.
    pub fn reassert_secs(&self) -> u64 {
        self.reassert_secs.unwrap_or(DEFAULT_REASSERT_SECS)
    }
}

/// 🔴 **WAKE POLICY: WHAT THE WARM/NEUTRAL STATUS IS RESET AGAINST WHEN THE SESSION COMES BACK.**
///
/// The daemon is told when the machine wakes from sleep/hibernation and when the
/// session is locked or unlocked (`crate::logind`). On each of those edges the
/// warm/neutral target may be reset, and this section chooses the BASIS for that
/// reset:
///
/// * [`WakeMode::Time`] (the default) drops an EPHEMERAL user pin, so the schedule
///   for the current time and timezone decides what the screen should be. A
///   standing pin is the user's explicit "ignore the schedule" and survives.
/// * [`WakeMode::Manual`] re-applies the last status the user set by hand, so a
///   warm screen stays warm across a suspend even when the schedule would have
///   cooled it.
///
/// ⚠️ An absent table means [`WakeMode::Time`]. That is the schedule's answer, which is what
/// CORE-13 already recomputed on resume; what `time` adds is that an ephemeral pin no longer
/// survives the discontinuity, because a pin that outlived the schedule it was measured against
/// would be the "status" the user asked to have reset.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeSection {
    /// Which basis the post-wake reset uses. Absent ⇒ [`WakeMode::Time`].
    #[serde(default)]
    pub mode: WakeMode,
}

/// The two bases a post-wake reset can use, spelled lowercase in TOML
/// (`mode = "time"` / `mode = "manual"`).
///
/// ⚠️ Unlike the sections whose field defaults are custom, this enum's default really is
/// derivable: [`WakeMode::Time`] is the whole answer, so `#[default]` states it once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WakeMode {
    /// Follow the schedule for the current time and timezone (the default).
    #[default]
    Time,
    /// Restore the last status the user applied by hand.
    Manual,
}

/// 🔴 **LOCATION-4's THRESHOLDS *AND* LOCATION-6's TIER-1 COORDINATES, IN ONE `[location]` TABLE.**
///
/// Every field is an `Option`, and `None` means "absent". Absence resolves at the HAND-OFF rather
/// than in the TOML layer: the two THRESHOLDS fall back to
/// [`crate::location::DEFAULT_MAX_ACCURACY_M`] / [`crate::location::DEFAULT_MAX_JUMP_M`], so
/// changing a default is a change to one constant and not a silent redefinition of what an omitted
/// key parses as.
///
/// 🔴 **`lat` / `lon` ARE TIER 1 OF THE COORDINATE CHAIN, AND "BOTH OR NEITHER" IS THE ONLY LEGAL
/// PARTIAL STATE.** A half coordinate is how a silent wrong-place schedule starts: a user who writes
/// only `lon` gets a schedule resolved from a latitude they never stated. So `lat` alone is
/// [`ConfigError::BadCoordinates`], and so is a coordinate past the pole or a non-finite one.
///
/// ⚠️ **WHY THE CHECK LIVES HERE AND NOT IN `core::solar`** — that module's own doc says it verbatim:
/// `sunrise::Coordinates::new` returns `Option`, so out-of-range is a CONFIG error, not a solar one.
/// Validating here is what keeps an out-of-range coordinate from ever reaching core, which is the
/// half of the old note that stays true. What is no longer true is the other half: the note used to
/// record the ABSENCE of `[location]` as a Phase-5 deferral. The section exists, its coordinates are
/// validated, and the chain that consumes them is [`crate::location::plan_startup`].
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationSection {
    /// METRES. `None` ⇒ [`crate::location::DEFAULT_MAX_ACCURACY_M`] (the requirement's 50 km).
    #[serde(default, deserialize_with = "de_max_accuracy_m")]
    pub max_accuracy_m: Option<f64>,
    /// METRES. `None` ⇒ [`crate::location::DEFAULT_MAX_JUMP_M`] (the requirement's 100 km).
    #[serde(default, deserialize_with = "de_max_jump_m")]
    pub max_jump_m: Option<f64>,
    /// DEGREES. LOCATION-6 tier 1. `None` ⇒ absent, which is the whole of tier 1's absence.
    #[serde(default)]
    pub lat: Option<f64>,
    /// DEGREES. LOCATION-6 tier 1. Must accompany `lat`: both present or both absent.
    #[serde(default)]
    pub lon: Option<f64>,
    /// 🔴 05-06 / LOCATION-9 — the EVENING transition's depression, as DEGREES OF DEPRESSION.
    ///
    /// Positive is below the horizon, so a larger number is a deeper depression and a LATER evening
    /// transition; a small negative value is that many degrees above the horizon and therefore an
    /// EARLIER one. Absent (or exactly [`crate::core::solar::UPPER_LIMB_DEG`]) means the default
    /// upper-limb crossing, which is the crate's own `Sunrise`/`Sunset` variants rather than a
    /// number re-derived from them — which is what keeps every golden fixture byte-identical.
    #[serde(default)]
    pub elevation_high_deg: Option<f64>,
    /// 🔴 05-06 / LOCATION-9 — the MORNING transition's depression, same convention as
    /// [`LocationSection::elevation_high_deg`]. Absent means the default upper-limb crossing.
    #[serde(default)]
    pub elevation_low_deg: Option<f64>,
}

impl LocationSection {
    /// The tier-1 pair, when both sides are present.
    ///
    /// 🔴 **A METHOD, NOT A FIELD, AND THAT IS THE POINT.** [`ConfigFile::validate`] has already
    /// rejected every other state, so this is total over a validated file — but exposing the pair as
    /// a derived value means no caller can read a half coordinate by forgetting to check the other
    /// side. The two fields stay `pub` so `PartialEq` and the tests can see them; the PAIR is what
    /// the daemon consumes.
    pub fn coordinates(&self) -> Option<(f64, f64)> {
        match (self.lat, self.lon) {
            (Some(lat), Some(lon)) => Some((lat, lon)),
            _ => None,
        }
    }

    /// 🔴 **LOCATION-4's TWO THRESHOLDS, RESOLVED AGAINST THE REQUIREMENT'S OWN DEFAULTS, IN ONE
    /// PLACE.** `location::default_gate_config()` is the single spelling of 50 km / 100 km and the
    /// gate's `None` resolution calls it too, so the file's values and the built-in defaults cannot
    /// drift apart. This is the hand-off 05-02 recorded here as its own: until 05-04, nothing read
    /// the file's values and the defaults stood alone.
    pub fn gate_config(&self) -> (f64, f64) {
        let (max_accuracy_m, max_jump_m) = crate::location::default_gate_config();
        (
            self.max_accuracy_m.unwrap_or(max_accuracy_m),
            self.max_jump_m.unwrap_or(max_jump_m),
        )
    }

    /// 🔴 05-06 / LOCATION-9 — THE TWO ELEVATION ANGLES, AS `(RISE, SET)`.
    ///
    /// A METHOD RATHER THAN A FIELD, for the same reason [`LocationSection::coordinates`] is one:
    /// the bound check and the "which arm of the enum" decision both live here, so no caller can
    /// read a raw figure and re-derive either. Absent maps to `SolarAngle::Upper`.
    ///
    /// ⚠️ **THE ORDER IS `(RISE, SET)` — THE ORDER `core::solar::solar_at` TAKES ITS TWO ARGUMENTS
    /// IN — AND `high` IS THE EVENING ONE.** So the pair is `(elevation_low_deg,
    /// elevation_high_deg)`: the MORNING angle first. Spelling it any other way swaps dawn and dusk
    /// and puts the whole window in the wrong half of the day.
    ///
    /// This is `total` ONLY OVER A VALIDATED FILE — [`ConfigFile::validate`] has already rejected
    /// every out-of-range and non-finite value through [`validate_elevations`], which is why the
    /// `unwrap_or` below is the ABSENT case and never the rejected one.
    pub fn event_angles(
        &self,
    ) -> (
        crate::core::solar::SolarAngle,
        crate::core::solar::SolarAngle,
    ) {
        let rise = self
            .elevation_low_deg
            .and_then(crate::core::solar::solar_angle_from_degrees)
            .unwrap_or(crate::core::solar::SolarAngle::Upper);
        let set = self
            .elevation_high_deg
            .and_then(crate::core::solar::solar_angle_from_degrees)
            .unwrap_or(crate::core::solar::SolarAngle::Upper);
        (rise, set)
    }
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSection {
    #[serde(default)]
    pub mode: ScheduleMode, // Auto | Manual
    #[serde(default, deserialize_with = "de_hhmm", rename = "on")]
    pub on: Option<NaiveTime>,
    #[serde(default, deserialize_with = "de_hhmm", rename = "off")]
    pub off: Option<NaiveTime>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TintSection {
    #[serde(default = "d_temps")]
    pub temperature: f64, // Kelvin, f64 — NEVER an integer (P-13)
    #[serde(default = "d_one")]
    pub intensity: f64,
    #[serde(default)]
    pub multipliers: Option<MultipliersSection>,
    /// 🔴 **THE FULL 3×3 OVERRIDE, ROW-MAJOR: `matrix = [[a,b,c],[d,e,f],[g,h,i]]`.**
    ///
    /// A fixed `[[f64; 3]; 3]` rather than a `Vec<Vec<f64>>`: the shape is checked by
    /// serde at parse time, so a ragged or short row is a TOML error naming the line
    /// rather than a runtime length test nobody can reach. `Option` so absence keeps
    /// the pre-existing temperature/multipliers behaviour byte for byte.
    ///
    /// When present it REPLACES [`Self::temperature`] (and
    /// [`Self::multipliers`]) at the spec level — see
    /// [`crate::core::tint::TintSpec::matrix`] for the precedence and for what happens
    /// to `intensity` and `preserve_luminance` under it. Validation below rejects a
    /// negative or non-finite coefficient instead of clamping it.
    #[serde(default)]
    pub matrix: Option<[[f64; 3]; 3]>,
    #[serde(default)]
    pub preserve_luminance: bool, // CORE-5: default false
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FadeSection {
    #[serde(default = "d_fade")]
    pub duration_secs: u32,
    /// 🔴 **THE WARMING DURATION — the fade TOWARD the tint target.** `None` means
    /// "absent", which resolves to [`Self::duration_secs`] at the hand-off
    /// ([`FadeConfig::duration_for`]) rather than in the TOML layer, so an omitted
    /// key is not a second default that could drift from `d_fade`.
    ///
    /// The floor rule is `duration_secs`'s: a present value below
    /// [`MIN_FADE_SECS`] is [`ConfigError::FadeTooShort`] naming `warm_secs`.
    #[serde(default)]
    pub warm_secs: Option<u32>,
    /// 🔴 **THE COOLING DURATION — the fade TOWARD the identity.** Same convention
    /// and the same floor as [`Self::warm_secs`].
    #[serde(default)]
    pub cool_secs: Option<u32>,
    #[serde(default = "d_curve")]
    pub curve: CurveSection,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputsSection {
    #[serde(default)]
    pub include: Vec<String>, // EMPTY MEANS ALL (OUTPUTS-1, Phase 6)
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// 🔴 **OUTPUTS-1's WHOLE VOCABULARY, AND THE ONLY THING A SELECTOR MAY BE WRITTEN AS.**
///
/// Two lists of names, each entry already trimmed and deduplicated by
/// [`OutputsSection::selection`]. Nothing downstream re-parses a TOML document: the resolution
/// chain in `src/outputs.rs` takes `&SelectionSet` and never learns that a config file exists.
/// That is the point of the type — a second parser would be a second chance for the two to
/// disagree about what `" DP-1 "` means.
///
/// ⚠️ **AN EMPTY `include` MEANS *EVERY* OUTPUT, AND THAT IS THE DEFAULT BECAUSE THE SECTION
/// ITSELF IS OPTIONAL.** A file with no `[outputs]` table, a file with an empty `[outputs]`, and
/// a file with `include = []` all produce this same value, and all three mean "tint everything".
/// The footgun this refuses is the reading where an empty list means *nothing* — which would
/// leave every monitor neutral with no error and no warning, exactly the silent no-op
/// OUTPUTS-4 exists to prevent. [`SelectionSet::is_all`] is the predicate that says so, and
/// `tests/output_selectors.rs` pins the WORDED claim in the README against the behaviour here.
///
/// `exclude` is the only way to name an output *without* selecting it: it subtracts from
/// whatever `include` selected, so `include = []` with `exclude = ["HDMI-A-1"]` selects every
/// output but that one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectionSet {
    /// Names to select. **Empty means every output.**
    pub include: Vec<String>,
    /// Names to subtract from the selected set. An entry that matches nothing is ignored.
    pub exclude: Vec<String>,
}

impl SelectionSet {
    /// No selectors at all: the DEFAULT, and the state of a config file with no `[outputs]`.
    pub fn all() -> Self {
        Self::default()
    }

    /// Whether this selection means "every output".
    ///
    /// 🔴 **THE ONE PLACE THE EMPTY-INCLUDE RULE IS STATED IN CODE.** `true` here is what makes
    /// an absent table, an empty table and `include = []` the same value rather than three
    /// spellings of one rule.
    pub fn is_all(&self) -> bool {
        self.include.is_empty()
    }
}

impl OutputsSection {
    /// Turn the parsed table into the validated vocabulary, applying the three entry rules.
    ///
    /// 1. **TRIM.** `" DP-1 "` is the name `DP-1`. Surrounding whitespace is not part of a
    ///    connector name, and honouring it would make a stray space an unmatched selector — which
    ///    would then fall back to ALL outputs *with a warning*, for a typo the user cannot see.
    /// 2. **DEDUPLICATE, FIRST-SEEN ORDER.** `["DP-1", "DP-1"]` is one selector. A repeated entry
    ///    is a harmless mistake, not a second monitor.
    /// 3. **REJECT AN ENTRY THAT IS EMPTY AFTER TRIMMING.** ⚠️ AN EMPTY *LIST* IS MEANINGFUL AND
    ///    AN EMPTY *STRING* IS NOT — the asymmetry is the whole rule. `include = []` means every
    ///    output; `include = [""]` is a name that can match nothing, and the only honest thing to
    ///    do with it is refuse the file so the user hears about it. See [`ConfigError::
    ///    EmptySelectorEntry`].
    ///
    /// A `deserialize_with` cannot do this: it runs per FIELD and cannot see that its sibling
    /// arrived, and it has no way to reject a *value inside* an array on the grounds that the
    /// array itself is allowed to be empty. So this is a free function over the whole section,
    /// called from [`ConfigFile::validate`] and again from [`parse_str_full`] to obtain the value.
    pub fn selection(&self) -> Result<SelectionSet, ConfigError> {
        Ok(SelectionSet {
            include: normalise_selectors(&self.include, "include", "every output is selected")?,
            exclude: normalise_selectors(&self.exclude, "exclude", "nothing is subtracted")?,
        })
    }
}

/// [`OutputsSection::selection`]'s per-key body, so the two keys cannot drift apart.
fn normalise_selectors(
    entries: &[String],
    key: &'static str,
    empty_list_means: &'static str,
) -> Result<Vec<String>, ConfigError> {
    let mut out: Vec<String> = Vec::with_capacity(entries.len());
    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::EmptySelectorEntry {
                key,
                empty_list_means,
            });
        }
        if !out.iter().any(|seen| seen == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

/// PARSE-ONLY DTO — not a core type; mapped into core types inside `validate()`.
/// `core::Multipliers` is plain data by design (core has no serde dependency, and
/// `src/core/mod.rs` is frozen), so it cannot derive `Deserialize`. This struct is
/// what a TOML document deserialises into; `validate()` maps it into
/// `core::Multipliers` in a single place. Do NOT derive `Deserialize` on the core
/// type and do NOT add a `serde` import to anything under `src/core/`.
///
/// `pub`, not private: `Option<MultipliersSection>` appears in the `pub` field
/// `TintSection::multipliers`, and a private type in a public field is a
/// `private_interfaces` warning — a default-warn lint, so it becomes a hard `error`
/// under the `-D warnings` that every verify step in this plan and in 01-07 uses.
/// `PartialEq` because `TintSection` derives it.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultipliersSection {
    r: f64,
    g: f64,
    b: f64,
}

/// PARSE-ONLY DTO — not a core type; mapped into core types inside `validate()`.
///
/// `rename_all = "lowercase"` is what makes `curve = "smoothstep"` — CORE-8's exact
/// spelling — parse at all: the core variant is `Smoothstep`, and without this
/// attribute serde would reject the lowercase TOML value. This is the whole of
/// CORE-8's "selectable from config" surface.
///
/// Unknown-field denial is carried here for uniformity with every other parse shape
/// (it is accepted on a unit-variant enum and is a no-op, because serde's
/// unknown-VARIANT error already names the offending string: ``unknown variant
/// `cubic`, expected `linear` or `smoothstep` ``). That no-op is why the negative
/// test asserts on "unknown variant" and on the value, not on "unknown field".
///
/// `pub`, for the same reason as `MultipliersSection`: it sits in the `pub` field
/// `FadeSection::curve`, and a private type in a public field is
/// `private_interfaces`, a hard error under `-D warnings`. `PartialEq` because
/// `FadeSection` derives it — `an_absent_table_deserialises_exactly_like_an_empty_one`
/// asserts on this enum by name, so without it that test does not compile.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum CurveSection {
    Linear,
    Smoothstep,
}

/// PARSE-ONLY DTO — the `[schedule] mode` twin of `core::ScheduleMode`.
///
/// `rename_all = "lowercase"` because `mode = "auto"` / `mode = "manual"` are the
/// TOML spellings and the core variants are `Auto` / `Manual`.
///
/// `PartialEq` is **required**, not decoration: `ScheduleSection` derives it and
/// holds `mode: ScheduleMode`, so omitting it is a hard `E0369` — and
/// `an_absent_table_deserialises_exactly_like_an_empty_one` asserts
/// `empty.schedule.mode == ScheduleMode::Auto`. `Eq` is legal (fieldless enum).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScheduleMode {
    Auto,
    Manual,
}

// ---------------------------------------------------------------------------
// Field defaults. Each is written down in exactly ONE place and referenced from
// two: the field-level `#[serde(default = "d_*")]` (table present, key absent) and
// the manual `Default` impl below (table absent entirely).
// ---------------------------------------------------------------------------

fn d_temps() -> f64 {
    TintConfig::DEFAULT_KELVIN
}

fn d_one() -> f64 {
    TintConfig::DEFAULT_INTENSITY
}

fn d_fade() -> u32 {
    DEFAULT_FADE_SECS
}

fn d_curve() -> CurveSection {
    // Not specified by any decision. `Smoothstep` because it is the curve that
    // makes a fade invisible at both ends; one line to change when Phase 3
    // introduces a real CLI.
    CurveSection::Smoothstep
}

// ---------------------------------------------------------------------------
// `Default` — FOUR MANUAL IMPLS. `#[derive(Default)]` is a live bug here, and it
// was verified by running it rather than by reasoning about it.
//
// serde's `#[serde(default = "d_fade")]` is a **per-field deserialisation**
// attribute: it only runs when serde is actually deserialising that struct. When
// the whole table is ABSENT, `ConfigFile`'s field-level `#[serde(default)]` calls
// `FadeSection::default()` and serde's field logic never executes — so a derived
// `Default` hands back `duration_secs: 0` and `temperature: 0.0`.
//
// The consequence is not cosmetic: a perfectly valid config that simply omits
// `[fade]` produces `duration_secs = 0`, which `validate()` then rejects with
// `FadeTooShort { requested_s: 0, minimum_s: 1 }` — "you configured a 0-second
// fade" for a file that configured nothing. `an_absent_table_deserialises_exactly_like_an_empty_one`
// is the assertion that catches that class of bug.
//
// The four field-level `#[serde(default)]`s STAY. They are not redundant with the
// impls: field-level defaults handle "table present, key absent", the impls handle
// "table absent". Dropping the field-level ones would make `[fade]` with no keys
// fail to deserialise `duration_secs`.
// ---------------------------------------------------------------------------

// `ConfigFile` does not need `Default` itself: `parse_str` always starts from a real
// document, and each of its four fields carries its own `#[serde(default)]`.

#[allow(clippy::derivable_impls)] // manual on purpose — see `ScheduleMode` impl below
impl Default for ScheduleSection {
    fn default() -> Self {
        Self {
            mode: ScheduleMode::default(),
            on: None,
            off: None,
        }
    }
}

impl Default for TintSection {
    fn default() -> Self {
        Self {
            temperature: d_temps(),
            intensity: d_one(),
            multipliers: None,
            matrix: None,
            preserve_luminance: TintConfig::DEFAULT_PRESERVE_LUMINANCE,
        }
    }
}

impl Default for FadeSection {
    fn default() -> Self {
        Self {
            duration_secs: d_fade(),
            // Absence, resolved at the hand-off — never a second default here.
            warm_secs: None,
            cool_secs: None,
            curve: d_curve(),
        }
    }
}

/// Hand-written for the same reason as the other three: the four `Default` impls
/// are meant to be read as one block, and a single `#[derive(Default)]` in the
/// middle of it is exactly the trap that produced the 0-second-fade bug documented
/// above. `Vec::new()` is what the derive would emit anyway — the lint is right
/// about the body and wrong about the context.
#[allow(clippy::derivable_impls)]
impl Default for OutputsSection {
    fn default() -> Self {
        Self {
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

/// `Auto` is the default because the product's primary schedule is solar (GeoClue in
/// Phase 5) and `on`/`off` are only meaningful for a manual one.
#[allow(clippy::derivable_impls)] // a derived impl cannot carry this reasoning
impl Default for ScheduleMode {
    fn default() -> Self {
        Self::Auto
    }
}

// ---------------------------------------------------------------------------
// The `HH:MM` deserialiser
// ---------------------------------------------------------------------------

/// `"20:00"` -> `NaiveTime`.
///
/// A malformed value becomes a serde error carrying `expected HH:MM 24-hour wall
/// clock`; `toml` 1.1.6 renders that as line/column + snippet + this message and
/// does **NOT** prepend the field name, so the message text is what identifies the
/// offending key. `NaiveTime::parse_from_str` uses only chrono's own tables, so this
/// is PURE — no clock, no locale, no time-zone cache.
fn de_hhmm<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<NaiveTime>, D::Error> {
    let Some(s) = Option::<String>::deserialize(d)? else {
        return Ok(None);
    };
    NaiveTime::parse_from_str(&s, "%H:%M")
        .map(Some)
        .map_err(|_| D::Error::custom(format!("expected HH:MM 24-hour wall clock, got {s:?}")))
}

/// 🔴 **ONE RULE, TWO KEYS — SO EACH KEY'S MESSAGE NAMES ITS OWN KEY.** This is `de_hhmm`'s house
/// style carried one step further, and the extra step is forced by the thing `de_hhmm`'s own note
/// records: `toml` 1.1 renders the snippet and the serde line but does **NOT** prefix the offending
/// field with its table path. A single generic "must be >= 0" message would therefore leave the user
/// with a rule and no key — and CORE-14's contract is "rejected with a **specific** message".
#[allow(clippy::needless_pass_by_value)] // the value is read out of `d` by value, like `de_hhmm`'s
fn non_negative_metres<'de, D: serde::Deserializer<'de>>(
    d: D,
    key: &str,
) -> Result<Option<f64>, D::Error> {
    let Some(got) = Option::<f64>::deserialize(d)? else {
        return Ok(None);
    };
    if !got.is_finite() || got < 0.0 {
        return Err(D::Error::custom(format!(
            "[location] {key} = {got} must be a finite number of metres >= 0: a negative or \
             non-finite sanity threshold would reject every fix, which is never what the key is for"
        )));
    }
    Ok(Some(got))
}

fn de_max_accuracy_m<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    non_negative_metres(d, "max_accuracy_m")
}

fn de_max_jump_m<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    non_negative_metres(d, "max_jump_m")
}

// ---------------------------------------------------------------------------
// Errors. CORE-14: "rejected with a specific message" — so every `Display` names
// the offending value AND the rule it broke.
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-6's TIER-1 REJECTION: a half coordinate, or one that is out of range or not finite.**
///
/// ⚠️ **THE NOTE THAT USED TO SIT HERE WAS TRUE AND IS NOW FALSE, AND IT WAS REWRITTEN IN THE SAME
/// COMMIT AS THE CODE THAT FALSIFIED IT.** It read "there is deliberately **no** `BadCoordinates`
/// variant", recorded the absence of `[location]` as a Phase-5 deferral, and called out-of-range
/// coordinates a location-*acquisition* concern belonging with the gate. All three halves aged
/// differently:
///
/// - **The section now exists.** `[location]` carries LOCATION-4's thresholds from 05-02 on and
///   LOCATION-6's `lat`/`lon` from this plan on.
/// - **The check still belongs HERE, and still not in `core::solar`.** That module's doc is quoted
///   above: `Coordinates::new` returns `Option`, so out-of-range is a CONFIG error. What this variant
///   adds is the *pair* rule, which a `deserialize_with` cannot express — a field-level deserialiser
///   cannot see its sibling — so the pair half of the rule necessarily lives in
///   [`ConfigFile::validate`], beside the other cross-field rules.
/// - **An out-of-range coordinate still never reaches core**, and now that is enforced rather than
///   argued: `validate()` rejects it, so the `CoreConfig` handed to `Engine::new` cannot carry one.
///
/// What carries a coordinate into the daemon is not this error but [`LocationSection::coordinates`],
/// read by `src/main.rs` on the way to [`crate::location::plan_startup`] — the four-tier chain
/// (`config → manual times → geoclue → cached last fix`), whose one-line summary is that: tier 1
/// short-circuits the other two.
#[derive(Debug)]
pub enum ConfigError {
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    /// `toml::de::Error`'s `Display` already carries line/column and the failing
    /// value's source snippet. It does **NOT** carry a dotted field path — identify
    /// the field from the message text instead.
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    OnEqualsOff {
        at: NaiveTime,
    },
    OnMissing,
    OffMissing,
    /// 🔴 **A `[fade]` DURATION BELOW [`MIN_FADE_SECS`], NAMED BY ITS KEY.**
    ///
    /// `key` is `"duration_secs"`, `"warm_secs"` or `"cool_secs"` — the three keys
    /// share one rule, and the message must identify WHICH key broke it; the fix for
    /// a too-short `cool_secs` is not the fix for a too-short `duration_secs`.
    FadeTooShort {
        key: &'static str,
        requested_s: u32,
        minimum_s: u32,
    },
    IntensityOutOfRange {
        got: f64,
    },
    MultiplierNegative {
        channel: &'static str,
        got: f64,
    },
    /// 🔴 **A `[tint] matrix` COEFFICIENT THAT IS NOT A FINITE, NON-NEGATIVE NUMBER —
    /// NAMED BY ITS POSITION.**
    ///
    /// One variant for both rules rather than two, because the position (`row`/`col`)
    /// and the value are the whole actionable payload and the failing rule is one
    /// phrase either way. The alternative — clamping silently, or accepting the value
    /// and letting core floor it — would make a typo (a minus sign, or `nan` pasted
    /// from a tool that emits it) produce a matrix that is not the one in the file,
    /// with no message saying so.
    ///
    /// `reason` is the rule's own phrase, chosen at the comparison that failed
    /// (`"is negative"` / `"is not finite"`), so the two cases cannot be confused in
    /// either the thrown variant or the rendered message.
    MatrixCoefficientInvalid {
        row: usize,
        col: usize,
        got: f64,
        reason: &'static str,
    },
    KelvinNotFinite {
        got: f64,
    },
    /// A half coordinate pair, or a coordinate out of range or not finite. The message names the
    /// key, the value and the legal range, CORE-14's "rejected with a specific message" contract.
    BadCoordinates {
        reason: String,
    },
    /// 🔴 05-06 / LOCATION-9's rejection: an elevation override that is non-finite or outside
    /// `-1.0..=18.0` degrees of depression. The message names the key, the value, the range, the
    /// default and the sign convention — CORE-14's "rejected with a specific message".
    BadElevation {
        key: &'static str,
        got: f64,
        min: f64,
        max: f64,
        default: f64,
    },
    /// 🔴 OUTPUTS-1's one NEW rejection: an entry in `[outputs]` that is empty after trimming.
    ///
    /// ⚠️ **THE ASYMMETRY THIS VARIANT EXISTS TO PROTECT.** An empty `include` LIST means every
    /// output, so the list itself may never be rejected — `include = []` is the DEFAULT. An empty
    /// STRING inside the list is a different thing entirely: it is a name that cannot match
    /// anything, and accepting it would put the daemon on the unknown-selector path (warn, fall
    /// back to all) for a typo the user cannot see in their own file. The message therefore
    /// states BOTH halves — what the empty list means and why the empty string is different — so
    /// the fix is obvious without reading the source.
    EmptySelectorEntry {
        /// `include` or `exclude`.
        key: &'static str,
        /// What an empty LIST for this key means, carried so the contrast is in the message.
        empty_list_means: &'static str,
    },
    /// 🔴 RESILIENCE-2's one rejection: a `resilience.reassert_secs` that is neither `0` (the
    /// documented disable value) nor at least [`MIN_REASSERT_SECS`]. The message names the key, the
    /// value, the floor and the `0` rule — CORE-14's "rejected with a specific message".
    BadReassertSecs {
        got: u64,
        min: u64,
    },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            Self::Parse { path, source } => {
                write!(f, "cannot parse {} as TOML: {source}", path.display())
            }
            Self::OnEqualsOff { at } => write!(
                f,
                "schedule.on and schedule.off are both {at}: a zero-length night is \
                 never valid. Set `off` to a different time — note that on < off is \
                 legal, because it wraps midnight"
            ),
            Self::OnMissing => write!(
                f,
                "schedule.mode is \"manual\" but schedule.on is missing: a manual \
                 schedule needs BOTH `on` and `off`, as HH:MM 24-hour wall clock \
                 strings"
            ),
            Self::OffMissing => write!(
                f,
                "schedule.mode is \"manual\" but schedule.off is missing: a manual \
                 schedule needs BOTH `on` and `off`, as HH:MM 24-hour wall clock \
                 strings"
            ),
            Self::FadeTooShort {
                key,
                requested_s,
                minimum_s,
            } => write!(
                f,
                "fade.{key} = {requested_s} is below the {minimum_s} s minimum: \
                 a fade that short is a switch, not a transition"
            ),
            Self::IntensityOutOfRange { got } => write!(
                f,
                "tint.intensity = {got} is out of range: it must be a finite number \
                 within [0, 1]"
            ),
            Self::MultiplierNegative { channel, got } => write!(
                f,
                "tint.multipliers.{channel} = {got} is negative: every multiplier must \
                 be a finite number >= 0 (CORE-4 forbids a negative coefficient)"
            ),
            // The position is the identifier for all nine coefficients, so it is printed as
            // the key: `tint.matrix[1][2]` is the name a user can search their own file
            // for, where a bare "tint.matrix" would leave them counting rows.
            Self::MatrixCoefficientInvalid {
                row,
                col,
                got,
                reason,
            } => write!(
                f,
                "tint.matrix[{row}][{col}] = {got} {reason}: every coefficient of a \
                 [tint] matrix must be a finite number >= 0, and it is used as \
                 written — not clamped — so the file and the screen cannot disagree \
                 silently. [tint] matrix replaces temperature/multipliers; remove it \
                 to go back to the Kelvin path"
            ),
            Self::KelvinNotFinite { got } => write!(
                f,
                "tint.temperature = {got} is not a finite number of Kelvin"
            ),
            // The reason is assembled at the throw site because it is the only variant whose
            // message has to name ONE of two keys AND the value AND the legal range — and the
            // "which key" half is only knowable there. It is rendered verbatim, so nothing here can
            // reword a message without the test that asserts on the wording noticing.
            Self::BadCoordinates { reason } => write!(f, "{reason}"),
            // 🔴 The sign convention is spelled out because a DEPRESSION signed the other way is
            // the one plausible misreading: a user who writes `-0.5` meaning "half a degree below"
            // would get an event half a degree ABOVE the horizon. Naming it here is what makes the
            // file's own numbers legible.
            Self::BadElevation {
                key,
                got,
                min,
                max,
                default,
            } => write!(
                f,
                "[location] {key} = {got} is not a usable elevation: it must be a finite number of \
                 degrees of depression within [{min}, {max}]. Positive is BELOW the horizon, so a \
                 deeper number moves the evening transition later and the morning one earlier; a \
                 negative value is that many degrees ABOVE the horizon and is allowed only down to \
                 {min}. The default (and the meaning of omitting the key) is {default} — the \
                 apparent upper-limb crossing."
            ),
            // Both halves of the asymmetry, in one message: the empty LIST is legal and means
            // `empty_list_means`; the empty STRING is the mistake. Naming the contrast is what
            // makes the rejection actionable rather than merely fatal.
            Self::EmptySelectorEntry {
                key,
                empty_list_means,
            } => write!(
                f,
                "[outputs] {key} contains an entry that is empty after trimming. An empty {key} \
                 LIST means {empty_list_means}, and that is the default — but an empty STRING \
                 inside the list is a name that matches no output, and the daemon would then fall \
                 back to tinting everything with a warning about a typo you cannot see. Delete the \
                 empty entry"
            ),
            // 🔴 Both legal values are stated, in the order the reader will try them: `0` is the
            // explicit disable, and the floor is what a non-zero value must clear. Naming the
            // "0 disables" rule here is what makes the rejection actionable rather than merely
            // fatal — a user who wrote 5 to mean "often" needs to know 0 is how you say "off".
            Self::BadReassertSecs { got, min } => write!(
                f,
                "resilience.reassert_secs = {got} is not a usable interval: a non-zero value must \
                 be at least {min} s, because a re-assert is a re-enumeration and a reconcile, and a \
                 sub-{min} s interval is a hot loop rather than a backstop. Set `0` to DISABLE the \
                 periodic re-assert entirely — that is the documented way to say off, and it is \
                 deliberately not what an absent key means"
            ),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Validation — the cross-field rules.
//
// Deserialisation already handled *shape* and *unknown keys*. A
// `deserialize_with` function cannot see sibling fields, so this is the only place
// rules (b) `on == off`, (c) `fade < 1 s` and (d) `on < off` can live.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// LOCATION-6's coordinate rules — the cross-field half of `[location]`
//
// Why a free function and not a `deserialize_with`: `non_negative_metres` above is per FIELD and
// cannot see its sibling, so the pair rule has exactly one possible home — beside the other
// cross-field rules in `validate`. The range rule could have been a `deserialize_with`, and putting
// it here instead keeps both halves of one rule in one body: a reader who learns where the pair rule
// lives has also found where the range rule lives.
// ---------------------------------------------------------------------------

/// 🔴 **THE TWO RULES, IN THE ORDER THEY ARE WORTH CHECKING.**
///
/// 1. **PAIR.** Both of `lat`/`lon` present, or neither. A half coordinate is how a silent
///    wrong-place schedule starts — the schedule would resolve from a latitude the user never
///    stated — so it is a load-time error rather than a default applied to the missing half.
/// 2. **RANGE.** `|lat| ≤ 90`, `|lon| ≤ 180`, and both finite. `sunrise::Coordinates::new` returns
///    `Option` (quoted on [`ConfigError`]), so this is the check that keeps an out-of-range
///    coordinate from ever reaching core — and `NaN` is caught by the same `is_finite` test, because
///    every comparison against `NaN` is false and a range test alone would accept it.
fn validate_coordinates(location: &LocationSection) -> Result<(), ConfigError> {
    let (lat, lon) = match (location.lat, location.lon) {
        (None, None) => return Ok(()),
        (Some(lat), Some(lon)) => (lat, lon),
        (Some(_), None) => {
            return Err(ConfigError::BadCoordinates {
                reason: "coordinates must be given as a pair; only lat was set".to_owned(),
            });
        }
        (None, Some(_)) => {
            return Err(ConfigError::BadCoordinates {
                reason: "coordinates must be given as a pair; only lon was set".to_owned(),
            });
        }
    };
    for (key, got, limit) in [("lat", lat, 90.0), ("lon", lon, 180.0)] {
        if !got.is_finite() || got.abs() > limit {
            return Err(ConfigError::BadCoordinates {
                reason: format!(
                    "[location] {key} = {got} is not a coordinate on Earth: it must be a finite \
                     number of degrees within [-{limit}, {limit}]"
                ),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 05-06 / LOCATION-9 — the elevation overrides' bound.
//
// 🔴 **WHY THIS IS HERE AND NOT A `deserialize_with`.** The bound is the SAME one
// `core::solar::solar_angle_from_degrees` applies, and the only way the two can never disagree is
// for this rule to call that function — so "legal in config" and "maps to a `SolarAngle` here" are
// one fact rather than two spellings. The rejection then carries that function's `None` as its
// evidence, which is also why the message can state the range, the default and the sign convention
// without this file restating any number of its own.
//
// ⚠️ **NOTHING HERE SAYS WHAT THE `sunrise` CRATE CAN OR CANNOT EXPRESS.** 05-06's own plan text
// withdrew an earlier claim that "arbitrary depressions would need a second ephemeris": the crate
// exposes a PUBLIC `SolarEvent::Elevation { elevation, morning }` variant taking any finite degree,
// so a user asking for 4.5° gets 4.5°. The bound below is a PRODUCT decision — `-1.0` allows
// starting the transition while the sun is still a degree up, `18.0` is astronomical twilight, past
// which there is no usable darkness to fade toward — not a library limit.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// RESILIENCE-2 — the periodic re-assert's interval rule.
//
// 🔴 **WHY A FREE FUNCTION BESIDE THE OTHER CROSS-FIELD RULES, AND NOT A `deserialize_with`.**
// The rule is about the VALUE's RANGE, and the message has to name the SECTION — both of which
// `validate`'s other rules already do, and both of which a field-level deserialiser makes awkward
// (`de_hhmm` is the precedent for what a `deserialize_with` message can and cannot say: toml 1.1
// renders no dotted path, so the message text is the field's only identifier). Keeping it here
// means the section-naming wording is the SAME shape as `BadElevation`'s, which a reader who
// learns one has already found the other.
// ---------------------------------------------------------------------------

/// 🔴 **THE TWO LEGAL SHAPES, IN THE ORDER A USER WOULD TRY THEM.**
///
/// 1. **`0` — DISABLED.** Checked FIRST, because it is a documented value rather than a failure of
///    the floor. A validator that compared it against the floor would reject the one way to say
///    "off", and the user would have no legal way to decline the backstop.
/// 2. **`>= MIN_REASSERT_SECS` — a real interval.** Below the floor (and non-zero) is the hot-loop
///    shape [`MIN_REASSERT_SECS`] exists to reject.
///
/// Absent is `None` and is NOT this function's business: it resolves at the hand-off through
/// [`ResilienceSection::reassert_secs`], so the default lives in one constant.
fn validate_resilience(resilience: &ResilienceSection) -> Result<(), ConfigError> {
    let Some(got) = resilience.reassert_secs else {
        return Ok(());
    };
    if got != 0 && got < MIN_REASSERT_SECS {
        return Err(ConfigError::BadReassertSecs {
            got,
            min: MIN_REASSERT_SECS,
        });
    }
    Ok(())
}

/// Reject a non-finite or out-of-bound elevation figure, naming the key, the value, the range, the
/// default and the sign convention.
fn validate_elevations(location: &LocationSection) -> Result<(), ConfigError> {
    for (key, got) in [
        ("elevation_high_deg", location.elevation_high_deg),
        ("elevation_low_deg", location.elevation_low_deg),
    ] {
        let Some(got) = got else { continue };
        if crate::core::solar::solar_angle_from_degrees(got).is_none() {
            return Err(ConfigError::BadElevation {
                key,
                got,
                min: -1.0,
                max: 18.0,
                default: crate::core::solar::UPPER_LIMB_DEG,
            });
        }
    }
    Ok(())
}

impl ConfigFile {
    /// Cross-field rules. Deserialisation already handled shape and unknown keys.
    pub fn validate(&self) -> Result<CoreConfig, ConfigError> {
        // 1. Kelvin must be finite.
        if !self.tint.temperature.is_finite() {
            return Err(ConfigError::KelvinNotFinite {
                got: self.tint.temperature,
            });
        }
        // ⚠️ DELIBERATELY NOT range-checked. The 1000–10000 K band is core's to
        // clamp-and-warn (CORE-2, `Notice::KelvinClamped`); rejecting it here would
        // contradict that requirement. Config owns *shape*, core owns *bands*.

        // 2. Intensity: finite and within [0, 1].
        let intensity = self.tint.intensity;
        if !intensity.is_finite() || !(0.0..=1.0).contains(&intensity) {
            return Err(ConfigError::IntensityOutOfRange { got: intensity });
        }

        // 3. Every multiplier channel: finite and >= 0 (CORE-4 non-negativity).
        if let Some(m) = &self.tint.multipliers {
            for (channel, got) in [("r", m.r), ("g", m.g), ("b", m.b)] {
                if !got.is_finite() || got < 0.0 {
                    return Err(ConfigError::MultiplierNegative { channel, got });
                }
            }
        }

        // 3b. Every coefficient of a custom `[tint] matrix`: finite and >= 0, and a
        //     failure names the element by position (`tint.matrix[1][2]`). The rule is
        //     separate from the multipliers rule above because the failing KEY is
        //     different and the message has to point into the 3×3 — a user with a
        //     transposed or sign-flipped matrix needs the row and column, not a
        //     generic "the matrix is invalid".
        //
        //     ⚠️ REJECT, NEVER CLAMP. Core would floor a negative to zero (CORE-4) and
        //     the screen would then differ from the file with no diagnostic; CORE-14's
        //     "rejected with a specific message" is the contract this rule serves.
        if let Some(rows) = &self.tint.matrix {
            for (row, values) in rows.iter().enumerate() {
                for (col, got) in values.iter().enumerate() {
                    // Non-finite and negative are one disjunction: `NaN` fails both
                    // `is_finite` and `< 0.0`, and the first phrase is the honest one
                    // for it, so the check order decides the message.
                    let reason = if !got.is_finite() {
                        "is not finite"
                    } else if *got < 0.0 {
                        "is negative"
                    } else {
                        continue;
                    };
                    return Err(ConfigError::MatrixCoefficientInvalid {
                        row,
                        col,
                        got: *got,
                        reason,
                    });
                }
            }
        }

        // 4. Fade floor (CORE-14), for the base duration AND for each directional
        //    override. Core clamps anyway; this is the rejection — and each key names
        //    itself, because the message has to say which of the three to fix.
        for (key, got) in [
            ("duration_secs", Some(self.fade.duration_secs)),
            ("warm_secs", self.fade.warm_secs),
            ("cool_secs", self.fade.cool_secs),
        ] {
            let Some(got) = got else { continue };
            if got < MIN_FADE_SECS {
                return Err(ConfigError::FadeTooShort {
                    key,
                    requested_s: got,
                    minimum_s: MIN_FADE_SECS,
                });
            }
        }

        // 5. Manual schedule requires both sides, and they must differ.
        match self.schedule.mode {
            ScheduleMode::Manual => {
                let Some(on) = self.schedule.on else {
                    return Err(ConfigError::OnMissing);
                };
                let Some(off) = self.schedule.off else {
                    return Err(ConfigError::OffMissing);
                };
                // Only when BOTH are present — an absent side is the missing-side
                // error above, not this one.
                if on == off {
                    return Err(ConfigError::OnEqualsOff { at: on });
                }
                // ⚠️ THE ABSENCE OF AN `on < off` BRANCH IS DELIBERATE. `on < off`
                // means the night wraps midnight (on at 20:00, off at 07:00), which
                // is the COMMON case and is legal. Nothing to check, nothing to say.
            }
            ScheduleMode::Auto => {
                // 6. `on`/`off` present while `mode = "auto"` are ACCEPTED AND
                // IGNORED. Rejecting them would invent a failure mode no decision
                // asked for; silently honouring them would be worse, because the user
                // would believe a hand-tuned wall-clock schedule was in force while
                // solar times were actually driving the tint. Documented here, in the
                // SUMMARY, and reserved for Phase 3's CLI, which can warn.
            }
        }

        // 6. LOCATION-6 tier 1: `[location] lat` / `lon`. The pair rule and the range rule, in the
        //    only place that can see both fields — a `deserialize_with` runs per FIELD and can never
        //    know whether its sibling arrived.
        validate_coordinates(&self.location)?;

        // 7. 05-06 / LOCATION-9: the two elevation angles. Sits beside the coordinate rule rather
        //    than in a `deserialize_with` because the MESSAGE has to name the key, and the range
        //    bound is shared with `core::solar::solar_angle_from_degrees` through
        //    `validate_elevations`'s own use of it.
        validate_elevations(&self.location)?;

        // 7b. RESILIENCE-2: `resilience.reassert_secs` is `0` (disabled) or `>= MIN_REASSERT_SECS`.
        //     Absent passes and resolves at the hand-off, so the default is one constant. Beside
        //     the other range rules because it IS one — and because the message can name the
        //     section here, which a field-level deserialiser could not.
        validate_resilience(&self.resilience)?;

        // 8. OUTPUTS-1: the `[outputs]` entry rules (trim, dedup, reject an empty string). The
        //    result is DISCARDED here and rebuilt by `parse_str_full`, which is deliberate: the
        //    rule lives in ONE function (`OutputsSection::selection`) and this call makes
        //    `validate` total over the whole document, so a future caller that validates without
        //    going through `parse_str_full` cannot skip it. Because the function is pure, the
        //    second call cannot disagree with the first.
        self.outputs.selection()?;

        // 7. The single seam between the parse shape and the core shape. `Multipliers`
        //    and `CurveKind` are plain data with no serde (`src/core/mod.rs` is frozen
        //    and core has no serde dependency), so the TOML DTOs are mapped here and
        //    nowhere else.
        //
        //    OPTION (b) — `as_ref()`, chosen over (a) adding `Clone` to
        //    `MultipliersSection`: `validate` takes `&self`, and `Option::map` takes
        //    its receiver BY VALUE, so the plain `.map(..)` moves out of a shared
        //    reference and is a hard `E0507`. Borrowing is sufficient because every
        //    field read (`f64`) is `Copy`; note that (a) would NOT have worked on its
        //    own — adding `Clone` to the DTO still leaves `map` moving the `Option`,
        //    so (a) needs two edits (the derive AND a `.clone()` here) where (b) needs
        //    one and adds no trait bound to a parse-only DTO.
        let multipliers = self.tint.multipliers.as_ref().map(|m| Multipliers {
            r: m.r,
            g: m.g,
            b: m.b,
        });
        let curve = match self.fade.curve {
            CurveSection::Linear => CurveKind::Linear,
            CurveSection::Smoothstep => CurveKind::Smoothstep,
        };
        // NOTE: the `match` on `CurveSection` is exhaustive with NO `_` arm, so
        // adding a variant to the core enum later cannot silently fall through to a
        // wrong curve here — it becomes a compile error.

        // 8. The parse shape and the core shape meet HERE and nowhere else (see the
        //    `MultipliersSection` note). `ScheduleConfig` is 01-01's plain-data twin
        //    of the `[schedule]` section; core reads it in `Engine::new` (plan 01-05)
        //    and calls `Schedule::set_manual` when `mode == Manual`. Without this,
        //    `[schedule]` would be validated and then thrown away and
        //    `ScheduleKind::Manual` would be unreachable from configuration.
        let (on, off) = (self.schedule.on, self.schedule.off);
        let (on, off) = match (on, off) {
            (Some(on), Some(off)) => (on, off),
            // Unreachable in practice: step 5 already returned `OnMissing` /
            // `OffMissing` for a `Manual` schedule with a missing side. `expect`
            // rather than a silent fallback, so a future reordering of the rules is
            // loud instead of wrong. The pair matches `ScheduleConfig::default()` in
            // 01-01, so even the impossible path is consistent.
            _ => (
                NaiveTime::from_hms_opt(20, 0, 0).expect("20:00 is valid"),
                NaiveTime::from_hms_opt(7, 0, 0).expect("07:00 is valid"),
            ),
        };
        let schedule = ScheduleConfig {
            mode: match self.schedule.mode {
                ScheduleMode::Auto => CoreScheduleMode::Auto,
                ScheduleMode::Manual => CoreScheduleMode::Manual,
            },
            on,
            off,
        };

        Ok(CoreConfig {
            tint: TintConfig {
                kelvin: self.tint.temperature,
                intensity: self.tint.intensity,
                multipliers,
                // The full-matrix override travels verbatim: `validate` step 3b has
                // already rejected every negative and non-finite coefficient, and core
                // re-sanitises on the way in (`TintSpec::with_matrix`) so CORE-4 holds
                // regardless of which caller reached `from_config`.
                matrix: self.tint.matrix,
                preserve_luminance: self.tint.preserve_luminance,
            },
            fade: FadeConfig {
                duration_secs: self.fade.duration_secs,
                // The two directional overrides travel as `Option`s: `None` is the
                // absent key, and `duration_for` resolves it against the base at the
                // read, so the fallback exists in exactly one place.
                warm_secs: self.fade.warm_secs,
                cool_secs: self.fade.cool_secs,
                curve,
            },
            schedule,
        })
    }
}

// ---------------------------------------------------------------------------
// Entry points. `parse_str` is separate from `load` ON PURPOSE: it is what lets a
// test assert the "message names the offending key" behaviour against the library,
// without capturing stderr from a subprocess.
// ---------------------------------------------------------------------------

/// 🔴 **WHAT A LOAD ACTUALLY PRODUCES, AND WHY `load` DOES NOT RETURN IT.**
///
/// A validated [`CoreConfig`] cannot carry `[location]`'s coordinates: core is frozen, has no serde
/// and no location section, and LOCATION-6's tier 1 is a SOURCE-layer concern rather than a
/// schedule one. But `meredian run` needs the pair, so the parse keeps the section it validated
/// instead of discarding it — which is also why [`validate_coordinates`] runs on the raw
/// [`ConfigFile`] before the pair is handed out: the caller receives a section that has already been
/// through both rules.
#[derive(Debug)]
pub struct Loaded {
    /// The frozen core shape, exactly as `load` returns it.
    pub config: CoreConfig,
    /// The `[location]` section, validated. `coordinates()` is its tier-1 pair.
    pub location: LocationSection,
    /// 🔴 OUTPUTS-1's `[outputs]` section, turned into the validated vocabulary by
    /// [`OutputsSection::selection`] — trimmed, deduplicated, and free of empty entries.
    ///
    /// It travels beside `config` for the same reason `location` does: `CoreConfig` is frozen and
    /// has no `[outputs]` section, and `meredian run` needs the selection to decide which outputs
    /// the daemon tints.
    pub outputs: SelectionSet,
    /// 🔴 RESILIENCE-2's `[resilience]` section, validated. `reassert_secs()` is its resolved
    /// interval; it travels beside `config` for the same reason as `location` and `outputs` —
    /// `CoreConfig` is frozen, and `meredian run` needs the value to arm the re-assert timer.
    pub resilience: ResilienceSection,
    /// 🔴 The `[wake]` policy, validated by construction (the mode is an enum).
    /// It travels beside `config` for the same reason as the sections above:
    /// `CoreConfig` is frozen, and the daemon needs the mode when a wake edge
    /// arrives.
    pub wake: WakeSection,
}

/// Parse a TOML document from memory and validate it, keeping the `[location]` section.
pub fn parse_str_full(text: &str, origin: &Path) -> Result<Loaded, ConfigError> {
    let raw: ConfigFile = toml::from_str(text).map_err(|source| ConfigError::Parse {
        path: origin.into(),
        source,
    })?;
    // The coordinate rules run inside `validate`, so the section handed out has been through them.
    let config = raw.validate()?;
    // A partial move, legal because `ConfigFile` has no `Drop`: the borrow `validate` took has
    // ended, and the remaining fields are not needed here.
    let location = raw.location;
    // OUTPUTS-1's vocabulary. `validate` already rejected the shapes this can reject, so this
    // call rebuilds the value rather than re-checking it — one rule, one function, two callers.
    let outputs = raw.outputs.selection()?;
    // RESILIENCE-2's interval. `validate` already ran `validate_resilience`, so the section handed
    // out is total over the two legal shapes; the caller resolves absence at the hand-off.
    let resilience = raw.resilience;
    // The `[wake]` mode has no cross-field rule: the enum refuses an unknown
    // spelling at parse time, so there is nothing left to validate here.
    let wake = raw.wake;
    Ok(Loaded {
        config,
        location,
        outputs,
        resilience,
        wake,
    })
}

/// Parse a TOML document from memory and validate it.
pub fn parse_str(text: &str, origin: &Path) -> Result<CoreConfig, ConfigError> {
    parse_str_full(text, origin).map(|loaded| loaded.config)
}

/// Read a file and validate it. The only filesystem read in the crate.
pub fn load(path: &Path) -> Result<CoreConfig, ConfigError> {
    load_full(path).map(|loaded| loaded.config)
}

/// Read a file and validate it, keeping the `[location]` section for the caller that needs tier 1.
///
/// This is what `meredian run` uses: it needs the coordinate pair, and a second read of the same
/// file would be a second chance for the two reads to disagree. It also keeps OUTPUTS-1's
/// `[outputs]` vocabulary for the same reason — see [`Loaded::outputs`].
pub fn load_full(path: &Path) -> Result<Loaded, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.into(),
        source,
    })?;
    parse_str_full(&text, path)
}

/// CORE-14: config errors are process exit code 4.
///
/// This mapping lives here and NOWHERE in `core/`, and it is ONE FUNCTION so it
/// survives the Phase 3 move to a full `clap` derive without being re-inlined at a
/// call site. Every `ConfigError` variant currently maps to 4; the point is that
/// adding a non-config failure later means editing this function and nothing else.
///
/// A **usage** error is deliberately NOT routed through here: `2` is a usage code
/// and `4` is a configuration code (BACKEND-10), and merging them would make a
/// missing `<path>` argument report a bad configuration file.
pub fn exit_code_for(_err: &ConfigError) -> std::process::ExitCode {
    std::process::ExitCode::from(4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// An ABSENT table and an EMPTY table must produce the same value, for every
    /// section. This is the assertion that the manual `Default` impls route through
    /// `d_temps` / `d_one` / `d_fade` / `d_curve` rather than being
    /// `#[derive(Default)]`. With a derived `Default`, `[fade]` absent yields
    /// `duration_secs == 0` and `validate()` then rejects a config that configured
    /// nothing, with a message about a zero-second fade.
    #[test]
    fn an_absent_table_deserialises_exactly_like_an_empty_one() {
        let empty: ConfigFile = toml::from_str("").expect("an empty document is valid");
        let just_fade: ConfigFile = toml::from_str("[fade]\n").expect("an empty [fade] is valid");
        let just_tint: ConfigFile = toml::from_str("[tint]\n").expect("an empty [tint] is valid");
        let just_outputs: ConfigFile =
            toml::from_str("[outputs]\n").expect("an empty [outputs] is valid");
        let just_schedule: ConfigFile =
            toml::from_str("[schedule]\n").expect("an empty [schedule] is valid");

        assert_eq!(
            just_fade.fade, empty.fade,
            "absent [fade] must equal an empty [fade]"
        );
        assert_eq!(
            just_tint.tint, empty.tint,
            "absent [tint] must equal an empty [tint]"
        );
        assert_eq!(just_outputs.outputs, empty.outputs);
        assert_eq!(just_schedule.schedule, empty.schedule);

        // And the defaults themselves are the documented ones, not zeros.
        assert_eq!(empty.fade.duration_secs, DEFAULT_FADE_SECS);
        assert_eq!(empty.fade.curve, CurveSection::Smoothstep);
        assert_eq!(empty.tint.temperature, TintConfig::DEFAULT_KELVIN);
        assert_eq!(empty.tint.intensity, TintConfig::DEFAULT_INTENSITY);
        assert_eq!(
            empty.tint.preserve_luminance,
            TintConfig::DEFAULT_PRESERVE_LUMINANCE
        );
        assert_eq!(empty.schedule.mode, ScheduleMode::Auto);
        assert_eq!(empty.schedule.on, None);
        assert_eq!(empty.schedule.off, None);
        assert_eq!(empty.outputs.include, Vec::<String>::new());
        assert_eq!(empty.outputs.exclude, Vec::<String>::new());
    }

    /// (a) unknown keys rejected, message names the key.
    ///
    /// Assert on the TWO substrings that are actually present, never the full
    /// string: the `expected one of …` tail is serde-version-dependent and would
    /// break this test on an unrelated upgrade. Do NOT "tighten" it.
    ///
    /// Do NOT assert a dotted path either. `toml` 1.1's `Display` renders the
    /// snippet and the serde line but does NOT prefix the offending key with its
    /// table path — there is no `"tint."` anywhere in it. (This supersedes
    /// `01-RESEARCH.md` §D.5's claim that the message includes `tint.temperatur`;
    /// the verified behaviour of the pinned `toml` requirement wins.)
    #[test]
    fn unknown_key_message_names_the_offending_key() {
        let err = parse_str("[tint]\ntemperatur = 4500\n", Path::new("<test>"))
            .expect_err("a misspelled key must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("unknown field"),
            "message must classify the failure: {msg}"
        );
        assert!(
            msg.contains("`temperatur`"),
            "message must name the offending key, backticked: {msg}"
        );
        assert!(
            !msg.contains("tint."),
            "toml 1.1 does NOT render a dotted path; this asserts the absence so a \
             future toml upgrade that adds one is noticed: {msg}"
        );
    }

    /// (b) `on == off` rejected.
    #[test]
    fn on_equals_off_is_rejected() {
        let err = parse_str(
            "[schedule]\nmode = \"manual\"\non = \"20:00\"\noff = \"20:00\"\n",
            Path::new("<test>"),
        )
        .expect_err("on == off must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("both 20:00:00"),
            "message must name the offending value: {msg}"
        );
        assert!(
            msg.contains("wraps midnight"),
            "message must state that on < off is legal, so the fix is obvious: {msg}"
        );
    }

    /// (d) `on < off` accepted — wrapping midnight is legal (CORE-14).
    #[test]
    fn on_less_than_off_is_accepted() {
        let cfg = parse_str(
            "[schedule]\nmode = \"manual\"\non = \"20:00\"\noff = \"07:00\"\n",
            Path::new("<test>"),
        )
        .expect("on < off wraps midnight and is legal");
        assert_eq!(cfg.schedule.mode, CoreScheduleMode::Manual);
        assert_eq!(
            cfg.schedule.on,
            NaiveTime::from_hms_opt(20, 0, 0).expect("20:00 is valid")
        );
        assert_eq!(
            cfg.schedule.off,
            NaiveTime::from_hms_opt(7, 0, 0).expect("07:00 is valid")
        );
    }

    /// (c) fade below the floor rejected, with both numbers named.
    #[test]
    fn a_zero_second_fade_is_rejected() {
        let err = parse_str("[fade]\nduration_secs = 0\n", Path::new("<test>")).expect_err("0 < 1");
        let msg = err.to_string();
        assert!(
            msg.contains("duration_secs = 0"),
            "message must name the requested value: {msg}"
        );
        assert!(
            msg.contains(&format!("{MIN_FADE_SECS} s minimum")),
            "message must name the minimum: {msg}"
        );
        // And the boundary itself is legal.
        parse_str(
            &format!("[fade]\nduration_secs = {MIN_FADE_SECS}\n"),
            Path::new("<test>"),
        )
        .expect("exactly MIN_FADE_SECS is legal");
    }

    /// 🔴 **THE TWO DIRECTIONAL KEYS: EACH ALONE, BOTH, AND NEITHER.**
    ///
    /// The four shapes must all parse, each landing in its own `Option` on the core
    /// `FadeConfig` — an `Some`/`None` pair per key, never a resolution that has
    /// already happened in the parse layer. The `duration_for` assertions are the
    /// DEFAULT half: an absent key resolves to `duration_secs` at the read, so a file
    /// that sets only `duration_secs` (or neither directional key) keeps the single
    /// fade length it has always had.
    #[test]
    fn fade_direction_keys_parse_and_resolve_against_the_base() {
        // NEITHER: the historical shape — both directional fades are the base.
        let base_only =
            parse_str("[fade]\nduration_secs = 60\n", Path::new("<test>")).expect("base only");
        assert_eq!(base_only.fade.warm_secs, None, "an absent key is None");
        assert_eq!(base_only.fade.cool_secs, None, "an absent key is None");
        assert_eq!(
            base_only.fade.duration_for(true),
            chrono::Duration::seconds(60),
            "a warming fade with no warm_secs takes duration_secs"
        );
        assert_eq!(
            base_only.fade.duration_for(false),
            chrono::Duration::seconds(60),
            "and a cooling fade with no cool_secs does too"
        );

        // WARM ALONE: the warming fade retimes, the cooling fade does not.
        let warm = parse_str(
            "[fade]\nduration_secs = 60\nwarm_secs = 600\n",
            Path::new("<test>"),
        )
        .expect("warm_secs alone");
        assert_eq!(warm.fade.warm_secs, Some(600));
        assert_eq!(warm.fade.cool_secs, None);
        assert_eq!(warm.fade.duration_for(true), chrono::Duration::seconds(600));
        assert_eq!(
            warm.fade.duration_for(false),
            chrono::Duration::seconds(60),
            "the untouched direction keeps the base"
        );

        // COOL ALONE: the mirror image.
        let cool = parse_str(
            "[fade]\nduration_secs = 60\ncool_secs = 300\n",
            Path::new("<test>"),
        )
        .expect("cool_secs alone");
        assert_eq!(cool.fade.warm_secs, None);
        assert_eq!(cool.fade.cool_secs, Some(300));
        assert_eq!(
            cool.fade.duration_for(false),
            chrono::Duration::seconds(300)
        );
        assert_eq!(
            cool.fade.duration_for(true),
            chrono::Duration::seconds(60),
            "the untouched direction keeps the base"
        );

        // BOTH: two different durations, and neither is the base.
        let both = parse_str(
            "[fade]\nduration_secs = 60\nwarm_secs = 600\ncool_secs = 300\n",
            Path::new("<test>"),
        )
        .expect("both directional keys");
        assert_eq!(both.fade.warm_secs, Some(600));
        assert_eq!(both.fade.cool_secs, Some(300));
        assert_eq!(both.fade.duration_for(true), chrono::Duration::seconds(600));
        assert_eq!(
            both.fade.duration_for(false),
            chrono::Duration::seconds(300)
        );
        // Sanity: the two directions really are distinguishable here, or the two
        // assertions above would both pass on a resolver that ignored the flag.
        assert_ne!(
            both.fade.duration_for(true),
            both.fade.duration_for(false),
            "a resolver that ignored the direction would fail the assertions above"
        );
    }

    /// 🔴 **A DIRECTIONAL KEY BELOW THE FLOOR IS REJECTED UNDER ITS OWN NAME.**
    ///
    /// One rule, three keys: the message must name the key THAT BROKE IT and the
    /// value, so the fix is obvious — and the boundary value itself is legal for
    /// each key. `duration_secs`'s own rejection is pinned by
    /// `a_zero_second_fade_is_rejected`; this test owns the two new keys.
    #[test]
    fn a_directional_fade_below_the_floor_is_rejected_by_key() {
        for (key, toml) in [
            ("warm_secs", "[fade]\nwarm_secs = 0\n"),
            ("cool_secs", "[fade]\ncool_secs = 0\n"),
        ] {
            let err = parse_str(toml, Path::new("<test>")).expect_err("below the floor");
            let msg = err.to_string();
            assert!(
                msg.contains(&format!("fade.{key} =")),
                "the message must name {key}: {msg}"
            );
            assert!(
                msg.contains(&format!("{MIN_FADE_SECS} s minimum")),
                "the message must name the floor: {msg}"
            );
        }
        // The boundary is legal for both keys — exactly MIN_FADE_SECS, not one less.
        for key in ["warm_secs", "cool_secs"] {
            parse_str(
                &format!("[fade]\n{key} = {MIN_FADE_SECS}\n"),
                Path::new("<test>"),
            )
            .unwrap_or_else(|e| panic!("{key} = {MIN_FADE_SECS} must be legal: {e}"));
        }
    }

    /// A malformed `HH:MM` reports the expected format.
    ///
    /// ⚠️ Do NOT assert `"schedule.on"` or even `"schedule"` appears in the message:
    /// VERIFIED against toml 1.1.6, neither substring occurs. A `deserialize_with`
    /// failure renders as line/column + source snippet + the custom message and
    /// nothing else, so the message text is the field's only identifier — which is
    /// why `de_hhmm`'s message says what it expected.
    #[test]
    fn malformed_hhmm_reports_the_expected_format() {
        let err = parse_str(
            "[schedule]\nmode = \"manual\"\non = \"8pm\"\noff = \"07:00\"\n",
            Path::new("<test>"),
        )
        .expect_err("`8pm` is not HH:MM");
        let msg = err.to_string();
        assert!(
            msg.contains("expected HH:MM 24-hour wall clock"),
            "message must state the expected format: {msg}"
        );
        assert!(
            msg.contains("\"8pm\""),
            "message must quote the offending value: {msg}"
        );
        assert!(
            msg.contains("line 3"),
            "message must cite the line for locality: {msg}"
        );
        assert!(
            !msg.contains("schedule.on"),
            "toml 1.1 does NOT attach the field name; assert the absence: {msg}"
        );
    }

    /// CORE-14: "rejected with a specific message". Every variant's `Display` must
    /// name the offending value (or the missing field) and the rule it broke.
    #[test]
    fn every_error_variant_has_a_specific_message() {
        let cases: Vec<(ConfigError, &str)> = vec![
            (
                ConfigError::Read {
                    path: PathBuf::from("/nope/missing.toml"),
                    source: std::io::Error::new(std::io::ErrorKind::NotFound, "nope"),
                },
                "/nope/missing.toml",
            ),
            (
                ConfigError::Parse {
                    path: PathBuf::from("/tmp/x.toml"),
                    source: toml::from_str::<toml::Value>("[fade")
                        .expect_err("an unclosed table header must not parse"),
                },
                "/tmp/x.toml",
            ),
            (
                ConfigError::OnEqualsOff {
                    at: NaiveTime::from_hms_opt(20, 0, 0).expect("20:00 is valid"),
                },
                "both 20:00:00",
            ),
            (ConfigError::OnMissing, "schedule.on is missing"),
            (ConfigError::OffMissing, "schedule.off is missing"),
            (
                ConfigError::FadeTooShort {
                    key: "duration_secs",
                    requested_s: 0,
                    minimum_s: MIN_FADE_SECS,
                },
                "duration_secs = 0",
            ),
            (
                ConfigError::IntensityOutOfRange { got: 1.5 },
                "intensity = 1.5",
            ),
            (
                ConfigError::MultiplierNegative {
                    channel: "g",
                    got: -0.5,
                },
                "multipliers.g = -0.5",
            ),
            (ConfigError::KelvinNotFinite { got: f64::NAN }, "NaN"),
            (
                ConfigError::BadCoordinates {
                    reason: "coordinates must be given as a pair; only lat was set".to_owned(),
                },
                "only lat was set",
            ),
            (
                ConfigError::BadElevation {
                    key: "elevation_high_deg",
                    got: 20.0,
                    min: -1.0,
                    max: 18.0,
                    default: crate::core::solar::UPPER_LIMB_DEG,
                },
                "elevation_high_deg = 20",
            ),
            (
                ConfigError::EmptySelectorEntry {
                    key: "include",
                    empty_list_means: "every output is selected",
                },
                "[outputs] include",
            ),
            (
                ConfigError::BadReassertSecs {
                    got: 5,
                    min: MIN_REASSERT_SECS,
                },
                "reassert_secs = 5",
            ),
        ];
        for (err, must_contain) in cases {
            let msg = err.to_string();
            assert!(
                msg.contains(must_contain),
                "message for {err:?} must contain {must_contain:?}, got: {msg}"
            );
        }
    }

    /// Every parse path reaches the documented `CoreConfig` defaults, and the Kelvin
    /// and intensity ranges that ARE checked are checked.
    #[test]
    fn defaults_match_the_core_defaults() {
        let cfg = parse_str("", Path::new("<test>")).expect("an empty document is valid");
        assert_eq!(
            cfg.tint.kelvin,
            TintConfig::DEFAULT_KELVIN,
            "an omitted [tint] must not produce 0.0 K"
        );
        assert_eq!(cfg.tint.intensity, TintConfig::DEFAULT_INTENSITY);
        assert_eq!(cfg.tint.multipliers, None);
        assert_eq!(
            cfg.tint.preserve_luminance,
            TintConfig::DEFAULT_PRESERVE_LUMINANCE
        );
        assert_eq!(cfg.fade.duration_secs, DEFAULT_FADE_SECS);
        assert_eq!(
            cfg.fade.warm_secs, None,
            "an omitted directional key stays ABSENT; it must not be frozen into Some(duration_secs)"
        );
        assert_eq!(cfg.fade.cool_secs, None);
        assert_eq!(cfg.fade.curve, CurveKind::Smoothstep);
        assert_eq!(cfg.schedule.mode, CoreScheduleMode::Auto);
    }

    /// CORE-2 owns the Kelvin BAND (1000–10000 K): core clamps and warns. Config owns
    /// *shape*, so an out-of-band value must be ACCEPTED here and handed to core
    /// unchanged. Rejecting it here would contradict CORE-2.
    #[test]
    fn kelvin_out_of_band_is_accepted_for_core_to_clamp() {
        for kelvin in ["20000", "0", "999", "-4000"] {
            let cfg = parse_str(
                &format!("[tint]\ntemperature = {kelvin}\n"),
                Path::new("<test>"),
            )
            .unwrap_or_else(|e| panic!("{kelvin} K must parse and reach core: {e}"));
            assert_eq!(
                cfg.tint.kelvin,
                kelvin.parse::<f64>().unwrap(),
                "{kelvin} K must reach core unmodified so CORE-2 can clamp-and-warn"
            );
        }
    }

    /// CORE-8 says "selectable from config". The core enum is `CurveKind::Linear` /
    /// `CurveKind::Smoothstep`; the TOML spellings are lowercase, and it is
    /// `CurveSection`'s `rename_all` that bridges the two. Assert both directions.
    #[test]
    fn curve_spelling_round_trips_into_the_core_enum() {
        for (toml, expected) in [
            ("linear", CurveKind::Linear),
            ("smoothstep", CurveKind::Smoothstep),
        ] {
            let cfg = parse_str(
                &format!("[fade]\ncurve = \"{toml}\"\n"),
                Path::new("<test>"),
            )
            .unwrap_or_else(|e| panic!("curve = {toml:?} must parse: {e}"));
            assert_eq!(
                cfg.fade.curve, expected,
                "curve = {toml:?} mapped to the wrong CurveKind"
            );
        }
        // And an unrecognised spelling is a config error naming the value, not a
        // silent default.
        let err = parse_str("[fade]\ncurve = \"cubic\"\n", Path::new("<test>"))
            .expect_err("an unknown curve must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("unknown variant"),
            "message must classify the failure: {msg}"
        );
        assert!(
            msg.contains("cubic"),
            "message must name the offending value: {msg}"
        );
    }

    /// The other two validation rules: intensity range, multiplier signs, and the
    /// missing-`on` / missing-`off` pair. Each names its own offending value.
    #[test]
    fn the_remaining_validation_rules_are_enforced() {
        for bad in ["-0.1", "1.5", "inf", "nan"] {
            let err = parse_str(&format!("[tint]\nintensity = {bad}\n"), Path::new("<test>"))
                .expect_err("intensity out of range must be rejected");
            assert!(
                matches!(err, ConfigError::IntensityOutOfRange { .. }),
                "intensity = {bad} gave the wrong variant: {err:?}"
            );
        }
        parse_str("[tint]\nintensity = 0.0\n", Path::new("<test>")).expect("0 is in range");
        parse_str("[tint]\nintensity = 1.0\n", Path::new("<test>")).expect("1 is in range");

        // ⚠️ `MultipliersSection` carries NO per-field `#[serde(default)]`, so the
        // table is ALL-OR-NOTHING by design. That is deliberate, not an oversight: a
        // partial table would have to mean "1.0 for the channel you did not write",
        // which is exactly the silent-accept bug class `deny_unknown_fields` exists
        // to prevent. Every case below therefore supplies all three channels.
        for (bad_channel, bad) in [("r", "-1"), ("g", "-0.001"), ("b", "nan")] {
            let mut table = String::from("[tint.multipliers]\n");
            for ch in ["r", "g", "b"] {
                let v = if ch == bad_channel { bad } else { "1.0" };
                table.push_str(&format!("{ch} = {v}\n"));
            }
            let err = parse_str(&table, Path::new("<test>"))
                .expect_err("a negative or non-finite multiplier must be rejected");
            assert!(
                matches!(err, ConfigError::MultiplierNegative { .. }),
                "multipliers.{bad_channel} = {bad} gave the wrong variant: {err:?}"
            );
        }
        // A partial table is a PARSE error naming the absent channel, not a
        // `MultiplierNegative` — the two failure modes must not be confused.
        let err = parse_str("[tint.multipliers]\nr = 1.0\n", Path::new("<test>"))
            .expect_err("a partial multipliers table must be rejected");
        assert!(
            matches!(err, ConfigError::Parse { .. }),
            "a partial table gave the wrong variant: {err:?}"
        );
        assert!(
            err.to_string().contains("missing field `g`"),
            "the parse error must name the absent channel: {err}"
        );
        // Zero is legal — CORE-4 forbids NEGATIVE, not zero.
        let cfg = parse_str(
            "[tint.multipliers]\nr = 0.0\ng = 0.5\nb = 1.0\n",
            Path::new("<test>"),
        )
        .expect("zero multipliers are legal");
        assert_eq!(
            cfg.tint.multipliers,
            Some(Multipliers {
                r: 0.0,
                g: 0.5,
                b: 1.0
            }),
            "multipliers must survive the parse->core seam unchanged"
        );

        let err = parse_str("[schedule]\nmode = \"manual\"\n", Path::new("<test>"))
            .expect_err("manual without on/off must be rejected");
        assert!(
            matches!(err, ConfigError::OnMissing),
            "manual with neither side gave the wrong variant: {err:?}"
        );
        let err = parse_str(
            "[schedule]\nmode = \"manual\"\non = \"20:00\"\n",
            Path::new("<test>"),
        )
        .expect_err("manual with only `on` must be rejected");
        assert!(
            matches!(err, ConfigError::OffMissing),
            "manual with only `on` gave the wrong variant: {err:?}"
        );
    }

    /// 🔴 **THE FULL-MATRIX OVERRIDE, FROM THE FILE'S POINT OF VIEW.**
    ///
    /// The red-mono matrix is the doc's own example: everything routed into the red
    /// column with Rec.709 luma weights, so the pass-through is checkable as
    /// arithmetic. The matrix is NON-DIAGONAL, which is the whole point of the key —
    /// this parse must survive a model that used to be diagonal-only.
    #[test]
    fn a_red_mono_matrix_parses_and_reaches_core() {
        let cfg = parse_str(
            "[tint]\nmatrix = [[0.2126, 0.7152, 0.0722], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]\n",
            Path::new("<test>"),
        )
        .expect("the red-mono matrix must parse");
        assert_eq!(
            cfg.tint.matrix,
            Some([[0.2126, 0.7152, 0.0722], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]),
            "the matrix must survive the parse->core seam unchanged, row for row"
        );
        // It reaches a TintSpec verbatim and beats the default 4500 K diagonal.
        let spec_matrix = crate::core::tint::TintSpec::from_config(cfg.tint).matrix();
        assert_eq!(
            spec_matrix.c,
            [0.2126, 0.7152, 0.0722, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "the spec's matrix must be the file's matrix, flat and row-major"
        );
        assert_ne!(
            spec_matrix,
            crate::core::tint::TintSpec::kelvin(TintConfig::DEFAULT_KELVIN).matrix(),
            "sanity: the override must differ from the default-temperature tint"
        );
        // ⚠️ Deliberately NOT asserted above: that `temperature` is absent. The key
        // keeps its `d_temps` default, which is exactly why the precedence test below
        // is about a matrix PLUS an explicit temperature.
    }

    /// 🔴 **A MATRIX ALONGSIDE A TEMPERATURE PARSES, AND THE MATRIX WINS.**
    ///
    /// The two keys are not mutually exclusive on the page — a user adding `matrix`
    /// to an existing file leaves `temperature = 2700` in place — so the file must
    /// load and the spec must resolve the configured matrix, not a hybrid.
    #[test]
    fn a_matrix_alongside_a_temperature_parses_and_the_matrix_wins() {
        let cfg = parse_str(
            "[tint]\ntemperature = 2700.0\nintensity = 0.5\nmultipliers = { r = 0.9, g = 0.6, b = 0.3 }\n\
             matrix = [[0.2126, 0.7152, 0.0722], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]\n",
            Path::new("<test>"),
        )
        .expect("a matrix plus a temperature must parse; matrix is the override, not an error");
        assert_eq!(cfg.tint.kelvin, 2700.0, "the temperature is still parsed");
        assert_eq!(
            cfg.tint.multipliers,
            Some(Multipliers {
                r: 0.9,
                g: 0.6,
                b: 0.3
            }),
            "and the multipliers are still parsed"
        );
        let spec = crate::core::tint::TintSpec::from_config(cfg.tint);
        // Intensity 0.5 still scales the MATRIX (it is not ignored), while the
        // temperature and multipliers are — the precedence is `matrix > multipliers
        // > kelvin`, and intensity is orthogonal to all three.
        assert_eq!(
            spec.matrix().c,
            [0.1063, 0.3576, 0.0361, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "the matrix, halved by intensity, must be the result"
        );
        assert_ne!(
            spec.matrix(),
            crate::core::tint::TintSpec::kelvin(2700.0)
                .with_intensity(0.5)
                .matrix(),
            "sanity: the 2700 K diagonal would have been a different matrix"
        );
    }

    /// 🔴 **A BAD MATRIX COEFFICIENT IS REJECTED BY POSITION — NEVER SILENTLY CLAMPED.**
    ///
    /// The message must be searchable in the user's own file, so it prints the element
    /// as `tint.matrix[row][col]` beside the offending value and the rule it broke.
    #[test]
    fn a_negative_or_non_finite_matrix_coefficient_is_rejected_by_position() {
        // A negative in the SECOND row, THIRD column: the row/col pair is what proves
        // the message is not counting from somewhere else.
        let err = parse_str(
            "[tint]\nmatrix = [[1.0, 0.0, 0.0], [0.0, 1.0, -0.5], [0.0, 0.0, 1.0]]\n",
            Path::new("<test>"),
        )
        .expect_err("a negative coefficient must be rejected");
        assert!(
            matches!(
                err,
                ConfigError::MatrixCoefficientInvalid {
                    row: 1,
                    col: 2,
                    reason: "is negative",
                    ..
                }
            ),
            "expected row 1, column 2 and the negative rule; got {err:?}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("tint.matrix[1][2] = -0.5 is negative"),
            "the message must name the element and its value: {msg}"
        );
        assert!(
            msg.contains("finite number >= 0"),
            "the message must state the rule: {msg}"
        );
        // Not silently clamped: the rejection IS the handling, so nothing here reduced
        // -0.5 to 0 and carried on.
        assert!(
            parse_str(
                "[tint]\nmatrix = [[1.0, 0.0, 0.0], [0.0, 1.0, -0.5], [0.0, 0.0, 1.0]]\n",
                Path::new("<test>")
            )
            .is_err(),
            "a negative entry must stay an error, not become a clamp"
        );

        // Non-finite, at a different position for each spelling, so the check is over
        // every element rather than over a remembered one.
        for (row, col, bad) in [(0usize, 0usize, "nan"), (2, 1, "inf"), (1, 1, "-inf")] {
            let mut rows: [[String; 3]; 3] = [
                ["1.0".to_string(), "0.0".to_string(), "0.0".to_string()],
                ["0.0".to_string(), "1.0".to_string(), "0.0".to_string()],
                ["0.0".to_string(), "0.0".to_string(), "1.0".to_string()],
            ];
            rows[row][col] = bad.to_string();
            let doc = format!(
                "[tint]\nmatrix = [[{}, {}, {}], [{}, {}, {}], [{}, {}, {}]]\n",
                rows[0][0],
                rows[0][1],
                rows[0][2],
                rows[1][0],
                rows[1][1],
                rows[1][2],
                rows[2][0],
                rows[2][1],
                rows[2][2]
            );
            let err = parse_str(&doc, Path::new("<test>"))
                .expect_err("a non-finite coefficient must be rejected");
            assert!(
                matches!(err, ConfigError::MatrixCoefficientInvalid { .. }),
                "{bad} at [{row}][{col}] gave the wrong variant: {err:?}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains(&format!("tint.matrix[{row}][{col}]")),
                "the message must name element [{row}][{col}]: {msg}"
            );
            assert!(
                msg.contains("is not finite"),
                "the message must state the non-finite rule for {bad}: {msg}"
            );
        }

        // Zero and a positive value are legal — the rule is ">= 0", not "> 0".
        parse_str(
            "[tint]\nmatrix = [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]]\n",
            Path::new("<test>"),
        )
        .expect("zeros and ones are legal coefficients");
    }

    /// `mode = "auto"` with `on`/`off` present: ACCEPTED AND IGNORED (judgement
    /// call 2). Rejecting would invent a failure mode no decision asked for.
    #[test]
    fn auto_mode_with_on_and_off_is_accepted_and_ignored() {
        let cfg = parse_str(
            "[schedule]\nmode = \"auto\"\non = \"20:00\"\noff = \"07:00\"\n",
            Path::new("<test>"),
        )
        .expect("auto mode must tolerate a manual pair");
        assert_eq!(cfg.schedule.mode, CoreScheduleMode::Auto);
        assert_eq!(
            cfg.schedule.on,
            NaiveTime::from_hms_opt(20, 0, 0).expect("20:00 is valid"),
            "the values are carried but core never reads them in Auto"
        );
    }

    /// `load` reports a missing file as `Read`, naming the path — the one filesystem
    /// path this crate has, and the one that must never be confused with a parse
    /// failure.
    #[test]
    fn load_reports_a_missing_file_as_a_read_error() {
        let err = load(Path::new("/nonexistent/definitely-not-here.toml"))
            .expect_err("a missing file must be an error");
        assert!(
            matches!(err, ConfigError::Read { .. }),
            "a missing file gave the wrong variant: {err:?}"
        );
        assert!(
            err.to_string().contains("definitely-not-here.toml"),
            "the message must name the path: {err}"
        );
    }

    // ---- LOCATION-6 tier 1: the pair rule and the range rule.

    /// Both sides absent is the ordinary case and must stay valid: a config with no `[location]` at
    /// all is Phase 3's floor, and the four-tier chain's remaining tiers are unchanged.
    #[test]
    fn an_absent_coordinate_pair_is_valid_and_means_no_tier_one() {
        let loaded = parse_str_full("", Path::new("<test>")).expect("no [location] is valid");
        assert_eq!(loaded.location.coordinates(), None);
        assert_eq!(loaded.location.gate_config(), (50_000.0, 100_000.0));
    }

    /// 🔴 **PLANTED POSITIVE, and it is what makes the rejections below meaningful.** London loads,
    /// so the range rule is not satisfied by a validator that refuses everything.
    #[test]
    fn a_well_formed_coordinate_pair_loads() {
        let loaded = parse_str_full(
            "[location]\nlat = 51.5074\nlon = -0.1278\n",
            Path::new("<test>"),
        )
        .expect("London is a coordinate pair");
        assert_eq!(loaded.location.coordinates(), Some((51.5074, -0.1278)));
        // …and the schedule's own default is untouched by it, which is the old emptiness test's
        // property: an added [location] must not change what [schedule] defaults to.
        assert_eq!(loaded.config.schedule.mode, CoreScheduleMode::Auto);
    }

    /// A half coordinate is rejected, and the message names WHICH half arrived — because "must be
    /// given as a pair" alone would leave a user hunting for the half they omitted.
    #[test]
    fn a_half_coordinate_pair_is_rejected_and_names_the_side_that_arrived() {
        for (doc, missing) in [
            ("[location]\nlat = 51.5074\n", "only lat was set"),
            ("[location]\nlon = -0.1278\n", "only lon was set"),
        ] {
            let err = parse_str(doc, Path::new("<test>"))
                .expect_err("a half coordinate must be rejected");
            assert!(
                matches!(err, ConfigError::BadCoordinates { .. }),
                "a half pair gave the wrong variant: {err:?}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains("must be given as a pair"),
                "the message must state the rule: {msg}"
            );
            assert!(
                msg.contains(missing),
                "the message must name the side that arrived, so the user knows what to add: {msg}"
            );
        }
    }

    /// Out of range, in both directions, and non-finite. Each message names the key, the VALUE and
    /// the legal range — CORE-14's "specific message" contract, which a generic "bad coordinates"
    /// would not satisfy.
    #[test]
    fn an_out_of_range_or_non_finite_coordinate_is_rejected_with_the_range_named() {
        for (doc, key, must_contain) in [
            ("[location]\nlat = 91\nlon = 0\n", "lat", "91"),
            ("[location]\nlat = -90.1\nlon = 0\n", "lat", "-90.1"),
            ("[location]\nlat = 0\nlon = 181\n", "lon", "181"),
            ("[location]\nlat = 0\nlon = -180.5\n", "lon", "-180.5"),
            ("[location]\nlat = nan\nlon = 0\n", "lat", "NaN"),
            ("[location]\nlat = 0\nlon = inf\n", "lon", "inf"),
        ] {
            let err = parse_str(doc, Path::new("<test>"))
                .expect_err("an unusable coordinate is rejected");
            assert!(
                matches!(err, ConfigError::BadCoordinates { .. }),
                "{doc:?} gave the wrong variant: {err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains(key), "the message must name the key: {msg}");
            assert!(
                msg.contains(must_contain),
                "the message must name the offending value: {msg}"
            );
            assert!(
                msg.contains("[-90, 90]") || msg.contains("[-180, 180]"),
                "the message must state the legal range: {msg}"
            );
        }
    }

    /// 🔴 **THE BOUNDARIES THEMSELVES ARE LEGAL, and this is the planted positive for the range
    /// rule rather than for the pair rule.** `|lat| ≤ 90` is inclusive: a station at the pole is a
    /// place, and the polar policy (LOCATION-11) exists precisely because such a place schedules.
    #[test]
    fn the_coordinate_boundaries_are_inclusive() {
        let loaded = parse_str_full("[location]\nlat = 90\nlon = -180\n", Path::new("<test>"))
            .expect("the poles and the antimeridian are coordinates");
        assert_eq!(loaded.location.coordinates(), Some((90.0, -180.0)));
    }

    /// The `[location]` section keeps its THRESHOLD defaults and honours its own values, so the
    /// coordinate rules and the gate hand-off cannot drift apart inside one table.
    #[test]
    fn the_gate_config_resolves_the_files_values_against_the_defaults() {
        let (acc, jump) = parse_str_full(
            "[location]\nmax_accuracy_m = 1500.0\nmax_jump_m = 25000.0\n",
            Path::new("<test>"),
        )
        .expect("thresholds alone are valid")
        .location
        .gate_config();
        assert_eq!((acc, jump), (1500.0, 25_000.0));

        // A coordinate pair and thresholds in the SAME table is the ordinary real-world file, so
        // the one-sided tests must not have made the combination illegal.
        let both = parse_str_full(
            "[location]\nlat = 1\nlon = 2\nmax_accuracy_m = 10\n",
            Path::new("<test>"),
        )
        .expect("coordinates and thresholds coexist")
        .location;
        assert_eq!(both.coordinates(), Some((1.0, 2.0)));
        assert_eq!(
            both.gate_config(),
            (10.0, 100_000.0),
            "the other default still applies"
        );
    }

    /// An unknown key in the coordinate table is still rejected, so adding `lat`/`lon` did not
    /// quietly turn off `deny_unknown_fields` for `[location]`.
    #[test]
    fn an_unknown_location_key_is_still_rejected() {
        let err = parse_str("[location]\nlatitude = 51.5\n", Path::new("<test>"))
            .expect_err("a misspelled key must be rejected");
        assert!(
            err.to_string().contains("unknown field"),
            "the message must classify the failure: {err}"
        );
        assert!(
            err.to_string().contains("`latitude`"),
            "the message must name the offending key: {err}"
        );
    }

    // ---- OUTPUTS-1: the `[outputs]` vocabulary.

    /// 🔴 **THE EMPTY-INCLUDE RULE, AND IT IS THE PLAN'S OWN TRAP.** An ABSENT table and an EMPTY
    /// list are the same value, and both mean "every output". The reading where an empty list
    /// means *nothing* would leave every monitor neutral with no error — which is the silent
    /// no-op OUTPUTS-4 exists to prevent.
    #[test]
    fn an_absent_table_and_an_empty_include_both_mean_every_output() {
        for doc in [
            "",
            "[outputs]\n",
            "[outputs]\ninclude = []\n",
            "[outputs]\nexclude = []\n",
        ] {
            let loaded = parse_str_full(doc, Path::new("<test>"))
                .unwrap_or_else(|e| panic!("{doc:?} must load: {e}"));
            assert!(
                loaded.outputs.is_all(),
                "{doc:?} must select every output, and instead selected {:?}",
                loaded.outputs.include
            );
            assert!(loaded.outputs.include.is_empty());
            assert!(loaded.outputs.exclude.is_empty());
        }
    }

    /// 🔴 **THE PLANTED POSITIVE, without it every rejection below could be a validator that
    /// refuses everything.** A named include and a named exclude both survive the parse, so the
    /// vocabulary is not merely total over rejections.
    #[test]
    fn a_named_include_and_exclude_load_into_the_vocabulary() {
        let loaded = parse_str_full(
            "[outputs]\ninclude = [\"eDP-1\", \"DP-1\"]\nexclude = [\"HDMI-A-1\"]\n",
            Path::new("<test>"),
        )
        .expect("a well-formed selection loads");
        assert_eq!(loaded.outputs.include, vec!["eDP-1", "DP-1"]);
        assert_eq!(loaded.outputs.exclude, vec!["HDMI-A-1"]);
        assert!(
            !loaded.outputs.is_all(),
            "a named include is not the all-selection"
        );
    }

    /// Trim, then deduplicate preserving FIRST-SEEN order. A repeated entry is a harmless
    /// mistake, not a second monitor, and " DP-1 " is the name `DP-1`.
    #[test]
    fn entries_are_trimmed_and_deduplicated_in_first_seen_order() {
        let loaded = parse_str_full(
            "[outputs]\ninclude = [\" DP-1 \", \"eDP-1\", \"DP-1\", \"  DP-2\"]\n\
             exclude = [\"HDMI-A-1 \", \"HDMI-A-1\"]\n",
            Path::new("<test>"),
        )
        .expect("whitespace and a duplicate are both fixable in place");
        assert_eq!(
            loaded.outputs.include,
            vec!["DP-1", "eDP-1", "DP-2"],
            "the first-seen order is the user's order, not a sorted one"
        );
        assert_eq!(loaded.outputs.exclude, vec!["HDMI-A-1"]);
    }

    /// 🔴 **AN EMPTY *STRING* IS A MISTAKE, WHILE AN EMPTY *LIST* IS THE DEFAULT.** The two must
    /// not be conflated: the list may be empty and the entry may not. Asserted for BOTH keys,
    /// because a rule implemented on `include` alone would leave `exclude` silently accepting a
    /// name that matches nothing.
    #[test]
    fn an_empty_string_entry_is_a_config_error_and_not_an_empty_list() {
        for (doc, key, list_means) in [
            (
                "[outputs]\ninclude = [\"DP-1\", \"\"]\n",
                "include",
                "every output is selected",
            ),
            (
                "[outputs]\ninclude = [\"   \"]\n",
                "include",
                "every output is selected",
            ),
            (
                "[outputs]\nexclude = [\"\"]\n",
                "exclude",
                "nothing is subtracted",
            ),
        ] {
            let err = parse_str(doc, Path::new("<test>"))
                .expect_err("an empty entry must be rejected, not silently dropped");
            assert!(
                matches!(err, ConfigError::EmptySelectorEntry { .. }),
                "{doc:?} gave the wrong variant: {err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains(key), "the message must name the key: {msg}");
            assert!(
                msg.contains(list_means),
                "the message must state what the empty LIST means, so the contrast is visible: {msg}"
            );
            assert!(
                msg.contains("empty STRING") || msg.contains("empty string"),
                "the message must say which half is the mistake: {msg}"
            );
        }
        // And the SAME document with the entry removed is valid — the list may be empty.
        parse_str("[outputs]\ninclude = [\"DP-1\"]\n", Path::new("<test>"))
            .expect("the same selection without the empty entry must load");
    }

    /// Shape failures: an unknown key and a non-string entry are the SAME error class as every
    /// other malformed key in this file — `deny_unknown_fields` and serde's type check, rendered
    /// through `ConfigError::Parse` with the file named. `src/main.rs` prints that class before
    /// any compositor contact, so these are loud and early by construction.
    #[test]
    fn a_malformed_outputs_shape_is_rejected_in_the_existing_error_class() {
        for (doc, needle) in [
            ("[outputs]\ninclde = [\"DP-1\"]\n", "`inclde`"),
            ("[outputs]\ninclude = \"DP-1\"\n", "expected a sequence"),
            ("[outputs]\ninclude = [1]\n", "expected a string"),
            ("[outputs]\ninclude = [true]\n", "expected a string"),
        ] {
            let err = parse_str(doc, Path::new("<test>"))
                .expect_err("a malformed shape must be rejected");
            assert!(
                matches!(err, ConfigError::Parse { .. }),
                "{doc:?} must be the existing Parse class, got: {err:?}"
            );
            assert!(
                err.to_string().contains(needle),
                "{doc:?} must name the problem ({needle:?}): {err}"
            );
        }
    }

    /// A file with no `[outputs]` at all is the ordinary case and must not disturb anything else —
    /// the section is a sibling of `[location]`, not a new mechanism.
    #[test]
    fn an_absent_outputs_section_leaves_every_other_default_alone() {
        let cfg = parse_str("", Path::new("<test>")).expect("an empty document is valid");
        assert_eq!(cfg.fade.duration_secs, DEFAULT_FADE_SECS);
        assert_eq!(cfg.tint.kelvin, TintConfig::DEFAULT_KELVIN);
        assert_eq!(cfg.schedule.mode, CoreScheduleMode::Auto);
    }

    // ---- RESILIENCE-2: the `[resilience]` interval.

    /// 🔴 **THE THREE STATES OF THE KEY, IN ONE TABLE: ABSENT ⇒ THE DEFAULT, `0` ⇒ DISABLED, A
    /// REAL VALUE ⇒ ITSELF.** The absent/`0` distinction is the whole point of the section — an
    /// implementation that folded absence into `0` would silently disable the backstop for every
    /// user who never wrote the table, which is exactly the failure RESILIENCE-2 exists to prevent.
    #[test]
    fn the_resilience_interval_resolves_absence_to_the_default_and_zero_to_disabled() {
        for (doc, want) in [
            ("", DEFAULT_REASSERT_SECS),
            ("[resilience]\n", DEFAULT_REASSERT_SECS),
            ("[resilience]\nreassert_secs = 0\n", 0),
            ("[resilience]\nreassert_secs = 300\n", 300),
            ("[resilience]\nreassert_secs = 10\n", MIN_REASSERT_SECS),
        ] {
            let loaded = parse_str_full(doc, Path::new("<test>"))
                .unwrap_or_else(|e| panic!("{doc:?} must load: {e}"));
            assert_eq!(
                loaded.resilience.reassert_secs(),
                want,
                "{doc:?} must resolve to {want}"
            );
        }
        // The raw field keeps absence distinguishable from an explicit zero, so no reader of the
        // section can conflate them by forgetting the resolver.
        let absent = parse_str_full("", Path::new("<test>")).expect("empty doc");
        assert_eq!(
            absent.resilience.reassert_secs, None,
            "absent is None, not Some(0)"
        );
        let zero = parse_str_full("[resilience]\nreassert_secs = 0\n", Path::new("<test>"))
            .expect("explicit zero");
        assert_eq!(
            zero.resilience.reassert_secs,
            Some(0),
            "explicit zero is Some(0)"
        );
    }

    /// 🔴 **THE FLOOR, AND IT NAMES EVERYTHING A USER NEEDS.** `1..MIN_REASSERT_SECS` is refused
    /// with the key, the value, the floor and the `0` rule in the message; `MIN_REASSERT_SECS`
    /// itself is legal, so the boundary is inclusive and the planted positive is the same table.
    #[test]
    fn a_sub_floor_non_zero_interval_is_rejected_and_names_the_key_value_and_floor() {
        for got in 1..MIN_REASSERT_SECS {
            let err = parse_str(
                &format!("[resilience]\nreassert_secs = {got}\n"),
                Path::new("<test>"),
            )
            .expect_err("a sub-floor non-zero interval must be refused");
            assert!(
                matches!(err, ConfigError::BadReassertSecs { .. }),
                "reassert_secs = {got} gave the wrong variant: {err:?}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains("resilience.reassert_secs"),
                "the message must name the key: {msg}"
            );
            assert!(
                msg.contains(&got.to_string()),
                "the message must name the value: {msg}"
            );
            assert!(
                msg.contains(&MIN_REASSERT_SECS.to_string()),
                "the message must name the floor: {msg}"
            );
            assert!(
                msg.contains("DISABLE") || msg.contains("disable"),
                "the message must state the `0` rule, or the user cannot legally say off: {msg}"
            );
        }
        // The floor itself is legal — the rule is `>=`, not `>`.
        parse_str(
            &format!("[resilience]\nreassert_secs = {MIN_REASSERT_SECS}\n"),
            Path::new("<test>"),
        )
        .expect("exactly the floor is legal");
    }

    /// An unknown key in the resilience table is rejected like every other section's — adding the
    /// table did not quietly turn off `deny_unknown_fields` for it.
    #[test]
    fn an_unknown_resilience_key_is_rejected() {
        let err = parse_str(
            "[resilience]\nreassert_interval = 300\n",
            Path::new("<test>"),
        )
        .expect_err("a misspelled key must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("unknown field"),
            "the message must classify the failure: {msg}"
        );
        assert!(
            msg.contains("`reassert_interval`"),
            "the message must name the key: {msg}"
        );
    }

    /// A quoted number is a TYPE error, not a silent stringly-typed accept: `"300"` must be the
    /// existing `Parse` class, so the value's type is enforced by serde before any range rule runs.
    #[test]
    fn a_quoted_resilience_interval_is_a_type_error() {
        let err = parse_str(
            "[resilience]\nreassert_secs = \"300\"\n",
            Path::new("<test>"),
        )
        .expect_err("a string is not an integer number of seconds");
        assert!(
            matches!(err, ConfigError::Parse { .. }),
            "a quoted number must be the existing Parse class, got: {err:?}"
        );
        assert!(
            err.to_string().contains("invalid type: string"),
            "the message must say the type is wrong: {err}"
        );
    }

    /// The new section disturbs nothing else: a file that carries `[resilience]` alone still
    /// produces the built-in defaults for every other section.
    #[test]
    fn a_resilience_table_leaves_every_other_default_alone() {
        let cfg = parse_str("[resilience]\nreassert_secs = 60\n", Path::new("<test>"))
            .expect("a lone [resilience] table is valid");
        assert_eq!(cfg.fade.duration_secs, DEFAULT_FADE_SECS);
        assert_eq!(cfg.tint.kelvin, TintConfig::DEFAULT_KELVIN);
        assert_eq!(cfg.schedule.mode, CoreScheduleMode::Auto);
    }

    // ── [wake] ────────────────────────────────────────────────────────────────────

    /// An absent `[wake]` table is the `time` policy: the same basis the daemon already used on
    /// resume, so a file that says nothing keeps its behaviour.
    #[test]
    fn an_absent_wake_table_means_time() {
        let loaded = parse_str_full("", Path::new("<test>")).expect("an empty document is valid");
        assert_eq!(loaded.wake.mode, WakeMode::Time);
        assert_eq!(loaded.wake, WakeSection::default());
    }

    /// Both spellings round-trip into the enum, and the section arrives through `Loaded` beside
    /// the other frozen-core-bypassing sections.
    #[test]
    fn both_wake_modes_parse_into_the_enum() {
        let time = parse_str_full("[wake]\nmode = \"time\"\n", Path::new("<test>"))
            .expect("time is a legal mode");
        assert_eq!(time.wake.mode, WakeMode::Time);
        let manual = parse_str_full("[wake]\nmode = \"manual\"\n", Path::new("<test>"))
            .expect("manual is a legal mode");
        assert_eq!(manual.wake.mode, WakeMode::Manual);
    }

    /// An unknown mode is a parse error that names the key and the legal spellings.
    #[test]
    fn an_unknown_wake_mode_is_rejected() {
        let err = parse_str_full("[wake]\nmode = \"sometimes\"\n", Path::new("<test>"))
            .expect_err("a mode nobody defined must be refused");
        assert!(
            matches!(err, ConfigError::Parse { .. }),
            "an unknown enum spelling is the existing Parse class, got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("mode"), "the message must name the key: {msg}");
    }

    /// A misspelled key in `[wake]` is refused by `deny_unknown_fields`, like every other section.
    #[test]
    fn an_unknown_wake_key_is_rejected() {
        let err = parse_str_full("[wake]\nmodes = \"time\"\n", Path::new("<test>"))
            .expect_err("a misspelled key must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("unknown field"),
            "the message must classify the failure: {msg}"
        );
        assert!(
            msg.contains("`modes`"),
            "the message must name the key: {msg}"
        );
    }
}

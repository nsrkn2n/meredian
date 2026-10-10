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
    CoreConfig, CurveKind, FadeConfig, Multipliers, ScheduleConfig,
    // Two distinct types with the same name in two modules — exactly like
    // `CurveSection` vs `CurveKind`. The alias makes it impossible to confuse them.
    ScheduleMode as CoreScheduleMode, TintConfig,
};

/// CORE-14: fades below this are **rejected** here.
///
/// The *clamp* is core's own defence in depth (`Notice::FadeDurationClamped` in
/// `engine.rs`, plan 01-03) — two separate mechanisms, two separate tests. The
/// reason lives in the s24.8 arithmetic: at 20 Hz a 20 Hz fade shorter than this
/// visibly steps, because the fixed-point encoding cannot hold enough distinct
/// codes across the transition.
pub const MIN_FADE_SECS: u32 = 10;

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
}

/// 🔴 **LOCATION-4's `[location]` TABLE — ACQUISITION THRESHOLDS, NOT SCHEDULE COORDINATES.**
///
/// Both fields are `Option`, and `None` means "absent", which resolves to
/// [`crate::location::DEFAULT_MAX_ACCURACY_M`] / [`crate::location::DEFAULT_MAX_JUMP_M`] at the
/// hand-off. That two-step is deliberate: an absent key must mean the requirement's DEFAULT rather
/// than a value baked into the TOML layer, so changing the default is a change to one constant and not
/// a silent redefinition of what an omitted key parses as.
///
/// ⚠️ **NO `lat` / `lon` HERE, AND THE DEFERRED `BadCoordinates` VARIANT BELOW IS WHY.** Phase 1's
/// schema has no `location` section at all — STATE.md [Order] settles that the manual schedule ships a
/// full phase before GeoClue — and out-of-range coordinates are a location-*acquisition* concern that
/// belongs with the gate, not with the schedule. 05-04 adds the coordinates and rewrites the
/// `ConfigError::BadCoordinates` note; this plan adds only the thresholds, so that note's wording is
/// left intact.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationSection {
    /// METRES. `None` ⇒ [`crate::location::DEFAULT_MAX_ACCURACY_M`] (the requirement's 50 km).
    #[serde(default, deserialize_with = "de_max_accuracy_m")]
    pub max_accuracy_m: Option<f64>,
    /// METRES. `None` ⇒ [`crate::location::DEFAULT_MAX_JUMP_M`] (the requirement's 100 km).
    #[serde(default, deserialize_with = "de_max_jump_m")]
    pub max_jump_m: Option<f64>,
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
    #[serde(default)]
    pub preserve_luminance: bool, // CORE-5: default false
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FadeSection {
    #[serde(default = "d_fade")]
    pub duration_secs: u32,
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
    MIN_FADE_SECS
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
// `FadeTooShort { requested_s: 0, minimum_s: 10 }` — "you configured a 0-second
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
            preserve_luminance: TintConfig::DEFAULT_PRESERVE_LUMINANCE,
        }
    }
}

impl Default for FadeSection {
    fn default() -> Self {
        Self {
            duration_secs: d_fade(),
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

/// ⚠️ There is deliberately **no** `BadCoordinates { lat, lon }` variant, even
/// though the Phase 5 auto schedule needs a location. Phase 1's schema has no
/// `location` section at all: STATE.md [Order] settles that the manual schedule
/// ships a full phase before GeoClue, and `01-CONTEXT.md` `<deferred>` rules out
/// named time zones ("v0.1 needs only wall-clock `HH:MM` plus an offset sample, never
/// an IANA zone lookup"). Out-of-range coordinates are a location-*acquisition*
/// concern, and `sunrise::Coordinates::new` returns `Option`, so the check belongs in
/// Phase 5 where the location is obtained. Its absence here is a decision, not an
/// oversight.
///
/// ⚠️ **05-02 HAS NOW ADDED THE `[location]` TABLE, AND THIS NOTE IS STILL CORRECT.** What landed is
/// the two ACQUISITION-SIDE sanity THRESHOLDS (`max_accuracy_m`, `max_jump_m`), validated at
/// deserialise time by `non_negative_metres`; `lat`/`lon` are still absent and still are 05-04's, so
/// the "no `BadCoordinates` yet" half of this note stands unchanged. What is no longer true is the
/// first sentence's premise — the schema does have a `location` section — so a reader is told here
/// rather than left to infer it from the struct.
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
    FadeTooShort {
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
    KelvinNotFinite {
        got: f64,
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
                requested_s,
                minimum_s,
            } => write!(
                f,
                "fade.duration_secs = {requested_s} is below the {minimum_s} s minimum: \
                 wl s24.8 quantisation makes fades shorter than {minimum_s} s visibly step"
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
            Self::KelvinNotFinite { got } => write!(
                f,
                "tint.temperature = {got} is not a finite number of Kelvin"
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
// rules (b) `on == off`, (c) `fade < 10 s` and (d) `on < off` can live.
// ---------------------------------------------------------------------------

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

        // 4. Fade floor (CORE-14). Core clamps anyway; this is the rejection.
        if self.fade.duration_secs < MIN_FADE_SECS {
            return Err(ConfigError::FadeTooShort {
                requested_s: self.fade.duration_secs,
                minimum_s: MIN_FADE_SECS,
            });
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
        let multipliers = self
            .tint
            .multipliers
            .as_ref()
            .map(|m| Multipliers {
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
                preserve_luminance: self.tint.preserve_luminance,
            },
            fade: FadeConfig {
                duration_secs: self.fade.duration_secs,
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

/// Parse a TOML document from memory and validate it.
pub fn parse_str(text: &str, origin: &Path) -> Result<CoreConfig, ConfigError> {
    let raw: ConfigFile = toml::from_str(text)
        .map_err(|source| ConfigError::Parse {
            path: origin.into(),
            source,
        })?;
    raw.validate()
}

/// Read a file and validate it. The only filesystem read in the crate.
pub fn load(path: &Path) -> Result<CoreConfig, ConfigError> {
    let text = std::fs::read_to_string(path)
        .map_err(|source| ConfigError::Read {
            path: path.into(),
            source,
        })?;
    parse_str(&text, path)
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
        assert_eq!(empty.fade.duration_secs, MIN_FADE_SECS);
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
        assert_eq!(cfg.schedule.off, NaiveTime::from_hms_opt(7, 0, 0).expect("07:00 is valid"));
    }

    /// (c) fade below the floor rejected, with both numbers named.
    #[test]
    fn fade_below_ten_seconds_is_rejected() {
        let err =
            parse_str("[fade]\nduration_secs = 9\n", Path::new("<test>")).expect_err("9 < 10");
        let msg = err.to_string();
        assert!(
            msg.contains("duration_secs = 9"),
            "message must name the requested value: {msg}"
        );
        assert!(
            msg.contains("10 s minimum"),
            "message must name the minimum: {msg}"
        );
        // And the boundary itself is legal.
        parse_str(
            &format!("[fade]\nduration_secs = {MIN_FADE_SECS}\n"),
            Path::new("<test>"),
        )
        .expect("exactly MIN_FADE_SECS is legal");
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
                    source: toml::from_str::<toml::Value>("[fade").expect_err("an unclosed table header must not parse"),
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
                    requested_s: 3,
                    minimum_s: 10,
                },
                "duration_secs = 3",
            ),
            (ConfigError::IntensityOutOfRange { got: 1.5 }, "intensity = 1.5"),
            (
                ConfigError::MultiplierNegative {
                    channel: "g",
                    got: -0.5,
                },
                "multipliers.g = -0.5",
            ),
            (ConfigError::KelvinNotFinite { got: f64::NAN }, "NaN"),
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
            cfg.tint.kelvin, TintConfig::DEFAULT_KELVIN,
            "an omitted [tint] must not produce 0.0 K"
        );
        assert_eq!(cfg.tint.intensity, TintConfig::DEFAULT_INTENSITY);
        assert_eq!(cfg.tint.multipliers, None);
        assert_eq!(
            cfg.tint.preserve_luminance,
            TintConfig::DEFAULT_PRESERVE_LUMINANCE
        );
        assert_eq!(cfg.fade.duration_secs, MIN_FADE_SECS);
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
            let err = parse_str(
                &format!("[tint]\nintensity = {bad}\n"),
                Path::new("<test>"),
            )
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
            Some(Multipliers { r: 0.0, g: 0.5, b: 1.0 }),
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
}
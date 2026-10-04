//! CORE-2..CORE-5 — the tint spec: the target matrix that the fade fades TO.
//!
//! Three things a maintainer must NOT "fix" in this file. Each is a transcription
//! trap that has already been reproduced in the wild (see the defect arithmetic on
//! [`helland_rgb_255`] and `01-RESEARCH.md` §B):
//!
//! 1. **`ln` is the NATURAL logarithm.** Tanner Helland's pseudocode says so
//!    explicitly. `log10` appears only in the older 2008 variant; using it is a real
//!    bug that silently darkens every channel between 1900 K and 6600 K.
//! 2. **There is NO gamma stage.** The strings `0.055` and the exponent `2.4` appear
//!    nowhere in Helland's algorithm. His curves were fit against CIE 1964 10° CMFs
//!    and Mitchell Charity's *already-gamma-encoded* blackbody data, so the output
//!    is **directly** 8-bit sRGB-encoded. Adding a decode/encode round-trip here is
//!    the single most likely "improvement" to break the numbers, and the goldens in
//!    `tests/fixtures/tint/*.txt` exist precisely to catch it.
//! 3. **`t <= 19.0` is CORRECT and `19000` is a transcription defect.** `19` after
//!    the `/100` normalisation is 1900 K. The `19000` that circulates in popular
//!    copies makes the polynomial arm dead code. See the block immediately below
//!    [`helland_rgb_255`], and the `regression_tests` module, which pins the measured
//!    damage so the two can never drift apart.
//!
//! Scope: this module is **pure**. It contains no quantiser, no encoder, no clock
//! read and no I/O. "Clamped before encoding" (CORE-4/CORE-5) means clamped in the
//! `f64` domain at the moment the `Mat3` is produced; the fixed-point `s24.8`
//! representation belongs to the Phase 2 Hyprland adapter.
//!
//! Rationale for every number here lives in `docs/color-science.md`.

use crate::core::mat3::{Mat3, clamp_non_negative};
use crate::core::{Multipliers, TintConfig};

// ---------------------------------------------------------------------------
// Tanner Helland's approximation — the SHIPPED Kelvin -> colour path (CORE-2)
// ---------------------------------------------------------------------------

/// The `19000` transcription defect, in full. Kept here — beside the function that
/// does NOT have it — so a maintainer who finds the correct-looking `t <= 19.0`
/// below does not "helpfully" change it to the form they have seen elsewhere.
///
/// The defective form compares the *un-normalised* temperature against `19000`:
///
/// ```text
/// ✗ DO NOT SHIP
/// let blue = if t >= 6600.0 { 255.0 }
///            else if t <= 19000.0 { 0.0 }        // unconditionally true whenever t < 6600
///            else { 138.5177312231 * (t - 10.0).ln() - 305.0447927307 };   // UNREACHABLE
/// ```
///
/// Worked through:
///
///   * `t >= 6600.0` is tested FIRST, so for every `t < 6600` the second guard
///     `t <= 19000.0` is unconditionally true. The polynomial arm is therefore
///     **dead code**, and Blue degenerates into a binary `0`/`255` step with a hard
///     discontinuity at 6600 K.
///   * Measured error against Helland (Blue channel, 255-scale):
///     **-13.90 at 2000 K, -109.92 at 3000 K, -187.43 at 4500 K** — each exactly
///     minus Helland's own Blue value, because the defective arm returns `0.0`.
///   * Green in that unnormalised form is separately broken: it carries a constant
///     **+458.08** offset below 6600 K, un-clamped and out of range.
///
/// The probable causal chain is that a transcriber omits the `/100`, sees Blue values
/// well above 255, and "repairs" the symptom by rewriting `1900` -> `19000`. The three
/// deltas above are asserted to `1e-4` by `mod regression_tests`, so this comment
/// and the executable check cannot drift apart.
pub fn helland_rgb_255(temp_kelvin: f64) -> (f64, f64, f64) {
    let t = temp_kelvin / 100.0;

    let red = if t <= 66.0 {
        255.0
    } else {
        329.698727446 * (t - 60.0).powf(-0.1332047592)
    };

    // `t <= 19` == 1900 K AFTER the /100 normalisation. See the note above: the
    // `19000` that circulates in popular copies of this algorithm is a transcription
    // defect, not a Kelvin threshold.
    let blue = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.5177312231 * (t - 10.0).ln() - 305.0447927307
    };

    let green = if t >= 66.0 {
        288.1221695283 * (t - 60.0).powf(-0.0755148492)
    } else {
        99.4708025861 * t.ln() - 161.1195681661
    };

    (red.clamp(0.0, 255.0), green.clamp(0.0, 255.0), blue.clamp(0.0, 255.0))
}

// ---------------------------------------------------------------------------
// Cross-check formula #2 — NEVER the shipped default in v0.1 (Q-8)
// ---------------------------------------------------------------------------

/// The second prior-art formula, reimplemented so the divergence from Helland is
/// *visible and intentional* rather than accidental. **Cross-check only.**
///
/// This mirrors the mutter/GNOME Planckian path
/// (`cd_color_get_blackbody_rgb_full(..., CD_COLOR_BLACKBODY_FLAG_USE_PLANCKIAN)`).
/// libcolord does no chromaticity maths itself: it bilinearly interpolates two
/// hardcoded 91-entry, 100 K-resolution RGB tables that are *already* normalised
/// sRGB (`blackbody_data_d65plankian[91]` / `blackbody_data_d65modified[91]` in
/// `lib/colord/cd-color.c`). This reimplementation instead goes through the
/// published Kim et al. (2002) CCT -> xy cubic fit plus a real CIE XYZ -> linear
/// sRGB conversion — which is exactly **why it disagrees** with Helland. That
/// disagreement is the point of the cross-check, and it is why the bound in
/// `mod crosscheck_tests` is a *measured* number rather than a tight one.
///
/// libcolord's own tables are deliberately NOT copied here: their LGPL provenance
/// is not clean for a GPL-3 project, and they would carry the same sRGB-as-linear
/// compromise this module documents anyway.
///
/// Constants and their provenance (VERIFIED, `01-RESEARCH.md` §B.5):
///   * Kim et al. CIE 1931 2-degree observer cubic fit, via Wikipedia "Planckian
///     locus", which cites US Patent 7,024,034 and Kang et al., *J. Korean Phys.
///     Soc.* **41**(6), Dec 2002, pp. 865-871.
///   * XYZ -> sRGB is the IEC 61966-2-1:1999 **4-decimal** matrix (rows R,G,B;
///     columns X,Y,Z). The 7-decimal 2003-amendment form is adequate for 16-bit
///     and is not used.
///   * sRGB transfer constants are **12.92 / 0.0031308 / 1.055 / 1/2.4 / 0.055**.
///
/// # Why the normalisation is mandatory
///
/// The raw XYZ -> sRGB matrix legitimately produces negative components outside the
/// sRGB gamut, and a CTM coefficient must be `>= 0` (CORE-4/P-10). Clamping alone
/// would shift the hue; **dividing by the peak preserves it**, which is why this is
/// a normalisation and not a clamp of the negative limb.
pub fn planckian_rgb_unit(temp_kelvin: f64) -> [f64; 3] {
    let t = temp_kelvin;
    // --- Kim et al. 2002, CIE 1931 2-degree observer. x_c has TWO ranges; y_c has
    //     THREE (1667-2222 / 2222-4000 / 4000-25000).
    let x_c = if (1667.0..=4000.0).contains(&t) {
        -0.2661239e9 / (t * t * t) - 0.2343589e6 / (t * t) + 0.8776956e3 / t + 0.179910
    } else {
        -3.0258469e9 / (t * t * t) + 2.1070379e6 / (t * t) + 0.2226347e3 / t + 0.240390
    };
    let y_c = if (1667.0..=2222.0).contains(&t) {
        -1.1063814 * x_c.powi(3) - 1.34811020 * x_c.powi(2) + 2.18555832 * x_c - 0.20219683
    } else if (2222.0..=4000.0).contains(&t) {
        -0.9549476 * x_c.powi(3) - 1.37418593 * x_c.powi(2) + 2.09137015 * x_c - 0.16748867
    } else {
        3.0817580 * x_c.powi(3) - 5.87338670 * x_c.powi(2) + 3.75112997 * x_c - 0.37001483
    };

    // --- xy -> XYZ, normalised to Y = 1 (legitimate: Planck's c1 = 2*pi*h*c^2
    //     cancels out).
    let (x, y) = (x_c, y_c);
    let big_x = x / y;
    let big_y = 1.0;
    let big_z = (1.0 - x - y) / y;

    // --- XYZ -> linear sRGB. IEC 61966-2-1:1999 4-decimal form.
    let linear = [
        3.2406 * big_x - 1.5372 * big_y - 0.4986 * big_z,
        -0.9689 * big_x + 1.8758 * big_y + 0.0415 * big_z,
        0.0557 * big_x - 0.2040 * big_y + 1.0570 * big_z,
    ];

    // --- linear -> sRGB transfer, then NORMALISE so max channel == 1.0.
    let srgb = linear.map(|c| if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 });
    let peak = srgb[0].max(srgb[1]).max(srgb[2]).max(f64::MIN_POSITIVE);
    srgb.map(|c| (c / peak).clamp(0.0, 1.0))
}

// ---------------------------------------------------------------------------
// The Kelvin band (CORE-2)
// ---------------------------------------------------------------------------

/// Lower bound of the accepted Kelvin band. Outside this band core clamps **and**
/// raises a notice — never silently accepts (CORE-2).
pub const KELVIN_MIN: f64 = 1000.0;

/// Upper bound of the accepted Kelvin band. Matches `KELVIN_MIN` rationale.
pub const KELVIN_MAX: f64 = 10000.0;

/// Returns `(clamped_kelvin, was_clamped)`.
///
/// The `bool` MUST become a `Notice::KelvinClamped { requested, applied }` in the
/// Engine's `Output.notices` — clamped **and** logged a warning, *never silently
/// accepted*. (That notice variant is declared by plan 01-03 in `engine.rs`; this
/// module must not touch it.)
///
/// Rationale (VERIFIED, `01-RESEARCH.md` §B.4): 1000-10000 K is the band every
/// incumbent that *clamps* uses — GNOME's
/// `cd_color_get_blackbody_rgb_full` clamps to exactly 1000-10000 K, and libcolord's
/// blackbody LUT has the same range. hyprsunset, redshift and sct each accept a
/// wider band, so this is the conservative intersection of the clamping incumbents
/// rather than the widest possible one.
///
/// A non-finite request (`NaN`, `+/-inf`) is not "in band" by accident: it becomes
/// `(KELVIN_MIN, true)`, so a garbage temperature is announced rather than silently
/// turning into a valid-looking default.
pub fn clamp_kelvin(k: f64) -> (f64, bool) {
    if !k.is_finite() {
        return (KELVIN_MIN, true);
    }
    if k < KELVIN_MIN {
        (KELVIN_MIN, true)
    } else if k > KELVIN_MAX {
        (KELVIN_MAX, true)
    } else {
        (k, false)
    }
}

// ---------------------------------------------------------------------------
// CORE-5 luminance compensation
// ---------------------------------------------------------------------------

/// CORE-5. Scaling green and blue down to warm the image removes luminance, so red
/// is raised to put it back. The raise is a HARD CAP at ~1.15, so no coefficient is
/// ever pushed past the point where white clips.
pub const MAX_RED_BOOST: f64 = 1.15;

/// Rec.709 luminance weights — the light actually lost by the g/b reduction.
///
/// `LUMA_R` is carried for completeness but is not referenced by
/// [`compensate_red_luminance`]: that function computes the luminance *removed* by
/// scaling green and blue down, and a term describing how much red was scaled up
/// would cancel out of "what was lost". The allow keeps the full Rec.709 triple
/// visible next to the derivation without inventing a use for it — this plan's
/// `<verify>` gate runs `clippy -- -D warnings`, and an unused private constant is
/// a hard error there.
#[allow(dead_code)]
const LUMA_R: f64 = 0.2126;
const LUMA_G: f64 = 0.7152;
const LUMA_B: f64 = 0.0722;

/// CORE-5 luminance compensation. Off by default. When enabled, red is raised in
/// proportion to the luminance removed by the green/blue reduction, and the boost
/// is clamped to `MAX_RED_BOOST` so the red coefficient can never exceed 1.15.
///
/// For the record: `lost <= LUMA_G + LUMA_B = 0.7874`, so
/// `boost <= 1 + 0.7874 * 0.15 = 1.1181 < 1.15` and the final red coefficient is
/// `<= 1.1181 * min(1.0, r) <= 1.1181`. The `.min(MAX_RED_BOOST)` is kept as an
/// explicit, assertable cap rather than relying on that arithmetic — the cap is a
/// stated requirement (CORE-5), and a bound that only holds because of a coefficient
/// sum is not something a future edit to [`LUMA_G`] can be trusted to preserve.
pub fn compensate_red_luminance(rgb: (f64, f64, f64)) -> (f64, f64, f64) {
    let (r, g, b) = rgb;
    let lost = LUMA_G * (1.0 - g) + LUMA_B * (1.0 - b);
    let boost = (1.0 + lost * (MAX_RED_BOOST - 1.0)).min(MAX_RED_BOOST);
    (r.min(1.0) * boost, g, b)
}

// ---------------------------------------------------------------------------
// The tint spec itself (CORE-2..CORE-5)
// ---------------------------------------------------------------------------

/// The resolved, validated tint: everything needed to produce the target `Mat3`.
///
/// Construct through [`TintSpec::kelvin`] (or [`TintSpec::from_config`] at the
/// CORE-14 -> core seam) and refine with the `with_*` builder methods. Kelvin is
/// `f64` and never an integer type (CORE-2/P-13), and it is **clamped on
/// construction** so no `TintSpec` can exist holding an out-of-band value.
///
/// The fade interpolates the **matrix**, never this struct's `kelvin` field — see
/// `Mat3::lerp`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TintSpec {
    /// The CLAMPED Kelvin value actually in use. Read it back with
    /// [`TintSpec::applied_kelvin`] rather than reaching for the field, so the
    /// access stays in one place if the representation ever changes.
    kelvin: f64,
    /// Whether [`clamp_kelvin`] had to move `kelvin`. CORE-2 requires the clamp to be
    /// *announced*, not silent.
    kelvin_clamped: bool,
    /// CORE-3 scalar in `[0, 1]`. The target is `diag(r, g, b) * intensity`.
    intensity: f64,
    /// CORE-3 escape hatch. When `Some`, it **OVERRIDES** the Kelvin result rather
    /// than scaling it. Always non-negative (see [`TintSpec::with_multipliers`]).
    multipliers: Option<Multipliers>,
    /// CORE-5. Defaults to `false`.
    preserve_luminance: bool,
}

impl TintSpec {
    /// Build a spec for `k`, clamping `k` to the accepted band.
    ///
    /// Defaults: `intensity = 1.0`, no multipliers, `preserve_luminance = false`
    /// (the CORE-5 default, matching `TintConfig::default()`).
    pub fn kelvin(k: f64) -> Self {
        let (kelvin, kelvin_clamped) = clamp_kelvin(k);
        TintSpec {
            kelvin,
            kelvin_clamped,
            intensity: 1.0,
            multipliers: None,
            // CORE-5: off by default.
            preserve_luminance: false,
        }
    }

    /// The CORE-14 -> core seam: turn validated plain-data config into a spec.
    ///
    /// This is the exact spelling plan 01-03's `Engine::new` calls. It consumes the
    /// serde-free `TintConfig` so the TOML parser's types never leak into the tint
    /// model.
    pub fn from_config(c: TintConfig) -> Self {
        Self::kelvin(c.kelvin)
            .with_intensity(c.intensity)
            .with_multipliers(c.multipliers)
            .with_preserve_luminance(c.preserve_luminance)
    }

    /// CORE-3 scalar in `[0, 1]`, applied multiplicatively to every channel.
    pub fn with_intensity(mut self, i: f64) -> Self {
        self.intensity = i.clamp(0.0, 1.0);
        self
    }

    /// CORE-3 per-channel override. Each channel is pushed through `.max(0.0)` so a
    /// negative multiplier can never produce a negative coefficient (CORE-3 + CORE-4);
    /// `None` stays `None`.
    pub fn with_multipliers(mut self, m: Option<Multipliers>) -> Self {
        self.multipliers = m.map(|m| Multipliers { r: m.r.max(0.0), g: m.g.max(0.0), b: m.b.max(0.0) });
        self
    }

    /// CORE-5. Off by default; see [`compensate_red_luminance`] for the cap.
    pub fn with_preserve_luminance(mut self, on: bool) -> Self {
        self.preserve_luminance = on;
        self
    }

    /// Whether the requested Kelvin was out of band (or non-finite) and had to be
    /// clamped. This is the flag the Engine turns into
    /// `Notice::KelvinClamped { requested, applied }`.
    pub fn kelvin_clamped(&self) -> bool {
        self.kelvin_clamped
    }

    /// The **clamped** Kelvin value that is actually in use.
    ///
    /// CORE-2's `Notice::KelvinClamped { requested, applied }` needs both numbers, and
    /// `applied` is this post-clamp one. `Engine::new` reads it directly and must not
    /// re-derive it from the requested value — re-deriving is exactly how a clamp
    /// silently stops being reported.
    pub fn applied_kelvin(&self) -> f64 {
        self.kelvin
    }

    /// The three channel scales, before they become a matrix.
    ///
    /// `T = diag(r, g, b) * intensity` (CORE-3).
    pub fn channels(&self) -> (f64, f64, f64) {
        // CORE-3: `multipliers` OVERRIDE the Kelvin result; they do not scale it.
        let base = match self.multipliers {
            Some(m) => (m.r, m.g, m.b),
            None => {
                let (r, g, b) = helland_rgb_255(self.kelvin);
                (r / 255.0, g / 255.0, b / 255.0)
            }
        };
        let base = if self.preserve_luminance { compensate_red_luminance(base) } else { base };
        // CORE-3: T = diag(r, g, b) * intensity.
        (base.0 * self.intensity, base.1 * self.intensity, base.2 * self.intensity)
    }

    /// The single production path from this spec to a `Mat3`.
    ///
    /// The off-diagonals are literal `0.0` and always will be: the tint model is
    /// constrained at the spec level to a (band-)diagonal, so negativity is
    /// *unrepresentable* rather than merely clamped away (CORE-4). This is also why
    /// CORE-7's per-coefficient distinctness claim is impossible at any duration —
    /// for a diagonal tint those six coefficients are identically `0` on every frame
    /// (see `01-CONTEXT.md`'s CORE-7 section).
    ///
    /// Every diagonal coefficient goes through `clamp_non_negative`, which is the
    /// "clamped before encoding" half of CORE-4/CORE-5: anything within `NEGLIGIBLE`
    /// of zero, and anything non-finite, collapses to exactly `0`.
    pub fn matrix(&self) -> Mat3 {
        let (r, g, b) = self.channels();
        Mat3 {
            c: [
                clamp_non_negative(r),
                0.0,
                0.0,
                0.0,
                clamp_non_negative(g),
                0.0,
                0.0,
                0.0,
                clamp_non_negative(b),
            ],
        }
    }
}
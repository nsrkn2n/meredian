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

    (
        red.clamp(0.0, 255.0),
        green.clamp(0.0, 255.0),
        blue.clamp(0.0, 255.0),
    )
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
///
/// # ⚠ The Kim fit's valid domain starts at 1667 K, not at our band's 1000 K
///
/// The Kim et al. cubic is fitted over 1667-25000 K. Our accepted band is
/// 1000-10000 K, so the bottom of the band is **outside the fit's domain**, and
/// below **1189 K** the cubic returns a non-positive `y_c` outright — a chromaticity
/// coordinate outside the physical locus. The peak normalisation then saturates a
/// channel and the "divergence" becomes a full-scale `1.0` that says nothing about
/// colour agreement.
///
/// Measured (see `mod crosscheck_tests` and `docs/color-science.md`): over
/// 1000-1666 K the blue delta reaches the full `1.0`, while over the fit's valid
/// domain the largest per-channel divergence is `0.049`. The cross-check assertions
/// are therefore scoped to the valid domain. This is a limitation of the *second
/// opinion*, not of the shipped path — `TintSpec` never calls this function.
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
    let srgb = linear.map(|c| {
        if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    });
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
    /// CORE-3 scalar in `[0, 1]`. The target is `diag(r, g, b) * intensity`, or
    /// `matrix * intensity` when [`TintSpec::with_matrix`] supplied a full 3×3.
    intensity: f64,
    /// CORE-3 escape hatch. When `Some`, it **OVERRIDES** the Kelvin result rather
    /// than scaling it. Always non-negative (see [`TintSpec::with_multipliers`]).
    multipliers: Option<Multipliers>,
    /// The full-matrix override, row-major, stored exactly as validated.
    ///
    /// 🔴 **PRECEDENCE: `matrix` > `multipliers` > `kelvin`.** When present it wins
    /// over BOTH of the other two, and it is the one path whose off-diagonals are
    /// not identically zero — see [`TintSpec::matrix`] for the two documented
    /// consequences (`preserve_luminance` is ignored, and the Kelvin-path
    /// `MAX_RED_BOOST` cap does not apply).
    matrix: Option<[[f64; 3]; 3]>,
    /// CORE-5. Defaults to `false`.
    preserve_luminance: bool,
}

impl TintSpec {
    /// Build a spec for `k`, clamping `k` to the accepted band.
    ///
    /// Defaults: `intensity = 1.0`, no multipliers, no custom matrix,
    /// `preserve_luminance = false` (the CORE-5 default, matching
    /// `TintConfig::default()`).
    pub fn kelvin(k: f64) -> Self {
        let (kelvin, kelvin_clamped) = clamp_kelvin(k);
        TintSpec {
            kelvin,
            kelvin_clamped,
            intensity: 1.0,
            multipliers: None,
            matrix: None,
            // CORE-5: off by default.
            preserve_luminance: false,
        }
    }

    /// The CORE-14 -> core seam: turn validated plain-data config into a spec.
    ///
    /// This is the exact spelling plan 01-03's `Engine::new` calls. It consumes the
    /// serde-free `TintConfig` so the TOML parser's types never leak into the tint
    /// model.
    ///
    /// The builder order is `kelvin -> intensity -> multipliers -> matrix ->
    /// preserve_luminance`. Because every `with_*` sets one independent field,
    /// order is irrelevant to the result; `from_config_is_faithful` pins the
    /// equivalence against an explicitly chained spec.
    pub fn from_config(c: TintConfig) -> Self {
        Self::kelvin(c.kelvin)
            .with_intensity(c.intensity)
            .with_multipliers(c.multipliers)
            .with_matrix(c.matrix)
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
        self.multipliers = m.map(|m| Multipliers {
            r: m.r.max(0.0),
            g: m.g.max(0.0),
            b: m.b.max(0.0),
        });
        self
    }

    /// The full 3×3 override, row-major: `[[a, b, c], [d, e, f], [g, h, i]]` maps to
    /// the flat `[a, b, c, d, e, f, g, h, i]` of the wire types.
    ///
    /// 🔴 **THIS OUTRANKS BOTH OTHER SOURCES.** `Some` here makes [`TintSpec::matrix`]
    /// ignore `multipliers` AND the Kelvin result entirely — the same
    /// "override, never scale" rule `with_multipliers` states one level down, applied
    /// to all nine coefficients. `None` restores the diagonal path exactly.
    ///
    /// Every coefficient is pushed through `.max(0.0)` exactly as
    /// `with_multipliers`' channels are: `src/config.rs` is what REJECTS a negative or
    /// non-finite `[tint] matrix` entry with a message naming the element, but core
    /// never trusts a caller — a negative coefficient is unrepresentable in a `Mat3`
    /// (CORE-4), and `f64::max` maps `NaN` to the other operand, so no NaN survives
    /// either.
    pub fn with_matrix(mut self, m: Option<[[f64; 3]; 3]>) -> Self {
        self.matrix = m.map(|rows| rows.map(|row| row.map(|v| v.max(0.0))));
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
        let base = if self.preserve_luminance {
            compensate_red_luminance(base)
        } else {
            base
        };
        // CORE-3: T = diag(r, g, b) * intensity.
        (
            base.0 * self.intensity,
            base.1 * self.intensity,
            base.2 * self.intensity,
        )
    }

    /// The single production path from this spec to a `Mat3`.
    ///
    /// 🔴 **THE PRECEDENCE IS `matrix` > `multipliers` > `kelvin`.** A custom matrix
    /// from [`TintSpec::with_matrix`] short-circuits everything below it in that list:
    /// the Kelvin approximation is not consulted, the multipliers are not consulted,
    /// and — stated here because it is the surprising one — **CORE-5's
    /// `preserve_luminance` compensation is IGNORED**. `compensate_red_luminance`
    /// exists to undo the luminance a *diagonal* warm tint removes; on a full matrix
    /// there is no "removed" term to put back, and silently adding a red boost would
    /// rewrite coefficients the user specified. The same reasoning retires the
    /// `MAX_RED_BOOST` cap here: it bounds what the compensation may do, and the
    /// compensation does not run. A user-supplied matrix is used as given (modulo
    /// `intensity`, below), exactly as a user-supplied multiplier set already is.
    ///
    /// `intensity` multiplies all NINE coefficients of the custom matrix — every
    /// off-diagonal too, because `intensity` is defined as a scalar on the target
    /// matrix and a custom matrix is nothing but nine coefficients.
    ///
    /// The diagonal path keeps its documented shape: the off-diagonals are literal
    /// `0.0` and always will be, because without `matrix` the tint model is
    /// constrained at the spec level to a (band-)diagonal, so negativity is
    /// *unrepresentable* rather than merely clamped away (CORE-4). This is also why
    /// CORE-7's per-coefficient distinctness claim is impossible at any duration
    /// for that path.
    ///
    /// Every coefficient of either path goes through `clamp_non_negative`, which is
    /// the "clamped before encoding" half of CORE-4/CORE-5: anything within
    /// `NEGLIGIBLE` of zero, and anything non-finite, collapses to exactly `0`. For
    /// the custom matrix this is the LAST of two gates — `with_matrix` is the first —
    /// so no path can deliver a coefficient outside `[0, ∞)`.
    pub fn matrix(&self) -> Mat3 {
        if let Some(rows) = self.matrix {
            // Scale first, then clamp: exactly the order the diagonal path uses
            // (`channels()` scales by intensity, `matrix()` clamps), so the two
            // paths cannot disagree about what the near-zero threshold means.
            let scaled = Mat3::from_rows(rows).scaled(self.intensity);
            return Mat3 {
                c: scaled.c.map(clamp_non_negative),
            };
        }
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
// ---------------------------------------------------------------------------
// Shared test helpers
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// The red-mono matrix used by both the config tests and the units below: every
    /// coefficient of every channel routed into the red column, so the result is the
    /// Rec.709 luma of the input in the red channel and zero elsewhere.
    ///
    /// Its defining property for these tests is that it is NON-DIAGONAL with exact
    /// zeros on two diagonals — a diagonal-only implementation of `with_matrix` fails
    /// on sight — and that its red entry (0.2126) sits far below what
    /// `compensate_red_luminance` would produce, so `preserve_luminance` being ignored
    /// is observable as a number.
    pub(super) fn red_mono() -> [[f64; 3]; 3] {
        [[LUMA_R, LUMA_G, LUMA_B], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]
    }

    /// The representative config set CORE-4 is verified over. Built with the REAL
    /// builder methods from Task 1 - a struct literal would bypass the clamps and the
    /// tests would prove nothing.
    pub(super) fn representative_configs() -> Vec<TintSpec> {
        vec![
            TintSpec::kelvin(1000.0),                               // band low
            TintSpec::kelvin(1900.0),   // Helland blue = 0 branch boundary
            TintSpec::kelvin(4500.0),   // the default
            TintSpec::kelvin(6600.0),   // the red/green branch boundary
            TintSpec::kelvin(10_000.0), // band high
            TintSpec::kelvin(4500.0).with_intensity(0.0), // CORE-3 edge
            TintSpec::kelvin(4500.0).with_intensity(1.0), // CORE-3 edge
            TintSpec::kelvin(4500.0).with_preserve_luminance(true), // CORE-5 boosted red
            TintSpec::kelvin(4500.0).with_multipliers(Some(Multipliers {
                r: 1.15,
                g: 1.0,
                b: 0.85,
            })),
            TintSpec::kelvin(4500.0).with_multipliers(Some(Multipliers {
                r: 0.0,
                g: 0.0,
                b: 0.0,
            })), // all-zero edge
            // 🔴 The FULL-MATRIX path, so the exhaustive sweeps below cover the only
            // shape whose off-diagonals are not forced to zero: lerp(identity, target)
            // then exercises nine independently-moving coefficients.
            TintSpec::kelvin(4500.0).with_matrix(Some(red_mono())),
        ]
    }
}

#[cfg(test)]
mod proptests {
    use super::tests::representative_configs;
    use super::*;
    use proptest::prelude::*;

    /// CORE-4's literal claim, made exhaustive. `proptest!` SAMPLES 256 of the
    /// 10,001 grid points; this walks every one of them, for every representative
    /// config, and checks all nine coefficients. It is ~900k float operations and
    /// finishes in milliseconds, so there is no reason to leave the property to a
    /// sampler. (`proptest-1.11.0/src/num.rs`: `RangeInclusive<u32>` is a uniform
    /// BinarySearch — never a sweep.)
    #[test]
    fn every_grid_point_is_non_negative() {
        for cfg in representative_configs() {
            let target = cfg.matrix();
            for i in 0u32..=10_000 {
                let t = f64::from(i) / 10_000.0; // covers [0, 1] with no gaps
                let m = Mat3::lerp(&Mat3::IDENTITY, &target, t);
                for (n, &co) in m.c.iter().enumerate() {
                    assert!(
                        co.is_finite(),
                        "config matrix {target:?}: coefficient {n} not finite at t={t}"
                    );
                    assert!(
                        co >= 0.0,
                        "config matrix {target:?}: coefficient {n} = {co} < 0 at t={t}"
                    );
                }
            }
        }
    }

    proptest! {
        /// CORE-4 over RANDOMISED configuration, which the deterministic sweep above
        /// does not do. Read this as a *sampled* property: `proptest` draws 256 cases
        /// from `0u32..=10_000` (a uniform binary search — RESEARCH Unverified #3 /
        /// `proptest-1.11.0/src/num.rs`), so it is a theorem check, not a sweep.
        #[test]
        fn coefficients_are_finite_and_non_negative(
            i in 0u32..=10_000,
            cfg_idx in 0usize..representative_configs().len(),
        ) {
            let cfg = representative_configs()[cfg_idx];
            let target = cfg.matrix();
            let identity = Mat3::IDENTITY;

            let t = f64::from(i) / 10_000.0;             // the strategy's domain is [0, 1]
            let m = Mat3::lerp(&identity, &target, t);

            for (n, &co) in m.c.iter().enumerate() {
                prop_assert!(co.is_finite(), "coefficient {n} not finite at t={t} for cfg {cfg_idx}");
                prop_assert!(co >= 0.0,  "coefficient {n} = {co} < 0 at t={t} for cfg {cfg_idx}");
            }
        }

        /// CORE-7. The fade interpolates the MATRIX, never Kelvin: `t = 0` is exactly
        /// identity and `t = 1` is exactly the target, for every config. This is the
        /// half of CORE-7 that survives the re-expression in `01-CONTEXT.md`.
        #[test]
        fn endpoints_are_exact(cfg_idx in 0usize..representative_configs().len()) {
            let cfg = representative_configs()[cfg_idx];
            prop_assert_eq!(Mat3::lerp(&Mat3::IDENTITY, &cfg.matrix(), 0.0), Mat3::IDENTITY);
            prop_assert_eq!(Mat3::lerp(&Mat3::IDENTITY, &cfg.matrix(), 1.0), cfg.matrix());
        }
    }

    /// CORE-2's "clamped and warned, NEVER silently accepted", made checkable.
    ///
    /// Deterministic rather than a `proptest!`, because the interesting cases are the
    /// exact band endpoints and the non-finite inputs — all of which a sampler has no
    /// reason to draw.
    #[test]
    fn endpoints_and_band() {
        // Both band endpoints are INSIDE the band: the comparison is inclusive.
        assert!(
            !TintSpec::kelvin(KELVIN_MIN).kelvin_clamped(),
            "{KELVIN_MIN} K is in band"
        );
        assert!(
            !TintSpec::kelvin(KELVIN_MAX).kelvin_clamped(),
            "{KELVIN_MAX} K is in band"
        );
        // Every whole kelvin inside the band is accepted unchanged.
        for k in 1000..=10_000 {
            let spec = TintSpec::kelvin(f64::from(k));
            assert!(
                !spec.kelvin_clamped(),
                "{k} K is inside the band but was flagged as clamped"
            );
            assert_eq!(
                spec.applied_kelvin(),
                f64::from(k),
                "{k} K must be used verbatim"
            );
        }
        // Outside the band: clamped AND flagged, with the applied value reported.
        for k in [-1.0e9, -1.0, 0.0, 999.999_9] {
            let spec = TintSpec::kelvin(k);
            assert!(
                spec.kelvin_clamped(),
                "{k} K is below the band but was not flagged"
            );
            assert_eq!(
                spec.applied_kelvin(),
                KELVIN_MIN,
                "{k} K must clamp to the band low edge"
            );
        }
        for k in [10_000.000_1, 10_001.0, 40_000.0, 1.0e9] {
            let spec = TintSpec::kelvin(k);
            assert!(
                spec.kelvin_clamped(),
                "{k} K is above the band but was not flagged"
            );
            assert_eq!(
                spec.applied_kelvin(),
                KELVIN_MAX,
                "{k} K must clamp to the band high edge"
            );
        }
        // Non-finite is NOT "in band by accident" - it is announced, like any other
        // out-of-band request, and lands on the band low edge.
        for k in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let spec = TintSpec::kelvin(k);
            assert!(spec.kelvin_clamped(), "{k} must be flagged as clamped");
            assert_eq!(
                spec.applied_kelvin(),
                KELVIN_MIN,
                "{k} must land on the band low edge"
            );
        }
        // `clamp_kelvin` itself, and the raw tuple it returns.
        assert_eq!(clamp_kelvin(4500.0), (4500.0, false));
        assert_eq!(clamp_kelvin(KELVIN_MIN), (KELVIN_MIN, false));
        assert_eq!(clamp_kelvin(KELVIN_MAX), (KELVIN_MAX, false));
        assert_eq!(clamp_kelvin(500.0), (KELVIN_MIN, true));
        assert_eq!(clamp_kelvin(20_000.0), (KELVIN_MAX, true));
        assert_eq!(clamp_kelvin(f64::NAN), (KELVIN_MIN, true));
    }

    /// CORE-5: with `preserve_luminance` enabled, the red coefficient never exceeds
    /// `MAX_RED_BOOST`. Its own `#[test]` so a failure names the rule it broke.
    #[test]
    fn red_coefficient_never_exceeds_the_cap() {
        for k in (1_000..=10_000).step_by(10) {
            for step in 0..=100u32 {
                let intensity = f64::from(step) / 100.0;
                let on = TintSpec::kelvin(f64::from(k))
                    .with_intensity(intensity)
                    .with_preserve_luminance(true);
                let red = on.matrix().c[0];
                assert!(
                    red <= MAX_RED_BOOST,
                    "kelvin {k} K, intensity {intensity}: red = {red} exceeds MAX_RED_BOOST = {MAX_RED_BOOST}"
                );
                assert!(
                    red >= 0.0,
                    "kelvin {k} K, intensity {intensity}: red = {red} is negative"
                );

                // The multipliers path must obey the same cap: a user-supplied red
                // multiplier above 1.0 is `.min(1.0)`-ed before the boost is applied.
                let with_mults = on.with_multipliers(Some(Multipliers {
                    r: 4.0,
                    g: 0.0,
                    b: 0.0,
                }));
                let red = with_mults.matrix().c[0];
                assert!(
                    red <= MAX_RED_BOOST,
                    "kelvin {k} K, intensity {intensity}, multipliers r=4.0: red = {red} exceeds MAX_RED_BOOST"
                );
            }
        }
        // The compensation actually does something, and stays inside the bound:
        // `lost <= LUMA_G + LUMA_B = 0.7874`, so `boost <= 1.1181`.
        let plain = TintSpec::kelvin(4500.0)
            .with_preserve_luminance(false)
            .matrix()
            .c[0];
        let boosted = TintSpec::kelvin(4500.0)
            .with_preserve_luminance(true)
            .matrix()
            .c[0];
        assert!(
            boosted > plain,
            "preserve_luminance must raise red: plain {plain}, boosted {boosted}"
        );
        assert!(
            boosted <= MAX_RED_BOOST,
            "the 4500 K boost landed at {boosted}, above the {MAX_RED_BOOST} cap"
        );
        // Off by default - on both the spec and the config. A default-enabled
        // compensation would be indistinguishable from a Kelvin shift at a glance,
        // which is why the boolean default is asserted from both sides.
        let default_spec = TintSpec::kelvin(4500.0);
        assert_eq!(
            default_spec.matrix(),
            default_spec.with_preserve_luminance(false).matrix(),
            "preserve_luminance must default to false on TintSpec"
        );
        assert!(
            !TintConfig::default().preserve_luminance,
            "TintConfig default must be false"
        );
        assert_eq!(TintConfig::default().intensity, 1.0);
    }

    /// CORE-3: `multipliers` OVERRIDE the Kelvin result rather than scaling it.
    /// The multiplier set below is deliberately NOT a multiple of the Kelvin result,
    /// so a scaling implementation cannot pass this by accident.
    #[test]
    fn multipliers_override_rather_than_scale() {
        let kelvin_only = TintSpec::kelvin(4500.0);
        let overridden = kelvin_only.with_multipliers(Some(Multipliers {
            r: 0.9,
            g: 0.6,
            b: 0.3,
        }));
        assert_eq!(
            overridden.channels(),
            (0.9, 0.6, 0.3),
            "multipliers must be used verbatim"
        );
        assert_ne!(
            overridden.channels(),
            kelvin_only.channels(),
            "the two must differ at 4500 K"
        );

        // The Kelvin result is untouched by the presence of multipliers elsewhere.
        let a = TintSpec::kelvin(4500.0).with_multipliers(Some(Multipliers {
            r: 0.9,
            g: 0.6,
            b: 0.3,
        }));
        let b = TintSpec::kelvin(1900.0).with_multipliers(Some(Multipliers {
            r: 0.9,
            g: 0.6,
            b: 0.3,
        }));
        assert_eq!(
            a.channels(),
            b.channels(),
            "an override must not depend on kelvin"
        );

        // Intensity still scales the override: T = diag(r,g,b) * intensity.
        let dimmed = overridden.with_intensity(0.5);
        assert_eq!(dimmed.channels(), (0.45, 0.3, 0.15));

        // `None` restores the Kelvin path exactly.
        assert_eq!(
            overridden.with_multipliers(None).channels(),
            kelvin_only.channels()
        );

        // A negative multiplier is floored at zero, never producing a negative
        // coefficient (CORE-3 + CORE-4).
        let negative = TintSpec::kelvin(4500.0).with_multipliers(Some(Multipliers {
            r: -2.0,
            g: -0.5,
            b: -1.0,
        }));
        assert_eq!(
            negative.matrix().c,
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    /// Intensity is clamped to CORE-3's `[0, 1]` on the way in.
    #[test]
    fn intensity_is_clamped_to_the_unit_interval() {
        let unit = TintSpec::kelvin(4500.0).channels();
        assert_eq!(
            TintSpec::kelvin(4500.0).with_intensity(-1.0).channels(),
            (0.0, 0.0, 0.0)
        );
        assert_eq!(
            TintSpec::kelvin(4500.0).with_intensity(0.0).channels(),
            (0.0, 0.0, 0.0)
        );
        // 5.0 clamps to 1.0, so it is a pure pass-through of the Kelvin result.
        assert_eq!(
            TintSpec::kelvin(4500.0).with_intensity(5.0).channels(),
            unit
        );
        assert_eq!(
            TintSpec::kelvin(4500.0).with_intensity(1.0).channels(),
            unit
        );
        // `NaN.clamp(0.0, 1.0)` is `NaN` in Rust (both comparisons are false), so a garbage
        // intensity propagates into `channels()`. It must NOT reach a coefficient:
        // `TintSpec::matrix` is the single production path and `clamp_non_negative`
        // maps every non-finite value to exactly `0.0`. This is CORE-4's backstop
        // firing, and it is why the backstop exists at all.
        let nan = TintSpec::kelvin(4500.0).with_intensity(f64::NAN);
        assert!(
            nan.channels().0.is_nan(),
            "the clamp is a pass-through for NaN, as documented"
        );
        assert_eq!(
            nan.matrix().c,
            [0.0; 9],
            "NaN intensity must never reach a coefficient"
        );
    }

    /// The `from_config` seam is the CORE-14 -> core entry point plan 01-03 calls.
    /// It must be faithful to the config it is handed, including the Kelvin clamp.
    #[test]
    fn from_config_is_faithful() {
        let cfg = TintConfig {
            kelvin: 300.0,
            intensity: 0.5,
            multipliers: Some(Multipliers {
                r: 0.8,
                g: 0.7,
                b: 0.6,
            }),
            preserve_luminance: true,
            matrix: None,
        };
        let spec = TintSpec::from_config(cfg);
        assert!(spec.kelvin_clamped(), "a 300 K request must be flagged");
        assert_eq!(spec.applied_kelvin(), KELVIN_MIN);
        // `from_config` is defined as the builder chain below, and must be exactly it.
        let expected = TintSpec::kelvin(300.0)
            .with_intensity(0.5)
            .with_multipliers(Some(Multipliers {
                r: 0.8,
                g: 0.7,
                b: 0.6,
            }))
            .with_preserve_luminance(true);
        assert_eq!(spec, expected);
        // ...and the concrete arithmetic: the override (not the Kelvin result) is
        // luminance-compensated, then scaled by the 0.5 intensity.
        let (er, eg, eb) = compensate_red_luminance((0.8, 0.7, 0.6));
        assert_eq!(spec.channels(), (er * 0.5, eg * 0.5, eb * 0.5));
        assert!(
            spec.channels().0 > 0.4,
            "preserve_luminance must raise red above the raw 0.4"
        );

        // The default config round-trips to a 4500 K, full-intensity, no-boost spec.
        let default = TintSpec::from_config(TintConfig::default());
        assert_eq!(default.applied_kelvin(), TintConfig::DEFAULT_KELVIN);
        assert!(!default.kelvin_clamped());
        assert_eq!(default.matrix(), TintSpec::kelvin(4500.0).matrix());
    }

    /// CORE-4's other half: non-negativity must hold for `multipliers` values far
    /// outside the Kelvin path's natural range, not just for `t` interpolation.
    #[test]
    fn hostile_multipliers_still_produce_a_non_negative_band_matrix() {
        for &r in &[0.0, 0.25, 1.0, 1.15, 10.0, 1.0e6, f64::MIN] {
            for &g in &[0.0, 0.5, 1.0] {
                for &b in &[0.0, 0.12, 1.0] {
                    for intensity in [0.0, 0.5, 1.0] {
                        for preserve in [false, true] {
                            let spec = TintSpec::kelvin(4500.0)
                                .with_multipliers(Some(Multipliers { r, g, b }))
                                .with_intensity(intensity)
                                .with_preserve_luminance(preserve);
                            let m = spec.matrix();
                            for (n, &co) in m.c.iter().enumerate() {
                                assert!(
                                    co.is_finite(),
                                    "r={r} g={g} b={b} i={intensity} p={preserve}: coefficient {n} = {co} is not finite"
                                );
                                assert!(
                                    co >= 0.0,
                                    "r={r} g={g} b={b} i={intensity} p={preserve}: coefficient {n} = {co} < 0"
                                );
                            }
                            // The off-diagonals are literal zeros: the matrix is diagonal
                            // by construction, which is why CORE-7's per-coefficient
                            // distinctness claim is impossible at any duration.
                            assert_eq!([m.c[1], m.c[2], m.c[3], m.c[5], m.c[6], m.c[7]], [0.0; 6]);
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The full-matrix override (the `[tint] matrix` config key's core half)
//
// Its own module rather than more arms in `proptests`, because every claim here is
// about the THIRD precedence arm — and the precedent the other two arms set (an
// override is used verbatim, not scaled onto the model's defaults) is exactly what
// these tests pin for the nine coefficients.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod matrix_tests {
    use super::*;

    use super::tests::red_mono;

    /// A non-diagonal matrix with nine DISTINCT entries, so a transposition, a
    /// dropped off-diagonal or a diagonal-only implementation cannot pass any
    /// assertion below by coincidence.
    fn varied() -> [[f64; 3]; 3] {
        [[0.10, 0.20, 0.30], [0.40, 0.50, 0.60], [0.70, 0.80, 0.90]]
    }

    /// 🔴 THE VERBATIM CLAIM. A custom matrix comes out of `matrix()` as the same
    /// nine coefficients in the same positions — not overwritten by the Kelvin
    /// result, not reordered, not zeroed off the diagonal.
    #[test]
    fn with_matrix_returns_it_verbatim_from_matrix() {
        let rows = varied();
        let spec = TintSpec::kelvin(4500.0).with_matrix(Some(rows));
        assert_eq!(
            spec.matrix(),
            Mat3::from_rows(rows),
            "the nine coefficients must pass through unchanged"
        );
        assert_eq!(
            spec.matrix().c,
            [0.10, 0.20, 0.30, 0.40, 0.50, 0.60, 0.70, 0.80, 0.90],
            "row-major: flat index i is rows[i / 3][i % 3]"
        );
        // A red-mono matrix's identity on a real colour: R_out = 0.2126 R + 0.7152 G
        // + 0.0722 B, G_out = B_out = 0. That is the doc's "re-routed" example,
        // checked as arithmetic rather than as prose.
        let red = TintSpec::kelvin(4500.0).with_matrix(Some(red_mono()));
        let m = red.matrix();
        assert_eq!((m.c[0], m.c[1], m.c[2]), (LUMA_R, LUMA_G, LUMA_B));
        assert_eq!([m.c[3], m.c[4], m.c[5], m.c[6], m.c[7], m.c[8]], [0.0; 6]);
    }

    /// 🔴 THE PRECEDENCE, ALL THREE ARMS IN ONE PLACE. `matrix` > `multipliers` >
    /// `kelvin`: the custom matrix wins over BOTH of the others, and clearing it
    /// restores the NEXT arm (`multipliers`), not the Kelvin result — the staircase
    /// is what tells "override" apart from "replace every source".
    #[test]
    fn a_custom_matrix_outranks_multipliers_and_kelvin() {
        let rows = varied();
        let with_all = TintSpec::kelvin(1900.0) // deliberately NOT 4500, so a Kelvin
            // fallback would land on a different matrix than the default would
            .with_multipliers(Some(Multipliers {
                r: 0.9,
                g: 0.6,
                b: 0.3,
            }))
            .with_matrix(Some(rows));
        assert_eq!(
            with_all.matrix(),
            Mat3::from_rows(rows),
            "the matrix must win over multipliers AND kelvin"
        );
        assert_ne!(
            with_all.matrix(),
            Mat3::diagonal(0.9, 0.6, 0.3),
            "sanity: the multipliers alone would have produced a different matrix"
        );

        // Clearing the matrix drops to `multipliers`, not to `kelvin`.
        assert_eq!(
            with_all.with_matrix(None).matrix(),
            Mat3::diagonal(0.9, 0.6, 0.3),
            "with_matrix(None) must restore the multipliers arm exactly"
        );
        // ...and clearing that too restores the Kelvin arm.
        let kelvin_only = TintSpec::kelvin(1900.0);
        assert_eq!(
            with_all.with_matrix(None).with_multipliers(None).matrix(),
            kelvin_only.matrix(),
            "clearing both overrides restores the Kelvin result"
        );
        assert_ne!(
            kelvin_only.matrix(),
            Mat3::from_rows(rows),
            "sanity: the Kelvin result is a different matrix than the override"
        );

        // The same precedence through the CONFIG seam: `from_config` must be exactly
        // the builder chain, so a `TintConfig` carrying all three reaches the matrix.
        let from_cfg = TintSpec::from_config(TintConfig {
            kelvin: 1900.0,
            intensity: 1.0,
            multipliers: Some(Multipliers {
                r: 0.9,
                g: 0.6,
                b: 0.3,
            }),
            matrix: Some(rows),
            preserve_luminance: true,
        });
        assert_eq!(from_cfg.matrix(), Mat3::from_rows(rows));
    }

    /// CORE-3's scalar applies to the custom path too, and to ALL NINE positions.
    /// The red-mono matrix makes an implementation that scales only the diagonal
    /// produce visibly wrong zeros (0.1063 where 0.2126 was expected, and 0.3576
    /// instead of 0.7152).
    #[test]
    fn intensity_scales_all_nine_coefficients_of_a_custom_matrix() {
        let full = TintSpec::kelvin(4500.0).with_matrix(Some(red_mono()));
        let half = full.with_intensity(0.5);
        let expected = [
            LUMA_R * 0.5,
            LUMA_G * 0.5,
            LUMA_B * 0.5,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        assert_eq!(
            half.matrix().c,
            expected,
            "0.5 must halve every one of the nine coefficients"
        );
        // Every non-zero coefficient must be exactly half its full-intensity
        // counterpart, which is the assertion a diagonal-only scaling fails.
        for (n, (h, f)) in half
            .matrix()
            .c
            .iter()
            .zip(full.matrix().c.iter())
            .enumerate()
        {
            assert_eq!(
                *h,
                f * 0.5,
                "coefficient {n}: 0.5 intensity must halve it exactly"
            );
        }
        // 0.0 is the documented edge and must produce an all-zero matrix, not a panic
        // or a partial scale.
        assert_eq!(
            full.with_intensity(0.0).matrix().c,
            [0.0; 9],
            "zero intensity zeroes all nine positions"
        );
    }

    /// 🔴 CORE-5 IS IGNORED UNDER A CUSTOM MATRIX, AND THE IGNORING IS OBSERVABLE.
    /// The red entry here is 0.2126; the diagonal path with `preserve_luminance`
    /// boosts red well above its raw channel value, so if the compensation ran on
    /// the custom matrix the two calls below would differ. They must not.
    #[test]
    fn a_custom_matrix_ignores_preserve_luminance_and_the_red_cap() {
        let plain = TintSpec::kelvin(4500.0)
            .with_matrix(Some(red_mono()))
            .with_preserve_luminance(false);
        let compensated = plain.with_preserve_luminance(true);
        assert_eq!(
            compensated.matrix(),
            plain.matrix(),
            "preserve_luminance must be ignored under a custom matrix: there is no \
             Kelvin-model luminance to put back, and re-writing the user's coefficients \
             would be the bug"
        );
        assert_eq!(
            compensated.matrix().c[0],
            LUMA_R,
            "red stays verbatim at the matrix's own 0.2126"
        );

        // The DIAGONAL path in the same configuration DOES boost red — the positive
        // control that stops the equality above from being a tautology of an unused
        // flag.
        let diagonal = TintSpec::kelvin(4500.0).with_multipliers(Some(Multipliers {
            r: LUMA_R,
            g: 0.0,
            b: 0.0,
        }));
        let diagonal_boosted = diagonal.with_preserve_luminance(true);
        assert_ne!(
            diagonal_boosted.matrix(),
            diagonal.matrix(),
            "sanity: on the diagonal path preserve_luminance must still change the matrix"
        );
        assert!(
            diagonal_boosted.matrix().c[0] > LUMA_R,
            "and it must raise red, which is what the custom path refuses to do"
        );

        // A coefficient above 1.0 is honoured verbatim too: the MAX_RED_BOOST cap
        // bounds the COMPENSATION, and a user's own 1.5 is not a compensation.
        let strong = TintSpec::kelvin(4500.0).with_matrix(Some([
            [1.5, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ]));
        assert_eq!(strong.matrix().c[0], 1.5);
        assert!(strong.matrix().c[0] > MAX_RED_BOOST);
    }

    /// CORE-4's backstop at the spec level: config rejects negatives first, but a
    /// direct caller (a future programmatic API, a test) must not be able to smuggle
    /// a negative or non-finite coefficient into a `Mat3` through `with_matrix`.
    #[test]
    fn hostile_custom_coefficients_cannot_reach_a_mat3() {
        let hostile = [
            [-0.5, f64::NAN, -1.0e-300],
            [f64::INFINITY, f64::NEG_INFINITY, -0.0],
            [1.0e6, f64::MIN, 1.0],
        ];
        let m = TintSpec::kelvin(4500.0)
            .with_matrix(Some(hostile))
            .with_intensity(0.5)
            .with_preserve_luminance(true)
            .matrix();
        for (n, &co) in m.c.iter().enumerate() {
            assert!(
                co.is_finite(),
                "coefficient {n} = {co} is not finite after with_matrix sanitising"
            );
            assert!(co >= 0.0, "coefficient {n} = {co} < 0");
        }
        // The two explicitly negative entries are floored at zero, and the two
        // non-finite ones are floored there too — never carried through.
        assert_eq!(m.c[0], 0.0, "-0.5 must floor to zero");
        assert_eq!(m.c[2], 0.0, "-1e-300 must floor to zero");
        assert_eq!(m.c[3], 0.0, "+inf must floor to zero");
        assert_eq!(m.c[4], 0.0, "-inf must floor to zero");
        // A huge but finite value survives the floor; the 0.5 intensity halves it.
        assert_eq!(
            m.c[6], 0.5e6,
            "finite values are kept and scaled, not clamped"
        );
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    /// The DEFECTIVE `19000` variant, implemented HERE AND NOWHERE ELSE.
    ///
    /// This is deliberately a private test-module function rather than a shipped one:
    /// the point of CORE-2's "verified-fact correction" is that the shipped code path
    /// has no route to this arithmetic. It is transcribed as published, including its
    /// two independent faults:
    ///
    ///   * the branch guards compare the *normalised* `t` against `6600` / `19000`
    ///     instead of `66` / `19`, which makes the polynomial arm dead code; and
    ///   * the green low branch is fed the UN-NORMALISED temperature, which is what
    ///     produces the constant `+458.08` offset and an out-of-range, unclamped
    ///     green.
    ///
    /// Green is deliberately returned UNCLAMPED here: the offset is only observable
    /// before a clamp erases it, and the defect really is out of range.
    fn defective_helland_rgb_255(temp_kelvin: f64) -> (f64, f64, f64) {
        let t = temp_kelvin / 100.0;
        let red = if t <= 66.0 {
            255.0
        } else {
            329.698727446 * (t - 60.0).powf(-0.1332047592)
        };
        // ✗ DO NOT SHIP - dead-code defect, see the module docs on `helland_rgb_255`.
        let blue = if t >= 6600.0 {
            255.0
        } else if t <= 19000.0 {
            0.0
        } else {
            138.5177312231 * (t - 10.0).ln() - 305.0447927307
        };
        // ✗ DO NOT SHIP - un-normalised temperature, hence the constant +458.08 offset.
        let green = if t >= 66.0 {
            288.1221695283 * (t - 60.0).powf(-0.0755148492)
        } else {
            99.4708025861 * temp_kelvin.ln() - 161.1195681661
        };
        (red.clamp(0.0, 255.0), green, blue.clamp(0.0, 255.0))
    }

    /// The measured damage the `19000` variant does. The deltas are the EXACT `f64`
    /// results of the two transcriptions, not 2-decimal roundings; the roundings
    /// (`-13.90 / -109.92 / -187.43`) are the form quoted in the module docs.
    #[test]
    fn the_19000_variant_damages_blue_by_the_documented_amount() {
        for (k, delta) in [
            (2000.0_f64, -13.90407_f64),
            (3000.0, -109.917245),
            (4500.0, -187.433954),
        ] {
            let canonical = helland_rgb_255(k).2;
            let defect = defective_helland_rgb_255(k).2;
            assert!(
                (defect - canonical - delta).abs() < 1e-4,
                "19000-defect blue delta at {k} K: got {}, expected {delta} (canonical {canonical})",
                defect - canonical
            );
            assert_eq!(
                defect, 0.0,
                "the defective blue arm returns a literal 0.0 at {k} K"
            );
        }
        // `1e-4` (not `1e-6`) is the right tolerance: the defects are `1e-3`-scale,
        // and a `1e-6` tolerance on a `1e-3` quantity is false precision that reads as
        // "exhaustive" and is not.
    }

    /// The dead-code claim, made executable: below 6600 K the defective blue is
    /// identically zero, while the canonical blue is strictly positive from 1905 K up.
    ///
    /// The threshold is **1905, not 1900**: Helland's blue polynomial
    /// `138.5177312231·ln(t − 10) − 305.0447927307` is negative — and therefore
    /// clamped to `0.0` — for every `k <= 1904.4958624089747` (the root is
    /// `t = 10 + e^(305.0447927307/138.5177312231) = 19.044958624089748`). So 1901-1904
    /// are legitimately `0.0` and must NOT be swept with a positivity assertion.
    #[test]
    fn defective_blue_is_a_binary_step_below_6600() {
        for k in 1_000..6_600 {
            assert_eq!(
                defective_helland_rgb_255(f64::from(k)).2,
                0.0,
                "the defective blue is a literal 0.0 for every k < 6600 (k = {k})"
            );
        }
        for k in 1_905..6_600 {
            assert!(
                helland_rgb_255(f64::from(k)).2 > 0.0,
                "canonical blue must be strictly positive for k > 1905 (k = {k})"
            );
        }
        // The hard discontinuity the dead arm creates, at both ends.
        assert_eq!(
            helland_rgb_255(1_900.0).2,
            0.0,
            "1900 K is exactly the zero branch"
        );
        for k in 1_901..=1_904 {
            assert_eq!(
                helland_rgb_255(f64::from(k)).2,
                0.0,
                "{k} K is below the polynomial root 1904.4958..., so a clamped 0.0 is correct"
            );
        }
        assert!(helland_rgb_255(1_905.0).2 > 0.0, "1905 K is above the root");
        assert_eq!(
            helland_rgb_255(6_600.0).2,
            255.0,
            "blue snaps to 255 at exactly 6600 K"
        );
        assert!(
            helland_rgb_255(6_599.0).2 < 255.0,
            "the defective 0/255 step is what this avoids"
        );
    }

    /// The green fault in the same defective transcription, asserted so the `+458.08`
    /// in the module docs is a measured number rather than an assertion of faith.
    /// The offset is constant: `99.4708025861·(ln(k) − ln(k/100)) = 99.4708025861·ln 100`.
    #[test]
    fn the_19000_variant_offsets_green_by_a_constant_458() {
        const EXPECTED_OFFSET: f64 = 458.08;
        for k in [1_905.0_f64, 2_000.0, 3_000.0, 4_500.0, 6_500.0] {
            let canonical = helland_rgb_255(k).1;
            let defect = defective_helland_rgb_255(k).1;
            assert!(
                (defect - canonical - EXPECTED_OFFSET).abs() < 1e-2,
                "green offset at {k} K: got {}, expected {EXPECTED_OFFSET}",
                defect - canonical
            );
            assert!(
                defect > 255.0,
                "the defective green is out of range at {k} K: {defect}"
            );
        }
    }

    /// 6600 K is NEAR-neutral, not exactly neutral. At `t == 66.0` the `t >= 66` HIGH
    /// branch applies to green: `288.1221695283 · 6^-0.0755148492 = 251.66029536205446`,
    /// so green lands at `0.9869031190668802`, not `1.0`. Red and blue are exactly 255.
    ///
    /// Note the branch discontinuity this exposes, which is a property of Helland's
    /// published form and not of our code: the LOW branch at `t -> 66-` gives
    /// `99.4708025861·ln 66 − 161.1195681661 = 255.62875158192827`, which clamps to
    /// 255. So green jumps ~1.3 % at exactly 6600 K.
    #[test]
    fn kelvin_6600_is_near_but_not_exactly_neutral() {
        let m = TintSpec::kelvin(6600.0).matrix();
        assert_eq!(m.c[0], 1.0, "red at 6600 K is exactly 255");
        assert_eq!(m.c[8], 1.0, "blue at 6600 K is exactly 255");
        let g = m.c[4];
        assert!(
            (g - 1.0).abs() < 0.02,
            "6600 K is near-neutral but not exact: green = {g}, expected within 0.02 of 1.0"
        );
        // Pin the near-miss itself, so the reason 4500 K is the default (and 6600 K
        // is avoided) cannot quietly change.
        assert!(
            g < 1.0,
            "green at 6600 K must be BELOW 1.0 on the high branch; got {g}"
        );
        assert!(
            (g - 0.9869031190668802).abs() < 1e-12,
            "green at 6600 K must be the documented 0.9869031190668802; got {g}"
        );
    }
}

// ---------------------------------------------------------------------------
// Q-8: both prior-art formulas, side by side, with a MEASURED bound
// ---------------------------------------------------------------------------

#[cfg(test)]
mod crosscheck_tests {
    use super::*;

    // -----------------------------------------------------------------------
    // The measured divergence bounds. RESEARCH Unverified #5 recorded 0.35 as a
    // PLACEHOLDER that plan 01-02 "must determine by running the sweep once and
    // writing the number plus its rationale into docs/color-science.md". These are
    // those numbers.
    //
    // How they were obtained: `planckian_rgb_unit` and `helland_rgb_255` were
    // compared at every whole kelvin across the fit's valid domain, and the maximum
    // absolute per-channel difference was recorded:
    //
    //   RED    max 0.022083958 at 8081 K
    //   GREEN  max 0.029381148 at 2990 K
    //   BLUE   max 0.049308621 at 2058 K
    //
    // Each bound below is that maximum rounded up with roughly 2-4 % of headroom, so
    // a future edit to either formula fails loudly here instead of silently moving
    // the number. Blue diverges most because Helland's blue is the STEEP branch
    // between 1900 K and 6600 K while the Planckian blue rises smoothly; red
    // diverges least because Helland's red is pinned at 1.0 across most of the band.
    //
    // WHY THE LOOP IS SCOPED TO 1667 K AND UP - this is a verified fact, not a
    // convenience. The Kim et al. cubic is fitted over 1667-25000 K. Our accepted
    // band starts at 1000 K, and below 1189 K the cubic's `y_c` is NEGATIVE, i.e.
    // off the physical locus; the peak normalisation then saturates a channel and the
    // raw delta becomes the full 1.0. Asserting a 1.0-ish bound would be vacuous (a
    // difference of two values in [0,1] cannot exceed 1.0, so the assertion could
    // never fire) AND it would dress up an extrapolation artifact as a colour-science
    // disagreement. The out-of-domain behaviour is asserted separately, below, for
    // what it actually is.
    // -----------------------------------------------------------------------
    const MEASURED_RED_BOUND: f64 = 0.023;
    const MEASURED_GREEN_BOUND: f64 = 0.030;
    const MEASURED_BLUE_BOUND: f64 = 0.051;

    /// The lowest Kelvin for which the Kim et al. fit is inside its published domain.
    const PLANCKIAN_FIT_MIN_K: u32 = 1_667;

    /// The second opinion disagrees with the shipped path by a bounded, measured
    /// amount — and the disagreement is the point, not a defect. Helland is a curve
    /// fit; the Planckian path is a real CCT -> xy -> XYZ -> linear sRGB conversion.
    /// They agree closely in the middle of the band and part company at the warm end,
    /// which is exactly what a cross-check is for.
    #[test]
    fn helland_and_planckian_diverge_intentionally() {
        let mut k = PLANCKIAN_FIT_MIN_K;
        while k <= 10_000 {
            let h = helland_rgb_255(f64::from(k));
            let p = planckian_rgb_unit(f64::from(k));
            let hr = h.0 / 255.0;
            let hg = h.1 / 255.0;
            let hb = h.2 / 255.0;
            let red_delta = (hr - p[0]).abs();
            let green_delta = (hg - p[1]).abs();
            // Helland's blue is the steep one between 1900 K and 6600 K.
            let blue_delta = (hb - p[2]).abs();
            assert!(
                red_delta < MEASURED_RED_BOUND,
                "kelvin {k}: helland red {hr:.3} vs planckian red {:.3}, delta {red_delta:.3} \
                 exceeds the reviewed bound - update docs/color-science.md",
                p[0]
            );
            assert!(
                green_delta < MEASURED_GREEN_BOUND,
                "kelvin {k}: helland green {hg:.3} vs planckian green {:.3}, delta {green_delta:.3} \
                 exceeds the reviewed bound - update docs/color-science.md",
                p[1]
            );
            assert!(
                blue_delta < MEASURED_BLUE_BOUND,
                "kelvin {k}: helland blue {hb:.3} vs planckian blue {:.3}, delta {blue_delta:.3} \
                 exceeds the reviewed bound - update docs/color-science.md",
                p[2]
            );
            k += 500;
        }
    }

    /// The three channels really do have different divergence profiles, so one shared
    /// bound would be either vacuous or spuriously tight. This pins the ordering the
    /// comments above claim.
    #[test]
    fn blue_diverges_most_over_the_fitted_domain() {
        let (mut mr, mut mg, mut mb) = (0.0f64, 0.0f64, 0.0f64);
        for k in PLANCKIAN_FIT_MIN_K..=10_000 {
            let h = helland_rgb_255(f64::from(k));
            let p = planckian_rgb_unit(f64::from(k));
            mr = mr.max((h.0 / 255.0 - p[0]).abs());
            mg = mg.max((h.1 / 255.0 - p[1]).abs());
            mb = mb.max((h.2 / 255.0 - p[2]).abs());
        }
        assert!(mb > mg, "blue {mb} must diverge more than green {mg}");
        assert!(mb > mr, "blue {mb} must diverge more than red {mr}");
        // All three stay inside their recorded bounds when swept at 1 K, not only at
        // the 500 K granularity the loop above uses.
        assert!(mr < MEASURED_RED_BOUND, "red max {mr} at 1 K resolution");
        assert!(
            mg < MEASURED_GREEN_BOUND,
            "green max {mg} at 1 K resolution"
        );
        assert!(mb < MEASURED_BLUE_BOUND, "blue max {mb} at 1 K resolution");
    }

    /// What actually happens below the Kim fit's domain, asserted as the artifact it
    /// is. Two properties matter and both are load-bearing:
    ///
    ///  1. The cubic's chromaticity goes non-positive below 1189 K, so the function
    ///     is outside its published domain there — which is why no divergence bound is
    ///     asserted over that range.
    ///  2. Even so the function's OUTPUT stays finite and inside `[0, 1]`. The
    ///     peak normalisation plus clamp guarantee that, and it is what stops a
    ///     cross-check-only helper from ever being able to poison the shipped path.
    #[test]
    fn planckian_is_outside_its_fit_domain_below_1189_k() {
        // The artifact itself: chromaticity non-positive somewhere in the band low end.
        let mut non_positive_found = false;
        for k in 1_000..=1_200u32 {
            let t = f64::from(k);
            let x_c =
                -3.0258469e9 / (t * t * t) + 2.1070379e6 / (t * t) + 0.2226347e3 / t + 0.240390;
            let y_c =
                3.0817580 * x_c.powi(3) - 5.87338670 * x_c.powi(2) + 3.75112997 * x_c - 0.37001483;
            if y_c <= 0.0 {
                non_positive_found = true;
            }
            // Safety property: the public function never leaves [0,1] anywhere.
            let p = planckian_rgb_unit(t);
            for (n, c) in p.iter().enumerate() {
                assert!(c.is_finite(), "channel {n} is not finite at {k} K: {c}");
                assert!(
                    (0.0..=1.0).contains(c),
                    "channel {n} = {c} left [0,1] at {k} K"
                );
            }
        }
        assert!(
            non_positive_found,
            "the Kim cubic is expected to leave the physical locus below ~1189 K; if a future \\
             constant change makes that no longer true, revisit the MEASURED_*_BOUND values"
        );
        // And the consequence: the raw divergence there saturates, which is exactly why
        // asserting a bound over this range would be meaningless.
        let h = helland_rgb_255(1_000.0);
        let p = planckian_rgb_unit(1_000.0);
        assert!(
            (h.0 / 255.0 - p[0]).abs() > 0.99,
            "at 1000 K the out-of-domain extrapolation saturates red: helland {}, planckian {}",
            h.0 / 255.0,
            p[0]
        );
        // The shipped path is unaffected: it never calls planckian_rgb_unit.
        let shipped = TintSpec::kelvin(1_000.0).matrix();
        assert!(
            shipped.c.iter().all(|&c| c.is_finite() && c >= 0.0),
            "the shipped 1000 K tint is a clean band-diagonal"
        );
        assert_eq!(shipped.c[0], 1.0, "red is pinned at 1.0 at 1000 K");
        assert_eq!(shipped.c[8], 0.0, "blue is exactly 0 at 1000 K");
    }
}

// ---------------------------------------------------------------------------
// Q-8's oracle: reviewed .txt goldens the test run CANNOT rewrite
// ---------------------------------------------------------------------------

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    /// Golden files live in `tests/fixtures/tint/`. They are `include_str!`-embedded,
    /// which means the embedding happens at COMPILE time: the test run **cannot
    /// rewrite the oracle**. An intentional change is therefore a reviewed diff in
    /// git, sitting next to `docs/color-science.md` where the rationale lives.
    ///
    /// This is a deliberately chosen property, not an accident. `insta` 1.49 — the
    /// obvious alternative — rewrites `.snap` files on mismatch BY DEFAULT, which
    /// turns a numeric divergence that a human must consciously accept into one the
    /// test suite approves for itself. For Q-8's oracle that is precisely the wrong
    /// behaviour: an unexplained colour change must fail loudly.
    const GOLDEN_1000K: &str = include_str!("../../tests/fixtures/tint/helland_1000k.txt");
    const GOLDEN_1900K: &str = include_str!("../../tests/fixtures/tint/helland_1900k.txt");
    const GOLDEN_4500K: &str = include_str!("../../tests/fixtures/tint/helland_4500k.txt");
    const GOLDEN_6600K: &str = include_str!("../../tests/fixtures/tint/helland_6600k.txt");
    const GOLDEN_10000K: &str = include_str!("../../tests/fixtures/tint/helland_10000k.txt");

    /// `Mat3`'s derived `Debug` IS the stable serialisation contract, which is why
    /// `f64`'s shortest-round-trip formatting makes these files deterministic across
    /// platforms. A different toolchain cannot reformat them.
    fn dump(m: &Mat3) -> String {
        format!("{:?}\n", m.c)
    }

    /// The hand-reviewed default tint. If this one moves, every colour in the product
    /// has moved, so it is the first golden anyone reads.
    #[test]
    fn helland_4500k_matches_golden() {
        assert_eq!(dump(&TintSpec::kelvin(4500.0).matrix()), GOLDEN_4500K);
    }

    #[test_case::test_case(1_000.0, GOLDEN_1000K ; "band_low_1000k")]
    #[test_case::test_case(1_900.0, GOLDEN_1900K ; "helland_blue_zero_branch_1900k")]
    #[test_case::test_case(4_500.0, GOLDEN_4500K ; "default_4500k")]
    #[test_case::test_case(6_600.0, GOLDEN_6600K ; "red_green_branch_boundary_6600k")]
    #[test_case::test_case(10_000.0, GOLDEN_10000K ; "band_high_10000k")]
    fn helland_goldens_match(kelvin: f64, golden: &str) {
        assert_eq!(
            dump(&TintSpec::kelvin(kelvin).matrix()),
            golden,
            "{kelvin} K diverged from its reviewed golden - if the change is intended, update \
             tests/fixtures/tint/helland_{kelvin}k.txt AND docs/color-science.md in the same commit"
        );
    }

    /// Every golden is a band-diagonal of non-negative coefficients. This is asserted
    /// against the EMBEDDED text rather than against the implementation, so the
    /// property is a claim about the checked-in oracle and not a tautology about the
    /// code that produced it.
    #[test]
    fn every_golden_is_a_non_negative_band_diagonal() {
        for (kelvin, golden) in [
            (1_000.0, GOLDEN_1000K),
            (1_900.0, GOLDEN_1900K),
            (4_500.0, GOLDEN_4500K),
            (6_600.0, GOLDEN_6600K),
            (10_000.0, GOLDEN_10000K),
        ] {
            let parsed: Vec<f64> = golden
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|s| {
                    s.trim()
                        .parse::<f64>()
                        .unwrap_or_else(|e| panic!("{kelvin} K golden is unparseable: {e}"))
                })
                .collect();
            assert_eq!(
                parsed.len(),
                9,
                "{kelvin} K golden must have exactly nine coefficients"
            );
            for (n, &co) in parsed.iter().enumerate() {
                assert!(
                    co.is_finite(),
                    "{kelvin} K golden coefficient {n} = {co} is not finite"
                );
                assert!(
                    co >= 0.0,
                    "{kelvin} K golden coefficient {n} = {co} is negative"
                );
            }
            assert_eq!(
                [
                    parsed[1], parsed[2], parsed[3], parsed[5], parsed[6], parsed[7]
                ],
                [0.0; 6],
                "{kelvin} K golden is not a band-diagonal"
            );
        }
    }

    /// The two boundary properties the goldens exist to pin, restated so a golden
    /// edited by hand cannot quietly lose them.
    #[test]
    fn goldens_pin_the_helland_branch_boundaries() {
        // Blue is exactly 0 at both edges of Helland's `t <= 19` zero branch, and
        // exactly 1 from 6600 K up.
        for k in [1_000.0_f64, 1_900.0] {
            assert_eq!(
                TintSpec::kelvin(k).matrix().c[8],
                0.0,
                "blue must be exactly 0.0 at {k} K"
            );
        }
        for k in [6_600.0_f64, 10_000.0] {
            assert_eq!(
                TintSpec::kelvin(k).matrix().c[8],
                1.0,
                "blue must be exactly 1.0 at {k} K"
            );
        }
        // Red is pinned at exactly 1.0 at and below the 6600 K branch boundary, and
        // drops above it - the `t <= 66` low branch ends there.
        for k in [1_000.0_f64, 1_900.0, 4_500.0, 6_600.0] {
            assert_eq!(
                TintSpec::kelvin(k).matrix().c[0],
                1.0,
                "red must be exactly 1.0 at {k} K"
            );
        }
        assert!(
            TintSpec::kelvin(10_000.0).matrix().c[0] < 1.0,
            "red must fall below 1.0 above 6600 K"
        );
    }
}

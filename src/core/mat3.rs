//! CORE-1 — the 3x3 colour-matrix type and the colour-domain marker.
//!
//! LAYOUT: row-major `[f64; 9]`, `c[0..3]` is row 0. This matches hyprsunset's
//! `{r,0,0, 0,g,0, 0,0,b}` literal and the Hyprland `set_ctm_for_output`
//! argument order, so the nine flat elements map 1:1 onto the wire with no
//! transposition step at the adapter boundary.

/// Values within this epsilon of zero are clamped to EXACTLY `0` (CORE-4/CORE-5).
///
/// This is an `f64`-domain clamp inside the tint spec. "Before encoding" means
/// before producing the `Mat3`. Fixed-point quantisation lives in the adapter and
/// has no business in core.
pub const NEGLIGIBLE: f64 = 1e-9;

/// A 3x3 colour matrix, row-major.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mat3 {
    pub c: [f64; 9],
}

/// The colour space the coefficients of a `Mat3` are expressed in.
///
/// CORE-1: this travels with the matrix (see `core::engine::Frame`) so the same
/// `Mat3` can never be silently interpreted differently by two backends.
/// v0.1 always emits `LinearLight`: the Hyprland CTM protocol operates on linear RGB.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorDomain {
    LinearLight,
    GammaEncoded,
}

impl Mat3 {
    pub const IDENTITY: Mat3 = Mat3 {
        c: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    };

    /// A diagonal (band-)matrix — the shape the Kelvin and multipliers paths produce.
    pub fn diagonal(r: f64, g: f64, b: f64) -> Self {
        Mat3 {
            c: [r, 0.0, 0.0, 0.0, g, 0.0, 0.0, 0.0, b],
        }
    }

    /// The nine coefficients from a row-major `[[f64; 3]; 3]`, with NO transformation.
    ///
    /// This is the ONE bridge between the config-facing nested-array spelling and the
    /// wire-facing flat `[f64; 9]`, so a future full-matrix source (the `[tint] matrix`
    /// override) has a single, reviewable place to land. Plain data in, plain data out:
    /// no clamp, no normalisation, no protocol. Callers that need CORE-4's non-negativity
    /// apply [`clamp_non_negative`] themselves — [`crate::core::tint`] does, at the one
    /// production path to a `Mat3`.
    pub fn from_rows(rows: [[f64; 3]; 3]) -> Self {
        let c = std::array::from_fn(|i| rows[i / 3][i % 3]);
        Mat3 { c }
    }

    /// Every coefficient multiplied by the same scalar — elementwise, no other change.
    ///
    /// CORE-3's `intensity` is exactly this operation, and it is total: any `f64`,
    /// including a zero or an adversarial one, produces a plain `Mat3`. The result's
    /// representability (finite, non-negative) is the caller's contract, stated where
    /// the scalar comes from.
    pub fn scaled(&self, k: f64) -> Self {
        Mat3 {
            c: self.c.map(|c| c * k),
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Mat3::IDENTITY
    }

    /// `M(t) = a + t·(b − a)`, CORE-7's interpolation formula — evaluated in the
    /// algebraically-equivalent convex form `(1−t)·a + t·b`.
    ///
    /// The convex form is used deliberately, for two reasons:
    ///   1. ENDPOINT EXACTNESS. `a + 1.0·(b − a)` is NOT exactly `b` in `f64`
    ///      (1.0 + (0.7 − 1.0) == 0.6999999999999999). `(1−t)·a + t·b` returns
    ///      `a` bit-exactly at `t = 0` and `b` bit-exactly at `t = 1`, which is
    ///      what makes the `endpoints_are_exact` property test meaningful.
    ///   2. NON-NEGATIVITY BY CONSTRUCTION. If `a` and `b` are coefficient-wise
    ///      `>= 0` and `t ∈ [0,1]`, then both summands are `>= 0` and so is the
    ///      sum — for EVERY `t`, with no runtime clamp. The subtraction form can
    ///      produce a tiny negative from cancellation near zero.
    pub fn lerp(a: &Mat3, b: &Mat3, t: f64) -> Self {
        debug_assert!(
            t.is_finite(),
            "interpolation parameter must be finite, got {t}"
        );
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        // Index-free so the elementwise pairing cannot silently drift out of range: a
        // `for i in 0..9 { c[i] = .. a.c[i] .. }` loop is what `clippy::needless_range_loop`
        // rejects, and the fix it wants (`zip`) is the same pairing written honestly.
        let c = std::array::from_fn(|i| u * a.c[i] + t * b.c[i]);
        Mat3 { c }
    }

    /// The largest coefficient. Used by CORE-5's red-boost cap assertion.
    pub fn max_coefficient(&self) -> f64 {
        self.c.iter().copied().fold(f64::NEG_INFINITY, f64::max)
    }
}

/// CORE-4/CORE-5 — clamp a coefficient to the representable set: finite, `>= 0`,
/// with anything within `NEGLIGIBLE` of zero collapsed to EXACTLY `0`.
///
/// Quantisation is NOT this function's business. Hyprland rejects values outside
/// `[0, ∞)` and `-1e-9` must become `0` before send; that is an `f64`-domain
/// operation inside the tint spec.
pub fn clamp_non_negative(v: f64) -> f64 {
    // No `debug_assert!(v.is_finite())` here. Non-finite input IS the handling, and a
    // preceding assert would panic on the exact NaN and INFINITY inputs
    // `clamp_collapses_near_zero_and_rejects_non_finite` asserts map to `0.0` — and test
    // builds have `debug_assertions = true`, so the assert makes that test unpassable.
    //
    // The two rejection arms are ONE condition, written once. `clippy::if_same_then_else`
    // is right that the `else if` chain has two identical `0.0` blocks; splitting them was
    // never meaningful, and the disjunction is *exactly* equivalent including at NaN:
    //   * non-finite  -> first disjunct true  -> `0.0`   (matches the old first arm)
    //   * finite, < N -> second disjunct true  -> `0.0`   (matches the old second arm)
    //   * finite, >= N-> both false            -> `v`     (matches the old `else`)
    // Note `v < NEGLIGIBLE` alone is `false` for NaN, which is exactly why the
    // `!v.is_finite()` disjunct has to stay rather than being folded away.
    if !v.is_finite() || v < NEGLIGIBLE {
        0.0
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The `t` sweep, EXHAUSTIVELY. `proptest!` draws 256 of the 10,001 grid points
    /// (`RangeInclusive<u32>` is a uniform BinarySearch in `proptest-1.11.0`), so the
    /// proptest below is a *sampled* check and this is the one that makes "every t in
    /// [0,1]" literally true. 10,001 lerps x 9 coefficients — milliseconds.
    #[test]
    fn every_grid_point_is_non_negative() {
        let r_cases = [0.0, 0.25, 0.5, 0.7, 0.85, 1.0, 1.15];
        let g_cases = [0.0, 0.5, 1.0];
        let b_cases = [0.0, 0.12, 1.0];
        for &r in &r_cases {
            for &g in &g_cases {
                for &b in &b_cases {
                    let target = Mat3::diagonal(r, g, b);
                    for i in 0u32..=10_000 {
                        let t = f64::from(i) / 10_000.0;
                        let m = Mat3::lerp(&Mat3::IDENTITY, &target, t);
                        for (n, &co) in m.c.iter().enumerate() {
                            assert!(
                                co.is_finite(),
                                "diag({r},{g},{b}) coefficient {n} not finite at t={t}"
                            );
                            assert!(
                                co >= 0.0,
                                "diag({r},{g},{b}) coefficient {n} = {co} < 0 at t={t}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn identity_is_exact() {
        assert_eq!(
            Mat3::IDENTITY.c,
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
        );
        assert!(Mat3::IDENTITY.is_identity());
    }

    #[test]
    fn diagonal_puts_values_on_the_leading_diagonal_only() {
        let d = Mat3::diagonal(0.1, 0.2, 0.3);
        assert_eq!(d.c, [0.1, 0.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0, 0.3]);
    }

    /// `from_rows` is ROW-major, one coefficient per position, and it must not transpose
    /// or reorder: the nine positions are pinned against a matrix whose rows are all
    /// distinct, so a `rows[j][i]` slip cannot pass.
    #[test]
    fn from_rows_is_row_major_and_verbatim() {
        let rows = [[0.2126, 0.7152, 0.0722], [1.0, 2.0, 3.0], [4.0, 5.0, 6.0]];
        assert_eq!(
            Mat3::from_rows(rows).c,
            [0.2126, 0.7152, 0.0722, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
            "flat index i must be rows[i / 3][i % 3]"
        );
        assert_eq!(
            Mat3::from_rows(rows),
            Mat3::from_rows(rows),
            "a pure constructor is deterministic"
        );
        // The rounding-trip check: a diagonal written as rows is `diagonal(..)` exactly.
        assert_eq!(
            Mat3::from_rows([[0.1, 0.0, 0.0], [0.0, 0.2, 0.0], [0.0, 0.0, 0.3]]),
            Mat3::diagonal(0.1, 0.2, 0.3)
        );
    }

    /// `scaled` multiplies ALL NINE coefficients — off-diagonals included, which is where
    /// a diagonal-only implementation would silently leave them untouched.
    #[test]
    fn scaled_multiplies_every_coefficient_including_off_diagonals() {
        let m = Mat3::from_rows([[0.5, 0.25, 0.125], [1.0, 0.0, 2.0], [0.75, 0.5, 0.25]]);
        assert_eq!(
            m.scaled(0.5).c,
            [0.25, 0.125, 0.0625, 0.5, 0.0, 1.0, 0.375, 0.25, 0.125]
        );
        assert_eq!(m.scaled(1.0), m, "a unit scalar is the identity");
        assert_eq!(
            m.scaled(0.0),
            Mat3::from_rows([[0.0; 3]; 3]),
            "a zero scalar zeroes every position, off-diagonals included"
        );
    }

    /// Endpoint exactness — the property that makes `endpoints_are_exact` in
    /// `core::tint::proptests` a real assertion rather than an approximate one.
    #[test]
    fn lerp_endpoints_are_bit_exact() {
        let a = Mat3::diagonal(1.0, 0.83, 0.61);
        let b = Mat3::diagonal(0.7, 0.44, 0.12);
        assert_eq!(Mat3::lerp(&a, &b, 0.0), a);
        assert_eq!(Mat3::lerp(&a, &b, 1.0), b);
        // The subtraction form would FAIL this:
        //   assert_eq!(Mat3 { c: [1.0 + (0.7 - 1.0); 9] }, b);
    }

    #[test]
    fn clamp_collapses_near_zero_and_rejects_non_finite() {
        assert_eq!(clamp_non_negative(0.0), 0.0);
        assert_eq!(clamp_non_negative(-1e-9), 0.0);
        assert_eq!(clamp_non_negative(-1e-3), 0.0);
        assert_eq!(clamp_non_negative(1e-9), 1e-9); // exactly at the threshold: kept
        assert_eq!(clamp_non_negative(f64::NAN), 0.0);
        assert_eq!(clamp_non_negative(f64::INFINITY), 0.0);
        assert_eq!(clamp_non_negative(0.5), 0.5);
    }

    proptest! {
        /// CORE-4 / P-10 at the `Mat3` level: the convex-combination form makes
        /// non-negativity STRUCTURAL. This confirms a theorem rather than hunting
        /// for a bug, which is the correct role for it — and it confirms it over
        /// RANDOMISED coefficients, which the exhaustive sweep above does not.
        #[test]
        fn lerp_of_non_negative_matrices_is_never_negative(
            i in 0u32..=10_000,
            r in 0.0f64..=1.15, g in 0.0f64..=1.0, b in 0.0f64..=1.0,
        ) {
            let id = Mat3::IDENTITY;
            let target = Mat3::diagonal(r, g, b);
            let t = f64::from(i) / 10_000.0;      // the strategy's domain is [0, 1]; the 256 drawn cases are a sample, not a sweep
            let m = Mat3::lerp(&id, &target, t);
            for (n, &co) in m.c.iter().enumerate() {
                prop_assert!(co.is_finite(), "coefficient {n} not finite at t={t}");
                prop_assert!(co >= 0.0, "coefficient {n} = {co} < 0 at t={t}");
            }
        }
    }
}

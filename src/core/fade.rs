//! CORE-6..CORE-9 — the fade state machine, the curves, and anchor-based `t`.
//!
//! Three things a maintainer must NOT "fix" in this file. Each is a trap that has
//! already cost a plan an iteration:
//!
//! 1. **`t` is a PURE FUNCTION of `now`.** It is never accumulated from per-tick
//!    `dt`. That is not an optimisation, it is the whole of P-8: drift is
//!    *structurally* impossible rather than merely small, and the property is
//!    tested bit-for-bit by `core::engine`'s
//!    `p8_irregular_clock_matches_uniform_clock_exactly`.
//! 2. **The fade interpolates the MATRIX, never Kelvin.** Kelvin is a label on an
//!    endpoint (`TintSpec::matrix()` produced it); interpolating it would round-trip
//!    the colour model on every tick. CORE-7's "nine coefficients" is literal.
//! 3. **The duplicate-frame skip is load-bearing and its arithmetic is written out
//!    below.** CORE-7's literal wording is arithmetically impossible; the adopted
//!    meaning and the s24.8 numbers behind it are in the comment immediately below.
//!
//! Scope: this module is **pure**. No clock read, no I/O, no quantiser. It never
//! constructs a `TimerGeneration` and never knows what a timer is — time reaches it
//! as `DateTime<Utc>` values the caller already had.
//!
//! --8<-- RESEARCH §B.3, verbatim. It must stay verbatim: it is the record that
//! stops a future maintainer from "fixing" `poll`'s dedup.

// CORE-7, re-expressed: "no redundant encoded update is committed".
//
// Why per-coefficient byte-distinctness is impossible under wl fixed s24.8
// (24 integer bits, 8 fractional bits; LSB = 1/256 = 0.00390625):
// at 20 Hz a 10 s fade is 200 steps. For one coefficient to change code on EVERY
// one of 200 adjacent intervals the endpoint change must be >= 200/256 = 0.78125.
//
//   channel reduction   absolute delta   s24.8 units (delta * 256)   distinct codes / 200 steps
//   1.00 -> 0.85        0.15             38.4                        ~38
//   1.00 -> 0.70        0.30             76.8                        ~77
//
// Many adjacent matrices MUST be byte-identical after nearest rounding. Separately, for a diagonal tint
// the six off-diagonal coefficients are identically 0 on every frame, so a per-coefficient reading of
// CORE-7 is impossible at ANY duration. No analytically sound basis exists for the literal claim.
//
// Adopted meaning: the adapter encodes each frame at 20 Hz with its production encoder and SKIPS the
// commit when the encoded payload equals the last committed payload. That is correct regardless, because
// re-sending an identical CTM cannot change pixels. The 10 s minimum fade is retained as a smoothness
// mitigation that bounds visible stepping, not as a wire-level distinctness guarantee.
// --8<-- end RESEARCH §B.3
//
// NARRATOR: the last sentence above describes the floor AS IT WAS — 10 s. The floor
// is now 1 s (`MIN_FADE_SECS` in config.rs/engine.rs): a fade is a transitionary
// effect meant to last a couple of seconds, so the only thing the floor still
// rejects is 0 (no ramp at all). The §B.3 arithmetic above is unchanged and still
// the reason the literal "every frame byte-distinct" reading is impossible.

use chrono::{DateTime, Duration, TimeDelta, Utc};

use crate::core::CurveKind;
use crate::core::mat3::Mat3;

/// Where the fade machine is. **Derived, never stored** — a stored state field is a
/// second source of truth that can disagree with `(anchor, to, progress_at)` the
/// moment one of them is written and the other is not.
///
/// `Idle` = tint off (`t = 0`), `Night` = tint on (`t = 1`). `FadingIn` / `FadingOut`
/// mean a fade is in flight toward a non-identity / identity endpoint respectively.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FadeState {
    Idle,
    FadingIn,
    Night,
    FadingOut,
}

impl FadeState {
    /// The wire spelling — the value of `Status()`'s ninth key, `fade`.
    ///
    /// 🔴 **THE FOUR STRINGS ARE A CONTRACT, NOT A DEBUG RENDERING.** A consumer (the Noctalia
    /// plugin, any UI) reads this word to tell "the screen is cooling right now" from "the screen
    /// rests warm", so the spellings travel over D-Bus and out through `status --json`; a consumer
    /// that recognised `FadingIn` the `Debug` way would break on a version that renamed a variant.
    /// They are mapped here, next to the enum, exactly as [`crate::core::engine::Override::as_str`]
    /// maps the `override` key — one spelling table, one place to change it, and the D-Bus layer
    /// (`control::dbus_iface::status`) plus its tests both read it from here.
    ///
    /// `FadingIn`/`FadingOut` describe the DIRECTION of an in-flight leg: toward the tint / toward
    /// the identity respectively. `Night` is "arrived at the tint, at rest", `Idle` is "at rest at
    /// the identity".
    pub fn as_str(self) -> &'static str {
        match self {
            FadeState::Idle => "idle",
            FadeState::FadingIn => "fading-in",
            FadeState::Night => "night",
            FadeState::FadingOut => "fading-out",
        }
    }
}

/// CORE-8: the two shipped curves. `Eq` is derived so config plumbing and `Notice`
/// payloads can derive `Eq` without a second manual impl.
///
/// `apply` is total: it clamps `t` into `[0, 1]` first. `Mat3::lerp` clamps as well,
/// so this is defence in depth — but it also makes `apply` itself safe to call
/// directly, which is what `curve_apply` asserts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    Linear,
    Smoothstep,
}

impl Curve {
    /// CORE-8's exact shapes. `Linear` is the identity on `t`; `Smoothstep` is
    /// `3t² − 2t³`, which is monotone non-decreasing on `[0, 1]` with zero first
    /// derivative at both ends — the reason it is the default for a visible fade.
    pub fn apply(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Curve::Linear => t,
            Curve::Smoothstep => t * t * (3.0 - 2.0 * t),
        }
    }
}

impl From<CurveKind> for Curve {
    /// `FadeConfig.curve` is 01-01's plain data; this is the only seam between the
    /// config-facing name and the evaluator. Keeping it here (rather than in the
    /// frozen `src/core/mod.rs`) is what lets CORE-8 be selected from config.
    fn from(kind: CurveKind) -> Self {
        match kind {
            CurveKind::Linear => Curve::Linear,
            CurveKind::Smoothstep => Curve::Smoothstep,
        }
    }
}

/// `FadeConfig` is frozen plain data in `src/core/mod.rs`, so its one accessor is
/// defined HERE rather than there. `pub(crate)` is enough and is the right width:
/// nothing outside the crate needs a `FadeConfig` duration.
///
/// This creates no new type and no new name: `FadeConfig` stays the single struct
/// defined once in `src/core/mod.rs`, and `core::fade::FadeConfig` does **not**
/// exist — a fully-qualified `impl` path is an inherent impl on the core type, not a
/// module-local type.
///
/// `TimeDelta` is used rather than `Duration` deliberately: they are the same type
/// (`chrono::TimeDelta` is `Duration`'s own alias name), and using the same spelling
/// here as the tests below keeps the two from diverging into what looks like two
/// clocks. `Duration::seconds` takes an `i64`, hence the checked conversion —
/// `self.duration_secs as i64` trips clippy's checked-conversion lint under
/// `-D warnings`.
impl crate::core::FadeConfig {
    /// 🔴 **THE ONE DIRECTION DECISION POINT.** `warm = true` is a fade moving
    /// TOWARD the tint target; `warm = false` is a fade moving toward the identity.
    /// Each direction reads its own optional override and falls back to
    /// [`crate::core::FadeConfig::duration_secs`], so absence means "same as the
    /// base" at the READ rather than a second default baked into the parse layer.
    ///
    /// Every `Fade::begin` / `Fade::retarget` call site that takes its duration from
    /// configuration goes through this method — the engine's three transition sites
    /// and the daemon's startup-shadow seed — so the two directions cannot be
    /// resolved by two different spellings of the same rule.
    pub(crate) fn duration_for(&self, warm: bool) -> Duration {
        let secs = if warm { self.warm_secs } else { self.cool_secs }.unwrap_or(self.duration_secs);
        TimeDelta::seconds(i64::from(secs))
    }
}

/// The fade machine.
///
/// `anchor` is the instant the CURRENT leg began. `from` is the matrix **AT THE
/// ANCHOR** — never identity, never the previous endpoint, and for a retarget (CORE-9)
/// never anything but the interpolated matrix at that instant.
#[derive(Clone, Debug)]
pub struct Fade {
    from: Mat3,
    to: Mat3,
    anchor: Option<DateTime<Utc>>,
    duration: Duration,
    curve: Curve,
    /// The last matrix actually handed to `Output.frame`. CORE-7 (re-expressed):
    /// a poll that reproduces this bit-identically produces `None`, so the adapter
    /// is never handed a redundant update.
    last_emitted: Option<Mat3>,
}

impl Fade {
    /// At rest, at the bottom of the ramp: no anchor, identity target, zero
    /// duration. `resting_t()` is therefore `0.0` and `state()` is `Idle`.
    pub fn idle() -> Self {
        Fade {
            from: Mat3::IDENTITY,
            to: Mat3::IDENTITY,
            anchor: None,
            duration: Duration::zero(),
            curve: Curve::Linear,
            last_emitted: None,
        }
    }

    /// The `t` this machine rests at when there is no anchor: `0.0` when the target
    /// is identity (tint off), `1.0` otherwise (tint on).
    pub fn resting_t(&self) -> f64 {
        if self.to.is_identity() { 0.0 } else { 1.0 }
    }

    /// **P-8 RETIREMENT.** `t` is a pure function of `now`.
    ///
    /// The claim being retired is *"per-tick `dt` is never integrated"*. It is
    /// stronger than "drift is small": `t` depends only on `(now − anchor, duration)`
    /// and on nothing else — not on how many samples arrived, not on their order, not
    /// on any accumulated remainder. Accumulated drift is therefore **structurally
    /// impossible**, and no amount of irregular, duplicated or reordered delivery can
    /// move the answer by one ulp. `core::engine`'s P-8 test proves this bit-for-bit.
    pub fn progress_at(&self, now: DateTime<Utc>) -> f64 {
        let Some(anchor) = self.anchor else {
            return self.resting_t();
        };
        let elapsed = (now - anchor).num_milliseconds().max(0) as f64 / 1000.0;
        let d = self.duration.as_seconds_f64();
        if d <= 0.0 {
            return 1.0;
        }
        (elapsed / d).clamp(0.0, 1.0)
    }

    /// The INTERPOLATED progress: `progress_at` with CORE-8's curve applied.
    ///
    /// This is the single definition of "how far along the ramp are we", and it is
    /// what `matrix_at` interpolates with and what `Frame.progress` reports. Keeping
    /// it in one place is what stops the matrix and the reported progress from
    /// silently describing two different curves.
    pub fn progress(&self, now: DateTime<Utc>) -> f64 {
        self.curve.apply(self.progress_at(now))
    }

    /// CORE-7's interpolation: the nine coefficients, never Kelvin.
    /// `t = 0` is exactly `from` and `t = 1` is exactly `to`, because `Mat3::lerp`
    /// is endpoint-exact in its convex form.
    pub fn matrix_at(&self, now: DateTime<Utc>) -> Mat3 {
        Mat3::lerp(&self.from, &self.to, self.progress(now))
    }

    /// Which of CORE-6's four states the machine is in at `now`.
    ///
    /// ⚠️ **DEVIATION from `01-03-PLAN.md` Task 1**, which specifies
    /// `pub fn state(&self) -> FadeState` with the derivation *"no anchor ⇒ `Idle` if
    /// `resting_t() == 0.0` else `Night`; anchor present ⇒ `FadingOut` if
    /// `to.is_identity()` else `FadingIn`"*. **That derivation cannot produce
    /// `Night`.** With an anchor present it always returns `FadingIn` for a
    /// non-identity target, including after the fade has completed — so CORE-6's
    /// documented cycle `Idle → FadingIn → Night → FadingOut → Idle` would have a
    /// hole in the middle, and this plan's OWN test
    /// `fade_reaches_night_exactly_at_anchor_plus_duration` (Task 3) asserts
    /// `snapshot().fade == FadeState::Night` at `progress == 1.0`. The two plan steps
    /// contradict each other; this one satisfies both.
    ///
    /// Distinguishing "in flight" from "arrived" needs the clock value, so `now` is a
    /// parameter. That is the same `now` every other method takes — no new state, and
    /// still nothing stored that could drift.
    pub fn state(&self, now: DateTime<Utc>) -> FadeState {
        if self.anchor.is_none() {
            return if self.to.is_identity() {
                FadeState::Idle
            } else {
                FadeState::Night
            };
        }
        // An anchor IS present, so the machine is mid-ramp or has just arrived. Which
        // of the two depends on `progress_at`, which re-derives from that anchor.
        let heading_on = !self.to.is_identity();
        let arrived = self.progress_at(now) >= 1.0;
        match (heading_on, arrived) {
            (true, true) => FadeState::Night,
            (true, false) => FadeState::FadingIn,
            (false, true) => FadeState::Idle,
            (false, false) => FadeState::FadingOut,
        }
    }

    /// Select the curve (CORE-8).
    ///
    /// ⚠️ **DEVIATION — this method does not exist in `01-03-PLAN.md`**, and it has
    /// to. The plan's `Fade` carries a `curve` field, but its only constructor
    /// (`idle`) sets `Curve::Linear` and **no** plan-specified call site ever writes
    /// it again: `begin`/`retarget` take `(target, now, duration)` and nothing else.
    /// So CORE-8 would have been dead code on the production path — `smoothstep` from
    /// config would have been silently evaluated as `linear`, and `Snapshot.curve`
    /// would have reported `Smoothstep` while `Fade` computed `Linear`.
    ///
    /// `Engine::new` calls this once, and
    /// `core::engine`'s `engine_honours_the_configured_curve` asserts the difference
    /// is observable, so the wiring cannot silently rot again.
    pub fn set_curve(&mut self, curve: Curve) {
        self.curve = curve;
    }

    /// Start a fade **AT** the transition instant — not pre-timed.
    ///
    /// STATE.md [G-5]: a manual `on`/`off` is the fade *start*, not the midpoint.
    /// The caller observes the transition instant and hands it in; core does not
    /// pre-compute a midpoint or a duration/2 offset.
    pub fn begin(&mut self, target: Mat3, now: DateTime<Utc>, duration: Duration) {
        self.retarget(target, now, duration);
    }

    /// CORE-9: re-entrant retarget. `from` is the CURRENT INTERPOLATED MATRIX, so a
    /// second rapid toggle reverses smoothly from wherever `t` happens to be. Never a
    /// jump, never a queued sequence.
    pub fn retarget(&mut self, to: Mat3, now: DateTime<Utc>, duration: Duration) {
        // CORE-9: `from` is the CURRENT INTERPOLATED MATRIX, so a second rapid
        // toggle reverses smoothly from wherever `t` happens to be. Never a jump,
        // never a queued sequence.
        self.from = self.matrix_at(now);
        self.to = to;
        self.anchor = Some(now);
        self.duration = duration;
        self.last_emitted = None; // a new target invalidates the dedup baseline
    }

    /// The matrix the current leg is heading toward (or resting at) — the `to`
    /// endpoint of the ramp.
    ///
    /// 🔴 **WHY THIS READ EXISTS, AND WHY A CALLER MUST USE IT INSTEAD OF CALLING
    /// [`Fade::retarget`] UNCONDITIONALLY.** Retargeting to the SAME target is NOT a
    /// clean no-op, and the difference is observable:
    ///
    ///   * `from` is re-seeded from the current interpolated matrix — which equals
    ///     the target, so the matrix is stable — but
    ///   * `anchor` becomes `Some(now)`, so [`Fade::state`] reports `FadingIn` (or
    ///     `FadingOut`) for the whole duration instead of resting at `Night`
    ///     (`Idle`), and `progress` restarts at `0.0` from a fade with nowhere to
    ///     go;
    ///   * `last_emitted` is cleared, so the next poll — and every tick until the
    ///     duration elapses — emits a frame that repeats the already-applied
    ///     matrix, which CORE-7's dedup exists to suppress.
    ///
    /// `Engine::handle`'s `LocationAccepted`, `TransitionTimerFired` and
    /// `OverrideChanged` arms are the callers: a recompute can flip the phase, a
    /// scheduled boundary can arrive at a target the screen already holds, and a
    /// user's `off`/`toggle` can ask for the state the machine is already in — and
    /// in every one of those the fade must be re-aimed only when the intended
    /// target actually changed. The comparison needs the endpoint, and this machine
    /// is the single owner of it.
    pub fn target(&self) -> Mat3 {
        self.to
    }

    /// CORE-13's primitive (01-05 drives it): abandon any in-flight fade and be at
    /// one end or the other, immediately.
    ///
    /// Clearing the anchor is what makes this a *snap* rather than a very fast fade,
    /// and setting `from = to` alongside it is what keeps `matrix_at` agreeing with
    /// `resting_t()`: with no anchor, `progress_at` returns `resting_t()`, so if
    /// `from` were left at the old anchor's matrix the fade would report "resting at
    /// `t = 0`" while evaluating to the *previous* anchor's colour.
    pub fn snap_to(&mut self, night: bool, target: Mat3) {
        let settled = if night { target } else { Mat3::IDENTITY };
        self.from = settled;
        self.to = settled;
        self.anchor = None;
        self.duration = Duration::zero();
        self.last_emitted = None;
    }

    /// CORE-7's in-core half. `None` means "hand the adapter nothing".
    ///
    /// **What this does.** A poll that reproduces `last_emitted` bit-identically
    /// returns `None`, so `Output.frame` is `None` and the adapter cannot be handed a
    /// redundant update at all. `retarget`/`snap_to` clear the baseline, so a genuinely
    /// new matrix is never suppressed.
    ///
    /// **What this does NOT do, stated plainly.** In `f64` a 10 s fade at 50 ms gives
    /// 201 distinct `t` values, so this dedup *rarely fires on its own* — it fires on
    /// duplicate observations, on sub-resolution repolls, and whenever the rounded
    /// curve collapses two instants onto one matrix. The duplicate suppression that
    /// CORE-7 is really about happens at the **encoder** in Phase 2, where s24.8
    /// rounding makes adjacent frames byte-identical (see the s24.8 block at the top of
    /// this file). This in-core suppression exists so the adapter is structurally
    /// incapable of being given a redundant frame; it is NOT a claim that the
    /// quantised property holds here, and it is not tested as one.
    pub fn poll(&mut self, now: DateTime<Utc>) -> Option<crate::core::engine::Frame> {
        // At rest there is no ramp, so there is nothing to publish. `?` is the guard:
        // no anchor -> early `None`. (`clippy::question_mark` rewrote the plan's
        // `if self.anchor.is_none() { return None; }` into this; the meaning is
        // identical and it is the idiomatic spelling.)
        self.anchor.as_ref()?;
        let matrix = self.matrix_at(now);
        if self.last_emitted == Some(matrix) {
            return None;
        } // redundant update: suppressed
        self.last_emitted = Some(matrix);
        Some(crate::core::engine::Frame {
            matrix,
            domain: crate::core::mat3::ColorDomain::LinearLight,
            progress: self.progress(now),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// 2025-01-01T00:00:00Z. The same epoch the engine's integration tests use, so
    /// a failure in either module can be read against the same timeline.
    const BASE: i64 = 1_735_689_600;

    fn base() -> DateTime<Utc> {
        DateTime::from_timestamp(BASE, 0).expect("2025-01-01T00:00:00Z is representable")
    }

    fn night() -> Mat3 {
        Mat3::diagonal(0.7, 0.44, 0.12)
    }
    fn deeper() -> Mat3 {
        Mat3::diagonal(0.3, 0.2, 0.1)
    }

    fn ten() -> Duration {
        Duration::seconds(10)
    }

    /// The largest absolute per-coefficient change between two matrices. Used to
    /// assert CONTINUITY of a trajectory, which is the observable content of
    /// CORE-9's "never a jump".
    fn max_abs_delta(a: Mat3, b: Mat3) -> f64 {
        a.c.iter()
            .zip(b.c.iter())
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f64::max)
    }

    // ---------------------------------------------------------- wire spellings --

    /// 🔴 **THE NINTH STATUS KEY'S VALUES, SPELLED EXACTLY ONCE.**
    ///
    /// `Status()`'s `fade` key publishes these four words over D-Bus and through
    /// `meredian status --json`, so a consumer (the Noctalia plugin, any UI) can show honest
    /// warming/cooling direction. The spelling IS the contract: `"fading-in"` with a hyphen and
    /// `"night"` (not `"warm"`) are what a client is told, and a rename is an interface change.
    /// The `assert_eq!`s are written out variant-by-variant rather than derived from `Debug`,
    /// because `Debug` is *allowed* to change and this is not.
    ///
    /// The four are also asserted DISTINCT — a `match` that folded two states onto one word would
    /// pass a per-variant equality against a table that had been changed to match, but it cannot
    /// pass this.
    #[test]
    fn fade_state_wire_spellings_are_pinned_and_distinct() {
        assert_eq!(FadeState::Idle.as_str(), "idle");
        assert_eq!(FadeState::FadingIn.as_str(), "fading-in");
        assert_eq!(FadeState::Night.as_str(), "night");
        assert_eq!(FadeState::FadingOut.as_str(), "fading-out");

        let words = [
            FadeState::Idle.as_str(),
            FadeState::FadingIn.as_str(),
            FadeState::Night.as_str(),
            FadeState::FadingOut.as_str(),
        ];
        let unique: std::collections::BTreeSet<&str> = words.iter().copied().collect();
        assert_eq!(
            unique.len(),
            4,
            "four states must publish four DISTINCT words; got {words:?}"
        );
    }

    // ---------------------------------------------------------------- curves --

    #[test]
    fn curve_apply() {
        // Linear is the identity on t.
        for i in 0..=10_000u32 {
            let t = f64::from(i) / 10_000.0;
            assert_eq!(
                Curve::Linear.apply(t),
                t,
                "Linear must be the identity at t={t}"
            );
        }

        // Smoothstep's three pinned points.
        assert_eq!(Curve::Smoothstep.apply(0.0), 0.0);
        assert_eq!(Curve::Smoothstep.apply(0.5), 0.5);
        assert_eq!(Curve::Smoothstep.apply(1.0), 1.0);

        // Monotonically non-decreasing over the WHOLE grid — an explicit loop, not a
        // `proptest!` sample. `smoothstep` decreases outside [0,1] if unclamped, which
        // is why the monotonicity claim is scoped to the clamped domain.
        let mut prev = Curve::Smoothstep.apply(0.0);
        for i in 1..=10_000u32 {
            let t = f64::from(i) / 10_000.0;
            let cur = Curve::Smoothstep.apply(t);
            assert!(cur >= prev, "Smoothstep decreased at t={t}: {cur} < {prev}");
            prev = cur;
        }

        // Both clamp t outside [0,1] — `apply` is total over the finite reals.
        for c in [Curve::Linear, Curve::Smoothstep] {
            assert_eq!(c.apply(-0.5), 0.0, "{c:?} must clamp below 0");
            assert_eq!(c.apply(1.5), 1.0, "{c:?} must clamp above 1");
            assert_eq!(c.apply(f64::NEG_INFINITY), 0.0, "{c:?} must clamp -inf");
            assert_eq!(c.apply(f64::INFINITY), 1.0, "{c:?} must clamp +inf");
        }
        // `f64::clamp` returns `self` when it is NaN (both comparisons are false), so
        // `apply(NaN) == NaN` for BOTH curves. That is pinned here deliberately,
        // because it looks like a bug until you know Rust's `clamp` semantics.
        //
        // It is also UNREACHABLE from the ramp, which is the part that matters:
        // `progress_at` returns either an early `1.0` (when `duration <= 0`) or
        // `(elapsed / d).clamp(0.0, 1.0)` over two finite values with `d > 0`, which
        // cannot be NaN. So the one place a NaN could do real damage —
        // `Mat3::lerp`, which carries a `debug_assert!` on a finite `t` and would
        // PANIC in a test build — is structurally unreachable. The invariant is not
        // left to chance: `progress_at` is what guarantees it, and the exhaustive
        // matrix sweeps in `core::mat3` are what consume it.
        assert!(Curve::Linear.apply(f64::NAN).is_nan());
        assert!(Curve::Smoothstep.apply(f64::NAN).is_nan());

        // The config seam: `CurveKind` is the config-facing name for the evaluator.
        assert_eq!(Curve::from(CurveKind::Linear), Curve::Linear);
        assert_eq!(Curve::from(CurveKind::Smoothstep), Curve::Smoothstep);
    }

    // ------------------------------------------------------------- progress --

    /// P-8 at the unit level: `progress_at` is unchanged by repetition, by
    /// out-of-order calls, and by interleaved calls at other instants. Nothing it
    /// reads is mutated by reading it.
    #[test]
    fn progress_at_is_a_pure_function_of_now() {
        let b = base();
        let mut fade = Fade::idle();
        fade.begin(night(), b, ten());

        let probe = b + TimeDelta::seconds(3);
        let first = fade.progress_at(probe);
        assert!(
            (first - 0.3).abs() < 1e-12,
            "3 s into a 10 s fade is t=0.3, got {first}"
        );

        // Same instant again.
        assert_eq!(fade.progress_at(probe), first);
        // And again, after an out-of-order call in between.
        let _ = fade.progress_at(b + TimeDelta::milliseconds(9_999));
        let _ = fade.progress_at(b + TimeDelta::milliseconds(17));
        assert_eq!(fade.progress_at(probe), first);
        // Different instant, asked twice in the opposite order.
        let later = b + TimeDelta::seconds(7);
        let later_t = fade.progress_at(later);
        assert_eq!(fade.progress_at(later), later_t);
        assert!(
            later_t > first,
            "a later instant must be further along: {later_t} vs {first}"
        );
    }

    #[test]
    fn progress_clamps_at_both_ends() {
        let b = base();
        let mut fade = Fade::idle();
        fade.begin(night(), b, ten());

        // Before the anchor: exactly 0.0 (a `max(0)` on the elapsed span).
        assert_eq!(fade.progress_at(b - TimeDelta::seconds(30)), 0.0);
        assert_eq!(fade.progress_at(b), 0.0);
        // At and after the deadline: exactly 1.0 (a `clamp(.., 1.0)`).
        assert_eq!(fade.progress_at(b + ten()), 1.0);
        assert_eq!(fade.progress_at(b + TimeDelta::seconds(10_000)), 1.0);

        // A zero duration is "already arrived", never a divide-by-zero.
        let mut instant = Fade::idle();
        instant.begin(night(), b, Duration::zero());
        assert_eq!(instant.progress_at(b), 1.0);
        assert_eq!(instant.progress_at(b + TimeDelta::milliseconds(1)), 1.0);
        assert_eq!(
            instant.matrix_at(b),
            night(),
            "a zero-duration fade is at its target"
        );
    }

    // -------------------------------------------------------------- CORE-9 --

    /// A retarget resumes from the CURRENT interpolated matrix. The instrument is
    /// `assert_eq!` on the whole `Mat3`, not a tolerance: `Mat3::lerp` is
    /// endpoint-exact in its convex form, so at the retarget instant `t = 0` and
    /// `lerp` provably returns the `from` operand bit-for-bit.
    #[test]
    fn retarget_resumes_from_the_current_matrix() {
        let b = base();
        let mut fade = Fade::idle();
        fade.begin(night(), b, ten());

        let mid = b + TimeDelta::seconds(4); // t = 0.4
        let before = fade.matrix_at(mid);
        assert_ne!(
            before,
            Mat3::IDENTITY,
            "sanity: the fade has actually moved"
        );

        fade.retarget(deeper(), mid, ten());

        assert_eq!(
            fade.matrix_at(mid),
            before,
            "CORE-9: retargeting must not move the matrix at the retarget instant"
        );
        // ...and the new leg still terminates exactly on its own target.
        assert_eq!(fade.matrix_at(mid + ten()), deeper());
    }

    /// Two rapid toggles are a retarget, not a queue: the second toggle REPLACES the
    /// first, the trajectory stays continuous, and the terminal matrix is the
    /// original target. The number of samples consumed changes nothing.
    #[test]
    fn two_rapid_toggles_are_a_retarget_not_a_queue() {
        let b = base();
        let mid = b + TimeDelta::seconds(3); // t = 0.3 of the way to `night()`

        // (1) Dense: on -> off -> on again, with a poll every 50 ms afterwards.
        let mut dense = Fade::idle();
        dense.begin(night(), b, ten());
        dense.retarget(Mat3::IDENTITY, mid, ten());
        let at_toggle = dense.matrix_at(mid);
        dense.retarget(night(), mid, ten()); // the "off" is replaced, not queued behind

        assert_eq!(
            dense.matrix_at(mid),
            at_toggle,
            "the second toggle must not jump"
        );
        assert_eq!(
            dense.state(mid),
            FadeState::FadingIn,
            "a retarget toward a non-identity target is a fade IN, whatever came before"
        );

        let mut prev = at_toggle;
        for step in 1..=200u32 {
            let now = mid + TimeDelta::milliseconds(i64::from(step) * 50);
            let m = dense.matrix_at(now);
            // The whole leg spans 0.7 of a diagonal over 200 steps, so no single
            // 50 ms step may move any coefficient by more than ~0.0035. 0.01 is a
            // wide bound that a real jump would still blow through by orders of
            // magnitude.
            assert!(
                max_abs_delta(m, prev) <= 0.01,
                "discontinuity at step {step}: {m:?} vs {prev:?} (delta {})",
                max_abs_delta(m, prev)
            );
            prev = m;
        }
        assert_eq!(
            dense.matrix_at(mid + ten()),
            night(),
            "terminal is the ORIGINAL target - the queued 'off' was replaced, not deferred"
        );
        assert_eq!(dense.state(mid + ten()), FadeState::Night);

        // (2) Sparse: identical toggles, but exactly ONE poll, at the very end.
        // If the sample count could reach the outcome, these two would diverge.
        let mut sparse = Fade::idle();
        sparse.begin(night(), b, ten());
        sparse.retarget(Mat3::IDENTITY, mid, ten());
        sparse.retarget(night(), mid, ten());
        assert!(
            sparse.poll(mid + ten()).is_some(),
            "the terminal poll emits a frame"
        );
        assert_eq!(sparse.matrix_at(mid + ten()), dense.matrix_at(mid + ten()));
    }

    // ------------------------------------------------------------- resting --

    #[test]
    fn idle_and_night_rest_t() {
        let b = base();
        let idle = Fade::idle();
        assert_eq!(idle.resting_t(), 0.0);
        assert_eq!(idle.state(b), FadeState::Idle);
        assert_eq!(idle.matrix_at(b), Mat3::IDENTITY);
        assert_eq!(idle.progress_at(b + TimeDelta::seconds(500)), 0.0);

        let mut on = Fade::idle();
        on.snap_to(true, night());
        assert_eq!(on.resting_t(), 1.0);
        assert_eq!(on.state(b), FadeState::Night);
        assert_eq!(on.matrix_at(b), night(), "a snapped fade IS its target");
        assert_eq!(on.progress_at(b), 1.0);

        let mut off = Fade::idle();
        off.snap_to(false, night());
        assert_eq!(off.resting_t(), 0.0);
        assert_eq!(off.state(b), FadeState::Idle);
        assert_eq!(
            off.matrix_at(b),
            Mat3::IDENTITY,
            "snapping OFF must land on identity, not on the matrix we came from"
        );

        // `snap_to` abandons an in-flight fade rather than finishing it.
        let mut interrupted = Fade::idle();
        interrupted.begin(night(), b, ten());
        assert_eq!(
            interrupted.state(b + TimeDelta::seconds(1)),
            FadeState::FadingIn
        );
        interrupted.snap_to(false, night());
        assert_eq!(
            interrupted.state(b + TimeDelta::seconds(1)),
            FadeState::Idle
        );
        assert_eq!(
            interrupted.matrix_at(b + TimeDelta::seconds(1)),
            Mat3::IDENTITY
        );
    }

    // ------------------------------------------- CORE-7's in-core half: dedup --

    /// `poll` must emit ONE frame per distinct matrix, not one per call. Arming a
    /// fade and polling the SAME instant twice is the only way to reach the
    /// `last_emitted` comparison with no clock movement at all - `matrix_at(t)` is a
    /// pure function of `t`, so the second poll provably reproduces the first.
    #[test]
    fn polling_the_same_instant_twice_emits_one_frame() {
        let base = DateTime::from_timestamp(1_735_689_600, 0).expect("epoch is representable");
        let target = Mat3::diagonal(0.7, 0.44, 0.12);
        let mut fade = Fade::idle();
        fade.begin(target, base, Duration::seconds(10));

        let t = base + TimeDelta::milliseconds(500);
        assert!(
            fade.poll(t).is_some(),
            "first poll at a fresh instant emits a frame"
        );
        assert!(
            fade.poll(t).is_none(),
            "the SAME instant must be suppressed as redundant"
        );
        assert!(
            fade.poll(t + TimeDelta::milliseconds(1)).is_some(),
            "one millisecond later the matrix differs, so a frame must be emitted again"
        );
    }

    /// The other direction: a retarget must RESET the dedup baseline, or a target
    /// change back to a previously-emitted matrix would be silently dropped and the
    /// fade would stall for a tick.
    #[test]
    fn retarget_resets_the_dedup_baseline() {
        let base = DateTime::from_timestamp(1_735_689_600, 0).expect("epoch is representable");
        let a = Mat3::diagonal(0.7, 0.44, 0.12);
        let b = Mat3::diagonal(0.3, 0.2, 0.1);
        let mut fade = Fade::idle();
        fade.begin(a, base, Duration::seconds(10));

        let t = base + TimeDelta::milliseconds(500);
        assert!(fade.poll(t).is_some(), "armed fade emits a frame");
        assert!(fade.poll(t).is_none(), "and suppresses the repeat");

        fade.retarget(b, t, Duration::seconds(10));
        assert!(
            fade.poll(t).is_some(),
            "a new target must clear last_emitted; a suppressed frame here would stall the fade"
        );
    }

    /// The dedup also has to survive `poll` being the ONLY thing that observes time:
    /// a real 20 Hz stream with a duplicate injected mid-run must emit exactly one
    /// frame per distinct instant. `BTreeMap` keyed on the source instant is used so
    /// a suppressed duplicate leaves no trace and the count is exact.
    #[test]
    fn a_duplicate_in_a_uniform_stream_emits_exactly_one_frame() {
        let b = base();
        let mut fade = Fade::idle();
        fade.begin(night(), b, ten());

        let mut emitted: BTreeMap<i64, Mat3> = BTreeMap::new();
        let mut suppressed = 0usize;
        for step in 0..=200u32 {
            let now = b + TimeDelta::milliseconds(i64::from(step) * 50);
            // Each instant is delivered TWICE, as a late timer would deliver it.
            for _ in 0..2 {
                match fade.poll(now) {
                    Some(frame) => {
                        assert!(
                            emitted
                                .insert(now.timestamp_millis(), frame.matrix)
                                .is_none(),
                            "two frames for one instant at {now}"
                        );
                    }
                    None => suppressed += 1,
                }
            }
        }
        assert_eq!(
            emitted.len(),
            201,
            "one frame per distinct 50 ms instant over 10 s"
        );
        assert_eq!(
            suppressed, 201,
            "the duplicate delivery of every instant is suppressed"
        );
        // And the emitted matrices are exactly the pure-function answers.
        // `from_timestamp_millis`, NOT `from_timestamp(*millis, 0)` — the key is in
        // milliseconds and `from_timestamp` takes SECONDS, which silently yields an
        // instant ~54000 years in the future where every matrix is the target.
        for (millis, matrix) in &emitted {
            let now = DateTime::from_timestamp_millis(*millis)
                .expect("key round-trips back to an instant");
            assert_eq!(
                *matrix,
                fade.matrix_at(now),
                "poll disagreed with matrix_at at utc+{millis}ms"
            );
        }
    }
}

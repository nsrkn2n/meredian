//! The single public behavioural boundary of the core.
//!
//! Everything the outside world observes is a value core **produces**; everything
//! the outside world tells core arrives as **data**. There is exactly one
//! state-transition entry point — [`Engine::handle`] — and it is the only way to
//! change anything. `new` builds an inert machine; `snapshot` observes it.
//!
//! The adapter on the far side is a thin interpreter and nothing more:
//!
//! ```text
//! reconcile_transition_timer(output.transition_timer);
//! if let Some(frame) = output.frame { wayland_backend.present(frame) }
//! for n in output.notices { log(n) }
//! ```
//!
//! Adding calloop, D-Bus, Wayland, logging, or changing the tick rate must never
//! require a core change. **That is the acceptance test for this seam.**
//!
//! ## Why `transition_timer` is a singleton field and not an effect list
//!
//! An effect list (`Vec<Effect>` of `ArmTimer` commands) would leave "exactly one
//! timer" as an adapter *convention*, and two `ArmTimer` entries could be misread
//! as append; a singleton field makes the invariant true **by construction**, and
//! it avoids scattering the "who cancels the old timer / who decides snap-vs-continue"
//! policy across `Schedule`, `Fade`, and the adapter.
//!
//! ## Why there is no clock here
//!
//! Time arrives inside every `Input` variant as a `TimeSample` value. Core never
//! calls `now()`, never holds a `trait Clock`, and never starts a thread. A
//! direct clock read in this directory is a **correctness bug**, not a layering
//! smell — see `01-CONTEXT.md`'s boundary-gate extension.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Utc};

use crate::core::fade::{Curve, Fade, FadeState};
use crate::core::localtime::DstResolutionPolicy;
use crate::core::mat3::{ColorDomain, Mat3};
use crate::core::solar::Location;
use crate::core::tint::TintSpec;
use crate::core::CoreConfig;

// ---------------------------------------------------------------------------
// Time as data
// ---------------------------------------------------------------------------

/// Local time as SAMPLED BY THE OUTER LAYER. Core never reads a clock.
///
/// Three timelines, deliberately separated: `utc_now` is the civil timeline that
/// solar instants and the schedule live on; `offset` is what the local wall clock
/// looked like at that instant; `monotonic_elapsed` is the outer's `Instant` delta,
/// which exists so CORE-13's skew detector can tell a suspend/resume gap from
/// ordinary timer jitter. `None` on the very first sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeSample {
    /// civil timeline: solar instants, local date, phase
    pub utc_now: DateTime<Utc>,
    /// local UTC offset, sampled by the outer layer
    pub offset: FixedOffset,
    /// from std::time::Instant, OUTER layer only. `None` on the very first sample.
    pub monotonic_elapsed: Option<Duration>,
}

// ---------------------------------------------------------------------------
// The one timer
// ---------------------------------------------------------------------------

/// Bumped every time the transition deadline moves. A callback carrying a stale
/// generation is silently ignored, so a late/stale timer can never corrupt state.
///
/// **Plan 01-05 owns the counter.** `Schedule::arm` is the ONLY place a generation
/// is ever incremented, and `Engine` merely mirrors it (see
/// `Engine::drain_schedule_notices`) — one counter, one write path. Before 01-05 this
/// method was private and dead; it is `pub` now because `schedule.rs` reaches it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TimerGeneration(pub u64);

impl TimerGeneration {
    pub fn next(self) -> Self { TimerGeneration(self.0.wrapping_add(1)) }
}

/// The single authoritative transition-timer intent.
///
/// This is **not** the 20 Hz fade tick. That is a separate, outer-owned periodic
/// source (`Input::FadeTick`) and CORE-11's "exactly one timer" refers only to this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TransitionTimer {
    pub at_utc: DateTime<Utc>,
    pub generation: TimerGeneration,
}

// ---------------------------------------------------------------------------
// What core produces
// ---------------------------------------------------------------------------

/// One compositor update.
///
/// `Copy` because it is three plain fields handed out once per output. `PartialEq`
/// but deliberately **not** `Eq`: `Frame` holds a `Mat3`, `Mat3` holds `[f64; 9]`,
/// and `f64` is not `Eq` — `#[derive(Eq)]` here is a hard compile error, not a
/// warning. The rule this encodes: **only a type that provably holds no `f64` gets
/// `Eq`.**
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// CORE-1's domain marker travels WITH the matrix, which is why `ColorDomain` is
    /// a field here rather than a newtype over `Mat3`: the same `Mat3` can then never
    /// be silently interpreted differently by two backends.
    pub matrix: Mat3,
    /// always `LinearLight` in v0.1 — the Hyprland CTM protocol operates on linear RGB
    pub domain: ColorDomain,
    /// the CURVE-APPLIED progress, clamped to `0.0..=1.0`
    pub progress: f64,
}

/// Structured diagnostics, NOT formatted log lines.
///
/// CORE-2 requires an out-of-band Kelvin to be *"clamped and a warning is logged,
/// not silently accepted"* — the clamp alone satisfies only half of that. CORE-7's
/// 10 s floor is the same shape. Both are therefore observable values, not prose.
///
/// The seven variants plan 01-05 appends are **`Notice`s, not `Error`s**, and that
/// distinction is deliberate: a modelled phase (polar day), a resolved ambiguity, and a
/// detected skew are all *diagnostics*, not failures. A daemon that treated "the sun
/// does not set today" as an error would either refuse to start at a polar site or
/// arm a timer for an instant that does not exist.
///
/// ⚠️ **Ordering note for the next plan:** `LocalTimeAmbiguous` / `LocalTimeNonexistent`
/// carry `DstResolutionPolicy`, which lives in plan 01-05's `localtime.rs` — so
/// pre-declaring them in plan 01-03 would not have compiled. That is why they land here
/// rather than in the earlier plan.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    KelvinClamped { requested: f64, applied: f64 },
    FadeDurationClamped { requested_s: u32, applied_s: u32 },
    StaleTimerIgnored { got: TimerGeneration, current: TimerGeneration },
    /// `solar()` reported a polar day for `date`: the sun stays above the horizon, so
    /// the day has no night half and no transition.
    PolarDay { date: NaiveDate },
    /// `solar()` reported a polar night for `date`: the sun never rises, so the day is
    /// entirely Night.
    PolarNight { date: NaiveDate },
    /// CORE-13. Δ wall-clock minus Δ monotonic exceeded `TOLERATED_SKEW`: a
    /// suspend/resume discontinuity rather than ordinary timer jitter. Signed, so a
    /// clock that jumped backwards is distinguishable from one that jumped forwards.
    WakeSkewDetected { wall_minus_mono: Duration },
    /// CORE-12(c). The sampled civil offset changed.
    ///
    /// ⚠️ `FixedOffset`, never `UtcOffset`: chrono 0.4.45 has no crate-level type by
    /// the latter name (it was merged into `FixedOffset`), so writing `UtcOffset` is
    /// `error[E0433]: could not find UtcOffset in chrono`.
    OffsetChanged { from: FixedOffset, to: FixedOffset },
    /// A manual wall-clock rule resolved to TWO instants (an autumn fall-back hour).
    LocalTimeAmbiguous { local: NaiveTime, policy: DstResolutionPolicy },
    /// A manual wall-clock rule resolved to NO instant (a spring-forward gap).
    LocalTimeNonexistent { local: NaiveTime, policy: DstResolutionPolicy },
    /// The schedule was recomputed, and here is why. One notice per recompute, so the
    /// three CORE-12 triggers are individually observable from the outside.
    ScheduleRecomputed { reason: RecomputeReason },
}

/// Why a recompute happened.
///
/// Precedence when more than one applies to a single observation is
/// **WakeSkew > OffsetChanged > LocalDayRollover**, which is the order
/// `Engine::observe` establishes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RecomputeReason {
    Startup,
    LocationAccepted,
    LocalDayRollover,
    OffsetChanged,
    WakeSkew,
}

/// Everything the adapter learns from one `handle` call.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// AUTHORITATIVE desired state, not a command. The adapter keeps exactly one
    /// mutable timer slot and reconciles to this field on every output.
    /// `None` means "no transition timer" -> the adapter cancels its slot.
    pub transition_timer: Option<TransitionTimer>,
    /// `None` = no compositor update needed. Never re-send an unchanged matrix.
    pub frame: Option<Frame>,
    /// Structured diagnostics, NOT formatted log lines.
    pub notices: Vec<Notice>,
}

// ---------------------------------------------------------------------------
// What core is told
// ---------------------------------------------------------------------------

/// The complete input vocabulary. Every variant carries the instant it was observed
/// at — there is no arm that can be dispatched without one, because `handle` extracts
/// a `TimeSample` from all six before it does anything else, so a variant that forgot
/// to carry `observed` would not compile.
///
/// `PartialEq` is derived because the integration tests drive a real engine through
/// these and compare whole `Output`s when a property must be pinned exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Startup(TimeSample),
    TransitionTimerFired { generation: TimerGeneration, observed: TimeSample },
    /// 20 Hz, an outer-owned periodic source — **never** the schedule-transition
    /// timer. Conflating the two is how "exactly one timer" turns into two.
    FadeTick { observed: TimeSample },
    Resumed { observed: TimeSample },
    LocationAccepted { location: Location, observed: TimeSample },
    OffsetChanged { observed: TimeSample },
}

// ---------------------------------------------------------------------------
// Inspectable state
// ---------------------------------------------------------------------------

/// Inspectable state, for property tests and for `status`-style surfaces.
///
/// ⚠️ **This plan's `Snapshot` has no `phase` field.** Plan 01-05 appends one sourced
/// from `self.schedule.phase_at(...)`; the schedule is the single source of truth for
/// day-vs-night, so declaring it here would be declaring a second one.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub fade: FadeState,
    /// The RAW ramp parameter `t`, always recomputed from `(now − anchor) / duration`
    /// — never a tick count, never a cached remainder, never curve-applied (the
    /// curve-applied value is `Frame.progress`; keeping the two distinct is what lets
    /// a test assert `progress ≈ 0.3` after 3 s of a 10 s fade on a `smoothstep`
    /// config without the curve silently moving the number).
    pub progress: f64,
    pub curve: Curve,
    pub target: Mat3,
    pub current: Mat3,
    pub generation: TimerGeneration,
}

// ---------------------------------------------------------------------------
// The machine
// ---------------------------------------------------------------------------

/// CORE-7's smoothness mitigation floor. A fade shorter than this is clamped AND
/// announced. Note what it is and is not: it bounds visible stepping on a real
/// display, and it is **not** a wire-level distinctness guarantee (see the s24.8
/// arithmetic at the top of `src/core/fade.rs`).
const MIN_FADE_SECS: u32 = 10;

/// `Debug` is derived deliberately: `Engine` is the adapter's boundary value, and an
/// adapter that cannot print the state it just received cannot log it either.
#[derive(Debug)]
pub struct Engine {
    /// The CLAMPED config, not the requested one — see `Engine::new`.
    config: CoreConfig,
    /// The resolved tint. Retained so the applied Kelvin is one field read away once
    /// 01-05 appends it to `Snapshot`; nothing in this plan reads it, hence the
    /// targeted `allow`. (A derived `Debug` does NOT satisfy dead-code analysis — the
    /// compiler explicitly ignores derived impls for that lint — so this needs saying
    /// out loud rather than being discovered as a warning.)
    #[allow(dead_code, reason = "read from 01-05, which appends the applied Kelvin to Snapshot")]
    tint: TintSpec,
    tint_target: Mat3,
    fade: Fade,
    /// The generation the stale-callback guard compares against.
    ///
    /// ⚠️ **Nothing writes this after construction in plan 01-03.** Plan 01-05 owns
    /// the single write (`drain_schedule_notices`, which mirrors `Schedule`'s counter
    /// in exactly one place). Writing it here, or at any individual recompute call
    /// site, is how the two counters drift apart again.
    generation: TimerGeneration,
    /// The instant of the most recent observation. A sentinel until the first
    /// `handle`, so `snapshot()` before anything has happened honestly reports
    /// `progress_at(sentinel) == resting_t()`.
    last_utc: DateTime<Utc>,
    /// The last observed offset. ⚠️ Deliberately **not** written in `handle`: 01-05's
    /// `observe()` detects a change by COMPARING `self.offset` against the sample's,
    /// so an assignment before that comparison makes `OffsetChanged` permanently
    /// false and CORE-12(c) unreachable. Sentinel until the first `observe()`.
    #[allow(dead_code, reason = "read by 01-05's observe() and reported in the Snapshot it appends")]
    offset: FixedOffset,
    /// Accumulated during `handle`, drained into each `Output` via `mem::take`.
    notices: Vec<Notice>,
}

impl Engine {
    /// Build an inert machine from a validated config.
    ///
    /// Two things happen here that are easy to get wrong, so they are done in this
    /// exact order and both are covered by tests:
    ///
    /// 1. **Both clamps are announced, and they are independent.** A config can be
    ///    in-band Kelvin *and* a 3 s fade, so the two notices are separate clauses.
    /// 2. **The CLAMPED config is what gets stored.** Writing a throwaway copy and
    ///    storing `config` unmodified would leave `TransitionTimerFired` calling
    ///    `Fade::begin` with the *requested* duration, make
    ///    `Notice::FadeDurationClamped { applied_s: 10 }` a lie, and put
    ///    `snapshot().progress` at `1.0` after 3 s of ticks instead of `≈ 0.3`.
    ///
    /// `CoreConfig` is `Copy`, so reassigning the whole struct is legal and is the
    /// only spelling that cannot mutate a copy and forget.
    ///
    /// The notices are **not** consumed here. They sit in `self.notices` until the
    /// first `handle` drains them into that call's `Output` — which is what makes
    /// them observable at all.
    pub fn new(config: CoreConfig) -> Self {
        // CORE-2: an out-of-band Kelvin is clamped AND announced — "clamped and a
        // warning is logged, not silently accepted" is the whole requirement, and the
        // clamp alone satisfies only half of it. `applied_kelvin()` is the post-clamp
        // value; re-deriving it here would duplicate the clamp and could disagree.
        let tint = TintSpec::from_config(config.tint);
        let mut notices: Vec<Notice> = Vec::new();
        if tint.kelvin_clamped() {
            notices.push(Notice::KelvinClamped {
                requested: config.tint.kelvin,
                applied: tint.applied_kelvin(),
            });
        }
        let tint_target = tint.matrix();

        // CORE-7's 10 s floor. Core defends its own invariant rather than trusting
        // the caller: CORE-14's rejection lives in `src/config.rs`, but core must not
        // be breakable by a short fade reaching it. Kept as a separate clause from
        // the Kelvin notice because the two are independent.
        let requested_s = config.fade.duration_secs;
        let applied_s = requested_s.max(MIN_FADE_SECS);
        if applied_s != requested_s {
            notices.push(Notice::FadeDurationClamped { requested_s, applied_s });
        }

        // The CLAMPED config is what gets STORED, not a copy of it. Writing
        // `let mut faded = config.fade; faded.duration_secs = applied_s;` and then
        // storing `config` unmodified mutates a throwaway copy: `CoreConfig` is
        // `Copy`, so `TransitionTimerFired` would later call
        // `self.fade.begin(…, self.config.fade.duration())` with the **requested**
        // duration, `Notice::FadeDurationClamped { applied_s: 10 }` would be a lie,
        // and `fade_shorter_than_ten_seconds_is_clamped_and_warns` would fail — after
        // 3 s of ticks `snapshot().progress` would be `1.0`, not `≈ 0.3`. Reassign the
        // whole `CoreConfig`, which is legal precisely because it is `Copy`.
        let mut clamped = config;
        clamped.fade.duration_secs = applied_s;

        // CORE-8: the curve has to reach the evaluator here, or `smoothstep` from
        // config would be silently evaluated as `linear`. `Fade::idle()` starts at
        // `Curve::Linear` and nothing else writes it, so this line is the only thing
        // that makes the config's curve spelling mean anything.
        let mut fade = Fade::idle();
        fade.set_curve(clamped.fade.curve.into());

        Self {
            config: clamped,
            tint,
            tint_target,
            fade,
            generation: TimerGeneration(0),
            last_utc: DateTime::from_timestamp(0, 0).expect("epoch is representable"),
            offset: FixedOffset::east_opt(0).expect("UTC offset is representable"),
            notices,
        }
    }

    /// **THE ONLY** state-transition entry point.
    ///
    /// Every arm must REACH the final `Output`. That is the whole reason the
    /// stale-generation arm below does not `return` early.
    pub fn handle(&mut self, input: Input) -> Output {
        // Extract the observation first: a variant that forgets to carry one will not
        // compile until it is handled here.
        let observed = match &input {
            Input::Startup(t)
            | Input::FadeTick { observed: t }
            | Input::Resumed { observed: t }
            | Input::LocationAccepted { observed: t, .. }
            | Input::OffsetChanged { observed: t } => *t,
            Input::TransitionTimerFired { observed, .. } => *observed,
        };

        // Observation bookkeeping. `last_utc` is safe to assign here because 01-05's
        // `observe()` reads `last_obs` (not `last_utc`) for skew detection.
        // ⚠️ `self.offset` is NOT assigned here — see the field's doc comment.
        // ⚠️ Plan 01-05 moves this line inside its own `observe()`; it is written out
        // longhand so that plan can find and move it.
        self.last_utc = observed.utc_now;

        // ⚠️ DECLARED BEFORE THE MATCH, and NOT `mut` in this plan: with no schedule
        // there is no deadline to publish, so every arm leaves the intent at `None`
        // (= "cancel the adapter's slot"). Plan 01-05 makes it `mut` and assigns it
        // per arm once `Schedule` owns the next transition.
        let out_timer: Option<TransitionTimer> = None;

        // Every arm assigns `out_frame`, so the match IS the value. This is not a
        // stylistic preference: seeding a `let mut out_frame = None;` before the match
        // is what makes `Input::Startup` overwrite it without reading it, which
        // `unused_assignments` rejects under `-D warnings`.
        let out_frame: Option<Frame> = match input {
            Input::Startup(_) => {
                // EXPLICIT identity apply. The daemon must ASSERT a known state at
                // startup rather than assume one — "the compositor is neutral because
                // nothing has set it yet" is not the same claim as "we set it neutral".
                // Plan 01-05 replaces this body with `schedule.recompute` +
                // `schedule.transition()`; the explicit identity frame stays.
                Some(Frame {
                    matrix: Mat3::IDENTITY,
                    domain: ColorDomain::LinearLight,
                    progress: 0.0,
                })
            }
            Input::TransitionTimerFired { generation, observed } => {
                if generation != self.generation {
                    // Stale callback. Ignored — no error, no frame, no re-arm.
                    self.notices.push(Notice::StaleTimerIgnored {
                        got: generation,
                        current: self.generation,
                    });
                    // ⚠️ **NO EARLY RETURN HERE.** An early return would drop the
                    // notice we just pushed: `Output::inert()` builds
                    // `notices: Vec::new()`. Fall through to the final `Output` so
                    // `StaleTimerIgnored` is actually observable — two tests
                    // (this plan's `stale_generation_is_silently_ignored` and 01-05's
                    // `stale_generation_after_a_recompute_is_ignored`) assert it is.
                    // This arm's value is `None`: no frame, and no re-arm.
                    None
                } else {
                    // `observed.utc_now`, NOT the nominal deadline, is authoritative:
                    // a late callback degrades gracefully from where it actually
                    // landed instead of jumping to where it was supposed to be.
                    //
                    // `Fade::begin` takes a `DateTime<Utc>`, so this passes
                    // `observed.utc_now` and NOT the whole `TimeSample` (which is
                    // E0308). Plan 01-05's matching call site has the same spelling
                    // requirement.
                    //
                    // No phase is flipped here: `Schedule::advance` owns that, and this
                    // plan has no phase field at all.
                    self.fade.begin(self.tint_target, observed.utc_now, self.config.fade.duration());
                    Some(self.snap_frame(observed.utc_now))
                }
            }
            Input::FadeTick { observed } => {
                // A tick with no in-flight fade produces NO frame, and a tick that
                // reproduces the last emitted matrix produces no frame either
                // (CORE-7, re-expressed). See `src/core/fade.rs` for the honest
                // account of what that dedup does and does not achieve.
                self.fade.poll(observed.utc_now)
            }
            Input::Resumed { .. }
            | Input::LocationAccepted { .. }
            | Input::OffsetChanged { .. } => {
                // CORE-12/CORE-13 arm — implemented by plan 01-05 (Schedule). This plan
                // ships CORE-6..CORE-9 only and does not claim schedule behaviour.
                //
                // Not a `todo!()` and not a silent pass that reads like success: the
                // arms exist so the six-variant `Input` enum from `01-CONTEXT.md` is
                // whole, and the intent is explicitly "no timer, no frame" rather
                // than a stale one. `out_timer` is already `None` (see above); the
                // frame is cleared so a half-finished fade is never published by an
                // arm that has no authority over it.
                None
            }
        };

        Output {
            transition_timer: out_timer,
            frame: out_frame,
            // `mem::take` empties the buffer, which is exactly why `Engine::new`'s
            // pending clamp notices survive until the first `handle` and appear in
            // THAT call's output rather than being lost at construction.
            notices: std::mem::take(&mut self.notices),
        }
    }

    /// Inspectable state. Note `progress` is recomputed from
    /// `(now − anchor) / duration` on every call and `current` from the same
    /// instant — never a tick count, never a cached remainder.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            fade: self.fade.state(self.last_utc),
            progress: self.fade.progress_at(self.last_utc),
            curve: self.config.fade.curve.into(),
            target: self.tint_target,
            current: self.fade.matrix_at(self.last_utc),
            generation: self.generation,
        }
    }

    /// One frame at `now`, from whatever the fade currently evaluates to.
    fn snap_frame(&self, now: DateTime<Utc>) -> Frame {
        Frame {
            matrix: self.fade.matrix_at(now),
            domain: ColorDomain::LinearLight,
            progress: self.fade.progress(now).clamp(0.0, 1.0),
        }
    }
}
// ---------------------------------------------------------------------------
// Integration tests — the seam tested where it is defined
// ---------------------------------------------------------------------------

#[cfg(test)]
mod integration_tests {
    use super::*;

    use std::collections::BTreeMap;

    use chrono::TimeDelta;

    use crate::core::testkit;
    use crate::core::{CurveKind, FadeConfig, ScheduleConfig, TintConfig};

    fn ten() -> Duration { Duration::seconds(10) }

    /// Every field spelled out. Struct-update syntax (`..`) needs a base expression,
    /// so `TintConfig { kelvin: 20000.0, .. }` is a PARSE error (`E0797`), never
    /// reaching type checking; and `..Default::default()` is unavailable because
    /// `FadeConfig` has no `Default` impl and `src/core/mod.rs` is frozen. If a future
    /// `CoreConfig` field is added, this helper is the one place to update.
    fn config(kelvin: f64, duration_secs: u32, curve: CurveKind) -> CoreConfig {
        CoreConfig {
            tint: TintConfig {
                kelvin,
                intensity: 1.0,
                multipliers: None,
                preserve_luminance: false,
            },
            fade: FadeConfig { duration_secs, curve },
            schedule: ScheduleConfig::default(),
        }
    }

    /// 4500 K, not 6600 K. 6600 K is only NEAR neutral: 01-02 measured green landing at
    /// `0.9869`, not `1.0`, because Helland's `t >= 66` high branch applies there. A
    /// near-neutral target makes every "the fade reached its target" assertion weak,
    /// because the target is nearly the identity the fade starts from.
    fn test_config() -> CoreConfig { config(4500.0, 10, CurveKind::Smoothstep) }

    /// Returns the `Output`, because `Engine::new`'s pending clamp notices are drained
    /// by whichever `handle` call happens to be FIRST — which for these tests is this one.
    fn startup(engine: &mut Engine, base: DateTime<Utc>) -> Output {
        engine.handle(Input::Startup(testkit::sample(base, Duration::zero())))
    }

    /// Arm the fade the way the adapter would: a transition callback carrying the
    /// CURRENT generation.
    fn arm(engine: &mut Engine, base: DateTime<Utc>) -> Output {
        let generation = engine.snapshot().generation;
        engine.handle(Input::TransitionTimerFired {
            generation,
            observed: testkit::sample(base, Duration::zero()),
        })
    }

    // ------------------------------------------------------------ CORE-6/7/8 --

    #[test]
    fn fade_reaches_night_exactly_at_anchor_plus_duration() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        arm(&mut engine, base);

        let mut last = None;
        for s in testkit::uniform_series(base, ten()) {
            if let Some(frame) = engine.handle(Input::FadeTick { observed: s }).frame {
                last = Some(frame);
            }
        }

        // `uniform_series` is 200 steps of 50 ms, i.e. it stops at 9 950 ms — ONE STEP
        // SHORT of the deadline. Drive the final step explicitly, which is what makes
        // this test's name true rather than approximately true: transcribing
        // RESEARCH §D.1 verbatim leaves `progress == 0.995`, not `1.0`.
        let at_deadline = testkit::sample(base, ten());
        if let Some(frame) = engine.handle(Input::FadeTick { observed: at_deadline }).frame {
            last = Some(frame);
        }

        let snap = engine.snapshot();
        assert_eq!(snap.fade, FadeState::Night, "an arrived fade-in is Night");
        assert_eq!(snap.progress, 1.0, "t is exactly 1.0 at anchor + duration");
        assert_eq!(snap.current, snap.target, "endpoint exactness, through the Engine");

        let last = last.expect("the fade emitted frames");
        assert_eq!(last.matrix, snap.target);
        assert_eq!(last.progress, 1.0);
        assert_eq!(last.domain, ColorDomain::LinearLight);
    }

    /// **P-8 RETIREMENT.** The claim being retired: *"per-tick `dt` is never
    /// integrated"*. So `t` must depend only on `(now − anchor, duration, curve)` —
    /// not on **how many** samples arrived and not **in what order**.
    ///
    /// `Mat3` is `[f64; 9]` with a derived `PartialEq`, so `assert_eq!` here is an
    /// exact bitwise comparison. A tolerance-based comparison would PASS this test
    /// while `dt` was being integrated and drifting by 1e-16 per tick, which is the
    /// entire thing being retired.
    #[test]
    fn p8_irregular_clock_matches_uniform_clock_exactly() {
        let base = testkit::base();

        // Run one fade from a supplied sample stream and collect the emitted matrices
        // keyed on the SOURCE INSTANT (`s.utc_now`), never on a field of `Frame` —
        // `Frame` stays minimal and the instant travels in the test's key.
        fn run(series: Vec<TimeSample>) -> (Engine, BTreeMap<i64, Mat3>, Snapshot) {
            let base = testkit::base();
            let mut e = Engine::new(test_config());
            startup(&mut e, base);
            arm(&mut e, base);

            let mut frames: BTreeMap<i64, Mat3> = BTreeMap::new();
            for s in series {
                if let Some(f) = e.handle(Input::FadeTick { observed: s }).frame {
                    frames.insert(s.utc_now.timestamp_millis(), f.matrix);
                }
            }
            // Where the series left us — for the jittered run that is 3 s PAST the
            // deadline, which is the clamp proof.
            let after_series = e.snapshot();

            // Drive BOTH runs to the same terminal instant, so "terminal state
            // matches" compares like with like. (RESEARCH §D.2 compares the terminal
            // snapshots directly, which cannot hold: the uniform series stops at
            // 9 950 ms at t = 0.995 while the jittered overshoot has already reached
            // t = 1.0. The overshoot is the point of the jittered stream, so the fix
            // is to bring the uniform run to the deadline, not to delete the
            // overshoot.)
            let _ = e.handle(Input::FadeTick { observed: testkit::sample(base, ten()) });
            (e, frames, after_series)
        }

        let (a, a_frames, _) = run(testkit::uniform_series(base, ten()));
        let (b, b_frames, b_after_series) = run(testkit::jittered_series(base, ten()));

        // (0) The overshoot really did arrive, and really did clamp.
        assert!(
            b_after_series.progress == 1.0,
            "a sample 3 s past the deadline must clamp to t = 1.0, got {}",
            b_after_series.progress
        );
        assert_eq!(b_after_series.current, b_after_series.target);

        // (1) Every instant the uniform run observed, the irregular run observed too.
        for instant in a_frames.keys() {
            assert!(b_frames.contains_key(instant), "irregular run never observed utc+{instant}ms");
        }
        assert!(
            a_frames.len() >= 200,
            "sanity: the uniform run must really emit per-tick frames, got {}",
            a_frames.len()
        );

        // (2) ...and produced a BIT-IDENTICAL matrix there.
        for (instant, mat) in &a_frames {
            assert_eq!(mat, &b_frames[instant], "matrix diverged at utc+{instant}ms");
        }

        // (3) Terminal state matches: fade, progress, current.
        let (sa, sb) = (a.snapshot(), b.snapshot());
        assert_eq!(sa.fade, sb.fade);
        assert_eq!(sa.progress, sb.progress);
        assert_eq!(sa.current, sb.current);
        assert_eq!(sa.current, sa.target);
        assert_eq!(sb.current, sb.target);
        assert_eq!(sa.progress, 1.0);
    }

    // ---------------------------------------------------------------- CORE-9 --

    /// Through the **Engine**, not `Fade` directly: a retarget mid-fade must not move
    /// the matrix by one ulp. `Mat3::lerp` is endpoint-exact by construction, so
    /// `assert_eq!` is the right instrument and a tolerance would hide the defect this
    /// requirement exists to prevent (a visible jump).
    #[test]
    fn retarget_mid_fade_resumes_from_current_t() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        arm(&mut engine, base);

        // Tick to roughly t = 0.4.
        let mid = testkit::sample(base, TimeDelta::milliseconds(4000));
        let _ = engine.handle(Input::FadeTick { observed: mid });
        let before = engine.snapshot().current;
        assert_ne!(before, Mat3::IDENTITY, "sanity: the fade has actually moved");

        // A FRESH (non-stale) transition at the SAME instant: a toggle.
        let out = engine.handle(Input::TransitionTimerFired { generation: engine.snapshot().generation, observed: mid });
        assert!(
            out.frame.is_some(),
            "a current generation is honoured, not ignored"
        );
        assert!(
            !out.notices.iter().any(|n| matches!(n, Notice::StaleTimerIgnored { .. })),
            "this must not read as stale: {:?}",
            out.notices
        );

        assert_eq!(
            engine.snapshot().current,
            before,
            "CORE-9: retargeting mid-fade must not jump"
        );

        // ...and the NEW leg runs its own full duration from the retarget instant:
        // 4 s in, plus 10 s, is 14 s.
        let _ = engine.handle(Input::FadeTick { observed: testkit::sample(base, TimeDelta::milliseconds(14_000)) });
        let snap = engine.snapshot();
        assert_eq!(snap.progress, 1.0);
        assert_eq!(snap.current, snap.target);
    }

    /// Two rapid toggles are a retarget, not a queue.
    ///
    /// ⚠️ **This asserts the property that is observable through the Phase 1 seam**, and
    /// the plan's phrasing ("assert the terminal matrix is the opposite endpoint") is
    /// **not reachable here**: the only fade arm the Phase 1 `Input` enum has is
    /// `TransitionTimerFired`, which always fades TOWARD `tint_target`. A genuine
    /// fade-out (the opposite endpoint) needs `Fade::snap_to(false, ..)`, and CORE-13
    /// arms that in plan 01-05. The true opposite-endpoint case is covered at the
    /// `Fade` level by `two_rapid_toggles_are_a_retarget_not_a_queue`.
    ///
    /// What IS observable, and is asserted here: the second toggle **re-anchored**
    /// rather than being queued behind the first. If the first toggle's leg were
    /// merely deferred, it would finish at 10 s; because it was replaced, the ramp is
    /// only at 0.7 at that instant and finishes 10 s after the SECOND toggle.
    #[test]
    fn two_rapid_toggles_are_a_retarget_not_a_queue() {
        let base = testkit::base();

        // (a) One toggle only.
        let mut one = Engine::new(test_config());
        startup(&mut one, base);
        arm(&mut one, base);
        let _ = one.handle(Input::FadeTick { observed: testkit::sample(base, ten()) });
        assert_eq!(one.snapshot().progress, 1.0);

        // (b) Three toggles: t = 0, t = 3 s, t = 3.5 s.
        let mut three = Engine::new(test_config());
        startup(&mut three, base);
        arm(&mut three, base);
        let _ = three.handle(Input::FadeTick { observed: testkit::sample(base, TimeDelta::milliseconds(3000)) });
        arm_at(&mut three, base, TimeDelta::milliseconds(3000));
        let _ = three.handle(Input::FadeTick { observed: testkit::sample(base, TimeDelta::milliseconds(3500)) });
        arm_at(&mut three, base, TimeDelta::milliseconds(3500));

        // At 10 s: a queued first leg would be finished (t = 1.0). A replaced one is
        // only (10 - 3.5) / 10 along its re-anchored ramp.
        let _ = three.handle(Input::FadeTick { observed: testkit::sample(base, ten()) });
        let p = three.snapshot().progress;
        assert!(
            (p - 0.65).abs() < 1e-12,
            "the last toggle replaced the earlier ones and re-anchored, so at 10 s the ramp \
             is at 0.65 (from the 3.5 s anchor), not 1.0; got {p}"
        );

        // And the terminal matrix is the same endpoint a single toggle reaches.
        let _ = three.handle(Input::FadeTick { observed: testkit::sample(base, TimeDelta::milliseconds(13_500)) });
        assert_eq!(three.snapshot().progress, 1.0);
        assert_eq!(three.snapshot().current, three.snapshot().target);
        assert_eq!(
            three.snapshot().current,
            one.snapshot().current,
            "however many toggles, the terminal matrix is the same endpoint"
        );
    }

    /// A fresh (non-stale) transition observed at an ARBITRARY instant, not the epoch.
    fn arm_at(engine: &mut Engine, base: DateTime<Utc>, elapsed: Duration) -> Output {
        let generation = engine.snapshot().generation;
        engine.handle(Input::TransitionTimerFired {
            generation,
            observed: testkit::sample(base, elapsed),
        })
    }

    // ------------------------------------------------ the stale-generation guard --

    /// This test is what proves the stale arm falls THROUGH to the final `Output`
    /// instead of returning `Output::inert()` — an early return would build
    /// `notices: Vec::new()` and silently discard the notice just pushed, and this
    /// assertion would fail.
    #[test]
    fn stale_generation_is_silently_ignored() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        arm(&mut engine, base);

        let out = engine.handle(Input::TransitionTimerFired {
            generation: TimerGeneration(999),
            observed: testkit::sample(base, TimeDelta::seconds(5)),
        });

        assert!(out.frame.is_none(), "a stale callback must not draw");
        assert!(out.transition_timer.is_none(), "a stale callback must not re-arm");
        assert!(
            out.notices.contains(&Notice::StaleTimerIgnored {
                got: TimerGeneration(999),
                current: TimerGeneration(0),
            }),
            "the notice must SURVIVE into Output.notices; got {:?}",
            out.notices
        );
        // The fade was NOT re-anchored. Observation bookkeeping runs before dispatch
        // and is unconditional, so the stale callback's `observed` (5 s in) IS the
        // newest observation — `progress` is therefore the EXISTING ramp's value at
        // 5 s, i.e. 5/10. Had the stale arm begun a fresh 10 s leg at that instant,
        // progress would be 0.0 instead. `0.5` is the assertion that distinguishes
        // "recorded the observation, ignored the transition" from both "did nothing"
        // and "acted on it".
        assert_eq!(
            engine.snapshot().progress,
            0.5,
            "a stale callback must not re-anchor the fade at its own instant"
        );
    }

    /// CORE-7's in-core half, observed at the seam: a tick with no fade in flight
    /// produces no compositor update at all.
    ///
    /// `notices` is deliberately NOT asserted empty: `Engine::new`'s pending clamp
    /// notices are drained by whichever `handle` call happens to be first, and pinning
    /// that ordering here would be a brittle test of an implementation detail.
    #[test]
    fn a_tick_with_no_in_flight_fade_produces_no_frame() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);

        let out = engine.handle(Input::FadeTick { observed: testkit::sample(base, Duration::zero()) });
        assert_eq!(out.frame, None, "no fade in flight -> no frame");
        assert!(out.transition_timer.is_none());

        // And it stays that way for every subsequent tick.
        for s in testkit::uniform_series(base, ten()) {
            assert_eq!(
                engine.handle(Input::FadeTick { observed: s }).frame,
                None,
                "a resting machine must never publish a frame"
            );
        }
    }

    // ------------------------------------------------------------ the two clamps --

    /// CORE-2's WARNING half. Without this test `Notice::KelvinClamped` is a
    /// declared-but-never-constructed variant and "clamped and a warning is logged"
    /// would be satisfied by the clamp alone.
    ///
    /// ⚠️ **The assertion is on `snapshot().target`, not on the Startup frame.** The
    /// plan asks for "the frame's matrix equals `TintSpec::kelvin(10000.0).matrix()`",
    /// but this same plan defines the `Startup` arm as an explicit **identity** apply —
    /// so the Startup frame IS `Mat3::IDENTITY` and the plan's own two requirements
    /// cannot both hold. `snapshot().target` is the instrument that can actually show
    /// the applied Kelvin reached the engine, so the assertion moves there rather than
    /// being weakened.
    #[test]
    fn out_of_band_kelvin_is_clamped_and_warns() {
        let base = testkit::base();
        let mut engine = Engine::new(config(20_000.0, 10, CurveKind::Smoothstep));
        let out = startup(&mut engine, base);

        assert!(
            out.notices.contains(&Notice::KelvinClamped {
                requested: 20_000.0,
                applied: 10_000.0,
            }),
            "CORE-2 requires the clamp to be ANNOUNCED, not silently accepted; got {:?}",
            out.notices
        );
        assert_eq!(
            engine.snapshot().target,
            TintSpec::kelvin(10_000.0).matrix(),
            "the APPLIED value reached the engine, not the requested one"
        );
        // The startup frame is still the seam's deliberate explicit identity apply.
        assert_eq!(
            out.frame.expect("startup asserts a known state").matrix,
            Mat3::IDENTITY
        );
    }

    /// CORE-7's 10 s floor, at the ENGINE level — not only at the config level.
    /// 01-06 only tests `src/config.rs`'s rejection, so with this test removed nothing
    /// anywhere would catch `Engine::new`'s clamp being deleted.
    #[test]
    fn fade_shorter_than_ten_seconds_is_clamped_and_warns() {
        let base = testkit::base();
        let mut engine = Engine::new(config(4500.0, 3, CurveKind::Smoothstep));
        let out = startup(&mut engine, base);

        assert!(
            out.notices.contains(&Notice::FadeDurationClamped { requested_s: 3, applied_s: 10 }),
            "CORE-7's floor must be ANNOUNCED; got {:?}",
            out.notices
        );
        arm(&mut engine, base);

        // At 3 s the ramp must be at 3/10, NOT at 1.0. A `1.0` here would mean the
        // REQUESTED duration had been stored and the `clamped` reassignment in
        // `Engine::new` had silently regressed to mutating a throwaway copy.
        //
        // `uniform_series(base, 3s)` stops at 2 950 ms (295 steps of 50 ms), so the
        // 3 s instant is driven explicitly rather than approached.
        for s in testkit::uniform_series(base, TimeDelta::seconds(3)) {
            let _ = engine.handle(Input::FadeTick { observed: s });
        }
        let at_three = testkit::sample(base, TimeDelta::seconds(3));
        let _ = engine.handle(Input::FadeTick { observed: at_three });
        let p3 = engine.snapshot().progress;
        assert_ne!(p3, 1.0, "a 3 s fade reaching 1.0 means the requested duration was stored");
        assert!((p3 - 0.3).abs() < 1e-12, "3 s into a 10 s fade is t=0.3, got {p3}");

        // ...and it does complete, at 10 s.
        let _ = engine.handle(Input::FadeTick { observed: testkit::sample(base, ten()) });
        assert_eq!(engine.snapshot().progress, 1.0);
        assert_eq!(engine.snapshot().current, engine.snapshot().target);
    }

    // -------------------------------------------------------------- the seam --

    /// ⚠️ **This is the test plan 01-05 deliberately DELETES**, by name. 01-05's
    /// `Startup` arms a real timer (CORE-11's "exactly one timer for the next
    /// transition"), which supersedes "the intent is empty" with a strictly stronger
    /// claim. It is kept here, and named in a comment, so 01-05 knows exactly which
    /// file and which test to remove. It must NOT be "fixed" to `is_some()` — a test
    /// that duplicates a later plan's test under an older name is how two claims drift
    /// apart.
    #[test]
    fn startup_leaves_the_timer_intent_empty() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        let out = startup(&mut engine, base);

        assert!(out.transition_timer.is_none(), "no schedule in Phase 1 -> no deadline to publish");
        let frame = out.frame.expect("startup asserts a known state");
        assert_eq!(frame.matrix, Mat3::IDENTITY, "the daemon ASSERTS neutral, it does not assume it");
        assert_eq!(frame.progress, 0.0);
        assert_eq!(frame.domain, ColorDomain::LinearLight);
    }

    /// CORE-8 must be LIVE, not merely selectable.
    ///
    /// ⚠️ **Added beyond the plan's test list, and it is not optional.** `Fade` carries
    /// a `curve` field that `Fade::idle()` initialises to `Curve::Linear`, and no
    /// plan-specified call site ever wrote it again — so without `Fade::set_curve` and
    /// the one line in `Engine::new` that calls it, a `smoothstep` config would have been
    /// silently evaluated as `linear` while `Snapshot.curve` cheerfully reported
    /// `Smoothstep`. This test is what makes that failure mode impossible to
    /// reintroduce silently: it pins the MATRIX, not just the reported field.
    #[test]
    fn engine_honours_the_configured_curve() {
        /// Drive to t = 0.25 — where `linear` (0.25) and `smoothstep` (0.15625) differ
        /// sharply. `t = 0.5` would NOT do: both curves give 0.5 there.
        fn probe(curve: CurveKind) -> (Curve, Mat3) {
            let base = testkit::base();
            let mut e = Engine::new(config(4500.0, 10, curve));
            startup(&mut e, base);
            arm(&mut e, base);
            let _ = e.handle(Input::FadeTick {
                observed: testkit::sample(base, TimeDelta::milliseconds(2500)),
            });
            let snap = e.snapshot();
            (snap.curve, snap.current)
        }

        let (reported_smooth, smooth_matrix) = probe(CurveKind::Smoothstep);
        let (reported_linear, linear_matrix) = probe(CurveKind::Linear);

        assert_eq!(reported_smooth, Curve::Smoothstep);
        assert_eq!(reported_linear, Curve::Linear);
        assert_ne!(
            smooth_matrix, linear_matrix,
            "the configured curve must change the MATRIX, not just the reported field"
        );

        // Each is exactly the endpoint interpolated by ITS OWN curve.
        let target = TintSpec::kelvin(4500.0).matrix();
        assert_eq!(linear_matrix, Mat3::lerp(&Mat3::IDENTITY, &target, 0.25));
        assert_eq!(
            smooth_matrix,
            Mat3::lerp(&Mat3::IDENTITY, &target, Curve::Smoothstep.apply(0.25))
        );
    }

    /// Time is DATA. Nothing in the core reaches for a clock, so the two fields that
    /// carry time can disagree — which is precisely what CORE-13's skew detector is for.
    #[test]
    fn a_time_sample_may_carry_a_skewed_monotonic_reading() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        arm(&mut engine, base);

        let mut skewed = testkit::sample(base, TimeDelta::seconds(2));
        skewed.monotonic_elapsed = Some(Duration::seconds(2));
        let out = engine.handle(Input::FadeTick { observed: skewed });
        // Plan 01-05 turns this observation into `Notice::WakeSkewDetected`; this plan
        // only pins that the value is carried faithfully rather than recomputed.
        assert_eq!(
            engine.snapshot().progress,
            0.2,
            "the ramp follows utc_now; monotonic_elapsed is carried, not substituted"
        );
        assert!(out.frame.is_some());
    }
}

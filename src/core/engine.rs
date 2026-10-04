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

use chrono::{DateTime, Duration, FixedOffset, Utc};

use crate::core::fade::{Curve, Fade, FadeState};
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
/// ⚠️ `#[allow(dead_code)]` on `next`: plan 01-05 promotes this to `pub` when its
/// `Schedule` owns the counter. It is defined now so the type's shape is settled,
/// and it is the ONLY place a generation is ever incremented.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TimerGeneration(pub u64);

impl TimerGeneration {
    #[allow(dead_code, reason = "plan 01-05 promotes this to `pub` for Schedule::arm")]
    fn next(self) -> Self { TimerGeneration(self.0.wrapping_add(1)) }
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
/// ⚠️ **This plan constructs and tests only the three variants below.** Plan 01-05
/// appends `PolarDay`, `PolarNight`, `WakeSkewDetected`, `OffsetChanged`,
/// `LocalTimeAmbiguous`, `LocalTimeNonexistent` and `ScheduleRecomputed`. The last
/// two need `DstResolutionPolicy`, which lives in 01-05's `localtime.rs`, so
/// pre-declaring them here would not compile.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    KelvinClamped { requested: f64, applied: f64 },
    FadeDurationClamped { requested_s: u32, applied_s: u32 },
    StaleTimerIgnored { got: TimerGeneration, current: TimerGeneration },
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
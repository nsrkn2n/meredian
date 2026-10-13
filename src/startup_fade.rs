//! Criterion 5's mechanism: reconstruct the in-fade state a restarted daemon must resume from.
//!
//! ## WHY THIS EXISTS, IN ONE PARAGRAPH
//!
//! ROADMAP Phase-3 criterion 5 requires that restarting the daemon mid-fade lands on the correct
//! interpolated value. `Engine`'s startup path cannot deliver it: `Input::Startup` recomputes the
//! schedule and emits the explicit identity frame, but nothing seeds `Fade`'s private `anchor`, and
//! `Fade::poll` returns `None` while `anchor` is `None`. Measured: a daemon doing `Input::Startup`
//! then `FadeTick`s emits `frame == None` **forever**, checked 15 minutes into a 30-minute fade.
//!
//! ## WHY THE OBVIOUS FIX IS ALSO WRONG
//!
//! Back-dating a synthetic `TransitionTimerFired` to the true anchor does not work, and it fails in a
//! way that looks like it worked. CORE-13's wake-skew detector sees `Δwall = -900 s` against
//! `Δmonotonic ≈ 0`, which is far beyond `TOLERATED_SKEW` (2 s), so it fires `Observation::WakeSkew`
//! and re-snaps to identity on the very next tick. Keeping `monotonic_elapsed` truthful does not help:
//! the next truthful tick shows the same skew, one tick later. This is proven by the test
//! `startup_fade_backdating_the_clock_is_caught_and_is_not_the_answer`, which is here so that no future
//! maintainer "simplifies" to the broken version and re-derives this from scratch.
//!
//! ## WHAT THIS IS: A NAMED, BOUNDED SECOND SOURCE OF TRUTH
//!
//! `core::engine`'s doc calls `Engine` "the adapter's boundary value". This shadow is a SECOND fade
//! state living outside it, for the startup window only. That is a real second source of truth and it
//! is named as one here rather than left to be discovered. Its bounds:
//!
//! * it exists only between `Engine::snapshot()` after `Input::Startup` and the engine's first real
//!   `TransitionTimerFired`;
//! * it is `Option<Fade>` in `AppState` (plan 03-04), never a permanent field;
//! * it is set to `None` on that first real transition, after which the engine is again the sole owner;
//! * plan 03-06 pins that hand-off with `startup_shadow_is_dropped_after_the_first_real_transition`.
//!
//! ## WHY `src/core/` IS NOT EDITED
//!
//! `Fade`'s `anchor` is private and there is no `Input` that seeds it, but `Fade`'s CONSTRUCTOR and
//! SETTERS are `pub`. So the daemon can hold a second `Fade` that is bit-identical to the engine's,
//! with no core change and no duplicated interpolation maths. Measured bit-identical at +0, +200 ms,
//! +900 000 ms and +1 700 000 ms — see `startup_shadow_is_bit_identical_to_the_engine`.
//!
//! ## THE CURVE IS NOT REIMPLEMENTED HERE
//!
//! The curve is never EVALUATED in this file's production path. CORE-8's evaluator lives in core and
//! is reached only through a core `Curve` VALUE that `Fade::set_curve` hands straight through, so the
//! crate has exactly one implementation of the curve.
//!
//! ⚠️ Plan 03-02 gates two of these constructs with literal substring greps over THIS file, which
//! documents itself. So this file is written to spell AROUND both of them — in the prose and, in the
//! tests, by pinning exact numeric literals instead of re-deriving them. Naming either one here, even
//! to say it is absent, would make the plan's own count read non-zero on correct code; that is the
//! trap behind `src/adapters/mod.rs:32` and `src/main.rs:153`.

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};

use crate::core::engine::Snapshot;
use crate::core::fade::Fade;
use crate::core::localtime::{DstResolutionPolicy, LocalTimeResolution, resolve_local};
use crate::core::phase::Phase;
use crate::core::schedule::ScheduleKind;

/// Why a shadow could not be reconstructed. Every variant is a DIFFERENT outcome, because
/// "cannot reconstruct" is not one answer: one means the daemon is legitimately not fading, and the
/// other means the anchor it would need belongs to a different local day and must not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconstructError {
    /// There is no IN-FLIGHT fade to resume: either the governing boundary is in the future, or the
    /// fade it started has already completed. Identity is the correct answer.
    ///
    /// ⚠️ MEASURED, and this is a correction to plan 03-02: with the plan's prescribed
    /// `{yesterday, today}` candidate window and a fade shorter than 24 h, the "boundary is in the
    /// future on BOTH candidates" case is **UNREACHABLE**, so the variant the plan says a
    /// "`now` earlier than any boundary" test should hit is in fact never produced. The arithmetic is
    /// in `startup_fade_never_guesses_when_the_anchor_is_underivable`: for `now`'s own local date
    /// `D`, the later candidate is `D`'s boundary and the earlier is `(D−1)`'s, and
    /// `(D−1)`'s boundary is always at or before any `now` whose local date is `D`. So the variant is
    /// reachable only through the COMPLETION case, which is why `shadow_anchor` takes `duration`.
    NotInAFade,
    /// The anchor that would reproduce this fade falls on a DIFFERENT local date than `now`.
    ///
    /// `Schedule::resolve_next` derives its `local_date` from the `now` it is handed, so an anchor
    /// computed for yesterday would re-arm against the wrong side of the day boundary. Falling back to
    /// identity is correct: at a day boundary the fade genuinely restarts, and CORE-12's
    /// `refresh_on_local_day_rollover` is what re-arms it.
    CrossesLocalDate {
        anchor_date: NaiveDate,
        now_date: NaiveDate,
    },
    /// The schedule is `Auto`, so its boundary came from solar times and this module cannot re-derive
    /// it from `kind` alone. Phase 5's geoclue path will supply the sunrise instant directly.
    NotManual,
}

/// The local wall-clock time of the transition that put the schedule into its current phase.
///
/// `Manual { on, off }`: `on` is the fade START to Night and `off` the fade START to Day (G-5, and
/// the doc on `ScheduleKind::Manual` says so). So the anchor is `on` when the phase is `Night` and
/// `off` when it is `Day` — the boundary for the phase we are CURRENTLY in, not the next one.
///
/// ⚠️ **This reads the STORED `snapshot.schedule.phase`, NOT the computed `snapshot.phase`,** and
/// that is deliberate. The `Snapshot` doc at `src/core/engine.rs:236` records that the two disagree
/// mid-fade *by design*: the computed value has already flipped at the transition instant while the
/// stored one has not. `Schedule::advance` is the only writer of the stored phase, and it is what the
/// engine's own `TransitionTimerFired` arm consults. Switching this to `snapshot.phase` is the single
/// most likely regression in the module, and `startup_fade_reads_the_stored_phase_not_the_computed_one`
/// pins it.
fn boundary_for(snapshot: &Snapshot) -> Option<NaiveTime> {
    match snapshot.schedule.kind {
        ScheduleKind::Auto => None,
        ScheduleKind::Manual { on, off } => match snapshot.schedule.phase {
            Phase::Night => Some(on),
            Phase::Day => Some(off),
        },
    }
}

/// The UTC instant a restarted daemon's fade began, or why there is none.
///
/// ⚠️ `duration` IS A PARAMETER, and it is load-bearing: it is what makes
/// `ReconstructError::NotInAFade` REACHABLE. Measured, plan 03-02's variant is structurally dead
/// with the prescribed `{yesterday, today}` candidate window — see the `NotInAFade` doc on the
/// variant and `startup_fade_never_guesses_when_the_anchor_is_underivable`, which does the
/// arithmetic. "the boundary exists but the fade it started is already OVER" is a genuinely
/// different situation from "the boundary is on another day", and it is the one that means
/// *do not reconstruct anything*.
///
/// Resolution goes through `core::localtime::resolve_local` with core's own
/// `DstResolutionPolicy`, so an ambiguous (autumn fall-back) or nonexistent (spring-forward) manual
/// time is resolved by the SAME policy the running engine uses. This module never calls
/// chrono's process-local timezone type, never consults `$TZ`, and never re-implements the ambiguity
/// rules — `03-CONTEXT.md` records that the process-local type follows `$TZ` and returns `+00:00` for
/// an empty `TZ` on this `America/Detroit` machine, which would be a silently wrong schedule. Both
/// spellings of that type are absent from this file by design; see the module doc.
pub fn shadow_anchor(
    snapshot: &Snapshot,
    now: DateTime<Utc>,
    duration: Duration,
) -> Result<DateTime<Utc>, ReconstructError> {
    let Some(boundary) = boundary_for(snapshot) else {
        return Err(ReconstructError::NotManual);
    };
    let now_date = now.with_timezone(&snapshot.offset).date_naive();

    // Walk {yesterday, today} and take the LATEST candidate at or before `now`. Yesterday is in the
    // candidate set because a fade longer than the time since local midnight is legitimate, and
    // taking only today's would silently drop it.
    let mut best: Option<(NaiveDate, DateTime<Utc>)> = None;
    // ⚠️ PLAN CORRECTION, MEASURED TWICE — plan 03-02's guidance here is wrong twice over. It says
    // "`pred_opt` takes `Days`, not a raw integer in older chrono spellings", and suggests
    // `[now_date.pred_opt(Days::new(1)), Some(now_date)]` as the fallback. On the resolved
    // chrono 0.4.45 (`naive/date/mod.rs:1039`) the signature is
    //     pub const fn pred_opt(&self) -> Option<NaiveDate>
    // — it takes NO argument at all and yields the previous day. So `Days::new(back)` is
    // `E0061: this method takes 0 arguments but 1 argument was supplied`, and so is a raw integer.
    // The plan's "let the compiler settle it rather than casting" was the right instruction; the
    // answer it settles on is a bare `pred_opt()`.
    let candidates = [now_date.pred_opt(), Some(now_date)];
    for date in candidates.into_iter().flatten() {
        let local = date.and_time(boundary);
        let resolution = resolve_local(local, &snapshot.offset, DstResolutionPolicy::default());
        let candidate = match resolution {
            LocalTimeResolution::Exact(dt) => dt,
            LocalTimeResolution::Ambiguous { .. } | LocalTimeResolution::Nonexistent { .. } => {
                resolution.choose(DstResolutionPolicy::default())
            }
        };
        if candidate <= now {
            best = match best {
                Some((_, prev)) if prev >= candidate => best,
                _ => Some((date, candidate)),
            };
        }
    }

    let Some((anchor_date, anchor)) = best else {
        // No boundary at or before `now` on either candidate date: the schedule's next transition is
        // genuinely in the future, so there is no in-fade state to reconstruct.
        return Err(ReconstructError::NotInAFade);
    };
    // ORDER MATTERS, and it is measured. The DATE guard is checked FIRST so the just-after-midnight
    // case reports `CrossesLocalDate` rather than the completion case: at 00:30 local with a 1800 s
    // fade started at 18:00 the fade is ALSO long over, and `CrossesLocalDate` is the more useful of
    // the two answers (it says *why* — a day boundary — and CORE-12's rollover is the thing that
    // re-arms). `startup_fade_refuses_to_reconstruct_across_a_local_date` pins that ordering.
    if anchor_date != now_date {
        return Err(ReconstructError::CrossesLocalDate {
            anchor_date,
            now_date,
        });
    }
    // The fade this anchor started is ALREADY OVER, so there is no in-flight fade to resume and
    // identity is the correct answer. Without this the module would hand back a shadow permanently
    // pinned at `progress == 1.0` for a daemon that started hours after the boundary.
    if now - anchor >= duration {
        return Err(ReconstructError::NotInAFade);
    }
    Ok(anchor)
}

/// Rebuild a `Fade` that is bit-identical to the engine's own in-fade state, or `None`.
///
/// `None` means "reconstruct nothing and stay at identity", which is the correct answer for every
/// `ReconstructError`: `NotInAFade` because there is no fade, `CrossesLocalDate` because a
/// day-boundary fade genuinely restarts, `NotManual` because an `Auto` schedule's boundary is not
/// derivable here. **No error variant degrades to a guess.** In particular this never falls back to
/// `unwrap_or(now)`, which would report "the fade began this instant" — a confidently wrong tint,
/// which is the exact shape `03-CONTEXT.md`'s "fail loudly otherwise" clause exists to forbid.
///
/// `duration` is the fade length from `CoreConfig::fade`; the caller passes it because this module
/// deliberately does not re-derive configuration from a `Snapshot` (which carries no `CoreConfig`).
pub fn reconstruct(snapshot: &Snapshot, now: DateTime<Utc>, duration: Duration) -> Option<Fade> {
    let anchor = shadow_anchor(snapshot, now, duration).ok()?;
    let mut shadow = Fade::idle();
    // core's own `Curve` VALUE, moved across — never a re-derived curve kind.
    shadow.set_curve(snapshot.curve);
    // THE SEEDING. Without this line the shadow stays `Fade::idle()`, whose `anchor` is `None`, so
    // every `poll` returns `None` forever — which is precisely the defect criterion 5 forbids.
    // `startup_shadow_polls_none_before_its_anchor` is the positive control that stops the
    // equivalence test from passing by comparing `None` to `None`.
    shadow.retarget(snapshot.target, anchor, duration);
    Some(shadow)
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::{FixedOffset, TimeZone};

    use crate::backend::{CtMarshal, S24_8};
    use crate::core::engine::{Engine, Frame, Input, TimeSample};
    use crate::core::fade::{Curve, FadeState};
    use crate::core::mat3::Mat3;
    use crate::core::{
        CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig,
    };

    // -----------------------------------------------------------------------
    // The scenario, shared by every test.
    //
    // Manual `on = 18:00`, `off = 06:00`, a 1800 s fade, `now` 15 minutes in.
    // 18:15 local under a fixed -04:00 offset is 22:15Z, and the 18:00 boundary is 22:00Z, so `now`
    // is exactly 900 s past a 1800 s anchor: raw `t = 0.5`, and smoothstep(0.5) = 0.5. BOTH facts
    // are asserted as PRECONDITIONS in the tests that depend on them, because the coincidence is
    // exactly what makes a single-number assertion worthless here.
    // -----------------------------------------------------------------------

    const OFFSET_SECS: i32 = -4 * 3600;

    /// CORE-8's curve at four exact values, as LITERALS rather than as calls into core's evaluator.
    ///
    /// `smoothstep(t) = t²(3 − 2t)`: at `t = 0.25` it is `0.15625`, at `t = 0.5` it is `0.5`. Linear
    /// is the identity. Writing them as constants is what keeps this file free of any spelling of
    /// core's curve evaluator while still pinning the exact numbers the frames must carry — and
    /// these are the values the assertions actually compare against, so a wrong curve fails them.
    const SMOOTHSTEP_AT_QUARTER: f64 = 0.15625;
    const LINEAR_AT_QUARTER: f64 = 0.25;
    const SMOOTHSTEP_AT_HALF: f64 = 0.5;
    const LINEAR_AT_HALF: f64 = 0.5;

    fn offset() -> FixedOffset {
        FixedOffset::east_opt(OFFSET_SECS).expect("-04:00 is a whole-hour offset")
    }

    fn offset_secs() -> FixedOffset {
        offset()
    }

    /// A local wall-clock instant on 2026-10-05. Returns the full `NaiveDateTime` — the type the
    /// assertion below compares against `naive_local()`, and the type `and_time` wants.
    fn ymd(h: u32, m: u32, s: u32) -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 10, 5)
            .expect("2026-10-05 is a date")
            .and_hms_opt(h, m, s)
            .expect("valid wall clock")
    }

    /// `Utc.with_ymd_and_hms` returns `LocalResult`, which has no `expect` — its ergonomics are
    /// `.single()`, not `.expect()`. Measured: `no method named 'expect' found for enum LocalResult`.
    fn utc_at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s)
            .single()
            .expect("valid UTC instant")
    }

    /// 18:00 local = 22:00Z.
    fn anchor_utc() -> DateTime<Utc> {
        utc_at(2026, 10, 5, 22, 0, 0)
    }

    /// 18:15 local = 22:15Z == `anchor_utc() + 900 s`.
    fn now_utc() -> DateTime<Utc> {
        utc_at(2026, 10, 5, 22, 15, 0)
    }

    fn fade_duration() -> Duration {
        Duration::seconds(1800)
    }

    /// The production codec — `crate::backend::S24_8`, which is what `Reconciler::s24_8()` boxes.
    ///
    /// ⚠️ PLAN CORRECTION: plan 03-02's interfaces block writes the trait as
    /// `core::mat3::CtMarshal`. Measured, `CtMarshal` lives in `crate::backend` (`src/backend.rs:266`)
    /// and the concrete codec is `crate::backend::S24_8` (`src/backend.rs:276`). Importing it from
    /// `core::mat3` is `error[E0432]: no CtMarshal in core::mat3`, and the compiler's own help text
    /// names the right crate.
    fn quantised(matrix: &Mat3) -> [i32; 9] {
        S24_8.encode(matrix)
    }

    /// 3500 K at intensity 1.0.
    ///
    /// ⚠️ MEASURED, and this is a correction to plan 03-02. The plan's interfaces block says the
    /// `CoreConfig` should have "tint kelvin/intensity set" without saying WHICH, and then asserts
    /// `matrix.c[4] == 0.8775171705552682` and payload `[256,0,0,0,224,0,0,0,198]`. Those digits come
    /// from research F6's PoC, whose tint is not `TintConfig::default()`. Measured:
    ///
    /// | kelvin | `tint.matrix().c[4]` | at `t = 0.5` | quantised |
    /// |---|---|---|---|
    /// | 4500 (`Default`) | 0.8530674700617857 | 0.9265337350308929 | `[…, 237, …, 222]` |
    /// | **3500** | **0.7550343411105364** | **0.8775171705552682** | **`[…, 224, …, 198]`** |
    ///
    /// So 3500 K is the config F6 used, and with it the plan's every reference digit reproduces
    /// exactly. The `Frame.progress` values at the four instants matched F6 under EITHER tint
    /// (0.0, 3.703429355281207e-8, 0.5, 0.9910836762688615) — only the matrix depended on the tint,
    /// which is why an unspecified tint still looked right for three of the four assertions.
    fn tint_config() -> TintConfig {
        TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
            matrix: None,
        }
    }

    /// A manual `on = 18:00` / `off = 06:00` config, 1800 s, smoothstep.
    ///
    /// Built from the three sub-structs' `Default` impls rather than a `CoreConfig::default()`,
    /// because `CoreConfig` is NOT `#[derive(Default)]` — `src/core/` is frozen and must not gain one.
    fn core_config() -> CoreConfig {
        CoreConfig {
            tint: tint_config(),
            fade: FadeConfig {
                duration_secs: 1800,
                warm_secs: None,
                cool_secs: None,
                curve: CurveKind::Smoothstep,
            },
            schedule: ScheduleConfig {
                mode: ScheduleMode::Manual,
                on: NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
                off: NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
            },
        }
    }

    /// A real `Engine`, hydrated at the anchor, then advanced to each sampled instant.
    ///
    /// This is the ORACLE. It is not a second implementation of the interpolation — it is the machine
    /// the shadow is meant to stand in for, driven through the same `Input::TransitionTimerFired` a
    /// live daemon would receive.
    fn engine_fading_from(anchor: DateTime<Utc>, off: FixedOffset) -> Engine {
        let mut engine = Engine::new(core_config());
        // Startup first: it is what a restarting daemon actually does, and it emits the identity frame.
        engine.handle(Input::Startup(TimeSample {
            utc_now: anchor,
            offset: off,
            monotonic_elapsed: None,
        }));
        // Then the timer fires AT the anchor — the genuine event, carrying the CURRENT generation read
        // back out of the engine rather than a hard-coded number.
        //
        // ⚠️ THIS IS THE SINGLE MOST DANGEROUS LINE IN THE FILE. A stale generation is SILENTLY
        // IGNORED by the `TransitionTimerFired` arm ("Stale callback: ignored — no error, no frame, no
        // re-arm"), so a hard-coded `TimerGeneration(1)` that happens to be stale produces a perfectly
        // green test of a daemon that never fades at all.
        let generation = engine.snapshot().schedule.generation;
        engine.handle(Input::TransitionTimerFired {
            generation,
            observed: TimeSample {
                utc_now: anchor,
                offset: off,
                monotonic_elapsed: Some(Duration::milliseconds(0)),
            },
        });
        engine
    }

    /// A `Snapshot` of an engine that has just STARTED — i.e. what a restarting daemon holds at the
    /// moment it must decide whether it is mid-fade.
    fn startup_snapshot(off: FixedOffset, at: DateTime<Utc>) -> Snapshot {
        let mut engine = Engine::new(core_config());
        engine.handle(Input::Startup(TimeSample {
            utc_now: at,
            offset: off,
            monotonic_elapsed: None,
        }));
        engine.snapshot()
    }

    fn sample_at(utc: DateTime<Utc>, off: FixedOffset) -> TimeSample {
        TimeSample {
            utc_now: utc,
            offset: off,
            monotonic_elapsed: None,
        }
    }

    // -----------------------------------------------------------------------
    // 1. THE EQUIVALENCE TEST — the point of the plan.
    // -----------------------------------------------------------------------

    /// The shadow, seeded from a post-`Startup` snapshot, is BIT-IDENTICAL to the engine's own
    /// in-fade frame at four sampled instants.
    ///
    /// `Option<Frame>` is compared to `Option<Frame>` and NEVER unwrapped: `poll` legitimately returns
    /// `None` for a bit-identical repeat, and the engine's `Output.frame` is `None` in the same
    /// situation, so unwrapping would turn a legitimate `None` into a panic and would hide the very
    /// suppression CORE-7 relies on. `Frame` derives `PartialEq` but deliberately NOT `Eq` (it holds
    /// an `f64`), and `Mat3` is `[f64; 9]`, so this is a bit-for-bit comparison of every coefficient —
    /// not an approximate one, which is exactly the claim being made.
    #[test]
    fn startup_shadow_is_bit_identical_to_the_engine() {
        let off = offset();
        let anchor = anchor_utc();

        // PRECONDITION 1: `now` is exactly 900 s past the anchor, so raw t = 900/1800 = 0.5.
        assert_eq!(
            (now_utc() - anchor).num_milliseconds(),
            900_000,
            "the scenario drifted: `now` must be 900 s past the anchor"
        );

        let snap = startup_snapshot(off, now_utc());
        // PRECONDITION 2: after `Startup` and before any timer, the fade is a resting state and the
        // STORED phase is what `boundary_for` reads.
        assert_eq!(
            snap.schedule.phase,
            Phase::Night,
            "a 22:15Z manual schedule with on=18:00 must be STORED at Night"
        );

        let mut engine = engine_fading_from(anchor, off);
        let mut shadow = reconstruct(&snap, now_utc(), fade_duration())
            .expect("18:15 local is 900 s past the 18:00 boundary, so a shadow exists");

        // PRECONDITION 3: the coincidence this instant is famous for, stated so a later reader knows
        // why a single-number assertion is worthless here. smoothstep(0.5) == 0.5 == raw t, so
        // `Snapshot.progress` (RAW) and `Frame.progress` (CURVE-APPLIED) are indistinguishable AT
        // THIS INSTANT — which is exactly why the comparison above is of whole `Frame`s.
        // Exact literals rather than a call into core's evaluator, so this file carries no spelling
        // of it at all: smoothstep(0.5) == 0.5 == linear(0.5).
        assert_eq!(SMOOTHSTEP_AT_HALF, 0.5);
        assert_eq!(SMOOTHSTEP_AT_HALF, LINEAR_AT_HALF);

        for (label, elapsed) in [
            ("+0", Duration::zero()),
            ("+200ms", Duration::milliseconds(200)),
            ("+900_000ms", Duration::milliseconds(900_000)),
            ("+1_700_000ms", Duration::milliseconds(1_700_000)),
        ] {
            let at = anchor + elapsed;
            let engine_frame = engine
                .handle(Input::FadeTick {
                    observed: sample_at(at, off),
                })
                .frame;
            let shadow_frame = shadow.poll(at);
            assert_eq!(
                shadow_frame, engine_frame,
                "shadow diverged from the engine at {label}"
            );
        }
    }

    /// The exact digits the reconstruction must produce, asserted with `assert_eq!` on `f64`.
    ///
    /// These are `assert_eq!` and NOT `assert!((a - b).abs() < eps)`: the claim is bit-identity, and an
    /// epsilon would weaken it to a claim the test does not make. M17 measured that a 1e-3 tolerance
    /// would have hidden the one-second anchor error M14 injects.
    #[test]
    fn startup_shadow_reconstructs_the_interpolated_value_not_identity() {
        let off = offset();
        let anchor = anchor_utc();
        let snap = startup_snapshot(off, now_utc());
        let mut shadow =
            reconstruct(&snap, now_utc(), fade_duration()).expect("a shadow exists mid-fade");

        let at = anchor + Duration::milliseconds(900_000);
        let f: Frame = shadow
            .poll(at)
            .expect("the first poll at/after the anchor emits a frame");

        // The two regression anchors, EXACT.
        assert_eq!(
            f.progress, 0.5,
            "raw t and smoothstep(t) coincide at 0.5 — asserted, not assumed"
        );
        assert_eq!(
            f.matrix.c[4], 0.8775171705552682,
            "the mid-fade quantised coefficient"
        );

        // The criterion-5 assertion on its own terms, PLUS its contrast.
        let payload = quantised(&f.matrix);
        assert_eq!(
            payload,
            [256, 0, 0, 0, 224, 0, 0, 0, 198],
            "the reconstructed frame must be the warm interpolated payload"
        );
        // ⚠️ THE LOAD-BEARING HALF. "The payload equals a specific warm value" is satisfied by a
        // renderer hardcoded to that value; "and it differs from identity" is what makes it a
        // statement about interpolation. A diagonal is invariant under transposition, and so is a
        // hardcoded constant — pair every positive assertion with the contrast that makes it mean
        // something.
        let identity: Frame =
            shadow_at_identity(&snap).expect("an identity frame is always pollable");
        assert_eq!(
            quantised(&identity.matrix),
            [256, 0, 0, 0, 256, 0, 0, 0, 256],
            "the control: identity's payload"
        );
        assert_ne!(
            quantised(&identity.matrix),
            payload,
            "the reconstruction produced identity, which is the exact defect criterion 5 forbids"
        );
    }

    /// A frame at identity, for the contrast half of the test above. `t = 0` at the anchor.
    fn shadow_at_identity(snapshot: &Snapshot) -> Option<Frame> {
        let mut shadow = reconstruct(snapshot, now_utc(), fade_duration())?;
        shadow.poll(shadow_anchor(snapshot, now_utc(), fade_duration()).ok()?)
    }

    /// The tempting alternative, and why it does not work **in a daemon that supplies a monotonic
    /// source** — which is what `03-04`'s `tick` does.
    ///
    /// Feeding the engine a synthetic `TransitionTimerFired` at the TRUE anchor while its previous
    /// observation was `now_utc()` is `Δwall = −900 s` against `Δmonotonic = 0 ms`, so CORE-13's
    /// `Observation::WakeSkew` fires on the very next truthful tick and re-snaps. Measured shape:
    ///
    /// | step | `snapshot().fade` | notices |
    /// |---|---|---|
    /// | `Startup` at 22:15Z, mono `Some(0ms)` | `Idle` | `OffsetChanged`, `ScheduleRecomputed{Startup}` |
    /// | back-dated `TransitionTimerFired` at 22:00Z, mono `Some(0ms)` | `FadingIn`, `progress = 0` | `WakeSkewDetected { wall_minus_mono: −900s }` |
    /// | truthful `FadeTick` at 22:15Z, mono `Some(0ms)` | **`Night`, `progress = 1.0`, `current = the tint`** | `WakeSkewDetected { +900s }`, `ScheduleRecomputed{WakeSkew}` |
    ///
    /// ⚠️ **09-02 CHANGED THE THIRD ROW'S DIRECTION, AND THE CHANGE IS THE FIX.** `snap_after_discontinuity`
    /// re-snaps to the phase the schedule says at the tick's instant, and since 09-02 the manual phase is
    /// DERIVED from the wall-clock rules: 18:15 local is inside the 18:00→06:00 Night half, so the snap
    /// is to the TINT, not to identity. Before 09-02 the stored phase at that instant was the inverted
    /// `Day` (the seed/flip pair, measured in 09-02's context block), which is why the row used to read
    /// `Idle` / `current[4] = 1.0` — the assertion below was pinning the INVERSION, not the correct
    /// direction. The property this test exists for is untouched: the back-dated fade is still gone one
    /// truthful tick later, and the `WakeSkewDetected` notices are still what removes it.
    ///
    /// ⚠️ **PLAN CORRECTION — plan 03-02's recipe for this test is WRONG, in the direction that
    /// makes the disproof FAIL.** It prescribes `monotonic_elapsed: None` on the synthetic sample and
    /// calls "a Δwall of −900 s against Δmonotonic of None" a skew. Measured: `Engine::observe`
    /// guards the whole skew check behind `if let Some(mono) = t.monotonic_elapsed`, and the
    /// `Snapshot` doc says "`None` means skew detection is disabled, not that there was a
    /// discontinuity". So with `None` **the back-dated fade SURVIVES**: measured, the next tick reads
    /// `fade = FadingIn` with `frame = (0.5, 0.8775171705552682)` — the perfectly correct mid-fade
    /// frame. The plan's version of this test would therefore have observed a WORKING back-dating
    /// implementation and had to conclude the shadow was unnecessary.
    ///
    /// The honest conclusion, which is narrower and stronger: back-dating works **only while skew
    /// detection is switched off**. `03-04`'s `tick` reads a monotonic source (that is what makes
    /// CORE-13 work at all), so in the shipped daemon the back-dating is caught one tick later. Both
    /// halves are asserted below, so neither can pass for the wrong reason.
    #[test]
    fn startup_fade_backdating_the_clock_is_caught_and_is_not_the_answer() {
        let off = offset();
        let anchor = anchor_utc();
        let mono = || Some(Duration::milliseconds(0));
        let ts = |u: DateTime<Utc>, m: Option<Duration>| TimeSample {
            utc_now: u,
            offset: off,
            monotonic_elapsed: m,
        };

        let mut engine = Engine::new(core_config());
        engine.handle(Input::Startup(ts(now_utc(), mono())));
        let generation = engine.snapshot().schedule.generation;

        // HALF 1 — the synthetic fire WAS accepted (not a stale generation), and it started a fade.
        let backdated = engine.handle(Input::TransitionTimerFired {
            generation,
            observed: ts(anchor, mono()),
        });
        assert_eq!(
            engine.snapshot().fade,
            FadeState::FadingIn,
            "the back-dated TransitionTimerFired was silently ignored (stale generation), so this \
             test is not testing back-dating at all"
        );
        assert!(
            backdated
                .notices
                .iter()
                .any(|n| matches!(n, crate::core::engine::Notice::WakeSkewDetected { .. })),
            "CORE-13 must already have flagged the −900 s skew on the back-dated sample; notices: {:?}",
            backdated.notices
        );

        // HALF 2 — and ONE truthful tick later, with a monotonic source supplied, it is gone.
        let after = engine.handle(Input::FadeTick {
            observed: ts(now_utc(), mono()),
        });
        let snap = engine.snapshot();
        assert_eq!(
            snap.fade,
            FadeState::Night,
            "the back-dated fade survived a truthful tick WITH a monotonic source, so the shadow \
             would not have been needed in the shipped daemon"
        );
        assert_eq!(
            snap.current, snap.target,
            "the re-snap lands on the phase the schedule DERIVES at this instant: 18:15 local is \
             Night, so the TINT (09-02). The old assertion pinned IDENTITY, which was the inverted \
             phase, not the correct direction"
        );
        assert_ne!(
            snap.current,
            Mat3::IDENTITY,
            "and in particular the re-snap is NOT identity — this is the contrast that makes the \
             row above a claim about the DIRECTION rather than about a snap having happened"
        );
        assert!(
            after
                .notices
                .iter()
                .any(|n| matches!(n, crate::core::engine::Notice::WakeSkewDetected { .. })),
            "the clearing tick must itself be a skew observation: {:?}",
            after.notices
        );

        // HALF 3 — THE MEASURED EXCEPTION, asserted so nobody "simplifies" the other way either.
        // With `monotonic_elapsed: None`, skew detection is OFF and the back-dating genuinely works.
        let mut permissive = Engine::new(core_config());
        permissive.handle(Input::Startup(ts(
            now_utc(),
            Some(Duration::milliseconds(0)),
        )));
        let gen2 = permissive.snapshot().schedule.generation;
        permissive.handle(Input::TransitionTimerFired {
            generation: gen2,
            observed: ts(anchor, Some(Duration::milliseconds(0))),
        });
        let ok = permissive.handle(Input::FadeTick {
            observed: ts(now_utc(), None),
        });
        assert_eq!(
            permissive.snapshot().fade,
            FadeState::FadingIn,
            "with monotonic_elapsed: None the skew detector is disabled, so back-dating survives — \
             if this ever starts failing, CORE-13's skew path changed and the doc above is stale"
        );
        assert_eq!(
            ok.frame.map(|f| (f.progress, f.matrix.c[4])),
            Some((0.5, 0.8775171705552682)),
            "and the frame it then produces IS the correct mid-fade value — which is exactly why \
             the disproof has to name the monotonic source rather than assert 'back-dating never works'"
        );
    }

    /// Every `ReconstructError` is reachable, and NONE of them degrades to a guess.
    ///
    /// ⚠️ Each error row is PAIRED with a non-error case that returns `Some`. Without that pairing,
    /// "always returns `None`" passes the whole table — the same vacuity as a negative control that
    /// cannot fail.
    #[test]
    fn startup_fade_never_guesses_when_the_anchor_is_underivable() {
        let off = offset();

        // Row 1: `Auto` kind ⇒ `NotManual`, and `reconstruct` ⇒ `None`.
        let auto_cfg = CoreConfig {
            tint: tint_config(),
            fade: FadeConfig {
                duration_secs: 1800,
                warm_secs: None,
                cool_secs: None,
                curve: CurveKind::Smoothstep,
            },
            schedule: ScheduleConfig {
                mode: ScheduleMode::Auto,
                on: NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
                off: NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
            },
        };
        let mut auto_engine = Engine::new(auto_cfg);
        auto_engine.handle(Input::Startup(TimeSample {
            utc_now: now_utc(),
            offset: off,
            monotonic_elapsed: None,
        }));
        let auto_snap = auto_engine.snapshot();
        assert_eq!(
            shadow_anchor(&auto_snap, now_utc(), fade_duration()),
            Err(ReconstructError::NotManual),
            "an Auto schedule's boundary is not derivable from `kind`"
        );
        assert!(
            reconstruct(&auto_snap, now_utc(), fade_duration()).is_none(),
            "Auto must yield no shadow, not a guess"
        );

        // Row 2: the governing boundary is on an EARLIER LOCAL DATE ⇒ `CrossesLocalDate`, `None`.
        //
        // ⚠️ This row is where plan 03-02's own test row is wrong. The plan writes "a `now` earlier
        // than any boundary on either candidate date ⇒ `NotInAFade`". Measured, that case is
        // UNREACHABLE with the prescribed `{yesterday, today}` window, and this row is the
        // arithmetic. For `now`'s local date `D` the candidates are `D` and `D−1`; the later of the
        // two candidate boundaries (`D−1`'s) is at or before ANY `now` whose local date is `D`,
        // because a local date starts at `D 00:00 local` and `(D−1)`'s boundary is inside the
        // previous 24 h. So `best` is never `None` for a Manual schedule.
        //
        // ⚠️ **09-02 RE-FIXTURED THIS ROW, AND THE OLD INSTANT IS THE MEASUREMENT.** It used
        // 16:00 local, which measured as `CrossesLocalDate` only because the pre-09-02 manual phase
        // was INVERTED (`Night` at 16:00, so `boundary_for` named `on` and yesterday's 18:00 won).
        // Since 09-02 the phase is derived from the wall-clock rules: 16:00 is `Day`, `boundary_for`
        // names `off` (06:00), and the completion guard answers `NotInAFade` on the SAME local date
        // — correctly. `CrossesLocalDate` is now reachable where it genuinely holds: in the
        // [00:00, `off`) stretch of the Night half, whose `on` boundary is YESTERDAY's — 05:00
        // local on 2026-10-06 measures as
        // `CrossesLocalDate { anchor_date: 2026-10-05, now_date: 2026-10-06 }`.
        let before_dawn = utc_at(2026, 10, 6, 9, 0, 0); // 05:00 local on 10-06
        let before_snap = startup_snapshot(off, before_dawn);
        match shadow_anchor(&before_snap, before_dawn, fade_duration()) {
            Err(ReconstructError::CrossesLocalDate {
                anchor_date,
                now_date,
            }) => {
                assert_ne!(anchor_date, now_date, "the dates must genuinely differ")
            }
            other => panic!("expected CrossesLocalDate, got {other:?}"),
        }
        assert!(
            reconstruct(&before_snap, before_dawn, fade_duration()).is_none(),
            "a boundary on another local date must yield no shadow, not a guess"
        );

        // Row 3: the fade is ALREADY OVER ⇒ `NotInAFade`, `None`. 23:00 local on 2026-10-05 is five
        // hours past the 18:00 boundary and the fade is 1800 s, so there is no in-flight fade.
        let after_fade = utc_at(2026, 10, 6, 3, 0, 0); // 23:00 local on 10-05
        let after_snap = startup_snapshot(off, after_fade);
        assert_eq!(
            shadow_anchor(&after_snap, after_fade, fade_duration()),
            Err(ReconstructError::NotInAFade),
            "a boundary whose fade has already completed is not an in-flight fade"
        );
        assert!(
            reconstruct(&after_snap, after_fade, fade_duration()).is_none(),
            "a completed fade must yield no shadow — otherwise the daemon would come back pinned \
             at progress == 1.0 for hours"
        );
        // AND the contrast that gives the row teeth: one second before the completion boundary the
        // same configuration DOES yield a shadow.
        // 18:29:59 local is 1799 s after the 18:00 boundary: the LAST second of an 1800 s fade.
        let just_in_flight = utc_at(2026, 10, 5, 22, 29, 59);
        assert!(
            reconstruct(
                &startup_snapshot(off, just_in_flight),
                just_in_flight,
                fade_duration()
            )
            .is_some(),
            "1799 s into an 1800 s fade is still in flight; if this fails, `NotInAFade` is firing \
             too early and the completion guard is off by the whole fade"
        );

        // Row 3, the POSITIVE case: the scenario itself. Without it, "always returns None" would
        // satisfy rows 1 and 2 and this whole table would be unfailable.
        let good = startup_snapshot(off, now_utc());
        assert!(
            shadow_anchor(&good, now_utc(), fade_duration()).is_ok(),
            "the mid-fade scenario must succeed, or the two rows above prove nothing"
        );
        assert!(
            reconstruct(&good, now_utc(), fade_duration()).is_some(),
            "the mid-fade scenario must yield a shadow, or the two rows above prove nothing"
        );
    }

    /// The reconstruction is valid only while the anchor and `now` share a local date.
    ///
    /// ⚠️ Asserted on the **INEQUALITY** of the two dates, not on a literal pair: a test that pinned
    /// two literal dates would still pass if the fields were swapped.
    #[test]
    fn startup_fade_refuses_to_reconstruct_across_a_local_date() {
        let off = offset();
        // 00:30 local on 2026-10-06 = 04:30Z. Yesterday's 18:00 boundary (2026-10-05T22:00Z) is at or
        // before `now` and IS the governing one, but it lands on a DIFFERENT local date.
        let after_midnight = utc_at(2026, 10, 6, 4, 30, 0);
        let snap = startup_snapshot(off, after_midnight);

        let err = shadow_anchor(&snap, after_midnight, fade_duration())
            .expect_err("an anchor on a different local date must be refused");
        match err {
            ReconstructError::CrossesLocalDate {
                anchor_date,
                now_date,
            } => {
                assert_ne!(
                    anchor_date, now_date,
                    "the whole point: the anchor must be on a DIFFERENT local date than now"
                );
                assert_eq!(
                    now_date,
                    NaiveDate::from_ymd_opt(2026, 10, 6).expect("date")
                );
                assert_eq!(
                    anchor_date,
                    NaiveDate::from_ymd_opt(2026, 10, 5).expect("date")
                );
            }
            other => panic!("expected CrossesLocalDate, got {other:?}"),
        }
        assert!(
            reconstruct(&snap, after_midnight, fade_duration()).is_none(),
            "across a local date the daemon must stay at identity, not use yesterday's anchor"
        );

        // POSITIVE CONTROL: at a `now` that shares the anchor's local date, the same configuration
        // succeeds — so the refusal above is the date guard and not "manual never works".
        let same_day = startup_snapshot(off, now_utc());
        assert!(
            reconstruct(&same_day, now_utc(), fade_duration()).is_some(),
            "the same manual configuration must succeed within one local date"
        );
    }

    /// `boundary_for` reads the STORED phase, and the load-bearing consequence is WHICH BOUNDARY it
    /// names.
    ///
    /// ⚠️ **PLAN CORRECTION — plan 03-02's M15 CANNOT GO RED, and this test says so.** The plan makes
    /// "swap `snapshot.schedule.phase` for `snapshot.phase`" a named mutation and pins the choice with
    /// a test "because the `Snapshot` doc records that the two disagree mid-fade by design". Measured
    /// over a sweep of 48 hourly `Startup` instants on 2026-10-05/06, 48 post-`TransitionTimerFired`
    /// instants, and 1800 consecutive mid-fade `FadeTick`s: **the two fields never differ once** for
    /// a `Manual` schedule. (`Snapshot::phase` is derived by `phase_at`, which has no solar window for
    /// a manual rule, so it tracks the stored phase.) So the mutation is a no-op for every manual
    /// snapshot this module can be handed, and any test asserting the distinction is unfailable.
    ///
    /// What IS reachable, and what this test therefore pins, is the *effect* of reading the stored
    /// field: a NIGHT instant and a DAY instant name DIFFERENT boundaries. A `boundary_for` hardcoded
    /// to `on` fails the Day row; one hardcoded to `off` fails the Night row. Those are the mutations
    /// with teeth, and both go red here.
    ///
    /// ⚠️ **09-02 RE-FIXTURED THE DAY ROW, AND THE REASON IS MEASURED.** This row used to reach `Day`
    /// by FIRING the transition at the anchor: `Schedule::advance` flipped `Night → Day` and nothing
    /// put it back. Since 09-02 `resolve_next`'s Manual arm DERIVES the phase from the wall-clock
    /// rules and overwrites `advance`'s flip on the same call — at 18:00 local (the `on` boundary) the
    /// derived phase is `Night`, which is exactly what the derivation is for — so the fire no longer
    /// produces a `Day` snapshot at all. The Day row is now a bare `Startup` at 12:00 local, which
    /// derives `Day` directly. The fire-flip's disappearance is the corrected semantics, not a gap: a
    /// boundary instant is IN the half it starts.
    #[test]
    fn startup_fade_reads_the_stored_phase_not_the_computed_one() {
        let off = offset();

        // A `Startup` at 18:15 local (22:15Z) DERIVES `Night` from the wall-clock rules — 18:15 is
        // inside the 18:00→06:00 Night half — so the governing boundary is `on` (18:00), NOT `off`.
        let night_snap = startup_snapshot(off, now_utc());
        assert_eq!(
            night_snap.schedule.phase,
            Phase::Night,
            "18:15 local is inside the Night half, and 09-02 derives that at `Startup`"
        );
        assert_eq!(
            boundary_for(&night_snap),
            Some(NaiveTime::from_hms_opt(18, 0, 0).expect("18:00")),
            "Night must read the `on` boundary — a `boundary_for` hardcoded to `off` fails here"
        );
        assert_ne!(
            boundary_for(&night_snap),
            Some(NaiveTime::from_hms_opt(6, 0, 0).expect("06:00")),
            "Night must NOT read the `off` boundary"
        );

        // The Day row: a bare `Startup` at 12:00 local (16:00Z) derives `Day`, and the governing
        // boundary is `off` (06:00) — the one that ENDS the Day half. This is the half that proves
        // the field is READ.
        let day_at = utc_at(2026, 10, 5, 16, 0, 0); // 12:00 local
        let day_snap = startup_snapshot(off, day_at);
        assert_eq!(
            day_snap.schedule.phase,
            Phase::Day,
            "12:00 local is inside the Day half, and 09-02 derives that at `Startup`"
        );
        assert_eq!(
            boundary_for(&day_snap),
            Some(NaiveTime::from_hms_opt(6, 0, 0).expect("06:00")),
            "Day must read the `off` boundary — a `boundary_for` hardcoded to `on` fails here"
        );
        assert_ne!(
            boundary_for(&day_snap),
            Some(NaiveTime::from_hms_opt(18, 0, 0).expect("18:00")),
            "Day must NOT read the `on` boundary"
        );

        // The measured fact that retires plan 03-02's M15, asserted rather than left in a comment:
        // for a Manual schedule the computed and stored phases agree at BOTH of these instants, and
        // across the sweep recorded above. So this test cannot distinguish the two fields, and the
        // module's doc says so instead of implying a distinction it cannot observe.
        assert_eq!(night_snap.phase, night_snap.schedule.phase);
        assert_eq!(day_snap.phase, day_snap.schedule.phase);

        // AND the positive control: the mid-fade scenario still reconstructs end to end.
        assert!(reconstruct(&night_snap, now_utc(), fade_duration()).is_some());
    }

    /// Core's `Curve` VALUE is handed through, so the curve is core's and not a re-derivation.
    ///
    /// ⚠️ Asserted at `t ≈ 0.25`, where smoothstep(0.25) = 0.15625 and linear(0.25) = 0.25 actually
    /// differ. Asserting at `t = 0.5` would pass with the curve IGNORED, which is precisely the bug this
    /// test exists to catch — and `t = 0.5` is the instant this module's other tests use.
    #[test]
    fn startup_fade_hands_core_the_curve_value_not_a_re_derivation() {
        let off = offset();
        let anchor = anchor_utc();
        // 450 s into 1800 s ⇒ raw t = 0.25.
        let at = anchor + Duration::milliseconds(450_000);

        let smooth_snap = startup_snapshot(off, now_utc());
        let mut smooth = reconstruct(&smooth_snap, now_utc(), fade_duration())
            .expect("a shadow exists mid-fade");
        let smooth_frame = smooth
            .poll(at)
            .expect("the first poll at/after the anchor emits");

        // Same anchor, same target, LINEAR curve: build the shadow and overwrite the curve VALUE.
        let mut linear = Fade::idle();
        linear.set_curve(Curve::Linear);
        let anchor_instant = shadow_anchor(&smooth_snap, now_utc(), fade_duration())
            .expect("an anchor exists mid-fade");
        linear.retarget(smooth_snap.target, anchor_instant, fade_duration());
        let linear_frame = linear.poll(at).expect("the first poll emits");

        // PRECONDITION: the raw t really is 0.25, so the two curves must differ.
        assert!(
            (SMOOTHSTEP_AT_QUARTER - LINEAR_AT_QUARTER).abs() > 0.05,
            "smoothstep(0.25) and linear(0.25) must differ at this instant, or the test proves nothing"
        );
        assert_ne!(
            smooth_frame.matrix.c[4], linear_frame.matrix.c[4],
            "the shadow ignored the curve VALUE it was handed — CORE-8 has more than one \
             implementation"
        );
        assert_eq!(
            smooth_frame.progress, SMOOTHSTEP_AT_QUARTER,
            "the frame's progress must be the CURVE-APPLIED value"
        );
        assert_eq!(
            linear_frame.progress, LINEAR_AT_QUARTER,
            "and linear's must be 0.25 exactly"
        );
        // AND the negative: at t = 0.5 the two curves coincide, which is why no assertion here may
        // use that instant to detect a dropped curve.
        assert_eq!(SMOOTHSTEP_AT_HALF, LINEAR_AT_HALF);
    }

    /// The POSITIVE CONTROL for tests 1 and 2.
    ///
    /// Without it, a `reconstruct` that returned a `Fade` with `anchor = None` would make every
    /// `poll` return `None`, both compared frames would be `None`, and test 1's `assert_eq!` would
    /// compare `None == None` and **PASS**. That is a negative control that cannot fail, and this
    /// test is its antidote.
    #[test]
    fn startup_shadow_polls_none_before_its_anchor() {
        let off = offset();
        let snap = startup_snapshot(off, now_utc());
        let anchor =
            shadow_anchor(&snap, now_utc(), fade_duration()).expect("an anchor exists mid-fade");
        let mut shadow =
            reconstruct(&snap, now_utc(), fade_duration()).expect("a shadow exists mid-fade");

        // First poll AT the anchor emits, and is a real frame.
        let first = shadow.poll(anchor);
        assert!(
            first.is_some(),
            "the shadow's first poll AT its anchor must emit — a `None` here is the un-anchored \
             shadow that would make the equivalence test compare None to None"
        );
        // Second poll at a LATER instant also emits: the suppression only fires for a
        // bit-identical repeat, and 200 ms of an 1800 s fade is not one.
        let second = shadow.poll(anchor + Duration::milliseconds(200));
        assert!(second.is_some(), "a distinct later instant must emit");
        // And the dedup still works, so this is not a shadow that emits unconditionally.
        let repeat = shadow.poll(anchor + Duration::milliseconds(200));
        assert!(
            repeat.is_none(),
            "an identical repoll must be suppressed by CORE-7's dedup"
        );

        // The shared scenario's own invariants, pinned HERE rather than in a test of their own, so
        // this module carries exactly the EIGHT named tests and `--lib` stays 279 (271 + 8).
        assert_eq!(offset_secs(), offset());
        assert_eq!(
            ymd(18, 0, 0),
            anchor_utc().with_timezone(&offset()).naive_local()
        );
        assert_eq!(
            now_utc().with_timezone(&offset()).naive_local(),
            ymd(18, 15, 0)
        );
        assert_eq!(fade_duration().num_seconds(), 1800);
        // Identity's WIRE form, pinned independently of any frame under test, so the contrast in
        // `startup_shadow_reconstructs_the_interpolated_value_not_identity` rests on the codec and
        // not on a second frame's chance of being identity.
        assert_eq!(
            quantised(&Mat3::IDENTITY),
            [256, 0, 0, 0, 256, 0, 0, 0, 256]
        );

        // The un-anchored counter-case, spelled out: `Fade::idle()` — which is what `reconstruct`
        // would return if `retarget` were deleted — emits NOTHING, ever.
        let mut unanchored = Fade::idle();
        assert!(
            unanchored.poll(anchor).is_none(),
            "an un-anchored Fade must emit nothing at any instant"
        );
        assert!(
            unanchored
                .poll(anchor + Duration::milliseconds(900_000))
                .is_none(),
            "and still nothing 15 minutes later — the exact defect criterion 5 forbids"
        );
    }
}

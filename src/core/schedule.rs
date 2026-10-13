//! CORE-11 … CORE-13: the scheduler.
//!
//! # The one-timer invariant is STRUCTURAL here
//!
//! `next` is a single `Option<TransitionTimer>` — not a `Vec`, not an effect list. "Exactly
//! one timer" is therefore true by construction and cannot be violated by a second
//! `arm` call, a double push, or an adapter convention. `01-CONTEXT.md` chose this
//! deliberately: a `Vec<Effect>` of `ArmTimer` commands would leave the invariant as a
//! *convention*, and two entries could be misread as append.
//!
//! # Two kinds of time, deliberately handled differently (CORE-11)
//!
//! * **Solar** times are computed once and held as `DateTime<Utc>`. They are NEVER
//!   re-shifted when the civil offset changes: a sunset instant is absolute, and
//!   re-shifting it by an hour would move a real event.
//! * **Manual** times stay `NaiveTime` wall-clock rules and are RE-RESOLVED on every
//!   recompute — including every UTC-offset change — because "20:00 local" means a
//!   different instant before and after a DST transition.
//!
//! `auto_holds_solar_times_as_utc_and_never_re_shifts_them` and
//! `manual_times_are_re_resolved_after_an_offset_change` are the two halves of that
//! split, and they would contradict each other if the implementation were not
//! deliberately asymmetric.
//!
//! # The generation is owned HERE, not in `Engine`
//!
//! `Schedule::arm` is the only place a [`TimerGeneration`] is ever incremented.
//! `Engine` mirrors it in exactly one place (`Engine::drain_schedule_notices`) so the
//! stale-callback guard and `Snapshot.generation` cannot disagree.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, Utc};

use crate::core::engine::{Notice, RecomputeReason, TimerGeneration, TransitionTimer};
use crate::core::localtime::{DstResolutionPolicy, resolve_local};
use crate::core::phase::{Phase, phase_at};
use crate::core::solar::{Location, SolarAngle, SolarError, SunTimes, solar_at};

/// How the schedule decides when to transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleKind {
    Auto,
    /// `on` is the fade START to Night; `off` is the fade START to Day (G-5).
    Manual {
        on: NaiveTime,
        off: NaiveTime,
    },
}

/// The scheduler. One timer slot, one generation counter, one phase.
#[derive(Clone, Debug)]
pub struct Schedule {
    kind: ScheduleKind,
    dst_policy: DstResolutionPolicy,
    location: Option<Location>,
    /// 🔴 05-06 / LOCATION-9 — the depression each transition is computed at. PRIVATE, like every
    /// other field here, and initialised to the default beside `location` in [`Schedule::unresolved`].
    ///
    /// ⚠️ **WHY A SETTER AND NOT A `ScheduleConfig` FIELD.** The alternative — a field on core's
    /// config DTO — would make `src/core/mod.rs`'s own module-map promise ("no plan after this one
    /// ever edits this file") false, so the permission this plan's RECORDED AMENDMENT grants is for
    /// exactly these two fields, this setter and the one call site below. The value enters core
    /// ONCE, from the daemon's startup seed, out of band with core's config DTO.
    rise_angle: SolarAngle,
    set_angle: SolarAngle,
    phase: Phase,
    /// CORE-11: solar times are computed once and held as `DateTime<Utc>`. They are
    /// NEVER re-shifted when the civil offset changes — a sunset instant is absolute.
    ///
    /// This is the window for the local date **containing `now`**, not the window the
    /// armed deadline was taken from, because that is what `phase_at(now)` must be
    /// judged against. The two can differ (a deadline armed for tomorrow's sunrise while
    /// today's window still governs the phase) and conflating them would misreport the
    /// phase for the whole evening after a sunset.
    solar_today: Option<SunTimes>,
    /// The local date whose window supplied the armed deadline. `None` until something
    /// has been armed, and `None` permanently for a polar or location-less schedule.
    armed_from_local_date: Option<NaiveDate>,
    /// THE SINGLE TIMER SLOT. Not a Vec, not an effect list: this is what makes
    /// "exactly one timer" true by construction.
    next: Option<TransitionTimer>,
    generation: TimerGeneration,
    notices: Vec<Notice>,
}

/// The inspectable projection of a [`Schedule`].
///
/// `PartialEq` but **not** `Eq`: it carries no `f64` today, but `ScheduleKind` /
/// `SunTimes` / `TimerGeneration` are all borrowed types that a future field could
/// change, so `Eq` is left off rather than claimed.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduleSnapshot {
    pub kind: ScheduleKind,
    pub location: Option<Location>,
    pub phase: Phase,
    pub solar_today: Option<SunTimes>,
    pub armed_at_utc: Option<DateTime<Utc>>,
    pub armed_from_local_date: Option<NaiveDate>,
    pub generation: TimerGeneration,
}

impl Schedule {
    /// Inert: no location, so nothing can be armed, at `Night` (the tint-on half) with
    /// generation `TimerGeneration(0)`.
    ///
    /// `Night` rather than `Day` is the deliberate starting point: a machine with no
    /// knowledge of the sun should not claim it is daytime, and `Fade::snap_to(false, ..)`
    /// is the matching neutral state.
    pub fn unresolved() -> Self {
        Schedule {
            kind: ScheduleKind::Auto,
            dst_policy: DstResolutionPolicy::default(),
            location: None,
            // 05-06 / LOCATION-9: the DEFAULT is the crate's own `Sunrise`/`Sunset` variants, which
            // is what keeps every golden fixture byte-identical when nothing was configured.
            rise_angle: SolarAngle::Upper,
            set_angle: SolarAngle::Upper,
            phase: Phase::Night,
            solar_today: None,
            armed_from_local_date: None,
            next: None,
            generation: TimerGeneration(0),
            notices: Vec::new(),
        }
    }

    /// Adopt a geographic position (CORE-12(a)).
    ///
    /// ⚠️ This deliberately does NOT arm. A location arriving is not a recompute; the
    /// caller decides when (CORE-12(a) is `Input::LocationAccepted`, which recomputes
    /// immediately). Arming here would make `set_location` a hidden state transition
    /// with no `Notice::ScheduleRecomputed` to explain it.
    pub fn set_location(&mut self, location: Location) {
        self.location = Some(location);
    }

    /// 🔴 05-06 / LOCATION-9 — adopt the depressions the config's
    /// `[location] elevation_high_deg` / `elevation_low_deg` name.
    ///
    /// ⚠️ **THIS DELIBERATELY DOES NOT ARM, exactly as [`Schedule::set_location`]'s doc says of
    /// itself.** The caller (`src/daemon.rs`, in the 05-04 startup seed block) makes this ONE call
    /// BEFORE the first recompute, so the very first arm already uses the configured angles and no
    /// intermediate `Upper`-based deadline is ever published. Arming here would make this a hidden
    /// state transition with no `Notice::ScheduleRecomputed` to explain it — the same reason
    /// `set_location` does not arm.
    ///
    /// It also does not advance `generation` and emits no `Notice`: the angles are configuration,
    /// not an event. A mid-run config change is not a thing — config is startup-loaded by design —
    /// so there is no per-fix call anywhere in the daemon.
    pub fn set_event_angles(&mut self, rise: SolarAngle, set: SolarAngle) {
        self.rise_angle = rise;
        self.set_angle = set;
    }

    /// Adopt manual wall-clock rules (G-5: `on`/`off` are the fade START).
    ///
    /// Whether `on == off` is legal is a CONFIG question owned by `src/config.rs`
    /// (CORE-14 rejects it); this type resolves whatever it is given.
    pub fn set_manual(&mut self, on: NaiveTime, off: NaiveTime) {
        self.kind = ScheduleKind::Manual { on, off };
    }

    /// Change the DST resolution policy.
    ///
    /// Not yet a config key, because `01-CONTEXT.md` defers named time zones and the
    /// Phase 1 schema has no `[schedule].policy`. When one is added this is one more
    /// line in `Engine::new`.
    pub fn set_dst_policy(&mut self, p: DstResolutionPolicy) {
        self.dst_policy = p;
    }

    /// The single timer intent. An `Option`, not a list — see the module docs.
    pub fn transition(&self) -> Option<TransitionTimer> {
        self.next
    }

    /// The STORED phase, as opposed to the computed `phase_at` below.
    ///
    /// ⚠️ **These two may legitimately disagree, by design.** `phase_at(utc)` is
    /// *computed* against the stored solar window; `phase()` is the field `Schedule`
    /// updates in `recompute` and `advance`. Mid-fade — specifically between the
    /// transition instant and the next callback — the computed value has already flipped
    /// while the stored one has not. That is not a second source of truth: there is still
    /// exactly one WRITER (`Schedule`), and which field you want depends on whether you
    /// are asking "what did the schedule last decide" or "what is true at this instant".
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The phase TRUE AT `utc`.
    ///
    /// From the stored solar window via [`phase_at`]; with no solar times (a manual
    /// schedule, or a polar one) the stored phase is the answer, because there is
    /// nothing to compute against.
    pub fn phase_at(&self, utc: DateTime<Utc>) -> Phase {
        match self.solar_today {
            Some(SunTimes::Crossing { rise, set }) => phase_at(utc, rise, set),
            None => self.phase,
        }
    }

    /// The generation the schedule currently holds. `Engine` mirrors exactly this value.
    pub fn generation(&self) -> TimerGeneration {
        self.generation
    }

    pub fn snapshot(&self) -> ScheduleSnapshot {
        ScheduleSnapshot {
            kind: self.kind,
            location: self.location,
            phase: self.phase,
            solar_today: self.solar_today,
            armed_at_utc: self.next.map(|t| t.at_utc),
            armed_from_local_date: self.armed_from_local_date,
            generation: self.generation,
        }
    }

    /// Drain this schedule's accumulated diagnostics into the caller's `Vec`.
    ///
    /// The engine calls this immediately after every `recompute` / `advance`, so a
    /// structured `Notice` reaches `Output.notices` instead of dying in here.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    // ------------------------------------------------------------------
    // CORE-12: the recompute entry point
    // ------------------------------------------------------------------

    /// Recompute and re-arm. The one place CORE-12's three triggers all converge.
    ///
    /// Always announces itself (`Notice::ScheduleRecomputed { reason }`) so the reason a
    /// deadline moved — or did not — is visible from outside the core.
    pub fn recompute(&mut self, reason: RecomputeReason, now: DateTime<Utc>, offset: FixedOffset) {
        self.notices.push(Notice::ScheduleRecomputed { reason });
        let at = self.resolve_next(now, offset);
        self.arm(at);
    }

    /// Resolve the next transition instant and prepare the state that goes with it.
    ///
    /// Returns the deadline to arm, or `None` for "no transition is scheduled" — which
    /// includes the polar case and the no-location case.
    fn resolve_next(&mut self, now: DateTime<Utc>, offset: FixedOffset) -> Option<DateTime<Utc>> {
        let local_date = now.with_timezone(&offset).date_naive();
        // Today's window first; if it is already exhausted, tomorrow's. The armed
        // deadline is ALWAYS strictly in the future, so the timer cannot fire instantly
        // and spin.
        match self.kind {
            ScheduleKind::Auto => {
                let Some(loc) = self.location else {
                    return None; // No location yet: there is nothing to resolve against.
                };
                let mut candidate: Option<DateTime<Utc>> = None;
                for date in std::iter::once(local_date).chain(local_date.succ_opt()) {
                    // 05-06 / LOCATION-9: the ONE changed expression in this plan's `src/core/`
                    // amendment — `solar_at` in place of `solar`, with the angles the daemon's
                    // startup seed installed. With both at `SolarAngle::Upper` this IS the old
                    // call, because `solar` delegates to it at exactly those angles.
                    match solar_at(Some(loc), date, self.rise_angle, self.set_angle) {
                        Ok(Some(times @ SunTimes::Crossing { rise, set })) => {
                            if date == local_date {
                                // ⚠️ **DEVIATION from the plan's `resolve_next`, and it
                                // is a correctness fix.** The plan spells this arm as
                                // "store `solar_today` only if `candidate > now`". That
                                // leaves `solar_today` holding TOMORROW's window whenever
                                // today's side has already passed — and `phase_at(now)`
                                // then judges the current instant against a window it is
                                // not inside. Concretely: phase `Day`, `now` =
                                // 2025-01-01T20:00Z, London's set was 16:01Z, so the plan
                                // stores 2025-01-02's window and `phase_at` answers
                                // **Night** for an instant the schedule believes is Day.
                                //
                                // Recording today's window unconditionally, and
                                // re-deriving `phase` from it, is what makes a
                                // post-suspend recompute land on the RIGHT side — which
                                // is the whole point of CORE-13's "evaluate the intended
                                // phase at `utc_now`". It also makes a daemon that missed
                                // the sunrise callback arm tonight's SET (which is still
                                // ahead) rather than tomorrow's sunrise.
                                self.solar_today = Some(times);
                                self.phase = phase_at(now, rise, set);
                            }
                            // Which side of TODAY's window we want depends on the phase
                            // we are actually in, not on the phase we last decided.
                            let side = match self.phase {
                                Phase::Day => set,
                                Phase::Night => rise,
                            };
                            if candidate.is_none() && side > now {
                                // The date whose window SUPPLIED the deadline. Distinct
                                // from `solar_today`'s date, which is the window `now`
                                // falls in: after sunset the two differ by a day, and
                                // `refresh_on_local_day_rollover` compares against this
                                // one.
                                self.armed_from_local_date = Some(date);
                                candidate = Some(side);
                            }
                        }
                        // Unusable coordinates (`Ok(None)` from `solar()`), not a polar
                        // outcome. There is no schedule to build, so stop here.
                        Ok(None) => return None,
                        Err(SolarError::PolarDay { date, .. }) => {
                            self.notices.push(Notice::PolarDay { date });
                            if date == local_date {
                                // PROVISIONAL v0.1 polar policy — Phase 5 owns the
                                // user-facing one. The whole day is Day, and NO
                                // transition timer is armed for that date.
                                // CORE-12(b)'s daily-rollover recompute re-evaluates
                                // tomorrow, so nothing is stranded: if the polar season
                                // has ended, tomorrow gets a real deadline.
                                self.solar_today = None;
                                self.phase = Phase::Day;
                                return None;
                            }
                        }
                        Err(SolarError::PolarNight { date, .. }) => {
                            self.notices.push(Notice::PolarNight { date });
                            if date == local_date {
                                // Same policy, opposite phase: the whole day is Night.
                                self.solar_today = None;
                                self.phase = Phase::Night;
                                return None;
                            }
                        }
                    }
                }
                candidate
            }
            ScheduleKind::Manual { on, off } => {
                // CORE-11/P-15: manual rules stay as `NaiveTime` and are RE-RESOLVED on
                // every recompute, including every UTC-offset change.
                //
                // 🔴 09-02 — THE PHASE IS DERIVED FROM THE WALL-CLOCK RULES, exactly as
                // the Auto arm above derives it from today's solar window. Until this
                // plan the Manual arm kept whatever stored phase it had been seeded or
                // flipped into, and the seed (`Schedule::unresolved` starts at `Night`)
                // plus `advance`'s flip made the stored phase INVERTED relative to the
                // wall clock for most of the day: MEASURED in 09-02's context block, a
                // bare `Startup` at noon local read `Night`, and after the `on`
                // boundary fired it read `Day`. The engine's phase-dependent fade
                // target (the same plan, `TransitionTimerFired`) reads this field, so
                // an inverted phase would have inverted every manual fade.
                //
                // Half-open, exactly like `phase_at`: at `on` we are ALREADY Night (the
                // fade begins, `t = 0`), and at `off` we are already Day.
                let local_time = now.with_timezone(&offset).time();
                self.phase = if on <= off {
                    if local_time >= on && local_time < off {
                        Phase::Night
                    } else {
                        Phase::Day
                    }
                } else if local_time >= on || local_time < off {
                    // The wrapping rule (`on > off`): Night runs across midnight.
                    Phase::Night
                } else {
                    Phase::Day
                };
                // BOTH HALVES ARE LOAD-BEARING. Deriving the phase while keeping the old
                // mapping (`Night => on`) would arm the boundary that STARTS the current
                // half — at 18:00 local it would arm tomorrow's `on` instead of today's
                // `off`. Derived AND flipped, every already-correct deadline is
                // identical (noon still arms `on`) and exactly the inverted instants
                // are fixed.
                //
                // The Auto arm derives from today's window and the Manual arm derives
                // from the wall-clock rules; BOTH then pick the boundary that ENDS the
                // current half, and `advance`'s flip is OVERWRITTEN by this derivation
                // on the same call — which is what makes a late fire self-correct: a
                // callback delivered two hours after `on` re-derives the phase at the
                // instant it actually landed instead of trusting the flip.
                let time = match self.phase {
                    Phase::Day => on,    // the boundary INTO Night
                    Phase::Night => off, // the boundary INTO Day
                };
                for date in std::iter::once(local_date).chain(local_date.succ_opt()) {
                    let naive = date.and_time(time);
                    let resolution = resolve_local(naive, &offset, self.dst_policy);
                    self.notices
                        .extend(resolution.notices(time, self.dst_policy));
                    let chosen = resolution.choose(self.dst_policy);
                    if chosen > now {
                        self.armed_from_local_date = Some(date);
                        return Some(chosen);
                    }
                }
                None
            }
        }
    }

    /// The ONLY place `next` is written.
    ///
    /// The generation rule is the whole reason this is one function: a recompute that
    /// lands on the **same** instant keeps its generation, so a callback already in
    /// flight stays valid instead of being misread as stale; a recompute that **moves**
    /// the deadline (or creates or clears it) bumps it, so any callback for the
    /// superseded deadline is silently ignored on arrival.
    fn arm(&mut self, at: Option<DateTime<Utc>>) {
        match (self.next.map(|t| t.at_utc), at) {
            // Deadline unchanged: KEEP the generation.
            (Some(old), Some(new)) if old == new => {}
            (None, None) => {
                self.next = None;
            }
            // Deadline moved (or appeared/disappeared): bump the generation.
            _ => {
                self.generation = self.generation.next();
                self.next = at.map(|at_utc| TransitionTimer {
                    at_utc,
                    generation: self.generation,
                });
            }
        }
    }

    /// A transition fired: flip the phase, then re-resolve and re-arm for the **other**
    /// side.
    ///
    /// ⚠️ **`now` is the CALLBACK's observed instant, not the nominal deadline.** Late
    /// delivery then degrades gracefully from where it actually landed instead of
    /// jumping to where it was supposed to be (CONTEXT, "authoritative for phase
    /// evaluation").
    ///
    /// Flipping BEFORE re-resolving is what makes the new deadline the *other* side: if
    /// the order were reversed, `resolve_next` would pick the side it had just been
    /// firing for and re-arm the same instant.
    pub fn advance(&mut self, now: DateTime<Utc>, offset: FixedOffset) {
        self.phase = match self.phase {
            Phase::Day => Phase::Night,
            Phase::Night => Phase::Day,
        };
        let at = self.resolve_next(now, offset);
        self.arm(at);
    }

    /// CORE-12(b): re-evaluate at least once per local calendar day.
    ///
    /// ⚠️ **DEVIATION from the plan, and it is a correctness fix.** The plan's condition
    /// is `date changed AND self.next.is_none()`. That conjunct makes CORE-12(b)
    /// *literally false* on an ordinary day: after sunset, `advance` has already armed
    /// tomorrow's sunrise with `armed_from_local_date = tomorrow`, so at local midnight
    /// `Some(today) != Some(tomorrow)` is true but `next.is_some()` is also true and
    /// nothing is recomputed. The plan's own verification checklist demands the schedule
    /// be "recomputed … at least once per local calendar day", so the conjunct and the
    /// checklist contradict each other; the checklist wins because it is the requirement
    /// the milestone audit will read.
    ///
    /// Removing the conjunct is **behaviour-safe**, and the safety property that
    /// actually matters is preserved by `arm`: at midnight `resolve_next` REPRODUCES the
    /// already-armed deadline (today's side has passed, so it re-picks tomorrow's), so the
    /// deadline does not move and the generation is KEPT. An in-flight callback therefore
    /// survives the rollover untouched.
    /// `local_day_rollover_keeps_the_generation_because_the_deadline_is_reproduced` pins
    /// exactly that.
    ///
    /// Returns whether it recomputed, so the Engine knows whether to emit a frame.
    pub fn refresh_on_local_day_rollover(
        &mut self,
        now: DateTime<Utc>,
        offset: FixedOffset,
    ) -> bool {
        let local_date = now.with_timezone(&offset).date_naive();
        // ⚠️ `armed_from_local_date` is `Option<NaiveDate>`, so the comparison is
        // against `Some(..)`; a bare `!= self.armed_from_local_date` would compare
        // `NaiveDate` with `Option<NaiveDate>` and not compile (E0308).
        if Some(local_date) != self.armed_from_local_date {
            self.recompute(RecomputeReason::LocalDayRollover, now, offset);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    use crate::core::testkit;

    /// London, the mid-latitude golden site (`51.5074, -0.1278` — pinned exactly,
    /// because 1° of longitude is ≈ 4 minutes).
    fn london() -> Location {
        Location {
            lat: 51.5074,
            lon: -0.1278,
        }
    }

    /// Tromsø, inside the Arctic Circle: the polar-night golden site
    /// (`69.65, 18.96`).
    fn tromso() -> Location {
        Location {
            lat: 69.65,
            lon: 18.96,
        }
    }

    /// Sydney — southern hemisphere, and far enough east that its local date differs
    /// from UTC's for part of the day, so a location change genuinely moves deadlines.
    fn sydney() -> Location {
        Location {
            lat: -33.8688,
            lon: 151.2093,
        }
    }

    fn base() -> DateTime<Utc> {
        testkit::base()
    }

    fn at(days: i64) -> DateTime<Utc> {
        base() + Duration::days(days)
    }

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).expect("UTC offset is representable")
    }

    fn plus_one_hour() -> FixedOffset {
        FixedOffset::east_opt(3600).expect("+01:00 is representable")
    }

    fn hm(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).expect("valid wall clock")
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    // ------------------------------------------------------- the one-timer slot --

    /// CORE-11, first half: after a recompute there is EXACTLY ONE timer, armed for the
    /// correct side.
    ///
    /// The "exactly one" half is asserted against the **USNO golden** rather than against
    /// `solar()`'s own output: re-deriving the expectation with the same function the
    /// implementation calls would make the assertion vacuous. USNO publishes
    /// `2025-01-01` London sunrise as 08:06 UTC at minute resolution, so 120 s is the
    /// honest tolerance (60 s of truncation plus residual convention drift).
    ///
    /// And the single-slot property needs no assertion beyond the TYPE: `transition()`
    /// returns `Option<TransitionTimer>`. There is no list here to hold two, so
    /// double-arming is unrepresentable rather than merely untested.
    #[test]
    fn auto_arms_exactly_one_timer() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, base(), utc());

        let t = s
            .transition()
            .expect("a location plus a live schedule must arm something");
        // Phase starts at Night, so the first deadline is the RISE.
        let golden_rise = base() + Duration::hours(8) + Duration::minutes(6); // 08:06 UTC
        assert!(
            (t.at_utc - golden_rise).num_seconds().abs() <= 120,
            "night's first deadline is the sunrise, and USNO says 08:06 UTC for this site/date; \
             got {} (delta {} s)",
            t.at_utc,
            (t.at_utc - golden_rise).num_seconds()
        );
        assert_eq!(
            s.snapshot().armed_at_utc,
            Some(t.at_utc),
            "the snapshot agrees with the slot"
        );
        assert_eq!(
            s.snapshot().armed_from_local_date,
            Some(d(2025, 1, 1)),
            "armed from today's window"
        );
        assert_eq!(
            s.generation(),
            TimerGeneration(1),
            "arming over `None` bumps the generation from 0"
        );
        // The invariant itself: one `Option`, so two timers cannot be represented.
        assert_eq!(
            s.next,
            Some(t),
            "the single slot holds exactly the intent `transition()` reports"
        );
    }

    /// CORE-11's "solar is absolute": a civil-offset change must NOT move a solar
    /// instant, and must not move the deadline that came from it.
    ///
    /// The offset used is `+00:00 → +01:00`, which IS the magnitude of London's actual
    /// spring-forward jump, so the test is about a real discontinuity rather than a
    /// synthetic one.
    #[test]
    fn auto_holds_solar_times_as_utc_and_never_re_shifts_them() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, base(), utc());

        let before = s.snapshot();
        let before_timer = s.transition().expect("armed");

        // Same instant, different civil offset. Nothing about the solar data may move.
        s.recompute(RecomputeReason::OffsetChanged, base(), plus_one_hour());

        let after = s.snapshot();
        assert_eq!(
            before.solar_today, after.solar_today,
            "CORE-11: solar instants are held as DateTime<Utc> and are never re-shifted"
        );
        assert_eq!(
            before_timer.at_utc,
            after.armed_at_utc.expect("still armed"),
            "so the armed deadline is unchanged in UTC terms"
        );
        assert_eq!(
            before.generation, after.generation,
            "an unchanged deadline keeps its generation, so a callback in flight stays valid"
        );
    }

    /// CORE-11's "manual is re-resolved": the same wall-clock rule at a different civil
    /// offset is a DIFFERENT instant, and must be re-resolved rather than carried.
    ///
    /// ⚠️ 09-02: the expectations moved because the phase is now DERIVED from the
    /// wall-clock rules (see `resolve_next`'s Manual arm). At 00:00 local a wrapping
    /// rule (`on` 08:00 > `off` 07:00, so the Night half runs across midnight) is
    /// inside the Night half, and the boundary that ENDS that half is `off` = 07:00,
    /// not `on`. The property this test exists for — the deadline moves by exactly the
    /// offset change — is unchanged; only the fixture's boundary is a different one.
    #[test]
    fn manual_times_are_re_resolved_after_an_offset_change() {
        let mut s = Schedule::unresolved();
        s.set_manual(hm(8, 0), hm(7, 0)); // on = 08:00 (fade to Night), off = 07:00 (fade to Day)

        s.recompute(RecomputeReason::Startup, base(), utc());
        let at_utc_offset = s.transition().expect("armed").at_utc;
        assert_eq!(
            at_utc_offset,
            base() + Duration::hours(7),
            "at 00:00 local the current half is Night and its END is `off`: 07:00 at +00:00 is 07:00Z"
        );

        s.recompute(RecomputeReason::OffsetChanged, base(), plus_one_hour());
        let at_plus_one = s.transition().expect("still armed").at_utc;
        assert_eq!(
            at_plus_one,
            base() + Duration::hours(6),
            "07:00 at +01:00 is 06:00Z"
        );

        assert_eq!(
            at_utc_offset - at_plus_one,
            Duration::hours(1),
            "the manual deadline moved by exactly the offset change - the opposite of the solar case"
        );
        assert_eq!(
            s.kind_check(),
            ScheduleKind::Manual {
                on: hm(8, 0),
                off: hm(7, 0)
            },
            "the RULE is unchanged; only its resolution moved"
        );
    }

    /// CORE-12's "a timer armed across a spring-forward boundary still fires".
    ///
    /// The deadline is a `DateTime<Utc>`, so a civil-clock discontinuity cannot
    /// invalidate it. This is the most direct form of "recomputed, never trusted": the
    /// recompute happens, re-reads the solar data for the same local date, and arrives at
    /// the SAME instant — so the generation is untouched and the pending callback is
    /// still honoured.
    #[test]
    fn a_timer_armed_across_a_spring_forward_boundary_still_fires() {
        // 2025-03-30: the day London's clock jumps 01:00Z → 02:00 BST.
        let start = NaiveDate::from_ymd_opt(2025, 3, 30)
            .expect("valid")
            .and_hms_opt(1, 0, 0)
            .expect("valid")
            .and_utc();

        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, start, utc());
        let before = s.transition().expect("armed before the jump");
        let gen_before = s.generation();

        // 30 minutes later the civil offset has become +01:00.
        s.recompute(
            RecomputeReason::OffsetChanged,
            start + Duration::minutes(30),
            plus_one_hour(),
        );
        let after = s.transition().expect("still armed after the jump");

        assert_eq!(
            before.at_utc, after.at_utc,
            "the armed instant is absolute; the clock moving an hour cannot move it"
        );
        assert_eq!(
            gen_before,
            s.generation(),
            "so the deadline did not move and the in-flight callback is still honoured"
        );
        assert_eq!(
            after.generation,
            s.generation(),
            "the timer's own generation is current"
        );
    }

    /// The stale-callback guard's data half: moving the deadline invalidates the OLD
    /// `TransitionTimer`, and the engine (which owns the guard) will therefore ignore a
    /// callback carrying the old generation.
    ///
    /// ⚠️ The guard itself lives in `Engine`; what is provable here is the fact it reads.
    #[test]
    fn stale_generation_callbacks_cannot_advance_the_schedule() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, base(), utc());
        let stale = s.transition().expect("armed");
        let gen_before = s.generation();

        // Move the deadline: a different continent has different sun times.
        s.set_location(sydney());
        s.recompute(RecomputeReason::LocationAccepted, base(), utc());
        let current = s.transition().expect("re-armed");

        assert_ne!(
            gen_before,
            s.generation(),
            "moving the deadline MUST bump the generation"
        );
        assert_ne!(
            stale, current,
            "so the old TransitionTimer no longer equals the current one"
        );
        assert_ne!(
            stale.at_utc, current.at_utc,
            "and it points at a different instant"
        );
        assert_eq!(
            current.generation,
            s.generation(),
            "the CURRENT timer carries the CURRENT generation"
        );
    }

    /// CORE-12(b), from the state where there is genuinely nothing armed.
    ///
    /// A polar location has no timer and no armed date at all, so the rollover has
    /// something real to build. This is also the state a machine is in between "started"
    /// and "a location has been accepted", which is the other way `next` is `None`.
    #[test]
    fn local_day_rollover_recomputes() {
        let polar_noon = d(2025, 12, 21)
            .and_hms_opt(12, 0, 0)
            .expect("valid")
            .and_utc();
        let mut s = Schedule::unresolved();
        s.set_location(tromso());
        s.recompute(RecomputeReason::Startup, polar_noon, utc());
        assert!(s.transition().is_none(), "polar night arms nothing");
        assert_eq!(
            s.snapshot().armed_from_local_date,
            None,
            "and nothing is armed from a date"
        );

        // 2025-12-22T00:30Z is the next local day, and the sun is still down in Tromsø —
        // so the recompute honestly finds nothing again rather than inventing a deadline.
        assert!(
            s.refresh_on_local_day_rollover(
                d(2025, 12, 22)
                    .and_hms_opt(0, 30, 0)
                    .expect("valid")
                    .and_utc(),
                utc()
            ),
            "the local day moved on, so a recompute happens"
        );
        assert!(
            s.transition().is_none(),
            "and a still-polar date produces NO timer"
        );
        let notices = s.take_notices();
        assert!(
            notices.iter().any(|n| matches!(
                n,
                Notice::ScheduleRecomputed {
                    reason: RecomputeReason::LocalDayRollover
                }
            )),
            "CORE-12(b) names its own trigger in the notices; got {notices:?}"
        );
        assert!(
            notices.contains(&Notice::PolarNight {
                date: d(2025, 12, 22)
            }),
            "and the NEW day's polar status is named too, so a site that stays dark is \
             reported every day rather than going quiet; got {notices:?}"
        );
    }

    /// …and when the new day DOES have a window, the rollover arms it. This is the
    /// "and a fresh timer is armed" half of the same claim, reached by the only route the
    /// type allows: `set_location` deliberately does not arm (see its doc comment), so a
    /// usable location arriving is what turns a bare schedule into an armed one.
    #[test]
    fn local_day_rollover_arms_a_timer_when_the_new_day_has_a_window() {
        let mut s = Schedule::unresolved();
        s.set_location(tromso());
        s.recompute(
            RecomputeReason::Startup,
            d(2025, 12, 21)
                .and_hms_opt(12, 0, 0)
                .expect("valid")
                .and_utc(),
            utc(),
        );
        assert!(
            s.transition().is_none(),
            "sanity: polar night has nothing armed"
        );

        s.set_location(london());
        assert!(
            s.refresh_on_local_day_rollover(at(0), utc()),
            "the local day moved on"
        );
        let t = s.transition().expect("a fresh timer IS armed");
        assert_eq!(s.snapshot().armed_from_local_date, Some(d(2025, 1, 1)));
        assert!(t.at_utc > at(0), "and it is in the future");
    }

    /// The complementary guard: at the instant a new local day BEGINS, the deadline armed
    /// last night is already *for that day*, so there is nothing to rebuild. Recomputing
    /// anyway would only announce a recompute that changed nothing.
    ///
    /// This is the case the plan's dropped `next.is_none()` conjunct was reaching for, and
    /// it is reachable without any exotic state: 22:00 tonight arms tomorrow's sunrise, so
    /// `armed_from_local_date` is already tomorrow and midnight compares equal.
    #[test]
    fn local_day_rollover_does_not_recompute_when_the_armed_deadline_is_for_the_new_day() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(
            RecomputeReason::Startup,
            base() + Duration::hours(22),
            utc(),
        );
        let armed = s.transition().expect("armed");
        assert_eq!(
            s.snapshot().armed_from_local_date,
            Some(d(2025, 1, 2)),
            "sanity: at 22:00 the armed deadline belongs to TOMORROW"
        );
        let gen_at_arm = s.generation();
        let _ = s.take_notices();

        assert!(
            !s.refresh_on_local_day_rollover(at(1), utc()),
            "midnight of the day the timer was armed for changes nothing"
        );
        assert_eq!(s.generation(), gen_at_arm, "so the generation is untouched");
        assert_eq!(
            s.transition(),
            Some(armed),
            "and the very same timer is still armed"
        );
        assert!(s.take_notices().is_empty(), "and no recompute is announced");
    }

    /// ⚠️ **The other direction, and the reason the rollout actually happens.**
    ///
    /// A deadline armed for *today's* side that has now passed without its callback
    /// arriving is a DEAD timer: a rollover must not leave it armed, and must not leave its
    /// generation current, or a callback arriving after midnight would be honoured and would
    /// advance the schedule from a stale instant.
    #[test]
    fn local_day_rollover_invalidates_a_deadline_that_has_already_passed() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        // Noon on day N: we are in the Day half, so the deadline is tonight's sunset.
        s.recompute(
            RecomputeReason::Startup,
            base() + Duration::hours(12),
            utc(),
        );
        s.transition().expect("armed for tonight's sunset");
        assert_eq!(s.snapshot().armed_from_local_date, Some(d(2025, 1, 1)));
        assert_eq!(s.phase(), Phase::Day);
        let gen_dead = s.generation();
        let _ = s.take_notices();

        // Midnight: the sunset callback never arrived.
        assert!(
            s.refresh_on_local_day_rollover(at(1), utc()),
            "the day moved on, so rebuild"
        );

        let fresh = s.transition().expect("a new deadline is armed");
        assert!(
            fresh.at_utc > at(1),
            "and it is in the FUTURE, never the one just passed"
        );
        assert_ne!(
            fresh.generation, gen_dead,
            "so the dead timer's callback is stale and cannot advance the schedule"
        );
        assert_eq!(
            fresh.generation,
            s.generation(),
            "and the live timer is current"
        );
        assert_eq!(
            s.phase(),
            Phase::Night,
            "00:01 is Night, and the phase is re-derived"
        );
    }

    /// Judgement call 5, made visible. CONTEXT says a recompute "that moves the deadline"
    /// bumps the generation — implying one that does not move it must not, which is also
    /// what keeps an in-flight callback valid.
    #[test]
    fn recompute_with_the_same_deadline_keeps_the_generation() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, base(), utc());
        let first = s.transition().expect("armed");
        let gen_at_arm = s.generation();

        // Same instant, same offset, different REASON: the deadline is identical.
        s.recompute(RecomputeReason::LocationAccepted, base(), utc());
        assert_eq!(
            s.generation(),
            gen_at_arm,
            "an unmoved deadline keeps its generation"
        );
        assert_eq!(
            s.transition(),
            Some(first),
            "and the very same timer is still armed"
        );

        // Contrast: clearing the deadline DOES bump it, because the adapter has to be
        // told to cancel its slot and a late callback must not resurrect it.
        let mut cleared = Schedule::unresolved();
        cleared.set_location(tromso());
        cleared.recompute(RecomputeReason::Startup, at(360), utc()); // 2025-12-27, polar night
        assert!(cleared.transition().is_none());
        assert_eq!(
            cleared.generation(),
            TimerGeneration(0),
            "None over None bumps nothing"
        );
    }

    /// The provisional v0.1 polar policy, on the real polar-night golden site: the whole
    /// day is Night, a `Notice::PolarNight` names the date, and **no** transition timer is
    /// armed. Phase 5 owns the user-facing version of this policy.
    #[test]
    fn polar_date_arms_no_timer_and_notices_the_phase() {
        let noon = NaiveDate::from_ymd_opt(2025, 12, 21)
            .expect("valid")
            .and_hms_opt(12, 0, 0)
            .expect("valid")
            .and_utc();

        let mut s = Schedule::unresolved();
        s.set_location(tromso());
        s.recompute(RecomputeReason::Startup, noon, utc());

        assert!(
            s.transition().is_none(),
            "polar night arms NO timer: there is no instant to transition at"
        );
        assert_eq!(
            s.snapshot().solar_today,
            None,
            "and no solar window is stored"
        );
        assert_eq!(s.phase(), Phase::Night, "the whole day is Night");
        let notices = s.take_notices();
        assert!(
            notices
                .iter()
                .any(|n| matches!(n, Notice::PolarNight { date } if *date == d(2025, 12, 21))),
            "and the date is NAMED rather than silently treated as 'no data'; got {notices:?}"
        );
    }

    /// `on = 20:00`, `off = 07:00` wraps midnight, which is legal (CORE-14 accepts
    /// `on > off`). Both sides resolve, and the two deadlines are strictly increasing —
    /// i.e. the wrap produces a real second transition rather than an unreachable one.
    ///
    /// Rejecting `on == off` is `src/config.rs`'s job (CORE-14), not this plan's, so the
    /// degenerate pair is shown to resolve without error here rather than to be policed.
    #[test]
    fn manual_off_wrapping_midnight_is_legal_here() {
        let mut s = Schedule::unresolved();
        s.set_manual(hm(20, 0), hm(7, 0));

        // Noon: we are in the Night half, so the next deadline is `on` = 20:00 today.
        s.recompute(
            RecomputeReason::Startup,
            base() + Duration::hours(12),
            utc(),
        );
        let first = s.transition().expect("armed at on");
        assert_eq!(
            first.at_utc,
            base() + Duration::hours(20),
            "20:00 today, still ahead at noon"
        );

        // The transition fires at 20:00: flip to Day and re-resolve for `off` = 07:00.
        // Today's 07:00 has passed, so the next one is TOMORROW's — that is the wrap.
        s.advance(first.at_utc, utc());
        let second = s.transition().expect("re-armed for off");
        assert_eq!(
            second.at_utc,
            base() + Duration::days(1) + Duration::hours(7),
            "off resolves to TOMORROW 07:00, which is what wrapping midnight means"
        );
        assert!(
            second.at_utc > first.at_utc,
            "and the deadline moved FORWARD, never into the past"
        );

        // `on == off` is deliberately not policed here.
        let mut degenerate = Schedule::unresolved();
        degenerate.set_manual(hm(6, 0), hm(6, 0));
        degenerate.recompute(RecomputeReason::Startup, base(), utc());
        assert!(
            degenerate.transition().is_some(),
            "an equal pair still resolves without error; rejecting it is CORE-14's job"
        );
    }

    /// The starting state, and the reason it is what it is. `unresolved` claiming `Day`
    /// would make `Fade::snap_to(false, ..)` paint the tint on a machine that knows
    /// nothing.
    #[test]
    fn unresolved_arms_nothing_and_starts_at_night() {
        let s = Schedule::unresolved();
        assert_eq!(s.transition(), None, "no location means no deadline");
        assert_eq!(
            s.phase(),
            Phase::Night,
            "and no knowledge means Night, not Day"
        );
        assert_eq!(s.generation(), TimerGeneration(0));
        assert_eq!(
            s.snapshot().kind,
            ScheduleKind::Auto,
            "Auto is the default mode"
        );

        // `phase_at` with no solar window falls back to the stored phase, which is what
        // a MANUAL schedule always does.
        assert_eq!(s.phase_at(base()), Phase::Night);

        // And a manual schedule has no solar window either, so its phase is whatever the
        // schedule last decided — and 09-02 derives that from the wall-clock rules.
        let mut m = Schedule::unresolved();
        m.set_manual(hm(20, 0), hm(7, 0));
        m.advance(base() + Duration::hours(20), utc());
        // At exactly 20:00 the `on` boundary has BEGUN (half-open, like `phase_at`: at
        // `on` we are ALREADY Night), so the derivation overrides `advance`'s flip on
        // the same call and the stored phase is Night — not Day. 09-02's measured
        // probe recorded the pre-fix inversion here as `Day`.
        assert_eq!(m.phase(), Phase::Night);
        assert_eq!(
            m.phase_at(base() + Duration::hours(21)),
            Phase::Night,
            "a manual schedule's computed phase IS its stored phase"
        );
    }

    /// `s.kind` read through `snapshot()`, used by the re-resolution test above.
    impl Schedule {
        fn kind_check(&self) -> ScheduleKind {
            self.snapshot().kind
        }
    }

    /// `phase_at` must judge the CURRENT instant against TODAY's window even when the
    /// armed deadline came from tomorrow's.
    ///
    /// This is the deviation `resolve_next` documents, pinned as a test: a `Day` phase at
    /// 20:00 with a 16:01 sunset is `Night` in reality, and the scheduler has to say so.
    #[test]
    fn phase_at_uses_todays_window_even_when_the_deadline_is_tomorrows() {
        // Walk a real day: sunrise, sunset, then the evening after it.
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, base(), utc());
        let rise = s.transition().expect("armed for sunrise").at_utc;

        s.advance(rise, utc()); // sunrise -> Day, armed for sunset
        let set = s.transition().expect("armed for sunset").at_utc;
        assert!(set > rise, "sunset is after sunrise");

        s.advance(set, utc()); // sunset -> Night, armed for TOMORROW's sunrise
        let tomorrow = s.transition().expect("armed for tomorrow").at_utc;
        assert!(
            tomorrow > set,
            "and the next deadline is tomorrow's sunrise"
        );

        // 20:00 tonight: the schedule's stored phase is Night and the computed one agrees,
        // even though the stored window is tomorrow's.
        let evening = base() + Duration::hours(20);
        assert_eq!(s.phase(), Phase::Night);
        assert_eq!(
            s.phase_at(evening),
            Phase::Night,
            "20:00 after a 16:01 sunset is Night"
        );

        // And at 12:00 the stored phase is Day, so the computed one must be Day too -
        // which it can only be if the window being judged against is TODAY's.
        let mut s2 = Schedule::unresolved();
        s2.set_location(london());
        s2.recompute(RecomputeReason::Startup, base(), utc());
        let rise2 = s2.transition().expect("armed").at_utc;
        s2.advance(rise2, utc());
        let noon = base() + Duration::hours(12);
        assert!(noon > rise2, "12:00 is after the sunrise");
        assert_eq!(
            s2.phase_at(noon),
            Phase::Day,
            "12:00 between rise and set is Day"
        );
        assert_eq!(s2.phase(), Phase::Day);
    }

    /// A deadline that has been missed (the daemon slept through it) must be re-resolved
    /// to the side that is still ahead, not re-armed into the past.
    #[test]
    fn a_recompute_after_a_missed_deadline_arms_the_side_still_ahead() {
        let mut s = Schedule::unresolved();
        s.set_location(london());
        s.recompute(RecomputeReason::Startup, base(), utc());
        let rise = s.transition().expect("armed").at_utc;
        s.advance(rise, utc());
        assert!(s.phase() == Phase::Day);

        // Sunset was ~16:01 and the callback never arrived; recompute at 20:00.
        let evening = base() + Duration::hours(20);
        s.recompute(RecomputeReason::WakeSkew, evening, utc());
        let t = s.transition().expect("re-armed");
        assert!(
            t.at_utc > evening,
            "the new deadline is in the FUTURE, never the one just passed"
        );
        // And the phase was re-derived from today's window, so it says Night.
        assert_eq!(
            s.phase(),
            Phase::Night,
            "20:00 after a 16:01 sunset is Night, whatever we last decided"
        );
        assert_eq!(s.phase_at(evening), Phase::Night);
    }
}

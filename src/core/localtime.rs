//! DST as a NAMED, TESTED policy — never an implicit library behaviour.
//!
//! # Why this module exists at all
//!
//! `01-CONTEXT.md` requires that "local wall-clock times are ambiguous or
//! nonexistent at DST boundaries, and that resolution must be a named, tested type,
//! not whatever `chrono` happens to do". This file is that type. Everything else in
//! the core resolves a wall-clock rule by calling [`resolve_local`] and then
//! [`LocalTimeResolution::choose`], so there is exactly one place where the policy
//! is applied and it is the place the tests pin.
//!
//! # No `chrono-tz` here, and no zoneinfo read
//!
//! There is deliberately **no `chrono-tz` import anywhere in this file**, and the
//! whole module is generic over [`chrono::TimeZone`]. CONTEXT defers named time zones
//! ("v0.1 needs only wall-clock `HH:MM` plus an offset sample, never an IANA zone
//! lookup"), so the PRODUCTION path resolves rules against a [`FixedOffset`] — which
//! has no transitions at all and therefore cannot produce a gap. That is exactly why
//! the function has to be generic: `FixedOffset` alone could never exercise the
//! `Ambiguous` or `Nonexistent` arms, so the tests bring their own DST-bearing zone
//! from the **dev-dependency** `chrono-tz`. `src/core/` consequently compiles and
//! runs with no tz dependency and performs no zoneinfo read; `cargo tree --edges
//! normal` contains no `chrono-tz`.
//!
//! # The v0.1 limitation that makes the generic form necessary
//!
//! Because the outer layer hands core a *sampled* offset rather than a zone, core
//! **cannot itself know** that a particular wall-clock time fell in a gap: a
//! `FixedOffset` resolves every local time to `Exact`. That is a real limitation of
//! v0.1's seam, not a modelling choice, and `fixed_offset_always_resolves_exact`
//! documents it by asserting the behaviour rather than leaving it implicit.

use chrono::{
    DateTime, NaiveDateTime, NaiveTime, TimeDelta, Utc,
    offset::{LocalResult, TimeZone},
};

use crate::core::engine::Notice;

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

/// How to resolve a local wall-clock time that is ambiguous or nonexistent.
///
/// ⚠️ **Why the derives are load-bearing rather than decorative.** `Notice` (declared
/// in `engine.rs`) derives `Clone + Debug + PartialEq` and holds this type in its
/// `LocalTimeAmbiguous` / `LocalTimeNonexistent` payloads, so `Notice: PartialEq`
/// requires it. `Schedule` stores it in `dst_policy` and `Schedule` derives
/// `Clone + Debug`. `Eq` is legal because every payload here is a fieldless variant
/// — there is no `f64` anywhere in this type. This is the failure mode plan 01-03
/// warns about: a missing derive on a contained type is a compile error three files
/// away from the cause.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DstResolutionPolicy {
    EarlierOnAmbiguous,
    LaterOnAmbiguous,
    /// CONTEXT: "Default policy for a spring-forward gap: **first valid instant
    /// after the gap**." Also applied to an *ambiguous* time, where it means the
    /// LATER instant — see [`LocalTimeResolution::choose`].
    ///
    /// ⚠️ The `Default` impl is derived with `#[default]` rather than written out. The
    /// plan spells an explicit `impl Default`, which clippy rejects as
    /// `derivable_impls`; the two are behaviourally identical and this is the form the
    /// linter wants.
    #[default]
    FirstValidAfterGap,
}

/// What a local wall-clock time actually resolved to.
///
/// All three variants are reachable and all three are constructed by tests against a
/// real DST-bearing zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalTimeResolution {
    Exact(DateTime<Utc>),
    Ambiguous {
        earlier: DateTime<Utc>,
        later: DateTime<Utc>,
    },
    Nonexistent {
        before_gap: DateTime<Utc>,
        after_gap: DateTime<Utc>,
    },
}

impl LocalTimeResolution {
    /// Apply the policy and produce the single instant to use.
    ///
    /// * `Exact` — the instant, under every policy.
    /// * `Ambiguous` — `earlier` under [`DstResolutionPolicy::EarlierOnAmbiguous`],
    ///   otherwise **`later`**. That includes
    ///   [`DstResolutionPolicy::FirstValidAfterGap`]: after a fall-back the later
    ///   instant carries the *pre*-transition offset and is what a wall-clock consumer
    ///   means, so "first valid" degenerates sensibly when there is no gap to clear.
    ///   ⚠️ **Judgement call 4**, recorded here because CONTEXT fixes the default only
    ///   for the gap case. Tested explicitly so the choice is visible rather than
    ///   implicit.
    /// * `Nonexistent` — `after_gap` under [`DstResolutionPolicy::FirstValidAfterGap`],
    ///   otherwise `before_gap`.
    pub fn choose(self, policy: DstResolutionPolicy) -> DateTime<Utc> {
        match self {
            LocalTimeResolution::Exact(u) => u,
            LocalTimeResolution::Ambiguous { earlier, later } => match policy {
                DstResolutionPolicy::EarlierOnAmbiguous => earlier,
                _ => later,
            },
            LocalTimeResolution::Nonexistent {
                before_gap,
                after_gap,
            } => match policy {
                DstResolutionPolicy::FirstValidAfterGap => after_gap,
                _ => before_gap,
            },
        }
    }

    /// The diagnostics a caller should surface for this resolution, so the caller does
    /// not have to re-match the enum and can never forget one arm.
    ///
    /// A modelled ambiguity or a resolved gap is a DIAGNOSTIC, not a failure — which
    /// is why these are `Notice`s rather than `Error`s (CORE-2's "clamped and a
    /// warning is logged, not silently accepted" has the same shape).
    pub fn notices(self, local: NaiveTime, policy: DstResolutionPolicy) -> Vec<Notice> {
        match self {
            LocalTimeResolution::Exact(_) => Vec::new(),
            LocalTimeResolution::Ambiguous { .. } => {
                vec![Notice::LocalTimeAmbiguous { local, policy }]
            }
            LocalTimeResolution::Nonexistent { .. } => {
                vec![Notice::LocalTimeNonexistent { local, policy }]
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The resolver
// ---------------------------------------------------------------------------

/// Map a local wall-clock time onto the UTC timeline under an explicit policy.
///
/// Generic over **any** [`chrono::TimeZone`] — deliberately not `FixedOffset`,
/// because the whole point is that the ambiguous and nonexistent arms must be
/// exercisable at all.
pub fn resolve_local<Tz: TimeZone>(
    local: NaiveDateTime,
    tz: &Tz,
    policy: DstResolutionPolicy,
) -> LocalTimeResolution {
    match tz.from_local_datetime(&local) {
        LocalResult::Single(dt) => LocalTimeResolution::Exact(dt.with_timezone(&Utc)),

        LocalResult::Ambiguous(a, b) => {
            // chrono documents the tuple as `(earliest, latest)`, but do not rely on
            // it — sort. Both REAL values are stored: an earlier draft of the plan
            // overwrote `later` with the chosen instant, which destroys the only
            // information this variant exists to carry.
            let (au, bu) = (a.with_timezone(&Utc), b.with_timezone(&Utc));
            let (earlier, later) = if au <= bu { (au, bu) } else { (bu, au) };
            // `policy` does not change the STORED pair, only `choose`'s pick. It is
            // taken here so the signature matches the callers that already have it and
            // so the notice can name the policy in force.
            let _ = policy;
            LocalTimeResolution::Ambiguous { earlier, later }
        }

        // chrono's `None` conflates a DST gap with missing tzdata / an OS error —
        // there is no `Nonexistent` variant to lean on. The bracket is therefore
        // derived from the OFFSETS below, which are pure and always unambiguous.
        LocalResult::None => {
            let (before_gap, after_gap) = gap_bracket(local, tz);
            LocalTimeResolution::Nonexistent {
                before_gap,
                after_gap,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The gap derivation
// ---------------------------------------------------------------------------

/// Offset of `tz` at the UTC instant `d`, in whole seconds east of UTC.
///
/// ⚠️ **`use chrono::offset::Offset;` is load-bearing and not in the prelude.**
/// `.fix()` is a method of the `Offset` trait, so without that import the closure
/// below does not compile. `offset_from_utc_datetime` is chosen over
/// `from_utc_datetime` because it is *pure*: no clock, no cache read, and it always
/// returns a single offset — which is exactly the property `LocalResult::None` lacks.
fn offset_secs<Tz: TimeZone>(tz: &Tz, d: DateTime<Utc>) -> i32 {
    use chrono::offset::Offset;
    tz.offset_from_utc_datetime(&d.naive_utc())
        .fix()
        .local_minus_utc()
}

/// Find the UTC instant at which `tz`'s offset changes, searching in BOTH directions
/// from `from` and refining the coarse hit to the exact instant.
///
/// Both directions are required, and **neither alone is sufficient**:
///
/// * **Forward-only** misses the answer whenever the probe already sits AFTER the
///   transition. For a spring-forward gap it always does, because the gap is
///   zero-width in UTC (see [`gap_bracket`]) and the probe `local.and_utc()` is
///   already post-transition. For `Europe/London` 2025-03-30 01:30 the probe is
///   `01:30Z` at offset `+3600 s`; a forward-only loop finds no change at all,
///   exhausts, and returns the probe unchanged — which would render to 01:30 local
///   instead of the required 02:00.
/// * **Backward-only** misses anything ahead, which is the `America/New_York` case:
///   the probe `02:30Z` is still pre-transition (offset `-18000 s`) and the
///   transition lies ahead of it.
///
/// The refinement is a bisection on a 1 ms grid, and the predicate is
/// `off(mid) == lo_off` — **NOT** `off(mid) == base`. `base` is the offset at the
/// probe, which after a transition is the NEW offset; every point on the far side of
/// the transition differs from `base`, so a bisection keyed on `base` collapses onto
/// the wrong end of the bracket. `lo_off` is the offset on the far side, and it
/// differs from the near side by construction, so it is the correct invariant.
///
/// **Known limitation, recorded rather than engineered around.** The scan is
/// forward-leg-first over at most 96 half-hour steps, so it returns the FIRST offset
/// change it meets in either direction. In a zone with two transitions inside 48 h —
/// Ramadan Morocco, or Lord Howe Island's 30-minute DST shift — it can pick the wrong
/// one: the answer is still a correctly bracketed, correctly refined transition
/// instant, just not the *gap-forming* one. This is acceptable for Phase 1 because
/// the PRODUCTION path resolves wall-clock rules against a `FixedOffset`, which has no
/// transitions at all; the generic path exists so the arms are testable against real
/// DST zones. Widening the window is a one-constant change if a future phase resolves
/// rules against a real IANA zone, and the two-zone tests are what would have to be
/// extended first.
fn find_transition<Tz: TimeZone>(
    tz: &Tz,
    from: DateTime<Utc>,
    step_secs: i64,
) -> Option<DateTime<Utc>> {
    let base = offset_secs(tz, from);
    for dir in [1i64, -1] {
        let step = TimeDelta::seconds(dir * step_secs);
        let mut prev = from;
        let mut c = from;
        // Up to +/- 48 h at a 30 min step.
        for _ in 0..96 {
            c += step;
            if offset_secs(tz, c) != base {
                let lo = prev.min(c);
                let hi = prev.max(c);
                let lo_off = offset_secs(tz, lo);
                debug_assert_ne!(
                    lo_off,
                    offset_secs(tz, hi),
                    "the two ends of the bracket must differ"
                );
                let mut lo = lo;
                let mut hi = hi;
                while hi - lo > TimeDelta::milliseconds(1) {
                    let mid =
                        lo + TimeDelta::nanoseconds((hi - lo).num_nanoseconds().unwrap_or(0) / 2);
                    if offset_secs(tz, mid) == lo_off {
                        lo = mid
                    } else {
                        hi = mid
                    }
                }
                return Some(hi);
            }
            prev = c;
        }
    }
    None
}

/// Derive the DST-gap bracket from the OFFSETS.
///
/// A spring-forward gap is **ZERO-WIDTH IN UTC**: at the transition instant the local
/// clock jumps from `X` to `X + delta`, so there is NO UTC instant whose local
/// rendering lies inside the gap. The two boundary instants therefore COINCIDE, and
/// `before_gap == after_gap == T` where `T` is the transition instant — which is also
/// the first instant whose local rendering is valid. That is exactly what
/// [`DstResolutionPolicy::FirstValidAfterGap`] must return, so the degenerate bracket
/// is the CORRECT answer rather than a cop-out. The two field names are kept so a
/// future policy can express a pre-transition local reading without changing the type.
///
/// `T` comes from [`find_transition`], which returns the transition instant ITSELF.
/// Returning the coarse grid point instead would be off by up to `step_secs`: for
/// `Europe/London` on 2025-03-30 the transition is at `01:00Z` while a 30-minute grid
/// point gives `00:30Z`, which renders to 00:30 local instead of the required 02:00.
///
/// ⚠️ **RESEARCH §C.5's suggested probe is NOT transcribed.** It bracketed
/// `local - 6h`, which is nowhere near the transition, and it scanned forward only,
/// which — as [`find_transition`] documents — can never be sufficient for a gap.
fn gap_bracket<Tz: TimeZone>(local: NaiveDateTime, tz: &Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    const STEP_MINUTES: i64 = 30;
    // Interpret the naive local value as a UTC probe. For a gap this instant is
    // already post-transition; for the (tested) New York case it is still
    // pre-transition, which is why both scan directions are exercised.
    let start = local.and_utc();
    match find_transition(tz, start, STEP_MINUTES * 60) {
        Some(t) => (t, t),
        // No discontinuity within 48 h in either direction: chrono's `None` was missing
        // tzdata or an OS error, NOT a DST gap. Report the probe for both bounds so the
        // caller sees a zero-width bracket rather than a fabricated one.
        None => (start, start),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The two DST-bearing zones come from the DEV-DEPENDENCY `chrono-tz` only, and
    // only inside this `#[cfg(test)]` module. `src/core/localtime.rs` itself contains
    // no `chrono_tz` token at all, so the non-test build needs no tz database and does
    // no zoneinfo read.
    use chrono::offset::FixedOffset;
    use chrono::{Datelike, Timelike};
    use chrono_tz::{America::New_York, Europe::London};

    fn utc_offset() -> FixedOffset {
        FixedOffset::east_opt(0).expect("UTC offset is representable")
    }

    /// Calendar literals, never epoch arithmetic: a mis-derived epoch here would make
    /// every DST assertion silently vacuous (it would just be testing some other
    /// instant, which resolves `Exact`).
    fn naive(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .expect("valid date")
            .and_time(chrono::NaiveTime::from_hms_opt(h, mi, 0).expect("valid time"))
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .expect("a unique UTC instant")
    }

    /// `2025-03-30 01:30` Europe/London: inside the spring-forward gap (the clock
    /// jumps 01:00Z -> 02:00 BST).
    fn london_gap_local() -> NaiveDateTime {
        naive(2025, 3, 30, 1, 30)
    }
    /// `2025-03-09 02:30` America/New_York: inside that zone's spring-forward gap.
    fn new_york_gap_local() -> NaiveDateTime {
        naive(2025, 3, 9, 2, 30)
    }
    /// `2025-10-26 01:30` Europe/London: inside the autumn fall-back hour, which
    /// happens twice.
    fn london_ambiguous_local() -> NaiveDateTime {
        naive(2025, 10, 26, 1, 30)
    }

    /// ⚠️ **THE PRODUCTION PATH, and the v0.1 limitation it encodes.** With a
    /// `FixedOffset` — which is what the outer layer actually supplies — there are no
    /// transitions, so a spring-forward wall time and an autumn wall time BOTH resolve
    /// `Exact`. Core receives a *sampled* offset and cannot know a gap happened.
    ///
    /// This is not a bug papered over; it is why [`resolve_local`] must be generic over
    /// [`TimeZone`] instead of taking a `FixedOffset`. Pinned here so the limitation is
    /// visible rather than merely documented.
    #[test]
    fn fixed_offset_always_resolves_exact() {
        let tz = utc_offset();
        let policy = DstResolutionPolicy::FirstValidAfterGap;

        // Inside London's spring-forward gap.
        let gap = london_gap_local();
        assert!(
            matches!(
                resolve_local(gap, &tz, policy),
                LocalTimeResolution::Exact(_)
            ),
            "a FixedOffset has no transitions, so the gap wall time is NOT detected"
        );
        // ...and inside its ambiguous autumn hour.
        let ambiguous = london_ambiguous_local();
        assert!(
            matches!(
                resolve_local(ambiguous, &tz, policy),
                LocalTimeResolution::Exact(_)
            ),
            "and the fold wall time is not detected either"
        );
    }

    /// The London spring-forward gap. This is the case that exposes a **forward-only**
    /// scan: its probe instant `01:30Z` is *already* BST (offset `+3600 s`), so the
    /// offset there never changes and a forward-only loop would exhaust and return the
    /// probe unchanged.
    ///
    /// The assertion is on the **rendering**, not merely on the instant: `before_gap ==
    /// after_gap` would hold even with a wrong scan direction or an unrefined grid
    /// point, whereas only the correct transition instant renders to 02:00.
    #[test]
    fn london_spring_forward_is_nonexistent() {
        let local = london_gap_local();

        let r = resolve_local(local, &London, DstResolutionPolicy::FirstValidAfterGap);
        let LocalTimeResolution::Nonexistent {
            before_gap,
            after_gap,
        } = r
        else {
            panic!("2025-03-30 01:30 does not exist in Europe/London; got {r:?}");
        };

        assert_eq!(
            before_gap, after_gap,
            "a spring-forward gap is ZERO-WIDTH in UTC, so the bracket is degenerate"
        );
        let expected = utc(2025, 3, 30, 1, 0);
        assert_eq!(
            before_gap, expected,
            "the bracket is the EXACT transition instant, not a coarse grid point"
        );
        assert_eq!(after_gap, expected);

        // Sanity that this case really does need the BACKWARD leg: the probe instant
        // is already post-transition.
        assert_eq!(
            offset_secs(&London, local.and_utc()),
            3600,
            "the probe 01:30Z is already BST, so only a backward scan finds the transition"
        );

        // THE behavioural assertion: the chosen instant renders to the first valid
        // local time after the gap.
        let chosen = r.choose(DstResolutionPolicy::FirstValidAfterGap);
        assert_eq!(chosen, expected);
        let local_after = chosen.with_timezone(&London);
        assert_eq!(
            (
                local_after.year(),
                local_after.month(),
                local_after.day(),
                local_after.hour(),
                local_after.minute()
            ),
            (2025, 3, 30, 2, 0),
            "must render to 02:00 local, the first valid instant after the gap; got {local_after}"
        );
    }

    /// The New York spring-forward gap. It exists for a reason the London case cannot
    /// cover: New York's offsets are **negative** (EST `-5`, EDT `-4`), so it is the
    /// only case that exercises `local_minus_utc()` returning a negative value.
    ///
    /// The two cases are complementary in *scan direction* too, and in the opposite
    /// order to London: London's probe is already post-transition so the **backward**
    /// leg finds it, while New York's probe is still pre-transition so the **forward**
    /// leg does. Without New York the forward direction is untested; without London the
    /// backward direction is.
    #[test]
    fn new_york_spring_forward_is_nonexistent_at_a_negative_offset() {
        let local = new_york_gap_local();

        let r = resolve_local(local, &New_York, DstResolutionPolicy::FirstValidAfterGap);
        let LocalTimeResolution::Nonexistent {
            before_gap,
            after_gap,
        } = r
        else {
            panic!("2025-03-09 02:30 does not exist in America/New_York; got {r:?}");
        };

        assert_eq!(before_gap, after_gap, "the bracket is degenerate in UTC");
        let expected = utc(2025, 3, 9, 7, 0);
        assert_eq!(
            before_gap, expected,
            "the exact transition instant in a NEGATIVE-offset zone"
        );
        assert_eq!(after_gap, expected);

        // And this case really does need the FORWARD leg: the probe is still
        // pre-transition, and its offset really is negative.
        assert_eq!(
            offset_secs(&New_York, local.and_utc()),
            -18_000,
            "the probe 02:30Z is still EST, so only a forward scan finds the transition"
        );

        let chosen = r.choose(DstResolutionPolicy::FirstValidAfterGap);
        let local_after = chosen.with_timezone(&New_York);
        assert_eq!(
            (
                local_after.year(),
                local_after.month(),
                local_after.day(),
                local_after.hour(),
                local_after.minute()
            ),
            (2025, 3, 9, 3, 0),
            "must render to 03:00 local, the first valid instant after the gap; got {local_after}"
        );
        assert!(
            offset_secs(&New_York, expected) < 0,
            "and the transition instant's offset is negative east of UTC"
        );
    }

    /// The autumn fall-back: `2025-10-26 01:30` in London happens TWICE. Both real
    /// instants are stored, sorted, and each policy picks the one it names.
    ///
    /// chrono documents the tuple as `(01:30 BST, 01:30 GMT)` — i.e. the **earlier**
    /// instant is the DST one — which is why [`resolve_local`] sorts rather than
    /// trusting the order.
    #[test]
    fn london_autumn_fall_back_is_ambiguous() {
        let local = london_ambiguous_local();

        let r = resolve_local(local, &London, DstResolutionPolicy::FirstValidAfterGap);
        let LocalTimeResolution::Ambiguous { earlier, later } = r else {
            panic!("2025-10-26 01:30 is ambiguous in Europe/London; got {r:?}");
        };

        assert!(
            earlier < later,
            "the pair is SORTED, not trusted in chrono's order"
        );
        assert_eq!(
            later - earlier,
            TimeDelta::hours(1),
            "a one-hour DST shift, two instants an hour apart"
        );

        assert_eq!(r.choose(DstResolutionPolicy::EarlierOnAmbiguous), earlier);
        assert_eq!(r.choose(DstResolutionPolicy::LaterOnAmbiguous), later);
        // ⚠️ Judgement call 4, made visible: the default policy resolves an AMBIGUOUS
        // time to the LATER instant, not the earlier one.
        assert_eq!(r.choose(DstResolutionPolicy::FirstValidAfterGap), later);

        // And the sort is the chronological one: earlier is BST, later is GMT. This is
        // also why the plan cannot simply trust chrono's `(earliest, latest)` claim —
        // the assertion documents what the values actually are in this zone.
        assert_eq!(
            offset_secs(&London, earlier),
            3600,
            "the earlier instant is BST (+3600 s)"
        );
        assert_eq!(
            offset_secs(&London, later),
            0,
            "the later instant is GMT (+0 s)"
        );
    }

    /// `Exact` is the boring arm and must still be reachable under EVERY policy — a
    /// policy that only matched the interesting variants would be untested here.
    #[test]
    fn exact_is_chosen_under_every_policy() {
        let tz = utc_offset();
        let local = utc(2025, 1, 1, 0, 0).naive_utc();

        let LocalTimeResolution::Exact(u) =
            resolve_local(local, &tz, DstResolutionPolicy::FirstValidAfterGap)
        else {
            panic!("UTC 2025-01-01 00:00 is exact");
        };
        for policy in [
            DstResolutionPolicy::EarlierOnAmbiguous,
            DstResolutionPolicy::LaterOnAmbiguous,
            DstResolutionPolicy::FirstValidAfterGap,
        ] {
            let r = resolve_local(local, &tz, policy);
            assert_eq!(
                r.choose(policy),
                u,
                "policy {policy:?} must not move an exact time"
            );
            assert_eq!(
                r.notices(local.time(), policy),
                Vec::new(),
                "an exact time has nothing to report"
            );
        }
    }

    /// The notice factory names the LOCAL TIME and the POLICY, and produces nothing at
    /// all for an exact resolution — so the caller cannot emit a spurious diagnostic.
    #[test]
    fn nonexistent_notices_name_the_local_time_and_policy() {
        let gap_time = london_gap_local().time();
        let ambiguous_time = london_ambiguous_local().time();

        let gap = resolve_local(
            london_gap_local(),
            &London,
            DstResolutionPolicy::FirstValidAfterGap,
        );
        assert_eq!(
            gap.notices(gap_time, DstResolutionPolicy::FirstValidAfterGap),
            vec![Notice::LocalTimeNonexistent {
                local: gap_time,
                policy: DstResolutionPolicy::FirstValidAfterGap,
            }],
            "a gap is reported with the wall-clock time that does not exist"
        );

        let ambiguous = resolve_local(
            london_ambiguous_local(),
            &London,
            DstResolutionPolicy::LaterOnAmbiguous,
        );
        assert_eq!(
            ambiguous.notices(ambiguous_time, DstResolutionPolicy::LaterOnAmbiguous),
            vec![Notice::LocalTimeAmbiguous {
                local: ambiguous_time,
                policy: DstResolutionPolicy::LaterOnAmbiguous,
            }],
            "an ambiguity is a DIFFERENT notice from a gap, and names its own policy"
        );

        // And the default policy is the one CONTEXT names.
        assert_eq!(
            DstResolutionPolicy::default(),
            DstResolutionPolicy::FirstValidAfterGap
        );
    }

    /// A `FixedOffset` has no transitions, so `find_transition` finds nothing and
    /// `gap_bracket` reports the degenerate `(probe, probe)` bracket rather than
    /// fabricating one. This is the arm that makes the `None =>` branch of
    /// `gap_bracket` reachable in a test at all.
    #[test]
    fn a_zone_without_transitions_yields_a_probe_sized_bracket() {
        let tz = utc_offset();
        let local = london_gap_local();
        assert!(
            find_transition(&tz, local.and_utc(), 30 * 60).is_none(),
            "a FixedOffset genuinely has no transition to find"
        );
        let (before, after) = gap_bracket(local, &tz);
        assert_eq!(
            before,
            local.and_utc(),
            "no transition means no bracket to report"
        );
        assert_eq!(after, before);
    }
}

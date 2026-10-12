#![cfg(test)]
//! Deterministic `TimeSample` generators for the core's tests.
//!
//! No threads, no mocks, no `Instant`, no wall clock, no sleeping. Every sample is a
//! pure function of `(base, elapsed)`, so a fade test is fully reproducible from the
//! instant values alone and cannot flake on machine load.
//!
//! `monotonic_elapsed` is derived from the SAME synthetic clock as `utc_now`, so
//! CORE-13's skew detector (plan 01-05) sees exactly zero skew unless a test
//! deliberately injects some. That is the default a test wants: a skew signal that
//! appears without being asked for is a bug in the generator, not a finding.

use chrono::{DateTime, Duration, FixedOffset, Utc};

use crate::core::engine::TimeSample;

/// 2025-01-01T00:00:00Z — the fixed epoch every core fade test shares, so a failure in
/// `core::fade` and a failure in `core::engine` can be read against one timeline.
pub fn base() -> DateTime<Utc> {
    DateTime::from_timestamp(1_735_689_600, 0).expect("2025-01-01T00:00:00Z is representable")
}

/// Deterministic sample. `monotonic_elapsed` is derived from the same synthetic clock
/// as `utc_now`, so skew detection sees zero skew unless a test injects some.
pub fn sample(base: DateTime<Utc>, elapsed: Duration) -> TimeSample {
    TimeSample {
        utc_now: base + elapsed,
        offset: FixedOffset::east_opt(0).expect("UTC offset is always representable"),
        monotonic_elapsed: Some(elapsed),
    }
}

/// Uniform 20 Hz series: `0, 50ms, 100ms, …`. **Exactly 200 steps for a 10 s fade** —
/// the last instant is 9 950 ms, i.e. one step SHORT of the deadline. Callers that
/// need the endpoint drive it explicitly, so "reaches the target exactly at
/// anchor + duration" is asserted at the deadline rather than approached at it.
pub fn uniform_series(base: DateTime<Utc>, duration: Duration) -> Vec<TimeSample> {
    let mut v = Vec::new();
    let mut e = Duration::zero();
    while e < duration {
        v.push(sample(base, e));
        e += Duration::milliseconds(50);
    }
    v
}

/// The irregular stream, and the claim it exists to support.
///
/// Each uniform step produces THREE observations:
///
/// 1. the **irregular** instant — the uniform offset plus jitter from `[0, 17, 83, 3, 41]`,
///    so the stream advances unevenly and out of order;
/// 2. the **uniform** instant itself, unchanged; and
/// 3. a **duplicate** of the irregular instant, so the stream also delivers the same
///    reading twice — the case a late timer produces.
///
/// Then one **3 s overshoot** past the deadline, which must clamp to `t = 1`.
///
/// ⚠️ **The jittered offsets alone would NOT support P-8.** With jitter on every step,
/// the irregular stream's instant set is *disjoint* from the uniform set for four
/// steps out of five, so there would be no instant at which to compare the two runs
/// and `p8_irregular_clock_matches_uniform_clock_exactly`'s first assertion —
/// "every instant the uniform run observed, the irregular run observed too" — would
/// be unsatisfiable. Emitting the uniform instant alongside each jittered one is what
/// makes the observed instants a **superset** of `uniform_series`'s, and the superset
/// is exactly what makes the bit-comparison possible: `t` must not depend on HOW MANY
/// samples arrived or in what order, only on the instant itself.
pub fn jittered_series(base: DateTime<Utc>, duration: Duration) -> Vec<TimeSample> {
    /// Jitter in milliseconds, cycled per step. A fixed table, not a PRNG: a
    /// property test that reshuffles on every run cannot be bisected.
    const JITTER_MS: [i64; 5] = [0, 17, 83, 3, 41];

    let mut v = vec![sample(base, Duration::zero())];
    for (i, u) in uniform_series(base, duration)
        .into_iter()
        .enumerate()
        .skip(1)
    {
        let jitter_ms = JITTER_MS[i % JITTER_MS.len()];
        let e = u
            .monotonic_elapsed
            .expect("uniform_series always sets monotonic_elapsed");
        let jittered = sample(base, e + Duration::milliseconds(jitter_ms));
        v.push(jittered); // 1. the irregular observation
        v.push(u); // 2. the uniform instant - this is what makes the set a superset
        v.push(jittered); // 3. a duplicate delivery of the same reading
    }
    v.push(sample(base, duration + Duration::seconds(3))); // the overshoot
    v
}

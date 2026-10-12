//! Day-versus-night, as a value.
//!
//! This is the smallest module in the core and it exists so that day-vs-night has
//! exactly ONE representation. Plan 01-03 shipped an `Engine.night` flag that its
//! transition arm flipped independently of any schedule; two sources of truth
//! diverge on the first transition and nothing reconciles them, so the flag is gone
//! and `Schedule.phase` (surfaced as `Snapshot.phase`) is the only writer.
//!
//! No clock, no I/O, no allocation: the whole module is a comparison.

use chrono::{DateTime, Utc};

/// Which half of the day we are in. `Night` is the tint-on half.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Day,
    Night,
}

/// Phase at `now` for one day's rise/set.
///
/// `Day` is the HALF-OPEN interval `[rise, set)`: at the instant of sunrise we are
/// Day (though a fade has just begun, so `t == 0` and the matrix is still neutral),
/// and at the instant of sunset we are already Night. G-5: `on`/`off` are the fade
/// START, so the phase flips exactly when the fade begins.
///
/// Both endpoints are `DateTime<Utc>` even for a manual schedule, because
/// `Schedule` resolves the wall-clock rule to a concrete instant on every recompute
/// (CORE-11) before it ever reaches here.
pub fn phase_at(now: DateTime<Utc>, rise: DateTime<Utc>, set: DateTime<Utc>) -> Phase {
    if now >= rise && now < set {
        Phase::Day
    } else {
        Phase::Night
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeDelta};

    /// A fixed pair of instants to test the boundaries against. Exact coordinates do
    /// not matter here — `phase_at` never looks at a calendar, only at two instants —
    /// so using round numbers keeps the expected values readable.
    const RISE_HOUR: i64 = 8;
    const SET_HOUR: i64 = 16;
    const RISE_S: i64 = RISE_HOUR * 3600;
    const SET_S: i64 = SET_HOUR * 3600;

    fn base() -> DateTime<Utc> {
        DateTime::from_timestamp(1_735_689_600, 0).expect("2025-01-01T00:00:00Z is representable")
    }
    fn at(offset_secs: i64) -> DateTime<Utc> {
        base() + Duration::seconds(offset_secs)
    }
    fn rise() -> DateTime<Utc> {
        at(RISE_S)
    }
    fn set() -> DateTime<Utc> {
        at(SET_S)
    }

    /// The half-open interval is the whole point of this module, so every one of its
    /// four boundaries is asserted individually rather than sampled in the interior.
    #[test]
    fn day_is_the_half_open_interval_rise_inclusive_set_exclusive() {
        assert_eq!(
            phase_at(rise(), rise(), set()),
            Phase::Day,
            "at sunrise we are Day"
        );
        assert_eq!(
            phase_at(rise() - TimeDelta::milliseconds(1), rise(), set()),
            Phase::Night,
            "one millisecond BEFORE sunrise we are Night"
        );
        assert_eq!(
            phase_at(set() - TimeDelta::milliseconds(1), rise(), set()),
            Phase::Day,
            "one millisecond BEFORE sunset we are still Day"
        );
        assert_eq!(
            phase_at(set(), rise(), set()),
            Phase::Night,
            "at sunset we are already Night"
        );
    }

    /// The wrap case: outside `[rise, set)` on EITHER side is Night, not "unknown"
    /// and not a panic. A schedule whose times are inverted (a data error rather than
    /// a supported configuration) still yields a total function.
    #[test]
    fn outside_the_window_is_night_on_both_sides() {
        assert_eq!(
            phase_at(at(0), rise(), set()),
            Phase::Night,
            "well before sunrise"
        );
        assert_eq!(
            phase_at(at(23 * 3600), rise(), set()),
            Phase::Night,
            "well after sunset"
        );
        // And a full sweep of the interior is Day with no hole in the middle.
        for hour in 0..24 {
            let want = if (RISE_HOUR..SET_HOUR).contains(&hour) {
                Phase::Day
            } else {
                Phase::Night
            };
            assert_eq!(
                phase_at(at(hour * 3600), rise(), set()),
                want,
                "at hour {hour}"
            );
        }
    }

    /// An inverted window (`rise > set`) must not panic and must not claim a
    /// nonsensical state. Half-open `[rise, set)` with `rise >= set` is empty, so
    /// every instant is Night.
    #[test]
    fn an_inverted_window_is_empty_rather_than_a_panic() {
        assert_eq!(phase_at(at(12 * 3600), set(), rise()), Phase::Night);
    }
}

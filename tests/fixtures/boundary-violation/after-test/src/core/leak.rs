// FIXTURE: a planted CORE-15 violation that sits AFTER a `#[cfg(test)]` module.
// Never compiled.
//
// This is the discriminating case for the region exclusion. `test-only` proves the gate
// does not fire INSIDE a `#[cfg(test)]` body; this proves the exclusion STOPS at the
// closing brace instead of swallowing the rest of the file. An implementation that
// switched the region off and never switched it back on would pass `test-only` and pass
// this file - which is why both exist.
//
// The gate MUST exit non-zero here and name the `leaked_below_the_test_module` line.

use chrono::{DateTime, Utc};

pub fn epoch() -> DateTime<Utc> {
    DateTime::from_timestamp(1_735_689_600, 0).expect("fixture epoch is representable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_golden() {
        // Legal: inside the test region.
        let _ = std::fs::read_to_string("tests/fixtures/solar/mid_latitude_london.json");
    }
}

pub fn leaked_below_the_test_module() -> u128 {
    // VIOLATION: outside the test region, in ordinary compiled code. The region's closing
    // brace is two lines above; a `#[cfg(test)]` filter that never terminates is the bug
    // this fixture exists to catch.
    std::time::Instant::now().elapsed().as_millis()
}

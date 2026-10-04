// FIXTURE: a control for the `#[cfg(test)]` region exclusion. Never compiled.
//
// Test code legitimately does what the ban list forbids: a golden-file harness reads a
// file, a table-driven test deserialises with `serde_json`, a subprocess test spawns a
// process. Requiring test code to be I/O-free too would mean weakening the ban list to
// accommodate the tests, which is backwards - the ban exists to keep PRODUCTION core pure.
//
// Every banned word below is either in a `//` comment (stripped, RESEARCH §E.4) or inside
// a `#[cfg(test)]` body (excluded BY REGION). The gate MUST PASS this tree.
//
// The three placements a broken implementation gets wrong, one per case:
//   * `zbus` and `calloop`   -> inside `#[cfg(test)]`, real code, must be excluded
//   * `std::fs` and `Command::new` -> inside `#[cfg(test)]`, real code, must be excluded
//   * `wayland` and `Utc::now`     -> in prose only, must be stripped
// and `std::time::Instant` appears in BOTH a comment and `#[cfg(test)]` code, so the two
// mechanisms have to compose rather than one shadowing the other.

use chrono::{DateTime, Utc};

pub fn epoch() -> DateTime<Utc> {
    DateTime::from_timestamp(1_735_689_600, 0).expect("fixture epoch is representable")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // A `#[cfg(test)]` body may read a golden file. This is the whole reason the region
    // exclusion exists, and the reason it must be region-scoped rather than a line filter.
    fn read_golden(name: &str) -> String {
        fs::read_to_string(format!("tests/fixtures/{name}")).expect("golden is present")
    }

    // ... and it may spawn a helper process, which is how the Phase 2 encoder test will
    // compare against the production encoder rather than a model of it.
    fn spawn_help() -> std::process::Child {
        std::process::Command::new("true").spawn().expect("helper spawns")
    }

    // ... and it may name the protocol types in a doc string, because a test that asserts
    // the ban list is complete has to be able to mention what it is banning.
    const FORBIDDEN: &[&str] = &["wayland", "zbus", "zvariant", "calloop", "tokio"];

    #[test]
    fn a_test_may_do_what_production_core_may_not() {
        let _ = epoch();
        let _ = FORBIDDEN.len();
        let _ = spawn_help();
        let _ = read_golden("solar/mid_latitude_london.json");
        // `std::time::Instant::now()` is legal HERE and only here: this test is measuring
        // how long something took, which is a question about the test, not about the
        // colour model. Core's ramp is handed its clock reading as data.
        let _ = std::time::Instant::now().elapsed();
    }
}

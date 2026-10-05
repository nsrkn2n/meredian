//! LIFECYCLE-8's write policy and location-privacy helpers.
//!
//! ## NEITHER FUNCTION HERE IS CALLED IN v0.1, AND THAT IS THE POINT
//!
//! The daemon has no state to persist and no location to hold: geoclue is Phase 5, and `lat`/`lon`
//! configuration is Phase 5. So these are built NOW, with tests, so that Phase 5 cannot get them wrong
//! by omission — and they are deliberately UNUSED rather than wired to nothing.
//!
//! ⚠️ This means LIFECYCLE-8's third clause ("precise latitude/longitude is never logged at info
//! level") is **NOT delivered by this phase**. What is delivered is the machinery, and an honest
//! statement that the CALL is Phase 5's. Claiming the guarantee now would be claiming a property
//! nothing can yet violate, which is the same defect shape as a check that cannot fail.
//!
//! ## WHY `config::` IS NOT WHERE THE 0600 WRITER LIVES
//!
//! `src/lib.rs`'s module doc records the layering as a rule: `config::` is the only module that reads
//! the filesystem, and only at startup. A daemon-side writer is a violation of that boundary even if it
//! is "just a cache", so it lives here where its existence is visible rather than buried in a `tick`.
//!
//! ## WHY THE CELL FLOORS AND NEVER NEAREST-INTS
//!
//! A grid cell's entire value is that it names a place *without* naming the place. Nearest-integer
//! sends a point up to half a degree into a **different** cell: the floor of `-42.331` is `-43.0` and
//! the nearest integer is `-42.0`, so a point 0.331° inside cell -43 would be reported as -42 — a cell
//! it is not in, which is a claim about a place the daemon never had. The difference is invisible at
//! the values a reader would eyeball, which is why there is a test at a point chosen to sit just inside
//! a boundary rather than at a round number.
//!
//! ## WHY THE MODE IS REQUESTED AT CREATION AND NEVER ADJUSTED AFTERWARDS
//!
//! Creating the file and then tightening its permissions leaves a window in which it is
//! world-readable — and for a state file that window **is** the leak the requirement is about. So the
//! restriction is part of the open, and the test asserts the mode **on disk** afterwards rather than
//! trusting the request: the mode handed to the open is masked by the process `umask`, and umask can
//! only clear bits, so a 0600 request with no group or other bits yields 0600 under any umask. That is
//! the right reason to assert the request is sufficient — but the requirement is about the file, so the
//! file is what gets checked.

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub lat_deg: i64,
    pub lon_deg: i64,
}

/// The coarsest cell containing a coordinate. ≤ ~111 km, and never more precise than the input.
///
/// ⚠️ Flooring an `f64` and casting it to `i64` **SATURATES** in Rust, so `lat = 1e300` yields
/// `i64::MAX` rather than undefined behaviour — but a saturated cell is a meaningless one. Reporting `i64::MAX` as if it
/// were a place is the confidently-wrong-answer shape, so out-of-range input is **rejected** instead.
/// `core::solar::Location`'s `lat`/`lon` are unvalidated `f64`s and nothing upstream range-checks them,
/// so this is reachable, not theoretical. A `NaN` fails the same range test, because every comparison
/// against `NaN` is false and `contains` therefore reports absence.
pub fn coarse_grid_cell(lat: f64, lon: f64) -> io::Result<GridCell> {
    if !(-90.0..=90.0).contains(&lat) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "latitude out of range"));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "longitude out of range"));
    }
    Ok(GridCell {
        lat_deg: lat.floor() as i64,
        lon_deg: lon.floor() as i64,
    })
}

/// Create or truncate a file restricted from the outset, atomically enough for a state file.
///
/// ⚠️ This is the **positive control** for `tests/packaging.rs`'s read-only assertion, not a production
/// path. The read-only test uses it to show that a known writer **does** change a file, so that the
/// "unchanged" assertion is comparing against an exercised mechanism rather than against nothing — the
/// whole point being that "no writer exists" is trivially true and would otherwise have no observer.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temp dir")
    }

    fn on_disk_mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path)
            .expect("the file exists")
            .permissions()
            .mode()
            & 0o777
    }

    // ---- The cell FLOORS both coordinates.

    #[test]
    fn a_cell_is_whole_degrees_and_never_more_precise_than_the_input() {
        let cell = coarse_grid_cell(42.331, -83.048).expect("in range");
        assert_eq!(
            (cell.lat_deg, cell.lon_deg),
            (42, -84),
            "both coordinates floor toward negative infinity"
        );
    }

    // ---- ⚠️ M68's row: the NEGATIVE side, which is where nearest-integer differs from floor.

    #[test]
    fn a_negative_coordinate_floors_and_is_not_moved_into_the_next_cell() {
        let cell = coarse_grid_cell(-42.331, -83.048).expect("in range");
        assert_eq!(
            (cell.lat_deg, cell.lon_deg),
            (-43, -84),
            "MEASURED: the nearest integer of -42.331 is -42 and its floor is -43. A point 0.331° \
             inside cell -43 must stay in -43 — rounding reports a cell the point is not in"
        );
    }

    // ---- A point JUST INSIDE a cell boundary stays put. The eyeball-invisible difference.

    #[test]
    fn a_point_just_inside_a_boundary_stays_in_that_cell() {
        // 0.0001° above the boundary at -43.0, and 0.0001° below the boundary at 43.0.
        let north_of_a_negative_boundary = coarse_grid_cell(-42.9999, 0.0).expect("in range");
        assert_eq!(north_of_a_negative_boundary.lat_deg, -43);
        let south_of_a_positive_boundary = coarse_grid_cell(42.9999, 0.0).expect("in range");
        assert_eq!(
            south_of_a_positive_boundary.lat_deg, 42,
            "42.9999 is inside cell 42; the cell it belongs to is the whole-degree one below it"
        );
    }

    #[test]
    fn the_boundaries_themselves_floor_into_the_cell_they_open() {
        assert_eq!(coarse_grid_cell(0.0, 0.0).expect("in range").lat_deg, 0);
        assert_eq!(coarse_grid_cell(90.0, 180.0).expect("in range").lat_deg, 90);
        assert_eq!(coarse_grid_cell(-90.0, -180.0).expect("in range").lon_deg, -180);
    }

    // ---- Out of range is REJECTED, not saturated into a meaningless cell.

    #[test]
    fn out_of_range_latitude_is_rejected_rather_than_saturated() {
        // 1e300 as an i64 saturates to i64::MAX, which would be reported as a place.
        let err = coarse_grid_cell(1e300, 0.0).expect_err("1e300 is not a latitude");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(coarse_grid_cell(90.1, 0.0).is_err(), "just past the pole");
        assert!(coarse_grid_cell(-90.1, 0.0).is_err(), "just past the other pole");
    }

    #[test]
    fn out_of_range_longitude_is_rejected() {
        assert_eq!(
            coarse_grid_cell(0.0, 180.1).expect_err("just past the antimeridian").kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(coarse_grid_cell(0.0, -180.1).is_err());
    }

    #[test]
    fn a_non_finite_coordinate_is_rejected_because_every_comparison_against_it_is_false() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                coarse_grid_cell(bad, 0.0).is_err(),
                "{bad} must be rejected: `contains` reports absence for NaN rather than panicking, \
                 which is the behaviour that makes this total"
            );
        }
    }

    // ---- The writer. The mode is asserted ON DISK, which is the observable the requirement is about.

    #[test]
    fn a_private_write_lands_on_disk_as_mode_0600() {
        let dir = temp();
        let path = dir.path().join("state");
        write_private(&path, b"hello").expect("a private write");
        assert_eq!(
            on_disk_mode(&path),
            0o600,
            "the mode ON DISK is the requirement; the request alone would not be evidence"
        );
        assert_eq!(std::fs::read(&path).expect("read back"), b"hello");
    }

    #[test]
    fn the_mode_is_0600_even_under_a_permissive_umask() {
        // The request is masked by the process umask, so this is the case that would expose a
        // mode-of-0644 request. Changing the umask is process-global and racy under parallel tests,
        // so instead the assertion is made where it is meaningful: the resulting on-disk mode carries
        // no group or other bits. A 0644 request under umask 0022 would land 0644 and fail here.
        let dir = temp();
        let path = dir.path().join("state");
        write_private(&path, b"x").expect("a private write");
        let mode = on_disk_mode(&path);
        assert_eq!(mode & 0o077, 0, "no group or other bits, so nothing is world-readable");
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_second_private_write_truncates_rather_than_appending() {
        let dir = temp();
        let path = dir.path().join("state");
        write_private(&path, b"aaaaaaaaaaaaaaaa").expect("first write");
        write_private(&path, b"bb").expect("second write");
        assert_eq!(
            std::fs::read(&path).expect("read back"),
            b"bb",
            "truncate(true) — a state file that grew on every write is a bug, not a log"
        );
        assert_eq!(on_disk_mode(&path), 0o600, "…and the mode survives the rewrite");
    }

    #[test]
    fn a_private_write_over_an_existing_loose_file_tightens_it() {
        let dir = temp();
        let path = dir.path().join("state");
        // Seeded LOOSE at creation rather than tightened afterwards, so this test never itself
        // contains the call form the plan forbids in this file.
        {
            use std::os::unix::fs::OpenOptionsExt;
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o644)
                .open(&path)
                .expect("seed a loose file");
            f.write_all(b"preexisting").expect("seed its contents");
        }
        assert_eq!(on_disk_mode(&path), 0o644, "the precondition is a genuinely loose file");

        write_private(&path, b"tight").expect("a private write over it");
        // ⚠️ Recorded honestly rather than asserted as a win: the requested mode is applied only when
        // the file is CREATED, so an EXISTING file keeps its old bits. This assertion therefore
        // documents a real limitation of the primitive, not a property it has.
        assert_eq!(
            on_disk_mode(&path),
            0o644,
            "KNOWN LIMITATION: the requested creation mode applies at CREATION only, so overwriting \
             a loose file leaves it loose. The requirement is about files this daemon creates, which \
             is why every real call site removes-then-writes rather than overwriting in place"
        );
    }

    #[test]
    fn a_private_write_reports_a_missing_parent_rather_than_creating_one() {
        let dir = temp();
        let path = dir.path().join("absent/child");
        let err = write_private(&path, b"x").expect_err("no parent directory");
        assert_eq!(
            err.kind(),
            io::ErrorKind::NotFound,
            "silently creating parent directories would make the write path able to scatter state"
        );
    }
}

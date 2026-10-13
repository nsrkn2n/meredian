//! LOCATION-6 tier 4 — the last-fix cache: round-trip, 0600 on disk, XDG-correct paths, and a
//! reader that survives anything a future version or a human writes.
//!
//! # WHY THERE IS NO `set_var` ANYWHERE IN THIS FILE
//!
//! Rust 2024 made in-process environment mutation `unsafe`, and this repo has the hazard on record
//! twice: `tests/notify_cli.rs:109-110` and `STATE.md`'s 04-05 note that several bus tests run in
//! PARALLEL in one binary, so a process-global variable would let one test's environment become
//! another's. `cache_path_from(home, xdg_state)` takes its inputs as ARGUMENTS, which is why the
//! path tests here need no child process and no lock: they pass the values directly.
//!
//! # WHAT IS NOT PROVED HERE
//!
//! That `$XDG_STATE_HOME` from the REAL environment reaches the cache. `cache_path()` is a two-line
//! wrapper over the pure function and a source-shape assertion pins that it reads exactly those two
//! variables — the wrapper is not re-implemented in a test, which is the discipline this repo
//! records as "a test against a reimplementation proves only that the reimplementation works".

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use meredian::privacy::location_cache::{
    CacheFix, CacheRecord, KIND_FIX, SOURCE_GEOCLUE, cache_path_from, read_fix_at, read_record_at,
    write_fix_to,
};

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temp dir")
}

fn on_disk_mode(path: &Path) -> u32 {
    std::fs::metadata(path)
        .expect("the file exists")
        .permissions()
        .mode()
        & 0o777
}

/// A record with a NON-ROUND coordinate on the negative side and a non-round accuracy.
///
/// 🔴 **ASYMMETRIC ON PURPOSE.** A symmetric fixture — `lat = 50, lon = 8` — cannot tell a swapped
/// pair from a correct one, and `lat = -8.4` against `lon = 50.1` can. The repo's own history records
/// exactly this trap twice (02-03's transposition-invariant diagonal, 02-05's bound-invisible
/// `bind`), so the fixture is chosen so the assertion can fail.
fn a_fix() -> CacheFix {
    CacheFix::from_fix(-8.405_138, 50.100_001, 18.5, 1_791_666_193, 1_791_666_400)
}

// ---------------------------------------------------------------------------
// The round trip — the whole format, in both directions.
// ---------------------------------------------------------------------------

/// 🔴 **PLANTED POSITIVE AND IT IS WHAT MAKES EVERY "garbage" TEST BELOW MEANINGFUL.** If the
/// reader rejected everything, `garbage_is_none_not_panic` would pass while the cache was dead.
#[test]
fn a_written_fix_reads_back_field_for_field() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    let fix = a_fix();

    write_fix_to(&path, &fix, 1_791_666_400).expect("a private write of a fix");

    let back = read_fix_at(&path).expect("what was written is read back");
    assert_eq!(
        back.source, SOURCE_GEOCLUE,
        "the provenance survives the round trip"
    );
    assert_eq!(
        back.lat(),
        fix.lat(),
        "the latitude, to the last digit written"
    );
    assert_eq!(
        back.lon(),
        fix.lon(),
        "and the longitude — the asymmetric fixture is what makes a swapped pair fail here"
    );
    assert_eq!(back.accuracy_m(), fix.accuracy_m());
    assert_eq!(
        back.timestamp_s, fix.timestamp_s,
        "the MEASUREMENT's clock, not the write's"
    );
    assert_eq!(
        back.updated_s, 1_791_666_400,
        "the WRITE's clock, which is the cache's age"
    );
}

/// 🔴 **THE MISSING STATE DIRECTORY IS CREATED BY THE WRITE ITSELF — THE `os error 2` WITNESS.**
///
/// MEASURED defect: on a host where `~/.local/state/meredian/` did not exist, the first
/// accepted fix failed with `No such file or directory (os error 2)` and the cache never
/// came into existence. LOCATION-6 tier 4 was dead until a human created the directory,
/// and every restart re-acquired — which is also why the daemon's `status` block could
/// never fill in from the cache.
///
/// The path is nested TWO levels below the tempdir, so this exercises `create_dir_all`'s
/// recursive half, not just a single `mkdir`.
#[test]
fn the_fix_write_creates_a_missing_parent_directory() {
    let dir = temp();
    let path = dir
        .path()
        .join("state")
        .join("meredian")
        .join("location.toml");
    assert!(
        !path.parent().expect("the path has a parent").exists(),
        "PLANTED POSITIVE: the state directory really is absent before the write"
    );

    write_fix_to(&path, &a_fix(), 1_791_666_400)
        .expect("the write must create the missing state directory, not fail with os error 2");

    let back = read_fix_at(&path).expect("and the record is readable back immediately");
    assert_eq!(back.lat(), a_fix().lat());
    assert_eq!(
        on_disk_mode(&path),
        0o600,
        "creating the directory must not relax the file's 0600 discipline"
    );
}

/// The file is a TOML document, not an opaque blob: a human can read it, and the `kind` field is
/// what makes the forward-compatible vocabulary visible on disk.
#[test]
fn the_written_file_is_a_toml_document_with_the_reserved_kind() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    write_fix_to(&path, &a_fix(), 1_791_666_400).expect("a private write");

    let text = std::fs::read_to_string(&path).expect("read back");
    assert!(
        text.contains(&format!("kind = \"{KIND_FIX}\"")),
        "the record names its kind, which is the extensibility point: {text}"
    );
    assert!(
        text.contains("source = \"geoclue\""),
        "and its provenance: {text}"
    );
    // 🔴 Every float carries a fractional part. `Debug`'s `{:?}` guarantees one, and this asserts
    // the guarantee on disk rather than trusting the formatter: `lat = -8` would be an integer and
    // a future reader typed on integers would silently change what the field means.
    assert!(
        text.contains("lat = -8.405138"),
        "the latitude is a TOML FLOAT, with its fractional part: {text}"
    );
    assert!(
        text.contains("accuracy_m = 18.5"),
        "the accuracy too: {text}"
    );
}

/// A second write REPLACES the record. A state file that grew on every fix would be a log.
#[test]
fn a_second_write_replaces_rather_than_appends() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    write_fix_to(&path, &a_fix(), 1_791_666_400).expect("first write");
    let first_len = std::fs::metadata(&path).expect("metadata").len();

    // A DIFFERENT fix: if the reader returned the old record the length would match but the
    // coordinates would not.
    let other = CacheFix::from_fix(51.5074, -0.1278, 25.0, 1_791_667_000, 1_791_667_100);
    write_fix_to(&path, &other, 1_791_667_100).expect("second write");

    let back = read_fix_at(&path).expect("the second record is what reads back");
    assert_eq!((back.lat(), back.lon()), (51.5074, -0.1278));
    assert_eq!(back.timestamp_s, 1_791_667_000);
    assert_le(
        std::fs::metadata(&path).expect("metadata").len(),
        first_len.max(1),
        "the file did not grow: `write_private` truncates",
    );
}

/// A tiny helper so the assertion above reads as intent rather than as a comparison.
fn assert_le(got: u64, limit: u64, why: &str) {
    assert!(got <= limit, "{why}: {got} > {limit}");
}

// ---------------------------------------------------------------------------
// 0600, on disk — the requirement is about the FILE.
// ---------------------------------------------------------------------------

/// 🔴 **THE MODE IS ASSERTED ON DISK, WHICH IS THE ONLY FORM OF THIS ASSERTION THAT IS EVIDENCE.**
/// The mode handed to `open` is masked by the process umask, so a 0644 request under a permissive
/// umask would still land world-readable while the request itself read as correct.
#[test]
fn the_cache_file_is_0600_on_disk() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    write_fix_to(&path, &a_fix(), 1_791_666_400).expect("a private write");

    let mode = on_disk_mode(&path);
    assert_eq!(
        mode, 0o600,
        "the file this daemon creates carries no group or other bits at all"
    );
    assert_eq!(
        mode & 0o077,
        0,
        "…stated separately so a 0640 would fail here too"
    );
}

/// 🔴 **THE ONE RECORDED LIMITATION OF `write_private`, AND WHAT THE CACHE DOES ABOUT IT.** A
/// requested creation mode applies at CREATION only, so overwriting an existing loose file would
/// leave it loose. The cache removes first, which is why this test — seeded LOOSE, exactly as
/// `privacy.rs`'s own positive control seeds it — ends at 0600.
#[test]
fn a_cache_file_left_loose_by_an_older_build_is_tightened_on_the_next_write() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&path)
            .expect("seed a loose file");
        f.write_all(b"kind = \"fix\"\n").expect("seed its contents");
    }
    assert_eq!(
        on_disk_mode(&path),
        0o644,
        "the precondition is genuinely loose"
    );

    write_fix_to(&path, &a_fix(), 1_791_666_400).expect("a private write over it");
    assert_eq!(
        on_disk_mode(&path),
        0o600,
        "remove-then-write makes the mode a property of the WRITE, not of the file's history"
    );
}

// ---------------------------------------------------------------------------
// The reader is tolerant: garbage, unknown kinds, unusable coordinates, no file.
// ---------------------------------------------------------------------------

/// 🔴 **GARBAGE MUST NOT PANIC, AND THE DISTINCTION THAT MATTERS IS `None` RATHER THAN AN `Err`.** A
/// daemon that treated an unreadable cache as fatal would refuse to start on a machine whose
/// `$XDG_STATE_HOME` happened to hold a truncated file — a first-run-shaped failure with no remedy
/// the user could act on.
#[test]
fn garbage_is_none_not_panic() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    for garbage in [
        "",
        "not toml at all {{{",
        "kind = \"fix\"\nlat = \n",
        "[location]\nlat = 1\n",
        "kind = 42\n",
    ] {
        std::fs::write(&path, garbage).expect("plant the garbage");
        assert_eq!(
            read_fix_at(&path),
            None,
            "garbage must read as `None`, so the daemon acquires instead of dying: {garbage:?}"
        );
    }
}

/// 🔴 **THE FORWARD-COMPATIBILITY PIN, AND IT IS THE POINT OF THE WHOLE SCHEMA.** A record with a
/// `kind` this version does not implement is CLASSIFIED, not rejected: a daemon must still start
/// against a file written by a NEWER version, and the file must still be readable rather than
/// silently mistaken for garbage.
///
/// ⚠️ **THE PLANTED KIND MOVED, AND THAT IS THE MEASUREMENT THIS TEST EXISTS TO RECORD.** When 05-04
/// wrote this, `kind = "advisory"` was the RESERVATION — the literal string 05-05 was going to use,
/// planted as "a kind this version does not implement". 05-05 filled the reservation, so that exact
/// string is no longer unknown: it is [`CacheRecord::Advisory`], tested where it belongs in
/// `tests/location_status.rs`. Planting it here would now be testing the wrong thing, so the
/// forward-compat case is re-planted with a kind that is STILL unimplemented — which keeps the
/// property under test (an unknown kind is classified, never fatal) while the specific string moves
/// on. A schema whose only forward-compat witness names a kind that has since shipped is a witness
/// that has quietly become a test of the present.
#[test]
fn an_unknown_kind_is_classified_rather_than_crashing() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    std::fs::write(
        &path,
        "kind = \"future-kind-not-yet-invented\"\nreason = \"whatever it says\"\n",
    )
    .expect("hand-write a record from a version this build has not heard of");

    let record = read_record_at(&path).expect("a known-shaped record parses");
    assert_eq!(
        record,
        CacheRecord::Unknown {
            kind: "future-kind-not-yet-invented".to_owned()
        },
        "the reader NAMES the kind it does not implement, so a future version's record is visible \
         rather than silently mistaken for garbage"
    );
    assert_eq!(
        read_fix_at(&path),
        None,
        "…and no fix is served from it, because an unknown kind carries nothing this daemon trusts"
    );
}

/// The reader re-validates every number, because the file is on disk and a human can edit it.
///
/// 🔴 **CONFIG VALIDATION NEVER PRODUCES ONE OF THESE — WHICH IS EXACTLY WHY THE READER MUST NOT
/// ASSUME NONE EXISTS.** `[location]`'s range rules are load-time and this file is written later, by
/// a different code path, with no user typing in the loop.
#[test]
fn a_hand_edited_unusable_coordinate_is_treated_as_garbage() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    for (doc, what) in [
        (
            "kind = \"fix\"\nsource = \"geoclue\"\nlat = 91\nlon = 0\naccuracy_m = 10\ntimestamp_s = 1\nupdated_s = 1\n",
            "a latitude past the pole",
        ),
        (
            "kind = \"fix\"\nlat = 0\nlon = 181\naccuracy_m = 10\ntimestamp_s = 1\nupdated_s = 1\n",
            "a longitude past the antimeridian",
        ),
        (
            "kind = \"fix\"\nlat = nan\nlon = 0\naccuracy_m = 10\ntimestamp_s = 1\nupdated_s = 1\n",
            "a NaN latitude",
        ),
        (
            "kind = \"fix\"\nlat = 0\nlon = 0\naccuracy_m = -5\ntimestamp_s = 1\nupdated_s = 1\n",
            "a negative accuracy",
        ),
        (
            "kind = \"fix\"\nlat = 0\nlon = 0\naccuracy_m = 10\n",
            "a fix with its fields missing",
        ),
    ] {
        std::fs::write(&path, doc).expect("plant the file");
        assert_eq!(
            read_fix_at(&path),
            None,
            "{what} must be discarded rather than scheduled from"
        );
    }
}

/// An ABSENT cache is the ordinary first-run case and must be silent: a daemon that announced its
/// empty cache on every startup would train the user to ignore its advisories.
#[test]
fn an_absent_cache_file_is_none_and_silent() {
    let dir = temp();
    let path = dir.path().join("no-such-file.toml");
    assert_eq!(read_fix_at(&path), None, "no file is not an error");
    assert_eq!(read_record_at(&path), None);
}

/// The writer refuses what the reader would discard, so a bad write is a returned error naming the
/// field rather than a silent no-op discovered a restart later.
#[test]
fn the_writer_refuses_an_unusable_coordinate() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    let err = write_fix_to(&path, &CacheFix::from_fix(f64::NAN, 0.0, 10.0, 1, 1), 1)
        .expect_err("a NaN latitude cannot be cached");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(
        !path.exists(),
        "nothing was written, so a failed record cannot leave a half-file behind"
    );
}

/// A record claiming a source this daemon did not write is discarded. `source` is provenance, not an
/// extensibility point — the extensibility point is `kind`, tested above.
#[test]
fn an_unrecognised_source_is_discarded_rather_than_believed() {
    let dir = temp();
    let path = dir.path().join("location.toml");
    std::fs::write(
        &path,
        "kind = \"fix\"\nsource = \"something-else\"\nlat = 1\nlon = 2\naccuracy_m = 3\ntimestamp_s = 4\nupdated_s = 5\n",
    )
    .expect("hand-write the file");
    assert_eq!(
        read_fix_at(&path),
        None,
        "the safe outcome is re-acquiring, never scheduling from a record of unknown origin"
    );
}

// ---------------------------------------------------------------------------
// The path — pure, so no child process and no `set_var`.
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-6's VERBATIM PATH**, asserted component by component against
/// `$HOME/.local/state/meredian/location.toml`. The whole-string comparison is not redundant: the
/// per-component checks would pass a path that inserted an extra directory.
#[test]
fn the_real_path_default_is_the_specs_own() {
    let path = cache_path_from(PathBuf::from("/home/u"), None);
    assert_eq!(
        path,
        PathBuf::from("/home/u/.local/state/meredian/location.toml"),
        "the XDG base-directory spec's default state directory is LOCATION-6's literal path"
    );
}

/// `$XDG_STATE_HOME` wins, and an EMPTY value counts as absent for the same reason
/// `location::parse_bus_address` treats it so.
#[test]
fn xdg_state_home_wins_over_home_and_empty_counts_as_absent() {
    let home = PathBuf::from("/home/u");

    let with_xdg = cache_path_from(home.clone(), Some(OsString::from("/tmp/xdg-state")));
    assert_eq!(
        with_xdg,
        PathBuf::from("/tmp/xdg-state/meredian/location.toml"),
        "the override is honoured in full, with no `.local/state` in the middle"
    );

    // An exported-but-empty variable is what a compositor `exec` line produces, and
    // `/meredian/location.toml` would be a path no unprivileged user can write — a failure that
    // looks exactly like a permissions bug.
    for empty in [OsString::new(), OsString::from("")] {
        assert_eq!(
            cache_path_from(home.clone(), Some(empty)),
            home.join(".local/state/meredian/location.toml"),
            "an empty $XDG_STATE_HOME is the spec's default, not the filesystem root"
        );
    }
}

/// The wrapper reads exactly the two variables the pure function takes, and nothing else.
///
/// ⚠️ **THIS IS A SOURCE-SHAPE CHECK AND IT IS LABELLED AS ONE.** `cache_path()` is two statements
/// over the tested function; what is worth pinning is that it does not grow a third input — a
/// `TMPDIR` fallback, or a `getpwuid` guess — because that would be a path no test here chose.
#[test]
fn the_path_wrapper_reads_exactly_the_two_variables() {
    let src = include_str!("../src/privacy.rs");
    let body = src
        .split("pub fn cache_path() -> PathBuf {")
        .nth(1)
        .and_then(|rest| rest.split("\n    }").next())
        .expect("`cache_path` must exist for this check to see it at all");
    assert_eq!(
        body.matches("std::env::var_os").count(),
        2,
        "exactly two variables are read — HOME and XDG_STATE_HOME: {body}"
    );
    assert!(
        body.contains("\"HOME\""),
        "$HOME, for the spec default: {body}"
    );
    assert!(
        body.contains("\"XDG_STATE_HOME\""),
        "and the override: {body}"
    );
    assert!(
        !body.contains("TMPDIR"),
        "a temporary-directory fallback would write the cache somewhere the next boot does not look: {body}"
    );
}

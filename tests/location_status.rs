//! 05-05: the advisory record — GeoClue's silence and denials as a readable file entry — plus the
//! CLI witnesses for the `status` location block.
//!
//! # 🔴 THE SHARED BUS HARNESS IS INCLUDED, NOT COPIED
//!
//! ```ignore
//! #[path = "location_bus/mod.rs"] mod bus;
//! ```
//!
//! 🔴 **NO `../` PREFIX: a `#[path]` on a `mod` declared inside `tests/<name>.rs` resolves RELATIVE
//! TO `tests/`**, so `"../location_bus/mod.rs"` would point at `<repo>/location_bus/mod.rs` and fail
//! to compile. `Fixture::with_empty_bus()` lives in that module for this file's benefit and 05-06's
//! `tests/location_no_geoclue.rs` includes it the same way.
//!
//! # 🔴 NOTHING HERE MUTATES THE ENVIRONMENT
//!
//! Rust 2024 made in-process environment mutation `unsafe`, this repo has the hazard on record
//! (`tests/notify_cli.rs:109-110`; `STATE.md`'s 04-05 note that bus tests run in PARALLEL in one
//! binary, so a process-global variable would let one test's state become another's). Every path and
//! every bus address here is an ARGUMENT, and the CLI witnesses hand theirs to a CHILD PROCESS.
//!
//! # 🔴 NO TEST IN THIS FILE WRITES THE OPERATOR'S REAL STATE FILE
//!
//! `serve_with` takes `ServeSeams::cache_path`, so the advisory a live bus leaves behind lands in a
//! tempdir the test owns. 05-04's witnesses could not have said that — see `ServeSeams::cache_path`.

#[path = "location_bus/mod.rs"]
mod bus;

use bus::*;

use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use meredian::location::{BackoffSchedule, FIRST_FIX_TIMEOUT};
use meredian::privacy::location_cache::{
    CacheFix, CacheRecord, KIND_ADVISORY, read_record_at, write_advisory_to, write_fix_to,
};

/// 05-01's denial example, verbatim — the string GeoClue2's `AccessDenied` carries and the only
/// place that explanation exists (F4/D5). Planted as the positive in `reason_survives_quoting`.
const DENIAL_EXAMPLE: &str = "'meredian' disallowed, no agent for UID 1001";

// ---------------------------------------------------------------------------
// 1. The advisory arm, on its own
// ---------------------------------------------------------------------------

/// The whole `advisory` record round-trips: the reason survives character for character, and
/// `updated_s` is the clock of the WRITE — the same distinction `CacheFix` makes, with only one
/// clock because an advisory has no measurement to age from.
#[test]
fn an_advisory_record_round_trips() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("location.toml");

    write_advisory_to(&path, "could not acquire a GeoClue2 client: denied", 1_791_673_143)
        .expect("a private write of an advisory");

    let record = read_record_at(&path).expect("what was written is read back");
    assert_eq!(
        record,
        CacheRecord::Advisory {
            reason: "could not acquire a GeoClue2 client: denied".to_owned(),
            updated_s: 1_791_673_143,
        },
        "the reason and the write clock both survive, and nothing else is invented"
    );
    // And it is the reserved kind 05-04 left room for, on disk as well as in the value.
    //
    // 🔴 **ASSERTED ON THE `kind =` LINE, NOT ON A SUBSTRING OF THE WHOLE FILE — the repo's own
    // "a grep that measures the documentation" trap, in a fresh disguise.** The advisory renderer's
    // OWN COMMENT mentions `kind = "fix"` to explain what overwrites it, so
    // `!text.contains("kind = \"fix\"")` is false on a perfectly correct file. A line that STARTS
    // with `kind = ` cannot be satisfied by prose.
    let text = std::fs::read_to_string(&path).expect("the file is readable");
    let kind_line = text
        .lines()
        .find(|l| l.starts_with("kind = "))
        .expect("the record carries a `kind` key");
    assert_eq!(
        kind_line,
        format!("kind = \"{KIND_ADVISORY}\""),
        "the record must SAY it is an advisory, so the reserved vocabulary is visible on disk: {text}"
    );
}

/// 🔴 **RECOVERY IS STRUCTURAL, NOT A CLEANUP STEP — THE PLANTED POSITIVE FOR "NEWEST WINS".**
///
/// write advisory → write fix → read → **Fix**. There is no tombstone, no delete and no ordering
/// rule anywhere in the code: the file holds one record, and a fix simply overwrites the advisory.
/// A reader that kept the advisory around — or that read the file twice — would fail here.
#[test]
fn advisory_overwritten_by_fix_record() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("location.toml");

    write_advisory_to(&path, "no usable GeoClue bus (connection refused)", 1_791_673_000)
        .expect("the advisory is written first");
    assert!(
        matches!(read_record_at(&path), Some(CacheRecord::Advisory { .. })),
        "🔴 PLANTED POSITIVE: before the fix arrives the record IS the advisory, so the assertion \
         below is about a real overwrite rather than about a file that was never an advisory"
    );

    let fix = CacheFix::from_fix(51.5074, -0.1278, 3_000.0, 1_791_673_143, 1_791_673_200);
    write_fix_to(&path, &fix, 1_791_673_200).expect("an accepted fix lands later");

    match read_record_at(&path).expect("the newest record is readable") {
        CacheRecord::Fix(back) => {
            assert_eq!(back.lat(), fix.lat(), "and it is the FIX, not the advisory's shadow");
            assert_eq!(back.lon(), fix.lon());
        }
        other => panic!("🔴 a later fix must REPLACE the advisory, not coexist with it: {other:?}"),
    }
}

/// 🔴 **THE REASON IS THE DIAGNOSIS, SO IT MUST SURVIVE THE FILE — AND THE DENIAL EXAMPLE IS THE
/// CASE THAT PROVES IT.** GeoClue2's `AccessDenied` carries an agent's explanation, and that string
/// is the only place it exists; a writer that could not round-trip it would turn an actionable error
/// into an unreadable file on the one path whose whole purpose is to be read.
///
/// The planted positive is 05-01's own example, which contains **single** quotes. The real advisory
/// is stricter still, because `AcquireError`'s `Debug` spelling wraps the words in DOUBLE quotes
/// too — so the second case below is what `denied_start_records_the_reason` asserts against.
#[test]
fn reason_survives_quoting() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("location.toml");

    write_advisory_to(&path, DENIAL_EXAMPLE, 1_791_673_143).expect("the quoted reason is written");
    match read_record_at(&path).expect("readable") {
        CacheRecord::Advisory { reason, .. } => assert_eq!(
            reason, DENIAL_EXAMPLE,
            "🔴 the agent's own words must arrive character for character; anything less is a \
             diagnosis the user cannot act on"
        ),
        other => panic!("expected an advisory, got {other:?}"),
    }

    // The DOUBLY-quoted shape a real denial produces, because `AcquireError`'s `Debug` spelling is
    // `StartDenied("...")` and the inner words carry single quotes of their own.
    let through_debug = format!(
        "could not acquire a GeoClue2 client: StartDenied(\"org.freedesktop.DBus.Error.\
         AccessDenied: {DENIAL_EXAMPLE}\")"
    );
    write_advisory_to(&path, &through_debug, 1_791_673_144).expect("the doubly-quoted reason");
    match read_record_at(&path).expect("readable") {
        CacheRecord::Advisory { reason, .. } => assert_eq!(
            reason, through_debug,
            "🔴 a reason carrying BOTH quote kinds must still round-trip, or the denial the daemon \
             actually reports is the one it cannot record"
        ),
        other => panic!("expected an advisory, got {other:?}"),
    }
}

/// A record with `kind = "advisory"` and no `reason` is `None`, never an empty label.
///
/// `status` renders an advisory as `unavailable (<reason>)`. A record whose reason did not survive
/// would render `unavailable ()` — LOCATION-7's forbidden blank field arriving through the back door.
/// So the record is dropped and `status` falls through to its own text instead.
#[test]
fn an_advisory_without_its_reason_is_dropped_not_blank() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("location.toml");
    std::fs::write(&path, "kind = \"advisory\"\nupdated_s = 5\n").expect("hand-write the record");

    assert_eq!(
        read_record_at(&path),
        None,
        "a reason-less advisory is dropped, so `status` renders `no location source` rather than an \
         empty bracket"
    );
}

// ---------------------------------------------------------------------------
// 2. The live bus — a denial and a missing service both leave words behind
// ---------------------------------------------------------------------------

/// 🔴 **F4: A DENIED `Start()` LEAVES ITS OWN WORDS ON DISK.**
///
/// Driven through the REAL `serve_with` against a REAL private bus with 05-02's denial fake — the
/// same fixture `tests/location_geoclue.rs` uses, included rather than copied. The advisory LOG is
/// captured through `ServeSeams::log` (so nothing scrapes stderr) and the advisory RECORD is read
/// from the tempdir `ServeSeams::cache_path` points at, which is the only reason this test can look
/// at a file at all.
///
/// The assertion is on the record, not on the log: `status` reads the file, and F4's claim is that
/// the words that diagnose the denial are the ERROR'S OWN — so they have to survive the whole trip
/// through the file to be usable at all.
#[test]
fn denied_start_records_the_reason() {
    let Some(fx) = Fixture::start("denied_start_records_the_reason", true, Recipe::Default) else {
        return;
    };
    let fx = Arc::new(fx);
    let (inward, _rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let schedule = BackoffSchedule {
        initial: StdDuration::from_millis(20),
        cap: StdDuration::from_millis(160),
        factor: 2,
    };
    let (_cache_dir, cache_path) = scratch_cache();

    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        schedule,
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    // The advisory LOG is what proves the thread actually ran; the RECORD is what is being tested.
    assert!(
        wait_until(|| !log.lines().is_empty(), gate_ceiling()),
        "the denial must produce its advisory: {:?}",
        log.lines()
    );
    drop(stop_tx);
    let _ = done_rx.recv_timeout(gate_ceiling());
    worker.join().expect("the worker returns");

    let record = read_record_at(&cache_path)
        .expect("🔴 the denial must leave a record behind, or `meredian status` cannot name it");
    let CacheRecord::Advisory { reason, .. } = record else {
        panic!("🔴 F4/D5: the record must be an advisory, not {record:?}");
    };
    // 🔴 THE ERROR NAME, and it is the D-Bus one rather than this module's own classification
    // (`StartDenied`). `status` prints the record's words verbatim, so those words are what a user
    // reads — and the user needs to recognise `AccessDenied` as the thing their geoclue agent said.
    let error_name = format!("{}Error.{}", "org.freedesktop.DBus.", "AccessDenied");
    assert!(
        reason.contains(&error_name),
        "🔴 F4/D5: the recorded reason must name `{error_name}`. Got: {reason:?}"
    );
    assert!(
        reason.contains(AGENT_EXPLANATION),
        "🔴 F4/D5: the recorded reason must carry the AGENT'S OWN words — the only place that \
         explanation exists. Expected {AGENT_EXPLANATION:?} in {reason:?}"
    );
    // And the advisory log and the advisory record agree on the words, because they are the same
    // string: two spellings of one failure is how the diagnosis and the record start to diverge.
    let printed = log.lines().join("\n");
    let head = printed.split("; retrying in").next().unwrap_or_default();
    assert_eq!(
        head, reason,
        "🔴 the printed advisory and the recorded one are the SAME text, minus the retry delay the \
         log line carries. Log: {printed:?}"
    );
}

/// 🔴 **LOCATION-10's "ENTIRELY ABSENT" SURROGATE — AND IT IS A DIFFERENT CONDITION FROM A DENIAL.**
///
/// D5/F4 require the two to stay distinguishable: a bus with no GeoClue2 name on it is not a bus
/// where GeoClue2 refused us. `Fixture::with_empty_bus()` serves NOTHING under the well-known name,
/// so a real `connect()` succeeds and a real `GetClient` fails with `ServiceUnknown` — and the
/// reason recorded must say so, not repeat a denial that never happened.
///
/// 05-06's `tests/location_no_geoclue.rs` includes the same module and this same constructor; this
/// test is the witness that the seam it needs already works.
#[test]
fn no_geoclue_name_on_the_bus_records_service_unknown() {
    let Some(fx) = Fixture::with_empty_bus("no_geoclue_name_on_the_bus_records_service_unknown")
    else {
        return;
    };
    let fx = Arc::new(fx);
    // 🔴 THE PLANTED POSITIVE, and it is about the BUS rather than about the record: a fixture that
    // had quietly started serving the fake would make every assertion below vacuous.
    assert!(
        !fx.address().is_empty(),
        "the empty bus is a live bus with a real address"
    );
    let (inward, _rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let schedule = BackoffSchedule {
        initial: StdDuration::from_millis(20),
        cap: StdDuration::from_millis(160),
        factor: 2,
    };
    let (_cache_dir, cache_path) = scratch_cache();

    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        schedule,
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    assert!(
        wait_until(|| !log.lines().is_empty(), gate_ceiling()),
        "a bus with no GeoClue2 on it must produce its advisory: {:?}",
        log.lines()
    );
    drop(stop_tx);
    let _ = done_rx.recv_timeout(gate_ceiling());
    worker.join().expect("the worker returns");

    let record = read_record_at(&cache_path)
        .expect("🔴 an absent service must leave a record behind too — `status` names the reason");
    let CacheRecord::Advisory { reason, .. } = record else {
        panic!("expected an advisory, got {record:?}");
    };
    assert!(
        reason.contains("ServiceUnknown"),
        "🔴 D5/F4: a service that is NOT ON THE BUS is a different failure from a denial, and the \
         record must say which. Got: {reason:?}"
    );
    assert!(
        !reason.contains("AccessDenied"),
        "🔴 and it must NOT claim a denial that never happened — the two conditions have different \
         remedies, and conflating them is the failure F4 exists to prevent. Got: {reason:?}"
    );
}

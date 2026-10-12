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

use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::mpsc::channel;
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

    write_advisory_to(
        &path,
        "could not acquire a GeoClue2 client: denied",
        1_791_673_143,
    )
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

    write_advisory_to(
        &path,
        "no usable GeoClue bus (connection refused)",
        1_791_673_000,
    )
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
            assert_eq!(
                back.lat(),
                fix.lat(),
                "and it is the FIX, not the advisory's shadow"
            );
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
    //
    // 🔴 05-06 WIDENED THIS ASSERTION, AND DELIBERATELY. It used to split the printed line on
    // `"; retrying in"` and compare only the HEAD, because the record carried just the detail while
    // the log line added the delay. Task 2 of 05-06 makes the RECORD carry the retry number too —
    // `"...; retry 2, retrying in 20ms (capped at 160ms)"` — so the two are now the SAME string in
    // full, and the split would have become unfalsifiable: a record that dropped the retry suffix
    // would have made `head` equal the whole line and passed. Compared whole, it cannot.
    let printed = log.lines().join("\n");
    assert_eq!(
        printed, reason,
        "🔴 the printed advisory and the recorded one are the SAME text, retry number and all. \
         Log: {printed:?}"
    );
    // …and the retry number is what makes the record proof that the daemon is still backing off
    // rather than having given up after one error.
    assert!(
        reason.contains("retry 1,"),
        "🔴 LOCATION-10: a record with no attempt number cannot tell a user whether the daemon is \
         still retrying. Got: {reason:?}"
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

// ---------------------------------------------------------------------------
// 3. The CLI witnesses — every label, read from the real binary
// ---------------------------------------------------------------------------

/// Spawn the binary with the environment a witness controls and nothing else it did not ask for.
///
/// 🔴 **PER-PROCESS ENVIRONMENT, ALWAYS.** `XDG_STATE_HOME` points at the tempdir this test owns, so
/// the cache the CLI reads is the one this test wrote. `WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR` are set so
/// the location block is reached at all — the no-Wayland exit-4 gate is a separate, unchanged
/// behaviour (`tests/status_cli.rs`). `XDG_CONFIG_HOME` is pointed at an EMPTY directory so a real
/// user config on the test host cannot decide what this witness is supposed to be deciding.
fn run_status(args: &[&str], xdg_state: &std::path::Path, config: &std::path::Path) -> Output {
    let mut cmd = Command::new(bus_bin());
    cmd.args(args)
        .env("XDG_STATE_HOME", xdg_state)
        .env("XDG_CONFIG_HOME", config)
        .env("WAYLAND_DISPLAY", "wayland-location-status-test")
        .env("XDG_RUNTIME_DIR", "/run/user/0")
        .env_remove("DISPLAY")
        .env_remove("TZ");
    cmd.output().expect("spawn meredian status")
}

fn bus_bin() -> &'static str {
    env!("CARGO_BIN_EXE_meredian")
}

fn out_text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn exit_code(out: &Output) -> i32 {
    out.status
        .code()
        .expect("the binary exited via a code, not a signal")
}

/// One line from a report, by its exact prefix.
fn line<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no line starting with `{prefix}` in:\n{text}"))
}

/// A tempdir for `XDG_STATE_HOME` and a separate, EMPTY one for `XDG_CONFIG_HOME`.
///
/// 🔴 **TWO DIRECTORIES, NOT ONE, and the reason is the planted positive this file depends on.**
/// A config left behind by a previous test — or by a real user on the host running the suite — would
/// make `config_coords_label_manual` pass or fail for the wrong reason. An empty `XDG_CONFIG_HOME`
/// makes "no config" a fact the test controls.
fn env_scratch() -> (tempfile::TempDir, tempfile::TempDir) {
    (
        tempfile::tempdir().expect("a temp dir for XDG_STATE_HOME"),
        tempfile::tempdir().expect("a separate temp dir for XDG_CONFIG_HOME"),
    )
}

/// The cache path inside an `XDG_STATE_HOME` tempdir — `privacy::location_cache::cache_path_from`'s
/// own spelling, recomputed here so the witness plants a file where the CLI will actually look.
fn cache_in(state: &std::path::Path) -> std::path::PathBuf {
    state.join("meredian").join("location.toml")
}

/// 🔴 **THE REQUIREMENT'S OWN EXAMPLE, AS A TESTED OUTPUT.**
///
/// REQUIREMENTS.md:645 says status reads `auto (geoclue, 3 km, 2 m ago)` with `Accuracy 3000.0` at
/// `T−2`. This plants EXACTLY that record — the numbers the RESEARCH Q-E row measured — and asserts
/// the exact label. The `3 km` in the requirement is illustrative prose; the pinned one-decimal
/// `3.0 km` is the decision, and the requirement's example is therefore a tested output rather than a
/// claim in a document.
///
/// `timestamp_s = now − 120` is RECOMPUTED INSIDE THE TEST, so the age is a fact about the clock at
/// the moment of the run rather than a literal that ages into a different label.
#[test]
fn fresh_fix_record_labels_auto_geoclue_3km_2m_ago() {
    let (state, cfg) = env_scratch();
    let path = cache_in(state.path());
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the cache dir");
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    std::fs::write(
        &path,
        format!(
            "kind = \"fix\"\nsource = \"geoclue\"\nlat = 51.5074\nlon = -0.1278\n\
             accuracy_m = 3000.0\ntimestamp_s = {}\nupdated_s = {}\n",
            now - 120,
            now - 120
        ),
    )
    .expect("plant the 05-04 fix record");

    let out = run_status(&["status"], state.path(), cfg.path());
    let text = out_text(&out);
    let label = line(&text, "location:");

    assert_eq!(
        label, "location: auto (geoclue, 3.0 km, 2 m ago)",
        "🔴 the requirement's example, verbatim and to one decimal. Full report:\n{text}"
    );
    assert_eq!(line(&text, "location source:"), "location source: auto");
    assert_eq!(
        line(&text, "location accuracy_m:"),
        "location accuracy_m: 3000"
    );
    // 🔴 PARSED, NOT SPELLED, because the CLI reads its OWN clock: the age is 120 s only to within
    // the second that elapses between this test's `now` and the child's. Asserting the literal 120
    // would be a flake waiting for a slow box, and asserting a RANGE that includes 0 would pass on a
    // renderer that printed nothing at all.
    let age: u64 = line(&text, "location age_s:")
        .trim_start_matches("location age_s:")
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("`location age_s:` did not carry a number: {text}"));
    assert!(
        (118..=130).contains(&age),
        "🔴 the RAW seconds are ~120, not a humanised reading — got {age}. Full report:\n{text}"
    );
    // The planted positive on the OTHER arms: a renderer stuck on one branch fails here.
    assert!(
        !label.contains("cached"),
        "🔴 PLANTED POSITIVE: a fix 120 s old is LIVE, not cached. Got {label:?}"
    );
    assert!(
        !label.contains("unavailable"),
        "and not unavailable: {label:?}"
    );
    assert!(!label.contains("manual"), "and not manual: {label:?}");
}

/// A fix past the live window labels `cached` with the same five fields.
#[test]
fn stale_record_falls_to_auto_cached() {
    let (state, cfg) = env_scratch();
    let path = cache_in(state.path());
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the cache dir");
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    std::fs::write(
        &path,
        format!(
            "kind = \"fix\"\nsource = \"geoclue\"\nlat = 51.5074\nlon = -0.1278\n\
             accuracy_m = 3000.0\ntimestamp_s = {}\nupdated_s = {}\n",
            now - 144_000,
            now - 144_000
        ),
    )
    .expect("plant a 40-hour-old record");

    let out = run_status(&["status"], state.path(), cfg.path());
    let text = out_text(&out);
    assert_eq!(
        line(&text, "location:"),
        "location: auto (cached, 3.0 km, 40 h ago)",
        "🔴 144 000 s is past `LIVE_WINDOW_S`, so the via is `cached` and the age reads `40 h ago` — \
         the requirement's own stale example. Full report:\n{text}"
    );
    // 🔴 05-06 CORRECTION, AND IT IS A RANGE FOR THE SAME REASON THE LIVE CASE ABOVE IS ONE. This
    // was `assert_eq!(.., "location age_s: 144000")`, and the age is the CHILD's clock minus the
    // record's `timestamp_s` — so it is 144000 only to within the second that elapses between this
    // test's `now` and the child's. Asserting the literal was a flake waiting for a slow box, and it
    // fired once during 05-06's execution when this plan's new test targets widened the parallel load.
    // Two seconds of tolerance keeps the assertion exact about what matters (the raw seconds, the
    // `cached` arm, and the `40 h ago` grammar) while removing the dependency on process-spawn latency.
    let stale_age: u64 = line(&text, "location age_s:")
        .trim_start_matches("location age_s:")
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("`location age_s:` did not carry a number: {text}"));
    assert!(
        (143_998..=144_002).contains(&stale_age),
        "🔴 the RAW seconds are ~144000, not a humanised reading — got {stale_age}. Full report:\n{text}"
    );
    // The planted positive: the LIVE arm's wording must be gone.
    assert!(
        !line(&text, "location:").contains("geoclue"),
        "🔴 PLANTED POSITIVE: a stale record must NOT claim a live geoclue feed"
    );
}

/// 🔴 **THE ROADMAP GATE'S `.location.source == "manual"` CASE, AS GREPPABLE LINES.**
///
/// ROADMAP gate step 1 runs `meredian status --json | jq '.location.source'` against a config with
/// lat/lon and expects `"manual"`. Phase 5 has no `--json` (it landed in Phase 4/04-05 for the
/// control state, not for the location block), so the same expectation is met here as the lines the
/// JSON would have to be built from — and `inf` appearing nowhere pins 05-04's `None` as TEXT rather
/// than as a sentinel that survived into the report.
#[test]
fn config_coords_label_manual() {
    let (state, cfg) = env_scratch();
    std::fs::write(
        cfg.path().join("config.toml"),
        "[schedule]\nmode = \"auto\"\n[location]\nlat = 51.5074\nlon = -0.1278\n",
    )
    .expect("write the tier-1 config");

    let out = run_status(
        &[
            "status",
            "--config",
            cfg.path().join("config.toml").to_str().expect("utf8 path"),
        ],
        state.path(),
        cfg.path(),
    );
    let text = out_text(&out);

    assert_eq!(
        line(&text, "location:"),
        "location: manual (config [location] lat/lon)",
        "a user-specified place is manually specified, full stop. Full report:\n{text}"
    );
    assert_eq!(line(&text, "location source:"), "location source: manual");
    assert_eq!(line(&text, "location lat:"), "location lat: 51.5074");
    assert_eq!(line(&text, "location lon:"), "location lon: -0.1278");
    assert_eq!(
        line(&text, "location accuracy_m:"),
        "location accuracy_m: n/a",
        "🔴 05-04's `None`, rendered as the literal `n/a` — the sentinel-free chain's last link"
    );
    assert_eq!(line(&text, "location age_s:"), "location age_s: n/a");
    assert!(
        !text.contains("inf"),
        "🔴 the token `inf` must appear NOWHERE in the report: an infinity sentinel reaching the \
         text is exactly what 05-04's `Option<f64>` was changed to prevent. Full report:\n{text}"
    );
    // The planted positive: this is not the other manual shape, and it is not `auto`.
    assert!(
        !line(&text, "location:").contains("on/off times"),
        "🔴 PLANTED POSITIVE: config coordinates are a different label from a manual schedule"
    );
    assert!(
        !line(&text, "location:").contains("auto"),
        "and not an auto label"
    );
}

/// An advisory record reaches the label, words and all.
///
/// 🔴 **THE PLANTED STRING IS THE DENIAL ITSELF** — 05-01's example, which GeoClue2's
/// `AccessDenied` carries and which is the only place that explanation exists (F4). `status` prints
/// the record verbatim, so this is the assertion that the words survive the whole trip from the
/// daemon's advisory to a second process's report.
#[test]
fn advisory_record_names_the_reason() {
    let (state, cfg) = env_scratch();
    let path = cache_in(state.path());
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the cache dir");
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    write_advisory_to(&path, DENIAL_EXAMPLE, now).expect("plant the advisory record");

    let out = run_status(&["status"], state.path(), cfg.path());
    let text = out_text(&out);

    assert_eq!(
        line(&text, "location:"),
        "location: unavailable ('meredian' disallowed, no agent for UID 1001)",
        "🔴 F4: the reason text round-trips into the label. Full report:\n{text}"
    );
    assert_eq!(
        line(&text, "location source:"),
        "location source: unavailable"
    );
    for prefix in [
        "location lat:",
        "location lon:",
        "location accuracy_m:",
        "location age_s:",
    ] {
        assert_eq!(
            line(&text, prefix),
            format!("{prefix} n/a"),
            "an unavailable location still prints all four fields, as `n/a`"
        );
    }
    // The planted positive: not an auto label, and not the no-source fallback.
    assert!(!line(&text, "location:").contains("auto ("));
    assert!(
        !line(&text, "location:").contains("no location source"),
        "🔴 PLANTED POSITIVE: there IS a reason, so the generic fallback must not appear"
    );
}

/// No record and no config coords: the generic fallback, with a reason a user can act on.
#[test]
fn no_record_no_config_labels_unavailable_no_source() {
    let (state, cfg) = env_scratch();
    // Nothing planted anywhere: no cache file, no config, and an empty XDG_CONFIG_HOME so a real
    // user config on the test host cannot answer instead.
    let out = run_status(&["status"], state.path(), cfg.path());
    let text = out_text(&out);

    assert_eq!(
        line(&text, "location:"),
        "location: unavailable (no location source)",
        "Full report:\n{text}"
    );
    assert_eq!(
        line(&text, "location source:"),
        "location source: unavailable"
    );
    // The planted positive against the advisory case: no reason was recorded, so none is claimed.
    assert!(!line(&text, "location:").contains("disallowed"));
    assert!(!line(&text, "location:").contains("auto ("));
    assert!(!line(&text, "location:").contains("manual"));
}

/// A manual schedule labels `on/off times` and renders `n/a` on all four values.
#[test]
fn manual_schedule_labels_on_off_times_with_four_na() {
    let (state, cfg) = env_scratch();
    std::fs::write(cfg.path().join("config.toml"), "[schedule]\nmode = \"manual\"\non = \"18:00\"\noff = \"06:00\"\n[location]\nlat = 51.5074\nlon = -0.1278\n")
        .expect("write a manual config that ALSO carries coordinates");

    let out = run_status(
        &[
            "status",
            "--config",
            cfg.path().join("config.toml").to_str().expect("utf8 path"),
        ],
        state.path(),
        cfg.path(),
    );
    let text = out_text(&out);

    // 🔴 **COORDINATES ARE PRESENT IN THE FILE AND STILL DO NOT APPEAR.** That is 05-04's tier
    // order in code: `mode = "auto"` is the opt-in, and a manual schedule outranks config
    // coordinates precisely so they cannot resurrect a schedule the user switched off.
    assert_eq!(
        line(&text, "location:"),
        "location: manual (on/off times)",
        "a manual schedule is a decision not to use location at all. Full report:\n{text}"
    );
    for prefix in [
        "location lat:",
        "location lon:",
        "location accuracy_m:",
        "location age_s:",
    ] {
        assert_eq!(line(&text, prefix), format!("{prefix} n/a"));
    }
    assert!(
        !text.contains("51.5074"),
        "🔴 the coordinates must not leak into the report"
    );
}

/// `--help` still names `--json`, and 05-05 appends `--config` rather than rewriting the line.
///
/// `tests/control_client.rs` asserts the `[--json]` substring; this witness asserts the arm still
/// works at all, and that the appended text does not break it.
#[test]
fn status_help_still_names_json_and_now_names_config() {
    let (state, cfg) = env_scratch();
    let out = run_status(&["status", "--help"], state.path(), cfg.path());
    assert_eq!(exit_code(&out), 0, "the help arm exits 0");
    let text = out_text(&out);
    assert!(text.contains("usage: meredian status [--json]"), "{text}");
    assert!(
        text.contains("--config"),
        "and it names the flag 05-05 added: {text}"
    );
}

/// The no-Wayland gate is UNCHANGED: `status` still refuses where it refused, with the same exit 4.
///
/// The block is not an excuse to report a location on a host with no session — the capability
/// report still owns that gate, and 05-05 adds nothing to it.
#[test]
fn status_without_a_wayland_environment_still_exits_four() {
    let (state, cfg) = env_scratch();
    let mut cmd = Command::new(bus_bin());
    let out = cmd
        .arg("status")
        .env("XDG_STATE_HOME", state.path())
        .env("XDG_CONFIG_HOME", cfg.path())
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("TZ")
        .output()
        .expect("spawn meredian status with no Wayland session");
    assert_eq!(exit_code(&out), 4, "the gate is unchanged: {out:?}");
}

/// 🔴 **THE ONLY TZ-TOUCHING TEST IN THIS SUITE, AND IT IS IN A CHILD PROCESS.**
///
/// `tests/notify_cli.rs:109-110` records why: Rust 2024 made `set_var` unsafe, and this binary runs
/// bus tests on threads — a process-global variable would let one test's timezone become another's.
/// A TZ-dependent process path must be observed in its own process, and one child process costs
/// nothing. 05-06's harnesses follow the same pattern.
#[test]
fn status_under_berlin_timezone_still_prints_the_block() {
    let (state, cfg) = env_scratch();
    let path = cache_in(state.path());
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the cache dir");
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    std::fs::write(
        &path,
        format!(
            "kind = \"fix\"\nsource = \"geoclue\"\nlat = 52.52\nlon = 13.40\n\
             accuracy_m = 3000.0\ntimestamp_s = {}\nupdated_s = {}\n",
            now - 120,
            now - 120
        ),
    )
    .expect("plant a Berlin fix");

    let mut cmd = Command::new(bus_bin());
    let out = cmd
        .arg("status")
        .env("XDG_STATE_HOME", state.path())
        .env("XDG_CONFIG_HOME", cfg.path())
        .env("WAYLAND_DISPLAY", "wayland-location-status-test")
        .env("XDG_RUNTIME_DIR", "/run/user/0")
        .env_remove("DISPLAY")
        .env("TZ", "Europe/Berlin")
        .output()
        .expect("spawn meredian status under TZ=Europe/Berlin");

    let text = out_text(&out);
    assert_eq!(
        line(&text, "location source:"),
        "location source: auto",
        "the block renders identically under a different TZ, because the age clock is UTC. Full \
         report:\n{text}"
    );
    assert_eq!(
        line(&text, "location:"),
        "location: auto (geoclue, 3.0 km, 2 m ago)",
        "and the label is unaffected: `age_s` is `now - timestamp_s` in UTC, never a local rendering"
    );
}

/// 🔴 **"ONE RENDERER PER LINE", MADE A CHECKABLE FACT RATHER THAN A CONVENTION.**
///
/// The plan's done criterion is that no `location:` format string exists twice. That is a claim
/// about the source, so it is asserted against the source — and the needle is ASSEMBLED AT RUNTIME
/// from pieces, because `src/main.rs`'s own self-reading witness records what happens when a
/// witness spells its own needle: the comment beside the assertion satisfies the grep meant to
/// measure the code, and the check passes while measuring nothing. Neither file spells it.
#[test]
fn the_location_block_has_exactly_one_renderer() {
    let status_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/status.rs"));
    let main_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    // The label line's format string: `"location: {}"`, built so the literal exists nowhere.
    let needle = format!("location: {}{{}}", "");
    assert_eq!(
        status_src.matches(&needle).count(),
        1,
        "`src/status.rs` must hold EXACTLY ONE label-line format string. Two of them is the \
         \"two renderers of one setting\" divergence `settings_line` exists to prevent."
    );
    assert_eq!(
        main_src.matches(&needle).count(),
        0,
        "and `src/main.rs` must hold NONE: it assembles the label as DATA and hands it over, which \
         is the division that keeps a formatting change a decision instead of drift."
    );
    // The five field lines are the same shape, and the same rule applies to them.
    for field in ["source", "lat", "lon", "accuracy_m", "age_s"] {
        let field_needle = format!("location {field}: {{}}");
        assert_eq!(
            status_src.matches(&field_needle).count(),
            1,
            "`location {field}:` must be formatted in exactly one place, found {}",
            status_src.matches(&field_needle).count()
        );
        assert_eq!(
            main_src.matches(&field_needle).count(),
            0,
            "and not in the assembler"
        );
    }
}

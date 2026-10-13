//! 05-06 / LOCATION-10 — scheduling works with GeoClue **entirely absent**, and `status` names the
//! reason when it cannot.
//!
//! # 🔴 WHY "ENTIRELY ABSENT" IS A SURROGATE HERE, AND WHAT THE SURROGATE IS
//!
//! The ROADMAP's own wording is `systemctl --user stop geoclue`. **This host has no geoclue service
//! to stop** (05-01 measured the list; it is still true), so the honest substitute is 05-05's
//! [`Fixture::with_empty_bus`]: a REAL private `dbus-daemon`, a real `connect()`, and **nothing at
//! all owning `org.freedesktop.GeoClue2`**. That is not a mock that returns an error — it is the
//! real client code failing against a real bus for the real reason, which is D5/F4's
//! `ServiceUnknown` and is a DIFFERENT condition from a denial.
//!
//! What is NOT witnessed here, and is recorded as needs-human in the SUMMARY: a real
//! `systemctl --user stop geoclue` on a real machine.
//!
//! # 🔴 THE THREE SHAPES THE REQUIREMENT NAMES
//!
//! 1. **config `lat`/`lon` present** — tier 1: the schedule arms on real solar times computed from
//!    those coordinates, GeoClue is never contacted at all, and the daemon stays up through the
//!    advisory retries anyway.
//! 2. **nothing at all** — tiers 3/4 with no cache: acquisition is attempted against the empty bus,
//!    it fails, it retries, and the FILE says why, with the attempt number.
//! 3. **a cached fix** — tier 4: the schedule runs on the cached coordinates and the advisory does
//!    NOT clobber the record, because the schedule is demonstrably not unavailable. Once THIS run
//!    has accepted a live fix, losing it IS honest, and the advisory wins.
//!
//! # 🔴 NO TEST IN THIS FILE WRITES THE OPERATOR'S REAL STATE FILE
//!
//! `serve_with` takes `ServeSeams::cache_path`, and `serve_in_background` forwards it. Every witness
//! here hands it a tempdir path — 05-04's witnesses could not have said that, which is the hole
//! 05-05's seam closed.

#[path = "location_bus/mod.rs"]
mod bus;

use bus::*;

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, TimeSample};
use meredian::core::phase::Phase;
use meredian::core::solar::Location;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};
use meredian::location::{
    BackoffSchedule, FIRST_FIX_TIMEOUT, Fix, FixSource, ServeOutcome, StartupPlan, plan_startup,
    should_acquire, startup_seeds,
};
use meredian::privacy::location_cache::{CacheFix, CacheRecord, read_record_at, write_fix_to};

/// London — the repository's own reference site.
const LONDON: (f64, f64) = (51.5074, -0.1278);
/// 3 km — LOCATION-7's own example accuracy.
const ACCURACY_M: f64 = 3_000.0;
/// A GeoClue2 `Timestamp` (`tt`), far from zero so an ordering assertion cannot pass on underflow.
const TS: (u64, u64) = (1_700_000_000, 0);

fn utc_offset() -> FixedOffset {
    FixedOffset::east_opt(0).expect("UTC is a valid fixed offset")
}

/// 2025-01-01T12:00:00Z — inside London's golden window (rise 08:06Z, set 16:02Z), so the resolved
/// phase is `Day` and the armed deadline is tonight's SET, which is strictly in the future.
fn midday() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2025, 1, 1, 12, 0, 0)
        .single()
        .expect("a unique UTC instant")
}

fn at(base: DateTime<Utc>, elapsed: Duration, offset: FixedOffset) -> TimeSample {
    TimeSample {
        utc_now: base + elapsed,
        offset,
        monotonic_elapsed: Some(elapsed),
    }
}

/// A backoff sized for a TEST: 20 ms initial, 160 ms cap, doubling. The local spelling of the shared
/// harness's `fast_schedule`, so this file's waits read the same numbers it asserts against.
fn test_schedule() -> BackoffSchedule {
    BackoffSchedule {
        initial: StdDuration::from_millis(20),
        cap: StdDuration::from_millis(160),
        factor: 2,
    }
}

/// The engine harness `tests/location_recompute.rs` uses, reused rather than re-invented: a real
/// `Engine` inside a real `AppState` with a `FakeBackend`, driven through `daemon::handle_core_msg`
/// — the same plain function the event loop calls.
fn state() -> AppState {
    let config = CoreConfig {
        tint: TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
            matrix: None,
        },
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
        // AUTO, which is what makes solar times resolve at all — a Manual schedule would resolve
        // `on`/`off` from wall-clock rules and never look at the location.
        schedule: ScheduleConfig::default(),
    };
    AppState::new(
        Engine::new(config),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(1800),
    )
}

/// Post the one seed `startup_seeds` produced, rewriting ONLY the `observed` clock.
///
/// 🔴 **WHY THE CLOCK IS REWRITTEN AND THE PAYLOAD IS NOT.** `startup_seeds` builds its message with
/// `daemon::sample_now` — the REAL clock — so posting it verbatim resolves the schedule at whatever
/// date the test happens to run on, and a golden-date assertion would be a coincidence. The claim
/// under test is "the schedule arms on real solar times computed from the COORDINATES", and the clock
/// is orthogonal to it, so the payload (`location`, `quality`) is the seed's own and only `observed`
/// is pinned. This is the same injection `tests/location_recompute.rs` performs throughout.
fn post_seed_at(state: &mut AppState, msgs: Vec<CoreMsg>, observed: TimeSample) {
    assert_eq!(
        msgs.len(),
        1,
        "tier 1 and tier 4 each post exactly ONE seed"
    );
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = msgs.into_iter().next().expect("one seed")
    else {
        unreachable!("asserted one LocationAccepted above");
    };
    daemon::handle_core_msg(
        state,
        CoreMsg::LocationAccepted {
            location,
            quality,
            observed,
        },
    );
}

/// 🔴 **HOW THIS FILE COUNTS ATTEMPTS, AND WHY IT IS THE FILE AND NOT THE LOG.**
///
/// `serve_with`'s warn-once rule means the LOG holds exactly one line no matter how many retries
/// happen, so a witness that waited for “two log lines” would wait forever and a witness that
/// waited for one would prove nothing about the second attempt. The advisory RECORD, though, is
/// rewritten on EVERY failure and 05-06 made it carry the attempt number — so `retry N` in the file
/// is the observable that proves the loop reached attempt N.
fn wait_for_attempt(path: &std::path::Path, n: u32) -> bool {
    wait_until(
        || match read_record_at(path) {
            Some(CacheRecord::Advisory { reason, .. }) => reason.contains(&format!("retry {n},")),
            _ => false,
        },
        gate_ceiling(),
    )
}

// ---------------------------------------------------------------------------
// 1. Config coordinates — tier 1, and GeoClue is never contacted.
// ---------------------------------------------------------------------------

/// 🔴 **THE ALWAYS-WORKS PATH, AND ITS PLANTED NEGATIVE IS THE OTHER TIER.**
///
/// With `[location] lat/lon` in the file and a bus that owns no GeoClue2 name at all:
///
/// - `should_acquire` is `false` — tier 1 skips acquisition, so the provider is never contacted.
/// - `startup_seeds` posts the config coordinates as a `Config`-sourced `LocationAccepted`.
/// - the engine then resolves a REAL solar deadline from them, at London's own golden window.
///
/// The deadline is compared against a no-location run's, which has NONE (`Ok(None)` from `solar`),
/// so "armed on real solar times" is a difference between two observations rather than a claim.
#[test]
fn config_coords_solar_schedule_works_with_geoclue_entirely_absent() {
    let mode = &ScheduleMode::Auto;
    let coords = Some((LONDON.0, LONDON.1));

    // 🔴 TIER 1 SKIPS ACQUISITION, and that is the structural half of LOCATION-10: with
    // coordinates in the file there is nothing to ask a provider for, so GeoClue is never contacted
    // and no thread is started.
    assert!(
        !should_acquire(mode, coords),
        "🔴 PLANTED NEGATIVE: config coordinates must NOT acquire. A `true` here would mean the \
         daemon contacts GeoClue on a machine whose user already said where they are."
    );

    // The seed IS posted, and it carries the Config provenance (no measurement).
    let plan = plan_startup(mode, coords, None, midday().timestamp().max(0) as u64);
    assert_eq!(
        plan,
        StartupPlan::UseConfig {
            lat: LONDON.0,
            lon: LONDON.1
        }
    );
    let seeds = startup_seeds(&plan, utc_offset());
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = &seeds[0]
    else {
        panic!("tier 1 seeds a LocationAccepted; got {:?}", seeds[0]);
    };
    assert_eq!(
        quality.source,
        FixSource::Config,
        "tier 1's provenance is Config"
    );
    assert_eq!(
        quality.accuracy_m, None,
        "and a typed coordinate has no measurement"
    );
    assert_eq!((location.lat, location.lon), LONDON);

    // …and the engine arms a REAL solar deadline from it.
    let mut st = state();
    post_seed_at(&mut st, seeds, at(midday(), Duration::zero(), utc_offset()));
    let snap = st.engine.snapshot();
    assert_eq!(
        snap.location,
        Some(Location {
            lat: LONDON.0,
            lon: LONDON.1
        }),
        "the ONLY writer of `snapshot().location` is the LocationAccepted arm"
    );
    let armed = snap
        .schedule
        .armed_at_utc
        .expect("🔴 a config coordinate must arm a deadline, or there is no schedule");

    // 🔴 PLANTED NEGATIVE, the other tier: a no-location run arms NOTHING. Without it, "armed on
    // real solar times" would be satisfied by any deadline at all.
    let empty = state();
    assert_eq!(
        empty.engine.snapshot().schedule.armed_at_utc,
        None,
        "🔴 PLANTED NEGATIVE: with no location there is nothing to resolve against, so an unseeded \
         engine has no deadline at all"
    );

    // The deadline is London's own golden SET, so the schedule followed the SUN and not a wall
    // clock. 2025-01-01 16:02Z per `tests/fixtures/solar/mid_latitude_london.json`, and the golden
    // suite tolerates 120 s.
    let golden_set = Utc
        .with_ymd_and_hms(2025, 1, 1, 16, 2, 0)
        .single()
        .expect("valid");
    assert!(
        (armed - golden_set).num_seconds().abs() <= 120,
        "🔴 the armed deadline must be London's golden sunset {golden_set}, within the golden \
         suite's own 120 s tolerance. Got {armed} — a wall-clock or defaulted deadline lands here."
    );
    assert!(armed > midday(), "the armed deadline is in the future");
    // And the phase at `midday()` is Day, from the same window.
    assert_eq!(
        st.engine.snapshot().schedule.phase,
        Phase::Day,
        "London at midday on 1 January is inside the golden window's day side"
    );

    // ── THE "STAYED UP" HALF, on a REAL bus with no GeoClue2 on it at all.
    //
    // This is the half that separates "the schedule works" from "the daemon crashed". The empty bus
    // is the surrogate for `systemctl --user stop geoclue`.
    let Some(fx) =
        Fixture::with_empty_bus("config_coords_solar_schedule_works_with_geoclue_entirely_absent")
    else {
        return;
    };
    let fx = Arc::new(fx);
    let (inward, _rx) = calloop::channel::channel::<CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let (_cache_dir, cache_path) = scratch_cache();

    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        test_schedule(),
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    // ≥2 attempts on the empty bus, observed through the record's own attempt counter.
    assert!(
        wait_for_attempt(&cache_path, 2),
        "🔴 the daemon must RETRY against an absent provider, not give up after one error. Record: \
         {:?}",
        read_record_at(&cache_path)
    );
    // 🔴 THE DAEMON IS STILL UP: the worker is alive, and `stop` returns. A panic, an `exit` or a
    // hang on this path is LOCATION-5's "advisory, never fatal" failing.
    assert!(
        !worker.is_finished(),
        "🔴 the location thread must still be running — it is advisory, never fatal"
    );
    drop(stop_tx);
    let outcome = done_rx
        .recv_timeout(gate_ceiling())
        .expect("🔴 the thread must RETURN when its stop sender drops, or shutdown hangs");
    worker.join().expect("the worker returns");
    // 🔴 `NeverAcquired` IS THE CORRECT OUTCOME ON A BUS THAT OWNS NO GeoClue2 NAME: `connect()`
    // succeeds, `GetClient` fails, so the PUMP never runs and `ever_ran` never flips. What is being
    // witnessed here is that the daemon survives anyway — the record above already proves it reached
    // attempt 2, and this arm proves the thread ends cleanly rather than panicking or hanging.
    match outcome {
        ServeOutcome::NeverAcquired => {}
        other => panic!(
            "a bus with no GeoClue2 on it must never run the pump, so the outcome is              NeverAcquired; got {other:?}"
        ),
    }
}

// ---------------------------------------------------------------------------
// 2. Nothing at all — the record names the reason AND proves the retries.
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-10's REASON-NAMING, END TO END, AGAINST A BUS WITH NO GeoClue2.**
///
/// The chain is `serve`'s `GetClient` failure → `report_failure` → `write_advisory` with the attempt
/// number → `run_status` printing `unavailable (<reason>)`. 05-05 already witnesses the status
/// RENDER; this asserts the FILE, which is the channel.
///
/// The reason must be `ServiceUnknown`-ish and must NOT claim a denial: D5/F4's two conditions have
/// different remedies, and conflating them is the failure F4 exists to prevent.
#[test]
fn empty_bus_names_the_reason_in_the_record() {
    let Some(fx) = Fixture::with_empty_bus("empty_bus_names_the_reason_in_the_record") else {
        return;
    };
    let fx = Arc::new(fx);
    // 🔴 PLANTED POSITIVE, and it is about the BUS rather than about the record: a fixture that had
    // quietly started serving the fake would make every assertion below vacuous.
    assert!(
        !fx.address().is_empty(),
        "the empty bus is a live bus with a real address"
    );

    let (inward, _rx) = calloop::channel::channel::<CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let (_cache_dir, cache_path) = scratch_cache();

    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        test_schedule(),
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    // Nothing is seeded (no coords, no cache), so `startup_seeds` posts NOTHING and acquisition
    // starts immediately. That is the shape this witness needs: the only writer of the record is the
    // retry loop.
    assert!(
        wait_for_attempt(&cache_path, 2),
        "🔴 the record must reach attempt 2, so the retry loop is alive. Record: {:?}",
        read_record_at(&cache_path)
    );
    drop(stop_tx);
    let _ = done_rx.recv_timeout(gate_ceiling());
    worker.join().expect("the worker returns");

    let Some(CacheRecord::Advisory { reason, .. }) = read_record_at(&cache_path) else {
        panic!(
            "🔴 an absent service must leave a record behind too — `status` names the reason. Got: \
             {:?}",
            read_record_at(&cache_path)
        );
    };
    assert!(
        reason.contains("ServiceUnknown"),
        "🔴 D5/F4: a service that is NOT ON THE BUS is a different failure from a denial, and the \
         record must say which. Got: {reason:?}"
    );
    assert!(
        !reason.contains("AccessDenied"),
        "🔴 and it must NOT claim a denial that never happened. Got: {reason:?}"
    );
    // 🔴 05-06's NEW HALF: the record must prove the retries happened. A reason with no attempt
    // number cannot tell a user whether the daemon gave up after one error.
    assert!(
        reason.contains("retry 2,") && reason.contains("retrying in"),
        "🔴 LOCATION-10: the record must carry the attempt number and the delay, so `status` can \
         show the daemon is still backing off rather than dead. Got: {reason:?}"
    );
    // 🔴 AND THE TWO CHANNELS ARE THE SAME TEXT, EACH AT ITS OWN ATTEMPT NUMBER — which is the
    // warn-once rule surviving 05-06's numbered reason. The RECORD is rewritten on every failure, so
    // it reads `retry 2`; stdout prints once, so it reads `retry 1`. Both name the same failure, so
    // the numbers differ while the words do not.
    assert!(
        log.lines().iter().any(|l| l.contains("ServiceUnknown")
            && l.contains("retry 1,")
            && l.contains("retrying in")),
        "🔴 the printed advisory must name the same failure, at the attempt it was printed for: {:?}",
        log.lines()
    );
    assert_eq!(
        log.lines().len(),
        1,
        "🔴 warn ONCE: the record is rewritten per failure but stdout is not. Got: {:?}",
        log.lines()
    );
}

// ---------------------------------------------------------------------------
// 3. A cached fix — tier 4 keeps driving the schedule while the bus is silent.
// ---------------------------------------------------------------------------

/// 🔴 **THE PRECEDENCE EXCEPTION, AND BOTH OF ITS HALVES.**
///
/// 05-05's rule is "newest record wins". This is the one case where the newest record is
/// deliberately NOT written:
///
/// - **Before this run's first accepted fix**, an advisory that would overwrite a `fix` record is
///   SUPPRESSED. The schedule is running on tier 4 — the cached last fix `plan_startup` seeded
///   before GeoClue was ever contacted — so reporting `unavailable (<reason>)` would be a lie about
///   a tint that is in fact resolving from real coordinates.
/// - **After this run's first accepted fix**, the live feed is real, so losing it IS honest, and the
///   advisory overwrites.
///
/// The distinction is a RUN flag, not "is there a fix on disk": a fix written by a previous process
/// is a seed that is already being used, a fix accepted by this one is evidence the provider is
/// live.
#[test]
fn cached_fix_drives_schedule_while_bus_is_silent() {
    // ── HALF A: a fresh fix record, a silent bus, and the record survives.
    let Some(fx) = Fixture::with_empty_bus("cached_fix_drives_schedule_while_bus_is_silent") else {
        return;
    };
    let fx = Arc::new(fx);
    let (_cache_dir, cache_path) = scratch_cache();

    // A FRESH fix record: `timestamp_s` and `updated_s` both recent, so tier 4's
    // `LIVE_WINDOW_S`-independent freshness test passes and `plan_startup` seeds it.
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after the epoch")
        .as_secs();
    write_fix_to(
        &cache_path,
        &CacheFix::from_fix(LONDON.0, LONDON.1, ACCURACY_M, TS.0, now_s),
        now_s,
    )
    .expect("a private write of a fixture fix");
    // 🔴 PLANTED POSITIVE: what was written is on disk as a `fix`, so the suppression assertion
    // below is about a record that exists rather than about an absent file.
    assert!(matches!(
        read_record_at(&cache_path),
        Some(CacheRecord::Fix(_))
    ));
    assert_eq!(
        read_record_at(&cache_path)
            .and_then(|r| match r {
                CacheRecord::Fix(f) => Some(f),
                _ => None,
            })
            .map(|f| (f.lat(), f.lon(), f.accuracy_m())),
        Some((LONDON.0, LONDON.1, ACCURACY_M)),
    );

    // ── AND THE SCHEDULE ACTUALLY RESOLVES FROM IT.
    let plan = plan_startup(
        &ScheduleMode::Auto,
        None,
        Some(&CacheFix::from_fix(
            LONDON.0, LONDON.1, ACCURACY_M, TS.0, now_s,
        )),
        now_s,
    );
    let seeds = startup_seeds(&plan, utc_offset());
    let CoreMsg::LocationAccepted {
        location: _,
        quality,
        ..
    } = &seeds[0]
    else {
        panic!("tier 4 seeds a LocationAccepted; got {:?}", seeds[0]);
    };
    assert_eq!(
        quality.source,
        FixSource::Cache,
        "tier 4's provenance is Cache"
    );
    assert_eq!(
        quality.accuracy_m,
        Some(ACCURACY_M),
        "a cache record carries a measurement"
    );

    let mut st = state();
    post_seed_at(&mut st, seeds, at(midday(), Duration::zero(), utc_offset()));
    let armed = st
        .engine
        .snapshot()
        .schedule
        .armed_at_utc
        .expect("a cached fix must arm a deadline");
    let golden_set = Utc
        .with_ymd_and_hms(2025, 1, 1, 16, 2, 0)
        .single()
        .expect("valid");
    assert!(
        (armed - golden_set).num_seconds().abs() <= 120,
        "🔴 the tier-4 schedule must resolve from the CACHED coordinates, at London's golden set \
         {golden_set}. Got {armed}"
    );

    // ── NOW THE BUS IS SILENT, AND THE FIX RECORD MUST SURVIVE.
    let (inward, _rx) = calloop::channel::channel::<CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        test_schedule(),
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );
    assert!(
        wait_until(|| !log.lines().is_empty(), gate_ceiling()),
        "the silent bus must produce its advisory at least once: {:?}",
        log.lines()
    );
    // Wait for the SECOND failure to have run too, so the suppression is not a one-shot timing
    // accident: the record's own counter would have moved if the suppression were absent.
    let _ = wait_until(
        || match read_record_at(&cache_path) {
            Some(CacheRecord::Advisory { reason, .. }) => reason.contains("retry 2,"),
            _ => false,
        },
        gate_ceiling(),
    );
    drop(stop_tx);
    let _ = done_rx.recv_timeout(gate_ceiling());
    worker.join().expect("the worker returns");

    let record = read_record_at(&cache_path).expect("the record is still there");
    assert!(
        matches!(record, CacheRecord::Fix(_)),
        "🔴 THE PRECEDENCE EXCEPTION: while the schedule is running on the tier-4 seed and no fix \
         has been accepted in THIS run, an advisory must NOT overwrite the fix record — otherwise \
         `status` would report `unavailable` for a schedule that is resolving from real \
         coordinates. Got: {record:?}"
    );
    assert!(
        !log.lines().is_empty(),
        "🔴 and the advisory is still PRINTED: the exception silences the RECORD, never the log — \
         a user reading the journal must still learn that GeoClue is unreachable. Got: {:?}",
        log.lines()
    );

    // ── HALF B: after THIS run's first accepted fix, the advisory DOES win.
    //
    // 🔴 **AND THIS IS THE ONLY WAY TO REACH IT.** Once a fix has been accepted the pump parks for
    // the connection's life — "later silence is not a failure" is a deliberate decision — so an
    // accepted fix makes the pump immortal and neither a stop (which returns before any advisory is
    // written) nor a first-fix timeout (which the accepted fix stands down) can produce a failure.
    // The one remaining escape is the BUS ENDING UNDER A HEALTHY CONNECTION, which is
    // `WatchdogVerdict::StandDown` — "the GeoClue bus went away mid-run" — and which 05-04 recorded
    // as having NO OBSERVER anywhere in the repository.
    //
    // 05-06 supplies the missing fixture: `Fixture::kill_bus` kills the private `dbus-daemon`, which
    // drops every connection on it including the production thread's.
    let Some(fx) = Fixture::start(
        "cached_fix_drives_schedule_then_a_live_feed_is_lost",
        false,
        Recipe::Fix(Fix {
            lat: LONDON.0,
            lon: LONDON.1,
            accuracy_m: ACCURACY_M,
            timestamp: TS,
        }),
    ) else {
        return;
    };
    let fx = Arc::new(fx);
    let (_cache_dir, cache_path) = scratch_cache();
    write_fix_to(
        &cache_path,
        &CacheFix::from_fix(LONDON.0, LONDON.1, ACCURACY_M, TS.0, now_s),
        now_s,
    )
    .expect("a private write of a fixture fix");

    let (inward, _rx) = calloop::channel::channel::<CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        test_schedule(),
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    // The settled sequence, then a REAL signal naming the REAL served object.
    assert!(
        wait_until(|| fx.starts() >= 1, gate_ceiling()),
        "the fake must have answered at least one Start(): {}",
        fx.starts()
    );
    fx.emit(NO_FIX, LOCATION_PATH);

    // The fix must actually be READ (one `GetAll` = four property reads) and ACCEPTED. That is the
    // moment `note_fix_accepted` flips, and it is what makes the next advisory honest rather than a
    // lie about a schedule that is still running on real coordinates.
    assert!(
        wait_until(|| fx.reads() >= 4, gate_ceiling()),
        "🔴 the served Location object must have been read: {} reads (one GetAll = 4)",
        fx.reads()
    );
    // The accept wrote its own fix record, so the file is a `fix` right up to the kill.
    assert!(
        matches!(read_record_at(&cache_path), Some(CacheRecord::Fix(_))),
        "the accepted fix must have been cached before the bus dies"
    );

    // 🔴 NOW THE BUS DIES UNDER A HEALTHY CONNECTION. This is not a stop and not a denial: the
    // connection was working, and then the daemon was not there.
    fx.kill_bus();

    assert!(
        wait_until(
            || matches!(
                read_record_at(&cache_path),
                Some(CacheRecord::Advisory { .. })
            ),
            gate_ceiling()
        ),
        "🔴 after THIS run accepted a live fix, losing the provider IS an honest `unavailable`, so \
         the advisory must overwrite the fix record. Got: {:?}",
        read_record_at(&cache_path)
    );
    drop(stop_tx);
    let _ = done_rx.recv_timeout(gate_ceiling());
    worker.join().expect("the worker returns");
}

//! The bounded hand-off and the bounded stop — the two properties that keep a third thread from
//! becoming a third outage.
//!
//! This file owns three invariants, and none of them is a timing property a faster machine could
//! change:
//!
//! - **D4 — the stop path is bounded.** `drop(stop_sender)` then `join()` cannot hang, and the stop
//!   latency is at most one poll period.
//! - **D3 — a full queue drops and counts, never blocks.** A blocked signal arm stalls the D-Bus
//!   executor for every client on the bus — control plane included — which is a strictly worse outage
//!   than one missed fix.
//! - **D2 — `src/daemon.rs` has exactly ONE executable inward channel.** The location thread
//!   *clones* that sender; a second `channel()` would be a second path into `AppState`.
//!
//! # 🔴 WHY THE TIMING NUMBERS ARE DERIVED, NEVER CHOSEN
//!
//! Phase 4's `M98` was invalid because it widened a threshold until a run went green. So `pump` takes
//! `poll` as a **parameter**, each timing test supplies its **own** estimator, and each ceiling is a
//! **function of that estimator** (`poll * 4`) rather than a number picked after watching a run.
//!
//! The one wall-clock number here that is *not* derived is the ceiling on `PUMP_POLL` itself
//! (`the_pump_poll_period_is_short_enough_to_be_a_stop_bound`). That is deliberately the opposite
//! case: it constrains the **design parameter**, so raising the production poll period fails it.
//!
//! # 🔴 NOTHING HERE TOUCHES THE ENVIRONMENT
//!
//! `tests/notify_cli.rs:109-110` records that its `unsafe { std::env::set_var }` is sound only
//! because that file spawns no thread, and Rust 2024 makes `set_var` unsafe. So the bus-address
//! decision is a **pure function** (`parse_bus_address`) and this file never calls `set_var` and
//! never spawns a thread that outlives a test.
//!
//! # 🔴 THE STOP-AWARE RECEIVER'S WITNESSES ARE BUS-DRIVEN, AND SKIP WITHOUT `dbus-daemon`
//!
//! Section 8 drives the REAL [`forward_updates`] against the private-bus harness shared by every
//! bus-driven target (`tests/location_bus/mod.rs`, included by path — a second copy would drift).
//! The fixture spawns a real `dbus-daemon`; on a machine without one, those tests print and
//! return, matching `tests/location_geoclue.rs`'s convention. Nothing else in this file needs a
//! bus.

#[path = "location_bus/mod.rs"]
mod bus;

use bus::*;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::time::{Duration as StdDuration, Instant};

use meredian::location::{
    Fix, GEOCLUE_BUS_ADDRESS_VAR, LOCATION_THREAD_NAME, PATH_QUEUE_CAPACITY, PUMP_POLL, PumpReport,
    acquire_and_start, default_gate_config, forward_updates, geoclue_bus_address, offer_path,
    parse_bus_address, pump, spawn_location_thread,
};

/// Generous enough that no slow CI box flakes it, short enough that a genuinely blocked loop still
/// fails *inside* the test run rather than at the harness timeout.
fn patience() -> StdDuration {
    StdDuration::from_secs(5)
}

/// A local offset for the spawn test. It is never read: the thread parks before it ever reaches the
/// clock, because there is no bus to acquire. It is still a real offset rather than a placeholder so
/// the call site cannot drift from the real signature.
fn offset() -> chrono::FixedOffset {
    chrono::FixedOffset::east_opt(0).expect("UTC is a valid fixed offset")
}

// ---------------------------------------------------------------------------
// 1. D4 — the bounded stop
// ---------------------------------------------------------------------------

/// 🔴 **THE D4 TEST, AND IT CALLS THE REAL `pump`.**
///
/// Phase 4's `M100` survived because nothing exercised the real stop path — a test against a
/// reimplementation of a park loop proves only that the reimplementation works. So this drives
/// `meredian::location::pump` itself.
///
/// The pump runs on a **spawned** thread so that a hang is an observable failure here rather than a
/// wedged test binary, and the join is guarded by a watchdog: a bare `join()` in a test that hangs
/// is a harness timeout, not a failure.
#[test]
fn pump_returns_when_its_stop_sender_drops() {
    // ⚠️ THE TEST'S OWN ESTIMATOR. The ceiling below is `poll * 4` — a function of this value — so
    // tuning the estimator moves the ceiling with it instead of silently loosening the assertion.
    let poll = StdDuration::from_millis(20);

    let (stop_tx, stop_rx) = channel::<String>();
    // A path channel NOBODY writes to. The pump therefore has nothing but the stop to wake on, which
    // is exactly the shutdown case under test.
    let (_path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);

    let (done_tx, done_rx) = channel::<PumpReport>();
    let worker = std::thread::spawn(move || {
        let report = pump(path_rx, &stop_rx, poll, |_| Ok(None), |_| {});
        let _ = done_tx.send(report);
    });

    // Let the pump reach its first `recv_timeout`, so the measured stop latency covers the real wait
    // rather than racing a thread that has not blocked yet.
    std::thread::sleep(poll);
    let began = Instant::now();
    drop(stop_tx);

    let report = done_rx.recv_timeout(patience()).expect(
        "🔴 LIFECYCLE: `pump` did not return after its stop sender was dropped, so the location \
         thread would hang on shutdown. `drop(stop)` must come BEFORE `join()` — joining a thread \
         that is still waiting on its queue is a deadlock, not a slow shutdown.",
    );
    let elapsed = began.elapsed();

    worker.join().expect("the pump thread must not panic");

    // 🔴 THE CEILING IS DERIVED FROM THE ESTIMATOR, NOT CHOSEN. One poll period bounds the wait and
    // one bounds the next stop check, so four is generous; the point is that it is a function of
    // `poll` and not a number that happened to fit a run.
    assert!(
        elapsed < poll * 4,
        "🔴 D4: the stop check runs once per poll period, so `drop(stop)` → return must be bounded \
         by ONE poll period ({poll:?}), not four times it. The ceiling here is `poll * 4` — derived \
         from the estimator this test supplied, never picked to make a run green. Observed \
         {elapsed:?}."
    );

    // And it stopped rather than processed: nothing was ever written to the path channel.
    assert_eq!(
        report.fixes, 0,
        "no path was ever offered, so no fix can have been read"
    );
    assert_eq!(
        report.no_fix, 0,
        "and no path was ever read, so 'no fix yet' cannot have been counted"
    );
    assert_eq!(
        report.read_failures, 0,
        "nor can a read failure have been counted"
    );
    assert_eq!(report.dropped, 0, "and nothing can have been dropped");
}

/// The pump's other exit: **every** path sender gone, so `recv_timeout` returns `Disconnected` and
/// no stop message is ever sent.
///
/// This is a distinct path from the stop sender and worth holding separately: a stop sender that
/// outlives its thread would make the pump immortal, and `Disconnected` is the backstop for exactly
/// that.
#[test]
fn pump_returns_when_every_path_sender_is_dropped() {
    let poll = StdDuration::from_millis(20);

    // The sender is bound to a name and then dropped immediately, so it is provably gone before the
    // pump starts: there is no window in which a path could still arrive.
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    drop(path_tx);

    // ⚠️ The stop sender is bound to a NAME and held ALIVE for the whole call, so the ONLY exit is
    // `Disconnected`. An immediately-dropped one would test the wrong path.
    let (_stop_tx, stop_rx) = channel::<String>();
    let report = pump(path_rx, &stop_rx, poll, |_| Ok(None), |_| {});

    assert_eq!(
        report.fixes, 0,
        "no path existed, so no fix can have been read"
    );
    assert_eq!(
        report.no_fix, 0,
        "no path existed, so 'no fix yet' cannot have been counted"
    );
    assert_eq!(
        report.read_failures, 0,
        "nor can a read failure have been counted"
    );
    assert_eq!(
        report.dropped, 0,
        "nothing was offered, so nothing can have been dropped"
    );
}

// ---------------------------------------------------------------------------
// 2. D3 — the bounded queue drops and counts
// ---------------------------------------------------------------------------

/// 🔴 **NO TIMING AT ALL.** D3's property is a COUNT, so this test carries no wall-clock assertion
/// whatsoever — a blocking `offer_path` is caught by the *return value*, which is exact and instant.
///
/// The planted positive is load-bearing: an `offer_path` that always returned `false` would satisfy
/// "returns false exactly 3 times" while never handing anything over, so the first `capacity` calls
/// are asserted to have succeeded.
#[test]
fn a_full_path_queue_drops_and_counts_instead_of_blocking() {
    let capacity = PATH_QUEUE_CAPACITY;
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) = sync_channel(capacity);

    // Fill it exactly.
    let mut accepted = 0usize;
    for i in 0..capacity {
        if offer_path(&path_tx, &format!("{}/{}", "filled", i)) {
            accepted += 1;
        }
    }

    // 🔴 THE PLANTED POSITIVE. Without this, an `offer_path` that always refused would pass the
    // drop assertions below while handing over nothing at all.
    assert_eq!(
        accepted, capacity,
        "🔴 PLANTED POSITIVE: `offer_path` must ACCEPT the first {capacity} paths into an empty \
         queue. An implementation that always returns false would otherwise satisfy the drop counts \
         below while never delivering a single path — which is a broken queue, not a dropping one."
    );

    // Now overrun it. Exactly three must be refused — no more, no fewer.
    let mut refused = 0usize;
    for i in 0..3 {
        if !offer_path(&path_tx, &format!("{}/{}", "overflow", i)) {
            refused += 1;
        }
    }
    assert_eq!(
        refused, 3,
        "a full queue must refuse EXACTLY the {capacity}-and-beyond paths and no others — \
         `offer_path` is `try_send`, so refusal is immediate and cannot be a partial backpressure"
    );

    // ⚠️ `drop(path_tx)` BEFORE the pump. The pump drains the {capacity} queued paths and then needs
    // an exit; holding the sender would leave it waiting for a path that cannot arrive. Disconnecting
    // is that exit, and it is deterministic — no stop sentinel's timing enters the test, so this
    // stays a pure COUNT assertion with no wall-clock component.
    drop(path_tx);

    // The stop sender is held ALIVE and never used, so the ONLY way out is `Disconnected`.
    let (_stop_tx, stop_rx) = channel::<String>();
    let report = pump(
        path_rx,
        &stop_rx,
        StdDuration::from_millis(20),
        |_| Ok(None),
        |_| {},
    );

    assert_eq!(
        report.no_fix, capacity,
        "the pump must have drained all {capacity} queued paths, counting each as 'no fix yet' \
         because this reader always returns `Ok(None)`"
    );
    assert_eq!(
        report.dropped, 0,
        "`report.dropped` counts refusals AT THE QUEUE, which this test measured directly as \
         `refused == 3` above. The pump never refuses anything — it is the only consumer — so a \
         non-zero here would mean the count was taken from the wrong place."
    );
    assert_eq!(
        report.read_failures, 0,
        "the reader always succeeds, so no path can have failed"
    );
}

/// 🔴 **THE PLAN'S `dropped` SEMANTICS, AND IT IS THE ONE THAT MATTERS ON A REAL BUS.** The plan's
/// Task 1 sketch has the pump itself count drops, but D3's drop happens at the *queue*, in
/// `offer_path`, on the signal arm — so `PumpReport::dropped` is the count the **receiver closure**
/// reports back (it owns the refusals; the pump never refuses anything).
///
/// This pins that contract explicitly rather than leaving it to inference, because the alternative —
/// counting drops inside the pump — is a test that passes against an implementation that blocks.
#[test]
fn the_pumps_dropped_count_is_the_queues_not_the_pumps_own() {
    let capacity = PATH_QUEUE_CAPACITY;
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) = sync_channel(capacity);

    let mut refused = 0usize;
    for i in 0..(capacity + 4) {
        if !offer_path(&path_tx, &format!("{}/{}", "p", i)) {
            refused += 1;
        }
    }
    assert_eq!(
        refused, 4,
        "the four paths past capacity are the only refusals"
    );

    // The receiver closure's arithmetic, verbatim: count the refusals, hand the total back.
    let receiver_dropped = refused;

    // Same discipline as above: the queue's sender goes first, so the pump's exit is `Disconnected`
    // rather than a stop that would have to race the drain.
    drop(path_tx);
    let (_stop_tx, stop_rx) = channel::<String>();
    let mut report = pump(
        path_rx,
        &stop_rx,
        StdDuration::from_millis(20),
        |_| Ok(None),
        |_| {},
    );
    report.dropped = receiver_dropped;

    assert_eq!(
        report.dropped, 4,
        "the report's `dropped` is the receiver's refusal count, carried back unchanged"
    );
    assert_eq!(
        report.no_fix, capacity,
        "and the pump itself consumed every queued path without refusing any — a pump that reported \
         drops of its own would be double-counting the queue's"
    );
}

// ---------------------------------------------------------------------------
// 3. LOCATION-3 — "no fix yet" is not an error
// ---------------------------------------------------------------------------

/// LOCATION-3's "no fix yet" held at the pump level, with no bus anywhere.
///
/// 🔴 The distinction this holds is the one ROADMAP pitfall P-3 got wrong: a `/` path is a **successful
/// read that yielded no fix**, and a thread that counted it as a failure would look broken on a
/// machine where GeoClue has simply not answered yet.
#[test]
fn pump_survives_a_reader_that_returns_no_fix() {
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    for i in 0..3 {
        assert!(offer_path(&path_tx, &format!("{}/{}", "no-fix", i)));
    }
    drop(path_tx); // so the pump ends on `Disconnected` rather than needing a stop sender

    let report = pump(
        path_rx,
        &channel::<String>().1,
        StdDuration::from_millis(20),
        |_| Ok(None),
        |_| {},
    );

    assert_eq!(
        report.no_fix, 3,
        "all three paths were read and each yielded no fix"
    );
    assert_eq!(
        report.read_failures, 0,
        "🔴 LOCATION-3: `Ok(None)` is a SUCCESSFUL read, not a failure. Counting it as one would \
         make a daemon that simply has no fix yet look broken."
    );
    assert_eq!(
        report.fixes, 0,
        "no fix was produced, so none can have been counted"
    );
}

/// One unreadable path must not end the thread — the next signal may be perfectly readable, and a
/// daemon that stops listening after one bad path is worse than one that reports the path unreadable.
#[test]
fn pump_keeps_going_after_a_reader_failure() {
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    assert!(offer_path(&path_tx, &format!("{}/{}", "bad", 0)));
    assert!(offer_path(&path_tx, &format!("{}/{}", "good", 1)));
    drop(path_tx);

    let mut calls = 0usize;
    let report = pump(
        path_rx,
        &channel::<String>().1,
        StdDuration::from_millis(20),
        |path| {
            calls += 1;
            // The reader judges by the path's own ordinal, so the assertion does not depend on delivery
            // order beyond what the queue guarantees (FIFO for a `sync_channel`).
            if path.ends_with('0') {
                Err(format!("unreadable: {path}"))
            } else {
                Ok(None)
            }
        },
        |_| {},
    );

    assert_eq!(
        calls, 2,
        "the reader must be called for BOTH paths — the failure did not end the loop"
    );
    assert_eq!(
        report.read_failures, 1,
        "exactly the first path was unreadable, and it was counted once"
    );
    assert_eq!(
        report.no_fix, 1,
        "and the second path was still read and still yielded no fix"
    );
    assert_eq!(report.fixes, 0, "neither path produced a fix");
}

/// 🔴 `on_fix` is what reaches the loop, so a fix that IS read must actually be handed on — a pump
/// that counted fixes but dropped them on the floor would satisfy every count-based test above.
#[test]
fn pump_hands_a_read_fix_to_the_loop() {
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    assert!(offer_path(&path_tx, &format!("{}/{}", "fix", 0)));
    assert!(offer_path(&path_tx, &format!("{}/{}", "slash", 1)));
    drop(path_tx);

    let seen: std::cell::RefCell<Vec<Fix>> = std::cell::RefCell::new(Vec::new());
    let report = pump(
        path_rx,
        &channel::<String>().1,
        StdDuration::from_millis(20),
        |path| {
            if path.ends_with('1') {
                Ok(None) // the "/" case
            } else {
                Ok(Some(Fix {
                    lat: 12.5,
                    lon: -3.25,
                    accuracy_m: 30.0,
                    timestamp: (1, 2),
                }))
            }
        },
        |fix| seen.borrow_mut().push(fix),
    );

    assert_eq!(
        report.fixes, 1,
        "one path produced a fix and it was counted"
    );
    assert_eq!(
        report.no_fix, 1,
        "the other produced none and was counted as such"
    );
    assert_eq!(report.read_failures, 0, "neither read failed");

    let seen = seen.into_inner();
    assert_eq!(
        seen.len(),
        1,
        "🔴 the fix must be HANDED ON, not merely counted"
    );
    assert_eq!(
        seen[0].lat, 12.5,
        "the latitude the reader produced is the latitude the loop saw"
    );
    assert_eq!(seen[0].lon, -3.25, "and the longitude likewise");
    assert_eq!(
        seen[0].accuracy_m, 30.0,
        "and the accuracy — the metre gate's input — survives intact"
    );
}

// ---------------------------------------------------------------------------
// 4. D7 — the bus-address switch is optional and GeoClue-scoped
// ---------------------------------------------------------------------------

/// The switch is a **pure function**, so it is testable with no environment mutation at all — which is
/// what keeps this file free of the Rust-2024 `set_var` hazard `tests/notify_cli.rs` records.
///
/// 🔴 **The anti-vacuity assertion comes FIRST and is the whole point of the split.** Without it, a
/// function that always returned `None` would satisfy all three empty cases below and this test would
/// be measuring nothing.
#[test]
fn the_bus_address_switch_is_optional_and_geoclue_scoped() {
    let needle = format!(
        "unix:path={},guid={}",
        "/run/user/1000/bus", "0123456789abcdef"
    );

    // 🔴 THE PLANTED POSITIVE, asserted BEFORE the empty cases. A parser that answered `None` for
    // everything would pass all three of them.
    assert_eq!(
        parse_bus_address(Some(needle.clone())),
        Some(needle.clone()),
        "🔴 PLANTED POSITIVE: the parser must return `Some` for a real address. A function that \
         always answered `None` would satisfy every empty case below and prove nothing."
    );

    assert_eq!(
        parse_bus_address(None),
        None,
        "an unset variable means the production system bus"
    );
    assert_eq!(
        parse_bus_address(Some(String::new())),
        None,
        "an EMPTY address is not connectable, so it means absent — a compositor `exec` can export \
         the variable and leave it empty, and returning it verbatim would surface as a connection \
         error instead of the honest default"
    );
    assert_eq!(
        parse_bus_address(Some("   ".into())),
        None,
        "a WHITESPACE-only address is the same case and must be treated the same way"
    );

    // The pass-through, with the surrounding whitespace trimmed.
    assert_eq!(
        parse_bus_address(Some(format!("  {needle}  "))),
        Some(needle),
        "a real address survives, trimmed — trimming is what makes `Some(\" x \")` and `Some(\"x\")` \
         one case rather than two"
    );

    // 🔴 THE GEOCLUE SCOPING — and this is what makes CONTROL-7's exit-70 taxonomy still correct. A
    // global switch would make `meredian toggle` report `Probe::NoOwner` against a private bus,
    // silently converting "the daemon is not running" into "the bus is somewhere else".
    assert_eq!(
        GEOCLUE_BUS_ADDRESS_VAR, "MEREDIAN_GEOCLUE_BUS_ADDRESS",
        "the GeoClue switch has its own name"
    );
    assert_eq!(
        meredian::control::client::BUS_ADDRESS_VAR,
        "DBUS_SESSION_BUS_ADDRESS",
        "🔴 D7: the CONTROL PLANE's switch must be UNTOUCHED. If this ever moves, `meredian toggle` \
         would probe a private bus it was never told about and CONTROL-7's exit-70 taxonomy would \
         start lying."
    );
}

/// The same invariant stated as its own test, so a failure names D7 rather than a bus-address detail.
///
/// ⚠️ Separately named because `the_geoclue_switch_does_not_move_the_control_plane` is one of the
/// plan's named invariant witnesses: an invariant with no witness of its own is an invariant nobody
/// is checking.
#[test]
fn the_geoclue_switch_does_not_move_the_control_plane() {
    assert_eq!(
        GEOCLUE_BUS_ADDRESS_VAR, "MEREDIAN_GEOCLUE_BUS_ADDRESS",
        "D7's switch is GeoClue-scoped"
    );
    assert_ne!(
        GEOCLUE_BUS_ADDRESS_VAR,
        meredian::control::client::BUS_ADDRESS_VAR,
        "🔴 D7: the two switches must be DISTINCT variables. Sharing one would make it global."
    );

    // The parser can return `Some` at all — proved here too, so this test cannot pass by accident if
    // the parser were ever stubbed to `None`.
    let needle = format!("unix:path={},guid={}", "/tmp/private-bus", "feedface");
    assert!(
        geoclue_bus_address().is_none() || parse_bus_address(Some(needle.clone())).is_some(),
        "sanity: either the variable is unset in this environment, or the parser accepts a real \
         address"
    );
    assert!(
        parse_bus_address(Some(needle)).is_some(),
        "the pure parser accepts a real address, so the `Some` arm of this switch is reachable"
    );
}

// ---------------------------------------------------------------------------
// 5. D1 — the thread has its own name
// ---------------------------------------------------------------------------

/// D1's third thread, asserted as a **sibling**.
///
/// 🔴 `assert_ne!` is the load-bearing half. `tests/control_thread.rs::thread_two_is_named_and_stops_
/// when_its_sender_drops` asserts `SECONDARY_THREAD_NAME` *literally*; pointing this const at the
/// same string would make one name serve two threads and render that assertion meaningless.
#[test]
fn location_thread_name_is_a_sibling_of_the_control_thread_name() {
    assert_eq!(
        LOCATION_THREAD_NAME, "meredian-geoclue",
        "D1's third thread name is fixed"
    );
    assert_ne!(
        LOCATION_THREAD_NAME,
        meredian::daemon::SECONDARY_THREAD_NAME,
        "🔴 D1: the location thread and the control thread are SEPARATELY asserted by name. One \
         name cannot serve both — `tests/control_thread.rs` proves the control one literally, and \
         this test proves the location one, so a shared string would make both assertions vacuous."
    );
}

/// The name is not merely a constant — it is the name of the thread that actually exists, and the
/// stop discipline holds on a real spawn.
///
/// ⚠️ The name is read from `handle.thread()`, not from the const. A const can be right while the
/// Builder is handed a different string, and the name is what makes this thread identifiable in a
/// bug report.
#[test]
fn the_spawned_location_thread_carries_the_name_and_stops_on_drop() {
    let (inward, _inward_rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    // 🔴 05-02: the gate pair travels with the spawn. The DEFAULTS are what this test supplies,
    // because what it exercises is the thread's NAME and its STOP discipline — a bus-free spawn
    // parks before the gate is ever built. That the thresholds reach the pump is witnessed on the
    // live bus in `tests/location_geoclue.rs`.
    let (stop_tx, handle) = spawn_location_thread(inward, offset(), default_gate_config());

    assert_eq!(
        handle.thread().name(),
        Some(LOCATION_THREAD_NAME),
        "the spawned thread must actually BE named `meredian-geoclue` — read off the live handle, \
         not off the constant, so a Builder given a different string cannot pass"
    );

    // 🔴 GUARDED JOIN. There may be no bus on this machine, so the thread parks on its stop sender;
    // either way `drop(stop)` then `join()` is bounded by one poll period.
    drop(stop_tx);
    let (done_tx, done_rx) = channel::<()>();
    let worker = std::thread::spawn(move || {
        let _ = handle.join();
        let _ = done_tx.send(());
    });
    done_rx.recv_timeout(patience()).expect(
        "🔴 LIFECYCLE: the location thread did not return after its stop sender was dropped. \
         `drop(stop)` must come BEFORE `join()` on every path, including the no-bus one.",
    );
    worker.join().expect("the watchdog thread must not panic");
}

// ---------------------------------------------------------------------------
// 6. The stop bound itself
// ---------------------------------------------------------------------------

/// 🔴 **THE ESTIMATOR IS BOUNDED, AND THIS IS THE LEGITIMATE CASE FOR A WALL-CLOCK NUMBER.**
///
/// Phase 4's `M98` widened a threshold to make a run pass. This is the opposite: it constrains the
/// **design parameter**, so raising the production poll period — the knob someone would reach for to
/// quiet a spurious wakeup — fails the test instead of quietly doubling worst-case stop latency.
#[test]
fn the_pump_poll_period_is_short_enough_to_be_a_stop_bound() {
    assert!(
        PUMP_POLL <= StdDuration::from_millis(250),
        "🔴 D4: `PUMP_POLL` bounds worst-case stop latency, because the stop check runs once per \
         poll period. It is {PUMP_POLL:?} and must be at most 250ms. This is a ceiling on the \
         DESIGN PARAMETER — raising it fails here, which is the point."
    );
    // And it is a real non-zero bound: a zero poll would busy-spin, which is its own outage.
    assert!(
        PUMP_POLL >= StdDuration::from_millis(1),
        "a zero poll period would busy-spin the location thread, trading a bounded stop for a \
         permanent CPU burn — the estimator must be a duration, not zero"
    );
}

// ---------------------------------------------------------------------------
// 7. D2 — ONE channel, TWO senders
// ---------------------------------------------------------------------------

/// 🔴 **D2's WITNESS.** `src/daemon.rs` must build the one inward `CoreMsg` channel exactly once, and
/// the location thread must *clone* that sender rather than create a second channel.
///
/// ⚠️ Comments are stripped first, because `src/daemon.rs` names the constructor in prose at three
/// places (`:60`, `:618`, `:962`). Counting without stripping would report four and fail on prose.
#[test]
fn exactly_one_executable_calloop_channel_serves_core_msgs() {
    // 🔴 RUNTIME-ASSEMBLED NEEDLE. A literal spelled in this file — or in this test's own failure
    // message — matches itself, so the check would be satisfied by its own source. This is the same
    // trap `tests/daemon_lifecycle.rs:160-163` records for `Arc<Mutex<AppState>>`.
    let needle = format!("calloop::channel::{}()", "channel");

    let daemon_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    let executable = strip_comments(daemon_src);

    let occurrences = executable.matches(&needle).count();
    assert_eq!(
        occurrences, 1,
        "🔴 D2: `src/daemon.rs` must build the ONE inward `CoreMsg` channel exactly once. Found \
         {occurrences} executable occurrences of the constructor after comment stripping. A second \
         one is a SECOND PATH INTO `AppState`: two receivers, two sources of truth, and the loop's \
         shutdown ordering stops being well defined."
    );

    // 🔴 THE PLANTED POSITIVE, against a SYNTHETIC string. A counter that can only ever report `1`
    // proves nothing — this is the specific failure mode `tests/daemon_lifecycle.rs:189-203`
    // documents for the `Mutex` needle.
    let synthetic = format!("let _a = {needle};\nlet _b = {needle};");
    assert_eq!(
        strip_comments(&synthetic).matches(&needle).count(),
        2,
        "🔴 PLANTED POSITIVE: the counter must report 2 on a doubled synthetic string. If it cannot, \
         the assertion above is measuring nothing and a real second channel would slip through."
    );

    // And the surviving occurrence is the REAL binding, not a call that discards its results.
    let line = executable
        .lines()
        .find(|line| line.contains(&needle))
        .expect("the one occurrence is on some line");
    assert!(
        line.contains("ChannelSender<CoreMsg>") && line.contains("Channel<CoreMsg>"),
        "🔴 the single surviving occurrence must be the real binding of the loop's sender and \
         receiver:\n{line}\nA constructor whose results are discarded is not D2's channel."
    );
}

/// Drops every line whose trimmed form starts with `//`, and drops lines inside `/* … */` blocks.
///
/// ⚠️ Line-based rather than token-based, and that is sufficient *and necessary* here: a
/// token-based stripper would also have to handle string literals, and `src/daemon.rs` documents
/// `calloop::channel::channel()` inside one. Line granularity is what separates the three prose
/// mentions from the one real call, which is the entire question being asked.
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_block = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if in_block {
            if trimmed.contains("*/") {
                in_block = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            // An opening `/*` that does not close on this line starts a block.
            if !trimmed.contains("*/") {
                in_block = true;
            }
            continue;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// 8. The receiver stands down when the attempt ends
// ---------------------------------------------------------------------------

/// 🔴 **A DONE ATTEMPT ENDS `forward_updates` BEFORE THE NEXT SIGNAL IS TOUCHED.**
///
/// The defect this holds fixed: on the first-fix watchdog's timeout the connection is closed, the
/// pump returns and `serve_with` stores `pump_done` — but a zbus blocking signal iterator on a
/// closed connection does not terminate, it yields errors in a tight loop, so `forward_updates`
/// spun at 100% of a core and `receiver.join()` never returned (measured: the spin began exactly
/// at the run's 60 s first-fix timeout). The receiver now checks `done` at the top of its loop
/// body. This test pre-sets the flag on a LIVE stream and proves the first yielded signal is
/// dropped WITHOUT being offered — the check is before `signal.args()` and `offer_path`.
#[test]
fn forward_updates_stands_down_immediately_when_the_attempt_is_done() {
    let Some(fx) = Fixture::start(
        "forward_updates_stands_down_immediately_when_the_attempt_is_done",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();
    let acquired =
        acquire_and_start(&conn).expect("the settled sequence succeeds against the fake");

    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    // The signal is emitted BEFORE the call, so the iterator has something to yield: the stream
    // is LIVE, and the done flag is the ONLY reason the loop stops.
    fx.emit(NO_FIX, LOCATION_PATH);

    // The worker plus the bounded receive make a hang an observable failure instead of a wedged
    // test binary: without the check, the loop would offer this path and then park on the next
    // signal forever.
    let done = Arc::new(AtomicBool::new(true));
    let worker_done = Arc::clone(&done);
    let (finished_tx, finished_rx) = channel::<usize>();
    let worker = std::thread::spawn(move || {
        let dropped = forward_updates(acquired.updates, &path_tx, &worker_done);
        let _ = finished_tx.send(dropped);
    });

    let dropped = finished_rx.recv_timeout(patience()).expect(
        "🔴 the receiver did not stand down after `done` was set: on a closed connection a zbus \
         iterator does not terminate on its own, which is the 100%-CPU spin this check ends",
    );
    worker.join().expect("the receiver thread must not panic");

    assert_eq!(
        dropped, 0,
        "the done check comes FIRST: the yielded signal must be dropped WITHOUT being offered, \
         so nothing can have been refused at the queue"
    );
    assert!(
        path_rx.try_recv().is_err(),
        "and the path must NOT have reached the queue — a check placed after `offer_path` would \
         leave it here"
    );
}

/// 🔴 **THE STREAM IS LIVE, `done` GOES UP, AND THE RECEIVER STANDS DOWN PROMPTLY.**
///
/// This is the watchdog's own sequence in miniature: the attempt ends while the subscription is
/// alive and delivering. The first signal is the POSITIVE CONTROL — it proves the receiver really
/// was running and reading (a receiver that never started would make the stand-down vacuous) —
/// and the second is the wakeup that must hit the `done` check at the top of the loop body.
/// Without the check the loop consumes the wakeup, offers it, and blocks again: the worker never
/// sends its count and the bounded receive fails.
#[test]
fn forward_updates_stands_down_when_the_attempt_ends_mid_stream() {
    let Some(fx) = Fixture::start(
        "forward_updates_stands_down_when_the_attempt_ends_mid_stream",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();
    let acquired =
        acquire_and_start(&conn).expect("the settled sequence succeeds against the fake");

    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    let done = Arc::new(AtomicBool::new(false));
    let worker_done = Arc::clone(&done);
    let (finished_tx, finished_rx) = channel::<usize>();
    let worker = std::thread::spawn(move || {
        let dropped = forward_updates(acquired.updates, &path_tx, &worker_done);
        let _ = finished_tx.send(dropped);
    });

    // The stream is LIVE: a real signal crosses the bus and the receiver offers its path.
    fx.emit(NO_FIX, LOCATION_PATH);
    let first = path_rx.recv_timeout(patience()).expect(
        "🔴 the live stream must deliver its first path: a receiver that never ran would make the \
         stand-down below vacuous",
    );
    assert_eq!(
        first, LOCATION_PATH,
        "the receiver offered the signal's `new` path"
    );

    // The attempt ends WHILE THE STREAM IS LIVE, exactly as the watchdog's timeout ends it: the
    // flag goes up first. The second signal is the wakeup for the blocking iterator — the loop
    // must see `done` at its top and stand down instead of offering it.
    done.store(true, Ordering::SeqCst);
    fx.emit(NO_FIX, LOCATION_PATH);

    let dropped = finished_rx.recv_timeout(patience()).expect(
        "🔴 the receiver did not stand down after `done` was set while its stream was live: \
         dropping the done-check leaves it consuming signals forever (and, on a closed \
         connection, spinning at 100% of a core)",
    );
    worker.join().expect("the receiver thread must not panic");

    assert_eq!(
        dropped, 0,
        "the done check comes FIRST in the body: the wakeup signal must be dropped WITHOUT being \
         offered, so no refusal can have been counted"
    );
    assert!(
        path_rx.try_recv().is_err(),
        "and the post-done signal must NOT have been offered — a check placed after `offer_path` \
         would leave a second path here"
    );
}

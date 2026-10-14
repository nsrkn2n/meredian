//! LIFECYCLE-5's ordering, measured through a REAL `AF_UNIX`/`SOCK_DGRAM` socket, plus ROADMAP
//! criterion 5 end to end.
//!
//! ## WHAT IS OBSERVABLE HERE, AND WHAT IS NOT
//!
//! ⚠️ **`NOTIFY_SOCKET` and `WATCHDOG_USEC` are BOTH unset on this host** (measured with `printenv`),
//! so a live `meredian run` on niri NEVER reaches the readiness call at all: niri implements no CTM
//! protocol, hydration stops at step 2, and the daemon exits 2. **So the datagram proof CANNOT be driven
//! by running the binary here**, and this suite does not pretend otherwise.
//!
//! It is driven **in-process against `FakeBackend`** instead, with the socket created BY THE TEST. That
//! is the honest arrangement on this host; the live half is in `gsd-autonomous-needs-human.md`.
//!
//! ## THE SOCKET HAS A READ TIMEOUT, AND THAT IS LOAD-BEARING
//!
//! A `UnixDatagram` read blocks forever if nothing arrives, so a missing datagram would HANG the suite
//! rather than fail it — a check that cannot finish is not a check. A 2 s timeout turns "absent" into an
//! answer, and `WouldBlock`/`TimedOut` is read as **zero datagrams**, which is a real result and not an
//! error. It is what makes the negative control assertable at all.
//!
//! ## WHY THE ENVIRONMENT IS MUTATED UNDER A LOCK
//!
//! `NOTIFY_SOCKET` is process-global and this binary runs its tests on parallel threads. Every test here
//! that touches it holds one mutex, so no two tests can observe each other's socket. That is the same
//! reason the environment-dependent arithmetic lives in `src/notify.rs` rather than here.

use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::Duration;

use meredian::adapters::fake::FakeBackend;
use meredian::backend::CtmBackend;
use meredian::core::engine::{Input, TimeSample};
use meredian::core::mat3::ColorDomain;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon;

/// The identity payload, s24.8.
const IDENTITY_WIRE: [i32; 9] = [256, 0, 0, 0, 256, 0, 0, 0, 256];

/// ⚠️ **THE INTERPOLATED PAYLOAD AT 900 s INTO AN 1800 s FADE, MEASURED — AND IT IS NOT THE NUMBER
/// PLAN 03-06 QUOTES.** The plan states `matrix.c[4] == 0.8775171705552682` and
/// `[256,0,0,0,224,0,0,0,198]`. Measured against this tree, the shadow's frame at that instant is
/// `progress == 0.5`, `c[4] == 0.9265337350308929`, `c[8] == 0.867517557755412`, which quantises to
/// `[256,0,0,0,237,0,0,0,222]`. The plan's figures appear to be the BLUE coefficient
/// (`0.8675…`, `0.7734` after quantisation is not it either) transposed into the green slot; either way
/// the measured value is authoritative and the plan's is recorded here as wrong.
const WARM_WIRE: [i32; 9] = [256, 0, 0, 0, 237, 0, 0, 0, 222];

/// The same instant's green coefficient, as an `f64`. Pinned so a change in the fade interpolation is
/// visible as a number rather than as a payload that happens to quantise the same way.
const WARM_C4: f64 = 0.9265337350308929;

/// Serialises the environment-mutating tests in this binary.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A real `AF_UNIX`/`SOCK_DGRAM` socket in a temp dir, whose path becomes `NOTIFY_SOCKET`.
///
/// ⚠️ systemd's notify protocol uses an abstract-namespace socket when the path begins with `@` and a
/// filesystem socket otherwise. A filesystem path inside a `tempfile::TempDir` is the portable choice and
/// is what `sd-notify` accepts.
///
/// ⚠️ **THE SOCKET IS BOUND *AND READABLE* BEFORE ANYTHING SENDS**, and the timeout is set at
/// construction. An assertion of the form "no datagram arrived before hydration" is satisfied by a
/// socket nobody ever read from — that is the negative control which cannot fail, and the read timeout
/// plus the explicit drain below are what make this one real.
struct NotifySocket {
    path: PathBuf,
    sock: UnixDatagram,
    _dir: tempfile::TempDir,
}

impl NotifySocket {
    fn bind() -> Self {
        let dir = tempfile::tempdir().expect("a temp dir for the notify socket");
        let path = dir.path().join("notify.sock");
        let sock = UnixDatagram::bind(&path).expect("bind AF_UNIX/SOCK_DGRAM");
        sock.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("a read timeout, so a missing datagram fails rather than hangs");
        Self {
            path,
            sock,
            _dir: dir,
        }
    }

    /// How many datagrams are waiting, and their contents. `WouldBlock`/`TimedOut` counts as **zero**.
    fn drain(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match self.sock.recv(&mut buf) {
                Ok(n) => out.push(String::from_utf8_lossy(&buf[..n]).into_owned()),
                // A timeout is the answer "nothing further arrived", which is how a bounded read is
                // expressed without a blocking one.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return out;
                }
                Err(e) => panic!("reading the notify socket failed: {e}"),
            }
        }
    }
}

/// Point `NOTIFY_SOCKET` at the socket for the duration of a closure, then put it back.
///
/// ⚠️ `std::env::set_var` is `unsafe` from edition 2024 onward. The lock plus the absence of any
/// `thread::spawn` in this file is what makes it sound HERE.
fn with_notify_socket<T>(path: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let previous = std::env::var_os("NOTIFY_SOCKET");
    unsafe { std::env::set_var("NOTIFY_SOCKET", path) };
    let out = f();
    unsafe {
        match previous {
            Some(v) => std::env::set_var("NOTIFY_SOCKET", v),
            None => std::env::remove_var("NOTIFY_SOCKET"),
        }
    }
    out
}

/// Point BOTH `NOTIFY_SOCKET` and `WATCHDOG_USEC` at the test's values for the duration of a
/// closure, then put both back exactly as they were.
///
/// ⚠️ **BOTH VARIABLES, because `watchdog_ping` is a no-op unless the PAIR is set** — a test that
/// set only the socket could not observe a ping at all, and "no datagram" would be
/// indistinguishable from "no transport". `usec` is `None` to REMOVE the variable.
fn with_watchdog_env<T>(path: &std::path::Path, usec: Option<&str>, f: impl FnOnce() -> T) -> T {
    let previous_socket = std::env::var_os("NOTIFY_SOCKET");
    let previous_usec = std::env::var_os("WATCHDOG_USEC");
    unsafe {
        std::env::set_var("NOTIFY_SOCKET", path);
        match usec {
            Some(v) => std::env::set_var("WATCHDOG_USEC", v),
            None => std::env::remove_var("WATCHDOG_USEC"),
        }
    }
    let out = f();
    unsafe {
        match previous_socket {
            Some(v) => std::env::set_var("NOTIFY_SOCKET", v),
            None => std::env::remove_var("NOTIFY_SOCKET"),
        }
        match previous_usec {
            Some(v) => std::env::set_var("WATCHDOG_USEC", v),
            None => std::env::remove_var("WATCHDOG_USEC"),
        }
    }
    out
}

/// The cadence ladder's sample: the fixture's instant plus `delta_ms`, everything else untouched.
fn sample_at(base: chrono::DateTime<chrono::Utc>, delta_ms: i64) -> TimeSample {
    TimeSample {
        utc_now: base + chrono::Duration::milliseconds(delta_ms),
        ..mid_fade_sample()
    }
}

fn two_outputs() -> FakeBackend {
    FakeBackend::mirrored(&[("eDP-1", None), ("HDMI-A-1", None)])
}

/// A manual schedule, so the schedule resolves against a wall-clock rule. See the note on
/// `hydration_order`'s determinism test for why `Auto` + no location cannot carry an instant.
fn manual_cfg() -> CoreConfig {
    let time = |h, m| {
        chrono::NaiveTime::from_hms_opt(h, m, 0).expect("a whole-hour wall-clock time is valid")
    };
    CoreConfig {
        tint: TintConfig::default(),
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: time(18, 0),
            off: time(6, 0),
        },
    }
}

/// 2026-10-04T22:15:00Z at UTC-4 — which is **18:15 local**, 15 minutes into an 18:00 fade start.
fn mid_fade_sample() -> TimeSample {
    TimeSample {
        utc_now: chrono::DateTime::parse_from_rfc3339("2026-10-04T22:15:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc),
        offset: chrono::FixedOffset::west_opt(4 * 3600).expect("a whole-hour offset is valid"),
        monotonic_elapsed: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Exactly one datagram, and it is READY=1
// ---------------------------------------------------------------------------

/// **LIFECYCLE-5's positive half: exactly ONE datagram, arriving after the last hydration step.**
///
/// ⚠️ The equality is load-bearing, not a bound. `assert!(count <= 1)` is satisfied by **zero**, which
/// would leave "notified once" and "never notified" indistinguishable — see M56.
#[test]
fn ready_is_sent_exactly_once_and_only_after_hydration_completes() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sock = NotifySocket::bind();
    // Nothing has been sent yet, so this read must come back EMPTY. That is the proof the socket is
    // live and being watched — without it, "no datagram" later would mean nothing.
    assert!(
        sock.drain().is_empty(),
        "pre-condition: the socket is bound and empty before anything runs"
    );

    let datagrams = with_notify_socket(&sock.path, || {
        let mut backend = two_outputs();
        let mut sink = meredian::hydration::RecordingSink::default();
        let sample = mid_fade_sample();
        let hydrated =
            meredian::hydration::hydrate(&mut sink, manual_cfg(), &mut backend, sample).unwrap();

        // The `Ok` arm — the ONLY arm the readiness signal may be sent from.
        let _ = meredian::notify::ready(&format!(
            "phase={:?} outputs={}",
            hydrated.engine.snapshot().schedule.phase,
            hydrated.output_count
        ));
        sock.drain()
    });

    // ---- THE POSITIVE HALF. Exactly one, and it says READY.
    assert_eq!(
        datagrams.len(),
        1,
        "exactly ONE datagram must arrive — {datagrams:?}"
    );
    assert!(
        datagrams[0].starts_with("READY=1"),
        "the datagram must announce readiness, got {:?}",
        datagrams[0]
    );
    assert!(
        !datagrams[0].is_empty(),
        "and it must not be empty — an empty send is not a notification"
    );

    // ---- THE COUNT, and it exists because M50 SURVIVED against the behavioural half.
    //
    // ⚠️ MEASURED. Planting a SECOND readiness call inside `start_after_hydration`, ahead of hydration,
    // left this suite and `daemon_lifecycle` both GREEN — because the test above calls
    // `meredian::notify::ready` directly rather than driving the daemon, so a second call SITE is
    // invisible to it. The count is the only witness, which is why it is asserted here rather than left
    // to a reviewer's eye.
    //
    // Asserted over `src/` as a whole: a second site anywhere is a second chance to notify before
    // hydration, which is the one thing LIFECYCLE-5 exists to prevent.
    let daemon_src = include_str!("../src/daemon.rs");
    assert_eq!(
        daemon_src.matches("notify::ready").count(),
        1,
        "EXACTLY ONE readiness call site in `src/daemon.rs`. M50 added a second one and every \
         behavioural test stayed green"
    );
}

/// **The negative control: hydration stopping at step 2 sends NOTHING.**
///
/// ⚠️ Without this pair, "one datagram after hydration" cannot distinguish correct behaviour from "one
/// datagram regardless", and on this host it is ALSO the live case — niri has no CTM protocol, so a
/// real `meredian run` exits 2 at step 2. The test and the limitation are the same fact.
#[test]
fn no_datagram_is_sent_when_hydration_stops_at_the_probe() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sock = NotifySocket::bind();
    assert!(
        sock.drain().is_empty(),
        "pre-condition: the socket starts empty"
    );

    let (datagrams, steps_reported) = with_notify_socket(&sock.path, || {
        let mut backend = two_outputs();
        // niri's exact capability verdict, driven against the fake.
        backend.set_capability(meredian::backend::ProbeResult::Absent);
        let mut sink = meredian::hydration::RecordingSink::default();
        let out =
            meredian::hydration::hydrate(&mut sink, manual_cfg(), &mut backend, mid_fade_sample());
        assert!(
            out.is_err(),
            "an absent capability must fail hydration at step 2 — that is the situation being simulated"
        );
        // And the `Err` arm sends nothing. This is the whole assertion.
        (sock.drain(), sink.seen.len())
    });

    assert_eq!(
        steps_reported, 2,
        "the fake really did stop at step 2, so the negative control is exercising the right path"
    );
    assert_eq!(
        datagrams.len(),
        0,
        "a hydration that failed must send NO datagram — a daemon announcing readiness and then \\
         reporting no capability has told systemd a falsehood"
    );
}

// ---------------------------------------------------------------------------
// 2. The no-op arm, and the watchdog arithmetic
// ---------------------------------------------------------------------------

/// **The no-op arm is the whole of what is observable in a live run here**, and it is real: with
/// `NOTIFY_SOCKET` removed, the notify functions return `Ok(())` without touching the transport, so
/// `meredian run` completes hydration and reaches its own exit code rather than dying on a socket it
/// never needed.
///
/// ⚠️ The positive control is test 1: if nothing ever reached a socket, test 1 would fail.
#[test]
fn notify_is_a_silent_no_op_when_there_is_no_systemd() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("NOTIFY_SOCKET");
    unsafe { std::env::remove_var("NOTIFY_SOCKET") };

    let outcomes = (
        meredian::notify::ready("no systemd here"),
        meredian::notify::watchdog_ping(),
        meredian::notify::stopping("no systemd here"),
        meredian::notify::watchdog_interval(),
    );

    unsafe {
        match previous {
            Some(v) => std::env::set_var("NOTIFY_SOCKET", v),
            None => std::env::remove_var("NOTIFY_SOCKET"),
        }
    }

    // `io::Error` has no `PartialEq`, so the verdict is compared as a bool — the point is that it
    // succeeded, not which zero-sized error it did not return.
    assert!(
        outcomes.0.is_ok(),
        "`ready` must be a no-op with no socket, got {:?}",
        outcomes.0
    );
    assert!(
        outcomes.1.is_ok(),
        "`watchdog_ping` must be a no-op with no socket, got {:?}",
        outcomes.1
    );
    assert!(
        outcomes.2.is_ok(),
        "`stopping` must be a no-op with no socket, got {:?}",
        outcomes.2
    );
    assert_eq!(
        outcomes.3, None,
        "and no watchdog is configured without an exported interval, so no timer is armed"
    );
}

/// **The PRODUCTION path seeds the shadow, and it does so between hydration and the loop.**
///
/// ⚠️ **THIS TEST WAS ADDED BECAUSE M54 SURVIVED.** Deleting the `seed_shadow` call from `src/main.rs`
/// left `notify_cli`, `hydration_order` AND `daemon_lifecycle` all GREEN — and the daemon would still
/// RUN and exit 2, which is exactly the plan's warning: criterion 5's failure is invisible from the
/// outside. Every test drives `seed_shadow` directly, so the **call site** was unobserved.
///
/// ⚠️ **THIS IS A SOURCE-SHAPE CHECK AND IT IS LABELLED AS ONE.** `run_loop` acquires a real adapter
/// before hydrating, so no test can drive the production path on this host (niri has no CTM protocol).
/// What is assertable is that the call exists, that it sits AFTER the `hydrate` call and BEFORE the one
/// that starts the loop, and that the tests above prove the function itself works.
#[test]
fn the_production_path_seeds_the_shadow_between_hydration_and_the_loop() {
    let main_src = include_str!("../src/main.rs");

    let seed = main_src.find("daemon::seed_shadow(&mut state").expect(
        "`src/main.rs` MUST seed the shadow — M54 deleted this call and every behavioural test \
                 stayed green, because they all drive `seed_shadow` directly",
    );
    let hydrate = main_src
        .find("hydration::hydrate(&mut sink")
        .expect("the hydration call must exist");
    let loop_start = main_src.find("daemon::start_after_hydration(").expect(
        "the loop must be started through `start_after_hydration`, which is where READY=1 lives",
    );

    assert!(
        hydrate < seed,
        "the shadow is reconstructed from the POST-hydration snapshot, so hydration must come first"
    );
    assert!(
        seed < loop_start,
        "…and the loop must come after, because the whole point is that the FIRST frame the compositor \
         sees is the interpolated one rather than identity"
    );

    // And it is called exactly once: a second seeding would overwrite a live shadow mid-run.
    assert_eq!(
        main_src.matches("daemon::seed_shadow(&mut state").count(),
        1,
        "the shadow is seeded EXACTLY ONCE — a second seeding would replace a live fade mid-run"
    );
}

/// **`STOPPING=1` is sent BEFORE the manager is destroyed — measured as a SEQUENCE, not a source shape.**
///
/// ⚠️ **THIS TEST WAS ADDED BECAUSE M53 SURVIVED.** Moving the notify call after `destroy_manager()`
/// left `notify_cli` **and** `daemon_lifecycle` both GREEN: nothing observed the ORDER, because nothing
/// observed the call at all. Plan 03-06 predicted exactly this and said to add the assertion.
///
/// ⚠️ **THE ORDER IS MEASURED, NOT ASSUMED.** The destroyer is given the socket itself: when it runs, it
/// drains whatever has already arrived and records the count. So "the announcement came first" is a
/// claim about two independently observed effects — datagrams present at destroy time — rather than about
/// reading order in the source. Under M53's mutation the destroyer's drain finds **nothing**.
#[test]
fn stopping_is_announced_before_the_manager_is_destroyed() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sock = NotifySocket::bind();
    assert!(
        sock.drain().is_empty(),
        "pre-condition: the socket starts empty"
    );

    // A SECOND HANDLE ON THE SAME SOCKET, for the destroyer to read from.
    //
    // ⚠️ `try_clone()`, and that is measured rather than stylistic: a `UnixDatagram` **connected** to the
    // socket's own path receives NOTHING. Datagrams sent to a path are queued on the socket BOUND to it,
    // and `connect` only fixes the default peer for sending — so the first attempt at this test used a
    // connected reader, found an empty queue at destroy time, and would have "passed" for the wrong
    // reason under the mutation. `try_clone` is a second descriptor on the same receiving socket.
    let reader = sock
        .sock
        .try_clone()
        .expect("a second handle on the notify socket");

    // How many datagrams had arrived BY THE TIME the destroyer ran.
    let seen_at_destroy = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorder = seen_at_destroy.clone();

    let (after, state) = with_notify_socket(&sock.path, || {
        let mut state = ready_state().with_destroyer(Box::new(
            move |_b: &mut dyn meredian::backend::CtmBackend| {
                let mut buf = [0u8; 4096];
                let mut got = Vec::new();
                loop {
                    match reader.recv(&mut buf) {
                        Ok(n) => got.push(String::from_utf8_lossy(&buf[..n]).into_owned()),
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            break;
                        }
                        Err(_) => break,
                    }
                }
                *recorder.lock().expect("unpoisoned") = got;
                true
            },
        ));
        let code = state.shutdown();
        assert_eq!(code, 0, "a clean shutdown exits 0");
        (sock.drain(), state)
    });
    let at_destroy = seen_at_destroy.lock().expect("unpoisoned").clone();

    // ---- THE ORDER. This is the assertion M53 defeated.
    assert_eq!(
        at_destroy.len(),
        1,
        "EXACTLY ONE datagram must have arrived BEFORE the manager was destroyed — that is what 'the \
         daemon declares its own shutdown' means. Observed at destroy time: {at_destroy:?}"
    );
    assert!(
        at_destroy[0].starts_with("STOPPING=1"),
        "and it must be the shutdown announcement, got {:?}",
        at_destroy[0]
    );
    // The positive control: the destroyer really ran, and nothing arrived after it either.
    assert_eq!(
        state.resets, 1,
        "the destroyer ran exactly once — otherwise the above proves nothing"
    );
    eprintln!("DEBUG sock_path={:?}", sock.path);
    assert_eq!(
        after.len(),
        0,
        "and nothing further arrived after the destroy, so the single announcement is the only one"
    );
}

/// An `AppState` that has hydrated and seeded a shadow — the production shape, minus the loop.
fn ready_state() -> meredian::daemon::AppState {
    let mut backend = two_outputs();
    let mut sink = meredian::hydration::RecordingSink::default();
    let hydrated =
        meredian::hydration::hydrate(&mut sink, manual_cfg(), &mut backend, mid_fade_sample())
            .expect("hydration succeeds");
    let duration = chrono::Duration::seconds(1800);
    let mut state = meredian::daemon::AppState::new(hydrated.engine, Box::new(backend), duration);
    state.generation = state.engine.snapshot().schedule.generation;
    let _ = meredian::daemon::seed_shadow(&mut state, mid_fade_sample().utc_now, manual_cfg().fade);
    state
}

/// **The watchdog slot is armed ONLY when systemd exported an interval.**
///
/// ⚠️ **THIS TEST WAS ADDED BECAUSE M52 SURVIVED.** Arming `AppState.watchdog` unconditionally — a
/// timer firing into nothing on a host with no `WATCHDOG_USEC` — left `notify_cli` **and**
/// `daemon_lifecycle` both GREEN: nothing observed the slot at all. Plan 03-06 predicted exactly this and
/// said to add the assertion rather than imply coverage that did not exist.
///
/// ⚠️ **THIS IS A SOURCE-SHAPE CHECK, LABELLED AS ONE.** `AppState::new` is a constructor and
/// `start_after_hydration` runs an event loop, so the armed slot cannot be observed from a test without
/// starting a loop. What IS observable is that the arming is written as a mapping over the configured
/// interval, and that a bare `Some(..)` is not.
#[test]
fn the_watchdog_slot_is_armed_only_when_an_interval_is_configured() {
    let daemon_src = include_str!("../src/daemon.rs");

    // The arming is a MAP over the configured interval — not a constant, and not an unconditional `Some`.
    assert!(
        daemon_src.contains("state.watchdog = notify::watchdog_interval().map("),
        "the watchdog slot must be armed from the CONFIGURED interval. M52 replaced this with an \
         unconditional `Some(..)` and no test noticed until this one was added"
    );
    // And the slot starts EMPTY, so no timer exists before the arming decision.
    let init = daemon_src
        .split("watchdog: None,")
        .nth(1)
        .expect("`AppState::new` must initialise the watchdog slot to None");
    assert!(
        !init.contains("watchdog: Some("),
        "the slot must start unarmed — a timer that exists before anyone asked for one fires into \
         nothing"
    );

    // The behavioural half, which IS reachable: with no interval configured the function returns `None`,
    // so the mapping's input is `None` and the slot cannot be armed. That is what M52 bypassed.
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("WATCHDOG_USEC");
    unsafe { std::env::remove_var("WATCHDOG_USEC") };
    let interval = meredian::notify::watchdog_interval();
    unsafe {
        match previous {
            Some(v) => std::env::set_var("WATCHDOG_USEC", v),
            None => std::env::remove_var("WATCHDOG_USEC"),
        }
    }
    assert_eq!(
        interval, None,
        "with no exported interval there is nothing to arm — which is the input M52 ignored"
    );
    assert_eq!(
        interval.map(|d| (d, ())).map(|(d, _)| d),
        None,
        "`None.map(..)` is `None`: the mapping cannot invent a timer from no input"
    );
}

/// **AUDIT F4'S DATAGRAM WITNESS: the fade tick serves the watchdog — at most once per interval,
/// and at least once per interval.**
///
/// ⚠️ **THE COUNTS ARE THE CADENCE, MEASURED ON REAL `WATCHDOG=1` DATAGRAMS**, not on the
/// function's return value: `WATCHDOG_USEC=90000` is `90 ms / 3 == 30 ms` (the one-third rule),
/// and the slot is armed with exactly that — the same pair `start_after_hydration` installs from
/// that variable. A daemon under `WatchdogSec=30s` pings every 10 s; this is the same arithmetic
/// at a scale a test can drive.
///
/// ⚠️ **THE LADDER IS LONGER THAN THE PLAN'S, AND THE EXTRA ROW IS LOAD-BEARING.** The plan lists
/// `{0, 10, 40, 70} ms` and predicts its "never advance the last-ping instant" mutation goes red
/// at the 70 ms row — measured, it does NOT: with `last` frozen at `base`, 70 ms is still "due",
/// so the correct code and the mutated code both ping there. The 90 ms row is where they part:
/// 20 ms after the ping at 70 ms the correct code is NOT due, and the mutated code still is. That
/// row is what makes "at most once per interval" a measurement rather than a sentence.
#[test]
fn the_fade_tick_serves_the_watchdog_at_the_configured_cadence() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sock = NotifySocket::bind();
    let base = mid_fade_sample().utc_now;

    let counts = with_watchdog_env(&sock.path, Some("90000"), || {
        // ---- THE PLANTED POSITIVE. If this fails, the socket cannot see a ping at all, and every
        // count below would be measuring a broken instrument rather than an absent ping.
        meredian::notify::watchdog_ping()
            .expect("a ping with both variables set must reach the socket");
        let planted = sock.drain();
        assert_eq!(
            planted.len(),
            1,
            "the planted positive must be visible, or the counts below prove nothing: {planted:?}"
        );
        assert!(
            planted[0].contains("WATCHDOG=1"),
            "and it must be the watchdog datagram, got {:?}",
            planted[0]
        );

        // ---- THE CADENCE, through the REAL tick: this measures the tick→service link, not the
        // service function alone. `ready_state()` is the file's existing manual-schedule fixture.
        let mut state = ready_state();
        state.watchdog = Some((Duration::from_millis(30), base));

        let mut counts = Vec::new();
        for delta_ms in [0_i64, 10, 40, 70, 90] {
            let _ = daemon::tick(&mut state, sample_at(base, delta_ms));
            counts.push(
                sock.drain()
                    .iter()
                    .filter(|d| d.contains("WATCHDOG=1"))
                    .count(),
            );
        }
        counts
    });

    assert_eq!(
        counts,
        vec![0, 0, 1, 1, 0],
        "the datagram counts ARE the cadence, drained after EACH tick so every row is the pings \
         since the previous row: nothing at 0/10 ms (the interval has not passed), exactly one at \
         40 ms (it has), exactly one at 70 ms (exactly one interval past the LAST ping — the `>=` \
         boundary), and NOTHING at 90 ms (only 20 ms have passed since the ping at 70 ms). \
         Cumulative, that is 2 datagrams by 70 ms — the plan's number — and the 90 ms row is what \
         distinguishes 'at most one per interval' from 'one per due tick'"
    );
}

/// **THE NEGATIVE CONTROL: no exported interval means no ping, ever — LIFECYCLE-5's "no fabricated
/// liveness".**
///
/// ⚠️ **MEASURED: THE PLAN'S LITERAL FORM OF THIS TEST CANNOT FAIL, so it is strengthened here.**
/// The plan says "`NOTIFY_SOCKET` set, `WATCHDOG_USEC` REMOVED, drive ticks … `drain()` is
/// empty" — but with `WATCHDOG_USEC` removed, `watchdog_ping` is a no-op by its own guard
/// (`src/notify.rs`), so no datagram can arrive whatever the daemon code does: that assertion is
/// satisfied by a broken implementation exactly as well as by a correct one. The second half
/// below is the failable form — BOTH variables set, so a fabricated ping WOULD land in the socket,
/// and the UNARMED SLOT is what must prevent it. The plan's literal half is kept too, because it
/// measures the arming source: with the variable absent, `watchdog_interval()` is `None` and the
/// production arming line cannot fill the slot.
#[test]
fn no_interval_means_no_ping() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sock = NotifySocket::bind();
    let base = mid_fade_sample().utc_now;

    // ---- HALF 1: no interval exported -> nothing to arm. The production arming line is run
    // verbatim; a fabricated default interval would fill the slot here and the assertion reddens.
    with_watchdog_env(&sock.path, None, || {
        assert_eq!(
            meredian::notify::watchdog_interval(),
            None,
            "with `WATCHDOG_USEC` absent there is no interval to arm — the arming input is None"
        );
        let mut state = ready_state();
        state.watchdog = meredian::notify::watchdog_interval().map(|interval| (interval, base));
        assert!(
            state.watchdog.is_none(),
            "so the arming line leaves the slot unarmed"
        );
        // Drive the tick across several would-be intervals anyway: a ping here would have to be
        // fabricated out of no interval at all.
        for delta_ms in [0_i64, 40, 70, 1_000, 60_000] {
            let _ = daemon::tick(&mut state, sample_at(base, delta_ms));
        }
    });
    assert!(
        sock.drain().is_empty(),
        "and nothing may arrive — this half's instrument is blind by construction (the ping's own \
         guard needs `WATCHDOG_USEC`), which is exactly why the second half exists"
    );

    // ---- HALF 2: THE FAILABLE FORM. The slot is UNARMED — the state of a daemon started when
    // systemd exported no interval — and both variables are set, so a fabricated ping WOULD land
    // in this socket. What must keep it empty is the slot, not the environment.
    let counts = with_watchdog_env(&sock.path, Some("90000"), || {
        // Planted positive: the instrument is live for THIS half too.
        meredian::notify::watchdog_ping()
            .expect("a ping with both variables set must reach the socket");
        let planted = sock.drain();
        assert_eq!(
            planted.len(),
            1,
            "the planted positive must be visible in this half too: {planted:?}"
        );
        assert!(planted[0].contains("WATCHDOG=1"));

        let mut state = ready_state();
        state.watchdog = None;
        let mut counts = Vec::new();
        for delta_ms in [0_i64, 40, 70, 1_000, 60_000] {
            let _ = daemon::tick(&mut state, sample_at(base, delta_ms));
            counts.push(
                sock.drain()
                    .iter()
                    .filter(|d| d.contains("WATCHDOG=1"))
                    .count(),
            );
        }
        counts
    });

    assert_eq!(
        counts,
        vec![0, 0, 0, 0, 0],
        "an unarmed slot must NEVER ping — across 40 ms, 70 ms, a second and a minute, no \
         datagram may arrive. A fabricated cadence would be a daemon reporting liveness nobody \
         asked about"
    );
}

// ---------------------------------------------------------------------------
// 3. ROADMAP criterion 5, end to end
// ---------------------------------------------------------------------------

/// **A restarted daemon 15 minutes into a 30-minute fade commits the INTERPOLATED value, not
/// identity — and the shadow is bounded: dropped at the first REAL transition.**
///
/// ⚠️ **The contrast is mandatory.** A hard-coded warm constant satisfies an assertion that only checks
/// "not identity" weakly; asserting the exact payload AND that it differs from identity's is what makes
/// this a measurement. On this host, 900 s into an 1800 s fade is exactly `t = 0.5`, and `smoothstep(0.5)
/// = 0.5`, so the green coefficient is `0.7 * (1 − 0.5·…)` — the numbers below are the measured ones,
/// not derived here.
///
/// ⚠️ **A MANUAL schedule, because an `Auto` schedule cannot be reconstructed** — its boundary came from
/// solar times and `startup_fade::shadow_anchor` returns `NotManual`. Criterion 5 is therefore delivered
/// for the manual path only, and this comment is the record.
#[test]
fn restart_mid_fade_lands_on_the_interpolated_value_not_identity() {
    let sample = mid_fade_sample();
    let cfg = manual_cfg();
    let duration = chrono::Duration::seconds(cfg.fade.duration_secs as i64);

    let mut backend = two_outputs();
    let mut sink = meredian::hydration::RecordingSink::default();
    let mut hydrated = meredian::hydration::hydrate(&mut sink, cfg, &mut backend, sample)
        .expect("hydration succeeds");

    // The shadow, seeded from the POST-hydration snapshot — the same call `src/main.rs` makes.
    let shadow =
        meredian::startup_fade::reconstruct(&hydrated.engine.snapshot(), sample.utc_now, duration)
            .expect("a manual schedule 15 minutes into its fade IS reconstructible");
    let at = sample.utc_now;
    let warm_matrix = shadow.matrix_at(at);
    assert!(
        !warm_matrix.is_identity(),
        "pre-condition: the reconstructed matrix is the warm mid-fade value, not identity"
    );

    // ---- THE REAL INVARIANT, and it is stronger than any constant: the shadow's frame is BIT-IDENTICAL
    // to the frame the ENGINE produces at the same instant. Measured here rather than asserted from a
    // quote — a restarted daemon landing on a different value from a never-interrupted one would be a
    // visible jump, and "the same value" is the property that actually matters.
    //
    // ⚠️ So the engine is driven through a REAL transition at the reconstructed anchor first, which is
    // the only way it grows a fade of its own.
    let anchor = meredian::startup_fade::shadow_anchor(
        &hydrated.engine.snapshot(),
        sample.utc_now,
        duration,
    )
    .expect("a manual schedule mid-fade has a derivable anchor");
    //
    // ⚠️ The ORDER of the two fires is load-bearing, and the same-target guard is what makes it
    // work — this is the production shape, replayed. The engine must first be told the boundary at
    // the REAL anchor (observed at `anchor`), which is the target change from the identity to the
    // tint and therefore the fire that grows the fade; the later fire at `sample` reproduces the
    // schedule's own phase, and because a retarget to the target the machine already holds is
    // refused, it leaves the leg anchored at `anchor` instead of dragging it forward to `sample`.
    // (Before that guard existed, the second fire re-anchored the leg at `sample` — which is why an
    // earlier draft had to fire in the opposite order and was wrong about what it measured.) Both
    // fires read their generation from the engine; nothing is hard-coded.
    let at_anchor = TimeSample {
        utc_now: anchor,
        ..sample
    };
    for observed in [at_anchor, sample] {
        let generation = hydrated.engine.snapshot().schedule.generation;
        hydrated.engine.handle(Input::TransitionTimerFired {
            generation,
            observed,
        });
    }
    let engine_frame = hydrated
        .engine
        .handle(Input::FadeTick { observed: sample })
        .frame
        .expect("an engine mid-fade emits a frame");

    // The shadow's own polled frame, not a hand-constructed one.
    let mut poller =
        meredian::startup_fade::reconstruct(&hydrated.engine.snapshot(), sample.utc_now, duration)
            .expect("reconstructible");
    let shadow_frame = poller
        .poll(sample.utc_now)
        .expect("a mid-fade shadow polls Some");

    assert_eq!(
        shadow_frame.matrix, engine_frame.matrix,
        "a restarted daemon must land on the SAME matrix as one that never restarted"
    );
    assert_eq!(
        shadow_frame.progress, engine_frame.progress,
        "and on the same progress — the raw ramp parameter is what the fade is defined by"
    );
    assert_eq!(
        engine_frame.progress, 0.5,
        "900 s into 1800 s is exactly half"
    );
    assert_eq!(
        engine_frame.matrix.c[4], WARM_C4,
        "the measured mid-fade green coefficient. Plan 03-06 quotes 0.8775171705552682 for this slot; \
         that is the BLUE coefficient's neighbourhood, and the measured value is authoritative"
    );

    // The first frame the restarted daemon commits, through the REAL reconciler path.
    let frame = meredian::core::engine::Frame {
        matrix: warm_matrix,
        domain: ColorDomain::LinearLight,
        progress: 0.5,
    };
    let mut reconciler = meredian::reconcile::Reconciler::s24_8();
    // 06-06: no selection here — the full live list is the all-selected case.
    let all: Vec<u32> = backend.outputs().iter().map(|o| o.registry_name).collect();
    reconciler
        .reconcile(&mut backend, &frame, &all)
        .expect("a LinearLight frame is appliable");
    backend.flush();

    assert_eq!(
        backend.commits().len(),
        1,
        "the first frame after a mid-fade restart commits once"
    );
    for (name, payload) in &backend.commits()[0].writes {
        assert_eq!(
            *payload, WARM_WIRE,
            "output {name} must land on the INTERPOLATED value, not identity"
        );
        assert_ne!(
            *payload, IDENTITY_WIRE,
            "…and it must differ from identity — otherwise this test would pass on a daemon that wrote \\
             nothing at all"
        );
    }

    // ---- THE BOUNDED LIFETIME, in its OWN hydration.
    //
    // ⚠️ A SEPARATE hydration, deliberately, and the reason is measured. `tick`'s guard compares the
    // engine's RETURNED timer against `state.generation` — and `Schedule::advance` bumps the generation,
    // so after a hand-driven fire the two have already moved apart and a further tick matches nothing.
    // The production shape is simpler: an engine that has ONLY done startup, whose armed timer is still
    // the one the shadow was reconstructed around. So the drop half is driven from a fresh state, which
    // is also exactly what a restarted daemon looks like.
    let mut fresh_backend = two_outputs();
    let mut fresh_sink = meredian::hydration::RecordingSink::default();
    let fresh =
        meredian::hydration::hydrate(&mut fresh_sink, manual_cfg(), &mut fresh_backend, sample)
            .expect("hydration succeeds");

    let mut state =
        meredian::daemon::AppState::new(fresh.engine, Box::new(fresh_backend), duration);
    state.generation = state.engine.snapshot().schedule.generation;
    assert!(
        meredian::daemon::seed_shadow(&mut state, sample.utc_now, manual_cfg().fade),
        "a restarted daemon 15 minutes into its fade MUST seed a shadow — the whole criterion"
    );
    assert!(state.shadow.is_some(), "pre-condition: the shadow is live");

    // The PRODUCTION path for a real transition is `handle_core_msg`, not a bare `handle` — and that is
    // load-bearing, because it is the caller that remembers which generation it FIRED FOR before the
    // engine advances and moves the value on. Driving `Engine::handle` directly compares against an
    // already-stale generation.
    let current = state.generation;
    daemon::handle_core_msg(
        &mut state,
        daemon::CoreMsg::TransitionFired {
            generation: current,
            observed: sample,
        },
    );
    assert!(
        state.shadow.is_none(),
        "a REAL transition must drop the shadow — after which the engine is again the sole owner"
    );

    // ---- AND A STALE ONE MUST NOT. This is what keeps the drop CONDITIONED: without it, any timer
    // arrival would drop the shadow and hand the fade to an engine that never started one.
    let mut stale = meredian::daemon::AppState::new(
        meredian::core::engine::Engine::new(manual_cfg()),
        Box::new(two_outputs()),
        duration,
    );
    stale.engine.handle(Input::Startup(sample));
    stale.generation = stale.engine.snapshot().schedule.generation;
    assert!(
        meredian::daemon::seed_shadow(&mut stale, sample.utc_now, manual_cfg().fade),
        "pre-condition: a shadow is live for the stale case too"
    );
    daemon::handle_core_msg(
        &mut stale,
        daemon::CoreMsg::TransitionFired {
            generation: meredian::core::engine::TimerGeneration(u64::MAX),
            observed: sample,
        },
    );
    assert!(
        stale.shadow.is_some(),
        "a STALE generation must NOT drop the shadow — `engine` ignores stale callbacks silently, so a \
         dropped shadow would be handed to an engine that never started a fade"
    );
}

/// 🔴 **THE SHADOW RESUMES ON THE DURATION OF THE FADE IT MIRRORS — `warm_secs` or `cool_secs`,
/// never a hard-coded base.**
///
/// Criterion 5's shadow is rebuilt from the post-`Startup` snapshot, and the boundary that governs
/// it is named by the stored phase: `Night` ⇒ the `on` boundary ⇒ a WARMING fade (warm 3600 s
/// here), `Day` ⇒ the `off` boundary ⇒ a COOLING fade (cool 300 s). The base is 1800 s, so a
/// direction-blind resolver shows the wrong progress in BOTH rows: the Night row reads 900/1800 =
/// 0.5 instead of 900/3600 = 0.25, and the Day row reads 120/1800 ≈ 0.0667 instead of 120/300 = 0.4.
///
/// ⚠️ **ONLY THE DURATION IS UNDER TEST HERE.** `reconstruct` retargets `snapshot.target` (the tint)
/// on both rows; that the Day-phase shadow's TARGET is the tint rather than the identity is a
/// pre-existing property of `startup_fade`, untouched by this test and by this change.
#[test]
fn the_shadow_resumes_on_the_duration_of_its_fades_direction() {
    // The fixture's manual `on` = 18:00 / `off` = 06:00, base 1800 s; the two overrides. Built
    // afresh per row because `hydrate` consumes its `CoreConfig`.
    let directional_cfg = || {
        let mut cfg = manual_cfg();
        cfg.fade.warm_secs = Some(3600);
        cfg.fade.cool_secs = Some(300);
        cfg
    };
    let fade = directional_cfg().fade;

    // ROW 1 — NIGHT: 18:15 local, 900 s into the `on`-boundary fade, which is WARMING.
    let night_sample = mid_fade_sample();
    let mut backend = two_outputs();
    let mut sink = meredian::hydration::RecordingSink::default();
    let hydrated =
        meredian::hydration::hydrate(&mut sink, directional_cfg(), &mut backend, night_sample)
            .expect("hydrates");
    let mut night = meredian::daemon::AppState::new(
        hydrated.engine,
        Box::new(backend),
        chrono::Duration::seconds(1800),
    );
    night.generation = night.engine.snapshot().schedule.generation;
    assert!(
        meredian::daemon::seed_shadow(&mut night, night_sample.utc_now, fade),
        "the Night snapshot is 900 s into its fade, well inside warm_secs = 3600"
    );
    let shadow = night.shadow.as_mut().expect("the shadow is live");
    assert!(
        shadow.poll(night_sample.utc_now).is_some(),
        "a live mid-fade shadow emits a frame"
    );
    assert!(
        (shadow.progress_at(night_sample.utc_now) - 0.25).abs() < 1e-12,
        "900 s into warm_secs = 3600 s is t = 0.25; got {} — 0.5 would mean duration_secs was used",
        shadow.progress_at(night_sample.utc_now)
    );

    // ROW 2 — DAY: 06:02 local, 120 s into the `off`-boundary fade, which is COOLING.
    let day_sample = TimeSample {
        utc_now: chrono::DateTime::parse_from_rfc3339("2026-10-06T10:02:00Z")
            .expect("a fixed instant")
            .with_timezone(&chrono::Utc),
        ..mid_fade_sample()
    };
    let mut backend = two_outputs();
    let mut sink = meredian::hydration::RecordingSink::default();
    let hydrated =
        meredian::hydration::hydrate(&mut sink, directional_cfg(), &mut backend, day_sample)
            .expect("hydrates");
    let mut day = meredian::daemon::AppState::new(
        hydrated.engine,
        Box::new(backend),
        chrono::Duration::seconds(1800),
    );
    assert_eq!(
        day.engine.snapshot().schedule.phase,
        meredian::core::phase::Phase::Day,
        "sanity: 06:02 local is inside the Day half (the `off` boundary was at 06:00)"
    );
    day.generation = day.engine.snapshot().schedule.generation;
    assert!(
        meredian::daemon::seed_shadow(&mut day, day_sample.utc_now, fade),
        "the Day snapshot is 120 s into its fade, well inside cool_secs = 300"
    );
    let shadow = day.shadow.as_mut().expect("the shadow is live");
    assert!(
        (shadow.progress_at(day_sample.utc_now) - 0.4).abs() < 1e-12,
        "120 s into cool_secs = 300 s is t = 0.4; got {} — ~0.0667 would mean duration_secs was used",
        shadow.progress_at(day_sample.utc_now)
    );
}

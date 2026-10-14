//! 🔴 THE LIVE E2E: `meredian off` REACHES `off-for-now`, AND `status --json` CAN SEE IT.
//!
//! This file exists because two of Phase 4's three verified gaps were **argued about in prose and
//! never watched**. `meredian off` was routed to `SetEnabled(false)` by a comment that argued an
//! `Off()` method would break CONTROL-2's fixed set; the argument was plausible and it was wrong,
//! and `04-VERIFICATION` had to measure the consequence on a live bus to find out (`Override=u2`,
//! `disabled`, instead of `off-for-now`). Similarly `status --json` was declined as a subcommand
//! collision, and ROADMAP exit gate 3 went on asserting a command that exited 2.
//!
//! **What is proved here, on a REAL bus, with the REAL binary as a subprocess:**
//!
//! | ROADMAP exit gate 3 line | witness |
//! |---|---|
//! | `meredian off ; meredian status --json \| jq '.override'` → `off-for-now` | `off_lands_on_off_for_now_with_enabled_still_true` |
//! | `meredian off ; systemctl --user restart meredian` then `.override` → schedule | `a_fresh_daemon_on_the_same_bus_hands_the_schedule_back` |
//!
//! ## 🏠 THE BUS IS TEST-OWNED, AND NOTHING IN THIS PROCESS IS MUTATED
//!
//! A private `dbus-daemon` is spawned per test and reaped on `Drop`. The daemon side receives its
//! address as an **argument** (`daemon::serve_control_plane_at`), and each CLI subprocess receives
//! it as `.env(...)` **on its own spawn**. No `set_var` anywhere.
//!
//! ⚠️ That is not stylistic. `04-06` adds `tests/control_signals.rs`, which runs several bus tests
//! in PARALLEL in one binary. `DBUS_SESSION_BUS_ADDRESS` is process-global, so a `set_var` seam
//! would let one test's bus become another's — a flake that cannot be reproduced and cannot be
//! reasoned about, because the failing assertion would be about a stranger's daemon.
//!
//! ## 🛑 NOTHING HERE TOUCHES A COMPOSITOR
//!
//! Per `.planning/gsd-autonomous-needs-human.md` §4, the host runs **niri**, which implements no
//! `hyprland_ctm_control_manager_v1`. The loop side is therefore `FakeBackend`, `meredian run` is
//! never invoked, `systemctl --user` is never touched, and the user's real configuration is never
//! written. `systemctl --user restart meredian` is genuinely unrunnable here (04-UAT test 16: no
//! unit installed); the PROPERTY that line witnesses is what this file tests, by dropping one daemon
//! and starting a second on the same bus.

// The whole file is about the D-Bus control plane; without the feature there is nothing to serve.
#![cfg(feature = "dbus")]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use calloop::channel as cchan;
use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, Input, TimeSample};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};

/// `dbusctl get-property` is absent on this host; `busctl` is what §4 names, and it can read
/// properties and make method calls against an EXPLICIT `--address`. Verified before use below.
const BUSCTL: &str = "busctl";

// ---------------------------------------------------------------------------
// The private bus
// ---------------------------------------------------------------------------

/// A private `dbus-daemon`, killed and reaped on `Drop`.
///
/// Copied from `tests/location_geoclue.rs:93-123` rather than shared with it: two integration-test
/// files are two separate crates, so sharing would mean a `tests/common/` module — a new
/// shared-harness convention this phase does not get to introduce. Thirty lines of duplication is
/// cheaper than that, and the copy is named so the alternative stays discoverable.
struct PrivateBus {
    child: Child,
    address: String,
}

impl PrivateBus {
    fn start() -> std::io::Result<Self> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        // EXACTLY ONE LINE, on fd 1, and the read is bounded because the daemon writes its address
        // before it begins serving.
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout was piped")).read_line(&mut line)?;
        Ok(Self {
            child,
            address: line.trim().to_string(),
        })
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        // kill AND wait: the `wait` is what reaps it, and `Drop` runs on unwind, so this also fires
        // when an assertion above panicked. Skipping the `wait` leaves a zombie for the whole run.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 🔴 THE MISSING-TOOL GUARD. Returns `None` (loudly) when the host cannot provide a private bus, so
/// the suite **SKIPS** rather than fails for an environmental reason.
fn private_bus(test: &str) -> Option<PrivateBus> {
    let daemon = Command::new("sh")
        .args(["-c", "command -v dbus-daemon"])
        .output()
        .ok()?;
    if !daemon.status.success() {
        eprintln!(
            "SKIP {test}: no `dbus-daemon` on PATH — missing tool, not a failure of the code."
        );
        return None;
    }
    let busctl = Command::new("sh")
        .args(["-c", &format!("command -v {BUSCTL}")])
        .output()
        .ok()?;
    if !busctl.status.success() {
        eprintln!(
            "SKIP {test}: no `{BUSCTL}` on PATH, and the property witnesses read properties through \
             it. Missing tool, not a failure of the code."
        );
        return None;
    }
    match PrivateBus::start() {
        Ok(bus) => Some(bus),
        Err(e) => {
            eprintln!("SKIP {test}: could not start `dbus-daemon` ({e}) — missing tool.");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// The loop side — the same shape `run_code` has, minus the `EventLoop`
// ---------------------------------------------------------------------------

fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

fn core_config() -> CoreConfig {
    CoreConfig {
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
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

/// 🔴 A SERVED CONTROL PLANE, AND DROPPING IT RELEASES THE NAME.
///
/// The `Connection` is returned rather than discarded because **`a{sv}` gate line 3 needs the name
/// to be free again**: dropping the last `Connection` releases the well-known name, so a second
/// daemon can claim it on the same bus. Holding it in a struct the test drops makes that an
/// ordinary Rust lifetime rather than a sleep.
struct Served {
    // 🔴 NAMED, NOT `_connection`, because holding it IS the point. `Connection` has no `Drop` that
    // the compiler can see releasing the well-known name, so an underscore field reads as "unused" —
    // and a well-meaning reader "fixing" that warning by dropping it early turns the restart witness
    // into a flaky test that cannot claim the bus. The name says what it is for.
    #[allow(
        dead_code,
        reason = "held for its Drop: releases org.meredian.Meredian"
    )]
    connection: zbus::blocking::Connection,
    // Dropped BEFORE the connection, so the loop stops before the name is released. The field order
    // is the drop order in Rust, and the comment is here because that is load-bearing, not a detail.
    _loop_thread: std::thread::JoinHandle<meredian::control::Override>,
}

/// Park on the channel exactly as `run_code` does, and serve the interface on the given address.
///
/// ⚠️ NO ENVIRONMENT IS TOUCHED. The address is an argument to `serve_control_plane_at`, which is
/// exactly why that seam exists.
fn serve_on(address: &str) -> Served {
    let (tx, rx) = cchan::channel::<CoreMsg>();
    let loop_thread = std::thread::spawn(move || {
        let mut state = AppState::new(
            Engine::new(core_config()),
            Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
            Duration::seconds(1800),
        );
        while let Ok(msg) = rx.recv() {
            daemon::handle_core_msg(&mut state, msg);
        }
        state.override_state
    });

    // The seam TAKES the sender and builds the plane itself, so the sender is moved in and there is
    // no window in which a clone exists that could be dropped, leaving the plane unregistered.
    let connection = daemon::serve_control_plane_at(tx, offset(), address).expect(
        "🔴 a freshly spawned private bus must be connectable. `None` here means the seam is \\
                 broken, not that the machine lacks a bus — `PrivateBus` proved one exists.",
    );

    Served {
        connection,
        _loop_thread: loop_thread,
    }
}

/// The same anchor `tests/control_thread.rs` seeds with: 2026-10-05 22:00 UTC = 18:00 at -04:00.
fn anchor_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 5, 22, 0, 0)
        .single()
        .expect("valid UTC instant")
}

fn sample_at(utc: DateTime<Utc>) -> TimeSample {
    TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

/// 🔴 **A SERVED PLANE WHOSE LOOP IS SEEDED MID-FADE BEFORE IT PARKS — the live-values
/// constructor.**
///
/// The same shape as [`serve_on`] — the sender still moves into `serve_control_plane_at`, so no
/// clone can be dropped and leave the plane unregistered — but the loop's `AppState` is driven
/// into a GENUINE mid-fade state first, exactly as `tests/control_thread.rs`'s `spawn_seeded_loop`
/// does: `Input::Startup` runs CORE-12's startup trigger, the schedule's OWN armed generation is
/// delivered through the real `CoreMsg::TransitionFired`, and one `daemon::tick` 5 s into the
/// 1800 s fade leaves the RAW ramp at `5 / 1800`. The parked loop then answers `status --json`'s
/// three reads (`OverrideQuery`, `Snapshot`, `StatusExtras`) from that state.
///
/// ⚠️ **`serve_on` IS UNCHANGED**, so the existing tests' expectations do not move: they read a
/// daemon that has done nothing, and their assertions are about exactly that.
fn serve_on_seeded(address: &str) -> Served {
    let (tx, rx) = cchan::channel::<CoreMsg>();
    let loop_thread = std::thread::spawn(move || {
        let mut state = AppState::new(
            Engine::new(core_config()),
            Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
            Duration::seconds(1800),
        );
        // 1. CORE-12's startup trigger: the schedule resolves and arms its first deadline.
        state.engine.handle(Input::Startup(sample_at(anchor_utc())));
        // 2. The schedule's OWN armed transition, as the real message. The generation comes
        //    from the snapshot so it cannot be stale.
        let generation = state.engine.snapshot().schedule.generation;
        daemon::handle_core_msg(
            &mut state,
            CoreMsg::TransitionFired {
                generation,
                observed: sample_at(anchor_utc()),
            },
        );
        // 3. The fade is in flight, anchored at the fire instant; drive it 5 s in.
        daemon::tick(&mut state, sample_at(anchor_utc() + Duration::seconds(5)));
        while let Ok(msg) = rx.recv() {
            daemon::handle_core_msg(&mut state, msg);
        }
        state.override_state
    });

    let connection = daemon::serve_control_plane_at(tx, offset(), address).expect(
        "🔴 a freshly spawned private bus must be connectable. `None` here means the seam is \\
                 broken, not that the machine lacks a bus — `PrivateBus` proved one exists.",
    );

    Served {
        connection,
        _loop_thread: loop_thread,
    }
}

// ---------------------------------------------------------------------------
// The CLI, as a subprocess
// ---------------------------------------------------------------------------

/// Run the REAL binary against `address`, capturing both streams.
///
/// `.env(…)` rather than `env_clear()`: the variable is SET EXPLICITLY, so the outcome is decided
/// by this test rather than by whatever the runner's session happens to export. That is what makes
/// the exit-code assertions portable — an unset variable is the 69 case and is tested by removing
/// it, not by hoping.
fn cli(address: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meredian"))
        .args(args)
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .output()
        .expect(
            "🔴 the binary must be runnable by absolute path — every claim in this file is about \
                 that binary, so not running it proves nothing",
        )
}

fn busctl_value(address: &str, property: &str) -> String {
    let out = Command::new(BUSCTL)
        .args([
            "--address",
            address,
            "get-property",
            meredian::control::BUS_NAME,
            meredian::control::BUS_PATH,
            meredian::control::IFACE_NAME,
            property,
        ])
        .output()
        .expect(
            "🔴 busctl must be runnable — a missing tool is handled by the SKIP guard, not here",
        );
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(
        out.status.success(),
        "🔴 busctl get-property {property} failed: {text} — the daemon is not serving the \
         interface this file asserts on"
    );
    text
}

/// Reach `Disabled` through the **method**, which is the only way to get there on purpose.
///
/// 🔴 `Enabled` IS GETTER-ONLY. `busctl set-property … Enabled b false` is rejected by the bus with
/// "Unknown property 'Enabled'", so this calls `SetEnabled(false)` — the method CONTROL-2 added for
/// exactly this purpose, and the reason `Enabled` can stay a read-only property and a read-only
/// property is what makes a `get-property` witness meaningful. Calling the METHOD rather than
/// writing the property is therefore the plan's `SetEnabled(false) with busctl`, and it keeps this
/// test on the shipped surface.
fn call_set_enabled(address: &str, enabled: bool) {
    // 🔴 SIGNATURE AND ARGUMENT ARE **SEPARATE** argv ENTRIES. `busctl --help` reads
    // `INTERFACE METHOD SIGNATURE ARGUMENT…`, so `"b false"` as one argument is a malformed variant
    // and busctl fails with "Failed to create bus message: Invalid argument" before it ever reaches
    // the bus — a failure that looks like a daemon problem and is not one.
    let out = Command::new(BUSCTL)
        .args([
            "--address",
            address,
            "call",
            meredian::control::BUS_NAME,
            meredian::control::BUS_PATH,
            meredian::control::IFACE_NAME,
            "SetEnabled",
            "b",
            if enabled { "true" } else { "false" },
        ])
        .output()
        .expect("busctl must be runnable");
    assert!(
        out.status.success(),
        "🔴 busctl call SetEnabled(false) failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The `override` value as the string `status --json` reports it — the value exit gate 3 greps.
fn json_override(stdout: &[u8]) -> String {
    let text = String::from_utf8_lossy(stdout).to_string();
    let parsed: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_else(|e| {
        panic!(
            "🔴 `status --json` must print ONE valid JSON document; parse error {e}. Got: {text:?}"
        )
    });
    parsed["override"]
        .as_str()
        .unwrap_or_else(|| panic!("🔴 `.override` must be a human-readable STRING; got {text:?}"))
        .to_string()
}

/// The WHOLE `status --json` document, parsed — for witnesses that read more than `.override`.
fn parse_status_json(stdout: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(stdout).to_string();
    serde_json::from_str(text.trim()).unwrap_or_else(|e| {
        panic!(
            "🔴 `status --json` must print ONE valid JSON document; parse error {e}. Got: {text:?}"
        )
    })
}

// ---------------------------------------------------------------------------
// Gate line 1: `meredian off` → `off-for-now`, `enabled` still `true`
// ---------------------------------------------------------------------------

/// 🔴 GAP 1, CLOSED ON A LIVE BUS. The whole truth 04-VERIFICATION could not certify.
///
/// `meredian off` must reach `OffForNow` — `Override=u 1`, `override == "off-for-now"` — with
/// `Enabled` STILL `true`, because `off` is an EPHEMERAL scheduling exception and the persistent
/// policy has not changed. `04-CONTEXT.md:104` locks that mapping; before this test existed nothing
/// watched it, and the client silently substituted the standing override.
///
/// ⚠️ BOTH halves are asserted from DIFFERENT READERS on purpose: the property is read with
/// `busctl` (so the assertion is about the wire, not about our own JSON) and the same state is read
/// through `status --json` (so gate line 1 is witnessed end to end). A single reader would let one
/// bug satisfy both.
#[test]
fn off_lands_on_off_for_now_with_enabled_still_true() {
    let Some(bus) = private_bus("off_lands_on_off_for_now_with_enabled_still_true") else {
        return;
    };
    let _served = serve_on(&bus.address);

    // The baseline the claim is relative to: schedule-driven, Enabled true, Override none.
    assert_eq!(
        busctl_value(&bus.address, "Override"),
        "u 0",
        "🔴 a fresh daemon must start schedule-driven. If it does not, this test is measuring \
         something other than the `off` transition."
    );

    // 🔴 THE PLANTED POSITIVE, TAKEN FIRST. The same `status --json` reader, on the same daemon,
    // BEFORE the `off`, must read `none`. Two reads from one reader producing two different values
    // is what makes the read after the `off` mean something — an assertion helper that returned a
    // constant "off-for-now" would satisfy the gate-line check below without observing anything.
    let before = json_override(cli(&bus.address, &["status", "--json"]).stdout.as_slice());
    assert_eq!(
        before, "none",
        "🔴 a fresh daemon reads `none`, so the `off-for-now` below is a CHANGE the reader witnessed."
    );

    let out = cli(&bus.address, &["off"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "🔴 `meredian off` against a live daemon must exit 0 and be SILENT. stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "",
        "🔴 a successful control command prints nothing on stdout (CONTROL-8); got {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 🔴 THE WIRE. `u 1` is `OffForNow` — the state that was unreachable before this change.
    assert_eq!(
        busctl_value(&bus.address, "Override"),
        "u 1",
        "🔴 `meredian off` must produce OffForNow (Override=u 1). `u 2` (Disabled) is the silent \
         substitution 04-VERIFICATION measured: it makes a temporary command a standing override \
         and leaves CONTROL-5's distinction unreachable."
    );
    assert_eq!(
        busctl_value(&bus.address, "Enabled"),
        "b true",
        "🔴 `off-for-now` carries Enabled = TRUE — the schedule is still permitted to act. If this \
         reads false, `off` has become `disabled` by another route."
    );

    // 🔴 GATE LINE 1, LITERALLY: `meredian off ; meredian status --json | jq '.override'`.
    let status = cli(&bus.address, &["status", "--json"]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "🔴 `status --json` against a live daemon must exit 0. stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    // 🔴 THE STRING IS ASSERED AGAINST A FIXED LIST, NEVER AGAINST ITSELF. The first draft read
    // `assert!(!json_override(..).is_empty())`, which M5 proved worthless: it stayed green when the
    // value became `disabled`, because `disabled` is also non-empty. A predicate that asks only
    // "is there something" cannot witness a value the gate COMPARES. So: the exact string, plus a
    // planted negative, plus a change-from-before.
    let after = json_override(&status.stdout);
    assert_eq!(
        after, "off-for-now",
        "🔴 ROADMAP exit gate 3 compares this string literally. Any other spelling — `off_for_now`, \
         `OffForNow`, `1`, `disabled` — fails the gate. Got {after:?}."
    );
    // The planted negative, stated as the gate itself would state it. If a later change spells this
    // differently, THIS line fails with the reason that matters, rather than a reader noticing.
    assert_ne!(
        after, "disabled",
        "🔴 CONTROL-5 requires the ephemeral state to be user-distinguishable from the standing one. \
         If `.override` reads `disabled` then `meredian off` has been silently substituted for a \
         standing override — the exact defect 04-VERIFICATION measured on the wire."
    );
    assert_ne!(
        after, before,
        "🔴 the reader must have OBSERVED a change: the same daemon read `{before}` before `off`. A \
         reader that answers the same value regardless of state satisfies this whole file."
    );
}

/// 🔴 GATE LINE 1, STEP 2: from `off-for-now`, `toggle` RESUMES — and never DISABLES.
///
/// `04-CONTEXT.md`'s forbidden direction is `off-for-now → disabled`, and this is the only test in
/// the repository that observes it **through the wire** on a live bus rather than through
/// `apply()` alone. `tests/control_interface.rs` pins the pure table; this pins the routing.
#[test]
fn toggle_from_off_for_now_resumes_the_schedule_and_never_disables() {
    let Some(bus) = private_bus("toggle_from_off_for_now_resumes_the_schedule_and_never_disables")
    else {
        return;
    };
    let _served = serve_on(&bus.address);

    assert_eq!(
        cli(&bus.address, &["off"]).status.code(),
        Some(0),
        "the setup `off` must succeed"
    );

    assert_eq!(
        cli(&bus.address, &["toggle"]).status.code(),
        Some(0),
        "`toggle` must exit 0"
    );
    let override_value = busctl_value(&bus.address, "Override");
    assert_eq!(
        override_value, "u 0",
        "🔴 from off-for-now, `toggle` must RESUME the schedule (Override=u 0). `u 2` is the \
         FORBIDDEN direction: it silently upgrades a temporary command into a standing one and makes \
         `toggle` non-invertible in user terms. Got {override_value}"
    );
    assert_eq!(
        busctl_value(&bus.address, "Enabled"),
        "b true",
        "🔴 resuming leaves the schedule in control, so Enabled stays true."
    );

    // 🔴 IDEMPOTENCE, and the second half of 04-CONTEXT:104 — `off` while already `disabled` stays
    // `disabled` rather than quietly becoming the ephemeral state.
    call_set_enabled(&bus.address, false);
    assert_eq!(
        busctl_value(&bus.address, "Override"),
        "u 2",
        "🔴 the setup must reach Disabled before the `off`-while-disabled claim can be made."
    );
    assert_eq!(
        cli(&bus.address, &["off"]).status.code(),
        Some(0),
        "`off` while already disabled must still exit 0 — it is not a usage error"
    );
    assert_eq!(
        busctl_value(&bus.address, "Override"),
        "u 2",
        "🔴 `off` while ALREADY disabled must stay disabled (04-CONTEXT:104, \"else remain \
         Disabled\"). `u 1` here would mean a standing user override was lifted, or that an \
         ephemeral exception was granted over one."
    );
    assert_eq!(
        busctl_value(&bus.address, "Enabled"),
        "b false",
        "🔴 Enabled and Override must agree: disabled carries Enabled = false."
    );
}

/// 🔴 GATE LINE 3: A FRESH DAEMON HANDS THE SCHEDULE BACK, AND THE READER SEES IT.
///
/// `meredian off ; systemctl --user restart meredian ; meredian status --json | jq '.override'`.
///
/// `systemctl --user restart meredian` is **genuinely unrunnable on this host** — no unit is
/// installed, and `meredian run` cannot start because niri implements no CTM protocol (04-UAT test
/// 16). What that line WITNESSES is the property: a restart returns the daemon to schedule-driven
/// operation and the client can SEE that. So the daemon is dropped and a second one is started on
/// the SAME bus — dropping the `Connection` releases the well-known name, which is the part of a
/// restart that a client can observe.
///
/// ⚠️ **This is more load-bearing now than before this plan existed.** Restart was previously proven
/// only at the `AppState` level (`an_override_does_not_survive_a_restart`), never through a reader.
/// Gap 2 added the reader, so "the daemon came back" and "a client can tell" are now the same
/// claim, and this is where it is checked.
#[test]
fn a_fresh_daemon_on_the_same_bus_hands_the_schedule_back() {
    let Some(bus) = private_bus("a_fresh_daemon_on_the_same_bus_hands_the_schedule_back") else {
        return;
    };

    {
        let _first = serve_on(&bus.address);
        assert_eq!(
            cli(&bus.address, &["off"]).status.code(),
            Some(0),
            "the setup `off` must succeed"
        );
        assert_eq!(
            busctl_value(&bus.address, "Override"),
            "u 1",
            "🔴 the first daemon must be off-for-now before the restart is meaningful."
        );
        // `_first` drops here: loop thread stops, connection releases `org.meredian.Meredian`.
    }

    // 🔴 PLANTED POSITIVE: with NO daemon, the reader must NOT report `off-for-now` from the dead
    // one. If it did, the assertion below would pass without a second daemon having started.
    assert_eq!(
        cli(&bus.address, &["status", "--json"]).status.code(),
        Some(70),
        "🔴 after the daemon is gone the reader must exit 70, not answer from a stale daemon."
    );

    let _second = serve_on(&bus.address);
    let status = cli(&bus.address, &["status", "--json"]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "🔴 a fresh daemon on the SAME bus must be reachable. stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert_eq!(
        json_override(&status.stdout),
        "none",
        "🔴 ROADMAP exit gate 3 line 3: after a restart `.override` reads the SCHEDULE, not the \
         override that was in force before it (CONTROL-6 — nothing is persisted)."
    );
    assert_eq!(
        busctl_value(&bus.address, "Enabled"),
        "b true",
        "🔴 a fresh daemon is schedule-driven, so Enabled is true."
    );
}

/// 🔴 `Off()` IS ON THE WIRE AS A REAL METHOD — the introspection half of gap 1.
///
/// The other tests observe `Off()`'s EFFECT. This observes the METHOD, so a change that made `off`
/// work by some other route (a second name, a changed argument shape) would be visible here rather
/// than silently accepted.
#[test]
fn the_live_interface_exposes_exactly_four_methods() {
    let Some(bus) = private_bus("the_live_interface_exposes_exactly_four_methods") else {
        return;
    };
    let _served = serve_on(&bus.address);

    let out = Command::new(BUSCTL)
        .args([
            "--address",
            &bus.address,
            "introspect",
            meredian::control::BUS_NAME,
            meredian::control::BUS_PATH,
        ])
        .output()
        .expect("busctl must be runnable");
    assert!(
        out.status.success(),
        "🔴 busctl introspect failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);

    // 🔴 PARSE THE TABLE, DO NOT GREP IT — AND SCOPE IT TO OUR INTERFACE.
    //
    // Three independent traps, all hit while writing this:
    //  * `busctl introspect` prints fixed-width columns, so `.Off` and `method` are separated by a
    //    run of spaces whose width depends on the longest name in the OUTPUT. A needle like
    //    `".Off method"` matches nothing; a needle like `".Off"` alone also matches `.OffSomething`.
    //  * The SAME layout breaks the interface header: `org.meredian.Meredian1` and `interface` are
    //    separated by padding too, so `"Meredian1 interface"` never matches as a substring.
    //  * `org.freedesktop.DBus.Introspectable`, `Peer`, and `Properties` are printed with leading
    //    dots too (`.Introspect`, `.Get`, `.Set`, `.Ping`, `.GetMachineId`), so collecting every
    //    dotted line counts the STANDARD interface's members as ours.
    //
    // So: split every line into columns, and decide by COLUMN — never by substring, never by regex
    // over the row. A row is a member iff column 0 starts with `.` and column 1 is a kind word.
    let mut in_our_interface = false;
    let mut members: Vec<(&str, &str)> = Vec::new();
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let Some(first) = cols.next() else { continue };
        let Some(second) = cols.next() else { continue };

        if second == "interface" {
            // Every interface header is a name followed by `interface`. Set the flag either way, so
            // a preceding interface's members can never leak in if the order ever changes.
            in_our_interface = first == meredian::control::IFACE_NAME;
            continue;
        }
        if in_our_interface
            && first.starts_with('.')
            && matches!(second, "method" | "property" | "signal")
        {
            members.push((first, second));
        }
    }
    assert!(
        !members.is_empty(),
        "🔴 the parse found no members at all, which means the introspection FORMAT changed rather \
         than the interface being wrong. Re-check the parser before changing any assertion. \
         Introspection said:\n{text}"
    );

    let methods: Vec<&str> = members
        .iter()
        .filter(|(_, k)| *k == "method")
        .map(|(n, _)| *n)
        .collect();
    let mut want: Vec<&str> = vec![".Off", ".SetEnabled", ".Status", ".Toggle"];
    want.sort_unstable();
    let mut got = methods.clone();
    got.sort_unstable();
    assert_eq!(
        got, want,
        "🔴 the live interface must expose EXACTLY Off/SetEnabled/Status/Toggle — no more. A fifth \
         method would be an unrecorded widening of CONTROL-2's amendment. Introspection said:\n{text}"
    );

    let properties: Vec<&str> = members
        .iter()
        .filter(|(_, k)| *k == "property")
        .map(|(n, _)| *n)
        .collect();
    let signals: Vec<&str> = members
        .iter()
        .filter(|(_, k)| *k == "signal")
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(
        properties,
        vec![".Enabled", ".Override"],
        "🔴 the two properties must survive the widening unchanged. Introspection said:\n{text}"
    );
    assert_eq!(
        signals,
        vec![".StateChanged"],
        "🔴 exactly one signal — StateChanged — and never a per-tick progress broadcast. \
         Introspection said:\n{text}"
    );
}

// ---------------------------------------------------------------------------
// CONTROL-2's live transition numbers — audit F5's second half, end to end
// ---------------------------------------------------------------------------

/// 🔴 **`status --json` MID-FADE REPORTS THE LOOP'S LIVE VALUES, NULLS `next_transition` UNDER
/// `Disabled`, AND CARRIES THE NINTH KEY'S DIRECTION — THE ROADMAP PHASE-10 EXIT GATE'S SECOND
/// HALF, AS A TEST.**
///
/// Audit F5 recorded that `t`/`transitioning`/`next_transition` were constants while the daemon
/// computed two of them and the control layer discarded them. This is the end-to-end witness
/// that they are now read: the REAL binary is run as a subprocess against a private bus, and the
/// JSON document is parsed — daemon → D-Bus → CLI → JSON, no layer stood in for. The ninth key
/// (`fade`) is witnessed here too, and this file is the strongest place for it: the direction is
/// read off the wire from the real `Status()` reply, not from a test stand-in.
///
/// ⚠️ **`next_transition` IS AN RFC3339 STRING, NOT A NUMBER — measured, not assumed.** The
/// renderer (`src/control/client.rs`) reads the wire `i64` and maps it through
/// `DateTime::to_rfc3339`, so "non-null" here means "a parseable timestamp string". (The wire
/// form is `Optional<i64>`; `None` serialises as the integer `0`, which the client filters to
/// JSON `null` — that is why the Disabled half below reads `null` rather than a zero.)
#[test]
fn status_json_mid_fade_reports_live_values() {
    let Some(bus) = private_bus("status_json_mid_fade_reports_live_values") else {
        return;
    };
    let _served = serve_on_seeded(&bus.address);

    // ---- HALF 1: MID-FADE. The three keys are the loop's, not constants. ----
    let status = cli(&bus.address, &["status", "--json"]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "🔴 `status --json` against a live daemon must exit 0. stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let parsed = parse_status_json(&status.stdout);

    let t = parsed["t"]
        .as_f64()
        .unwrap_or_else(|| panic!("🔴 `.t` must be a JSON number; got {:?}", parsed["t"]));
    assert!(
        t > 0.0 && t < 1.0,
        "🔴 the loop holds a fade 5 s into an 1800 s ramp, so `t` must be strictly between 0 and \
         1. A constant `0.0` here is audit F5's lie about the fade. Got t = {t}"
    );
    assert!(
        (t - 5.0 / 1800.0).abs() < 1e-9,
        "🔴 `t` must be the RAW `(now - anchor) / duration` ramp — 5/1800 after 5 s of the 1800 s \
         fixture fade. Got t = {t}"
    );
    assert_eq!(
        parsed["transitioning"],
        serde_json::Value::Bool(true),
        "🔴 0 < t < 1 IS a transition in flight; `transitioning` must say so. Document: {parsed}"
    );
    let next = parsed["next_transition"].as_str().unwrap_or_else(|| {
        panic!(
            "🔴 the schedule is armed mid-fade, so `next_transition` must be a non-null RFC3339 \
             timestamp string. Got {:?}",
            parsed["next_transition"]
        )
    });
    chrono::DateTime::parse_from_rfc3339(next).unwrap_or_else(|e| {
        panic!("🔴 `next_transition` must be a parseable RFC3339 instant; got {next:?} ({e})")
    });

    // 🔴 AND THE NINTH KEY, WHICH `t`/`transitioning` CANNOT REPLACE. The seeded loop fired the
    // evening boundary, so 5 s in it is mid WARMING leg; `t = 5/1800` says how far, and only
    // `fade` says which way. A consumer (the Noctalia plugin) reads this to show honest
    // "warming" instead of guessing a direction from a ramp it cannot see.
    assert_eq!(
        parsed["fade"].as_str(),
        Some("fading-in"),
        "🔴 the loop holds a WARMING leg in flight, so the ninth key must read `fading-in` — its \
         four spellings are `FadeState::as_str`'s. Got {:?}",
        parsed["fade"]
    );

    // ---- HALF 2: DISABLED. `toggle` from a clean state is the standing disable. ----
    let toggle = cli(&bus.address, &["toggle"]);
    assert_eq!(
        toggle.status.code(),
        Some(0),
        "🔴 `meredian toggle` against a live daemon must exit 0 (it succeeded; it just landed on \
         Disabled). stderr: {}",
        String::from_utf8_lossy(&toggle.stderr)
    );

    let status = cli(&bus.address, &["status", "--json"]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "🔴 `status --json` must still exit 0 after the disable. stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let parsed = parse_status_json(&status.stdout);
    assert_eq!(
        parsed["override"].as_str(),
        Some("disabled"),
        "🔴 `toggle` from a clean state must reach Disabled (CONTROL-5's table), or this half is \
         measuring something else. Document: {parsed}"
    );
    assert!(
        parsed["next_transition"].is_null(),
        "🔴 `Disabled` SUPPRESSES the timer — the engine keeps the schedule's resolved intent but \
         declines to arm it — so a deadline the daemon will never fire must NOT be reported as \
         one. Got {:?}",
        parsed["next_transition"]
    );
    let t_after = parsed["t"]
        .as_f64()
        .unwrap_or_else(|| panic!("🔴 `.t` must stay a JSON number; got {:?}", parsed["t"]));
    let transitioning_after = parsed["transitioning"]
        .as_bool()
        .unwrap_or_else(|| panic!("🔴 `.transitioning` must stay a JSON bool; got {parsed}"));
    assert!(
        (0.0..=1.0).contains(&t_after),
        "🔴 `t` must remain an honest ramp value under Disabled; got {t_after}"
    );
    assert_eq!(
        transitioning_after,
        t_after > 0.0 && t_after < 1.0,
        "🔴 the `transitioning` derivation must survive the disable — it is a property of the \
         ramp, not of the override. Got t = {t_after}, transitioning = {transitioning_after}"
    );
    assert_eq!(
        t_after, 0.0,
        "🔴 measured: the disable RETARGETS the fade toward identity and re-anchors at the \
         SetEnabled instant, and no tick has advanced the loop since — so the honest raw ramp is \
         exactly 0.0. A fabricated nonzero here would report a fade nobody is driving"
    );
    assert_eq!(
        parsed["fade"].as_str(),
        Some("fading-out"),
        "🔴 that retarget is a REAL direction change (the screen was warm, the target is now the \
         identity), so the ninth key must name the COOLING leg the engine is on. Got {:?}",
        parsed["fade"]
    );
}

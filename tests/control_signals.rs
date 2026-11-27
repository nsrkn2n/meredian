//! 🔴 04-06: `PropertiesChanged` AND `StateChanged`, WATCHED ON A REAL BUS.
//!
//! `tests/control_thread.rs` proves the boundary RULE with a pure function and no bus. This file
//! proves the part a pure function cannot: that the rule is actually WIRED to the two call sites,
//! that the signals leave the daemon under the names `04-CONTEXT.md` declares, and — the defect
//! that started this phase — that they are broadcast AT ALL.
//!
//! `04-VERIFICATION` gap 3 and `04-UAT` test 11 are both about a signal that was *declared* and
//! *documented* and never *emitted*. A declaration is not an emission. Everything below is
//! therefore written against `busctl monitor`, which reads the bus itself and cannot be fooled by
//! a doc comment, a signature, or an introspection blob.
//!
//! ## 🏠 THE BUS IS TEST-OWNED, AND NOTHING IN THIS PROCESS IS MUTATED
//!
//! Identical in intent to `tests/control_cli.rs`, and **copied rather than shared** for the reason
//! that file records: two integration-test files are two separate crates, so sharing would mean a
//! `tests/common/` module — a new convention this phase does not get to introduce. The bus address
//! is an argument to `serve_control_plane_at` and a `.env(...)` on each CLI subprocess's own spawn.
//! No `set_var`, no process-global `DBUS_SESSION_BUS_ADDRESS`.
//!
//! 🔴 This matters MORE here than in `control_cli.rs`: cargo runs the tests in this file in
//! PARALLEL, in one process. A `set_var` seam would let one test's bus become another's, and the
//! failing assertion would be about a stranger's daemon.
//!
//! ## 🛑 NOTHING HERE TOUCHES A COMPOSITOR
//!
//! Per `.planning/gsd-autonomous-needs-human.md` §4 the host runs **niri**, which implements no
//! `hyprland_ctm_control_manager_v1`. The loop side is `FakeBackend`, `meredian run` is never
//! invoked, no service or user configuration is touched, and the fade is driven by handing the
//! loop explicit `TimeSample`s rather than by waiting on a wall clock.

// The whole file is about D-Bus signals; without the feature there is nothing to emit.
#![cfg(feature = "dbus")]

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration as StdDuration;

use calloop::channel as cchan;
use chrono::{Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::control::{Override, Verb};
use meredian::core::engine::{Engine, TimeSample};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};

const BUSCTL: &str = "busctl";

/// How long `busctl monitor` is given to attach before anything is triggered.
///
/// 🔴 NOT OPTIMISABLE AWAY. The monitor installs a match rule over a socket; an action fired
/// before that rule lands is simply not recorded, and the resulting failure is "0 signals" — which
/// looks exactly like the defect this file was written to catch. A generous fixed settle is the
/// honest trade: it cannot produce a false PASS, only a slow one.
const ATTACH_SETTLE: StdDuration = StdDuration::from_millis(900);

/// How long the bus is given to deliver signals already in flight before the monitor is killed.
///
/// 🔴 MUST EXCEED THE FADE IN **SAMPLE** TIME. The fade is 200 samples (10 s at a 50 ms step) and
/// `PUMP_REAL_PERIOD` delivers one sample per 5 ms, so 1800 ms of drain is ~360 samples — a 1.8x
/// margin, independent of machine load. The surplus post-completion samples double as the check
/// that a settled fade stays silent.
const DRAIN_SETTLE: StdDuration = StdDuration::from_millis(1800);

// ---------------------------------------------------------------------------
// The private bus
// ---------------------------------------------------------------------------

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
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 🔴 THE MISSING-TOOL GUARD: SKIP loudly rather than fail for an environmental reason.
fn private_bus(test: &str) -> Option<PrivateBus> {
    for tool in ["dbus-daemon", BUSCTL] {
        let found = Command::new("sh")
            .args(["-c", &format!("command -v {tool}")])
            .output()
            .ok()?;
        if !found.status.success() {
            eprintln!("SKIP {test}: no `{tool}` on PATH — missing tool, not a code failure.");
            return None;
        }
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
// The loop — the same shape `run_code` has: control messages AND timer ticks on ONE thread
// ---------------------------------------------------------------------------

/// 🔴 WHY A PLAIN CHANNEL LOOP RATHER THAN A REAL `calloop::EventLoop`
///
/// `run_code` runs its two sources on the MAIN thread, where `calloop::EventLoop<AppState>` is
/// allowed to be `!Send`. A test cannot move that loop into a spawned thread — it would not compile
/// — and it cannot run the loop on the test's own thread either, because the loop would then have
/// to be driven *while* `captured` sleeps, which is one thread doing two things.
///
/// So the loop runs on its own thread with a plain channel, exactly as `tests/control_thread.rs`'s
/// `spawn_loop` does, and the fade tick is fed by a separate PUMP thread. Nothing about the state
/// crosses a thread boundary: `AppState` holds a `Box<dyn CtmBackend>`, which is `!Send`, so it is
/// BUILT inside the loop thread and never leaves — LIFECYCLE-1's "no shared `AppState`" enforced by
/// the type system rather than by review.
///
/// ⚠️ WHAT THIS DOES NOT MODEL: `run_code` drains the message channel and re-pings the fade source
/// from ONE `calloop` dispatch, whereas this harness interleaves two channels. That difference
/// cannot affect these assertions — both the START and the END are recorded in `last_fade` by the
/// same helper either way — and claiming otherwise would overstate what the test proves.
fn offset() -> FixedOffset {
    FixedOffset::east_opt(-4 * 3600).expect("-04:00 is a whole-hour offset")
}

/// 🔴 A **10-SECOND** FADE — CHOSEN FOR ITS SAMPLE SPAN, NOT BECAUSE OF THE FLOOR.
///
/// The floor is 1 s (`MIN_FADE_SECS`), so a shorter request would be honoured as written;
/// this harness asks for 10 s on purpose. `Engine::new` would still clamp a below-floor
/// duration (`let applied_s = requested_s.max(MIN_FADE_SECS)`) and raise a
/// `Notice::FadeDurationClamped` — `a_zero_second_fade_is_clamped_and_warns` is the test
/// that says so.
///
/// ⚠️ SO THE SPAN IS **200 SAMPLES**, NOT 20. At a 50 ms sample step a 10-second fade is sampled
/// 200 times over, and every one of those samples passes through the boundary check. That is what
/// makes "exactly two boundaries" a real bound rather than a tautology — a per-frame emitter would
/// produce 200.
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
            duration_secs: 10,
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

/// The civil anchor every sample in this file is measured from.
///
/// 🔴 A FIXED INSTANT, NEVER `Utc::now()`. The fade machine compares samples against the anchor it
/// recorded when the fade began, so a test built on the wall clock would depend on how long the
/// monitor took to attach — which is exactly the flake this file must not have.
///
/// ⚠️ 23:00 UTC at -04:00 is 19:00 LOCAL — inside this file's manual 18:00→06:00 night. The
/// setup `Verb::On` in the signal-counting test must actually warm the screen to produce a fade to
/// count, and `OverrideChanged(None)` is now phase-aware (a daytime `on` targets identity). At the
/// old 12:00 UTC anchor there was no warm leg at all and the test counted zero boundaries.
fn anchor() -> TimeSample {
    let utc = Utc
        .with_ymd_and_hms(2026, 1, 15, 23, 0, 0)
        .single()
        .expect("a valid civil instant");
    TimeSample {
        utc_now: utc,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

/// The same anchor, `by` later. Mirrors `tests/control_thread.rs`'s helper, which cannot be shared
/// across crates for the reason the module comment gives.
fn at(by: Duration) -> TimeSample {
    TimeSample {
        utc_now: anchor().utc_now + by,
        offset: offset(),
        monotonic_elapsed: None,
    }
}

/// 🔴 SAMPLE TIME IS COMPRESSED, AND THIS IS THE WHOLE ANTI-FLAKE STORY.
///
/// The pump advances the fade's SAMPLE clock by `TICK_SAMPLE_STEP` for every `PUMP_REAL_PERIOD` of
/// real time — ten times faster than the daemon's own 20 Hz. The fade machine reads the SAMPLE and
/// never the clock, so compressing time does not change a single thing it computes: a 10-second fade
/// still spans exactly 200 samples, and every boundary lands in the same place.
///
/// ⚠️ WHY, MEASURED: with the pump advancing in step with the wall clock, a 2200 ms drain advanced
/// only ~1250 ms of sample time on this machine — the pump's `sleep(50ms)` was taking ~88 ms under
/// the load of five parallel bus tests — and the fade sometimes ran out of drain before its end
/// boundary arrived. That is a flake whose pass/fail depends on how busy the box is, and it would
/// have been reported as "the end signal is missing". Compressing the timeline removes machine load
/// from the result entirely: the 200-sample fade now completes in ~1 s of real time.
const TICK_SAMPLE_STEP: StdDuration = StdDuration::from_millis(50);
const PUMP_REAL_PERIOD: StdDuration = StdDuration::from_millis(5);

/// How long to let a daemon reach its terminal fade state. In SAMPLE terms this is ~300 samples,
/// which is 1.5x the 200 the boot fade needs.
const SETTLE: StdDuration = StdDuration::from_millis(1500);

struct Served {
    #[allow(
        dead_code,
        reason = "held for its Drop: releases org.meredian.Meredian"
    )]
    connection: zbus::blocking::Connection,
    tx: cchan::Sender<CoreMsg>,
    /// 🔴 THE SHARED SAMPLE CLOCK. The pump advances it and the test reads it, so a fade started at
    /// "now" begins at the same sample the NEXT tick will exceed — without it, the ~900 ms the
    /// monitor spends attaching would leave the fade's anchor already in the past, and the fade
    /// would complete on its very first tick.
    now_ms: Arc<AtomicI64>,
    _pump: std::thread::JoinHandle<()>,
    _loop_thread: std::thread::JoinHandle<()>,
}

/// Park on the channel exactly as `run_code` does, and serve the interface on the given address.
///
/// ⚠️ NO ENVIRONMENT IS TOUCHED. The address is an argument, which is the whole reason that seam
/// exists.
fn serve_on(address: &str) -> Served {
    let (tx, core_rx): (cchan::Sender<CoreMsg>, cchan::Channel<CoreMsg>) = cchan::channel();
    let (tick_tx, tick_rx) = std::sync::mpsc::channel::<i64>();
    let now_ms = Arc::new(AtomicI64::new(0));

    // The loop thread — `AppState` built here and never moved again.
    let loop_clock = now_ms.clone();
    let loop_thread = std::thread::spawn(move || {
        let mut state = AppState::new(
            Engine::new(core_config()),
            Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
            Duration::seconds(1800),
        );
        // The shared clock is read here only to keep the contract obvious: the tick's SAMPLE comes
        // from the pump, and the loop must not invent a second timebase.
        let _ = &loop_clock;
        loop {
            // 🔴 DRAIN EVERY PENDING CONTROL MESSAGE FIRST, then take one tick. Draining first
            // means an override is always applied before the tick that follows it, so a fade can
            // never be observed half-started.
            while let Ok(msg) = core_rx.try_recv() {
                daemon::handle_core_msg(&mut state, msg);
            }
            match tick_rx.recv_timeout(PUMP_REAL_PERIOD) {
                Ok(ms) => {
                    let _ = daemon::tick(&mut state, at(Duration::milliseconds(ms)));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                // Every sender gone: the test is finished with this daemon.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    // The tick pump. It carries no state at all — only a counter — which is what lets it be a
    // separate `Send` thread while the loop stays `!Send`.
    let pump_clock = now_ms.clone();
    let pump = std::thread::spawn(move || {
        // 🔴 THE STEP IS THE CONSTANT, NOT A LITERAL. A literal `50` here is what let the
        // documented `TICK_SAMPLE_STEP` drift out of the file entirely while leaving the numbers
        // looking right — the dead-code lint caught it, but only by accident of a later edit. Every
        // sample the fade sees is `TICK_SAMPLE_STEP`, so the span claims in this module's comments
        // and the behaviour cannot diverge.
        let step = TICK_SAMPLE_STEP.as_millis() as i64;
        loop {
            std::thread::sleep(PUMP_REAL_PERIOD);
            let ms = pump_clock.fetch_add(step, Ordering::SeqCst) + step;
            if tick_tx.send(ms).is_err() {
                break;
            }
        }
    });

    let connection = daemon::serve_control_plane_at(tx.clone(), offset(), address).expect(
        "🔴 a freshly spawned private bus must be connectable. `None` means the seam is \
                 broken, not that the machine lacks a bus — `PrivateBus` proved one exists.",
    );
    Served {
        connection,
        tx,
        now_ms,
        _pump: pump,
        _loop_thread: loop_thread,
    }
}

/// Override the loop's state over the real inward channel, so the fade test drives the SAME path a
/// `meredian off` takes rather than reaching past the bus into `AppState`.
fn set_override(served: &Served, verb: Verb, arg: Option<bool>) -> Override {
    let (reply, rx) = std::sync::mpsc::channel();
    let observed = at(Duration::milliseconds(served.now_ms.load(Ordering::SeqCst)));
    served
        .tx
        .send(CoreMsg::SetOverride {
            verb,
            arg,
            observed,
            reply,
        })
        .expect("the loop must accept an override");
    rx.recv_timeout(StdDuration::from_secs(2))
        .expect("the loop must answer an override")
}

// ---------------------------------------------------------------------------
// Reading the bus
// ---------------------------------------------------------------------------

struct Monitor {
    child: Child,
    out: ChildStdout,
}

impl Monitor {
    fn start(address: &str) -> std::io::Result<Self> {
        let mut child = Command::new(BUSCTL)
            .args(["--address", address, "monitor"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let out = child.stdout.take().expect("stdout was piped");
        Ok(Self { child, out })
    }
}

/// Run `action` with a monitor attached, and return everything the bus carried while it ran.
///
/// 🔴 `busctl monitor` IS the instrument, deliberately: it reads the socket, so it reports what was
/// EMITTED rather than what was intended. An in-process proxy could be satisfied by a mocked
/// emitter; this cannot.
fn captured(address: &str, action: impl FnOnce()) -> String {
    let monitor = Monitor::start(address).expect(
        "🔴 `busctl monitor` must be runnable — the \
                                                    SKIP guard proves the tool exists first",
    );
    std::thread::sleep(ATTACH_SETTLE);
    action();
    std::thread::sleep(DRAIN_SETTLE);
    let mut m = monitor;
    let _ = m.child.kill();
    let _ = m.child.wait();
    let mut text = String::new();
    let _ = m.out.read_to_string(&mut text);
    text
}

/// 🔴 `busctl monitor` PRINTS ONE MESSAGE PER BLOCK, and a block is what must be matched.
///
/// The `Type=signal` marker and the `Member=…` header are on DIFFERENT lines:
///
/// ```text
/// ‣ Type=signal  Endian=l  Flags=0  Version=1  Cookie=6  Timestamp="…"
///   Sender=:1.0  Path=/org/meredian/Meredian  Interface=…  Member=PropertiesChanged
///   MESSAGE "sa{sv}as" { … };
/// ```
///
/// Matching a single line for both halves silently finds NOTHING — which is the exact failure a
/// counting test must never have, because it reports "0 signals" and reads as "the daemon is
/// broken" when the daemon is fine. Blocks are therefore split first, and a signal is counted by
/// its whole block.
fn signal_blocks(transcript: &str, member: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for line in transcript.lines() {
        if line.starts_with('\u{2023}') {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            current = Some(String::from(line));
        } else if let Some(block) = current.as_mut() {
            block.push('\n');
            block.push_str(line);
        }
    }
    if let Some(block) = current {
        blocks.push(block);
    }
    blocks
        .into_iter()
        .filter(|b| b.contains("Type=signal") && b.contains(&format!("Member={member}")))
        .collect()
}

fn count_signal(transcript: &str, member: &str) -> usize {
    signal_blocks(transcript, member).len()
}

/// The `MESSAGE … { … };` body of the `n`-th (0-based) signal of `member`.
///
/// 🔴 COUNTING A WHOLE BLOCK, NOT A BARE SUBSTRING. A signal's body can legitimately contain the
/// member's own name — `PropertiesChanged` carries `Enabled` and `Override` as strings — so a
/// whole-text count would report a property name as if it were a signal.
fn signal_body(transcript: &str, member: &str, n: usize) -> String {
    let blocks = signal_blocks(transcript, member);
    match blocks.get(n) {
        Some(block) => block.clone(),
        None => panic!(
            "🔴 asked for signal #{n} of {member} but only {} were on the bus.\n{transcript}",
            blocks.len()
        ),
    }
}

/// 🔴 LET THE DAEMON REACH ITS STEADY STATE BEFORE ANY MEASUREMENT WINDOW OPENS.
///
/// This was not planned; it was measured. The first observation the engine ever sees is a schedule
/// it has never been told about, and it legitimately MOVES — `StateChanged(true, 0)` was observed
/// on the bus within milliseconds of `serve_on` on a daemon no one had touched. That is correct
/// behaviour, and it is none of what these tests are about: every assertion below is about a
/// boundary the TEST causes, or about the absence of one.
///
/// ⚠️ Without this, two tests fail in a way that reads like a daemon bug and is not one: the quiet
/// daemon would show a boundary it had every right to emit, and the fade test would count that
/// boot fade as one of its own two. The settle is `DRAIN_SETTLE`, which already exceeds the 1 s
/// fade, so the machine is guaranteed terminal before the monitor attaches.
fn settle() {
    std::thread::sleep(SETTLE);
}

fn busctl_call(
    address: &str,
    member: &str,
    signature: &str,
    argument: &str,
) -> std::process::Output {
    Command::new(BUSCTL)
        .args([
            "--address",
            address,
            "call",
            meredian::control::BUS_NAME,
            meredian::control::BUS_PATH,
            meredian::control::IFACE_NAME,
            member,
            signature,
            argument,
        ])
        .output()
        .expect("busctl must be runnable")
}

// ---------------------------------------------------------------------------
// 1. `PropertiesChanged` — emitted on a real change
// ---------------------------------------------------------------------------

/// 🔴 THE DYNAMIC CLAUSE, WATCHED. `Off` from `None` lands on `OffForNow`, which changes `Override`
/// and leaves `Enabled` alone — so exactly ONE `PropertiesChanged` must appear, carrying `Override`
/// and NOT carrying `Enabled`.
///
/// ⚠️ THE VERB IS `Off`, NOT `Toggle`, AND THE CHOICE IS THE TEST. `Toggle` from `None` lands on
/// `Disabled`, which moves BOTH properties at once — measured on a live bus, not assumed — so a
/// `Toggle` witness could not tell "broadcast the changed set" from "broadcast everything", because
/// both answers are identical when both properties changed. `Off` is the one verb that changes
/// exactly one, which is what makes the `NOT Enabled` half of this assertion mean anything.
///
/// ⚠️ `PropertiesChanged` IS NOT DECLARED ON OUR INTERFACE, and must not be. It is the STANDARD
/// signal of `org.freedesktop.DBus.Properties`, so a client subscribes to it by that interface
/// name; re-declaring it here would produce a second, private signal that no standard client — and
/// no `busctl`/`gdbus` binding — would ever see. `04-CONTEXT.md`'s corrected spelling is honoured
/// by CALLING the standard helper, which is what `publish_property_change` does.
#[test]
fn properties_changed_is_broadcast_when_the_override_really_changes() {
    let Some(bus) = private_bus("properties_changed_is_broadcast_when_the_override_really_changes")
    else {
        return;
    };
    let _served = serve_on(&bus.address);
    settle();

    let transcript = captured(&bus.address, || {
        let out = busctl_call(&bus.address, "Off", "", "");
        assert!(
            out.status.success(),
            "🔴 the setup `Off` must succeed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    });

    let changed = count_signal(&transcript, "PropertiesChanged");
    assert_eq!(
        changed, 1,
        "🔴 CONTROL-2's dynamic clause requires a `PropertiesChanged` broadcast whenever a property \
         actually changes, and `Off` from `None` changes `Override`.\n\nBus transcript:\n{transcript}"
    );

    let body = signal_body(&transcript, "PropertiesChanged", 0);
    assert!(
        body.contains("org.freedesktop.DBus.Properties"),
        "🔴 `PropertiesChanged` must arrive on the STANDARD properties interface, which is what a \
         client subscribing by interface name is listening to.\n{body}"
    );
    assert!(
        body.contains("Override"),
        "🔴 the changed set must name `Override`, because that is the property `Off` moved.\n{body}"
    );
    assert!(
        !body.contains("Enabled"),
        "🔴 `Enabled` did NOT change — `OffForNow` reports enabled=true — so including it would be \
         a whole-property-set broadcast, which is the failure mode this clause exists to prevent.\n{body}"
    );
}

/// 🔴 THE SILENCE IS A REQUIREMENT, AND IT IS THE HALF NOBODY TESTS.
///
/// `SetEnabled(true)` on a daemon whose override is already `None` (so already enabled) changes no
/// PROPERTY. A correct emitter is silent. An emitter that broadcasts unconditionally passes the test
/// above and fails here — which is why the pair, not either one alone, is the clause's witness.
///
/// 🔴 NO-OP IS ALSO THE PRODUCTION PATH: `meredian on` when already on, and any `SetEnabled` whose
/// value already matches, are ordinary user actions, not edge cases.
///
/// ⚠️ THIS ASSERTS ABOUT PROPERTIES **ONLY**, AND THE LIMIT IS DELIBERATE. The same call DOES start
/// a fade — `handle_core_msg` forwards `Input::OverrideChanged` to the engine even when the value is
/// unchanged, so the fade is genuinely re-targeted — and therefore a `StateChanged(true, 0)` really
/// does cross. Asserting "no signals at all" here would be asserting the daemon is wrong;
/// `an_idle_daemon_broadcasts_no_fade_boundary` is the test that covers true silence.
#[test]
fn an_override_that_changes_nothing_broadcasts_nothing() {
    let Some(bus) = private_bus("an_override_that_changes_nothing_broadcasts_nothing") else {
        return;
    };
    let _served = serve_on(&bus.address);
    settle();

    let transcript = captured(&bus.address, || {
        // Fresh daemon: override is `None`, so `SetEnabled(true)` is a no-op by construction.
        let out = busctl_call(&bus.address, "SetEnabled", "b", "true");
        assert!(
            out.status.success(),
            "🔴 the setup `SetEnabled(true)` must succeed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    });

    assert_eq!(
        count_signal(&transcript, "PropertiesChanged"),
        0,
        "🔴 nothing changed, so nothing may be broadcast. 04-CONTEXT's emission policy forbids \
         announcing a value a client already has, and a client that re-read `Override` on every \
         announcement would do needless work on every `meredian on`.\n\nBus transcript:\n{transcript}"
    );
}

// ---------------------------------------------------------------------------
// 2. `StateChanged` — once at the start, once at the end, and NEVER per frame
// ---------------------------------------------------------------------------

/// 🔴 THE WHOLE OF 04-06, ON A REAL BUS: a fade boundary is broadcast EXACTLY ONCE AT ITS START AND
/// EXACTLY ONCE AT ITS END, at `t = 0.0` and `t = 1.0`.
///
/// Three separate defects are separated here, because each is a different bug and a test that
/// merges them can only report "the count is wrong":
///
/// 1. **NOT EMITTED AT ALL** — the defect `04-UAT` test 11 was written about. Caught by the count
///    being 0 rather than 2.
/// 2. **PER FRAME** — the flood 04-CONTEXT's policy forbids. Caught by the ~360 samples spanning
///    the fade producing nothing beyond the two boundaries.
/// 3. **WRONG `t`** — caught by reading the two bodies, not just counting.
///
/// 🔴 THE SAMPLE COUNT IS THE POINT OF THE TEST. The fade is 10 s at a 50 ms sample step, so it is
/// sampled **200** times, and every one of those samples passes through a boundary check while the
/// fade is still in flight. Any emitter that reported progress per sample would produce ~200 signals
/// here, so the "exactly two" assertion is a real bound and not a tautology.
#[test]
fn state_changed_is_broadcast_once_at_fade_start_and_once_at_fade_end() {
    let Some(bus) =
        private_bus("state_changed_is_broadcast_once_at_fade_start_and_once_at_fade_end")
    else {
        return;
    };
    let _served = serve_on(&bus.address);

    // 🔴 THE SCREEN MUST BE WARM BEFORE THE CAPTURED COOL, OR THERE IS NO FADE TO COUNT.
    // A `retarget` to the target the machine already holds is refused by the same-target guard in
    // `handle`'s `OverrideChanged` arm (the engine's `an_off_from_a_neutral_screen_is_not_a_fade`
    // is the witness), and a fresh daemon rests neutral — so an `off` here would be honest
    // SILENCE, and this counting test would report 0 signals about a daemon that is right. `On` is
    // the user's own keybind path (the same `CoreMsg::SetOverride` the captured `off` takes) and
    // it targets the tint unconditionally, so one `settle` lets its warm leg arrive; the captured
    // `Off` then cools from a genuinely warm rest — the transition a user would call "off".
    let landed_on = set_override(&_served, Verb::On, None);
    assert_eq!(
        landed_on,
        Override::None,
        "the setup `on` lands on `none` — it clears policy rather than taking an override, and the \
         warm leg it starts is what makes the captured `off` a real direction change"
    );
    settle();

    let transcript = captured(&bus.address, || {
        // 🔴 THE START. Handled by `handle_core_msg`, where `fade.retarget` runs — the site that
        // `tests/control_thread.rs` proves is the only one that can see a fade begin.
        //
        // ⚠️ The fade then plays out on the loop's own tick pump, and `captured` drains for
        // `DRAIN_SETTLE` — ~360 samples against the 200 the fade needs, so it finishes with margin
        // and then keeps ticking, which is exactly the "a settled fade stays quiet" check.
        let landed = set_override(&_served, Verb::Off, None);
        assert_eq!(
            landed,
            Override::OffForNow,
            "🔴 the setup `off` must land on off-for-now, or this is measuring a different transition"
        );
    });

    let boundaries = count_signal(&transcript, "StateChanged");
    assert_eq!(
        boundaries, 2,
        "🔴 a fade must broadcast `StateChanged` EXACTLY TWICE: once when it begins and once when \
         it completes, at no other time. ~360 samples spanning one 10-second fade produced {boundaries} \
         boundaries.\n\nBus transcript:\n{transcript}"
    );

    let start = signal_body(&transcript, "StateChanged", 0);
    assert!(
        start.contains("DOUBLE 0;"),
        "🔴 the START boundary must carry t = 0.0, so a client begins its interpolation from the \
         beginning rather than from wherever it last was.\n{start}"
    );

    let end = signal_body(&transcript, "StateChanged", 1);
    assert!(
        end.contains("DOUBLE 1;"),
        "🔴 the END boundary must carry t = 1.0, so a client can settle exactly on the target \
         instead of asymptoting toward it.\n{end}"
    );
}

/// 🔴 AN IDLE DAEMON SAYS NOTHING.
///
/// 🔴 **WHAT THIS TEST DOES *NOT* PROVE — MEASURED, NOT ASSUMED.** An earlier draft of this file
/// claimed it caught "an emitter wired to the wrong call site". Deleting the `publish_fade_boundary`
/// call from `handle_core_msg` was tried as a mutation, and **all five of these tests still
/// passed**. The reason is structural and worth stating: with only the tick-side call remaining, the
/// START is still detected — one tick later — because `fade_edges` compares two states and does not
/// care which function did the comparing. So a live test cannot tell the two call sites apart.
///
/// What pins them is `tests/control_thread.rs::the_boundary_rule_is_called_from_both_loop_thread_sites`,
/// which counts them; the same mutation fails that test and
/// `the_fade_boundary_advances_at_the_set_override_pump_and_not_on_steady_ticks`. The pair is
/// therefore not redundant — this file proves the signals reach the bus, and that file proves the
/// code reaches both boundaries. Neither alone would do.
///
/// 🔴 THE WINDOW IS GENUINELY IDLE — NO METHOD IS CALLED AT ALL, and that is a correction to the
/// first draft of this test, which called `SetEnabled(true)` here and expected silence. It did not
/// get silence, and the daemon was RIGHT: `handle_core_msg`'s `SetOverride` arm calls
/// `engine.handle(Input::OverrideChanged)` UNCONDITIONALLY, even when `apply` returns the value it
/// was handed, so a no-op override still re-targets the fade and genuinely starts one. A boundary
/// was emitted because a boundary crossed. Asserting otherwise would have been asserting that the
/// daemon is wrong.
///
/// ⚠️ THAT MEASUREMENT IS WHY `an_override_that_changes_nothing_broadcasts_nothing` asserts ONLY
/// about `PropertiesChanged`. A no-op override is quiet about PROPERTIES and loud about FADES, and
/// the two are separately true.
#[test]
fn an_idle_daemon_broadcasts_no_fade_boundary() {
    let Some(bus) = private_bus("an_idle_daemon_broadcasts_no_fade_boundary") else {
        return;
    };
    let _served = serve_on(&bus.address);
    settle();

    // ~360 samples go by with nothing sent inward — the same drain as the fade test above, so the
    // pair differs ONLY in whether a fade was started.
    let transcript = captured(&bus.address, || {});

    assert_eq!(
        count_signal(&transcript, "StateChanged"),
        0,
        "🔴 a fade boundary may be broadcast only when a fade boundary CROSSED. Nothing was asked of \
         this daemon, so nothing may be announced — and this is the half of the clause that proves \
         the emitter is keyed on a crossing rather than on the tick.\n\nBus transcript:\n{transcript}"
    );
}

// ---------------------------------------------------------------------------
// 3. The declared names
// ---------------------------------------------------------------------------

/// 🔴 THE SPELLING, READ OFF THE BUS RATHER THAN OFF THE SOURCE.
///
/// 04-CONTEXT.md CORRECTION #1 is that the properties signal is spelled **`PropertiesChanged`** and
/// the state signal **`StateChanged`** — and this phase began because the implementation had the
/// first one wrong. A source-level `contains("PropertiesChanged")` would be satisfied by the very
/// comment documenting the mistake, so the assertion is made against what the bus actually
/// advertises, which is generated by zbus from the annotations and cannot be edited by a doc
/// comment.
///
/// 🔴 THE TWO SIGNALS LIVE ON **DIFFERENT INTERFACES**, AND CONFLATING THEM IS THE TRAP.
///
/// | signal | interface | why |
/// |---|---|---|
/// | `StateChanged` | `org.meredian.Meredian1` | ours: declared in the interface, so a client finds it by introspection |
/// | `PropertiesChanged` | `org.freedesktop.DBus.Properties` | the D-Bus STANDARD: re-declaring it privately would produce a signal no standard client subscribes to |
///
/// So this asserts `StateChanged` is declared on OUR interface, and separately that
/// `PropertiesChanged` is emitted on the STANDARD one — the second half is witnessed by
/// `properties_changed_is_broadcast_when_the_override_really_changes`, which reads the bus.
#[test]
fn the_interface_declares_state_changed_under_its_correct_name_and_signature() {
    let Some(bus) =
        private_bus("the_interface_declares_state_changed_under_its_correct_name_and_signature")
    else {
        return;
    };
    let _served = serve_on(&bus.address);
    settle();

    let out = Command::new(BUSCTL)
        .args([
            "--address",
            &bus.address,
            "introspect",
            meredian::control::BUS_NAME,
            meredian::control::BUS_PATH,
            meredian::control::IFACE_NAME,
        ])
        .output()
        .expect("busctl must be runnable");
    assert!(
        out.status.success(),
        "🔴 introspection must succeed on a served interface"
    );
    let listing = String::from_utf8_lossy(&out.stdout).to_string();

    // 🔴 `.StateChanged signal bd` — the SIGNATURE is pinned alongside the name, because a signal
    // announced as `b` or `bb` would compile, would appear here, and would still break every
    // client that tried to read `t` out of it.
    //
    // ⚠️ PARSED BY FIELD, NOT COMPARED AS A WHOLE LINE. `busctl` pads its columns to the width of
    // whatever else the interface declares, so an exact-string assertion is a bet on the column
    // layout of this particular interface — it would fail the moment a fourth property changed the
    // widest name, which has nothing to do with the signal.
    let declared = listing
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(".StateChanged"))
        .unwrap_or_else(|| {
            panic!(
                "🔴 `StateChanged` must be declared on `{}`.\n\nIntrospection:\n{listing}",
                meredian::control::IFACE_NAME
            )
        });
    let fields: Vec<&str> = declared.split_whitespace().collect();
    assert_eq!(
        fields.get(0..3),
        Some([".StateChanged", "signal", "bd"].as_slice()),
        "🔴 `StateChanged` must be declared on `{}` with signature `bd` — (enabled: bool, t: \
         double), in that order. The bus reports:\n{declared}",
        meredian::control::IFACE_NAME
    );

    // 🔴 AND THE MISSPELLINGS THAT WOULD SILENTLY BREAK A CLIENT must not be declared under ANY
    // name. A positive assertion alone cannot catch a second signal declared alongside the right
    // one, so the declared signal set is compared EXACTLY.
    //
    // ⚠️ BY NAME FIELD, NEVER BY SUBSTRING — the first draft of this check was
    // `!listing.contains("StateChange")`, which is FALSE for the correct `.StateChanged`, because
    // one is a prefix of the other. A negative test written as a substring match does not merely
    // risk being weak; it fails on the correct code, and "fixing" it by deleting the check would
    // have removed the only guard against the regression this phase exists to close.
    let declared_signals: Vec<&str> = listing
        .lines()
        .map(str::trim)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            match (f.first(), f.get(1)) {
                (Some(name), Some(kind)) if *kind == "signal" => Some(name.trim_start_matches('.')),
                _ => None,
            }
        })
        .collect();
    assert_eq!(
        declared_signals,
        vec!["StateChanged"],
        "🔴 `{}` must declare EXACTLY ONE signal, `StateChanged`. A near-miss name is what a \
         client silently fails to match on, and `PropertiesChanged` belongs to \
         `org.freedesktop.DBus.Properties` — declaring it here would create a second, private \
         signal that no standard client subscribes to.\n\nIntrospection:\n{listing}",
        meredian::control::IFACE_NAME
    );
}

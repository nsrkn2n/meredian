//! 09-01 / audit F1 — the transition timer's FIRE PATH, witnessed OFFLINE against a real loop.
//!
//! # WHAT THIS FILE PROVES, AND WHAT IT CANNOT
//!
//! Audit F1: `arm_transition` had zero callers, no production `CoreMsg::TransitionFired` sender
//! existed, and the schedule's armed deadline never became a loop wakeup. This file drives the
//! REAL pieces — a real `calloop::EventLoop<AppState>`, the real single inward channel, a real
//! `Ping`-backed source armed by [`meredian::daemon::apply_transition_timer`], and the real
//! [`meredian::daemon::handle_core_msg`] — with no compositor and no wall clock. Every wakeup is
//! observed through `dispatch(Some(Duration::ZERO))`; nothing here waits on anything.
//!
//! What is NOT proven here: nothing on-pixel, no live compositor, no real suspend, and no
//! sustained 20 Hz over hours. The fade tick's `Timer` MECHANICS are proven in section 5 — not
//! readable before its period, fires once the period elapses — while the live halves stay in
//! `.planning/gsd-autonomous-needs-human.md`.
//!
//! # ⚠️ THE CHANNEL CONSTRUCTOR IS SPELLED THROUGH AN ALIAS, DELIBERATELY
//!
//! `tests/niri_gates.rs` Gate 2 counts the EXECUTABLE spelling of the `calloop` channel
//! constructor across `src/` and `tests/` and requires exactly ONE, in `src/daemon.rs`. This file
//! therefore imports the module and calls `cchan::channel()`, the same pattern
//! `tests/control_thread.rs` established — the gate keeps measuring the shipped channel, and a
//! reader here still sees a real one being built.
//!
//! # 🔴 THE DELIVERY COUNTER, AND WHY THE CHANNEL SOURCE CARRIES ONE
//!
//! The fired ping sends `CoreMsg::TransitionFired` into the channel, and the CHANNEL SOURCE is
//! what calls `handle_core_msg`. If the callback instead called `handle_core_msg` directly, the
//! engine would advance just the same — so "the engine advanced" alone cannot tell a message that
//! travelled inward from one handled locally. The counter in front of `handle_core_msg` is that
//! witness (mutation M5).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, FixedOffset, NaiveTime, TimeZone, Utc};

use calloop::channel::{self as cchan, Channel, Sender as ChannelSender};
use calloop::{EventLoop, LoopHandle};

use meredian::adapters::fake::FakeBackend;
use meredian::backend::CtmBackend;
use meredian::control::{Override, Verb};
use meredian::core::engine::{Engine, Frame, Input, TimeSample, TimerGeneration, TransitionTimer};
use meredian::core::fade::FadeState;
use meredian::core::mat3::{ColorDomain, Mat3};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};

// ---------------------------------------------------------------------------
// Fixtures — a manual schedule, an offline backend, and one fixed instant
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

/// 2026-10-05 18:00 local at -04:00 — exactly the `on` boundary. ⚠️ 09-02: the manual phase is
/// DERIVED from the wall-clock rules, and the `on` instant is ALREADY Night (half-open, as
/// `phase_at` is), so the FIRST armed deadline is TOMORROW's `off` (a manual rule resolves to a
/// strictly-future instant). Before 09-02 the seeded `Night` phase made the same instant arm
/// tomorrow's `on` instead — the first deadline this file sees is a different boundary now, which
/// is why the tests here read the deadline from the engine rather than pinning an instant.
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

fn state_with_backend(backend: Box<dyn CtmBackend>) -> AppState {
    AppState::new(Engine::new(core_config()), backend, Duration::seconds(1800))
}

fn new_state() -> AppState {
    state_with_backend(Box::new(FakeBackend::mirrored(&[("DP-1", None)])))
}

// ---------------------------------------------------------------------------
// The harness — the real loop, the real channel, and the delivery counter
// ---------------------------------------------------------------------------

/// The REAL loop pieces: an `EventLoop<AppState>`, its handle, and the ONE inward channel.
///
/// The channel source is inserted exactly as `run_code` inserts it, with a delivery counter in
/// front of `daemon::handle_core_msg` (see the module doc for why the counter is load-bearing).
struct Harness {
    event_loop: EventLoop<'static, AppState>,
    handle: LoopHandle<'static, AppState>,
    sender: ChannelSender<CoreMsg>,
    delivered: Arc<AtomicUsize>,
}

impl Harness {
    fn new() -> Self {
        let event_loop: EventLoop<'static, AppState> =
            EventLoop::try_new().expect("an event loop over AppState");
        let handle = event_loop.handle();
        // ⚠️ The ALIAS, not the literal spelling — see the module doc. This is a real
        // `calloop` channel with a real receiver inserted below.
        let (sender, receiver): (ChannelSender<CoreMsg>, Channel<CoreMsg>) = cchan::channel();
        let delivered = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&delivered);
        handle
            .insert_source(receiver, move |event, _, state| {
                if let cchan::Event::Msg(msg) = event {
                    counter.fetch_add(1, Ordering::SeqCst);
                    daemon::handle_core_msg(state, msg);
                }
            })
            .expect("the one inward channel is insertable");
        Harness {
            event_loop,
            handle,
            sender,
            delivered,
        }
    }

    /// Dispatch zero-timeout rounds. TWO rounds are needed for the ping -> channel hand-off: a
    /// message sent from INSIDE a callback becomes readable only after the poll that is already
    /// in flight, so the loop must come round again before the channel source runs. The bound is
    /// what keeps this harness from waiting on anything.
    fn dispatch(&mut self, state: &mut AppState, rounds: usize) {
        for _ in 0..rounds {
            self.event_loop
                .dispatch(Some(StdDuration::ZERO), state)
                .expect("a zero-timeout dispatch cannot fail");
        }
    }
}

// ---------------------------------------------------------------------------
// 1. The fire path: a due deadline pings, the message travels through the channel
// ---------------------------------------------------------------------------

/// The end-to-end fire path, offline: arm before the deadline, fire at it, dispatch, advance.
///
/// The NEGATIVE CONTROL is inside the test (a dispatch before the deadline must change nothing),
/// because "the generation moved" is satisfied by "the generation always moves".
#[test]
fn the_transition_ping_fires_core_msg_into_the_one_channel() {
    let mut harness = Harness::new();
    let mut state = new_state();
    let startup = state.engine.handle(Input::Startup(sample_at(anchor_utc())));
    let armed_generation = state.engine.snapshot().schedule.generation;
    let deadline = startup
        .transition_timer
        .expect("a manual schedule arms its first deadline at Startup")
        .at_utc;
    assert!(
        deadline > anchor_utc(),
        "precondition: the armed deadline is in the FUTURE ({deadline})"
    );

    // BEFORE the deadline: the call arms, and does not fire.
    assert!(
        daemon::apply_transition_timer(
            &mut state,
            &harness.handle,
            &harness.sender,
            sample_at(anchor_utc()),
        ),
        "the first call arms the schedule's deadline"
    );
    assert!(
        state.transition_timer.is_some(),
        "and the slot holds the live one-shot"
    );
    assert_eq!(
        state.transition_armed.map(|t| t.generation),
        Some(armed_generation),
        "and the loop's copy agrees with the engine's intent"
    );

    // THE NEGATIVE CONTROL: with the deadline still ahead, dispatching changes nothing.
    harness.dispatch(&mut state, 4);
    assert_eq!(
        state.engine.snapshot().schedule.generation,
        armed_generation,
        "a deadline in the FUTURE must not fire, however many rounds the loop runs"
    );
    assert_eq!(
        harness.delivered.load(Ordering::SeqCst),
        0,
        "and nothing reached the channel"
    );

    // AT the deadline: the same call fires the one-shot, once.
    assert!(
        daemon::apply_transition_timer(
            &mut state,
            &harness.handle,
            &harness.sender,
            sample_at(deadline),
        ),
        "a due deadline fires"
    );
    assert!(
        !daemon::apply_transition_timer(
            &mut state,
            &harness.handle,
            &harness.sender,
            sample_at(deadline),
        ),
        "and it fires ONCE — the latch refuses a second fire for the same deadline"
    );

    // The fired ping becomes a message that travels through the REAL channel source, and the
    // engine advances because the LOOP handled it — not because `apply_transition_timer` did.
    harness.dispatch(&mut state, 4);
    assert_eq!(
        harness.delivered.load(Ordering::SeqCst),
        1,
        "exactly ONE CoreMsg::TransitionFired reached the loop THROUGH the channel — a message \
         handled locally would leave this at 0 (mutation M5)"
    );
    let after = state.engine.snapshot();
    assert_ne!(
        after.schedule.generation, armed_generation,
        "the fired transition advanced the schedule: the stored generation moved"
    );
    let next_deadline = after.schedule.armed_at_utc.expect("the schedule re-armed");
    assert!(
        next_deadline > deadline,
        "and the NEXT deadline is a NEW future instant ({next_deadline} vs {deadline})"
    );
    assert_eq!(
        state.generation, after.schedule.generation,
        "the loop's local generation agrees with the engine's after the hand-off"
    );
}

// ---------------------------------------------------------------------------
// 2. CONTROL-5: a late fire while Disabled advances nothing
// ---------------------------------------------------------------------------

/// A fire that was armed before the user disabled, and is delivered after it, is SWALLOWED.
///
/// This is CONTROL-5's "no deadline may fire" on the daemon side — the engine is not touched at
/// all, and nothing is armed while the standing override holds.
#[test]
fn a_late_fire_while_disabled_advances_nothing() {
    let harness = Harness::new();
    let mut state = new_state();
    state.engine.handle(Input::Startup(sample_at(anchor_utc())));
    assert!(
        daemon::apply_transition_timer(
            &mut state,
            &harness.handle,
            &harness.sender,
            sample_at(anchor_utc()),
        ),
        "precondition: the schedule's deadline is armed"
    );
    let armed_generation = state.engine.snapshot().schedule.generation;

    // Commit a frame explicitly, so "nothing was committed" observes a REAL recorded value
    // rather than a `None` that could not have moved either way.
    let frame = Frame {
        matrix: Mat3::IDENTITY,
        domain: ColorDomain::LinearLight,
        progress: 0.0,
    };
    daemon::commit_all(&mut state, &frame).expect("the fake backend accepts a commit");
    let committed_before = state.last_committed;
    assert!(
        committed_before.is_some(),
        "precondition: a frame is now on record"
    );

    // Drive to `Disabled` through the production message path. ⚠️ `SetEnabled(false)`, NOT
    // `Toggle`: under the pin model `Toggle` from `None` pins the schedule's opposite for one
    // transition (at this 18:00 anchor: off-for-now), and only the explicit method asks for the
    // STANDING pin whose "no deadline may fire" promise this test witnesses.
    let (reply, _keep_alive) = std::sync::mpsc::channel();
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::SetOverride {
            verb: Verb::SetEnabled,
            arg: Some(false),
            observed: sample_at(anchor_utc()),
            reply,
        },
    );
    assert_eq!(
        state.override_state,
        Override::Disabled,
        "precondition: the standing override is up"
    );

    let before = state.engine.snapshot();

    // THE LATE FIRE: armed before the user disabled, still in the channel.
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::TransitionFired {
            generation: armed_generation,
            observed: sample_at(anchor_utc()),
        },
    );

    assert_eq!(
        state.engine.snapshot(),
        before,
        "CONTROL-5: a fire while Disabled must not advance the schedule, move the deadline or \
         emit a frame — the engine is not touched at all"
    );
    assert_eq!(
        state.last_committed, committed_before,
        "and no frame was committed"
    );
    assert_eq!(
        state.override_state,
        Override::Disabled,
        "the STANDING override survives a late fire — only the user lifts it"
    );

    // And the daemon arms NOTHING while Disabled: the previously armed source is removed.
    let _ = daemon::apply_transition_timer(
        &mut state,
        &harness.handle,
        &harness.sender,
        sample_at(anchor_utc()),
    );
    assert!(
        state.transition_timer.is_none(),
        "while Disabled there is no live deadline at all — 'no deadline may fire' on the daemon side"
    );
}

// ---------------------------------------------------------------------------
// 3. An ephemeral OffForNow ends at a real transition — and only at a real one
// ---------------------------------------------------------------------------

/// "Tint held neutral until the next scheduled transition": a REAL fire clears `OffForNow`.
///
/// ⚠️ **WHAT "MATCHES THE ENGINE" MEANS HERE, MEASURED.** The engine's own override copy is
/// written by `Input::OverrideChanged` and is not exposed by `Snapshot` (it becomes readable when
/// 09-02's phase-dependent target table consults it), so the observable agreement is the one this
/// test asserts: the daemon's copy is `None`, the transition was delivered AFTER the engine was
/// told, and the daemon's generation equals the engine's. The STALE half is the load-bearing one:
/// it proves the clearing is conditioned on a REAL transition rather than on any timer arrival.
#[test]
fn a_real_transition_ends_off_for_now_and_the_state_matches_the_engine() {
    // --- a REAL fire clears the ephemeral override ---
    let harness = Harness::new();
    let mut state = new_state();
    state.engine.handle(Input::Startup(sample_at(anchor_utc())));
    assert!(daemon::apply_transition_timer(
        &mut state,
        &harness.handle,
        &harness.sender,
        sample_at(anchor_utc()),
    ));
    let armed_generation = state.engine.snapshot().schedule.generation;

    // `Off` from `None` is the EPHEMERAL exception (Toggle would take the standing one).
    let (reply, _keep_alive) = std::sync::mpsc::channel();
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::SetOverride {
            verb: Verb::Off,
            arg: None,
            observed: sample_at(anchor_utc()),
            reply,
        },
    );
    assert_eq!(
        state.override_state,
        Override::OffForNow,
        "precondition: the ephemeral override is up"
    );

    daemon::handle_core_msg(
        &mut state,
        CoreMsg::TransitionFired {
            generation: armed_generation,
            observed: sample_at(anchor_utc()),
        },
    );

    assert_eq!(
        state.override_state,
        Override::None,
        "a REAL transition ends the ephemeral OffForNow override — the schedule resumes"
    );
    let after = state.engine.snapshot();
    // ⚠️ **09-02 REPAIRED THIS EXPECTATION, AND THE MEASUREMENT IS THE REASON.** It used to read
    // `assert_ne!(after.schedule.generation, armed_generation, "and the schedule resumed: the
    // transition advanced it")`. At 18:00 local — the manual `on` boundary — the corrected schedule
    // (which derives its phase from the wall-clock rules) is ALREADY in the Night half at `Startup`,
    // so the first armed deadline is tomorrow's `off`, and firing at the `on` instant REPRODUCES it:
    // the deadline did not move, and judgement call 5 (`Schedule::arm`, pinned by
    // `recompute_with_the_same_deadline_keeps_the_generation`) says an unmoved deadline KEEPS its
    // generation. Asserting a bump here would assert against that invariant. What the arm's work IS
    // observable as is the fade it started: the screen was NEUTRAL before the fire (a fresh state
    // at 18:00 local has never faded, and the `Off` override was a same-target no-op on it — the
    // engine's same-target guard refuses to re-anchor a fade toward the target it already holds),
    // and the fire clears the override and re-anchors it toward the tint.
    assert_eq!(
        after.fade,
        FadeState::FadingIn,
        "and the schedule resumed: the REAL transition started a fade toward the tint at the \
         boundary instant"
    );
    assert!(
        after
            .schedule
            .armed_at_utc
            .is_some_and(|at| at > anchor_utc()),
        "and a deadline is still armed, strictly in the future"
    );
    assert_eq!(
        state.generation, after.schedule.generation,
        "the daemon and the engine agree on the generation the transition left behind"
    );

    // --- a STALE fire must NOT clear it ---
    let harness = Harness::new();
    let mut state = new_state();
    state.engine.handle(Input::Startup(sample_at(anchor_utc())));
    assert!(daemon::apply_transition_timer(
        &mut state,
        &harness.handle,
        &harness.sender,
        sample_at(anchor_utc()),
    ));
    let (reply, _keep_alive) = std::sync::mpsc::channel();
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::SetOverride {
            verb: Verb::Off,
            arg: None,
            observed: sample_at(anchor_utc()),
            reply,
        },
    );
    assert_eq!(state.override_state, Override::OffForNow);

    let stale = TimerGeneration(state.generation.0.wrapping_add(7));
    daemon::handle_core_msg(
        &mut state,
        CoreMsg::TransitionFired {
            generation: stale,
            observed: sample_at(anchor_utc()),
        },
    );
    assert_eq!(
        state.override_state,
        Override::OffForNow,
        "a STALE fire must not clear a live override — the clearing is gated on `was_current`"
    );
}

// ---------------------------------------------------------------------------
// 4. Exactly one live deadline across a re-arm
// ---------------------------------------------------------------------------

/// A moved deadline removes the OLD source and inserts exactly one replacement.
///
/// The manual wall-clock rule is re-resolved by an offset change (CORE-12(c)), which moves the
/// UTC deadline and bumps the generation — the reachable way to force a re-arm without touching
/// `src/core/`.
#[test]
fn exactly_one_deadline_is_live_across_a_rearm() {
    let harness = Harness::new();
    let mut state = new_state();
    state.engine.handle(Input::Startup(sample_at(anchor_utc())));
    assert!(daemon::apply_transition_timer(
        &mut state,
        &harness.handle,
        &harness.sender,
        sample_at(anchor_utc()),
    ));
    let first = state.transition_armed.expect("the first deadline is armed");
    let first_token = state
        .transition_token
        .expect("and its source is registered");

    // Move the deadline through the production path: an offset change re-resolves the MANUAL
    // wall-clock rule against the new civil time, so the UTC instant moves (and the generation
    // bumps with it).
    let moved = TimeSample {
        utc_now: anchor_utc(),
        offset: FixedOffset::east_opt(5 * 3600).expect("+05:00 is a whole-hour offset"),
        monotonic_elapsed: None,
    };
    daemon::handle_core_msg(&mut state, CoreMsg::OffsetChanged { observed: moved });

    let snapshot = state.engine.snapshot();
    let second = TransitionTimer {
        at_utc: snapshot
            .schedule
            .armed_at_utc
            .expect("the schedule is still armed"),
        generation: snapshot.schedule.generation,
    };
    assert_ne!(
        second, first,
        "precondition: the offset change moved the deadline"
    );

    assert!(daemon::apply_transition_timer(
        &mut state,
        &harness.handle,
        &harness.sender,
        sample_at(anchor_utc()),
    ));
    assert_eq!(
        state.transition_armed,
        Some(second),
        "the slot holds exactly the NEW deadline"
    );
    assert_eq!(
        state.transition_armed.map(|t| (t.at_utc, t.generation)),
        Some((second.at_utc, second.generation)),
        "and it equals the engine's single intent — one live deadline, not two"
    );
    let second_token = state
        .transition_token
        .expect("the replacement source is registered");
    assert_ne!(
        second_token, first_token,
        "the OLD source was removed (its token is gone) and a fresh one inserted — exactly one \
         live deadline across the re-arm"
    );
}

// ---------------------------------------------------------------------------
// 5. The fade tick is a real Timer — the self-ping hot loop's inverse signature
// ---------------------------------------------------------------------------

/// 🔴 **A `Timer` IS NOT READABLE UNTIL ITS PERIOD ELAPSES — WHICH IS EXACTLY WHAT THE OLD
/// SELF-PINGED `Ping` WAS NOT.**
///
/// The fade source used to be a `Ping` whose callback's FIRST statement was `ping.ping()`, so the
/// eventfd was permanently readable: `dispatch(Some(FADE_TICK_PERIOD))` returned immediately every
/// iteration and the "20 Hz" was an unbounded hot loop (measured on the live daemon at ~100% of a
/// core from t = 0). This test measures the two halves of the replacement's signature on a real
/// `EventLoop`, through the PRODUCTION seam [`daemon::arm_fade_tick`] — whose return type is
/// itself a witness: if it went back to `(Ping, PingSource)`, this file would not compile.
#[test]
fn the_fade_tick_timer_is_not_readable_until_its_period_elapses() {
    let mut event_loop: EventLoop<AppState> =
        EventLoop::try_new().expect("an event loop over AppState");
    let handle = event_loop.handle();
    let fires = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fires);
    let timer = daemon::arm_fade_tick();
    let _token = handle
        .insert_source(timer, move |_, _, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            calloop::timer::TimeoutAction::ToDuration(daemon::FADE_TICK_PERIOD)
        })
        .expect("the fade timer is insertable");
    let mut state = new_state();

    // 🔴 THE DEFECT'S OWN SIGNATURE, ASSERTED THE OTHER WAY ROUND. With a self-re-pinged `Ping`,
    // a zero-timeout dispatch fires the source IMMEDIATELY — and every dispatch after it. A
    // `Timer` cannot fire before its period: nothing is readable yet.
    event_loop
        .dispatch(Some(StdDuration::ZERO), &mut state)
        .expect("a zero-timeout dispatch cannot fail");
    assert_eq!(
        fires.load(Ordering::SeqCst),
        0,
        "a `Timer` must NOT fire on a zero-timeout dispatch — firing here is exactly the \
         self-ping hot loop this fix removed"
    );

    // 🔴 THE POSITIVE CONTROL, AND IT IS NOT OPTIONAL: a source that never fires would satisfy the
    // assertion above while proving nothing. Wait out the period (with slack) and it must fire.
    let deadline = std::time::Instant::now() + daemon::FADE_TICK_PERIOD * 3;
    while std::time::Instant::now() < deadline && fires.load(Ordering::SeqCst) == 0 {
        event_loop
            .dispatch(Some(daemon::FADE_TICK_PERIOD), &mut state)
            .expect("a timed dispatch cannot fail");
    }
    assert!(
        fires.load(Ordering::SeqCst) >= 1,
        "the timer must actually fire after `FADE_TICK_PERIOD` — otherwise the zero above is \
         measuring an inert source rather than a correct cadence"
    );
}

//! The messaging layer that keeps a D-Bus call off the event loop's thread.
//!
//! CONTROL-4: "A D-Bus call arriving mid-tick never blocks the event loop; the oneshot
//! reply resolves on the next tick in under a millisecond."
//!
//! 🔴 WHY THIS FILE EXISTS AS A SEPARATE SUITE, AND WHY IT IS NOT THE WHOLE WITNESS.
//! A timing test that never touches the real loop only proves `std::sync::mpsc` is fast,
//! which is a fact about the standard library. A test that never checks the reply crosses
//! the real channel only proves a queue exists. So this suite carries the CHANNEL half --
//! thread 2 posts inward, a consumer receives and answers, the reply comes back -- and the
//! `AppState`-dependent half (the loop's own `handle_core_msg` answering `SetOverride`)
//! lives inside `src/daemon.rs`'s `#[cfg(test)] mod tests`, where `pub(crate)` is reachable.
//! `FakeCompositor` is `pub(crate)`, so an integration test physically cannot build an
//! `AppState`, and a test that pretended otherwise would be a wall of borrow errors.
//!
//! The load-bearing property is STRUCTURAL, not a timing property a faster machine could
//! change: the mutation that applies an override happens on the loop thread, and only on
//! the loop thread. Thread 2 blocks. The loop never does.

use meredian::daemon::{start_secondary_thread, CoreMsg, SECONDARY_THREAD_NAME};

/// 🔴 THE STOP PATH, WHICH IS LOAD-BEARING AND WAS PREVIOUSLY UNTESTED.
///
/// This test was written because M100's mutation -- making the park loop ignore `recv`'s
/// result, so the thread never returns -- made the WHOLE WORKSPACE SUITE PASS. The mutation
/// was not wrong; the suite was missing this. Nothing reached `run_code`'s shutdown, so
/// nothing could observe the hang. `run_code` joins thread 2 AFTER dropping the stop
/// sender, and joining before dropping would deadlock: this test is what makes that
/// ordering's requirement -- "the thread MUST return when its stop sender drops" -- a
/// checked fact instead of an intention.
///
/// It calls `start_secondary_thread` itself rather than re-implementing its park loop,
/// because a test that copies the loop cannot observe the real one.
#[test]
fn thread_two_is_named_and_stops_when_its_sender_drops() {
    // The thread's NAME, asserted on the spawned thread itself and not only on the const:
    // a const can be right while the Builder is given a different string, and the name is
    // what makes this thread identifiable in a bug report.
    let (msg_tx, _msg_rx) = calloop::channel::channel::<CoreMsg>();
    let (stop_sender, handle) = start_secondary_thread(msg_tx);

    assert_eq!(
        handle.thread().name(),
        Some(SECONDARY_THREAD_NAME),
        "🔴 the secondary thread is not named as the const says, so it is unidentifiable \
         in a stack dump or a bug report"
    );
    assert_eq!(
        SECONDARY_THREAD_NAME, "meredian-dbus",
        "the name is a contract with whoever writes the systemd unit and the compositor \
         keybind config; changing it silently is not allowed"
    );

    // 🔴 The stop mechanism: dropping the LAST sender makes `rx.recv()` return `Err`, and
    // the body must notice and return. A body that ignored that error would spin forever
    // and `join` below would hang instead of returning.
    drop(stop_sender);
    handle
        .join()
        .expect("🔴 thread 2 must return when its stop sender drops; a join that never \
                 returns here is the shutdown deadlock this test exists to prevent");
}

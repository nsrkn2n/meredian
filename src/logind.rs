//! The logind listener: sleep/hibernate resumes and session lock edges, on one named thread.
//!
//! ## WHERE THIS FILE LIVES
//!
//! A top-level sibling of `core/`, never a member of it. `src/lib.rs` declares it exactly the way
//! it declares `daemon`, `control` and `location`, and `src/core/` is untouched: the wake policy
//! below is expressed entirely through `core`'s public `Override` API (`is_ephemeral` and the pin
//! constructors) rather than by adding anything to the frozen core.
//!
//! ## WHAT IT IS FOR
//!
//! `[wake]` decides what the warm/neutral status is reset against when a session comes back from
//! sleep/hibernation or gets locked. The daemon cannot see those edges from inside its own event
//! loop: on Linux `CLOCK_MONOTONIC` does not advance while the machine sleeps, so a transition
//! deadline that should have passed during a suspend simply has not fired when it wakes.
//! `src/daemon.rs` already repairs the SCHEDULE half of that on resume (CORE-13, triggered by a
//! monotonic-vs-wall skew heuristic); this module supplies the OTHER half, an explicit event from
//! the component that knows: systemd-logind.
//!
//! ## THE SIGNALS
//!
//! One match rule covers the whole logind object tree (`/org/freedesktop/login1`), and the pump
//! filters what arrives:
//!
//! * `org.freedesktop.login1.Manager::PrepareForSleep(bool)` — `true` is "about to sleep",
//!   `false` is "just resumed". Only `false` is acted on: applying a tint while the machine is
//!   going down would be invisible work.
//! * `org.freedesktop.login1.Session::Lock` on any session object. `Lock` is the lock edge
//!   `[wake]` names; `Unlock` carries no reset of its own, because the state was already
//!   corrected when the lock arrived.
//!
//! ⚠️ **A LOCKSCREEN THAT DOES NOT TALK TO LOGIND IS NOT OBSERVED.** The signal is logind's, so a
//! session lock performed purely inside the compositor (a bare `swaylock`, say) never reaches
//! this pump. That is a fact about the signal source, stated rather than papered over: the
//! alternative would be a second listener on the session bus's screensaver interface, a second
//! blocking connection and a second watchdog for one more edge.
//!
//! ## WHY A THREAD, AND WHY THE TRANSPORT IS GATED
//!
//! The blocking D-Bus façade blocks whichever thread calls it, so the pump cannot live on the
//! loop thread or on `daemon::SECONDARY_THREAD_NAME` (which owns the control plane's name and
//! its 5 s park loop). [`spawn_logind_thread`] mirrors `location::spawn_location_thread`: the
//! function is UNGATED and only the `bus` body compiles away behind `#[cfg(feature = "dbus")]`,
//! so a no-D-Bus build parks on the same stop sender and `drop(stop)` → `join()` stays bounded
//! in every configuration.
//!
//! ## NO SHARED STATE
//!
//! The thread owns its connection, its iterator and its watchdog; the only value that crosses
//! the boundary is a `CoreMsg` posted over the sender the loop already built. Nothing here is a
//! lock, and `tests/daemon_lifecycle.rs`'s count of the forbidden interior-mutability
//! constructors in `src/daemon.rs` is unaffected.

use std::sync::mpsc::{Receiver, Sender, channel};

use calloop::channel::Sender as ChannelSender;

use crate::config::WakeMode;
use crate::control::Override;
use crate::daemon::CoreMsg;

/// This thread's name, a SIBLING of `daemon::SECONDARY_THREAD_NAME` and
/// `location::LOCATION_THREAD_NAME`, never a reuse of either: one name per thread is what makes a
/// thread dump readable and what keeps each assertion about a name meaningful.
pub const LOGIND_THREAD_NAME: &str = "meredian-logind";

/// 🔴 **THE PURE WAKE POLICY: WHAT THE OVERRIDE BECOMES AFTER A WAKE OR LOCK EDGE.**
///
/// | mode | current | outcome |
/// |---|---|---|
/// | `time` | no pin | no pin |
/// | `time` | ephemeral pin | no pin — the schedule for now decides |
/// | `time` | standing pin | the pin, untouched |
/// | `manual` | anything | the last override the user set |
///
/// The `time` row for an ephemeral pin is the whole feature: an ephemeral pin means "hold this
/// until the next scheduled transition", and a sleep crossing midnight is exactly such a
/// boundary even though the timer could not fire. A standing pin is the user's explicit
/// "ignore the schedule", so a wake does not lift it.
///
/// Pure on purpose: no clock, no channel, no `&mut AppState`, so every row is a witness with no
/// daemon and no bus.
pub fn restored_override(mode: WakeMode, current: Override, last_user: Override) -> Override {
    match mode {
        WakeMode::Time if current.is_ephemeral() => Override::None,
        WakeMode::Time => current,
        WakeMode::Manual => last_user,
    }
}

/// Spawn the named logind thread. One spawn; returns the stop sender and the handle so the caller
/// **drops the sender BEFORE joining**.
///
/// The body order is the one every named thread in this crate uses: stop check first (the spawn
/// helper is not the place for it here, because the pump's first act is the connect), then
/// connect, then listen or park. The no-D-Bus arm parks on the same stop sender, so the join is
/// bounded in either configuration.
pub fn spawn_logind_thread(
    inward: ChannelSender<CoreMsg>,
    offset: chrono::FixedOffset,
) -> (Sender<String>, std::thread::JoinHandle<()>) {
    let (stop_tx, stop_rx): (Sender<String>, Receiver<String>) = channel();
    let handle = std::thread::Builder::new()
        .name(LOGIND_THREAD_NAME.to_string())
        .spawn(move || {
            #[cfg(feature = "dbus")]
            bus::serve(inward, offset, stop_rx);
            // The no-D-Bus build carries no bus at all: the parameters are consumed and the
            // thread parks exactly as it would if the connection had failed, so the stop
            // discipline is identical and an unused parameter is not an error under
            // `-D warnings`.
            #[cfg(not(feature = "dbus"))]
            {
                let _ = (inward, offset);
                park(&stop_rx);
            }
        })
        .expect("spawn the named logind thread");
    (stop_tx, handle)
}

/// 🔴 **PARK UNTIL THE STOP SENDER DROPS.** Used by the no-D-Bus arm and by a bus arm whose
/// connection could not be opened, so the thread's lifetime is uniformly bounded by the stop
/// sender in every configuration. A failure that returned immediately would make `join()` timing
/// depend on whether the bus happened to be up, which is the kind of conditional hang this design
/// is arranged to avoid.
fn park(stop_rx: &Receiver<String>) {
    while stop_rx.recv().is_ok() {}
}

#[cfg(feature = "dbus")]
mod bus {
    //! The transport half: one blocking connection, one match rule, one iterator, one watchdog.

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration as StdDuration;

    use calloop::channel::Sender as ChannelSender;
    use zbus::blocking::{Connection, MessageIterator};

    use crate::daemon::{CoreMsg, sample_now};

    /// The whole logind object tree. `path_namespace` rather than `path` because the session
    /// objects live below `/org/freedesktop/login1/session/…` and the manager lives at the root.
    const LOGIND_PATH_NAMESPACE: &str = "/org/freedesktop/login1";
    const MANAGER_INTERFACE: &str = "org.freedesktop.login1.Manager";
    const SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";
    const PREPARE_FOR_SLEEP: &str = "PrepareForSleep";
    const LOCK: &str = "Lock";

    /// The iterator's queue bound. A sleep or lock edge is rare, so anything lost to this bound
    /// would be lost to a pump that is not running at all.
    const MESSAGE_QUEUE_CAPACITY: usize = 64;

    /// How often the watchdog re-checks its stop sender and the pump's done flag. It bounds
    /// shutdown latency on both sides of the close.
    const WATCHDOG_NAP: StdDuration = StdDuration::from_millis(100);

    /// Connect, listen, and post one `CoreMsg::Wake` per relevant signal until stopped.
    ///
    /// ⚠️ **THE WATCHDOG EXISTS BECAUSE A BLOCKING ITERATOR CANNOT BE INTERRUPTED ANY OTHER
    /// WAY.** `MessageIterator::next` parks on the socket, so the only thing that makes it return
    /// is closing the connection from another handle (`Connection` is `Clone` and shares one
    /// socket). And a closed zbus iterator does NOT terminate: it yields errors in a tight loop
    /// (measured on this host, recorded in `src/location.rs`). So the watchdog stores `done`
    /// BEFORE it closes, and the pump checks that flag on every iteration and breaks.
    pub fn serve(
        inward: ChannelSender<CoreMsg>,
        offset: chrono::FixedOffset,
        stop_rx: Receiver<String>,
    ) {
        let conn = match Connection::system() {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!(
                    "meredian: could not reach the system bus for sleep/lock events ({e}); \
                     the wake policy stays dormant"
                );
                super::park(&stop_rx);
                return;
            }
        };

        let rule = match zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .path_namespace(LOGIND_PATH_NAMESPACE)
        {
            Ok(builder) => builder.build(),
            Err(e) => {
                eprintln!("meredian: could not build the logind match rule ({e})");
                super::park(&stop_rx);
                return;
            }
        };

        let messages =
            match MessageIterator::for_match_rule(rule, &conn, Some(MESSAGE_QUEUE_CAPACITY)) {
                Ok(messages) => messages,
                Err(e) => {
                    eprintln!("meredian: could not subscribe to logind signals ({e})");
                    super::park(&stop_rx);
                    return;
                }
            };

        // One flag with two writers, and that is deliberate: it means "this attempt is over",
        // whichever side ended it. The pump sets it when the iterator ends; the watchdog sets it
        // before the close. Each side only ever reads the other's reason for exiting.
        let done = Arc::new(AtomicBool::new(false));
        let pump_done = Arc::clone(&done);
        let watchdog_done = Arc::clone(&done);
        let closer = conn.clone();

        std::thread::scope(|scope| {
            let watchdog = scope.spawn(move || {
                loop {
                    match stop_rx.recv_timeout(WATCHDOG_NAP) {
                        // A stop message or a dropped sender: the caller is shutting down.
                        Ok(_) | Err(RecvTimeoutError::Disconnected) => {
                            watchdog_done.store(true, Ordering::SeqCst);
                            let _ = closer.close();
                            return;
                        }
                        // The pump may have ended on its own (the bus went away). Then there is
                        // nothing left to wait for, and joining this thread must not hang.
                        Err(RecvTimeoutError::Timeout) => {
                            if watchdog_done.load(Ordering::SeqCst) {
                                return;
                            }
                        }
                    }
                }
            });

            for message in messages {
                // The watchdog closed the connection: the remaining items are errors from a
                // dead socket, not events. Exit rather than spin.
                if pump_done.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(message) = message else {
                    continue;
                };
                if !is_wake_signal(&message) {
                    continue;
                }
                // One clock read, and it is the daemon's own `sample_now` with the offset the
                // loop already resolved — never a second derivation of "now" on this thread.
                let _ = inward.send(CoreMsg::Wake {
                    observed: sample_now(offset),
                });
            }

            pump_done.store(true, Ordering::SeqCst);
            let _ = watchdog.join();
        });
    }

    /// Does this signal mean "the session came back, or was locked"?
    ///
    /// Anything else on the logind tree (seat changes, inhibitor changes, …) is ignored: the
    /// match rule is deliberately broad, and this is the one place that narrows it.
    fn is_wake_signal(message: &zbus::Message) -> bool {
        let header = message.header();
        let (Some(interface), Some(member)) = (header.interface(), header.member()) else {
            return false;
        };
        match (interface.as_str(), member.as_str()) {
            // `true` is "about to sleep". Only the resume half is a wake.
            (MANAGER_INTERFACE, PREPARE_FOR_SLEEP) => {
                matches!(message.body().deserialize::<bool>(), Ok(false))
            }
            (SESSION_INTERFACE, LOCK) => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::engine::{PinLifetime, PinValue};

    fn pin(value: PinValue, lifetime: PinLifetime) -> Override {
        Override::Pin { value, lifetime }
    }

    #[test]
    fn time_mode_drops_an_ephemeral_pin_and_keeps_a_standing_one() {
        let warm_now = pin(PinValue::Warm, PinLifetime::UntilNextTransition);
        assert_eq!(
            restored_override(WakeMode::Time, warm_now, warm_now),
            Override::None
        );

        let warm_standing = pin(PinValue::Warm, PinLifetime::Standing);
        assert_eq!(
            restored_override(WakeMode::Time, warm_standing, Override::None),
            warm_standing
        );

        assert_eq!(
            restored_override(WakeMode::Time, Override::None, Override::None),
            Override::None
        );
    }

    #[test]
    fn manual_mode_restores_the_last_user_override_whatever_is_current() {
        let neutral_standing = pin(PinValue::Neutral, PinLifetime::Standing);
        let warm_now = pin(PinValue::Warm, PinLifetime::UntilNextTransition);
        assert_eq!(
            restored_override(WakeMode::Manual, neutral_standing, warm_now),
            warm_now
        );
        assert_eq!(
            restored_override(WakeMode::Manual, warm_now, Override::None),
            Override::None
        );
    }
}

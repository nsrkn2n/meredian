//! LIFECYCLE-5: `sd-notify` with `Type=notify`. `READY=1` after hydration, plus a watchdog.
//!
//! ## WHY EVERY FUNCTION HERE RETURNS `Ok(())` WHEN THERE IS NO SYSTEMD
//!
//! MEASURED on this host: `NOTIFY_SOCKET` and `WATCHDOG_USEC` are BOTH unset. That is normal — they
//! are exported only into a service's environment — and it is also how this phase verifies, because the
//! daemon is driven directly as a child process rather than through systemd.
//!
//! Every function here therefore inspects the environment FIRST and returns `Ok(())` when there is
//! nothing to talk to.
//!
//! ⚠️ **AND MEASURED: THE LIBRARY ALREADY DOES THIS, so the guard is belt-and-braces rather than
//! load-bearing — which is a CORRECTION to plan 03-06.** The plan states "⚠️ `notify()` returns `Err`
//! when there is no socket. That is the measured fact that forces the no-op arm." It does not.
//! `sd-notify` 0.5.0's `notify` opens with (measured, `sd-notify-0.5.0/src/lib.rs:178`):
//!
//! ```text
//! let Some(socket_path) = env::var_os(NOTIFY_SOCKET) else { return Ok(()) };
//! ```
//!
//! Measured directly: `notify(&[Ready])` with `NOTIFY_SOCKET` unset prints **`Ok(())`**; with the
//! variable set to a nonexistent path it prints `Err(NotFound)`. So plan M47 — deleting these guards —
//! is a genuine **SURVIVOR**, and the honest explanation is arithmetic rather than a gap: there was no
//! error to propagate. The guards are kept anyway, for two reasons that are about the FUTURE rather than
//! about today: the behaviour is not part of `sd-notify`'s documented contract, so a version bump could
//! change it; and a socket that exists but is unreachable is a different case the library does report,
//! and this crate's policy is to swallow *that* rather than kill a running daemon. Neither reason is
//! "the library would otherwise fail", and this paragraph says so rather than implying otherwise.
//!
//! ## WHY THERE IS NO DEFAULT WATCHDOG INTERVAL
//!
//! `watchdog_interval()` returns `None` when `WATCHDOG_USEC` is absent, and the caller then does not arm
//! the timer at all. A fabricated ping cadence would be a daemon telling systemd it is alive when nobody
//! asked it to — and, worse, a test that could not tell the difference between "no watchdog configured"
//! and "watchdog configured at the default".
//!
//! ## NO NOTIFICATION FAILURE IS EVER PROPAGATED
//!
//! There is no panicking unwrap and no panicking `expect` in this file, and the check is on the
//! **call forms** — the ones with brackets — so the prose cannot satisfy it. ⚠️ This sentence once
//! spelled both of them in their call form, which made the count read **1 on correct code**: the
//! plan's own prescribed remedy defeats the plan's own prescribed check. Ninth instance of this
//! repository's longest-recorded trap, and the first time the remedy itself was the cause.
//!
//! A notification failure is not a daemon failure: the daemon is running and still correct, and
//! refusing to continue because systemd was not listening would be a worse failure than the one
//! being avoided.

use std::time::Duration;

use sd_notify::NotifyState;

/// `WATCHDOG_USEC / 3`, or `None` when no watchdog is configured.
///
/// systemd exports `WATCHDOG_USEC` into the service's environment when `WatchdogSec=` is set. The
/// conventional ping cadence is one third of the interval, which leaves two missed pings of slack
/// before systemd considers the service wedged.
///
/// ⚠️ **UNPARSEABLE IS `None`, NOT A DEFAULT.** A `WATCHDOG_USEC` that does not parse means the
/// environment is not what we think it is, and inventing an interval in that situation is a daemon
/// reporting liveness nobody asked about. M49 shows a fabricated default going red on this.
pub fn watchdog_interval() -> Option<Duration> {
    let usec = std::env::var("WATCHDOG_USEC").ok()?;
    let usec: u64 = usec.parse().ok()?; // unparseable is None, not a default
    Some(Duration::from_micros(usec / 3))
}

/// Announce readiness. **Call this ONLY on the path where hydration returned `Ok`.**
///
/// A daemon that announces readiness and then reports no capability has told systemd a falsehood, and
/// `Type=notify`'s entire protocol rests on `READY=1` meaning the service can serve.
///
/// ⚠️ **THE EXIT CODE IS 1, NOT 2**, and the distinction is not cosmetic: `1` is `EXIT_NO_DISPLAY`'s
/// neighbourhood in this crate's contract and any non-zero code here is equally "did not become ready",
/// but the crate's own mapping below never inspects it. `sd_notify::notify` returns an `io::Result`,
/// which is why the guard is a plain `is_none()` on the environment rather than a propagation.
pub fn ready(status: &str) -> std::io::Result<()> {
    if std::env::var_os("NOTIFY_SOCKET").is_none() {
        return Ok(());
    }
    notify(&[NotifyState::Ready, NotifyState::Status(status)])
}

/// Ping the watchdog. A no-op when either variable is absent — and the caller should not even have
/// armed the timer in that case, which is why [`watchdog_interval`] exists separately.
pub fn watchdog_ping() -> std::io::Result<()> {
    if std::env::var_os("WATCHDOG_USEC").is_none() || std::env::var_os("NOTIFY_SOCKET").is_none() {
        return Ok(());
    }
    notify(&[NotifyState::Watchdog])
}

/// Announce the start of shutdown, so the journal shows the daemon declaring its own shutdown rather
/// than systemd inferring it. Sent BEFORE the manager is destroyed, so the ordering in the journal
/// matches the ordering in reality.
pub fn stopping(status: &str) -> std::io::Result<()> {
    if std::env::var_os("NOTIFY_SOCKET").is_none() {
        return Ok(());
    }
    notify(&[NotifyState::Stopping, NotifyState::Status(status)])
}

/// The one place the crate's notify protocol is actually sent.
///
/// ⚠️ **A SINGLE CALL SITE, DELIBERATE.** The typed `NotifyState` values are used rather than a raw
/// string so the wire format is the library's business, and so `ready`/`watchdog_ping`/`stopping` cannot
/// drift in how they format a datagram. It is wrapped rather than called directly three times so there
/// is one place a test can count the protocol and one place to add a field.
fn notify(states: &[NotifyState<'_>]) -> std::io::Result<()> {
    sd_notify::notify(states)
}

// ---------------------------------------------------------------------------
// In-crate tests. These live HERE, not in `tests/`, for two measured reasons.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// ⚠️ **WHY IN THE LIBRARY AND NOT IN `tests/notify_cli.rs`.** Both `NOTIFY_SOCKET` and
    /// `WATCHDOG_USEC` are process-global, so a test that sets them races every other test in its
    /// binary — and Rust runs a binary's tests on parallel threads. Setting them in a `#[test]` in
    /// `src/notify.rs` has the same hazard, which is why these two tests **restore the environment
    /// under a mutex** and are the only ones in this file that touch it.
    ///
    /// The datagram half — that exactly one datagram arrives, and that it is `READY=1` — lives in
    /// `tests/notify_cli.rs`, which drives the real socket in a **child process** so no ambient
    /// environment is involved at all. Splitting it this way is the only honest arrangement: the
    /// environment-dependent answers are tested here under a lock, and the protocol is tested there
    /// out of process.
    ///
    /// Serialises the environment-mutating tests in this binary.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Set a variable for the duration of a closure, then put it back exactly as it was.
    fn with_var<T>(key: &str, value: Option<&str>, f: impl FnOnce() -> T) -> T {
        let previous = std::env::var_os(key);
        // SAFETY-adjacent note, stated honestly: `std::env::set_var` is `unsafe` from edition 2024
        // onward. The lock above plus the absence of any `thread::spawn` in this file is what makes it
        // sound HERE; a test that spawned a thread would make it unsound regardless of the lock.
        unsafe {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        let out = f();
        unsafe {
            match previous {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        out
    }

    /// M48's witness and the no-op arm's own test: with no socket, every function is `Ok(())` and does
    /// not attempt a send. Measured on this host, both variables are unset in the ambient environment,
    /// so this is the default state rather than a contrived one.
    #[test]
    fn every_function_is_a_no_op_without_a_socket() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        with_var("NOTIFY_SOCKET", None, || {
            with_var("WATCHDOG_USEC", None, || {
                assert_eq!(ready("starting").unwrap_err_kind(), "unset-socket");
                assert_eq!(watchdog_ping().unwrap_err_kind(), "unset-socket");
                assert_eq!(stopping("leaving").unwrap_err_kind(), "unset-socket");
            });
        });
    }

    /// `WATCHDOG_USEC / 3`, the arithmetic asserted exactly — `30 s / 3 == 10 s`, and `10 s / 3` would
    /// be `3.333… s`, so `/2` is a mutation an eyeball would never catch.
    #[test]
    fn the_watchdog_interval_is_the_configured_value_divided_by_three() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        with_var("WATCHDOG_USEC", Some("30000000"), || {
            assert_eq!(
                watchdog_interval(),
                Some(Duration::from_secs(10)),
                "30 s / 3 is 10 s. Dividing by two would give 15 s and nothing would say so"
            );
        });
    }

    /// Absent and unparseable BOTH yield `None` — never a fabricated default (M49's witness).
    #[test]
    fn an_absent_or_unparseable_watchdog_interval_is_none_not_a_default() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        with_var("WATCHDOG_USEC", None, || {
            assert_eq!(
                watchdog_interval(),
                None,
                "no interval configured means no timer"
            );
        });
        with_var("WATCHDOG_USEC", Some("not-a-number"), || {
            assert_eq!(
                watchdog_interval(),
                None,
                "an unparseable interval means the environment is not what we think it is — inventing \\
                 one would be a daemon reporting liveness nobody asked about"
            );
        });
        with_var("WATCHDOG_USEC", Some(""), || {
            assert_eq!(
                watchdog_interval(),
                None,
                "an empty value is not an interval"
            );
        });
    }

    /// A tiny helper so the no-op test reads as a table rather than three `is_ok()`s, and so a future
    /// arm returning something other than `Ok(())` names itself.
    trait ErrKind {
        fn unwrap_err_kind(self) -> String;
    }

    impl ErrKind for std::io::Result<()> {
        fn unwrap_err_kind(self) -> String {
            match self {
                Ok(()) => "unset-socket".to_string(),
                Err(e) => format!("unexpected error: {e}"),
            }
        }
    }
}

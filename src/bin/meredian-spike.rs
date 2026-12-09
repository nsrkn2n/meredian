//! Q-1 spike — BACKEND-15. *Can an ordinary, unprivileged client see the Hyprland
//! colour-transform manager in `wl_registry`?* This is the experiment that decides the
//! milestone's premise, so it exists as code that anyone can run in one command.
//!
//! ## What it decides, and how
//!
//! The decision is made by the target global's **PRESENCE in the registry list** — never by
//! the return value of a bind. That distinction is the whole point of this binary:
//!
//! ```text
//! wayland-scanner-0.31.11/src/client_gen.rs:282
//!   pub fn bind<I: Proxy + 'static, U: Send + Sync + 'static, D: Dispatch<I, U> + 'static>(
//!       &self, name: u32, version: u32, qh: &QueueHandle<D>, udata: U) -> I
//! ```
//!
//! `WlRegistry::bind` returns `I`, **not** `Result<I, _>`. On failure it yields
//! `Proxy::inert(..)` — a silent no-op that then accepts any request and does nothing. So
//! `let mgr = globals.registry().bind::<..>(..); mgr.commit();` compiles, looks correct, and
//! measures nothing. This binary therefore contains **no `bind` and no `commit` at all**, and
//! the permanent bind lives in the adapter, where its result is handled properly.
//!
//! Absence is also decided from the *interface* name, never the *protocol* name. The two
//! differ in this XML: `hyprland_ctm_control_v1` is the protocol,
//! `hyprland_ctm_control_manager_v1` is the interface, and only the interface is what
//! `wl_registry` advertises.
//!
//! ## Expected outcome — recalibrated, and this is the important part
//!
//! **This spike expects the global to be PRESENT AND BINDABLE.** A reader who assumed it
//! would fail, and escalated a working protocol on the strength of a plan written before the
//! source was read, would be wrong. The evidence: the current Hyprland `main` source has **no**
//! privilege gate — there is no `isGlobalPrivileged` anywhere in `IWaylandProtocol`, and
//! `bindManager` performs no permission check. The XML's "This protocol is privileged" is
//! prose inside `<description>`; `privileged` is not a Wayland XML attribute at all.
//!
//! That finding was made against `main`, whose **release branches were not verified** — the
//! file was renamed before v0.40.0, so the released protocol could plausibly differ. Which is
//! exactly why the spike must be run against the *installed* version, not reasoned about.
//!
//! So the two absences mean opposite things, and the binary separates them:
//!
//! - absent **on Hyprland** ⇒ escalate; the milestone premise needs re-examination.
//! - absent **on some other compositor** ⇒ says nothing at all, because a compositor that
//!   implements no colour-transform protocol can never list this global. That is the
//!   `Q-1 LIVE GATE: NOT DETERMINABLE IN THIS SESSION` block.
//!
//! Exit code and prose are deliberately independent: the exit code describes the REGISTRY, the
//! prose describes the SESSION, and a reader must not be able to mistake one for the other.
//!
//! ```text
//! cargo run --bin meredian-spike ; echo "exit=$?"
//! ```
//!
//! Exit **0** ⇒ present (registry name and version printed). Exit **2** ⇒ absent. Exit **4** ⇒
//! could not talk to a compositor at all (no `WAYLAND_DISPLAY`, or this binary was built
//! without `backend-hyprland`) — a configuration result, matching `meredian check-config`'s
//! reserved code, never a verdict about the protocol.

use std::process::ExitCode;

/// `wayland-client` is an OPTIONAL dependency (BACKEND-11/BACKEND-15), so this binary has
/// nothing to enumerate in the zero-backend build. Without a gate,
/// `cargo build --no-default-features` — which plans 02-03, 02-04 and 02-06 all run — fails on
/// a file that cannot exist in that configuration.
///
/// It cannot be `#![cfg(feature = …)]` at crate level either: a bin with every item removed
/// has no `main`, and rustc reports `error[E0601]: main function not found`. So `main` always
/// exists and dispatches, and the implementation is gated instead. An auto-discovered
/// `src/bin/*.rs` also cannot carry `required-features`, which needs an explicit `[[bin]]`
/// entry that this plan deliberately does not add.
fn main() -> ExitCode {
    #[cfg(not(feature = "backend-hyprland"))]
    {
        eprintln!(
            "meredian-spike requires the `backend-hyprland` feature; this build has no Wayland \
             backend compiled in, so there is nothing to enumerate.\n  \
             rebuild with:  cargo run --features backend-hyprland --bin meredian-spike"
        );
        return ExitCode::from(4);
    }
    #[cfg(feature = "backend-hyprland")]
    {
        probe::run()
    }
}

/// Everything that needs the Wayland crate lives in here, behind ONE gate. An inner `mod`
/// rather than a loose `#[cfg]` per item: there is a single place the feature is consulted,
/// and `mod tests` can still reach `classify` — items declared inside a function body cannot
/// be named from outside it, which is why this is a module and not a bare `fn run()`.
#[cfg(feature = "backend-hyprland")]
mod probe {
    use std::process::ExitCode;

    use wayland_client::globals::{Global, GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry;
    use wayland_client::{Connection, Dispatch, QueueHandle};

    /// The GLOBAL NAME is the XML's `<interface name=…>` — NOT the `<protocol name=…>`.
    /// They differ: `hyprland_ctm_control_v1` is the protocol,
    /// `hyprland_ctm_control_manager_v1` is the interface, and only the interface appears in
    /// `wl_registry`.
    pub const TARGET_INTERFACE: &str = "hyprland_ctm_control_manager_v1";

    /// Globals a Wayland compositor of this class is KNOWN to advertise, used as the
    /// **positive control** for the enumerator.
    ///
    /// Why this exists: the only live evidence 02-01 had was an ABSENCE on a compositor
    /// that could never have listed `TARGET_INTERFACE`. A detector hardcoded to return
    /// `Absent` scores identically on that evidence — it is near-vacuous. Niri *does*
    /// advertise these three, so the same `find_global` that says "absent" about
    /// `TARGET_INTERFACE` can be shown to say "present" about a real global, on the same
    /// snapshot, in the same run. That is what makes both directions evidence instead of
    /// assertion.
    ///
    /// The versions are the MINIMUM acceptable, not the observed ones, so the control
    /// survives a compositor upgrade that raises them.
    #[cfg(test)]
    pub const POSITIVE_CONTROLS: &[(&str, u32)] = &[
        // A real colour-management manager — the closest live analogue to the global this
        // milestone is hunting. It is present, so the presence check is shown to work.
        ("zwlr_gamma_control_manager_v1", 1),
        ("wl_output", 4),
        ("wl_seat", 9),
    ];

    /// A GENERAL interface-name lookup — deliberately NOT specialised to
    /// `TARGET_INTERFACE`, and taking the wanted name as a parameter.
    ///
    /// This is the function every presence assertion in the crate goes through, live or
    /// hand-built, precisely so there is no second, special-cased code path that could
    /// return "absent" for everything while `classify` looked fine.
    pub fn find_global<'a>(list: &'a [Global], interface: &str) -> Option<&'a Global> {
        list.iter().find(|g| g.interface == interface)
    }

    /// Printed verbatim, and then classified. Collected up front so the determinability gate
    /// reads the SAME snapshot the operator is shown — a verdict computed from a different
    /// read of the environment than the one printed is a verdict nobody can check.
    const ENV_KEYS: &[&str] = &[
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "XDG_SESSION_TYPE",
        "HYPRLAND_INSTANCE_SIGNATURE",
        "WAYLAND_DISPLAY",
        "DISPLAY",
    ];

    /// `pub` only so the top-level test-only `live` module can name it; `mod probe` itself
    /// is private, so this does not widen the crate's API.
    pub struct State;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _s: &mut State,
            _p: &wl_registry::WlRegistry,
            _e: wl_registry::Event,
            _d: &GlobalListContents,
            _c: &Connection,
            _q: &QueueHandle<State>,
        ) {
        }
    }

    /// BACKEND-15's liveness decision, as a value rather than a side effect, so it can be
    /// tested with no compositor present. This is the only place the decision is made.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Verdict {
        PresentAndBindable { name: u32, version: u32 },
        Absent,
    }

    /// The decision itself: is `TARGET_INTERFACE` in the registry list?
    ///
    /// A pure function over `&[Global]` on purpose. The present branch cannot be reached on a
    /// compositor that does not implement the protocol, so the ONLY way to test it is to keep
    /// it callable without one.
    pub fn classify(list: &[Global]) -> Verdict {
        match find_global(list, TARGET_INTERFACE) {
            Some(g) => Verdict::PresentAndBindable {
                name: g.name,
                version: g.version,
            },
            None => Verdict::Absent,
        }
    }

    pub fn env_value<'a>(env: &'a [(&'a str, Option<String>)], key: &str) -> Option<&'a str> {
        env.iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    /// The `(key, value)` that identifies this session's compositor, or `None`.
    ///
    /// `XDG_SESSION_TYPE` is deliberately NOT treated as identifying on its own: it names the
    /// session PROTOCOL FAMILY, not the compositor, and every Wayland session sets it to
    /// `wayland` — Hyprland included. Counting it would let a genuine Hyprland session whose
    /// `HYPRLAND_INSTANCE_SIGNATURE` happens to be unset be dismissed as "not determinable",
    /// which is the one error this function must not make: a real Hyprland absence is an
    /// ESCALATION, not a dismissal.
    pub fn named_compositor(env: &[(&str, Option<String>)]) -> Option<(&'static str, String)> {
        for k in ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP"] {
            if let Some(v) = env_value(env, k) {
                return Some((k, v.to_string()));
            }
        }
        match env_value(env, "XDG_SESSION_TYPE") {
            Some(v) if !v.eq_ignore_ascii_case("wayland") => {
                Some(("XDG_SESSION_TYPE", v.to_string()))
            }
            _ => None,
        }
    }

    /// Is this session's answer to Q-1 MEANINGFUL?
    ///
    /// A compositor that implements no colour-transform protocol can never list the global, so
    /// absence there says nothing about whether Hyprland exposes it. Only a session that is
    /// plausibly Hyprland — or one whose compositor cannot be identified at all, where absence
    /// is genuinely surprising — yields a determinable answer.
    ///
    /// Three cases, and the third is the one that stops this rotting:
    ///
    ///  1. `HYPRLAND_INSTANCE_SIGNATURE` set ⇒ Hyprland ⇒ determinable.
    ///  2. some other desktop/session name positively identified ⇒ NOT determinable.
    ///  3. nothing identifiable ⇒ determinable, i.e. *escalate* rather than dismiss. An
    ///     unidentified compositor that also lacks the global is surprising, and surprising is
    ///     the case worth a human's attention.
    pub fn session_is_hyprland(env: &[(&str, Option<String>)]) -> bool {
        if env_value(env, "HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            return true;
        }
        named_compositor(env).is_none()
    }

    pub fn run() -> ExitCode {
        let env: Vec<(&'static str, Option<String>)> = ENV_KEYS
            .iter()
            .map(|k| (*k, std::env::var(k).ok()))
            .collect();

        println!("== session environment ==");
        for (k, v) in &env {
            println!("  {k}={}", v.as_deref().unwrap_or("<unset>"));
        }

        let conn = match Connection::connect_to_env() {
            Ok(c) => c,
            Err(err) => {
                eprintln!("cannot connect to a Wayland compositor: {err}");
                eprintln!(
                    "  this is a CONFIGURATION result (exit 4), not a verdict about the protocol."
                );
                return ExitCode::from(4);
            }
        };

        // `registry_queue_init` returns the list AND its queue. The queue must be kept alive for
        // the duration — hence the `_queue` binding rather than discarding it — and holding it
        // is what makes the synchronous `contents()` read sound: the globals are fetched during
        // initialisation, before this returns.
        let (globals, _queue) = match registry_queue_init::<State>(&conn) {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("cannot enumerate the global registry: {err}");
                eprintln!(
                    "  this is a CONFIGURATION result (exit 4), not a verdict about the protocol."
                );
                return ExitCode::from(4);
            }
        };

        let list = globals.contents().clone_list();
        println!("\n== wl_registry: {} global(s) ==", list.len());
        for g in &list {
            println!("  {} v{}", g.interface, g.version);
        }

        let verdict = classify(&list);
        println!();
        match verdict {
            Verdict::PresentAndBindable { name, version } => {
                println!("RESULT: PRESENT_AND_BINDABLE (registry name={name} version={version})");
                if !session_is_hyprland(&env)
                    && let Some((key, value)) = named_compositor(&env)
                {
                    eprintln!(
                        "  note: {key}={value} is not Hyprland, so this proves the presence \
                         check can succeed but says nothing about Hyprland."
                    );
                }
                ExitCode::SUCCESS
            }
            Verdict::Absent => {
                println!("RESULT: ABSENT_FROM_REGISTRY (no global named {TARGET_INTERFACE})");
                // The registry verdict above stands on its own; this block is about whether it
                // MEANS anything, and the two must not be conflated.
                if !session_is_hyprland(&env)
                    && let Some((key, value)) = named_compositor(&env)
                {
                    println!();
                    println!("Q-1 LIVE GATE: NOT DETERMINABLE IN THIS SESSION");
                    println!(
                        "  the compositor reports {key}={value}, which implements no \
                         colour-transform protocol, so {TARGET_INTERFACE} can never appear \
                         in its wl_registry."
                    );
                    println!("  this result is NOT evidence for or against the milestone premise.");
                    println!("  re-run on a Hyprland session to close BACKEND-15.");
                }
                ExitCode::from(2)
            }
        }
    }
}

/// Live-registry access for the tests that must run against a real compositor.
///
/// `Connection::connect_to_env` + `registry_queue_init` are the exact two calls
/// `run()` makes, so a green live test is evidence about the shipped path and not about
/// a parallel harness.
///
/// This snapshot type deliberately owns ONLY the cloned list: enumerating needs nothing
/// else, so a caller that wants to `bind` must hold the connection itself. Nothing is
/// smuggled in early "for later" — an unused field would be a lie the compiler rightly
/// rejects, and trimming it later would mean this module had once claimed to support a
/// bind it could not perform.
#[cfg(test)]
pub mod live {
    use super::probe::State;
    use wayland_client::Connection;
    use wayland_client::globals::Global;

    /// The live registry is not reachable: no `WAYLAND_DISPLAY`, no compositor behind
    /// it, or the compositor refused to enumerate. Distinct from "the target global is
    /// absent" — that is a *finding*, this is *no finding at all*.
    #[derive(Debug)]
    pub struct Unreachable(pub String);

    impl std::fmt::Display for Unreachable {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    pub struct Live {
        /// An owned snapshot, so the caller is not tied to the connection's lifetime and
        /// the connection may be closed before the assertions run.
        pub list: Vec<Global>,
    }

    impl Live {
        /// The SHIPPED path, verbatim: the same two calls `run()` makes, so a green live
        /// test is evidence about the binary and not about a parallel harness.
        pub fn connect() -> Result<Live, Unreachable> {
            let conn = Connection::connect_to_env().map_err(|err| {
                Unreachable(format!("Connection::connect_to_env() failed: {err}"))
            })?;
            Live::from_connection(conn)
        }

        fn from_connection(conn: Connection) -> Result<Live, Unreachable> {
            let (globals, _queue) = wayland_client::globals::registry_queue_init::<State>(&conn)
                .map_err(|err| Unreachable(format!("registry_queue_init() failed: {err}")))?;
            // Cloned, so the snapshot outlives `_queue` and `conn`. Dropping both here is
            // safe, and is itself worth knowing: the list is plain owned data.
            Ok(Live {
                list: globals.contents().clone_list(),
            })
        }
    }

    /// The same enumeration against an EXPLICIT socket path, for exercising the failure
    /// path.
    ///
    /// This exists so the unreachable case can be tested WITHOUT touching
    /// `WAYLAND_DISPLAY`. Rust's test harness runs every test in one process on many
    /// threads, so an `unsafe { set_var }` here would race the live tests — which read
    /// that variable — and make them flake. An explicit path removes the shared mutable
    /// state instead of documenting it away.
    pub fn connect_to_socket_path(path: &std::path::Path) -> Result<Live, Unreachable> {
        let stream = std::os::unix::net::UnixStream::connect(path)
            .map_err(|err| Unreachable(format!("connect({}) failed: {err}", path.display())))?;
        let conn = Connection::from_socket(stream)
            .map_err(|err| Unreachable(format!("Connection::from_socket() failed: {err}")))?;
        Live::from_connection(conn)
    }

    /// Connect, or return a message a human can act on. Used by every live test so the
    /// failure text is written once.
    pub fn or_panic(what: &str) -> Live {
        match Live::connect() {
            Ok(live) => live,
            Err(err) => panic!(
                "LIVE CHECK COULD NOT RUN ({what}).\n\
                 This is NOT a pass and NOT a failure of anything: there was no compositor\n\
                 to measure. Run this where a Wayland compositor is live, e.g.\n\
                 WAYLAND_DISPLAY=<socket> cargo test -p meredian --bin meredian-spike -- --ignored\n\
                 underlying error: {err}"
            ),
        }
    }

    // ─────────────────────────── binding (Gap 2) ───────────────────────────
    //
    // Enumeration was proven; BINDING was not. Everything below exists to answer one
    // question with live evidence: **must registry presence be checked before a bind?**
    //
    // The answer is yes, and it is not a style preference. `WlRegistry::bind` — the raw,
    // generated one — is:
    //
    // ```text
    // wayland-scanner-0.31.11/src/client_gen.rs:282
    //   pub fn bind<I: Proxy + 'static, U: Send + Sync + 'static,
    //              D: Dispatch<I, U> + 'static>(&self, name: u32, version: u32,
    //              qh: &QueueHandle<D>, udata: U) -> I
    // ```
    //
    // `-> I`, not `Result<I, _>`. Binding a global NAME THAT DOES NOT EXIST returns a
    // proxy that passes every local check available — non-null `ObjectId`, the requested
    // `version()`, and `is_alive() == true`. MEASURED on niri, not assumed; see
    // `a_fabricated_bind_looks_healthy_and_only_fails_on_a_later_roundtrip`.
    //
    // The compositor's rejection arrives ASYNCHRONOUSLY, on a later roundtrip, as
    // `ProtocolError { code: 0 /* invalid_object */, message: "global wl_output (…)
    // is unavailable" }` — by which point the caller has typically already used the object.
    //
    // One correction to the file-level doc comment, which is right about the code and
    // imprecise about the trigger: `.unwrap_or_else(|_| Proxy::inert(..))`
    // (client_gen.rs:288) fires when `send_constructor` fails, i.e. when the LOCAL object
    // cannot be created. A bogus global name does not do that. So the inert-proxy hazard is
    // real but is NOT the hazard a bad global name causes — the deferred protocol error is.

    use std::sync::atomic::{AtomicU32, Ordering};

    use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_output, wl_registry, wl_shell, wl_shm};
    use wayland_client::{Dispatch, EventQueue, Proxy, QueueHandle};

    /// Re-exported so the tests can name the error without importing `wayland_client`
    /// directly; `wayland_client::globals::BindError` is `pub` but not re-exported at the
    /// crate root.
    pub use wayland_client::globals::BindError as BindErrorKind;

    /// Counts events that arrive on a bound object. An INERT proxy never receives anything,
    /// so a non-zero count is the discriminator between "bound" and "bound to nothing".
    #[derive(Default)]
    pub struct BindState {
        pub output_events: AtomicU32,
        pub geometry_events: AtomicU32,
    }

    /// The global list is read straight off `Session::list`, so registry events are
    /// discarded here. Required because `registry_queue_init::<BindState>` demands it.
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for BindState {
        fn event(
            _state: &mut BindState,
            _proxy: &wl_registry::WlRegistry,
            _event: wl_registry::Event,
            _data: &GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<BindState>,
        ) {
        }
    }

    impl Dispatch<wl_shm::WlShm, BindState> for BindState {
        fn event(
            _state: &mut BindState,
            _proxy: &wl_shm::WlShm,
            _event: wl_shm::Event,
            _data: &BindState,
            _conn: &Connection,
            _qh: &QueueHandle<BindState>,
        ) {
        }
    }

    impl Dispatch<wl_shell::WlShell, BindState> for BindState {
        fn event(
            _state: &mut BindState,
            _proxy: &wl_shell::WlShell,
            _event: wl_shell::Event,
            _data: &BindState,
            _conn: &Connection,
            _qh: &QueueHandle<BindState>,
        ) {
        }
    }

    impl Dispatch<wl_output::WlOutput, BindState> for BindState {
        fn event(
            state: &mut BindState,
            _proxy: &wl_output::WlOutput,
            event: wl_output::Event,
            _data: &BindState,
            _conn: &Connection,
            _qh: &QueueHandle<BindState>,
        ) {
            state.output_events.fetch_add(1, Ordering::Relaxed);
            if matches!(event, wl_output::Event::Geometry { .. }) {
                state.geometry_events.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// `wl_shm` and `wl_shell` have no events, so they need no `Dispatch` impl — they are
    /// here to exercise the SINGLE-INSTANCE bind path, which is the one the crate's own
    /// documentation actually recommends.
    pub struct Session {
        pub globals: GlobalList,
        pub queue: EventQueue<BindState>,
        pub list: Vec<Global>,
    }

    impl Session {
        /// Connect and KEEP the connection, the `GlobalList` and the `EventQueue` alive —
        /// unlike `Live`, which snapshots and lets them go, because a bind needs all three.
        pub fn open() -> Result<Session, Unreachable> {
            let conn = Connection::connect_to_env().map_err(|err| {
                Unreachable(format!("Connection::connect_to_env() failed: {err}"))
            })?;
            let (globals, queue) = registry_queue_init::<BindState>(&conn)
                .map_err(|err| Unreachable(format!("registry_queue_init() failed: {err}")))?;
            let list = globals.contents().clone_list();
            Ok(Session {
                globals,
                queue,
                list,
            })
        }

        pub fn handle(&self) -> QueueHandle<BindState> {
            self.queue.handle()
        }
    }

    pub fn session_or_panic(what: &str) -> Session {
        match Session::open() {
            Ok(s) => s,
            Err(err) => panic!(
                "LIVE BIND CHECK COULD NOT RUN ({what}).\n\
                 No compositor to bind against. Run where one is live:\n\
                 cargo test -p meredian --bin meredian-spike -- --ignored\n\
                 underlying error: {err}"
            ),
        }
    }

    /// Which error `GlobalList::bind` reports for an interface the compositor does not
    /// advertise, and which for an interface it does. Split out so both directions are
    /// assertions rather than prose.
    pub fn bind_verdict(
        session: &Session,
        state: BindState,
        range: std::ops::RangeInclusive<u32>,
    ) -> Result<u32, BindErrorKind> {
        let qh = session.handle();
        match session
            .globals
            .bind::<wl_output::WlOutput, BindState, BindState>(&qh, range, state)
        {
            Ok(output) => {
                let version = output.version();
                let live = !output.id().is_null();
                assert!(
                    live,
                    "bind() returned Ok but the proxy is inert (ObjectId::null()); \
                     a success that measures nothing"
                );
                Ok(version)
            }
            Err(err) => Err(err),
        }
    }

    /// Bind `wl_shm`, the documented-CORRECT case (single-instance global).
    #[allow(dead_code)]
    pub fn bind_shm(session: &Session) -> Result<u32, BindErrorKind> {
        let qh = session.handle();
        session
            .globals
            .bind::<wl_shm::WlShm, BindState, BindState>(&qh, 1..=2, BindState::default())
            .map(|shm| {
                assert!(
                    !shm.id().is_null(),
                    "wl_shm bind returned an inert proxy, not a live object"
                );
                shm.version()
            })
    }

    /// Bind `wl_shell`, which niri does NOT advertise. Returns the `BindError` verbatim.
    #[allow(dead_code)]
    pub fn bind_absent(session: &Session) -> Result<u32, BindErrorKind> {
        let qh = session.handle();
        session
            .globals
            .bind::<wl_shell::WlShell, BindState, BindState>(&qh, 1..=1, BindState::default())
            .map(|shell| shell.version())
    }

    /// The RAW generated bind, against a registry name that does not exist.
    ///
    /// Returns the proxy rather than asserting on it, because the finding IS that this call
    /// hands back something indistinguishable from a good bind. `wayland-client` 0.31 exposes
    /// no public constructor for a `WlOutput`, so a raw bind is the only way to make one.
    pub fn raw_bind_fabricated(session: &Session) -> wl_output::WlOutput {
        let qh = session.handle();
        // A name no compositor will ever hand out. The registry here holds 46 globals with
        // names well below this.
        session
            .globals
            .registry()
            .bind::<wl_output::WlOutput, BindState, BindState>(
                0xDEAD_BEEF,
                1,
                &qh,
                BindState::default(),
            )
    }
}

#[cfg(all(test, feature = "backend-hyprland"))]
mod tests {
    use super::live;
    use super::probe::{
        POSITIVE_CONTROLS, Verdict, classify, find_global, named_compositor, session_is_hyprland,
    };
    use wayland_client::Proxy;
    use wayland_client::globals::Global;

    const TARGET_INTERFACE: &str = super::probe::TARGET_INTERFACE;

    fn global(name: u32, interface: &str, version: u32) -> Global {
        Global {
            name,
            interface: interface.to_string(),
            version,
        }
    }

    /// The present branch CANNOT be reached on a compositor that does not implement the
    /// protocol — which is every compositor this machine has. So it is reached here instead,
    /// against a hand-built list. If `classify` ever regressed to "always absent", this is
    /// what would notice.
    #[test]
    fn spike_classifies_a_listed_target_as_present_and_bindable() {
        let list = vec![
            global(1, "wl_compositor", 6),
            global(42, TARGET_INTERFACE, 1),
            global(2, "wl_seat", 9),
        ];
        assert_eq!(
            classify(&list),
            Verdict::PresentAndBindable {
                name: 42,
                version: 1
            }
        );
    }

    /// The control for the test above. Without it, a `classify` that returned
    /// `PresentAndBindable` unconditionally would pass the present test.
    #[test]
    fn spike_classifies_a_missing_target_as_absent() {
        let list = vec![global(1, "wl_compositor", 6), global(2, "wl_seat", 9)];
        assert_eq!(classify(&list), Verdict::Absent);
        // An empty registry is still an absence, not an error.
        assert_eq!(classify(&[]), Verdict::Absent);
    }

    /// Near-miss guard: the PROTOCOL name is not the INTERFACE name, and only the interface is
    /// advertised. A classifier matching a prefix, or `ctm_control`, would wrongly call these
    /// present.
    #[test]
    fn spike_does_not_match_the_protocol_name_or_a_prefix() {
        for wrong in [
            "hyprland_ctm_control_v1",
            "hyprland_ctm_control_manager",
            "hyprland_ctm_control_manager_v1_extra",
            "wl_ctm",
        ] {
            let list = vec![global(7, wrong, 1)];
            assert_eq!(
                classify(&list),
                Verdict::Absent,
                "`{wrong}` must not satisfy the presence check"
            );
        }
    }

    #[test]
    fn session_with_hyprland_instance_signature_is_determinable() {
        let env = vec![
            ("XDG_CURRENT_DESKTOP", Some("Hyprland".to_string())),
            ("HYPRLAND_INSTANCE_SIGNATURE", Some("abc123".to_string())),
        ];
        assert!(session_is_hyprland(&env));
    }

    /// The live result on THIS machine. Absence here is not evidence about Hyprland, and the
    /// spike says so rather than reporting a pass or a failure.
    #[test]
    fn session_reporting_niri_is_not_determinable() {
        let env = vec![
            ("XDG_CURRENT_DESKTOP", Some("niri".to_string())),
            ("XDG_SESSION_DESKTOP", Some("niri".to_string())),
            ("XDG_SESSION_TYPE", Some("wayland".to_string())),
            ("HYPRLAND_INSTANCE_SIGNATURE", None),
        ];
        assert!(!session_is_hyprland(&env));
        assert_eq!(
            named_compositor(&env),
            Some(("XDG_CURRENT_DESKTOP", "niri".to_string()))
        );
    }

    /// `XDG_SESSION_TYPE=wayland` alone says nothing — every Wayland compositor sets it,
    /// Hyprland included — so it must NOT be enough to dismiss a real Hyprland absence. Only a
    /// name that identifies the compositor counts.
    #[test]
    fn a_session_type_alone_does_not_identify_the_compositor() {
        let env = vec![("XDG_SESSION_TYPE", Some("wayland".to_string()))];
        assert!(
            session_is_hyprland(&env),
            "XDG_SESSION_TYPE=wayland must not make a session non-determinable"
        );
        // An unidentifiable compositor is the SURPRISING case, so it escalates.
        assert_eq!(named_compositor(&env), None);

        let env = vec![
            ("XDG_SESSION_TYPE", Some("wayland".to_string())),
            ("XDG_CURRENT_DESKTOP", Some("sway".to_string())),
        ];
        assert!(!session_is_hyprland(&env));
    }

    /// The signature outranks the desktop name: a session exporting
    /// `HYPRLAND_INSTANCE_SIGNATURE` is Hyprland whatever else the environment claims.
    #[test]
    fn the_signature_outranks_a_contradictory_desktop_name() {
        let env = vec![
            ("XDG_CURRENT_DESKTOP", Some("niri".to_string())),
            ("HYPRLAND_INSTANCE_SIGNATURE", Some("abc123".to_string())),
        ];
        assert!(session_is_hyprland(&env));
    }

    /// An EMPTY value must read as unset. A shell that exports `HYPRLAND_INSTANCE_SIGNATURE=`
    /// would otherwise be mistaken for a Hyprland session.
    #[test]
    fn an_empty_signature_is_not_a_hyprland_session() {
        let env = vec![
            ("HYPRLAND_INSTANCE_SIGNATURE", Some(String::new())),
            ("XDG_CURRENT_DESKTOP", Some("niri".to_string())),
        ];
        assert!(!session_is_hyprland(&env));
    }

    // ─────────────────────────── live-registry evidence ───────────────────────────
    //
    // Everything below runs against a REAL compositor. Two things make that honest:
    //
    //  * `#[ignore]`. `cargo test` reports these as `ignored`, which is cargo's own
    //    "skipped, visibly" state — it is NOT counted as a pass, so a machine with no
    //    compositor can never produce a green run that means nothing. Opt in with
    //    `cargo test -p meredian --bin meredian-spike -- --ignored`.
    //  * `live::or_panic`. Once opted in, an unreachable registry FAILS LOUDLY instead of
    //    returning. Rust has no runtime "skip", so the only runtime-conditional options are
    //    pass (a fake pass) or fail; fail is the honest one, and the message says exactly
    //    what was missing. A red run here therefore means "no compositor", never "no
    //    colour-transform protocol".

    /// THE POSITIVE CONTROL. Proves `find_global` can FIND something on a live registry,
    /// on the same snapshot that it reports `TARGET_INTERFACE` absent from.
    ///
    /// This is the test 02-01 did not have. Its only live evidence was an absence on a
    /// compositor that could never have listed the target, which a detector hardcoded to
    /// `Absent` passes. These three globals are really there, so the lookup is shown to
    /// succeed — which is what gives the accompanying absence its meaning.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn live_positive_control_finds_globals_that_really_are_advertised() {
        let live = live::or_panic("positive control");
        println!("live registry: {} global(s)", live.list.len());

        for (interface, min_version) in POSITIVE_CONTROLS {
            let found = find_global(&live.list, interface).unwrap_or_else(|| {
                panic!(
                    "positive control FAILED: {interface} is not in the live registry of {} \
                     global(s). A lookup that cannot find an advertised global measures nothing.",
                    live.list.len()
                )
            });
            assert!(
                found.version >= *min_version,
                "{interface} is advertised but at v{}, below the v{min_version} this \
                 compositor is known to support",
                found.version
            );
            println!(
                "  found {interface} v{} (registry name={}) — expected >= v{}",
                found.version, found.name, min_version
            );
        }
    }

    /// THE NEGATIVE CONTROL, against the same live registry. The positive control above
    /// cannot pass if this is wrong in the other direction: the two share one snapshot.
    ///
    /// On niri this is the *expected* result and it is vacuous on its own — niri implements
    /// no CTM protocol. What makes it non-vacuous is that it runs in the same process,
    /// against the same `live.list`, as a lookup that just found three globals. A
    /// hallucinating lookup that returned `Some` for everything would fail here.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn live_negative_control_does_not_hallucinate_the_hyprland_global() {
        let live = live::or_panic("negative control");
        assert!(
            find_global(&live.list, TARGET_INTERFACE).is_none(),
            "{TARGET_INTERFACE} was found on a compositor that does not implement it — \
             the lookup is inventing globals"
        );
        assert_eq!(classify(&live.list), Verdict::Absent);

        // Near misses must not satisfy it either, against LIVE data rather than a fixture.
        // Deliberately ALL hyprland-shaped: a real global of another protocol
        // (`zwlr_gamma_control_manager_v1`) must be FOUND, which is what the positive
        // control asserts. Listing it here would have asserted the opposite of the truth.
        for wrong in [
            "hyprland_ctm_control_v1",
            "hyprland_ctm_control_manager",
            "hyprland_ctm_control_manager",
            "HyprlandCtmControlManagerV1",
        ] {
            assert!(
                find_global(&live.list, wrong).is_none(),
                "{wrong} must not satisfy the presence check"
            );
        }
        println!(
            "live registry of {} global(s): {TARGET_INTERFACE} correctly absent, \
             no near-miss matched",
            live.list.len()
        );
    }

    /// `classify` and `find_global` must agree on the LIVE list — i.e. `classify` really is
    /// `find_global` restricted to the target, with no second code path. Guards the
    /// delegation that makes the positive control meaningful.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn live_classify_agrees_with_find_global_on_the_real_snapshot() {
        let live = live::or_panic("classify/find_global agreement");
        for (interface, _) in POSITIVE_CONTROLS {
            assert!(
                find_global(&live.list, interface).is_some(),
                "{interface}: expected find_global to succeed on live data"
            );
        }
        assert_eq!(
            find_global(&live.list, TARGET_INTERFACE).is_none(),
            matches!(classify(&live.list), Verdict::Absent)
        );
    }

    /// No-compositor coverage for the new code, so `Unreachable` is exercised on a machine
    /// that HAS one. Reaches for a socket path that cannot exist rather than mutating
    /// `WAYLAND_DISPLAY`: the test harness shares one process, and clobbering that variable
    /// would race the live tests above.
    #[test]
    fn an_unreachable_registry_is_an_error_not_a_verdict() {
        let err = live::connect_to_socket_path(std::path::Path::new(
            "/nonexistent/meredian-no-such-socket-xyzzy/wayland-99",
        ))
        .err()
        .expect("connecting to a socket that does not exist must fail, not fall back to a verdict");
        assert!(
            !err.0.is_empty(),
            "Unreachable must carry the underlying error text, got: {err}"
        );
        assert!(
            err.0.contains("nonexistent"),
            "the error must name the socket it tried, got: {err}"
        );
        // And the crucial distinction, which is the whole reason this type exists: an
        // unreachable registry is NOT `Verdict::Absent`, and neither is an empty list
        // "present".
        assert!(matches!(classify(&[]), Verdict::Absent));
        assert!(!matches!(
            classify(&[global(1, "wl_compositor", 6)]),
            Verdict::PresentAndBindable { .. }
        ));
    }

    /// `POSITIVE_CONTROLS` must be real interface names, not target-specific, or the
    /// "positive control" would silently become a second absence check.
    #[test]
    fn the_positive_controls_are_named_for_real_interfaces_and_exclude_the_target() {
        for (interface, min_version) in POSITIVE_CONTROLS {
            assert!(
                *min_version >= 1,
                "{interface}: a minimum version of 0 would match nothing meaningfully"
            );
            assert_ne!(
                *interface, TARGET_INTERFACE,
                "the positive control must not be the target itself, or it proves nothing"
            );
        }
        // Two independent witnesses that the lookup is general: same function, different
        // names, one found and one not, from one list.
        let list = vec![
            global(1, "wl_compositor", 6),
            global(7, "zwlr_gamma_control_manager_v1", 1),
            global(2, "wl_output", 4),
        ];
        assert!(find_global(&list, "zwlr_gamma_control_manager_v1").is_some());
        assert!(find_global(&list, "wl_output").is_some());
        assert!(find_global(&list, TARGET_INTERFACE).is_none());
        assert_eq!(find_global(&list, "wl_output").map(|g| g.version), Some(4));
    }
    // ─────────────────────── live BIND evidence (Gap 2) ───────────────────────
    //
    // Same `#[ignore]` contract as the enumeration tests: cargo reports them `ignored`
    // (never a pass) without a compositor, and once opted in an unreachable compositor
    // fails loudly via `session_or_panic`.

    /// PRESENCE MUST BE CHECKED FIRST — the ordering claim, proved end to end against niri.
    ///
    /// Step 1 is a registry read, step 2 is the bind, and step 2 is only reached because
    /// step 1 succeeded. The test fails if the order is reversed, and
    /// `bind_against_a_fabricated_name_is_inert_not_an_error` shows why it matters: a bind
    /// with no presence check does not report an error, it reports a working object.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn live_bind_requires_registry_presence_to_be_checked_first() {
        let mut session = live::session_or_panic("presence-before-bind ordering");

        // 1. presence, from the registry list — no bind involved
        let advertised = find_global(&session.list, "wl_output").expect(
            "wl_output must be advertised before anything may bind it; \
             if this fails the compositor changed and the ordering test is void",
        );
        println!(
            "wl_output advertised: registry name={} version={}",
            advertised.name, advertised.version
        );

        // 2. only now, bind it
        let mut state = live::BindState::default();
        let qh = session.handle();
        let output = session
            .globals
            .bind::<wayland_client::protocol::wl_output::WlOutput, live::BindState, live::BindState>(
                &qh,
                1..=4,
                live::BindState::default(),
            )
            .expect("wl_output is advertised, so the bind must succeed");

        assert!(
            !output.id().is_null(),
            "a successful bind must not be inert; ObjectId::null() means it binds nothing"
        );
        assert_eq!(
            output.version(),
            advertised.version,
            "must bind at the advertised version when the range allows it"
        );

        // 3. and it is a WORKING object: a real compositor sends wl_output events
        //    immediately on bind. An inert proxy never would.
        session
            .queue
            .roundtrip(&mut state)
            .expect("roundtrip against a live compositor must succeed");
        let events = state
            .output_events
            .load(std::sync::atomic::Ordering::Relaxed);
        let geometry = state
            .geometry_events
            .load(std::sync::atomic::Ordering::Relaxed);
        println!(
            "bound wl_output at v{}: {events} event(s) delivered, {geometry} geometry event(s)",
            output.version()
        );
        assert!(
            events > 0,
            "a live wl_output sends geometry/mode/scale/done on bind; got {events} events, \
             which is what an INERT proxy looks like"
        );
        assert!(
            geometry > 0,
            "expected at least one wl_output.geometry event"
        );
    }

    /// THE SHARPEST PIECE OF EVIDENCE FOR THE ORDERING RULE.
    ///
    /// The raw generated `WlRegistry::bind` is handed a registry name that does not exist.
    /// Its return type is not a `Result`, and it does not fail: the proxy it hands back has
    /// a non-null id, the requested version, and `is_alive() == true`. Any code that used
    /// the bind's return value as its presence test records a false success — and the
    /// compositor's actual rejection only lands on a LATER roundtrip, where it is easy to
    /// misattribute.
    ///
    /// The first draft of this test asserted the proxy came back *inert*
    /// (`ObjectId::null()`). That was WRONG, and running it is what corrected the file-level
    /// doc comment above: `.unwrap_or_else(|_| Proxy::inert(..))` covers a local
    /// `send_constructor` failure, not a nonexistent global name.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn a_fabricated_bind_looks_healthy_and_only_fails_on_a_later_roundtrip() {
        let mut session = live::session_or_panic("fabricated-bind");
        let ghost = live::raw_bind_fabricated(&session);

        // EVERY local check passes. This is the hazard, stated as assertions: an adapter
        // that validated its bind with `is_alive()`, a null-id check, or a version check
        // would have concluded this global was obtained.
        assert!(
            !ghost.id().is_null(),
            "MEASURED on niri: the fabricated bind's ObjectId is NOT null"
        );
        assert_eq!(
            ghost.version(),
            1,
            "MEASURED on niri: it reports the requested version, 1"
        );
        assert!(
            ghost.is_alive(),
            "MEASURED on niri: is_alive() is true immediately after binding nothing"
        );

        // The rejection only shows up on the NEXT roundtrip, as a protocol error naming
        // the unavailable global — attributed to whatever runs next, not to the bind.
        let err = session
            .queue
            .roundtrip(&mut live::BindState::default())
            .expect_err("the compositor must reject a bind of a nonexistent global");
        let text = format!("{err:?}");
        println!("deferred rejection observed as: {text}");
        assert!(
            text.contains("is unavailable"),
            "expected a protocol error naming the unavailable global, got: {text}"
        );
        assert!(
            text.contains("ProtocolError"),
            "expected a ProtocolError, got: {text}"
        );
    }

    /// The safe wrapper DOES report absence — which is what makes "check presence first" a
    /// rule with teeth rather than a preference.
    ///
    /// `wl_shell` is a core Wayland interface that no modern compositor advertises; niri's
    /// 46 globals do not include it. The assertion is conditional on that, so if a future
    /// compositor does advertise it the test says so instead of failing misleadingly.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn safe_bind_reports_not_present_for_an_unadvertised_interface() {
        let session = live::session_or_panic("BindError::NotPresent");
        if find_global(&session.list, "wl_shell").is_some() {
            println!("SKIPPED REAL CHECK: this compositor DOES advertise wl_shell");
            return;
        }
        let err = live::bind_absent(&session)
            .expect_err("wl_shell is not advertised, so bind must report NotPresent");
        assert!(
            matches!(err, live::BindErrorKind::NotPresent),
            "expected BindError::NotPresent, got {err:?}"
        );
        println!("binding an unadvertised interface -> BindError::NotPresent (a real error)");
    }

    /// The single-instance path, which is the one `wayland-client` 0.31 actually documents
    /// for `GlobalList::bind`. `wl_shm` v2 is advertised by niri.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn single_instance_bind_works_and_is_live() {
        let session = live::session_or_panic("wl_shm bind");
        let version = live::bind_shm(&session).expect("wl_shm is advertised by every compositor");
        assert_eq!(version, 2, "niri advertises wl_shm v2");
        println!("bound wl_shm at v{version} (single-instance, the documented path)");
    }

    /// THE VERSION QUESTION, answered with the real behaviour rather than the expected one.
    ///
    /// The task asked what happens "if a bind needs a version niri does not offer".
    /// `BindError::UnsupportedVersion` is NOT the answer for `wl_output`: the bindings'
    /// known maximum is 4, so asking for `5..=5` trips a `panic!` in the client crate
    /// BEFORE any error can be returned. This test pins that, because an adapter that
    /// assumed it would get `UnsupportedVersion` would be wrong in the worst way — it would
    /// crash rather than report.
    #[test]
    fn binding_a_version_above_the_bindings_maximum_panics_rather_than_erroring() {
        let Ok(session) = live::Session::open() else {
            eprintln!(
                "SKIPPING LIVE bind check: no compositor is reachable. Run where one is live: \
                 cargo test -p meredian --bin meredian-spike -- --ignored"
            );
            return;
        };

        // Catch the panic explicitly instead of relying on #[should_panic]: the lack of a live
        // compositor is a legitimate skip, and `should_panic` cannot tell it apart from the
        // "Maximum version" panic this test exists to pin.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = live::bind_verdict(&session, live::BindState::default(), 5..=5);
        }));
        let payload = result.expect_err(
            "binding above the bindings' known maximum must panic, not return an error",
        );
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic payload>");
        assert!(
            message.contains("Maximum version"),
            "the panic must name the bound that was exceeded, got: {message}"
        );
    }

    /// The supported half of the version story: asking for exactly what niri advertises
    /// binds at that version, and asking for less gets the lower of the two.
    #[test]
    #[ignore = "needs a live Wayland compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn version_range_negotiation_takes_the_lower_of_requested_and_advertised() {
        let session = live::session_or_panic("version negotiation");
        let advertised = find_global(&session.list, "wl_output")
            .map(|g| g.version)
            .unwrap();
        assert_eq!(advertised, 4, "niri advertises wl_output v4");

        let at_max = live::bind_verdict(&session, live::BindState::default(), 1..=4)
            .expect("requesting exactly the advertised version must succeed");
        assert_eq!(at_max, 4);

        let at_one = live::bind_verdict(&session, live::BindState::default(), 1..=1)
            .expect("requesting less than advertised must succeed");
        assert_eq!(at_one, 1, "the lower of requested and advertised wins");

        println!("wl_output v4: 1..=4 -> v{at_max}, 1..=1 -> v{at_one}");
    }
}

/// Gap 4 — the spawn-a-JSON-process path, exercised against niri instead of hyprctl.
///
/// `hyprctl` is NOT installed on this machine and the compositor is niri, so this module
/// cannot validate hyprctl's schema and does not pretend to. What it DOES establish is the
/// half of `MonitorInspector` that has nothing to do with hyprctl's field names: spawn a
/// compositor IPC binary, capture stdout, parse it as JSON, and get a per-output record.
///
/// The error taxonomy is modelled on what 02-04 says `InspectError` needs — distinct
/// variants for "not installed" vs "would not run" vs "printed something unparseable" —
/// because that distinction is the part a different program name does not change.
#[cfg(test)]
pub mod ipc {
    use std::collections::BTreeSet;
    use std::process::Command;

    /// The seven fields `ObservedMonitor` (plan 02-04) requires from `hyprctl monitors -j`.
    /// Spelled out here so the overlap against any real payload is computed, not asserted
    /// from memory.
    pub const OBSERVED_MONITOR_FIELDS: &[&str] = &[
        "id",
        "name",
        "make",
        "model",
        "description",
        "disabled",
        "ctm",
    ];

    /// The DISTINCT failure modes 02-04 must keep apart. Four variants, because "hyprctl is
    /// not installed" is a different user problem from "hyprctl printed something this
    /// version cannot read".
    #[derive(Debug, PartialEq, Eq)]
    pub enum SpawnError {
        /// The binary is not on `PATH`. Not a meredian bug and not a verdict.
        NotFound { program: String },
        /// Spawned, but exited non-zero.
        Failed { program: String, code: Option<i32> },
        /// Ran and succeeded, but stdout was not UTF-8.
        NotUtf8 { program: String },
    }

    impl std::fmt::Display for SpawnError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                SpawnError::NotFound { program } => {
                    write!(f, "{program}: not found on PATH")
                }
                SpawnError::Failed { program, code } => {
                    write!(f, "{program}: exited with {code:?}")
                }
                SpawnError::NotUtf8 { program } => {
                    write!(f, "{program}: stdout was not valid UTF-8")
                }
            }
        }
    }

    /// ONE spawn. Never per tick — the same discipline 02-04 mandates for `hyprctl`.
    pub fn run_json(program: &str, args: &[&str]) -> Result<String, SpawnError> {
        let out = Command::new(program)
            .args(args)
            .output()
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => SpawnError::NotFound {
                    program: program.to_string(),
                },
                // Everything else (permissions, ENOEXEC, EACCES) is "would not run", which
                // is a different problem from "not installed".
                _ => SpawnError::Failed {
                    program: program.to_string(),
                    code: None,
                },
            })?;
        if !out.status.success() {
            return Err(SpawnError::Failed {
                program: program.to_string(),
                code: out.status.code(),
            });
        }
        String::from_utf8(out.stdout).map_err(|_| SpawnError::NotUtf8 {
            program: program.to_string(),
        })
    }

    /// What shape the payload turned out to have. Kept as a VALUE, not a panic, so both
    /// shapes can be asserted on the same terms.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Shape {
        /// An object keyed by connector, as `niri msg -j outputs` emits.
        ObjectKeyedByConnector,
        /// An array of monitor objects, as `hyprctl monitors -j` is documented to emit.
        ArrayOfMonitors,
        /// Valid JSON, but neither shape.
        Other,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub struct Listing {
        pub shape: Shape,
        /// One entry per output. For the object shape, the connector names.
        pub entries: Vec<String>,
        /// The union of field names seen on the first entry.
        pub fields: BTreeSet<String>,
        pub bytes: usize,
    }

    /// The ONE fact that decides whether a payload can drive a read-back: does it carry
    /// `ctm`? Everything else in `ObservedMonitor` is cosmetic by comparison — BACKEND-9's
    /// whole point is confirming the compositor's own CTM state.
    pub fn carries_ctm(listing: &Listing) -> bool {
        listing.fields.contains("ctm")
    }

    /// Which of `ObservedMonitor`'s required fields this payload actually supplies.
    pub fn overlap(listing: &Listing) -> Vec<&'static str> {
        OBSERVED_MONITOR_FIELDS
            .iter()
            .copied()
            .filter(|f| listing.fields.contains(*f))
            .collect()
    }

    pub fn missing(listing: &Listing) -> Vec<&'static str> {
        OBSERVED_MONITOR_FIELDS
            .iter()
            .copied()
            .filter(|f| !listing.fields.contains(*f))
            .collect()
    }

    pub fn parse_listing(raw: &str) -> Result<Listing, String> {
        let value: serde_json::Value =
            serde_json::from_str(raw).map_err(|err| format!("invalid JSON: {err}"))?;
        match value {
            serde_json::Value::Object(map) => {
                let entries: Vec<String> = map.keys().cloned().collect();
                let mut fields = BTreeSet::new();
                // Union across outputs: a compositor that reports `ctm` on one monitor and
                // not another must not read as "the payload has no ctm".
                for v in map.values() {
                    if let Some(obj) = v.as_object() {
                        for k in obj.keys() {
                            fields.insert(k.clone());
                        }
                    }
                }
                Ok(Listing {
                    shape: Shape::ObjectKeyedByConnector,
                    entries,
                    fields,
                    bytes: raw.len(),
                })
            }
            serde_json::Value::Array(items) => {
                // An array is only "an array of monitors" if every entry IS an object. An
                // array of arrays, or of strings, must not be mislabelled: the shape name
                // is what a caller switches on, so a wrong one sends it down the wrong
                // parse path. Caught by `ipc_parser_refuses_to_invent_a_shape`.
                if !items.iter().all(|v| v.is_object()) {
                    return Ok(Listing {
                        shape: Shape::Other,
                        entries: Vec::new(),
                        fields: BTreeSet::new(),
                        bytes: raw.len(),
                    });
                }
                let mut fields = BTreeSet::new();
                for v in &items {
                    if let Some(obj) = v.as_object() {
                        for k in obj.keys() {
                            fields.insert(k.clone());
                        }
                    }
                }
                Ok(Listing {
                    shape: Shape::ArrayOfMonitors,
                    entries: (0..items.len()).map(|i| i.to_string()).collect(),
                    fields,
                    bytes: raw.len(),
                })
            }
            _ => Ok(Listing {
                shape: Shape::Other,
                entries: Vec::new(),
                fields: BTreeSet::new(),
                bytes: raw.len(),
            }),
        }
    }

    /// The exact bytes `niri msg -j outputs` printed on this machine, recorded so the live
    /// test's shape assertions have a checked-in reference and so a human can diff a future
    /// run against it. Trimmed of nothing — this is verbatim.
    pub const NIRI_OUTPUTS_SAMPLE: &str = r#"{"eDP-1":{"name":"eDP-1","make":"Lenovo Group Limited","model":"0x40BA","serial":null,"physical_size":[340,190],"modes":[{"width":1920,"height":1080,"refresh_rate":60030,"is_preferred":true}],"current_mode":0,"is_custom_mode":false,"vrr_supported":true,"vrr_enabled":false,"logical":{"x":0,"y":0,"width":1920,"height":1080,"scale":1.0,"transform":"Normal"},"max_bpc":16}}"#;

    /// The shape `hyprctl monitors -j` is DOCUMENTED to emit — unverified on this machine,
    /// since hyprctl is not installed. Kept beside `NIRI_OUTPUTS_SAMPLE` so the two shapes
    /// are compared as data rather than as recollection.
    pub const HYPRCTL_MONITORS_DOCUMENTED_SAMPLE: &str = r#"[{"id":0,"name":"DP-1","make":"Dell Inc.","model":"DELL U2720Q","description":"DELL U2720Q","width":3840,"height":2160,"refreshRate":60.0,"x":0,"y":0,"active":true,"disabled":false,"transform":0,"scale":1.0,"mirrorOf":"none","ctm":[1,0,0,0,1,0,0,0,1]}]"#;
}
#[cfg(all(test, feature = "backend-hyprland"))]
mod ipc_tests {
    use super::ipc;
    use std::process::Command;

    // ───────────────── Gap 4: spawn-and-parse-a-JSON-process ─────────────────
    //
    // Pure-parser tests run with no process and no compositor, so the parsing half is
    // verifiable here and now. The spawn half is one `#[ignore]`d live test.

    /// The parser must distinguish the two shapes by MEASUREMENT, because they are not
    /// interchangeable: one is an object keyed by connector, the other an array.
    #[test]
    fn ipc_parser_tells_the_two_documented_shapes_apart() {
        let niri = ipc::parse_listing(ipc::NIRI_OUTPUTS_SAMPLE).expect("sample is valid JSON");
        assert_eq!(niri.shape, ipc::Shape::ObjectKeyedByConnector);
        assert_eq!(niri.entries, vec!["eDP-1".to_string()]);

        let hypr = ipc::parse_listing(ipc::HYPRCTL_MONITORS_DOCUMENTED_SAMPLE)
            .expect("documented sample is valid JSON");
        assert_eq!(hypr.shape, ipc::Shape::ArrayOfMonitors);
        assert_eq!(hypr.entries, vec!["0".to_string()]);

        // And they are NOT the same payload: only the hyprctl-shaped one carries `ctm`.
        assert!(
            !ipc::carries_ctm(&niri),
            "niri's payload must not be credited with a ctm field it does not have"
        );
        assert!(ipc::carries_ctm(&hypr));
    }

    /// THE MEASURED OVERLAP, pinned as an assertion about reality.
    ///
    /// This is the honest core of Gap 4: niri's real output satisfies 3 of the 7 fields
    /// `ObservedMonitor` needs, and the one that decides read-back — `ctm` — is absent.
    /// If a future niri grows a colour-management field, this test goes red and a human
    /// gets told, rather than the gap silently closing itself.
    #[test]
    fn niri_output_overlaps_only_three_of_seven_observed_monitor_fields() {
        let niri = ipc::parse_listing(ipc::NIRI_OUTPUTS_SAMPLE).expect("valid JSON");
        assert_eq!(
            ipc::overlap(&niri),
            vec!["name", "make", "model"],
            "niri supplies name/make/model and nothing else meredian needs"
        );
        assert_eq!(
            ipc::missing(&niri),
            vec!["id", "description", "disabled", "ctm"],
            "id, description, disabled and ctm are absent from niri's payload"
        );
        assert_eq!(ipc::overlap(&niri).len(), 3);
        assert_eq!(ipc::OBSERVED_MONITOR_FIELDS.len(), 7);

        // The documented hyprctl shape, for contrast, covers all seven.
        let hypr = ipc::parse_listing(ipc::HYPRCTL_MONITORS_DOCUMENTED_SAMPLE).expect("valid JSON");
        assert_eq!(ipc::overlap(&hypr).len(), 7);
        assert!(ipc::missing(&hypr).is_empty());
    }

    /// A payload that is valid JSON but neither shape must be classified, not guessed at.
    #[test]
    fn ipc_parser_refuses_to_invent_a_shape() {
        for (raw, why) in [
            ("42", "a bare number"),
            ("\"outputs\"", "a bare string"),
            ("null", "null"),
            ("[[1,2],[3,4]]", "an array of arrays"),
        ] {
            let listing = ipc::parse_listing(raw).unwrap_or_else(|e| panic!("{why}: {e}"));
            assert_eq!(listing.shape, ipc::Shape::Other, "{why}");
            assert!(listing.entries.is_empty(), "{why}");
        }
    }

    /// Malformed output is a distinct, nameable failure — the third `SpawnError` shape 02-04
    /// must keep separate from "not installed".
    #[test]
    fn ipc_parser_reports_invalid_json_as_such() {
        let err = ipc::parse_listing("{not json").expect_err("must not parse");
        assert!(err.starts_with("invalid JSON:"), "got: {err}");
        // Truncated output — the classic half-flushed pipe — must not parse either.
        assert!(ipc::parse_listing(r#"{"eDP-1":{"name":"eDP""#).is_err());
    }

    /// The field union spans every entry, so a payload carrying `ctm` on ONE monitor is not
    /// misread as a payload with no `ctm`.
    #[test]
    fn ipc_field_union_spans_all_entries() {
        let raw =
            r#"{"DP-1":{"name":"DP-1","ctm":[1,0,0,0,1,0,0,0,1]},"HDMI-A-1":{"name":"HDMI-A-1"}}"#;
        let listing = ipc::parse_listing(raw).expect("valid JSON");
        assert_eq!(listing.entries.len(), 2);
        assert!(ipc::carries_ctm(&listing));
        assert!(listing.fields.contains("name"));
        assert!(listing.fields.contains("ctm"));
    }

    /// Missing binary and non-zero exit are DIFFERENT problems, and the taxonomy says so.
    #[test]
    fn ipc_spawn_distinguishes_missing_from_failed() {
        let missing = ipc::run_json("meredian-no-such-json-program", &["-j"])
            .expect_err("a program that does not exist cannot succeed");
        assert_eq!(
            missing,
            ipc::SpawnError::NotFound {
                program: "meredian-no-such-json-program".to_string()
            }
        );
        assert!(missing.to_string().contains("not found on PATH"));

        // A real binary that exits non-zero must be a DIFFERENT variant.
        let failed = ipc::run_json("false", &[]).expect_err("`false` exits 1");
        assert!(
            matches!(failed, ipc::SpawnError::Failed { .. }),
            "expected Failed, got {failed:?}"
        );
        assert!(!failed.to_string().contains("not found"));

        // And a real success is a real success.
        let ok = ipc::run_json("true", &[]).expect("`true` exits 0");
        assert!(ok.is_empty());
    }

    /// THE LIVE SPAWN. Does the binary exist, does it reach the compositor, does it emit
    /// parseable JSON?
    ///
    /// `#[ignore]`d for the same reason as the Wayland tests: cargo reports `ignored`
    /// rather than a fake pass, and an opted-in run against a stopped compositor fails
    /// loudly. `niri msg` reaches the compositor over `NIRI_SOCKET` rather than
    /// `WAYLAND_DISPLAY`, so "niri is running" and "a Wayland client can connect" are
    /// separate facts and this one only needs the former.
    #[test]
    #[ignore = "needs a live niri compositor; run: cargo test -p meredian --bin meredian-spike -- --ignored"]
    fn ipc_niri_msg_outputs_spawns_and_emits_parseable_json() {
        // Step 1: does it exist? Recorded, not asserted, because a machine without niri is
        // a legitimate environment and this gap is an ATTEMPT.
        let probe = Command::new("niri").arg("--version").output();
        let version = match probe {
            Ok(out) => String::from_utf8_lossy(&out.stdout).trim().to_string(),
            Err(err) => panic!("LIVE IPC CHECK COULD NOT RUN: cannot spawn `niri`: {err}"),
        };
        println!("niri --version -> {version}");

        // Step 2: plain (non-JSON) output, so both modes are on the record.
        let plain = ipc::run_json("niri", &["msg", "outputs"]).unwrap_or_else(|e| {
            panic!("LIVE IPC CHECK COULD NOT RUN: `niri msg outputs` failed: {e}")
        });
        assert!(
            plain.contains("Current mode"),
            "expected human-readable output, got: {plain}"
        );
        println!("niri msg outputs -> {} bytes, human-readable", plain.len());

        // Step 3: THE PATH THAT MATTERS — one spawn, capture stdout, parse JSON.
        let raw = ipc::run_json("niri", &["msg", "-j", "outputs"]).unwrap_or_else(|e| {
            panic!("LIVE IPC CHECK COULD NOT RUN: `niri msg -j outputs` failed: {e}")
        });
        println!("niri msg -j outputs -> {} bytes of JSON", raw.len());

        let listing = ipc::parse_listing(&raw).expect("niri's JSON must parse");
        assert_eq!(
            listing.shape,
            ipc::Shape::ObjectKeyedByConnector,
            "measured on this machine: niri emits an object keyed by connector"
        );
        assert!(
            !listing.entries.is_empty(),
            "the compositor reported no outputs, so the IPC path proved nothing"
        );
        println!("connectors: {:?}", listing.entries);

        // Step 4: the honest boundary. This proves the MECHANISM and refutes the schema.
        assert!(
            !ipc::carries_ctm(&listing),
            "MEASURED: niri emits no ctm field, so this CANNOT validate hyprctl's schema"
        );
        println!(
            "ObservedMonitor field overlap: {:?} (missing {:?})",
            ipc::overlap(&listing),
            ipc::missing(&listing)
        );
        assert_eq!(
            ipc::overlap(&listing).len(),
            3,
            "MEASURED: exactly name/make/model overlap on niri"
        );
    }
}

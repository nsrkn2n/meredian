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
        let env: Vec<(&'static str, Option<String>)> =
            ENV_KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();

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
                    println!(
                        "  this result is NOT evidence for or against the milestone premise."
                    );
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
}

#[cfg(all(test, feature = "backend-hyprland"))]
mod tests {
    use super::live;
    use super::probe::{
        POSITIVE_CONTROLS, Verdict, classify, find_global, named_compositor, session_is_hyprland,
    };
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
}
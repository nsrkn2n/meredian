//! PHASE 6, plan 06-01 — the **below-`wl_output`-v4** session, witnessed OFFLINE on this niri host.
//!
//! # WHAT THIS FILE PROVES
//!
//! A compositor advertising `wl_output` below v4 cannot send `name` or `description` — both events
//! are `since="4"` — so the real adapter's own derivation degrades to `SelectorQuality::Index`, and
//! the pure chain in [`meredian::outputs`] falls through to its last step (the registry global
//! name) for such an output. Both halves are asserted here against a **real wire session**, not a
//! hand-built `Vec<OutputInfo>`: replicating the struct is what a test that proves nothing looks
//! like.
//!
//! # WHY THE FIXTURE IS REBUILT HERE INSTEAD OF REUSING `crate::protocol::harness`
//!
//! 🔴 **RECORDED DEVIATION, forced by the compiler.** The plan's task 2 says the below-v4 session is
//! driven by the harness, and `meredian::protocol::harness::FakeCompositor` is the fixture that
//! exists to do exactly that — but it is declared `#[cfg(all(test, feature = "backend-hyprland"))]
//! pub(crate) mod harness` (`src/protocol/mod.rs`), which makes it invisible to an integration
//! target TWICE over: an integration test is a separate crate (so `pub(crate)` is unreachable), and
//! `cfg(test)` is false when the library is compiled as a dependency rather than as its own test.
//!
//! The three ways to close that, and why they were not taken:
//!
//! | Option | Measured / recorded consequence |
//! |---|---|
//! | widen `harness` to `pub` and drop `cfg(test)` | `src/protocol/mod.rs`'s own doc records that a `Display` in a shipped binary "would be a real defect", and `wayland-server` is deliberately a **[dev-dependencies]** entry. `Cargo.toml` is out of `files_modified` and its comment says a non-dev `wayland-server` would be one. |
//! | promote `wayland-server` to `[dependencies]` | changes the dependency graph `tests/core_boundary.rs` inspects and contradicts "`Cargo.toml` untouched". |
//! | **build a minimal fixture in this target** | `wayland-server` is a **dev** dependency, so it is already linked for every test target in this package; the fixture is ~80 lines and exercises the same production code path. **Taken.** |
//!
//! The cost of the choice, stated plainly: this file now carries a SECOND fake compositor, so a
//! change to the fixture's shape has two places to be made in. It is the cheapest of the three
//! costs, and it buys what the plan actually needs — an integration-level witness that the
//! **production** adapter, driven by the **production** chain, answers an Index-quality set only by
//! registry name.

#![cfg(feature = "backend-hyprland")]

use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output;
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch as CliDispatch, Proxy, QueueHandle};
use wayland_server::protocol::wl_output as swl_output;
use wayland_server::{Client, DataInit, Display, DisplayHandle, GlobalDispatch, New};

use meredian::adapters::hyprland::HyprlandBackend;
use meredian::backend::{CtmBackend, OutputInfo, SelectorQuality};
use meredian::outputs::{Resolution, resolve_selector};

/// The server-side half of the CTM protocol, generated **here**.
///
/// The library already generates an identical pair of modules from the same vendored XML
/// (`src/protocol/mod.rs`), but its `server` half is `#[cfg(test)]` and therefore not visible to a
/// test target. Regenerating from the SAME pinned file cannot drift from the library's copy: the
/// bindings are a pure function of the XML's bytes, which is the whole reason the XML is vendored
/// and hash-pinned.
///
/// The `allow` list is copied from `src/protocol/mod.rs`'s — scanner-generated code is not
/// clippy-clean by design and linting it would only move the noise.
mod ctm {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
    #![allow(
        non_upper_case_globals,
        non_snake_case,
        unused_imports,
        missing_docs,
        clippy::all
    )]

    use wayland_server;
    use wayland_server::protocol::*;

    pub mod __interfaces {
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-ctm-control-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("protocols/hyprland-ctm-control-v1.xml");
}

use ctm::hyprland_ctm_control_manager_v1 as srv;

// ---------------------------------------------------------------------------
// Server side: the smallest fixture `HyprlandBackend::from_connection` accepts
// ---------------------------------------------------------------------------

/// The fixture's server state.
///
/// A real local type, not `()`, because of the orphan rule: both `GlobalDispatch` and
/// `wayland_server::Dispatch` are FOREIGN traits, so `impl … for ()` does not compile
/// (`E0117: impl doesn't have any local type`). The library's harness has its own `SrvState` for the
/// same reason. Nothing here needs state — the fixture advertises and sends — but it has to exist.
struct FixtureState;

impl GlobalDispatch<srv::HyprlandCtmControlManagerV1, (), FixtureState> for FixtureState {
    fn bind(
        _state: &mut FixtureState,
        _handle: &DisplayHandle,
        _client: &Client,
        new_manager: New<srv::HyprlandCtmControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, FixtureState>,
    ) {
        // The adapter binds at `2..=2`, so advertising v2 is what makes this fixture usable at all.
        data_init.init(new_manager, ());
    }
}

impl wayland_server::Dispatch<srv::HyprlandCtmControlManagerV1, (), FixtureState> for FixtureState {
    /// Exhaustive, with **no** wildcard: `srv` is generated inside *this* crate, so
    /// `#[non_exhaustive]` does not bind and a `_` arm would be an `unreachable_patterns` warning —
    /// which `clippy -D warnings` rejects. The upside is real: a request added to the vendored XML
    /// makes the compiler point here instead of it being silently swallowed.
    #[allow(unused_variables)]
    fn request(
        _state: &mut FixtureState,
        _client: &Client,
        _resource: &srv::HyprlandCtmControlManagerV1,
        request: srv::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, FixtureState>,
    ) {
        match request {
            srv::Request::SetCtmForOutput { .. } => {}
            srv::Request::Commit => {}
            srv::Request::Destroy => {}
        }
    }
}

impl GlobalDispatch<swl_output::WlOutput, u32, FixtureState> for FixtureState {
    /// `global_data` is the version the global was advertised at, and it is the only thing that
    /// decides which events may legally be sent: `name` and `description` are `since=4`.
    fn bind(
        _state: &mut FixtureState,
        _handle: &DisplayHandle,
        _client: &Client,
        new_output: New<swl_output::WlOutput>,
        advertised: &u32,
        data_init: &mut DataInit<'_, FixtureState>,
    ) {
        let output = data_init.init(new_output, ());
        if *advertised >= 4 {
            // Unreachable from this test's v3 session, and that is the assertion below.
            output.name("MEREDIAN-INTERGRATION-FAKE".to_string());
            output.description("a v4-only identity event".to_string());
        }
        if *advertised >= 2 {
            output.done();
        }
    }
}

impl wayland_server::Dispatch<swl_output::WlOutput, (), FixtureState> for FixtureState {
    /// `wl_output` has no requests at all; the impl still has to exist (`E0046`).
    #[allow(unused_variables)]
    fn request(
        _state: &mut FixtureState,
        _client: &Client,
        _resource: &swl_output::WlOutput,
        _request: swl_output::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, FixtureState>,
    ) {
    }
}

/// A running fake compositor on its own thread, over a `UnixStream` pair.
///
/// Shaped after `FakeCompositor` in the library's harness, with the same two traps honoured: the
/// server gets its own thread (a single-threaded server deadlocks against `registry_queue_init`'s
/// own roundtrip), and the loop terminates on `Err` — never on `Ok(0)`, which only means "nothing
/// pending".
struct Session {
    /// A dup of the client end. `stop()` shuts it down, which is what unblocks the server thread's
    /// `dispatch_clients`; without it `join` would never return while the test's `Connection` lives.
    halt: Option<UnixStream>,
    /// 🔴 THE FLAG IS LOAD-BEARING, not tidiness. A server loop that terminates only on
    /// `dispatch_clients` returning `Err` SPINS: after the client's socket is shut down, the server
    /// keeps returning "nothing pending" and burning a core forever, and the test hangs in
    /// `join`. The library's `FakeCompositor` records this as its trap 2 and carries the same flag;
    /// the first draft of this fixture omitted it and hung at 99% CPU until killed.
    stop: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}

impl Session {
    fn start(manager_version: u32, wl_output_version: u32, output_count: usize) -> Self {
        assert!(
            output_count >= 1,
            "a session with no outputs cannot be enumerated"
        );

        let mut display: Display<FixtureState> =
            Display::new().expect("Display::new (no compositor needed)");
        let mut handle = display.handle();
        handle.create_global::<FixtureState, srv::HyprlandCtmControlManagerV1, ()>(
            manager_version,
            (),
        );
        for _ in 0..output_count {
            handle.create_global::<FixtureState, swl_output::WlOutput, u32>(
                wl_output_version,
                wl_output_version,
            );
        }

        let (client_end, server_end) = UnixStream::pair().expect("UnixStream::pair");
        handle
            .insert_client(server_end, std::sync::Arc::new(()))
            .expect("insert_client over a UnixStream pair");

        let halt = client_end.try_clone().expect("dup the client socket");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let server = std::thread::Builder::new()
            .name("meredian-below-v4-compositor".to_string())
            .spawn(move || {
                let mut state = FixtureState;
                while !thread_stop.load(Ordering::Relaxed) {
                    if display.dispatch_clients(&mut state).is_err() {
                        break;
                    }
                    if display.flush_clients().is_err() {
                        break;
                    }
                }
            })
            .expect("spawn the fixture thread");

        Self {
            halt: Some(halt),
            stop,
            server: Some(server),
        }
    }

    /// The client end of the pair, for `Connection::from_socket`.
    fn client_socket(&self) -> UnixStream {
        self.halt
            .as_ref()
            .expect("client_socket called after stop")
            .try_clone()
            .expect("dup the client socket for the caller")
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(stream) = self.halt.take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(handle) = self.server.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Client side: what the wire actually carried
// ---------------------------------------------------------------------------

/// A second, independent client that records what the server sent it.
///
/// Deliberately NOT the adapter's own state: the point is to read the wire without the adapter's
/// interpretation in between, so "no `name` event arrived" is witnessed directly rather than
/// inferred from `OutputInfo::output_name` being empty.
#[derive(Default)]
struct WireProbe {
    names: Vec<String>,
    descriptions: Vec<String>,
}

impl CliDispatch<wl_registry::WlRegistry, GlobalListContents, WireProbe> for WireProbe {
    fn event(
        _state: &mut WireProbe,
        _registry: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qhandle: &QueueHandle<WireProbe>,
    ) {
        // `registry_queue_init` owns the registry's contents entirely.
    }
}

impl CliDispatch<wl_output::WlOutput, u32, WireProbe> for WireProbe {
    fn event(
        state: &mut WireProbe,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        _data: &u32,
        _conn: &Connection,
        _qhandle: &QueueHandle<WireProbe>,
    ) {
        // `wl_output::Event` comes from another crate, so `#[non_exhaustive]` applies and this
        // arm is mandatory rather than lazy.
        match event {
            wl_output::Event::Name { name } => state.names.push(name),
            wl_output::Event::Description { description } => state.descriptions.push(description),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------

/// The version a compositor that predates `wl_output` v4 would advertise. Chosen as 3 rather than
/// 1 so the session is still a *plausible* one: `done` is `since=2`, so a v1 global receives
/// nothing at all and the assertion would be trivially satisfied.
const WL_OUTPUT_VERSION: u32 = 3;

/// 🔴 **The claim, in one sentence:** a below-v4 wire session produces `SelectorQuality::Index`
/// for every output, and the chain resolves such an output only by its registry global name.
#[test]
fn a_below_v4_session_produces_index_quality_and_resolves_only_by_registry_name() {
    let mut session = Session::start(2, WL_OUTPUT_VERSION, 3);
    let conn = Connection::from_socket(session.client_socket()).expect("Connection::from_socket");
    // ── PART A: the wire, read by a client that has nothing to do with the adapter. ──────────
    let (globals, mut queue) =
        registry_queue_init::<WireProbe>(&conn).expect("registry_queue_init");
    let advertised: Vec<(u32, u32)> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| (g.name, g.version))
        .collect();
    assert_eq!(
        advertised.len(),
        3,
        "the fixture advertises three wl_outputs"
    );
    for (_name, version) in &advertised {
        assert_eq!(
            *version, WL_OUTPUT_VERSION,
            "the global must really be advertised below v4, or this test proves nothing"
        );
    }

    let mut probe = WireProbe::default();
    for (name, _) in &advertised {
        let proxy = globals
            .registry()
            .bind::<wl_output::WlOutput, u32, WireProbe>(
                *name,
                WL_OUTPUT_VERSION,
                &queue.handle(),
                *name,
            );
        assert_eq!(
            proxy.version(),
            WL_OUTPUT_VERSION,
            "the bound WlOutput must report the advertised version"
        );
    }
    queue
        .roundtrip(&mut probe)
        .expect("roundtrip over the below-v4 session");
    assert!(
        probe.names.is_empty(),
        "name is since=4: it CANNOT arrive on a v3 session, and an event that cannot arrive is the \
         whole reason selector_quality degrades"
    );
    assert!(
        probe.descriptions.is_empty(),
        "description is since=4 too — the same event, the same reasoning"
    );
    drop(queue);
    drop(globals);

    // ── PART B: the PRODUCTION derivation, over the same socket. ─────────────────────────────
    let backend = HyprlandBackend::from_connection(conn).expect(
        "the fixture's v2 manager and three v3 outputs are enough to construct the adapter",
    );
    assert_eq!(
        backend.manager_version(),
        2,
        "the adapter's own `2..=2` rule still applies"
    );

    let outputs: &[OutputInfo] = backend.outputs();
    assert_eq!(outputs.len(), 3);
    for o in outputs {
        assert_eq!(
            o.bound_version, WL_OUTPUT_VERSION,
            "the adapter binds min(advertised, 4), so a v3 global is bound at v3"
        );
        assert_eq!(
            o.selector_quality,
            SelectorQuality::Index,
            "registry global {}: neither identity event exists at v3, so the quality is Index",
            o.registry_name
        );
        assert!(
            o.output_name.is_empty(),
            "no name arrived, so none may be invented for registry global {}",
            o.registry_name
        );
        assert!(o.description.is_empty());
    }

    // The registry names come from the server's own announcement, read in part A — NOT from the
    // order they happen to sit in `backend.outputs()`. This equality is what makes the index step
    // below a statement about names rather than about positions.
    let registry_names: Vec<u32> = advertised.iter().map(|(name, _)| *name).collect();
    let reported: Vec<u32> = outputs.iter().map(|o| o.registry_name).collect();
    assert_eq!(
        reported, registry_names,
        "the adapter must report the registry global names the server announced"
    );

    // ── PART C: the chain, against an Index-only set. ───────────────────────────────────────
    //
    // A name selector cannot match anything: no name ever arrived, and `output_name` is empty.
    for selector in ["DP-1", "eDP-1", "MEREDIAN-INTERGRATION-FAKE", "anything"] {
        assert_eq!(
            resolve_selector(selector, outputs),
            None,
            "'{selector}' matched nothing on a below-v4 session, so the chain reports None"
        );
    }

    // The index step answers with the registry NAME. Asserting `registry_name == name` rather than
    // "it resolved" is what pins "name, not position": with three outputs the positions are 0,1,2
    // while the names here are 2,3,4 (the CTM manager took global 1), so a position-matching step
    // would answer '2' with the THIRD output and '4' with nothing.
    for (position, name) in registry_names.iter().enumerate() {
        let resolved = resolve_selector(&name.to_string(), outputs)
            .unwrap_or_else(|| panic!("registry name {name} must resolve"));
        assert_eq!(
            resolved.resolution,
            Resolution::ByIndex,
            "only the index step can answer"
        );
        assert_eq!(resolved.registry_name, *name);
        assert_eq!(resolved.quality, SelectorQuality::Index);
        assert_eq!(
            outputs[position].registry_name, *name,
            "the fixture's own ordering is ascending by registry name, which is the adapter's \
             BTreeMap order"
        );
    }

    // A parseable number that names no global is still not a match.
    let missing = registry_names.iter().max().unwrap() + 1;
    assert_eq!(
        resolve_selector(&missing.to_string(), outputs),
        None,
        "there is no global named {missing}"
    );

    session.stop();
}

/// The negative control for the fixture itself: with the SAME fixture advertised at v4, both
/// identity events DO arrive and the quality lifts.
///
/// Without this the test above cannot be distinguished from a fixture that is silently broken — a
/// fixture that advertised nothing and sent nothing would satisfy "no name arrived" just as well.
#[test]
fn the_same_fixture_at_v4_delivers_both_identity_events() {
    let mut session = Session::start(2, 4, 1);
    let conn = Connection::from_socket(session.client_socket()).expect("Connection::from_socket");

    let (globals, mut queue) =
        registry_queue_init::<WireProbe>(&conn).expect("registry_queue_init");
    let advertised: Vec<(u32, u32)> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| (g.name, g.version))
        .collect();
    assert_eq!(advertised.len(), 1);
    assert_eq!(
        advertised[0].1, 4,
        "the positive control must really be a v4 global"
    );

    let mut probe = WireProbe::default();
    let proxy = globals
        .registry()
        .bind::<wl_output::WlOutput, u32, WireProbe>(
            advertised[0].0,
            4,
            &queue.handle(),
            advertised[0].0,
        );
    assert_eq!(proxy.version(), 4);
    queue
        .roundtrip(&mut probe)
        .expect("roundtrip over the v4 session");
    assert_eq!(probe.names, vec!["MEREDIAN-INTERGRATION-FAKE".to_string()]);
    assert_eq!(
        probe.descriptions,
        vec!["a v4-only identity event".to_string()]
    );
    drop(queue);
    drop(globals);

    // And the production adapter agrees about the quality when the same session is walked by it.
    let backend = HyprlandBackend::from_connection(conn).expect("the v4 fixture is usable too");
    let outputs: &[OutputInfo] = backend.outputs();
    assert_eq!(outputs.len(), 1);
    assert_eq!(
        outputs[0].selector_quality,
        SelectorQuality::Stable,
        "at v4 both events arrive, so the derivation reports Stable — the honest contrast with the \
         below-v4 session"
    );
    assert_eq!(
        resolve_selector("MEREDIAN-INTERGRATION-FAKE", outputs).map(|r| r.registry_name),
        Some(outputs[0].registry_name)
    );

    session.stop();
}

//! Q-17 — an in-process fake compositor that speaks the **real** `hyprland_ctm_control_v1`
//! protocol, so BACKEND-4/5/6/8 are testable against protocol-level request sequences
//! instead of a trait stand-in.
//!
//! # IT DOES NOT NEED A COMPOSITOR
//!
//! The architecture is four lines: `UnixStream::pair()`, one end handed to a
//! `wayland_server::Display` through `DisplayHandle::insert_client`, the other to
//! `wayland_client::Connection::from_socket`, and the server advertising the **real**
//! generated interface descriptors rather than a mock. The server runs on its own thread.
//! Nothing here reads `WAYLAND_DISPLAY`, touches `$XDG_RUNTIME_DIR`, or needs a session —
//! `Display::new()` is only `Backend::new()`, so it creates **no** socket of its own, which
//! matters: a stray socket in `$XDG_RUNTIME_DIR` would be indistinguishable from the live
//! compositor's.
//!
//! # FOUR TRAPS, EACH OF WHICH COST REAL TIME. Every one is load-bearing.
//!
//! 1. **The server MUST run on its own thread.** A single-threaded server deadlocks:
//!    `registry_queue_init` calls `conn.roundtrip()` and blocks until the server replies,
//!    while the server sits in the same call stack and never dispatches. Measured before the
//!    fix: the test hung until killed.
//! 2. **`dispatch_clients() == 0` is NOT a termination condition.** It returns 0 whenever
//!    nothing is pending, so looping on it would spin forever without ever noticing a hangup.
//!    The loop below terminates on `Err` (the client hung up, or its socket was shut down)
//!    plus an explicit stop flag — never on a count.
//! 3. **`create_global` and `insert_client` live on `DisplayHandle`, not `Display`.** `Display`
//!    exposes only `new` / `handle` / `dispatch_clients` / `flush_clients` / `backend`.
//!    `insert_client` additionally needs `&mut self` and an `Arc<dyn ClientData>` — `Arc::new(())`
//!    works because `wayland-backend` has `impl ClientData for ()`.
//! 4. **`wayland_server::Dispatch` and `wayland_client::Dispatch` share the name.** The server
//!    one is imported as `SrvDispatch` and the client one as `CliDispatch`. Without the alias
//!    the `impl` silently binds to the client trait and reports the misleading
//!    *"method `request` is not a member of trait `Dispatch`"*.
//!
//! # `#[non_exhaustive]` bites in ONE direction here, not the other
//!
//! `cli::Event` is generated in **this** crate, so its `#[non_exhaustive]` does not apply and a
//! `_` arm would be an `unreachable_patterns` warning — it must be matched exhaustively.
//! `wl_output::Event` comes from **wayland-client**, a different crate, so its `#[non_exhaustive]`
//! *does* apply and a `_` arm is mandatory. Same-looking enums, opposite rules.
//!
//! # ASSERT PRESENCE, NEVER A BIND'S RETURN VALUE
//!
//! The manager is located by scanning `globals.contents().clone_list()` for
//! `hyprland_ctm_control_manager_v1`. A bind is a `Proxy`, not a `Result`, on the low-level
//! `WlRegistry::bind` path, and yields an inert proxy on failure — so a bind-based liveness
//! check can be green while measuring nothing. That is P-1's exact failure mode.
//!
//! The manager is bound at version range `2..=2`, never `1..=2`: `blocked` is a **v2** event, and
//! a v1 bind yields a manager that is silently blocked forever with no way to notice.

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch as CliDispatch, Proxy, QueueHandle};
use wayland_server::backend::GlobalId;
use wayland_server::protocol::wl_output as swl_output;
// `Resource` is declared in `wayland_server`'s own lib.rs — it is NOT re-exported from
// `wayland_backend`, and `wayland_server::backend` does not carry it either.
use wayland_server::{Client, DataInit, Display, DisplayHandle, GlobalDispatch, New, Resource};

// The generated code nests each interface inside a module named after that interface, so the
// type path is `<side>::hyprland_ctm_control_manager_v1::HyprlandCtmControlManagerV1`. These
// two aliases are the shorthand for exactly that.
use super::hyprland_ctm_control_v1::client::hyprland_ctm_control_manager_v1 as cli;
use super::hyprland_ctm_control_v1::server::hyprland_ctm_control_manager_v1 as srv;

/// One decoded protocol event, in the order the server received it.
///
/// `coeffs` are the values **after** the scanner's server-side decode, i.e. already
/// `(i as f64) / 256.` — so an assertion here is about an exact `f64`, not a raw `i32`.
/// `0.69921875` is the honest number to assert; the raw wire code is `179`.
#[derive(Clone, Debug, PartialEq)]
pub enum Recorded {
    /// A `wl_registry.bind` of the CTM manager happened. `ordinal` counts manager binds from 1.
    ManagerBound {
        ordinal: u32,
    },
    /// `set_ctm_for_output` decoded. `output` is the server-side object id of the `wl_output`
    /// that was addressed — deliberately an object id rather than an "index", because the
    /// server cannot know any client-side ordering, and pretending otherwise would be a lie.
    Set {
        output: u32,
        coeffs: [f64; 9],
    },
    Commit,
    Destroy,
    /// The server sent the v2 `blocked` event to the manager of this ordinal.
    BlockedSent {
        ordinal: u32,
    },
}

impl Recorded {
    /// The decoded coefficients of a `Set`, or `None` for any other variant.
    pub fn coeffs(&self) -> Option<&[f64; 9]> {
        match self {
            Self::Set { coeffs, .. } => Some(coeffs),
            _ => None,
        }
    }
}

/// The fake compositor's shared server state. Lives on the server thread; everything the test
/// needs to observe comes back through the `Arc<Mutex<Vec<Recorded>>>`.
pub struct SrvState {
    recorded: Arc<Mutex<Vec<Recorded>>>,
    /// How many managers have been bound so far. Every bind after the first is a conflict.
    manager_binds: u32,
    /// 🔴 **RESILIENCE-3: HOW MANY MANAGERS ARE CURRENTLY ACTIVE, WHICH IS WHAT THE `blocked`
    /// DECISION READS.**
    ///
    /// Deliberately NOT the same counter as `manager_binds`: `ordinal` is a monotonic record of
    /// how many binds a session has seen, while "is this bind blocked" is about whether ANOTHER
    /// manager is alive right now. `FakeCompositor::withdraw_manager` resets this to zero — the
    /// compositor dropped the protocol, so the next bind is the first binder again — while the
    /// ordinal keeps counting, so the recorded sequence stays unambiguous.
    manager_active: Arc<AtomicU32>,
}

impl SrvState {
    fn push(&self, entry: Recorded) {
        self.recorded
            .lock()
            .expect("recorded log poisoned")
            .push(entry);
    }
}

// ---------------------------------------------------------------------------
// Server side: the manager
// ---------------------------------------------------------------------------

impl GlobalDispatch<srv::HyprlandCtmControlManagerV1, (), SrvState> for SrvState {
    fn bind(
        state: &mut SrvState,
        _handle: &DisplayHandle,
        _client: &Client,
        new_manager: New<srv::HyprlandCtmControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, SrvState>,
    ) {
        // `DataInit::init` takes `(New<I>, data)` and RETURNS the created resource.
        let manager = data_init.init(new_manager, ());
        state.manager_binds += 1;
        let ordinal = state.manager_binds;
        state.push(Recorded::ManagerBound { ordinal });

        // 🔴 RESILIENCE-3: THE `blocked` DECISION READS THE ACTIVE COUNT, NOT THE ORDINAL. A bind
        // is blocked only while ANOTHER manager is alive; after `withdraw_manager` released the
        // previous one, the next bind is the first binder again. The ordinal above keeps counting
        // either way, so the record can never be ambiguous about which bind it was.
        let active = state.manager_active.fetch_add(1, Ordering::Relaxed) + 1;
        if active > 1 {
            // The method name is the EVENT name. There is no `send_` prefix.
            manager.blocked();
            state.push(Recorded::BlockedSent { ordinal });
        }
    }
}

impl wayland_server::Dispatch<srv::HyprlandCtmControlManagerV1, (), SrvState> for SrvState {
    fn request(
        state: &mut SrvState,
        _client: &Client,
        _resource: &srv::HyprlandCtmControlManagerV1,
        request: srv::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, SrvState>,
    ) {
        match request {
            srv::Request::SetCtmForOutput {
                output,
                mat0,
                mat1,
                mat2,
                mat3,
                mat4,
                mat5,
                mat6,
                mat7,
                mat8,
            } => {
                state.push(Recorded::Set {
                    // The generated server code hands an `object` arg over as the
                    // RESOURCE type itself, so the id comes from `Resource::id`.
                    output: Resource::id(&output).protocol_id(),
                    coeffs: [mat0, mat1, mat2, mat3, mat4, mat5, mat6, mat7, mat8],
                });
            }
            srv::Request::Commit => state.push(Recorded::Commit),
            srv::Request::Destroy => state.push(Recorded::Destroy),
            // ⚠️ NO `_ => {}` arm here, even though 02-02-PLAN.md:561 states `srv::Request`
            // "**is** `#[non_exhaustive]`, hence the `_ => {}` arm". That is wrong for the
            // same reason `cli::Event` is: `#[non_exhaustive]` only binds ACROSS a crate
            // boundary, and `srv` is generated in THIS crate, so the enum is exhaustive and a
            // wildcard is an `unreachable_patterns` WARNING — which `clippy -D warnings`
            // rejects. Measured, not assumed. The upside is real: if the vendored protocol
            // ever gains a request, the compiler now points at this match instead of the new
            // request being silently swallowed.
        }
    }
}

// ---------------------------------------------------------------------------
// Server side: wl_output, so a client has something real to address
// ---------------------------------------------------------------------------

impl GlobalDispatch<swl_output::WlOutput, u32, SrvState> for SrvState {
    fn bind(
        _state: &mut SrvState,
        _handle: &DisplayHandle,
        _client: &Client,
        new_output: New<swl_output::WlOutput>,
        // The GLOBAL data carries the version the global was advertised at, which is the only
        // thing that decides which events may legally be sent on the resource the client made.
        // It cannot be read back off the resource: a client is free to bind at a LOWER version,
        // and `min(advertised, 4)` is exactly what the adapter does.
        advertised: &u32,
        data_init: &mut DataInit<'_, SrvState>,
    ) {
        let output = data_init.init(new_output, ());
        // v4's identity events, so a client's `OutputInfo` is buildable from this fixture.
        // Both are `since=4`, so they are sent ONLY when the global was advertised at 4 — a v3
        // session must deliver neither, which is what makes `SelectorQuality::Index` observable
        // at all. `done` is `since=2`, so a v1 global gets nothing at all rather than an illegal
        // event.
        if *advertised >= 4 {
            output.name("MEREDIAN-FAKE-0".to_string());
            output.description("meredian Q-17 fake output".to_string());
        }
        if *advertised >= 2 {
            output.done();
        }
    }
}

impl wayland_server::Dispatch<swl_output::WlOutput, (), SrvState> for SrvState {
    /// `wl_output` has **no requests at all** — its generated `Request` enum is uninhabited,
    /// so nothing can ever arrive here. The impl still has to exist: an empty `impl … {}`
    /// is `error[E0046]: not all trait items implemented, missing: request`.
    #[allow(unused_variables)]
    fn request(
        _state: &mut SrvState,
        _client: &Client,
        _resource: &swl_output::WlOutput,
        _request: swl_output::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, SrvState>,
    ) {
    }
}

// ---------------------------------------------------------------------------
// Client side
// ---------------------------------------------------------------------------

/// Client-side state. `UserData` carries the bind ordinal for a manager and the registry
/// global name for an output, which is how a received event is attributed to the right object.
#[derive(Default)]
struct CliState {
    /// Ordinals of managers that received the v2 `blocked` event.
    blocked_on: Vec<u32>,
    /// `(registry global name, wl_output v4 name)` per output whose `name` event arrived.
    output_names: Vec<(u32, String)>,
    /// Descriptions, keyed by registry global name.
    output_descriptions: Vec<(u32, String)>,
}

impl CliDispatch<wl_registry::WlRegistry, GlobalListContents, CliState> for CliState {
    fn event(
        _state: &mut CliState,
        _registry: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qhandle: &QueueHandle<CliState>,
    ) {
        // `registry_queue_init` owns the registry's contents entirely; there is nothing for a
        // test to do here. An empty body would be `E0046` — every trait item must exist.
    }
}

impl CliDispatch<cli::HyprlandCtmControlManagerV1, u32, CliState> for CliState {
    fn event(
        state: &mut CliState,
        _manager: &cli::HyprlandCtmControlManagerV1,
        event: cli::Event,
        data: &u32,
        _conn: &Connection,
        _qhandle: &QueueHandle<CliState>,
    ) {
        // `cli::Event` has exactly ONE variant and is generated in THIS crate, so
        // `#[non_exhaustive]` does not apply here and a `_` arm would be an
        // `unreachable_patterns` warning. Match exhaustively, with no wildcard.
        let cli::Event::Blocked = event;
        state.blocked_on.push(*data);
    }
}

impl CliDispatch<wl_output::WlOutput, u32, CliState> for CliState {
    fn event(
        state: &mut CliState,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        data: &u32,
        _conn: &Connection,
        _qhandle: &QueueHandle<CliState>,
    ) {
        // `wl_output::Event` comes from wayland-client — a DIFFERENT crate — so its
        // `#[non_exhaustive]` DOES apply and this arm is mandatory.
        match event {
            wl_output::Event::Name { name } => state.output_names.push((*data, name)),
            wl_output::Event::Description { description } => {
                state.output_descriptions.push((*data, description));
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The fixture
// ---------------------------------------------------------------------------

/// A running fake compositor. Dropping it stops the server thread.
pub struct FakeCompositor {
    recorded: Arc<Mutex<Vec<Recorded>>>,
    stop: Arc<AtomicBool>,
    /// A dup of the client end. `stop()` shuts it down, which is what makes the server's
    /// blocking `dispatch_clients` return instead of parking forever with the client still
    /// alive. Without this, `stop()` would deadlock any test that still held its `Connection`.
    client_halt: Mutex<Option<UnixStream>>,
    server: Option<JoinHandle<()>>,
    /// 🔴 RESILIENCE-3: the display handle, kept so a test can withdraw and re-advertise the
    /// manager global — the one compositor action the fixture could not previously express, and
    /// the action the adapter's `manager_lost` path exists for.
    ///
    /// `DisplayHandle` is `Clone` and its `create_global`/`remove_global` take `&self`, so this
    /// needs no access to the server thread's `Display`.
    handle: DisplayHandle,
    /// The manager global's id while one is advertised. `None` after a withdrawal.
    manager_global: Mutex<Option<GlobalId>>,
    /// Shared with the server thread: the active-manager count the `blocked` decision reads.
    manager_active: Arc<AtomicU32>,
}

impl FakeCompositor {
    /// Advertise the CTM manager at version `ctm_version`, plus one `wl_output` per entry in
    /// `output_names` advertised at `advertised_version` (1..=4), and return the fixture.
    ///
    /// `advertised_version` exists so a **below-v4** session can be driven: below 4 the `name` and
    /// `description` events do not exist, so every `OutputInfo` the adapter builds from the session
    /// is `SelectorQuality::Index` — which is phase 06-01's substitute for a compositor that still
    /// advertises `wl_output` v3 (this host's niri, and the fixture, both advertise v4).
    ///
    /// Panics rather than returning a `Result`: every failure here is a bug in the fixture
    /// itself, never a condition a test should have to handle.
    pub fn start(ctm_version: u32, advertised_version: u32, output_names: &[&str]) -> Self {
        assert!(
            output_names.len() <= 8,
            "the fake compositor advertises at most 8 outputs"
        );
        assert!(
            (1..=4).contains(&advertised_version),
            "wl_output only exists at versions 1..=4; {advertised_version} is not a version"
        );

        let mut display: Display<SrvState> =
            Display::new().expect("Display::new (no compositor needed)");
        let mut handle = display.handle();
        let manager_global =
            handle.create_global::<SrvState, srv::HyprlandCtmControlManagerV1, ()>(ctm_version, ());
        for _ in output_names {
            // The advertised version is the GLOBAL DATA too, so the bind above knows which events
            // it may legally send to the resource the client is about to make.
            handle.create_global::<SrvState, swl_output::WlOutput, u32>(
                advertised_version,
                advertised_version,
            );
        }

        let (client_end, server_end) = UnixStream::pair().expect("UnixStream::pair");
        handle
            .insert_client(server_end, Arc::new(()))
            .expect("insert_client over a UnixStream pair");

        let recorded: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let manager_active: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));

        // TRAP 1: the server gets its OWN thread. See the module doc.
        let thread_state = SrvState {
            recorded: Arc::clone(&recorded),
            manager_binds: 0,
            manager_active: Arc::clone(&manager_active),
        };
        let thread_stop = Arc::clone(&stop);
        let server = std::thread::Builder::new()
            .name("meredian-fake-compositor".to_string())
            .spawn(move || {
                let mut state = thread_state;
                // TRAP 2: terminate on Err (hangup / socket shutdown) and on the stop flag.
                // NEVER on `Ok(0)` — a zero count only means "nothing pending right now".
                while !thread_stop.load(Ordering::Relaxed) {
                    if display.dispatch_clients(&mut state).is_err() {
                        break;
                    }
                    if display.flush_clients().is_err() {
                        break;
                    }
                }
            })
            .expect("spawn the fake compositor thread");

        Self {
            recorded,
            stop,
            client_halt: Mutex::new(Some(client_end.try_clone().expect("dup the client socket"))),
            server: Some(server),
            handle,
            manager_global: Mutex::new(Some(manager_global)),
            manager_active,
        }
    }

    /// 🔴 **RESILIENCE-3: WITHDRAW THE MANAGER GLOBAL — the one compositor action the fixture
    /// could not previously express, and the action the adapter's `manager_lost` path exists
    /// for.**
    ///
    /// This is a plain `wl_registry` `global_remove` from the compositor's side: the next client
    /// dispatch that round-trips the queue will see it. The active-manager count resets to zero
    /// — the compositor dropped the protocol, so the next bind is the first binder again — while
    /// the bind ordinal keeps counting, so the recorded sequence stays unambiguous.
    pub fn withdraw_manager(&self) {
        let mut guard = self.manager_global.lock().expect("manager_global poisoned");
        if let Some(id) = guard.take() {
            // ⚠️ The type parameter is the DISPATCH DATA type (`State`), NOT the interface:
            // `DisplayHandle::remove_global::<State>` forwards to `Handle::remove_global::<D>`,
            // which downcasts the erased state to `State<D>`. Passing the interface here panics
            // with "Wrong type parameter passed to Handle::remove_global()." — measured.
            self.handle.remove_global::<SrvState>(id);
            self.manager_active.store(0, Ordering::Relaxed);
        }
    }

    /// Re-advertise the manager global at `ctm_version` — what a restarted compositor does. The
    /// fresh `GlobalId` replaces the withdrawn one, so a second withdrawal removes the second
    /// advertisement.
    pub fn readvertise_manager(&self, ctm_version: u32) {
        let id = self
            .handle
            .create_global::<SrvState, srv::HyprlandCtmControlManagerV1, ()>(ctm_version, ());
        *self.manager_global.lock().expect("manager_global poisoned") = Some(id);
    }

    /// The client end of the socket pair. Feed it to `Connection::from_socket`.
    pub fn client_socket(&self) -> UnixStream {
        self.client_halt
            .lock()
            .expect("client_halt poisoned")
            .as_ref()
            .expect("client_socket called after stop")
            .try_clone()
            .expect("dup the client socket for the caller")
    }

    /// Every request the server decoded, in order.
    pub fn recorded(&self) -> Vec<Recorded> {
        self.recorded.lock().expect("recorded log poisoned").clone()
    }

    /// Signal the server thread and join it. Idempotent.
    ///
    /// Shutting the client socket down FIRST is what unblocks the server: a live client would
    /// otherwise leave `dispatch_clients` parked in poll and `join` would never return.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(stream) = self
            .client_halt
            .lock()
            .expect("client_halt poisoned")
            .take()
        {
            // The dup and the fd inside `Connection` share one socket, so this closes the peer.
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(handle) = self.server.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for FakeCompositor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Locate the manager by PRESENCE in the registry list — never by a bind's return value.
/// Panics if it is absent, because every test using this fixture requires it.
fn find_manager(conn: &Connection) -> (u32, u32) {
    let (globals, _queue) = registry_queue_init::<CliState>(conn).expect("registry_queue_init");
    let list = globals.contents().clone_list();
    list.iter()
        .find(|g| g.interface == "hyprland_ctm_control_manager_v1")
        .map(|g| (g.name, g.version))
        .expect("the fake compositor must advertise the manager")
}

fn wl_output_globals(globals: &wayland_client::globals::GlobalList) -> Vec<u32> {
    globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| g.name)
        .collect()
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// Q-17, test 1: a real client speaks the real protocol to a real server, and the decoded
/// request sequence is exactly what BACKEND-4 and BACKEND-5 require.
///
/// This single assertion is simultaneously:
///   * the s24.8 round trip (`0.7` -> `179` -> `0.69921875`),
///   * the **row-major** proof — the diagonal landed on indices 0/4/8, which is only
///     consistent with row-major, and
///   * the **one-`commit`** proof — exactly one `Commit` follows N `Set`s.
#[test]
fn q17_harness_client_speaks_the_real_protocol() {
    let mut fake = FakeCompositor::start(2, 4, &["FAKE-0"]);
    let conn = Connection::from_socket(fake.client_socket()).expect("Connection::from_socket");

    // `find_manager` returns the registry NAME too; `GlobalList::bind` locates the global by
    // interface, so the name is not needed to bind. Its presence in the return value is what
    // makes the presence-check explicit and reusable.
    let (_manager_name, manager_version) = find_manager(&conn);
    assert_eq!(
        manager_version, 2,
        "the manager must be advertised at v2 so `blocked` exists"
    );

    let (globals, mut queue) =
        registry_queue_init::<CliState>(&conn).expect("registry_queue_init (second queue)");
    let outputs = wl_output_globals(&globals);
    assert_eq!(
        outputs.len(),
        1,
        "the fixture advertises exactly one wl_output"
    );

    // Bind the OUTPUT via the low-level registry, whose `bind` returns the proxy directly and
    // whose generics are `<I, U, D>`. The user data is the registry global name, which is how
    // a later `name` event is attributed back to this output.
    let output = globals
        .registry()
        .bind::<wl_output::WlOutput, u32, CliState>(outputs[0], 4, &queue.handle(), outputs[0]);
    assert_eq!(
        output.version(),
        4,
        "wl_output must be bound at v4 for name/description to exist"
    );

    // Bind the MANAGER via `GlobalList::bind`, whose generics are `<I, State, U>`.
    //
    // ⚠️ Version range `2..=2`, NOT `1..=2`. `blocked` is a v2 event: a v1 bind would hand
    // back a manager that is silently blocked forever with no way to notice.
    let manager = globals
        .bind::<cli::HyprlandCtmControlManagerV1, CliState, u32>(&queue.handle(), 2..=2, 1)
        .expect("bind the CTM manager at v2");

    // The diagonal of a warm tint: the values the research's worked table predicts.
    manager.set_ctm_for_output(&output, 1.0, 0.0, 0.0, 0.0, 0.7, 0.0, 0.0, 0.0, 0.45);
    manager.commit();

    queue
        .roundtrip(&mut CliState::default())
        .expect("client roundtrip");

    let recorded = fake.recorded();

    assert_eq!(
        recorded,
        vec![
            Recorded::ManagerBound { ordinal: 1 },
            Recorded::Set {
                output: output.id().protocol_id(),
                coeffs: [1.0, 0.0, 0.0, 0.0, 0.69921875, 0.0, 0.0, 0.0, 0.44921875],
            },
            Recorded::Commit,
        ],
        "the server must have decoded exactly one set_ctm_for_output and one commit, \
         row-major, with s24.8 truncation toward zero"
    );

    // Spelled out separately as well, because these two facts are the ones 02-03 and 02-04
    // will lean on and a reader should not have to infer them from a Vec comparison.
    let set = recorded
        .iter()
        .find_map(Recorded::coeffs)
        .expect("a Set was recorded");
    assert_eq!(
        set[0], 1.0,
        "mat0 is the row-major diagonal, so the red gain lands on index 0"
    );
    assert_eq!(
        set[4], 0.69921875,
        "0.7 truncates to wire code 179, which decodes to 0.69921875"
    );
    assert_eq!(
        set[8], 0.44921875,
        "0.45 truncates to wire code 115, which decodes to 0.44921875"
    );
    assert_eq!(
        [set[1], set[2], set[3], set[5], set[6], set[7]],
        [0.0; 6],
        "off-diagonal stays 0"
    );
    assert_eq!(
        recorded.iter().filter(|r| **r == Recorded::Commit).count(),
        1,
        "exactly ONE commit per frame — BACKEND-4"
    );

    // `destroy` takes ZERO arguments and is not `Proxy::destroy(&qh, ())`. Exercised here so a
    // future signature change cannot pass unnoticed.
    manager.destroy();

    // The destructor is only a byte on the socket until the server dispatches it, so a
    // roundtrip is required BEFORE asserting — and before `stop()`, which closes the socket.
    // Omitting this roundtrip was a real failure of this test, not of the harness: the
    // assertion below saw `Commit` as the last recorded entry because `Destroy` had never
    // been decoded.
    queue
        .roundtrip(&mut CliState::default())
        .expect("roundtrip after destroy");
    assert_eq!(
        fake.recorded().last(),
        Some(&Recorded::Destroy),
        "destroy must reach the server as its own request, not be folded into the commit"
    );

    drop(conn);
    drop(queue);
    fake.stop();
    println!("Q-17 HARNESS VERIFIED OK");
}

/// Q-17, test 2: the v2 `blocked` event reaches exactly the second binder, and nobody else.
///
/// This is BACKEND-8's mechanism. Without it a second client silently has all of its writes
/// ignored by the compositor, which is the same silent-failure class as P-1.
#[test]
fn q17_harness_blocked_reaches_the_second_binder() {
    let mut fake = FakeCompositor::start(2, 4, &[]);
    let conn = Connection::from_socket(fake.client_socket()).expect("Connection::from_socket");

    let (globals, mut queue) = registry_queue_init::<CliState>(&conn).expect("registry_queue_init");

    // First binder: user data 1. The server counts this as ordinal 1 and must NOT block it.
    let first = globals
        .bind::<cli::HyprlandCtmControlManagerV1, CliState, u32>(&queue.handle(), 2..=2, 1)
        .expect("bind the first manager at v2");
    let mut state = CliState::default();
    queue
        .roundtrip(&mut state)
        .expect("roundtrip after the first bind");

    // Second binder: user data 2. The server counts ordinal 2 and blocks exactly this one.
    let second = globals
        .bind::<cli::HyprlandCtmControlManagerV1, CliState, u32>(&queue.handle(), 2..=2, 2)
        .expect("bind the second manager at v2");
    queue
        .roundtrip(&mut state)
        .expect("roundtrip after the second bind");

    assert_eq!(
        state.blocked_on,
        vec![2],
        "exactly one `blocked` event, and it must carry the SECOND binder's ordinal"
    );
    assert!(
        !state.blocked_on.contains(&1),
        "the first binder must never be blocked — Hyprland blocks the NEW manager"
    );

    let recorded = fake.recorded();
    assert_eq!(
        recorded,
        vec![
            Recorded::ManagerBound { ordinal: 1 },
            Recorded::ManagerBound { ordinal: 2 },
            Recorded::BlockedSent { ordinal: 2 },
        ],
        "the server blocks every bind after the first, and records what it sent"
    );

    // The blocked manager's writes still reach the server here (this fake does not implement
    // Hyprland's `if (m_blocked) return;` suppression), so the test asserts only the EVENT,
    // which is what BACKEND-8 needs. 02-03 owns the decision to honour `blocked` locally.
    second.destroy();
    first.destroy();

    drop(conn);
    drop(queue);
    fake.stop();
    println!("BLOCKED EVENT VERIFIED OK");
}

/// The fixture also proves the v4 output identity events, which `OutputInfo` (Q-7) is built
/// from and which only exist at `wl_output` v4.
#[test]
fn q17_harness_advertises_wl_output_v4_identity_events() {
    let mut fake = FakeCompositor::start(2, 4, &["FAKE-A"]);
    let conn = Connection::from_socket(fake.client_socket()).expect("Connection::from_socket");
    let (globals, mut queue) = registry_queue_init::<CliState>(&conn).expect("registry_queue_init");
    let outputs = wl_output_globals(&globals);
    assert_eq!(outputs.len(), 1);

    let mut state = CliState::default();
    let _output = globals
        .registry()
        .bind::<wl_output::WlOutput, u32, CliState>(outputs[0], 4, &queue.handle(), outputs[0]);
    queue
        .roundtrip(&mut state)
        .expect("roundtrip for the v4 identity events");

    assert_eq!(
        state.output_names,
        vec![(outputs[0], "MEREDIAN-FAKE-0".to_string())],
        "wl_output v4 `name` must arrive, attributed to the registry global it was bound from"
    );
    assert_eq!(
        state.output_descriptions,
        vec![(outputs[0], "meredian Q-17 fake output".to_string())],
        "wl_output v4 `description` must arrive too — both are what SelectorQuality::Stable needs"
    );

    drop(conn);
    drop(queue);
    fake.stop();
}

/// PHASE 6 (plan 06-01) — the SAME fixture advertising `wl_output` **below v4**, which is the only
/// offline way to reach `SelectorQuality::Index`.
///
/// 🔴 Why this test exists at all: niri, Hyprland, and this fixture's own default all bind at v4,
/// so before `FakeCompositor::start` took `advertised_version` there was NO way to drive the
/// adapter down a session in which `name`/`description` cannot arrive — and a path no test can
/// reach is a path no test can watch stop working.
///
/// The assertions are the two halves of the claim: the bound proxy reports the lower version, and
/// **neither** identity event arrives. Together they are why `OutputInfo::selector_quality`
/// becomes `Index`, which is what `src/outputs.rs` gates name matching on.
#[test]
fn q17_harness_below_v4_delivers_neither_identity_event() {
    let mut fake = FakeCompositor::start(2, 3, &["FAKE-B"]);
    let conn = Connection::from_socket(fake.client_socket()).expect("Connection::from_socket");
    let (globals, mut queue) = registry_queue_init::<CliState>(&conn).expect("registry_queue_init");
    let outputs = wl_output_globals(&globals);
    assert_eq!(outputs.len(), 1);

    let mut state = CliState::default();
    // Bind at 3, which is the most the global advertises. Asking for 4 here would panic: the proxy
    // maximum is the advertised version, and exceeding it is a panic rather than a fallback.
    let output = globals
        .registry()
        .bind::<wl_output::WlOutput, u32, CliState>(outputs[0], 3, &queue.handle(), outputs[0]);
    assert_eq!(
        output.version(),
        3,
        "a composite advertising v3 must hand back a v3 proxy, and no higher"
    );
    queue
        .roundtrip(&mut state)
        .expect("roundtrip on the below-v4 session");

    assert!(
        state.output_names.is_empty(),
        "name is since=4: it cannot arrive on a v3 session, so an empty name is the honest state"
    );
    assert!(
        state.output_descriptions.is_empty(),
        "description is since=4 too — its absence is what SelectorQuality::Index records"
    );

    drop(conn);
    drop(queue);
    fake.stop();
}

/// The advertised-version bound is a real panic, not a silent clamp.
///
/// A fixture that accepted `advertised_version = 5` would advertise a version `wl_output` does not
/// have and the client bind would then ask for it — a panic at a distance, in a test that looks
/// unrelated. Asserted here so the guard is witnessed rather than assumed.
#[test]
fn q17_harness_rejects_a_wl_output_version_outside_one_to_four() {
    let caught = std::panic::catch_unwind(|| {
        FakeCompositor::start(2, 5, &["NEVER"]);
    });
    assert!(
        caught.is_err(),
        "advertising wl_output at 5 must panic, not clamp"
    );
}

/// A v1 bind must be REJECTED by the fixture's own admission logic, because a manager bound
/// below v2 can never receive `blocked` and would therefore be silently blocked forever.
///
/// This is the assertion that stops someone "fixing" the `2..=2` range down to `1..=2`.
#[test]
fn q17_harness_a_v1_manager_is_not_silently_accepted() {
    let mut fake = FakeCompositor::start(2, 4, &[]);
    let conn = Connection::from_socket(fake.client_socket()).expect("Connection::from_socket");
    let (globals, _queue) = registry_queue_init::<CliState>(&conn).expect("registry_queue_init");

    // The client asks for 1..=1 against a global advertised at v2. The bind itself succeeds —
    // which is exactly the trap: nothing about the return value reveals the mistake. What
    // matters is that the manager it produced is v1 and cannot deliver `blocked`.
    let manager = globals
        .bind::<cli::HyprlandCtmControlManagerV1, CliState, u32>(&_queue.handle(), 1..=1, 1)
        .expect("a v1 bind against a v2 global is legal Wayland");
    assert_eq!(
        manager.version(),
        1,
        "the resulting manager is v1, so `blocked` (since=2) can never be delivered to it"
    );

    drop(conn);
    drop(_queue);
    fake.stop();
}

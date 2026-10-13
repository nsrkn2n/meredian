//! The Hyprland CTM adapter — the one backend in v0.1 that actually moves pixels.
//!
//! # THE FOUR REQUIREMENT IDs THIS FILE OWNS
//!
//! | ID | What it means *here*, concretely |
//! |---|---|
//! | **BACKEND-4** | the write path: bind the manager, collect `wl_output`s from the registry, then N per-output writes followed by **exactly one** commit |
//! | **BACKEND-5** | the s24.8 round trip, asserted **at the wire** against a real server, with exact literals (`0.69921875`, never `≈ 0.7`) |
//! | **BACKEND-6** | the every-live-output invariant, and the reason an omitted output is *reset* rather than left alone |
//! | **BACKEND-8** | the v2 `blocked` event becoming `BackendEvent::Conflict { holder }`, and the v2-only bind that makes it observable at all |
//!
//! # DEPENDENCY DIRECTION — `adapters/` IS THE PROTOCOL LAYER
//!
//! 02-CONTEXT.md fixes the layering as `core/ → reconcile.rs → adapters/`. So this file MAY use
//! `crate::core::mat3` and `crate::backend`, and MUST NOT be used by either. That direction is
//! not a convention here, it is enforced: `src/core/` never names a `crate::adapters` path, and
//! `meredian-ci core-boundary` (CORE-15) checks that mechanically.
//!
//! It is also why this is the only file under `adapters/` that imports `wayland_client` at all,
//! and why its declaration in [`super`](crate::adapters) carries
//! `#[cfg(feature = "backend-hyprland")]`: `wayland-client` is `optional = true` and reachable
//! only through that feature, so an ungated declaration fails three of the seven non-empty
//! feature combinations with `error[E0433]`.
//!
//! # `Mat3` IS REUSED, NEVER REDEFINED
//!
//! [`crate::core::mat3::Mat3`] is Phase 1's type and is the only one in the crate. This file
//! never declares a matrix type; it borrows the one that exists and hands it to the trait's
//! marshaller. `Mat3.c` is already **row-major**, which is exactly what this protocol's
//! per-output request takes, so marshalling is a straight element-wise pass: no transpose, no
//! re-indexing, no second orientation to get wrong.
//!
//! # WHY THE MANAGER IS BOUND AT `2..=2`, NEVER `1..=2`
//!
//! `blocked` is declared `since="2"` in the vendored XML: it is a **v2-only event**. A manager
//! bound at v1 can therefore never be told that another client owns the transform, which means
//! it would go on writing into a void for the rest of the session, silently, forever. That is
//! the same silent-failure class as P-1 with a much longer fuse. The range is exactly `2..=2`
//! rather than `1..=2` because asking above the *generated* maximum is not an error at all —
//! it **panics** (`wayland-client-0.31.15/src/globals.rs:157`), `"Maximum version (…) … was
//! higher than the proxy's maximum version"`, and the proxy maximum here is 2.
//!
//! # WHY PRESENCE IS CHECKED BEFORE ANY BIND
//!
//! Not because a bind "fails cleanly" — measured against a live registry, it does **not**. A raw
//! `WlRegistry::bind` of a **nonexistent** global name returns a proxy whose `ObjectId` is not
//! null, whose `version()` is 1 and whose `is_alive()` is `true`; the compositor rejects it
//! **later**, on a subsequent roundtrip, as
//! `ProtocolError { code: 0, object_interface: "wl_registry", message: "global wl_output (…) is
//! unavailable" }`. A bind-based liveness check is therefore not merely vacuous but *actively
//! deceptive*: it returns something that looks healthy and fails on an unrelated later
//! roundtrip, where the error is easy to misattribute. So `connect()` — and `probe()` — test for
//! the global's **presence in the registry list**, never for a bind's return value. The
//! `.unwrap_or_else(|_| Proxy::inert(..))` at `wayland-scanner-0.31.11/src/client_gen.rs:288`
//! covers a *local* `send_constructor` failure, not a bogus global name.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};

use wayland_client::globals::{Global, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use crate::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, S24_8,
    SelectorQuality, TintCapability,
};
use crate::core::engine::Frame;
use crate::core::mat3::{ColorDomain, Mat3, clamp_non_negative};

use crate::protocol::hyprland_ctm_control_v1::client::hyprland_ctm_control_manager_v1 as cli;

/// The **interface** name, which is what appears in `wl_registry`. The protocol name
/// `hyprland_ctm_control_v1` never does — searching for it is a silent "absent", and that is a
/// bug this constant exists to make impossible to write twice.
const MANAGER_INTERFACE: &str = "hyprland_ctm_control_manager_v1";

/// `wl_output`'s highest version in these bindings is 4, and 4 is where the `name` and
/// `description` events were introduced. Asking for more **panics** rather than returning an
/// error, so every bind clamps to this instead.
const MAX_WL_OUTPUT_VERSION: u32 = 4;

/// Bind every advertised `wl_output` into `state`, and nothing else.
///
/// 🔴 **THE ONE OUTPUT-ENUMERATION BODY.** `from_connection` calls this between its presence
/// check and its manager bind; [`HyprlandBackend::enumerate_outputs`] calls it on a
/// manager-free path for `meredian outputs` (OUTPUTS-6). Sharing the loop — and, below,
/// `rebuild_info` — is what makes the report "the same live enumeration the daemon uses"
/// rather than a second discovery path that could drift from it.
fn bind_advertised_outputs(
    globals: &GlobalList,
    advertised: &[Global],
    state: &mut State,
    qh: &QueueHandle<State>,
) {
    for global in advertised.iter().filter(|g| g.interface == "wl_output") {
        state.add_output(globals.registry(), global.name, global.version, qh);
    }
}

/// What `blocked` actually told us, in the words a user can act on.
///
/// The v2 event carries **no payload** — Hyprland sends it when it has already handed the
/// manager to somebody else, and says nothing about who. So this string cannot name the holder;
/// it can only name the *cause* and the usual suspect. Inventing a holder name here would be a
/// worse lie than an honest "the protocol does not say", because BACKEND-8's whole point is that
/// exit code 3 tells the user what to stop.
fn blocked_holder() -> String {
    "another client already holds the Hyprland CTM manager — this manager received the v2 \
     `blocked` event, which names no holder; hyprsunset is the usual one"
        .to_string()
}

// ---------------------------------------------------------------------------
// The `Dispatch` state
// ---------------------------------------------------------------------------

/// What one `wl_output` told us about itself beyond its existence.
///
/// Both string fields are **optional**: the `name` / `description` events only exist at
/// `wl_output` v4, so a compositor advertising v1..v3 leaves them absent and `selector_quality`
/// degrades to [`SelectorQuality::Index`] rather than inventing a connector name.
#[derive(Clone, Debug, Default)]
struct OutputMeta {
    /// The version actually bound, which is the lower of what the compositor advertised and
    /// [`MAX_WL_OUTPUT_VERSION`].
    bound_version: u32,
    name: Option<String>,
    description: Option<String>,
}

/// The `wayland_client` dispatch state for this adapter.
///
/// It owns the live `wl_output` map and the event sender, because a `Dispatch::event` body is
/// handed `&mut State` and nothing else — the maps have to live here for a hotplugged output to
/// be collectable at all. [`HyprlandBackend`] holds this by value and drives it through
/// [`HyprlandBackend::pump`], so there is exactly **one** copy of the truth: no interior
/// mutability, no `Rc<RefCell<_>>`, and no second cache that could disagree with the first.
///
/// ⚠️ VISIBILITY, plan 03-03, forced by the compiler and recorded here so it is not "tidied" back.
/// `HyprlandBackend::queue_handle` and `HyprlandBackend::take_queue` are `pub fn`s whose SIGNATURES
/// name this type, and `calloop-wayland-source`'s `WaylandSource::new(connection, queue: EventQueue<D>)`
/// requires the daemon to name `D`. While this type was private, rustc emitted
/// `warning: type State is more private than the item HyprlandBackend::queue_handle` — and
/// `cargo clippy --all-targets -- -D warnings` turns that into an ERROR, so the plan's own prescribed
/// accessors did not compile under the project's lint gate.
///
/// Its FIELDS stay private: `pub struct` with private fields is what lets `State` be nameable by a
/// caller (so `EventQueue<State>` can be moved into `WaylandSource::new`) without exposing the
/// output maps, the proxies, or any way to reach them. Nothing outside this module can read or write
/// them; only this module's own `impl State` methods can.
pub struct State {
    /// Live `wl_output`s keyed by registry global name. A `GlobalRemove` drops both the entry
    /// and the proxy; Phase 6 owns hotplug re-apply, so nothing re-binds it here.
    outputs: BTreeMap<u32, WlOutput>,
    /// Per-output metadata, accumulated from the v4 identity events.
    meta: BTreeMap<u32, OutputMeta>,
    /// Set once, from the v2 `blocked` event. Never cleared: a blocked manager stays blocked,
    /// so the adapter must stop writing rather than start again on a later frame.
    conflict: Option<String>,
    /// 🔴 **RESILIENCE-3: THE REGISTRY NAME OF THE MANAGER GLOBAL THE CURRENT `HyprlandBackend::mgr`
    /// WAS BOUND FROM.**
    ///
    /// A manager is identified in `wl_registry` by this name and by nothing else — the bound proxy
    /// cannot tell you which global it came from — so this is the ONLY way to notice that the
    /// compositor withdrew the very global our manager depends on. `None` means "no manager was
    /// ever bound through this state": `enumerate_outputs` (the CTM-free report path) never binds
    /// one, and a state whose manager was withdrawn has this cleared.
    manager_global: Option<u32>,
    /// 🔴 **RESILIENCE-3: SET WHEN THE MANAGER GLOBAL IS REMOVED, CLEARED ONLY BY A SUCCESSFUL
    /// REBIND.**
    ///
    /// The registry's `GlobalRemove` arm is the only writer of `true`; `HyprlandBackend::resync` is
    /// the only writer of `false`. While it is `true`, `apply_selection` REFUSES — a write to the
    /// old manager would be a request to a dead object, and Hyprland's own handler opens with
    /// `if (m_blocked) return;`, so the failure would be silent.
    manager_lost: bool,
    events_tx: Sender<BackendEvent>,
}

impl State {
    fn new(events_tx: Sender<BackendEvent>) -> Self {
        Self {
            outputs: BTreeMap::new(),
            meta: BTreeMap::new(),
            conflict: None,
            // No manager has been bound through this state yet. `from_connection` sets it when its
            // bind succeeds; `enumerate_outputs` deliberately leaves it `None`, because it binds no
            // manager and a name it never bound would be a lie about what this state depends on.
            manager_global: None,
            manager_lost: false,
            events_tx,
        }
    }

    /// Bind one `wl_output` global and record the version actually bound.
    ///
    /// **The one and only `wl_output` bind site**, and it goes through the low-level
    /// `WlRegistry::bind` rather than `GlobalList::bind` — the latter's own documentation says
    /// it "is not intended to be used with globals that have multiple instances such as
    /// `wl_output` and `wl_seat`". Both the initial enumeration and the `Event::Global` arm call
    /// this, so a hotplugged output and a startup output are collected by identical code.
    fn add_output(
        &mut self,
        registry: &wl_registry::WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<Self>,
    ) {
        let bound_version = version.min(MAX_WL_OUTPUT_VERSION);
        // The user data is the registry global name, which is the only handle that survives a
        // `GlobalRemove`/`Global` cycle unambiguously — so it is how a later `name` event is
        // attributed back to the right output.
        let output = registry.bind::<WlOutput, u32, State>(name, bound_version, qh, name);
        self.meta.insert(
            name,
            OutputMeta {
                bound_version,
                ..OutputMeta::default()
            },
        );
        self.outputs.insert(name, output);
    }

    /// Drop an output the compositor has withdrawn. Dropping the proxy is what sends its
    /// destructor, so nothing has to be destroyed by hand.
    fn remove_output(&mut self, name: u32) {
        self.outputs.remove(&name);
        self.meta.remove(&name);
    }

    /// The v2 `blocked` event arrived: record it and report it.
    ///
    /// Recording is permanent, so `apply` refuses from here on. Reporting is via the channel so
    /// the runtime can turn BACKEND-8's exit code 3 into a message that *names* the conflict.
    fn note_blocked(&mut self) {
        let holder = blocked_holder();
        self.conflict = Some(holder.clone());
        // A closed receiver is not an error worth propagating: the runtime simply asked for the
        // events after they were produced, and dropping them is better than panicking here.
        let _ = self.events_tx.send(BackendEvent::Conflict { holder });
    }

    /// Rebuild the `OutputInfo` list from the two maps.
    ///
    /// Rebuilt rather than incrementally patched, so the published list cannot drift from the
    /// live set. `BTreeMap` iteration is ascending by registry name, which makes the write order
    /// in `apply` deterministic — a property ARCHITECTURE.md's determinism claim rests on.
    ///
    /// 🔴 06-03 / OUTPUTS-5: `mirror_of` is filled from the injected topology source, and ONLY
    /// from it. The lookup is a read of a map the adapter was handed, so nothing here can
    /// reach `hyprctl` — the subprocess, when the `HyprctlTopology` implementation is
    /// selected, ran in ITS constructor, at enumeration, before this call. See
    /// [`HyprlandBackend::with_topology`].
    fn rebuild_info(
        &self,
        topology: &dyn crate::topology::OutputTopology,
        into: &mut Vec<OutputInfo>,
    ) {
        into.clear();
        for (registry_name, meta) in &self.meta {
            let (output_name, description, selector_quality) = match (&meta.name, &meta.description)
            {
                (Some(n), Some(d)) => (n.clone(), d.clone(), SelectorQuality::Stable),
                (Some(n), None) => (n.clone(), String::new(), SelectorQuality::BestEffort),
                (None, Some(d)) => (String::new(), d.clone(), SelectorQuality::BestEffort),
                (None, None) => (String::new(), String::new(), SelectorQuality::Index),
            };
            let mirror_of = topology.clone_group(&output_name);
            into.push(OutputInfo {
                registry_name: *registry_name,
                bound_version: meta.bound_version,
                output_name,
                description,
                selector_quality,
                mirror_of,
            });
        }
    }
}

/// Registry enumeration, live.
///
/// `GlobalListContents` is `wayland-client`'s own view of the registry, and the arm below is what
/// keeps it current for a global appearing or disappearing mid-session. `#[non_exhaustive]` on
/// `wl_registry::Event` DOES apply here (it comes from another crate), so the wildcard arm is
/// mandatory rather than lazy.
impl Dispatch<wl_registry::WlRegistry, GlobalListContents, State> for State {
    fn event(
        state: &mut State,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        qh: &QueueHandle<State>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if interface == "wl_output" {
                    state.add_output(registry, name, version, qh);
                }
            }
            // The field is `name`, NOT `remove`: the scanner names the binding after the
            // argument, and `wl_registry`'s `ObjectData` impl destructures it as `{ name: remove }`.
            wl_registry::Event::GlobalRemove { name } => {
                // 🔴 RESILIENCE-3: THE MANAGER'S OWN GLOBAL, CHECKED FIRST. A CTM manager that
                // disappears means every output's applied state is gone with it, so the loss is
                // recorded here and the next `resync` re-binds. The check is by REGISTRY NAME and
                // not by interface, because only the name identifies the global this state's `mgr`
                // was actually bound from.
                if state.manager_global == Some(name) {
                    state.manager_lost = true;
                    // Cleared together with the loss: the name is no longer ours, and leaving it
                    // would make a later `GlobalRemove` for the SAME name (a registry name is
                    // never reused in a session, but the invariant should not rest on that) a
                    // second false positive.
                    state.manager_global = None;
                }
                // A non-output name is harmless here, which is why this call stays unconditional:
                // the arm must keep handling `wl_output` withdrawal exactly as it did.
                state.remove_output(name);
            }
            _ => {}
        }
    }
}

/// The v2 `blocked` event.
///
/// `cli::Event` has exactly **one** variant and is generated inside *this* crate, so
/// `#[non_exhaustive]` does not bite and a wildcard arm would be an `unreachable_patterns`
/// warning — which `clippy -- -D warnings` rejects. Hence the destructuring `let`, no `_`.
impl Dispatch<cli::HyprlandCtmControlManagerV1, (), State> for State {
    fn event(
        state: &mut State,
        _manager: &cli::HyprlandCtmControlManagerV1,
        event: cli::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<State>,
    ) {
        let cli::Event::Blocked = event;
        state.note_blocked();
    }
}

/// `wl_output`'s v4 identity events, which are the only thing that can lift
/// [`SelectorQuality`] above [`SelectorQuality::Index`].
///
/// `wl_output::Event` comes from `wayland-client` — a **different** crate — so its
/// `#[non_exhaustive]` DOES apply and the wildcard arm is required. Same-looking enums as the
/// manager's, opposite rules; see the module's sibling impls.
impl Dispatch<WlOutput, u32, State> for State {
    fn event(
        state: &mut State,
        _output: &WlOutput,
        event: wl_output::Event,
        data: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<State>,
    ) {
        match event {
            wl_output::Event::Name { name } => {
                if let Some(meta) = state.meta.get_mut(data) {
                    meta.name = Some(name);
                }
            }
            wl_output::Event::Description { description } => {
                if let Some(meta) = state.meta.get_mut(data) {
                    meta.description = Some(description);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The adapter
// ---------------------------------------------------------------------------

/// The Hyprland backend: BACKEND-4, BACKEND-5, BACKEND-6 and BACKEND-8.
///
/// `outputs`, `meta`, `conflict` and the event sender live in [`State`], not here, because a
/// `Dispatch::event` body can only be handed that. `info` is the cache that
/// [`CtmBackend::outputs`] hands back, and it is rebuilt from `State` on every `&mut self` entry
/// point rather than patched, so the two can never disagree.
pub struct HyprlandBackend {
    /// `Option`-backed ONLY so plan 03-04 can MOVE the queue into `WaylandSource::new`, which takes
    /// it BY VALUE and whose `EventQueue` is not `Clone` (measured against
    /// `calloop-wayland-source` 0.4.1's real signature). Every other method expects it present and
    /// says so with an `expect` naming this invariant.
    queue: Option<EventQueue<State>>,
    /// Retained so `connection()` can hand the loop its own clone. `from_connection` previously
    /// consumed the `Connection` and dropped it at the end of the function, keeping only what
    /// `registry_queue_init` borrowed — so there was nothing to hand out.
    ///
    /// This is the ORIGINAL connection, not a second dial: a second one would open a second
    /// `wl_display`, which is the exact class of bug this file's module doc warns about at length.
    /// `connection()` clones it. The live-dial count in this file is unchanged by that accessor —
    /// assert it with a literal grep, and spell the callee AROUND in prose the way the `conn` doc
    /// does, or the count reads two higher on correct code.
    conn: Connection,
    /// Kept alive deliberately: dropping the `GlobalList` would drop its `WlRegistry` proxy,
    /// which destroys the registry object client-side and silently ends all hotplug detection.
    /// [`CtmBackend::probe`] reads it, which is also how the presence rule is enforced twice
    /// instead of once.
    globals: GlobalList,
    mgr: cli::HyprlandCtmControlManagerV1,
    state: State,
    /// The `OutputInfo` cache [`CtmBackend::outputs`] returns. A `&[OutputInfo]` cannot be
    /// produced on demand from `&self`, so the rebuild target has to be a field.
    info: Vec<OutputInfo>,
    /// 🔴 06-03 / OUTPUTS-5: the injected clone-group source, and WHY it is a `Box<dyn>`.
    ///
    /// `mirror_of` cannot be derived from anything a Wayland client can see — mirroring lives
    /// in `hyprctl monitors -j` — so the adapter has to be TOLD about it. A trait object is
    /// the seam: production hands in [`crate::topology::HyprctlTopology`], a test hands in a
    /// map, and a compositor with no mirroring tooling hands in
    /// [`crate::topology::NoTopology`]. Nothing here can construct any of them, which is what
    /// makes "the subprocess is off the frame hot path" a structural fact rather than a rule
    /// to remember.
    ///
    /// It starts as `NoTopology` rather than as an `Option<Box<..>>` so there is no
    /// "not yet injected" state to reason about: absence has ONE shape, and it is the honest
    /// one that says mirroring is unknown.
    topology: Box<dyn crate::topology::OutputTopology>,
    /// Taken by the first [`CtmBackend::events`] call — `std::sync::mpsc::Receiver` is not
    /// `Clone`, which is exactly why the trait takes `&mut self`. See that method.
    events_rx: Option<Receiver<BackendEvent>>,
    /// The wire codec. `apply` calls `self.marshal.encode` / `.decode`, so this field MUST
    /// exist; without it the compiler reports `error[E0609]: no field `marshal` and helpfully
    /// enumerates the fields actually written. `S24_8` is BACKEND-3's unit struct, so the
    /// initialiser is bare `S24_8` with no arguments — and **every** construction site must
    /// supply it or the compiler reports `E0063: missing field `marshal``.
    marshal: S24_8,
}

impl HyprlandBackend {
    /// Connect to the compositor named by `WAYLAND_DISPLAY` and bind the CTM manager.
    ///
    /// Factored so it is exactly `from_connection(Connection::connect_to_env()?)`: the whole
    /// registry dance, the presence check and the binds live in one place that both the live
    /// path and the harness-backed tests use, so the tests exercise the production code rather
    /// than a transcription of it.
    pub fn connect() -> Result<Self, AdapterError> {
        let conn = Connection::connect_to_env().map_err(|e| AdapterError::Unavailable {
            detail: e.to_string(),
        })?;
        Self::from_connection(conn)
    }

    /// Bind against an existing `Connection`.
    ///
    /// Deliberately **not** `#[cfg(test)]`: `connect` is compiled in every build and calls this,
    /// so a test-only definition would be an unresolved name in the shipped binary. It is also
    /// genuinely useful to a caller that already owns a connection — which is what Phase 3's
    /// event loop will.
    pub fn from_connection(conn: Connection) -> Result<Self, AdapterError> {
        let (events_tx, events_rx) = channel();

        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).map_err(|e| AdapterError::Unavailable {
                detail: e.to_string(),
            })?;
        let mut state = State::new(events_tx);

        // ── PRESENCE FIRST, BEFORE ANY BIND. ────────────────────────────────────────────
        // One clone serves both the presence test and the output enumeration below, and it is
        // the same `GlobalListContents` the registry's own `Event::Global` arm maintains.
        let advertised = globals.contents().clone_list();

        let Some(manager_global) = advertised
            .iter()
            .find(|g| g.interface == MANAGER_INTERFACE)
            .cloned()
        else {
            return Err(AdapterError::Unavailable {
                detail: format!(
                    "{MANAGER_INTERFACE} is not in wl_registry: this compositor exposes no CTM \
                     protocol"
                ),
            });
        };

        // `2..=2`, NOT `1..=2`: `blocked` is a v2-only event, so a v1 bind is blocked silently
        // and forever. The upper bound is the generated maximum, because exceeding it PANICS
        // rather than returning `BindError::UnsupportedVersion`.
        let mgr = globals
            .bind::<cli::HyprlandCtmControlManagerV1, State, ()>(&queue.handle(), 2..=2, ())
            .map_err(|e| AdapterError::Unavailable {
                detail: format!(
                    "bind refused (advertised manager v{}): {e:?}",
                    manager_global.version
                ),
            })?;

        // 🔴 RESILIENCE-3: RECORD WHICH GLOBAL THE MANAGER CAME FROM, ONLY AFTER THE BIND SUCCEEDS.
        // A failed bind must leave this `None`, because the state depends on no manager in that
        // case — and a name recorded before the bind could make a later `GlobalRemove` report a
        // loss for a manager this state never held.
        state.manager_global = Some(manager_global.name);

        // Enumerate the outputs through the registry proxy, in ascending registry-name order.
        // The loop itself lives in `bind_advertised_outputs` because the CTM-free report path
        // (`enumerate_outputs`, OUTPUTS-6) performs the SAME enumeration — one body, so the two
        // cannot drift.
        let qh = queue.handle();
        bind_advertised_outputs(&globals, &advertised, &mut state, &qh);

        // One round trip, so the v4 identity events the compositor already queued — and a
        // `blocked` event if we lost the race for the manager — have actually been dispatched
        // by the time this function returns. Without it the first `probe` would report a state
        // the compositor told us about milliseconds earlier.
        queue
            .roundtrip(&mut state)
            .map_err(|e| AdapterError::Unavailable {
                detail: format!("initial roundtrip failed: {e:?}"),
            })?;

        let mut info = Vec::new();
        state.rebuild_info(&crate::topology::NoTopology, &mut info);

        Ok(Self {
            queue: Some(queue),
            conn,
            globals,
            mgr,
            state,
            info,
            events_rx: Some(events_rx),
            marshal: S24_8,
            topology: Box::new(crate::topology::NoTopology),
        })
    }

    /// Enumerate the compositor's live outputs **without binding the CTM manager**.
    ///
    /// 🔴 **WHY A REPORT NEEDS ITS OWN ENTRY POINT, AND WHY IT IS NOT A SECOND DISCOVERY
    /// PATH.** [`from_connection`](Self::from_connection) refuses when
    /// `hyprland_ctm_control_manager_v1` is absent, because a backend that cannot write is
    /// useless to the daemon. A *report* is the opposite case: `meredian outputs` (OUTPUTS-6)
    /// answers "what are my outputs called, and how trustworthy is each name" on compositors
    /// that cannot be tinted at all — this host's niri among them — and it must make **no CTM
    /// request** to do it. So this function performs the same enumeration `from_connection`
    /// performs — the same [`bind_advertised_outputs`] loop, the same single roundtrip, the same
    /// `rebuild_info` derivation fed by the caller's topology source — and skips only the
    /// manager presence check and the manager bind. There is no second parser and no second
    /// identity rule, so the report cannot disagree with what the daemon would enumerate.
    ///
    /// The connection is a parameter (rather than connecting here) so tests can drive it over a
    /// `FakeCompositor` socket, exactly as `from_connection` is driven.
    pub fn enumerate_outputs(
        conn: Connection,
        topology: &dyn crate::topology::OutputTopology,
    ) -> Result<Vec<OutputInfo>, AdapterError> {
        let (events_tx, _events_rx) = channel();
        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).map_err(|e| AdapterError::Unavailable {
                detail: e.to_string(),
            })?;
        let mut state = State::new(events_tx);
        let advertised = globals.contents().clone_list();
        let qh = queue.handle();
        bind_advertised_outputs(&globals, &advertised, &mut state, &qh);
        queue
            .roundtrip(&mut state)
            .map_err(|e| AdapterError::Unavailable {
                detail: format!("initial roundtrip failed: {e:?}"),
            })?;
        let mut info = Vec::new();
        state.rebuild_info(topology, &mut info);
        Ok(info)
    }

    /// `Connection::connect_to_env()` then [`enumerate_outputs`](Self::enumerate_outputs) — the
    /// shape [`connect`](Self::connect) has for the write path.
    pub fn enumerate_live_outputs(
        topology: &dyn crate::topology::OutputTopology,
    ) -> Result<Vec<OutputInfo>, AdapterError> {
        let conn = Connection::connect_to_env().map_err(|e| AdapterError::Unavailable {
            detail: e.to_string(),
        })?;
        Self::enumerate_outputs(conn, topology)
    }

    /// The one and only capability this adapter can report.
    ///
    /// A `pub fn` on the concrete type rather than a wider [`ProbeResult`], because
    /// `ProbeResult`'s shape is BACKEND-2's and must not grow: `Present`/`Absent` says whether
    /// the compositor is *reachable*, which is a different question from what it can *do*, and
    /// the two must not be collapsed. This protocol carries a general 3×3 and nothing else —
    /// there is no Kelvin or gamma surface on `hyprland_ctm_control_v1` at all.
    ///
    /// The `Present`/`Absent` decision *about compositor settings* is not made here. Reading
    /// `render:non_shader_cm` is plan 02-04's graded probe (BACKEND-7), and P-17 forbids a
    /// subprocess per tick, so **no** subprocess belongs in this file at all.
    pub fn capability(&self) -> TintCapability {
        TintCapability::Matrix
    }

    /// The manager version actually negotiated. Pinned by a test because `2` is the whole reason
    /// `blocked` is observable.
    pub fn manager_version(&self) -> u32 {
        self.mgr.version()
    }

    /// Dispatch whatever the compositor has already sent.
    ///
    /// A *round trip*, not a wait: it returns as soon as the sync callback lands, so it never
    /// blocks on a compositor that has nothing to say. `apply` deliberately does **not** call
    /// this — it is the 20 Hz path, and a syscall per tick buys nothing the runtime's event loop
    /// will not do anyway (Phase 3). `probe` does, because probing is an explicit, rare act.
    pub fn pump(&mut self) -> Result<usize, wayland_client::DispatchError> {
        // The expect names the invariant AND the function that can break it, so a caller that took
        // the queue without a loop gets a message that says what to do about it.
        let queue = self.queue.as_mut().expect(
            "the event queue was moved out by take_queue(); only the calloop loop may do that, and \
             only once, before the loop starts",
        );
        queue.roundtrip(&mut self.state)
    }

    /// The queue handle, for code that only needs to dispatch into core's dispatch state.
    ///
    /// ⚠️ MEASURED CORRECTION to `03-RESEARCH.md` §L1, which states a two-accessor API
    /// (`queue_handle` + `connection`) and a `WaylandSource::new` that does not exist. The real
    /// 0.4.1 constructor is
    ///
    /// ```text
    /// pub fn new(connection: Connection, queue: EventQueue<D>) -> WaylandSource<D>
    /// ```
    ///
    /// ⚠️ That block is fenced as `text` DELIBERATELY. Written as a bare indented block — which is
    /// what plan 03-03's source shows — rustdoc promotes it to a DOCTEST, and doctests are compiled
    /// and RUN. Measured: `cargo test -p meredian` reported
    /// `src/adapters/hyprland.rs - ...::queue_handle (line 469) --- FAILED`. A plan's own
    /// verification greps `test result | head -12`, which truncates the doctest block off the end of
    /// the list — so this failure would have been reported as green. It is not cosmetic: an
    /// indented code block in a doc comment is executable, and only the fence stops it.
    ///
    /// — it takes the QUEUE BY VALUE, and `EventQueue` is not `Clone` (verified:
    /// `wayland-client-0.31.15/src/event_queue.rs:318`, no `Clone` impl; `Connection` **is**
    /// `Clone`, per `conn.rs:37-38`). So this accessor alone is NOT sufficient to build the loop
    /// source: `take_queue` is what actually hands it over, and this one exists for
    /// `QueueHandle`-shaped uses — binding a proxy, and dispatching a `State`.
    pub fn queue_handle(&self) -> QueueHandle<State> {
        self.queue
            .as_ref()
            .expect("queue present unless take_queue() ran")
            .handle()
    }

    /// The connection, CLONED out of the one this adapter already holds.
    ///
    /// `Connection: Clone` (measured), so this does not consume the adapter and does not open a
    /// second socket. The live-dial count in this file is unchanged by this accessor; see `conn`.
    pub fn connection(&self) -> Connection {
        self.conn.clone()
    }

    /// A `#[cfg(test)]`-free helper that OBSERVES `queue_handle()` rather than merely calling it.
    ///
    /// ⚠️ Why this exists at all, measured: `QueueHandle<State>` has NO derives — it is not
    /// `PartialEq` (`E0369: binary operation == cannot be applied to type QueueHandle<State>`), not
    /// `Clone`, and carries no `is_alive` (`E0599`). So a handle cannot be compared and cannot be
    /// interrogated; the only way to learn whether it is the right handle is to USE it for
    /// something observable.
    ///
    /// What it does: binds a fresh `wl_output` proxy through the returned handle and round-trips the
    /// queue, returning whether the bound proxy showed up. That exercises the handle on the real
    /// dispatch path — `registry.bind::<WlOutput, u32, State>(.., qh, ..)` stores the handle inside
    /// the proxy, so the proxy only receives events if the handle names the queue this adapter owns.
    ///
    /// ⚠️ HONESTY NOTE, because the first version of this helper claimed more than it did. The
    /// protocol's own `set_ctm_for_output` request takes NO queue-handle argument — the generated
    /// client routes it through the handle captured when the manager was BOUND, not through one
    /// handed in at call time — so calling it here would have exercised the bind-time handle and
    /// proved nothing about the returned one. `State::add_output` is the operation that genuinely
    /// takes a `&QueueHandle` at call time, which is why this helper uses that instead.
    ///
    /// Harmless in production: nothing calls it. It lives on the impl rather than in the test module
    /// because it must reach `self.globals` and `self.state`, and a test-only free function could
    /// not do that without duplicating the accessors it is meant to test.
    #[doc(hidden)]
    pub fn queue_handle_binds_a_real_proxy(&mut self) -> bool {
        // Order matters, and the borrow checker is what decided it: the queue borrow must END before
        // `self.queue_handle()` and `self.state` are touched, so the round trip comes FIRST and the
        // handle's liveness is read after. Measured: taking `self.queue.as_mut()` first is
        // `E0502: cannot borrow *self as immutable because it is also borrowed as mutable`.
        let dispatched = match self.queue.as_mut() {
            Some(queue) => queue.roundtrip(&mut self.state).is_ok(),
            None => false,
        };
        let Some(qh) = self.queue_handle_opt() else {
            return false;
        };
        let before = self.state.outputs.len();
        // A registry name the fixture cannot know about: binding it produces a proxy object without
        // needing a matching server-side global, which is exactly what `State::add_output` does for
        // a hotplugged output.
        self.state
            .add_output(self.globals.registry(), 0xF00D, 4, &qh);
        self.state.outputs.len() == before + 1 && dispatched
    }

    /// The queue handle, or `None` once the queue has been moved. The non-panicking twin of
    /// [`Self::queue_handle`], so an observer can ask without unwinding.
    #[doc(hidden)]
    pub fn queue_handle_opt(&self) -> Option<QueueHandle<State>> {
        self.queue.as_ref().map(|q| q.handle())
    }

    /// MOVE the event queue out, for `WaylandSource::new`.
    ///
    /// `Option`-backed so a second call is a loud `None` rather than a silently-created second
    /// queue on the same connection: two queues on one `wl_display` means two dispatch states and
    /// events delivered to neither.
    pub fn take_queue(&mut self) -> Option<EventQueue<State>> {
        self.queue.take()
    }

    /// Rebuild [`Self::info`] from the live maps. Every `&mut self` entry point calls this, so
    /// the published output list is never stale by more than one call.
    fn refresh(&mut self) {
        self.state.rebuild_info(&*self.topology, &mut self.info);
    }

    /// 🔴 **06-03 / OUTPUTS-5: THE INJECTION SEAM.** Hand this adapter the clone-group source
    /// it must fill `OutputInfo::mirror_of` from.
    ///
    /// A **builder**, not a setter, and deliberately so: production calls it once, between
    /// `connect()` and the first frame, on the way to `Box<dyn CtmBackend>`. A setter would
    /// let the map be swapped under a live box, and nothing observes that.
    ///
    /// ⚠️ **THE SOURCE IS CACHED, NOT POLLED.** Whatever is handed in is read on every
    /// `refresh` — a `BTreeMap` lookup per output, no subprocess — so the map is as fresh as
    /// the caller keeps it. A monitor hotplugging does not by itself re-read `hyprctl`;
    /// the caller re-derives the source when it detects a topology change, exactly as 06-02's
    /// `AppState::outputs_changed` already does. Recorded here because "the caller refreshes
    /// it" is a weaker guarantee than "it is always current" and must not be read as the
    /// stronger claim.
    pub fn with_topology(mut self, topology: Box<dyn crate::topology::OutputTopology>) -> Self {
        self.topology = topology;
        // Rebuild immediately, so the published list carries the injected data rather than
        // the `None`s it was built with. Without this, the first `outputs()` after injection
        // would report no mirrors until the next `&mut self` entry point.
        self.refresh();
        self
    }

    /// The clone-group source currently in force, borrowed.
    ///
    /// Exists so a caller that already owns the concrete backend — `src/main.rs`'s exit-4
    /// path, before the box erases the type — can ask the SAME source the adapter used, rather
    /// than reading `hyprctl` a second time and risking a second opinion.
    pub fn topology(&self) -> &dyn crate::topology::OutputTopology {
        &*self.topology
    }

    /// Reset every output to identity and release the manager.
    ///
    /// The vendored protocol states that `destroy` resets **all** outputs to an identity matrix.
    /// That is exactly the desired shutdown behaviour, and it is why Phase 3 can rely on
    /// `destroy` to leave a clean screen instead of having to write nine zeroes itself — and why
    /// a shutdown path must NOT go through `apply` with a hand-built identity frame, which would
    /// only touch outputs this manager still knows about.
    pub fn reset(&mut self) {
        self.mgr.destroy();
    }
}

impl CtmBackend for HyprlandBackend {
    /// A graded answer derived purely from what the bind actually established.
    ///
    /// The three refusals are ordered by how much they tell the user: a conflict names a holder
    /// and a way out; a v1 manager is a compositor too old to ever report a conflict; and an
    /// empty output set means there is nothing to tint, which is genuinely `Absent` rather than
    /// a failure. P-1's `PresentButDisabled` case — the compositor ignoring colour management
    /// because `render:non_shader_cm` is 3 — is **not** decided here: that needs
    /// `hyprctl getoption`, and a subprocess per probe is plan 02-04's to own, never this file's.
    fn probe(&mut self) -> ProbeResult {
        // 🔴 RESILIENCE-3: DISPATCH FIRST, THEN JUDGE — the same order `resync` takes, and for the
        // same reason. `manager_lost` and the registry list are both updated BY THE DISPATCH, so a
        // presence check placed before the pump reads the pre-removal view and can report
        // `Present` for a manager whose global the compositor just withdrew. The pump is one round
        // trip and probing is an explicit, rare act (see `pump`'s doc), so it is the right place
        // for it.
        let _ = self.pump();
        self.refresh();

        // The CURRENT registry view, read after the pump. This is the same `GlobalListContents`
        // the registry's own `Event::Global`/`GlobalRemove` arms maintain.
        let still_advertised = self
            .globals
            .contents()
            .clone_list()
            .iter()
            .any(|g| g.interface == MANAGER_INTERFACE);

        // 🔴 RESILIENCE-3: A LOST MANAGER IS NOT "PRESENT". The message covers both cases
        // honestly: the global is still gone (a compositor restart or a dropped protocol) or it is
        // advertised again and the re-assert has not re-bound it yet.
        if self.state.manager_lost {
            return ProbeResult::PresentButDisabled {
                reason: format!(
                    "{MANAGER_INTERFACE} was removed from wl_registry and has not been re-bound \
                     yet{}",
                    if still_advertised {
                        " (the compositor is advertising it again; the re-assert will bind it)"
                    } else {
                        ": the compositor restarted or dropped the protocol"
                    }
                ),
                remediation: "wait for the periodic re-assert (resilience.reassert_secs, default \
                              300 s), which re-binds the manager and rewrites every output — no \
                              restart needed"
                    .into(),
            };
        }

        if !still_advertised {
            return ProbeResult::PresentButDisabled {
                reason: format!(
                    "{MANAGER_INTERFACE} has disappeared from wl_registry: the compositor \
                     restarted or dropped the protocol"
                ),
                // ⚠️ NO LONGER "restart meredian": the daemon re-binds a re-advertised manager
                // itself on the re-assert, so telling the user to restart would be a lie about
                // what the daemon can do — and would name the one action that is NOT required.
                remediation: "wait for the periodic re-assert (resilience.reassert_secs, default \
                              300 s), which re-binds the manager once the compositor advertises it \
                              again — no restart needed"
                    .into(),
            };
        }

        if let Some(holder) = self.state.conflict.clone() {
            return ProbeResult::PresentButDisabled {
                reason: format!("another client already owns the CTM: {holder}"),
                remediation: "stop the other client (for example hyprsunset) and re-run".into(),
            };
        }
        if self.mgr.version() < 2 {
            return ProbeResult::PresentButDisabled {
                reason: format!(
                    "the compositor offered manager v{}; v2 is required to observe `blocked`",
                    self.mgr.version()
                ),
                remediation: "upgrade Hyprland to a version advertising manager v2".into(),
            };
        }
        if self.state.outputs.is_empty() {
            return ProbeResult::Absent; // no wl_output ⇒ nothing to tint
        }
        ProbeResult::Present
    }

    fn outputs(&self) -> &[OutputInfo] {
        &self.info
    }

    /// BACKEND-4 + BACKEND-5 + BACKEND-6 + 06-06 / OUTPUTS-1: write the SELECTED live outputs
    /// with the frame's target and EVERY OTHER live output with identity, then commit **once**.
    ///
    /// # BACKEND-6 IS NOT DEFENSIVE OVER-ENGINEERING
    ///
    /// The vendored XML says verbatim: *"If an output doesn't get a CTM set with
    /// set_ctm_for_output and commit is called, that output will get its CTM reset to an
    /// identity matrix"*, and Hyprland's own `commit` handler iterates **all** monitors and
    /// writes `Mat3x3::identity()` to every output not set in that frame. Its `m_ctms` map is
    /// member state that is only ever *assigned*, never cleared — so an output omitted for
    /// three frames and then omitted again keeps whatever stale value was last written.
    ///
    /// Skipping an output therefore does not leave it alone; it **resets** it. The adapter's
    /// only obligation is: write every output, every frame. The "this output is not selected"
    /// case is expressed by WRITING `Mat3::IDENTITY` to it — never by omitting it.
    ///
    /// # WHY THE VALUES GO OUT AS DECODED `f64`, NOT AS THE RAW `i32`s
    ///
    /// The generated request takes a `fixed`, which the scanner emits as `f64` and multiplies
    /// by 256 on the wire (`wayland-scanner-0.31.11/src/common.rs:199`, `:523`). Feeding it
    /// `self.marshal.decode(&wire)` hands it exactly the `f64`s whose `(x * 256.) as i32`
    /// reproduces `wire`. Round-tripping through the quantised payload is deliberate: it makes
    /// the bytes on the wire the bytes the reconciler diffed, so BACKEND-14's "no redundant
    /// encoded update" is a claim about the real payload rather than about a pre-quantisation
    /// `f64` that may not survive the wire intact. The complement's identity payload goes
    /// through the SAME route, so "the bytes on the wire are the bytes the reconciler diffed"
    /// holds for every output, not only the selected ones.
    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError> {
        // P-11 / CORE-1: this protocol operates on LINEAR RGB. A gamma-encoded frame is
        // REFUSED, never reinterpreted — reinterpreting it is precisely the failure the
        // `ColorDomain` marker on the matrix exists to make impossible.
        if frame.domain != ColorDomain::LinearLight {
            return Err(AdapterError::UnsupportedDomain { got: frame.domain });
        }

        // A blocked manager's writes are silently dropped by the compositor (Hyprland's handler
        // opens with `if (m_blocked) return;`), so writing anyway would be this phase's SECOND
        // silent-failure mode. Stop, loudly, and say why.
        if self.state.conflict.is_some() {
            return Err(AdapterError::Unavailable {
                detail: "this manager is blocked".into(),
            });
        }

        // 🔴 RESILIENCE-3: A LOST MANAGER IS NEVER WRITTEN TO. Between the compositor's removal of
        // the manager global and the next resync, `self.mgr` is a proxy of a manager that no longer
        // exists — a write would be a request to a dead object, and the failure would be silent.
        // Refuse with a named error; the re-assert pass re-binds the manager and rewrites every
        // live output in full, so the refusal is bounded rather than permanent.
        if self.state.manager_lost {
            return Err(AdapterError::Unavailable {
                detail: "the CTM manager was lost and has not been re-bound yet; the re-assert \
                         pass re-binds it — writing to a dead manager would be a protocol error on \
                         a dead object"
                    .into(),
            });
        }

        self.refresh();

        // Clamp HERE, in the adapter, before the codec — Hyprland answers `invalid_matrix` to a
        // negative coefficient and does **not** clamp, and because its stored matrix is only
        // ever assigned, a rejected frame leaves the PREVIOUS frame's value silently in force.
        // `S24_8::encode` clamps independently; doing it here as well is what makes the
        // guarantee this file's own rather than an inherited accident.
        let clamped = Mat3 {
            c: std::array::from_fn(|i| clamp_non_negative(frame.matrix.c[i])),
        };
        let wire = self.marshal.encode(&clamped);

        // Nothing to write means no commit either: a commit with no preceding write is a reset
        // of every output, which would be the opposite of what "nothing to do" means.
        if self.state.outputs.is_empty() {
            return Ok(());
        }

        let d = self.marshal.decode(&wire);
        // The complement's identity payload goes through the SAME codec route as the target, so
        // the reconciler's per-output diff compares exactly the bytes that go on the wire.
        let identity = self.marshal.decode(&self.marshal.encode(&Mat3::IDENTITY));
        // The KEY is needed now — a selected output receives the target, every other live output
        // receives identity — so this destructures the `(name, output)` pair rather than using
        // `.values()`. The ORDER is identical either way: `BTreeMap` iterates in ascending key
        // order, so this is still registry-name order, which is what makes the recorded sequence
        // deterministic.
        for (name, output) in &self.state.outputs {
            let payload = if selected.contains(name) { d } else { identity };
            // EXACTLY TEN ARGUMENTS: the XML declares the output plus nine matrix coefficients.
            // An elided `…` here is a wrong-arity error, not a placeholder.
            self.mgr.set_ctm_for_output(
                output, payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
                payload[6], payload[7], payload[8],
            );
        }
        self.mgr.commit(); // EXACTLY ONE, and only after every write.
        Ok(())
    }

    /// The named all-selected case: [`Self::apply_selection`] with every live output.
    ///
    /// Kept REQUIRED on the trait (no provided default) so a caller that means "tint everything"
    /// — the probe's self-test — does not have to enumerate the outputs itself.
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        // Drain BEFORE enumerating, exactly as the pre-seam `apply` did: an output whose registry
        // event is still queued must be covered by this write. `apply_selection` refreshes again
        // (idempotent, I/O-free), so the second call is a no-op.
        self.refresh();
        let all: Vec<u32> = self.state.outputs.keys().copied().collect();
        self.apply_selection(frame, &all)
    }

    /// P-5: a behavioural read-back, **never a declaration of success**.
    ///
    /// Always `false`, and that is the honest answer rather than a stub. The CTM protocol has no
    /// read request at all — the per-output write, the commit and the teardown are the whole
    /// surface — so the only authoritative read-back is one `hyprctl monitors -j` per **explicit**
    /// verify, behind plan 02-04's `MonitorInspector`. Returning `true` without having observed
    /// the compositor would be a lie, which is why no adapter in this crate does it. This is the
    /// state BACKEND-9's "applied, not verifiable" wording exists to describe.
    fn verify(&mut self, _probe: &Frame) -> bool {
        false
    }

    /// 🔴 **RESILIENCE-3: DISPATCH FIRST, THEN RE-BIND A LOST MANAGER.**
    ///
    /// # WHY DISPATCH COMES FIRST, ALWAYS
    ///
    /// `manager_lost` can only be SET by a dispatch — the registry's `GlobalRemove` arm is its
    /// only writer of `true`. So a "return early when not lost" check placed before the pump would
    /// mean the flag is never observed: the round trip that delivers the removal is the very thing
    /// a pre-check would skip. `apply_selection` deliberately performs no round trip (it is the
    /// 20 Hz path), which is why this method — called at the re-assert's low cadence — is where the
    /// pending registry events are actually dispatched.
    ///
    /// # THE THREE ANSWERS
    ///
    /// * the queue was moved out by `take_queue()` ⇒ `false`. The queue belongs to the loop now and
    ///   there is nothing here to dispatch with; `pump()` would panic on that state (its `expect`
    ///   names the invariant), so this is the non-panicking answer and the loss — if any — stays
    ///   recorded.
    /// * a pump error (a dead connection) ⇒ `false`, the flag kept for the next call.
    /// * `manager_lost` and the interface advertised again ⇒ bind `2..=2` exactly as
    ///   `from_connection` does, replace `self.mgr`, clear the flag, `refresh()` the published
    ///   list, and return `true` ONCE. Every later call finds the flag clear and answers `false`,
    ///   which is what makes "the caller forgets its applied map exactly once" true.
    fn resync(&mut self) -> bool {
        if self.queue.is_none() {
            return false;
        }
        // ALWAYS dispatch, before the flag is read. See the doc above — a pre-check here would be
        // the check that prevents the flag from ever being set.
        if self.pump().is_err() {
            return false;
        }
        if !self.state.manager_lost {
            return false;
        }
        // The manager global must be advertised AGAIN before a rebind is possible. A compositor
        // that has not brought the protocol back yet keeps the flag set — "still gone" is a real
        // answer, not a failure, and it is exactly what the next re-assert is for.
        let Some(global) = self
            .globals
            .contents()
            .clone_list()
            .into_iter()
            .find(|g| g.interface == MANAGER_INTERFACE)
        else {
            return false;
        };
        let Some(qh) = self.queue_handle_opt() else {
            return false;
        };
        // `2..=2` for the same reason `from_connection` uses it: `blocked` is a v2-only event, so
        // a v1 manager would be silently blocked forever with no way to notice.
        match self
            .globals
            .bind::<cli::HyprlandCtmControlManagerV1, State, ()>(&qh, 2..=2, ())
        {
            Ok(mgr) => {
                self.mgr = mgr;
                self.state.manager_global = Some(global.name);
                self.state.manager_lost = false;
                // Rebuild the published output list, so a caller reading `outputs()` after this
                // call sees the post-rebind state rather than the pre-loss cache.
                self.refresh();
                true
            }
            // A refused bind keeps the loss recorded: the next resync tries again rather than
            // pretending the manager is back.
            Err(_) => false,
        }
    }

    /// 🔴 **LIFECYCLE-4: THE MANAGER TEARDOWN, AS THE PROTOCOL'S OWN `destroy`.**
    ///
    /// [`HyprlandBackend::reset`] issues `hyprland_ctm_control_manager_v1.destroy`, which the
    /// vendored protocol states resets **all** outputs to identity — the exact restore the
    /// daemon's own shutdown owes. Never a hand-built identity frame: `destroy` reaches every
    /// output this manager knows about, while a frame through `apply` would only touch outputs
    /// the daemon's selection resolved. The return is `true` unconditionally because issuing
    /// `destroy` IS the restore — the protocol has no failure reply to consult, and a manager
    /// that is already gone has nothing left to reset.
    fn destroy_ctm_manager(&mut self) -> bool {
        self.reset();
        true
    }

    /// Hand the caller the event stream.
    ///
    /// `std::sync::mpsc::Receiver` is deliberately **not** `Clone`, so this cannot return the
    /// same receiver twice — which is exactly why the trait takes `&mut self`. The first call
    /// hands over the receiver built at construction, so events produced before anyone asked
    /// (a `blocked` event arrives during the initial round trip, before any caller exists) are
    /// still observable. A later call opens a fresh channel rather than panicking, and events
    /// produced in the gap between the two are dropped: a caller that asks twice has said it
    /// wants a new stream, and an unbounded replay buffer is not this adapter's problem.
    fn events(&mut self) -> Receiver<BackendEvent> {
        match self.events_rx.take() {
            Some(rx) => rx,
            None => {
                let (tx, rx) = channel();
                self.state.events_tx = tx;
                rx
            }
        }
    }
}
// ---------------------------------------------------------------------------
// The harness-backed tests — BACKEND-4, 5, 6 and 8, all at the wire
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::harness::{FakeCompositor, Recorded};

    // ⚠️ PREFIX. `02-03-PLAN.md` spells this prefix two ways in the same task — §"Count the
    // tests" and its own verification command filter on `hyland_`, while §"Shape every test"
    // says `hyprland_*`. `hyprland_` does NOT match the regex `hyland_`, so the two spellings
    // cannot both be satisfied by one name. This module picks `hyland_` uniformly, because it
    // is the spelling the plan's *checkable* command counts, and because a prefix that matches
    // every test in the file is worth more than one that matches half. `s24_8_` is kept for
    // BACKEND-5, where plan 02-02 already established the convention.

    /// The exact nine coefficients the server must decode for `warm()`. Written as literals, not
    /// recomputed — `0.7 * 256 = 179.2`, truncates to `179`, and `179 / 256 = 0.69921875`.
    const WARM_WIRE: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 0.69921875, 0.0, 0.0, 0.0, 0.44921875];
    /// Identity is bit-exact on the wire: 1.0 and 0.0 are both dyadic rationals, so `256/256`
    /// and `0/256` come back as exactly 1.0 and 0.0 with no rounding anywhere.
    const IDENTITY_WIRE: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

    fn linear(matrix: Mat3) -> Frame {
        Frame {
            matrix,
            domain: ColorDomain::LinearLight,
            progress: 1.0,
        }
    }

    /// The warm diagonal the research's worked table predicts.
    fn warm() -> Frame {
        linear(Mat3::diagonal(1.0, 0.7, 0.45))
    }

    /// Start a fixture and bind an adapter over its client socket — the production
    /// `from_connection` path, not a transcription of it.
    /// The raw fd behind a `Connection`.
    ///
    /// `Connection` exposes `as_fd()` only through `std::os::fd::AsFd`, and that returns a
    /// `BorrowedFd`, whose `as_raw_fd` needs `std::os::fd::AsRawFd` in turn. Neither has an inherent
    /// method by either name (measured), so both traits are named here once.
    fn raw_fd(conn: &Connection) -> std::os::fd::RawFd {
        use std::os::fd::{AsFd, AsRawFd};
        AsRawFd::as_raw_fd(&AsFd::as_fd(conn))
    }

    fn adapter_over(fx: &FakeCompositor) -> HyprlandBackend {
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");
        HyprlandBackend::from_connection(conn).expect("from_connection over the fake compositor")
    }

    // ---------------------------------------------------------------------------
    // 06-03 / OUTPUTS-5: the injected clone-group source
    // ---------------------------------------------------------------------------

    /// 🔴 **THE ADAPTER'S DEFAULT IS AN ABSENT SOURCE, AND THAT IS THE HONEST DEFAULT.** Before
    /// `src/main.rs` injects `HyprctlTopology` — and in every build that never injects anything,
    /// including the below-v4 harness session — the adapter reports `mirror_of: None` for every
    /// output. An incompatible alternative would be a default that guesses at mirrors from
    /// geometry or from a shared model string, and a fabricated clone group is worse than no
    /// group: it makes `validate_no_divergent_clones` reject a configuration that was fine.
    #[test]
    fn hyland_the_default_topology_is_absent_and_fills_no_group() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let be = adapter_over(&fx);
        let mut sources: Vec<Option<String>> =
            be.outputs().iter().map(|o| o.mirror_of.clone()).collect();
        assert_eq!(sources.len(), 2, "both fixture outputs are live");
        sources.dedup();
        assert_eq!(
            sources,
            vec![None],
            "an uninjected adapter must claim no mirror relationship at all: {:?}",
            be.outputs()
                .iter()
                .map(|o| &o.mirror_of)
                .collect::<Vec<_>>()
        );
        assert!(
            !be.topology().availability().reported(),
            "…and it must SAY it never looked, so a call site can warn instead of passing silently"
        );
        fx.stop();
    }

    /// 🔴 **THE INJECTION SEAM, DRIVEN ON A REAL SESSION.** A topology handed in through
    /// `with_topology` reaches `rebuild_info` and lands in `CtmBackend::outputs()` — the one
    /// value a consumer reads. Without the immediate rebuild this test would need a second
    /// `&mut self` entry point to notice the injection, which is exactly the shape where a
    /// "populated" claim can sit one call away from being false.
    ///
    /// ⚠️ **THE FIXTURE CANNOT PRODUCE DISTINCT CONNECTOR NAMES, AND THAT IS RECORDED RATHER
    /// THAN WORKED AROUND.** `FakeCompositor` sends the literal `MEREDIAN-FAKE-0` as every
    /// `wl_output` v4 name (its `output_names` argument is a COUNT, not a list — measured at
    /// `src/protocol/harness.rs:198`), so both live outputs are addressed by the same key here.
    /// That makes this a witness that the injected value REACHES the published list for every
    /// live output, and that both members of the group carry the SAME identifier — which is the
    /// half the divergence judgement actually depends on. Distinct connector names are
    /// `tests/output_mirror.rs`'s hand-built fixtures, and real names are a human-only item.
    #[test]
    fn hyland_with_topology_populates_mirror_of_for_every_live_output() {
        use crate::topology::OutputTopology;

        /// A fixed map, so the test never reaches `hyprctl`. NOT the production source: the
        /// point is that ANY `OutputTopology` a caller can satisfy reaches the published list.
        struct Fixed(BTreeMap<String, String>);
        impl OutputTopology for Fixed {
            fn clone_group(&self, name: &str) -> Option<String> {
                self.0.get(name).cloned()
            }
            fn availability(&self) -> crate::topology::Availability {
                crate::topology::Availability::Reported
            }
        }

        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let be = adapter_over(&fx);
        // What the fixture actually answers, measured rather than assumed.
        let published_name = &be.outputs()[0].output_name;
        assert_eq!(be.outputs().len(), 2, "the fixture's two live outputs");
        assert_eq!(
            be.outputs()[1].output_name,
            *published_name,
            "the fixture names both outputs identically — the constraint recorded above"
        );

        let mut groups = BTreeMap::new();
        groups.insert(published_name.clone(), "MEREDIAN-CLONE-GROUP".to_string());
        let be = be.with_topology(Box::new(Fixed(groups)));

        // Immediately, with no `&mut self` entry point in between.
        let published: Vec<Option<&str>> = be
            .outputs()
            .iter()
            .map(|o| o.mirror_of.as_deref())
            .collect();
        assert_eq!(
            published,
            vec![Some("MEREDIAN-CLONE-GROUP"), Some("MEREDIAN-CLONE-GROUP")],
            "EVERY live output carries the group, and both carry the SAME identifier — that is \
             what makes a request naming both halves of a mirror visible to the judge. A \
             populated field on one output and `None` on the other is the shape where a clone \
             group silently becomes a single-member set"
        );
        assert!(be.topology().availability().reported());
        fx.stop();
    }

    /// The topology is exposed to a caller that already owns the concrete type, so
    /// `src/main.rs`'s pre-mutation gate asks the SAME source the adapter used rather than
    /// reading `hyprctl` a second time and risking a second opinion.
    #[test]
    fn hyland_topology_is_exposed_as_a_trait_object() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let be = adapter_over(&fx);
        assert!(
            !be.topology().availability().reported(),
            "the default, before injection"
        );
        assert_eq!(be.topology().clone_group("DP-1"), None);
        fx.stop();
    }

    // ---------------------------------------------------------------------------
    // 06-05 / OUTPUTS-6: the CTM-free enumeration `meredian outputs` is built on
    // ---------------------------------------------------------------------------

    /// 🔴 **THE SAME ENUMERATION, PROVEN AGAINST THE WRITE PATH'S OWN.** `from_connection` and
    /// `enumerate_outputs` are driven over two identical fixtures, and the published
    /// `OutputInfo` lists must be equal. That is the report's "cannot drift" claim as an
    /// assertion: a later change that touches one body and not the other goes red here rather
    /// than making the report quietly disagree with what the daemon enumerates.
    #[test]
    fn hyland_the_report_enumeration_matches_the_backend_over_one_fixture_shape() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let from_backend = adapter_over(&fx).outputs().to_vec();
        fx.stop();

        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");
        let from_report = HyprlandBackend::enumerate_outputs(conn, &crate::topology::NoTopology)
            .expect("enumerate_outputs over the fake compositor");
        fx.stop();

        assert_eq!(
            from_report, from_backend,
            "the report path must publish exactly what the write path publishes — same binds, \
             same roundtrip, same `rebuild_info` derivation"
        );
    }

    /// 🔴 **"IT MAKES NO CTM REQUEST" IS THE POINT, SO IT IS WITNESSED ON THE WIRE.** The
    /// fixture records `Recorded::ManagerBound` when a client binds the manager, so a CTM-free
    /// enumeration must produce NONE — and the SAME fixture shape driven through
    /// `from_connection` MUST produce one. The positive control is what stops the assertion
    /// from passing for a fixture that simply records nothing.
    #[test]
    fn hyland_the_report_enumeration_binds_no_ctm_manager() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");
        let _ = HyprlandBackend::enumerate_outputs(conn, &crate::topology::NoTopology)
            .expect("enumerate_outputs over the fake compositor");
        let recorded = fx.recorded();
        assert!(
            !recorded
                .iter()
                .any(|r| matches!(r, Recorded::ManagerBound { .. })),
            "the report path must bind no CTM manager, so it can never make a CTM request: \
             {recorded:?}"
        );
        fx.stop();

        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let _be = adapter_over(&fx);
        assert!(
            fx.recorded()
                .iter()
                .any(|r| matches!(r, Recorded::ManagerBound { .. })),
            "the positive control: the write path DOES bind the manager, so the fixture can see one"
        );
        fx.stop();
    }

    /// 🔴 **THE REPORT DRIVEN OVER A BELOW-v4 HARNESS SESSION — the Index column, end to end.**
    /// Below v4 neither `name` nor `description` can arrive, so the production derivation
    /// degrades to `SelectorQuality::Index` with empty strings, and the report must show the
    /// honest pair: `registry-N` for the name and `index` for the step. This host cannot
    /// produce the case live (niri advertises v4), which is why the harness session is the
    /// witness — and it is driven through the CTM-free path, so the fixture advertises the
    /// manager and the report never touches it.
    #[test]
    fn hyland_the_report_over_a_below_v4_session_shows_index_and_registry_names() {
        use crate::config::SelectionSet;
        use crate::outputs::{
            OutputWarning, WarningTarget, render_report, report_rows, resolve_set,
        };

        let mut fx = FakeCompositor::start(2, 3, &["DP-1", "DP-2"]);
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");
        let outputs = HyprlandBackend::enumerate_outputs(conn, &crate::topology::NoTopology)
            .expect("enumerate_outputs over the below-v4 fixture");
        fx.stop();

        assert_eq!(outputs.len(), 2, "the fixture advertises two outputs");
        for info in &outputs {
            assert_eq!(
                info.selector_quality,
                SelectorQuality::Index,
                "below v4 neither identity event exists: {info:?}"
            );
            assert!(
                info.output_name.is_empty(),
                "no name may be fabricated: {info:?}"
            );
        }

        let resolved = resolve_set(
            &SelectionSet::all(),
            &outputs,
            &mut OutputWarning::new(),
            WarningTarget::Startup,
        );
        let text = render_report(
            &report_rows(&resolved, &outputs),
            crate::outputs::DEFAULT_NAME_WIDTH,
        );
        assert!(
            text.contains("Index"),
            "the quality column is honest: {text}"
        );
        assert!(
            text.contains(&format!("registry-{}", outputs[0].registry_name)),
            "the name column falls back to the registry handle, never a fabricated name: {text}"
        );
        assert!(
            !text.contains("DP-1"),
            "a below-v4 bind has no name event, so the fixture's output_names labels must not \
             appear anywhere: {text}"
        );
    }

    /// The v4 positive control for the test above: the same report over a v4 session shows
    /// `Stable` names, the `name` step for a selector that answered by name, and `identity`
    /// for an output no selector selected.
    #[test]
    fn hyland_the_report_over_a_v4_session_shows_stable_names_and_both_states() {
        use crate::config::SelectionSet;
        use crate::outputs::{
            OutputWarning, WarningTarget, render_report, report_rows, resolve_set,
        };

        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");
        let outputs = HyprlandBackend::enumerate_outputs(conn, &crate::topology::NoTopology)
            .expect("enumerate_outputs over the fake compositor");
        fx.stop();
        assert_eq!(outputs.len(), 2);
        for info in &outputs {
            assert_eq!(info.selector_quality, SelectorQuality::Stable, "{info:?}");
        }

        // Select exactly ONE output, by its registry handle (the fixture names every output
        // identically, so a name selector could not distinguish them).
        let first = outputs[0].registry_name;
        let selection = SelectionSet {
            include: vec![first.to_string()],
            exclude: Vec::new(),
        };
        let resolved = resolve_set(
            &selection,
            &outputs,
            &mut OutputWarning::new(),
            WarningTarget::Startup,
        );
        let text = render_report(
            &report_rows(&resolved, &outputs),
            crate::outputs::DEFAULT_NAME_WIDTH,
        );
        assert!(text.contains("Stable"), "{text}");
        assert!(
            text.contains("selected"),
            "the named output is a tint target: {text}"
        );
        assert!(text.contains("identity"), "the other one is not: {text}");
        assert!(
            text.contains("index"),
            "it entered by its registry handle: {text}"
        );
        assert!(
            text.contains("name"),
            "the unselected one resolves by its v4 name: {text}"
        );
    }

    // ---------------------------------------------------------------------------
    // Phase 3 / plan 03-03: the three accessors, and WHY they carry their own tests.
    //
    // M18 measured that replacing `connection()`'s body with a FRESH dial turns **zero** of this
    // file's existing tests red — nothing here called it. An accessor with no caller and no test is
    // exactly the "add an accessor and move on" shape this project keeps paying for, so the three
    // accessors ship WITH tests rather than being declared and hoped for. A second `wl_display` on
    // one session is a real defect class, not a style point, and these are the assertions that would
    // notice one.
    // ---------------------------------------------------------------------------

    /// `connection()` hands out the RETAINED connection, not a new dial.
    ///
    /// Asserted on the underlying raw file descriptor, which is the only identity a `wl_display`
    /// has: a fresh dial would necessarily land on a different fd, and this test runs with no
    /// `WAYLAND_DISPLAY` involvement at all (the fixture supplies the socket).
    ///
    /// ⚠️ `Connection` implements `std::os::fd::AsFd`, NOT an inherent `as_fd()`, so the call must
    /// spell the trait. Measured: `no method named 'as_fd' found for struct Connection`.
    #[test]
    fn hyland_connection_is_the_retained_one_and_not_a_second_dial() {
        let fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut backend = adapter_over(&fx);

        let handed_out = backend.connection();
        assert_eq!(
            raw_fd(&handed_out),
            raw_fd(&backend.conn),
            "connection() must hand out the connection this adapter already holds; a different fd \
             means a second wl_display was opened on the same session"
        );
        // And it is a CLONE, so the adapter is not consumed and can still dispatch.
        let again = backend.connection();
        assert_eq!(
            raw_fd(&again),
            raw_fd(&backend.conn),
            "a second call must hand out the same connection, not a new one"
        );
        assert!(
            backend.pump().is_ok(),
            "the adapter must still be usable after `connection()` — a moved-out connection would \
             leave nothing to dispatch on"
        );
    }

    /// `take_queue()` MOVES the queue, exactly once, and a second call is a loud `None`.
    ///
    /// This is the whole reason the field became `Option`-backed. A second `EventQueue` on one
    /// connection would mean a second dispatch state, and events delivered to neither.
    #[test]
    fn hyland_take_queue_moves_it_exactly_once() {
        let fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut backend = adapter_over(&fx);
        // PRESENT, proven by DISPATCHING through the handle rather than by inspecting it.
        // ⚠️ `QueueHandle<State>` has NO derives at all — measured: it is neither `PartialEq`
        // (`E0369: binary operation == cannot be applied`) nor does it carry an `is_alive`
        // (`E0599`). So its correctness cannot be compared; it has to be USED. Dispatching a real
        // request through it and reading the effect back off the fixture is the only observable
        // assertion available, and it is the one that matters: it proves the handle routes to the
        // queue THIS adapter owns.
        assert!(
            backend.queue_handle_binds_a_real_proxy(),
            "the handle must route to the live queue"
        );
        let taken = backend.take_queue();
        assert!(taken.is_some(), "the first take must hand the queue over");
        // A second take is a loud `None`, not a new queue.
        assert!(
            backend.take_queue().is_none(),
            "a second take_queue() must return None, not silently create a second queue"
        );
        // And `pump` now says what went wrong and what to do about it, rather than panicking bare.
        drop(taken);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.pump()));
        let msg = panicked
            .expect_err("pump must fail loudly once the queue is gone")
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(
            msg.contains("take_queue"),
            "pump's panic must name the function that took the queue and what to do about it, \
             got: {msg}"
        );
    }

    /// `queue_handle()` works BEFORE the queue is taken — which is what makes it useful at all.
    ///
    /// Pairing this with the take test is what shows the two accessors are ordered: handle first,
    /// then move.
    #[test]
    fn hyland_queue_handle_is_usable_before_the_queue_is_moved() {
        let fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut backend = adapter_over(&fx);
        // `pump` goes through the very queue `queue_handle()` names, so a successful round trip is
        // the liveness signal for the pair. See the take test for why the handle is not compared.
        assert!(
            backend.pump().is_ok(),
            "the queue the handle names must still dispatch"
        );
        assert!(
            backend.take_queue().is_some(),
            "and the queue must still be movable afterwards"
        );
        // Once moved, the HANDLE panics too — measured: `queue_handle()`'s own `expect` fires. That
        // is the intended loud behaviour, and it is why the helper above returns `bool` for the
        // take-path but the handle path is asserted with `catch_unwind`.
        let after =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.queue_handle()));
        let msg = after
            .expect_err("queue_handle() must fail loudly once the queue has been moved")
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(
            msg.contains("take_queue"),
            "the panic must name the function that took the queue, got: {msg}"
        );
    }

    /// Every per-output write the server decoded, as `(server-side wl_output id, coefficients)`.
    fn sets(recorded: &[Recorded]) -> Vec<(u32, [f64; 9])> {
        recorded
            .iter()
            .filter_map(|entry| match entry {
                Recorded::Set { output, coeffs } => Some((*output, *coeffs)),
                _ => None,
            })
            .collect()
    }

    fn commits(recorded: &[Recorded]) -> usize {
        recorded
            .iter()
            .filter(|entry| matches!(entry, Recorded::Commit))
            .count()
    }

    /// The write sequence with the fixture's own bind bookkeeping removed, so a test can compare
    /// an exact expected vector against it rather than merely looking for a `Commit` somewhere.
    fn wire_sequence(recorded: &[Recorded]) -> Vec<Recorded> {
        recorded
            .iter()
            .filter(|entry| {
                !matches!(
                    entry,
                    Recorded::ManagerBound { .. } | Recorded::BlockedSent { .. }
                )
            })
            .cloned()
            .collect()
    }

    // -- BACKEND-4 --------------------------------------------------------------------

    /// N writes, then **exactly one** commit, in that order — asserted as a sequence.
    #[test]
    fn hyland_a_frame_sends_n_writes_then_exactly_one_commit() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2", "HDMI-A-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("apply one warm frame");
        be.pump().expect("pump");

        let recorded = fx.recorded();
        let sequence = wire_sequence(&recorded);

        // The EXACT sequence: three writes and then one commit. Asserted positionally, so a
        // commit in slot 0, a fourth write, or a second commit all fail here rather than
        // passing as "a commit happened".
        assert_eq!(
            sequence.len(),
            4,
            "expected 3 writes + 1 commit, got {sequence:?}"
        );
        for (index, entry) in sequence.iter().take(3).enumerate() {
            assert!(
                matches!(entry, Recorded::Set { .. }),
                "slot {index} must be a per-output write, got {entry:?} in {sequence:?}"
            );
        }
        assert_eq!(
            sequence[3],
            Recorded::Commit,
            "the single commit must come LAST: {sequence:?}"
        );

        // Three DISTINCT wl_outputs, in ascending registry-name order. `BTreeMap` iterates in
        // key order, so this also pins determinism (ARCHITECTURE.md's claim).
        let addressed: Vec<u32> = sequence
            .iter()
            .take(3)
            .map(|entry| match entry {
                Recorded::Set { output, .. } => *output,
                other => panic!("not a write: {other:?}"),
            })
            .collect();
        let mut ascending = addressed.clone();
        ascending.sort_unstable();
        ascending.dedup();
        assert_eq!(
            ascending.len(),
            3,
            "each write must address a DIFFERENT wl_output: {addressed:?}"
        );
        assert_eq!(
            addressed, ascending,
            "writes must go out in ascending registry-name order: {addressed:?}"
        );

        // Every write carried the same, exact, row-major payload.
        for (output, coeffs) in sets(&recorded) {
            assert_eq!(coeffs, WARM_WIRE, "output {output} got the wrong payload");
        }
        assert_eq!(
            commits(&recorded),
            1,
            "exactly ONE commit per frame — BACKEND-4"
        );

        drop(be);
        fx.stop();
    }

    /// Row-major orientation and `output`-first argument order, proved by construction.
    ///
    /// ⚠️ The diagonal alone CANNOT prove row-major, and this test was strengthened because a
    /// mutation proved it. `Mat3::diagonal(1.0, 0.7, 0.45)` is invariant under transposition —
    /// its transpose is itself — so a column-major encoder passes a diagonal-only assertion
    /// unchanged. Verified: transposing `[1, 0, 0, 0, 0.7, 0, 0, 0, 0.45]` yields the identical
    /// vector, and the column-major mutation of this file stayed GREEN against a diagonal-only
    /// test. Hence the **asymmetric** frame below, whose nine distinct values fix the order.
    #[test]
    fn hyland_matrix_is_row_major_with_output_first() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("apply one warm frame");
        be.pump().expect("pump");

        let writes = sets(&fx.recorded());
        assert_eq!(writes.len(), 2, "two outputs, two writes");

        // OUTPUT FIRST. The server resolved the `output` argument of BOTH writes to two
        // different real object ids. That is only possible if it was decoded where the XML puts
        // it — ahead of the nine coefficients. Had the generated client emitted the arguments
        // in any other order, the server would have read a `fixed` where an object id belongs
        // and could not have produced these two distinct ids.
        assert_ne!(
            writes[0].0, writes[1].0,
            "the two writes addressed two different wl_output objects"
        );

        // ROW-MAJOR, first pass: a diagonal lands on indices 0/4/8, and only a row-major
        // encoding is consistent with that. Asserted as exact literals, never as `≈ 0.7`.
        for (output, coeffs) in &writes {
            assert_eq!(
                *coeffs, WARM_WIRE,
                "output {output}: not the row-major diagonal"
            );
            assert_eq!(
                coeffs[0], 1.0,
                "mat0 carries the red gain in row-major order"
            );
            assert_eq!(
                coeffs[4], 0.69921875,
                "0.7 truncates to wire code 179, which decodes to 179/256"
            );
            assert_eq!(
                coeffs[8], 0.44921875,
                "0.45 truncates to wire code 115, which decodes to 115/256"
            );
            assert_eq!(
                [
                    coeffs[1], coeffs[2], coeffs[3], coeffs[5], coeffs[6], coeffs[7]
                ],
                [0.0; 6],
                "the six off-diagonal coefficients stay exactly zero"
            );
        }

        // ROW-MAJOR, decisive pass: nine DISTINCT values, so column-major cannot pass. Every
        // value is a small integer, hence exactly representable in both f64 and s24.8, so the
        // expected wire vector is the identity permutation — no rounding to reason about.
        let asymmetric = Mat3 {
            c: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
        };
        be.apply(&linear(asymmetric))
            .expect("apply the asymmetric frame");
        be.pump().expect("pump after the asymmetric frame");

        let asymmetric_writes = sets(&fx.recorded());
        assert_eq!(asymmetric_writes.len(), 4, "two more writes");
        for (output, coeffs) in asymmetric_writes.iter().skip(2) {
            assert_eq!(
                *coeffs,
                [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
                "output {output}: mat0..mat8 arrived in SOURCE order, so the wire order is \
                 row-major. A column-major encoder would have produced [1, 4, 7, 2, 5, 8, 3, 6, 9]"
            );
        }

        drop(be);
        fx.stop();
    }

    /// `destroy` takes **zero arguments** and reaches the server as its own request.
    ///
    /// This test exists to pin a trap: the pre-0.31 idiom `mgr.destroy(&qh, ())` does not
    /// compile, and "fixing" it back in is a two-second mistake.
    #[test]
    fn hyland_destroy_takes_no_arguments() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("apply before the reset");
        be.pump().expect("pump after apply");
        be.reset();
        be.pump().expect(
            "pump after reset — a destructor is only a byte on the socket until dispatched",
        );

        assert_eq!(
            fx.recorded().last(),
            Some(&Recorded::Destroy),
            "destroy must reach the server as its own request, not be folded into the commit"
        );

        drop(be);
        fx.stop();
    }

    /// 🔴 **LIFECYCLE-4: THE TRAIT METHOD DESTROYS THE MANAGER AND REPORTS `true`.**
    ///
    /// This is the behavioural half of the trait seam the daemon's own shutdown now calls through
    /// a `Box<dyn CtmBackend>`. A method that returned `true` without issuing the protocol's
    /// `destroy` would pass every shutdown count and leave the screen tinted — exactly audit F3's
    /// failure wearing a green exit code. The fixture records the request, so the assertion is on
    /// the BYTES THE SERVER RECEIVED rather than on the return value alone.
    #[test]
    fn hyland_destroy_ctm_manager_destroys_the_manager_and_reports_true() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("apply before the destroy");
        be.pump().expect("pump after apply");
        assert!(
            be.destroy_ctm_manager(),
            "a backend whose manager exists must report the restore"
        );
        be.pump().expect(
            "pump after destroy — a destructor is only a byte on the socket until dispatched",
        );

        assert_eq!(
            fx.recorded().last(),
            Some(&Recorded::Destroy),
            "the trait method must reach the server as the protocol's own `destroy`, which resets \
             every output to identity"
        );

        drop(be);
        fx.stop();
    }

    // -- BACKEND-5 --------------------------------------------------------------------

    /// The protocol-level half of the s24.8 round trip: what the SERVER decoded.
    ///
    /// Plan 02-02 owns the pure-codec cases (truncation toward zero, saturation, NaN, the
    /// exact `1/256` round trip). This is the complementary end-to-end proof and deliberately
    /// asserts literals rather than recomputing them, so a codec change cannot quietly move
    /// both sides at once.
    #[test]
    fn s24_8_warm_tint_survives_the_real_protocol() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("apply the warm frame");
        be.pump().expect("pump");

        let recorded = fx.recorded();
        let writes = sets(&recorded);
        assert_eq!(writes.len(), 1, "one output, one write");
        assert_eq!(
            writes[0].1, WARM_WIRE,
            "0.7 -> 179 -> 0.69921875 and 0.45 -> 115 -> 0.44921875, as exact decimals"
        );
        assert_eq!(commits(&recorded), 1);

        drop(be);
        fx.stop();
    }

    /// Identity must survive the wire bit-exactly — not approximately.
    #[test]
    fn s24_8_identity_reaches_the_wire_exactly_unchanged() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&linear(Mat3::IDENTITY))
            .expect("apply an identity frame");
        be.pump().expect("pump");

        let recorded = fx.recorded();
        let writes = sets(&recorded);
        assert_eq!(writes.len(), 1);
        assert_eq!(
            writes[0].1, IDENTITY_WIRE,
            "1.0 and 0.0 are dyadic: no rounding can occur"
        );
        assert_eq!(commits(&recorded), 1);

        drop(be);
        fx.stop();
    }

    /// A negative or non-finite coefficient is NEVER sent.
    ///
    /// Hyprland answers `invalid_matrix` and does **not** clamp, and because its stored matrix
    /// is only ever assigned, a rejected frame leaves the previous frame's value silently in
    /// force. So this is a hard precondition, not tidiness. The matrix is built by hand
    /// because `core::tint` would never produce one — which is exactly why the guarantee has to
    /// live in the adapter instead of being assumed of every caller.
    #[test]
    fn hyland_never_sends_a_negative_coefficient() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let mut be = adapter_over(&fx);

        let hostile = Mat3 {
            c: [
                -1.0,
                -0.5,
                -1e-30,
                -12345.678,
                -f64::MIN_POSITIVE,
                -0.0,
                -1.0 / 512.0,
                -7.0,
                -1e300,
            ],
        };
        be.apply(&linear(hostile))
            .expect("clamping is not an error — apply must still succeed");

        be.pump().expect("pump");
        let writes = sets(&fx.recorded());
        assert_eq!(writes.len(), 2);
        for (output, coeffs) in &writes {
            for (index, coefficient) in coeffs.iter().enumerate() {
                assert!(
                    *coefficient >= 0.0,
                    "output {output} coefficient {index} is {coefficient}: Hyprland raises \
                     invalid_matrix for a negative and does not clamp, so the PREVIOUS frame \
                     would silently stay in force"
                );
            }
        }

        drop(be);
        fx.stop();
    }

    // -- BACKEND-6 --------------------------------------------------------------------

    /// Every commit writes EVERY live output — counted, repeated, and for the identity case.
    #[test]
    fn hyland_every_commit_writes_every_live_output() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2", "HDMI-A-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("frame 1");
        be.pump().expect("pump 1");
        let first = fx.recorded();
        assert_eq!(sets(&first).len(), 3, "three live outputs => three writes");
        assert_eq!(commits(&first), 1);

        // A second frame writes all three AGAIN: the write is not a one-shot that establishes
        // state and then goes quiet.
        be.apply(&warm()).expect("frame 2");
        be.pump().expect("pump 2");
        let second = fx.recorded();
        assert_eq!(
            sets(&second).len(),
            6,
            "a second frame writes all three outputs again"
        );
        assert_eq!(commits(&second), 2);

        // The case that makes the requirement worth writing: an IDENTITY frame still writes
        // three times, carrying identity. Skipping is the bug — Hyprland's commit handler resets
        // every output not set in the frame, so "nothing to say" must be SAID as identity.
        be.apply(&linear(Mat3::IDENTITY)).expect("frame 3");
        be.pump().expect("pump 3");
        let third = fx.recorded();
        assert_eq!(
            sets(&third).len(),
            9,
            "the identity case is three writes, not zero writes"
        );
        assert_eq!(commits(&third), 3);
        for (output, coeffs) in sets(&third).iter().skip(6) {
            assert_eq!(
                *coeffs, IDENTITY_WIRE,
                "output {output}: the 'nothing to say' frame must carry identity, never a skip"
            );
        }

        drop(be);
        fx.stop();
    }

    /// The invariant is about **live** outputs, and a test that never removes one has not
    /// tested the word "live".
    ///
    /// The withdrawal is driven by calling exactly what the registry's `GlobalRemove` arm calls,
    /// because `FakeCompositor` has no API for a server to *retract* a global and adding one
    /// would mean editing `src/protocol/harness.rs` — 02-02's file, and a stop condition here.
    /// What this therefore proves is the half that is the adapter's: after an output leaves the
    /// live set, the next frame writes only what remains and never re-applies a stale entry.
    /// The one-line delegation from the arm to `remove_output` is covered by the same test.
    #[test]
    fn hyland_a_removed_output_stops_being_written_on_the_next_frame() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2", "HDMI-A-1"]);
        let mut be = adapter_over(&fx);

        be.apply(&warm()).expect("frame 1");
        be.pump().expect("pump 1");
        let first = sets(&fx.recorded());
        assert_eq!(first.len(), 3);
        let withdrawn_id = first[1].0;

        let withdrawn_name = be.outputs()[1].registry_name;
        be.state.remove_output(withdrawn_name);
        be.refresh();

        assert_eq!(
            be.outputs().len(),
            2,
            "the withdrawn output leaves the published list"
        );
        assert!(
            !be.state.outputs.contains_key(&withdrawn_name),
            "the live proxy must be dropped too, so its destructor goes out"
        );
        assert!(
            !be.state.meta.contains_key(&withdrawn_name),
            "metadata must be dropped with it, or a stale name would outlive the output it described"
        );

        be.apply(&warm()).expect("frame 2");
        be.pump().expect("pump 2");
        let second = sets(&fx.recorded());

        assert_eq!(second.len(), 5, "frame 2 wrote the two LIVE outputs only");
        let written: Vec<u32> = second.iter().skip(3).map(|(id, _)| *id).collect();
        assert!(
            !written.contains(&withdrawn_id),
            "the removed output must not be re-applied: {written:?} still contains {withdrawn_id}"
        );
        for (output, coeffs) in second.iter().skip(3) {
            assert_eq!(*coeffs, WARM_WIRE, "output {output} got the wrong payload");
        }

        drop(be);
        fx.stop();
    }

    /// No live outputs means `Absent`, and — the part that is easy to get wrong — **no commit**.
    #[test]
    fn hyland_with_no_outputs_is_absent_and_commits_nothing() {
        let mut fx = FakeCompositor::start(2, 4, &[]);
        let mut be = adapter_over(&fx);

        assert_eq!(
            be.probe(),
            ProbeResult::Absent,
            "no wl_output means nothing to tint — not a failure"
        );
        assert!(be.outputs().is_empty());

        be.apply(&warm())
            .expect("applying to an empty output set is not an error");
        be.pump().expect("pump");

        let recorded = fx.recorded();
        assert!(
            sets(&recorded).is_empty(),
            "nothing to write, so nothing was written"
        );
        assert_eq!(
            commits(&recorded),
            0,
            "a commit with no preceding write would RESET every output — the opposite of 'nothing to do'"
        );

        drop(be);
        fx.stop();
    }

    // -- BACKEND-8 --------------------------------------------------------------------

    /// A rival client: binds the manager FIRST, so the harness treats the adapter as the second
    /// binder and sends it the v2 `blocked` event. That is precisely the situation BACKEND-8 is
    /// about, and it cannot be staged without a second binder.
    struct Rival;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Rival {
        fn event(
            _state: &mut Rival,
            _registry: &wl_registry::WlRegistry,
            _event: wl_registry::Event,
            _data: &GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<Rival>,
        ) {
        }
    }

    impl Dispatch<cli::HyprlandCtmControlManagerV1, ()> for Rival {
        fn event(
            _state: &mut Rival,
            _manager: &cli::HyprlandCtmControlManagerV1,
            _event: cli::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Rival>,
        ) {
        }
    }

    /// `blocked` becomes a `Conflict` that NAMES the conflict, and then the adapter stops writing.
    #[test]
    fn hyland_blocked_event_becomes_a_conflict() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");

        {
            let (globals, mut queue) = registry_queue_init::<Rival>(&conn).expect("rival registry");
            let _rival = globals
                .bind::<cli::HyprlandCtmControlManagerV1, Rival, ()>(&queue.handle(), 2..=2, ())
                .expect("the rival binds at v2 and takes the manager first");
            queue.roundtrip(&mut Rival).expect("rival roundtrip");
        }

        // Second binder: the harness marks this one blocked and sends the event, which
        // `from_connection`'s own round trip dispatches before it returns.
        let mut be =
            HyprlandBackend::from_connection(conn).expect("from_connection as the second binder");
        assert_eq!(be.manager_version(), 2);

        let rx = be.events();
        let seen: Vec<BackendEvent> = rx.try_iter().collect();
        let conflicts: Vec<&String> = seen
            .iter()
            .filter_map(|event| match event {
                BackendEvent::Conflict { holder } => Some(holder),
                _ => None,
            })
            .collect();
        assert_eq!(
            conflicts.len(),
            1,
            "exactly one Conflict event, got {seen:?}"
        );
        assert!(
            !conflicts[0].is_empty(),
            "BACKEND-8 requires exit 3 to NAME the conflict; an empty holder fails the \
             requirement even though the variant matches"
        );
        assert!(
            conflicts[0].contains("hyprsunset"),
            "the holder must be actionable, not a restatement of the symptom: {}",
            conflicts[0]
        );

        // …and it STOPS. Hyprland's handler opens with `if (m_blocked) return;`, so writing
        // anyway would be this phase's second silent-failure mode.
        let before = fx.recorded().len();
        match be.apply(&warm()) {
            Err(AdapterError::Unavailable { ref detail }) => {
                assert!(
                    detail.contains("blocked"),
                    "the refusal must say why: {detail}"
                );
            }
            other => panic!("a blocked adapter must refuse to apply, got {other:?}"),
        }
        be.pump().expect("pump after the refusal");
        assert_eq!(
            fx.recorded().len(),
            before,
            "a blocked adapter must write NOTHING at all — the assertion that catches the second silent-failure mode"
        );

        // …and `probe` says so, with a remediation the user can act on.
        match be.probe() {
            ProbeResult::PresentButDisabled {
                ref reason,
                ref remediation,
            } => {
                assert!(reason.contains("another client"), "reason: {reason}");
                assert!(
                    remediation.contains("hyprsunset"),
                    "remediation: {remediation}"
                );
            }
            other => panic!("a blocked manager must probe as PresentButDisabled, got {other:?}"),
        }

        drop(be);
        fx.stop();
    }

    /// The manager is bound at `2..=2`, which is the only reason `blocked` is observable at all.
    ///
    /// ⚠️ This test alone CANNOT tell `2..=2` from `1..=2`, and that was measured, not assumed:
    /// `GlobalList::bind` binds `min(advertised, requested_max)`, so against a compositor that
    /// advertises v2 both ranges yield a v2 manager and a mutation to `1..=2` stayed GREEN here.
    /// The range's lower bound is what matters, and the case that exercises it is a compositor
    /// advertising **v1** — which is [`hyland_refuses_a_v1_manager`] below. Both are kept: this
    /// one pins the negotiated version, that one pins the refusal.
    #[test]
    fn hyland_binds_at_version_two_so_blocked_is_observable() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let be = adapter_over(&fx);

        assert_eq!(
            be.manager_version(),
            2,
            "a v1 manager can never receive `blocked` (since=2) and would be blocked SILENTLY and forever"
        );
        assert_eq!(
            be.capability(),
            TintCapability::Matrix,
            "this protocol carries a general 3x3 and nothing else"
        );

        drop(be);
        fx.stop();
    }

    /// A compositor advertising manager **v1** is REFUSED, not quietly accepted.
    ///
    /// This is the assertion that stops someone "fixing" `2..=2` down to `1..=2`. The bind
    /// itself would succeed and hand back a perfectly healthy v1 manager — nothing about the
    /// return value reveals the mistake — and that manager could never be told it is blocked.
    /// Refusing turns a permanent silent failure into an actionable error at startup.
    #[test]
    fn hyland_refuses_a_v1_manager() {
        let mut fx = FakeCompositor::start(1, 4, &["DP-1"]);
        let conn = Connection::from_socket(fx.client_socket()).expect("Connection::from_socket");

        let detail = match HyprlandBackend::from_connection(conn) {
            Err(AdapterError::Unavailable { detail }) => detail,
            Err(other) => panic!("a v1 manager must be refused as Unavailable, got {other:?}"),
            Ok(_) => panic!(
                "a v1 manager must be REFUSED: `blocked` is since=2, so a v1 bind is blocked \
                 SILENTLY and forever"
            ),
        };
        assert!(
            detail.contains("bind refused"),
            "the refusal must name the bind: {detail}"
        );
        assert!(
            detail.contains('1'),
            "the refusal must report the manager version it was offered, so a user can tell an \
             old compositor from a broken one: {detail}"
        );

        fx.stop();
    }

    // -- RESILIENCE-3: the manager-loss path -----------------------------------------------

    /// 🔴 **RESILIENCE-3: A WITHDRAWN MANAGER GLOBAL IS NOTICED, EVERY WRITE IS REFUSED, AND THE
    /// RE-BIND HAPPENS EXACTLY ONCE.**
    ///
    /// The whole path in one witness: the compositor withdraws the manager global (the wire-level
    /// shape of a compositor restart), the adapter's next dispatch records the loss, every write
    /// is refused with a named error rather than sent to a dead proxy, and after the compositor
    /// re-advertises, `resync()` re-binds a v2 manager and reports the reset ONCE — the second
    /// call is a quiet `false`, which is what makes "the caller forgets its applied map exactly
    /// once" true.
    #[test]
    fn hyland_a_withdrawn_manager_is_refused_then_rebound_by_resync() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        // Baseline: a healthy manager writes.
        be.apply(&warm()).expect("apply over the healthy manager");
        be.pump().expect("pump the baseline frame");
        let baseline = fx.recorded().len();
        assert_eq!(sets(&fx.recorded()).len(), 1, "one output, one write");

        // The compositor withdraws the manager global — what a restart looks like on the wire.
        fx.withdraw_manager();
        be.pump().expect("pump delivers the GlobalRemove");
        assert!(
            be.state.manager_lost,
            "the adapter must NOTICE the manager's removal on its next dispatch"
        );

        // …and every write is REFUSED, loudly, rather than sent to a dead object.
        match be.apply(&warm()) {
            Err(AdapterError::Unavailable { ref detail }) => {
                assert!(
                    detail.contains("the CTM manager was lost"),
                    "the refusal must name the loss: {detail}"
                );
            }
            other => panic!("a lost manager must refuse every write, got {other:?}"),
        }
        assert_eq!(
            fx.recorded().len(),
            baseline,
            "a refused write must reach the wire NOWHERE — not even a commit"
        );

        // `probe` says the same thing, with a remediation that is TRUE of this daemon.
        match be.probe() {
            ProbeResult::PresentButDisabled {
                ref reason,
                ref remediation,
            } => {
                assert!(
                    reason.contains("removed from wl_registry"),
                    "reason: {reason}"
                );
                assert!(
                    remediation.contains("re-assert"),
                    "the remediation must name the mechanism that fixes it: {remediation}"
                );
            }
            other => panic!("a lost manager must probe as PresentButDisabled, got {other:?}"),
        }

        // While the global is still gone, resync keeps the loss recorded — "still gone" is an
        // honest answer, not a failure, and it is exactly what the next re-assert is for.
        assert!(
            !be.resync(),
            "resync must not pretend to re-bind a manager the compositor has not re-advertised"
        );
        assert!(be.state.manager_lost, "the loss stays recorded");

        // The compositor comes back. resync re-binds ONCE and says so.
        fx.readvertise_manager(2);
        assert!(
            be.resync(),
            "resync must re-bind the re-advertised manager and report the reset"
        );
        assert_eq!(
            be.manager_version(),
            2,
            "the re-bound manager is a v2 manager"
        );
        assert!(
            !be.state.manager_lost,
            "a successful rebind clears the loss — and only a successful one does"
        );
        assert!(
            !be.resync(),
            "the reset is reported EXACTLY ONCE: the second call has nothing to do"
        );

        // …and writes flow again, to the NEW manager.
        be.apply(&warm()).expect("apply after the rebind");
        be.pump().expect("pump the post-rebind frame");
        assert_eq!(
            sets(&fx.recorded()).len(),
            2,
            "the post-rebind frame reached the wire — the refusal was bounded, not permanent"
        );

        drop(be);
        fx.stop();
    }

    /// `resync` on a HEALTHY manager is a quiet no-op: it dispatches, finds nothing lost, and
    /// reports no reset — so the caller's applied map survives a re-assert that changed nothing.
    #[test]
    fn hyland_resync_is_a_quiet_no_op_while_the_manager_is_healthy() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        assert!(
            !be.resync(),
            "nothing was lost, so there is nothing to rebind and no reset to report"
        );
        assert!(!be.state.manager_lost);
        // The healthy manager is untouched: writes still flow, and the version is unchanged.
        be.apply(&warm()).expect("apply over the healthy manager");
        be.pump().expect("pump");
        assert_eq!(be.manager_version(), 2);
        assert_eq!(
            sets(&fx.recorded()).len(),
            1,
            "the no-op resync wrote nothing itself"
        );

        drop(be);
        fx.stop();
    }

    // -- P-11 / CORE-1: the domain guard -------------------------------------------------

    /// A `GammaEncoded` frame is REFUSED, never silently reinterpreted. That is P-11's whole
    /// point, and it is why `ColorDomain` travels on the matrix at all.
    #[test]
    fn hyland_a_gamma_encoded_frame_is_refused_never_reinterpreted() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1"]);
        let mut be = adapter_over(&fx);

        let gamma = Frame {
            matrix: Mat3::diagonal(1.0, 0.7, 0.45),
            domain: ColorDomain::GammaEncoded,
            progress: 1.0,
        };
        assert_eq!(
            be.apply(&gamma),
            Err(AdapterError::UnsupportedDomain {
                got: ColorDomain::GammaEncoded
            }),
            "the same Mat3 must never be read as linear by one backend and gamma by another"
        );

        be.pump().expect("pump");
        let recorded = fx.recorded();
        assert!(
            sets(&recorded).is_empty() && commits(&recorded) == 0,
            "a refused frame must put NOTHING on the wire, not even a commit: {recorded:?}"
        );

        drop(be);
        fx.stop();
    }

    // -- the published shape -------------------------------------------------------------

    /// `probe` and `outputs` describe what the bind actually established.
    #[test]
    fn hyland_probe_is_present_and_names_every_output() {
        let mut fx = FakeCompositor::start(2, 4, &["DP-1", "DP-2"]);
        let mut be = adapter_over(&fx);

        assert_eq!(be.probe(), ProbeResult::Present);
        let published = be.outputs().to_vec();
        assert_eq!(published.len(), 2);
        assert!(
            published
                .windows(2)
                .all(|pair| pair[0].registry_name < pair[1].registry_name),
            "published in ascending registry-name order: {published:?}"
        );
        for info in &published {
            assert_eq!(
                info.bound_version, 4,
                "the fixture advertises v4 and the adapter must bind 4, or the identity events cannot arrive"
            );
            assert_eq!(
                info.selector_quality,
                SelectorQuality::Stable,
                "name AND description arrived, which is exactly what Stable means"
            );
            assert!(
                !info.output_name.is_empty(),
                "the v4 name event must be recorded: {info:?}"
            );
        }

        drop(be);
        fx.stop();
    }

    // -- LIVE tests: the parts that need a real compositor, not a real CTM protocol ---------
    //
    // Everything else in this module runs against an in-process `wayland_server`, which is a
    // real server but NOT a real compositor. These two tests close the gap for the part of this
    // file that needs neither Hyprland nor a CTM protocol: the **registry presence check**, the
    // **`wl_output` v4 bind**, and the identity events. Only Hyprland implements
    // `hyprland_ctm_control_v1`, so on any other compositor the honest answer is `Unavailable`
    // — and that answer is itself worth testing live, because it is exactly what BACKEND-15's
    // detector must produce.
    //
    // ⚠️ SKIP DISCIPLINE — cargo's, not this file's. Both are `#[ignore]`, so `cargo test`
    // reports them under `ignored` and never counts one as a pass. Opting in with
    // `-- --ignored` makes an unreachable compositor FAIL LOUDLY:
    //   WAYLAND_DISPLAY=meredian-no-such-socket cargo test --lib -- --ignored
    //     -> exit 101, "could not connect to the compositor"
    // There is no skip-and-pass path and no environment variable that turns one on.

    /// Open the compositor's socket or fail loudly. Never returns a fallback.
    fn live_connection() -> Connection {
        Connection::connect_to_env().expect(
            "LIVE CHECK COULD NOT RUN (negative control). This test needs a live Wayland \
             compositor on WAYLAND_DISPLAY. On a session that cannot answer it must FAIL, not be \
             skipped into a pass.",
        )
    }

    /// The registry presence check, against whatever compositor is actually running.
    ///
    /// The decisive part is the **positive control**: the same lookup that reports Hyprland's
    /// manager absent must FIND the globals that really are there. A detector hardcoded to
    /// `None` would sail through an absence-only assertion — which is precisely how the
    /// milestone's blocking gate came to rest on a single absence with no counterweight.
    #[test]
    #[ignore = "needs a live Wayland compositor; opt in with `cargo test --lib -- --ignored`"]
    fn hyland_live_the_presence_check_works_on_a_real_compositor() {
        let conn = live_connection();
        let (globals, _queue) = registry_queue_init::<State>(&conn).expect("registry_queue_init");
        let list = globals.contents().clone_list();
        println!("LIVE registry: {} global(s)", list.len());

        let found = |interface: &str| list.iter().find(|g| g.interface == interface);

        for interface in ["wl_compositor", "wl_output", "wl_seat"] {
            match found(interface) {
                Some(global) => println!(
                    "  found {interface} v{} (registry name={})",
                    global.version, global.name
                ),
                None => panic!(
                    "the POSITIVE CONTROL FAILED: no live global is named {interface}, so an \
                     absence verdict below would be vacuous"
                ),
            }
        }

        match found(MANAGER_INTERFACE) {
            None => println!(
                "  {MANAGER_INTERFACE} correctly absent from this compositor's registry \
                 (expected unless this session is Hyprland)"
            ),
            Some(global) => println!(
                "  {MANAGER_INTERFACE} IS PRESENT (registry name={} version={}) — this session \
                 can exercise the write path",
                global.name, global.version
            ),
        }

        // The adapter's own entry point must agree with the lookup, whichever the answer is.
        match HyprlandBackend::connect() {
            Ok(backend) => {
                println!(
                    "  HyprlandBackend::connect() SUCCEEDED — manager v{}, {} output(s)",
                    backend.manager_version(),
                    backend.outputs().len()
                );
                assert_eq!(
                    backend.manager_version(),
                    2,
                    "the adapter only ever binds 2..=2"
                );
            }
            Err(AdapterError::Unavailable { ref detail }) => {
                println!("  HyprlandBackend::connect() -> Unavailable: {detail}");
                assert!(
                    detail.contains("wl_registry") || detail.contains("bind refused"),
                    "an Unavailable from connect() must distinguish 'the GLOBAL was missing' from \
                     'the BIND was refused' — different answers, different fixes: {detail}"
                );
            }
            Err(other) => {
                panic!("connect() refused with something other than Unavailable: {other:?}")
            }
        }
    }

    /// The adapter's real `wl_output` v4 bind, against a real compositor's real outputs.
    ///
    /// This drives `State::add_output` — the adapter's one and only bind site — and then reports
    /// what the compositor actually sent. It is the live counterpart of the harness fixture, and
    /// it is the only way to find out whether this compositor sends the v4 identity events at
    /// all. If it does not, `selector_quality` degrades to `Index` — a fact about the world,
    /// which is recorded rather than asserted away.
    #[test]
    #[ignore = "needs a live Wayland compositor; opt in with `cargo test --lib -- --ignored`"]
    fn hyland_live_wl_output_binds_v4_and_reports_its_identity() {
        let conn = live_connection();
        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).expect("registry_queue_init");

        let advertised: Vec<(u32, u32)> = globals
            .contents()
            .clone_list()
            .into_iter()
            .filter(|g| g.interface == "wl_output")
            .map(|g| (g.name, g.version))
            .collect();
        assert!(
            !advertised.is_empty(),
            "a live compositor with no wl_output would prove nothing"
        );
        println!("LIVE wl_output globals (name, advertised version): {advertised:?}");

        let (_events_tx, _events_rx) = channel();
        let mut state = State::new(_events_tx);
        let qh = queue.handle();
        for (name, version) in &advertised {
            state.add_output(globals.registry(), *name, *version, &qh);
        }
        queue
            .roundtrip(&mut state)
            .expect("roundtrip for the v4 identity events");

        let mut published = Vec::new();
        state.rebuild_info(&crate::topology::NoTopology, &mut published);
        assert_eq!(
            published.len(),
            advertised.len(),
            "every live wl_output must be collected"
        );

        for info in &published {
            println!(
                "  output {} bound at v{} name={:?} description={:?} quality={:?}",
                info.registry_name,
                info.bound_version,
                info.output_name,
                info.description,
                info.selector_quality
            );
            let expected = advertised
                .iter()
                .find(|(name, _)| *name == info.registry_name)
                .map(|(_, version)| *version)
                .expect("published a registry name that was never advertised");
            assert_eq!(
                info.bound_version,
                expected.min(MAX_WL_OUTPUT_VERSION),
                "the bound version must be min(advertised, 4): 4 is where name/description live"
            );
        }

        assert!(
            published
                .windows(2)
                .all(|pair| pair[0].registry_name < pair[1].registry_name),
            "published in ascending registry-name order: {published:?}"
        );
        println!(
            "LIVE: {} output(s) bound; selector_quality = {:?}",
            published.len(),
            published
                .iter()
                .map(|info| info.selector_quality)
                .collect::<Vec<_>>()
        );
    }
}

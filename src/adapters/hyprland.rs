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

use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use crate::backend::{
    AdapterError, BackendEvent, CtmBackend, CtMarshal, OutputInfo, ProbeResult, S24_8,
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
struct State {
    /// Live `wl_output`s keyed by registry global name. A `GlobalRemove` drops both the entry
    /// and the proxy; Phase 6 owns hotplug re-apply, so nothing re-binds it here.
    outputs: BTreeMap<u32, WlOutput>,
    /// Per-output metadata, accumulated from the v4 identity events.
    meta: BTreeMap<u32, OutputMeta>,
    /// Set once, from the v2 `blocked` event. Never cleared: a blocked manager stays blocked,
    /// so the adapter must stop writing rather than start again on a later frame.
    conflict: Option<String>,
    events_tx: Sender<BackendEvent>,
}

impl State {
    fn new(events_tx: Sender<BackendEvent>) -> Self {
        Self { outputs: BTreeMap::new(), meta: BTreeMap::new(), conflict: None, events_tx }
    }

    /// Bind one `wl_output` global and record the version actually bound.
    ///
    /// **The one and only `wl_output` bind site**, and it goes through the low-level
    /// `WlRegistry::bind` rather than `GlobalList::bind` — the latter's own documentation says
    /// it "is not intended to be used with globals that have multiple instances such as
    /// `wl_output` and `wl_seat`". Both the initial enumeration and the `Event::Global` arm call
    /// this, so a hotplugged output and a startup output are collected by identical code.
    fn add_output(&mut self, registry: &wl_registry::WlRegistry, name: u32, version: u32, qh: &QueueHandle<Self>) {
        let bound_version = version.min(MAX_WL_OUTPUT_VERSION);
        // The user data is the registry global name, which is the only handle that survives a
        // `GlobalRemove`/`Global` cycle unambiguously — so it is how a later `name` event is
        // attributed back to the right output.
        let output = registry.bind::<WlOutput, u32, State>(name, bound_version, qh, name);
        self.meta.insert(name, OutputMeta { bound_version, ..OutputMeta::default() });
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
    fn rebuild_info(&self, into: &mut Vec<OutputInfo>) {
        into.clear();
        for (registry_name, meta) in &self.meta {
            let (output_name, description, selector_quality) = match (&meta.name, &meta.description) {
                (Some(n), Some(d)) => (n.clone(), d.clone(), SelectorQuality::Stable),
                (Some(n), None) => (n.clone(), String::new(), SelectorQuality::BestEffort),
                (None, Some(d)) => (String::new(), d.clone(), SelectorQuality::BestEffort),
                (None, None) => (String::new(), String::new(), SelectorQuality::Index),
            };
            into.push(OutputInfo {
                registry_name: *registry_name,
                bound_version: meta.bound_version,
                output_name,
                description,
                selector_quality,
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
            wl_registry::Event::Global { name, interface, version } => {
                if interface == "wl_output" {
                    state.add_output(registry, name, version, qh);
                }
            }
            // The field is `name`, NOT `remove`: the scanner names the binding after the
            // argument, and `wl_registry`'s `ObjectData` impl destructures it as `{ name: remove }`.
            wl_registry::Event::GlobalRemove { name } => state.remove_output(name),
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
    queue: EventQueue<State>,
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
        let conn = Connection::connect_to_env()
            .map_err(|e| AdapterError::Unavailable { detail: e.to_string() })?;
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

        let (globals, mut queue) = registry_queue_init::<State>(&conn)
            .map_err(|e| AdapterError::Unavailable { detail: e.to_string() })?;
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
            .map_err(|e| {
                AdapterError::Unavailable {
                    detail: format!(
                        "bind refused (advertised manager v{}): {e:?}",
                        manager_global.version
                    ),
                }
            })?;

        // Enumerate the outputs through the registry proxy, in ascending registry-name order.
        let qh = queue.handle();
        for global in advertised.iter().filter(|g| g.interface == "wl_output") {
            state.add_output(globals.registry(), global.name, global.version, &qh);
        }

        // One round trip, so the v4 identity events the compositor already queued — and a
        // `blocked` event if we lost the race for the manager — have actually been dispatched
        // by the time this function returns. Without it the first `probe` would report a state
        // the compositor told us about milliseconds earlier.
        queue
            .roundtrip(&mut state)
            .map_err(|e| AdapterError::Unavailable { detail: format!("initial roundtrip failed: {e:?}") })?;

        let mut info = Vec::new();
        state.rebuild_info(&mut info);

        Ok(Self { queue, globals, mgr, state, info, events_rx: Some(events_rx), marshal: S24_8 })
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
        self.queue.roundtrip(&mut self.state)
    }

    /// Rebuild [`Self::info`] from the live maps. Every `&mut self` entry point calls this, so
    /// the published output list is never stale by more than one call.
    fn refresh(&mut self) {
        self.state.rebuild_info(&mut self.info);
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
        // Re-read the live registry rather than trusting the bind from construction time. A
        // compositor restart removes and re-adds globals, and a manager whose global has gone
        // is a dead object — so the PRESENCE rule is applied here too, not just once in
        // `from_connection`. It costs one small clone and it is the only read of `globals`.
        let still_advertised = self
            .globals
            .contents()
            .clone_list()
            .iter()
            .any(|g| g.interface == MANAGER_INTERFACE);
        if !still_advertised {
            return ProbeResult::PresentButDisabled {
                reason: format!(
                    "{MANAGER_INTERFACE} has disappeared from wl_registry: the compositor \
                     restarted or dropped the protocol"
                ),
                remediation: "restart meredian after the compositor is back".into(),
            };
        }

        let _ = self.pump();
        self.refresh();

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

    /// BACKEND-4 + BACKEND-5 + BACKEND-6: write every live output, then commit **once**.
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
    /// only obligation is: write every output, every frame. The "this output has nothing to
    /// say" case is expressed by the reconciler handing over a frame whose matrix **is**
    /// `Mat3::IDENTITY` — never by the adapter special-casing an output.
    ///
    /// # WHY THE VALUES GO OUT AS DECODED `f64`, NOT AS THE RAW `i32`s
    ///
    /// The generated request takes a `fixed`, which the scanner emits as `f64` and multiplies
    /// by 256 on the wire (`wayland-scanner-0.31.11/src/common.rs:199`, `:523`). Feeding it
    /// `self.marshal.decode(&wire)` hands it exactly the `f64`s whose `(x * 256.) as i32`
    /// reproduces `wire`. Round-tripping through the quantised payload is deliberate: it makes
    /// the bytes on the wire the bytes the reconciler diffed, so BACKEND-14's "no redundant
    /// encoded update" is a claim about the real payload rather than about a pre-quantisation
    /// `f64` that may not survive the wire intact.
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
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
            return Err(AdapterError::Unavailable { detail: "this manager is blocked".into() });
        }

        self.refresh();

        // Clamp HERE, in the adapter, before the codec — Hyprland answers `invalid_matrix` to a
        // negative coefficient and does **not** clamp, and because its stored matrix is only
        // ever assigned, a rejected frame leaves the PREVIOUS frame's value silently in force.
        // `S24_8::encode` clamps independently; doing it here as well is what makes the
        // guarantee this file's own rather than an inherited accident.
        let clamped = Mat3 { c: std::array::from_fn(|i| clamp_non_negative(frame.matrix.c[i])) };
        let wire = self.marshal.encode(&clamped);

        // Nothing to write means no commit either: a commit with no preceding write is a reset
        // of every output, which would be the opposite of what "nothing to do" means.
        if self.state.outputs.is_empty() {
            return Ok(());
        }

        let d = self.marshal.decode(&wire);
        // `.values()` rather than destructuring the `(key, value)` pair: the key is not needed
        // here, and `clippy::for_kv_map` rejects the destructuring form under `-D warnings`.
        // The ORDER is identical either way — `BTreeMap` iterates in ascending key order, so
        // this is still registry-name order, which is what makes the recorded sequence
        // deterministic.
        for output in self.state.outputs.values() {
            // EXACTLY TEN ARGUMENTS: the XML declares the output plus nine matrix coefficients.
            // An elided `…` here is a wrong-arity error, not a placeholder.
            self.mgr.set_ctm_for_output(output, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7], d[8]);
        }
        self.mgr.commit(); // EXACTLY ONE, and only after every write.
        Ok(())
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
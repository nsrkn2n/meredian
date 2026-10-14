//! The shared private-bus + fake-GeoClue2 harness, included BY PATH by every integration test
//! target that needs to drive the REAL production location code against a REAL `dbus-daemon`.
//!
//! # 🔴 WHY THIS IS A SEPARATE FILE, AND WHY IT IS `#[path]`-INCLUDED
//!
//! An integration-test target is its own crate: `tests/location_geoclue.rs` cannot see
//! `tests/location_status.rs`, and neither can see a `pub mod` the other declares. There is no
//! `tests/common/mod.rs` pattern in this repo (MEASURED: no `#[path]` or `mod common` anywhere
//! under `tests/` before this file), so the harness used to live inside `location_geoclue.rs` and
//! would have to be COPIED into every new target that needed a bus. A copied fake is not a shared
//! fake: it drifts, and the drift is invisible until a witness passes against a fixture that no
//! longer matches production.
//!
//! So the harness is extracted verbatim and included with
//!
//! ```ignore
//! #[path = "location_bus/mod.rs"] mod bus;
//! ```
//!
//! 🔴 **THE PATH HAS NO `../` PREFIX, AND THAT IS NOT A TYPO.** A `#[path]` on a `mod` declared
//! inside `tests/<name>.rs` resolves RELATIVE TO `tests/`, so `"../location_bus/mod.rs"` points at
//! `<repo>/location_bus/mod.rs` and fails to compile. MEASURED, not assumed.
//!
//! A file under `tests/` in a SUBDIRECTORY is not a cargo test target, so this never compiles
//! standalone — it is only ever compiled as part of a target that includes it.
//!
//! # 🔴 WHY `#![allow(dead_code)]` IS AT THE TOP OF THIS FILE
//!
//! Because each including target uses a SUBSET of the harness, and an unused item in a private
//! module is a `dead_code` warning — which `clippy --all-targets -- -D warnings` turns into a
//! build failure. `location_geoclue` uses nearly all of it; `location_status` uses the fixture,
//! the journal and the advisory sink and none of the source-shape helpers. The alternative —
//! splitting the harness per target — is the copy this file exists to prevent. So the tolerance
//! is declared ONCE, here, with this reason, rather than suppressed at each include site.

#![allow(dead_code)]

use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

// 🔴 A PRIVATE `use`, AND THE INCLUDING FILES IMPORT WHAT THEY NEED THEMSELVES. A private import is
// not re-exported by a glob, so `use bus::*;` does not hand an including file this list — which is
// the right way round: a shared harness that re-exported its dependencies would become a second,
// indirect way to name production items, and the including files' own imports would drift out of
// step with what they actually use. This list is therefore exactly what the harness's OWN bodies
// reference, no more.
use meredian::location::{
    Acquired, BackoffSchedule, CLIENT_INTERFACE, Fix, PATH_QUEUE_CAPACITY, PUMP_POLL, ServeOutcome,
    ServeSeams, default_gate_config, forward_updates, pump, read_location, serve_with,
};
use zbus::zvariant::OwnedObjectPath;

/// The client object path `GetClient` hands out.
pub const CLIENT_PATH: &str = "/org/freedesktop/GeoClue2/Client";

/// The Manager object path — a **DIFFERENT** object from [`CLIENT_PATH`], declaring a different
/// interface, which is the two-object shape of LOCATION-1's sequence.
pub const MANAGER_PATH: &str = "/org/freedesktop/GeoClue2/Manager";

/// The `Location` object path the signal's `new` argument carries.
///
/// 🔴 The ROADMAP gate names this literal, so it is a constant rather than an inline literal.
pub const LOCATION_PATH: &str = "/org/freedesktop/GeoClue2/Location";

/// A **second** location object at a path that is deliberately NOT the well-known one.
///
/// 🔴 THIS IS LOCATION-3's LOAD-BEARING CASE. If the production code used a hardcoded path, or the
/// signal's `old`, it would read the well-known object's values and return `ALT_LATITUDE` here.
pub const ALT_LOCATION_PATH: &str = "/org/freedesktop/GeoClue2/Location/alt";

/// `Location` is `/` until a fix exists — LOCATION-3's "no fix".
pub const NO_FIX: &str = "/";

/// The well-known object's latitude. Every "the alt value arrived" assertion also asserts the value
/// is **not** this one, so a default that merely happens to equal the alt value cannot pass.
pub const LATITUDE: f64 = 12.5;
pub const LONGITUDE: f64 = 34.25;
pub const ACCURACY_M: f64 = 12.0;
/// 🔴 `(u64, u64)` — GeoClue2's `Timestamp` is `tt`, two UNSIGNED 64-bit values. `05-01`'s plan wrote
/// `(i64, i64)`, which cannot deserialize from a `tt`; see `src/location.rs`'s `Fix::timestamp`.
pub const TIMESTAMP: (u64, u64) = (1_700_000_000, 500_000);

/// The alt object's latitude — **different** from [`LATITUDE`], by construction.
pub const ALT_LATITUDE: f64 = -45.75;
pub const ALT_LONGITUDE: f64 = -120.5;
pub const ALT_ACCURACY_M: f64 = 7.5;
pub const ALT_TIMESTAMP: (u64, u64) = (1_700_000_900, 250_000);

/// 05-02's LOCATION-4 gate case: an accuracy 60 km past the requirement's 50 km ceiling. The
/// requirement names the reject example in metres, so this is the number its own text uses.
pub const GATE_BAD_ACCURACY_M: f64 = 60_000.0;
/// The matching accept case — LOCATION-7's own example figure, 3 km.
pub const GATE_GOOD_ACCURACY_M: f64 = 3_000.0;

// ---------------------------------------------------------------------------
// The private bus
// ---------------------------------------------------------------------------

/// A tempdir and the cache path inside it that every witness driving `serve_with` injects.
///
/// 🔴 **WHY A TEMPDIR AND NOT THE REAL `$XDG_STATE_HOME`.** 05-04's `serve_with` resolved
/// `location_cache::cache_path()` from the environment ITSELF, so a witness that drove it wrote to
/// the operator's real `~/.local/state/meredian/location.toml` — which on this host does not exist
/// and therefore failed harmlessly, and on a machine where it does exist would have replaced the
/// operator's last-known location with a fixture's. With 05-05's advisory record the DENIAL
/// witnesses would have done the same, leaving `unavailable` behind on a machine whose geoclue is
/// perfectly healthy. The path is now a parameter (`ServeSeams::cache_path`) and every witness
/// points it somewhere it owns.
///
/// Lives in the SHARED module because two targets need it, and a helper copied is a helper that
/// drifts.
pub fn scratch_cache() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("a temp dir for the injected cache");
    let path = dir.path().join("location.toml");
    (dir, path)
}

/// A private `dbus-daemon`, killed and reaped on `Drop`.
///
/// 🔴 05-06: held behind a `Mutex<Option<_>>` by [`Fixture`] so a witness can END A HEALTHY BUS ON
/// PURPOSE. See [`Fixture::kill_bus`] for why that fixture is worth a mutex.
pub struct PrivateBus {
    child: Child,
    address: String,
}

impl PrivateBus {
    pub fn start() -> std::io::Result<Self> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        // EXACTLY ONE LINE, on fd 1. The read is bounded because the daemon writes its address before
        // it begins serving.
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().expect("stdout was piped"))
            .read_line(&mut line)?;

        Ok(Self {
            child,
            address: line.trim().to_string(),
        })
    }

    /// The bus's own address, so an including target can point a PRODUCTION connection at
    /// this daemon without spawning a second one.
    ///
    /// 🔴 07-01 NEEDED THIS AND NOTHING ELSE NEW. The conflict-detection live tests drive the
    /// REAL `SessionBus`, which resolves `DBUS_SESSION_BUS_ADDRESS` itself — there is no address
    /// parameter in the shipped API — so the test must know the address this daemon owns.
    /// [`Fixture`] already has an accessor for the same reason (`Fixture::address`); this is the
    /// same one method on the daemon that serves it.
    pub fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        // kill AND wait — the `wait` is what reaps it, and `Drop` runs on unwind, so this also fires
        // when an assertion above panicked. Skipping the `wait` leaves a zombie for the run.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 🔴 THE MISSING-DAEMON GUARD. Returns `None` (and says so) when there is no `dbus-daemon`, so the
/// suite **SKIPS** rather than fails on a host without one.
pub fn private_bus(test: &str) -> Option<PrivateBus> {
    let probe = Command::new("sh")
        .args(["-c", "command -v dbus-daemon"])
        .output()
        .ok()?;
    if !probe.status.success() {
        eprintln!(
            "SKIP {test}: no `dbus-daemon` on PATH, so there is no private bus to serve the fake on. \
             This is a missing tool, not a failure of the code."
        );
        return None;
    }
    match PrivateBus::start() {
        Ok(bus) => Some(bus),
        Err(e) => {
            eprintln!(
                "SKIP {test}: could not start `dbus-daemon` ({e}). Missing tool, not a failure."
            );
            None
        }
    }
}

// ---------------------------------------------------------------------------
// The fake — three inherent impls on plain structs
// ---------------------------------------------------------------------------

/// 🔴 `#[zbus::interface]` **cannot** annotate a trait: `zbus_macros-5.19.0/src/lib.rs` parses an
/// `ItemImpl` and never reads `input.trait_`. `src/control/mod.rs:241-252` already records it. So all
/// three fakes are inherent impls, each with `proxy(visibility = "pub")` so one declaration is both
/// servable and callable — mirroring `zbus-5.19.0/src/fdo/properties.rs:18-23`.
pub struct FakeManager;

#[zbus::interface(
    name = "org.freedesktop.GeoClue2.Manager",
    // ⚠️ IN-ORDER. The production sequence calls GetClient → Set ×4 → Start and LOCATION-1's ordering
    // assertion depends on the four Sets being observed in that order, which a `spawn = true`
    // object server would interleave.
    spawn = false,
    proxy(visibility = "pub", default_service = "org.freedesktop.GeoClue2")
)]
impl FakeManager {
    /// A CONSTANT path: production calls `GetClient()` once per acquisition attempt, and a constant
    /// keeps the fixture's assertions stable.
    async fn get_client(&mut self) -> zbus::fdo::Result<OwnedObjectPath> {
        Ok(OwnedObjectPath::try_from(CLIENT_PATH).expect("CLIENT_PATH is a valid object path"))
    }
}

/// The shared record every `FakeClient` writes into.
///
/// 🔴 `Properties.Set` must be **OBSERVED**, not merely accepted: the acquisition sequence's whole
/// point is that `DesktopId` is set *before* `Start()`. A fake that silently swallows `Set` makes
/// every ordering assertion vacuous — and the plan's planted positive (journal length asserted
/// *before* contents) exists precisely to catch a recorder that records nothing.
#[derive(Clone, Default)]
pub struct Sets(Arc<Mutex<Vec<(String, String)>>>);

impl Sets {
    pub fn push(&self, property: &str, value: impl std::fmt::Display) {
        self.0
            .lock()
            .expect("unpoisoned")
            .push((property.to_owned(), value.to_string()));
    }

    pub fn snapshot(&self) -> Vec<(String, String)> {
        self.0.lock().expect("unpoisoned").clone()
    }
}

/// 🔴 `deny_start` is what makes F4/D5's two conditions **distinguishable**: the SAME fake answers
/// `Ok` for one test and `AccessDenied` carrying the agent's own words for another, so a classifier
/// that always returned `StartDenied` fails the success case and vice versa.
#[derive(Clone)]
pub struct FakeClient {
    desktop_id: String,
    requested_accuracy_level: u32,
    distance_threshold: u32,
    time_threshold: u32,
    location: String,
    active: bool,
    /// 🔴 05-02's SHARED DENIAL STATE, as "deny the first N `Start()` calls" rather than a bool:
    /// `0` authorises everything, `1` denies only the first (which is what makes a
    /// deny-then-authorise retry expressible), and `u32::MAX` denies every one (the 05-01
    /// fixture's flavor, what `deny_start` installs). Shared with the `Fixture` so a witness can
    /// ARM a denial mid-run, after acquisition has already succeeded.
    deny_until: Arc<AtomicUsize>,
    pub sets: Sets,
    /// 🔴 05-02's RACE-FREE ORDERING WITNESS, and it exists because `serve_with` drives the
    /// acquisition on another thread. A test that emitted its signal as soon as it saw four
    /// `Properties.Set` calls could still lose it: the fake records the fourth Set BEFORE it
    /// replies, and production subscribes only AFTER that reply. `Start()`, however, is issued
    /// strictly after the subscription — so a bump here is the first moment an emit cannot be
    /// missed.
    starts: Arc<AtomicUsize>,
}

/// The agent's explanation — GeoClue2's `AccessDenied` carries it and it is the only place it exists.
pub const AGENT_EXPLANATION: &str = "'meredian' disallowed, no agent for UID 1001";

#[zbus::interface(
    name = "org.freedesktop.GeoClue2.Client",
    spawn = false,
    proxy(visibility = "pub", default_service = "org.freedesktop.GeoClue2")
)]
impl FakeClient {
    /// ⚠️ MEASURED NAMING RULE, and a live trap in this repo: zbus derives a property's WIRE name from
    /// the Rust method in PascalCase. `fn desktop_id` → `DesktopId` ✓, `fn time_threshold` →
    /// `TimeThreshold` ✓. All five GeoClue2 names happen to be the plain PascalCase of the
    /// snake_case spelling, so no `name = "…"` override is needed —
    /// `the_introspection_xml_carries_the_five_geoclue_property_names` is what keeps that true.
    /// `src/control/mod.rs:347-356` records the counterexample (`override_state` shipped as
    /// `OverrideState`).

    #[zbus(property)]
    pub fn desktop_id(&self) -> String {
        self.desktop_id.clone()
    }

    #[zbus(property)]
    pub fn set_desktop_id(&mut self, value: String) {
        self.sets.push("DesktopId", &value);
        self.desktop_id = value;
    }

    #[zbus(property)]
    pub fn requested_accuracy_level(&self) -> u32 {
        self.requested_accuracy_level
    }

    #[zbus(property)]
    pub fn set_requested_accuracy_level(&mut self, value: u32) {
        self.sets.push("RequestedAccuracyLevel", value);
        self.requested_accuracy_level = value;
    }

    #[zbus(property)]
    pub fn distance_threshold(&self) -> u32 {
        self.distance_threshold
    }

    #[zbus(property)]
    pub fn set_distance_threshold(&mut self, value: u32) {
        self.sets.push("DistanceThreshold", value);
        self.distance_threshold = value;
    }

    #[zbus(property)]
    pub fn time_threshold(&self) -> u32 {
        self.time_threshold
    }

    #[zbus(property)]
    pub fn set_time_threshold(&mut self, value: u32) {
        self.sets.push("TimeThreshold", value);
        self.time_threshold = value;
    }

    /// `o`, initially `/`. This is the property the daemon reads to decide "started, no usable fix
    /// yet" — LOCATION-3's distinction from every other state.
    #[zbus(property)]
    pub fn location(&self) -> zbus::fdo::Result<OwnedObjectPath> {
        Ok(OwnedObjectPath::try_from(self.location.as_str())
            .expect("location holds a literal path"))
    }

    #[zbus(property)]
    pub fn active(&self) -> bool {
        self.active
    }

    async fn start(&mut self) -> zbus::fdo::Result<()> {
        // 🔴 BUMPED BEFORE THE DENIAL CHECK: the fake is answering `Start`, which production only
        // issues after the subscription is registered (see the field's doc).
        let n = self.starts.fetch_add(1, Ordering::SeqCst) + 1;
        if n <= self.deny_until.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::AccessDenied(AGENT_EXPLANATION.into()));
        }
        self.active = true;
        Ok(())
    }

    async fn stop(&mut self) -> zbus::fdo::Result<()> {
        self.active = false;
        Ok(())
    }

    /// 🔴 `signal_emitter` MUST BE THE FIRST EXPLICIT PARAMETER, and `src/control/mod.rs:362-368`
    /// records why: zbus auto-injects the emitter when absent and then treats whatever sits in the
    /// FIRST position as the emitter, calling `.emit()` on it — so `location_updated(old, new)` fails
    /// to compile with `no method named 'emit' found for type 'ObjectPath'`. The emitter is NOT part
    /// of the D-Bus signature, so the wire form stays `LocationUpdated(o, o)`.
    #[zbus(signal)]
    async fn location_updated(
        signal_emitter: &zbus::object_server::SignalEmitter<'_>,
        old: OwnedObjectPath,
        new: OwnedObjectPath,
    ) -> zbus::Result<()>;
}

/// The object the signal's `new` argument points at — the only place a fix's numbers live.
///
/// 🔴 GeoClue2 does NOT put coordinates in the signal: `Latitude`, `Longitude`, `Accuracy` and
/// `Timestamp` are properties of the object the paths NAME. That is why the receiver posts a path and
/// the reader reads properties.
pub struct FakeLocation {
    latitude: f64,
    longitude: f64,
    accuracy: f64,
    timestamp: (u64, u64),
    /// 🔴 05-02's READ WITNESS. One `Properties.GetAll` reads every property, so one full read is
    /// exactly four increments — the deterministic, race-free signal that production's pump has
    /// READ the served object, which is the moment the gate has run. A test that slept instead
    /// would be guessing when to look; a test that looked at nothing would assert a count that was
    /// still zero for the wrong reason.
    reads: Arc<AtomicUsize>,
}

impl FakeLocation {
    pub fn one_read(&self) {
        self.reads.fetch_add(1, Ordering::SeqCst);
    }
}

#[zbus::interface(
    name = "org.freedesktop.GeoClue2.Location",
    spawn = false,
    proxy(visibility = "pub", default_service = "org.freedesktop.GeoClue2")
)]
impl FakeLocation {
    #[zbus(property)]
    pub fn latitude(&self) -> f64 {
        self.one_read();
        self.latitude
    }

    #[zbus(property)]
    pub fn longitude(&self) -> f64 {
        self.one_read();
        self.longitude
    }

    /// METRES. `RequestedAccuracyLevel` is a CATEGORY, not a radius, which is why the metre gate
    /// reads THIS property.
    #[zbus(property)]
    pub fn accuracy(&self) -> f64 {
        self.one_read();
        self.accuracy
    }

    /// `tt` — seconds since the epoch, then microseconds.
    #[zbus(property)]
    pub fn timestamp(&self) -> (u64, u64) {
        self.one_read();
        self.timestamp
    }
}

/// 🔴 **WHAT THE FAKE SERVES AT THE WELL-KNOWN `Location` PATH.**
///
/// 05-01 needed exactly one served object, so `Fixture::start` took a `serve_alt: bool`. 05-02's
/// gate cases need the served VALUES to be test-chosen — a 60 km accuracy is not expressible as a
/// bool — and the bool's own meaning has to survive for the LOCATION-3 witnesses that already use
/// it. So the third parameter becomes this enum rather than growing a second one.
#[derive(Clone, Copy)]
pub enum Recipe {
    /// The 05-01 default object: [`LATITUDE`], [`LONGITUDE`], [`ACCURACY_M`], [`TIMESTAMP`].
    Default,
    /// 🔴 05-02's gate cases: a test-chosen fix at the well-known path, so each LOCATION-4
    /// rejection can be emitted as a REAL signal and read through a REAL `GetAll` — not
    /// constructed at the pump boundary and called a wire test.
    Fix(Fix),
    /// The well-known object PLUS the alt object at [`ALT_LOCATION_PATH`] — LOCATION-3's "the path
    /// comes from the signal's `new`" shape.
    DefaultPlusAlt,
}

/// The default, well-known location.
pub fn default_location(reads: Arc<AtomicUsize>) -> FakeLocation {
    FakeLocation {
        latitude: LATITUDE,
        longitude: LONGITUDE,
        accuracy: ACCURACY_M,
        timestamp: TIMESTAMP,
        reads,
    }
}

/// A **different** location, served at [`ALT_LOCATION_PATH`].
pub fn alt_location(reads: Arc<AtomicUsize>) -> FakeLocation {
    FakeLocation {
        latitude: ALT_LATITUDE,
        longitude: ALT_LONGITUDE,
        accuracy: ALT_ACCURACY_M,
        timestamp: ALT_TIMESTAMP,
        reads,
    }
}

/// 🔴 **THE TEST-CHOSEN FIX, LAID OVER THE WELL-KNOWN PATH.** The gate case's numbers arrive
/// through the same four properties a real GeoClue fix would, so what the gate judges is what
/// `read_location` actually parsed off the wire.
pub fn location_from(fix: Fix, reads: Arc<AtomicUsize>) -> FakeLocation {
    FakeLocation {
        latitude: fix.lat,
        longitude: fix.lon,
        accuracy: fix.accuracy_m,
        timestamp: fix.timestamp,
        reads,
    }
}

pub fn fake_client(
    sets: Sets,
    starts: Arc<AtomicUsize>,
    deny_until: Arc<AtomicUsize>,
) -> FakeClient {
    FakeClient {
        desktop_id: String::new(),
        requested_accuracy_level: 0,
        distance_threshold: 0,
        time_threshold: 0,
        location: NO_FIX.to_owned(),
        active: false,
        deny_until,
        sets,
        starts,
    }
}

// ---------------------------------------------------------------------------
// The fixture — one connection owning the real well-known name
// ---------------------------------------------------------------------------

/// A running fake GeoClue2 on a private bus, plus the journal its `Set` calls landed in.
pub struct Fixture {
    // 🔴 HELD so the name stays owned for the whole test. Dropping it early would release
    // `org.freedesktop.GeoClue2` and every later assertion would fail for the wrong reason.
    _service: zbus::blocking::Connection,
    /// The bus's own address, kept as a `String` beside the handle so [`Fixture::address`] does not
    /// have to borrow through the mutex that lets a witness kill it.
    address: String,
    /// 🔴 **05-06 — THE BUS, BEHIND A MUTEX, SO A WITNESS CAN END A HEALTHY CONNECTION ON PURPOSE.**
    ///
    /// Until this plan there was no way to do that: `Fixture` owned its `PrivateBus` by value and
    /// `serve_in_background` holds an `Arc<Fixture>`, so no witness could drop the daemon under a
    /// running thread. The consequence was a genuine witness GAP, recorded in `05-04-SUMMARY.md` as
    /// its mutation row 3: **nothing could reach `WatchdogVerdict::StandDown`** — "the GeoClue bus
    /// went away mid-run" — because every other route out of the pump is a stop (which returns
    /// before any advisory) or a first-fix timeout (which cannot follow an accepted fix, since the
    /// accepted fix stands the watchdog down). So the one failure class whose advisory is the
    /// *post-acceptance* one was unreachable, and with it 05-06's precedence exception.
    ///
    /// `Option` because `kill_bus` takes it out and drops it, and `Mutex` because the witnesses hold
    /// `&Arc<Fixture>`. `PrivateBus` is `Send` (`std::process::Child` is), so the mutex is shareable.
    bus: std::sync::Mutex<Option<PrivateBus>>,
    pub sets: Sets,
    /// 🔴 05-02's ordering witness: how many `Start()` calls the fake has answered.
    starts: Arc<AtomicUsize>,
    /// 🔴 05-02's read witness: how many property reads the served `Location` object has answered.
    /// One `GetAll` reads four properties, so the first full read lands this at exactly 4.
    reads: Arc<AtomicUsize>,
    /// 🔴 How many further `Start()` calls the fake denies. Settable mid-run by a witness that
    /// needs a denial to happen AFTER the fixture was built.
    deny_until: Arc<AtomicUsize>,
}

impl Fixture {
    /// Serves the fake with `deny_start` set as given, and the `Location` object the recipe names.
    pub fn start(test: &str, deny_start: bool, recipe: Recipe) -> Option<Self> {
        let bus = private_bus(test)?;
        let sets = Sets::default();
        let starts = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        // `deny_start: true` denies EVERY start — the 05-01 flavor, expressed as "deny the first
        // `u32::MAX`".
        let deny_until = Arc::new(AtomicUsize::new(if deny_start {
            u32::MAX as usize
        } else {
            0
        }));
        let client = fake_client(sets.clone(), Arc::clone(&starts), Arc::clone(&deny_until));
        // 🔴 THE DENIAL STATE IS BUILT INTO THE SERVED OBJECT — a fixture that accepted the argument
        // and dropped it would make every denial test below silently vacuous. See `FakeClient`'s
        // `deny_until` for why it counts rather than booleans.

        let served = match recipe {
            Recipe::Default | Recipe::DefaultPlusAlt => default_location(Arc::clone(&reads)),
            Recipe::Fix(fix) => location_from(fix, Arc::clone(&reads)),
        };

        let mut builder = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .expect("private bus address is well-formed")
            .name("org.freedesktop.GeoClue2")
            .expect("org.freedesktop.GeoClue2 is a valid well-known name")
            .serve_at(MANAGER_PATH, FakeManager)
            .expect("Manager registers")
            .serve_at(CLIENT_PATH, client)
            .expect("Client registers")
            .serve_at(LOCATION_PATH, served)
            .expect("Location registers");
        if matches!(recipe, Recipe::DefaultPlusAlt) {
            builder = builder
                .serve_at(ALT_LOCATION_PATH, alt_location(Arc::clone(&reads)))
                .expect("the alt Location registers");
        }

        let service = builder
            .build()
            .expect("the fake owns org.freedesktop.GeoClue2 on the private bus");
        Some(Self {
            _service: service,
            address: bus.address.clone(),
            bus: std::sync::Mutex::new(Some(bus)),
            sets,
            starts,
            reads,
            deny_until,
        })
    }

    /// Deny the NEXT `Start()` the fake answers — the mid-run denial arm.
    pub fn deny_next_start(&self) {
        self.deny_until
            .store(self.starts.load(Ordering::SeqCst) + 1, Ordering::SeqCst);
    }

    /// How many `Start()` calls the fake has answered.
    pub fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    /// How many property reads the served `Location` object has answered — four per `GetAll`.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// The **production** client's own connection, pointed at this bus.
    ///
    /// ⚠️ Built with `Builder::address(..)` — the same call `src/location.rs::connect` makes — rather
    /// than by setting `MEREDIAN_GEOCLUE_BUS_ADDRESS`, because this file must not mutate the
    /// environment (see the module doc).
    pub fn client(&self) -> zbus::blocking::Connection {
        zbus::blocking::connection::Builder::address(self.address.as_str())
            .expect("private bus address is well-formed")
            .build()
            .expect("the client connects to the private bus")
    }

    /// Emits `LocationUpdated(old, new)` with `Connection::emit_signal`
    /// (`zbus-5.19.0/src/connection/mod.rs:344`) — fully explicit, needing no `SignalEmitter`, so the
    /// test emits at will from outside any interface method.
    pub fn emit(&self, old: &str, new: &str) {
        let old = OwnedObjectPath::try_from(old).expect("old is a literal object path");
        let new = OwnedObjectPath::try_from(new).expect("new is a literal object path");
        self._service
            .emit_signal(
                None::<&str>,
                CLIENT_PATH,
                CLIENT_INTERFACE,
                "LocationUpdated",
                &(old, new),
            )
            .expect("the fake emits LocationUpdated");
    }

    /// 🔴 **A LIVE BUS WITH NO GeoClue2 ON IT AT ALL — LOCATION-10's "entirely absent" surrogate.**
    ///
    /// Every other fixture serves the fake under the well-known name `org.freedesktop.GeoClue2`,
    /// which is the shape of "a provider that answers". This one deliberately owns NO such name and
    /// serves nothing at the `Manager` path, so a real `connect()` succeeds and a real `GetClient`
    /// fails with `ServiceUnknown` — which is the DIFFERENT condition D5/F4 require the advisory
    /// path to distinguish from a denial. A fake that returned an error for `connect()` could not
    /// tell those apart, and a fake that answered `GetClient` could not produce this state at all.
    ///
    /// ⚠️ **THE GeoClue2 COUNTERS ARE INERT ON THIS ARM, AND THAT IS STATED RATHER THAN HIDDEN.**
    /// `sets`, `starts`, `reads` and `deny_until` exist because `Fixture` is one type serving two
    /// shapes; on an empty bus nothing calls `Set`, nothing is started, nothing is read and nothing
    /// is denied. They are zero-valued, and a witness that asserted on them here would be asserting
    /// on a fixture that never ran.
    pub fn with_empty_bus(test: &str) -> Option<Self> {
        let bus = private_bus(test)?;
        let sets = Sets::default();
        let starts = Arc::new(AtomicUsize::new(0));
        let reads = Arc::new(AtomicUsize::new(0));
        let deny_until = Arc::new(AtomicUsize::new(0));
        // 🔴 NO `.name(..)`, NO `serve_at(..)` — a plain connection to a live bus that owns none of
        // the GeoClue2 vocabulary.
        let service = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .expect("private bus address is well-formed")
            .build()
            .expect("the empty-bus connection is established");
        Some(Self {
            _service: service,
            address: bus.address.clone(),
            bus: std::sync::Mutex::new(Some(bus)),
            sets,
            starts,
            reads,
            deny_until,
        })
    }

    /// The bus's own address, so a witness can name it in a diagnostic.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// 🔴 **05-06 — END A HEALTHY BUS ON PURPOSE, AND SEE WHAT THE DAEMON DOES.**
    ///
    /// Kills the `dbus-daemon` this fixture owns. Every connection on it — the fixture's own service,
    /// the client's, and the production thread's — drops, which is the real shape of "the GeoClue bus
    /// went away mid-run": not a stop message, not a denial, and not a first-fix timeout, but a bus
    /// that was there a moment ago and is not there now.
    ///
    /// ⚠️ **WHY THIS IS THE ONLY WAY TO REACH `WatchdogVerdict::StandDown`.** `serve_with`'s pump
    /// parks for the life of the connection once a fix has been accepted, because "later silence is
    /// not a failure" is a deliberate decision. So an accepted fix makes the pump immortal, and the
    /// only escape is the connection itself ending. Without this fixture, that whole code path — and
    /// with it 05-06's precedence exception — had no observer.
    ///
    /// Idempotent: the second call is a no-op, so a witness cannot panic by killing twice.
    pub fn kill_bus(&self) {
        if let Ok(mut guard) = self.bus.lock() {
            // `take()` leaves `None`, so `Fixture`'s drop does not try to reap it again.
            let _ = guard.take();
        }
    }
}
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 8. LOCATION-5 — the exponential backoff, warn-once, and the stop-aware sleep
// ---------------------------------------------------------------------------

/// 🔴 **RUN `serve_with` ON A DETACHED THREAD AND RETURN ITS BOUNDED COMPLETION SIGNAL.**
///
/// Why detached rather than `std::thread::scope`: every witness in this section has to measure HOW
/// LONG the thread takes to notice a stop, and a scope joins its children before a panic can unwind
/// — so a mutated, unresponsive thread would hang the harness instead of failing the test. The
/// detached worker is reaped at process exit, which is the right trade for a test whose whole
/// purpose is to prove a call RETURNS.
///
/// The outcome comes back over the channel rather than through a `JoinHandle` return, so the wait is
/// bounded by an estimator the test derives, never by a number chosen after a run.
///
/// 🔴 **`cache_path` IS A PARAMETER BECAUSE THE ALTERNATIVE IS A TEST WRITING THE OPERATOR'S REAL
/// STATE FILE.** 05-04's `serve_with` resolved `location_cache::cache_path()` from the environment
/// itself, so every witness that drove it reached `~/.local/state/meredian/location.toml` — which on
/// this host does not exist and therefore failed harmlessly, and on a machine where it does exist
/// would have overwritten a real last-known fix with a fixture's. Passing the path in is what makes
/// the thread's writes go somewhere the test owns.
pub fn serve_in_background(
    fx: &Arc<Fixture>,
    inward: calloop::channel::Sender<meredian::daemon::CoreMsg>,
    stop_rx: Receiver<String>,
    schedule: BackoffSchedule,
    first_fix_timeout: StdDuration,
    log: &AdvisoryLog,
    cache_path: &std::path::Path,
) -> (std::thread::JoinHandle<()>, Receiver<ServeOutcome>) {
    let factory = {
        let fx = Arc::clone(fx);
        move || Ok(fx.client())
    };
    let sink = log.sink();
    // 🔴 **THE BORROWED PATH IS CLONED INTO AN OWNED ONE BEFORE THE THREAD, AND THAT IS NOT
    // REDUNDANT.** `std::thread::spawn` requires `'static`, so a `&Path` borrowed from the caller's
    // stack cannot cross into a detached worker. Taking the path by VALUE would also work, but it
    // would force every caller to clone at its own call site — and one forgotten `.clone()` is a
    // use-after-move, while one forgotten clone HERE is a compile error in one place. The FILE the
    // owned path names still lives in the caller's tempdir, which every witness keeps alive until
    // it has joined its worker.
    let cache_path = cache_path.to_path_buf();
    let (done_tx, done_rx) = channel::<ServeOutcome>();
    let handle = std::thread::spawn(move || {
        let outcome = serve_with(
            inward,
            offset(),
            default_gate_config(),
            stop_rx,
            factory,
            ServeSeams {
                schedule,
                first_fix_timeout,
                log: &sink,
                cache_path: &cache_path,
                watchdog_sleep: &|nap| std::thread::sleep(nap),
            },
        );
        let _ = done_tx.send(outcome);
    });
    (handle, done_rx)
}

// Helpers
// ---------------------------------------------------------------------------

/// A local offset for the 05-02 witnesses. It is never re-derived on the location thread — the
/// whole point of `observed` is that the loop's own sample is threaded through.
pub fn offset() -> chrono::FixedOffset {
    chrono::FixedOffset::east_opt(0).expect("UTC is a valid fixed offset")
}

/// 🔴 **THE `log` SEAM'S CAPTURE POINT — no stderr scraping.** `serve_with` prints nothing: it
/// hands every advisory's DETAIL to this sink, so a witness can assert not only how many lines the
/// warn-once rule let through but what they said. `Clone` so the pump's thread and the test can each
/// hold one handle on the same log.
#[derive(Clone, Default)]
pub struct AdvisoryLog(Arc<Mutex<Vec<String>>>);

impl AdvisoryLog {
    /// Every advisory detail recorded so far, in order.
    pub fn lines(&self) -> Vec<String> {
        self.0.lock().expect("unpoisoned").clone()
    }

    /// A `&dyn Fn(&str)` view for the seam. It OWNS a clone of the log's `Arc`, so it borrows
    /// nothing from `self` and is `'static` — the caller binds it and lends the reference to
    /// `ServeSeams`. The lock is held only for the push, so a blocking log cannot wedge the thread
    /// it is logging from.
    pub fn sink(&self) -> impl Fn(&str) + 'static {
        let this = self.clone();
        move |detail: &str| {
            this.0.lock().expect("unpoisoned").push(detail.to_owned());
        }
    }
}

/// 🔴 A schedule sized for a TEST, not for production: 20 ms initial, 160 ms cap, doubling. The
/// plan's own numbers, and the reason the retry loop's SHAPE can be witnessed in milliseconds
/// instead of minutes — the loop reads the struct, not literals.
pub fn fast_schedule() -> BackoffSchedule {
    BackoffSchedule {
        initial: StdDuration::from_millis(20),
        cap: StdDuration::from_millis(160),
        factor: 2,
    }
}

/// 🔴 **A DERIVED CEILING, NOT A NUMBER CHOSEN AFTER A RUN.** Every 05-02 wait in this file uses
/// the file's own `patience()` estimator — the same one `fix_through_the_receiver`'s watchdog uses
/// — and each wait ASSERTS it held, so a ceiling that is too small fails the test rather than
/// quietly making it vacuous.
pub fn gate_ceiling() -> StdDuration {
    patience()
}

/// Poll `cond` until it holds or the ceiling expires, then report whether it held.
pub fn wait_until(cond: impl Fn() -> bool, ceiling: StdDuration) -> bool {
    let deadline = std::time::Instant::now() + ceiling;
    while std::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(StdDuration::from_millis(5));
    }
    // One final check at the deadline: a condition that became true during the last 5 ms must not
    // be reported as a timeout.
    cond()
}

/// Extracts one function's body: from `marker` up to the first `\n}\n`, the same idiom as
/// `tests/hydration_order.rs:351-361` and `tests/daemon_lifecycle.rs:422`.
///
/// The `\n}\n` terminator is what makes this a FUNCTION body rather than the whole file — which is
/// what lets `exactly_one_get_all_call_lives_in_read_location` distinguish "in `read_location`" from
/// "in some other function".
pub fn extract_body<'a>(src: &'a str, marker: &str) -> Option<&'a str> {
    let start = src.find(marker)?;
    // 🔴 **THE CLOSING BRACE AT THE MARKER'S OWN INDENTATION, NOT A COLUMN-0 `\n}\n`.**
    // `tests/daemon_lifecycle.rs` and `tests/hydration_order.rs` can use a column-0 `}` because
    // their functions are top-level. Every function measured here lives inside `mod geoclue`, so its
    // closing brace carries the module's indentation and a column-0 `}` does not arrive until the end
    // of the MODULE. That silently made `read_location`'s "body" contain `serve` whole — so
    // "exactly one `GetAll`, and it is in `read_location`" could not have told the two functions
    // apart, and would have passed a `GetAll` living in either. Deriving the terminator from the
    // marker's line also keeps this working for the column-0 synthetic strings below, which have no
    // indentation at all.
    let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
    let terminator = format!("\n{}}}\n", &src[line_start..start]);
    let end = src[start..].find(&terminator).map(|i| start + i)?;
    Some(&src[start..end])
}

/// Drops every line whose trimmed form starts with `//`, and drops lines inside `/* … */` blocks —
/// the same idiom, and the same justification, as `tests/location_thread.rs:562-567`.
///
/// 🔴 **NEEDED HERE BECAUSE A SOURCE-SHAPE CHECK THAT COUNTS RAW TEXT COUNTS PROSE.** F1 asserts
/// `src/location.rs` never mentions `NewClient` as an entry point, and the module's own doc comment
/// says so out loud ("No `NewClient(desktop_id)` exists in GeoClue2"). Counting the raw file finds
/// that sentence and fails a module that never invented the method — the check was measuring the
/// comment, not the code. Stripping comments makes it measure code.
///
/// ⚠️ Line-based rather than token-based: `src/location.rs` has no `//` inside any string literal
/// (verified), and a token-based stripper would have to handle them anyway.
pub fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_block = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if in_block {
            if trimmed.contains("*/") {
                in_block = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_block = true;
            }
            continue;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// 🔴 **THE REAL ASSEMBLY, DRIVEN AGAINST THIS BUS — and why it exists at all.**
///
/// The obvious helper here polls `read_location(&conn, path)` until it succeeds, with the test
/// supplying the path. **That would make every signal assertion in this file VACUOUS**: the reader
/// would succeed whether or not a single signal ever crossed the bus, so LOCATION-1's ordering and
/// LOCATION-3's "the path comes from `new`" would both be graded on a hand-passed argument.
///
/// So this helper rebuilds the three parts `serve` assembles — the blocking
/// `LocationUpdatedIterator`, `offer_path`'s bounded queue, and `pump`'s reader — from the same
/// public pieces, and the path it reads arrives ONLY as `args.new` off a real signal.
///
/// ⚠️ `serve` ITSELF is not callable here: it calls `connect()`, which reaches for the SYSTEM bus
/// unless `MEREDIAN_GEOCLUE_BUS_ADDRESS` names one, and this file must not mutate the environment
/// (see the module doc). The three parts are the public API, so the assembly is reproduced rather
/// than reimplemented — and the receiver closure is character-for-character the production one.
///
/// `expected_path` is checked against the path the receiver actually handed over, so a receiver that
/// posted `old`, or a hardcoded path, fails here rather than passing on a coincidence.
pub fn fix_through_the_receiver(
    conn: &zbus::blocking::Connection,
    acquired: Acquired<'_>,
    expected_path: &str,
) -> Result<Fix, String> {
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    let (stop_tx, stop_rx) = channel::<String>();
    let updates = acquired.updates;
    // A SECOND HANDLE ON THE SAME CONNECTION, exactly as `serve` does: `Connection: Clone` shares
    // one socket, so closing this handle is what makes the receiver's blocked `next()` return and
    // bounds the scope's join. Without it this helper HANGS instead of failing.
    let closer = conn.clone();
    // A SHARED REFERENCE, not a move: the watchdog thread and the pump's `on_fix` closure both need
    // it, and `&AtomicBool` is `Copy` where `AtomicBool` is not.
    let arrived = std::sync::atomic::AtomicBool::new(false);
    let arrived = &arrived;
    // The receiver's attempt-end flag, the same shape `serve` uses: stored `true` BEFORE the close
    // below, so a closed connection's error spin stands down instead of wedging the join.
    let done = std::sync::atomic::AtomicBool::new(false);
    let done = &done;

    let mut last_read: Option<String> = None;
    let mut collected: Option<Fix> = None;

    let report = std::thread::scope(|scope| {
        // 🔴 THE RECEIVER — **THE PRODUCTION FUNCTION, NOT A COPY OF ITS BODY.** Spelling this loop
        // out here instead would be the classic self-fulfilling test: with `args.old` in
        // `src/location.rs`, a locally re-spelled closure posting `args.new` still passes, because it
        // runs its own code. Calling [`forward_updates`] is what makes LOCATION-3's mutation
        // (`args.new` → `args.old`) fail these tests.
        let receiver = scope.spawn(move || forward_updates(updates, &path_tx, done));

        // 🔴 THE ONLY WAY OUT. This watchdog owns the ONE stop sender, so `drop(stop_tx)` disconnects
        // the channel and `pump` returns on its `Disconnected` arm — the same discipline
        // `src/daemon.rs` uses. It fires as soon as a fix lands, or at `patience()` if the signal
        // genuinely never arrived: either way the helper BOUNDS its own runtime rather than parking
        // until the harness timeout.
        let watchdog = scope.spawn(move || {
            let deadline = std::time::Instant::now() + patience();
            while !arrived.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(StdDuration::from_millis(5));
            }
            drop(stop_tx);
        });

        let mut report = pump(
            path_rx,
            &stop_rx,
            PUMP_POLL,
            |path| {
                last_read = Some(path.to_owned());
                read_location(conn, path)
            },
            |fix| {
                collected = Some(fix);
                arrived.store(true, std::sync::atomic::Ordering::SeqCst);
            },
        );

        // The pump returned, so break the receiver out of its blocked `next()` — and mark the
        // attempt DONE FIRST, exactly as `serve` orders it, so the receiver stands down rather
        // than spinning on the closed connection's errors. ⚠️ The ORDER is the whole point:
        // without the close below, the join waits for a signal that may never arrive.
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = closer.close();
        report.dropped = receiver.join().unwrap_or(0);
        watchdog.join().unwrap_or(());
        report
    });

    if report.fixes == 0 {
        return Err(format!(
            "no fix arrived within {:?}: the signal never crossed the bus, or no path was read \
             ({} no-fix, {} unreadable, {} dropped)",
            patience(),
            report.no_fix,
            report.read_failures,
            report.dropped
        ));
    }
    let read = last_read.ok_or_else(|| "a fix was counted but no path was ever read".to_owned())?;
    if read != expected_path {
        return Err(format!(
            "the receiver handed the reader {read:?}, but the signal's `new` named {expected_path:?} — \
             a receiver that posted `old`, or a hardcoded path, lands here"
        ));
    }
    collected.ok_or_else(|| "a fix was counted but none was collected".to_owned())
}

/// Generous enough that no slow CI box flakes it, short enough that a genuinely broken read still
/// fails inside the test run rather than at the harness timeout.
pub fn patience() -> StdDuration {
    StdDuration::from_secs(5)
}

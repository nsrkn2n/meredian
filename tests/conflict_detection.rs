//! RESILIENCE-1's conflict detection, end to end: the three states over an injected
//! reader, the no-auto-start and exit-3 source witnesses, and one live private-bus
//! test per desktop environment.
//!
//! # 🔴 THE HARNESS LIVES IN `tests/location_bus/mod.rs`, INCLUDED BY PATH
//!
//! An integration-test target is its own crate, so a second target that needs a private
//! bus cannot reach the one `tests/location_geoclue.rs` declares. The shared module is
//! pulled in with
//!
//! ```ignore
//! #[path = "location_bus/mod.rs"] mod bus;
//! ```
//!
//! 🔴 **NO `../` PREFIX: a `#[path]` on a `mod` declared inside `tests/<name>.rs` resolves
//! RELATIVE TO `tests/`**, so `"../location_bus/mod.rs"` would point at
//! `<repo>/location_bus/mod.rs` and fail to compile. MEASURED. The module's own
//! `#![allow(dead_code)]` covers the GeoClue2 items this target does not use, and the
//! include is `#[cfg(feature = "dbus")]` because the harness itself names `zbus`.
//!
//! # 🔴 WHY THE LIVE TESTS POINT THE PROCESS ENV AT THE PRIVATE BUS
//!
//! The production [`SessionBus`] resolves `DBUS_SESSION_BUS_ADDRESS` itself — there is no
//! address parameter in the shipped API, deliberately — so the only way to drive the REAL
//! read against a private bus is to set that variable. The repo's `04-05` rule ("a D-Bus
//! address must be an ARGUMENT in tests, never `set_var`") exists because several bus
//! tests in ONE binary run in PARALLEL and a shared variable would let one test's bus
//! become another's. Here the two env-touching tests serialize on [`ENV_LOCK`], the value
//! is saved and restored, and no other test in this binary reads the variable — the exact
//! remedy `tests/control_thread.rs:422-426` records for its own `set_var`. The alternative
//! (a second daemon plus a reimplementation of the read) would not exercise the shipped
//! code at all.
//!
//! # 🔴 WHAT THIS HOST CANNOT OBSERVE
//!
//! This host is niri: there is no GNOME or KDE session, so the live tests serve the DE
//! objects THEMSELVES on a private bus and drive the production read against them. What
//! stays human-only is a real gnome-settings-daemon / kwin_wayland answering the same
//! property — recorded in the plan summary and `gsd-autonomous-needs-human.md`, never
//! claimed here.

#[cfg(feature = "dbus")]
#[path = "location_bus/mod.rs"]
mod bus;

use meredian::adapters::probe;
use meredian::conflict::{
    ConflictState, GNOME_CONFLICT_TOKEN, GNOME_CONFLICT_TOOL, KDE_CONFLICT_TOKEN,
    KDE_CONFLICT_TOOL, PropertyRead, read_conflict_with,
};
use meredian::detect::CompositorKind;
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// 1. The pure three-state tests — an injected reader, no bus anywhere
// ---------------------------------------------------------------------------

/// One recorded read: the exact quadruple the production read sends.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    destination: String,
    path: String,
    interface: String,
    property: String,
}

/// The injected reader: a SETTABLE answer plus a recorded call list.
///
/// The `Mutex` is the repo's established test-recorder pattern (`tests/daemon_lifecycle.rs`
/// and `tests/notify_cli.rs` both hold one); no production code gains interior mutability.
struct FakeRead {
    answer: Mutex<Result<bool, String>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeRead {
    fn new(answer: Result<bool, String>) -> Self {
        Self {
            answer: Mutex::new(answer),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Change what every subsequent read answers — what makes "active, then inactive"
    /// expressible over ONE fake.
    fn set(&self, answer: Result<bool, String>) {
        *self
            .answer
            .lock()
            .expect("the fake's answer mutex is never poisoned") = answer;
    }

    fn calls(&self) -> Vec<Call> {
        self.calls
            .lock()
            .expect("the fake's call mutex is never poisoned")
            .clone()
    }
}

impl PropertyRead for FakeRead {
    fn bool_property(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        property: &str,
    ) -> Result<bool, String> {
        self.calls
            .lock()
            .expect("the fake's call mutex is never poisoned")
            .push(Call {
                destination: destination.to_string(),
                path: path.to_string(),
                interface: interface.to_string(),
                property: property.to_string(),
            });
        self.answer
            .lock()
            .expect("the fake's answer mutex is never poisoned")
            .clone()
    }
}

fn gnome_call() -> Call {
    Call {
        destination: "org.gnome.SettingsDaemon.Color".to_string(),
        path: "/org/gnome/SettingsDaemon/Color".to_string(),
        interface: "org.gnome.SettingsDaemon.Color".to_string(),
        property: "NightLightActive".to_string(),
    }
}

fn kde_call(property: &str) -> Call {
    Call {
        destination: "org.kde.KWin".to_string(),
        path: "/org/kde/KWin/NightLight".to_string(),
        interface: "org.kde.KWin.NightLight".to_string(),
        property: property.to_string(),
    }
}

#[test]
fn gnome_active_names_the_tool_and_the_token() {
    let fake = FakeRead::new(Ok(true));
    let state = read_conflict_with(CompositorKind::Gnome, &fake);

    assert_eq!(
        state,
        ConflictState::Active {
            tool: GNOME_CONFLICT_TOOL,
            token: GNOME_CONFLICT_TOKEN
        },
        "🔴 NightLightActive=true must be Active, naming the concrete competing tool"
    );
    assert!(state.is_active());

    let note = state
        .report_note()
        .expect("an active conflict must produce a report note");
    assert!(
        note.contains(GNOME_CONFLICT_TOOL),
        "the note must NAME the tool: {note}"
    );
    assert!(
        note.contains(GNOME_CONFLICT_TOKEN),
        "the note must carry the token: {note}"
    );
    assert!(
        note.contains("disable the desktop environment's night light"),
        "the note must tell the user WHAT to turn off: {note}"
    );
    assert_eq!(state.token(), Some(GNOME_CONFLICT_TOKEN));

    assert_eq!(
        fake.calls(),
        vec![gnome_call()],
        "the read must be the exact GNOME triple the plan fixed"
    );
}

#[test]
fn gnome_inactive_is_silent() {
    let fake = FakeRead::new(Ok(false));
    let state = read_conflict_with(CompositorKind::Gnome, &fake);

    assert_eq!(state, ConflictState::Inactive);
    assert!(!state.is_active());
    assert_eq!(state.report_note(), None, "no conflict means no note");
    assert_eq!(state.token(), None);
}

#[test]
fn gnome_error_is_unknown_never_inactive() {
    let fake = FakeRead::new(Err("the session bus is unreachable (no bus)".to_string()));
    let state = read_conflict_with(CompositorKind::Gnome, &fake);

    match &state {
        ConflictState::Unknown { reason } => {
            assert!(
                reason.contains("unreachable"),
                "the reason must be carried: {reason}"
            )
        }
        other => panic!("🔴 an error must be Unknown, never {other:?}"),
    }
    assert!(
        !matches!(state, ConflictState::Inactive),
        "🔴 Unknown is NOT Inactive: a check that could not run is not a clearance"
    );
    assert!(!state.is_active());
    assert_eq!(
        state.report_note(),
        None,
        "an unreadable check is not a conflict and must not be reported as one"
    );
}

#[test]
fn kde_reads_running_not_enabled() {
    let fake = FakeRead::new(Ok(true));
    let state = read_conflict_with(CompositorKind::Kde, &fake);

    assert_eq!(
        state,
        ConflictState::Active {
            tool: KDE_CONFLICT_TOOL,
            token: KDE_CONFLICT_TOKEN
        }
    );

    let recorded = fake.calls();
    assert_eq!(
        recorded,
        vec![kde_call("running")],
        "🔴 KDE's ACTIVE state is `running` on /org/kde/KWin/NightLight, destination \
         org.kde.KWin — `enabled` reports CONFIGURATION, `running` reports RUNTIME ACTIVITY"
    );
    assert!(
        recorded.iter().all(|c| c.property != "enabled"),
        "the check must NEVER read `enabled`: {recorded:?}"
    );
}

#[test]
fn kde_inactive_and_error_states_hold() {
    let fake = FakeRead::new(Ok(false));
    assert_eq!(
        read_conflict_with(CompositorKind::Kde, &fake),
        ConflictState::Inactive
    );

    let fake = FakeRead::new(Err("org.kde.KWin is not running".to_string()));
    let state = read_conflict_with(CompositorKind::Kde, &fake);
    assert!(
        !matches!(state, ConflictState::Inactive),
        "an error is Unknown, not Inactive"
    );
    assert!(!state.is_active());
    assert_eq!(state.report_note(), None);
}

/// The same fake flipped mid-test: active, then inactive — the pure mirror of the live
/// flip below.
#[test]
fn one_fake_can_flip_from_active_to_inactive() {
    let fake = FakeRead::new(Ok(true));
    assert!(read_conflict_with(CompositorKind::Gnome, &fake).is_active());

    fake.set(Ok(false));
    assert_eq!(
        read_conflict_with(CompositorKind::Gnome, &fake),
        ConflictState::Inactive
    );
}

#[test]
fn hyprland_is_inactive_and_the_reader_is_never_called() {
    // `Ok(true)` on purpose: if this arm ever made a read, the answer would look like a
    // conflict — so a green test cannot be a read that happened to fail.
    let fake = FakeRead::new(Ok(true));
    let state = read_conflict_with(CompositorKind::Hyprland, &fake);

    assert_eq!(
        state,
        ConflictState::Inactive,
        "🔴 Hyprland's conflict arrives as BackendEvent::Conflict through the adapter, NOT \
         through a D-Bus read — this function owns only the DE surfaces"
    );
    assert_eq!(
        fake.calls().len(),
        0,
        "the Hyprland arm must not touch the bus at all"
    );
}

#[test]
fn sway_wlroots_and_unknown_are_inactive_and_never_read() {
    for kind in [
        CompositorKind::Sway,
        CompositorKind::Wlroots,
        CompositorKind::Unknown,
    ] {
        let fake = FakeRead::new(Ok(true));
        assert_eq!(
            read_conflict_with(kind, &fake),
            ConflictState::Inactive,
            "{kind:?}"
        );
        assert_eq!(fake.calls().len(), 0, "{kind:?} must not read any bus");
    }
}

// ---------------------------------------------------------------------------
// 2. Source-shape witnesses — repo style, with planted positives
// ---------------------------------------------------------------------------

/// 🔴 THE NoAutoStart WITNESS. `get_property` CANNOT carry the flag, so the passive read
/// must be spelled as a `Get` with `call_with_flags`. This is a SOURCE-SHAPE check on
/// purpose: the flag's effect (the bus does not launch a service) needs a real service
/// that COULD be launched to observe, which no test host here provides — so the shape is
/// what is pinned, and the live tests above pin the read's behaviour.
#[test]
fn the_read_is_a_passive_get_and_never_the_flagless_accessor() {
    let src = include_str!("../src/conflict.rs");

    assert!(
        src.contains("NoAutoStart"),
        "the passive flag must be present in src/conflict.rs"
    );
    assert!(
        src.contains("call_with_flags"),
        "the flag can only travel on call_with_flags — the generated property accessor has no \
         way to carry it"
    );
    assert!(
        !src.contains("get_property"),
        "🔴 the flagless generated accessor must NOT appear: it would auto-start a service"
    );

    // 🔴 THE PLANTED POSITIVES. A negative assertion is meaningless unless the counter
    // demonstrably finds the needle when it IS there.
    let planted_positive = "proxy.call_with_flags(\"Get\", zbus::proxy::MethodFlags::NoAutoStart.into(), &(iface, prop))";
    assert!(planted_positive.contains("NoAutoStart"));
    assert!(planted_positive.contains("call_with_flags"));
    let planted_negative = "let v = proxy.get_property::<bool>(\"NightLightActive\");";
    assert!(
        planted_negative.contains("get_property"),
        "the planted negative must contain the needle, or the check above proves nothing"
    );
}

/// 🔴 THE EXIT-3 WIRING WITNESS. The DE conflict must reach `exit_for` — the SAME function
/// that already returns 3 for the Hyprland conflict — and its flag must be OR-ed with the
/// Hyprland one rather than mapped through a second exit-code path.
#[test]
fn the_de_conflict_reaches_exit_three_through_the_one_exit_for() {
    assert_eq!(
        probe::exit_code_for_conflict(),
        std::process::ExitCode::from(3),
        "BACKEND-8's conflict code is 3"
    );

    let main_src = include_str!("../src/main.rs");
    assert!(
        main_src.contains("read_conflict"),
        "the DE conflict must be wired into src/main.rs's one probe/status path"
    );
    assert!(
        main_src.contains("is_conflict"),
        "the Hyprland predicate must still be there — the DE half is an OR, not a replacement"
    );
    assert!(
        main_src.contains("hyprland_conflict || de_conflict.is_active()"),
        "🔴 the conflict flag must be the OR of the Hyprland event and the DE read, so \
         `exit_for` returns 3 through its ONE existing mapping"
    );
}

// ---------------------------------------------------------------------------
// 3. The live private-bus tests — one served object per DE
// ---------------------------------------------------------------------------

#[cfg(feature = "dbus")]
use std::sync::Arc;
#[cfg(feature = "dbus")]
use std::sync::atomic::{AtomicBool, Ordering};

/// Serializes the two env-touching tests. See the module doc's `set_var` note.
#[cfg(feature = "dbus")]
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Points `DBUS_SESSION_BUS_ADDRESS` at a private bus for the guard's lifetime, then
/// restores the previous value (or removes it) — the save/restore pattern
/// `tests/control_thread.rs:435-445` established.
#[cfg(feature = "dbus")]
struct SessionBusEnv {
    previous: Option<std::ffi::OsString>,
}

#[cfg(feature = "dbus")]
impl SessionBusEnv {
    fn point_at(address: &str) -> Self {
        let previous = std::env::var_os("DBUS_SESSION_BUS_ADDRESS");
        // SAFETY: the two tests that touch this variable serialize on ENV_LOCK, and no
        // other test in this binary reads or writes it. See the module doc.
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
        Self { previous }
    }
}

#[cfg(feature = "dbus")]
impl Drop for SessionBusEnv {
    fn drop(&mut self) {
        // SAFETY: as above. The lock is still held: `_env` is declared after `_lock`, so
        // it drops first.
        unsafe {
            match self.previous.take() {
                Some(v) => std::env::set_var("DBUS_SESSION_BUS_ADDRESS", v),
                None => std::env::remove_var("DBUS_SESSION_BUS_ADDRESS"),
            }
        }
    }
}

/// Serves `iface` at `path` under the well-known `name` on `bus`, and hands back the
/// connection that owns the name (dropping it releases the name).
#[cfg(feature = "dbus")]
fn serve_on<I>(
    bus: &bus::PrivateBus,
    name: &str,
    path: &str,
    iface: I,
) -> zbus::blocking::Connection
where
    I: zbus::object_server::Interface,
{
    zbus::blocking::connection::Builder::address(bus.address())
        .expect("the private bus address is well-formed")
        .name(name.to_string())
        .expect("the fixture's well-known name is valid")
        .serve_at(path.to_string(), iface)
        .expect("the fixture object registers")
        .build()
        .expect("the fixture owns its well-known name on the private bus")
}

/// The served GNOME night-light object. The flag is shared with the test so ONE served
/// object can be flipped from `true` to `false` without re-serving.
#[cfg(feature = "dbus")]
struct FakeColor {
    night_light_active: Arc<AtomicBool>,
}

#[cfg(feature = "dbus")]
#[zbus::interface(name = "org.gnome.SettingsDaemon.Color", spawn = false)]
impl FakeColor {
    /// `fn night_light_active` → wire name `NightLightActive` (zbus pascal-cases property
    /// names), which is the name the production read sends.
    #[zbus(property)]
    pub fn night_light_active(&self) -> bool {
        self.night_light_active.load(Ordering::SeqCst)
    }
}

/// The served KDE night-light object.
#[cfg(feature = "dbus")]
struct FakeKwinNightLight {
    running: Arc<AtomicBool>,
}

#[cfg(feature = "dbus")]
#[zbus::interface(name = "org.kde.KWin.NightLight", spawn = false)]
impl FakeKwinNightLight {
    /// 🔴 `running`, NOT `enabled` — and the wire name is ALL-LOWERCASE, so it is set
    /// explicitly: zbus's default would pascal-case the method to `Running`, which no real
    /// KWin answers. `enabled` reports configuration, `running` runtime activity.
    #[zbus(property, name = "running")]
    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

#[cfg(feature = "dbus")]
#[test]
fn gnome_live_reads_night_light_active_from_a_private_bus() {
    let Some(bus) = bus::private_bus("gnome_live_reads_night_light_active_from_a_private_bus")
    else {
        return;
    };
    let flag = Arc::new(AtomicBool::new(true));
    let _service = serve_on(
        &bus,
        "org.gnome.SettingsDaemon.Color",
        "/org/gnome/SettingsDaemon/Color",
        FakeColor {
            night_light_active: Arc::clone(&flag),
        },
    );

    let _lock = ENV_LOCK.lock().expect("the env lock is never poisoned");
    let _env = SessionBusEnv::point_at(bus.address());

    assert_eq!(
        read_conflict_with(CompositorKind::Gnome, &meredian::conflict::SessionBus),
        ConflictState::Active {
            tool: GNOME_CONFLICT_TOOL,
            token: GNOME_CONFLICT_TOKEN
        },
        "🔴 the REAL SessionBus must read NightLightActive=true off the private bus — this is \
         the production read path, not a fake"
    );

    flag.store(false, Ordering::SeqCst);
    assert_eq!(
        read_conflict_with(CompositorKind::Gnome, &meredian::conflict::SessionBus),
        ConflictState::Inactive,
        "flipping the SERVED property to false must read Inactive over the same service"
    );
}

#[cfg(feature = "dbus")]
#[test]
fn kde_live_reads_running_from_a_private_bus() {
    let Some(bus) = bus::private_bus("kde_live_reads_running_from_a_private_bus") else {
        return;
    };
    let flag = Arc::new(AtomicBool::new(true));
    let _service = serve_on(
        &bus,
        "org.kde.KWin",
        "/org/kde/KWin/NightLight",
        FakeKwinNightLight {
            running: Arc::clone(&flag),
        },
    );

    let _lock = ENV_LOCK.lock().expect("the env lock is never poisoned");
    let _env = SessionBusEnv::point_at(bus.address());

    assert_eq!(
        read_conflict_with(CompositorKind::Kde, &meredian::conflict::SessionBus),
        ConflictState::Active {
            tool: KDE_CONFLICT_TOOL,
            token: KDE_CONFLICT_TOKEN
        },
        "🔴 the REAL SessionBus must read `running`=true off the private bus"
    );

    flag.store(false, Ordering::SeqCst);
    assert_eq!(
        read_conflict_with(CompositorKind::Kde, &meredian::conflict::SessionBus),
        ConflictState::Inactive,
        "flipping the SERVED `running` property to false must read Inactive"
    );
}

/// 🔴 A LIVE BUS WITH NO SERVICE ON IT AT ALL: the read must be `Unknown`, NEVER
/// `Inactive`. This is the "absent service" half of the three-state contract, and the
/// private bus makes it deterministic — no host service can accidentally answer.
#[cfg(feature = "dbus")]
#[test]
fn live_bus_without_services_is_unknown_never_inactive() {
    let Some(bus) = bus::private_bus("live_bus_without_services_is_unknown_never_inactive") else {
        return;
    };

    let _lock = ENV_LOCK.lock().expect("the env lock is never poisoned");
    let _env = SessionBusEnv::point_at(bus.address());

    for kind in [CompositorKind::Gnome, CompositorKind::Kde] {
        let state = read_conflict_with(kind, &meredian::conflict::SessionBus);
        match &state {
            ConflictState::Unknown { reason } => {
                assert!(!reason.is_empty(), "the reason must say why: {reason}")
            }
            other => panic!("🔴 with no service served, {kind:?} must be Unknown, never {other:?}"),
        }
        assert!(
            !matches!(state, ConflictState::Inactive),
            "{kind:?}: an absent service is not a clearance"
        );
    }
}

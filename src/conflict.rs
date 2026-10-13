//! RESILIENCE-1's desktop-environment half: a READ-ONLY check for a competing night
//! light on GNOME and KDE.
//!
//! # Why this module exists
//!
//! P-4: a user whose screen never tints must be told *which other tool* owns the
//! surface, not left guessing. Hyprland's half is SEEDED — the compositor's own
//! `blocked` event becomes [`crate::backend::BackendEvent::Conflict`], which
//! `probe::is_conflict` turns into exit 3 naming the holder
//! (`src/adapters/probe.rs`, `src/backend.rs:185`). GNOME and KDE expose no such
//! event to a client, so their half has to be a read: one boolean property per DE,
//! read passively, at probe time. This module owns ONLY those two surfaces — the ones
//! meredian writes nothing to.
//!
//! # The three states, and why UNKNOWN is not INACTIVE
//!
//! [`ConflictState`] answers with three arms, and the third is the load-bearing one:
//! a bus that cannot be reached, a property that is missing, a service that is not
//! running, or a build without the `dbus` feature all produce
//! [`ConflictState::Unknown`]. Collapsing any of them into
//! [`ConflictState::Inactive`] would report "nothing else owns the surface" from a
//! check that never happened — the exact false negative RESILIENCE-1 exists to
//! prevent.
//!
//! # No D-Bus service may ever be started by this read
//!
//! The read is a `Get` call carrying
//! [`zbus::proxy::MethodFlags::NoAutoStart`](https://docs.rs/zbus/5/zbus/proxy/enum.MethodFlags.html).
//! Without that flag the bus would LAUNCH `gnome-settings-daemon`/`kwin_wayland` for a
//! destination that is not running — a side effect a read-only probe must never
//! cause, and one a user would never connect to `meredian probe`. The flag is
//! therefore carried by [`zbus::proxy::Proxy::call_with_flags`]; zbus's generated
//! property accessor has no way to carry it, which is the whole reason this read is
//! spelled as an explicit `Get`.
//!
//! # Why the proxy is built on `org.freedesktop.DBus.Properties`
//!
//! A `Get` call's interface field must name the interface that IMPLEMENTS `Get` —
//! the standard Properties interface. The interface being asked about (e.g.
//! `org.gnome.SettingsDaemon.Color`) travels as the call's FIRST ARGUMENT, exactly as
//! it does for every other Properties client. Sending `Get` with the night-light
//! interface in the header would reach no method at all on a real service.
//!
//! # Cadence
//!
//! Probe-time only. There is no daemon-side polling and no `PropertiesChanged`
//! subscription in v0.1: there is nothing to fight over on a surface meredian cannot
//! write to, and Hyprland — the one write path — stays event-driven. See
//! 07-CONTEXT.md.

use crate::detect::CompositorKind;

// ---------------------------------------------------------------------------
// The vocabulary
// ---------------------------------------------------------------------------

/// The machine token the GNOME conflict carries into the status surface.
pub const GNOME_CONFLICT_TOKEN: &str = "gnome-night-light-active";

/// The machine token the KDE conflict carries into the status surface.
pub const KDE_CONFLICT_TOKEN: &str = "kde-night-light-active";

/// The human name the GNOME conflict reports — the concrete competing tool.
pub const GNOME_CONFLICT_TOOL: &str = "GNOME Night Light";

/// The human name the KDE conflict reports — the concrete competing tool.
pub const KDE_CONFLICT_TOOL: &str = "KDE Night Light";

/// The three-state answer. `Unknown` is NEVER `Inactive`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictState {
    /// A competing tool is ACTIVE on this surface. `tool` is the human name
    /// ("GNOME Night Light"), `token` the machine token ("gnome-night-light-active").
    Active {
        tool: &'static str,
        token: &'static str,
    },
    /// Looked, and nothing else owns the surface.
    Inactive,
    /// Could not look (bus unreachable, property missing, service absent, build
    /// without `dbus`). NEVER collapsed into `Inactive`.
    Unknown { reason: String },
}

impl ConflictState {
    /// Whether a competing tool is ACTIVE. `Unknown` is not a conflict — but it is
    /// also not a clearance, which is why callers must read the reason rather than
    /// treat "not active" as "nothing there".
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// The report note when ACTIVE: names the tool, carries the token, and tells the
    /// user to disable the DE's night light. `None` for Inactive/Unknown — an
    /// unreadable check is not a conflict and must not be reported as one.
    pub fn report_note(&self) -> Option<String> {
        match self {
            Self::Active { tool, token } => Some(format!(
                "{tool} is active on this session, so another tool already owns the colour \
                 surface meredian would tint: disable the desktop environment's night light to \
                 hand the surface back (conflict: {token})"
            )),
            Self::Inactive | Self::Unknown { .. } => None,
        }
    }

    /// The token, when active.
    pub fn token(&self) -> Option<&'static str> {
        match self {
            Self::Active { token, .. } => Some(token),
            Self::Inactive | Self::Unknown { .. } => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The injected seam — the same shape `detect::NameSource` established
// ---------------------------------------------------------------------------

/// One read-only property read. Implemented over a real session bus, and faked in
/// tests — the same shape [`crate::detect::NameSource`] already established, so the
/// three-state decision is testable with no bus, no compositor and no environment.
pub trait PropertyRead {
    /// The boolean `property` of `interface` on `path` at `destination`, or an error
    /// saying why the read could not be made. An error is UNKNOWN — never `false`.
    fn bool_property(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        property: &str,
    ) -> Result<bool, String>;
}

// ---------------------------------------------------------------------------
// The decision, over an injected read. PURE — no bus, no environment.
// ---------------------------------------------------------------------------

/// The decision, over an injected read. PURE — no bus, no environment.
///
/// Rules, one per match arm (each one is a test):
///
/// * `Gnome` reads `NightLightActive` on `org.gnome.SettingsDaemon.Color`; true is
///   [`ConflictState::Active`] naming [`GNOME_CONFLICT_TOOL`], false is `Inactive`,
///   an error is `Unknown`.
/// * `Kde` reads **`running`, NOT `enabled`**, on `org.kde.KWin.NightLight`:
///   `enabled` reports CONFIGURATION (what the user asked for), `running` reports
///   RUNTIME ACTIVITY (what is actually owning the surface right now), and it is the
///   property Plasma 6's own client code reads. 07-CONTEXT.md's Perplexity resolution
///   fixed this. Same three arms.
/// * `Hyprland` is `Inactive` BY CONSTRUCTION and no read is attempted: the Hyprland
///   conflict arrives as [`crate::backend::BackendEvent::Conflict`] through the
///   adapter's `blocked` event, NOT through a D-Bus read. This function owns only the
///   DE surfaces where meredian writes nothing.
/// * `Sway | Wlroots | Unknown` are `Inactive`: there is no night-light service to
///   fight with on a surface meredian cannot write to.
/// * 🔴 07-04 `X11` is `Inactive`, and the reason is worth stating because it is a THIRD
///   state rather than a repeat of the two above. meredian writes nothing on X11 (Q-15
///   declines the gamma path in v0.1), so on the surface itself there is nothing to fight
///   over. The GNOME night-light read applies only when detection says `Gnome`, and a
///   `DISPLAY`-only session that is really GNOME-on-X11 has its KIND decided by the
///   desktop-session signature first — `XDG_CURRENT_DESKTOP=GNOME` reaches
///   [`surface_kind`] as a hint, which wins over every non-Hyprland kind. So this arm is
///   reached only on a session that named no desktop at all, which is precisely the
///   genuinely-unknown case, and "no D-Bus service was asked" is the honest answer for it.
///   ⚠️ Reporting `Unknown` instead would be defensible too — a bus read was never attempted
///   — so the choice made is the one that does not invent an unreadable check: `Inactive`
///   here means "there is no night-light service on a session that named no desktop", not
///   "meredian looked and found nothing".
/// * 🔴 08-02 `Niri` is `Inactive` for the reason `Hyprland` is, and the contrast with `X11`
///   is the whole point of having three arms: niri is a surface meredian WRITES to, and its
///   colour control is the fork's own `ColorMatrix` IPC action, which no D-Bus night-light
///   service mediates. There is nothing on the bus to fight over, so no read is attempted —
///   and a niri session that ALSO advertises the Mutter names (it does — see
///   `src/detect.rs`'s module doc) would otherwise be read as GNOME's night light, which is
///   the name-detection trap this crate has hit twice.
pub fn read_conflict_with(kind: CompositorKind, read: &dyn PropertyRead) -> ConflictState {
    match kind {
        CompositorKind::Gnome => {
            match read.bool_property(
                "org.gnome.SettingsDaemon.Color",
                "/org/gnome/SettingsDaemon/Color",
                "org.gnome.SettingsDaemon.Color",
                "NightLightActive",
            ) {
                Ok(true) => ConflictState::Active {
                    tool: GNOME_CONFLICT_TOOL,
                    token: GNOME_CONFLICT_TOKEN,
                },
                Ok(false) => ConflictState::Inactive,
                Err(reason) => ConflictState::Unknown { reason },
            }
        }
        CompositorKind::Kde => {
            match read.bool_property(
                "org.kde.KWin",
                "/org/kde/KWin/NightLight",
                "org.kde.KWin.NightLight",
                "running",
            ) {
                Ok(true) => ConflictState::Active {
                    tool: KDE_CONFLICT_TOOL,
                    token: KDE_CONFLICT_TOKEN,
                },
                Ok(false) => ConflictState::Inactive,
                Err(reason) => ConflictState::Unknown { reason },
            }
        }
        CompositorKind::Hyprland => ConflictState::Inactive,
        CompositorKind::X11 => ConflictState::Inactive,
        // 08-02: no night-light service mediates the fork's own IPC action, and niri OWNS the
        // Mutter D-Bus names — so a GNOME read here is exactly the name-detection trap.
        CompositorKind::Niri => ConflictState::Inactive,
        CompositorKind::Sway | CompositorKind::Wlroots | CompositorKind::Unknown => {
            ConflictState::Inactive
        }
    }
}

/// The production entry point: the decision over the real session bus.
pub fn read_conflict(kind: CompositorKind) -> ConflictState {
    read_conflict_with(kind, &SessionBus)
}

/// Which DE surface the conflict check should read, given detection's answer.
///
/// 🔴 **WHY THIS EXISTS — A MEASURED FIX, NOT A PREFERENCE.** `detect::detect()`'s probe
/// is the decider, and the `kind`s it can actually RETURN are `Hyprland` (the probe
/// bound the CTM global) or `Unknown` (it looked and found none, or could not look) —
/// `src/detect.rs`'s three-pass match has no other arm. A desktop name from
/// `XDG_CURRENT_DESKTOP` lands in [`crate::detect::Detection::hint`] and NEVER in
/// `kind`, because BACKEND-12 forbids trusting it alone. So on a real GNOME session
/// `detection.kind` is `Unknown`, and passing it straight to [`read_conflict`] would
/// make the GNOME/KDE arms unreachable from `meredian probe` — the plan's own
/// must-have ("on a GNOME session … names the concrete competing tool") could never
/// fire. The hint is the only signal that can name the DE here.
///
/// The rule:
/// * a `Hyprland` KIND is never overridden — the probe bound the CTM global, and the
///   Hyprland conflict arrives through the adapter's `blocked` event, not a bus read;
/// * 🔴 08-02: a `Niri` KIND is never overridden either, and for the SAME kind of reason —
///   it was decided by a roundtrip on the compositor's own socket (D5), not by a desktop
///   name. This matters concretely: this host sets `XDG_CURRENT_DESKTOP=niri` and niri owns
///   the Mutter D-Bus names, so a session that inherited a GNOME desktop name would route
///   the capability report to mutter's sentence while the probe said niri. Two surfaces, one
///   session, one report — the exact defect 07-04 closed for X11, arriving through the hint.
/// * otherwise the HINT wins when it names a compositor (GNOME/KDE on Wayland today, and
///   GNOME/KDE on X11 now that the X11 kind exists) — it is the only signal that can
///   name them;
/// * otherwise the kind stands (`Unknown`, `Sway`, `Wlroots`, `X11` — the last of which
///   has no night-light service of its own and reaches no D-Bus read at all).
///
/// ⚠️ A wrong hint is bounded by the three-state answer: the service it names is
/// absent on a session that is not that DE, so the read comes back `Unknown` — never
/// a fabricated conflict.
pub fn surface_kind(kind: CompositorKind, hint: Option<CompositorKind>) -> CompositorKind {
    match kind {
        CompositorKind::Hyprland => CompositorKind::Hyprland,
        CompositorKind::Niri => CompositorKind::Niri,
        _ => hint.unwrap_or(kind),
    }
}

// ---------------------------------------------------------------------------
// The real read
// ---------------------------------------------------------------------------

/// The interface `Get` lives on. The proxy is built on THIS interface — not on the
/// night-light interface — because a `Get` call's interface field must name the
/// interface that implements `Get`; the interface being asked about travels as the
/// call's first argument. See the module doc.
#[cfg(feature = "dbus")]
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

/// The real session-bus read. A unit struct: the probe process is short-lived, so
/// there is no connection to cache and no state to own.
pub struct SessionBus;

#[cfg(feature = "dbus")]
impl PropertyRead for SessionBus {
    fn bool_property(
        &self,
        dest: &str,
        path: &str,
        iface: &str,
        prop: &str,
    ) -> Result<bool, String> {
        let conn = zbus::blocking::Connection::session()
            .map_err(|e| format!("the session bus is unreachable ({e})"))?;
        // ⚠️ The blocking `Proxy::new` constructor rather than the generic builder: the
        // builder's `T` cannot be inferred at this call site (E0282, measured), and the
        // constructor is the same destination/path/interface triple with nothing to
        // annotate. The load-bearing half — `call_with_flags` below — is unchanged.
        let proxy = zbus::blocking::Proxy::new(
            &conn,
            dest.to_string(),
            path.to_string(),
            PROPERTIES_INTERFACE,
        )
        .map_err(|e| format!("no proxy for {dest} ({e})"))?;
        // 🔴 THE NoAutoStart FLAG IS THE POINT: without it the bus would LAUNCH a
        // service for a destination that is not running, which is a side effect a
        // read-only probe must never cause. `call_with_flags` is the only zbus entry
        // point that can carry it.
        let reply = proxy
            .call_with_flags::<_, _, zbus::zvariant::OwnedValue>(
                "Get",
                zbus::proxy::MethodFlags::NoAutoStart.into(),
                &(iface, prop),
            )
            .map_err(|e| format!("{dest} did not answer a read of {iface}.{prop} ({e})"))?;
        let value = reply.ok_or_else(|| format!("{dest} answered an empty reply for {prop}"))?;
        value
            .downcast_ref::<bool>()
            .map_err(|e| format!("{iface}.{prop} is not a boolean ({e})"))
    }
}

/// The no-`dbus` arm: the same three-state contract, with `Unknown` as the honest
/// answer. This is what keeps `src/conflict.rs` compiling in every BACKEND-11 feature
/// combination — the real read is behind the feature, the DECISION is not.
#[cfg(not(feature = "dbus"))]
impl PropertyRead for SessionBus {
    fn bool_property(&self, _d: &str, _p: &str, _i: &str, _pr: &str) -> Result<bool, String> {
        Err("this build has no D-Bus support (feature `dbus` is off)".into())
    }
}

// ---------------------------------------------------------------------------
// Tests — the file's own fast suite, no bus
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    /// One recorded read: the exact quadruple the production read would have sent.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Call {
        destination: String,
        path: String,
        interface: String,
        property: String,
    }

    /// The injected reader: answers every read with the SAME scripted result and
    /// posts the call to the test's receiver — so the call list needs no interior
    /// mutability in the fake and no bus anywhere.
    struct FakeRead {
        answer: Result<bool, String>,
        calls: std::sync::mpsc::Sender<Call>,
    }

    impl FakeRead {
        fn scripted(answer: Result<bool, String>) -> (Self, Receiver<Call>) {
            let (tx, rx) = channel();
            (Self { answer, calls: tx }, rx)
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
            let _ = self.calls.send(Call {
                destination: destination.to_string(),
                path: path.to_string(),
                interface: interface.to_string(),
                property: property.to_string(),
            });
            self.answer.clone()
        }
    }

    /// Every call the fake recorded, in order.
    fn calls(rx: &Receiver<Call>) -> Vec<Call> {
        rx.try_iter().collect()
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

    // ── GNOME ───────────────────────────────────────────────────────────────────

    #[test]
    fn gnome_true_is_active_and_names_the_tool_and_the_token() {
        let (fake, rx) = FakeRead::scripted(Ok(true));
        let state = read_conflict_with(CompositorKind::Gnome, &fake);

        assert_eq!(
            state,
            ConflictState::Active {
                tool: GNOME_CONFLICT_TOOL,
                token: GNOME_CONFLICT_TOKEN
            }
        );
        assert!(state.is_active());
        assert_eq!(state.token(), Some(GNOME_CONFLICT_TOKEN));

        let note = state
            .report_note()
            .expect("an active conflict must be reported");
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

        assert_eq!(calls(&rx), vec![gnome_call()]);
    }

    #[test]
    fn gnome_false_is_inactive_and_silent() {
        let (fake, _rx) = FakeRead::scripted(Ok(false));
        let state = read_conflict_with(CompositorKind::Gnome, &fake);

        assert_eq!(state, ConflictState::Inactive);
        assert!(!state.is_active());
        assert_eq!(state.report_note(), None, "no conflict means no note");
        assert_eq!(state.token(), None);
    }

    #[test]
    fn gnome_error_is_unknown_never_inactive() {
        let (fake, _rx) = FakeRead::scripted(Err("the session bus is unreachable (no bus)".into()));
        let state = read_conflict_with(CompositorKind::Gnome, &fake);

        match &state {
            ConflictState::Unknown { reason } => {
                assert!(
                    reason.contains("unreachable"),
                    "the reason must be carried: {reason}"
                )
            }
            other => panic!("an error must be Unknown, never {other:?}"),
        }
        assert!(
            !matches!(state, ConflictState::Inactive),
            "Unknown is NOT Inactive: a check that could not run is not a clearance"
        );
        assert!(!state.is_active());
        assert_eq!(
            state.report_note(),
            None,
            "an unreadable check is not a conflict and must not be reported as one"
        );
    }

    // ── KDE ─────────────────────────────────────────────────────────────────────

    #[test]
    fn kde_reads_running_not_enabled() {
        let (fake, rx) = FakeRead::scripted(Ok(true));
        let state = read_conflict_with(CompositorKind::Kde, &fake);

        assert_eq!(
            state,
            ConflictState::Active {
                tool: KDE_CONFLICT_TOOL,
                token: KDE_CONFLICT_TOKEN
            }
        );
        let recorded = calls(&rx);
        assert_eq!(
            recorded,
            vec![kde_call("running")],
            "KDE's ACTIVE state is `running`, on the /org/kde/KWin/NightLight object"
        );
        assert!(
            recorded.iter().all(|c| c.property != "enabled"),
            "`enabled` reports CONFIGURATION, `running` reports RUNTIME ACTIVITY — \
             07-CONTEXT.md fixed `running`"
        );
    }

    #[test]
    fn kde_false_is_inactive_and_kde_error_is_unknown() {
        let (fake, _rx) = FakeRead::scripted(Ok(false));
        assert_eq!(
            read_conflict_with(CompositorKind::Kde, &fake),
            ConflictState::Inactive
        );

        let (fake, _rx) = FakeRead::scripted(Err("org.kde.KWin is not running".into()));
        let state = read_conflict_with(CompositorKind::Kde, &fake);
        assert!(!matches!(state, ConflictState::Inactive));
        assert!(!state.is_active());
        assert_eq!(state.report_note(), None);
    }

    // ── The surfaces this function must NOT read ────────────────────────────────

    #[test]
    fn hyprland_is_inactive_and_never_reads_the_bus() {
        // `Ok(true)` on purpose: if this arm ever made a read, the answer would look
        // like a conflict — so a green test cannot be a read that happened to fail.
        let (fake, rx) = FakeRead::scripted(Ok(true));
        let state = read_conflict_with(CompositorKind::Hyprland, &fake);

        assert_eq!(
            state,
            ConflictState::Inactive,
            "Hyprland's conflict arrives as BackendEvent::Conflict through the adapter, \
             never through a D-Bus read"
        );
        assert_eq!(
            calls(&rx).len(),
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
            let (fake, rx) = FakeRead::scripted(Ok(true));
            assert_eq!(
                read_conflict_with(kind, &fake),
                ConflictState::Inactive,
                "{kind:?}"
            );
            assert_eq!(calls(&rx).len(), 0, "{kind:?} must not read any bus");
        }
    }

    /// 🔴 07-04: X11 joins the "no night-light service of its own" group, and the assertion that
    /// matters is the CALL COUNT rather than the answer — `Ok(true)` is scripted, so if this arm
    /// ever made a read the answer would come back `Active` and the test would go red for the right
    /// reason.
    ///
    /// ⚠️ The companion property is in `surface_kind`: a GNOME-on-X11 session reaches the GNOME arm
    /// because the desktop-name hint wins over this kind, and this arm is the genuinely-unknown
    /// case. Asserting both halves separately is deliberate — either alone would pass on a
    /// `surface_kind` that ignored the hint entirely.
    #[test]
    fn x11_is_inactive_and_never_reads_the_bus() {
        let (fake, rx) = FakeRead::scripted(Ok(true));
        let state = read_conflict_with(CompositorKind::X11, &fake);

        assert_eq!(
            state,
            ConflictState::Inactive,
            "meredian writes nothing on X11 (Q-15), so there is no surface here to fight over"
        );
        assert_eq!(
            calls(&rx).len(),
            0,
            "the X11 arm must not touch the bus at all"
        );
        assert!(
            state.report_note().is_none(),
            "and an inactive surface has nothing to report"
        );

        // The half that makes this arm honest: a GNOME session on X11 is still GNOME, because the
        // hint is the only signal that can name the DE — and `detect()`'s kind is X11 there.
        assert_eq!(
            surface_kind(CompositorKind::X11, Some(CompositorKind::Gnome)),
            CompositorKind::Gnome,
            "a desktop-name hint must win over X11, or GNOME-on-X11 loses its night-light read"
        );
    }

    // ── The surface-kind derivation (the measured fix for CLI reachability) ─────

    #[test]
    fn surface_kind_prefers_the_hint_but_never_overrides_hyprland() {
        use CompositorKind::{Gnome, Hyprland, Kde, Sway, Unknown};

        assert_eq!(
            surface_kind(Unknown, Some(Gnome)),
            Gnome,
            "a GNOME session's kind is Unknown"
        );
        assert_eq!(
            surface_kind(Unknown, Some(Kde)),
            Kde,
            "a KDE session's kind is Unknown"
        );
        assert_eq!(
            surface_kind(Unknown, None),
            Unknown,
            "no hint and no probe answer: Unknown"
        );
        assert_eq!(surface_kind(Unknown, Some(Sway)), Sway);
        assert_eq!(
            surface_kind(Hyprland, Some(Gnome)),
            Hyprland,
            "the probe BOUND the CTM global — the DE reads must not run on a Hyprland session"
        );
        assert_eq!(surface_kind(Hyprland, None), Hyprland);
    }
}

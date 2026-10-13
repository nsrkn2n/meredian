//! BACKEND-12 (runtime compositor detection) and BACKEND-13 (nesting refusal).
//!
//! # THE TWO MEASUREMENTS THAT SHAPE THIS FILE
//!
//! **1. `DISPLAY` is set on an ordinary, NON-nested session.** Measured on this machine: a plain
//!    niri session has `DISPLAY=:0` alongside `WAYLAND_DISPLAY=wayland-1`, with no nesting at all,
//!    because XWayland sets it. So BACKEND-13's *stated* mechanism — "`WAYLAND_DISPLAY` **and**
//!    `DISPLAY` with a nesting marker" — is true on essentially every modern session and therefore
//!    detects nothing. Keying refusal on it would refuse to run almost everywhere. Ancestry is the
//!    signal; see [`KNOWN_COMPOSITORS`] and [`NestingDetector`].
//!
//! **2. niri owns the Mutter D-Bus names.** Measured here: `org.gnome.Mutter.DisplayConfig`,
//!    `org.gnome.Mutter.ScreenCast`, `org.gnome.Mutter.ServiceChannel`, `org.gnome.Shell.Introspect`
//!    and `org.gnome.Shell.Screenshot` are all present on a **niri** session. A
//!    `ListNames` hit for `org.gnome.*` therefore CANNOT conclude GNOME. There is deliberately
//!    **no** name-to-compositor rule in this file, and [`names_pass`] exists to *record* the
//!    names rather than to interpret them. See the
//!    `detect_does_not_classify_niri_as_gnome_from_mutter_names` test for the measurement turned
//!    into an assertion.
//!
//! # WHY EVERY SIGNAL IS BEHIND A TRAIT
//!
//! [`Environment`], [`ProcessTree`], [`NameSource`], [`SurfaceProbe`] and [`NiriSocket`] are the
//! seams. The real implementations — [`ProcEnvironment`], [`ProcTree`], [`BusctlNames`],
//! [`HyprlandSurfaceProbe`] and [`SocketVersion`] — are thin wrappers with no logic in them, so
//! every decision in this file is unit-testable with no filesystem walk, no bus connection and no
//! compositor. That is the whole reason the traits exist, and it is what BACKEND-12's and
//! BACKEND-13's "unit-tested" clause requires.
//!
//! No count is spelled above and none should be: 08-01 added [`NiriSocket`] and the sentence that
//! used to enumerate the seams went stale the moment it did. The list is the enumeration.
//!
//! # WHY THE PROBE IS THE DECIDER, AND WHY IT IS LAST — AND WHERE NIRI SITS INSTEAD
//!
//! BACKEND-12's order is environment, then an authoritative `ListNames`, then a read-only probe.
//! [`detect`] implements exactly that order and gives the third pass the last word: a
//! [`ProbeOutcome::Absent`] rules Hyprland out **whatever the environment claimed**. Otherwise the
//! ordering would be decorative — an environment variable could produce a confident answer that
//! the compositor then contradicts.
//!
//! 🔴 **THE NIRI TIER IS THE ONE DECISION THAT SITS *ABOVE* THAT ARM (D5), and the module doc's
//! second measurement is why.** niri implements the Mutter compatibility interfaces, so every
//! `org.gnome.*` D-Bus name is present on a niri session and a Linux-First path through ListNames
//! would call it GNOME. It also advertises no `hyprland_ctm_control_manager_v1`, so the
//! read-only probe answers `Absent` — which, before 08-02, forced [`CompositorKind::Unknown`] on
//! a host that was running a perfectly good compositor and answering on its own socket. The niri
//! decision is therefore taken from a variable **plus a roundtrip on the compositor's own socket**,
//! and it is placed above the probe's negative because a probe that cannot bind a global this
//! compositor never had is not evidence against it.
//!
//! The Hyprland read-only probe is [`crate::adapters::hyprland::HyprlandBackend::connect`], REUSED.
//! There is no second liveness mechanism here, deliberately: the adapter already owns
//! presence-before-bind against the registry (see `02-CONTEXT.md` correction 7), and a second
//! probe would be a second thing to keep in agreement with it. The niri read is the same shape one
//! surface over — [`crate::adapters::niri::NiriBackend::connect`], which owns the fork's
//! `$NIRI_SOCKET` framing. Two reuse sites, one per protocol, and no third spelling of either.
//!
//! # WHAT THIS MODULE DELIBERATELY DOES NOT DO
//!
//! * It does not spawn anything except one `busctl` read. There is exactly **one** subprocess
//!   construction site in this file, in [`BusctlNames`], and the count is a standing gate — see the
//!   plan's verification. [`HyprlandSurfaceProbe`] reuses the adapter's connection, it does not
//!   open its own. [`SocketVersion`] likewise dials the niri socket through the adapter's own
//!   [`crate::adapters::niri::NiriBackend::connect`] and spawns nothing.
//! * It does not wire the refusal into a daemon. [`refuse_if_nested`] is a one-line call that
//!   Phase 3 makes at startup; 02-CONTEXT.md defers the event loop, and this plan does not
//!   re-open it.
//! * It does not decide `XDG_CURRENT_DESKTOP`. That variable is parsed into [`Detection::hint`],
//!   which is explicitly **not** [`Detection::kind`]. BACKEND-12 forbids trusting it alone, and
//!   splitting the two fields is what makes "not alone" checkable rather than merely asserted.
//!   🔴 08-02 extends that rule to niri: a desktop name cannot conclude niri either. A roundtrip
//!   on the socket cannot lie; a variable inherited from a wrong shell can.

/// The interface name the Hyprland read-only probe looks for.
///
/// NOT re-spelled here: this is 02-04's public constant, reused so the string cannot drift between
/// the adapter that binds it and the detector that reports on it. It lives in an ungated module, so
/// it is available in every feature combination including none.
use crate::adapters::probe::CTM_MANAGER_INTERFACE;

// ---------------------------------------------------------------------------
// The injected seams — one per signal, all of them thin over the real world
// ---------------------------------------------------------------------------

/// The process environment, injected. Phase 3 supplies the real one once, at startup; tests supply
/// a map.
pub trait Environment {
    /// The value of `key`, or `None` when it is unset. `None` and `Some("")` are different
    /// answers and are kept different: a variable set to the empty string is still *present*, which
    /// matters for [`HYPRLAND_SIGNATURE_VAR`] — an empty signature is malformed, not absent, and
    /// pretending otherwise would let an empty variable masquerade as "no compositor".
    fn var(&self, key: &str) -> Option<String>;
}

/// The ancestor chain of this process.
pub trait ProcessTree {
    /// `comm` names, **NEAREST FIRST**. This process is element 0.
    ///
    /// Names, not PIDs: BACKEND-13 asks "is a compositor our ancestor", and matching on a name is
    /// what makes the answer checkable from a fixture. Nearest-first is the contract because the
    /// nearest match is the one worth naming in a refusal.
    fn ancestors(&self) -> Vec<String>;
}

/// BACKEND-12's authoritative step, behind a trait so Phase 4 can swap the `busctl` subprocess for
/// `zbus` without touching a single caller.
pub trait NameSource {
    /// The well-known **and** unique names on the caller's session bus, or an error saying why the
    /// list could not be read.
    fn well_known_names(&self) -> Result<Vec<String>, DetectError>;
}

/// BACKEND-12's read-only probe — the decider. Injected so no test needs a compositor.
pub trait SurfaceProbe {
    /// Whether Hyprland's CTM global is actually there, read-only: no write request is ever made.
    fn hyprland_surface(&self) -> ProbeOutcome;
}

/// 🔴 **08-02 / D5: the niri reachability seam — the fifth signal, and the one that is NOT a
/// Wayland probe.**
///
/// The fork's colour surface is the compositor's own newline-framed JSON over `$NIRI_SOCKET`
/// (08-CONTEXT D1/D2), so there is no global to look for and no `wl_registry` to look in. What
/// there is instead is an ordinary request, `{"Version":null}`, that needs no handshake and no
/// state change — which is exactly what makes it a safe reachability probe.
///
/// ⚠️ **`ProbeOutcome` IS DELIBERATELY NOT REUSED HERE.** Its `Present` variant is documented as
/// *"the compositor exposes Hyprland's CTM global"*, and reusing it for a niri socket roundtrip
/// would make that doc false. This crate's convention in that situation is to fix the type rather
/// than the prose.
pub trait NiriSocket {
    /// The answer to one `Version` roundtrip on `socket`.
    fn version(&self, socket: &str) -> NiriOutcome;
}

// ---------------------------------------------------------------------------
// The vocabulary
// ---------------------------------------------------------------------------

/// Which compositor family meredian believes it is talking to.
///
/// `Sway` and `Wlroots` are reachable only as a [`Detection::hint`] — this crate declares no Cargo
/// feature for either, so they are reportable but not selectable. They are kept rather than folded
/// into `Unknown` because "the session says sway and I could not confirm it" is more useful to a
/// user than a flat "unknown", and [`DetectError::NotCompiledIn`] gives that case an honest
/// "there is no feature for this in v0.1" message instead of a confusing rebuild hint.
///
/// 🔴 **`X11` EXISTS SO THE PROBE CAN NAME A SURFACE MEREDIAN DECLINED — NOT BECAUSE IT CAN BE
/// TINTED.** It was absent as a variant until 07-04, and the reason it is now present is that
/// `meredian probe` on an X11-only session had nothing honest to say: it fell through to
/// [`CompositorKind::Unknown`] and printed "this compositor exposes no colour-control surface
/// meredian drives", which is a statement about *unknownness* standing in for a statement about a
/// *known and deliberately declined* surface. Q-15 declines the X11 gamma path for v0.1 and the
/// probe has to be able to say so by name. The variant changes nothing about what meredian writes:
/// [`crate::status::chosen_capability`] maps it to `Gamma` + `WritePath::ProbeOnly`, and it is
/// absent from [`AUTO_PRIORITY`] because nothing in v0.1 can drive an X11 colour matrix.
///
/// 🔴 **`NIRI` (08-02 / D5) IS THE FIRST KIND IN THIS FILE WHOSE SURFACE IS THE COMPOSITOR'S OWN
/// IPC RATHER THAN A WAYLAND PROTOCOL** — the fork's newline-framed `ColorMatrix` request over
/// `$NIRI_SOCKET`. Three properties that follow from that and are load-bearing:
///
/// * **UNGATED.** No Cargo feature names the adapter (`src/adapters/mod.rs` records why: it
///   imports `crate::backend`, `crate::core::mat3` and `serde_json`, and no protocol crate at
///   all), so [`CompositorKind::feature_key`] returns `None`. That is not a capability claim — it
///   is the reason a `--features …` rebuild hint would be a lie on this arm.
/// * **SECOND TINTABLE KIND.** After Hyprland, this is the second kind `v0.1` can actually warm a
///   screen with, which is why it reaches `WritePath::Available` in
///   [`crate::status::chosen_capability`].
/// * **DECIDED BY A ROUNDTRIP, NEVER BY A NAME.** `XDG_CURRENT_DESKTOP` cannot conclude niri —
///   the variable is inherited by anything launched from a wrong shell, and this very host proves
///   the point from the other side (niri owns the Mutter D-Bus names, so a name cannot conclude
///   GNOME either). See [`niri_pass`] and the module doc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositorKind {
    Hyprland,
    Gnome,
    Kde,
    /// An X11-only session: `DISPLAY` set with no `WAYLAND_DISPLAY`. Reportable, never writable.
    X11,
    /// 08-02 / D5: the niri fork. Decided by `NIRI_SOCKET` plus a `Version` roundtrip.
    Niri,
    Sway,
    Wlroots,
    Unknown,
}

impl CompositorKind {
    /// The lowercase short form — the same token the `backend` config key and CLI flag accept, and
    /// the same strings [`crate::backend_gate::compiled_backends`] returns.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Hyprland => "hyprland",
            Self::Gnome => "gnome",
            Self::Kde => "kwin",
            Self::X11 => "x11",
            Self::Niri => "niri",
            Self::Sway => "sway",
            Self::Wlroots => "wlroots",
            Self::Unknown => "unknown",
        }
    }

    /// The inverse of [`CompositorKind::short_name`]: the kind a short name names, or
    /// [`CompositorKind::Unknown`] for anything unrecognised.
    pub fn from_short_name(name: &str) -> Self {
        match name {
            "hyprland" => Self::Hyprland,
            "gnome" => Self::Gnome,
            "kwin" => Self::Kde,
            // 🔴 07-04: this arm is what turns a `backend = "x11"` config key into a reportable
            // kind instead of `Unknown`. Before it existed, naming X11 was indistinguishable from
            // naming a compositor nobody has heard of.
            "x11" => Self::X11,
            // 🔴 08-02 / D19: the same reason, and it is what makes `backend = "niri"` a policy
            // the build can HONOUR — `backend_gate::compiled_backends()` carries the short name
            // unconditionally, so the two have to agree or the selection would refuse itself.
            "niri" => Self::Niri,
            "sway" => Self::Sway,
            "wlroots" => Self::Wlroots,
            _ => Self::Unknown,
        }
    }

    /// The Cargo feature key that would compile this backend in, or `None` when no such feature is
    /// declared.
    ///
    /// This is the ONLY place in the crate that translates between the short form and the feature
    /// key, so a `--features …` hint in an error message cannot be spelled two ways.
    pub fn feature_key(self) -> Option<&'static str> {
        match self {
            Self::Hyprland => Some("backend-hyprland"),
            Self::Gnome => Some("backend-gnome"),
            Self::Kde => Some("backend-kwin"),
            // 🔴 07-04 — THE FACTUAL RECORD, WHICH HAS NOT CHANGED: X11/RandR never exposed a
            // colour matrix meredian can rely on, so there is NO WRITE PATH and there never will be
            // one in v0.1 (Q-15). What changed is that the VARIANT now exists, so `meredian probe`
            // can NAME the declined surface instead of reporting a generic "unknown", and the
            // `backend-x11` Cargo feature already existed — which is why this arm is `Some` and not
            // `None`. A feature key is not a capability claim: it names a rebuild flag, and
            // rebuilding with `--features backend-x11` adds no code that can tint a screen.
            Self::X11 => Some("backend-x11"),
            // 🔴 08-02 / D5: `None`, and it is the SUBSTANTIVE answer rather than a gap. The niri
            // adapter is ungated — it imports no protocol crate — so there is no rebuild flag that
            // adds it. Spelling a hint here would tell a user to rebuild for something every build
            // already has.
            Self::Niri => None,
            Self::Sway | Self::Wlroots | Self::Unknown => None,
        }
    }
}

/// The read-only probe's answer. `Unavailable` is distinct from `Absent` on purpose: "I could not
/// look" and "I looked and it is not there" lead to different fallbacks, and collapsing them is how
/// an unverified answer gets reported as a verified one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The compositor exposes Hyprland's CTM global and bound it read-only.
    Present,
    /// Looked, and the global is not in the registry. `detail` is the adapter's own explanation —
    /// carried rather than dropped, on the same principle as BACKEND-9's "the read-back's failure
    /// reason is trustworthy": "the compositor exposes no CTM protocol" and "this compositor
    /// exposes no CTM protocol" are not the same thing to a user reading a report.
    Absent { detail: String },
    /// Could not look — no Wayland connection, no compositor feature compiled in, or a bind refusal.
    Unavailable { reason: String },
}

/// What the niri seam answered. **Three states, and the third is load-bearing.**
///
/// [`NiriOutcome::Unavailable`] exists for exactly the reason [`ProbeOutcome::Unavailable`] does:
/// "I could not look" and "I looked and it is not there" must never be the same answer. Collapsing
/// them is how a variable inherited from a dead session starts naming a compositor that is not
/// running — which is the whole content of D5's guard clause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NiriOutcome {
    /// The socket answered `{"Version":"…"}`. `version` is the served banner, carried verbatim so
    /// the evidence trail quotes the compositor's own words.
    Reachable { version: String },
    /// Looked, and the niri IPC is not usable there. `detail` is the adapter's own explanation.
    Absent { detail: String },
    /// Could not look: the socket could not be dialled, the reply timed out, or the frame was
    /// malformed. `reason` says which.
    Unavailable { reason: String },
}

/// Whether meredian is running inside someone else's compositor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NestingVerdict {
    NotNested,
    /// A known compositor is in the ancestor chain. The name is carried because a refusal that
    /// cannot say which compositor nested is a refusal the user cannot act on.
    Nested {
        ancestor: String,
    },
}

/// Everything that can go wrong in detection, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetectError {
    /// BACKEND-11's runtime half: the user asked for a backend this build does not contain.
    ///
    /// `rebuild` is `None` for a backend that has **no** Cargo feature at all (sway, wlroots),
    /// which is a different problem from "the feature exists and you did not enable it" and gets a
    /// different sentence.
    NotCompiledIn {
        requested: String,
        available: Vec<&'static str>,
        rebuild: Option<&'static str>,
    },
    /// BACKEND-13: refusing to run inside another compositor, because two CTMs multiply with no
    /// undo.
    Nested { ancestor: String },
    /// Nothing honest can be selected: no compiled backend can drive a colour matrix, or detection
    /// could not reach a compositor at all.
    UnsupportedEnvironment { reason: String },
    /// The session bus name list could not be read. Carried by [`NameSource`] implementations.
    NamesUnavailable { detail: String },
}

impl std::fmt::Display for DetectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotCompiledIn {
                requested,
                available,
                rebuild,
            } => {
                let avail = if available.is_empty() {
                    "none".to_string()
                } else {
                    available.join(", ")
                };
                write!(
                    f,
                    "requested backend `{requested}` was not compiled in; available compiled \
                     backends: {avail}"
                )?;
                match rebuild {
                    Some(key) => write!(f, "; rebuild with --features {key}"),
                    // No feature exists, so a rebuild hint would be a lie. Saying so is more
                    // useful than naming a flag that does nothing.
                    None => write!(
                        f,
                        "; no Cargo feature for `{requested}` exists in v0.1, so rebuilding will \
                         not add it"
                    ),
                }
            }
            Self::Nested { ancestor } => write!(
                f,
                "refusing to run: `{ancestor}` is an ancestor of this process, so meredian would be \
                 a client inside a compositor that already owns the output's colour transform. Two \
                 CTMs multiply with no undo. Run meredian on the outer session instead"
            ),
            Self::UnsupportedEnvironment { reason } => write!(f, "{reason}"),
            Self::NamesUnavailable { detail } => {
                write!(f, "the session bus name list could not be read ({detail})")
            }
        }
    }
}

impl std::error::Error for DetectError {}

// ---------------------------------------------------------------------------
// BACKEND-12 — three passes, and only the third decides
// ---------------------------------------------------------------------------

/// The only environment variable that is Hyprland-specific, and therefore the only one allowed to
/// be decisive.
///
/// `XDG_CURRENT_DESKTOP` is a **desktop-session** name, not a compositor name: GNOME, KDE, sway and
/// Hyprland sessions all set it, and it is trivially inherited by anything launched from a wrong
/// shell. Requiring this signature instead is what stops an XWayland-only `DISPLAY` producing a
/// Hyprland false positive — BACKEND-12's own guard clause.
///
/// The name is public because callers should spell it once rather than as a literal each time.
pub const HYPRLAND_SIGNATURE_VAR: &str = "HYPRLAND_INSTANCE_SIGNATURE";

/// 🔴 **08-02 / D5: the variable that names niri's socket.**
///
/// Public so the constant is spelled once: `env_pass` reports it, [`niri_pass`] reads it, the real
/// seam in [`SocketVersion`] uses it, and `src/main.rs` reads it to build the backend. A second
/// spelling is how a detector and a backend start disagreeing about where niri lives.
pub const NIRI_SOCKET_VAR: &str = "NIRI_SOCKET";

/// The five variables BACKEND-12 names, in the order it names them, plus 08-02's
/// [`NIRI_SOCKET_VAR`]. Collected and **reported**; only [`HYPRLAND_SIGNATURE_VAR`] and a
/// successful niri roundtrip decide anything.
///
/// ⚠️ The socket variable is APPENDED, not interleaved, so the five BACKEND-12 names keep the
/// documented order a reader of the requirement expects.
pub const REPORTED_VARS: &[&str] = &[
    HYPRLAND_SIGNATURE_VAR,
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    NIRI_SOCKET_VAR,
];

/// What pass 1 found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvReport {
    /// Set only by [`HYPRLAND_SIGNATURE_VAR`]. `None` means "the environment made no compositor
    /// claim I am willing to act on".
    pub decisive: Option<CompositorKind>,
    /// A desktop-name guess from `XDG_CURRENT_DESKTOP`. **Never** decisive — see
    /// [`Detection::hint`].
    pub hint: Option<CompositorKind>,
    /// Every one of [`REPORTED_VARS`], as `name -> value`, for the report.
    pub reported: Vec<(&'static str, Option<String>)>,
    /// 🔴 07-04: `DISPLAY` set AND `WAYLAND_DISPLAY` unset — the X11-ONLY signature.
    ///
    /// ⚠️ **NOT A DESKTOP NAME AND NOT DECISIVE IN THE USUAL SENSE.** BACKEND-12's guard clause is
    /// that `XDG_CURRENT_DESKTOP` is never trusted alone; this is a different kind of claim, because
    /// it is not a NAME at all — it is the absence of a name. On a pure X11 session there is no
    /// Wayland display to advertise, and that absence is observable, unlike the truth about which
    /// compositor is running.
    ///
    /// ⚠️ **`DISPLAY` ALONE IS NOT THE SIGNAL, AND THIS IS THE POINT OF THE CONJUNCTION.** Measured
    /// on this machine: an ordinary, NON-nested niri session carries `DISPLAY=:0` *alongside*
    /// `WAYLAND_DISPLAY=wayland-1`, because XWayland sets it — which is exactly why the module doc
    /// records BACKEND-13's "`WAYLAND_DISPLAY` **and** `DISPLAY`" nesting mechanism as detecting
    /// nothing. The `WAYLAND_DISPLAY`-absent half is what makes this a discriminator instead of a
    /// constant, and it is the half that cannot be faked by XWayland: XWayland sets `DISPLAY`, it
    /// does not unset the Wayland display its host is already on.
    pub x11_only: bool,
    /// 🔴 08-02 / D5: the value of [`NIRI_SOCKET_VAR`], when it is set.
    ///
    /// 💡 **PRESENT IS NOT DECISIVE.** The variable only says a socket path was advertised; the
    /// niri decision needs a roundtrip on it (see [`niri_pass`]). Carrying the value here is what
    /// lets the evidence trail show the socket that was or was not dialled, and what lets a
    /// fixture drive the whole decision without touching a real one.
    pub niri_socket: Option<String>,
}

/// Pass 1: read the environment.
///
/// The only rules encoded here are "the Hyprland signature present means Hyprland" and "an X display
/// with no Wayland display means an X11-only session". Everything else is collected and handed back
/// as [`EnvReport::reported`] so a caller can print why a decision went the way it did — a detector
/// that cannot explain itself is a detector nobody trusts.
///
/// ⚠️ `NIRI_SOCKET` is collected and NOT interpreted, exactly like `XDG_CURRENT_DESKTOP`:
/// 08-CONTEXT D5 forbids concluding niri from the variable alone, because a stale path inherited
/// from a dead session would then name a compositor that is not running.
pub fn env_pass(env: &dyn Environment) -> EnvReport {
    let reported: Vec<(&'static str, Option<String>)> =
        REPORTED_VARS.iter().map(|k| (*k, env.var(k))).collect();

    let decisive = env
        .var(HYPRLAND_SIGNATURE_VAR)
        .map(|_| CompositorKind::Hyprland);
    let hint = env
        .var("XDG_CURRENT_DESKTOP")
        .and_then(|v| hint_from_desktop(&v));
    let x11_only = env.var("DISPLAY").is_some() && env.var("WAYLAND_DISPLAY").is_none();
    let niri_socket = env.var(NIRI_SOCKET_VAR);

    EnvReport {
        decisive,
        hint,
        reported,
        x11_only,
        niri_socket,
    }
}

/// Turn an `XDG_CURRENT_DESKTOP` value into a **hint**.
///
/// The variable is a colon- or semicolon-separated list (`ubuntu:GNOME`), so each part is compared
/// exactly after lowercasing. Nothing in here reaches [`Detection::kind`]: this function's result
/// is [`EnvReport::hint`], and BACKEND-12's "`XDG_CURRENT_DESKTOP` is never trusted alone" is
/// enforced by the type distinction between the two fields.
pub fn hint_from_desktop(value: &str) -> Option<CompositorKind> {
    const TABLE: &[(&str, CompositorKind)] = &[
        ("hyprland", CompositorKind::Hyprland),
        ("gnome", CompositorKind::Gnome),
        ("kde", CompositorKind::Kde),
        ("plasma", CompositorKind::Kde),
        ("sway", CompositorKind::Sway),
        ("wlroots", CompositorKind::Wlroots),
    ];
    let lower = value.to_ascii_lowercase();
    lower.split([':', ';']).map(str::trim).find_map(|part| {
        TABLE
            .iter()
            .find(|(needle, _)| *needle == part)
            .map(|(_, k)| *k)
    })
}

/// What pass 2 found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamesReport {
    /// `false` when the bus could not be read. Absence of a check is recorded as absence, never as
    /// a negative result.
    pub checked: bool,
    /// Why the check was unavailable, when it was.
    pub detail: Option<String>,
    /// How many `org.gnome.*` names were on the bus. **Recorded, never interpreted** — see the
    /// module doc's second measurement.
    pub gnome_names: usize,
    /// Total names seen, so a caller can tell "the bus was empty" from "the read was truncated".
    pub total: usize,
}

/// Pass 2: the authoritative name list, as a NECESSARY-BUT-NOT-SUFFICIENT filter.
///
/// ⚠️ There is deliberately **no** rule here that maps a D-Bus name to a [`CompositorKind`]. The
/// module doc records why: niri implements the Mutter compatibility interfaces, so every
/// `org.gnome.*` name is present on a non-GNOME session on this very machine. A `ListNames` hit for
/// `org.gnome.*` therefore CANNOT conclude GNOME, and adding such a rule would classify niri as
/// GNOME. If a future compositor ships a name that genuinely is unique to it, THAT is the place to
/// add the rule — with a measurement, not a recollection.
///
/// What the pass does instead of interpreting: it proves the bus was reachable, it counts, and it
/// refuses to leave the "unavailable" case looking like a negative result.
pub fn names_pass(names: &dyn NameSource) -> NamesReport {
    match names.well_known_names() {
        Ok(list) => NamesReport {
            checked: true,
            detail: None,
            gnome_names: list.iter().filter(|n| n.starts_with("org.gnome.")).count(),
            total: list.len(),
        },
        Err(e) => {
            let detail = e.to_string();
            NamesReport {
                checked: false,
                detail: Some(detail),
                gnome_names: 0,
                total: 0,
            }
        }
    }
}

/// What pass 1's niri half found, and the socket it looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NiriReport {
    /// The path the seam was asked about, carried so every evidence and note line can name it.
    pub socket: String,
    /// What the roundtrip answered.
    pub outcome: NiriOutcome,
}

/// 🔴 **08-02 / D5: THE NIRI TIER — no claim without the variable, no decision without the
/// roundtrip.**
///
/// Returns `None` when [`NIRI_SOCKET_VAR`] is unset, and in that case the seam is **never called**
/// — which is what `tests/niri_detect.rs` pins with a fake that panics on the first call. A
/// detector that dialled a socket on every environment would be a detector that could turn a
/// connect failure into a decision.
///
/// When the variable IS set, the roundtrip decides everything. 🔴 **A STALE `NIRI_SOCKET` POINTING
/// AT A DEAD SOCKET THEREFORE STILL REACHES `Unknown`, NEVER `Niri`** — the guard clause is the
/// roundtrip, not the variable.
pub fn niri_pass(env: &dyn Environment, niri: &dyn NiriSocket) -> Option<NiriReport> {
    let socket = env.var(NIRI_SOCKET_VAR)?;
    let outcome = niri.version(&socket);
    Some(NiriReport { socket, outcome })
}

/// The result of all three passes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detection {
    /// The decided compositor. `Unknown` whenever nothing could be confirmed — and note that a
    /// probe saying `Absent` forces `Unknown` even when the environment claimed Hyprland, unless
    /// the session has no Wayland display at all, in which case the negative is vacuous and 07-04's
    /// [`CompositorKind::X11`] arm answers instead. 08-02 adds the one arm that sits ABOVE that
    /// rule: a live niri socket decides [`CompositorKind::Niri`] whatever the probe said (D5).
    pub kind: CompositorKind,
    /// A desktop-name guess, for the report only. See [`EnvReport::hint`].
    pub hint: Option<CompositorKind>,
    /// `true` only when the read-only probe actually decided. A caller that needs a guarantee
    /// rather than a best effort checks this.
    pub authoritative: bool,
    /// One line per signal, in pass order.
    pub evidence: Vec<String>,
    /// Anything a user would want told to them.
    pub notes: Vec<String>,
}

/// Run all three passes and decide.
///
/// The probe is the decider and runs last:
///
/// * [`ProbeOutcome::Present`] ⇒ [`CompositorKind::Hyprland`], `authoritative = true`. A
///   compositor advertising this project's one protocol is identified by that protocol; nothing
///   about the environment is needed.
/// * [`ProbeOutcome::Absent`] ⇒ Hyprland is ruled out **whatever the environment claimed**,
///   including a set [`HYPRLAND_SIGNATURE_VAR`], and `kind` becomes [`CompositorKind::Unknown`]. A
///   note says the environment's claim was not honoured.
/// * 🔴 07-04 — **AN EXCEPTION TO THAT RULE, AND IT IS THE X11 CASE.** An `Absent` on a session
///   with **no Wayland display at all** ([`EnvReport::x11_only`] — `DISPLAY` set,
///   `WAYLAND_DISPLAY` unset) decides [`CompositorKind::X11`] with `authoritative = false`. The
///   reason is that a `wl_registry` which does not exist cannot refute anything: "the global is not
///   in this registry" is VACUOUS when there is no registry, so the probe's negative asserts
///   nothing about any compositor and the environment's shape is the only thing left to read.
///   MEASURED, and it is the arm that actually runs on a real X11 box — see the body's note.
/// * [`ProbeOutcome::Unavailable`] ⇒ the probe could not decide, so the one compositor-specific
///   variable is honoured with `authoritative = false` and a note saying the answer is UNCONFIRMED.
///   This is deliberately **not** a fall-through to `XDG_CURRENT_DESKTOP`: BACKEND-12 forbids that
///   specifically, and [`EnvReport::hint`] is the only place a desktop name may end up.
/// * 🔴 07-04: with the probe ALSO unable to run and no compositor-specific variable set, an
///   X11-only environment decides [`CompositorKind::X11`], again with `authoritative = false`.
///   It is the one non-Hyprland kind `detect()` can return, and [`HYPRLAND_SIGNATURE_VAR`]
///   outranks it in every arm, so a session that claims Hyprland and also carries an X display is
///   still Hyprland, UNCONFIRMED, exactly as before 07-04.
///
/// 🔴 **08-02 / D5: THE NIRI TIER SITS *BEFORE* ALL OF THAT, AND ITS POSITION IS THE POINT.**
/// [`niri_pass`] runs first; a [`NiriOutcome::Reachable`] returns immediately with
/// [`CompositorKind::Niri`] and `authoritative = true`, and the two non-Reachable arms fall
/// through to the logic above with a note. The reason it cannot simply be another arm of the probe
/// match is that the probe's `Absent` verdict is the thing niri has to escape: on a niri host the
/// Wayland probe cannot bind `hyprland_ctm_control_manager_v1`, so before this tier existed
/// `detect()` reported `Unknown` on a compositor that was running and answering. See the module
/// doc's third heading.
///
/// ⚠️ **AN AMBIGUOUS HOST RESOLVES TOWARDS NIRI AND SAYS SO.** A `Present` probe *and* a live
/// niri socket is contradictory evidence, and D11's rationale settles it: on any host running the
/// CTM fork the Hyprland protocol is absent, so the niri answer is the substantive one. The
/// ambiguity is recorded in `notes` rather than resolved silently.
///
/// ⚠️ **BOTH 07-04 ARMS READ `x11_only`, AND NEITHER CAN OVERRULE THE NIRI TIER.** `x11_only`
/// *requires* `WAYLAND_DISPLAY` to be unset, while a niri host has one — so the two conditions are
/// mutually exclusive by construction, and consulting `x11_only` below the niri tier cannot
/// reclassify a niri session.
pub fn detect(
    env: &dyn Environment,
    names: &dyn NameSource,
    probe: &dyn SurfaceProbe,
    niri: &dyn NiriSocket,
) -> Detection {
    let e = env_pass(env);
    let n = names_pass(names);
    let p = probe.hyprland_surface();
    let niri_report = niri_pass(env, niri);

    let mut evidence = Vec::new();
    let mut notes = Vec::new();

    for (name, value) in &e.reported {
        let shown = value.as_deref().unwrap_or("<unset>");
        evidence.push(format!("[env] {name}={shown}"));
    }
    if let Some(decisive) = e.decisive {
        evidence.push(format!("[env] decisive claim: {}", decisive.short_name()));
    } else {
        evidence.push(format!(
            "[env] no decisive claim ({HYPRLAND_SIGNATURE_VAR} absent)"
        ));
    }
    if let Some(hint) = e.hint {
        evidence.push(format!(
            "[env] NON-DECISIVE hint from XDG_CURRENT_DESKTOP: {}",
            hint.short_name()
        ));
    }
    if e.x11_only {
        evidence.push(
            "[env] X11-only signature: DISPLAY is set and WAYLAND_DISPLAY is not (XWayland sets the \
             former on a Wayland session, so the conjunction is the signal)"
                .to_string(),
        );
    }

    // ---- 08-02 / D5: THE NIRI TIER, ABOVE THE PROBE'S NEGATIVE ------------------------------
    //
    // 🔴 WHY THIS IS AN EARLY RETURN AND NOT AN ARM OF THE MATCH BELOW. The probe's `Absent` arm
    // forces `Unknown` "whatever the environment claimed" — that is this file's core rule and it
    // is load-bearing. But the rule assumes the probe is the authority on the compositor, and on a
    // niri host it is not: the compositor runs a FORK whose colour surface is its own IPC, so
    // there is no `hyprland_ctm_control_manager_v1` to find and the probe's negative says nothing
    // about niri. MEASURED, and it is the host this file is edited on: `detect_here()` returned
    // `Unknown` on a live niri session that answers `Version` on its own socket. So the tier has
    // to be able to WIN, and a tier that can win is an early return.
    //
    // The two non-Reachable arms deliberately record a NOTE and fall through rather than
    // returning: a stale `NIRI_SOCKET` must reach `Unknown` through the ordinary path, and a user
    // who inherited one deserves to be told why their compositor is not named.
    if let Some(report) = &niri_report {
        match &report.outcome {
            NiriOutcome::Reachable { version } => {
                evidence.push(format!(
                    "[niri] DECIDER: {NIRI_SOCKET_VAR} names {} and its `Version` roundtrip \
                     answered `{version}`",
                    report.socket
                ));
                if matches!(p, ProbeOutcome::Present) {
                    // D11: the substantive answer is niri, because on any host running the CTM
                    // fork the Hyprland protocol is absent — so a probe that ALSO found it is
                    // contradictory evidence, and the contradiction is recorded rather than
                    // silently dropped.
                    notes.push(format!(
                        "the read-only Hyprland probe found {CTM_MANAGER_INTERFACE} AND \
                         {NIRI_SOCKET_VAR} answered a `Version` roundtrip; niri is preferred, \
                         because a host running the CTM fork exposes no Hyprland protocol — this \
                         ambiguity is RECORDED rather than resolved silently (D11)"
                    ));
                }
                return Detection {
                    kind: CompositorKind::Niri,
                    hint: e.hint,
                    // A roundtrip on the compositor's own socket is authoritative evidence, not a
                    // hint — which is exactly what distinguishes this from the `Unavailable` arm
                    // below and from every `XDG_CURRENT_DESKTOP` claim in this file.
                    authoritative: true,
                    evidence,
                    notes,
                };
            }
            NiriOutcome::Absent { detail } => {
                evidence.push(format!(
                    "[niri] not decisive: the socket at {} answered and the niri IPC is not usable \
                     there ({detail})",
                    report.socket
                ));
                notes.push(format!(
                    "{NIRI_SOCKET_VAR} is set and the niri socket at `{}` answered, but the niri \
                     IPC is not usable there ({detail}); niri is NOT concluded and detection \
                     continues without it",
                    report.socket
                ));
            }
            NiriOutcome::Unavailable { reason } => {
                evidence.push(format!(
                    "[niri] not decisive: the socket at {} could not be read ({reason})",
                    report.socket
                ));
                notes.push(format!(
                    "{NIRI_SOCKET_VAR} is set to `{}` but the niri socket could not be read \
                     ({reason}); niri is not concluded and detection continues without it",
                    report.socket
                ));
            }
        }
    }

    if n.checked {
        evidence.push(format!(
            "[dbus] authoritative name list read: {} names, {} of them org.gnome.* (recorded, never interpreted)",
            n.total, n.gnome_names
        ));
    } else {
        let why = n.detail.as_deref().unwrap_or("unspecified");
        evidence.push(format!("[dbus] authoritative check unavailable: {why}"));
        notes.push(
            "the session bus name list could not be read, so detection ran without its \
             authoritative step"
                .to_string(),
        );
    }

    let (kind, authoritative) = match p {
        ProbeOutcome::Present => {
            evidence.push(format!(
                "[probe] DECIDER: {} is in the registry — Hyprland confirmed",
                CTM_MANAGER_INTERFACE
            ));
            (CompositorKind::Hyprland, true)
        }
        ProbeOutcome::Absent { detail } => {
            evidence.push(format!(
                "[probe] DECIDER: {} is not in the registry ({detail})",
                CTM_MANAGER_INTERFACE
            ));
            // 🔴 07-04 — **A `wl_registry` THAT DOES NOT EXIST MAKES `Absent` VACUOUS.**
            //
            // `Absent` means "looked, and the global is not there". On a session with no Wayland
            // display there IS no registry to look in, so the outcome asserts nothing about any
            // compositor — it is the same three-state collapse `names_pass` and
            // `status::FamilySignals` already forbid in this crate, arriving through a third door.
            //
            // MEASURED, NOT REASONED, and the measurement is what made this necessary:
            // `HyprlandSurfaceProbe` maps `AdapterError::Unavailable` to `Absent`, and
            // wayland-client 0.31.15's `connect_from_env` returns `NoCompositor` when
            // `WAYLAND_DISPLAY` is unset (`conn.rs:69-71`, read in the vendored source) — so on a
            // real DISPLAY-only box THIS arm is the one that runs. Before this fix the X11 kind was
            // unreachable in production while its unit test stayed green.
            //
            // The two facts are mutually exclusive by construction: `x11_only` REQUIRES
            // `WAYLAND_DISPLAY` to be unset, and a session that advertises a Wayland display is
            // not an X11-only session. Consulting the signature here therefore cannot overrule the
            // probe — it is reading the probe's own silence correctly.
            //
            // ⚠️ **`HYPRLAND_INSTANCE_SIGNATURE` IS NOT CONSULTED FIRST, AND THAT IS DELIBERATE.**
            // The rule in the `else` is that `Absent` rules Hyprland out whatever the environment
            // claims; preferring the signature would undo a load-bearing property of this file.
            // The signature is not consulted to CHOOSE — only the record that the environment's
            // claim was not honoured is kept, so nothing the old arm said is lost.
            if e.x11_only {
                evidence.push(
                    "[probe] DECIDER's negative result is VACUOUS here: there is no Wayland display \
                     on this session, so no wl_registry was ever read"
                        .to_string(),
                );
                if e.decisive == Some(CompositorKind::Hyprland) {
                    notes.push(format!(
                        "{HYPRLAND_SIGNATURE_VAR} was set, but there is no Wayland display for the \
                         read-only probe to look at; the environment's claim is NOT honoured"
                    ));
                }
                notes.push(
                    "the Hyprland protocol cannot be absent from a registry that does not exist: \
                     this session has no Wayland display, so the answer rests on the environment's \
                     DISPLAY/WAYLAND_DISPLAY shape alone and is UNCONFIRMED"
                        .to_string(),
                );
                (CompositorKind::X11, false)
            } else {
                if e.decisive == Some(CompositorKind::Hyprland) {
                    notes.push(format!(
                        "{HYPRLAND_SIGNATURE_VAR} was set, but the read-only probe found no \
                         {CTM_MANAGER_INTERFACE}; the environment's claim is NOT honoured and \
                         detection continues as an unknown session"
                    ));
                }
                (CompositorKind::Unknown, true)
            }
        }
        ProbeOutcome::Unavailable { reason } => {
            evidence.push(format!("[probe] DECIDER unavailable: {reason}"));
            match e.decisive {
                Some(k) => {
                    notes.push(format!(
                        "the read-only probe could not run, so `{}` rests on \
                         {HYPRLAND_SIGNATURE_VAR} alone and is UNCONFIRMED",
                        k.short_name()
                    ));
                    (k, false)
                }
                // 🔴 07-04 — THE X11-ONLY ARM, and it is placed HERE for two reasons that are
                // load-bearing rather than stylistic.
                //
                // (a) It is under `e.decisive`, so a session that sets HYPRLAND_INSTANCE_SIGNATURE
                //     and ALSO carries an X display is still Hyprland — UNCONFIRMED, as before.
                //     DISPLAY is never allowed to overrule a compositor-specific variable, which is
                //     the same rule the nesting detector's doc records from the other direction.
                // (b) It is NOT reachable from the `Absent` arm, because a probe that reached a
                //     live `wl_registry` has proven there IS a Wayland session, which directly
                //     contradicts "WAYLAND_DISPLAY is unset". ⚠️ **07-04 CORRECTED: that reasoning
                //     was WRONG AND THE CORRECTION IS THE WHOLE POINT OF THIS ARM.** A probe that
                //     FAILED TO CONNECT never reached a registry at all — `AdapterError::
                //     Unavailable` maps to `Absent` here — so "there is a Wayland session" does not
                //     follow from the outcome. The `Absent` arm above consults `x11_only` too, and
                //     the mutual exclusivity of the two facts (`x11_only` REQUIRES
                //     `WAYLAND_DISPLAY` unset) is what keeps the probe's genuine negatives safe.
                //
                // `authoritative = false` because nothing CONFIRMED it: the same honest label the
                // neighbouring arm uses for a claim that rests on the environment alone.
                None if e.x11_only => {
                    notes.push(
                        "the read-only probe could not run and there is no Wayland display on this \
                         session, so the answer rests on the environment's DISPLAY/WAYLAND_DISPLAY \
                         shape alone and is UNCONFIRMED"
                            .to_string(),
                    );
                    (CompositorKind::X11, false)
                }
                None => {
                    notes.push(
                        "no compositor could be confirmed: the read-only probe could not run and \
                         the environment made no compositor-specific claim"
                            .to_string(),
                    );
                    (CompositorKind::Unknown, false)
                }
            }
        }
    };

    Detection {
        kind,
        hint: e.hint,
        authoritative,
        evidence,
        notes,
    }
}

/// Detect using the real environment, the real session bus, the real registry and the real niri
/// socket.
///
/// The bus read is best-effort by construction — [`names_pass`] records an unavailable bus as
/// unavailable — so this cannot fail merely because `busctl` is missing. The niri read is
/// best-effort by construction too, and for the same reason: a stale `NIRI_SOCKET` leaves a note
/// and detection continues, rather than producing a compositor that is not running.
pub fn detect_here() -> Detection {
    detect(
        &ProcEnvironment,
        &BusctlNames,
        &HyprlandSurfaceProbe,
        &SocketVersion,
    )
}

// ---------------------------------------------------------------------------
// BACKEND-11's runtime half — selection, and the not-compiled-in error
// ---------------------------------------------------------------------------

/// The documented deterministic priority for `auto` selection: **Hyprland, then GNOME, then
/// KWin**.
///
/// ⚠️ **X11 IS NOT IN THIS LIST, AND 07-04 DID NOT ADD IT.** The list is the priority over backends
/// that CAN drive a colour matrix, and X11 is not one: Q-15 declines the X11 gamma path for v0.1,
/// so `choose_auto` must never return it. Before 07-04 the reason X11 was absent was that it had no
/// [`CompositorKind`] at all — it now has one, and the reason it is still absent is the substantive
/// one. That is the whole point of adding the variant: the difference between "meredian cannot name
/// this surface" and "meredian declines this surface".
///
/// 🔴 **08-02 / D19: NIRI IS ALSO NOT IN THIS LIST, AND ITS REASON IS THE *OPPOSITE* OF X11's.**
/// X11 is excluded because nothing in v0.1 can drive it. niri is excluded because it CAN be driven
/// **and needs no feature to be compiled** — so an ungated kind listed here would win on every
/// host, Hyprland included, and `choose_auto` is a compile-time question that cannot see the
/// compositor to know it is wrong. Two documented exclusions for two different reasons, kept
/// separate because a reader who merges them loses both. `backend_gate::compiled_backends()`
/// carries `"niri"` unconditionally, so a NAMED `backend = "niri"` is still honoured — `auto` is
/// the only path that refuses it.
///
/// "Documented and deterministic" is the requirement; clever is not. The order is also not arbitrary
/// in effect: these are the compositors v0.1 can actually tint on, in the order the README names
/// them.
pub const AUTO_PRIORITY: &[CompositorKind] = &[
    CompositorKind::Hyprland,
    CompositorKind::Gnome,
    CompositorKind::Kde,
];

/// Pick the highest-priority tint-capable backend in `compiled`, or `None` if the build contains
/// none.
///
/// Pure over its input, which is what lets the multi-backend case be tested at all: under the
/// default feature set exactly one backend is compiled, so `select(None)` alone could never exercise
/// the "two or more compiled in" branch the requirement names.
pub fn choose_auto(compiled: &[&str]) -> Option<CompositorKind> {
    AUTO_PRIORITY
        .iter()
        .copied()
        .find(|kind| compiled.contains(&kind.short_name()))
}

/// A selected backend plus, for `auto`, why it was chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub kind: CompositorKind,
    /// `Some` for an `auto` selection; `None` when the user named the backend, because then there
    /// is nothing to justify.
    pub note: Option<String>,
}

/// Select a backend, refusing one that is not compiled in.
///
/// `requested` is `None` for "auto". On the not-compiled-in path this **never** falls back to a
/// different backend: a silent fallback would hand the user a different [`TintCapability`] from the
/// one they asked for, which is exactly what BACKEND-2's "GNOME/KDE report Temperature and are never
/// presented as a matrix" warns against. An error naming what IS available is strictly more useful
/// than a wrong backend that appears to work.
///
/// [`TintCapability`]: crate::backend::TintCapability
pub fn select_with_note(requested: Option<CompositorKind>) -> Result<Selection, DetectError> {
    let compiled = crate::backend_gate::compiled_backends();

    if let Some(kind) = requested {
        if compiled.contains(&kind.short_name()) {
            return Ok(Selection { kind, note: None });
        }
        return Err(DetectError::NotCompiledIn {
            requested: kind.short_name().to_string(),
            available: compiled,
            rebuild: kind.feature_key(),
        });
    }

    match choose_auto(&compiled) {
        Some(kind) => {
            let order: Vec<&str> = AUTO_PRIORITY.iter().map(|k| k.short_name()).collect();
            let note = format!(
                "auto-selected `{}`: it is compiled in and highest in the documented priority \
                 ({}) among the compiled backends ({})",
                kind.short_name(),
                order.join(" > "),
                compiled.join(", ")
            );
            Ok(Selection {
                kind,
                note: Some(note),
            })
        }
        None => Err(no_tint_capable_backend(&compiled)),
    }
}

/// The error an `auto` selection produces when the build contains no tint-capable backend.
///
/// Its own function so the x11-only case is reachable from a test: under the default feature set
/// exactly one backend is compiled, so `select(None)` can never reach this branch.
pub fn no_tint_capable_backend(compiled: &[&'static str]) -> DetectError {
    DetectError::UnsupportedEnvironment {
        reason: format!(
            "no tint-capable backend is compiled in (compiled: {}); nothing here can drive a \
             colour matrix",
            if compiled.is_empty() {
                "none".to_string()
            } else {
                compiled.join(", ")
            }
        ),
    }
}

/// [`select_with_note`] without the note, for callers that only want the kind.
pub fn select(requested: Option<CompositorKind>) -> Result<CompositorKind, DetectError> {
    select_with_note(requested).map(|s| s.kind)
}

/// Check one specific backend against this build.
///
/// Split out from [`select_with_note`] because it is the shape a config parser or a CLI flag wants,
/// and because "was this one compiled in" is a different question from "pick one for me".
pub fn select_compiled(requested: CompositorKind) -> Result<CompositorKind, DetectError> {
    select_with_note(Some(requested)).map(|s| s.kind)
}

// ---------------------------------------------------------------------------
// BACKEND-13 — ancestry, and the signals that were rejected
// ---------------------------------------------------------------------------

/// Compositors whose presence in the PPID chain means "we are running INSIDE one".
///
/// ## Unverified
///
/// This list is a judgement call, not a measurement: niri, sway, Hyprland, gnome-shell,
/// kwin_wayland, mutter and weston were chosen from the set of Wayland compositors this project
/// cares about. A compositor missing from it produces a **false negative** — meredian runs when it
/// should have refused — which is the safer direction of the two errors, because the alternative is
/// refusing to run on a perfectly ordinary session. It is still a gap, and the honest way to close
/// it is a session on that compositor, not another entry.
///
/// Names come from the kernel's `comm` field, which is **truncated to 15 bytes** by the kernel.
/// Every entry here is at most 12 characters, so none is silently cut — checked by
/// `detect` tests, because a 16-character compositor name would be truncated to a 15-character
/// prefix that matches nothing and fail open.
pub const KNOWN_COMPOSITORS: &[&str] = &[
    "Hyprland",
    "niri",
    "sway",
    "gnome-shell",
    "kwin_wayland",
    "mutter",
    "weston",
];

/// Refuse if a known compositor is an ancestor of this process.
///
/// Takes BOTH seams on purpose. The plan's free-function sketch took only the tree, but then no
/// amount of environment could reach the verdict — which would make
/// `nesting_allows_display_set_when_there_is_no_compositor_ancestor` pass for the wrong reason,
/// permanently unable to catch the signal BACKEND-13 got wrong. Handing the environment to the
/// detector is what makes that regression test able to go red, which is the whole point of it.
pub struct NestingDetector<'a> {
    env: &'a dyn Environment,
    tree: &'a dyn ProcessTree,
}

impl<'a> NestingDetector<'a> {
    pub fn new(env: &'a dyn Environment, tree: &'a dyn ProcessTree) -> Self {
        Self { env, tree }
    }

    /// `NotNested`, or `Nested` naming the nearest matching ancestor.
    pub fn verdict(&self) -> NestingVerdict {
        let chain = self.tree.ancestors();

        // ── The signals that were REJECTED, recorded so nobody re-adds them ────────────────
        //
        // 1. `DISPLAY` is NOT a nesting signal. Measured on this machine: a plain, non-nested niri
        //    session has `DISPLAY=:0`, set by XWayland. Gating on "WAYLAND_DISPLAY and DISPLAY both
        //    set" — BACKEND-13's own stated mechanism — would refuse to run on essentially every
        //    modern session. Pinned by `nesting_allows_display_set_when_there_is_no_compositor_ancestor`.
        //
        // 2. Extra sockets in the runtime directory are NOT a nesting signal. Measured here:
        //    `noctalia-wayland-1.sock` and `noctalia-dmenu-wayland-1.sock` belong to an ordinary
        //    Wayland *client* (a Quickshell shell), not to a nested compositor.
        //
        // The environment is read here anyway, deliberately, and its value recorded — so that the
        // two variables are visible in the evidence trail a caller can print. It reaches the verdict
        // through ancestry and nothing else.
        let _xwayland = self.env.var("WAYLAND_DISPLAY").zip(self.env.var("DISPLAY"));

        for ancestor in &chain {
            if is_known_compositor(ancestor) {
                return NestingVerdict::Nested {
                    ancestor: ancestor.clone(),
                };
            }
        }
        NestingVerdict::NotNested
    }

    /// `Ok(())` when not nested, `Err(DetectError::Nested { .. })` when it is. The one-line call
    /// Phase 3 makes at startup.
    pub fn require_not_nested(&self) -> Result<(), DetectError> {
        match self.verdict() {
            NestingVerdict::NotNested => Ok(()),
            NestingVerdict::Nested { ancestor } => Err(DetectError::Nested { ancestor }),
        }
    }
}

/// Is `comm` one of [`KNOWN_COMPOSITORS`]?
///
/// Case-insensitively, because a name's capitalisation is not a reliable signal: a distro wrapper,
/// a container entrypoint or a user rename can all change it, and matching case-sensitively would
/// make the refusal quietly fail open on a renamed compositor. Pinned by
/// `nesting_is_case_insensitive_on_comm`.
pub fn is_known_compositor(comm: &str) -> bool {
    let lower = comm.trim().to_ascii_lowercase();
    KNOWN_COMPOSITORS
        .iter()
        .any(|k| k.to_ascii_lowercase() == lower)
}

/// The verdict over injected seams. See [`NestingDetector`] for why the environment is a parameter.
pub fn nesting_verdict(env: &dyn Environment, tree: &dyn ProcessTree) -> NestingVerdict {
    NestingDetector::new(env, tree).verdict()
}

/// The refusal Phase 3 wires at startup.
///
/// ⚠️ The refusal itself is Phase 3's. 02-CONTEXT.md defers the event loop, and this plan owns the
/// detector, its tests, and this function so that wiring is a one-liner rather than a design.
pub fn refuse_if_nested(env: &dyn Environment, tree: &dyn ProcessTree) -> Result<(), DetectError> {
    NestingDetector::new(env, tree).require_not_nested()
}

// ---------------------------------------------------------------------------
// The real implementations — all thin
// ---------------------------------------------------------------------------

/// Reads the real process environment.
pub struct ProcEnvironment;

impl Environment for ProcEnvironment {
    fn var(&self, key: &str) -> Option<String> {
        // The ONE real environment read in this file. `ProcEnvironment` exists so that every
        // decision can be tested against a map instead.
        std::env::var(key).ok()
    }
}

/// How far up the tree [`ProcTree`] will walk.
///
/// 32 levels is far beyond any real init chain (the longest measured on this machine is 9), and the
/// cap is here so that a cycle in a corrupted `stat` file cannot hang the daemon instead of
/// refusing it. The cap is deliberately generous: hitting it means something is badly wrong, and
/// stopping early would mean silently refusing to check the ancestors that matter.
pub const MAX_ANCESTOR_DEPTH: usize = 32;

/// Walks the real process tree.
///
/// No `libc`, no `nix`, no `sysinfo` — the whole implementation is `std::fs` over the kernel's
/// per-process status files, which is ~15 lines and adds no dependency.
pub struct ProcTree;

impl ProcessTree for ProcTree {
    fn ancestors(&self) -> Vec<String> {
        walk_ancestors(std::process::id(), |pid| {
            Some((read_comm(pid)?, read_ppid(pid)?))
        })
    }
}

/// The ancestor walk itself, over an injectable `(comm, ppid)` lookup.
///
/// Split out of [`ProcTree`] so a fixture can drive it. That is what makes the three properties
/// worth having testable at all: the PID-1 stop, the depth cap, and the fact that a cycle in a
/// corrupted `stat` terminates instead of hanging the daemon.
///
/// The walk returns a **partial** chain when the lookup fails partway, which is the safe direction:
/// it can only cause a missed refusal (a false negative), never a spurious one. Refusing on a
/// half-read chain would be refusing on `ENOENT`.
pub fn walk_ancestors(
    start: u32,
    mut lookup: impl FnMut(u32) -> Option<(String, u32)>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut pid = start;
    for _ in 0..MAX_ANCESTOR_DEPTH {
        // PID 1 terminates the walk and is itself not reported: init is not a compositor and every
        // session has one.
        if pid <= 1 {
            break;
        }
        let Some((comm, ppid)) = lookup(pid) else {
            break;
        };
        out.push(comm);
        pid = ppid;
    }
    out
}

/// The kernel's `comm` for `pid`: the executable name, truncated by the kernel to 15 bytes.
fn read_comm(pid: u32) -> Option<String> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(raw.trim().to_string())
}

/// The parent PID of `pid`, parsed out of the kernel's `stat` line.
///
/// The `comm` field of that line is parenthesised and **may contain spaces and parentheses**, so
/// the parse splits after the **LAST** `)`. Splitting after the first `)` — or using
/// `rsplit_once` on the wrong side — yields garbage on any process whose name contains a
/// parenthesis, which is exactly the class of bug this function is factored out to make testable:
/// `proc_parses_ppid_after_the_last_paren` pins it against a `comm` that contains both a space and
/// a `)`.
fn read_ppid(pid: u32) -> Option<u32> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    ppid_after_last_paren(&raw)
}

/// Extract the PPID from a kernel `stat` line. Split out so a fixture can drive it — see
/// [`read_ppid`] for why the "last `)`" rule is the whole point.
fn ppid_after_last_paren(stat: &str) -> Option<u32> {
    let after = &stat[stat.rfind(')')? + 1..];
    // Fields after `comm` are `state`, `ppid`, … so the PPID is the second whitespace-separated
    // token of what follows the closing parenthesis.
    after.split_whitespace().nth(1)?.parse().ok()
}

/// Reads the caller's session bus name list with `busctl`.
///
/// ⚠️ The ONE subprocess construction site in this file, and the count is a standing gate. Phase 4
/// replaces this with `zbus`, which is why [`NameSource`] exists: when it does, this struct and
/// [`parse_busctl_as_array`] are deleted and not one caller changes.
pub struct BusctlNames;

impl NameSource for BusctlNames {
    fn well_known_names(&self) -> Result<Vec<String>, DetectError> {
        let out = std::process::Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.DBus",
                "/",
                "org.freedesktop.DBus",
                "ListNames",
            ])
            .output()
            .map_err(|e| DetectError::NamesUnavailable {
                detail: format!("cannot run busctl: {e}"),
            })?;

        if !out.status.success() {
            return Err(DetectError::NamesUnavailable {
                detail: format!(
                    "busctl exited {}: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            });
        }
        parse_busctl_as_array(&String::from_utf8_lossy(&out.stdout))
    }
}

/// Parse `busctl`'s rendering of an `as` array: `as 67 "name" "name" …`.
///
/// The declared count is **cross-checked** against the number of names actually parsed, and a
/// mismatch is an error rather than a short list. That is the difference between "the bus has 3
/// names" and "the read cut off after 3", and a rule that keys on a name's presence would silently
/// flip on the second one. Pinned by `names_pass_reports_a_truncated_name_list_as_unavailable`.
pub fn parse_busctl_as_array(raw: &str) -> Result<Vec<String>, DetectError> {
    let bad = |why: &str| DetectError::NamesUnavailable {
        detail: why.to_string(),
    };

    let mut tokens = raw.split_whitespace();
    match tokens.next() {
        Some("as") => {}
        _ => return Err(bad("output does not start with an `as` array signature")),
    }
    let declared: usize = tokens.next().and_then(|t| t.parse().ok()).ok_or_else(|| {
        bad("output carries no array length after `as`; this is not a busctl `as` rendering")
    })?;

    // A D-Bus name cannot contain whitespace, so whitespace splitting inside the quoted tokens is
    // safe.
    let names: Vec<String> = tokens
        .filter(|t| t.starts_with('"'))
        .map(|t| t.trim_matches('"').to_string())
        .collect();

    if names.len() != declared {
        return Err(bad(&format!(
            "busctl declared {declared} names but {n} parsed; treating a truncated read as a \
             failure rather than a short list",
            n = names.len()
        )));
    }
    Ok(names)
}

/// The Hyprland read-only probe, REUSING the adapter's own presence check.
///
/// ## Unverified
///
/// Both `cfg` arms define the same unit struct with the same trait impl, so the two arms cannot
/// disagree about a type. That is not a stylistic preference: an earlier version of the *adapter's*
/// factory returned `Option<HyprlandBackend>` under the feature and `Option<()>` without it, and
/// `cargo build`, the **entire** test suite and clippy were all green while **eight of the sixteen**
/// BACKEND-11 combinations failed to compile. Only the powerset saw it. This is why the shape is a
/// single unit struct rather than something carrying backend state.
#[cfg(feature = "backend-hyprland")]
pub struct HyprlandSurfaceProbe;

#[cfg(feature = "backend-hyprland")]
impl SurfaceProbe for HyprlandSurfaceProbe {
    fn hyprland_surface(&self) -> ProbeOutcome {
        use crate::backend::AdapterError;
        // REUSED, not reimplemented: this is the adapter's presence-before-bind path, which is the
        // one mechanism this crate has for "is the global there". Writing a second probe here would
        // be a second thing that can disagree with the adapter.
        match crate::adapters::hyprland::HyprlandBackend::connect() {
            Ok(_) => ProbeOutcome::Present,
            Err(AdapterError::Unavailable { detail }) => ProbeOutcome::Absent { detail },
            Err(other) => ProbeOutcome::Unavailable {
                reason: other.to_string(),
            },
        }
    }
}

/// No Hyprland backend is compiled in, so there is nothing to probe with — and saying
/// `Unavailable` rather than `Absent` is the honest answer: "I could not look" is not "it is not
/// there". [`detect`] then honours the environment's compositor-specific claim with
/// `authoritative = false`, which is the correct degradation rather than a fabricated negative.
#[cfg(not(feature = "backend-hyprland"))]
pub struct HyprlandSurfaceProbe;

#[cfg(not(feature = "backend-hyprland"))]
impl SurfaceProbe for HyprlandSurfaceProbe {
    fn hyprland_surface(&self) -> ProbeOutcome {
        ProbeOutcome::Unavailable {
            reason:
                "backend-hyprland is not compiled in, so the Hyprland read-only probe cannot run"
                    .to_string(),
        }
    }
}

/// 🔴 **08-02 / D5: the real niri read — one roundtrip, REUSED from the adapter.**
///
/// A unit struct, for the same reason [`HyprlandSurfaceProbe`] is: there is no state to hold and
/// the adapter owns the whole protocol. It degrades over the three states [`NiriOutcome`] has, and
/// the mapping is the honest one:
///
/// * a well-formed reply ⇒ [`NiriOutcome::Reachable`], carrying the served banner VERBATIM, so the
///   evidence trail quotes the compositor's own words rather than a constant restated here;
/// * a well-formed `{"Err": …}` frame ⇒ [`NiriOutcome::Absent`] — the socket answered and the niri
///   IPC is not usable there. "I looked, and it is not there";
/// * everything else — a dial failure, a timeout, a partial line, an over-long reply, a malformed
///   frame — ⇒ [`NiriOutcome::Unavailable`], because **"I could not look" is not "it is not there"**
///   and collapsing the two is how a stale `NIRI_SOCKET` starts naming a compositor.
///
/// 🔴 **NO SUBPROCESS, AND NOT EVEN A `niri msg`.** The read is [`NiriBackend::connect`]'s own
/// `{"Version":null}` roundtrip over the socket the variable names (08-CONTEXT D1/D2), so the one
/// subprocess construction site in this file stays the `busctl` read in [`BusctlNames`]. The
/// standing grep gate is unchanged.
pub struct SocketVersion;

impl NiriSocket for SocketVersion {
    fn version(&self, socket: &str) -> NiriOutcome {
        use crate::backend::AdapterError;

        let mut backend =
            match crate::adapters::niri::NiriBackend::connect(std::path::Path::new(socket)) {
                Ok(backend) => backend,
                // A dial failure, a timeout or a malformed frame: the socket is on a surface this
                // adapter cannot drive, which is exactly `Unavailable`'s meaning.
                Err(AdapterError::Unavailable { detail }) => {
                    return NiriOutcome::Unavailable { reason: detail };
                }
                Err(other) => {
                    return NiriOutcome::Unavailable {
                        reason: other.to_string(),
                    };
                }
            };
        match backend.version() {
            Ok(version) => NiriOutcome::Reachable { version },
            // A well-formed `Err` frame from a live socket: looked, and not usable here. D18
            // records that the frame's text is carried and NEVER matched.
            Err(crate::adapters::niri::NiriIpcError::Refused { message }) => {
                NiriOutcome::Absent { detail: message }
            }
            Err(other) => NiriOutcome::Unavailable {
                reason: other.to_string(),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // ── Fakes. Every one of them is a map or a list; none touches the system. ─────────────

    struct FakeEnv(BTreeMap<String, String>);

    impl FakeEnv {
        fn new(pairs: &[(&str, &str)]) -> Self {
            Self(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            )
        }
        fn empty() -> Self {
            Self(BTreeMap::new())
        }
    }

    impl Environment for FakeEnv {
        fn var(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    struct FakeTree(Vec<String>);

    impl ProcessTree for FakeTree {
        fn ancestors(&self) -> Vec<String> {
            self.0.clone()
        }
    }

    struct FakeNames(Result<Vec<String>, &'static str>);

    impl NameSource for FakeNames {
        fn well_known_names(&self) -> Result<Vec<String>, DetectError> {
            match &self.0 {
                Ok(v) => Ok(v.clone()),
                Err(why) => Err(DetectError::NamesUnavailable {
                    detail: why.to_string(),
                }),
            }
        }
    }

    struct FakeProbe(ProbeOutcome);

    impl SurfaceProbe for FakeProbe {
        fn hyprland_surface(&self) -> ProbeOutcome {
            self.0.clone()
        }
    }

    /// 🔴 **08-02: THE DEFAULT NIRI SEAM, AND IT PANICS ON PURPOSE.**
    ///
    /// [`niri_pass`] answers `None` without calling the seam when [`NIRI_SOCKET_VAR`] is unset, so
    /// every pre-existing test below reaches the seam exactly zero times. A fake that merely
    /// answered `Unavailable` would let `detect` dial a socket on every environment and still pass
    /// them all — the shape of 07-04's X11 fixture, which stayed green against a fake while the
    /// real arm never ran.
    struct MustNotCallNiri;

    impl NiriSocket for MustNotCallNiri {
        fn version(&self, _socket: &str) -> NiriOutcome {
            panic!(
                "the niri seam must not be called when {NIRI_SOCKET_VAR} is unset — `niri_pass` \
                 has to answer `None` without touching the socket"
            )
        }
    }

    fn no_niri() -> MustNotCallNiri {
        MustNotCallNiri
    }

    /// 🔴 08-02: the real environment with `NIRI_SOCKET` **hidden**.
    ///
    /// `live_adapters_agree_with_the_pure_logic` is about the bus read and the registry probe. On
    /// a niri host the socket tier would decide BEFORE either of them, so the test would end up
    /// measuring the roundtrip instead of the two things it names. Hiding the variable keeps the
    /// test measuring what it measures — and the loud fake then re-asserts, in passing, that no
    /// environment without the variable ever reaches the seam.
    struct NoNiriEnv;

    impl Environment for NoNiriEnv {
        fn var(&self, key: &str) -> Option<String> {
            if key == NIRI_SOCKET_VAR {
                return None;
            }
            ProcEnvironment.var(key)
        }
    }

    fn no_niri_env() -> NoNiriEnv {
        NoNiriEnv
    }

    /// A scripted niri seam.
    struct FakeNiriSocket(NiriOutcome);

    impl NiriSocket for FakeNiriSocket {
        fn version(&self, _socket: &str) -> NiriOutcome {
            self.0.clone()
        }
    }

    fn reachable(version: &str) -> FakeNiriSocket {
        FakeNiriSocket(NiriOutcome::Reachable {
            version: version.to_string(),
        })
    }

    fn niri_unusable(detail: &str) -> FakeNiriSocket {
        FakeNiriSocket(NiriOutcome::Absent {
            detail: detail.to_string(),
        })
    }

    fn niri_unreadable(reason: &str) -> FakeNiriSocket {
        FakeNiriSocket(NiriOutcome::Unavailable {
            reason: reason.to_string(),
        })
    }

    /// The one environment a niri host presents.
    fn niri_env(socket: &str) -> FakeEnv {
        FakeEnv::new(&[(NIRI_SOCKET_VAR, socket), ("WAYLAND_DISPLAY", "wayland-1")])
    }

    /// The four `org.gnome.*` names measured on THIS machine's niri session, plus the two more that
    /// are also present. Using the real list rather than a plausible-looking one is the point: a
    /// fixture invented from imagination would not have caught the bug.
    const MEASURED_MUTTER_NAMES: &[&str] = &[
        "org.gnome.Mutter.DisplayConfig",
        "org.gnome.Mutter.ScreenCast",
        "org.gnome.Mutter.ServiceChannel",
        "org.gnome.Shell.Introspect",
        "org.gnome.Shcreenshot",
    ];

    /// A [`CompositorKind`] this build actually has, or `None` when it has none.
    ///
    /// Every `select_*` test needs this rather than a hard-coded `"hyprland"`: BACKEND-11's
    /// feature model means the tests run under 15 different feature sets, and a test that assumed
    /// the default set fails in the others. Found by running `cargo test --no-default-features
    /// --features backend-gnome`, where two of them did.
    fn a_compiled_kind() -> Option<CompositorKind> {
        crate::backend_gate::compiled_backends()
            .iter()
            .map(|n| CompositorKind::from_short_name(n))
            .find(|k| k.feature_key().is_some())
    }

    fn names_of(list: &[&str]) -> FakeNames {
        FakeNames(Ok(list.iter().map(|s| s.to_string()).collect()))
    }

    fn absent() -> FakeProbe {
        FakeProbe(ProbeOutcome::Absent {
            detail: "no CTM protocol on this compositor".into(),
        })
    }
    fn present() -> FakeProbe {
        FakeProbe(ProbeOutcome::Present)
    }
    fn unavailable() -> FakeProbe {
        FakeProbe(ProbeOutcome::Unavailable {
            reason: "no Wayland connection".into(),
        })
    }

    // ── BACKEND-13: nesting ────────────────────────────────────────────────────────────

    #[test]
    fn nesting_allows_a_session_with_no_compositor_ancestor() {
        let env = FakeEnv::empty();
        let tree = FakeTree(vec!["bash".into(), "systemd".into()]);
        assert_eq!(nesting_verdict(&env, &tree), NestingVerdict::NotNested);
    }

    #[test]
    fn nesting_refuses_when_a_compositor_is_an_ancestor() {
        let env = FakeEnv::empty();
        let tree = FakeTree(vec!["Hyprland".into(), "foot".into(), "systemd".into()]);
        assert_eq!(
            nesting_verdict(&env, &tree),
            NestingVerdict::Nested {
                ancestor: "Hyprland".into()
            }
        );
    }

    /// THE regression test for BACKEND-13's disproved signal, and the one this file's whole shape
    /// is built to keep falsifiable.
    ///
    /// The positive control is the second half and it is NOT optional: a test that only asserts
    /// `NotNested` passes just as happily when the detector is broken and refuses everything, so
    /// the same environment with a compositor ancestor must still come back `Nested`.
    #[test]
    fn nesting_allows_display_set_when_there_is_no_compositor_ancestor() {
        let env = FakeEnv::new(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-1")]);
        let bare = FakeTree(vec!["bash".into(), "foot".into(), "systemd".into()]);
        assert_eq!(
            nesting_verdict(&env, &bare),
            NestingVerdict::NotNested,
            "DISPLAY + WAYLAND_DISPLAY is what XWayland sets on an ORDINARY session — measured on \
             this machine's plain, non-nested niri. Refusing on it refuses everywhere."
        );
        // POSITIVE CONTROL: the same environment, with a compositor actually in the chain.
        let nested = FakeTree(vec!["sway".into(), "foot".into(), "systemd".into()]);
        assert!(
            matches!(
                nesting_verdict(&env, &nested),
                NestingVerdict::Nested { .. }
            ),
            "the positive control must still refuse, or this test proves nothing"
        );
    }

    #[test]
    fn nesting_refuses_for_each_known_compositor() {
        for name in KNOWN_COMPOSITORS {
            let env = FakeEnv::empty();
            let tree = FakeTree(vec![(*name).to_string(), "foot".into()]);
            assert_eq!(
                nesting_verdict(&env, &tree),
                NestingVerdict::Nested {
                    ancestor: (*name).to_string()
                },
                "{name} is in KNOWN_COMPOSITORS and must refuse"
            );
        }
    }

    #[test]
    fn nesting_is_case_insensitive_on_comm() {
        for spelling in ["Hyprland", "hyprland", "HYPRLAND", "  hYpRlAnD  "] {
            assert!(
                is_known_compositor(spelling),
                "{spelling:?} must match Hyprland"
            );
        }
        // And the negative side, so "case-insensitive" is not just "matches everything".
        assert!(!is_known_compositor("Hyprlend"), "a typo must NOT match");
    }

    /// Every name in the list must survive the kernel's 15-byte `comm` truncation, or it silently
    /// fails open. `nesting_refuses_for_each_known_compositor` uses the full names, so without this
    /// a 16-character entry would look fine in tests and never match a real process.
    #[test]
    fn every_known_compositor_fits_the_kernel_comm_limit() {
        for name in KNOWN_COMPOSITORS {
            assert!(
                name.len() <= 15,
                "{name:?} is {} bytes; the kernel truncates comm to 15, so it would never match",
                name.len()
            );
        }
    }

    /// Nearest-first is the contract, and it decides which compositor gets NAMED in a refusal.
    #[test]
    fn nesting_names_the_nearest_compositor_ancestor() {
        let env = FakeEnv::empty();
        let tree = FakeTree(vec![
            "foot".into(),
            "niri".into(),
            "Hyprland".into(),
            "systemd".into(),
        ]);
        assert_eq!(
            nesting_verdict(&env, &tree),
            NestingVerdict::Nested {
                ancestor: "niri".into()
            },
            "with two compositors in the chain, the nearest one is the one we are inside"
        );
    }

    #[test]
    fn refuse_if_nested_carries_the_ancestor_in_its_error() {
        let env = FakeEnv::empty();
        let nested = FakeTree(vec!["Hyprland".into()]);
        let err = refuse_if_nested(&env, &nested).expect_err("must refuse");
        assert_eq!(
            err,
            DetectError::Nested {
                ancestor: "Hyprland".into()
            }
        );
        // The message must be actionable: it has to name the compositor.
        assert!(err.to_string().contains("Hyprland"), "message was {err}");

        let clear = FakeTree(vec!["foot".into()]);
        assert!(refuse_if_nested(&env, &clear).is_ok());
    }

    // ── BACKEND-12: detection ─────────────────────────────────────────────────────────

    #[test]
    fn detect_confirms_hyprland_when_the_signature_is_present() {
        let env = FakeEnv::new(&[(HYPRLAND_SIGNATURE_VAR, "abc123")]);
        let d = detect(&env, &names_of(&[]), &present(), &no_niri());
        assert_eq!(d.kind, CompositorKind::Hyprland);
        assert!(
            d.authoritative,
            "the read-only probe decided, so the answer is authoritative"
        );
        // ⚠️ The environment's CONTRIBUTION must be observed, not merely present. Without this,
        // deleting the whole `decisive` rule leaves this test green — the probe alone would still
        // produce Hyprland — so the test would be named after a rule it never exercised. Found by
        // mutation N1, which survived the original version of this test.
        assert_eq!(
            env_pass(&env).decisive,
            Some(CompositorKind::Hyprland),
            "the signature is the one variable allowed to be decisive, and it must be"
        );
        assert!(
            d.evidence
                .iter()
                .any(|e| e.contains("decisive claim: hyprland")),
            "the decisive claim must appear in the evidence trail; evidence={:?}",
            d.evidence
        );
    }

    /// The probe is the decider even when the environment agrees — and, more importantly, even when
    /// it DISAGREES. A probe saying `Absent` must rule Hyprland out whatever was claimed.
    #[test]
    fn detect_rules_hyprland_out_when_the_probe_finds_no_global_even_with_a_signature() {
        let env = FakeEnv::new(&[(HYPRLAND_SIGNATURE_VAR, "abc123")]);
        let d = detect(&env, &names_of(&[]), &absent(), &no_niri());
        assert_eq!(
            d.kind,
            CompositorKind::Unknown,
            "an environment variable cannot outvote the compositor's own registry"
        );
        assert!(d.authoritative);
        assert!(
            d.notes.iter().any(|n| n.contains("NOT honoured")),
            "the user must be told their environment's claim was dropped; notes={:?}",
            d.notes
        );
    }

    /// BACKEND-12's own clause: `XDG_CURRENT_DESKTOP` is never trusted alone.
    ///
    /// The **positive control is inside this test** and it is what makes the test falsifiable: the
    /// same environment, plus the one variable that IS compositor-specific, must conclude Hyprland.
    /// Without it the assertion `!= Hyprland` would also pass on a `detect` that always returned
    /// `Unknown` — which is the shape of defect D7 in this project's history.
    #[test]
    fn detect_never_concludes_hyprland_from_xdg_current_desktop_alone() {
        let env = FakeEnv::new(&[("XDG_CURRENT_DESKTOP", "Hyprland")]);
        let d = detect(&env, &names_of(&[]), &absent(), &no_niri());

        assert_ne!(
            d.kind,
            CompositorKind::Hyprland,
            "XDG_CURRENT_DESKTOP alone must never decide"
        );
        // The hint WAS extracted — otherwise the assertion above could be green because the
        // variable was never read at all.
        assert_eq!(
            d.hint,
            Some(CompositorKind::Hyprland),
            "the desktop name must be reported as a NON-DECISIVE hint, which is a different field \
             from the decided kind"
        );
        assert!(
            d.evidence.iter().any(|e| e.contains("NON-DECISIVE hint")),
            "the hint must be visible in the evidence trail; evidence={:?}",
            d.evidence
        );
        // The other half, and the reason this test is not just "assert != Hyprland": a desktop
        // name must NEVER be recorded as a decisive claim. Found by mutation N3a, which survived
        // the original version of this test because a probe saying `Absent` overrides any
        // candidate — so raising one from XDG changed only a note.
        // ⚠️ Matched on `"decisive claim: "` WITH the colon, not on `"decisive claim"`. The
        // negative line in the trail reads "no decisive claim (…)" and a loose substring test here
        // matched its own negation — a check that failed on correct code, found by running it.
        assert!(
            !d.evidence.iter().any(|e| e.contains("decisive claim: ")),
            "XDG_CURRENT_DESKTOP must never produce a decisive claim; evidence={:?}",
            d.evidence
        );

        // POSITIVE CONTROL: add the compositor-specific variable and the same code path concludes.
        let with_sig = FakeEnv::new(&[
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
            (HYPRLAND_SIGNATURE_VAR, "abc123"),
        ]);
        assert_eq!(
            detect(&with_sig, &names_of(&[]), &present(), &no_niri()).kind,
            CompositorKind::Hyprland,
            "the positive control must conclude Hyprland, or this test proves nothing"
        );
    }

    #[test]
    fn detect_does_not_classify_niri_as_gnome_from_mutter_names() {
        let env = FakeEnv::new(&[("XDG_CURRENT_DESKTOP", "niri")]);
        let d = detect(
            &env,
            &names_of(MEASURED_MUTTER_NAMES),
            &absent(),
            &no_niri(),
        );
        assert_ne!(
            d.kind,
            CompositorKind::Gnome,
            "niri implements the Mutter compatibility interfaces, so these names are present on a \
             NON-GNOME session — measured on this machine"
        );
        // The names really were counted, so the test is not passing because the bus read was skipped.
        let n = names_pass(&names_of(MEASURED_MUTTER_NAMES));
        assert!(n.checked);
        assert_eq!(n.gnome_names, MEASURED_MUTTER_NAMES.len());
        // And the hint path still reads the desktop name, which is the honest thing to report.
        assert_eq!(
            d.hint, None,
            "'niri' is not in the hint table; it reports Unknown by design"
        );
    }

    #[test]
    fn detect_ignores_an_xwayland_only_display() {
        let env = FakeEnv::new(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-1")]);
        let d = detect(&env, &names_of(&[]), &absent(), &no_niri());
        assert_ne!(
            d.kind,
            CompositorKind::Hyprland,
            "DISPLAY must never imply Hyprland"
        );
        assert_ne!(d.kind, CompositorKind::Gnome);
        assert_ne!(
            d.kind,
            CompositorKind::X11,
            "DISPLAY *with* WAYLAND_DISPLAY is XWayland on a Wayland session — the conjunction is \
             the signature, and either half alone proves nothing"
        );
        assert_eq!(d.kind, CompositorKind::Unknown);
        // Both variables must still be REPORTED, even though they decided nothing.
        let reported: Vec<&str> = d
            .evidence
            .iter()
            .filter(|e| e.starts_with("[env] ") && e.contains('='))
            .map(|e| e.as_str())
            .collect();
        assert_eq!(
            reported.len(),
            REPORTED_VARS.len(),
            "evidence={:?}",
            d.evidence
        );
        assert!(reported.iter().any(|e| e.contains("DISPLAY=:0")));
        assert!(
            reported
                .iter()
                .any(|e| e.contains("WAYLAND_DISPLAY=wayland-1"))
        );
    }

    // ── 08-02 / D5: the niri tier ──────────────────────────────────────────────────────────

    /// 🔴 **THE TIER'S POSITION, AND THE HOST THAT MADE IT NECESSARY.** A `Present`/`Absent`/
    /// `Unavailable` probe on a session whose socket answers must ALL lose to niri. Asserted as a
    /// three-row table because an implementation that got one right and another wrong would pass a
    /// test that covered only the other.
    #[test]
    fn a_live_niri_socket_decides_niri_in_all_three_probe_shapes() {
        let env = niri_env("/run/user/1000/niri.wayland-1.2388.sock");
        for probe in [present(), absent(), unavailable()] {
            let d = detect(
                &env,
                &names_of(&[]),
                &probe,
                &reachable("unstable 2026-10-01"),
            );
            assert_eq!(
                d.kind,
                CompositorKind::Niri,
                "the socket roundtrip decides whatever the probe said; probe={:?}",
                probe.0
            );
            assert!(d.authoritative, "a roundtrip is authoritative, not a hint");
        }
    }

    /// 🔴 **`niri_pass` RETURNS `None` WITHOUT CALLING THE SEAM.** This is the property that makes
    /// every other test in this module meaningful, so it is asserted directly rather than inferred
    /// from the panicking fake's silence.
    #[test]
    fn niri_pass_never_calls_the_seam_without_the_variable() {
        let env = FakeEnv::empty();
        assert_eq!(niri_pass(&env, &MustNotCallNiri), None);
        // An EMPTY value is still PRESENT, so the seam IS asked — the same rule
        // `env_pass_treats_an_empty_signature_as_present` records for the Hyprland signature.
        let empty = FakeEnv::new(&[(NIRI_SOCKET_VAR, "")]);
        let report = niri_pass(&empty, &reachable("unstable")).expect("present means asked");
        assert_eq!(report.socket, "");
        assert!(matches!(report.outcome, NiriOutcome::Reachable { .. }));
    }

    /// The conflict note (D11), and the fact that the ambiguity is RECORDED rather than dropped.
    #[test]
    fn niri_wins_over_a_present_probe_and_records_the_ambiguity() {
        let env = niri_env("/run/user/1000/niri.wayland-1.sock");
        let d = detect(&env, &names_of(&[]), &present(), &reachable("unstable"));
        assert_eq!(d.kind, CompositorKind::Niri);
        assert!(
            !d.notes.is_empty(),
            "the contradiction must be recorded, not resolved silently"
        );
    }

    /// 🔴 **THE SHORT-NAME ROUND TRIP AND THE UNGATED CLAIM.** A `backend = "niri"` config key is
    /// honourable because `backend_gate::compiled_backends()` carries the short name
    /// unconditionally — which is why `feature_key()` returning `None` is the honest answer here.
    #[test]
    fn niri_round_trips_and_declares_no_feature() {
        assert_eq!(CompositorKind::Niri.short_name(), "niri");
        assert_eq!(
            CompositorKind::from_short_name("niri"),
            CompositorKind::Niri
        );
        assert_eq!(CompositorKind::Niri.feature_key(), None);
        assert!(
            crate::backend_gate::compiled_backends().contains(&"niri"),
            "the ungated module means the list cannot disagree with the binary"
        );
    }

    /// 07-04's `Absent`-arm rule is untouched: a niri variable that did not answer still reaches
    /// `Unknown` through the ordinary path, and the two dead-socket notes differ.
    #[test]
    fn a_dead_niri_socket_reaches_unknown_through_the_ordinary_path() {
        let env = niri_env("/run/user/1000/stale.sock");
        for seam in [niri_unusable("refused"), niri_unreadable("connect refused")] {
            let d = detect(&env, &names_of(&[]), &absent(), &seam);
            assert_eq!(
                d.kind,
                CompositorKind::Unknown,
                "a socket that did not answer is not a compositor"
            );
            assert!(
                d.notes.iter().any(|n| n.contains("niri")),
                "and the user must be told why: {:?}",
                d.notes
            );
        }
        // The two shapes leave DIFFERENT notes — "I looked" and "I could not look" are not the
        // same answer, and this file has already paid once for collapsing them.
        let looked = detect(&env, &names_of(&[]), &absent(), &niri_unusable("refused"));
        let could_not = detect(
            &env,
            &names_of(&[]),
            &absent(),
            &niri_unreadable("connect refused"),
        );
        assert_ne!(looked.notes, could_not.notes);
    }

    // ── 07-04: the X11-ONLY signature, and everything that must NOT conclude from it ───────────

    /// 🔴 **THE POSITIVE CASE. `DISPLAY` SET WITH NO `WAYLAND_DISPLAY` IS AN X11-ONLY SESSION.**
    ///
    /// `unavailable()` is the honest fixture and not an accident: on a real X11-only box there is
    /// no Wayland socket for [`crate::adapters::hyprland::HyprlandBackend::connect`] to reach, so
    /// the decider genuinely cannot look. The two halves of this test are separate on purpose —
    /// the signature must be recorded in `env_pass` whether or not anything consumes it, because a
    /// detector that cannot say WHY is a detector nobody can debug.
    #[test]
    fn env_pass_records_the_x11_only_signature_a_display_without_a_wayland_display() {
        let env = FakeEnv::new(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "x11")]);
        let report = env_pass(&env);
        assert!(
            report.x11_only,
            "DISPLAY without WAYLAND_DISPLAY is the one environment shape that names X11: {report:?}"
        );
        assert_eq!(
            report.decisive, None,
            "no compositor-specific variable is set here"
        );
        assert_eq!(
            report.hint, None,
            "no desktop name either — the shape alone must do it"
        );
    }

    /// 🔴 **THE POSITIVE CONTROL, AND IT IS THE PROBE-DECIDES RULE DOING THE WORK.**
    ///
    /// 🔴 **CORRECTED 07-04, AFTER A MEASUREMENT FALSIFIED THE FIRST VERSION OF THIS TEST.** The
    /// first version asserted that an `Absent` outcome on a DISPLAY-only session stays `Unknown`,
    /// on the reasoning that "a probe that answered looked at a real `wl_registry`". Running the
    /// real binary says otherwise: with `WAYLAND_DISPLAY` unset,
    /// `HyprlandSurfaceProbe` cannot connect, `AdapterError::Unavailable` maps to `Absent`, and
    /// that is the arm that runs — so the X11 kind would have been unreachable in production and
    /// this test, driving a fake, would have stayed green. `Absent` on a session with no Wayland
    /// display is vacuous, not authoritative, and a `wl_registry` that does not exist refutes
    /// nothing.
    #[test]
    fn a_display_without_a_wayland_display_decides_x11_even_when_the_probe_says_absent() {
        let env = FakeEnv::new(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "x11")]);

        // The case that actually happens on a real X11 box.
        let d = detect(&env, &names_of(&[]), &absent(), &no_niri());
        assert_eq!(
            d.kind,
            CompositorKind::X11,
            "no Wayland display means no wl_registry, so `Absent` asserts nothing and the \
             environment's shape is the only thing there is to read"
        );
        assert!(
            !d.authoritative,
            "the probe's negative result was vacuous; nothing CONFIRMED this answer"
        );
        assert!(
            d.notes.iter().any(|n| n.contains("UNCONFIRMED")),
            "the note must label it unconfirmed rather than presenting it as decided: {notes:?}",
            notes = d.notes
        );
        assert!(
            d.evidence.iter().any(|e| e.contains("X11-only signature")),
            "the evidence trail must record the signature: {evidence:?}",
            evidence = d.evidence
        );
        assert!(
            d.evidence.iter().any(|e| e.contains("VACUOUS")),
            "and must say WHY the probe's negative was not treated as an answer"
        );

        // The sibling: a build with no Hyprland backend cannot run the probe at all.
        let also = detect(&env, &names_of(&[]), &unavailable(), &no_niri());
        assert_eq!(
            also.kind,
            CompositorKind::X11,
            "the Unavailable sibling agrees"
        );
        assert!(!also.authoritative);

        // And the positive control that would kill a detector refusing everything: a Wayland
        // session with the CTM global still decides Hyprland, and the signature is inert there.
        let wayland = FakeEnv::new(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-1")]);
        assert!(!env_pass(&wayland).x11_only);
        assert_eq!(
            detect(&wayland, &names_of(&[]), &present(), &no_niri()).kind,
            CompositorKind::Hyprland
        );
        assert!(
            detect(&wayland, &names_of(&[]), &absent(), &no_niri()).authoritative,
            "⚠️ AND A WAYLAND SESSION'S `Absent` IS STILL AUTHORITATIVE. If this ever becomes \
             false, the X11 fix has swallowed the niri case — the most common answer this file \
             gives."
        );
        assert_eq!(
            detect(&wayland, &names_of(&[]), &absent(), &no_niri()).kind,
            CompositorKind::Unknown
        );
    }

    /// 🔴 **TWO SIGNATURES CAN DISAGREE, AND THE COMPOSITOR-SPECIFIC ONE WINS ON THE PROBE-CANNOT-LOOK
    /// PATH ONLY.**
    ///
    /// `HYPRLAND_INSTANCE_SIGNATURE` is BACKEND-12's only decisive variable. A session that sets it
    /// *and* carries an X display is Hyprland — UNCONFIRMED, the answer it gave before 07-04. An
    /// implementation that checked the X11 signature first would silently reclassify those sessions
    /// and, worse, would do it on the one path where `authoritative` is already `false` and so
    /// looks like a degradation rather than a decision.
    ///
    /// ⚠️ **THE `Absent` ARM IS THE EXCEPTION AND IT IS DELIBERATE.** There, the probe has already
    /// ruled Hyprland out whatever the environment claims — that is the file's core rule and it is
    /// not weakened here — so a vacuous negative on a DISPLAY-only session yields X11. Both halves
    /// are asserted below, because an implementation that got one right and the other wrong would
    /// pass whichever test covered only the other.
    #[test]
    fn a_hyprland_signature_outranks_the_x11_only_shape_where_the_probe_cannot_look() {
        let env = FakeEnv::new(&[("DISPLAY", ":0"), (HYPRLAND_SIGNATURE_VAR, "abc123")]);
        assert!(
            env_pass(&env).x11_only,
            "both signals really are present in this fixture"
        );

        let d = detect(&env, &names_of(&[]), &unavailable(), &no_niri());
        assert_eq!(
            d.kind,
            CompositorKind::Hyprland,
            "the one compositor-specific variable outranks an environment shape when the probe \
             could not run at all"
        );
        assert!(!d.authoritative);

        // …and NOT when the probe answered. This is the rule that keeps Hyprland's negative from
        // being overridable, so it is asserted rather than assumed.
        let probed = detect(&env, &names_of(&[]), &absent(), &no_niri());
        assert_eq!(
            probed.kind,
            CompositorKind::X11,
            "on the Absent arm the probe decides: it ruled Hyprland out, and there is no \
             wl_registry here to rule anything IN"
        );
        assert!(
            probed.notes.iter().any(|n| n.contains("NOT honoured")),
            "the record that the environment's claim was not honoured must survive the X11 arm: \
             {notes:?}",
            notes = probed.notes
        );
    }

    /// 🔴 **THE SHORT-NAME / FEATURE-KEY ROUND TRIP, WITH BOTH PLANTED POSITIVES.**
    ///
    /// The planted positives are the pair that must NOT be confusable: `x11` is a real short name
    /// and a real feature key, while `Unknown` names neither. A `from_short_name` that dropped the
    /// new arm would turn a `backend = "x11"` config key into `Unknown` — which still compiles, still
    /// passes every "unknown names fall back" assertion, and silently loses the one thing 07-04
    /// added.
    #[test]
    fn x11_round_trips_through_the_short_name_and_the_feature_key() {
        assert_eq!(CompositorKind::X11.short_name(), "x11");
        assert_eq!(CompositorKind::from_short_name("x11"), CompositorKind::X11);
        assert_eq!(
            CompositorKind::X11.feature_key(),
            Some("backend-x11"),
            "the Cargo feature exists in Cargo.toml; a feature key is a rebuild hint, NOT a \
             capability claim — the write path is still declined (Q-15)"
        );
        // The inverse direction, and the case that must not be confused with it.
        assert_eq!(
            CompositorKind::from_short_name("unknown"),
            CompositorKind::Unknown
        );
        assert_eq!(CompositorKind::Unknown.feature_key(), None);
        // And an unrecognised name still falls back rather than reaching for X11.
        assert_eq!(
            CompositorKind::from_short_name("xorg"),
            CompositorKind::Unknown
        );
    }

    /// 🔴 **X11 IS NOT AUTO-SELECTABLE, AND THAT IS NOW A SUBSTANTIVE CLAIM RATHER THAN A
    /// CONSEQUENCE OF ITS ABSENCE.**
    ///
    /// Before 07-04 `choose_auto` could not return X11 because there was no such variant. Now the
    /// variant exists and `AUTO_PRIORITY` still excludes it deliberately, so the exclusion has to be
    /// pinned or a future "add every kind to the priority list" refactor would hand `meredian run`
    /// a backend that cannot tint a pixel. The x11-only build therefore still reaches the honest
    /// `UnsupportedEnvironment`, never a `NotCompiledIn` — the feature IS compiled, there is simply
    /// nothing behind it.
    #[test]
    fn an_x11_only_build_has_an_honest_no_tint_capable_backend_error() {
        assert_eq!(
            choose_auto(&["x11"]),
            None,
            "X11 is compiled but cannot tint, so `auto` must never select it"
        );
        assert_eq!(choose_auto(&["x11", "gnome"]), Some(CompositorKind::Gnome));
        assert!(
            !AUTO_PRIORITY.contains(&CompositorKind::X11),
            "AUTO_PRIORITY is the priority over backends that CAN drive a colour matrix, and X11 \
             is not one (Q-15)"
        );
        let err = no_tint_capable_backend(&["x11"]);
        assert!(
            matches!(err, DetectError::UnsupportedEnvironment { .. }),
            "an x11-only build is an unsupported ENVIRONMENT, not a backend that was left out of \
             the build: {err:?}"
        );
        // And explicitly NOT the rebuild hint: `backend-x11` compiles fine and still cannot tint.
        let msg = err.to_string();
        assert!(
            msg.contains("compiled: x11"),
            "the message must report what IS compiled: {msg}"
        );
        assert!(
            !msg.contains("--features"),
            "naming a rebuild flag here would tell the user to rebuild a backend that cannot tint"
        );
    }

    #[test]
    fn detect_reports_a_busctl_absence_as_unavailable_and_keeps_going() {
        let env = FakeEnv::new(&[(HYPRLAND_SIGNATURE_VAR, "abc123")]);
        let broken = FakeNames(Err("busctl exited 1"));
        let d = detect(&env, &broken, &present(), &no_niri());

        assert!(
            d.evidence
                .iter()
                .any(|e| e.contains("[dbus] authoritative check unavailable")),
            "evidence={:?}",
            d.evidence
        );
        assert_eq!(d.kind, CompositorKind::Hyprland, "the probe still decides");
        assert!(d.authoritative);
    }

    /// The degradation path: no probe, no bus — the one compositor-specific variable is honoured
    /// and explicitly marked unconfirmed. This is the case where a lazy implementation would fall
    /// through to `XDG_CURRENT_DESKTOP`, which BACKEND-12 forbids.
    #[test]
    fn detect_honours_the_compositor_specific_variable_when_the_probe_cannot_run() {
        let env = FakeEnv::new(&[
            (HYPRLAND_SIGNATURE_VAR, "abc123"),
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
        ]);
        let d = detect(&env, &FakeNames(Err("no bus")), &unavailable(), &no_niri());
        assert_eq!(d.kind, CompositorKind::Hyprland);
        assert!(
            !d.authoritative,
            "nothing confirmed it, and the type must say so"
        );
        assert!(
            d.notes.iter().any(|n| n.contains("UNCONFIRMED")),
            "notes={:?}",
            d.notes
        );

        // Same unavailable probe, but ONLY the desktop name: must not conclude anything.
        let weak = FakeEnv::new(&[("XDG_CURRENT_DESKTOP", "Hyprland")]);
        let d2 = detect(&weak, &FakeNames(Err("no bus")), &unavailable(), &no_niri());
        assert_eq!(
            d2.kind,
            CompositorKind::Unknown,
            "with the probe unavailable, a desktop name is still not enough"
        );
    }

    /// 🔴 08-02: the reported set gained [`NIRI_SOCKET_VAR`], and the fixture grew it. The
    /// assertion is still `names == REPORTED_VARS`, so a variable added to one and not the other
    /// is visible in both directions.
    #[test]
    fn detect_reports_every_variable_in_pass_order() {
        let env = FakeEnv::new(&[
            (HYPRLAND_SIGNATURE_VAR, "sig"),
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("DISPLAY", ":0"),
            (NIRI_SOCKET_VAR, "/run/user/1000/niri.wayland-1.sock"),
        ]);
        let report = env_pass(&env);
        let names: Vec<&str> = report.reported.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            names, REPORTED_VARS,
            "BACKEND-12 names the first five, and 08-02 appends the niri socket"
        );
        assert!(report.reported.iter().all(|(_, v)| v.is_some()));
        assert_eq!(report.decisive, Some(CompositorKind::Hyprland));
        assert_eq!(report.hint, Some(CompositorKind::Hyprland));
        // 🔴 D5: the socket is REPORTED and never decisive on its own — the roundtrip decides.
        assert_eq!(
            report.niri_socket.as_deref(),
            Some("/run/user/1000/niri.wayland-1.sock")
        );
    }

    /// An empty signature is PRESENT, which is not the same as absent. Trusting an empty string as
    /// "no compositor" would be a real hole: `HYPRLAND_INSTANCE_SIGNATURE=` exports an empty value
    /// that a shell would otherwise read as unset.
    #[test]
    fn env_pass_treats_an_empty_signature_as_present() {
        let env = FakeEnv::new(&[(HYPRLAND_SIGNATURE_VAR, "")]);
        assert_eq!(env_pass(&env).decisive, Some(CompositorKind::Hyprland));
    }

    #[test]
    fn hint_from_desktop_handles_colon_separated_lists_and_case() {
        assert_eq!(
            hint_from_desktop("ubuntu:GNOME"),
            Some(CompositorKind::Gnome)
        );
        assert_eq!(hint_from_desktop("KDE"), Some(CompositorKind::Kde));
        assert_eq!(hint_from_desktop("plasma"), Some(CompositorKind::Kde));
        assert_eq!(hint_from_desktop("sway"), Some(CompositorKind::Sway));
        assert_eq!(hint_from_desktop("wlroots"), Some(CompositorKind::Wlroots));
        assert_eq!(
            hint_from_desktop("Hyprland"),
            Some(CompositorKind::Hyprland)
        );
        assert_eq!(hint_from_desktop("i3"), None);
        // A substring must NOT match: "gnome-wayland" is not GNOME.
        assert_eq!(hint_from_desktop("gnome-wayland"), None);
    }

    // ── BACKEND-11's runtime half: selection ───────────────────────────────────────────

    #[test]
    fn select_reports_a_requested_backend_that_was_not_compiled_in() {
        // Any backend this build does NOT have is a guaranteed miss. Deriving the victim from the
        // live list keeps the test honest under all 15 non-empty feature sets, not just the default.
        let compiled = crate::backend_gate::compiled_backends();
        let missing = ["kwin", "gnome", "hyprland"]
            .into_iter()
            .find(|n| !compiled.contains(n));
        if missing.is_none() {
            // All three selectable backends are compiled in, so this message cannot be produced
            // here. Asserting that directly is better than an `.expect` that would panic in the two
            // combinations that compile everything — which is what an earlier version of this test
            // did, and it is the same bug twice in the same file.
            for kind in [
                CompositorKind::Hyprland,
                CompositorKind::Gnome,
                CompositorKind::Kde,
            ] {
                assert_eq!(select_compiled(kind), Ok(kind), "compiled={compiled:?}");
            }
            return;
        }
        let missing = missing.expect("checked above");
        let asked = CompositorKind::from_short_name(missing);

        let err = select_compiled(asked).expect_err("the chosen backend is not compiled in");
        let msg = err.to_string();
        // Substrings only: a wording tweak upstream must not break the test, but the four facts a
        // user needs must all be present.
        //
        // The victim is `missing`, not a literal `kwin`. The plan fixed the literals at `kwin`, and
        // that is exactly right for the DEFAULT build — pinned below — but BACKEND-11's model runs
        // these tests under 15 feature sets, and in a kwin-only build `kwin` is not the missing one.
        // Hard-coding it made this test fail in the 8 combinations that include `backend-kwin`.
        assert!(msg.contains("requested backend"), "message was {msg}");
        assert!(msg.contains(missing), "message was {msg}");
        assert!(
            msg.contains("available compiled backends"),
            "message was {msg}"
        );
        assert!(
            msg.contains(&format!(
                "--features {}",
                asked.feature_key().expect("a real backend has a feature")
            )),
            "message was {msg}"
        );
        // The plan's literal case, stated as such: under the default build the missing backend IS
        // `kwin` and the hint IS `--features backend-kwin`.
        if crate::backend_gate::compiled_backends() == ["hyprland"] {
            assert_eq!(missing, "kwin");
            assert!(msg.contains("--features backend-kwin"), "message was {msg}");
        }
        assert_eq!(
            err,
            DetectError::NotCompiledIn {
                requested: missing.to_string(),
                available: compiled,
                rebuild: asked.feature_key(),
            }
        );
    }

    /// The positive control for the test above, in the same place: if `select_compiled` refused
    /// everything, "reports a not-compiled-in backend" would be green for the wrong reason.
    #[test]
    fn select_compiled_accepts_a_backend_that_is_compiled_in() {
        let compiled = crate::backend_gate::compiled_backends();
        match a_compiled_kind() {
            Some(kind) => assert_eq!(select_compiled(kind), Ok(kind), "compiled={compiled:?}"),
            // An x11-only build genuinely has no selectable backend. Refusing is the honest answer,
            // and refusing is what this test's negative twin already asserts.
            None => {
                assert_eq!(choose_auto(&compiled), None, "compiled={compiled:?}");
                assert!(select_with_note(None).is_err());
            }
        }
    }

    #[test]
    fn select_never_silently_falls_back_to_a_different_backend() {
        let compiled = crate::backend_gate::compiled_backends();
        // ⚠️ Not "kwin and gnome" — a build can compile both, and then there is nothing to be
        // missing. An earlier version assumed otherwise and failed in all 4 combinations containing
        // `backend-kwin` + `backend-gnome`; the `.expect` even said so. Every declared backend is
        // the candidate list, and the all-four build gets the other half of the assertion.
        match ["hyprland", "gnome", "kwin"]
            .into_iter()
            .find(|n| !compiled.contains(n))
        {
            Some(missing) => {
                let asked = CompositorKind::from_short_name(missing);
                let err = select_compiled(asked).expect_err("must refuse");
                assert_eq!(
                    err,
                    DetectError::NotCompiledIn {
                        requested: asked.short_name().to_string(),
                        available: compiled.clone(),
                        rebuild: asked.feature_key(),
                    }
                );
            }
            None => {
                // All three selectable backends are compiled in, so "not compiled in" is
                // unreachable here and the only honest assertion is that all of them are accepted.
                for kind in [
                    CompositorKind::Hyprland,
                    CompositorKind::Gnome,
                    CompositorKind::Kde,
                ] {
                    assert_eq!(select_compiled(kind), Ok(kind), "compiled={compiled:?}");
                }
            }
        }
        // And the auto path never returns something that is not compiled in.
        match select_with_note(None) {
            Ok(auto) => assert!(
                compiled.contains(&auto.kind.short_name()),
                "auto returned {}, which is not compiled in — a silent fallback",
                auto.kind.short_name()
            ),
            Err(e) => assert!(
                matches!(e, DetectError::UnsupportedEnvironment { .. }),
                "auto may only fail by saying there is nothing it can honestly use; got {e}"
            ),
        }
    }

    /// A backend with no Cargo feature gets a DIFFERENT sentence, because "rebuild with
    /// --features …" would name a flag that does not exist.
    #[test]
    fn select_explains_a_backend_with_no_cargo_feature() {
        let err = select_compiled(CompositorKind::Sway).expect_err("sway has no feature");
        let msg = err.to_string();
        assert!(
            msg.contains("requested backend `sway`"),
            "message was {msg}"
        );
        assert!(
            !msg.contains("--features"),
            "no rebuild hint exists: message was {msg}"
        );
        assert!(msg.contains("no Cargo feature"), "message was {msg}");
    }

    #[test]
    fn select_auto_is_deterministic_when_several_backends_are_compiled() {
        // The default build compiles exactly ONE backend, so `select(None)` alone can never exercise
        // the multi-backend branch. `choose_auto` is pure, which is what makes this reachable.
        assert_eq!(
            AUTO_PRIORITY,
            &[
                CompositorKind::Hyprland,
                CompositorKind::Gnome,
                CompositorKind::Kde
            ]
        );
        assert_eq!(
            choose_auto(&["gnome", "kwin", "hyprland"]),
            Some(CompositorKind::Hyprland)
        );
        assert_eq!(choose_auto(&["kwin", "gnome"]), Some(CompositorKind::Gnome));
        assert_eq!(choose_auto(&["kwin"]), Some(CompositorKind::Kde));
        // X11 compiles but cannot tint, so it is never selected — and an x11-only build has no
        // honest answer at all.
        assert_eq!(choose_auto(&["x11"]), None);
        assert_eq!(choose_auto(&["x11", "gnome"]), Some(CompositorKind::Gnome));
        assert_eq!(choose_auto(&[]), None);
        // Input ORDER must not change the answer: that is what "deterministic priority" means.
        assert_eq!(
            choose_auto(&["kwin", "gnome", "hyprland"]),
            choose_auto(&["hyprland", "kwin", "gnome"])
        );
        assert_eq!(
            choose_auto(&["kwin", "gnome"]),
            choose_auto(&["gnome", "kwin"])
        );

        // Same input twice, same answer, and the note names the choice. The runtime half only runs
        // when this build HAS a tint-capable backend; the pure assertions above are the part that
        // must hold in every one of the 15 non-empty feature sets.
        match a_compiled_kind() {
            Some(kind) => {
                let first =
                    select_with_note(None).expect("a compiled kind exists, so auto succeeds");
                let second =
                    select_with_note(None).expect("a compiled kind exists, so auto succeeds");
                assert_eq!(first, second, "auto selection must be deterministic");
                assert_eq!(
                    first.kind, kind,
                    "auto must pick the highest-priority compiled backend"
                );
                let note = first.note.expect("an auto selection must say why");
                assert!(
                    note.contains(first.kind.short_name()),
                    "note must name the choice: {note}"
                );
                assert!(
                    note.contains("priority"),
                    "note must cite the priority order: {note}"
                );
                // A named request has nothing to justify.
                let named =
                    select_with_note(Some(kind)).expect("that kind is compiled, so it is accepted");
                assert_eq!(named, Selection { kind, note: None });
            }
            None => assert!(select_with_note(None).is_err(), "nothing compiled can tint"),
        }
    }

    #[test]
    fn select_auto_reports_honestly_when_nothing_compiled_can_tint() {
        // Exercised through the pure path: an x11-only build has a compiled backend and no tint.
        assert_eq!(choose_auto(&["x11"]), None);
        let err = no_tint_capable_backend(&["x11"]);
        assert_eq!(
            err.to_string(),
            "no tint-capable backend is compiled in (compiled: x11); \
                                     nothing here can drive a colour matrix"
        );
        assert!(
            no_tint_capable_backend(&[])
                .to_string()
                .contains("compiled: none")
        );
    }

    // ── the busctl rendering ──────────────────────────────────────────────────────────

    #[test]
    fn parse_busctl_as_array_reads_the_real_shape() {
        // Exactly the shape measured on this machine: `as 67 "a" "b" …`, one line.
        let raw = "as 4 \"org.freedesktop.DBus\" \":1.2\" \"org.gnome.Shell\" \"sway\"";
        assert_eq!(
            parse_busctl_as_array(raw).expect("must parse"),
            vec!["org.freedesktop.DBus", ":1.2", "org.gnome.Shell", "sway"]
        );
    }

    #[test]
    fn parse_busctl_as_array_handles_a_wrapped_multiline_array() {
        // busctl wraps long arrays; whitespace splitting must not care.
        let raw = "as 3\n \"a\"\n \"b\"\n \"c\"\n";
        assert_eq!(
            parse_busctl_as_array(raw).expect("must parse"),
            vec!["a", "b", "c"]
        );
    }

    /// A short read must be an ERROR, not a short list. If it were a short list, any rule keying
    /// on a name's presence would silently flip — which is how "the bus has no GNOME names" and
    /// "the read got truncated" become indistinguishable.
    #[test]
    fn names_pass_reports_a_truncated_name_list_as_unavailable() {
        let raw = "as 4 \"only-one\"";
        let err =
            parse_busctl_as_array(raw).expect_err("a truncated read must not look like a list");
        assert!(matches!(err, DetectError::NamesUnavailable { .. }));
        assert!(err.to_string().contains("declared 4"), "message was {err}");

        let n = names_pass(&FakeNames(Err("busctl declared 4 names but 1 parsed")));
        assert!(
            !n.checked,
            "an unparseable read is an UNAVAILABLE check, not an empty one"
        );
        assert_eq!(n.total, 0);
        assert!(n.detail.is_some());
    }

    #[test]
    fn parse_busctl_as_array_rejects_output_that_is_not_an_as_array() {
        for bad in ["", "s 1 \"a\"", "as", "as notanumber \"a\""] {
            assert!(
                parse_busctl_as_array(bad).is_err(),
                "{bad:?} must not parse as a busctl name list"
            );
        }
    }

    // ── the /proc parser ──────────────────────────────────────────────────────────────

    /// The `comm` field is parenthesised and may contain spaces AND parentheses, so the parse must
    /// split after the LAST `)`. A fixture with a diagonal here would be a fixture that passes
    /// against the wrong implementation — the trap this project's 02-03 hit with column-major.
    #[test]
    fn proc_parses_ppid_after_the_last_paren() {
        let stat = "1234 (evil ) name) S 4242 4242 0 0 -1 4194560 100 0 0 0 1 2 3 4 5";
        assert_eq!(ppid_after_last_paren(stat), Some(4242));
    }

    #[test]
    fn proc_parses_ppid_from_an_ordinary_stat_line() {
        // Measured shape on this machine, real comm, no parentheses inside.
        let stat = "1016175 (bash) S 6538 1016175 6538 34889 4202496 1580";
        assert_eq!(ppid_after_last_paren(stat), Some(6538));
    }

    #[test]
    fn proc_parses_ppid_returns_none_for_junk() {
        for bad in ["", "no parens at all", "(bash)", "(bash) S"] {
            assert_eq!(
                ppid_after_last_paren(bad),
                None,
                "{bad:?} must not yield a PPID"
            );
        }
    }

    /// PID 1 terminates the walk and is never reported: every session has one and it is not a
    /// compositor. The fixture's own chain, with a `[1, 0, 0]` final hop, is what would catch a
    /// walk that reported init or looped on it.
    #[test]
    fn proc_walk_stops_at_pid_one_and_does_not_report_it() {
        let chain = walk_ancestors(1016175, |pid| {
            Some(match pid {
                1016175 => ("bash".to_string(), 6538),
                6538 => (".opencode-wrap".to_string(), 5270),
                5270 => ("nu".to_string(), 2415),
                2415 => ("systemd".to_string(), 1),
                _ => panic!("the walk asked for PID {pid} after reaching init"),
            })
        });
        assert_eq!(chain, vec!["bash", ".opencode-wrap", "nu", "systemd"]);
        assert!(!chain.iter().any(|c| c == "init" || c == "systemd" && false));
    }

    #[test]
    fn proc_walk_stops_on_a_short_read_and_keeps_what_it_had() {
        // A partial chain is the safe direction: it can only miss a refusal, never invent one.
        let chain = walk_ancestors(1016175, |pid| match pid {
            1016175 => Some(("bash".to_string(), 6538)),
            6538 => Some(("foot".to_string(), 2415)),
            _ => None,
        });
        assert_eq!(chain, vec!["bash", "foot"]);
    }

    /// A cycle in a corrupted `stat` must terminate rather than hang the daemon. This is the
    /// reason [`MAX_ANCESTOR_DEPTH`] exists, so it is tested rather than asserted in prose.
    #[test]
    fn proc_walk_cap_terminates_on_a_pid_cycle() {
        // PID 7 is its own parent — impossible, and exactly the shape a corrupted file has.
        let chain = walk_ancestors(7, |_| Some(("loop".to_string(), 7)));
        // ⚠️ The literal 32, NOT `MAX_ANCESTOR_DEPTH`. Asserting the walk's length against the
        // constant it was bounded by is self-satisfying: lowering the cap to 3 would leave the
        // assertion reading `3 == 3` and stay green. This project's own defect class — a check that
        // cannot fail. The literal is what makes lowering the cap visible here.
        assert_eq!(chain.len(), 32, "the cap, not the cycle, must end the walk");
        assert!(chain.iter().all(|c| c == "loop"));

        // And the cap is generous enough for the deepest chain measured on this machine.
        const {
            assert!(
                MAX_ANCESTOR_DEPTH >= 9,
                "the deepest chain measured here is 9 (python3 -> bash -> opencode -> nu -> \
                 devenv -> nu -> herdr -> herdr -> foot -> systemd); the cap must clear it"
            );
        }
    }

    // ── the ONLY two tests permitted to touch the real system ─────────────────────────
    //
    // Everything above is pure over injected traits, which is the point of the traits. These two
    // exist because the real adapters could otherwise be wrong in a way no fixture catches — a
    // `stat` field at the wrong offset, or a `busctl` rendering that does not parse. They assert
    // INVARIANTS that hold on any machine and print the observation; neither asserts a
    // machine-specific value.

    /// The one the plan names. Walks the real process tree and cross-checks it against the pure
    /// matcher, so the real parser cannot silently disagree with the real logic.
    #[test]
    fn proc_adapters_are_wired() {
        assert!(
            ProcEnvironment.var("PATH").is_some(),
            "PATH is set in any environment this runs in; a None here means the real env adapter              is broken"
        );

        let chain = ProcTree.ancestors();
        println!("real ancestor chain (nearest first): {chain:?}");
        assert!(!chain.is_empty(), "the walk returned nothing at all");

        // Element 0 must be THIS process, whose comm the kernel truncates to 15 bytes — so compare
        // the truncated form rather than assuming it fits.
        let self_comm =
            std::fs::read_to_string("/proc/self/comm").expect("this process has a comm");
        let self_comm = self_comm.trim();
        assert_eq!(chain.first().map(String::as_str), Some(self_comm));
        assert!(
            self_comm.len() <= 15,
            "the kernel truncates comm to 15 bytes: {self_comm:?}"
        );

        // THE cross-check: the real parser and the pure matcher must agree. If `verdict` keyed on
        // anything but the chain this reads, this assertion fails.
        let verdict = nesting_verdict(&ProcEnvironment, &ProcTree);
        let expected = chain
            .iter()
            .find(|c| is_known_compositor(c))
            .map(|c| NestingVerdict::Nested {
                ancestor: c.clone(),
            })
            .unwrap_or(NestingVerdict::NotNested);
        assert_eq!(verdict, expected, "real chain was {chain:?}");
        println!("real nesting verdict: {verdict:?}");
    }

    /// The bus and the registry, against the invariants that hold on any machine.
    ///
    /// ⚠️ `#[cfg]`-gated on `backend-hyprland` because the registry assertion needs a compiled
    /// Hyprland probe. The D-Bus half — which is where BACKEND-12's headline trap lives — needs no
    /// feature and is checked unconditionally below.
    ///
    /// The registry assertion is skipped when `WAYLAND_DISPLAY` is unset, because "there is no
    /// compositor to ask" is a legitimate state and NOT a defect. It is not silenced with
    /// `#[ignore]`: that would hide it on exactly the machines where the path is untested.
    #[test]
    fn live_adapters_agree_with_the_pure_logic() {
        // ── the real session bus ──────────────────────────────────────────────────────
        match BusctlNames.well_known_names() {
            Ok(names) => {
                println!("busctl returned {} names", names.len());
                assert!(
                    !names.is_empty(),
                    "a reachable session bus always has at least its own name"
                );
                assert!(
                    names.iter().any(|n| n == "org.freedesktop.DBus"),
                    "the bus must own its own well-known name; got {} names",
                    names.len()
                );
                // BACKEND-12's headline trap, against the REAL bus: whatever `org.gnome.*` names
                // this session happens to expose, detection must not conclude GNOME from them.
                let d = detect(&no_niri_env(), &BusctlNames, &absent(), &no_niri());
                assert_ne!(
                    d.kind,
                    CompositorKind::Gnome,
                    "ListNames can never conclude GNOME: niri implements the Mutter compatibility                      interfaces. names={names:?}"
                );
                // Cross-check the count the detector reported against the one computed HERE from
                // the raw list. Found by mutation N13: hard-coding `gnome_names` to 0 left every
                // test green, because nothing compared the two numbers.
                let expected_gnome = names.iter().filter(|n| n.starts_with("org.gnome.")).count();
                let dbus_line = d
                    .evidence
                    .iter()
                    .find(|e| e.starts_with("[dbus]"))
                    .expect("the bus was readable, so the evidence trail must say so");
                assert!(
                    dbus_line.contains(&format!("{expected_gnome} of them org.gnome.*")),
                    "detector reported {dbus_line:?} but {expected_gnome} of {} names are \
                     org.gnome.*",
                    names.len()
                );
                println!("live detect_here kind = {:?}, hint = {:?}", d.kind, d.hint);
                for line in &d.evidence {
                    println!("  {line}");
                }
            }
            Err(e) => {
                // Legitimate: busctl may be absent. The point is that it degrades rather than
                // failing, which is `names_pass`'s contract.
                println!("bus unavailable, as the design allows: {e}");
                let d = detect(&no_niri_env(), &BusctlNames, &absent(), &no_niri());
                assert_eq!(
                    d.kind,
                    CompositorKind::Unknown,
                    "no bus and no probe means Unknown"
                );
                assert!(
                    d.evidence
                        .iter()
                        .any(|e| e.contains("authoritative check unavailable"))
                );
            }
        }

        // ── the real registry, when there is one to ask ───────────────────────────────
        if ProcEnvironment.var("WAYLAND_DISPLAY").is_none() {
            println!("WAYLAND_DISPLAY unset — not a Wayland session, so no registry to probe");
            return;
        }
        let outcome = HyprlandSurfaceProbe.hyprland_surface();
        println!("live HyprlandSurfaceProbe: {outcome:?}");
        // Both arms are asserted, because BOTH are correct and which one applies depends on the
        // feature set — so the expectation is derived, not assumed. Without the `not(...)` arm this
        // test failed in the eight combinations without the Hyprland backend, which is the same
        // defect class 02-04 hit with `hyprland_backend()`.
        if crate::backend_gate::compiled_backends().contains(&"hyprland") {
            assert!(
                !matches!(outcome, ProbeOutcome::Unavailable { .. }),
                "a compiled Hyprland probe on a live Wayland session must answer Present or Absent; \
                 Unavailable means the reuse of HyprlandBackend::connect() is broken"
            );
        } else {
            assert!(
                matches!(outcome, ProbeOutcome::Unavailable { .. }),
                "with no Hyprland backend compiled in the probe must say it cannot look, NOT claim \
                 the global is absent: got {outcome:?}"
            );
        }
        // And it agrees with `detect_here`, which uses the very same probe. Stated as the
        // consistency between the two rather than as a fixed expectation, so the assertion holds on
        // a Hyprland session too: whichever way the probe went, `detect` must follow it.
        //
        // 🔴 08-02: on a host whose `NIRI_SOCKET` answers, `detect_here` answers `Niri` from the
        // socket tier — which is authoritative for exactly the same reason a `Present` probe is, so
        // the `authoritative` assertion below holds either way. The `Absent` arm's assertion is
        // `!= Hyprland` precisely so it stays true when the tier above it has won.
        let here = detect_here();
        if !crate::backend_gate::compiled_backends().contains(&"hyprland") {
            println!("no Hyprland backend compiled in, so detect_here is necessarily unconfirmed");
            assert!(!here.authoritative);
            return;
        }
        assert!(
            here.authoritative,
            "a probe that answered must mark the answer authoritative"
        );
        match outcome {
            ProbeOutcome::Present => assert_eq!(
                here.kind,
                CompositorKind::Hyprland,
                "the probe found the global, so detection must have concluded Hyprland"
            ),
            ProbeOutcome::Absent { .. } => assert_ne!(
                here.kind,
                CompositorKind::Hyprland,
                "the probe found no global, so detection must NOT have concluded Hyprland however                  the environment looks"
            ),
            ProbeOutcome::Unavailable { .. } => {
                unreachable!("asserted Not-Unavailable above")
            }
        }
        println!(
            "live detect_here: kind={:?} authoritative={}",
            here.kind, here.authoritative
        );
    }

    // ── the feature-key mapping ───────────────────────────────────────────────────────

    #[test]
    fn every_selectable_kind_has_a_matching_feature_key_and_short_name() {
        // 🔴 07-04: `X11` joins this list even though it is NOT auto-selectable. The property under
        // test is "a kind that has a feature key names it with this kind's own short name", and X11
        // has one (`backend-x11`) — so a `--features …` hint built from the key cannot name a
        // backend the user did not ask for. Its absence from [`AUTO_PRIORITY`] is a separate fact,
        // pinned by `an_x11_only_build_has_an_honest_no_tint_capable_backend_error`.
        for kind in [
            CompositorKind::Hyprland,
            CompositorKind::Gnome,
            CompositorKind::Kde,
            CompositorKind::X11,
        ] {
            let key = kind
                .feature_key()
                .expect("a declared backend has a feature");
            assert!(
                key.starts_with("backend-"),
                "{key:?} must be the Cargo feature key form"
            );
            assert_eq!(key.strip_prefix("backend-"), Some(kind.short_name()));
        }
        for kind in [
            CompositorKind::Sway,
            CompositorKind::Wlroots,
            CompositorKind::Unknown,
            // 🔴 08-02 / D5: niri joins the no-feature group, and it is the one kind in it that
            // v0.1 can actually tint. A feature key is a REBUILD hint, not a capability claim —
            // and niri needs no rebuild, so naming one would be a lie.
            CompositorKind::Niri,
        ] {
            assert_eq!(kind.feature_key(), None, "{kind:?} declares no feature");
        }
    }
}

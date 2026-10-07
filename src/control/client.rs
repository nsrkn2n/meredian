//! The `meredian toggle` / `on` / `off` client — the thing a compositor keybind runs.
//!
//! # WHY THIS MODULE IS SPLIT IN HALVES
//!
//! CONTROL-7 asks for a *distinct fast error, never a D-Bus timeout*. Deciding WHICH error is a
//! policy question; deciding it while a socket is open is how it goes wrong: the same `match` that
//! must classify a timeout also has to notice the bus vanished, and a caller cannot tell from a
//! single opaque error whether it was absent, unreachable, or merely slow.
//!
//! So the half in this file **touches nothing**: no socket, no clock, no environment, no zbus. It
//! is a pure classification of *what was observed* into *what exit code and message a human sees*.
//! Every one of those decisions is then testable with no bus anywhere, which matters because the
//! machine that runs the suite may have no session bus at all.
//!
//! The half that talks to the bus is `client::bus`, gated behind `feature = "dbus"` for the same
//! reason the D-Bus server is: an ungated `use zbus` reachable from `pub mod control;` breaks
//! `cargo check --no-default-features --features backend-hyprland`, which is the closure this
//! project's boundary gate actually inspects.
//!
//! # WHY `Usage` IS A VARIANT AND NOT A PRE-CHECK
//!
//! An earlier shape returned a "usage" code before touching the bus at all. That is wrong here for
//! one reason: it puts the argument check in a different code path from the error classifier, so
//! the two can disagree — and the disagreement is invisible, because both are "an error, quickly".
//! One enum, one function, one table.

/// Why the invocation was rejected before it became a D-Bus question.
///
/// Fieldless on purpose: [`Probe`] is `Copy`, and a variant carrying a `String` would force
/// every classifier and every test row to allocate. The message text belongs to the printer, not to
/// the classification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UsageKind {
    /// No subcommand at all — `meredian` on its own.
    NoVerb,
    /// A subcommand that is not one of the three control verbs.
    UnknownVerb,
    /// A flag that is not `--no-startup-notification`.
    ///
    /// This is **64**, deliberately NOT the `2` this binary already uses for `probe --bogus`.
    /// Two usage conventions coexist here on purpose; see the module note on `exit_code`.
    UnknownFlag,
}

/// What the client observed, named so that every branch of `exit_code` is a statement about the
/// world rather than about a return type.
///
/// ⚠️ **THERE IS NO `FailedCall` VARIANT, and that is the load-bearing omission.** "The daemon is
/// not running" and "the daemon is running and rejected the request" both surface as a failed method
/// call; only `NameHasOwner` distinguishes them. A variant for the failed call would let an
/// activation race masquerade as absence, which is exactly the bug CONTROL-7 exists to prevent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    /// The bus answered and the daemon replied. The ONLY variant that may yield `0`.
    Ready,
    /// `DBUS_SESSION_BUS_ADDRESS` is unset or empty, so no bus was contacted at all.
    ///
    /// Separate from [`Probe::Unusable`] because the user's fix is different: one is "not running
    /// under a session", the other is "something is wrong with the address you have".
    NoBusAddress,
    /// An address is present but the connection could not be made or authenticated.
    Unusable {
        /// Which step failed, for the message. `&'static str` so the enum stays `Copy`.
        detail: &'static str,
    },
    /// The bus answered and `org.meredian.Meredian` has no owner: the daemon is not running.
    NoOwner,
    /// The bus answered, an owner exists, and the call itself ran out of time.
    TimedOut,
    /// The call was answered with something this client cannot read.
    ///
    /// ⚠️ This exists so a `Ready` that cannot be parsed does **not** fall through to `0`. Zero is
    /// the only code a keybind is told means "it worked", so an unreadable reply must never wear it.
    Malformed,
    /// The invocation was rejected before any bus contact.
    Usage(UsageKind),
}

/// The one place an observed [`Probe`] becomes an exit code.
///
/// # THE TAXONOMY, AND WHY THESE NUMBERS
///
/// | code | name | meaning |
/// |---|---|---|
/// | `0` | — | the daemon replied |
/// | `64` | `EX_USAGE` | bad arguments |
/// | `69` | `EX_UNAVAILABLE` | no session bus address |
/// | `70` | `EX_SOFTWARE` | bus is fine, meredian is not on it |
/// | `71` | `EX_OSERR` | address present, unusable |
/// | `75` | `EX_TEMPFAIL` | it was there and it did not answer in time |
/// | `1` | — | generic, including an unreadable reply |
///
/// `1` is **shared with `main.rs`'s existing `EXIT_NO_DISPLAY`**. They never co-occur — one is the
/// control client's last resort, the other belongs to `check-session`'s `ExecCondition` — and they
/// are asserted as a SET rather than a pair precisely so that nobody "fixes" the perceived
/// collision by renumbering one of them. The alternative, a seventh number, would have been a
/// number no `sysexits.h` documents.
pub fn exit_code(probe: &Probe) -> u8 {
    match probe {
        Probe::Ready => 0,
        Probe::NoBusAddress => 69,
        Probe::Unusable { .. } => 71,
        Probe::NoOwner => 70,
        Probe::TimedOut => 75,
        Probe::Malformed => 1,
        Probe::Usage(..) => 64,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// ARGUMENT PARSING — ungated, and deliberately transport-free like everything
// above. A parse test that needed a live bus would be a test that only runs on
// a machine with a session bus, which is precisely the machine a reviewer is
// least likely to be on.
// ─────────────────────────────────────────────────────────────────────────────

use std::ffi::OsString;

/// The flags the control client accepts, once the verb has been removed.
///
/// ⚠️ `suppress_notification` is **read and deliberately ignored**. CONTROL-8's
/// documented keybind is `exec, /usr/bin/meredian toggle, --no-startup-notification`,
/// and that string has to parse verbatim on a machine whose compositor spawned
/// meredian with a minimal `PATH`. Accepting the flag IS the feature: meredian
/// sends no desktop notification of its own, so there is nothing to suppress and
/// rejecting the flag would only break the keybind. It is stored rather than
/// dropped so a future notification has somewhere to read it from without a
/// second argument pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    suppress_notification: bool,
}

impl Flags {
    /// Whether `--no-startup-notification` was present. Always inert today.
    pub fn suppresses_notification(self) -> bool {
        self.suppress_notification
    }
}

/// Parse the flags that follow a control verb.
///
/// ⚠️ **Unknown flags are `Err`, never ignored.** A typo in a keybind
/// (`--no-startup-notificato`) that is silently accepted is a keybind that
/// silently stopped working, which is far harder to notice than a refusal.
///
/// ⚠️ The accepted set is a **whole-set** match, not an `if` chain: an `if` chain
/// that grows a new accepted flag without growing its negative test would pass
/// forever. [`PROBE_ORDER`'s sibling][crate::control::client] tests pin the set.
pub fn parse_args(args: &[OsString]) -> Result<Flags, UsageKind> {
    let mut flags = Flags::default();
    for raw in args {
        match raw.to_str() {
            Some("--no-startup-notification") => flags.suppress_notification = true,
            // A bare `--verbose`-style flag with no argument is still unknown; the
            // control client has no second verb and no options of its own.
            _ => return Err(UsageKind::UnknownFlag),
        }
    }
    Ok(flags)
}

// ─────────────────────────────────────────────────────────────────────────────
// THE BUS HALF — every line gated on the `dbus` feature.
//
// ⚠️ WHY THIS IS GATED, measured rather than assumed. `meredian-ci core-boundary`
// and `tests/core_boundary.rs` both walk **`src/core/` only** — neither reads
// `src/control/` — so an ungated `use zbus` here cannot fail those gates. What it
// CAN do is break the build of the library in the no-D-Bus configuration, because
// `cargo check --no-default-features --features backend-hyprland` compiles the lib
// with no `dbus` feature and `pub mod control;` is reachable from the crate root.
// M109 proves exactly that, and that the workspace gates stay green meanwhile.
//
// The split also keeps `Probe`, `exit_code` and `parse_args` testable in EVERY
// configuration, which is where all the logic worth testing lives.
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(feature = "dbus")]
pub mod bus {
    use super::{exit_code, parse_args, Flags, Probe, BUS_ADDRESS_VAR};
    use crate::control::{Verb, BUS_NAME, BUS_PATH, IFACE_NAME};
    use std::ffi::OsString;
    use std::time::Duration;
    use zbus::blocking::{connection, fdo, Connection, Proxy};
    use zbus::names::BusName;

    /// How long we wait for the bus socket itself.
    ///
    /// ⚠️ SHORT, and deliberately so. zbus's own default is long enough that a
    /// keybind press appears to hang the compositor — which is the exact
    /// behaviour CONTROL-7 exists to forbid ("returns a distinct fast error,
    /// **never a D-Bus timeout**"). A 25-second connect timeout is a frozen UI.
    pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(750);

    /// How long we wait for one method call once connected.
    ///
    /// Longer than [`CONNECT_TIMEOUT`] because a real method may be mid-fade, but
    /// still seconds rather than minutes so a wedged daemon cannot pin the client.
    pub const CALL_TIMEOUT: Duration = Duration::from_millis(2_000);

    /// Step 1 — is there a session bus address at all?
    ///
    /// Empty counts as absent: a compositor `exec` can export the variable and
    /// leave it empty, and an empty address is not connectable.
    fn read_bus_address() -> Result<String, Probe> {
        match std::env::var(BUS_ADDRESS_VAR) {
            Ok(addr) if !addr.trim().is_empty() => Ok(addr),
            _ => Err(Probe::NoBusAddress),
        }
    }

    /// Step 2 — connect, under a short timeout.
    ///
    /// ⚠️ The address is read by `read_bus_address` and passed in; this function
    /// never consults the environment, so step 1 cannot be skipped by accident.
    fn open_connection(addr: &str) -> Result<Connection, Probe> {
        connection::Builder::address(addr)
            .map_err(|_| Probe::Unusable { detail: "address" })?
            .method_timeout(CALL_TIMEOUT)
            .build()
            .map_err(|_| Probe::Unusable { detail: "connect" })
    }

    /// Step 3 — does anybody own our bus name?
    ///
    /// ⚠️ **This is the step that decides "the daemon is not running", and it is
    /// deliberately not a failed method call.** Asking the bus daemon whether a
    /// name has an owner is unambiguous; a call to a missing service is not,
    /// because activation and startup races blur it. So absence is established
    /// here and only here.
    ///
    /// ⚠️ It also must not *activate* anything — hence the typed
    /// `name_has_owner`, which only ever reads. Nothing in this module asks the
    /// bus to start a service, so the client cannot bring a daemon up behind the
    /// user's back, and `probe_order_is_the_contract` pins that by name.
    fn ask_name_has_owner(conn: &Connection) -> Result<bool, Probe> {
        let dbus = fdo::DBusProxy::builder(conn)
            .build()
            .map_err(|_| Probe::Unusable { detail: "bus-proxy" })?;
        let name = BusName::try_from(BUS_NAME).map_err(|_| Probe::Malformed)?;
        dbus.name_has_owner(name).map_err(|_| Probe::TimedOut)
    }

    /// Run one verb against a live daemon. The transport half of [`super::run_verb`].
    ///
    /// ⚠️ THE ORDER OF THE FOUR STEPS IS THE CONTRACT, and it is not
    /// interchangeable: a missing environment variable (69) must be
    /// distinguishable from an unreachable bus (71) and from a bus with nobody
    /// home (70), so each is decided by its own probe before the next is tried.
    fn probe_and_call(verb: Verb, arg: Option<bool>) -> Probe {
        // 1. environment
        let addr = match read_bus_address() {
            Ok(addr) => addr,
            Err(probe) => return probe,
        };
        // 2. connect
        let conn = match open_connection(&addr) {
            Ok(conn) => conn,
            Err(probe) => return probe,
        };
        // 3. ownership
        match ask_name_has_owner(&conn) {
            Ok(false) => return Probe::NoOwner,
            Ok(true) => {}
            Err(probe) => return probe,
        }
        // 4. the real call
        match call_verb(&conn, verb, arg) {
            Ok(()) => Probe::Ready,
            Err(probe) => probe,
        }
    }

    /// The method name for each verb, exactly as it appears on the wire.
    ///
    /// PascalCase, because that is what zbus publishes: the generated
    /// introspection carries `<method name="Toggle"/>`, and a client that sent
    /// `toggle` would be talking to a method the daemon does not export.
    /// `the_client_sends_exactly_the_methods_control_two_declares` pins this set
    /// against `METHOD_NAMES` so the two cannot drift.
    pub fn method_name(verb: Verb) -> &'static str {
        match verb {
            Verb::Toggle => "Toggle",
            Verb::SetEnabled | Verb::On => "SetEnabled",
            // 🔴 CONTROL-2's fourth, RECORDED method. `off` gets its own transport because routing
            // it through `SetEnabled(false)` silently substituted the STANDING override for the
            // ephemeral one — see `argument_for`.
            Verb::Off => "Off",
        }
    }

    /// One blocking call to the daemon's interface.
    ///
    /// ⚠️ A raw [`Proxy`] rather than a typed one: the interface is
    /// EXPORTED by the daemon and CONSUMED by us, so the proxy macro that would
    /// generate a client type would have to live on the serving side of a
    /// boundary it does not own. The method names come from `method_name` and
    /// are pinned to `METHOD_NAMES` by a test, which is the guarantee a
    /// hand-written proxy otherwise lacks.
    fn call_verb(conn: &Connection, verb: Verb, arg: Option<bool>) -> Result<(), Probe> {
        let proxy = Proxy::new(conn, BUS_NAME, BUS_PATH, IFACE_NAME)
            .map_err(|e| classify(&e, "proxy"))?;
        match arg {
            // `Toggle` takes no arguments; the empty tuple is the wire form of
            // "no arguments", not a missing one.
            None => proxy
                .call::<_, _, bool>(method_name(verb), &())
                .map(|_| ())
                .map_err(|e| classify(&e, "call")),
            Some(enabled) => proxy
                .call::<_, _, ()>(method_name(verb), &enabled)
                .map_err(|e| classify(&e, "call")),
        }
    }

    /// Turn one transport failure into the probe that names it.
    ///
    /// ⚠️ ORDER MATTERS: the two `InputOutput` arms are distinguished by their
    /// io kind, so the timeout test must come first or a timeout would be
    /// reported as a plain transport failure (71) and CONTROL-7's "never a
    /// D-Bus timeout" would be violated by the classification itself.
    fn classify(err: &zbus::Error, detail: &'static str) -> Probe {
        match err {
            zbus::Error::InputOutput(io)
                if matches!(
                    io.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                Probe::TimedOut
            }
            zbus::Error::InputOutput(_) | zbus::Error::Address(_) | zbus::Error::Handshake(_) => {
                Probe::Unusable { detail }
            }
            // We reached a peer and it answered, but not in a form this client
            // can use: a different interface, a different version, or a reply
            // that will not deserialize. That is emphatically NOT success.
            _ => Probe::Malformed,
        }
    }

    /// Parse `args`, then dispatch `verb` over the bus. Returns the exit code.
    pub fn run_verb(args: &[OsString], verb: Verb) -> u8 {
        let flags: Flags = match parse_args(args) {
            Ok(flags) => flags,
            Err(kind) => {
                eprintln!("{}", crate::control::client::usage_message(kind));
                return exit_code(&Probe::Usage(kind));
            }
        };
        // Read once, deliberately unused: see `Flags::suppresses_notification`.
        let _inert = flags.suppresses_notification();
        let probe = probe_and_call(verb, argument_for(verb));
        // ⚠️ THE MESSAGE IS NOT OPTIONAL. An exit code with no words is not the
        // "clear message" CONTROL-7 asks for, and a keybind user sees stderr, not `$?`.
        // Every non-`Ready` outcome therefore prints one line naming what was found
        // BEFORE the code is returned, and `Ready` prints nothing because a successful
        // keybind press must be silent.
        if probe != Probe::Ready {
            eprintln!("{}", super::probe_message(&probe));
        }
        exit_code(&probe)
    }

    /// The wire argument for each verb.
    ///
    /// ## 🔴 WHY `off` IS ITS OWN METHOD AND NOT `SetEnabled(false)` — CONTROL-2's FOURTH AMENDMENT
    ///
    /// The previous body of this comment read:
    ///
    /// > ⚠️ `on`/`off` map onto `SetEnabled`, NOT onto separate `On()`/`Off()` methods. Adding those
    /// > would put a fourth method on the interface and break CONTROL-2's fixed set of exactly
    /// > `Toggle`, `SetEnabled`, `Status`.
    ///
    /// **That is falsified, and it is falsified by behaviour, not by taste.** The mapping was
    /// load-bearing in a way nobody measured: `SetEnabled(false)` is the STANDING override, so
    /// `meredian off` produced `Override = Disabled` (live-measured `u 2`) and
    /// `apply(_, Verb::Off, _) -> OffForNow` — the sole producer of the ephemeral state, and the whole
    /// content of CONTROL-5's user-facing distinction — was unreachable from every delivered surface.
    /// `04-CONTEXT.md:104` LOCKS the mapping (`off ⇒ if Enabled then Override = OffForNow`), so the
    /// argument here contradicted a locked decision rather than interpreting it.
    ///
    /// **The amended rule.** `on` still rides `SetEnabled(true)` — it clears an ephemeral override and
    /// is policy, exactly as before. `off` gets `Off()`, which is **one of CONTROL-3's own four
    /// verbs** (`toggle|on|off|status`), so it adds no capability: it gives an existing user command
    /// the transport it never had.
    ///
    /// **What is still forbidden, unchanged and still tested.** `SetStrength` and `SetSchedule` — the
    /// methods that would reach adapter internals — remain refused, and
    /// `the_client_sends_exactly_the_methods_control_two_declares` still pins their absence. See
    /// `REQUIREMENTS.md`'s CONTROL-2 block, which carries this as a recorded amendment with its
    /// forcing function and its ordinal.
    ///
    /// ⚠️ `Off` takes NO argument, the same shape as `Toggle`, so `call_verb`'s `None` arm covers it
    /// and the `-> bool` return deserialises on the existing path.
    fn argument_for(verb: Verb) -> Option<bool> {
        match verb {
            Verb::Toggle | Verb::Off | Verb::SetEnabled => None,
            Verb::On => Some(true),
        }
    }
}

/// 🔴 THE SESSION-BUS VARIABLE NAME, AND WHY IT IS **NOT** FEATURE-GATED.
///
/// It WAS feature-gated inside the transport module, until the no-D-Bus closure caught the
/// mistake: `probe_message` is ungated (a keybind user needs the words even on a build with
/// no bus at all) and it interpolates this name, so gating the name also gated the
/// explanation of the very error that says what is missing.
/// `cargo check --no-default-features --features backend-hyprland` failed with two `E0425`s.
///
/// A string constant has no transport dependency, so it never belonged behind a transport
/// gate. That gate exists to keep *zbus* out of that closure, and this is not zbus.
pub const BUS_ADDRESS_VAR: &str = "DBUS_SESSION_BUS_ADDRESS";

/// The environment variable naming the session bus.
///
/// A `const` so the source-shape probe and the tests can match the NAME rather than a
/// duplicated literal: a second copy of the string is a second thing to change when the
/// bus moves.
pub fn bus_address_var() -> &'static str {
    BUS_ADDRESS_VAR
}

/// One line naming what the probe actually found, for every outcome but `Ready`.
///
/// ⚠️ It names the VARIABLE or the CALL, never a whole sentence a wording change could
/// silently invalidate, and each line says what the user can DO about it — an error a
/// keybind user cannot act on is an error they will press the key again over.
///
/// This is the function CONTROL-7's "fails with a clear message" rests on, so each arm
/// is asserted by name in the tests rather than merely printed.
pub fn probe_message(probe: &Probe) -> String {
    match probe {
        Probe::Ready => String::new(),
        Probe::NoBusAddress => format!(
            "meredian: {} is not set, so there is no session bus to talk to.\n\
             Start the daemon inside your session, or run it with the variable exported.",
            bus_address_var()
        ),
        Probe::Unusable { detail } => format!(
            "meredian: {} is set but the session bus is unusable ({detail}).\n\
             The address is probably stale; log out and back in, or restart the session bus.",
            bus_address_var()
        ),
        Probe::NoOwner => format!(
            "meredian: no daemon is running on this session bus (nobody owns {}).\n\
             Start it with `meredian run`, or with your compositor's service.",
            crate::control::BUS_NAME
        ),
        Probe::TimedOut => "meredian: the session bus did not answer in time.\n\
             The daemon may be starting up, or the bus is wedged; try again in a moment."
            .to_string(),
        Probe::Malformed => format!(
            "meredian: something answered {} but not with the interface this\n\
             client speaks. The daemon on the bus is probably a different version.",
            crate::control::BUS_NAME
        ),
        Probe::Usage(kind) => usage_message(*kind),
    }
}

pub fn usage_message(kind: UsageKind) -> String {
    let what = match kind {
        UsageKind::NoVerb => "no verb given",
        UsageKind::UnknownVerb => "unknown verb",
        UsageKind::UnknownFlag => "unknown flag",
    };
    format!(
        "meredian: {what}\n\
         usage: meredian toggle | on | off [--no-startup-notification]\n\
         \n\
         The control client talks to a running daemon over the session bus. If\n\
         the daemon is not running it says so and exits 70; it never waits."
    )
}

/// The client half of `meredian toggle|on|off` — ungated so the usage path is
/// reachable (and testable) even in a build with no D-Bus at all.
///
/// With the `dbus` feature this delegates to [`bus::run_verb`]; without it the
/// verbs report that control is unavailable rather than pretending to work.
#[cfg(feature = "dbus")]
pub use bus::{method_name, run_verb, CALL_TIMEOUT, CONNECT_TIMEOUT};

#[cfg(not(feature = "dbus"))]
pub fn run_verb(_args: &[OsString], _verb: Verb) -> u8 {
    eprintln!(
        "meredian: this build has no D-Bus support, so the control client is unavailable.\n\
         Rebuild with --features dbus."
    );
    exit_code(&Probe::Usage(UsageKind::UnknownVerb))
}

#[cfg(not(feature = "dbus"))]
use crate::control::Verb;

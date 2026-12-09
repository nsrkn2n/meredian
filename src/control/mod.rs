//! The meredian control surface: CONTROL-1's bus identity and CONTROL-2's fixed method set — four
//! methods, as amended by the recorded `Off()` correction [`METHOD_NAMES`] carries.
//!
//! ## WHY THE OVERRIDE STATE MACHINE IS A PURE FUNCTION
//!
//! CONTROL-5 defines two override states and CONTROL-6 forbids persisting one, but neither says what
//! `Toggle()` does when an override is ALREADY active. That gap is recorded in `04-CONTEXT.md` as the
//! ROADMAP's "Open questions: none" being partially false, and it was settled there and here:
//! `Toggle()` clears ANY ephemeral override and flips the persistent policy.
//!
//! ## 🔴 AND IT IS **NOT** `if enabled { SetEnabled(false) } else { SetEnabled(true) }`
//!
//! This module's doc claimed that formula until implementation, and the formula is REFUTED — by
//! this module's own test, on its first run. It is recorded here rather than quietly deleted
//! because the mistake is instructive and the wrong version is the one a reader would assume.
//!
//! The fold looks correct because `OffForNow.enabled()` really is `true` (only a STANDING pin is
//! not enabled). So the boolean form silently produces:
//!
//! ```text
//! apply(OffForNow, Toggle, None)  ->  if true { Disabled }  ==  Disabled   🔴 WRONG
//! ```
//!
//! which is the exact transition CONTROL-5 FORBIDS: a deliberately temporary command becomes a
//! STANDING override, the schedule stops speaking, and `Toggle()` is no longer invertible in user
//! terms — press it twice from `OffForNow` and you are not back where you started.
//!
//! The PIN MODEL is what makes the correct form sayable without enumerating states. A pin is a
//! VALUE plus a LIFETIME, and each verb only touches the dimension it is about:
//!
//! ```text
//! Toggle: standing -> None            lift the standing pin, policy resumes
//!         ephemeral -> flip value, then normalize against the schedule
//!         None -> a pin of the schedule's OPPOSITE value (ephemeral)
//! ```
//!
//! so an ephemeral pin can never BECOME standing by toggling: `Toggle` never constructs
//! `Standing` at all, which is the forbidden direction refused by construction rather than by a
//! match arm that a future edit could delete.
//!
//! The general lesson, and the reason the test enumerates `Override::ALL` instead of restating it:
//! folding a state enum to a boolean before branching destroys the one distinction the enum exists
//! to carry. `enabled()` is a fine QUESTION to ask; it is a lossy ANSWER to branch on when the
//! states are not two.
//!
//! Writing that as `fn apply(current: Override, verb: Verb, arg: Option<bool>, night: bool)` — no
//! clock, no channel, no `&mut AppState`; `night` is DATA handed in like every other fact this
//! function uses, read once by the daemon from the engine's snapshot — is what lets
//! `tests/control_interface.rs` enumerate every (state, verb) pair from `Override::ALL` x
//! `Verb::ALL`. A transition nobody wrote down still gets tested, which is the defect class that
//! has produced 28 hits in this project: an empty listing satisfying an "is absent" assertion, a
//! diagonal-only test, a mutation that mutates nothing.
//!
//! ## 🔴 `off-for-now → disabled` IS STILL FORBIDDEN, AND THE SHAPE NOW PROVES IT
//!
//! `OffForNow` is an ephemeral scheduling exception. A `Toggle()` that turned it into `Disabled`
//! would silently upgrade a deliberately temporary command into a standing override, and would make
//! `Toggle()` non-invertible in user terms: press it twice from `OffForNow` and you would not be back
//! where you started. The only route to a standing pin is an EXPLICIT `SetEnabled(false)`; `Toggle`
//! on an ephemeral pin flips its value and stays ephemeral (or normalizes to `None`). The test still
//! asserts the refusal rather than leaving the case unwritten.
//!
//! ## 🔴 WHY EVERY `zbus` ITEM HERE IS `#[cfg(feature = "dbus")]` AND WHY THAT IS NOT OPTIONAL NOISE
//!
//! `Cargo.toml` has `default = ["backend-hyprland", "dbus"]`, so `cargo build --features
//! backend-hyprland` — with `dbus` absent — is a LEGITIMATE USER-INVOKABLE configuration. An
//! unconditional `use zbus::…` in this file would break it, and three separate in-repo records say so:
//! `tests/core_boundary.rs`'s own doc comment states zbus is "reachable from the shipped DEFAULT
//! build, in `src/control/`, never from `src/core/`" (a statement that reachability is conditional);
//! `src/bin/meredian-spike.rs:63` records that plans conflating `cargo tree --no-default-features`
//! with `cargo build --no-default-features` fail; and `tests/daemon_cli.rs:604-620` records
//! BACKEND-11's sixteen-combination feature powerset, the run that once caught eight broken
//! combinations while the default build and the whole suite stayed green.
//!
//! So the PURE items — the constants, `Override`, `Verb`, `apply`, `STATUS_KEYS`, `StatusReport` and
//! `ControlDispatch` — are unconditional, and only the D-Bus surface is gated. That keeps L1 runnable
//! in the no-D-Bus closure, which is the configuration the boundary gate cares about.

/// CONTROL-1's bus name, object path and interface name — ONCE.
///
/// Every surface (the server in `04-03`, the client in `04-02`, the keybind documentation) derives
/// from these. A grep-counted literal repeated in two files is how this project shipped a plan whose
/// numbers were positionally shifted.
pub const BUS_NAME: &str = "org.meredian.Meredian";
pub const BUS_PATH: &str = "/org/meredian/Meredian";
pub const IFACE_NAME: &str = "org.meredian.Meredian1";

/// CONTROL-2's fixed method set — FOUR methods now, as zbus's own wire spelling, MEASURED from the
/// generated introspection XML, which really does emit PascalCase names, not Rust snake_case ones.
///
/// ## 🔴 RECORDED AMENDMENT: `Off()` IS THE FOURTH METHOD (CONTROL-2's fourth correction)
///
/// This constant read `["Toggle", "SetEnabled", "Status"]` — three — and the third entry's absence
/// was justified in prose that this plan FALSIFIED. `Off()` joins the set because:
///
/// - CONTROL-3's own four verbs are `toggle|on|off|status`, and `off` is one of them. It is not a
///   new capability invented for the wire; it is an existing user command with no transport.
/// - CONTROL-5 requires `off-for-now` and `disabled` to be **distinguishable to a user**, and
///   `04-CONTEXT.md:104` LOCKED the mapping: `off ⇒ if Enabled then Override = OffForNow`. With no
///   `Off()`, the client sent `SetEnabled(false)` and `apply()` produced `Disabled` — so the
///   ephemeral state existed in the engine and in the pure table and was unreachable from every
///   delivered surface (04-VERIFICATION gap 1, live-measured as `Override=u2`).
/// - ROADMAP exit gate 3 runs `meredian off ; meredian status --json | jq '.override'` and expects
///   `off-for-now`. That line cannot pass without a transport for the `off` verb.
///
/// **WHAT IS STILL FORBIDDEN, UNCHANGED.** `SetStrength` and `SetSchedule` are the *named* methods
/// CONTROL-2 prohibits, because they would reach adapter internals. `Off()` is a scheduling command
/// over the same channel `Toggle`/`SetEnabled` already use; it reads and writes the daemon's own
/// policy and touches nothing an adapter can reach. The prohibition survives the widening, and
/// `tests/control_interface.rs` still refuses both names — that refusal is the reason widening was
/// safe, not an oversight it justified.
///
/// ⚠️ `tests/control_interface.rs` does NOT assert against this constant. It collects the names
/// from the macro's OWN introspection output via [`dbus_iface::interface_xml`] and asserts a whole-set
/// equality, then separately asserts that this constant agrees with that output. A constant checked
/// only against itself proves nothing; a constant checked against the real XML is a drift alarm.
#[cfg(feature = "dbus")]
pub const METHOD_NAMES: [&str; 4] = ["Toggle", "SetEnabled", "Status", "Off"];

/// The two property names as the bus spells them, and the one signal name.
#[cfg(feature = "dbus")]
pub const PROPERTY_NAMES: [&str; 2] = ["Enabled", "Override"];

#[cfg(feature = "dbus")]
pub const SIGNAL_NAME: &str = "StateChanged";

// OVERRIDE IS **DEFINED IN `core`** AND RE-EXPORTED HERE (plan 04-04, CORRECTION #4).
//
// It was defined in this module by `04-01` and MOVED, because the engine now stores it as
// state and `Fade` is private to `Engine` -- so `core` must be able to name the type without
// reaching outward. Measured fact that makes this the only correct direction:
//
//     grep -rnE 'crate::(control|adapters|daemon|config|backend)' src/core/
//
// returns NOTHING. `src/core/` is self-contained, and `pub mod core;` is `src/lib.rs` line 10,
// ahead of every other module -- so `core` declaring the type and `control` re-exporting it is
// the only arrangement with no outward edge.
//
// A re-export, NOT a second definition: `standing pin <=> !enabled` is CONTROL-5's invariant and
// `apply()` below is CONTROL-2's contract, so two copies could drift and break that invariant
// in OPPOSITE directions in the two modules -- invisible to both modules' own tests.
//
// This move keeps `04-01`'s `apply()` signature and every existing use unchanged, and
// `src/lib.rs` is untouched: `pub mod core;` already precedes `pub mod control;`.
pub use crate::core::engine::Override;

/// The two dimensions of a pin, named here so `apply` reads as the model rather than as
/// a path-qualified match. They are `core`'s types, re-exported nowhere new.
use crate::core::engine::{PinLifetime, PinValue};

/// The engine's derived fade state, re-exported nowhere and used only to carry the `fade` status
/// key's value out of the loop ([`ControlDispatch::status_times`]) and into its wire spelling
/// ([`FadeState::as_str`], called by `dbus_iface::status`). `src/core/` declares it;
/// `control` reaches IN for it exactly as it does for [`Override`], never the other way round.
use crate::core::fade::FadeState;

/// A state CHANGING request. `Status` is deliberately absent: a read is not a transition, and putting
/// it in this type would invite a test that "transitions" to something on a read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verb {
    Toggle,
    SetEnabled,
    On,
    Off,
}

impl Verb {
    pub const ALL: [Verb; 4] = [Verb::Toggle, Verb::SetEnabled, Verb::On, Verb::Off];
}

/// Apply `verb` to `current`, returning the new override.
///
/// `night` is the schedule's phase at the observed instant, passed IN as data (the daemon
/// reads it from the engine's own snapshot) so this stays a pure function: no clock, no
/// channel, no `&mut AppState`.
///
/// `arg` is `Some(b)` for `SetEnabled` and `None` otherwise; a `SetEnabled` with `None` is a
/// programming error and returns `current` unchanged rather than panicking in a D-Bus handler.
///
/// The FORBIDDEN `off-for-now -> disabled` direction is now unreachable BY CONSTRUCTION:
/// `Toggle` never builds a `Standing` lifetime, so the only route to one is the explicit
/// `SetEnabled(false)` (which really does take the standing pin from any state, because
/// that is what it asks for). Idempotent pairs still exist (`Off` on a standing pin keeps
/// it), and the reply is always the state that was actually stored; `Status()` remains
/// where a client reads what happened.
pub fn apply(current: Override, verb: Verb, arg: Option<bool>, night: bool) -> Override {
    match verb {
        // 🔴 🔴 MEASURED DEFECT, AND IT IS THE WHOLE POINT OF THE FORBIDDEN DIRECTION.
        //
        // The obvious one-liner `if current.enabled() { Disabled } else { None }` is WRONG, and it is
        // wrong in the exact way CONTROL-5's forbidden direction exists to prevent. An ephemeral
        // pin's `enabled()` is TRUE — the schedule is still permitted to act at the next
        // transition — so that one-liner maps `OffForNow -> Disabled`: it silently upgrades a
        // deliberately TEMPORARY command into a STANDING override, and makes Toggle non-invertible
        // in user terms (press it twice from OffForNow and you are not back where you started).
        //
        // `tests/control_interface.rs::toggle_from_off_for_now_resumes_the_schedule_and_never_disables`
        // caught this the first time it was run, with `left: Disabled, right: None`. The model is
        // therefore the pin's own two dimensions instead of a boolean fold, and `Toggle` never
        // constructs a `Standing` lifetime at all.
        Verb::Toggle => match current {
            // A standing pin -> lift it; the schedule gets control back.
            Override::Pin {
                lifetime: PinLifetime::Standing,
                ..
            } => Override::None,
            // An ephemeral pin -> flip its VALUE, then collapse it if it now agrees with
            // the schedule. Toggling `off` back at night therefore lands on `None`.
            Override::Pin {
                value,
                lifetime: PinLifetime::UntilNextTransition,
            } => Override::Pin {
                value: match value {
                    PinValue::Warm => PinValue::Neutral,
                    PinValue::Neutral => PinValue::Warm,
                },
                lifetime: PinLifetime::UntilNextTransition,
            }
            .normalized(night),
            // The schedule governs -> pin its OPPOSITE, so one press visibly changes the
            // answer. At night that is neutral; by day it is warm.
            Override::None => Override::Pin {
                value: if night {
                    PinValue::Neutral
                } else {
                    PinValue::Warm
                },
                lifetime: PinLifetime::UntilNextTransition,
            },
        },
        Verb::SetEnabled => match arg {
            Some(true) => Override::None, // clears ANY pin: policy, not a mode
            Some(false) => Override::Disabled,
            None => current,
        },
        // `On` is an explicit value request: warm, ephemeral. Normalized so that pressing it
        // at night (where warm IS the schedule) leaves `None` rather than a redundant pin, and
        // idempotent because re-normalizing the same pin yields the same answer.
        Verb::On => Override::Pin {
            value: PinValue::Warm,
            lifetime: PinLifetime::UntilNextTransition,
        }
        .normalized(night),
        // 🔴 `Off` on a STANDING pin keeps that pin: `off` means "stop tinting now", and it does
        // NOT silently lift a standing user override (that is `Toggle`'s job). Any other state
        // becomes a neutral ephemeral pin. `off-for-now -> disabled` is the FORBIDDEN direction
        // and this arm is where it would have been written.
        Verb::Off => match current {
            Override::Pin {
                lifetime: PinLifetime::Standing,
                ..
            } => current,
            _ => Override::OffForNow,
        },
    }
}

/// The exact key set `Status()` emits, so a test asserts the SET rather than nine separate greps.
///
/// ## 🔴 `04-CONTEXT.md` FIXED FIVE NAMES. `07-CONTEXT.md` DELIBERATELY EXTENDED THE SET TO EIGHT,
/// AND THE ENGINE'S FADE DIRECTION IS THE RECORDED NINTH.
///
/// **RECORDED, NOT DELETED — and the reason this paragraph still exists is that the NEXT addition
/// has to be recorded too.** The sentence this replaced read: *"A sixth key is a silent interface
/// change."* That sentence was true when it was written and each extension since is the recorded
/// exception:
///
/// - **07-03 / RESILIENCE-4 + RESILIENCE-5** appends `desired`, `applied` and `verified` — the
///   three HONEST-STATUS strings. They are appended AFTER the original five, never interleaved:
///   the ORDER is the contract, because `StatusDocument`'s field order mirrors this array and the
///   ROADMAP's exit gate `meredian status --json | jq '{desired, applied, verified}'` reads them
///   by name from the rendered line.
/// - **The name `verified` is deliberate and so is its TYPE.** It is a STRING carrying BACKEND-9's
///   `applied, not verifiable (…)` literal family, not a boolean: P-5 requires the status surface
///   to SAY that read-back is impossible, and a boolean can only say true or false — one of which
///   is the bare success this phase exists to forbid.
/// - **`fade` IS THE RECORDED NINTH, APPENDED AFTER `verified` AT POSITION 9.** Its values are the
///   four strings `"idle" | "fading-in" | "night" | "fading-out"`, mapped from the engine's own
///   derived [`FadeState`] by [`FadeState::as_str`]. **Why it exists:** `t` and `transitioning`
///   say HOW FAR a ramp has run but never WHICH WAY it is running, so a consumer — the Noctalia
///   plugin, any UI — could not tell an honest "warming" from an honest "cooling"; the engine has
///   always computed that direction (`Snapshot::fade`) and the daemon fetched it for `status` and
///   DROPPED it. Publishing it is the whole change: `ControlDispatch::status_times` carries the
///   state out of the loop, `dbus_iface::status` maps it with `as_str`, and
///   `control::client::render_status_json` emits it as the last field.
/// - **What is still forbidden is an UNRECORDED key.** A TENTH key added without a `07-CONTEXT.md`
///   (or later-phase) entry of this shape is the silent interface change this constant was built
///   to make visible, and `tests/control_interface.rs` asserts the whole set — count AND names — so
///   the addition cannot land quietly. Each new name travels with its producer, the D-Bus reply
///   (`dbus_iface::status`) and the client renderer (`control::client::render_status_json`) in one
///   task, because `status_json` rejects a reply missing ANY entry of this array.
pub const STATUS_KEYS: [&str; 9] = [
    "enabled",
    "override",
    "t",
    "transitioning",
    "next_transition",
    "desired",
    "applied",
    "verified",
    "fade",
];

/// What `Status()` reports.
///
/// ## 🔴 `t` IS TRANSITION-LOCAL PROGRESS, NOT "HOW MUCH TINT IS APPLIED"
///
/// `t` runs `0.0 → 1.0` across one transition and is not a quantity of applied tint. The two differ
/// whenever the schedule's own target is non-neutral: a transition from a warm 3000K to a neutral
/// 6500K reaches `t == 1.0` while the applied tint is nothing. A client that interpolates from this
/// field must know which of the two it is reading, or every consumer disagrees about the same number.
pub struct StatusReport {
    pub enabled: bool,
    pub override_state: Override,
    /// Transition-local normalised progress: `0.0` at fade start, `1.0` at completion. See the type
    /// doc — it is NOT the applied-tint fraction.
    pub t: f64,
    pub transitioning: bool,
    /// The next scheduled transition, or `None` when the schedule will not fire one — which is
    /// exactly what a STANDING pin means.
    pub next_transition: Option<chrono::DateTime<chrono::Utc>>,
    /// 🔴 **RESILIENCE-4: WHAT THE ENGINE IS AIMING AT RIGHT NOW**, as the same two words
    /// `daemon::describe_matrix` gives every matrix.
    ///
    /// ⚠️ **`desired` AND `applied` CAN DISAGREE, AND THAT IS THE POINT.** Mid fade-out `desired`
    /// has already gone `neutral` while `applied` still reads `warm` until the last frame lands —
    /// the exact window in which a single "is it warm?" field would be lying. A report that merged
    /// them could not express the state it exists to describe.
    ///
    /// ⚠️ **IT IS NOT `Snapshot::target`.** That field is the CONFIGURATION's matrix and never
    /// moves at runtime (`src/core/engine.rs:834`), so reading `desired` from it would make the
    /// disagreement above unreachable; `daemon::AppState::desired_matrix` carries the full argument.
    pub desired: String,
    /// 🔴 **RESILIENCE-4: WHAT THE LAST SUCCESSFULLY RECONCILED FRAME WAS**, or `"nothing yet"`
    /// before the daemon has committed one.
    ///
    /// ⚠️ It is HISTORY, not a cache of now: the daemon records the frame a successful
    /// `commit_all` wrote, and a frame that could not be written leaves it unchanged — because an
    /// unwritten frame is not applied.
    pub applied: String,
    /// 🔴 **RESILIENCE-5: A VERIFICATION-CAPABILITY STRING, NEVER A BOOLEAN.**
    ///
    /// Where read-back is impossible the daemon reports BACKEND-9's literal family —
    /// `applied, not verifiable (<reason>)` — because P-5 forbids reporting a silent no-op as
    /// success and a `true` here would be exactly that. No value this field can hold is a bare
    /// success word.
    pub verified: String,
    /// 🔴 **THE ENGINE'S DERIVED FADE DIRECTION — THE RECORDED NINTH KEY.**
    ///
    /// The D-Bus reply spells it through [`FadeState::as_str`] —
    /// `"idle" | "fading-in" | "night" | "fading-out"` — and a client needs it because `t` and
    /// `transitioning` say only how far a ramp has run. Mid-ramp, `t` alone cannot distinguish an
    /// honest "warming" from an honest "cooling", and a UI that guessed one would be describing a
    /// direction it was never told. It is derived (`Snapshot::fade`), never stored, so it cannot
    /// disagree with the ramp it describes.
    pub fade: FadeState,
}

impl StatusReport {
    /// The nine documented keys, in `STATUS_KEYS` order, so a serialiser cannot invent one.
    pub fn keys(&self) -> [&'static str; 9] {
        STATUS_KEYS
    }
}

/// What the interface needs from the daemon. Implemented in `04-03` over the `CoreMsg` channel.
///
/// ⚠️ This trait exists so `04-01` and `04-04` are testable without a bus. It is NOT a licence to
/// reach into `AppState`: the implementation sends a `CoreMsg` and waits on a `Reply`, exactly as
/// `daemon::handle_core_msg` is reached everywhere else. `src/daemon.rs:414-422` is the rule — "if a
/// handler cannot reach the state, the answer is a channel or a reply channel, never shared interior
/// mutability" — and a trait whose implementation reads a shared `Mutex<AppState>` would be the same
/// defect wearing a nicer hat.
pub trait ControlDispatch: Send + Sync + 'static {
    /// The CURRENT override, for the two `#[zbus(property)]` getters.
    fn current(&self) -> Override;

    /// Post one verb to the loop and hand the answer channel to it. This must NOT block for the
    /// caller's whole lifetime on the caller's own thread without bound — `04-03` bounds the wait.
    fn dispatch(
        &self,
        verb: Verb,
        arg: Option<bool>,
        reply: crate::daemon::Reply<(Override, bool, f64, bool)>,
    );

    /// 🔴 **RESILIENCE-4 + RESILIENCE-5: THE THREE HONEST STATUS STRINGS, READ FROM THE LOOP.**
    ///
    /// Returns `(desired, applied, verified)` — see [`STATUS_KEYS`] for what the three names mean
    /// and why `verified` is a string carrying BACKEND-9's literal rather than a boolean.
    ///
    /// ⚠️ **IT ASKS THE LOOP AND KEEPS NO CACHE**, for exactly the reason [`ControlDispatch::current`]
    /// does: LIFECYCLE-1 forbids shared mutable state near `AppState`, and a cache of the last
    /// answered triple could disagree with the loop. A `Cache` here would be a status surface lying
    /// about the daemon — the defect P-5 exists to prevent, introduced by the fix for it.
    ///
    /// 🔴 **RETURNS `("unknown", "unknown", "unknown")` WHEN THE LOOP CANNOT ANSWER — NEVER A
    /// FABRICATED SUCCESS.** A dead loop must not become `"applied, not verifiable (…)"` for a
    /// daemon that applied nothing, and it certainly must not become a bare success word. The
    /// honest-unknown triple is the same posture [`ControlDispatch::current`] takes when its own
    /// bounded read times out.
    ///
    /// ⚠️ **THE DEFAULT IS THE ANSWER FOR "CANNOT ANSWER", NOT A PLACEHOLDER.** A dispatcher that
    /// has no loop to ask — the inert one in `tests/control_interface.rs`, or any implementor in a
    /// build with no loop at all — genuinely has no state to report, and `"unknown"` is the honest
    /// reading. An implementation that CAN ask overrides this with a real round trip
    /// (`daemon::ControlPlane` does, in `src/daemon.rs`). The alternative — no default — would make
    /// every future implementor spell the unknown triple, and one that spelled it as `"warm"`
    /// would be a silent lie with no type to catch it.
    fn status_extras(&self) -> (String, String, String) {
        let unknown = || String::from("unknown");
        (unknown(), unknown(), unknown())
    }

    /// 🔴 **CONTROL-2's LIVE TRANSITION NUMBERS PLUS THE FADE DIRECTION:
    /// `(t, transitioning, next_transition, fade)` — READ FROM THE LOOP, NEVER FABRICATED.**
    ///
    /// `t` is `Snapshot::progress` — the RAW ramp parameter, transition-local (`0.0` at fade
    /// start, `1.0` at completion), never curve-applied and never "how much tint is applied" (the
    /// distinction is documented at [`StatusReport`]). `transitioning` is `0.0 < t < 1.0` —
    /// literally mid-ramp, not "a transition exists somewhere". `next_transition` is the
    /// schedule's armed deadline, or `None` when it will not fire one — which is exactly what a
    /// standing pin means.
    ///
    /// 🔴 **`fade` IS THE RECORDED NINTH TUPLE MEMBER, AND IT COMES OUT OF THE SAME `Snapshot`
    /// READ.** `t` and `transitioning` say how far the ramp has run but never WHICH WAY — mid-fade
    /// both a warming and a cooling screen read `0 < t < 1, transitioning = true`. The engine has
    /// always derived the direction (`Snapshot::fade`); until now the daemon fetched this snapshot
    /// for `t`/`transitioning` and dropped the direction on the floor, so no consumer could show
    /// it. It travels TYPED — `dbus_iface::status` spells it with [`FadeState::as_str`] — and one
    /// round trip serves all four values, so the key costs the loop nothing.
    ///
    /// ⚠️ **THE DEFAULT IS THE ANSWER FOR "CANNOT ANSWER", NOT A PLACEHOLDER** — the same posture
    /// [`ControlDispatch::status_extras`] takes: a dispatcher with no loop to ask genuinely has no
    /// transition to report, and `(0.0, false, None, FadeState::Idle)` is the honest reading.
    /// `Idle` is the REST state consistent with `t = 0.0, transitioning = false` and the same
    /// "honest zeros" posture those two already take; it claims only that nothing is in flight,
    /// exactly as they do. An implementation that CAN ask overrides this with a real round trip
    /// (`daemon::ControlPlane` does, over `CoreMsg::Snapshot`). A fabricated number here would be
    /// the `status --json` surface lying about the fade — the defect audit F5 recorded.
    ///
    /// 🔴 **AUDIT F5'S HISTORY, RECORDED RATHER THAN DELETED:** until 10-03 the three values were
    /// hardcoded constants inside `dbus_iface`'s `status()` while the daemon computed two of them
    /// and the control layer discarded them — so a screen mid-fade read `t = 0.0`. The constants
    /// are gone; this method is the read that replaced them, and the ninth key extended it rather
    /// than growing a second round trip.
    fn status_times(&self) -> (f64, bool, Option<chrono::DateTime<chrono::Utc>>, FadeState) {
        (0.0, false, None, FadeState::Idle)
    }
}

/// CONTROL-2's fixed interface, plus the RECORDED AMENDMENT that adds the `Override` property.
///
/// ## 🔴 WHY THIS IS AN INHERENT `impl` AND NOT A `#[zbus::interface]`-ANNOTATED TRAIT
///
/// `04-01`'s plan text draws the interface as `#[zbus::interface(...)] pub trait Meredian`. That CANNOT
/// compile against the vendored zbus, and the reason is measured rather than guessed:
/// `zbus_macros-5.19.0/src/lib.rs` parses the macro input with `parse_macro_input!(item as ItemImpl)`
/// and its own docs say "The macro must be applied on an `impl T`", while `iface.rs` reads
/// `input.self_ty`, `input.generics` and `input.items` and NEVER reads `input.trait_`. An
/// `impl Trait for Type` block would therefore have its trait clause silently discarded rather than
/// honoured — a worse failure than a compile error, because it would export the methods twice.
///
/// So the interface type is a STRUCT and the wire surface is one inherent impl. `IFACE_NAME` remains
/// the single source of the name, so `BusName`, `Interface` and introspection cannot disagree.
///
/// ## 🔴 `spawn = false` IS LOAD-BEARING FOR CONTROL-9, NOT A DEFAULT
///
/// zbus's `spawn` attribute defaults to `true`, which "allows zbus to spawn a separate task for each
/// method call. This default behavior can lead to methods being handled out of their received order".
/// CONTROL-9 is precisely "two rapid toggles". With `spawn = true` those two calls could be applied
/// out of order, and the requirement would then be untestable rather than merely unmet. `spawn =
/// "false"` forces in-order handling, which is what a state machine needs. It is safe here because no
/// method makes a nested D-Bus call — the only outbound path is the `Reply` channel to the loop.
// The control CLIENT, split so that only its D-Bus half is feature-gated (plan 04-02).
//
// `client` itself is unconditional: the classifier that decides an exit code must be testable on
// a machine with no session bus at all, which is most CI machines. Re-exported as a PATH so a
// caller cannot grow a second partial import of the same items.
pub mod client;
pub use client::{Probe, UsageKind, exit_code};

#[cfg(feature = "dbus")]
pub mod dbus_iface {
    use super::{ControlDispatch, Verb};
    use std::borrow::Cow;
    use std::collections::HashMap;
    use std::sync::Arc;
    use zbus::names::InterfaceName;
    use zbus::zvariant::{OwnedValue, Str, Value};

    /// The exported interface object. It holds ONLY a dispatcher — never an `AppState`, never a
    /// `Mutex` over one. Anything else would be the shared-interior-mutability defect
    /// `src/daemon.rs:414-422` forbids, arriving through a nicer-looking door.
    pub struct Meredian<D: ControlDispatch> {
        dispatch: Arc<D>,
    }

    impl<D: ControlDispatch> Meredian<D> {
        pub fn new(dispatch: D) -> Self {
            Meredian {
                dispatch: Arc::new(dispatch),
            }
        }

        /// One round trip through the loop, for every CHANGING method (`Toggle`, `Off`,
        /// `SetEnabled`). A bounded wait belongs in
        /// `04-03`'s `dispatch`; here we only translate a vanished loop into a D-Bus error rather
        /// than panicking in a handler, because a panic in an interface method is a crash of the
        /// whole daemon and a control client must never be able to cause one.
        fn ask(&self, verb: Verb, arg: Option<bool>) -> zbus::fdo::Result<super::Override> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.dispatch.dispatch(verb, arg, tx);
            // 🔴 **AUDIT F5'S RECORDED DECISION: THE `_enabled`/`_t`/`_transitioning` DISCARDS
            // STAY.** This reply belongs to a CHANGING method (`Toggle`, `Off`, `SetEnabled`) and
            // its job here is the resulting override. The other three values in the tuple are what
            // `Status()` reads — and `Status()` is a READ: it cannot dispatch a verb, so it reads
            // the engine's `Snapshot` through `status_times()` instead of reusing this reply. The
            // alternative (threading this tuple into `Status()`) would make a read depend on a
            // verb's reply — a status surface that can only answer after a change, and the reason
            // `status_times()` exists as its own round trip.
            rx.recv()
                .map(|(next, _enabled, _t, _transitioning)| next)
                .map_err(|e| zbus::fdo::Error::Failed(format!("the control loop went away: {e}")))
        }

        /// 🔴 CONTROL-2's DYNAMIC CLAUSE: broadcast `PropertiesChanged` for the properties that
        /// actually changed, and NOTHING for a no-op.
        ///
        /// ## WHY THIS EXISTS AT ALL
        ///
        /// `04-VERIFICATION` and `04-UAT` test 11 measured the gap this closes: a live
        /// `busctl capture` wrapped around a toggle that flipped `Enabled` true→false recorded
        /// **0 signal lines**. Both properties carried `emits-change` on the wire and neither had
        /// a single emission site — so the doc comment below, "the property is the mechanism a
        /// signal-only client depends on", was describing a capability that did not exist.
        ///
        /// ## WHY `zbus::fdo::Properties::properties_changed` AND NOT A HAND-ROLLED TUPLE
        ///
        /// This is the very call zbus's own macro emits for a property declared
        /// `emits_changed_signal = "true"` (`zbus_macros-5.19.0/src/iface.rs:749-754`), and its
        /// signature is `HashMap<&str, Value<'_>>` plus `Cow<'_, [&str]>` — BORROWED keys and
        /// values, not `HashMap<String, OwnedValue>`. There is no `emit_property_changed` on
        /// `SignalEmitter` in 5.19 (MEASURED: its `pub fn`s are `new`, `from_parts`, `emit`,
        /// `set_destination`, `connection`, `path`, `destination`, `to_owned`, `into_owned`), so
        /// the helper is the correct spelling rather than a convenience.
        ///
        /// ## WHY SILENCE IS THE NO-CHANGE WITNESS
        ///
        /// `changed` is built by COMPARING, not by restating: `Enabled` is inserted only when
        /// `pre.enabled() != post.enabled()`, and `Override` only when `pre.as_u() != post.as_u()`.
        /// Both properties are pure functions of `Override`, so the pair IS the whole change set and
        /// a no-op leaves the map empty. An empty map means **return without emitting** — a
        /// broadcast that reports no change is indistinguishable, to every subscriber, from a
        /// daemon that is not paying attention, and it is exactly the noise the emission policy in
        /// `04-CONTEXT.md` forbids.
        ///
        /// ## WHY A FAILED BROADCAST CANNOT FAIL THE CALL
        ///
        /// Every failure path PRINTS and returns `()`, so the method's own `Ok` still stands. A
        /// client that successfully flipped state must never see a D-Bus error reply because a
        /// broadcast had nobody listening — and a `panic!` here would be a crash of the whole
        /// daemon, the same posture `ask()`'s own doc takes and the same one M101 records for
        /// `serve_control_plane`.
        async fn publish_property_change(
            &self,
            pre: super::Override,
            post: super::Override,
            signal_emitter: &zbus::object_server::SignalEmitter<'_>,
        ) {
            let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
            if pre.enabled() != post.enabled() {
                changed.insert("Enabled", Value::from(post.enabled()));
            }
            if pre.as_u() != post.as_u() {
                changed.insert("Override", Value::from(post.as_u()));
            }
            if changed.is_empty() {
                return;
            }

            let interface_name = match InterfaceName::try_from(super::IFACE_NAME) {
                Ok(name) => name,
                Err(e) => {
                    eprintln!(
                        "meredian: the interface name `{}` is invalid, so no property change was \
                         broadcast ({e}); the transition itself succeeded",
                        super::IFACE_NAME
                    );
                    return;
                }
            };

            if let Err(e) = zbus::fdo::Properties::properties_changed(
                signal_emitter,
                interface_name,
                changed,
                Cow::Borrowed(&[]),
            )
            .await
            {
                eprintln!(
                    "meredian: could not broadcast the property change ({e}); the transition itself \
                     succeeded and `Status()` still reports it"
                );
            }
        }
    }

    /// CONTROL-1 + CONTROL-2, AS AMENDED: four methods, two properties, one signal. No `Set*` except
    /// `SetEnabled`, and no `SetStrength`/`SetSchedule` ever.
    #[zbus::interface(name = "org.meredian.Meredian1", spawn = false)]
    impl<D: ControlDispatch> Meredian<D> {
        /// 🔴 THE `#[zbus(signal_emitter)]` ARGUMENT IS **ANNOTATED AND BY VALUE**, and both halves
        /// are load-bearing. Measured by compiling all three spellings against the locked zbus
        /// 5.19.0:
        ///
        /// | spelling | verdict |
        /// |---|---|
        /// | `signal_emitter: &SignalEmitter<'_>` (bare) | **E0277** — an ordinary METHOD's arguments are keyed on the ATTRIBUTE, not on position, so the macro treats this as a WIRE argument and demands `&SignalEmitter<'_>: Type` |
        /// | `#[zbus(signal_emitter)] signal_emitter: &SignalEmitter<'_>` | **E0308** — the macro binds `SignalEmitter::new(conn, path)` BY VALUE |
        /// | ✅ `#[zbus(signal_emitter)] signal_emitter: SignalEmitter<'_>` | compiles, and the twelve `control_interface` XML pins stay green |
        ///
        /// zbus injects the binding; it is NOT part of the wire signature (the filter at
        /// `zbus_macros-5.19.0/src/iface.rs:1508-1518` excludes annotated arguments from
        /// introspection), which is the invariant this plan depends on — the interface still
        /// advertises `Toggle() -> b` and nothing else.
        ///
        /// ⚠️ The handlers are ALREADY `async fn` on zbus's executor thread, so `.await` here is
        /// correct and `blocking::Connection::emit_signal` here would DEADLOCK (zbus's
        /// async-sandwich rule, `Cargo.toml:67-69`).
        async fn toggle(
            &mut self,
            #[zbus(signal_emitter)] signal_emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<bool> {
            // The PRE-value read, BEFORE `ask`. Safe to call twice per handler because
            // `spawn = false` serialises interface methods (measured rationale in this module's
            // `spawn = false` doc) and both reads are bounded `recv_timeout` queries the loop
            // answers between ticks — a READ, so it cannot itself change state.
            let pre = self.dispatch.current();
            let post = self.ask(Verb::Toggle, None)?;
            self.publish_property_change(pre, post, &signal_emitter)
                .await;
            Ok(post.enabled())
        }

        /// 🔴 THE FOURTH METHOD, and the one that makes `off-for-now` reachable.
        ///
        /// `04-02` deliberately routed the `off` verb to `SetEnabled(false)`, arguing that an
        /// `Off()` method would put a fourth method on CONTROL-2's interface. **That argument was
        /// wrong, and this method is the falsification:** `apply(_, Verb::Off, _)` already produced
        /// `OffForNow` (`mod.rs:172-175`), and with no transport it was dead code on every reachable
        /// path, so `meredian off` yielded `Disabled` — live-measured `Override=u2`, the exact
        /// silent substitution CONTROL-5 exists to prevent.
        ///
        /// The return is the resulting `Enabled`, matching `toggle`'s convention. ⚠️ That is
        /// `true` for BOTH `None` and `OffForNow`, so the return value CANNOT distinguish them — the
        /// `Override` property and `Status()` are where the state is read. It is not a defect: a
        /// temporary exception does not change the persistent policy.
        ///
        /// 🔴 `Off()` is ALSO the method that makes the recorded `Override` amendment load-bearing
        /// in the other direction: `Enabled` stays `true` across `none → off-for-now`, so a client
        /// watching only `Enabled` would see nothing at all. `publish_property_change` therefore
        /// compares BOTH properties, not just `Enabled`.
        async fn off(
            &mut self,
            #[zbus(signal_emitter)] signal_emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<bool> {
            let pre = self.dispatch.current();
            let post = self.ask(Verb::Off, None)?;
            self.publish_property_change(pre, post, &signal_emitter)
                .await;
            Ok(post.enabled())
        }

        /// 🔴 The annotated emitter is spelled EXACTLY as on `toggle` and `off` — see that method's
        /// table for the three spellings and why two of them do not compile.
        async fn set_enabled(
            &mut self,
            enabled: bool,
            #[zbus(signal_emitter)] signal_emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<()> {
            let pre = self.dispatch.current();
            let post = self.ask(Verb::SetEnabled, Some(enabled))?;
            self.publish_property_change(pre, post, &signal_emitter)
                .await;
            Ok(())
        }

        /// ⚠️ `Status` is a READ. It posts nothing to the loop, so it cannot be observed as a state
        /// change and cannot itself change state. The `t`/`transitioning`/`next_transition` values —
        /// and now the ninth key, `fade` — are READ FROM THE LOOP through `status_times()`: a
        /// bounded round trip to the engine's `Snapshot`, the same shape `status_extras()` takes.
        /// Until 10-03 the transition numbers were hardcoded constants here (`0.0`, `false`, a NULL
        /// optional) while the daemon computed two of them and this layer discarded them (audit F5);
        /// the constants' history is kept in `ControlDispatch::status_times`'s doc rather than
        /// deleted, and the ninth key rides the read that replaced them.
        ///
        /// 🔴 `next_transition` IS NULL UNDER A STANDING PIN, even when the engine's
        /// snapshot still carries a deadline: the engine keeps the schedule it already resolved
        /// and only DECLINES to arm the timer, so the snapshot can name an instant the daemon
        /// will never fire. `StatusReport::next_transition`'s own doc settles the reading —
        /// `None` "when the schedule will not fire one", which is exactly what a standing pin
        /// means. The already-read `now` decides it via `is_standing()`; no second round trip.
        ///
        /// 🔴 **RESILIENCE-4 / RESILIENCE-5: THE `desired`/`applied`/`verified` INSERT IS THE
        /// HONEST-STATUS HALF, AND THEY ARE `D-Bus` STRINGS BECAUSE A BOOLEAN CANNOT SAY WHAT P-5
        /// REQUIRES.** `desired` and `applied` are the engine's target and the last reconciled
        /// frame, and they are allowed to disagree — mid fade-out `desired` is already `neutral`
        /// while `applied` is still `warm`. `verified` carries BACKEND-9's `applied, not verifiable
        /// (<reason>)` literal, so the surface SAYS that read-back is impossible instead of
        /// returning a `true` that would be indistinguishable from the success it is not.
        ///
        /// 🔴 **THE RECORDED NINTH INSERTS IS `fade`** — the engine's derived direction, spelled by
        /// [`FadeState::as_str`] as `"idle" | "fading-in" | "night" | "fading-out"`. It is what
        /// `t`/`transitioning` cannot express: mid-ramp both directions read identically there.
        ///
        /// ⚠️ `status_extras()` is a bounded round trip to the loop, exactly like `current()`. It is
        /// still a READ: it posts nothing that changes state, and a loop that cannot answer yields
        /// the honest `"unknown"` triple rather than a fabricated one.
        async fn status(&mut self) -> zbus::fdo::Result<HashMap<String, OwnedValue>> {
            let now = self.dispatch.current();
            let mut map = HashMap::new();
            map.insert("enabled".to_string(), OwnedValue::from(now.enabled()));
            map.insert("override".to_string(), OwnedValue::from(now.as_u()));
            let (t, transitioning, next_transition, fade) = self.dispatch.status_times();
            map.insert("t".to_string(), OwnedValue::from(t));
            map.insert("transitioning".to_string(), OwnedValue::from(transitioning));
            // `Option<T>` is NOT convertible into an `OwnedValue` (measured: the impl list is
            // `From<Optional<V>>`), so the "no next transition" value is a zvariant `Optional`
            // holding `None` — which serialises as a D-Bus NULL, the correct wire form for an
            // absent timestamp. `i64` is a unix timestamp, not a count.
            //
            // 🔴 NULL UNDER A STANDING PIN EVEN IF THE SNAPSHOT STILL CARRIES A DEADLINE — the
            // engine SUPPRESSES the timer without clearing the schedule's resolved intent (see
            // this method's doc), and a deadline that will not fire must not be reported as one.
            // `now` was read above for `enabled`/`override`; this needs no second round trip.
            map.insert(
                "next_transition".to_string(),
                OwnedValue::from(zbus::zvariant::Optional::<i64>::from(
                    if now.is_standing() {
                        None
                    } else {
                        next_transition.map(|dt| dt.timestamp())
                    },
                )),
            );
            // 🔴 APPENDED, NEVER INTERLEAVED: the insertion order here mirrors `STATUS_KEYS` because
            // that array IS the contract and `control::client::render_status_json` reads its three
            // fields in this order. A key inserted between two of the original five would move every
            // downstream reader's field order without any recorded decision.
            //
            // ⚠️ `OwnedValue::from(String)` DOES NOT EXIST — MEASURED against the vendored zvariant
            // 5.15.0 (`owned_value.rs`'s `to_value!` list is u8/bool/i16/u16/i32/u32/i64/u64/f64/
            // `Str`/`ObjectPath`, plus `HashMap`, `Optional` and `Signature`). The plan's literal
            // spelling fails with E0277. The working one goes through `Str`, which `zvariant` uses
            // for exactly this wire type, and which has `From<String>` (`zcheapstr-1.1.0`
            // `str.rs:148`). On the READ side the client's `downcast_ref::<String>()` works because
            // `from_value.rs:133` has `impl TryFrom<&Value<'_>> for String`.
            let (desired, applied, verified) = self.dispatch.status_extras();
            map.insert("desired".to_string(), OwnedValue::from(Str::from(desired)));
            map.insert("applied".to_string(), OwnedValue::from(Str::from(applied)));
            map.insert(
                "verified".to_string(),
                OwnedValue::from(Str::from(verified)),
            );
            // 🔴 THE RECORDED NINTH KEY — `fade`, APPENDED AFTER `verified`, never interleaved.
            // It is the direction the `t`/`transitioning` pair cannot express (a warming and a
            // cooling ramp read identically there), it comes out of the SAME `Snapshot` read
            // above, and `FadeState::as_str` is the one spelling table for its four values. The
            // wire type is `s` via `Str` for the same measured reason the three honest strings
            // use it: `OwnedValue::from(String)` does not exist on this zvariant.
            map.insert(
                "fade".to_string(),
                OwnedValue::from(Str::from(fade.as_str())),
            );
            Ok(map)
        }

        /// CONTROL-2's property. `emits_changed_signal = "true"` is zbus's default, stated
        /// explicitly here because the property is the mechanism a signal-only client depends on.
        ///
        /// 🔴 **AND IT NOW ACTUALLY EMITS**, which is what this sentence used to claim and not do.
        /// Until `04-06` this property carried the flag and had ZERO emission sites: a live
        /// `busctl capture` around a toggle that flipped it true→false recorded 0 signal lines
        /// (04-VERIFICATION gap 3 / 04-UAT test 11). The emission lives in
        /// [`Meredian::publish_property_change`], called by `toggle`, `off` and `set_enabled`, and
        /// it fires only on a REAL change — silence is the no-change witness.
        #[zbus(property(emits_changed_signal = "true"))]
        fn enabled(&self) -> bool {
            self.dispatch.current().enabled()
        }

        /// 🔴 THE AMENDED PROPERTY. Not in CONTROL-2's original text; added because `off-for-now ->
        /// none` leaves `Enabled` true, so a signal-only client would see nothing at all.
        ///
        /// 🔴 **AND IT IS EMITTED**, by the same [`Meredian::publish_property_change`] helper and on
        /// the same rule: only when `as_u()` actually differs. That is the whole forcing function
        /// behind this property's existence — `Enabled` alone cannot express
        /// `none → off-for-now → none`, which is the exact silent failure the amendment was added
        /// to prevent, and which no property that never emits would have prevented either.
        ///
        /// ❄ 🔴 MEASURED: WITHOUT `name = "Override"` THIS SHIPS AS `OverrideState`. zbus derives a
        /// property's wire name from the Rust method in PascalCase, so `fn override_state` becomes
        /// `OverrideState` — which satisfies "the interface has an override property" while breaking
        /// CONTROL-2's RECORDED AMENDMENT, whose property is spelled `Override`. A client binds by
        /// NAME, so this is a silent interface change, not a cosmetic one. The generated XML was
        /// dumped and read to discover this; it is not inferable from the source.
        #[zbus(property(emits_changed_signal = "true"), name = "Override")]
        fn override_state(&self) -> u32 {
            self.dispatch.current().as_u()
        }

        /// Fade start and end ONLY — never per compositor tick. 60 Hz would be 60 broadcasts per
        /// second per client, and signals are unreliable state sync: a late subscriber misses them
        /// all and never learns the current value.
        ///
        /// 🔴 **WHERE THIS IS EMITTED: NOT HERE.** A grep for `state_changed` in `src/` finds this
        /// DECLARATION and nothing else, which is exactly the trap that produced 04-VERIFICATION
        /// gap 3 — the declaration is the wire contract, and a contract nobody calls is a lie. The
        /// emitter is the LOOP's blocking `zbus::blocking::Connection`, handed in from thread 2 as
        /// `CoreMsg::ControlReady`, and it fires from `daemon::publish_fade_boundary` on a fade
        /// START (`t = 0.0`) and a fade END (`t = 1.0`) — see `src/daemon.rs` and
        /// `daemon::fade_edges`. A handler cannot emit this: a fade STARTS synchronously inside
        /// `handle_core_msg` and only COMPLETES across a `tick()`, so the boundary sits on two
        /// different loop-thread sites and neither is a D-Bus method.
        ///
        /// ❄ MEASURED, AND **THIS IS ABOUT SIGNALS ONLY — IT IS FALSE FOR METHODS**, which cost
        /// this project a compile before it was corrected: `signal_emitter` MUST be the first
        /// explicit parameter **of a `#[zbus(signal)]` declaration**. zbus's macro removes the
        /// first typed input unconditionally when `is_signal` is true
        /// (`zbus_macros-5.19.0/src/iface.rs:222-232`), so this declaration needs no attribute —
        /// which is why it carries none. zbus 5.19 auto-injects the emitter when it is absent but
        /// then treats whatever sits in the FIRST position as the emitter and calls `.emit()` on
        /// it, so `state_changed(enabled: bool, t: f64)` fails to compile with `no method named
        /// 'emit' found for type 'bool'`. The emitter is not part of the D-Bus signature, so the
        /// wire form stays `StateChanged(bool, double)`.
        ///
        /// 🔴 **AN ORDINARY METHOD TAKES A DIFFERENT PATH ENTIRELY**, and this is the correction
        /// that matters for the three changing methods above. They go through `ArgAttributes`
        /// (`iface.rs:69`, consumed at `iface.rs:1031-1108`), which keys on the
        /// `#[zbus(signal_emitter)]` **ATTRIBUTE**, not on position. So the spelling there is
        /// `#[zbus(signal_emitter)] signal_emitter: SignalEmitter<'_>` — annotated, and BY VALUE,
        /// because the macro binds `SignalEmitter::new(conn, path)` by value. A bare parameter, or
        /// a by-reference one, does not compile; see `toggle`'s table.
        #[zbus(signal)]
        async fn state_changed(
            signal_emitter: &zbus::object_server::SignalEmitter<'_>,
            enabled: bool,
            t: f64,
        ) -> zbus::Result<()>;
    }

    /// The REAL introspection XML for this interface, produced by zbus's own generated code from the
    /// impl above — not a hand-written list.
    ///
    /// ## 🔴 WHY THIS EXISTS RATHER THAN THE TEST NAMING `zbus` ITSELF
    ///
    /// `04-01`'s plan text has the test call `__zbus_get_interfaces()`. That function does not exist
    /// in zbus 5.19 (measured: `zbus_macros-5.19.0/src/iface.rs` emits `impl Interface` whose
    /// introspection entry point is `fn introspect_to_writer(&self, writer, level)`; there is no
    /// `__zbus_get_interfaces` in the crate).
    ///
    /// 🔴 **`04-01` ALSO SAID SOMETHING HERE THAT WAS FALSE, AND `05-01` FALSIFIED IT.** The original
    /// clause read: *"`zbus` is an OPTIONAL dependency, not a dev-dependency, so an integration test
    /// cannot name it — and `04-01` must not add a dev-dependency, because that would move the
    /// dependency graph the boundary gate measures."* **The "cannot name it" part is wrong.**
    ///
    /// The measured truth: `zbus` is an activated **optional `[dependencies]`** entry, and Cargo
    /// passes `--extern` for every activated dependency to test targets. Two witnesses, both local:
    ///
    /// 1. `05-01` names `zbus` from `tests/location_geoclue.rs` — serving a fake GeoClue2 on a
    ///    private bus through `#[zbus::interface]` — with **no manifest change at all**.
    /// 2. `target/debug/deps/control_client-*` contains monomorphised
    ///    `zbus::connection::{impl#1}::request_name_with_flags`,
    ///    `zbus::object_server::dispatch_method_call_try` and
    ///    `zbus::connection::start_object_server` — i.e. the test target links and instantiates
    ///    `zbus` symbols, which is only possible if `--extern zbus` reached it.
    ///
    /// ⚠️ **THE SECOND HALF OF THE ORIGINAL REASONING STILL STANDS, AND IS STILL THE REAL ONE:**
    /// adding a dev-dependency *would* move the dependency graph the boundary gate measures, so
    /// `Cargo.toml` stays byte-untouched. That is the reason this function exists, and it is a
    /// different reason from the one `04-01` gave.
    ///
    /// So the introspection happens HERE, where `zbus` is legitimately in scope, and the test parses
    /// the XML this returns. That keeps the assertion honest — the name set it checks is the name set
    /// the bus will actually expose, produced by the same macro that serves the calls — while
    /// leaving `Cargo.toml` byte-untouched.
    pub fn interface_xml<D: ControlDispatch>(dispatch: D) -> String {
        let service = Meredian::new(dispatch);
        let mut out = String::new();
        <Meredian<D> as zbus::object_server::Interface>::introspect_to_writer(
            &service, &mut out, 0,
        );
        out
    }
}

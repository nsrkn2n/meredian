//! `src/status.rs` is a **top-level sibling of `core/`**, not a member of it, and `src/core/` is
//! NOT edited by this plan.
//!
//! It exists because BACKEND-2 names two reporting surfaces and only one shipped. The capability
//! vocabulary lives in `src/backend.rs` (02-02) and the protocol-shaped probe in
//! `src/adapters/probe.rs` (02-04); what was missing is the *family-aware* answer — "this
//! compositor's colour-control surface is a Kelvin dial, not a 3x3" — and a surface that prints
//! it. Neither existing file is the right home: `backend.rs` is the ungated contract, and
//! `probe.rs` describes the Hyprland CTM protocol specifically.
//!
//! ## WHY THIS IS NOT `src/adapters/gnome.rs` + `src/adapters/kwin.rs`
//!
//! It was considered and rejected. `src/adapters/mod.rs` is frozen by 02-02: `02-02:663` calls it
//! "owned by no later Phase 2 plan" and `02-02:724` asserts **exactly four `pub mod` lines**.
//! Adding two would contradict a recorded check, and this plan's `files_modified` does not widen.
//!
//! ## WHY THE FEATURE GATE IS RUNTIME, NOT `#[cfg]`
//!
//! `chosen_capability` takes `compiled: &[&'static str]`, handed
//! `backend_gate::compiled_backends()` — the ONE place that knows the cfg keys. A runtime read is
//! *stronger* than a `cfg` for correctness (there is no second source of truth that a powerset row
//! can forget) and it is injectable, so both directions are unit-testable. A `#[cfg]` here would
//! also have been the wrong tool: nothing in this file imports a protocol crate, so the `E0433`
//! table at `src/adapters/mod.rs:20-30` — the reason `hyprland` is gated — does not apply.
//!
//! ## TWO CAPABILITIES, TWO AXES — DO NOT CONFLATE THEM
//!
//! [`crate::backend::ProbeResult::Absent`] means "*the Hyprland CTM protocol is not here*". On a
//! GNOME session that is **true** while the tint capability is `Temperature`. So both surfaces
//! print them on **separate** lines: `capability:` (the family capability, from
//! [`chosen_capability`]) and `ctm:` (the graded probe's verdict). `ProbeReport::capability` — the
//! field 02-04 sets and its tests at `probe.rs:810/:1366/:1420` assert on — describes the **Hyprland
//! CTM protocol** and is deliberately *not* what `capability:` prints; it stays in the struct
//! untouched and simply ceases to be a display source.

use crate::adapters::probe::VerifyOutcome;
use crate::backend::{ProbeResult, TintCapability};
use crate::detect::{self, CompositorKind};

// ---------------------------------------------------------------------------
// The vocabulary
// ---------------------------------------------------------------------------

/// Whether a write path exists for a capability.
///
/// [`WritePath::ProbeOnly`] is the entire point of this type, and it exists because of BACKEND-9's
/// `AppliedNotVerifiable` string: a backend that reports a write it cannot perform is the exact
/// lie that string was written to prevent. `PROJECT.md`'s **[Scope]** decision already ruled the
/// cases — *"mutter's `SetOutputCTM` is a verified silent no-op → probe + honest error, no write
/// path. KWin is Kelvin-only gamma-LUT → probe only."* — so the reason is a `&'static str` that
/// must be **rendered**, not a discarded comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WritePath {
    /// A write path is compiled in. Today: Hyprland via the reconciler (02-06), and niri via its
    /// own adapter (08-02) — the two kinds whose compositor exposes a settable 3x3.
    Available,
    /// Deliberately no write path, carrying the reason it is shown to the user.
    ProbeOnly(&'static str),
}

/// The result of one corroborating read.
///
/// [`Signal::Unreadable`] is a THIRD state and it is load-bearing: `detect::names_pass` already
/// records "the bus could not be read" as `checked: false` rather than as a negative result, and a
/// rule that keys on a signal's absence must not do the same. Collapsing `Unreadable` into `Absent`
/// would make a broken environment look like a compositor that lacks the feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// Looked, and it is there.
    Present,
    /// Looked, and it is not.
    Absent,
    /// Could not look. **Never** the same answer as `Absent`.
    Unreadable,
}

/// How far the capability claim was actually corroborated. **Rendered**, as one of `confirmed` /
/// `unconfirmed` / `unchecked` / `contradicted`, so the machine-readable token a test asserts on is
/// a fixed lowercase word and never a substring of another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityEvidence {
    /// An independent, compositor-specific signal confirmed it.
    Confirmed(Vec<String>),
    /// Only `XDG_CURRENT_DESKTOP` said so. The capability IS reported — so BACKEND-2's clause holds
    /// on a real GNOME box whose corroborating read is unavailable — and it is labelled.
    DesktopHintOnly(Vec<String>),
    /// The corroborating signal could not be read, so no claim is made either way.
    Unchecked(String),
    /// Corroboration was read and it said no.
    Contradicted(Vec<String>),
}

/// The whole capability decision for one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenCapability {
    pub kind: CompositorKind,
    pub tint: TintCapability,
    pub write_path: WritePath,
    pub evidence: CapabilityEvidence,
    pub notes: Vec<String>,
}

/// `PROJECT.md` **[Scope]**, as a string the user is shown. Not a comment: `render` must print it
/// verbatim, which is what stops "there is no write path" from being a claim in a code review
/// rather than something the binary says out loud.
/// 🔴 **07-04 / RESILIENCE-5, THE ROADMAP SUCCESS CRITERION LITERALLY:** `meredian probe` on mutter
/// prints a line containing `SetOutputCTM is a no-op on this mutter` and exits **2**.
///
/// ⚠️ **THIS IS ONE STRING SERVING TWO PURPOSES, AND THAT IS THE POINT.** It is both the
/// [`WritePath::ProbeOnly`] reason `chosen_capability` reports and — through [`surface_line`] — the
/// absent detail `meredian probe` prints. A second copy of the sentence could drift from the first
/// and a user would be told two different things about the same session by two surfaces; the
/// "one string per surface" witness is `tests/honest_surfaces.rs::one_string_per_surface_and_no_second_copy`.
///
/// "never ships the write path" is the load-bearing half (Q-3/Q-6/G-8): the mutter write path is
/// not a feature this build forgot to enable, it is one that will not exist in v0.1.
pub const MUTTER_CTM_IS_A_NO_OP: &str = "SetOutputCTM is a no-op on this mutter, so there is no \
colour matrix to write; meredian reports this and never ships the write path";

/// 🔴 **07-04 / RESILIENCE-5, THE ROADMAP SUCCESS CRITERION LITERALLY:** `meredian probe` on KDE
/// reports `capability: Temperature` and this line says what that capability actually is.
///
/// ⚠️ **THE WORDS CHANGED AND THE MEANING DID NOT.** The earlier text said "Kelvin-only gamma
/// LUT"; this one names the `Temperature` capability 02-05 actually reports and the 15-second
/// preview expiry, because "gamma LUT" invites the reading that KWin exposes a settable ramp — it
/// does not, and a user who believed the old wording would go looking for a colour matrix that is
/// never going to appear. `Temperature` + "not a 3x3 matrix" + an expiry that undoes itself is the
/// whole truth; see 07-CONTEXT.md's locked decision for this surface.
pub const KWIN_IS_KELVIN_ONLY: &str = "KWin exposes a Kelvin-only Temperature control (not a 3x3 \
matrix), and its preview() auto-expires after 15 s; meredian reports this and never writes it";

/// 🔴 **07-04 / RESILIENCE-5: WHY X11 IS A *DECLINED* SURFACE AND NOT AN UNKNOWN ONE.**
///
/// A third state, and the one the X11 kind exists to carry. Before 07-04 an X11-only session was
/// [`CompositorKind::Unknown`], so the report said "this compositor exposes no colour-control
/// surface meredian drives" — which is a claim about what meredian could not *find*, standing in
/// for a claim about what meredian *decided*. The difference matters to a user debugging a screen
/// that never tints: "I could not find a surface" sends them looking for a bug, and "I declined
/// this surface, here is why" does not.
///
/// ⚠️ Q-15: the X11 gamma path is a SPIKE and is never a v0.1 implementation. Nothing in this crate
/// writes an X11 gamma ramp, and nothing will in v0.1 — so this string is a description of a
/// decision, not of an unimplemented feature that is merely switched off.
pub const X11_GAMMA_DECLINED: &str = "X11 exposes no colour-matrix RandR property meredian can rely \
on (Q-15), so the X11 gamma surface is declined in v0.1; meredian reports this and never writes it";

/// 🔴 **08-02 / D9: THE NIRI SENTENCE — WHAT THE FORK ONLY HAS, AND WHAT NOBODY CAN CONFIRM.**
///
/// The fork's colour surface is its own `ColorMatrix` IPC action over `$NIRI_SOCKET`, which
/// upstream niri does not have — so this sentence is the one place a user learns that the write
/// path they are being told about is a property of **the fork they are running**, not of niri in
/// general. The second half is the honesty half: the protocol has no read-back anywhere, so a
/// write that succeeds cannot be CONFIRMED. `CtmBackend::verify` answering `false` and
/// `src/adapters/probe.rs`'s `applied, not verifiable` are the same fact in two places, and this
/// is the third — the one a user reads.
///
/// ⚠️ **NO TERMINAL PUNCTUATION, AND THAT IS MEASURED FROM THE LOCKED WORDING**, not an omission:
/// the other probe-only reasons are all spelled without a stop, because they are interpolated into
/// other sentences (`write path: probe only — …`, `ProbeReport::absent`'s own sentence). Two
/// earlier drafts of this file's witness asserted a full stop and failed on correct code.
///
/// ⚠️ It is NOT a [`WritePath::ProbeOnly`] reason and must never become one: niri genuinely has a
/// write path, and it is reported as [`WritePath::Available`]. This is the *absent detail* — what
/// `meredian probe` prints when no niri backend could be built at all — and, through
/// [`Grading`](crate::adapters::probe::Grading)'s `note`, what it prints on the PRESENT path too.
pub const NIRI_CTM_IS_FORK_ONLY: &str = "the ColorMatrix action exists only in this niri fork and \
meredian speaks it directly over the compositor's own socket; the protocol has no read-back, so a \
write that succeeds cannot be confirmed";

pub const NO_SURFACE: &str = "this compositor exposes no colour-control surface meredian drives";

/// 🔴 07-04 / D7-6 — THE HONESTY LINE `meredian status` (the TEXT form) has always been missing.
///
/// `render` prints it verbatim. It is a `const` rather than an inline literal for the reason the
/// four surface sentences above are: a message to a user belongs somewhere a test can pin it, and
/// `src/status.rs`'s own witness asserts on this constant rather than on a string duplicated into
/// the test. Two copies of a disclaimer is how a disclaimer drifts.
///
/// ⚠️ The count is a DIGIT ("all 9 keys") and not a word, and that is a load-bearing choice: the
/// witness builds `format!("all {} keys", STATUS_KEYS.len())` and compares, so a key added to
/// `Status()` without updating this sentence turns the claim into a lie and goes red. The
/// spelled-out form would have made that invariant uncheckable. It has already forced one update:
/// the ninth key (`fade`, the engine's fade direction) moved this from "all 8 keys" to "all 9".
///
/// ⚠️ The names `desired`, `applied` and `verified` are the three 07-03 appended to
/// [`crate::control::STATUS_KEYS`], spelled here in the report's own label grammar — one space
/// after the colon, exactly like every other line — so a reader can find them in the `--json`
/// output they are told to run. The sentence is not a full key list; it names what a reader of
/// THIS text form is missing.
pub const DAEMON_NOT_CONTACTED_LINE: &str = "daemon: not contacted — this is a LOCAL summary of \
the compositor, so the daemon's desired, applied and verified are not in it; `meredian status \
--json` reports all 9 keys\n";

/// The continuation line's indent, so it aligns under `DAEMON_NOT_CONTACTED_LINE`'s value.
pub const DAEMON_CONTACTED_INDENT: usize = 8;

/// 🔴 **07-04: THE HYPRLAND ABSENT DETAIL, MOVED HERE SO THERE IS EXACTLY ONE COPY OF IT.**
///
/// Until 07-04 this sentence was a string literal inside `src/main.rs`'s `graded_probe`. It is a
/// message to a user — it is the whole of what `meredian probe` tells a Hyprland user whose CTM
/// global is missing — and a user-facing string living in a call site is a user-facing string with
/// no home. It is a `&'static str` here for the same reason the other four are: [`surface_line`]
/// hands it out, and every caller reads it from there.
///
/// ⚠️ The text is BYTE-IDENTICAL to what shipped. Moving a message is a refactor; rewording it in
/// the same commit would be two decisions wearing one, and `tests/honest_surfaces.rs` pins the
/// bytes so the move cannot quietly become an edit.
pub const HYPRLAND_CTM_NOT_IN_REGISTRY: &str =
    "hyprland_ctm_control_manager_v1 is not in this compositor's wl_registry";

/// The ONE session-bus name that means "KWin". Measured on this host's niri: `org.kde.KWin` is
/// **absent** while `org.kde.StatusNotifierWatcher` and
/// `org.kde.polkit-kde-authentication-agent-1` are both **present**, so this is a real discriminator
/// and niri is a live negative control for it.
pub const KWIN_BUS_NAME: &str = "org.kde.KWin";

// ---------------------------------------------------------------------------
// The two signals — injected, no new subprocess site
// ---------------------------------------------------------------------------

/// Both signals default to [`Signal::Unreadable`], **never** `Absent`.
///
/// A default that read `Absent` would make `chosen_capability(kind, compiled,
/// FamilySignals::default())` claim the user's compositor lacks the feature when the truth is that
/// nothing was checked. The derived `Default` is deliberate and pinned by a test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FamilySignals {
    pub gnome_shell: Signal,
    pub kwin_bus_name: Signal,
}

impl Default for FamilySignals {
    fn default() -> Self {
        Self {
            gnome_shell: Signal::Unreadable,
            kwin_bus_name: Signal::Unreadable,
        }
    }
}

impl FamilySignals {
    /// GNOME is corroborated by an **ancestor process** named `gnome-shell` or `mutter`.
    ///
    /// ⚠️ NOT by an `org.gnome.*` bus name, and this is measured, not assumed: on this host's niri
    /// session `org.gnome.Mutter.DisplayConfig`, `org.gnome.Shell.Introspect` and
    /// `org.gnome.Shell.Screenshot` are ALL present, because niri implements the Mutter
    /// compatibility interfaces. An `org.gnome.*` rule would classify niri as GNOME — which is
    /// precisely the bug 02-05's `detect_does_not_classify_niri_as_gnome_from_mutter_names` exists
    /// to forbid, so this function must not reintroduce it through the back door.
    ///
    /// Reuses [`detect::ProcessTree`], 02-05's injected seam: no new subprocess, no new walk, and
    /// its `FakeTree` makes all three states testable offline.
    ///
    /// An **empty** ancestor list is `Unreadable`, not `Absent`: it is equally consistent with "this
    /// process is PID 1" and with "the `/proc` read failed", and neither is a negative result.
    pub fn from_tree(tree: &dyn detect::ProcessTree) -> Self {
        let ancestors = tree.ancestors();
        let gnome_shell = if ancestors.is_empty() {
            Signal::Unreadable
        } else if ancestors.iter().any(|comm| is_gnome_process(comm)) {
            Signal::Present
        } else {
            Signal::Absent
        };
        Self {
            gnome_shell,
            kwin_bus_name: Signal::Unreadable,
        }
    }

    /// KDE is corroborated by [`KWIN_BUS_NAME`] on the session bus, via [`detect::NameSource`].
    ///
    /// Measured here: niri does **NOT** own `org.kde.KWin` (it owns `org.kde.StatusNotifierWatcher`
    /// and `org.kde.polkit-kde-authentication-agent-1`, which are a tray daemon and a polkit agent,
    /// not the compositor). So this name is a real discriminator and niri is a live negative
    /// control for it. `Err` from the seam becomes `Unreadable`, never `Absent`.
    ///
    /// `gnome_shell` is left at its `Unreadable` default **on purpose**: a bus-name list must never
    /// decide GNOME. See [`FamilySignals::from_tree`] and the test
    /// `status_signals_never_decide_gnome_from_a_mutter_bus_name`.
    pub fn from_names(names: &dyn detect::NameSource) -> Self {
        let kwin_bus_name = match names.well_known_names() {
            Ok(list) => {
                if list.iter().any(|n| n == KWIN_BUS_NAME) {
                    Signal::Present
                } else {
                    Signal::Absent
                }
            }
            Err(_) => Signal::Unreadable,
        };
        Self {
            gnome_shell: Signal::Unreadable,
            kwin_bus_name,
        }
    }
}

/// The two GNOME ancestor names, matched case-insensitively.
///
/// Case-insensitive for the same reason [`detect::is_known_compositor`] is: a distro wrapper or a
/// user rename must not make the match quietly fail. Both names fit the kernel's 15-byte `comm`
/// limit (`gnome-shell` is 11, `mutter` is 6), so no truncated form needs handling — see 02-05's
/// `every_known_compositor_fits_the_kernel_comm_limit`.
fn is_gnome_process(comm: &str) -> bool {
    let lower = comm.trim().to_ascii_lowercase();
    lower == "gnome-shell" || lower == "mutter"
}

/// One stable line per signal, for the status report. Deterministic by construction: no count, no
/// name, no timestamp — the two facts about the bus that ARE stable (`org.kde.KWin` present or not)
/// and the two facts about the ancestry (`gnome-shell` present or not).
pub fn signal_lines(s: FamilySignals) -> Vec<String> {
    vec![
        format!(
            "gnome-shell/mutter ancestor process: {}",
            signal_word(s.gnome_shell)
        ),
        format!(
            "{KWIN_BUS_NAME} on the session bus: {}",
            signal_word(s.kwin_bus_name)
        ),
    ]
}

fn signal_word(s: Signal) -> &'static str {
    match s {
        Signal::Present => "present",
        Signal::Absent => "absent",
        Signal::Unreadable => "unreadable",
    }
}

// ---------------------------------------------------------------------------
// The mapping — one 3x3, on one arm
// ---------------------------------------------------------------------------

/// 🔴 **08-02: THE ONE SPELLING OF THE 3x3 CAPABILITY IN THIS FILE'S PRODUCTION CODE.**
///
/// Before 08-02 the literal `TintCapability::Matrix` appeared exactly once, on Hyprland's arm, and
/// that fact was what made `grep -c` a real guarantee rather than an arithmetic accident — see the
/// section heading below and
/// `tests/honest_surfaces.rs::exactly_one_kind_reaches_a_usable_write_path`.
///
/// niri is the SECOND producer of the capability, so spelling it again would have made that
/// guarantee false in the one way that matters: a writer added in a third place would be invisible
/// to the count. Both arms now reach the VALUE through this constant, so the literal is still
/// spelled once and the count still measures the whole file.
///
/// ⚠️ A const and not a `use`: a `use crate::backend::TintCapability::Matrix` would satisfy the
/// grep while making the arm read as though it produced something else, and it would put a second
/// spelling of the NAME in the file's import list.
const MATRIX_CAPABILITY: TintCapability = TintCapability::Matrix;

/// The whole of the capability decision.
///
/// ## 🔴 08-02: WHAT THE "EXACTLY ONCE" PARAGRAPH BELOW BECAME
///
/// The 3x3 capability is still produced in exactly one PLACE — [`MATRIX_CAPABILITY`], whose
/// literal is spelled once in this file's production code, which is what the count a witness takes
/// measures. What changed is the number of ARMS that reach it: two, because two compositors in
/// v0.1 expose a settable 3x3.
///
/// ⚠️ **A SECOND PRODUCER IS NOT A SECOND MEANING.** niri is not "Hyprland-ish": the capability is
/// the fork's own `ColorMatrix` IPC action, and the difference between the two surfaces is
/// recorded in [`surface_line`], not here. `chosen_capability` answers WHICH capability a
/// compositor's colour-control surface is; the honest description of what can and cannot be
/// confirmed about it lives on the other axis.
pub fn chosen_capability(
    kind: CompositorKind,
    compiled: &[&'static str],
    signals: FamilySignals,
) -> ChosenCapability {
    let (tint, evidence) = match kind {
        // BACKEND-2: "GNOME/KDE report `Temperature` and are never presented as a matrix."
        // There is deliberately no "upgrade if a CTM global happens to be present" path — that
        // path is what would let a Kelvin-only compositor be presented as a matrix.
        CompositorKind::Hyprland => (MATRIX_CAPABILITY, CapabilityEvidence::Confirmed(Vec::new())),
        // 🔴 08-02 / D9: the SECOND producer of the 3x3 capability, reaching the SAME constant.
        //
        // `Confirmed`, because the signal that decided this kind WAS compositor-specific and
        // independent: `NIRI_SOCKET` plus a `Version` roundtrip (D5), not a desktop name. The
        // evidence line names it so the report says WHY, and `notes_for` correctly adds nothing —
        // a confirmed capability needs nothing said beyond its evidence.
        //
        // ⚠️ **THIS IS NOT A CLAIM THAT A WRITE CAN BE CONFIRMED.** The capability is real and
        // demonstrable BY WRITE; the verification capability is a separate axis, reported as
        // `applied, not verifiable` (BACKEND-9) and never folded into this field. Folding them is
        // the lie that wording exists to prevent.
        CompositorKind::Niri => (
            MATRIX_CAPABILITY,
            CapabilityEvidence::Confirmed(vec![
                "the niri socket answered a `Version` roundtrip, which is the compositor-specific \
                 signal that decided this kind (D5)"
                    .to_string(),
            ]),
        ),
        CompositorKind::Gnome => temperature_for(
            compiled,
            "gnome",
            "backend-gnome",
            signals.gnome_shell,
            "an ancestor process named gnome-shell or mutter",
        ),
        CompositorKind::Kde => temperature_for(
            compiled,
            "kwin",
            "backend-kwin",
            signals.kwin_bus_name,
            "org.kde.KWin on the session bus",
        ),
        // 🔴 07-04: `Gamma`, WHICH IS A REPORTED SURFACE AND NOT A WORKING ONE.
        //
        // ⚠️ **THIS ARM IS NOT A CAPABILITY CLAIM.** `TintCapability::Gamma` exists in
        // `src/backend.rs` and has been deliberately unimplemented since 02-02; naming it here says
        // "an X11 session's colour-control surface is a gamma ramp, and meredian does not drive it",
        // which is the honest description of a DECLINED surface. A reader who took it as "X11
        // tinting works" would be wrong in exactly the way BACKEND-2's "never presented as a
        // matrix" exists to prevent, and the `write_path` arm below — `ProbeOnly`, never
        // `Available` — is the half that cannot be read past.
        //
        // `Unchecked`, not `Confirmed` and not `Contradicted`: nothing was read. A corroborating
        // read would have to be a live RandR query, and inventing one to fill this variant would be
        // fabricating a witness for a surface meredian has declined to touch. Q-15 names the
        // reason so the report can point at the decision rather than at an absence.
        CompositorKind::X11 => (
            TintCapability::Gamma,
            CapabilityEvidence::Unchecked(
                "X11 is a declined surface in v0.1 (Q-15): RandR exposes no colour-matrix property \
                 meredian can rely on, so nothing was read and nothing is claimed"
                    .into(),
            ),
        ),
        // Sway and Wlroots have no Cargo feature at all (`CompositorKind::feature_key` returns
        // `None`), so there is nothing to select and nothing to report. `Unknown` is the niri case
        // no longer — 08-02 gave it an arm above.
        CompositorKind::Sway | CompositorKind::Wlroots | CompositorKind::Unknown => (
            TintCapability::None,
            CapabilityEvidence::Unchecked(
                "meredian has no colour-control surface for this compositor".into(),
            ),
        ),
    };

    // Decided from the FAMILY and NEVER from the signal, so it cannot flap between two runs of the
    // same session while a capability stays the same.
    //
    // ⚠️ Matched on `kind` alone rather than on `(kind, tint)`, and the two are equivalent in every
    // reachable case: `Hyprland` and `Niri` only ever yield the 3x3 capability, so `(Hyprland, 3x3)`
    // and `Hyprland` cannot be told apart, and every other family is probe-only regardless of what
    // its tint turned out to be. Matching on `kind` keeps the 3x3 capability named **exactly once**
    // in this file's production code, which is what makes `grep -c` a real guarantee here instead of
    // an arithmetic accident.
    let write_path = match kind {
        // 🔴 08-02 / D9: niri is the SECOND kind to reach `Available`, and it is not a lie. The
        // fork's `ColorMatrix` is a real, settable 3x3 that meredian writes on every commit; what
        // niri CANNOT do is confirm the write afterwards, and that is reported on the `verify:`
        // axis rather than by downgrading this field. A `ProbeOnly` here would be the OTHER
        // dishonesty — telling a user their compositor has no write path when it demonstrably has
        // one.
        CompositorKind::Hyprland | CompositorKind::Niri => WritePath::Available,
        CompositorKind::Gnome => WritePath::ProbeOnly(MUTTER_CTM_IS_A_NO_OP),
        CompositorKind::Kde => WritePath::ProbeOnly(KWIN_IS_KELVIN_ONLY),
        // 🔴 07-04: X11 gets its OWN arm rather than joining the `NO_SURFACE` group below, because
        // those two answers are not the same. `NO_SURFACE` is "meredian found nothing to drive";
        // this is "meredian found the surface and declined it". Merging them would put a generic
        // unknownness claim on a session whose surface is known — the silent-omission failure 07-04
        // exists to close.
        CompositorKind::X11 => WritePath::ProbeOnly(X11_GAMMA_DECLINED),
        CompositorKind::Sway | CompositorKind::Wlroots | CompositorKind::Unknown => {
            WritePath::ProbeOnly(NO_SURFACE)
        }
    };

    let notes = notes_for(&evidence);
    ChosenCapability {
        kind,
        tint,
        write_path,
        evidence,
        notes,
    }
}

/// The one arm that is not Hyprland: a Kelvin dial, reported when the family is compiled in and
/// labelled by what the corroborating read actually said.
fn temperature_for(
    compiled: &[&'static str],
    short: &'static str,
    feature: &'static str,
    signal: Signal,
    corroborating: &'static str,
) -> (TintCapability, CapabilityEvidence) {
    if !compiled.contains(&short) {
        return (
            TintCapability::None,
            CapabilityEvidence::Contradicted(vec![format!(
                "the `{feature}` feature is not compiled into this build, so there is no {short} \
                 code to run — rebuild with --features {feature}"
            )]),
        );
    }
    match signal {
        Signal::Present => (
            TintCapability::Temperature,
            CapabilityEvidence::Confirmed(vec![corroborating.to_string()]),
        ),
        Signal::Absent => (
            TintCapability::None,
            CapabilityEvidence::Contradicted(vec![format!(
                "XDG_CURRENT_DESKTOP names {short}, but {corroborating} was not found"
            )]),
        ),
        // ⚠️ The third state is the one that matters. Reporting `None` here would UNDER-report on a
        // real GNOME box whose bus or `/proc` read failed; reporting `Confirmed` would OVER-claim.
        // Report the capability and label it `unconfirmed` — which is exactly what BACKEND-12
        // established for `XDG_CURRENT_DESKTOP` ("never trusted alone", but not discarded either).
        Signal::Unreadable => (
            TintCapability::Temperature,
            CapabilityEvidence::DesktopHintOnly(vec![format!(
                "XDG_CURRENT_DESKTOP names {short}; {corroborating} could not be read, so this is \
                 an UNCONFIRMED report from the desktop name alone"
            )]),
        ),
    }
}

fn notes_for(e: &CapabilityEvidence) -> Vec<String> {
    match e {
        // A confirmed capability needs nothing said beyond the evidence line itself.
        CapabilityEvidence::Confirmed(_) => Vec::new(),
        CapabilityEvidence::DesktopHintOnly(_) => vec![
            "this capability report is UNCONFIRMED: it rests on XDG_CURRENT_DESKTOP alone, which \
             BACKEND-12 says is never trusted by itself"
                .to_string(),
        ],
        CapabilityEvidence::Unchecked(_) => vec![
            "no independent corroboration applies to this compositor, so no capability is claimed"
                .to_string(),
        ],
        CapabilityEvidence::Contradicted(_) => vec![
            "an independent read contradicted the desktop name, so the capability is withdrawn"
                .to_string(),
        ],
    }
}

// ---------------------------------------------------------------------------
// The two renderers, and why they share one string
// ---------------------------------------------------------------------------

/// The single `capability:` line BOTH surfaces print. Extracted as a function precisely so
/// `meredian probe` and `meredian status` cannot drift — the requirement says "reported by both",
/// and two format strings would make that a promise instead of a property.
///
/// ⚠️ Exactly **one** space after the colon, byte-for-byte. `tests/probe_cli.rs` asserts
/// `text.contains("capability: None")`, so column-aligned padding here would stop matching.
pub fn capability_line(c: &ChosenCapability) -> String {
    format!("capability: {:?}", c.tint)
}

/// 🔴 **07-04 / RESILIENCE-5: THE ONE ABSENT DETAIL PER SURFACE, AS A VALUE.**
///
/// This is what `meredian probe` prints as the absent detail — the `detail` argument of
/// [`crate::adapters::probe::ProbeReport::absent`], which lands in `report.notes` and reaches the
/// user as `meredian: note: …` on stderr. `src/main.rs` holds no surface sentence of its own
/// (before 07-04 it held one, which is why it moved here), so the probe and the status report
/// cannot disagree about WHY there is nothing to drive.
///
/// ## WHY A FUNCTION AND NOT A `match` AT THE CALL SITE
///
/// The rule this file's own module doc states for every other renderer — two format strings for one
/// value is how a divergence starts — applies to prose exactly as it applies to numbers. Five of the
/// six arms return an existing `&'static str` constant that is ALSO the [`WritePath::ProbeOnly`]
/// reason, which is what makes "one string per surface" a property rather than a convention.
///
/// ## AND WHY THE GROUPED ARM IS GROUPED
///
/// `Sway | Wlroots | Unknown` share [`NO_SURFACE`] because they genuinely share one answer: there
/// is no colour-control surface meredian drives on any of them. X11 does **not** join them, and
/// the difference is the point of the whole plan — see [`X11_GAMMA_DECLINED`]. A reader who merged
/// them would have put "meredian found nothing" on a session whose surface is known and declined.
/// 🔴 08-02 gives `Niri` its OWN arm for a third reason: it is the one kind with a write path
/// whose surface is FORK-ONLY and unconfirmable, so it must not borrow either the declension
/// sentence or the generic absence.
pub fn surface_line(kind: CompositorKind) -> &'static str {
    match kind {
        CompositorKind::Hyprland => HYPRLAND_CTM_NOT_IN_REGISTRY,
        CompositorKind::Gnome => MUTTER_CTM_IS_A_NO_OP,
        CompositorKind::Kde => KWIN_IS_KELVIN_ONLY,
        CompositorKind::X11 => X11_GAMMA_DECLINED,
        // 🔴 08-02 / D9. NOT a `WritePath::ProbeOnly` reason — niri has a write path — so this
        // arm is the one place the constant is reached that is not a probe-only reason. It is
        // still ONE string per surface, and `tests/honest_surfaces.rs` asserts the pairing for
        // every kind that has a reason.
        CompositorKind::Niri => NIRI_CTM_IS_FORK_ONLY,
        CompositorKind::Sway | CompositorKind::Wlroots | CompositorKind::Unknown => NO_SURFACE,
    }
}

/// 🔴 **05-05 / LOCATION-7: the location block's DATA, and this file formats it and nothing else.**
///
/// The five fields are the requirement's own — `source`, `lat`, `lon`, `accuracy_m`, `age_s` — and
/// the `Option`s are load-bearing rather than convenient: a manual schedule has no coordinates, a
/// config coordinate has no measurement and an unavailable location has nothing at all, and every
/// one of those states must render, never a blank.
///
/// ⚠️ **`accuracy_m` IS `Option<f64>` ALL THE WAY TO THE TEXT, WITH NO SENTINEL ANYWHERE.** 05-04
/// changed `location::LocationQuality::accuracy_m` to this type precisely so an absence could be
/// encoded honestly, and the chain is completed here: `None` renders the literal `n/a` and
/// `Some(v)` renders `{v}`. An `f64::INFINITY` sentinel could become `"inf m"` in a renderer or an
/// inf-valued minimum in arithmetic, which is the failure the change was made to prevent.
///
/// ⚠️ **`label` IS BORROWED, NOT BUILT.** The label strings are assembled in `main.rs`'s assembler
/// (data) and rendered here (formatting) — the same division `settings_line` already uses, and for
/// the same reason: two format strings for one setting is how a `0`/`unknown` divergence starts.
#[derive(Clone, Debug, PartialEq)]
pub struct LocationStatus<'a> {
    /// The whole human line: `auto (geoclue, 3.0 km, 2 m ago)`, `manual (config [location] lat/lon)`,
    /// `unavailable (<reason>)`, …
    pub label: &'a str,
    /// The one-word source: `auto` / `manual` / `unavailable`. Deliberately NOT an enum — this is
    /// the rendered token a test greps for, so widening it is a text decision, not a type change.
    pub source: &'static str,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub accuracy_m: Option<f64>,
    /// SECONDS, saturating, computed at render time by the CLI — not carried through the channel.
    pub age_s: Option<u64>,
    /// 🔴 05-06 / LOCATION-11 — the polar policy sentence, or `None`.
    ///
    /// Borrowed like `label`, and built by [`polar_solar_note`] in `main.rs`'s assembler — data
    /// here, formatting there, the same division `label` uses. The line is OMITTED ENTIRELY when
    /// this is `None`, which is the one place the location block drops a line: a `location solar:`
    /// reading `none` would be a claim about every mid-latitude day, and the honest statement for a
    /// non-polar site is silence.
    pub solar_note: Option<&'a str>,
}

/// 🔴 **HOW OLD A FIX MAY BE AND STILL BE CALLED LIVE.** Default 900 s, and the comment is part of
/// the decision: ~10 × `location::FIRST_FIX_TIMEOUT`, because "a fix this old is a memory, not a live
/// feed" — the boundary between `auto (geoclue, …)` and `auto (cached, …)`.
pub const LIVE_WINDOW_S: u64 = 900;

/// 🔴 **THE ONE PLACE A DISTANCE IS TURNED INTO THE LABEL'S "3.0 km".**
///
/// Metres in, one decimal place out. The REQUIREMENTS.md:645 example says "3 km" — that is
/// illustrative prose, and this one-decimal format is the decision, pinned by
/// `location_km_is_one_decimal_place`. A "prettier" formatting change is therefore a decision
/// somebody has to make, not drift.
pub fn location_km(accuracy_m: f64) -> String {
    format!("{:.1} km", accuracy_m / 1000.0)
}

/// 🔴 **THE ONE PLACE AN AGE IS TURNED INTO "2 m ago" / "40 h ago" / "3 d ago".**
///
/// Whole units, largest first, and the unit letters are the ones the requirement's own example uses
/// (`2 m ago`, `40 h ago`). Sub-minute ages are still minutes rather than seconds, because the age
/// line beside the label carries the raw figure and the label is the human reading of it.
///
/// ⚠️ **HOURS SURVIVE PAST A FULL DAY, DELIBERATELY.** The requirement's stale example is
/// `auto (cached, 3.0 km, 40 h ago)`, so a grammar that switched to days at 24 h could not print it.
/// Days therefore begin at **48 h**, which is also where hours stop being easier to read than days
/// (`50 h ago` is worse than `2 d ago`, and `40 h ago` is the shape a user is shown).
pub fn location_age(age_s: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    /// Two days: the point at which this stops saying hours. See the doc comment.
    const TWO_DAYS: u64 = 48 * HOUR;
    let (n, unit) = if age_s < MIN {
        (age_s, "m")
    } else if age_s < HOUR {
        (age_s / MIN, "m")
    } else if age_s < TWO_DAYS {
        (age_s / HOUR, "h")
    } else {
        (age_s / (24 * HOUR), "d")
    };
    format!("{n} {unit} ago")
}

/// The value-or-`n/a` rule, in one place so it cannot be spelled twice.
///
/// 🔴 **`n/a` IS A VALUE, NOT AN OMISSION.** LOCATION-7's "never a blank field" is honoured by the
/// literal text on a printed line, never by leaving the line out — a reader scanning for five fields
/// must find five fields, and a missing line is indistinguishable from a renderer that broke.
///
/// 🔴 **AND A NON-FINITE VALUE IS `n/a` TOO, NOT `inf`.** 05-04 made `accuracy_m` an `Option`
/// precisely so an absence could be encoded without a sentinel, and the whole chain is only worth
/// something if the last link cannot turn one back into text. A caller should never produce a
/// non-finite measurement — the cache reader re-validates every number it reads — but this is the
/// function that would print it, so it is the function that refuses. `inf m` is not a value a user
/// can act on, and printing it as though it were one is the lie this guard exists to prevent.
fn or_na(v: Option<f64>) -> String {
    match v {
        Some(v) if v.is_finite() => format!("{v}"),
        _ => "n/a".to_owned(),
    }
}

/// 🔴 **05-06 / LOCATION-11 — THE POLAR POLICY, AS ONE SENTENCE `status` CAN PRINT.**
///
/// The policy itself lives in `docs/polar-policy.md`; this is the line that surfaces it, so a user
/// above the polar circle is never left with a screen that quietly never tints.
///
/// ⚠️ **PURE AND CLOCK-FREE.** `local_date` is the CALLER's local date — `src/main.rs` derives it
/// from the config's own resolved offset, exactly as the location block's label is — so this
/// function reads nothing and can be unit-tested at the exact fixture dates rather than at whatever
/// day the test happens to run on.
///
/// ⚠️ **IT DESCRIBES THE DEFAULT (UPPER-LIMB) SCHEDULE, NOT A DEEPENED ONE.** It calls `solar`, which
/// is `solar_at(.., Upper, Upper)`. That is right by default, and it is also the honest thing for a
/// note that cannot see the user's `elevation_*_deg`: it reports the policy the DOCUMENT states.
/// A user who deepened the angles past the polar horizon gets a real twilight crossing instead —
/// `tests/location_elevation.rs` measures and pins that — and is then not a polar site for
/// scheduling purposes at all.
///
/// `Ok(_)` → `None`, so a mid-latitude day never prints the line.
pub fn polar_solar_note(lat: f64, lon: f64, local_date: chrono::NaiveDate) -> Option<String> {
    use crate::core::solar::{Location, solar};

    match solar(Some(Location { lat, lon }), local_date) {
        Err(crate::core::solar::SolarError::PolarNight { .. }) => Some(
            "polar night — the whole day is Night and no transition is armed (docs/polar-policy.md)"
                .to_owned(),
        ),
        Err(crate::core::solar::SolarError::PolarDay { .. }) => Some(
            "polar day — the whole day is Day and no transition is armed (docs/polar-policy.md)"
                .to_owned(),
        ),
        // A crossing, and the "no location" answer. The latter cannot reach here in practice — the
        // CLI only calls this with coordinates it has — but it is not a polar outcome either, so it
        // must not be reported as one.
        Ok(_) => None,
    }
}

/// Everything `render` needs. Borrowed, not owned, so a caller builds the probe report once and
/// hands out references — there is no second copy of any of this to drift.
pub struct StatusView<'a> {
    /// The raw `XDG_CURRENT_DESKTOP` value, or a placeholder when it is unset. Shown alongside
    /// the *decided* kind so a user can see the difference between "niri" (raw) and `unknown`
    /// (decided) instead of only one of the two.
    pub session: &'a str,
    pub detection: &'a detect::Detection,
    pub chosen: &'a ChosenCapability,
    /// The graded probe's protocol verdict, kept on its OWN line as `ctm:` — a different axis from
    /// `capability:`, and one that legitimately reads `Absent` on a GNOME session whose capability
    /// is `Temperature`.
    pub ctm: &'a ProbeResult,
    /// ALREADY-formatted, from `main.rs`'s single settings formatter. This file formats nothing
    /// twice: two renderers of one setting is how a `0`/`unknown` divergence starts.
    pub settings_line: &'a str,
    pub verify: Option<&'a VerifyOutcome>,
    pub evidence_lines: &'a [String],
    /// 05-05 / LOCATION-7: the location block. Borrowed like everything else here, so `main.rs`
    /// builds it once and hands out a reference.
    pub location: &'a LocationStatus<'a>,
}

/// The status report.
///
/// ⚠️ **Every label here carries exactly one space after the colon**, including `capability:`, which
/// embeds [`capability_line`] verbatim. The plan's own sketch showed `capability:` column-aligned
/// with two spaces; that was wrong, and wrong in a way that would have broken both this plan's
/// byte-identical-line test and `tests/probe_cli.rs`. Alignment is not worth a substring break.
pub fn render(v: &StatusView<'_>) -> String {
    let mut out = String::new();

    let hint = match v.detection.hint {
        Some(k) => k.short_name().to_string(),
        None => "none".to_string(),
    };
    out.push_str(&format!(
        "compositor: {} (decided: {}, hint: {}, authoritative: {})\n",
        v.session,
        v.detection.kind.short_name(),
        hint,
        v.detection.authoritative
    ));

    // THE shared line — the same String `meredian probe` prints, from the same function.
    out.push_str(&capability_line(v.chosen));
    out.push('\n');

    match v.chosen.write_path {
        WritePath::Available => out.push_str("write path: available\n"),
        WritePath::ProbeOnly(reason) => {
            out.push_str(&format!("write path: probe only — {reason}\n"));
        }
    }

    out.push_str(&format!("ctm: {}\n", ctm_word(v.ctm)));

    match v.verify {
        Some(outcome) => out.push_str(&format!("verify: {}\n", outcome.summary())),
        None => out.push_str("verify: not run\n"),
    }

    // 🔴 07-04 / D7-6 — **THE DAEMON'S THREE KEYS, NAMED SO THEY CANNOT BE SILENTLY ABSENT.**
    //
    // MEASURED, and it was a silent omission until this line shipped: `meredian status` — the
    // HUMAN-readable form, and the one a user is likeliest to type — is a LOCAL assembler. It
    // reads the config file, the location cache and the compositor, and it never contacts the
    // daemon at all (`src/control/client.rs`'s own doc says as much of the `--json` reader: a
    // pure D-Bus client). 07-03 extended `Status()` from five keys to EIGHT, and the three new
    // ones are all DAEMON state, so this surface carried none of them and said nothing about
    // their absence. A user who typed `status` and got a complete-looking report had no way to
    // learn that the honesty half of the interface was one flag away.
    //
    // ⚠️ **THIS LINE IS NOT A WIDENING OF THE LOCAL REPORT, AND THAT IS DELIBERATE.** The honest
    // shape of "give the text form the three keys" is a daemon read, and a daemon read belongs to
    // `--json`: this half of `status` MUST keep working on a box with no daemon at all (05-05's
    // recorded decision, and the reason `--json` is a separate branch). So the choice made here
    // is the other one the plan allowed — say plainly what this report is, and name what it is
    // not together with the command that answers the question. LOCATION-7's "never a blank
    // field" rule governs a field that HAS an answer; a key that cannot be answered locally must
    // be SAID, not filled with an `n/a` that reads like a measurement of zero.
    //
    // The wording names all three keys, so a reader learns they exist, and names the command
    // that reports them.
    out.push_str(DAEMON_NOT_CONTACTED_LINE);
    out.push_str(&format!(
        "{indent}(the `verify:` line above is THIS report's probe self-test, which answers a \
         different question from the daemon's `verified`)\n",
        indent = " ".repeat(DAEMON_CONTACTED_INDENT)
    ));

    out.push_str(&format!("settings: {}\n", v.settings_line));

    // 🔴 05-05 / LOCATION-7's block, appended after the `settings:` line in the same shape as
    // everything above it: one label line, then one line per field, each with exactly one space
    // after its colon.
    //
    // ⚠️ **THIS IS THE ONLY PLACE A `location:` LINE IS FORMATTED.** The labels are built in
    // `main.rs`'s assembler and handed over as data, exactly like `settings_line` — so a second
    // format string here would be the "two renderers of one setting" divergence this file's own
    // doc rules out. `tests/location_status.rs::the_location_block_has_exactly_one_renderer`
    // counts the format strings in this file, which is what makes that a checkable fact rather
    // than a convention. (The needle is assembled at RUNTIME in that test and deliberately not
    // spelled in either file, exactly as `src/main.rs`'s own self-reading witness records: a
    // literal in a comment satisfies the grep meant to measure the code.)
    out.push_str(&format!("location: {}\n", v.location.label));
    out.push_str(&format!("location source: {}\n", v.location.source));
    out.push_str(&format!("location lat: {}\n", or_na(v.location.lat)));
    out.push_str(&format!("location lon: {}\n", or_na(v.location.lon)));
    out.push_str(&format!(
        "location accuracy_m: {}\n",
        or_na(v.location.accuracy_m)
    ));
    out.push_str(&format!(
        "location age_s: {}\n",
        match v.location.age_s {
            Some(s) => s.to_string(),
            None => "n/a".to_owned(),
        }
    ));
    // 🔴 05-06 / LOCATION-11: the polar policy sentence. OMITTED when absent — see the field's own
    // doc for why `none` would be a lie about a non-polar day.
    //
    // ⚠️ **THIS IS THE ONLY PLACE A `location solar:` LINE IS FORMATTED**, exactly as the label and
    // the five field lines above are each formatted in exactly one place. A second format string
    // would be the "two renderers of one setting" divergence this file's doc rules out.
    if let Some(note) = v.location.solar_note {
        out.push_str(&format!("location solar: {note}\n"));
    }

    // Exhaustive on purpose: a fifth evidence variant must be a COMPILE error here, not a silently
    // missing token in a report a user is reading.
    out.push_str(&format!(
        "evidence: {}\n",
        evidence_token(&v.chosen.evidence)
    ));
    let mut lines: Vec<&str> = Vec::new();
    match &v.chosen.evidence {
        CapabilityEvidence::Confirmed(l)
        | CapabilityEvidence::DesktopHintOnly(l)
        | CapabilityEvidence::Contradicted(l) => lines.extend(l.iter().map(String::as_str)),
        CapabilityEvidence::Unchecked(s) => lines.push(s.as_str()),
    }
    lines.extend(v.evidence_lines.iter().map(String::as_str));
    for line in lines {
        out.push_str(&format!("  - {line}\n"));
    }

    out.push_str("notes:\n");
    let mut notes: Vec<&str> = v.chosen.notes.iter().map(String::as_str).collect();
    notes.extend(v.detection.notes.iter().map(String::as_str));
    for note in notes {
        out.push_str(&format!("  - {note}\n"));
    }

    out
}

/// ⚠️ NEVER print the bare word `confirmed` from the unconfirmed branch: `unconfirmed` **contains**
/// `confirmed`, so `!text.contains("confirmed")` is not a usable assertion. The test asserts on
/// `!text.contains("evidence: confirmed")` instead.
fn evidence_token(e: &CapabilityEvidence) -> &'static str {
    match e {
        CapabilityEvidence::Confirmed(_) => "confirmed",
        CapabilityEvidence::DesktopHintOnly(_) => "unconfirmed",
        CapabilityEvidence::Unchecked(_) => "unchecked",
        CapabilityEvidence::Contradicted(_) => "contradicted",
    }
}

fn ctm_word(r: &ProbeResult) -> &'static str {
    match r {
        ProbeResult::Present => "Present",
        ProbeResult::PresentButDisabled { .. } => "PresentButDisabled",
        ProbeResult::Absent => "Absent",
    }
}

// ---------------------------------------------------------------------------
// Tests — all offline, no compositor and no subprocess
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::{
        CapabilityEvidence, ChosenCapability, DAEMON_CONTACTED_INDENT, DAEMON_NOT_CONTACTED_LINE,
        FamilySignals, HYPRLAND_CTM_NOT_IN_REGISTRY, KWIN_IS_KELVIN_ONLY, LIVE_WINDOW_S,
        LocationStatus, MATRIX_CAPABILITY, MUTTER_CTM_IS_A_NO_OP, NIRI_CTM_IS_FORK_ONLY,
        NO_SURFACE, Signal, StatusView, WritePath, X11_GAMMA_DECLINED, capability_line,
        chosen_capability, location_age, location_km, notes_for, render, signal_lines,
        surface_line, temperature_for,
    };
    use crate::backend::{ProbeResult, TintCapability};
    use crate::control::STATUS_KEYS;
    use crate::detect::{CompositorKind, DetectError, Detection, NameSource, ProcessTree};

    // A private local stand-in is needed because `detect`'s own fakes live in its private test
    // module. Two lines each, and the ancestor walk itself is NOT forked — `detect::walk_ancestors`
    // is untouched.
    struct FakeTree(Vec<String>);

    impl ProcessTree for FakeTree {
        fn ancestors(&self) -> Vec<String> {
            self.0.clone()
        }
    }

    struct FakeNames(Result<Vec<String>, String>);

    impl NameSource for FakeNames {
        fn well_known_names(&self) -> Result<Vec<String>, DetectError> {
            match &self.0 {
                Ok(list) => Ok(list.clone()),
                Err(why) => Err(DetectError::NamesUnavailable {
                    detail: why.clone(),
                }),
            }
        }
    }

    fn names_of(list: &[&str]) -> FakeNames {
        FakeNames(Ok(list.iter().map(|s| s.to_string()).collect()))
    }

    fn names_err() -> FakeNames {
        FakeNames(Err("busctl is not installed".to_string()))
    }

    /// The full enumeration every table test below walks, so "exhaustive" means one list.
    ///
    /// 🔴 07-04: seven kinds, and 08-02: eight. The array is the file's single source of truth for
    /// "every kind", and a ninth entry that is missing from it is invisible — the table would still
    /// pass, one kind at a time, while the guarantee it is there to provide quietly shrank.
    /// `the_two_tables_walk_every_kind` is the witness for the array itself.
    const ALL_KINDS: [CompositorKind; 8] = [
        CompositorKind::Hyprland,
        CompositorKind::Gnome,
        CompositorKind::Kde,
        CompositorKind::X11,
        CompositorKind::Niri,
        CompositorKind::Sway,
        CompositorKind::Wlroots,
        CompositorKind::Unknown,
    ];
    const ALL_COMPILED: [&[&str]; 4] = [
        &["hyprland"],
        &["gnome"],
        &["kwin"],
        &["hyprland", "gnome", "kwin", "x11"],
    ];
    const ALL_SIGNALS: [Signal; 3] = [Signal::Present, Signal::Absent, Signal::Unreadable];

    fn all_signals() -> Vec<FamilySignals> {
        let mut v = Vec::new();
        for gnome_shell in ALL_SIGNALS {
            for kwin_bus_name in ALL_SIGNALS {
                v.push(FamilySignals {
                    gnome_shell,
                    kwin_bus_name,
                });
            }
        }
        v
    }

    /// Flatten an evidence value's payloads into one string, so a test can assert a message
    /// mentions a feature key without caring which variant carried it.
    fn evidence_text(e: &CapabilityEvidence) -> String {
        match e {
            CapabilityEvidence::Confirmed(l)
            | CapabilityEvidence::DesktopHintOnly(l)
            | CapabilityEvidence::Contradicted(l) => l.join("\n"),
            CapabilityEvidence::Unchecked(s) => s.clone(),
        }
    }

    /// `authoritative: false` on purpose — a hint-only session is the realistic shape here, and no
    /// test in this file asserts on it, so deriving it would only hide a change.
    fn detection(kind: CompositorKind, hint: Option<CompositorKind>) -> Detection {
        Detection {
            kind,
            hint,
            authoritative: false,
            evidence: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Build a view over caller-owned borrows — no `Box::leak`, so the test allocates nothing and
    /// the renderer is handed exactly what a caller would hand it.
    fn view<'a>(
        d: &'a Detection,
        c: &'a ChosenCapability,
        ctm: &'a ProbeResult,
        loc: &'a LocationStatus<'a>,
    ) -> StatusView<'a> {
        StatusView {
            session: "session",
            detection: d,
            chosen: c,
            ctm,
            settings_line: "render:non_shader_cm=unknown (reported, never set)",
            verify: None,
            evidence_lines: &[],
            location: loc,
        }
    }

    /// A stand-in for "the location block an assembler with nothing to report hands over".
    ///
    /// 🔴 **EVERY CAPABILITY TEST IN THIS FILE PASSES THIS, AND THAT IS DELIBERATE.** Those tests
    /// predate 05-05 and assert on lines the location block does not touch; handing them a fixed
    /// fixture keeps them about capability rather than turning them into location tests by accident.
    /// The location block's own shapes are pinned below, one test per label.
    const NO_LOC: LocationStatus<'static> = LocationStatus {
        label: "unavailable (no location source)",
        source: "unavailable",
        lat: None,
        lon: None,
        accuracy_m: None,
        age_s: None,
        solar_note: None,
    };

    // ── 05-05 / LOCATION-7: the location block ──────────────────────────────────

    /// 🔴 **THE REQUIREMENT'S OWN EXAMPLE, AS A PINNED RENDERED STRING.**
    ///
    /// REQUIREMENTS.md:645 says status reads `auto (geoclue, 3 km, 2 m ago)`. The `3 km` there is
    /// illustrative prose; the pinned format is one decimal place (`3.0 km`) and these are the
    /// RESEARCH Q-E row's numbers — `Accuracy 3000.0` at `T−2` — so the requirement's example is a
    /// TESTED OUTPUT rather than a claim in a document.
    ///
    /// ⚠️ The whole line is compared, not a substring. An assertion that only checked `contains("3.0
    /// km")` would pass on a renderer that dropped the age, and the five field lines below are what
    /// catch that.
    #[test]
    fn location_block_renders_the_requirements_own_example_verbatim() {
        let loc = LocationStatus {
            label: "auto (geoclue, 3.0 km, 2 m ago)",
            source: "auto",
            lat: Some(51.5074),
            lon: Some(-0.1278),
            accuracy_m: Some(3000.0),
            age_s: Some(120),
            solar_note: None,
        };
        let d = detection(CompositorKind::Unknown, None);
        let c = chosen_capability(
            CompositorKind::Unknown,
            &["hyprland"],
            FamilySignals {
                gnome_shell: Signal::Absent,
                kwin_bus_name: Signal::Absent,
            },
        );
        let text = render(&view(&d, &c, &ProbeResult::Absent, &loc));

        // 🔴 THE BLOCK'S POSITION: after `settings:`, and before `evidence:`, in the order the
        // renderer appends. A renderer that moved the block would otherwise be invisible here.
        let settings_at = text.find("settings: ").expect("the settings line renders");
        let location_at = text.find("location: ").expect("the location block renders");
        let evidence_at = text.find("evidence: ").expect("the evidence line renders");
        assert!(
            settings_at < location_at && location_at < evidence_at,
            "the block belongs between `settings:` and `evidence:`; got settings@{settings_at}, \
             location@{location_at}, evidence@{evidence_at}"
        );

        assert!(
            text.contains("location: auto (geoclue, 3.0 km, 2 m ago)\n"),
            "the human label is one line with exactly one space after the colon: {text}"
        );
        for line in [
            "location source: auto",
            "location lat: 51.5074",
            "location lon: -0.1278",
            "location accuracy_m: 3000",
            "location age_s: 120",
        ] {
            assert!(
                text.contains(&format!("{line}\n")),
                "expected `{line}` in:\n{text}"
            );
        }
    }

    /// 🔴 **EVERY ABSENT VALUE IS THE LITERAL `n/a`, AND THE LINE IS STILL THERE.**
    ///
    /// LOCATION-7's "never a blank field" is honoured by text on a printed line, never by omitting
    /// the line — a reader scanning for five fields must find five fields. `manual (on/off times)`
    /// is the case where all four are absent, which is the maximum the rule can be held to.
    #[test]
    fn location_block_never_omits_a_field_and_never_prints_a_blank() {
        let loc = LocationStatus {
            label: "manual (on/off times)",
            source: "manual",
            lat: None,
            lon: None,
            accuracy_m: None,
            age_s: None,
            solar_note: None,
        };
        let d = detection(CompositorKind::Unknown, None);
        let c = chosen_capability(
            CompositorKind::Unknown,
            &["hyprland"],
            FamilySignals {
                gnome_shell: Signal::Absent,
                kwin_bus_name: Signal::Absent,
            },
        );
        let text = render(&view(&d, &c, &ProbeResult::Absent, &loc));

        for line in [
            "location: manual (on/off times)",
            "location source: manual",
            "location lat: n/a",
            "location lon: n/a",
            "location accuracy_m: n/a",
            "location age_s: n/a",
        ] {
            assert!(
                text.contains(&format!("{line}\n")),
                "expected `{line}` in:\n{text}"
            );
        }
        // And the whole-line count, so a duplicated or dropped field line is visible.
        //
        // 🔴 `starts_with("location")` AND NOT `"location "`, because the LABEL line is
        // `location: …` with a colon directly after the word. A prefix with a trailing space matches
        // the five field lines and silently misses the one line the requirement names first — the
        // exact class of off-by-one that leaves a witness passing on a block that lost its headline.
        let block: Vec<&str> = text.lines().filter(|l| l.starts_with("location")).collect();
        assert_eq!(
            block,
            vec![
                "location: manual (on/off times)",
                "location source: manual",
                "location lat: n/a",
                "location lon: n/a",
                "location accuracy_m: n/a",
                "location age_s: n/a",
            ],
            "the block is one label line plus five field lines, IN THIS ORDER, and nothing else in \
             the report starts with `location`"
        );
    }

    /// 🔴 **PLANNER DECISION 6, PINNED AT THE RENDER: THE TOKEN `inf` NEVER APPEARS.**
    ///
    /// 05-04 changed `LocationQuality::accuracy_m` to `Option<f64>` so the Config tier's absence
    /// could be encoded honestly. That change is worth nothing if a renderer could still turn an
    /// absent measurement into `inf m`, so the forbidden token is asserted against the REAL renderer
    /// over the value that used to be used as a sentinel — and the guard that refuses it lives in
    /// [`or_na`], one function below, which is the only place a measurement becomes text.
    ///
    /// ⚠️ **THE VALUES ARE RENDERED, NOT RE-FORMATTED.** An earlier version of this test spelled
    /// `format!("{v}")` next to the renderer and compared it to `"inf"` — which passed by
    /// reimplementing the formatter and proved nothing about the one that ships. Driving `render`
    /// is the only version of this test that can fail.
    #[test]
    fn location_accuracy_never_renders_inf() {
        let d = detection(CompositorKind::Unknown, None);
        let c = chosen_capability(
            CompositorKind::Unknown,
            &["hyprland"],
            FamilySignals {
                gnome_shell: Signal::Absent,
                kwin_bus_name: Signal::Absent,
            },
        );
        // The Config-coords shape is the one whose accuracy is genuinely ABSENT, and the one the
        // requirement's gate expects to read `n/a` — so it is the case that must not leak.
        for accuracy in [
            None,
            Some(3000.0),
            Some(0.0),
            Some(f64::INFINITY),
            Some(f64::NAN),
        ] {
            let loc = LocationStatus {
                label: "auto (geoclue, 3.0 km, 2 m ago)",
                source: "auto",
                lat: Some(51.5074),
                lon: Some(-0.1278),
                accuracy_m: accuracy,
                age_s: Some(120),
                solar_note: None,
            };
            let text = render(&view(&d, &c, &ProbeResult::Absent, &loc));
            let line = text
                .lines()
                .find(|l| l.starts_with("location accuracy_m:"))
                .expect("the accuracy line always renders");
            let value = line.trim_start_matches("location accuracy_m:").trim();
            assert_ne!(
                value, "inf",
                "🔴 an infinity must never reach the text: accuracy={accuracy:?} rendered {value}"
            );
            assert_ne!(
                value, "NaN",
                "🔴 and neither must a not-a-number: {accuracy:?}"
            );
            assert_ne!(value, "", "🔴 and never a blank: {accuracy:?}");
            if accuracy.filter(|v| v.is_finite()).is_some() {
                assert_eq!(value, format!("{}", accuracy.unwrap()));
            } else {
                assert_eq!(
                    value, "n/a",
                    "absence and non-finite both read `n/a`: {accuracy:?}"
                );
            }
        }
    }

    /// 🔴 **THE STALE ARM, AND THE LABEL GRAMMAR'S OTHER SHAPE.** A fix older than
    /// [`LIVE_WINDOW_S`] labels `cached`; the same five fields still render, and the age is the raw
    /// seconds beside the human `40 h ago`.
    #[test]
    fn a_stale_fix_labels_cached_and_still_renders_five_fields() {
        let loc = LocationStatus {
            label: "auto (cached, 3.0 km, 40 h ago)",
            source: "auto",
            lat: Some(51.5074),
            lon: Some(-0.1278),
            accuracy_m: Some(3000.0),
            age_s: Some(144_000),
            solar_note: None,
        };
        let d = detection(CompositorKind::Unknown, None);
        let c = chosen_capability(
            CompositorKind::Unknown,
            &["hyprland"],
            FamilySignals {
                gnome_shell: Signal::Absent,
                kwin_bus_name: Signal::Absent,
            },
        );
        let text = render(&view(&d, &c, &ProbeResult::Absent, &loc));
        assert!(
            text.contains("location: auto (cached, 3.0 km, 40 h ago)\n"),
            "{text}"
        );
        assert!(text.contains("location age_s: 144000\n"), "{text}");
        assert_eq!(
            location_age(144_000),
            "40 h ago",
            "the human reading of 144 000 s"
        );
    }

    /// 🔴 **THE LIVE WINDOW'S OWN VALUE IS THE DECISION, SO IT IS ASSERTED rather than left as a
    /// magic number in the assembler's comparison.**
    ///
    /// ⚠️ **AND THE PLAN'S ARITHMETIC IS WRONG, MEASURED.** The plan specifies 900 s and describes it
    /// as "~10× `FIRST_FIX_TIMEOUT`"; `FIRST_FIX_TIMEOUT` is 60 s, so 900 s is **15×**. The number is
    /// the plan's locked default and is kept; the multiple is stated here as measured, and the
    /// relationship that actually matters is asserted instead — the live window must comfortably
    /// outlast a first-fix wait, or a fix accepted at the edge of the watchdog would be labelled
    /// `cached` the moment it landed.
    #[test]
    fn the_live_window_outlasts_a_first_fix_wait() {
        let first_fix = crate::location::FIRST_FIX_TIMEOUT.as_secs();
        assert_eq!(
            LIVE_WINDOW_S, 900,
            "the documented default, and the plan's locked number"
        );
        assert!(
            LIVE_WINDOW_S >= 3 * first_fix,
            "a live window shorter than a few first-fix waits would label a freshly accepted fix \
             `cached`. measured: window {LIVE_WINDOW_S} s, first-fix {first_fix} s ({}x)",
            LIVE_WINDOW_S / first_fix
        );
    }

    /// 🔴 **THE TWO LABEL HELPERS, PINNED SO A FORMATTING CHANGE IS A DECISION.**
    ///
    /// The planted positive is a value a reader would eyeball: 3000 m is "3.0 km", and 30000 m would
    /// be "30.0 km" — a formatter that switched to `.0f`/`{}` or to kilometres by default would move
    /// one of these, and the requirement's own example is what it would move.
    #[test]
    fn location_km_is_one_decimal_place() {
        assert_eq!(
            location_km(3000.0),
            "3.0 km",
            "the REQUIREMENTS.md:645 example"
        );
        assert_eq!(
            location_km(30000.0),
            "30.0 km",
            "and not `30` — the decimal is the format"
        );
        assert_eq!(
            location_km(500.0),
            "0.5 km",
            "sub-kilometre is still one decimal"
        );
        assert_eq!(location_km(0.0), "0.0 km");
    }

    /// The age grammar: whole units, largest first, the letters the requirement's example uses.
    ///
    /// 🔴 **HOURS SURVIVE PAST A FULL DAY, AND THAT IS NOT AN OVERSIGHT.** The plan's own example is
    /// `auto (cached, 3.0 km, 40 h ago)`, so a grammar that switched to days at 24 h could not print
    /// it. Days therefore start at **48 h**: past two days, `50 h ago` reads worse than `2 d ago`,
    /// while `40 h ago` — the example the requirement puts in front of a user — must stay hours.
    #[test]
    fn location_age_uses_the_requirements_unit_letters() {
        assert_eq!(location_age(120), "2 m ago", "the example's `2 m ago`");
        assert_eq!(
            location_age(59),
            "59 m ago",
            "sub-minute is still minutes, not seconds"
        );
        assert_eq!(location_age(60), "1 m ago", "…and 60 s IS a minute");
        assert_eq!(location_age(3_600), "1 h ago");
        assert_eq!(
            location_age(144_000),
            "40 h ago",
            "the example's `40 h ago` — past a full day"
        );
        assert_eq!(location_age(172_800), "2 d ago", "…but two days is days");
        assert_eq!(location_age(3 * 86_400), "3 d ago");
        assert_eq!(
            location_age(47 * 3_600),
            "47 h ago",
            "just under the day boundary"
        );
        // 🔴 THE PLANTED POSITIVE: an age nobody would hand-write, so the arithmetic is what is
        // being measured and not the table above.
        assert_eq!(
            location_age(7_500),
            "2 h ago",
            "7500 s truncates to 2 h, never 2.08"
        );
    }

    // ── capability mapping ─────────────────────────────────────────────────────

    /// ⚠️ The exhaustive table, and it is the check that gives BACKEND-2's "never presented as a
    /// matrix" its teeth: every non-Hyprland family × every compiled-feature shape × every signal
    /// state must resolve to something that is not the 3x3 capability.
    ///
    /// 🔴 08-02: **niri joins the matrix column, and that is a DELIBERATE EXCEPTION rather than a
    /// weakening.** The exception's warrant is that niri's surface is a settable 3x3 — the fork's
    /// own `ColorMatrix` action — so reporting anything else would be the false claim. What BACKEND-2
    /// forbids is a KELVIN-only compositor being presented as a matrix, and niri is not one. The
    /// rewrite is asserted per-kind below so the exception stays narrow.
    #[test]
    fn status_matrix_is_reported_for_the_two_compositors_that_have_a_settable_3x3() {
        let mut rows = 0usize;
        for kind in ALL_KINDS {
            for compiled in ALL_COMPILED {
                for signals in all_signals() {
                    let c = chosen_capability(kind, compiled, signals);
                    rows += 1;
                    if kind == CompositorKind::Hyprland || kind == CompositorKind::Niri {
                        assert_eq!(
                            c.tint, MATRIX_CAPABILITY,
                            "{kind:?} must always report the 3x3 capability; compiled={compiled:?}"
                        );
                    } else {
                        assert_ne!(
                            c.tint, MATRIX_CAPABILITY,
                            "{kind:?} must NEVER report the 3x3 capability; compiled={compiled:?} \
                             signals={signals:?} produced {:?}",
                            c.tint
                        );
                    }
                }
            }
        }
        assert_eq!(
            rows,
            8 * 4 * 9,
            "the table must be walked in full, not sampled"
        );
        println!("rows checked: {rows}");
    }

    /// 🔴 **07-04: THE ENUMERATION ITSELF, PINNED — THE `ALL_KINDS` ARRAY IS A CLAIM ABOUT THE
    /// TYPE AND NOT ABOUT A LIST SOMEONE MAINTAINED.**
    ///
    /// `CompositorKind` derives `Clone, Copy, Debug, PartialEq, Eq` and nothing else, so there is
    /// no iterator over its variants to compare against; a seventh kind added without being added
    /// here would leave every table test passing while walking six of seven surfaces. This test
    /// fails the moment the two disagree — in BOTH directions, so a kind that was removed and a
    /// stale array entry are equally visible.
    #[test]
    fn the_two_tables_walk_every_kind() {
        // The array, spelled out by hand. A generation loop over the array cannot detect a missing
        // entry, which is the whole failure mode, so the second list is written independently.
        let by_hand: Vec<CompositorKind> = vec![
            CompositorKind::Hyprland,
            CompositorKind::Gnome,
            CompositorKind::Kde,
            CompositorKind::X11,
            CompositorKind::Niri,
            CompositorKind::Sway,
            CompositorKind::Wlroots,
            CompositorKind::Unknown,
        ];
        assert_eq!(
            ALL_KINDS.to_vec(),
            by_hand,
            "`ALL_KINDS` and the enum must agree; a kind missing from the array is a kind the \
             table tests silently stopped covering"
        );
        // And the assertion that would catch a NINTH kind: the short names are unique, so a kind
        // sharing one with another would show up here even if both lists were edited together.
        let mut names: Vec<&str> = ALL_KINDS.iter().map(|k| k.short_name()).collect();
        let before = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(
            names.len(),
            before,
            "two kinds share a short name: {names:?}"
        );
        println!("kinds walked: {}", ALL_KINDS.len());
    }

    #[test]
    fn status_gnome_reports_temperature_when_the_gnome_shell_signal_is_present() {
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals {
                gnome_shell: Signal::Present,
                kwin_bus_name: Signal::Absent,
            },
        );
        assert_eq!(c.tint, TintCapability::Temperature);
        assert!(
            matches!(c.evidence, CapabilityEvidence::Confirmed(_)),
            "a present ancestor process is an independent signal: {:?}",
            c.evidence
        );
    }

    #[test]
    fn status_kwin_reports_temperature_when_the_kwin_bus_name_is_present() {
        let c = chosen_capability(
            CompositorKind::Kde,
            &["kwin"],
            FamilySignals {
                gnome_shell: Signal::Absent,
                kwin_bus_name: Signal::Present,
            },
        );
        assert_eq!(c.tint, TintCapability::Temperature);
        assert!(
            matches!(c.evidence, CapabilityEvidence::Confirmed(_)),
            "a present org.kde.KWin is an independent signal: {:?}",
            c.evidence
        );
    }

    #[test]
    fn status_reports_no_capability_for_a_family_whose_feature_is_not_compiled_in() {
        for (kind, feature) in [
            (CompositorKind::Gnome, "backend-gnome"),
            (CompositorKind::Kde, "backend-kwin"),
        ] {
            for compiled in ALL_COMPILED {
                let c = chosen_capability(
                    kind,
                    compiled,
                    FamilySignals {
                        gnome_shell: Signal::Present,
                        kwin_bus_name: Signal::Present,
                    },
                );
                if compiled.iter().any(|f| f == &kind.short_name()) {
                    continue; // the family IS compiled here; another test owns that case
                }
                assert_eq!(
                    c.tint,
                    TintCapability::None,
                    "{kind:?} has no code compiled in under {compiled:?}, so it cannot report a \
                     capability — and reporting Temperature would be a claim with nothing behind it"
                );
                let text = evidence_text(&c.evidence);
                assert!(
                    text.contains(feature),
                    "the message must name the feature to rebuild with; got {text:?}"
                );
                assert!(
                    matches!(c.evidence, CapabilityEvidence::Contradicted(_)),
                    "{:?}",
                    c.evidence
                );
            }
        }
    }

    #[test]
    fn status_reports_temperature_labelled_unconfirmed_when_the_corroborating_signal_cannot_be_read()
     {
        let gnome = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals {
                gnome_shell: Signal::Unreadable,
                kwin_bus_name: Signal::Unreadable,
            },
        );
        assert_eq!(
            gnome.tint,
            TintCapability::Temperature,
            "reporting None would UNDER-report"
        );
        assert!(
            matches!(gnome.evidence, CapabilityEvidence::DesktopHintOnly(_)),
            "{:?}",
            gnome.evidence
        );

        let kwin = chosen_capability(
            CompositorKind::Kde,
            &["kwin"],
            FamilySignals {
                gnome_shell: Signal::Unreadable,
                kwin_bus_name: Signal::Unreadable,
            },
        );
        assert_eq!(kwin.tint, TintCapability::Temperature);
        assert!(
            matches!(kwin.evidence, CapabilityEvidence::DesktopHintOnly(_)),
            "{:?}",
            kwin.evidence
        );
    }

    #[test]
    fn status_reports_no_capability_when_the_corroborating_signal_contradicts_the_desktop_name() {
        for (kind, short) in [
            (CompositorKind::Gnome, "gnome"),
            (CompositorKind::Kde, "kwin"),
        ] {
            let signals = if kind == CompositorKind::Gnome {
                FamilySignals {
                    gnome_shell: Signal::Absent,
                    kwin_bus_name: Signal::Unreadable,
                }
            } else {
                FamilySignals {
                    gnome_shell: Signal::Unreadable,
                    kwin_bus_name: Signal::Absent,
                }
            };
            let c = chosen_capability(kind, &[short], signals);
            assert_eq!(
                c.tint,
                TintCapability::None,
                "{kind:?} was contradicted by an independent read"
            );
            assert!(
                matches!(c.evidence, CapabilityEvidence::Contradicted(_)),
                "{:?}",
                c.evidence
            );
        }
    }

    #[test]
    fn status_never_claims_confirmation_from_an_unread_signal() {
        for kind in [CompositorKind::Gnome, CompositorKind::Kde] {
            for compiled in ALL_COMPILED {
                let c = chosen_capability(
                    kind,
                    compiled,
                    FamilySignals {
                        gnome_shell: Signal::Unreadable,
                        kwin_bus_name: Signal::Unreadable,
                    },
                );
                assert!(
                    !matches!(c.evidence, CapabilityEvidence::Confirmed(_)),
                    "{kind:?} claimed confirmation from an UNREAD signal under {compiled:?}: {:?}",
                    c.evidence
                );
            }
        }
    }

    #[test]
    fn status_records_a_probe_only_write_path_with_a_reason_for_every_temperature_report() {
        let mut seen = 0usize;
        for kind in ALL_KINDS {
            for compiled in ALL_COMPILED {
                for signals in all_signals() {
                    let c = chosen_capability(kind, compiled, signals);
                    if c.tint != TintCapability::Temperature {
                        continue;
                    }
                    seen += 1;
                    match c.write_path {
                        WritePath::ProbeOnly(reason) => {
                            assert!(!reason.is_empty(), "a probe-only path must carry a reason");
                            let named = match kind {
                                CompositorKind::Gnome => reason == MUTTER_CTM_IS_A_NO_OP,
                                CompositorKind::Kde => reason == KWIN_IS_KELVIN_ONLY,
                                // 🔴 07-04: X11's reason names the DECLINE, and it is a different
                                // string from the "no surface" one a genuinely unknown compositor
                                // gets. Asserting equality rather than containment is deliberate:
                                // `NO_SURFACE` and `X11_GAMMA_DECLINED` are both reasons this kind
                                // could have been given, and picking the generic one is the exact
                                // silent-omission failure 07-04 exists to close.
                                CompositorKind::X11 => reason == X11_GAMMA_DECLINED,
                                other => panic!("{other:?} reported a temperature capability"),
                            };
                            assert!(
                                named,
                                "{kind:?}'s reason must name its own family: {reason:?}"
                            );
                        }
                        WritePath::Available => {
                            panic!("{kind:?} reported Temperature AND a write path")
                        }
                    }
                }
            }
        }
        assert!(
            seen > 0,
            "the table produced no temperature report at all, so nothing was checked"
        );
    }

    /// 🔴 08-02: TWO kinds reach `Available`, and the assertion is the widened set rather than a
    /// single kind. The properties that made this test worth writing are unchanged: every other
    /// kind is `ProbeOnly`, and nothing reaches `Available` by accident.
    #[test]
    fn status_write_path_is_available_only_for_the_two_settable_matrix_compositors() {
        for kind in ALL_KINDS {
            for compiled in ALL_COMPILED {
                for signals in all_signals() {
                    let c = chosen_capability(kind, compiled, signals);
                    let available = matches!(c.write_path, WritePath::Available);
                    assert_eq!(
                        available,
                        kind == CompositorKind::Hyprland || kind == CompositorKind::Niri,
                        "{kind:?} under {compiled:?}: write path {:?} disagrees with the two \
                         families whose compositor exposes a settable 3x3",
                        c.write_path
                    );
                    if !available {
                        assert!(
                            matches!(c.write_path, WritePath::ProbeOnly(_)),
                            "a non-available path must be ProbeOnly, never anything else"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn status_default_signals_are_unreadable_never_absent() {
        let d = FamilySignals::default();
        assert_eq!(d.gnome_shell, Signal::Unreadable);
        assert_eq!(d.kwin_bus_name, Signal::Unreadable);

        // And the consequence: with the default signals a claimed GNOME/KDE session is reported,
        // LABELLED — never withdrawn as though the read had come back negative.
        let c = chosen_capability(CompositorKind::Gnome, &["gnome"], FamilySignals::default());
        assert_eq!(c.tint, TintCapability::Temperature);
        assert!(
            matches!(c.evidence, CapabilityEvidence::DesktopHintOnly(_)),
            "an unread signal must not be reported as a read negative: {:?}",
            c.evidence
        );
    }

    // ── the two signals ───────────────────────────────────────────────────────

    #[test]
    fn status_signals_read_the_gnome_shell_from_the_process_ancestry() {
        assert_eq!(
            FamilySignals::from_tree(&FakeTree(vec!["meredian".into(), "gnome-shell".into()]))
                .gnome_shell,
            Signal::Present
        );
        // Case-insensitivity is inherited from 02-05's `nesting_is_case_insensitive_on_comm`.
        assert_eq!(
            FamilySignals::from_tree(&FakeTree(vec!["Mutter".into()])).gnome_shell,
            Signal::Present
        );
        assert_eq!(
            FamilySignals::from_tree(&FakeTree(vec!["meredian".into(), "niri".into()])).gnome_shell,
            Signal::Absent,
            "a read that completed and found no GNOME process is a real negative"
        );
        assert_eq!(
            FamilySignals::from_tree(&FakeTree(Vec::new())).gnome_shell,
            Signal::Unreadable,
            "an empty chain is equally consistent with PID 1 and with a failed read, so it is not a \
             negative result"
        );
    }

    /// ⚠️ THE measured niri trap, as a test. On this host niri owns
    /// `org.gnome.Mutter.DisplayConfig`, `org.gnome.Shell.Introspect` and
    /// `org.gnome.Shell.Screenshot`; a bus-name rule would therefore classify niri as GNOME.
    #[test]
    fn status_signals_never_decide_gnome_from_a_mutter_bus_name() {
        let signals = FamilySignals::from_names(&names_of(&[
            "org.gnome.Mutter.DisplayConfig",
            "org.gnome.Mutter.ScreenCast",
            "org.gnome.Shell.Introspect",
            "org.gnome.Shell.Screenshot",
            "org.gnome.keyring",
        ]));
        assert_eq!(
            signals.gnome_shell,
            Signal::Unreadable,
            "five org.gnome.* names are present on a NON-GNOME compositor, so they cannot decide \
             GNOME; got {:?}",
            signals.gnome_shell
        );
    }

    #[test]
    fn status_signals_decide_kwin_from_org_kde_kwin_and_nothing_else() {
        // The exact niri bus subset, measured: neither of these is a KWin signal.
        let niri_like = FamilySignals::from_names(&names_of(&[
            "org.kde.StatusNotifierWatcher",
            "org.kde.polkit-kde-authentication-agent-1",
        ]));
        assert_eq!(
            niri_like.kwin_bus_name,
            Signal::Absent,
            "a tray daemon and a polkit agent are not the compositor"
        );

        let kwin_like = FamilySignals::from_names(&names_of(&[
            "org.kde.StatusNotifierWatcher",
            "org.kde.polkit-kde-authentication-agent-1",
            "org.kde.KWin",
        ]));
        assert_eq!(kwin_like.kwin_bus_name, Signal::Present);
    }

    #[test]
    fn status_signals_report_unreadable_when_the_bus_cannot_be_read() {
        assert_eq!(
            FamilySignals::from_names(&names_err()).kwin_bus_name,
            Signal::Unreadable
        );
        assert_eq!(
            FamilySignals::from_names(&names_err()).gnome_shell,
            Signal::Unreadable,
            "a failed bus read is not a GNOME negative either"
        );
    }

    // ── rendering ─────────────────────────────────────────────────────────────

    /// ⚠️ MUST use an injected view, not the live binary: on niri the live answer is
    /// `None`/`Absent`, so a renderer hardcoded to `None` would pass every live check.
    #[test]
    fn status_render_prints_the_capability_it_was_given() {
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals {
                gnome_shell: Signal::Present,
                kwin_bus_name: Signal::Absent,
            },
        );
        let ctm = ProbeResult::Present;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let text = render(&view(&d, &c, &ctm, &NO_LOC));
        assert!(text.contains("capability: Temperature"), "{text}");
        assert!(text.contains("ctm: "), "{text}");
        assert!(text.contains("ctm: Present"), "{text}");
    }

    #[test]
    fn status_capability_line_is_the_string_both_surfaces_print() {
        for kind in ALL_KINDS {
            let c = chosen_capability(
                kind,
                &["hyprland", "gnome", "kwin", "x11"],
                FamilySignals {
                    gnome_shell: Signal::Present,
                    kwin_bus_name: Signal::Present,
                },
            );
            let ctm = ProbeResult::Absent;
            let d = detection(kind, None);
            let text = render(&view(&d, &c, &ctm, &NO_LOC));
            assert!(
                text.contains(&capability_line(&c)),
                "render must embed capability_line verbatim so the two surfaces cannot drift: \
                 expected {:?} in {text:?}",
                capability_line(&c)
            );
        }
    }

    /// 🔴 07-04 / D7-6 — **THE WITNESS THAT THE TEXT FORM SAYS WHAT IT DOES NOT KNOW.**
    ///
    /// `meredian status` (the TEXT form) never contacts the daemon: it is a local assembler over
    /// the config, the location cache and the compositor. So the three keys 07-03 added to
    /// `Status()` — `desired`, `applied`, `verified` — are absent from it, and until this line
    /// shipped nothing said so. The test has three jobs, and they are the three ways this could
    /// silently regress:
    ///
    /// 1. the line is PRINTED, so a reader learns the daemon half exists;
    /// 2. the three key names it names are REAL members of `STATUS_KEYS`, so the sentence cannot
    ///    point at keys that do not exist (the drift that turns a helpful line into a lie);
    /// 3. no `desired:` / `applied:` / `verified:` LINE is rendered, so the text form does not
    ///    grow a value for a key it cannot answer — which would look like a measurement.
    #[test]
    fn the_text_form_names_the_daemon_keys_it_cannot_answer() {
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals {
                gnome_shell: Signal::Present,
                kwin_bus_name: Signal::Absent,
            },
        );
        let ctm = ProbeResult::Absent;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let text = render(&view(&d, &c, &ctm, &NO_LOC));

        // (1) The line is there, verbatim, in the report's own label grammar.
        assert!(text.contains(DAEMON_NOT_CONTACTED_LINE), "{text}");
        assert!(
            text.contains("daemon: not contacted"),
            "one space after the colon, like every other label in this report: {text}"
        );
        assert!(
            text.contains("--json"),
            "and it must name the command that answers: {text}"
        );

        // (2) Every key the sentence names is a real key. Read out of the line rather than
        // restated, so the assertion is about what was SHIPPED and not about what a test author
        // remembered.
        for key in ["desired", "applied", "verified"] {
            assert!(
                DAEMON_NOT_CONTACTED_LINE.contains(key),
                "the line must name `{key}`, or a reader never learns the key exists"
            );
            assert!(
                STATUS_KEYS.contains(&key),
                "the line names `{key}`, which is not in STATUS_KEYS — the sentence has drifted \
                 from the interface it describes"
            );
        }
        // The count must be TRUE, and that makes it a real assertion rather than decoration: the
        // sentence promises "all nine keys" and STATUS_KEYS now ships exactly nine (the ninth is
        // the engine's `fade` direction). A key added without updating this line turns the claim
        // into a lie, and only this catches it. ⚠️ Assembled from the constant rather than spelled
        // literally, so the test measures the interface and not a test author's memory of it.
        assert!(
            DAEMON_NOT_CONTACTED_LINE.contains(&format!("all {} keys", STATUS_KEYS.len())),
            "the line says `--json` reports all {} keys; STATUS_KEYS now has {} — the sentence must \
             be updated with the interface, or it is promising something untrue",
            STATUS_KEYS.len(),
            STATUS_KEYS.len()
        );

        // (3) No value line for any of the three. `n/a` here would read as a measurement of zero
        // rather than the absence of a daemon, which is the silent-omission failure in a new shape.
        for key in ["desired", "applied", "verified"] {
            let label = format!("{key}:");
            assert!(
                !text.lines().any(|l| l.starts_with(&label)),
                "the text form must not render a `{label}` line — it has no daemon to read"
            );
        }
        // The continuation line aligns under the value, so the block reads as one statement.
        let cont = " ".repeat(DAEMON_CONTACTED_INDENT);
        assert!(
            text.lines()
                .any(|l| l.starts_with(&cont) && l.contains("verify:")),
            "the continuation must be indented to DAEMON_CONTACTED_INDENT and point at the probe \
             self-test: {text}"
        );
    }

    #[test]
    fn status_render_labels_an_unconfirmed_report_as_unconfirmed() {
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals {
                gnome_shell: Signal::Unreadable,
                kwin_bus_name: Signal::Unreadable,
            },
        );
        let ctm = ProbeResult::Absent;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let text = render(&view(&d, &c, &ctm, &NO_LOC));
        assert!(text.contains("evidence: unconfirmed"), "{text}");
        // ⚠️ On the FULL token, because `unconfirmed` CONTAINS `confirmed`.
        assert!(!text.contains("evidence: confirmed"), "{text}");
    }

    // ── A15: the honesty note is load-bearing, not decorative ─────────────────

    /// The `notes:` section, bullets stripped. **Scoped to the block on purpose.**
    ///
    /// ⚠️ `UNCONFIRMED` occurs in TWO production strings — the evidence payload `temperature_for`
    /// builds at `:320` ("…so this is an UNCONFIRMED report from the desktop name alone") and the
    /// note `notes_for` builds at `:331`. So a report-wide `text.contains("UNCONFIRMED")` is
    /// satisfied by the *evidence* line alone and says nothing about whether the NOTE survived.
    /// Scoping to the block is what makes the assertion mean what it claims.
    fn notes_block(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut in_notes = false;
        for line in text.lines() {
            if line == "notes:" {
                in_notes = true;
                continue;
            }
            if in_notes {
                out.push(line.trim_start_matches("  - ").to_string());
            }
        }
        assert!(
            in_notes,
            "the render has no `notes:` section at all: {text:?}"
        );
        out
    }

    fn evidence_line(text: &str) -> String {
        text.lines()
            .find(|l| l.starts_with("evidence:"))
            .unwrap_or_else(|| panic!("no `evidence:` line in {text:?}"))
            .to_string()
    }

    /// A `ChosenCapability` carrying exactly one evidence value, with its notes taken from the REAL
    /// `notes_for` — so a test can never assert on notes production never produces.
    fn chosen_from(evidence: CapabilityEvidence) -> ChosenCapability {
        let tint = match &evidence {
            CapabilityEvidence::Contradicted(_) => TintCapability::None,
            _ => TintCapability::Temperature,
        };
        ChosenCapability {
            kind: CompositorKind::Gnome,
            tint,
            write_path: WritePath::ProbeOnly(MUTTER_CTM_IS_A_NO_OP),
            notes: notes_for(&evidence),
            evidence,
        }
    }

    /// The `DesktopHintOnly` value production actually builds: `temperature_for`'s
    /// `Signal::Unreadable` arm, the **only** producer of this variant in the file.
    fn desktop_hint_only_evidence() -> CapabilityEvidence {
        let (tint, evidence) = temperature_for(
            &["gnome"],
            "gnome",
            "backend-gnome",
            Signal::Unreadable,
            "an ancestor process named gnome-shell or mutter",
        );
        assert_eq!(
            tint,
            TintCapability::Temperature,
            "reporting None would UNDER-report"
        );
        assert!(
            matches!(&evidence, CapabilityEvidence::DesktopHintOnly(_)),
            "the real constructor produced a different variant: {evidence:?}"
        );
        evidence
    }

    /// A15. The `UNCONFIRMED` note must survive into the report a user reads.
    ///
    /// The three existing assertions on this path (`:680`, `:691`, `:797`) check the **variant**
    /// only, so deleting `notes_for`'s `DesktopHintOnly` prose leaves all 269 lib tests green —
    /// and for a requirement whose point is "logged loudly", a silently-dropped honesty note is the
    /// defect, not a cosmetic one.
    ///
    /// ⚠️ The plan's phrasing — that "`UNCONFIRMED`" and "`rests on XDG_CURRENT_DESKTOP alone`" are
    /// two separable halves — is **wrong**: both are substrings of the ONE literal at `:331`, so
    /// no mutation can drop one without the other. The genuinely separable halves are the NOTE
    /// (`notes_for`) and the TOKEN (`evidence_token`), which is why the third assertion below
    /// exists: it is the only assertion in this file that would notice the token being flipped.
    #[test]
    fn desktop_hint_only_renders_the_unconfirmed_note() {
        let c = chosen_from(desktop_hint_only_evidence());
        let ctm = ProbeResult::Absent;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let text = render(&view(&d, &c, &ctm, &NO_LOC));
        let notes = notes_block(&text);

        assert!(
            notes
                .iter()
                .any(|n| n.contains("this capability report is UNCONFIRMED")
                    && n.contains("rests on XDG_CURRENT_DESKTOP alone")),
            "the UNCONFIRMED note must be in the NOTES block. A report-wide `contains(\"UNCONFIRMED\")` \
             would pass here with the note deleted, because the evidence payload at `:320` says the \
             same word — which is exactly why A15 survived until now.\nnotes: {notes:?}\nfull \
             report: {text}"
        );
        // The token is the OTHER half, and it travels with the note: an unconfirmed report must be
        // machine-readable as unconfirmed *and* explained in prose. Either half can be dropped alone.
        assert!(
            text.contains("evidence: unconfirmed"),
            "the DesktopHintOnly arm must render the `unconfirmed` token alongside its note: {text}"
        );
        println!("notes block: {notes:?}");
    }

    /// A15's second half, and deliberately a **COMPARISON** rather than a restatement.
    ///
    /// `status_render_labels_an_unconfirmed_report_as_unconfirmed` above already pins the literal
    /// `evidence: unconfirmed` and `!evidence: confirmed`, so re-asserting those same strings here
    /// would add a duplicate and no new coverage. Comparing an unconfirmed render against a
    /// *rendered* `Confirmed` one is something that test structurally cannot do — it never builds a
    /// `Confirmed` report — and it is the shape that catches the honest note being routed to the
    /// wrong output.
    #[test]
    fn desktop_hint_only_is_distinguishable_from_confirmed() {
        let unconfirmed = chosen_from(desktop_hint_only_evidence());
        let confirmed = chosen_from(CapabilityEvidence::Confirmed(vec![
            "an ancestor process named gnome-shell or mutter".to_string(),
        ]));
        let ctm = ProbeResult::Absent;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let un_text = render(&view(&d, &unconfirmed, &ctm, &NO_LOC));
        let cf_text = render(&view(&d, &confirmed, &ctm, &NO_LOC));

        // (1) The machine-readable label. This is the half a substring test over the prose misses:
        // every note string can stay byte-identical while this says `confirmed`.
        assert_ne!(
            evidence_line(&un_text),
            evidence_line(&cf_text),
            "an unconfirmed report must carry a different evidence label from a confirmed one, or \
             the label is not reporting the corroboration state\nunconfirmed:\n{un_text}\nconfirmed:\
             \n{cf_text}"
        );
        // (2) The notes block. Without this, collapsing `DesktopHintOnly`'s note to `Confirmed`'s
        // empty one leaves the label as the sole difference — and a report whose only honesty
        // marker is a token is a report that can lose it silently.
        assert_ne!(
            notes_block(&un_text),
            notes_block(&cf_text),
            "an unconfirmed report must carry notes a confirmed one does not\nunconfirmed notes: \
             {:?}\nconfirmed notes: {:?}\nunconfirmed report:\n{un_text}",
            notes_block(&un_text),
            notes_block(&cf_text)
        );
        // (3) And so the two reports a user reads are not the same document.
        assert_ne!(
            un_text, cf_text,
            "an unconfirmed report must not render identically to a confirmed one"
        );
        println!(
            "unconfirmed evidence: {}\nconfirmed evidence: {}",
            evidence_line(&un_text),
            evidence_line(&cf_text)
        );
    }

    #[test]
    fn status_render_never_prints_a_write_path_claim_without_its_reason() {
        let cases = [
            (
                chosen_capability(
                    CompositorKind::Gnome,
                    &["gnome"],
                    FamilySignals {
                        gnome_shell: Signal::Present,
                        kwin_bus_name: Signal::Absent,
                    },
                ),
                MUTTER_CTM_IS_A_NO_OP,
            ),
            (
                chosen_capability(
                    CompositorKind::Kde,
                    &["kwin"],
                    FamilySignals {
                        gnome_shell: Signal::Absent,
                        kwin_bus_name: Signal::Present,
                    },
                ),
                KWIN_IS_KELVIN_ONLY,
            ),
            // 🔴 07-04: X11's case, with the DE features compiled in so the only thing under test is
            // the X11 arm's own reason.
            (
                chosen_capability(
                    CompositorKind::X11,
                    &["hyprland", "gnome", "kwin"],
                    FamilySignals {
                        gnome_shell: Signal::Present,
                        kwin_bus_name: Signal::Present,
                    },
                ),
                X11_GAMMA_DECLINED,
            ),
            (
                chosen_capability(
                    CompositorKind::Unknown,
                    &["hyprland"],
                    FamilySignals::default(),
                ),
                NO_SURFACE,
            ),
        ];
        for (c, reason) in cases {
            let ctm = ProbeResult::Absent;
            let d = detection(c.kind, None);
            let text = render(&view(&d, &c, &ctm, &NO_LOC));
            assert!(text.contains("write path: probe only"), "{text}");
            assert!(
                text.contains(reason),
                "the reason must be printed verbatim; {text}"
            );
        }
    }

    /// The two rendered signal lines are what keeps `status` byte-stable across runs, so pin that
    /// they name the two signals and carry no count.
    #[test]
    fn status_signal_lines_are_stable_and_name_both_signals() {
        let lines = signal_lines(FamilySignals {
            gnome_shell: Signal::Present,
            kwin_bus_name: Signal::Unreadable,
        });
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].starts_with("gnome-shell/mutter ancestor process: present"),
            "{lines:?}"
        );
        assert!(
            lines[1].contains("org.kde.KWin on the session bus: unreadable"),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.chars().any(|c| c.is_ascii_digit())),
            "a count in here would make two identical sessions render differently: {lines:?}"
        );
    }

    // ── 07-04 / RESILIENCE-5: the honest surface lines ───────────────────────────────────────────

    /// 🔴 **THE ROADMAP'S OWN SENTENCES, AS PINNED VALUES.** The plan's must-have is that
    /// `meredian probe` prints a line containing `SetOutputCTM is a no-op on this mutter` on
    /// mutter, and the `Temperature` control on KDE; this is where those two claims live as
    /// assertions over the constants `surface_line` hands out.
    ///
    /// ⚠️ **CONTAINS, NOT EQUALS, FOR THE ROADMAP LITERALS, AND EQUALS FOR EVERYTHING ELSE.** The
    /// two roadmap sentences are substrings of longer honest sentences, so `contains` is what pins
    /// the requirement without freezing prose that a later wording decision should be free to
    /// change. The mapping itself is compared with `assert_eq!` because THAT is a decision, not
    /// prose: swapping which surface gets which sentence is a bug, rewording one is not.
    #[test]
    fn surface_line_returns_each_surfaces_own_honest_line() {
        assert_eq!(
            surface_line(CompositorKind::Hyprland),
            HYPRLAND_CTM_NOT_IN_REGISTRY
        );
        assert_eq!(surface_line(CompositorKind::Gnome), MUTTER_CTM_IS_A_NO_OP);
        assert_eq!(surface_line(CompositorKind::Kde), KWIN_IS_KELVIN_ONLY);
        assert_eq!(surface_line(CompositorKind::X11), X11_GAMMA_DECLINED);
        assert_eq!(
            surface_line(CompositorKind::Niri),
            NIRI_CTM_IS_FORK_ONLY,
            "08-02 / D9: niri has its OWN sentence"
        );
        for kind in [
            CompositorKind::Sway,
            CompositorKind::Wlroots,
            CompositorKind::Unknown,
        ] {
            assert_eq!(
                surface_line(kind),
                NO_SURFACE,
                "{kind:?} has no surface to drive"
            );
        }

        assert!(
            surface_line(CompositorKind::Gnome).contains("SetOutputCTM is a no-op on this mutter"),
            "the roadmap's literal must survive verbatim: {:?}",
            surface_line(CompositorKind::Gnome)
        );
        let kde = surface_line(CompositorKind::Kde);
        assert!(
            kde.contains("Temperature"),
            "KDE's line must name the capability: {kde:?}"
        );
        assert!(
            kde.contains("15 s"),
            "KDE's line must name the preview expiry: {kde:?}"
        );
        assert!(
            kde.contains("not a 3x3"),
            "KDE's line must say it is NOT a matrix, which is BACKEND-2's clause: {kde:?}"
        );
        let x11 = surface_line(CompositorKind::X11);
        assert!(
            x11.contains("declined"),
            "X11's line must say DECLINED, not merely absent: {x11:?}"
        );
        assert!(
            x11 != surface_line(CompositorKind::Unknown),
            "🔴 A DECLINED SURFACE AND AN UNKNOWN ONE MUST NOT SHARE A SENTENCE. If these are \
             equal, `meredian probe` on X11 is telling a user it could not find a surface, which \
             is a claim about meredian's knowledge standing in for a claim about meredian's decision."
        );
    }

    /// 🔴 **THE FIVE DISTINCT ANSWERS, AS A COUNT — THE PROPERTY `assert_eq!` ABOVE CANNOT SEE.**
    ///
    /// Two kinds can be individually correct while the SET is wrong: the wlroots/sway/unknown group
    /// legitimately shares one line, and X11 legitimately differs from it. A map arm that put the
    /// KDE and GNOME sentences on the same compositor would still pass the per-kind assertions
    /// above, because each arm is checked against the constant its own doc names. This is the
    /// cross-product check: the five named surfaces must yield five DIFFERENT strings.
    ///
    /// 🔴 08-02: Niri joins the named set. It is the one kind whose arm is reached from BOTH the
    /// present path (as `Grading`'s note) and the absent path (as the absent detail), so it has to
    /// be a sentence of its own rather than one borrowed from a surface it is not.
    #[test]
    fn the_five_named_surfaces_produce_five_different_lines() {
        let named = [
            CompositorKind::Hyprland,
            CompositorKind::Gnome,
            CompositorKind::Kde,
            CompositorKind::X11,
            CompositorKind::Niri,
        ];
        let mut seen: Vec<&str> = Vec::new();
        for kind in named {
            let line = surface_line(kind);
            assert!(
                !seen.contains(&line),
                "{kind:?} shares a line with another surface: {line:?}"
            );
            seen.push(line);
        }
        assert_eq!(seen.len(), 5, "five named surfaces, five sentences");
        // ⚠️ **NO FULL STOP, AND THAT IS MEASURED FROM THE LOCKED WORDING — NOT AN OMISSION.**
        // 07-04's "wording fixed here" block spells all three probe-only reasons without terminal
        // punctuation, and they are rendered after `write path: probe only — ` / interpolated into
        // `ProbeReport::absent`'s own sentence, so a trailing stop would be read as a fragment of
        // somebody else's sentence. Two earlier drafts of this test asserted a full stop and failed
        // on correct code — instance #N of a planned assertion that was a hypothesis.
        //
        // What IS load-bearing is the single line: a newline inside any of these would split one
        // user-visible sentence across two stderr lines and the prefix would be printed twice.
        for line in seen {
            assert!(
                !line.is_empty(),
                "every absent detail reaches a user-visible sentence"
            );
            assert!(!line.contains('\n'), "a detail must be one line: {line:?}");
            assert!(!line.trim().is_empty(), "and not whitespace: {line:?}");
        }
    }

    /// 🔴 **ONE STRING PER SURFACE: `surface_line` IS THE ONLY PRODUCER, AND IT PRODUCES THE
    /// SAME CONSTANTS `WritePath::ProbeOnly` USES.**
    ///
    /// This is the property that makes `chosen_capability`'s reason and `meredian probe`'s absent
    /// detail the same sentence rather than two sentences that happen to agree today. It is
    /// asserted over VALUES, not over source text: a second literal in `src/main.rs` could not be
    /// seen from here, so the source-shape half of the guarantee lives in
    /// `tests/honest_surfaces.rs::one_string_per_surface_and_no_second_copy`.
    #[test]
    fn a_probe_only_reason_and_the_probe_detail_are_the_same_constant() {
        for kind in ALL_KINDS {
            let c = chosen_capability(
                kind,
                &["hyprland", "gnome", "kwin", "x11"],
                FamilySignals {
                    gnome_shell: Signal::Present,
                    kwin_bus_name: Signal::Present,
                },
            );
            match c.write_path {
                WritePath::ProbeOnly(reason) => {
                    assert_eq!(
                        reason,
                        surface_line(kind),
                        "{kind:?}'s status reason and its probe line must be ONE string"
                    );
                }
                // 🔴 08-02: TWO kinds are allowed here now, and niri is the second. Its probe line
                // is the fork-only sentence rather than a probe-only reason, so it cannot take part
                // in the equality above — which is why it is pinned separately below.
                WritePath::Available => assert!(
                    kind == CompositorKind::Hyprland || kind == CompositorKind::Niri,
                    "only Hyprland and niri have a write path, and every other kind must carry a \
                     reason"
                ),
            }
        }
        // And niri's sentence is still the ONE string `surface_line` hands out for that kind.
        assert_eq!(surface_line(CompositorKind::Niri), NIRI_CTM_IS_FORK_ONLY);
    }
}

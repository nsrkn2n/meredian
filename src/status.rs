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
    /// A write path is compiled in. Today: Hyprland only, via the reconciler (02-06).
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
pub const MUTTER_CTM_IS_A_NO_OP: &str = "mutter's SetOutputCTM is a verified silent no-op, so there \
is no colour matrix to write; meredian reports this and never writes it";

pub const KWIN_IS_KELVIN_ONLY: &str = "KWin exposes a Kelvin-only gamma LUT, not a colour matrix, \
so there is no 3x3 to write; meredian reports this and never writes it";

pub const NO_SURFACE: &str = "this compositor exposes no colour-control surface meredian drives";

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
        Self { gnome_shell: Signal::Unreadable, kwin_bus_name: Signal::Unreadable }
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
        Self { gnome_shell, kwin_bus_name: Signal::Unreadable }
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
        Self { gnome_shell: Signal::Unreadable, kwin_bus_name }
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
        format!("gnome-shell/mutter ancestor process: {}", signal_word(s.gnome_shell)),
        format!("{KWIN_BUS_NAME} on the session bus: {}", signal_word(s.kwin_bus_name)),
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

/// The whole of the capability decision, and the tint capability's 3x3 variant appears in it
/// **exactly once**.
pub fn chosen_capability(
    kind: CompositorKind,
    compiled: &[&'static str],
    signals: FamilySignals,
) -> ChosenCapability {
    let (tint, evidence) = match kind {
        // BACKEND-2: "GNOME/KDE report `Temperature` and are never presented as a matrix."
        // This arm is the ONLY producer of the 3x3 capability in the file, and there is deliberately
        // no "upgrade if a CTM global happens to be present" path — that path is what would let a
        // Kelvin-only compositor be presented as a matrix.
        CompositorKind::Hyprland => (TintCapability::Matrix, CapabilityEvidence::Confirmed(Vec::new())),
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
        // Sway and Wlroots have no Cargo feature at all (`CompositorKind::feature_key` returns
        // `None`), so there is nothing to select and nothing to report. `Unknown` is the niri case.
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
    // reachable case: `Hyprland` only ever yields the 3x3 capability, so `(Hyprland, 3x3)` and
    // `Hyprland` cannot be told apart, and every other family is probe-only regardless of what its
    // tint turned out to be. Matching on `kind` keeps the 3x3 capability named **exactly once** in
    // this file's production code, which is what makes `grep -c` a real guarantee here instead of
    // an arithmetic accident.
    let write_path = match kind {
        CompositorKind::Hyprland => WritePath::Available,
        CompositorKind::Gnome => WritePath::ProbeOnly(MUTTER_CTM_IS_A_NO_OP),
        CompositorKind::Kde => WritePath::ProbeOnly(KWIN_IS_KELVIN_ONLY),
        CompositorKind::Sway | CompositorKind::Wlroots | CompositorKind::Unknown => {
            WritePath::ProbeOnly(NO_SURFACE)
        }
    };

    let notes = notes_for(&evidence);
    ChosenCapability { kind, tint, write_path, evidence, notes }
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
        Signal::Present => {
            (TintCapability::Temperature, CapabilityEvidence::Confirmed(vec![corroborating.to_string()]))
        }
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

    out.push_str(&format!("settings: {}\n", v.settings_line));

    // Exhaustive on purpose: a fifth evidence variant must be a COMPILE error here, not a silently
    // missing token in a report a user is reading.
    out.push_str(&format!("evidence: {}\n", evidence_token(&v.chosen.evidence)));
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
        capability_line, chosen_capability, notes_for, render, signal_lines, temperature_for,
        CapabilityEvidence, ChosenCapability, FamilySignals, Signal, StatusView, WritePath,
        KWIN_IS_KELVIN_ONLY, MUTTER_CTM_IS_A_NO_OP, NO_SURFACE,
    };
    use crate::backend::{ProbeResult, TintCapability};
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
                Err(why) => Err(DetectError::NamesUnavailable { detail: why.clone() }),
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
    const ALL_KINDS: [CompositorKind; 6] = [
        CompositorKind::Hyprland,
        CompositorKind::Gnome,
        CompositorKind::Kde,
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
                v.push(FamilySignals { gnome_shell, kwin_bus_name });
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
        Detection { kind, hint, authoritative: false, evidence: Vec::new(), notes: Vec::new() }
    }

    /// Build a view over caller-owned borrows — no `Box::leak`, so the test allocates nothing and
    /// the renderer is handed exactly what a caller would hand it.
    fn view<'a>(
        d: &'a Detection,
        c: &'a ChosenCapability,
        ctm: &'a ProbeResult,
    ) -> StatusView<'a> {
        StatusView {
            session: "session",
            detection: d,
            chosen: c,
            ctm,
            settings_line: "render:non_shader_cm=unknown (reported, never set)",
            verify: None,
            evidence_lines: &[],
        }
    }

    // ── capability mapping ─────────────────────────────────────────────────────

    /// ⚠️ The exhaustive table, and it is the check that gives BACKEND-2's "never presented as a
    /// matrix" its teeth: every non-Hyprland family × every compiled-feature shape × every signal
    /// state must resolve to something that is not the 3x3 capability.
    #[test]
    fn status_hyprland_is_the_only_family_that_reports_matrix() {
        let mut rows = 0usize;
        for kind in ALL_KINDS {
            for compiled in ALL_COMPILED {
                for signals in all_signals() {
                    let c = chosen_capability(kind, compiled, signals);
                    rows += 1;
                    if kind == CompositorKind::Hyprland {
                        assert_eq!(
                            c.tint,
                            TintCapability::Matrix,
                            "Hyprland must always report the 3x3 capability; compiled={compiled:?}"
                        );
                    } else {
                        assert_ne!(
                            c.tint,
                            TintCapability::Matrix,
                            "{kind:?} must NEVER report the 3x3 capability; compiled={compiled:?} \
                             signals={signals:?} produced {:?}",
                            c.tint
                        );
                    }
                }
            }
        }
        assert_eq!(rows, 6 * 4 * 9, "the table must be walked in full, not sampled");
        println!("rows checked: {rows}");
    }

    #[test]
    fn status_gnome_reports_temperature_when_the_gnome_shell_signal_is_present() {
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals { gnome_shell: Signal::Present, kwin_bus_name: Signal::Absent },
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
            FamilySignals { gnome_shell: Signal::Absent, kwin_bus_name: Signal::Present },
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
        for (kind, feature) in
            [(CompositorKind::Gnome, "backend-gnome"), (CompositorKind::Kde, "backend-kwin")]
        {
            for compiled in ALL_COMPILED {
                let c = chosen_capability(
                    kind,
                    compiled,
                    FamilySignals { gnome_shell: Signal::Present, kwin_bus_name: Signal::Present },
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
    fn status_reports_temperature_labelled_unconfirmed_when_the_corroborating_signal_cannot_be_read() {
        let gnome = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals { gnome_shell: Signal::Unreadable, kwin_bus_name: Signal::Unreadable },
        );
        assert_eq!(gnome.tint, TintCapability::Temperature, "reporting None would UNDER-report");
        assert!(
            matches!(gnome.evidence, CapabilityEvidence::DesktopHintOnly(_)),
            "{:?}",
            gnome.evidence
        );

        let kwin = chosen_capability(
            CompositorKind::Kde,
            &["kwin"],
            FamilySignals { gnome_shell: Signal::Unreadable, kwin_bus_name: Signal::Unreadable },
        );
        assert_eq!(kwin.tint, TintCapability::Temperature);
        assert!(matches!(kwin.evidence, CapabilityEvidence::DesktopHintOnly(_)), "{:?}", kwin.evidence);
    }

    #[test]
    fn status_reports_no_capability_when_the_corroborating_signal_contradicts_the_desktop_name() {
        for (kind, short) in [(CompositorKind::Gnome, "gnome"), (CompositorKind::Kde, "kwin")] {
            let signals = if kind == CompositorKind::Gnome {
                FamilySignals { gnome_shell: Signal::Absent, kwin_bus_name: Signal::Unreadable }
            } else {
                FamilySignals { gnome_shell: Signal::Unreadable, kwin_bus_name: Signal::Absent }
            };
            let c = chosen_capability(kind, &[short], signals);
            assert_eq!(c.tint, TintCapability::None, "{kind:?} was contradicted by an independent read");
            assert!(matches!(c.evidence, CapabilityEvidence::Contradicted(_)), "{:?}", c.evidence);
        }
    }

    #[test]
    fn status_never_claims_confirmation_from_an_unread_signal() {
        for kind in [CompositorKind::Gnome, CompositorKind::Kde] {
            for compiled in ALL_COMPILED {
                let c = chosen_capability(
                    kind,
                    compiled,
                    FamilySignals { gnome_shell: Signal::Unreadable, kwin_bus_name: Signal::Unreadable },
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
                                other => panic!("{other:?} reported a temperature capability"),
                            };
                            assert!(named, "{kind:?}'s reason must name its own family: {reason:?}");
                        }
                        WritePath::Available => {
                            panic!("{kind:?} reported Temperature AND a write path")
                        }
                    }
                }
            }
        }
        assert!(seen > 0, "the table produced no temperature report at all, so nothing was checked");
    }

    #[test]
    fn status_write_path_is_available_only_for_hyprland() {
        for kind in ALL_KINDS {
            for compiled in ALL_COMPILED {
                for signals in all_signals() {
                    let c = chosen_capability(kind, compiled, signals);
                    let available = matches!(c.write_path, WritePath::Available);
                    assert_eq!(
                        available,
                        kind == CompositorKind::Hyprland,
                        "{kind:?} under {compiled:?}: write path {:?} disagrees with the only \
                         family that has a compiled-in writer",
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
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals::default(),
        );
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
        assert_eq!(FamilySignals::from_names(&names_err()).kwin_bus_name, Signal::Unreadable);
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
            FamilySignals { gnome_shell: Signal::Present, kwin_bus_name: Signal::Absent },
        );
        let ctm = ProbeResult::Present;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let text = render(&view(&d, &c, &ctm));
        assert!(text.contains("capability: Temperature"), "{text}");
        assert!(text.contains("ctm: "), "{text}");
        assert!(text.contains("ctm: Present"), "{text}");
    }

    #[test]
    fn status_capability_line_is_the_string_both_surfaces_print() {
        for kind in ALL_KINDS {
            let c = chosen_capability(kind, &["hyprland", "gnome", "kwin", "x11"], FamilySignals {
                gnome_shell: Signal::Present,
                kwin_bus_name: Signal::Present,
            });
            let ctm = ProbeResult::Absent;
            let d = detection(kind, None);
            let text = render(&view(&d, &c, &ctm));
            assert!(
                text.contains(&capability_line(&c)),
                "render must embed capability_line verbatim so the two surfaces cannot drift: \
                 expected {:?} in {text:?}",
                capability_line(&c)
            );
        }
    }

    #[test]
    fn status_render_labels_an_unconfirmed_report_as_unconfirmed() {
        let c = chosen_capability(
            CompositorKind::Gnome,
            &["gnome"],
            FamilySignals { gnome_shell: Signal::Unreadable, kwin_bus_name: Signal::Unreadable },
        );
        let ctm = ProbeResult::Absent;
        let d = detection(CompositorKind::Gnome, Some(CompositorKind::Gnome));
        let text = render(&view(&d, &c, &ctm));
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
        assert!(in_notes, "the render has no `notes:` section at all: {text:?}");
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
        assert_eq!(tint, TintCapability::Temperature, "reporting None would UNDER-report");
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
        let text = render(&view(&d, &c, &ctm));
        let notes = notes_block(&text);

        assert!(
            notes.iter().any(|n| n.contains("this capability report is UNCONFIRMED")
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
        let un_text = render(&view(&d, &unconfirmed, &ctm));
        let cf_text = render(&view(&d, &confirmed, &ctm));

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
                    FamilySignals { gnome_shell: Signal::Present, kwin_bus_name: Signal::Absent },
                ),
                MUTTER_CTM_IS_A_NO_OP,
            ),
            (
                chosen_capability(
                    CompositorKind::Kde,
                    &["kwin"],
                    FamilySignals { gnome_shell: Signal::Absent, kwin_bus_name: Signal::Present },
                ),
                KWIN_IS_KELVIN_ONLY,
            ),
            (
                chosen_capability(CompositorKind::Unknown, &["hyprland"], FamilySignals::default()),
                NO_SURFACE,
            ),
        ];
        for (c, reason) in cases {
            let ctm = ProbeResult::Absent;
            let d = detection(c.kind, None);
            let text = render(&view(&d, &c, &ctm));
            assert!(text.contains("write path: probe only"), "{text}");
            assert!(text.contains(reason), "the reason must be printed verbatim; {text}");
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
        assert!(lines[0].starts_with("gnome-shell/mutter ancestor process: present"), "{lines:?}");
        assert!(lines[1].contains("org.kde.KWin on the session bus: unreadable"), "{lines:?}");
        assert!(
            !lines.iter().any(|l| l.chars().any(|c| c.is_ascii_digit())),
            "a count in here would make two identical sessions render differently: {lines:?}"
        );
    }
}

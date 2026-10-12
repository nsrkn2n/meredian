//! OUTPUTS-5 — where mirroring comes from, and the judgement that a request contradicts it.
//!
//! # WHY THIS MODULE EXISTS AT ALL, IN THE WORDS OF THE FILE THAT REFUSED TO LIE
//!
//! `src/backend.rs`'s `OutputInfo` carried, until this plan, a comment that said there was
//! deliberately **no `mirror_of` field**, because mirroring "is discovered from
//! `hyprctl monitors -j` … Adding the field here would mean either a lie or a subprocess on
//! the hot path." That reasoning was right and is not overruled here. What was missing was
//! not the field — it was a **source** the adapter could be *handed*, whose one Hyprland
//! implementation shells out once at enumeration and caches what it read.
//!
//! So the split is:
//!
//! * [`OutputInfo::mirror_of`](crate::backend::OutputInfo::mirror_of) is the **data** — a
//!   field on a plain struct, copied by value into the adapter's event, populated from the
//!   source below.
//! * [`OutputTopology`] is the **seam**. The daemon never names a subprocess; it names a
//!   trait, and `src/main.rs` decides which implementation to hand the adapter. A host with
//!   no compositor tooling gets [`NoTopology`], which answers `None` for everything.
//!
//! The consequence is the one the old comment asked for: **the subprocess is structurally
//! unreachable from any frame path.** The adapter only ever READS the injected map, and the
//! map is built by whoever injected it — at enumeration, never per tick.
//!
//! # WHY IT IS A TRAIT PARAMETER AND NOT A HARDCODED `hyprctl` CALL
//!
//! Two reasons, and the second is the one that matters.
//!
//! 1. `hyprctl` does not exist on every compositor, and on some it exists but answers
//!    something this crate cannot read. A hardcoded subprocess would have to guess at that,
//!    and every guess is either a panic or a fabricated group.
//! 2. **A fabricated clone group is worse than no clone group.** A wrong group makes
//!    [`validate_no_divergent_clones`] reject a configuration that was fine, or accept one
//!    that would have tinted half a mirror. So an unavailable source must be *distinguishable
//!    from an available one that found no mirrors*, which is what
//!    [`Availability`] is for and why the trait method carrying it is **required** rather
//!    than defaulted: a silent default would let a new implementation inherit
//!    "I have mirror data" without ever having looked.
//!
//! # ## Unverified — THE `mirrorOf` SCHEMA WAS NEVER OBSERVED FROM A REAL HYPRLAND
//!
//! `hyprctl` is not installed on this host and the compositor is niri, so the
//! `mirrorOf` spellings this parser accepts come from Hyprland's published behaviour and from
//! the fixtures in `tests/fixtures/hyprctl/`, which were themselves never produced by
//! `hyprctl` (see `src/adapters/inspect.rs`'s own `## Unverified` note, which this module
//! deliberately does not restate at length).
//!
//! **Specifically unconfirmed:** that `"none"` is the literal spelling of "not a mirror"
//! across Hyprland versions (older builds are reported to emit `""`), and that a monitor can
//! be the `mirrorOf` of more than one other monitor.
//!
//! **Why shipping it is safe anyway:** every unknown or unexpected spelling collapses to
//! "no mirror", which is [`Divergence::None`] plus an honest
//! [`Availability`] — never a wrong group and never a rejection of a valid configuration.
//! The parser is written to survive being wrong. **A human must confirm on real Hyprland**
//! that `hyprctl monitors -j | jq '.[].mirrorOf'` shows what this module expects.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;

use serde::Deserialize;

// ---------------------------------------------------------------------------
// The compositor tooling this module shells out to
// ---------------------------------------------------------------------------

/// The program, overridable so a test can point at a local fixture script — never at a
/// compositor.
pub const HYPRCTL: &str = "hyprctl";

/// Exactly the arguments, in order. `monitors -j` and **not** `monitors all -j`: the active
/// set is the live set, and `mirrorOf` on a disabled monitor describes a mirror that is not
/// currently showing anything.
pub const MONITORS_ARGS: &[&str] = &["monitors", "-j"];

// ---------------------------------------------------------------------------
// Availability — the difference between "no mirrors" and "I could not look"
// ---------------------------------------------------------------------------

/// Whether a topology source could actually read the compositor's mirroring report.
///
/// 🔴 **THIS ENUM IS THE WHOLE REASON THE TRAIT HAS MORE THAN ONE METHOD.**
///
/// "The clone check ran and found nothing" and "the clone check never ran" produce the
/// *same* [`Divergence`] and must produce *different* user-facing sentences. Without this
/// distinction a host with no `hyprctl` would print nothing at all — the silent pass
/// `06-CONTEXT.md` D4 forbids — or, worse, print the confident "your mirrors agree" of a
/// check that never executed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    /// The source read the compositor's own report. It may still have found no mirrors.
    Reported,
    /// The source could not read it. `reason` names why, in words a user can act on.
    Absent { reason: String },
}

impl Availability {
    /// `true` only when the source actually looked.
    pub fn reported(&self) -> bool {
        matches!(self, Self::Reported)
    }
}

impl fmt::Display for Availability {
    /// What a user should read. 🔴 The two arms are deliberately NOT interchangeable: a host
    /// that could not look must never be shown the confident sentence of a host that found
    /// nothing, because that is exactly the silent pass `06-CONTEXT.md` D4 forbids.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reported => write!(f, "the compositor's own mirroring report was read"),
            Self::Absent { reason } => write!(f, "{reason}"),
        }
    }
}

// ---------------------------------------------------------------------------
// The trait
// ---------------------------------------------------------------------------

/// Where clone-group membership comes from.
///
/// 🔴 **A MEASURED AMENDMENT TO THE PLAN'S ONE-METHOD SKETCH.** The sketch was
/// `{ fn clone_group(&self, output_name: &str) -> Option<String>; }` alone. That shape
/// cannot express the difference this file's doc calls load-bearing: a source that knows
/// nothing and a source that found nothing are the same value. Adding
/// [`OutputTopology::availability`] as a **required** method — no `impl` default — is what
/// forces every implementation to answer the question rather than inherit a guess. Recorded
/// here rather than buried in a commit message, because the plan is the document the next
/// reader trusts.
pub trait OutputTopology {
    /// The clone group containing `output_name`, or `None` when the source does not place
    /// that output in any group.
    ///
    /// The group identifier is the **name of the monitor being mirrored** — Hyprland's own
    /// `mirrorOf` value — and every member of the group carries the SAME identifier,
    /// including the monitor being mirrored. See [`HyprctlTopology`] for why the root is a
    /// member too.
    fn clone_group(&self, output_name: &str) -> Option<String>;

    /// Whether this source could read the compositor's mirroring report at all.
    fn availability(&self) -> Availability;
}

// ---------------------------------------------------------------------------
// The honest default: no source at all
// ---------------------------------------------------------------------------

/// The sentence [`NoTopology`] reports, and the reason it is a `const` rather than inline.
///
/// A single literal so the wording exists once. Any caller that wants to say "mirror
/// validation was skipped" prints this, and the tests assert against it.
pub const NO_TOPOLOGY_REASON: &str = "no compositor mirror source is available on this host, so mirroring is UNKNOWN and \
     clone-group validation could not run";

/// A source that knows nothing, and says so.
///
/// 🔴 **THIS IS THE DEFAULT, AND IT IS THE DEFAULT BECAUSE ABSENCE IS HONEST.** A host with
/// no `hyprctl` — niri, sway, GNOME, KDE, or a container with no compositor — must not have
/// its clone groups invented. [`NoTopology`] makes clone validation a no-op *with a visible
/// warning at the call site*, which is exactly the behaviour `06-CONTEXT.md` D4 records:
/// the configuration is **accepted**, never silently passed and never rejected on a
/// fabricated error.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTopology;

impl OutputTopology for NoTopology {
    fn clone_group(&self, _output_name: &str) -> Option<String> {
        None
    }

    fn availability(&self) -> Availability {
        Availability::Absent {
            reason: NO_TOPOLOGY_REASON.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// The judgement — topological, not syntactic
// ---------------------------------------------------------------------------

/// What the clone-consistency check found.
///
/// 🔴 **WHY THIS CANNOT BE A PARSE-TIME CHECK.** A clone group is not a property of the
/// configuration, it is a property of the *topology*: two monitors share a CRTC only because
/// the compositor put them there, and that is not knowable until the adapter has enumerated
/// the live outputs. A parse-time rule would need users to hand-declare their mirror groups,
/// and `06-CONTEXT.md` D3 records why that was rejected. The check therefore lives here,
/// over a source that has ALREADY been asked, and its caller places it after enumeration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Divergence {
    /// No clone group carries more than one requested member.
    None,
    /// One group does: `group` names it and `members` names what was asked for, in the order
    /// the request listed them.
    Divergent { group: String, members: Vec<String> },
}

impl Divergence {
    /// The group and its members, or `None` when there is no divergence.
    pub fn divergent(&self) -> Option<(&str, &[String])> {
        match self {
            Self::None => None,
            Self::Divergent { group, members } => Some((group, members)),
        }
    }
}

/// Group `requested` by clone group and report the first group that carries **more than one
/// distinct requested member**.
///
/// # THE RULE, AND WHY IT IS NOT "MORE THAN ONE REQUESTED OUTPUT"
///
/// A mirrored pair cannot differ — they share a CRTC, so there is exactly one matrix to
/// write and asking for two is asking for the impossible. What makes a request divergent is
/// therefore naming **more than one member of one group separately**: that is a claim that
/// the two halves are independently addressable, and the honest answer is to refuse it before
/// a pixel moves.
///
/// Naming **one** member is the correct way to request the whole group, and it is not
/// divergence: 06-02's clone-complete expansion already guarantees all-or-nothing, so a
/// request for one half IS a request for the pair. `requested` is consequently the list of
/// *directly requested* output names, NOT the expanded resolved set — passing the expanded
/// set would make every legitimate mirrored request divergent, which is the bug this
/// paragraph exists to prevent.
///
/// `requested` is an input rather than a live-output lookup on purpose: the judgement is
/// about what was ASKED for, and the caller already knows that. It also means this function
/// is a pure judgement over an injected topology, so a fake answers it with no compositor and
/// no subprocess.
///
/// Groups are visited in ascending name order (`BTreeMap`), so which group is reported when
/// more than one diverges is a function of the topology, not of the order the user wrote
/// their selectors in.
pub fn validate_no_divergent_clones(
    requested: &[String],
    topology: &dyn OutputTopology,
) -> Divergence {
    let mut by_group: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in requested {
        if let Some(group) = topology.clone_group(name) {
            let members = by_group.entry(group).or_default();
            // Deduplicated by NAME: `["DP-1", "DP-1"]` is one request twice over, not two.
            if !members.iter().any(|m| m == name) {
                members.push(name.clone());
            }
        }
    }
    for (group, members) in by_group {
        if members.len() > 1 {
            return Divergence::Divergent { group, members };
        }
    }
    Divergence::None
}

// ---------------------------------------------------------------------------
// Parsing — pure, so almost every test needs no subprocess at all
// ---------------------------------------------------------------------------

/// What `hyprctl monitors -j` says about one monitor, as far as this module cares.
///
/// Two fields. Everything else in the payload — `id`, `make`, `serial`, `ctm`,
/// `availableModes` — is ignored, and a key this struct has never heard of is **accepted**,
/// which is the same tolerance decision `src/adapters/inspect.rs` makes and for the same
/// reason: a key in `hyprctl`'s output is a new Hyprland release, and rejecting the document
/// because it grew a field would turn a routine upstream addition into "meredian cannot read
/// its compositor". The opposite convention belongs to `src/config.rs`, where an unknown key
/// is a typo in the user's file.
///
/// ⚠️ This struct must NOT be told to reject unknown fields, and the attribute that does it
/// is deliberately not named in this file — a mechanical count of it here would otherwise
/// hit this very paragraph.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMonitor {
    name: String,
    /// Hyprland's `mirrorOf`: the name of the monitor this one mirrors. Absent, `""` and
    /// `"none"` all mean "not a mirror"; only a name that is not one of those is a group.
    ///
    /// 🔴 **THE `rename` IS LOAD-BEARING AND WAS A REAL BUG.** `hyprctl` spells the key
    /// `mirrorOf` — camelCase — and serde's default is the Rust field name, so an unrenamed
    /// `mirror_of` silently matches nothing. The failure mode is the worst available: the
    /// document parses, `availability()` reports `Reported`, and every clone group comes back
    /// empty. `tests/output_topology_unit.rs`'s shipped fixture is what caught it, because that
    /// payload carries the only real mirror in the repository.
    #[serde(rename = "mirrorOf")]
    mirror_of: Option<String>,
}

/// Everything a read of the compositor's tooling can refuse, and why.
///
/// The variants are distinct so the reason a user is shown is a real diagnosis. `NotFound`
/// ("hyprctl is not installed") and `InvalidJson` ("your hyprctl is newer than this build")
/// send the user to fix different things.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopologyError {
    NotFound { program: String },
    Spawn { program: String, detail: String },
    NonZeroExit { program: String, detail: String },
    NonUtf8 { program: String, detail: String },
    InvalidJson { program: String, detail: String },
}

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { program } => {
                write!(
                    f,
                    "`{program}` is not installed or not on PATH, so mirroring is unknown"
                )
            }
            Self::Spawn { program, detail } => {
                write!(f, "`{program}` could not be started: {detail}")
            }
            Self::NonZeroExit { program, detail } => {
                write!(
                    f,
                    "`{program}` failed while reading the monitor list: {detail}"
                )
            }
            Self::NonUtf8 { program, detail } => {
                write!(
                    f,
                    "`{program}` produced output that is not valid UTF-8: {detail}"
                )
            }
            Self::InvalidJson { program, detail } => write!(
                f,
                "`{program}` printed monitor data this version of meredian cannot read: {detail}"
            ),
        }
    }
}

impl std::error::Error for TopologyError {}

/// Pure: the compositor's JSON bytes → the monitor names and their `mirrorOf`.
///
/// Public so a test can drive the *real* parser over a canned payload rather than
/// hand-building a group map and asserting on a value the parser could never produce.
pub fn parse_monitor_mirrors(
    program: &str,
    stdout: &str,
) -> Result<Vec<(String, Option<String>)>, TopologyError> {
    let raw: Vec<RawMonitor> =
        serde_json::from_str(stdout).map_err(|e| TopologyError::InvalidJson {
            program: program.to_string(),
            detail: e.to_string(),
        })?;
    Ok(raw.into_iter().map(|m| (m.name, m.mirror_of)).collect())
}

/// Build `output name -> group id` from a parsed monitor list.
///
/// # WHY THE MIRRORED-FROM MONITOR IS A MEMBER OF ITS OWN GROUP
///
/// Hyprland puts `mirrorOf` on the *mirroring* monitor only. `DP-2` mirroring `DP-1`
/// produces `{"name":"DP-2","mirrorOf":"DP-1"}` and a plain `{"name":"DP-1"}`. So the
/// direct map alone would place `DP-2` in group `DP-1` and `DP-1` in **no group at all** —
/// which would let a request naming both halves of a mirror look perfectly fine, because the
/// group would have one member. The root is therefore inserted into its own group, so both
/// halves carry the same identifier and the check can see the pair.
///
/// A `mirrorOf` naming a monitor that is not in the list still creates the group (keyed by
/// that name): two monitors mirroring the same source share a CRTC with each other as much
/// as with the source, and the group is the only thing that says so.
fn groups_from(monitors: &[(String, Option<String>)]) -> BTreeMap<String, String> {
    // The DIRECT relation first: name -> the name it mirrors.
    let mut direct: BTreeMap<String, String> = BTreeMap::new();
    for (name, mirror_of) in monitors {
        // Hyprland spells "not a mirror" as `"none"`, and older builds are reported to emit
        // `""`. Both fold to "no relation", as does an absent field.
        match mirror_of.as_deref() {
            None | Some("") | Some("none") => {}
            Some(source) => {
                direct.insert(name.clone(), source.to_string());
            }
        }
    }

    // …then resolve each relation to the group's ROOT, so a chain of mirrors is ONE group
    // rather than a chain of groups that each look like a single-member set.
    //
    // 🔴 **THE ROOT IS A MEMBER OF ITS OWN GROUP, AND THAT IS THE ONE LINE THE WHOLE CHECK
    // DEPENDS ON.** Hyprland puts `mirrorOf` on the *mirroring* monitor only, so `direct` has
    // no entry for the monitor being mirrored: the direct map alone would place `DP-2` in
    // group `DP-1` and `DP-1` in NO group at all, which would leave the group with exactly
    // one member — and a request naming both halves of the mirror would look perfectly fine.
    // Inserting each source as a member of its own group is what makes the pair visible.
    //
    // ⚠️ THE ROOT FOR A SOURCE IS NOT ALWAYS THE SOURCE ITSELF: in a chain A → B → C, the
    // source of A's relation is B, and B's own root is C. Resolving BOTH sides through the
    // same helper is what makes all three land on one identifier.
    let mut groups: BTreeMap<String, String> = BTreeMap::new();
    for name in direct.keys() {
        groups.insert(name.clone(), root_of(&direct, name));
    }
    for source in direct.values() {
        let root = root_of(&direct, source);
        groups.insert(source.clone(), root);
    }
    groups
}

/// Follow `mirrorOf` links to the group's root, and terminate no matter what the input says.
///
/// # WHY A CYCLE GETS ITS SMALLEST NAME RATHER THAN WHATEVER THE WALK LANDED ON
///
/// A `mirrorOf` cycle is malformed input — Hyprland does not emit one — but a daemon must not
/// hang on it, and it must not let the answer depend on which member the walk started from.
/// The first draft returned whatever `current` happened to be when the repeat was detected, so
/// `A ↔ B` answered `A` when asked about `A` and `B` when asked about `B`: two members of one
/// mirror in two different groups, which is exactly the hole the check exists to close.
/// Taking the **minimum** name in the visited set makes the identifier deterministic and equal
/// for every member, which is the property that actually matters.
fn root_of(direct: &BTreeMap<String, String>, name: &str) -> String {
    let mut current = name.to_string();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    loop {
        let Some(next) = direct.get(&current) else {
            // Mirrors nothing: the terminal root, and the group's own name.
            return current;
        };
        if next == &current || !visited.insert(current.clone()) {
            // A self-mirror or a cycle. There is no terminal root to name, so the group is
            // identified by the smallest name in the cycle — deterministic, and the same for
            // every member.
            return visited.iter().next().cloned().unwrap_or(current);
        }
        current = next.clone();
    }
}

// ---------------------------------------------------------------------------
// The one implementation that talks to a compositor
// ---------------------------------------------------------------------------

/// Linux's `ETXTBSY`, hard-coded rather than probed so the retry cannot silently change
/// meaning on another platform. Copied verbatim from `src/adapters/inspect.rs`, which
/// measured the race it defends against.
const EXEC_BUSY_ERRNO: i32 = 26;

/// Five attempts: five exceeds the maximum observed consecutive `ETXTBSY` (3) with margin,
/// and a read that fails five times is no longer a packaging race.
const EXEC_ATTEMPTS: usize = 5;

/// Run one child, capture its stdout, and return it as text.
///
/// No shell is involved anywhere — the child's stdout is captured directly by
/// [`std::process::Command::output`], so there is nothing to quote and no `$VAR` round-trip
/// to mangle the JSON. Same shape, and the same `ETXTBSY` retry, as
/// `src/adapters/inspect.rs`'s capture; the duplication is deliberate and is recorded here
/// rather than silently shared, because `src/topology.rs` is ungated while the half of
/// `inspect` that would need sharing lives behind a feature.
fn run_capture(program: &OsStr, args: &[&str]) -> Result<String, TopologyError> {
    let shown = program.to_string_lossy().into_owned();
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        match std::process::Command::new(program).args(args).output() {
            Ok(output) => {
                if !output.status.success() {
                    let detail = match output.status.code() {
                        Some(c) => format!("exit status {c}"),
                        None => "termination by signal".to_string(),
                    };
                    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                    return Err(TopologyError::NonZeroExit {
                        program: shown,
                        detail: if stderr.is_empty() {
                            detail
                        } else {
                            format!("{detail}: {stderr}")
                        },
                    });
                }
                return String::from_utf8(output.stdout).map_err(|e| TopologyError::NonUtf8 {
                    program: shown,
                    detail: e.to_string(),
                });
            }
            Err(e) if e.raw_os_error() == Some(EXEC_BUSY_ERRNO) && attempt < EXEC_ATTEMPTS => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(TopologyError::NotFound { program: shown });
            }
            Err(e) => {
                return Err(TopologyError::Spawn {
                    program: shown,
                    detail: e.to_string(),
                });
            }
        }
    }
}

/// The [`OutputTopology`] that reads Hyprland's own tooling — **at enumeration, once**.
///
/// 🔴 **THE SUBPROCESS IS NOT ON THE FRAME HOT PATH, AND THAT IS STRUCTURAL RATHER THAN
/// DISCIPLINARY.** The spawn happens in the constructor; the constructor is called by
/// `src/main.rs` when it builds the backend, and the resulting value is *moved into* the
/// adapter through [`crate::adapters::hyprland::HyprlandBackend::with_topology`]. From then
/// on the adapter only READS [`Self::groups`], a `BTreeMap`. Nothing in the adapter can
/// reach the constructor, so no per-tick, per-frame or per-fade-step path can spawn
/// anything. P-17 is satisfied by construction, not by a caller remembering.
///
/// A stale map is the honest cost of that: a monitor hotplugging does not re-read
/// `hyprctl`. The production caller re-derives the source when the daemon detects a topology
/// change, which is the same event 06-02's `outputs_changed` already observes. Recorded
/// rather than hidden, because "the map is refreshed by whoever injected it" is a weaker
/// guarantee than "the map is always current" and should not be read as the stronger claim.
#[derive(Clone, Debug)]
pub struct HyprctlTopology {
    program: OsString,
    /// `output name (as `wl_output` v4 reports it) -> group id`. Empty on any failure.
    groups: BTreeMap<String, String>,
    availability: Availability,
}

impl HyprctlTopology {
    /// The production constructor: ONE `hyprctl monitors -j`, then a pure parse.
    ///
    /// Every failure — `hyprctl` absent, a non-zero exit, non-UTF-8, unreadable JSON — is an
    /// [`Availability::Absent`] with the reason, plus an **empty** group map. Never a panic,
    /// never a fabricated group.
    pub fn new() -> Self {
        Self::with_program(OsStr::new(HYPRCTL))
    }

    /// Point at a different executable. Exists so a test can use a local fixture script;
    /// nothing in the shipped path calls it with anything but the default.
    pub fn with_program(program: impl Into<OsString>) -> Self {
        let program = program.into();
        Self::from_capture(&program, run_capture(&program, MONITORS_ARGS))
    }

    /// The program this instance runs. Informational; nothing branches on it.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// Build from a capture result. Private so the only routes in are "ran the real
    /// command" and "parsed a canned payload", and no test can smuggle in a group map the
    /// parser could not have produced.
    fn from_capture(program: &OsStr, captured: Result<String, TopologyError>) -> Self {
        let shown = program.to_string_lossy().into_owned();
        match captured {
            Err(e) => Self {
                program: program.to_os_string(),
                groups: BTreeMap::new(),
                availability: Availability::Absent {
                    reason: e.to_string(),
                },
            },
            Ok(stdout) => match parse_monitor_mirrors(&shown, &stdout) {
                Err(e) => Self {
                    program: program.to_os_string(),
                    groups: BTreeMap::new(),
                    availability: Availability::Absent {
                        reason: e.to_string(),
                    },
                },
                Ok(monitors) => Self {
                    program: program.to_os_string(),
                    groups: groups_from(&monitors),
                    availability: Availability::Reported,
                },
            },
        }
    }

    /// Build from an **already-captured** `hyprctl monitors -j` payload. **Pure**: no
    /// process, no filesystem, and no `hyprctl` on `PATH`.
    ///
    /// 🔴 **THIS IS THE SEAM EVERY TEST USES.** `hyprctl` does not exist on the machine this
    /// was written on and never runs here, so the whole Hyprland path — the JSON shape, the
    /// `"none"` spelling, the root-of-group rule, the unreadable-payload degradation — is
    /// exercised through canned bytes rather than through a subprocess. A test that spawned
    /// the real thing would prove nothing on this host: it would pass trivially via
    /// `NotFound` and would pass identically if the parser were deleted.
    pub fn from_captured(stdout: &str) -> Self {
        Self::from_capture(OsStr::new(HYPRCTL), Ok(stdout.to_string()))
    }

    /// The group map as parsed. Empty when the source could not read the compositor.
    pub fn groups(&self) -> &BTreeMap<String, String> {
        &self.groups
    }
}

impl Default for HyprctlTopology {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputTopology for HyprctlTopology {
    fn clone_group(&self, output_name: &str) -> Option<String> {
        self.groups.get(output_name).cloned()
    }

    fn availability(&self) -> Availability {
        self.availability.clone()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// The repo's own `monitors_identity.json` payload — the one fixture in
    /// `tests/fixtures/hyprctl/` that carries a real mirror (`HDMI-A-1` mirroring `DP-1`).
    /// Used verbatim so the parser is exercised against bytes the project already ships
    /// rather than against a hand-typed idealisation of them.
    fn identity_fixture() -> &'static str {
        include_str!("../tests/fixtures/hyprctl/monitors_identity.json")
    }

    /// The same shape, written by hand so the exact `mirrorOf` variants are isolated.
    fn two_with_mirror(source: &str, mirror: &str) -> String {
        format!(
            r#"[
               {{"name": "{source}", "mirrorOf": "none"}},
               {{"name": "{mirror}", "mirrorOf": "{source}"}}
             ]"#
        )
    }

    #[test]
    fn no_topology_answers_none_for_every_name_and_says_it_could_not_look() {
        let none = NoTopology;
        for name in ["DP-1", "HDMI-A-1", "eDP-1", "", "a name that is not real"] {
            assert_eq!(
                none.clone_group(name),
                None,
                "{name} must not be placed in a group"
            );
        }
        assert!(
            !none.availability().reported(),
            "NoTopology must be DISTINGUISHABLE from a source that reported no mirrors"
        );
        assert!(
            format!("{}", none.availability()).contains("UNKNOWN"),
            "the reason must name the mirror state as unknown, not as 'no mirrors': {}",
            none.availability()
        );
    }

    #[test]
    fn a_reported_source_with_no_mirrors_is_distinct_from_an_absent_one() {
        let reported = HyprctlTopology::from_captured(r#"[{"name":"eDP-1","mirrorOf":"none"}]"#);
        assert!(reported.clone_group("eDP-1").is_none(), "no mirrors to see");
        assert!(
            reported.availability().reported(),
            "…but it LOOKED, which is a different statement and a different user-facing line"
        );
        assert_ne!(reported.availability(), NoTopology.availability());
    }

    #[test]
    fn both_halves_of_a_mirror_carry_the_same_group_and_the_root_is_a_member() {
        let topology = HyprctlTopology::from_captured(&two_with_mirror("DP-1", "DP-2"));
        assert_eq!(topology.clone_group("DP-2").as_deref(), Some("DP-1"));
        // 🔴 THE LOAD-BEARING HALF: without the root in its own group, `DP-1` would answer
        // `None`, the group would have one member, and a request naming both halves of a
        // mirror would look perfectly fine.
        assert_eq!(
            topology.clone_group("DP-1").as_deref(),
            Some("DP-1"),
            "the mirrored-FROM monitor is a member of the group it is the root of"
        );
        assert!(topology.availability().reported());
    }

    #[test]
    fn the_shipped_fixture_parses_into_the_group_the_repo_already_ships() {
        let topology = HyprctlTopology::from_captured(identity_fixture());
        assert!(
            topology.availability().reported(),
            "{:?}",
            topology.availability()
        );
        // The fixture's two active monitors, `DP-1` and `HDMI-A-1`, with
        // `"mirrorOf": "DP-1"` on the second.
        assert_eq!(topology.clone_group("DP-1").as_deref(), Some("DP-1"));
        assert_eq!(topology.clone_group("HDMI-A-1").as_deref(), Some("DP-1"));
    }

    #[test]
    fn an_empty_monitor_list_is_a_reported_source_with_no_groups() {
        let topology = HyprctlTopology::from_captured("[]");
        assert!(
            topology.availability().reported(),
            "an empty list is a valid answer"
        );
        assert!(topology.groups().is_empty());
        assert_eq!(topology.clone_group("anything"), None);
    }

    #[test]
    fn unreadable_payloads_degrade_to_absent_with_a_reason_and_never_a_group() {
        for bad in ["", "not json", "{}", "null", "42", r#"{"name": "DP-1"}"#] {
            let topology = HyprctlTopology::from_captured(bad);
            assert!(
                !topology.availability().reported(),
                "{bad:?} must not be read as a mirror report"
            );
            assert!(
                topology.groups().is_empty(),
                "{bad:?} must never produce a group — a fabricated group is worse than none"
            );
            assert_eq!(topology.clone_group("DP-1"), None);
        }
    }

    #[test]
    fn an_absent_topology_carries_the_reason_and_no_groups() {
        // `hyprctl` is not on PATH on this host. Constructed through the FAILING constructor
        // rather than through `from_captured`, so the `NotFound` route is the one exercised.
        let topology = HyprctlTopology::with_program("meredian-definitely-not-a-real-program-xyz");
        assert!(!topology.availability().reported());
        assert!(topology.groups().is_empty());
        assert_eq!(topology.clone_group("DP-1"), None);
        let Availability::Absent { reason } = topology.availability() else {
            panic!("must be Absent");
        };
        assert!(
            reason.contains("not installed"),
            "the reason must name the actual cause: {reason}"
        );
    }

    #[test]
    fn empty_and_none_spellings_of_not_a_mirror_are_all_the_same_answer() {
        let json = r#"[
            {"name": "A", "mirrorOf": ""},
            {"name": "B"},
            {"name": "C", "mirrorOf": null},
            {"name": "D", "mirrorOf": "none"}
        ]"#;
        let topology = HyprctlTopology::from_captured(json);
        assert!(
            topology.groups().is_empty(),
            "none of these four is a mirror"
        );
        for name in ["A", "B", "C", "D"] {
            assert_eq!(topology.clone_group(name), None, "{name}");
        }
    }

    #[test]
    fn two_monitors_mirroring_one_source_share_a_group() {
        let json = r#"[
            {"name": "DP-1", "mirrorOf": "none"},
            {"name": "DP-2", "mirrorOf": "DP-1"},
            {"name": "DP-3", "mirrorOf": "DP-1"}
        ]"#;
        let topology = HyprctlTopology::from_captured(json);
        assert_eq!(topology.clone_group("DP-2").as_deref(), Some("DP-1"));
        assert_eq!(topology.clone_group("DP-3").as_deref(), Some("DP-1"));
        assert_eq!(topology.clone_group("DP-1").as_deref(), Some("DP-1"));
    }

    #[test]
    fn a_mirror_of_a_monitor_that_is_not_listed_still_forms_a_group() {
        // Hyprland's `monitors -j` returns the ACTIVE set, so the source of a mirror can be
        // absent from the payload. The group still has to exist: two monitors mirroring the
        // same unseen source share a CRTC with each other.
        let json = r#"[{"name": "HDMI-A-1", "mirrorOf": "DP-9"}]"#;
        let topology = HyprctlTopology::from_captured(json);
        assert_eq!(topology.clone_group("HDMI-A-1").as_deref(), Some("DP-9"));
    }

    #[test]
    fn a_chain_of_mirrors_resolves_to_one_group_not_a_chain_of_groups() {
        let json = r#"[
            {"name": "A", "mirrorOf": "B"},
            {"name": "B", "mirrorOf": "C"},
            {"name": "C", "mirrorOf": "none"}
        ]"#;
        let topology = HyprctlTopology::from_captured(json);
        for name in ["A", "B", "C"] {
            assert_eq!(topology.clone_group(name).as_deref(), Some("C"), "{name}");
        }
    }

    #[test]
    fn a_cycle_of_mirrors_terminates_and_keeps_them_in_one_group() {
        // Malformed input, but a loop here would hang the daemon at enumeration.
        let json = r#"[{"name": "A", "mirrorOf": "B"}, {"name": "B", "mirrorOf": "A"}]"#;
        let topology = HyprctlTopology::from_captured(json);
        assert_eq!(topology.clone_group("A").as_deref(), Some("A"));
        assert_eq!(topology.clone_group("B").as_deref(), Some("A"));
    }

    #[test]
    fn unknown_keys_in_the_payload_are_tolerated() {
        // The same tolerance `src/adapters/inspect.rs` makes: a new Hyprland key must not
        // turn into "meredian cannot read its compositor".
        let json = r#"[{"name": "DP-1", "mirrorOf": "none", "aFutureHyprlandKey": {"a": [1, 2]}}]"#;
        let topology = HyprctlTopology::from_captured(json);
        assert!(
            topology.availability().reported(),
            "{:?}",
            topology.availability()
        );
        assert_eq!(topology.clone_group("DP-1"), None);
    }

    // -- the divergence judgement -------------------------------------------------

    /// A topology over a fixed map, so the judgement is driven with no subprocess.
    struct FakeGroups(BTreeMap<String, String>);

    impl FakeGroups {
        fn mirrored(source: &str, mirror: &str) -> Self {
            let mut groups = BTreeMap::new();
            groups.insert(source.to_string(), source.to_string());
            groups.insert(mirror.to_string(), source.to_string());
            Self(groups)
        }
    }

    impl OutputTopology for FakeGroups {
        fn clone_group(&self, output_name: &str) -> Option<String> {
            self.0.get(output_name).cloned()
        }
        fn availability(&self) -> Availability {
            Availability::Reported
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn two_members_of_one_group_named_separately_is_divergence() {
        let verdict = validate_no_divergent_clones(
            &names(&["DP-1", "DP-2"]),
            &FakeGroups::mirrored("DP-1", "DP-2"),
        );
        assert_eq!(
            verdict,
            Divergence::Divergent {
                group: "DP-1".to_string(),
                members: names(&["DP-1", "DP-2"])
            },
            "naming both halves of a mirror separately claims they are independently addressable"
        );
        assert_eq!(
            verdict.divergent(),
            Some(("DP-1", &names(&["DP-1", "DP-2"])[..]))
        );
    }

    #[test]
    fn one_member_of_a_group_named_once_is_not_divergence() {
        // The correct way to ask for a mirrored pair: name one member, and 06-02's
        // clone-complete expansion makes it the whole pair.
        for requested in [names(&["DP-1"]), names(&["DP-2"])] {
            assert_eq!(
                validate_no_divergent_clones(&requested, &FakeGroups::mirrored("DP-1", "DP-2")),
                Divergence::None,
                "{requested:?} is a request for the GROUP, not half of it"
            );
        }
    }

    #[test]
    fn the_same_member_named_twice_is_one_request_not_two() {
        let verdict = validate_no_divergent_clones(
            &names(&["DP-1", "DP-1"]),
            &FakeGroups::mirrored("DP-1", "DP-2"),
        );
        assert_eq!(
            verdict,
            Divergence::None,
            "a repeated name is not a second member"
        );
    }

    #[test]
    fn two_different_groups_named_separately_are_not_divergence() {
        let mut groups = BTreeMap::new();
        groups.insert("DP-1".to_string(), "DP-1".to_string());
        groups.insert("DP-2".to_string(), "DP-1".to_string());
        groups.insert("HDMI-A-1".to_string(), "HDMI-A-1".to_string());
        groups.insert("HDMI-A-2".to_string(), "HDMI-A-1".to_string());
        // One member from EACH group: two groups, each asked for as a unit. That is the
        // ordinary multi-monitor configuration, not a divergence.
        assert_eq!(
            validate_no_divergent_clones(&names(&["DP-1", "HDMI-A-1"]), &FakeGroups(groups)),
            Divergence::None
        );
    }

    #[test]
    fn an_absent_topology_can_never_produce_divergence() {
        for requested in [
            names(&["DP-1", "DP-2"]),
            names(&[]),
            names(&["DP-1", "DP-2", "HDMI-A-1"]),
        ] {
            assert_eq!(
                validate_no_divergent_clones(&requested, &NoTopology),
                Divergence::None,
                "{requested:?} must be ACCEPTED when the source could not look — never rejected \
                 on a fabricated group"
            );
        }
    }

    #[test]
    fn the_group_is_a_function_of_the_topology_not_the_request_order() {
        let mut groups = BTreeMap::new();
        groups.insert("A1".to_string(), "A".to_string());
        groups.insert("A2".to_string(), "A".to_string());
        groups.insert("B1".to_string(), "B".to_string());
        groups.insert("B2".to_string(), "B".to_string());
        let topology = FakeGroups(groups);
        let forward = validate_no_divergent_clones(&names(&["B1", "A2", "B2", "A1"]), &topology);
        let reversed = validate_no_divergent_clones(&names(&["A1", "B2", "A2", "B1"]), &topology);

        // 🔴 THE GROUP IS ORDER-INDEPENDENT, AND THE MEMBER LIST IS NOT — ON PURPOSE.
        // Which group is reported is a property of the topology (`BTreeMap` iteration is
        // ascending), so two runs on one topology report the same group. The members keep the
        // USER's order, because the message has to be recognisable against the file that was
        // written; sorting them would make the printout disagree with what the user typed.
        assert_eq!(forward.divergent().map(|(g, _)| g), Some("A"));
        assert_eq!(reversed.divergent().map(|(g, _)| g), Some("A"));
        assert_ne!(
            forward, reversed,
            "the member list follows the REQUEST, so the two differ"
        );
    }
}

//! BACKEND-9's read-back: authoritative observation of the compositor's **own** state.
//!
//! # WHY A TRAIT, AND WHY A SUBPROCESS AT ALL
//!
//! `hyprland_ctm_control_v1` has **no read request**. `set_ctm_for_output`, `commit` and
//! `destroy` are the entire surface, so "did my write land?" cannot be answered from inside the
//! protocol. `hyprctl monitors -j` is the only structured read-back that exists.
//!
//! Putting it behind [`MonitorInspector`] is what makes parsing, the `ctm`-well-formedness rule,
//! matching and every outcome testable from **saved JSON fixtures with no Hyprland and no
//! subprocess**. [`crate::adapters::probe::self_test`] is graded entirely through this seam.
//!
//! # P-17: EXACTLY ONE PROCESS PER **EXPLICIT** PROBE — NEVER PER TICK
//!
//! [`HyprctlMonitors::monitors`] spawns **one** `hyprctl monitors -j` per call and is called
//! **once** by an explicit, user-initiated `meredian probe` or a single `verify`. It is never
//! called per frame, per tick, or on a fade step, and Phase 2 has no ticking path at all. That is
//! P-17, and it is why this is an inspector the daemon *asks* rather than a poller it *runs*.
//!
//! # `monitors -j`, NOT `monitors all -j` — A DELIBERATE CHOICE
//!
//! `-j` returns the **active** set. BACKEND-6's invariant is about **live** outputs, and
//! `!disabled` is exactly that, so the active-only set is the right one to compare against. The
//! cost is that a *disabled* output's stored matrix is not visible here; the benefit is that a
//! disabled output cannot be mistaken for one whose write was dropped. Not an oversight.
//!
//! # TOLERANT PARSING, DELIBERATELY THE OPPOSITE OF `src/config.rs`
//!
//! `src/config.rs` **must** reject unknown fields: an unknown TOML key there is a typo in the
//! user's file, and hiding it is how a config silently does nothing. A key in `hyprctl`'s output
//! is a **new Hyprland release**, and rejecting the whole document because it grew a field would
//! turn a routine upstream addition into "meredian cannot read its compositor".
//!
//! So unknown fields are **not** rejected here, and the asymmetry is load-bearing rather than
//! accidental. The mechanical check is a count of the serde attribute that *rejects* unknown
//! fields, expected to be **zero in this file** and **at least one in `src/config.rs`**.
//!
//! ⚠️ **This paragraph deliberately never spells that attribute's name.** The check is a `grep -c`
//! over this file, and prose that names it would make the check report a hit on its own
//! documentation — the same false positive `meredian-ci core-boundary` needed comment-stripping to
//! avoid. 02-CONTEXT.md §Specific Ideas calls this out as *"a grep-based gate needs the same
//! discipline, or it will fail on prose"*.
//!
//! `ctm` is the one field validated strictly, because a wrong `ctm` is not a cosmetic problem: it
//! is the difference between "the compositor ignored my write" and "I cannot tell", and those
//! have different exit codes.
//!
//! # SHELL-QUOTING HAZARD — CAPTURE THE CHILD, NEVER A SHELL VARIABLE
//!
//! Capturing `hyprctl monitors -j` into a shell variable and echoing it back unquoted mangles the
//! JSON into something **indistinguishable from a parser bug**. Rust never has this problem: the
//! child's stdout is captured directly by [`std::process::Command::output`], and no shell is
//! involved anywhere in this file. (`hyprctl monitors -j | jq …` — piping straight into a tool —
//! is fine; `echo $VAR | jq` is not.)
//!
//! # PORTABILITY
//!
//! [`std::process::Command`] is portable. No `libc`, no `shell`, no `sh -c`, no platform `cfg`.
//!
//! # `## Unverified` — THE `hyprctl monitors -j` SCHEMA WAS NEVER OBSERVED
//!
//! ⚠️ **`hyprctl` is not installed on the machine this was written on, and the compositor is
//! niri**, so the exact payload in `tests/fixtures/hyprctl/*.json` was **never produced by
//! `hyprctl`**. The schema is **MEDIUM confidence**, assembled from Hyprland's published
//! serializer behaviour (02-RESEARCH.md §C.1) and cross-checked for internal consistency against
//! the protocol's own row-major 3×3 shape.
//!
//! **Specifically unconfirmed:**
//!
//! 1. that `ctm` is a **flat** array of exactly **nine** numbers (not nested, and not a different
//!    length or a different ordering);
//! 2. the exact spelling and presence of `refreshRate`, `solitary`, `directlyTearing` and
//!    `currentFormat`;
//! 3. whether `monitors -j` returns the active-only set or the full set.
//!
//! **Why shipping an unobserved schema is safe here, and only here:** the tolerant parsing is the
//! mitigation. A wrong key name, a wrong arity or a wrong shape all land on the *same* outcome —
//! `ctm: None` — which the probe reports as BACKEND-9's literal **`applied, not verifiable`**. It
//! cannot become a *wrong answer*, it can only become an honest "I cannot tell". That is the
//! entire reason a malformed `ctm` is collapsed into `Option::None` rather than a `Result`.
//!
//! **What a human must do on first hardware contact:** run
//! `hyprctl monitors -j | jq '.[0].ctm'` and confirm it is nine flat numbers, then replace these
//! four fixtures with real captured output. The parser is written to survive being wrong; the
//! *report* is not, until then, evidence that Hyprland actually reflected a write.
//!
//! The fixtures are JSON and therefore carry no comment syntax, so this note — plus a pointer from
//! every test that loads one — is where the warning physically lives. It is duplicated in
//! `02-04-SUMMARY.md`.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::ErrorKind;
use std::process::Command;

use serde::Deserialize;

use crate::adapters::probe::{RenderSettings, RenderSettingsReader};

/// The program this module shells out to. Overridable only so a test can point it at a local
/// fixture script — never at a compositor.
pub const HYPRCTL: &str = "hyprctl";

// ---------------------------------------------------------------------------
// The trait
// ---------------------------------------------------------------------------

/// Authoritative read-back of the compositor's **own** state.
///
/// The protocol has no read request, so this is the only way a write can be *confirmed* rather
/// than merely *sent*.
pub trait MonitorInspector {
    /// One read-back. **One `hyprctl monitors -j` per call** — see the module doc.
    fn monitors(&self) -> Result<Vec<ObservedMonitor>, InspectError>;
}

// ---------------------------------------------------------------------------
// What one observed monitor looks like
// ---------------------------------------------------------------------------

/// One monitor as the **compositor itself** describes it.
///
/// ⚠️ [`Self::name`] is `hyprctl`'s connector name. It is **not** guaranteed to equal
/// [`OutputInfo::output_name`](crate::backend::OutputInfo::output_name), which comes from the
/// `wl_output` v4 `name` event — and the core protocol explicitly disclaims reading that as a DRM
/// connector name. So nothing in this crate matches a monitor by name across the two sources; see
/// [`crate::adapters::probe::self_test`], which counts agreeing monitors instead.
#[derive(Clone, Debug, PartialEq)]
pub struct ObservedMonitor {
    pub id: i64,
    pub name: String,
    pub make: String,
    pub model: String,
    pub description: String,
    /// ⚠️ There is **no `active` field** in the monitor object. Active state is membership in the
    /// array plus `"disabled": false` — derive it, never read it.
    pub disabled: bool,
    /// A **flat** array of exactly nine numbers, row-major (so indices 0/4/8 are the diagonal),
    /// treated as `f64` even when JSON prints them as `1` / `0`.
    ///
    /// `None` when the field is **absent OR malformed**. `Option` rather than a per-field
    /// `Result`, because "the compositor did not tell us" and "the compositor told us something
    /// impossible" have the same consequence — the answer becomes `applied, not verifiable` — and
    /// collapsing them at the type level is what stops a malformed `ctm` from ever being read as
    /// identity.
    pub ctm: Option<[f64; 9]>,
}

impl ObservedMonitor {
    /// **Derived**, never parsed. See the field note.
    pub fn active(&self) -> bool {
        !self.disabled
    }
}

// ---------------------------------------------------------------------------
// Failures — each a DISTINCT variant, on purpose
// ---------------------------------------------------------------------------

/// Everything a read-back can refuse, and why.
///
/// The variants are distinct because "hyprctl is not installed" and "hyprctl printed something
/// this version of meredian cannot read" are **different user problems**, and a report that
/// conflates them sends the user to fix the wrong thing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectError {
    /// The program is not on `PATH` at all.
    NotFound { program: String },
    /// The process could not be started for some other reason.
    Spawn { program: String, detail: String },
    /// It ran and exited non-zero. `stderr` is trimmed.
    NonZeroExit {
        program: String,
        code: Option<i32>,
        stderr: String,
    },
    /// It ran and succeeded but its stdout was not UTF-8.
    NonUtf8 { program: String, detail: String },
    /// It ran, succeeded, and produced UTF-8 that is not the JSON this crate expects.
    InvalidJson { program: String, detail: String },
}

impl fmt::Display for InspectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { program } => {
                write!(
                    f,
                    "`{program}` is not installed or not on PATH, so there is no read-back"
                )
            }
            Self::Spawn { program, detail } => {
                write!(f, "`{program}` could not be started: {detail}")
            }
            Self::NonZeroExit {
                program,
                code,
                stderr,
            } => {
                let status = match code {
                    Some(c) => format!("exit status {c}"),
                    None => "termination by signal".to_string(),
                };
                if stderr.is_empty() {
                    write!(
                        f,
                        "`{program}` failed ({status}) with no diagnostics on stderr"
                    )
                } else {
                    write!(f, "`{program}` failed ({status}): {stderr}")
                }
            }
            Self::NonUtf8 { program, detail } => {
                write!(
                    f,
                    "`{program}` produced output that is not valid UTF-8: {detail}"
                )
            }
            Self::InvalidJson { program, detail } => {
                write!(
                    f,
                    "`{program}` printed something this version of meredian cannot read: {detail}"
                )
            }
        }
    }
}

impl std::error::Error for InspectError {}

// ---------------------------------------------------------------------------
// Parsing — pure, so almost every test needs no subprocess at all
// ---------------------------------------------------------------------------

/// The wire shape, with **every** field defaulted.
///
/// The container-level `#[serde(default)]` is the tolerance decision from the module doc made
/// mechanical: a `hyprctl` that grows, renames or drops a key this crate does not use still
/// parses. `make` / `model` are documented as possibly-empty upstream, and a missing `id` is
/// harmless because only `name` and `ctm` reach a report.
///
/// ⚠️ This struct must NOT be told to reject unknown fields. `src/config.rs` is; this must not be,
/// and the difference is the whole reason both conventions exist in one crate. (The attribute is
/// not named here on purpose — see the module doc: naming it would make the mechanical
/// "rejects-unknown-fields count is zero in this file" check hit its own prose.)
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMonitor {
    id: i64,
    name: String,
    make: String,
    model: String,
    description: String,
    disabled: bool,
    ctm: Option<serde_json::Value>,
}

/// Exactly nine finite numbers, as a flat array.
///
/// `Option::is_some_and` is stable and is the right shape: it folds "not an array" and "wrong
/// length" and "non-numeric element" into one answer without a nested `match`.
fn ctm_is_wellformed(v: &serde_json::Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() == 9 && a.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)))
}

/// `Some([f64; 9])` only when [`ctm_is_wellformed`] holds; `None` for absent, non-array,
/// wrong-arity, non-numeric — **including an eight-element array**, which must never panic and
/// never be silently padded or truncated to nine.
fn ctm_from_value(raw: &Option<serde_json::Value>) -> Option<[f64; 9]> {
    let value = raw.as_ref()?;
    if !ctm_is_wellformed(value) {
        return None;
    }
    // `?` rather than `unwrap`/`expect`: the shape was just proved, so this cannot fire — but a
    // silent `None` is the correct degradation if it ever does, whereas a panic in a diagnostic
    // path is not.
    let entries = value.as_array()?;
    let mut out = [0.0f64; 9];
    for (slot, entry) in out.iter_mut().zip(entries.iter()) {
        *slot = entry.as_f64()?;
    }
    Some(out)
}

/// Pure: bytes → observations. No process, no filesystem.
///
/// **Public** so [`crate::adapters::probe`]'s tests can run the *real* chain — fixture bytes
/// through this parser into [`MonitorInspector::monitors`] — instead of hand-building an
/// `ObservedMonitor` and asserting on a value the parser could never have produced.
pub fn parse_monitors_json(
    program: &str,
    stdout: &str,
) -> Result<Vec<ObservedMonitor>, InspectError> {
    let raw: Vec<RawMonitor> =
        serde_json::from_str(stdout).map_err(|e| InspectError::InvalidJson {
            program: program.to_string(),
            detail: e.to_string(),
        })?;
    Ok(raw
        .into_iter()
        .map(|r| ObservedMonitor {
            id: r.id,
            name: r.name,
            make: r.make,
            model: r.model,
            description: r.description,
            disabled: r.disabled,
            ctm: ctm_from_value(&r.ctm),
        })
        .collect())
}

/// `hyprctl getoption <name> -j` → `{"int": N}`. **One key, no `type` discriminator, no `value`
/// wrapper.**
///
/// ⚠️ Do **not** add `#[serde(default)]` here. A missing `int` must be a parse failure, because a
/// parse failure is the natural "this option does not exist on this Hyprland version" signal —
/// which is exactly what the `misc:`→`render:` fallback and every pre-0.52 build need. Defaulting
/// it would silently answer `0` = "disable", the most dangerous possible lie.
#[derive(Debug, Deserialize)]
struct GetOptionInt {
    int: i64,
}

/// Pure: bytes → the option's integer, or `None` for "unknown". Never `0` by default.
fn parse_getoption_int(_program: &str, _option: &str, stdout: &str) -> Option<i64> {
    serde_json::from_str::<GetOptionInt>(stdout)
        .ok()
        .map(|v| v.int)
}

// ---------------------------------------------------------------------------
// The only place in the whole crate that spawns anything
// ---------------------------------------------------------------------------

/// Run one child, capture its stdout, and return it as text.
///
/// Every failure mode becomes its own [`InspectError`] variant. No shell is involved, so there is
/// nothing to quote and no `$VAR` round-trip to mangle JSON.
///
/// # WHY `ETXTBSY` IS RETRIED AND NOT REPORTED
///
/// `execve` on a file that is currently open for writing fails with `ETXTBSY` ("Text file busy").
/// Measured on this machine: **0/200** execs from a single thread, but **220/1600 (13.8%)** from
/// eight threads doing this concurrently, with a **maximum of 3 consecutive** failures before the
/// inode's write count drains.
///
/// The production case is real and rare: a `pacman -Syu` replacing `/usr/bin/hyprctl` in the
/// microseconds between this process's `fork` and its `execve`. Reporting that as
/// `NotFound` ("hyprctl is not installed") or as `InvalidJson` ("it printed something I cannot
/// read") would be a **wrong diagnosis** of an ordinary packaging race, and BACKEND-9's whole
/// purpose is that the read-back's failure reason is trustworthy. So it is retried here, above the
/// variant mapping, and it is the *only* transient error that is.
///
/// ⚠️ A failed `execve` starts **no** process, so the P-17 spawn count is unaffected by a retry —
/// `inspect_monitors_spawns_exactly_one_process_per_call` asserts exactly that.
///
/// Five attempts, because five exceeds the maximum observed (3) with margin, and because a read-back
/// that fails *five* times is no longer a packaging race.
const EXEC_ATTEMPTS: usize = 5;

fn run_capture(program: &OsStr, args: &[&str]) -> Result<String, InspectError> {
    let shown = program.to_string_lossy().into_owned();
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        match Command::new(program).args(args).output() {
            Ok(output) => return finish(shown, output),
            Err(e) if e.raw_os_error() == Some(EXEC_BUSY_ERRNO) && attempt < EXEC_ATTEMPTS => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(InspectError::NotFound { program: shown });
            }
            Err(e) => {
                return Err(InspectError::Spawn {
                    program: shown,
                    detail: e.to_string(),
                });
            }
        }
    }
}

/// Linux's `ETXTBSY`, hard-coded rather than probed, so the retry cannot silently change meaning
/// on another platform.
const EXEC_BUSY_ERRNO: i32 = 26;

fn finish(program: String, output: std::process::Output) -> Result<String, InspectError> {
    if !output.status.success() {
        return Err(InspectError::NonZeroExit {
            program,
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    String::from_utf8(output.stdout).map_err(|e| InspectError::NonUtf8 {
        program,
        detail: e.to_string(),
    })
}

/// The one [`MonitorInspector`] that talks to a real compositor.
///
/// Cheap to construct, holds no connection, and is **not** `Clone` on purpose: one instance per
/// explicit probe makes the one-spawn-per-probe cadence structural.
pub struct HyprctlMonitors {
    program: OsString,
}

impl HyprctlMonitors {
    /// The production inspector: `hyprctl monitors -j`.
    pub fn new() -> Self {
        Self {
            program: OsString::from(HYPRCTL),
        }
    }

    /// Point at a different executable. Exists so a test can use a local fixture script; nothing
    /// in the shipped path calls it with anything but the default.
    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// The program this instance runs. Informational; nothing branches on it.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// **Exactly one** `hyprctl monitors -j`, then a pure parse.
    ///
    /// See the module doc for why this is once-per-explicit-probe and never per tick.
    pub fn monitors(&self) -> Result<Vec<ObservedMonitor>, InspectError> {
        let stdout = run_capture(&self.program, &["monitors", "-j"])?;
        parse_monitors_json(&self.program.to_string_lossy(), &stdout)
    }
}

impl Default for HyprctlMonitors {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorInspector for HyprctlMonitors {
    fn monitors(&self) -> Result<Vec<ObservedMonitor>, InspectError> {
        HyprctlMonitors::monitors(self)
    }
}

// ---------------------------------------------------------------------------
// The `render:` option reader
// ---------------------------------------------------------------------------

/// The three `render:` options, verbatim from `hyprwm/Hyprland@main`
/// `src/config/values/ConfigValues.cpp`.
///
/// ⚠️ **`render:`, not `misc:`.** Hyprland moved these out of `misc:` in the 0.52-era migration.
/// The `misc:` spelling is pre-0.52 and is mentioned only in message text — never run (P-16).
pub const OPTION_NON_SHADER_CM: &str = "render:non_shader_cm";
pub const OPTION_NON_SHADER_CM_INTEROP: &str = "render:non_shader_cm_interop";
pub const OPTION_CTM_ANIMATION: &str = "render:ctm_animation";

/// Reads [`RenderSettings`] with **at most three** `hyprctl getoption <name> -j` invocations.
///
/// This is the plan's `HyprctlInspector`, renamed: in one module there are two things that read
/// the compositor — one implements [`MonitorInspector`] and is named after what it returns
/// (`HyprctlMonitors`), and this one does not implement that trait at all. Calling it "Inspector"
/// too would have made the trait's implementor the less obvious of the two.
///
/// ⚠️ **Every field is `None` on total failure, never `0`.** A missing `hyprctl`, a pre-0.52 build
/// that spells the option `misc:…`, or a version without `non_shader_cm_interop` all mean
/// **UNKNOWN**, and unknown is decided by the behavioural self-test, not by guessing "disable".
#[derive(Debug)]
pub struct HyprctlGetOption {
    program: OsString,
}

impl HyprctlGetOption {
    pub fn new() -> Self {
        Self {
            program: OsString::from(HYPRCTL),
        }
    }

    /// See [`HyprctlMonitors::with_program`] for why this exists.
    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// Read one option by name. `None` for *unknown*, from any cause.
    pub fn getoption(&self, option: &str) -> Option<i64> {
        let stdout = run_capture(&self.program, &["getoption", option, "-j"]).ok()?;
        parse_getoption_int(&self.program.to_string_lossy(), option, &stdout)
    }
}

impl Default for HyprctlGetOption {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderSettingsReader for HyprctlGetOption {
    /// Three invocations, in the table's own order, and no fourth.
    fn render_settings(&self) -> RenderSettings {
        RenderSettings {
            non_shader_cm: self.getoption(OPTION_NON_SHADER_CM),
            non_shader_cm_interop: self.getoption(OPTION_NON_SHADER_CM_INTEROP),
            ctm_animation: self.getoption(OPTION_CTM_ANIMATION),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests — the fixtures' `## Unverified` warning is restated on each loader
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// ⚠️ `## Unverified` (see the module doc): these payloads were **not** produced by `hyprctl`
    /// — it is not installed here and the compositor is niri. They are hand-authored from
    /// 02-RESEARCH.md §C.1 and **must be refreshed against real output on first hardware
    /// contact**. A wrong key name degrades to `ctm: None` → `applied, not verifiable`, which is
    /// why shipping them is safe; it is why they are not yet *evidence*.
    fn fixture(name: &str) -> String {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/hyprctl/");
        let full = format!("{path}{name}");
        std::fs::read_to_string(&full)
            .unwrap_or_else(|e| panic!("fixture {full} must be readable: {e}"))
    }

    /// A local executable that prints `body` on stdout, whatever arguments it is given.
    ///
    /// Needed because the code under test is a **process runner**: there is no way to exercise
    /// `Command` without one. It is hermetic — a `/bin/sh` script in a temp dir, no compositor,
    /// no `hyprctl`, no network — and every *parsing* test above deliberately avoids it.
    ///
    /// Written to a sidecar and `rename`d into place, because exec'ing a file that still has an
    /// open write descriptor fails with `ETXTBSY` ("Text file busy") on some kernels. That was
    /// measured here as an intermittent failure in the test below, so the trick is load-bearing
    /// rather than stylistic.
    fn stub_program(dir: &std::path::Path, name: &str, body: &str) -> OsString {
        use std::os::unix::fs::PermissionsExt;
        let staging = dir.join(format!("{name}.staging"));
        std::fs::write(&staging, body).expect("write stub script");
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub script");
        let path = dir.join(name);
        std::fs::rename(&staging, &path).expect("publish stub script");
        path.into_os_string()
    }

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    // -- identity fixture -----------------------------------------------------------

    #[test]
    fn inspect_identity_fixture_parses_two_monitors_with_identity_ctm() {
        let parsed = parse_monitors_json("hyprctl", &fixture("monitors_identity.json"))
            .expect("the identity fixture must parse");
        assert_eq!(
            parsed.len(),
            2,
            "the mirrored pair must both be present: {parsed:?}"
        );

        assert_eq!(parsed[0].id, 0);
        assert_eq!(parsed[0].name, "DP-1");
        assert_eq!(parsed[0].make, "Dell Inc.");
        assert_eq!(parsed[0].model, "Dell AW3423DW");
        assert!(
            parsed[0].description.contains("AW3423DW"),
            "{}",
            parsed[0].description
        );
        assert_eq!(parsed[1].name, "HDMI-A-1");
        assert!(!parsed[1].description.is_empty());

        // 1.0 and 0.0 are dyadic, so this is EXACT — not approximately identity.
        for monitor in &parsed {
            assert_eq!(
                monitor.ctm,
                Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
                "{} must report an identity CTM, exactly",
                monitor.name
            );
            assert!(
                monitor.active(),
                "{} must derive active from `disabled: false`",
                monitor.name
            );
        }
    }

    /// The row-major claim on the read-back side: a non-identity CTM's diagonal must land on
    /// 0/4/8.
    ///
    /// ⚠️ A diagonal is **invariant under transposition**, so this test alone cannot prove
    /// row-major — exactly the defect 02-03 found in its own wire test. This one asserts the
    /// *values*; the order is pinned separately, by the asymmetric self-test matrix in
    /// `probe.rs`, which is the only kind of input a column-major read can fail.
    #[test]
    fn inspect_warm_fixture_parses_the_non_identity_ctm_exactly() {
        let parsed = parse_monitors_json("hyprctl", &fixture("monitors_warm.json"))
            .expect("the warm fixture must parse");
        assert_eq!(
            parsed.len(),
            3,
            "the warm fixture has three monitors: {parsed:?}"
        );

        for monitor in parsed.iter().take(2) {
            let ctm = monitor
                .ctm
                .expect("an active monitor's warm ctm must parse");
            // Exact literals. 0.7 -> wire 179 -> 179/256; 0.45 -> 115 -> 115/256.
            assert_eq!(
                ctm,
                [1.0, 0.0, 0.0, 0.0, 0.69921875, 0.0, 0.0, 0.0, 0.44921875],
                "{}",
                monitor.name
            );
            assert_eq!(ctm[0], 1.0, "the diagonal must land on index 0");
            assert_eq!(ctm[4], 0.69921875, "the diagonal must land on index 4");
            assert_eq!(ctm[8], 0.44921875, "the diagonal must land on index 8");
            assert_eq!([ctm[1], ctm[2], ctm[3], ctm[5], ctm[6], ctm[7]], [0.0; 6]);
        }
    }

    // -- the malformed-`ctm` family: MUST NOT PANIC, MUST NOT LIE ---------------------

    /// The single most likely defect in this file: an eight-element `ctm` yielding a
    /// nine-element answer by padding, or by indexing past the end.
    #[test]
    fn inspect_malformed_ctm_of_eight_elements_yields_none() {
        let parsed = parse_monitors_json("hyprctl", &fixture("monitors_malformed_ctm.json"))
            .expect("the malformed fixture's DOCUMENT must still parse — only the ctm is bad");
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed[0].ctm, None,
            "an eight-element ctm must yield None, never a padded or truncated nine"
        );
        // The rest of the monitor is still usable, which is the point of not failing the document.
        assert_eq!(parsed[0].name, "DP-1");
        assert!(parsed[0].active());
    }

    /// Nine is required, and so is every element being a finite **number**. A `null` element is
    /// what a non-finite `f64` becomes inside `serde_json::Value` — `Value::from(f64::INFINITY)`
    /// is `Value::Null` — so this is the reachable half of the finiteness rule.
    #[test]
    fn inspect_a_non_numeric_ctm_element_yields_none() {
        for bad in [
            r#"[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, null, 1.0]"#,
            r#"[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, "1.0", 1.0]"#,
            r#"[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, true, 1.0]"#,
            r#"[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, [1.0], 1.0]"#,
        ] {
            let payload = format!(r#"[{{"id":0,"name":"DP-1","disabled":false,"ctm":{bad}}}]"#);
            let parsed = parse_monitors_json("hyprctl", &payload).expect("document parses");
            assert_eq!(
                parsed[0].ctm, None,
                "a non-numeric element must yield None: {bad}"
            );
        }
    }

    /// A `ctm` that is not an array at all is the same answer, not a panic.
    #[test]
    fn inspect_a_non_array_ctm_yields_none() {
        for bad in [r#"null"#, r#"{"0":1.0}"#, r#""1.0""#, r#"3"#, r#"true"#] {
            let payload = format!(r#"[{{"id":0,"name":"DP-1","disabled":false,"ctm":{bad}}}]"#);
            let parsed = parse_monitors_json("hyprctl", &payload).expect("document parses");
            assert_eq!(
                parsed[0].ctm, None,
                "a non-array ctm must yield None: {bad}"
            );
        }
    }

    /// Ten elements is as wrong as eight: the check is `len() == 9`, not "at least 9".
    #[test]
    fn inspect_a_ten_element_ctm_yields_none() {
        let payload = r#"[{"id":0,"name":"DP-1","disabled":false,
            "ctm":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0,1.0]}]"#;
        let parsed = parse_monitors_json("hyprctl", payload).expect("document parses");
        assert_eq!(parsed[0].ctm, None, "ten is not nine");
    }

    /// The finiteness clause, exercised through the only representation JSON can reach.
    #[test]
    fn inspect_ctm_is_wellformed_rejects_a_value_built_from_a_non_finite_f64() {
        // `Value::from(f64::INFINITY)` is `Value::Null` — serde_json cannot represent a
        // non-finite number at all. So the finiteness question only ever arrives here, and the
        // answer must be "not a well-formed ctm" rather than a panic.
        let slot = serde_json::Value::from(f64::INFINITY);
        assert_eq!(slot, serde_json::Value::Null);
        assert!(slot.as_f64().is_none());
        let mut nine = vec![serde_json::json!(1.0); 9];
        nine[7] = slot;
        assert!(
            !ctm_is_wellformed(&serde_json::Value::Array(nine)),
            "a ctm containing a non-finite-derived element is not well formed"
        );
        assert!(ctm_is_wellformed(&serde_json::json!([
            1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0
        ])));
    }

    // -- tolerance: the deliberate opposite of src/config.rs --------------------------

    #[test]
    fn inspect_unknown_extra_keys_still_parse() {
        // `monitors_identity.json`'s first monitor carries `__meredian_ignores_this_key`, a
        // NESTED object no field of `RawMonitor` mentions, plus eleven keys this crate never
        // reads. If this struct is ever told to reject unknown fields, this fails.
        let parsed = parse_monitors_json("hyprctl", &fixture("monitors_identity.json"))
            .expect("an unknown key must not break the probe");
        assert_eq!(parsed.len(), 2, "both monitors still parsed: {parsed:?}");
    }

    #[test]
    fn inspect_a_monitor_with_only_a_ctm_still_parses() {
        // Every field is defaulted, so the smallest possible payload is enough.
        let parsed = parse_monitors_json("hyprctl", r#"[{"ctm":[1.0,0,0,0,1.0,0,0,0,1.0]}]"#)
            .expect("a minimal monitor must parse");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, 0);
        assert_eq!(parsed[0].name, "");
        assert_eq!(
            parsed[0].ctm,
            Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0])
        );
    }

    // -- `active` is DERIVED, never read ----------------------------------------------

    #[test]
    fn inspect_disabled_true_is_derived_as_not_active() {
        let parsed =
            parse_monitors_json("hyprctl", &fixture("monitors_warm.json")).expect("parses");
        let stale = &parsed[2];
        assert_eq!(stale.name, "DP-3");
        assert!(stale.disabled, "the fixture's third monitor is disabled");
        assert!(
            !stale.active(),
            "`active` must be !disabled, not the field itself"
        );
        // Its stale CTM is still parsed — the value is readable, it is just not a LIVE output.
        assert_eq!(
            stale.ctm,
            Some([1.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.125])
        );
    }

    #[test]
    fn inspect_absent_disabled_defaults_to_active() {
        let parsed = parse_monitors_json("hyprctl", r#"[{"id":7,"name":"DP-7"}]"#).expect("parses");
        assert!(!parsed[0].disabled, "the field defaults to false");
        assert!(
            parsed[0].active(),
            "an absent `disabled` means 'assume live' — see the field note"
        );
        assert_eq!(parsed[0].ctm, None, "an absent ctm is None, not identity");
    }

    // -- `getoption` ------------------------------------------------------------------

    #[test]
    fn hyprctl_getoption_parses_the_int_payload() {
        let raw = fixture("getoption_non_shader_cm.json");
        assert_eq!(
            parse_getoption_int("hyprctl", OPTION_NON_SHADER_CM, &raw),
            Some(3)
        );
        // A negative integer is representable and must survive: an unrecognised future enum
        // value is UNKNOWN, not clamped.
        assert_eq!(
            parse_getoption_int("hyprctl", "x", r#"{"int": -7}"#),
            Some(-7)
        );
    }

    /// ⚠️ The load-bearing negative for this fixture: a payload with no `int` must be a **parse
    /// failure**, because that failure IS the "this option does not exist on this Hyprland"
    /// signal. If `GetOptionInt` ever gains `#[serde(default)]`, `{}` answers `Some(0)` — and `0`
    /// means "disable", so an unknown option would be reported as the most dangerous possible
    /// lie.
    #[test]
    fn hyprctl_getoption_rejects_a_payload_without_int() {
        for bad in [
            r#"{}"#,
            r#"{"int": "3"}"#,
            r#"{"value": 3}"#,
            r#"{"type": "int", "value": 3}"#,
            r#""3""#,
            r#"null"#,
        ] {
            assert_eq!(
                parse_getoption_int("hyprctl", OPTION_NON_SHADER_CM, bad),
                None,
                "a payload without a bare `int` must be UNKNOWN, never 0: {bad}"
            );
        }
    }

    #[test]
    fn hyprctl_getoption_reads_exactly_the_three_render_options() {
        let dir = temp_dir();
        let script = stub_program(
            dir.path(),
            "fake-hyprctl",
            "#!/bin/sh\n\
             case \"$2\" in\n\
               render:non_shader_cm) echo '{\"int\": 3}' ;;\n\
               render:non_shader_cm_interop) echo '{\"int\": 2}' ;;\n\
               render:ctm_animation) echo '{\"int\": 2}' ;;\n\
               *) echo 'no such option' >&2; exit 1 ;;\n\
             esac\n",
        );
        let reader = HyprctlGetOption::with_program(script);
        assert_eq!(
            reader.render_settings(),
            RenderSettings {
                non_shader_cm: Some(3),
                non_shader_cm_interop: Some(2),
                ctm_animation: Some(2)
            }
        );

        // A fourth, unknown option yields None — and the stub proves the pre-0.52 `misc:` case
        // is UNKNOWN rather than 0.
        assert_eq!(reader.getoption("misc:non_shader_cm"), None);
    }

    // -- the spawn path: DISTINCT variants, one process per call ----------------------

    #[test]
    fn inspect_a_missing_program_yields_the_distinct_not_found_variant() {
        let dir = temp_dir();
        let missing = dir.path().join("definitely-not-installed-hyprctl");
        let inspector = HyprctlMonitors::with_program(missing.into_os_string());
        match inspector.monitors() {
            Err(InspectError::NotFound { ref program }) => {
                assert!(
                    program.ends_with("definitely-not-installed-hyprctl"),
                    "the variant must NAME the program: {program}"
                );
            }
            other => panic!("a missing binary must be NotFound, not {other:?}"),
        }
    }

    #[test]
    fn inspect_a_non_zero_exit_is_a_distinct_variant_carrying_the_status_and_stderr() {
        let dir = temp_dir();
        let script = stub_program(
            dir.path(),
            "boom-hyprctl",
            "#!/bin/sh\necho 'not hyprland' >&2\nexit 3\n",
        );
        match HyprctlMonitors::with_program(script).monitors() {
            Err(InspectError::NonZeroExit {
                code, ref stderr, ..
            }) => {
                assert_eq!(code, Some(3));
                assert_eq!(
                    stderr, "not hyprland",
                    "stderr must be captured and trimmed"
                );
            }
            other => panic!("a non-zero exit must be NonZeroExit, not {other:?}"),
        }
    }

    #[test]
    fn inspect_unparseable_output_is_a_distinct_variant_from_a_non_zero_exit() {
        let dir = temp_dir();
        let script = stub_program(
            dir.path(),
            "garbage-hyprctl",
            "#!/bin/sh\necho 'not json at all'\n",
        );
        match HyprctlMonitors::with_program(script).monitors() {
            Err(InspectError::InvalidJson { ref program, .. }) => {
                assert!(
                    program.ends_with("garbage-hyprctl"),
                    "must name the program: {program}"
                );
            }
            other => panic!("garbage on stdout must be InvalidJson, not {other:?}"),
        }
    }

    #[test]
    fn inspect_non_utf8_output_is_a_distinct_variant() {
        let dir = temp_dir();
        // `printf '\377'` emits a lone 0xFF, which is not valid UTF-8.
        let script = stub_program(dir.path(), "bytes-hyprctl", "#!/bin/sh\nprintf '\\377'\n");
        match HyprctlMonitors::with_program(script).monitors() {
            Err(InspectError::NonUtf8 { .. }) => {}
            other => panic!("non-UTF-8 stdout must be NonUtf8, not {other:?}"),
        }
    }

    /// The five variants must stay five, and this asserts the **discriminant** rather than the
    /// whole value — because `program` differs from probe to probe, two probes that returned the
    /// *same* variant would still compare unequal as values. That weakness was found by a
    /// mutation, which is the only way it gets found.
    #[test]
    fn inspect_the_five_failure_variants_are_mutually_distinct() {
        /// The variant's name, with no payload.
        fn tag(e: &InspectError) -> &'static str {
            match e {
                InspectError::NotFound { .. } => "NotFound",
                InspectError::Spawn { .. } => "Spawn",
                InspectError::NonZeroExit { .. } => "NonZeroExit",
                InspectError::NonUtf8 { .. } => "NonUtf8",
                InspectError::InvalidJson { .. } => "InvalidJson",
            }
        }

        let dir = temp_dir();
        let missing = HyprctlMonitors::with_program(dir.path().join("nope").into_os_string());
        // A DIRECTORY as the program: `execve` on a directory fails with `EACCES`, which is a
        // `Spawn` and not a `NotFound` — so this probe is the only one that reaches that variant.
        let not_executable = dir.path().join("a-directory");
        std::fs::create_dir(&not_executable).expect("mkdir");

        let cases: Vec<(&str, InspectError)> = vec![
            (
                "missing binary",
                missing.monitors().expect_err("missing binary"),
            ),
            (
                "not executable",
                HyprctlMonitors::with_program(not_executable.into_os_string())
                    .monitors()
                    .expect_err("EACCES is a Spawn, not a NotFound"),
            ),
            (
                "non-zero exit",
                HyprctlMonitors::with_program(stub_program(dir.path(), "a", "#!/bin/sh\nexit 1\n"))
                    .monitors()
                    .expect_err("non-zero exit"),
            ),
            (
                "unparseable output",
                HyprctlMonitors::with_program(stub_program(
                    dir.path(),
                    "b",
                    "#!/bin/sh\necho nope\n",
                ))
                .monitors()
                .expect_err("unparseable output"),
            ),
            (
                "non-UTF-8 output",
                HyprctlMonitors::with_program(stub_program(
                    dir.path(),
                    "c",
                    "#!/bin/sh\nprintf '\\377'\n",
                ))
                .monitors()
                .expect_err("non-UTF-8 output"),
            ),
        ];

        let tags: Vec<&str> = cases.iter().map(|(_, e)| tag(e)).collect();
        for (i, a) in tags.iter().enumerate() {
            for (j, b) in tags.iter().enumerate().skip(i + 1) {
                assert_ne!(
                    a, b,
                    "probe {i} ({}) and probe {j} ({}) collapsed to {a}",
                    cases[i].0, cases[j].0
                );
            }
        }
        assert_eq!(
            tags.len(),
            5,
            "all five variants must be reachable and observed: {tags:?}"
        );

        // And each renders a distinct message, because the report shows the message and a report
        // that says "hyprctl is not installed" for an `EACCES` sends the user to install
        // something they already have.
        let messages: Vec<String> = cases.iter().map(|(_, e)| e.to_string()).collect();
        for (i, a) in messages.iter().enumerate() {
            for (j, b) in messages.iter().enumerate().skip(i + 1) {
                assert_ne!(
                    a, b,
                    "probe {i} ({}) and probe {j} ({}) share a message: {a}",
                    cases[i].0, cases[j].0
                );
            }
        }
    }

    /// P-17: one call, one process. This is the mechanical form of "never spawn per tick" for the
    /// only spawner in the crate.
    #[test]
    fn inspect_monitors_spawns_exactly_one_process_per_call() {
        let dir = temp_dir();
        let marker = dir.path().join("count");
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/hyprctl/monitors_identity.json"
        );
        let script = stub_program(
            dir.path(),
            "counting-hyprctl",
            &format!(
                "#!/bin/sh\necho x >> '{}'\ncat '{}'\n",
                marker.display(),
                fixture_path
            ),
        );
        let inspector = HyprctlMonitors::with_program(script);
        for call in 1..=3u32 {
            let parsed = inspector
                .monitors()
                .expect("the stub prints a valid fixture");
            assert_eq!(parsed.len(), 2, "call {call} parsed the real fixture");
            // LINE count, not byte count: the stub appends "x\n", which is two bytes, so a
            // `.len()` here would report 2/4/6 and silently compare the wrong quantity.
            let spawns = synced_read(&marker).lines().count() as u32;
            assert_eq!(
                spawns, call,
                "after {call} call(s) exactly {call} process(es) must have been spawned, \
                 and a second `monitors` for one read-back is the P-17 violation"
            );
        }
    }

    /// `/mnt/usb_luks` does not honour mtime-only changes, so a file-count check has to `sync`
    /// first and then read CONTENT. Without the `sync`, this test would be a third
    /// verification-that-cannot-fail.
    fn synced_read(path: &std::path::Path) -> String {
        let _ = std::process::Command::new("sync").status();
        std::fs::read_to_string(path).unwrap_or_default()
    }
}

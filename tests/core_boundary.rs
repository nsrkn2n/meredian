//! CORE-15's test suite: a gate that cannot fail is not a gate.
//!
//! These tests exist for one reason — to establish that `meredian-ci core-boundary` is
//! *load-bearing*. A green gate proves nothing on its own; what proves it is that a
//! planted violation turns it red and a planted control stays green for the RIGHT reason.
//!
//! They live in `tests/`, not inline in `src/`, because `CARGO_BIN_EXE_<name>` is set only
//! for integration tests and benchmarks — not for `#[test]` inside `src/`, not for
//! `#[cfg(test)]` modules, not for doc-tests.

use std::path::{Path, PathBuf};
use std::process::Command;

/// RESEARCH §E.2, VERIFIED: `CARGO_BIN_EXE_<name>` was added in Cargo 1.43.0 and "the
/// `<name>` is the name of the binary target, **exactly as-is**". For a bin named
/// `meredian-ci` that means the HYPHENS ARE PRESERVED.
///
/// The underscore form is a compile error. This is the opposite of `CARGO_CRATE_NAME` and
/// `CARGO_FEATURE_<name>`, which *do* map `-` to `_` — that asymmetry is the trap, and it
/// is why this line carries a comment.
///
/// `env!` (not `std::env::var`) because the variable is build-time only on Cargo < 1.94.
fn ci() -> Command {
    Command::new(env!("CARGO_BIN_EXE_meredian-ci"))
}

fn fixtures(sub: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(sub)
}

/// Run the gate against a fixture tree and return `(exit_code, first_line_of_output)`.
///
/// The output line is returned as well as the status on every negative test, because the
/// status alone cannot distinguish "found the violation" from "looked in the wrong place".
/// RESEARCH §E.1 parses `--root` as the positional `args[1]`, which for the invocation
/// below is the literal string `"--root"` — so `<root>/src/core` does not exist, the
/// fallback scans a non-directory, `read_dir` fails, ZERO violations are found, and the
/// gate exits 0 for every fixture. That parser bug makes every *negative* test here fail
/// loudly, but it would make `…_ignores_banned_words_that_only_appear_in_comments` pass
/// SPURIOUSLY: the gate would look tested while being untested. Asserting the resolved path
/// is what closes that hole.
fn gate_on(sub: &str) -> (Option<i32>, String) {
    let root = fixtures(sub);
    let out = ci()
        .arg("core-boundary")
        .arg("--root")
        .arg(&root)
        .output()
        .expect("failed to spawn meredian-ci");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let first = text.lines().next().unwrap_or_default().to_string();
    (out.status.code(), first)
}

fn assert_scanned_real_dir(sub: &str, first: &str) {
    let expected = fixtures(sub).join("src").join("core");
    assert!(
        first.contains(&expected.display().to_string()),
        "the gate did not report scanning the real directory, so its verdict is about \
         something else.\n  expected the path to contain: {}\n  got: {first}",
        expected.display()
    );
}

/// As `gate_on`, but returns the WHOLE output rather than its first line.
///
/// Plan 03-01 prescribed the new `calloop` test against `gate_on`'s first line, and that is
/// unfailable for the wrong reason. Measured: the gate prints
///
///     core-boundary: 1 violation(s) in tests/fixtures/boundary-violation/calloop/src/core
///       - tests/fixtures/.../leak.rs:13: forbidden `calloop` - event loop
///
/// so the first line is the SUMMARY. It contains the substring `calloop` only because the
/// FIXTURE DIRECTORY is named `calloop`, and it never contains `leak.rs` at all — so the
/// plan's `first.contains("calloop")` passed for a reason unrelated to the violation and its
/// `first.contains("leak.rs")` could not pass. This helper returns everything so the
/// assertions can target the violation LINE, whose `forbidden \`calloop\`` text no path can
/// reproduce.
fn gate_on_full(sub: &str) -> (Option<i32>, String) {
    let root = fixtures(sub);
    let out = ci()
        .arg("core-boundary")
        .arg("--root")
        .arg(&root)
        .output()
        .expect("failed to spawn meredian-ci");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

// ---------------------------------------------------------------------------
// The real tree
// ---------------------------------------------------------------------------

#[test]
fn core_is_protocol_free_and_clock_free() {
    let out = ci()
        .arg("core-boundary")
        .output()
        .expect("failed to spawn meredian-ci");
    assert!(
        out.status.success(),
        "core-boundary gate FAILED on the real tree:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---------------------------------------------------------------------------
// Negative cases — a gate that cannot fail is not a gate
// ---------------------------------------------------------------------------

#[test]
fn core_boundary_catches_a_planted_protocol_import() {
    let (code, first) = gate_on("boundary-violation/wayland");
    assert_scanned_real_dir("boundary-violation/wayland", &first);
    assert_eq!(
        code,
        Some(1),
        "gate MISSED the planted wayland protocol import; it reported: {first}"
    );
    assert!(
        first.contains("violation(s)"),
        "a non-zero exit with no violation count means it failed for some other reason: {first}"
    );
}

#[test]
fn core_boundary_catches_a_planted_clock_read() {
    let (code, first) = gate_on("boundary-violation/clock");
    assert_scanned_real_dir("boundary-violation/clock", &first);
    assert_eq!(
        code,
        Some(1),
        "gate MISSED the planted direct clock read; it reported: {first}"
    );
}

#[test]
fn core_boundary_catches_a_planted_io_read() {
    let (code, first) = gate_on("boundary-violation/io");
    assert_scanned_real_dir("boundary-violation/io", &first);
    assert_eq!(
        code,
        Some(1),
        "gate MISSED the planted filesystem read; it reported: {first}"
    );
}

/// The extension past CORE-15's three names has teeth too: the gate bans a clock read, not
/// only a protocol type. CORE-15 as written would pass this fixture.
#[test]
fn core_boundary_catches_a_planted_clock_read_below_a_test_module() {
    let (code, first) = gate_on("boundary-violation/after-test");
    assert_scanned_real_dir("boundary-violation/after-test", &first);
    assert_eq!(
        code,
        Some(1),
        "the #[cfg(test)] region exclusion swallowed the rest of the file, so a real leak \
         below a test module went unreported; it reported: {first}"
    );
}

// ---------------------------------------------------------------------------
// Controls — green for the RIGHT reason
// ---------------------------------------------------------------------------

#[test]
fn core_boundary_ignores_banned_words_that_only_appear_in_comments() {
    let (code, first) = gate_on("boundary-violation/comment-only");
    assert_scanned_real_dir("boundary-violation/comment-only", &first);
    assert_eq!(
        code,
        Some(0),
        "gate must NOT fail on prose — comments are how this project documents its own \
         boundaries, and every banned word in that fixture is inside one. It reported: {first}"
    );
}

#[test]
fn core_boundary_ignores_io_inside_a_cfg_test_module() {
    let (code, first) = gate_on("boundary-violation/test-only");
    assert_scanned_real_dir("boundary-violation/test-only", &first);
    assert_eq!(
        code,
        Some(0),
        "gate must NOT fail on `#[cfg(test)]` code — a golden-file harness reads a file and a \
         subprocess test spawns a process, and the ban exists to keep PRODUCTION core pure. \
         It reported: {first}"
    );
}

#[test]
fn core_boundary_passes_a_clean_tree() {
    let (code, first) = gate_on("boundary-clean");
    assert_scanned_real_dir("boundary-clean", &first);
    assert_eq!(code, Some(0), "gate failed a legal core file: {first}");
}

// ---------------------------------------------------------------------------
// Exit-code contract
// ---------------------------------------------------------------------------

/// CORE-15's failure code must NOT be 4: 4 is reserved for configuration errors
/// (BACKEND-10), and `meredian check-config` owns it. A gate that exited 4 would make a
/// boundary violation indistinguishable from a typo in a config file.
#[test]
fn core_boundary_failure_is_not_the_config_exit_code() {
    let (code, _) = gate_on("boundary-violation/wayland");
    assert_eq!(code, Some(1), "violation exit code changed");
    assert_ne!(
        code,
        Some(4),
        "the boundary gate must not reuse the config exit code"
    );
}

/// A usage error is 2, and it must be a usage error rather than a pass or a violation.
#[test]
fn core_boundary_usage_errors_exit_two() {
    for args in [
        vec![],
        vec!["not-a-subcommand"],
        vec!["core-boundary", "--root"],
    ] {
        let mut cmd = ci();
        for a in &args {
            cmd.arg(a);
        }
        let out = cmd.output().expect("failed to spawn meredian-ci");
        assert_eq!(
            out.status.code(),
            Some(2),
            "usage error {args:?} must exit 2; it reported:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// A `--root` that does not exist must NOT read as a pass. RESEARCH §E.1's
/// `let Ok(entries) = read_dir(..) else { continue }` turns "I looked nowhere" into
/// "everything is fine", which is the same failure mode as a broken `--root` parser and is
/// just as invisible.
#[test]
fn core_boundary_fails_when_the_root_does_not_exist() {
    let out = ci()
        .arg("core-boundary")
        .arg("--root")
        .arg("/tmp/meredian-no-such-directory-8f3a1c")
        .output()
        .expect("failed to spawn meredian-ci");
    assert!(
        !out.status.success(),
        "a missing --root directory exited 0: a gate that scanned nothing is not a pass"
    );
}

// ---------------------------------------------------------------------------
// The dependency path
// ---------------------------------------------------------------------------

/// CORE-15's second half, turned into a machine-checked claim: in the configuration where
/// no backend is compiled in — the one configuration in which `core/` must stand entirely
/// alone — the *normal* dependency graph contains no protocol, event-loop or async-runtime
/// crate.
///
/// `--edges normal` excludes dev-dependencies, which is the point. `--no-default-features` is
/// load-bearing and was added in Phase 2: `--edges normal` alone lists `wayland-client`, because
/// `--edges normal` includes optional dependencies that the ACTIVE feature set turns on, and this
/// crate's default feature set is `["backend-hyprland"]`. Measured: `cargo tree -p meredian --edges
/// normal` contains `wayland-client`; the same command with `--no-default-features` contains zero
/// `wayland` crates. Without the flag this test would be asserting something false about the build that
/// ships, and it would have to be deleted rather than relaxed the moment BACKEND-11 landed.
///
/// PHASE 3 / LIFECYCLE-1 AMENDMENT (2026-10-04, plan 03-01): `calloop` left this needle list. It is a
/// non-optional runtime dependency of the DAEMON, and `cargo tree` cannot be scoped to a module — so
/// its presence here says nothing about whether `core/` can see it. The authoritative witness is
/// `check_core`'s code needle list in `src/bin/meredian-ci.rs`, which still carries
/// `("calloop", "event loop")` and is configuration-independent; it is proved load-bearing by the new
/// `core_boundary_still_rejects_calloop_in_core_code` plus its `boundary-violation/calloop` fixture.
///
/// EXECUTOR ADDITION: `wayland` left this needle list too, for the SAME reason and with the SAME
/// compensation. Plan 03-01 removed only `calloop`, which is incomplete — `calloop-wayland-source`
/// is equally non-optional and depends on `wayland-client ^0.31`, so the zero-backend normal graph
/// carries `wayland` on 6 measured lines. `check_core`'s `("wayland", "Wayland protocol types")`
/// needle is unchanged and `core_boundary_catches_a_planted_protocol_import` above already drives it
/// against a real fixture.
///
/// ⚠️ CORRECTED 2026-10-05 (Phase 4). This paragraph used to read "`zbus`, `zvariant` and `tokio`
/// stay: no crate in this workspace pulls them into any configuration, so the claim they carry is
/// still false and still measurable." **That premise is no longer true and never will be again:**
/// Phase 4 added `zbus = { version = "5.19.0", default-features = false, features =
/// ["blocking-api", "async-io"], optional = true }`, so the DEFAULT graph really does carry `zbus`
/// and `zvariant` (measured: 4 and 7 lines; `tokio` stays at 0, because zbus's `tokio` feature is
/// separate, non-default and optional).
///
/// **The needle list below is deliberately UNCHANGED, and the claim is still false — in the
/// configuration this test actually inspects.** `--no-default-features` excludes `dbus`, so zbus is
/// not activated and the graph prints zero `zbus`/`zvariant` lines (measured, rc=0). This is a real
/// boundary, not a gate that stopped looking: **`M80`** makes zbus non-optional AND empties
/// `dbus = ["dep:zbus"]` -> `dbus = []` (BOTH halves are required — dropping only `optional = true`
/// is a manifest parse error, which is not evidence of teeth) and this test FAILS at the
/// `assert!(!text.contains(banned))` line with "the normal dependency graph contains `zbus`".
///
/// So the honest statement is: `zbus`/`zvariant`/`tokio` are excluded from **core's minimal
/// configuration**, which is what this boundary is for. They are deliberately reachable from the
/// shipped default build, in `src/control/`, never from `src/core/` — and `check_core`'s code-needle
/// list, which is configuration-independent, is still the authoritative witness for that half.
#[test]
fn core_dependency_graph_contains_no_protocol_crate() {
    let out = Command::new(env!("CARGO"))
        .arg("tree")
        .arg("-p")
        .arg("meredian")
        .arg("--edges")
        .arg("normal")
        .arg("--no-default-features")
        .output()
        .expect("cargo tree");
    assert!(out.status.success(), "cargo tree failed");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    for banned in ["zbus", "zvariant", "tokio"] {
        assert!(
            !text.contains(banned),
            "the normal dependency graph contains `{banned}`:\n{text}"
        );
    }
}

/// The compensation for the two needles this list lost, and it is the reason the loss is not a hole.
///
/// This drives the REAL `meredian-ci` binary — not a re-implementation of the rule — so deleting
/// `("calloop", "event loop")` from `BANNED` turns THIS test red, which is the whole point.
///
/// The exit code is asserted EXACTLY as `Some(1)`. `is_some_and(|c| c != 0)` would also pass on a
/// `None`, which is what a spawn failure returns. The assertions then target the VIOLATION LINE,
/// not the summary and not a bare substring: `forbidden \`calloop\`` is the gate's own message
/// format for a needle hit, so no filesystem path can produce it. A bare `contains("calloop")`
/// would pass on the fixture DIRECTORY's name, which is this exact trap — see `gate_on_full`.
#[test]
fn core_boundary_still_rejects_calloop_in_core_code() {
    let (code, text) = gate_on_full("boundary-violation/calloop");
    let first = text.lines().next().unwrap_or_default();
    assert_scanned_real_dir("boundary-violation/calloop", first);
    assert_eq!(
        code,
        Some(1),
        "the amended manifest witness no longer makes this gate fail, so the Phase-3 amendment has \
         become a HOLE: nothing would reject `calloop` in core code any more. It reported:\n{text}"
    );
    assert!(
        text.contains("forbidden `calloop`"),
        "the gate exited non-zero but never named `calloop` as the needle, so it caught \
         something else. `forbidden` + backticked needle is the message format and no path can \
         produce it:\n{text}"
    );
    assert!(
        text.contains("leak.rs:13: forbidden `calloop`"),
        "the gate did not name the offending file AND line, so its verdict is about a different \
         byte:\n{text}"
    );
}

/// The gate also reads `[dependencies]` out of `Cargo.toml` itself, which is a second,
/// independent witness: it does not need the dependency graph to be resolvable.
///
/// PHASE 2 / BACKEND-11: `optional = true` entries are skipped, mirroring
/// `check_core_deps` in `src/bin/meredian-ci.rs`. The two witnesses must apply the identical
/// rule or one of them is measuring something the other is not.
///
/// PHASE 3 / LIFECYCLE-1 AMENDMENT (2026-10-04, plan 03-01): `calloop` left this needle list,
/// because LIFECYCLE-1 requires it as a non-optional `[dependencies]` entry and this list reads the
/// table rather than the module tree — it cannot tell "a daemon-level dependency exists" from "a
/// `src/core/` file imports it". The authoritative CODE witness keeps the name and is proved
/// load-bearing by `core_boundary_still_rejects_calloop_in_core_code` against a real fixture.
/// `zbus`, `zvariant` and `tokio` remain.
#[test]
fn the_manifest_declares_no_protocol_dependency() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).expect("Cargo.toml is readable");
    let mut in_deps = false;
    for (n, raw) in text.lines().enumerate() {
        let t = raw.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]";
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        // PHASE 2 / BACKEND-11: absent from the zero-backend build => not in core's closure
        // there, and core must compile in every configuration. A non-optional entry is still
        // a violation — see `a_non_optional_protocol_dependency_is_still_rejected`.
        if t.contains("optional = true") {
            continue;
        }
        for banned in ["wayland-", "zbus", "zvariant", "tokio"] {
            assert!(
                !t.starts_with(banned) && !t.contains(&format!("\"{banned}\"")),
                "Cargo.toml:{} declares `{banned}` in [dependencies]: {t}",
                n + 1
            );
        }
    }
}

/// Run the gate against a temp tree that holds a manifest and nothing else, and return
/// `(exit_code, whole_output)`.
///
/// `meredian-ci` reads `CARGO_MANIFEST_DIR` at COMPILE time, so `current_dir` cannot redirect
/// it — the only way to point the real binary at a manifest of this test's choosing is
/// `--root <tmpdir>`, with a `Cargo.toml` in that tree. `src/core/` is created and left empty
/// so `check_core` has a real directory to scan and contributes zero violations: everything
/// this test observes comes from `check_core_deps`.
fn gate_on_manifest(dep_line: &str) -> (Option<i32>, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    std::fs::create_dir_all(root.join("src").join("core")).expect("create src/core");
    std::fs::write(
        root.join("Cargo.toml"),
        format!("[package]\nname = \"fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{dep_line}\n"),
    )
    .expect("write fixture manifest");
    let out = ci()
        .arg("core-boundary")
        .arg("--root")
        .arg(root)
        .output()
        .expect("failed to spawn meredian-ci");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

/// The Phase 2 relaxation of the manifest witness must not become a hole: a protocol crate
/// declared WITHOUT `optional = true` is still a violation, and this is the test that says so.
///
/// It is run against the real `meredian-ci` binary — not a re-implementation of the rule — so
/// deleting the skip from `check_core_deps` turns THIS test red. Asserted against a FIXTURE
/// manifest rather than the real `Cargo.toml`, so this crate legitimately declaring
/// `wayland-client = { optional = true }` (which it does) cannot decide the outcome, and a
/// future plan adding a genuinely non-optional protocol dependency cannot flip it either.
#[test]
fn a_non_optional_protocol_dependency_is_still_rejected() {
    let (code, text) = gate_on_manifest("wayland-client = \"0.31.15\"");
    assert_eq!(
        code,
        Some(1),
        "the gate MISSED a NON-optional protocol dependency in [dependencies]; it reported:\n{text}"
    );
    assert!(
        text.contains("core dependency on `wayland-`"),
        "a non-zero exit with no protocol-dependency report means it failed for some other \
         reason (a bad --root, an unreadable manifest, a source violation in the empty \
         src/core/), so the exit code proves nothing:\n{text}"
    );
}

/// The control for the test above, and the reason the relaxation is safe rather than a
/// deletion: the SAME crate, the SAME version and the SAME table, differing only in
/// `optional = true`, must pass. Without this half, `a_non_optional_protocol_dependency_is_
/// still_rejected` would also be satisfied by a gate that reports every manifest line — which
/// would be a gate that cannot pass, not one with teeth.
#[test]
fn an_optional_protocol_dependency_is_accepted() {
    let (code, text) =
        gate_on_manifest("wayland-client = { version = \"0.31.15\", optional = true }");
    assert_eq!(
        code,
        Some(0),
        "the gate rejected an OPTIONAL protocol dependency, which BACKEND-11 requires to be \
         legal (absent from the zero-backend build => not in core's closure there):\n{text}"
    );
    assert!(
        text.contains("core-boundary: OK"),
        "a zero exit with no OK line means it scanned nothing:\n{text}"
    );
}

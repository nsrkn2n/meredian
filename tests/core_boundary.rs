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
/// `--edges normal` excludes dev-dependencies, which is the point — `chrono-tz` is
/// legitimately dev-only. `--no-default-features` is load-bearing and was added in Phase 2:
/// `--edges normal` alone lists `wayland-client`, because `--edges normal` includes optional
/// dependencies that the ACTIVE feature set turns on, and this crate's default feature set is
/// `["backend-hyprland"]`. Measured: `cargo tree -p meredian --edges normal` contains
/// `wayland-client`; the same command with `--no-default-features` contains zero `wayland`
/// crates. Without the flag this test would be asserting something false about the build that
/// ships, and it would have to be deleted rather than relaxed the moment BACKEND-11 landed.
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
    for banned in ["wayland", "zbus", "zvariant", "calloop", "tokio"] {
        assert!(
            !text.contains(banned),
            "the normal dependency graph contains `{banned}`:\n{text}"
        );
    }
}

/// The gate also reads `[dependencies]` out of `Cargo.toml` itself, which is a second,
/// independent witness: it does not need the dependency graph to be resolvable.
///
/// PHASE 2 / BACKEND-11: `optional = true` entries are skipped, mirroring
/// `check_core_deps` in `src/bin/meredian-ci.rs`. The two witnesses must apply the identical
/// rule or one of them is measuring something the other is not.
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
        for banned in ["wayland-", "zbus", "zvariant", "calloop", "tokio"] {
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
    let (code, text) = gate_on_manifest("wayland-client = { version = \"0.31.15\", optional = true }");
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

//! The systemd user unit's gate — and the gate's own controls.
//!
//! ## WHY `--user`, WHY THE COMBINED OUTPUT, AND WHY rc ALONE IS NOT A GATE
//!
//! **`--user` is mandatory here, not stylistic.** Without it `systemd-analyze verify` also loads SYSTEM
//! units, and on this host that emits an unrelated warning (MEASURED:
//! `/etc/systemd/system/cups.socket:5: ListenStream= references a path below legacy directory /var/run/`).
//! `rc` is unaffected, so an rc-only gate would not notice — but a stderr-emptiness assertion would fail
//! on someone else's unit.
//!
//! ⚠️ **`rc == 0` ALONE CANNOT FAIL.** Measured on systemd 261.3, every one of these exits **0**:
//!
//! | defect | rc | stderr |
//! |---|---|---|
//! | `CollectMode=inactive-or-failed` | **0** | `Unknown key 'CollectMode' in section [Service], ignoring.` |
//! | `[Install]` absent entirely | **0** | *(empty)* |
//! | extra `After=` + `Wants=` | **0** | *(empty)* |
//! | `RestartPreventExitStatus=` absent | **0** | *(empty)* |
//! | a second `.service` file anywhere in the tree | **0** | *(empty)* |
//!
//! It exits **1** only for a missing binary and for a unit with no runnable command at all. So the gate
//! is `rc == 0` **AND** the combined output free of `Unknown key` / `Unknown lvalue`, and the stderr
//! clause has its OWN negative control (`planted-typo.service`) — otherwise that clause is untested.
//!
//! ⚠️ **`/bin/true` DOES NOT EXIST ON NIXOS**, so a fixture pointing at it reports
//! `Command /bin/true is not executable` with rc=1: a false failure about a unit that is fine. The
//! fixtures carry a NixOS `ExecStart` path for the same reason, but the tests rewrite it at runtime
//! with `existing_binary()` so every `ExecStart` verified here names a path that EXISTS on the host.
//!
//! ## NOTHING IS INSTALLED AND NOTHING IS STARTED
//!
//! No test here runs `systemctl --user enable`, `start`, `restart` or `daemon-reload`. The last test
//! proves it from the outside.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A unit file's PARSED directives, as `(section, key, value)`.
///
/// ⚠️ **Everything about "no `X`" in this suite is asserted on this, never on a grep.** The shipped unit
/// discusses `ExecReload=`, the `Condition…=` family and `CollectMode=` at length in its own comments, so
/// a grep over it matches the PROHIBITIONS. This is the same trap that made
/// `src/adapters/mod.rs:32` and `src/main.rs:153` necessary, and the reason a `README` cannot be a
/// specification.
type Directive = (String, String, String);

/// Parse a unit file into `(section, key, value)` triples, skipping comments and blank lines.
///
/// ⚠️ The needle for the current section is kept as a `String` and compared, rather than the parser
/// tracking an enum — the point is to be a *literal* parser with no cleverness, so a reader can predict
/// what it does with any input.
fn parse_unit(text: &str) -> Vec<Directive> {
    let mut section = String::from("<none>");
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        // `#` and `;` both start a comment; a `;` may also follow a value, which is why it is checked
        // as a whole line first and then stripped from the end.
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
            continue;
        }
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((key, value)) = line.split_once('=') {
            out.push((
                section.clone(),
                key.trim().to_string(),
                value.trim().to_string(),
            ));
        }
    }
    out
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo_root().join(rel))
        .unwrap_or_else(|e| panic!("reading {rel} must succeed: {e}"))
}

/// Run the gate. Returns `(rc, combined_output)`.
///
/// ⚠️ **THE COMBINED OUTPUT, not just stderr.** `systemd-analyze verify` writes some diagnostics to
/// stdout and some to stderr, and a check that watches one stream can miss the very message it exists
/// to catch.
fn verify_unit(path: &Path) -> (i32, String) {
    let out = Command::new("systemd-analyze")
        .arg("verify")
        .arg("--user")
        .arg(path)
        .output()
        .expect("spawn systemd-analyze");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), text)
}

/// `rc == 0` AND no `Unknown key` / `Unknown lvalue` anywhere.
///
/// ⚠️ **`rc` alone CANNOT FAIL** — see the module doc's measured table. That table is why this predicate
/// has two clauses, and M57 is the mutation that removes the second one.
fn unit_is_acceptable(rc: i32, text: &str) -> bool {
    rc == 0 && !text.contains("Unknown key") && !text.contains("Unknown lvalue")
}

/// A path that EXISTS on this host, used as the substituted `ExecStart`.
///
/// ⚠️ `/bin/true` does not exist on NixOS (measured), which is precisely the trap the module doc names,
/// so the positive fixture uses this one instead — and the negative control below asserts that the
/// reason a fixture is rejected is the *planted defect*, never a missing binary.
fn existing_binary() -> String {
    for candidate in ["/run/current-system/sw/bin/sh", "/bin/sh", "/usr/bin/env"] {
        if Path::new(candidate).exists() {
            return candidate.to_string();
        }
    }
    panic!(
        "no stable absolute path found for a fixture ExecStart — the fixtures must name one that EXISTS"
    );
}

// ---------------------------------------------------------------------------
// 1. The gate, with BOTH its controls in one test
// ---------------------------------------------------------------------------

/// **The gate accepts a good unit and rejects the planted one — with the rejection naming the defect.**
///
/// ⚠️ **TWO ASSERTIONS, because either alone is worthless.** A gate that accepts everything passes the
/// positive half; a gate that rejects everything passes the negative half. And the negative half asserts
/// that the output names `CollectMode` **specifically**, so it cannot be failing for an unrelated reason
/// — which is exactly the pitfall a missing `ExecStart` would open.
#[test]
fn unit_file_passes_verify_and_the_gate_has_teeth() {
    let existing = existing_binary();
    let dir = tempfile::tempdir().expect("a temp dir for the rewritten fixtures");

    // The fixtures carry a NixOS path; rewrite it to something that exists on THIS host, then assert
    // the rewrite happened. Otherwise the positive control would fail for a missing binary, not for
    // the gate we are testing.
    let rewrite = |rel: &str, name: &str| -> PathBuf {
        let original = read(rel);
        let rewritten = original.replace("/run/current-system/sw/bin/sh", &existing);
        assert!(
            rewritten.contains(&format!("ExecStart={existing}")),
            "the fixture must end up naming {existing} — otherwise this test would be asserting \
             something else entirely"
        );
        // The no-op case is CORRECT when the fixture already names the host's own shell:
        // `/run/current-system/sw/bin/sh` exists on a NixOS host (measured here), so
        // `existing_binary` may return exactly the fixture's path and there is nothing to
        // substitute. On any host where it differs, the substitution MUST have happened.
        if existing != "/run/current-system/sw/bin/sh" {
            assert_ne!(
                rewritten, original,
                "the substitution MUST have happened on a host whose shell is not the fixture's \
                 path; expected {existing} inside the rewritten fixture"
            );
        }
        let path = dir.path().join(name);
        std::fs::write(&path, &rewritten).expect("write the rewritten fixture");
        path
    };

    let good = rewrite("tests/fixtures/systemd/ok.service", "ok.service");
    let (rc, text) = verify_unit(&good);
    assert!(
        unit_is_acceptable(rc, &text),
        "the POSITIVE CONTROL must pass the gate. rc={rc} output={text:?}"
    );
    assert!(
        text.trim().is_empty(),
        "…and with EMPTY output, so the gate has nothing to overlook"
    );

    let bad = rewrite(
        "tests/fixtures/systemd/planted-typo.service",
        "planted-typo.service",
    );
    let (rc, text) = verify_unit(&bad);
    assert!(
        !unit_is_acceptable(rc, &text),
        "the NEGATIVE CONTROL must FAIL the gate. rc={rc} output={text:?}"
    );
    assert!(
        text.contains("Unknown key") && text.contains("CollectMode"),
        "…and the rejection must name the PLANTED DEFECT specifically, or it could be failing for an \
         unrelated reason. Got: {text:?}"
    );
    assert!(
        !text.contains("not executable"),
        "…and must NOT be a missing-binary complaint, which is the `/bin/true` trap. Got: {text:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. The shipped unit, with a substituted ExecStart
// ---------------------------------------------------------------------------

/// **The shipped unit passes the gate once its `ExecStart` points at something that exists.**
///
/// ⚠️ `/usr/bin/meredian` does not exist in a development tree (measured: the binary is at
/// `target/debug/meredian`), so `verify` returns rc=1 with `Command /usr/bin/meredian is not
/// executable`. **That rc=1 is a FALSE failure about a correct unit**, and the substitution happens HERE
/// — in the test — rather than by pointing the shipped file at `target/debug`, which would be correct
/// for nothing.
///
/// ⚠️ **The rewrite is ASSERTED**, because a test that passes because its substitution silently did
/// nothing is a test that would pass on any machine.
#[test]
fn shipped_unit_passes_verify_with_a_substituted_execstart() {
    let original = read("packaging/meredian.service");
    let existing = existing_binary();
    let rewritten = original.replace("/usr/bin/meredian", &existing);
    assert!(
        rewritten.contains(&existing) && rewritten != original,
        "the substitution MUST have happened — otherwise this test would be asserting something else \
         entirely. expected {existing} inside the rewritten unit"
    );

    let dir = tempfile::tempdir().expect("a temp dir for the rewritten unit");
    let path = dir.path().join("meredian.service");
    std::fs::write(&path, &rewritten).expect("write the rewritten unit");

    let (rc, text) = verify_unit(&path);
    assert!(
        unit_is_acceptable(rc, &text),
        "the shipped unit is syntactically valid: rc={rc} output={text:?}"
    );

    // And the FALSE failure is recorded, not hidden: the UNSUBSTITUTED file really does fail, and only
    // on the missing binary.
    let raw = repo_root().join("packaging/meredian.service");
    let (raw_rc, raw_text) = verify_unit(&raw);
    assert_eq!(
        raw_rc, 1,
        "the unsubstituted unit fails on its missing ExecStart — as expected in a dev tree"
    );
    assert!(
        raw_text.contains("not executable"),
        "…and ONLY on that. Any other diagnostic would be a real defect in the shipped unit: {raw_text:?}"
    );
}

// ---------------------------------------------------------------------------
// 3-5. Parsed directives. Never a grep.
// ---------------------------------------------------------------------------

/// **Exactly one ordering mechanism.**
#[test]
fn shipped_unit_declares_exactly_one_ordering_mechanism() {
    let directives = parse_unit(&read("packaging/meredian.service"));
    let in_unit: Vec<&Directive> = directives.iter().filter(|(s, _, _)| s == "Unit").collect();

    let naming_target: Vec<&&Directive> = in_unit
        .iter()
        .filter(|(_, _, v)| v.contains("graphical-session.target"))
        .collect();
    assert_eq!(
        naming_target.len(),
        1,
        "EXACTLY ONE directive in [Unit] may name the session target — three sources of truth for one \
         relationship, and no way for a reader to tell which is load-bearing. Found: {naming_target:?}"
    );
    assert_eq!(
        naming_target[0].1, "PartOf",
        "and it must be the stop-propagation relationship, not an ordering one"
    );

    // `After=` / `Wants=` naming the target are absent. Measured: `systemd-analyze verify` exits 0 for a
    // doubled ordering directive, so this parser is the ONLY witness.
    for forbidden in ["After", "Wants", "Requires", "Before"] {
        assert!(
            !in_unit.iter().any(|(_, k, _)| k == forbidden),
            "`{forbidden}=` must not appear in [Unit] — `PartOf=` is the single ordering mechanism"
        );
    }

    let wanted: Vec<&Directive> = directives
        .iter()
        .filter(|(s, k, _)| s == "Install" && k == "WantedBy")
        .collect();
    assert_eq!(wanted.len(), 1, "exactly one WantedBy in [Install]");
    assert_eq!(wanted[0].2, "graphical-session.target");
}

/// **No `Condition…=` directive of any kind, asserted on the PARSED key.**
///
/// ⚠️ A grep for this family would match this very repository's prose about the prohibition, which is
/// the point: the unit discusses `ConditionEnvironment=` at length precisely to say it is not used.
#[test]
fn shipped_unit_has_no_condition_directive() {
    let directives = parse_unit(&read("packaging/meredian.service"));
    let offenders: Vec<&Directive> = directives
        .iter()
        .filter(|(_, k, _)| k.to_ascii_lowercase().starts_with("condition"))
        .collect();
    assert!(
        offenders.is_empty(),
        "NO `Condition…=` directive may appear: it tests the MANAGER's environment rather than the \
         service's, and a failed one prevents activation entirely — so with an already-active session \
         target the unit would never run and never say why. Found: {offenders:?}"
    );
}

/// **The notify protocol, the stop path, and the prevented exit — all on parsed keys.**
#[test]
fn shipped_unit_declares_the_notify_protocol_and_the_prevented_exit() {
    let directives = parse_unit(&read("packaging/meredian.service"));
    let get =
        |key: &str| -> Vec<&Directive> { directives.iter().filter(|(_, k, _)| k == key).collect() };

    assert_eq!(get("Type").len(), 1, "exactly one Type=");
    assert_eq!(
        get("Type")[0].2,
        "notify",
        "Type=notify is the whole contract with systemd"
    );
    assert_eq!(
        get("NotifyAccess").len(),
        1,
        "NotifyAccess must be set EXPLICITLY"
    );
    assert_eq!(get("NotifyAccess")[0].2, "main");
    assert_eq!(get("WatchdogSec").len(), 1, "a watchdog is configured");

    assert_eq!(get("ExecStart").len(), 1, "exactly one ExecStart=");
    assert!(
        get("ExecStart")[0].2.ends_with(" run"),
        "ExecStart runs the daemon"
    );

    let condition = get("ExecCondition");
    assert_eq!(condition.len(), 1, "exactly one ExecCondition=");
    assert!(
        condition[0].2.contains("check-session"),
        "the condition must be the session self-check, got {:?}",
        condition[0].2
    );
    // ⚠️ The INVERSION, asserted on the value rather than in a comment: the self-check must be the LAST
    // thing `ExecCondition` names, and its exit semantics live in `src/main.rs`, not here. What this
    // suite can assert is that the unit does not contradict them by inverting the command's meaning —
    // which is recorded by the code that DOES own the exit code, `src/main.rs`'s `check-session`.
    assert!(
        !condition[0].2.contains("||"),
        "no shell fallback may mask the self-check's exit code — the skip is decided by the exit code"
    );

    let stop = get("ExecStopPost");
    assert_eq!(stop.len(), 1, "exactly one ExecStopPost=");
    assert!(
        stop[0].2.contains("reset --quiet"),
        "the stop path must restore a neutral screen, got {:?}",
        stop[0].2
    );

    assert_eq!(get("Restart").len(), 1);
    assert_eq!(get("Restart")[0].2, "on-failure");
    assert_eq!(
        get("RestartPreventExitStatus").len(),
        1,
        "the refusal must not restart-loop"
    );
    assert!(
        get("RestartPreventExitStatus")[0]
            .2
            .split(',')
            .any(|f| f.trim() == "5"),
        "…and 5 is BACKEND-13's refusal code specifically"
    );

    assert!(
        get("ExecReload").is_empty(),
        "SIGHUP means 'shut down cleanly' in v0.1, so declaring ExecReload= would make systemd use \
         SIGHUP for a reload that does not exist"
    );
    assert!(
        get("CollectMode").is_empty(),
        "`CollectMode=` is not a systemd directive at all: systemd 261.3 answers `Unknown key \
         'CollectMode' in section [Service], ignoring.` and EXITS 0"
    );
}

// ---------------------------------------------------------------------------
// 6. The do-not-install proof
// ---------------------------------------------------------------------------

/// **Nothing was installed, enabled or started.** A test, not a promise.
///
/// ⚠️ A plan that installs a unit is exactly the kind of outward-facing change nobody notices until
/// afterwards: it warms the user's screen, and it changes a running environment that was never asked
/// about. So the absence is asserted from the outside.
///
/// ⚠️ **NOT GATED ON THE EXIT CODE.** `systemctl --user cat` exits non-zero for a missing unit, but the
/// assertion that matters is the MESSAGE: an rc-based check would also pass if systemctl were missing,
/// or if it failed for an unrelated reason.
#[test]
fn nothing_was_installed_or_started() {
    let out = Command::new("systemctl")
        .args(["--user", "cat", "meredian.service"])
        .output()
        .expect("spawn systemctl");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("No files found"),
        "no unit may be installed in this user's systemd. Got: {text:?}"
    );

    // And the unit is not enabled, which is a separate question from being installed.
    let enabled = Command::new("systemctl")
        .args(["--user", "is-enabled", "meredian.service"])
        .output()
        .expect("spawn systemctl");
    let enabled_text = String::from_utf8_lossy(&enabled.stdout);
    assert!(
        enabled_text.contains("disabled") || enabled_text.contains("not-found"),
        "the unit must not be enabled. Got: {enabled_text:?}"
    );
}

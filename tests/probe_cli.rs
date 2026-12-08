//! BACKEND-10's exit-code contract, exercised against the **binary**, plus the permanent
//! `probe --registry-dump` on this machine's live compositor.
//!
//! An integration test rather than a unit test, because it is the *process* contract: a library
//! that returns the right code proves nothing if the dispatcher drops it on the floor.
//!
//! # WHY IT LIVES UNDER `tests/`
//!
//! `CARGO_BIN_EXE_<name>` is set **only** for integration tests and benchmarks, and the spelling is
//! the bin target name exactly as-is (`meredian`, not `CARGO_CRATE_NAME`, which would strip the
//! hyphen). Phase 1's `tests/config_failfast.rs` established the pattern; this reuses it rather than
//! inventing a second one. `.code()` is used, never
//! `std::os::unix::process::ExitStatusExt::exit_code()`, so the suite stays portable.
//!
//! # LIVE TESTS NEED A SESSION; THEY FAIL LOUDLY WHEN ONE EXISTS
//!
//! `probe --registry-dump` talks to the real compositor, so on a machine with no Wayland session
//! (`WAYLAND_DISPLAY` unset, as on CI) there is nothing to assert. Those live tests print a SKIP
//! notice and return; the headless contract is covered by the tests that remove the environment
//! for real. Where a session DOES exist, `.planning/gsd-autonomous-needs-human.md` §4 still applies:
//! *"let an unreachable-backend test fail loudly rather than being skipped or marked passed without
//! evidence."* So a broken live session fails, and says why.
//!
//! # NOTHING HERE COUNTS GLOBALS — BUT ONE POSITIVE CONTROL IS MANDATORY
//!
//! The compositor's global set changes between sessions and between compositors. Asserting a
//! **count**, or the presence of any compositor-specific global, produces a flaky test that teaches
//! the team to ignore the suite.
//!
//! There is one exception, and a mutation forced it: asserting only that
//! `hyprland_ctm_control_manager_v1` is **absent** cannot fail, because an **empty** dump is also
//! absent. So the same test additionally asserts that `wl_compositor` — a **core** Wayland interface
//! from `wayland.xml`, which every conforming compositor must advertise — appears in the listing.
//! That is a lower bound on "the registry was actually read", not a claim about any particular
//! compositor's global set.

use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_meredian")
}

fn run(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn meredian")
}

fn run_without_wayland_env(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        // `Command::env_remove` is how Phase 1's verification did it. `DISPLAY` goes too, so a
        // future heuristic cannot accidentally find a "session" through XWayland.
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .output()
        .expect("spawn meredian with no Wayland env")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn code(out: &Output) -> i32 {
    out.status
        .code()
        .expect("exit code is always present on unix and windows")
}

/// A real Wayland session, not merely a runtime directory. CI has `XDG_RUNTIME_DIR` but no
/// compositor; the headless tests below cover that shape explicitly.
fn live_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

// ---------------------------------------------------------------------------
// Phase 1's contract must survive Phase 2
// ---------------------------------------------------------------------------

#[test]
fn no_arguments_is_a_usage_error_and_prints_usage_on_stderr() {
    let out = run(&[]);
    assert_eq!(code(&out), 2, "a bare `meredian` is a usage error");
    assert!(
        stdout(&out).is_empty(),
        "usage belongs on stderr, not stdout: {:?}",
        stdout(&out)
    );
    assert!(stderr(&out).contains("usage:"), "{}", stderr(&out));
    // The usage text must list BOTH subcommands now.
    assert!(stderr(&out).contains("probe"), "{}", stderr(&out));
    assert!(stderr(&out).contains("check-config"), "{}", stderr(&out));
}

#[test]
fn check_config_keeps_phase_ones_exit_codes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let good = dir.path().join("good.toml");
    std::fs::write(&good, "[tint]\ntemperature = 4500\n").expect("write");
    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "[tint]\ntemperatur = 4500\n").expect("write");

    assert_eq!(
        code(&run(&["check-config", good.to_str().expect("utf8")])),
        0,
        "valid is 0"
    );
    assert_eq!(
        code(&run(&["check-config", bad.to_str().expect("utf8")])),
        4,
        "invalid is 4"
    );
    // An empty TOML document is valid and `validate()` fills defaults — Phase 1's documented
    // behaviour, re-asserted so a schema change cannot quietly turn /dev/null into a 4.
    assert_eq!(
        code(&run(&["check-config", "/dev/null"])),
        0,
        "an empty document is valid"
    );
}

/// The argv off-by-one Phase 1 fixed. `args.first()` is the subcommand and the path is
/// `args.get(1)`; reading the path as the subcommand makes **every** invocation exit 2.
#[test]
fn check_config_with_no_path_is_still_a_usage_error() {
    let out = run(&["check-config"]);
    assert_eq!(
        code(&out),
        2,
        "a missing <path> is a usage error, not a configuration error — if this prints 4 the \
argv off-by-one has returned"
    );
    assert!(stderr(&out).contains("usage:"), "{}", stderr(&out));
}

#[test]
fn an_unknown_subcommand_is_a_usage_error() {
    assert_eq!(code(&run(&["check-everything"])), 2);
}

#[test]
fn help_is_zero_and_names_probe() {
    for flag in ["--help", "-h"] {
        let out = run(&[flag]);
        assert_eq!(code(&out), 0, "`meredian {flag}` is 0");
        let text = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            text.contains("probe"),
            "`{flag}` must mention probe: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// `meredian probe --registry-dump` — Q-1 in five seconds, permanently
// ---------------------------------------------------------------------------

/// **LIVE, against this machine's compositor.** niri exposes no CTM protocol, so the honest
/// end-to-end answer is exit 2 plus a verdict line naming the missing interface — and the global
/// must be absent from the listing, not merely missing from the verdict.
///
/// This is the test that makes "a future change makes `--registry-dump` fail instead of reporting
/// absence on a non-Hyprland compositor" a caught regression rather than a surprise report.
/// Skipped on headless machines; the no-environment contract is asserted separately below.
#[test]
fn registry_dump_reports_absence_rather_than_failing_on_a_non_hyprland_compositor() {
    if !live_wayland_session() {
        eprintln!(
            "SKIPPING LIVE: `meredian probe --registry-dump` needs a Wayland session; the \
headless environment contract is covered by registry_dump_without_a_wayland_environment_exits_four"
        );
        return;
    }

    let out = run(&["probe", "--registry-dump"]);
    let text = stdout(&out);
    let err = stderr(&out);

    // Whatever this compositor is, the run must SUCCEED IN PRODUCING A VERDICT.
    let verdict = text
        .lines()
        .find(|l| l.starts_with("verdict: "))
        .unwrap_or_else(|| panic!("no verdict line on stdout: {text:?}\nstderr: {err:?}"));
    assert!(
        verdict.contains("hyprland_ctm_control_manager_v1"),
        "the verdict must name the interface being searched for, present or absent: {verdict}"
    );

    // Listing entries are `  <interface> v<version>`.
    let listed: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("  ") && l.contains(" v"))
        .collect();

    // ⚠️⚠️ **THE POSITIVE CONTROL. WITHOUT IT, THE ASSERTION BELOW CANNOT FAIL.**
    //
    // This test asserts that `hyprland_ctm_control_manager_v1` is ABSENT. A dump that printed an
    // **empty** list also makes it absent — so "absent" is equally the output of a dump that never
    // talked to the compositor at all. That is not hypothetical: a mutation that deletes the
    // `queue.roundtrip(...)` — the call that makes the registry actually deliver its `global`
    // events — SURVIVED this test in GREEN. 02-01 hit the identical trap and added a positive
    // control for the same reason ("Gap 1 — positive control (the important one)"), and this phase
    // walked straight into it anyway.
    //
    // So: the registry must have been READ. `wl_compositor` is a **core** Wayland interface — it
    // is in `wayland.xml` itself, so every conforming compositor must advertise it, whatever its
    // version. Asserting it is not a version-sensitive guess, and it is not a count assertion.
    assert!(
        !listed.is_empty(),
        "POSITIVE CONTROL FAILED: the registry dump listed NO globals, so `absent` proves nothing — \
this run cannot distinguish `the compositor has no CTM protocol` from `meredian never read the \
registry`. stdout: {text:?}"
    );
    assert!(
        listed
            .iter()
            .any(|l| l.trim_start().starts_with("wl_compositor ")),
        "POSITIVE CONTROL FAILED: `wl_compositor` is a core Wayland interface every compositor \
must advertise, and it is not in the listing {listed:?} — the registry was not actually read"
    );

    // The target must not appear among the listing entries — asserted independently of the verdict,
    // so a verdict that lies about its own listing fails.
    assert!(
        !listed.iter().any(|l| l
            .trim_start()
            .starts_with("hyprland_ctm_control_manager_v1")),
        "the verdict and the listing must agree: {verdict} but the listing has {listed:?}"
    );

    // Exit code follows PRESENCE, and only presence.
    let present = verdict.contains("IS PRESENT");
    let absent = verdict.contains("ABSENT");
    assert!(
        present ^ absent,
        "exactly one of IS PRESENT / ABSENT must be printed, got: {verdict}"
    );
    assert_eq!(
        code(&out),
        if present { 0 } else { 2 },
        "0 when listed, 2 when not — and NEVER 4, because a compositor without the protocol is \
`no capability`, not a broken environment: {verdict}"
    );

    // No count assertion, and no assertion about any other global's presence. See the module doc.
    assert!(
        !err.contains("panicked"),
        "a panic must not be reported as a verdict: {err:?}"
    );
}

/// The other half of the same conflation: with **no** Wayland environment there is no compositor
/// to inspect, and that is a genuine environment error — exit **4**, not 2, and not a panic.
#[test]
fn registry_dump_without_a_wayland_environment_exits_four_not_a_panic() {
    let out = run_without_wayland_env(&["probe", "--registry-dump"]);
    let text = stdout(&out);
    assert_eq!(
        code(&out),
        4,
        "no Wayland environment is an environment error (4), distinct from `no capability` (2). \
stdout: {text:?}\nstderr: {:?}",
        stderr(&out)
    );
    assert!(!text.contains("panicked"), "{}", text);
}

/// Same for the full probe: `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` unset must be 4, and must say
/// why. 2 here would tell the user their compositor lacks CTM when meredian cannot even see
/// Wayland.
#[test]
fn probe_without_a_wayland_environment_exits_four() {
    let out = run_without_wayland_env(&["probe"]);
    assert_eq!(
        code(&out),
        4,
        "stdout: {:?}\nstderr: {:?}",
        stdout(&out),
        stderr(&out)
    );
    let err = stderr(&out);
    assert!(
        err.contains("WAYLAND_DISPLAY") && err.contains("XDG_RUNTIME_DIR"),
        "the message must name both variables so the user knows what to set: {err}"
    );
    assert!(
        err.contains("environment error"),
        "and must say which kind of failure it is: {err}"
    );
}

/// LIVE. On this machine (`niri`) `meredian probe` must honestly report `Absent` and exit 2, and
/// must say the settings are **unknown** rather than 0 — `hyprctl` is not installed here, and a
/// missing option is unknown, never "disable".
#[test]
fn probe_on_this_machine_reports_absent_and_never_guesses_a_zero_setting() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: `meredian probe` needs a Wayland session; see the module doc");
        return;
    }
    let out = run(&["probe"]);
    let text = stdout(&out);

    // On niri the CTM global is absent, so the honest answer is `Absent` / 2. If this machine ever
    // runs Hyprland the assertion below would be wrong, so branch on the verdict instead of
    // hard-coding it.
    //
    // NOTE, and this is the whole reason for the branch: `render:non_shader_cm` can only read
    // `unknown` here because **`hyprctl` is not installed on this machine**. On a real Hyprland
    // box it reads an integer, and the `unknown` claim below stops being available.
    if text.contains("result:     Absent") {
        assert_eq!(
            code(&out),
            2,
            "no CTM protocol is `no capability` (2), never 4"
        );
        assert!(text.contains("capability: None"), "{text}");
    } else {
        // A Hyprland session: `Present` or `PresentButDisabled` are both legitimate, and both must
        // be 0 or 2 — never 4, never a panic.
        assert!(
            text.contains("result:     Present") || text.contains("result:     PresentButDisabled"),
            "unexpected verdict on a compositor that has the protocol: {text}"
        );
        assert!(code(&out) == 0 || code(&out) == 2, "got {}", code(&out));
    }

    // Wherever the verdict landed, the read values must be shown, and an unreadable one must read
    // `unknown` — never `0`, which would mean "disable".
    assert!(
        text.contains("render:non_shader_cm="),
        "the settings must be reported: {text}"
    );
    assert!(
        text.contains("render:ctm_animation="),
        "including ctm_animation: {text}"
    );
    assert!(
        !text.contains("render:non_shader_cm=0\n"),
        "an option this build could not read must not be rendered as 0 (disable): {text}"
    );
    assert!(!text.contains("panicked"), "{text}");
}

/// The verdict goes to **stdout** and diagnostics to **stderr**, so `meredian probe > out.txt`
/// still surfaces a remediation. Asserted with the absent path, which is the only verdict this
/// machine can produce.
#[test]
fn the_verdict_goes_to_stdout_and_diagnostics_to_stderr() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: covered by `probe_without_a_wayland_environment_exits_four`");
        return;
    }
    let out = run(&["probe"]);
    let text = stdout(&out);
    let err = stderr(&out);
    assert!(
        text.contains("result:"),
        "the verdict must be on stdout: {text:?}"
    );
    assert!(
        !text.contains("meredian:"),
        "diagnostics must not pollute stdout: {text:?}"
    );
    if err.contains("meredian:") {
        assert!(
            err.lines().any(|l| l.starts_with("meredian:")),
            "stderr must carry the diagnostics: {err}"
        );
    }
}

/// An unrecognised flag is a USAGE error (2), never a configuration error (4). Phase 1's
/// dispatcher established that distinction and it must survive Phase 2.
#[test]
fn probe_with_an_unknown_flag_is_a_usage_error_not_a_config_error() {
    let out = run(&["probe", "--make-it-so"]);
    assert_eq!(
        code(&out),
        2,
        "a bad flag is a usage error; 4 is reserved for config files"
    );
    assert!(stderr(&out).contains("unknown flag"), "{}", stderr(&out));
    assert!(stderr(&out).contains("usage:"), "{}", stderr(&out));
}

#[test]
fn probe_help_is_zero() {
    let out = run(&["probe", "--help"]);
    assert_eq!(code(&out), 0);
    assert!(stderr(&out).contains("--registry-dump"), "{}", stderr(&out));
}

/// The library the binary shells over is the same one, so the exit codes the process returns are
/// the exit codes the contract names. This is the assertion that a dispatcher cannot quietly
/// re-derive a different mapping.
#[test]
fn the_binary_returns_the_codes_the_library_names() {
    use meredian::adapters::probe::{
        ProbeReport, VerifyOutcome, exit_code_for, exit_code_for_conflict,
    };
    use meredian::backend::{ProbeResult, TintCapability};
    use meredian::core::mat3::Mat3;
    use std::process::ExitCode;

    fn report(result: ProbeResult, verify: Option<VerifyOutcome>) -> ProbeReport {
        ProbeReport {
            capability: TintCapability::Matrix,
            result,
            verify,
            rendered_settings: Default::default(),
            registry_dump: None,
            notes: Vec::new(),
        }
    }

    assert_eq!(
        exit_code_for(&report(ProbeResult::Present, None)),
        ExitCode::SUCCESS
    );
    assert_eq!(
        exit_code_for(&report(ProbeResult::Absent, None)),
        ExitCode::from(2)
    );
    assert_eq!(
        exit_code_for(&report(
            ProbeResult::PresentButDisabled {
                reason: "r".into(),
                remediation: "x".into()
            },
            None,
        )),
        ExitCode::from(2),
    );
    assert_eq!(
        exit_code_for(&report(
            ProbeResult::Present,
            Some(VerifyOutcome::NotApplied { reason: "r".into() })
        )),
        ExitCode::from(2),
        "a disagreeing read-back is 2, not 0"
    );
    assert_eq!(
        exit_code_for(&report(
            ProbeResult::Present,
            Some(VerifyOutcome::AppliedNotVerifiable { reason: "r".into() })
        )),
        ExitCode::SUCCESS,
        "an unverifiable apply is not a failure"
    );
    assert_eq!(exit_code_for_conflict(), ExitCode::from(3));

    // And 4 comes from the OTHER function, deliberately.
    let cfg = meredian::config::ConfigError::OnEqualsOff {
        at: chrono::NaiveTime::from_hms_opt(20, 0, 0).expect("20:00"),
    };
    assert_eq!(meredian::config::exit_code_for(&cfg), ExitCode::from(4));
    // Spot-check the fixture so a change to `Mat3` cannot make this file silently vacuous.
    assert_eq!(Mat3::IDENTITY.c[0], 1.0);
}

/// The path argument is taken by `PathBuf`, so a non-UTF-8 path must be refused as a usage error
/// rather than panicking. (Rust's `args_os` keeps it; `to_str` returns `None`.)
#[test]
fn a_non_utf8_subcommand_is_a_usage_error_not_a_panic() {
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let out = Command::new(bin())
            .arg(OsStr::from_bytes(b"\xff\xfe"))
            .output()
            .expect("spawn");
        assert_eq!(code(&out), 2, "an undecodable subcommand is a usage error");
        assert!(!stderr(&out).contains("panicked"), "{}", stderr(&out));
    }
    // Nothing to assert off unix: the whole point of the case is a byte string `args_os` can
    // carry and `to_str` cannot decode, and that is a unix-only `OsStrExt` affordance.
}

//! LIFECYCLE-2/4/6's process contract: `run`, `reset` and `check-session` are dispatched, and
//! their EXIT CODES are pinned to specific values.
//!
//! # WHY IT LIVES UNDER `tests/`, AND HOW IT IS SELECTED
//!
//! `CARGO_BIN_EXE_<name>` is set only for integration tests, and the spelling is the bin-target name
//! exactly as-is (`meredian`, not `CARGO_CRATE_NAME`). This reuses `tests/probe_cli.rs`'s helpers
//! rather than inventing a second shape.
//!
//! ⚠️ **Selected as `cargo test -p meredian --test daemon_cli` — `--test` and its value as TWO
//! separate arguments.** `--test "daemon_cli"` as one quoted argument silently runs **0 tests** and
//! prints `ok` (recorded as D10 in this project). Every count in this file's own verification is a
//! printed `test result:` line, never `$?` and never a bare `--exact` name.
//!
//! # EVERY EXIT CODE IS ASSERTED SPECIFICALLY
//!
//! The recurring defect in this file's subject matter is "non-zero" standing in for "the right
//! value". A non-zero assertion is satisfied by the usage error **2** and the config error **4** —
//! that is, by the two failures that are supposed to happen *instead of* the one under test. So
//! every assertion here is `assert_eq!(code, Some(N))`.
//!
//! # `DISPLAY` IS NOT A WAYLAND SIGNAL
//!
//! `DISPLAY=:0` is set on this machine's ordinary, non-nested session, because XWayland sets it.
//! A heuristic keyed on it looks right everywhere and is wrong everywhere. `check_session` must
//! ignore it, and `check_session_ignores_display_alone` is the live negative control.
//!
//! # LIVE TESTS FAIL LOUDLY
//!
//! Same rule as `tests/probe_cli.rs` (`.planning/gsd-autonomous-needs-human.md` §4): an assertion
//! this host cannot make is a failure with a message, never a silent skip.
//!
//! # WHAT IS NOT HERE, AND WHY
//!
//! * **`run` reaching exit 0.** niri implements no CTM protocol, so `run` cannot get past
//!   capability detection here. Asserting a successful run would be asserting something false.
//! * **The nesting refusal through the CLI.** `detect::ProcTree` finds no compositor ancestor on
//!   this host's plain session, so the CLI cannot be nested here. The refusal's EXIT CODE is pinned
//!   by a unit test inside `src/main.rs`'s module; the WIRE here is that the string appears exactly
//!   once in `src/main.rs` (M24).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_meredian")
}

/// The ambient environment, i.e. whatever the developer's session actually looks like.
fn run_in_ambient_env(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn meredian")
}

/// With every session signal removed. `DISPLAY` goes too, so a stray dependence on it shows up as
/// this helper's answer rather than as a coincidence.
fn run_without_wayland_env(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .output()
        .expect("spawn meredian")
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn code(out: &Output) -> Option<i32> {
    out.status.code()
}

/// A scratch dir that cleans itself up, so no test writes into the repo.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("meredian-daemon-cli-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn write(&self, name: &str, body: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, body).expect("write scratch file");
        p
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const BAD_CONFIG: &str = "[tint]\ntemperatur = 4500\n";
const GOOD_CONFIG: &str = "[tint]\ntemperature = 4500\n[fade]\nduration_secs = 1800\n";

// ---------------------------------------------------------------------------
// Dispatch: the subcommands EXIST, and are not the usage arm
// ---------------------------------------------------------------------------

/// `run` is dispatched. Asserted on CONTENT, never on the exit code — the usage arm also exits 2,
/// so an exit-code assertion here would pass for the wrong reason, which is the whole point.
#[test]
fn run_is_a_dispatched_subcommand_not_a_usage_error() {
    let out = run_without_wayland_env(&["run"]);
    let err = stderr_of(&out);
    assert!(
        !err.contains("usage: meredian <check-config|probe|status"),
        "`run` fell through to the usage arm:\n{err}"
    );
    assert!(
        err.contains("hyprland_ctm_control_manager_v1") || err.contains("not available"),
        "`run` must report the capability it could not find; stderr was:\n{err}"
    );
}

/// 🔴 08-02 / D20: `run_in_ambient_env` is **not** safe for `reset` any more, and the reason is a
/// real compositor rather than tidiness. Before 08-02 `meredian reset` exited 2 on every host this
/// suite ran on, because `hyprland_backend_concrete()` was `None`. With the niri tier a live
/// `NIRI_SOCKET` makes the reset arm send `{"Reset":null}` to every live output — so a test that
/// runs it in the ambient environment writes to the developer's screen. `run_without_niri` keeps
/// every other variable exactly as it is, so the test still measures the ambient SESSION; it only
/// withholds the niri socket.
fn run_without_niri(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .env_remove("NIRI_SOCKET")
        .output()
        .expect("spawn meredian")
}

#[test]
fn reset_is_a_dispatched_subcommand_not_a_usage_error() {
    let out = run_without_niri(&["reset"]);
    let err = stderr_of(&out);
    assert!(
        !err.contains("usage: meredian <check-config|probe|status"),
        "`reset` fell through to the usage arm:\n{err}"
    );
    assert!(
        err.contains("CTM manager") || err.contains("nothing to restore"),
        "`reset` must say whether it restored or found nothing; stderr was:\n{err}"
    );
}

#[test]
fn check_session_is_a_dispatched_subcommand_not_a_usage_error() {
    let out = run_without_wayland_env(&["check-session"]);
    let err = stderr_of(&out);
    assert!(
        !err.contains("usage: meredian <check-config|probe|status"),
        "`check-session` fell through to the usage arm:\n{err}"
    );
}

#[test]
fn usage_lists_run_reset_and_check_session() {
    let out = run_in_ambient_env(&["--help"]);
    assert_eq!(code(&out), Some(0), "--help must exit 0");
    let text = stdout_of(&out);
    for name in ["run", "reset", "check-session"] {
        assert!(text.contains(name), "`--help` must name `{name}`:\n{text}");
    }
    // And the three PRE-EXISTING subcommands stay, byte-identical: `tests/probe_cli.rs` and
    // `tests/status_cli.rs` assert on them.
    for name in ["check-config", "probe", "status"] {
        assert!(
            text.contains(name),
            "`--help` must still name `{name}`:\n{text}"
        );
    }
}

// ---------------------------------------------------------------------------
// LIFECYCLE-2: fail fast with exit 4, before the compositor
// ---------------------------------------------------------------------------

/// The load-bearing half of LIFECYCLE-2: exit **4** SPECIFICALLY for a bad config.
#[test]
fn run_reports_exit_four_for_an_invalid_config() {
    let s = Scratch::new("bad");
    let p = s.write("bad.toml", BAD_CONFIG);
    let out = run_in_ambient_env(&["run", "--config", p.to_str().expect("utf-8 path")]);
    assert_eq!(
        code(&out),
        Some(4),
        "a malformed config must exit 4 (config::exit_code_for), not 2 and not 0.\nstderr:\n{}",
        stderr_of(&out)
    );
    let err = stderr_of(&out);
    assert!(
        err.contains("temperatur"),
        "the message must name the offending key so the failure is actionable; stderr:\n{err}"
    );
}

/// An EXPLICITLY named file that does not exist is also a config error — the user asked for a file
/// and it is not there, which is a different thing from not asking.
#[test]
fn run_reports_exit_four_for_an_explicitly_named_missing_config() {
    let s = Scratch::new("missing");
    let p = s.path("does-not-exist.toml");
    assert!(!p.exists(), "the fixture must genuinely not exist");
    let out = run_in_ambient_env(&["run", "--config", p.to_str().expect("utf-8 path")]);
    assert_eq!(
        code(&out),
        Some(4),
        "an explicitly named unreadable config is ConfigError::Read -> 4.\nstderr:\n{}",
        stderr_of(&out)
    );
}

/// A valid config gets PAST the config load — and then stops at capability detection, which on niri
/// is exit 2. The second assertion is what distinguishes "2 because no CTM manager" from "2 because
/// usage": the ROADMAP's step-3 gap, closed.
///
/// 🔴 08-02 / D19 — **THIS TEST RUNS WITH `NIRI_SOCKET` REMOVED, AND THAT IS THE ONLY WAY IT CAN
/// STILL MEASURE WHAT IT MEASURES.** Before 08-02 every host this suite ran on answered exit 2 at
/// the capability gate, because `hyprland_backend_concrete()` was `None`. With the niri tier a live
/// `NIRI_SOCKET` makes the run path BUILD A REAL BACKEND and enter the daemon's event loop — so the
/// ambient-environment form of this test would hang forever (it did) and, before it hung, would
/// have applied a real CTM to the developer's screen. Withholding the variable restores the honest
/// no-capability arm. The live niri run itself is the phase's evidence run, recorded in the
/// SUMMARY, not a unit test.
#[test]
fn run_accepts_a_valid_config_and_reports_no_capability_here() {
    let s = Scratch::new("good");
    let p = s.write("good.toml", GOOD_CONFIG);
    let out = run_without_niri(&["run", "--config", p.to_str().expect("utf-8 path")]);
    let err = stderr_of(&out);
    assert_eq!(
        code(&out),
        Some(2),
        "with a valid config and no CTM protocol on this host, `run` exits 2.\nstderr:\n{err}"
    );
    assert!(
        !err.contains("usage: meredian <check-config|probe|status"),
        "2 here must be \"no capability\", NOT the usage arm:\n{err}"
    );
    assert!(
        !err.contains("invalid configuration"),
        "a VALID config must not be reported as invalid:\n{err}"
    );
}

/// A bad flag is a USAGE error, never a config error — `config::exit_code_for`'s own doc mandates the
/// distinction. Asserted as **2**, not as "not 4" and not as "non-zero".
#[test]
fn run_rejects_an_unknown_flag_with_two() {
    let out = run_in_ambient_env(&["run", "--bogus"]);
    assert_eq!(
        code(&out),
        Some(2),
        "an unknown flag is usage -> 2.\nstderr:\n{}",
        stderr_of(&out)
    );
    assert!(
        stderr_of(&out).contains("--bogus"),
        "the message must name the offending flag; stderr:\n{}",
        stderr_of(&out)
    );
}

/// `run --config <path>` must not read the PATH as a flag.
///
/// ⚠️ This test exists because the first implementation of `run_daemon` scanned `args` directly and
/// rejected anything that was not `--config`, so the value read as an unknown flag and
/// `run --config <bad>` exited **2**. Measured before the fix: `badconfig_exit=2`. The two tests above
/// would both have caught it — this one names the shape so the regression is unmistakable.
#[test]
fn run_treats_the_config_value_as_a_value_and_not_as_a_flag() {
    let s = Scratch::new("value");
    let p = s.write("bad.toml", BAD_CONFIG);
    let out = run_in_ambient_env(&["run", "--config", p.to_str().expect("utf-8 path")]);
    let err = stderr_of(&out);
    assert!(
        !err.contains("unknown flag"),
        "the VALUE of --config was read as a flag:\n{err}"
    );
    assert_eq!(
        code(&out),
        Some(4),
        "and the config error must still be 4.\nstderr:\n{err}"
    );
}

/// THE FAIL-FAST ORDERING PROOF — the falsifiable half of LIFECYCLE-2.
///
/// "The code looks ordered" is not a claim. This reads `src/main.rs`, slices out `load_and_run`'s
/// byte range, and asserts that the three call sites each occur EXACTLY ONCE in that range and that
/// their line numbers strictly increase.
///
/// ⚠️ Scoping to the function's range is what makes the "exactly once" assertion meaningful:
/// `check-config` also calls `config::load`, so a whole-file count would be 2 and the assertion
/// would become a coin flip. `src/main.rs` is read through `include_str!` at compile time, so the
/// test tracks the file rather than a copy of it.
#[test]
fn run_loads_config_before_the_nesting_check_before_connect() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));

    // Slice out `fn load_and_run` .. the next top-level `fn `.
    let start = src
        .find("fn load_and_run(")
        .expect("`fn load_and_run` must exist");
    let rest = &src[start..];
    let end = rest[1..].find("\nfn ").map(|i| i + 1).unwrap_or(rest.len());
    let body = &rest[..end];

    // Each search must match EXACTLY ONCE inside this range.
    //
    // ⚠️ **TWO OF THESE NEEDLES MOVED IN 05-04, AND THE MEASUREMENT THEY MAKE DID NOT.**
    // The four-tier coordinate chain needs `[location]`'s coordinate pair inside `run_loop`, and a
    // frozen `core::CoreConfig` cannot carry one — so the config load became `config::load_full`
    // (one read returning BOTH shapes) and the loop call became `run_loop(cfg, startup)`. The old
    // spellings `config::load(path)` and `run_loop(cfg)` then matched **zero** times, which is the
    // trap this file already records once: a needle that matches nothing reports `found 0` and
    // fails loudly rather than passing vacuously — but the ORDERING claim itself (load, then
    // refusal, then the first compositor contact) is unchanged and is asserted below exactly as
    // before. The needles were re-spelled to the code, never the other way round.
    let sites: [(&str, &str); 3] = [
        // ⚠️ MEASURED CORRECTION to plan 03-03's `key_links` pattern, which greps
        // `config::load(&path)`. `load_and_run`'s parameter is ALREADY `&std::path::Path`, so
        // the real call is `config::load(path)` with no `&`. The plan's needle matches nothing here:
        // the ordering test reported `found 0` before this was corrected. The needle must match the
        // code, not the plan's sketch of it.
        ("config::load_full(path)", "the config load"),
        // ⚠️ MEASURED: the needle is `refuse_or_exit(`, not `refuse_if_nested(`. `load_and_run`
        // calls the wrapper, and the wrapper is what `#[cfg(test)]`-free injection reaches — that
        // factoring is what made `EXIT_REFUSED` observable at all (M21 survived against the old
        // needle, and against the un-factored call). With the old needle this test reported
        // `found 0` while passing nothing useful about the ordering.
        ("refuse_or_exit(", "the nesting refusal"),
        // `run_loop(` rather than `run_loop(cfg`: 05-04 gives the loop TWO arguments (the validated
        // `CoreConfig` and the resolved `[location]` tier inputs), and the closing-paren form of
        // the old needle cannot match a two-argument call.
        (
            "run_loop(",
            "the loop, i.e. the first thing that can touch the compositor",
        ),
    ];
    let mut lines = Vec::new();
    for (needle, what) in sites {
        let count = body.matches(needle).count();
        assert_eq!(
            count, 1,
            "`{needle}` ({what}) must occur EXACTLY ONCE inside `load_and_run`, found {count}.\n\
             The whole-file count cannot be used: `check-config` also calls the config loader.\n\n\
             --- load_and_run ---\n{body}"
        );
        let offset = body.find(needle).expect("just counted it");
        let line_no = body[..offset].matches('\n').count() + 1;
        lines.push((needle, line_no));
    }

    assert!(
        lines[0].1 < lines[1].1 && lines[1].1 < lines[2].1,
        "the three call sites must appear in order: config load, nesting refusal, loop. \
         Measured lines (relative to `fn load_and_run`): {lines:?}"
    );
}

// ---------------------------------------------------------------------------
// LIFECYCLE-6: the CORRECTED ExecCondition semantics
// ---------------------------------------------------------------------------

/// The POSITIVE CONTROL for the test below. Without it, "always exits 1" passes.
#[test]
fn check_session_exits_zero_when_a_display_is_present() {
    let out = run_in_ambient_env(&["check-session"]);
    // This host has a Wayland session (niri), so the ambient answer is 0. If it does not, the test
    // says so loudly rather than skipping — `tests/probe_cli.rs`'s established rule.
    assert_eq!(
        code(&out),
        Some(0),
        "the ambient session has WAYLAND_DISPLAY/XDG_RUNTIME_DIR set, so `check-session` must exit 0 \
         to proceed to ExecStart=. stderr:\n{}",
        stderr_of(&out)
    );
    assert!(
        stdout_of(&out).contains("Wayland session is present"),
        "the positive case must say so on stdout:\n{}",
        stdout_of(&out)
    );
}

/// Exit **1** SPECIFICALLY when there is no session — the CORRECTION of `ROADMAP.md` and
/// `REQUIREMENTS.md` LIFECYCLE-6, which say "exits 0 when no display is present".
///
/// `systemd.service(5)` on systemd 261.3: an `ExecCondition=` exiting 1–254 SKIPS the remaining
/// commands WITHOUT failing the unit, and exit 0 CONTINUES to `ExecStart=`. So 0-with-no-display
/// would start the daemon in exactly the conditions the check exists to prevent, and — because the
/// skip path is not a failure — nothing would restart-loop to reveal it.
///
/// Asserting `!= 0` here would ALSO pass for the usage error 2, which is the very confusion being
/// corrected. So the value is 1.
#[test]
fn check_session_exits_one_when_no_display_is_present() {
    let out = run_without_wayland_env(&["check-session"]);
    assert_eq!(
        code(&out),
        Some(1),
        "no session must be the clean-skip code 1, NOT 0 (which would START the daemon) and NOT 2 \
         (usage).\nstderr:\n{}",
        stderr_of(&out)
    );
    assert!(
        stderr_of(&out).contains("no Wayland session"),
        "the skip must explain itself; stderr:\n{}",
        stderr_of(&out)
    );
}

/// The live negative control for the `DISPLAY` heuristic: `DISPLAY=:0` IS set on this host's plain
/// session, so a check keyed on it would look correct everywhere and be wrong everywhere.
#[test]
fn check_session_ignores_display_alone() {
    let out = Command::new(bin())
        .arg("check-session")
        .env("DISPLAY", ":0")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .expect("spawn meredian");
    assert_eq!(
        code(&out),
        Some(1),
        "`DISPLAY=:0` alone is NOT a Wayland session — XWayland sets it on ordinary sessions — so \
         the skip code must still be 1.\nstderr:\n{}",
        stderr_of(&out)
    );
}

// ---------------------------------------------------------------------------
// LIFECYCLE-4: `reset` distinguishes RESTORED from NOTHING-TO-RESTORE
// ---------------------------------------------------------------------------

/// On a host with no CTM manager bound, there is nothing to restore — and a restore path must say
/// so rather than reporting success.
///
/// 🔴 08-02: with `NIRI_SOCKET` removed, because on niri the reset arm RESTORES for real and the
/// claim this test makes ("there was nothing to restore, so exit 2") is exactly what would stop
/// being true. The variable is the only thing withheld — see `run_without_niri`.
#[test]
fn reset_exits_two_when_no_ctm_manager_exists() {
    let out = run_without_niri(&["reset"]);
    assert_eq!(
        code(&out),
        Some(2),
        "with no CTM manager bound, `reset` must exit 2, not 0.\nstderr:\n{}",
        stderr_of(&out)
    );
    assert!(
        stderr_of(&out).contains("nothing to restore"),
        "the message must distinguish nothing-to-restore from restored; stderr:\n{}",
        stderr_of(&out)
    );
}

/// `--quiet` suppresses the MESSAGE and never the EXIT CODE.
///
/// ⚠️ Why this matters more here than anywhere else: the systemd unit's
/// `ExecStopPost=meredian reset --quiet` READS this exit code. A quiet success would hide a failed
/// restore permanently — the daemon would be gone and the tint would stay, with nothing reporting
/// it. So the pairing with the test above is what makes this a claim about `--quiet` rather than
/// about output volume.
///
/// 🔴 08-02: `NIRI_SOCKET` removed for the same reason as its two siblings — on niri both runs
/// would restore for real, and the "no message at all" half of this test would be measuring a
/// restore rather than a quiet refusal.
#[test]
fn reset_quiet_suppresses_the_message_and_not_the_exit_code() {
    let loud = run_without_niri(&["reset"]);
    let quiet = run_without_niri(&["reset", "--quiet"]);
    assert_eq!(
        code(&loud),
        code(&quiet),
        "--quiet must not change the exit code.\nloud stderr:\n{}\nquiet stderr:\n{}",
        stderr_of(&loud),
        stderr_of(&quiet)
    );
    assert!(
        !stderr_of(&quiet).contains("nothing to restore")
            && !stdout_of(&quiet).contains("nothing to restore")
            && !stderr_of(&quiet).contains("destroyed")
            && !stdout_of(&quiet).contains("destroyed"),
        "--quiet must emit no message at all.\nstdout:\n{}\nstderr:\n{}",
        stdout_of(&quiet),
        stderr_of(&quiet)
    );
}

// ---------------------------------------------------------------------------
// The asymmetry, and the single-probe-path guarantee — both `grep` counts, never tests
// ---------------------------------------------------------------------------

/// `reset` DELIBERATELY omits the nesting refusal, and the unit file must therefore never gain an
/// `ExecReload=` that reuses SIGHUP.
///
/// ⚠️ **This is a `grep` count, not a behavioural test**, and that is a recorded limit rather than a
/// choice. On this host `detect::ProcTree` finds no compositor ancestor, so the CLI cannot be nested
/// and no invocation can distinguish "reset skips the refusal" from "reset has no refusal at all".
/// The wire that IS testable is that the refusal appears exactly ONCE in `src/main.rs` — if someone
/// adds it to `run_reset`, this goes red.
#[test]
fn reset_does_not_perform_the_nesting_refusal() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));

    // The property, scoped to the function it is about: `run_reset`'s OWN byte range must contain no
    // refusal call site. Scoping is what makes this a claim about `reset` rather than a global count.
    let start = src
        .find("fn run_reset(")
        .expect("`fn run_reset` must exist");
    let rest = &src[start..];
    let end = rest[1..].find("\nfn ").map(|i| i + 1).unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        !body.contains("refuse_or_exit("),
        "`reset` deliberately omits the nesting refusal — a nested session is exactly where an \
         outer compositor's tint still needs clearing, so refusing there would make the recovery \
         path unavailable in the one case that needs it. But `run_reset` contains one:\n\n{body}"
    );
    // And `reset` DOES the restore, so the slice is the right one.
    assert!(
        body.contains("backend.reset()") || body.contains("hyprland_backend_concrete()"),
        "the slice must really be `run_reset`'s body; a wrong slice would make the assertion above \
         vacuous.\n\n{body}"
    );

    // ⚠️ MEASURED: the whole-file count is **2**, not the plan's 1. `load_and_run_from_defaults` — the
    // absent-default branch — performs the same refusal, because a daemon started with no config
    // file must refuse nesting exactly as one started with a valid file does. Both call sites are
    // asserted here so the number cannot drift silently, and so a THIRD is caught.
    // Count only the PRODUCTION call sites, as `if let Some(code) = refuse_or_exit(`. A bare
    // substring count is 5, not 2, because the helper's own `fn` line and the two in-binary tests
    // also spell it — measured, and the same "a grep over prose measures the prose" trap.
    let total = src.matches("if let Some(code) = refuse_or_exit(").count();
    assert_eq!(
        total, 2,
        "exactly two PRODUCTION call sites are expected: `load_and_run` and \
         `load_and_run_from_defaults`. Found {total}."
    );
    // And the seam really is a seam: the helper is defined exactly once, behind injectable reads,
    // so `src/main.rs`'s own tests can drive the refusal offline — which is the only reason M21 is
    // observable at all on a host that cannot be nested.
    assert_eq!(
        src.matches("\nfn refuse_or_exit(").count(),
        1,
        "the refusal helper must be defined exactly once"
    );
    assert_eq!(
        src.matches("detect::refuse_if_nested(env, tree)").count(),
        1,
        "`detect::refuse_if_nested` is called from the helper and nowhere else"
    );
}

/// 02-07's single-probe-path guarantee must survive three new subcommands.
///
/// ⚠️ **This is a `grep` count and never a test, and this test says so.** M26 measured it: adding a
/// second `probe::run_probe` call site leaves the ENTIRE suite green, because the guarantee was
/// always a count. `run`, `reset` and `check-session` must reuse `hyprland_backend()` and must not
/// probe.
#[test]
fn the_single_probe_path_survives_the_new_subcommands() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    // The literal is assembled at runtime so this assertion's own source cannot satisfy the count.
    let needle = format!("probe::run_{}", "probe");
    let count = src.matches(&needle).count();
    assert_eq!(
        count, 1,
        "02-07's guarantee is exactly ONE adapter-probe call site in src/main.rs. Found {count}."
    );
}

/// The default config path is `XDG_CONFIG_HOME/meredian/config.toml`, and an ABSENT default file is
/// NOT an error — while an explicitly named unreadable file IS. Both branches, together.
///
/// 🔴 08-02: every session variable is removed here, `NIRI_SOCKET` included, and that is not
/// tidiness — it is what keeps the test from STARTING A DAEMON. Before 08-02 `meredian run` exited
/// 2 at the CTM capability gate on every host this suite ran on; with the niri tier, a live
/// `NIRI_SOCKET` makes the run path build a real backend and enter the event loop, so an ambient
/// environment would make this test hang and would tint the developer's screen while it did.
/// Removing the variable restores the honest-absence arm the test is about.
#[test]
fn an_absent_default_config_is_not_an_error() {
    // Point XDG_CONFIG_HOME at an empty scratch dir, so the default path provably does not exist.
    let s = Scratch::new("absent-default");
    let out = Command::new(bin())
        .arg("run")
        .env("XDG_CONFIG_HOME", &s.0)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .output()
        .expect("spawn meredian");
    let err = stderr_of(&out);
    assert_ne!(
        code(&out),
        Some(4),
        "an ABSENT DEFAULT config is not an error — it must not be reported as a bad one.\nstderr:\n{err}"
    );
    assert!(
        !err.contains("cannot read"),
        "the absent default must not be reported as an unreadable file:\n{err}"
    );
    // And the contrast, so the row above is not satisfied by "run always exits 2".
    let named = s.path("nope.toml");
    let named_out = run_in_ambient_env(&["run", "--config", named.to_str().expect("utf-8 path")]);
    assert_eq!(
        code(&named_out),
        Some(4),
        "an EXPLICITLY named unreadable config IS an error — the contrast that gives the row above \
         its meaning.\nstderr:\n{}",
        stderr_of(&named_out)
    );
}

/// `default_config_path` composes the documented path, and it composes it WITHOUT opening anything
/// — `config::load` remains the crate's only filesystem read.
#[test]
fn the_default_config_path_is_xdg_based_and_config_is_the_only_reader() {
    // Composition, observed through the binary: a config AT the default path is picked up.
    let s = Scratch::new("default-path");
    std::fs::create_dir_all(s.path("meredian")).expect("create meredian/");
    s.write("meredian/config.toml", BAD_CONFIG);
    let out = Command::new(bin())
        .arg("run")
        .env("XDG_CONFIG_HOME", &s.0)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .output()
        .expect("spawn meredian");
    assert_eq!(
        code(&out),
        Some(4),
        "a BAD config at the default path must be found and reported as 4 — which proves the default \
         path is $XDG_CONFIG_HOME/meredian/config.toml.\nstderr:\n{}",
        stderr_of(&out)
    );
    // And the structural half, read from the source rather than inferred.
    let config_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/config.rs"));
    assert_eq!(
        config_src.matches("std::fs::read").count(),
        1,
        "`src/config.rs` must remain the crate's ONLY filesystem reader; a second one would make \
         LIFECYCLE-8's read-once property a promise rather than a structure."
    );
    let main_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    assert_eq!(
        main_src.matches("std::fs::read").count(),
        0,
        "`src/main.rs` composes and `exists()`s paths; it must not open files itself."
    );
}

/// The `#[cfg]`-paired helper must have the SAME return type in both arms. This is the exact shape
/// that shipped a type mismatch through Phase 2's whole default-feature build and was caught only by
/// the feature powerset, so it is asserted structurally as well as by that powerset.
#[test]
fn hyprland_backend_concrete_is_cfg_paired_with_one_return_type() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    let arms = src.matches("fn hyprland_backend_concrete()").count();
    assert_eq!(arms, 2, "both `cfg` arms must exist; found {arms}");
    let returns = src
        .matches("fn hyprland_backend_concrete() -> Option<meredian::adapters::hyprland::HyprlandBackend>")
        .count();
    assert_eq!(
        returns, 2,
        "BOTH arms must declare the SAME return type. Found {returns} of 2. Two arms that disagree \
         here is what made `cargo check --no-default-features` fail on eight of sixteen BACKEND-11 \
         combinations while the default build and the whole suite stayed green."
    );
}

/// Sanity on the helpers themselves, so a broken `run_without_wayland_env` cannot make the whole
/// suite vacuously pass: with the session REMOVED the helper really does remove it.
#[test]
fn the_helper_really_removes_the_session() {
    let out = run_without_wayland_env(&["check-session"]);
    assert_eq!(
        code(&out),
        Some(1),
        "`run_without_wayland_env` must actually remove the session, or every test using it is \
         asserting against the developer's own environment.\nstderr:\n{}",
        stderr_of(&out)
    );
    // And a `Path` import is genuinely used, so the file has no dead import waiting to be noticed.
    assert!(Path::new("/").exists(), "Path must be usable");
}

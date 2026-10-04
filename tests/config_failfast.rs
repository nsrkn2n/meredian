//! CORE-14 — the exit-code contract as a machine-checked test.
//!
//! This suite lives under `tests/`, not inline in `src/`, because
//! `CARGO_BIN_EXE_<name>` is set ONLY for integration tests and benchmarks. The
//! spelling is the bin target name exactly as-is: `meredian`, not
//! `CARGO_CRATE_NAME` (which would strip the hyphen).
//!
//! Uses `.code()`, NOT `std::os::unix::process::ExitStatusExt::exit_code()` — the
//! latter is Unix-only and would make this suite non-portable.

use std::path::Path;
use std::process::Command;

fn run_check_config(toml: &str) -> i32 {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.toml");
    std::fs::write(&path, toml).expect("write config");
    Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("check-config")
        .arg(&path)
        .status()
        .expect("spawn meredian")
        .code()
        .expect("exit code is always present on unix and windows")
}

#[test]
fn valid_config_exits_0() {
    assert_eq!(run_check_config("[tint]\ntemperature = 4500\n"), 0);
}

#[test]
fn unknown_key_exits_4() {
    assert_eq!(run_check_config("[tint]\ntemperatur = 4500\n"), 4);
}

#[test]
fn on_equals_off_exits_4() {
    assert_eq!(
        run_check_config("[schedule]\nmode = \"manual\"\non = \"20:00\"\noff = \"20:00\"\n"),
        4
    );
}

#[test]
fn on_less_than_off_is_accepted() {
    assert_eq!(
        run_check_config("[schedule]\nmode = \"manual\"\non = \"20:00\"\noff = \"07:00\"\n"),
        0
    );
}

#[test]
fn fade_below_10s_exits_4() {
    assert_eq!(run_check_config("[fade]\nduration_secs = 9\n"), 4);
}

#[test]
fn malformed_hhmm_exits_4() {
    assert_eq!(
        run_check_config("[schedule]\nmode = \"manual\"\non = \"8pm\"\noff = \"07:00\"\n"),
        4
    );
}

/// CORE-14's *"with a specific message"* claim, machine-checked.
///
/// Assert on the TWO substrings `"unknown field"` and ``"`temperatur`"``, never the
/// full string: the `expected one of …` tail is serde-version-dependent and would
/// break this test on an unrelated upgrade. Do **not** "tighten" it into a
/// whole-string comparison. Do **not** add a `"tint."` assertion — `toml` 1.1
/// renders the snippet and the serde line but does NOT prefix the key with its
/// table path. Asserting its ABSENCE is deliberate: it fails loudly if a future
/// `toml` release starts emitting one, so the change is noticed rather than
/// silently absorbed.
///
/// The library path is used rather than capturing the process's stderr: the binary
/// reaches this same function, and here the message is directly assertable.
#[test]
fn unknown_key_message_names_the_offending_key() {
    let err = meredian::config::parse_str("[tint]\ntemperatur = 4500\n", Path::new("<test>"))
        .expect_err("a misspelled key must be rejected");
    let msg = err.to_string();
    assert!(
        msg.contains("unknown field"),
        "message must classify the failure: {msg}"
    );
    assert!(
        msg.contains("`temperatur`"),
        "message must name the offending key, backticked: {msg}"
    );
    assert!(
        !msg.contains("tint."),
        "toml 1.1 does NOT render a dotted path; assert the absence so an upgrade \
         that adds one is noticed: {msg}"
    );
}

/// CORE-8: the curve is selectable from config, with these exact lowercase spellings.
/// The core enum variants are `Linear` / `Smoothstep`, so this is the assertion that
/// `CurveSection`'s `rename_all = "lowercase"` actually bridges the two — without it,
/// `curve = "smoothstep"` is a parse error and the requirement is unmet while every
/// other test still passes.
#[test]
fn curve_is_selectable_from_config() {
    assert_eq!(run_check_config("[fade]\ncurve = \"linear\"\n"), 0);
    assert_eq!(run_check_config("[fade]\ncurve = \"smoothstep\"\n"), 0);
}

#[test]
fn an_unknown_curve_spelling_exits_4() {
    assert_eq!(run_check_config("[fade]\ncurve = \"cubic\"\n"), 4);
}

#[test]
fn usage_error_is_2_not_4() {
    let code = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .status()
        .expect("spawn")
        .code()
        .expect("code");
    assert_eq!(
        code, 2,
        "a usage error is not a configuration error; 4 is reserved for config"
    );
}

/// `meredian check-config` with NO path is a usage error, not a config error. If the
/// binary ever falls back to an empty `PathBuf` here, `load` fails with
/// `ConfigError::Read` and the process exits 4 — the wrong code, reporting a bad
/// configuration when the user's actual mistake was a missing argument.
///
/// This has its OWN test because `usage_error_is_2_not_4` on its own covers only a
/// *bare* invocation and would still pass if the missing-argument path regressed.
#[test]
fn missing_path_argument_is_a_usage_error() {
    let code = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("check-config")
        .status()
        .expect("spawn meredian")
        .code()
        .expect("exit code is always present");
    assert_eq!(
        code, 2,
        "a missing <path> argument is a usage error, not a configuration error"
    );
}

/// A missing FILE is the opposite case and must stay distinguishable from a missing
/// ARGUMENT: `check-config /nope.toml` is a configuration error (4), because the user
/// did supply a path — a bad one. Together with
/// `missing_path_argument_is_a_usage_error` this pins both sides of the 2-vs-4 line.
#[test]
fn a_missing_file_is_a_config_error_not_a_usage_error() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("does-not-exist.toml");
    let code = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("check-config")
        .arg(&path)
        .status()
        .expect("spawn meredian")
        .code()
        .expect("exit code is always present");
    assert_eq!(
        code, 4,
        "a supplied-but-unreadable path is a configuration error, not a usage error"
    );
}

/// An unknown subcommand is a usage error. Guards against a future `_` arm that
/// grows a default-on behaviour instead of printing usage.
#[test]
fn an_unknown_subcommand_is_a_usage_error() {
    let code = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("check-everything")
        .arg("/tmp/whatever.toml")
        .status()
        .expect("spawn meredian")
        .code()
        .expect("exit code is always present");
    assert_eq!(code, 2, "an unrecognised subcommand is a usage error");
}
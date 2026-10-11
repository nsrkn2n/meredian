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

// ---------------------------------------------------------------------------
// LOCATION-6 tier 1 — `[location] lat` / `lon`, exit 4 with a message that names the rule.
//
// CORE-14's contract is checked through the BINARY here, as the whole file is: the library-level
// witnesses live in `src/config.rs`'s own test module, and this suite proves the exit code follows.
// ---------------------------------------------------------------------------

/// 🔴 **PLANTED POSITIVE.** A complete, in-range pair loads, so every rejection below is measured
/// against a validator that accepts — otherwise a validator that refused everything would pass them
/// all. `empty.schedule.mode == Auto` still holds, which is the old emptiness test's own property.
#[test]
fn a_complete_coordinate_pair_is_valid() {
    assert_eq!(
        run_check_config("[location]\nlat = 51.5074\nlon = -0.1278\n"),
        0,
        "a complete, in-range pair is a valid configuration"
    );
}

/// A HALF pair is exit 4: a half coordinate is how a silent wrong-place schedule starts.
#[test]
fn a_half_coordinate_pair_is_a_config_error() {
    for doc in [
        "[location]\nlat = 51.5074\n",
        "[location]\nlon = -0.1278\n",
    ] {
        assert_eq!(
            run_check_config(doc),
            4,
            "exactly one of lat/lon is a configuration error, not a default applied to the other: {doc:?}"
        );
    }
}

/// Out of range, in both directions, and non-finite. CORE-14: exit 4, never a silent clamp — core
/// owns *bands*, config owns *shape*.
#[test]
fn an_out_of_range_or_non_finite_coordinate_is_a_config_error() {
    for doc in [
        "[location]\nlat = 91\nlon = 0\n",
        "[location]\nlat = -90.1\nlon = 0\n",
        "[location]\nlat = 0\nlon = 181\n",
        "[location]\nlat = 0\nlon = -180.5\n",
        "[location]\nlat = nan\nlon = 0\n",
        "[location]\nlat = 0\nlon = inf\n",
    ] {
        assert_eq!(
            run_check_config(doc),
            4,
            "an unusable coordinate is rejected at load, so it can never reach core: {doc:?}"
        );
    }
}

/// 🔴 **THE BOUNDARIES THEMSELVES ARE LEGAL** — `|lat| ≤ 90` and `|lon| ≤ 180` inclusive. A station at
/// the pole is a place, and the polar policy exists precisely because such a place schedules.
#[test]
fn the_coordinate_boundaries_are_accepted() {
    assert_eq!(
        run_check_config("[location]\nlat = 90\nlon = -180\n"),
        0,
        "the poles and the antimeridian are coordinates, not errors"
    );
}

/// The MESSAGE names the key, the value and the legal range — CORE-14's "specific message" half,
/// which an exit code alone cannot witness.
#[test]
fn the_coordinate_error_message_names_the_key_value_and_range() {
    let err = meredian::config::parse_str(
        "[location]\nlat = 91\nlon = 0\n",
        Path::new("<test>"),
    )
    .expect_err("91 is not a latitude");
    let msg = err.to_string();
    assert!(
        msg.contains("lat"),
        "the message must name the offending key: {msg}"
    );
    assert!(
        msg.contains("91"),
        "…and the offending value: {msg}"
    );
    assert!(
        msg.contains("[-90, 90]"),
        "…and the legal range, so the fix is obvious: {msg}"
    );
}

/// A coordinates table and the acquisition thresholds in the SAME `[location]` table must coexist:
/// that is the ordinary real-world file, and the one-sided tests must not have made it illegal.
#[test]
fn coordinates_and_thresholds_coexist_in_one_table() {
    assert_eq!(
        run_check_config(
            "[location]\nlat = 51.5074\nlon = -0.1278\nmax_accuracy_m = 1500.0\nmax_jump_m = 25000.0\n"
        ),
        0
    );
}
// ---------------------------------------------------------------------------
// 05-06 / LOCATION-9 — the elevation overrides, through the REAL binary's exit code.
//
// `tests/location_elevation.rs` holds the library half (the mapper, the directionality, the polar
// interplay). This is the OTHER half: the exit code a USER sees, which is what "rejected with a
// specific message" means operationally — exit 4, never 0 and never a panic.
// ---------------------------------------------------------------------------

/// The legal set, as the user writes it: 4.5, 7.5, the two inclusive bounds, and a coordinate table
/// beside them. All exit 0.
#[test]
fn arbitrary_elevation_degrees_are_accepted() {
    for (key, value) in [
        ("elevation_high_deg", "4.5"),
        ("elevation_high_deg", "7.5"),
        ("elevation_high_deg", "-1.0"),
        ("elevation_high_deg", "18.0"),
        ("elevation_low_deg", "4.5"),
        ("elevation_low_deg", "-1.0"),
        ("elevation_low_deg", "18.0"),
    ] {
        assert_eq!(
            run_check_config(&format!("[location]\n{key} = {value}\n")),
            0,
            "{key} = {value} is inside the product bound and must load"
        );
    }
}

/// The default figure, written out, is the identity — it loads and behaves like omitting the key.
#[test]
fn the_default_elevation_figure_is_accepted_and_is_the_identity() {
    assert_eq!(
        run_check_config("[location]\nelevation_high_deg = 0.8333\nelevation_low_deg = 0.8333\n"),
        0
    );
}

/// …and so is the ABSENT key, which is the ordinary file and Phase 3's floor.
#[test]
fn absent_elevation_keys_stay_valid() {
    assert_eq!(run_check_config("[location]\n"), 0);
    assert_eq!(run_check_config(""), 0);
}

/// 🔴 **THE PLANNED CASES, THROUGH THE REAL BINARY: `18.001` and `-1.001` are exit 4.**
///
/// The plan's own list is "`-1.001`, `18.001`, `NaN`, `inf` rejected"; `NaN` and `inf` are library
/// cases asserted in `tests/location_elevation.rs` because TOML spells them `nan`/`inf` and the
/// subprocess path would need them written the same way — both halves are here rather than one.
#[test]
fn out_of_range_elevations_exit_4() {
    for (key, value) in [
        ("elevation_high_deg", "18.001"),
        ("elevation_high_deg", "-1.001"),
        ("elevation_high_deg", "90.0"),
        ("elevation_low_deg", "18.001"),
        ("elevation_low_deg", "-1.001"),
        ("elevation_low_deg", "-90.0"),
    ] {
        assert_eq!(
            run_check_config(&format!("[location]\n{key} = {value}\n")),
            4,
            "{key} = {value} is outside the bound and must be a LOAD-TIME error, not a clamp"
        );
    }
}

/// The non-finite spellings TOML accepts, through the same exit code.
#[test]
fn non_finite_elevations_exit_4() {
    for (key, value) in [
        ("elevation_high_deg", "nan"),
        ("elevation_high_deg", "inf"),
        ("elevation_high_deg", "-inf"),
        ("elevation_low_deg", "nan"),
        ("elevation_low_deg", "inf"),
    ] {
        assert_eq!(
            run_check_config(&format!("[location]\n{key} = {value}\n")),
            4,
            "{key} = {value} is not finite and must be rejected — a range test alone would accept it"
        );
    }
}

/// 🔴 **THE MESSAGE, ASSERTED ON THE LIBRARY SURFACE SO THE TEXT IS COMPARABLE.**
///
/// An exit code cannot say WHAT was wrong; CORE-14's "specific message" is the text, and this is
/// where it is pinned. The elevation keys must name the key, the value, the range, the default and
/// the sign convention.
#[test]
fn the_elevation_error_names_the_key_value_range_default_and_sign() {
    let err = meredian::config::parse_str(
        "[location]\nelevation_high_deg = 20.0\n",
        Path::new("<test>"),
    )
    .expect_err("20° is past astronomical twilight");
    let msg = err.to_string();
    for expected in [
        "elevation_high_deg",
        "20",
        "[-1, 18]",
        "0.8333",
        "BELOW",
        "ABOVE",
    ] {
        assert!(
            msg.contains(expected),
            "the rejection must name {expected:?}; got: {msg}"
        );
    }
}

/// An elevation override and the location thresholds and the coordinates all coexist: that is the
/// ordinary real-world file, and one-sided tests must not have made it illegal.
#[test]
fn elevations_coexist_with_coordinates_and_thresholds() {
    assert_eq!(
        run_check_config(
            "[location]\nlat = 51.5074\nlon = -0.1278\nmax_accuracy_m = 1500.0\n\
             max_jump_m = 25000.0\nelevation_high_deg = 6.0\nelevation_low_deg = 6.0\n"
        ),
        0
    );
}
// ---------------------------------------------------------------------------
// OUTPUTS-1 — the `[outputs]` include/exclude vocabulary, through the REAL binary's exit code.
//
// The library half (trim, dedup, first-seen order, the empty-string asymmetry) is in
// `src/config.rs`'s own test module. This is the OTHER half: the exit code a USER sees, which is
// what "validated in the existing error class" means operationally — exit 4, never 0 and never a
// panic, and always BEFORE any compositor contact (`src/main.rs`'s static error path).
// ---------------------------------------------------------------------------

/// 🔴 **PLANTED POSITIVE, and it carries the requirement's own headline.** A named `include` and
/// a named `exclude` both load, so every rejection below is measured against a validator that
/// accepts. Without it, a validator that refused every `[outputs]` document would pass them all.
#[test]
fn a_named_include_and_exclude_are_a_valid_configuration() {
    assert_eq!(
        run_check_config("[outputs]\ninclude = [\"eDP-1\", \"DP-1\"]\nexclude = [\"HDMI-A-1\"]\n"),
        0,
        "a well-formed selection is a valid configuration"
    );
    assert_eq!(
        run_check_config("[outputs]\ninclude = [\" DP-1 \", \"DP-1\"]\n"),
        0,
        "a padded entry is trimmed and a duplicate is deduplicated — neither is an error"
    );
}

/// 🔴 **THE EMPTY-INCLUDE RULE, AS AN EXIT CODE.** An absent `[outputs]` table, an empty table and
/// `include = []` are the SAME value, and all three mean "every output". The reading where an
/// empty list means *nothing* is the footgun the requirement names: it would leave every monitor
/// neutral with no error at all.
#[test]
fn an_empty_include_selects_every_output_and_is_not_an_error() {
    for doc in [
        "",
        "[outputs]\n",
        "[outputs]\ninclude = []\n",
        "[outputs]\nexclude = []\n",
        "[outputs]\ninclude = []\nexclude = [\"HDMI-A-1\"]\n",
    ] {
        assert_eq!(
            run_check_config(doc),
            0,
            "{doc:?} must be a valid configuration whose empty include means EVERY output"
        );
    }
}

/// An unknown key inside `[outputs]` is exit 4, and the message names the key — the SAME loud
/// static error class a misspelled `[tint]` key gets, not a new mechanism.
#[test]
fn an_unknown_outputs_key_is_a_config_error() {
    let err = meredian::config::parse_str(
        "[outputs]\ninclde = [\"DP-1\"]\n",
        Path::new("<test>"),
    )
    .expect_err("a misspelled key must be rejected");
    assert!(
        matches!(err, meredian::config::ConfigError::Parse { .. }),
        "the existing Parse class, not a new one: {err:?}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("unknown field"),
        "the message must classify the failure: {msg}"
    );
    assert!(
        msg.contains("`inclde`"),
        "the message must name the offending key: {msg}"
    );
    assert_eq!(
        run_check_config("[outputs]\ninclde = [\"DP-1\"]\n"),
        4,
        "and the exit code a user sees is the configuration one"
    );
}

/// A non-string entry is the same class: serde's type error, rendered with the file named.
/// `include = "DP-1"` (a bare string instead of an array) is the likeliest form of this mistake.
#[test]
fn a_non_string_entry_is_a_config_error() {
    for doc in [
        "[outputs]\ninclude = \"DP-1\"\n",
        "[outputs]\ninclude = [1]\n",
        "[outputs]\ninclude = [true]\n",
        "[outputs]\nexclude = [1.5]\n",
    ] {
        assert_eq!(
            run_check_config(doc),
            4,
            "{doc:?} must be rejected at load, never silently dropped"
        );
        let err = meredian::config::parse_str(doc, Path::new("<test>"))
            .expect_err("a non-string entry must be rejected");
        assert!(
            matches!(err, meredian::config::ConfigError::Parse { .. }),
            "{doc:?} must be the existing Parse class: {err:?}"
        );
    }
}

/// 🔴 **THE ASYMMETRY, AS AN EXIT CODE: an empty LIST is the default and an empty STRING is
/// rejected.** Asserted for BOTH keys — a rule implemented on `include` alone would leave
/// `exclude` quietly accepting a name that can match nothing.
#[test]
fn an_empty_string_entry_is_a_config_error_while_an_empty_list_is_the_default() {
    for doc in [
        "[outputs]\ninclude = [\"\"]\n",
        "[outputs]\ninclude = [\"   \"]\n",
        "[outputs]\ninclude = [\"DP-1\", \"\"]\n",
        "[outputs]\nexclude = [\"\"]\n",
        "[outputs]\nexclude = [\" \"]\n",
    ] {
        assert_eq!(
            run_check_config(doc),
            4,
            "an empty entry is a mistake the user must hear about: {doc:?}"
        );
    }
    // …while the same lists WITHOUT the empty entry are the default, and load.
    assert_eq!(run_check_config("[outputs]\ninclude = []\n"), 0);
    assert_eq!(run_check_config("[outputs]\nexclude = []\n"), 0);
}

/// The vocabulary reaches a caller that is NOT `check-config`: `parse_str_full` keeps it, because
/// `meredian run` needs it and `CoreConfig` is frozen and carries no such section.
#[test]
fn the_selection_survives_into_the_loaded_shape() {
    let loaded =
        meredian::config::parse_str_full("[outputs]\ninclude = [\"eDP-1\"]\n", Path::new("<test>"))
            .expect("a named include loads");
    assert!(!loaded.outputs.is_all(), "a named include is not the all-selection");
    assert_eq!(loaded.outputs.include, vec!["eDP-1"]);

    let defaults = meredian::config::parse_str_full("", Path::new("<test>"))
        .expect("no [outputs] table is valid");
    assert!(
        defaults.outputs.is_all(),
        "an absent table selects every output — the default, not an empty selection"
    );
}

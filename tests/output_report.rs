//! PHASE 6, plan 06-05 — OUTPUTS-6's report driven through its PUBLIC API.
//!
//! # WHAT THIS FILE PROVES, AND WHY IT IS SEPARATE FROM THE IN-MODULE TESTS
//!
//! `src/outputs.rs` owns the report as two pure functions — [`report_rows`] joins the resolved
//! set to the live enumeration, and [`render_report`] / [`render_report_json`] are the two views
//! of the same rows. This file pins them as a CONSUMER sees them: the columns a user reads, the
//! JSON a script parses, and the honesty rules the phase exists for.
//!
//! The fixtures are hand-built rather than lifted from the adapter, for the reason
//! `tests/output_selectors.rs` records: the shapes that matter — a below-v4 `Index` output, a
//! `BestEffort` output with a description and no name, a mirrored pair sharing a group — are
//! exactly the shapes no live compositor produces on request. The adapter-driven half (the
//! report over a real wire session, including the below-v4 one) lives in
//! `src/adapters/hyprland.rs`'s test module, where `FakeCompositor` is reachable; the key-link
//! in the plan names this file, and the measured reason it cannot be here is the harness's
//! `pub(crate) + #[cfg(test)]` visibility, recorded in `06-01-SUMMARY.md`.
//!
//! 🔴 **THIS FILE DOES NOT TOUCH A COMPOSITOR AND DOES NOT TINT ANYTHING.** The plan's own
//! human-only exit gate — `meredian outputs` cross-checked against `hyprctl monitors -j` on a
//! real Hyprland box — is recorded in `06-05-SUMMARY.md` rather than claimed here.

use meredian::backend::{OutputInfo, SelectorQuality};
use meredian::config::SelectionSet;
use meredian::outputs::{
    DEFAULT_NAME_WIDTH, OutputWarning, Resolution, WarningTarget, render_report,
    render_report_json, report_rows, resolve_set,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// One output by hand, with `bound_version` following the quality as production does
/// (`src/adapters/hyprland.rs`'s `rebuild_info`): a below-v4 bind cannot produce a name.
fn output(
    registry_name: u32,
    output_name: &str,
    description: &str,
    quality: SelectorQuality,
) -> OutputInfo {
    OutputInfo {
        registry_name,
        bound_version: match quality {
            SelectorQuality::Index => 3,
            _ => 4,
        },
        output_name: output_name.to_string(),
        description: description.to_string(),
        selector_quality: quality,
        // No mirror report unless a test says so — `None` means "not known to be mirrored".
        mirror_of: None,
    }
}

/// The host's own measured enumeration (three v4 outputs, all `Stable`) plus the two shapes
/// this host cannot produce: a `BestEffort` output whose name never arrived (selectable by its
/// description), and a below-v4 `Index` output (selectable only by its registry handle).
fn fixture() -> Vec<OutputInfo> {
    vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        output(3, "HDMI-A-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
        output(4, "DP-1", "AMD Radeon PRO WX 3200", SelectorQuality::Stable),
        output(
            5,
            "",
            "a description with no name",
            SelectorQuality::BestEffort,
        ),
        output(6, "", "", SelectorQuality::Index),
    ]
}

/// Resolve one selection against `outputs`, with a fresh warning machine (so a test that cares
/// only about rows cannot observe another test's latch).
fn resolve(selection: &SelectionSet, outputs: &[OutputInfo]) -> meredian::outputs::ResolvedSet {
    resolve_set(
        selection,
        outputs,
        &mut OutputWarning::new(),
        WarningTarget::Startup,
    )
}

/// The display name of one rendered row line: the first whitespace-delimited token, which is
/// what the NAME column's padding leaves at the start of every line.
fn line_token(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or("")
}

// ---------------------------------------------------------------------------
// Every live output, exactly once
// ---------------------------------------------------------------------------

/// The report's first promise: nothing live is invisible, and nothing is doubled.
#[test]
fn every_live_output_appears_exactly_once_in_enumeration_order() {
    let outputs = fixture();
    let rows = report_rows(&resolve(&SelectionSet::all(), &outputs), &outputs);

    assert_eq!(rows.len(), outputs.len(), "one row per live output");
    for (row, info) in rows.iter().zip(&outputs) {
        assert_eq!(
            row.registry_name, info.registry_name,
            "the enumeration's order is preserved, so two runs are diffable"
        );
    }

    // Exactly once, in the TEXT: each display name heads exactly one line.
    let text = render_report(&rows, DEFAULT_NAME_WIDTH);
    let data: Vec<&str> = text.lines().skip(1).collect();
    assert_eq!(
        data.len(),
        outputs.len(),
        "header plus one line per output:\n{text}"
    );
    let mut heads: Vec<&str> = data.iter().map(|l| line_token(l)).collect();
    heads.sort_unstable();
    heads.dedup();
    assert_eq!(
        heads.len(),
        outputs.len(),
        "no display name appears twice:\n{text}"
    );
}

/// The NAME column shows the compositor's own handle, and a below-v4 bind gets the registry
/// label — never a fabricated name. The fixture's `Index` output carries EMPTY strings in both
/// identity fields, so any name in its row would have been invented by the renderer.
#[test]
fn a_below_v4_output_shows_a_registry_name_and_never_a_fabricated_one() {
    let outputs = fixture();
    // A selection that leaves the Index output UNSELECTED, so its row reports the step its own
    // identity resolves by (`index`) rather than the set-entry provenance (`all`).
    let selection = SelectionSet {
        include: vec!["DP-1".to_string()],
        exclude: Vec::new(),
    };
    let rows = report_rows(&resolve(&selection, &outputs), &outputs);

    let index = rows
        .iter()
        .find(|r| r.registry_name == 6)
        .expect("the Index output is live and must be listed");
    assert_eq!(
        index.name, None,
        "no name event can arrive below wl_output v4"
    );
    assert_eq!(index.quality, SelectorQuality::Index);
    assert!(!index.selected, "this selection did not name it");
    assert_eq!(index.resolution, Resolution::ByIndex);
    assert!(
        rows.iter().all(|r| r.name.as_deref() != Some("")),
        "an empty string is not a name either: {:?}",
        rows.iter().map(|r| &r.name).collect::<Vec<_>>()
    );

    let text = render_report(&rows, DEFAULT_NAME_WIDTH);
    let line = text
        .lines()
        .find(|l| line_token(l) == "registry-6")
        .unwrap_or_else(|| panic!("the Index row must show registry-6:\n{text}"));
    assert!(
        line.contains("Index"),
        "its quality is reported verbatim:\n{text}"
    );
    assert!(
        line.contains("index"),
        "and the step that can answer for it:\n{text}"
    );
}

// ---------------------------------------------------------------------------
// The quality and resolved-by columns
// ---------------------------------------------------------------------------

/// Each selector goes through the chain and the row says WHICH step answered: a name, a
/// description, or the registry handle — the "check a name against what the compositor says"
/// half of OUTPUTS-6.
#[test]
fn the_resolved_by_column_matches_the_chain_step_that_answered() {
    let outputs = fixture();
    let cases = [
        ("DP-1", 4u32, Resolution::ByName),
        ("a description with no name", 5, Resolution::ByDescription),
        ("6", 6, Resolution::ByIndex),
    ];
    for (selector, registry, expected) in cases {
        let selection = SelectionSet {
            include: vec![selector.to_string()],
            exclude: Vec::new(),
        };
        let rows = report_rows(&resolve(&selection, &outputs), &outputs);
        let row = rows
            .iter()
            .find(|r| r.registry_name == registry)
            .unwrap_or_else(|| panic!("{selector:?} must select registry {registry}"));
        assert_eq!(row.resolution, expected, "selector {selector:?}");
        assert!(row.selected, "{selector:?} selected it");

        let word = match expected {
            Resolution::ByName => "name",
            Resolution::ByDescription => "description",
            Resolution::ByIndex => "index",
            other => panic!("the chain never answers {other:?} for a single selector"),
        };
        let text = render_report(&rows, DEFAULT_NAME_WIDTH);
        let display = row
            .name
            .clone()
            .unwrap_or_else(|| format!("registry-{}", row.registry_name));
        let line = text
            .lines()
            .find(|l| line_token(l) == display)
            .unwrap_or_else(|| panic!("{display} must be listed:\n{text}"));
        assert!(line.contains(word), "the row renders {word:?}:\n{text}");
    }
}

/// The quality column is the adapter's value, verbatim — all three tiers in one table.
#[test]
fn the_quality_column_reports_all_three_tiers_verbatim() {
    let outputs = fixture();
    let rows = report_rows(&resolve(&SelectionSet::all(), &outputs), &outputs);
    let text = render_report(&rows, DEFAULT_NAME_WIDTH);
    for word in ["Stable", "BestEffort", "Index"] {
        assert!(
            text.contains(word),
            "the quality column must carry {word}:\n{text}"
        );
    }
}

// ---------------------------------------------------------------------------
// Selection state and the mirror column
// ---------------------------------------------------------------------------

/// `selected` / `identity` per output, and a mirror's other half is marked `clone-group` — the
/// `Resolution::ByCloneGroup` variant 06-03 added so a monitor the user never named is never
/// printed as if a selector had selected it.
#[test]
fn selection_state_distinguishes_a_named_output_from_a_clone_group_arrival() {
    let mut outputs = fixture();
    // A mirrored pair: both members carry the SAME group identifier (06-03's rule).
    outputs[2].mirror_of = Some("DP-1".to_string()); // registry 4, the root
    outputs.push({
        let mut second = output(7, "DP-2", "AMD Radeon PRO WX 3200", SelectorQuality::Stable);
        second.mirror_of = Some("DP-1".to_string());
        second
    });

    let selection = SelectionSet {
        include: vec!["DP-1".to_string()],
        exclude: Vec::new(),
    };
    let resolved = resolve(&selection, &outputs);
    let rows = report_rows(&resolved, &outputs);

    let named = rows
        .iter()
        .find(|r| r.registry_name == 4)
        .expect("DP-1 is live");
    assert!(named.selected);
    assert_eq!(named.resolution, Resolution::ByName);

    let expanded = rows
        .iter()
        .find(|r| r.registry_name == 7)
        .expect("DP-2 is live");
    assert!(expanded.selected, "the whole clone group joins the set");
    assert_eq!(
        expanded.resolution,
        Resolution::ByCloneGroup,
        "the half the user never named must not be reported as selected by a selector"
    );

    let untouched = rows
        .iter()
        .find(|r| r.registry_name == 2)
        .expect("eDP-1 is live");
    assert!(!untouched.selected);
    assert_eq!(
        untouched.resolution,
        Resolution::ByName,
        "a non-selected output reports the step its identity resolves by"
    );

    let text = render_report(&rows, DEFAULT_NAME_WIDTH);
    let dp2 = text
        .lines()
        .find(|l| line_token(l) == "DP-2")
        .unwrap_or_else(|| panic!("DP-2 must be listed:\n{text}"));
    assert!(dp2.contains("clone-group"), "the arrival is named:\n{text}");
    assert!(dp2.contains("selected"), "and it IS selected:\n{text}");
    let edp = text
        .lines()
        .find(|l| line_token(l) == "eDP-1")
        .unwrap_or_else(|| panic!("eDP-1 must be listed:\n{text}"));
    assert!(edp.contains("identity"), "it is not a tint target:\n{text}");
}

/// A reported group prints as `group=<id>`; a monitor with no report prints NOTHING — never
/// `none`, which would turn "not known to be mirrored" into "not mirrored".
#[test]
fn a_mirrored_output_shows_its_group_and_a_plain_one_stays_blank() {
    let mut outputs = fixture();
    outputs[2].mirror_of = Some("DP-1".to_string());
    let rows = report_rows(&resolve(&SelectionSet::all(), &outputs), &outputs);
    let text = render_report(&rows, DEFAULT_NAME_WIDTH);

    let mirrored = text
        .lines()
        .find(|l| line_token(l) == "DP-1")
        .expect("DP-1 is listed");
    assert!(
        mirrored.contains("group=DP-1"),
        "the group is named:\n{text}"
    );

    let plain = text
        .lines()
        .find(|l| line_token(l) == "eDP-1")
        .expect("eDP-1 is listed");
    assert!(
        !plain.contains("group=") && !plain.to_lowercase().contains("none"),
        "an unknown mirror state says nothing, never `none`:\n{text}"
    );
}

// ---------------------------------------------------------------------------
// The JSON view
// ---------------------------------------------------------------------------

/// `--json` carries the same rows with lowercase `quality`/`resolution` tokens, and the honest
/// `null` for a below-v4 name — the `registry-N` fallback is a TEXT rendering and deliberately
/// not repeated here, so no consumer can mistake it for a connector name.
#[test]
fn the_json_carries_the_same_fields_with_lowercase_tokens() {
    let mut outputs = fixture();
    outputs[2].mirror_of = Some("DP-1".to_string());
    // The mirror's other half, so the `clone-group` token is exercised here too.
    outputs.push({
        let mut second = output(7, "DP-2", "AMD Radeon PRO WX 3200", SelectorQuality::Stable);
        second.mirror_of = Some("DP-1".to_string());
        second
    });
    let selection = SelectionSet {
        include: vec!["DP-1".to_string()],
        exclude: Vec::new(),
    };
    let resolved = resolve(&selection, &outputs);
    let rows = report_rows(&resolved, &outputs);

    let json = render_report_json(&rows);
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("the JSON must parse");
    let array = parsed.as_array().expect("an array of objects");
    assert_eq!(array.len(), rows.len(), "one object per row");

    let dp1 = array
        .iter()
        .find(|o| o["registry_name"] == 4)
        .expect("DP-1 is in the document");
    assert_eq!(dp1["name"], "DP-1");
    assert_eq!(dp1["quality"], "stable");
    assert_eq!(dp1["resolution"], "name");
    assert_eq!(dp1["selected"], true);
    assert_eq!(dp1["mirror_of"], "DP-1");

    let index = array
        .iter()
        .find(|o| o["registry_name"] == 6)
        .expect("the Index output is in the document");
    assert_eq!(
        index["name"],
        serde_json::Value::Null,
        "no fabricated name in JSON either"
    );
    assert_eq!(index["quality"], "index");
    assert_eq!(index["resolution"], "index");
    assert_eq!(
        index["selected"], false,
        "this selection named DP-1, not it"
    );
    assert_eq!(index["mirror_of"], serde_json::Value::Null);

    // The two views cannot disagree about the steps this fixture produces. Each word is
    // asserted from the PARSED tokens, so a field name cannot satisfy the check.
    let tokens: Vec<&str> = array
        .iter()
        .map(|o| o["resolution"].as_str().expect("a resolution string"))
        .collect();
    let text = render_report(&rows, DEFAULT_NAME_WIDTH);
    for word in ["name", "description", "index", "clone-group"] {
        assert!(tokens.contains(&word), "the JSON is missing {word}: {json}");
        assert!(text.contains(word), "the text is missing {word}:\n{text}");
    }
}

/// An empty selection is EVERY output (OUTPUTS-1), and the report says so with the `all` step —
/// `Resolution::All` exists precisely so a row never claims a selector answered when none did.
#[test]
fn the_empty_selection_reports_the_all_step_rather_than_a_selector() {
    let outputs = fixture();
    let rows = report_rows(&resolve(&SelectionSet::all(), &outputs), &outputs);
    assert!(
        rows.iter()
            .all(|r| r.selected && r.resolution == Resolution::All),
        "an empty include selects everything, and no chain step answered: {rows:?}"
    );
    let text = render_report(&rows, DEFAULT_NAME_WIDTH);
    assert!(text.contains("all"), "the step is named in words:\n{text}");
    assert!(
        render_report_json(&rows).contains("\"resolution\":\"all\""),
        "and in the JSON: {}",
        render_report_json(&rows)
    );
}

// ---------------------------------------------------------------------------
// Column alignment
// ---------------------------------------------------------------------------

/// The quality column starts at the same offset on every line of a table, and the table's width
/// tracks the longest name: the default width is a floor, and a longer name WIDENS the column
/// rather than being truncated or breaking the alignment below it.
#[test]
fn column_alignment_holds_when_the_longest_name_shortens_and_lengthens() {
    fn row(registry_name: u32, name: &str) -> meredian::outputs::OutputReportRow {
        meredian::outputs::OutputReportRow {
            registry_name,
            name: Some(name.to_string()),
            quality: SelectorQuality::Stable,
            resolution: Resolution::ByName,
            selected: true,
            mirror_of: None,
        }
    }

    /// The offset of the quality column on EVERY line — header included — by locating the
    /// quality word itself. The words cannot collide with a connector name in these fixtures.
    fn quality_offsets(text: &str) -> Vec<usize> {
        text.lines()
            .map(|line| {
                ["Stable", "BestEffort", "Index", "QUALITY"]
                    .iter()
                    .find_map(|word| line.find(word))
                    .unwrap_or_else(|| panic!("no quality word on {line:?}"))
            })
            .collect()
    }

    let short = render_report(&[row(2, "DP-1"), row(3, "DP-2")], DEFAULT_NAME_WIDTH);
    let long_name = "A-VERY-LONG-CONNECTOR-NAME-1";
    let long = render_report(&[row(2, "DP-1"), row(3, long_name)], DEFAULT_NAME_WIDTH);

    for text in [&short, &long] {
        let offsets = quality_offsets(text);
        assert!(
            offsets.windows(2).all(|pair| pair[0] == pair[1]),
            "every line must agree about the column offset:\n{text}"
        );
    }
    assert_eq!(
        quality_offsets(&short)[0],
        DEFAULT_NAME_WIDTH + 2,
        "a name shorter than the floor uses the default width:\n{short}"
    );
    assert_eq!(
        quality_offsets(&long)[0],
        long_name.len() + 2,
        "a longer name widens the column instead of truncating:\n{long}"
    );
    assert!(
        long.contains(long_name),
        "the full name is never lost:\n{long}"
    );
}

// ---------------------------------------------------------------------------
// The process contract: flags, exit codes, and the live report
// ---------------------------------------------------------------------------

use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> &'static str {
    // Set only for integration tests, and spelled as the bin-target name exactly (`daemon_cli`'s
    // helper records the same rule).
    env!("CARGO_BIN_EXE_meredian")
}

/// Whether THIS test process has a real Wayland session. `XDG_RUNTIME_DIR` alone is not enough:
/// CI sets it while owning no compositor socket, which sent the live tests into the binary only to
/// fail with "nothing to enumerate". A missing `WAYLAND_DISPLAY` is reported as an explicit skip,
/// never as a silent pass; a live desktop still runs both tests in full.
fn live_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// A scratch `XDG_CONFIG_HOME` so every test owns the file the report resolves its selection
/// from — the operator's real `~/.config/meredian/config.toml` is unreachable from here.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "meredian-output-report-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    /// Write the DEFAULT config path under this scratch home (`$XDG_CONFIG_HOME/meredian/`).
    fn write_default_config(&self, body: &str) {
        let dir = self.0.join("meredian");
        std::fs::create_dir_all(&dir).expect("create scratch config dir");
        std::fs::write(dir.join("config.toml"), body).expect("write scratch config");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The ambient environment, with only the config home pointed at a scratch dir.
fn run(args: &[&str], config_home: &Scratch) -> Output {
    Command::new(bin())
        .args(args)
        .env("XDG_CONFIG_HOME", &config_home.0)
        .output()
        .expect("spawn meredian")
}

/// With every session signal removed — so "there is nothing to enumerate" is this helper's
/// answer rather than a coincidence.
fn run_without_wayland(args: &[&str], config_home: &Scratch) -> Output {
    Command::new(bin())
        .args(args)
        .env("XDG_CONFIG_HOME", &config_home.0)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .output()
        .expect("spawn meredian")
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

/// The header and the data rows of a rendered report, with the trailing blanks trimmed.
fn report_lines(text: &str) -> (String, Vec<String>) {
    let mut lines = text.lines();
    let header = lines.next().unwrap_or_default().to_string();
    (header, lines.map(str::to_string).collect())
}

/// `--help` names BOTH read-only flags and documents the exit codes — the plan's flag contract,
/// asserted from the surface a user actually reads.
#[test]
fn help_exits_zero_and_names_both_flags() {
    let scratch = Scratch::new("help");
    let out = run(&["outputs", "--help"], &scratch);
    assert_eq!(out.status.code(), Some(0), "--help must exit 0");
    let text = stdout_of(&out);
    assert!(
        text.contains("usage: meredian outputs [--json] [--width <n>]"),
        "the usage line names both flags: {text}"
    );
    assert!(
        text.contains("--json") && text.contains("--width"),
        "{text}"
    );
    assert!(
        text.contains("0 = report printed") && text.contains("nothing to enumerate"),
        "the exit codes are documented in the help: {text}"
    );
    assert!(
        text.contains("needs no daemon"),
        "and the daemonless contrast is stated rather than implied: {text}"
    );
}

/// 🔴 **NO SELECTOR STRING IS ACCEPTED — it is a report, not a filter.** A bare positional or a
/// flag-shaped selector is a USAGE error (2), never a silent filter that changes the rows.
#[test]
fn a_selector_argument_is_a_usage_error_never_a_filter() {
    let scratch = Scratch::new("selector");
    for args in [
        &["outputs", "DP-1"][..],
        &["outputs", "--selector", "DP-1"][..],
    ] {
        let out = run(args, &scratch);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} must be refused as usage: {}",
            stderr_of(&out)
        );
        assert!(
            stderr_of(&out).contains("unknown flag"),
            "{args:?} must say why: {}",
            stderr_of(&out)
        );
        assert!(
            !stdout_of(&out).contains("NAME"),
            "{args:?} must not print a filtered report: {}",
            stdout_of(&out)
        );
    }
}

/// `--width` takes a positive number; both spellings are parsed, and both bad forms are usage.
#[test]
fn width_rejects_zero_and_garbage_with_usage_two() {
    let scratch = Scratch::new("width");
    for args in [
        &["outputs", "--width", "0"][..],
        &["outputs", "--width", "abc"][..],
        &["outputs", "--width=0"][..],
        &["outputs", "--width=abc"][..],
        &["outputs", "--width"][..],
    ] {
        let out = run(args, &scratch);
        assert_eq!(out.status.code(), Some(2), "{args:?} is a usage error");
        assert!(
            stderr_of(&out).contains("--width"),
            "{args:?} must name the flag it refused: {}",
            stderr_of(&out)
        );
    }
}

/// 🔴 **THERE IS NOTHING TO ENUMERATE ⇒ EXIT 2.** With no session at all the report says so on
/// stderr and never pretends to have a table.
#[test]
fn without_a_compositor_it_exits_two_and_says_so() {
    let scratch = Scratch::new("nocompositor");
    let out = run_without_wayland(&["outputs"], &scratch);
    assert_eq!(
        out.status.code(),
        Some(2),
        "no compositor is the exit-2 path: {}",
        stderr_of(&out)
    );
    assert!(
        stderr_of(&out).contains("nothing to enumerate"),
        "and the reason is stated: {}",
        stderr_of(&out)
    );
    assert!(stdout_of(&out).is_empty(), "no table without a compositor");
}

/// The default config path is read BEFORE the compositor is contacted, exactly as `meredian run`
/// orders it: a broken default config exits 4 even when there is no session at all, which is
/// what makes "the config is read first" a fact rather than a reading of control flow.
#[test]
fn a_broken_default_config_exits_four_before_any_compositor_contact() {
    let scratch = Scratch::new("badcfg");
    scratch.write_default_config("[tint]\ntemperatur = 4500\n");
    let out = run_without_wayland(&["outputs"], &scratch);
    assert_eq!(
        out.status.code(),
        Some(4),
        "a bad config file is the existing config-error class: {}",
        stderr_of(&out)
    );
    assert!(
        stderr_of(&out).contains("invalid configuration"),
        "and the message names the file's problem: {}",
        stderr_of(&out)
    );
}

/// **LIVE.** The report over this machine's real compositor: exit 0, a header, one honest row
/// per live output, and a `--json` document that agrees with the text row-for-row. The column
/// vocabularies are asserted from the report's own contract, so this test works against any
/// topology without restating niri's.
#[test]
fn the_live_report_lists_every_output_with_honest_columns() {
    if !live_wayland_session() {
        eprintln!(
            "SKIPPING LIVE `meredian outputs` report: no WAYLAND_DISPLAY, so there is no real \
             compositor to enumerate. Run this test on a live desktop to exercise it."
        );
        return;
    }

    let scratch = Scratch::new("live");
    let out = run(&["outputs"], &scratch);
    assert_eq!(
        out.status.code(),
        Some(0),
        "a live session must produce a report: {}",
        stderr_of(&out)
    );

    let (header, rows) = report_lines(&stdout_of(&out));
    assert!(
        header.starts_with("NAME"),
        "the header names the first column: {header:?}"
    );
    assert!(
        !rows.is_empty(),
        "a live session must enumerate at least one output"
    );
    for row in &rows {
        let tokens: Vec<&str> = row.split_whitespace().collect();
        assert!(
            tokens.len() >= 4,
            "every row carries name, quality, step and state: {row:?}"
        );
        assert!(
            ["Stable", "BestEffort", "Index"].contains(&tokens[1]),
            "the quality column's vocabulary is closed: {row:?}"
        );
        assert!(
            ["name", "description", "index", "all", "clone-group"].contains(&tokens[2]),
            "the resolved-by column's vocabulary is closed: {row:?}"
        );
        assert!(
            ["selected", "identity"].contains(&tokens[3]),
            "the state column's vocabulary is closed: {row:?}"
        );
    }

    let json_out = run(&["outputs", "--json"], &scratch);
    assert_eq!(json_out.status.code(), Some(0));
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout_of(&json_out)).expect("--json emits a parseable document");
    let array = parsed.as_array().expect("an array of objects");
    assert_eq!(
        array.len(),
        rows.len(),
        "the two views describe the same live set:\n{}\n{}",
        stdout_of(&out),
        stdout_of(&json_out)
    );
}

/// **LIVE.** An unknown selector is the daemon's own loud fallback (OUTPUTS-4), surfaced here
/// because the report runs the SAME resolution: the warning goes to stderr, and every row says
/// `all` — the set-entry provenance — rather than claiming a selector answered.
#[test]
fn the_live_report_surfaces_the_unknown_selector_fallback() {
    if !live_wayland_session() {
        eprintln!(
            "SKIPPING LIVE unknown-selector fallback: no WAYLAND_DISPLAY, so there is no real \
             compositor to enumerate. Run this test on a live desktop to exercise it."
        );
        return;
    }

    let scratch = Scratch::new("bogus");
    scratch.write_default_config("[outputs]\ninclude = [\"MEREDIAN-NO-SUCH-OUTPUT\"]\n");
    let out = run(&["outputs"], &scratch);
    assert_eq!(
        out.status.code(),
        Some(0),
        "the fallback is not an error: {}",
        stderr_of(&out)
    );

    let err = stderr_of(&out);
    assert!(
        err.contains("MEREDIAN-NO-SUCH-OUTPUT") && err.contains("matched 0 of"),
        "the daemon's own warning must fire, naming the selector: {err:?}"
    );

    let (_, rows) = report_lines(&stdout_of(&out));
    assert!(!rows.is_empty());
    for row in &rows {
        let tokens: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(
            tokens[2], "all",
            "a fallback row reports `all`, never a fabricated selector step: {row:?}"
        );
        assert_eq!(
            tokens[3], "selected",
            "the fallback tints everything: {row:?}"
        );
    }
}

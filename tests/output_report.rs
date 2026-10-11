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
        output(5, "", "a description with no name", SelectorQuality::BestEffort),
        output(6, "", "", SelectorQuality::Index),
    ]
}

/// Resolve one selection against `outputs`, with a fresh warning machine (so a test that cares
/// only about rows cannot observe another test's latch).
fn resolve(selection: &SelectionSet, outputs: &[OutputInfo]) -> meredian::outputs::ResolvedSet {
    resolve_set(selection, outputs, &mut OutputWarning::new(), WarningTarget::Startup)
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
    assert_eq!(data.len(), outputs.len(), "header plus one line per output:\n{text}");
    let mut heads: Vec<&str> = data.iter().map(|l| line_token(l)).collect();
    heads.sort_unstable();
    heads.dedup();
    assert_eq!(heads.len(), outputs.len(), "no display name appears twice:\n{text}");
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
    assert_eq!(index.name, None, "no name event can arrive below wl_output v4");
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
    assert!(line.contains("Index"), "its quality is reported verbatim:\n{text}");
    assert!(line.contains("index"), "and the step that can answer for it:\n{text}");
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
        assert!(text.contains(word), "the quality column must carry {word}:\n{text}");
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

    let named = rows.iter().find(|r| r.registry_name == 4).expect("DP-1 is live");
    assert!(named.selected);
    assert_eq!(named.resolution, Resolution::ByName);

    let expanded = rows.iter().find(|r| r.registry_name == 7).expect("DP-2 is live");
    assert!(expanded.selected, "the whole clone group joins the set");
    assert_eq!(
        expanded.resolution,
        Resolution::ByCloneGroup,
        "the half the user never named must not be reported as selected by a selector"
    );

    let untouched = rows.iter().find(|r| r.registry_name == 2).expect("eDP-1 is live");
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
    assert!(mirrored.contains("group=DP-1"), "the group is named:\n{text}");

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
    assert_eq!(index["name"], serde_json::Value::Null, "no fabricated name in JSON either");
    assert_eq!(index["quality"], "index");
    assert_eq!(index["resolution"], "index");
    assert_eq!(index["selected"], false, "this selection named DP-1, not it");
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
        rows.iter().all(|r| r.selected && r.resolution == Resolution::All),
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
    assert!(long.contains(long_name), "the full name is never lost:\n{long}");
}

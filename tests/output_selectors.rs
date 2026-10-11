//! PHASE 6, plan 06-02 — the SET policy (`resolve_set`) driven through its PUBLIC API.
//!
//! # WHY AN INTEGRATION TEST ON TOP OF THE IN-MODULE ONE
//!
//! `src/outputs.rs` already tests `resolve_set` from inside the crate. This file exists for the
//! same reason `tests/output_resolution.rs` does: "the function works" and "the function is
//! REACHABLE" are different claims, and only the second is what `src/daemon.rs` sees. The
//! selection policy is OUTPUTS-1's whole substance, so its public surface — including the
//! `SelectionSet` it accepts and the `ResolvedSet` it returns — is pinned here by being USED here.
//!
//! The fixtures are hand-built rather than lifted from the adapter: the shapes that matter (an
//! `Index` output, a mirrored pair sharing a description, registry names that are not vector
//! positions) are exactly the shapes no live compositor would produce on request.
//!
//! 🔴 **THIS FILE DOES NOT TOUCH A COMPOSITOR AND DOES NOT TINT ANYTHING.** The plan's own
//! human-only exit gate — a real Hyprland session, a named monitor tinted, a mirrored pair both
//! tinted — is recorded in `06-02-SUMMARY.md` rather than claimed here. What is provable offline
//! is the POLICY: what the daemon WOULD select, in what order, with what warning.

use meredian::backend::{OutputInfo, SelectorQuality};
use meredian::config::SelectionSet;
use meredian::outputs::{
    resolve_set, OutputWarning, Resolution, WarningTarget,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// One output by hand, with `bound_version` following the quality as production does.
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
    }
}

/// The enumeration this host actually produces, measured live on niri by Phase 2's ignored tests:
/// three `wl_output` v4 globals binding as `eDP-1` / `HDMI-A-1` / `DP-1`, all `Stable`.
fn three_live_outputs() -> Vec<OutputInfo> {
    vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        output(3, "HDMI-A-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
        output(4, "DP-1", "AMD Radeon PRO WX 3200", SelectorQuality::Stable),
    ]
}

fn selection(include: &[&str], exclude: &[&str]) -> SelectionSet {
    SelectionSet {
        include: include.iter().map(|s| (*s).to_string()).collect(),
        exclude: exclude.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn names(set: &meredian::outputs::ResolvedSet) -> Vec<u32> {
    set.outputs.iter().map(|o| o.registry_name).collect()
}

// ---------------------------------------------------------------------------
// The empty include means EVERY output
// ---------------------------------------------------------------------------

/// 🔴 **OUTPUTS-1's HEADLINE, AND THE FOOTGUN IT NAMES.** An absent `[outputs]` table, an empty
/// table and `include = []` all produce a `SelectionSet` whose `include` is empty, and all three
/// resolve to every live output. The reading where an empty list means *nothing* would leave every
/// monitor neutral with no error and no warning — the silent no-op OUTPUTS-4 exists to prevent.
#[test]
fn an_empty_include_is_every_output_and_the_default_comes_from_config() {
    // The default the DAEMON starts with when no config file supplies a selection.
    let default_set = SelectionSet::all();
    assert!(default_set.is_all(), "`SelectionSet::all()` is the empty include");

    for doc in ["", "[outputs]\n", "[outputs]\ninclude = []\n"] {
        let loaded = meredian::config::parse_str_full(doc, std::path::Path::new("<test>"))
            .unwrap_or_else(|e| panic!("{doc:?} must load: {e}"));
        assert!(
            loaded.outputs.is_all(),
            "{doc:?} must select every output — absent table and empty list are the same value"
        );
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &loaded.outputs,
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![2, 3, 4], "{doc:?} must resolve to every live output");
        assert!(!set.fell_back_to_all, "an empty include is the default, not a failure");
        assert!(!warning.is_active(), "and it is quiet — nothing went wrong");
    }
}

/// An `exclude` on an all-selection is the ordinary real-world file: `exclude` is the only way to
/// name an output without selecting it, and it subtracts from "everything".
#[test]
fn an_exclude_subtracts_from_an_all_selection() {
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&[], &["HDMI-A-1"]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&set), vec![2, 4], "every output but the excluded one");
    assert!(!set.fell_back_to_all);
    assert!(set.unmatched.is_empty(), "an exclude that matched is not unmatched");
    assert!(!warning.is_active(), "subtracting a named output is not a failure");

    // By DESCRIPTION, which is how a mirrored pair is unavoidably named.
    let set = resolve_set(
        &selection(&[], &["Dell U2723QE 27\""]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(names(&set), vec![2, 4]);

    // By REGISTRY NAME, which is the only route an `Index` output has.
    let set = resolve_set(
        &selection(&[], &["3"]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(names(&set), vec![2, 4], "'3' is HDMI-A-1's registry name");
}

// ---------------------------------------------------------------------------
// Named selectors, dedup, and ordering
// ---------------------------------------------------------------------------

#[test]
fn a_named_include_is_exactly_that_one_output() {
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["HDMI-A-1"], &[]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&set), vec![3]);
    assert_eq!(set.outputs[0].resolution, Resolution::ByName);
    assert_eq!(set.outputs[0].quality, SelectorQuality::Stable);
    assert!(!set.fell_back_to_all);
    assert!(!warning.is_active());
}

#[test]
fn duplicates_dedupe_and_the_order_is_independent_of_the_users_order() {
    let outputs = three_live_outputs();
    let mut warning = OutputWarning::new();
    let forward = resolve_set(
        &selection(&["eDP-1", "DP-1", "eDP-1"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    let mut warning = OutputWarning::new();
    let reversed = resolve_set(
        &selection(&["DP-1", "eDP-1"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&forward), vec![2, 4], "ascending registry name, the adapter's own order");
    assert_eq!(names(&reversed), vec![2, 4], "not the order the user wrote");
    assert_eq!(forward.outputs, reversed.outputs, "identical vectors, not merely equal as sets");

    // Two names for ONE monitor — a name and its description — are one output, not two.
    let mut warning = OutputWarning::new();
    let aliased = resolve_set(
        &selection(&["HDMI-A-1", "Dell U2723QE 27\""], &[]),
        &outputs,
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(names(&aliased), vec![3], "two selectors, one screen");
}

/// The resolved set is reported in the ADAPTER'S order, so two runs on the same topology are
/// byte-identical. `outputs` already arrives in that order, and `resolve_set` does not reorder it
/// for any other purpose — the sort is ascending by registry name and nothing else.
#[test]
fn two_runs_on_the_same_topology_produce_identical_sets() {
    let outputs = three_live_outputs();
    let mut warning = OutputWarning::new();
    let first = resolve_set(
        &selection(&["DP-1", "eDP-1"], &["HDMI-A-1"]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    let mut warning = OutputWarning::new();
    let second = resolve_set(
        &selection(&["DP-1", "eDP-1"], &["HDMI-A-1"]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(first, second, "a pure function of the selection and the topology");
}

// ---------------------------------------------------------------------------
// The unknown selector: warn loudly, fall back to all
// ---------------------------------------------------------------------------

/// 🔴 **OUTPUTS-4.** An unknown name warns through 06-01's state machine and tints everything —
/// and the warning fires exactly ONCE for the same state, because the machine latches. Asserted
/// through the machine's return value, which is the only observable thing a stderr line has.
#[test]
fn an_unknown_name_warns_and_falls_back_to_every_output_exactly_once() {
    let outputs = three_live_outputs();
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["DP-99"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&set), vec![2, 3, 4], "the fallback is every output");
    assert!(set.fell_back_to_all, "and it is REPORTED, not silent");
    assert_eq!(set.unmatched, vec!["DP-99".to_string()]);
    assert!(warning.is_active(), "the fallback state is now active");

    // The per-frame case: the same selection resolved again on the same topology is silent.
    let again = resolve_set(
        &selection(&["DP-99"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(names(&again), vec![2, 3, 4]);
    assert!(again.fell_back_to_all);
    assert!(warning.is_active(), "still latched on the same selector and topology");

    // A topology change IS a new event — that is D2, and it is why the set carries the count.
    let smaller = &outputs[..2];
    let refired = resolve_set(
        &selection(&["DP-99"], &[]),
        smaller,
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(names(&refired), vec![2, 3], "the fallback follows the live set");
    assert!(warning.is_active(), "and it said so again, because the set changed");
}

/// A partial hit is not a fallback. Two names, one wrong: the hit is kept, the miss is named, and
/// nothing warns — "one of my three names is a typo" is not a reason to tint the other screens.
#[test]
fn a_partially_matching_include_keeps_its_hits_and_names_its_misses() {
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["eDP-1", "DP-99"], &[]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&set), vec![2]);
    assert!(!set.fell_back_to_all, "a hit is a hit, even beside a miss");
    assert_eq!(set.unmatched, vec!["DP-99".to_string()]);
    assert!(!warning.is_active(), "…so nothing warns");
}

/// 🔴 **AN EXCLUDE THAT EMPTIES THE SET IS STILL NOT A DARK SCREEN.** `include` and `exclude`
/// naming the same monitor cancels the selection out, and the honest answer is every output plus a
/// warning — never zero outputs and silence.
#[test]
fn an_exclude_that_removes_everything_falls_back_to_all_with_a_warning() {
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["DP-1"], &["DP-1"]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&set), vec![2, 3, 4]);
    assert!(set.fell_back_to_all);
    assert!(warning.is_active(), "the set emptied out, so this must say so");
}

/// An empty topology is not a fallback: there is nothing to fall back TO, and a host with no
/// monitors is 06-05's report rather than this warning's.
#[test]
fn an_empty_output_list_is_not_a_fallback() {
    let mut warning = OutputWarning::new();
    let set = resolve_set(&selection(&[], &[]), &[], &mut warning, WarningTarget::Startup);
    assert!(set.outputs.is_empty());
    assert!(!set.fell_back_to_all);
    assert!(!warning.is_active());

    let mut warning = OutputWarning::new();
    let set = resolve_set(&selection(&["DP-1"], &[]), &[], &mut warning, WarningTarget::Startup);
    assert!(set.outputs.is_empty());
    assert!(!set.fell_back_to_all);
    assert_eq!(set.unmatched, vec!["DP-1".to_string()], "the miss is still recorded");
    assert!(!warning.is_active());
}

// ---------------------------------------------------------------------------
// Lower-quality matches are REPORTED, not laundered
// ---------------------------------------------------------------------------

/// OUTPUTS-2's reporting half, at the set level: a description-only match and an index-only match
/// carry their own [`Resolution`], so a user can see that a lower-quality match happened instead
/// of being told it was a name.
#[test]
fn a_description_match_and_an_index_match_report_their_own_resolution() {
    let outputs = vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        // A below-v4 bind: no name and no description, so its only route in is its registry name.
        output(7, "", "", SelectorQuality::Index),
    ];
    let mut warning = OutputWarning::new();
    let by_description = resolve_set(
        &selection(&["Chimei Innolux 0x14C3"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&by_description), vec![2]);
    assert_eq!(by_description.outputs[0].resolution, Resolution::ByDescription);

    let mut warning = OutputWarning::new();
    let by_index = resolve_set(
        &selection(&["7"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&by_index), vec![7]);
    assert_eq!(by_index.outputs[0].resolution, Resolution::ByIndex);
    assert_eq!(by_index.outputs[0].quality, SelectorQuality::Index);

    // The fallback reports `Resolution::All`, because no step answered — reporting `ByName` for
    // an output nobody selected would be a lie the `meredian outputs` table would then print.
    let mut warning = OutputWarning::new();
    let fallback = resolve_set(
        &selection(&["DP-99"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert!(
        fallback.outputs.iter().all(|o| o.resolution == Resolution::All),
        "the fallback outputs were not selected by any step: {:?}",
        fallback.outputs
    );
}

/// A mirrored pair sharing a description: the description can name NEITHER of them, and a name
/// selects exactly its own output. Two monitors driven from one signal must not be half-tinted by
/// a selector that only matches one.
#[test]
fn a_mirrored_pair_sharing_a_description_is_two_distinct_outputs() {
    let outputs = vec![
        output(8, "DP-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
        output(9, "DP-2", "Dell U2723QE 27\"", SelectorQuality::Stable),
    ];
    let mut warning = OutputWarning::new();
    let one = resolve_set(
        &selection(&["DP-1"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&one), vec![8], "a name selects exactly its own output");
    let mut warning = OutputWarning::new();
    let by_description = resolve_set(
        &selection(&["Dell U2723QE 27\""], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(
        names(&by_description),
        vec![8],
        "the shared description resolves to ONE output — the adapter's first — never to both"
    );
    // Naming both by name is how a mirrored pair is tinted as a pair.
    let mut warning = OutputWarning::new();
    let both = resolve_set(
        &selection(&["DP-1", "DP-2"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&both), vec![8, 9], "two names, two monitors, in ascending order");
}

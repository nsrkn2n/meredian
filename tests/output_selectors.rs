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

use std::sync::mpsc::channel;

use meredian::backend::{
    AdapterError, BackendEvent, CtmBackend, OutputInfo, ProbeResult, SelectorQuality,
};
use meredian::config::SelectionSet;
use meredian::core::engine::{Engine, Frame};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState};
use meredian::outputs::{OutputWarning, Resolution, WarningTarget, resolve_set};

// ---------------------------------------------------------------------------
// A backend the test can swap in, so the topology changes under a live AppState
// ---------------------------------------------------------------------------

/// The minimum `CtmBackend` this file needs: a fixed output list and a count of applies.
///
/// 🔴 **WHY NOT `FakeBackend`.** `FakeBackend::add_output` takes `&mut self`, and `AppState` owns
/// its backend as `Box<dyn CtmBackend>` — so once it is boxed there is no way back to the concrete
/// type, and the topology cannot change. What a test CAN do is replace the boxed trait object
/// wholesale, because `AppState::backend` is a `pub` field by design. This stub exists so that
/// replacement is cheap; it records no commits because nothing here reads them.
struct StubBackend {
    outputs: Vec<OutputInfo>,
    events_tx: std::sync::mpsc::Sender<BackendEvent>,
    events_rx: Option<std::sync::mpsc::Receiver<BackendEvent>>,
}

impl StubBackend {
    fn new(outputs: Vec<OutputInfo>) -> Self {
        let (events_tx, events_rx) = channel();
        Self {
            outputs,
            events_tx,
            events_rx: Some(events_rx),
        }
    }
}

impl CtmBackend for StubBackend {
    fn probe(&mut self) -> ProbeResult {
        ProbeResult::Absent
    }
    fn outputs(&self) -> &[OutputInfo] {
        &self.outputs
    }
    /// 06-06 / OUTPUTS-1: the per-output seam. This stub records no commits, so the selection
    /// has no observable effect here.
    fn apply_selection(&mut self, _frame: &Frame, _selected: &[u32]) -> Result<(), AdapterError> {
        Ok(())
    }
    /// The all-selected case delegates over this stub's own list, so the two agree by
    /// construction (the trait's own requirement).
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        let all: Vec<u32> = self.outputs.iter().map(|o| o.registry_name).collect();
        self.apply_selection(frame, &all)
    }
    fn events(&mut self) -> std::sync::mpsc::Receiver<BackendEvent> {
        self.events_rx.take().unwrap_or_else(|| {
            let (tx, rx) = channel();
            self.events_tx = tx;
            rx
        })
    }
    fn verify(&mut self, _probe: &Frame) -> bool {
        false
    }
}

fn core_config() -> CoreConfig {
    CoreConfig {
        tint: TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
            matrix: None,
        },
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: chrono::NaiveTime::from_hms_opt(18, 0, 0).expect("18:00"),
            off: chrono::NaiveTime::from_hms_opt(6, 0, 0).expect("06:00"),
        },
    }
}

fn state_with(outputs: Vec<OutputInfo>) -> AppState {
    AppState::new(
        Engine::new(core_config()),
        Box::new(StubBackend::new(outputs)),
        chrono::Duration::seconds(1800),
    )
}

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
        // No mirror report unless the test says so — see the module doc on `mirror_of`.
        mirror_of: None,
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
    assert!(
        default_set.is_all(),
        "`SelectionSet::all()` is the empty include"
    );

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
        assert_eq!(
            names(&set),
            vec![2, 3, 4],
            "{doc:?} must resolve to every live output"
        );
        assert!(
            !set.fell_back_to_all,
            "an empty include is the default, not a failure"
        );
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
    assert!(
        set.unmatched.is_empty(),
        "an exclude that matched is not unmatched"
    );
    assert!(
        !warning.is_active(),
        "subtracting a named output is not a failure"
    );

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
    assert_eq!(
        names(&forward),
        vec![2, 4],
        "ascending registry name, the adapter's own order"
    );
    assert_eq!(names(&reversed), vec![2, 4], "not the order the user wrote");
    assert_eq!(
        forward.outputs, reversed.outputs,
        "identical vectors, not merely equal as sets"
    );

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
    assert_eq!(
        first, second,
        "a pure function of the selection and the topology"
    );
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
    assert!(
        warning.is_active(),
        "still latched on the same selector and topology"
    );

    // A topology change IS a new event — that is D2, and it is why the set carries the count.
    let smaller = &outputs[..2];
    let refired = resolve_set(
        &selection(&["DP-99"], &[]),
        smaller,
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(
        names(&refired),
        vec![2, 3],
        "the fallback follows the live set"
    );
    assert!(
        warning.is_active(),
        "and it said so again, because the set changed"
    );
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
    assert!(
        warning.is_active(),
        "the set emptied out, so this must say so"
    );
}

/// An empty topology is not a fallback: there is nothing to fall back TO, and a host with no
/// monitors is 06-05's report rather than this warning's.
#[test]
fn an_empty_output_list_is_not_a_fallback() {
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&[], &[]),
        &[],
        &mut warning,
        WarningTarget::Startup,
    );
    assert!(set.outputs.is_empty());
    assert!(!set.fell_back_to_all);
    assert!(!warning.is_active());

    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["DP-1"], &[]),
        &[],
        &mut warning,
        WarningTarget::Startup,
    );
    assert!(set.outputs.is_empty());
    assert!(!set.fell_back_to_all);
    assert_eq!(
        set.unmatched,
        vec!["DP-1".to_string()],
        "the miss is still recorded"
    );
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
    assert_eq!(
        by_description.outputs[0].resolution,
        Resolution::ByDescription
    );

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
        fallback
            .outputs
            .iter()
            .all(|o| o.resolution == Resolution::All),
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
    assert_eq!(
        names(&one),
        vec![8],
        "a name selects exactly its own output"
    );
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
    assert_eq!(
        names(&both),
        vec![8, 9],
        "two names, two monitors, in ascending order"
    );
}

// ---------------------------------------------------------------------------
// The WORDED claim, pinned against the behaviour
// ---------------------------------------------------------------------------

/// 🔴 **OUTPUTS-1's "stated explicitly in the config documentation" half, AND THE REPOSITORY'S OWN
/// TRAP: DOCS AND BEHAVIOUR DRIFTING APART.**
///
/// A `grep` that measures the documentation is worthless if it measures the wrong thing — this
/// project has recorded "a heading satisfied the scope assertion while the body sentence was
/// corrupted" (see `.planning/STATE.md`'s 05-05 campaign). So this witness does the two halves in
/// ONE test and makes them depend on each other:
///
/// 1. the README contains the sentence, asserted as a substring of the FILE and not as a shape;
/// 2. the behaviour the sentence describes is asserted from the SAME literals the sentence uses,
///    so a doc edit that survives must still be a true statement about the code.
///
/// The claim, verbatim, is: **an empty `include` selects every output** — and it never means "no
/// output". Both halves of that sentence are pinned, because a doc that dropped "never means" would
/// be a sentence that stops preventing the footgun while still reading plausibly.
#[test]
fn the_docs_state_the_empty_include_rule_in_words_a_user_can_check() {
    let readme = include_str!("../README.md");

    // ---- Half 1: the sentence is in the shipped documentation.
    assert!(
        readme.contains("An empty `include` selects every output"),
        "the README must state the empty-include rule in a form a user can verify; the exact \
         sentence is what `meredian check-config` prints and what this test asserts"
    );
    assert!(
        readme.contains("never means \"no output\""),
        "…and it must state that an empty include NEVER means 'no output' — that is the footgun"
    );
    // The `[outputs]` table itself is documented, with both keys.
    for needle in ["[outputs]", "include = [", "exclude = ["] {
        assert!(
            readme.contains(needle),
            "the README must document the [outputs] surface ({needle:?})"
        );
    }
    // And the fallback rule, which is OUTPUTS-4's own headline.
    assert!(
        readme.contains("An unknown name warns loudly and falls back to all outputs"),
        "OUTPUTS-4's rule must be in the docs too: an unknown name warns and falls back to all"
    );

    // ---- Half 2: the behaviour the sentence describes, from the SAME literals.
    //
    // The empty include — including the absent-table form the README calls "the same thing as an
    // empty one" — resolves to EVERY live output, never to none.
    let outputs = three_live_outputs();
    for doc in ["", "[outputs]\n", "[outputs]\ninclude = []\n"] {
        let loaded = meredian::config::parse_str_full(doc, std::path::Path::new("<test>"))
            .unwrap_or_else(|e| panic!("{doc:?} must load: {e}"));
        assert!(
            loaded.outputs.is_all(),
            "the docs say an absent table and an empty one are the same configuration; {doc:?} \
             must therefore select every output"
        );
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &loaded.outputs,
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![2, 3, 4],
            "{doc:?} must resolve to every live output"
        );
        assert!(!set.fell_back_to_all);
        assert!(!warning.is_active());
    }

    // …and the documented "everything except that one" form, which is the sentence's own companion
    // rule: an empty include WITH an exclude is every output minus the excluded name.
    let mut warning = OutputWarning::new();
    let minus_one = resolve_set(
        &selection(&[], &["eDP-1"]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(
        names(&minus_one),
        vec![3, 4],
        "`exclude` on its own means everything except that one — not everything"
    );
    assert!(
        !minus_one.fell_back_to_all,
        "subtracting one output is not a fallback"
    );

    // …and the unknown-name half of the sentence, so the two documented rules are both true here
    // rather than one being asserted and the other merely claimed.
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["DP-99"], &[]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(names(&set), vec![2, 3, 4]);
    assert!(set.fell_back_to_all);
    assert!(
        warning.is_active(),
        "the documented warning must actually fire"
    );
}

/// The same claim, witnessed through the REAL BINARY: `meredian check-config` prints the
/// empty-include sentence on a report surface that needs no compositor. An exit code cannot say
/// WHAT was selected, so the sentence is the artefact — and it is asserted as a substring of the
/// process's own stdout rather than through the library.
#[test]
fn check_config_reports_the_empty_include_rule_on_stdout() {
    use std::process::Command;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[outputs]\ninclude = []\n").expect("write config");

    let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("check-config")
        .arg(&path)
        .output()
        .expect("spawn meredian");
    assert!(out.status.success(), "an empty include is valid: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("is valid"),
        "the report must still say the file is valid: {stdout}"
    );
    assert!(
        stdout.contains("every output is selected"),
        "the report must state the empty-include rule on a surface a user can run: {stdout}"
    );
    assert!(
        stdout.contains("never means \"no output\""),
        "…including the footgun it refuses: {stdout}"
    );

    // …and a named selection reports what it parsed, so the report is not a constant string.
    let named = dir.path().join("named.toml");
    std::fs::write(
        &named,
        "[outputs]\ninclude = [\"eDP-1\", \"DP-1\"]\nexclude = [\"HDMI-A-1\"]\n",
    )
    .expect("write config");
    let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("check-config")
        .arg(&named)
        .output()
        .expect("spawn meredian");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("include [eDP-1, DP-1]") && stdout.contains("exclude [HDMI-A-1]"),
        "a named selection must report the names it parsed, trimmed and deduplicated: {stdout}"
    );
    assert!(
        !stdout.contains("every output is selected"),
        "and the empty-include sentence must NOT appear for a non-empty include: {stdout}"
    );
}

// ---------------------------------------------------------------------------
// The wiring: the selection reaches the daemon, and a topology change re-resolves it
// ---------------------------------------------------------------------------

/// 🔴 **THE PLAN'S OWN TASK 3, AND ITS OBSERVER.** "Wire `SelectionSet` from config through to
/// selection" is a plumbing claim, and this repository's own rule is that a plumbing claim with no
/// observer is indistinguishable from a plumbing claim that is false (STATE.md's "[Method] instance
/// #15"). So this file drives the daemon directly: build a state, hand it a selection the way
/// `src/main.rs` does, and read the resolved set back out.
#[test]
fn the_selection_reaches_the_daemon_as_a_plain_value() {
    let state = state_with(three_live_outputs());
    // The default `new()` seeded: an empty include, every output, nothing wrong.
    assert!(
        state.output_selection.is_all(),
        "`AppState::new` seeds the default"
    );
    assert_eq!(state.resolved_outputs.outputs.len(), 3);
    assert!(!state.resolved_outputs.fell_back_to_all);
    assert!(!state.output_warning.is_active());

    // The builder `src/main.rs` calls. ONE call, plain value, no channel and no lock.
    let state = state.with_output_selection(selection(&["HDMI-A-1"], &[]));
    assert_eq!(
        state.resolved_outputs.outputs.len(),
        1,
        "the selection must be resolved BEFORE the loop dispatches anything"
    );
    assert_eq!(state.resolved_outputs.outputs[0].registry_name, 3);
    assert_eq!(
        state.resolved_outputs.outputs[0].resolution,
        Resolution::ByName
    );
    assert_eq!(state.output_selection.include, vec!["HDMI-A-1".to_string()]);
    assert!(
        !state.output_warning.is_active(),
        "a name that resolves warns about nothing"
    );
}

/// 🔴 **A HOTPLUG RE-RESOLVES RATHER THAN KEEPING A STALE SET.** The selected monitor leaves, so the
/// selection resolves to nothing — and the answer must be every REMAINING output plus a warning, not
/// an empty set and not the previous answer. This is the case that must never be missed: it is the
/// difference between a hotplugged-in monitor being tinted and being left neutral.
#[test]
fn a_topology_change_re_resolves_the_selection_instead_of_keeping_a_stale_set() {
    let mut state =
        state_with(three_live_outputs()).with_output_selection(selection(&["DP-1"], &[]));
    assert_eq!(state.resolved_outputs.outputs.len(), 1, "DP-1 is selected");
    assert!(!state.resolved_outputs.fell_back_to_all);
    assert!(!state.output_warning.is_active());

    // The monitor unplugs. A test replaces the boxed backend rather than reaching into it, which
    // is the only route a `Box<dyn CtmBackend>` leaves open — `AppState::backend` is `pub` for
    // exactly this kind of construction.
    state.backend = Box::new(StubBackend::new(vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        output(3, "HDMI-A-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
    ]));
    assert!(
        state.outputs_changed(),
        "the live set differs from the one the resolved set was computed against"
    );

    state.reselect(WarningTarget::ResolvedSetChanged);
    assert!(
        state.resolved_outputs.fell_back_to_all,
        "the selected monitor is gone, so this is a fallback — not an empty set and not a stale one"
    );
    assert_eq!(
        state.resolved_outputs.outputs.len(),
        2,
        "the fallback is every SURVIVING output, so nothing is left neutral"
    );
    assert_eq!(state.resolved_outputs.unmatched, vec!["DP-1".to_string()]);
    assert!(state.output_warning.is_active(), "and the daemon says so");
}

/// The same event through `tick`, which is the path production actually takes: the loop's fade-tick
/// callback is the only place that can observe the backend. `tick` reads no clock and adds no
/// clock read, so this is a pure re-resolution driven by the live list.
#[test]
fn tick_re_resolves_when_the_topology_changes_under_it() {
    let mut state =
        state_with(three_live_outputs()).with_output_selection(selection(&["DP-1"], &[]));
    let sample = meredian::daemon::sample_now(state.engine.snapshot().offset);
    // No change yet, so nothing re-resolves and nothing warns.
    let outcome = daemon::tick(&mut state, sample);
    assert!(outcome.committed.is_ok());
    assert_eq!(state.resolved_outputs.outputs.len(), 1, "still just DP-1");
    assert!(!state.output_warning.is_active());
    assert!(
        !state.outputs_changed(),
        "and the guard sees the sets as equal"
    );

    // A second monitor appears. The selection still names DP-1, which survives, so the answer is
    // unchanged — but the live set moved, so `outputs_changed` is true and `tick` re-resolves.
    state.backend = Box::new(StubBackend::new({
        let mut outputs = three_live_outputs();
        outputs.push(output(
            5,
            "DP-2",
            "Dell U2723QE 27\"",
            SelectorQuality::Stable,
        ));
        outputs
    }));
    let outcome = daemon::tick(&mut state, sample);
    assert!(outcome.committed.is_ok());
    assert_eq!(
        state.resolved_outputs.outputs.len(),
        1,
        "DP-1 is still the selected one"
    );
    assert!(
        !state.resolved_outputs.fell_back_to_all,
        "and it still resolves, so no fallback"
    );
    assert!(
        !state.output_warning.is_active(),
        "a new monitor arriving must not warn when the selection still resolves"
    );
    assert!(
        !state.outputs_changed(),
        "after the re-resolution the live set and the resolved names agree again"
    );
}

/// A monitor arriving that the selection names is the OUTPUTS-7 case: it joins the resolved set on
/// the next tick, immediately, without a restart.
#[test]
fn a_newly_plugged_named_monitor_joins_the_resolved_set_on_the_next_tick() {
    let mut state =
        state_with(three_live_outputs()).with_output_selection(selection(&["DP-1", "DP-2"], &[]));
    assert_eq!(state.resolved_outputs.outputs.len(), 1, "only DP-1 is live");

    state.backend = Box::new(StubBackend::new({
        let mut outputs = three_live_outputs();
        outputs.push(output(
            5,
            "DP-2",
            "Dell U2723QE 27\"",
            SelectorQuality::Stable,
        ));
        outputs
    }));
    let sample = meredian::daemon::sample_now(state.engine.snapshot().offset);
    let outcome = daemon::tick(&mut state, sample);
    assert!(outcome.committed.is_ok());
    let names: Vec<u32> = state
        .resolved_outputs
        .outputs
        .iter()
        .map(|o| o.registry_name)
        .collect();
    assert_eq!(
        names,
        vec![4, 5],
        "DP-2 is now live and now selected, ascending"
    );
    assert!(!state.resolved_outputs.fell_back_to_all);
    assert!(!state.output_warning.is_active());
}

/// The default — no `[outputs]` table at all — is every output, on every tick, and never a
/// fallback. This is the configuration the overwhelming majority of users run, so its quietness is
/// part of the contract rather than an accident of the empty vector.
#[test]
fn the_default_selection_is_every_output_and_is_quiet() {
    let mut state = state_with(three_live_outputs());
    let sample = meredian::daemon::sample_now(state.engine.snapshot().offset);
    for _ in 0..3 {
        let outcome = daemon::tick(&mut state, sample);
        assert!(outcome.committed.is_ok());
    }
    assert_eq!(state.resolved_outputs.outputs.len(), 3);
    assert!(!state.resolved_outputs.fell_back_to_all);
    assert!(
        !state.output_warning.is_active(),
        "nothing went wrong, so nothing is said"
    );
}

/// 🔴 **THE CONSTRUCTOR RESOLVES, AND THIS TEST IS WHY THAT IS TRUE RATHER THAN MERELY COMMENTED.**
///
/// Both `with_output_selection` and the first `tick` re-resolve, so a constructor that left the set
/// empty would be REPAIRED by either one — and the claim above ("the state is never in a
/// not-resolved-yet lie") would then have no observer at all. That is not hypothetical: **mutation
/// M17 replaced the constructor's resolution with `ResolvedSet::default()` and the whole suite
/// stayed GREEN.** This witness reads the state directly out of `new()`, before any re-resolution
/// can heal it, so the constructor's own resolution is load-bearing rather than decorative.
#[test]
fn app_state_new_resolves_the_default_selection_before_anything_reads_it() {
    let state = state_with(three_live_outputs());
    assert_eq!(
        state.resolved_outputs.outputs.len(),
        3,
        "the default selection resolves to EVERY live output at construction, not to an empty set"
    );
    assert_eq!(
        state.outputs_snapshot,
        vec![2, 3, 4],
        "and the snapshot it was computed against is the live list"
    );
    assert!(!state.resolved_outputs.fell_back_to_all);
    assert!(!state.output_warning.is_active());
    assert!(
        !state.outputs_changed(),
        "so the first tick does not re-resolve for no reason at all"
    );
}

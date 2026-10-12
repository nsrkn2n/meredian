//! PHASE 6, plan 06-01 — the resolution chain driven through its PUBLIC API.
//!
//! # WHY AN INTEGRATION TEST ON TOP OF THE IN-MODULE ONE
//!
//! `src/outputs.rs` already tests the chain from inside the crate. This file exists because
//! "the function works" and "the function is REACHABLE" are different claims, and only the second
//! one is what a later caller sees: a visibility regression — the module re-gated `pub(crate)`, or
//! the fixture types moved behind a feature — would leave the in-module suite green and break
//! every real consumer at once. The chain is OUTPUTS-2's whole substance, so its public surface is
//! pinned here by being USED here.
//!
//! The fixtures are built by hand rather than lifted from the adapter because the chain is a pure
//! function of `OutputInfo` — and the shapes that matter (an `Index` output carrying a *fabricated*
//! name, a mirrored pair sharing a description, registry names that are not vector positions) are
//! exactly the shapes no live compositor would produce on request. What proves those shapes are
//! reachable in production is `tests/protocol_below_v4.rs`, which drives the real adapter over a
//! real wire.

use meredian::adapters::fake::{FakeBackend, FakeOutput};
use meredian::backend::{BackendEvent, CtmBackend, OutputInfo, SelectorQuality};
use meredian::config::SelectionSet;
use meredian::outputs::{
    ChainFallback, OutputWarning, Resolution, WarningTarget, resolve_selector, resolve_set,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// One output by hand. `bound_version` follows the quality, because that is the production
/// relationship (`src/adapters/hyprland.rs`): a bind below `wl_output` v4 is the only way
/// `selector_quality` can be `Index`, and a v4 bind is the only way it can be `Stable`.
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
        // No compositor mirror report: `None` means "not known to be mirrored", never
        // "not mirrored". Tests that care build the field explicitly.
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

// ---------------------------------------------------------------------------
// Step 1 — the wl_output v4 `name`
// ---------------------------------------------------------------------------

#[test]
fn a_v4_name_resolves_and_reports_that_it_was_the_name() {
    for (selector, expected) in [("eDP-1", 2u32), ("HDMI-A-1", 3), ("DP-1", 4)] {
        let resolved = resolve_selector(selector, &three_live_outputs())
            .unwrap_or_else(|| panic!("{selector} must resolve"));
        assert_eq!(resolved.registry_name, expected);
        assert_eq!(
            resolved.resolution,
            Resolution::ByName,
            "{selector} is a name"
        );
        assert_eq!(resolved.quality, SelectorQuality::Stable);
    }
}

#[test]
fn a_best_effort_name_resolves_too_and_says_so() {
    // BestEffort means one of the two strings arrived (or they disagreed). The name still means
    // something, so the chain still uses it — but the report must not launder it into `Stable`.
    let outputs = vec![output(2, "DP-1", "", SelectorQuality::BestEffort)];
    let resolved = resolve_selector("DP-1", &outputs).expect("a BestEffort name resolves");
    assert_eq!(resolved.resolution, Resolution::ByName);
    assert_eq!(
        resolved.quality,
        SelectorQuality::BestEffort,
        "the quality is the adapter's own measurement and must survive the chain unchanged"
    );
}

// ---------------------------------------------------------------------------
// Step 2 — the wl_output v4 `description`, ranked strictly below
// ---------------------------------------------------------------------------

#[test]
fn a_description_resolves_when_no_name_matched() {
    let outputs = vec![
        // A name that arrived without its partner, so the quality is BestEffort and the
        // description is empty: the selector can only match the OTHER output's description.
        output(2, "eDP-1", "", SelectorQuality::BestEffort),
        output(3, "", "Dell U2723QE 27\"", SelectorQuality::BestEffort),
    ];
    let resolved =
        resolve_selector("Dell U2723QE 27\"", &outputs).expect("the description resolves");
    assert_eq!(resolved.resolution, Resolution::ByDescription);
    assert_eq!(resolved.registry_name, 3);
}

#[test]
fn a_name_outranks_a_description() {
    // THE RANKING, and why it is not slice order: the matching name belongs to the LATER output and
    // the matching description to the earlier one, so a first-match-wins loop without ranking would
    // answer with the description's output.
    let outputs = vec![
        output(2, "eDP-1", "Some Monitor's Name", SelectorQuality::Stable),
        output(3, "DP-1", "eDP-1", SelectorQuality::Stable),
    ];
    let resolved = resolve_selector("eDP-1", &outputs).expect("one of them resolves");
    assert_eq!(
        resolved.registry_name, 2,
        "the NAME must win even though the description match sits earlier in the list"
    );
    assert_eq!(resolved.resolution, Resolution::ByName);
}

// ---------------------------------------------------------------------------
// Step 3 — the registry global name
// ---------------------------------------------------------------------------

#[test]
fn the_index_step_matches_the_registry_name_not_the_vector_position() {
    let outputs = three_live_outputs();
    // Positions 0,1,2 hold registry names 2,3,4. A position-matching implementation answers "2"
    // with the third entry, and "4" with nothing at all — so this assertion is discriminating
    // rather than merely decorative.
    for (selector, expected_name) in [("2", 2u32), ("3", 3), ("4", 4)] {
        let resolved = resolve_selector(selector, &outputs)
            .unwrap_or_else(|| panic!("registry name {selector} must resolve"));
        assert_eq!(
            resolved.registry_name, expected_name,
            "selector '{selector}'"
        );
        assert_eq!(resolved.resolution, Resolution::ByIndex);
    }
    assert_eq!(
        resolve_selector("5", &outputs),
        None,
        "there is no global named 5, and a parseable number is not a match by itself"
    );
}

#[test]
fn a_selector_that_is_only_a_number_prefers_a_name_over_the_index_step() {
    // A perverse but possible fixture: an output whose NAME is itself the string "2". Step 1 must
    // win, because the chain's order is the requirement, not its convenience.
    let outputs = vec![
        output(7, "2", "weird", SelectorQuality::Stable),
        output(9, "", "", SelectorQuality::Index),
    ];
    let resolved = resolve_selector("2", &outputs).expect("something resolves");
    assert_eq!(resolved.registry_name, 7, "the NAME must answer first");
    assert_eq!(resolved.resolution, Resolution::ByName);
}

// ---------------------------------------------------------------------------
// The load-bearing guard
// ---------------------------------------------------------------------------

#[test]
fn an_index_quality_output_is_never_matched_by_its_name_or_description() {
    // A below-v4 bind leaves `output_name` and `description` EMPTY in production; the adapter
    // guarantees that (`src/adapters/hyprland.rs`). A fixture can still put strings there, and
    // those strings are the fabrication the guard exists to refuse.
    let outputs = vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        output(3, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Index),
    ];
    // The selector matches BOTH names. Only the Stable one may answer.
    let resolved = resolve_selector("eDP-1", &outputs).expect("the Stable output must answer");
    assert_eq!(
        resolved.registry_name, 2,
        "an Index output's name is a below-v4 bind's absence made concrete: honouring it would \
         select the wrong screen and report Stable"
    );
    assert_eq!(resolved.quality, SelectorQuality::Stable);

    // The same string is ALSO an Index output's description. Step 2 refuses it for the same reason.
    let resolved = resolve_selector("Chimei Innolux 0x14C3", &outputs)
        .expect("the Stable description must answer");
    assert_eq!(resolved.registry_name, 2);
    assert_eq!(resolved.resolution, Resolution::ByDescription);

    // And when the ONLY claimant is Index, there is no answer at all — not a fallback to the
    // fabricated name, and not a fallback to the index step for a non-numeric selector.
    let index_only = vec![output(
        3,
        "eDP-1",
        "Chimei Innolux 0x14C3",
        SelectorQuality::Index,
    )];
    assert_eq!(resolve_selector("eDP-1", &index_only), None);
    assert_eq!(resolve_selector("Chimei Innolux 0x14C3", &index_only), None);
    // Its registry name, by contrast, is honest and works.
    assert_eq!(
        resolve_selector("3", &index_only).map(|r| (r.registry_name, r.resolution)),
        Some((3, Resolution::ByIndex))
    );
}

// ---------------------------------------------------------------------------
// Mirrored pairs, determinism, and the two `None`s
// ---------------------------------------------------------------------------

#[test]
fn a_mirrored_pair_sharing_a_description_still_resolves_each_by_its_name() {
    // OUTPUTS-3's shape: two monitors driven from one signal share a model string entirely. The
    // description can name NEITHER of them, and a name must resolve to exactly its own output.
    let outputs = vec![
        output(8, "DP-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
        output(9, "DP-2", "Dell U2723QE 27\"", SelectorQuality::Stable),
    ];
    for (selector, expected) in [("DP-1", 8u32), ("DP-2", 9)] {
        let resolved = resolve_selector(selector, &outputs)
            .unwrap_or_else(|| panic!("{selector} must resolve to exactly one output"));
        assert_eq!(resolved.registry_name, expected);
        assert_eq!(resolved.resolution, Resolution::ByName);
    }
    // The shared description resolves to ONE answer — the first in the adapter's order — and never
    // to "both", because `resolve_selector` returns one output or none.
    let by_description = resolve_selector("Dell U2723QE 27\"", &outputs).unwrap();
    assert_eq!(by_description.resolution, Resolution::ByDescription);
    assert_eq!(by_description.registry_name, 8);
}

#[test]
fn the_first_match_is_stable_in_ascending_registry_order() {
    // The adapter's list is a BTreeMap, so its order is deterministic; this function does NOT sort.
    // Reversing the input reverses the answer, which is the proof that the order comes from the
    // caller and not from a sort inside here.
    let mut outputs = vec![
        output(7, "DP-1", "older", SelectorQuality::Stable),
        output(3, "DP-1", "newer", SelectorQuality::Stable),
    ];
    assert_eq!(
        resolve_selector("DP-1", &outputs).map(|r| r.registry_name),
        Some(7)
    );
    outputs.reverse();
    assert_eq!(
        resolve_selector("DP-1", &outputs).map(|r| r.registry_name),
        Some(3)
    );
}

#[test]
fn a_selector_matching_nothing_resolves_to_none() {
    let outputs = three_live_outputs();
    for selector in ["HDMI-A-2", "eDP-2", "dp-1", "DP-1 ", " DP-1"] {
        assert_eq!(
            resolve_selector(selector, &outputs),
            None,
            "'{selector}' is not a name, not a description, and not a registry name"
        );
    }
    // The comparisons are exact, including case: the chain refuses to guess, because a near-miss
    // selected as if it were a hit is the silent-wrong-screen failure this module exists to prevent.
    assert_eq!(resolve_selector("dp-1", &outputs), None);
}

#[test]
fn an_empty_or_whitespace_selector_is_no_selector_at_all() {
    // 06-02 turns this into ALL, quietly (D6) — silently, not with a warning. Distinguishing it here
    // from "matched nothing" is what keeps that policy implementable.
    let outputs = three_live_outputs();
    for selector in ["", " ", "\t", " \n "] {
        assert_eq!(resolve_selector(selector, &outputs), None, "'{selector:?}'");
    }
}

#[test]
fn an_empty_output_list_resolves_to_none_for_any_selector() {
    // Nothing to resolve against. Not a panic, and not a "the first one would have been it".
    assert_eq!(resolve_selector("DP-1", &[]), None);
    assert_eq!(resolve_selector("1", &[]), None);
}

// ---------------------------------------------------------------------------
// The warning, from outside the crate
// ---------------------------------------------------------------------------

#[test]
fn the_warning_is_latched_and_never_refires_without_a_change() {
    let mut warning = OutputWarning::new();
    assert!(!warning.is_active(), "nothing has gone wrong yet");
    assert!(
        warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3),
        "an unusable selector says so at startup"
    );
    // The per-frame arm: the same call three more times, which is what a 20 Hz caller would do.
    for _ in 0..3 {
        assert!(
            !warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3),
            "the same state must not warn twice — journald's rate limit would hide it"
        );
    }
    assert!(warning.is_active());
    // Topology change, then selector change: each is a new event.
    assert!(warning.note(WarningTarget::ResolvedSetChanged, Some("DP-99"), 0, 2));
    assert!(!warning.note(WarningTarget::ResolvedSetChanged, Some("DP-99"), 0, 2));
    assert!(warning.note(WarningTarget::ResolvedSetChanged, Some("DP-42"), 0, 2));
    // Resolution stands the warning DOWN, and it can fire again afterwards.
    assert!(!warning.note(WarningTarget::ResolvedSetChanged, Some("DP-1"), 1, 2));
    assert!(!warning.is_active());
    assert!(warning.note(WarningTarget::Startup, Some("DP-98"), 0, 2));
}

#[test]
fn the_warning_is_silent_when_the_selector_resolved() {
    // A selector that resolves never warns — including the empty selector that 06-02 turns into
    // ALL, which is why the daemon can be quiet about a deliberate "no selector".
    let mut warning = OutputWarning::new();
    assert!(!warning.note(WarningTarget::Startup, None, 3, 3));
    assert!(!warning.note(WarningTarget::Startup, Some("DP-1"), 1, 3));
    assert!(!warning.is_active());
    // And with no live outputs there is nothing to fall back TO.
    assert!(!warning.note(WarningTarget::Startup, Some("DP-1"), 0, 0));
}

// ---------------------------------------------------------------------------
// 06-07 — the chain's degradation notes, through the public API
// ---------------------------------------------------------------------------

/// One selection with an include list and no excludes: the shape every case below needs.
fn selection(include: &[&str]) -> SelectionSet {
    SelectionSet {
        include: include.iter().map(|s| (*s).to_string()).collect(),
        exclude: Vec::new(),
    }
}

/// The chain's lower rung is ANNOUNCED, and the latch makes the identical second event silent.
/// The silence is proved through `note_chain`'s return value — "the only observable thing a
/// stderr line has" (this file's own precedent) — with the non-empty assertion FIRST carrying
/// the RED if `resolve_set` never latched: `note_chain` on an empty slice stands down and
/// returns `false`, so it must not be the sole witness.
#[test]
fn a_lower_rung_match_is_announced_and_latches() {
    let outputs = three_live_outputs();
    let mut warning = OutputWarning::new();
    resolve_set(
        &selection(&["Dell U2723QE 27\""]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    let observed = warning.chain_state().to_vec();
    assert!(
        !observed.is_empty(),
        "the description match must latch a Step notice"
    );
    assert_eq!(
        observed,
        vec![ChainFallback::Step {
            selector: "Dell U2723QE 27\"".to_string(),
            step: Resolution::ByDescription,
            output: "HDMI-A-1".to_string(),
        }],
        "the notice names the selector, the step and the matched output's label"
    );

    // A second, identical resolve: silent, and the latch must not have moved.
    resolve_set(
        &selection(&["Dell U2723QE 27\""]),
        &outputs,
        &mut warning,
        WarningTarget::ResolvedSetChanged,
    );
    assert_eq!(warning.chain_state().to_vec(), observed);
    assert!(!warning.note_chain(WarningTarget::ResolvedSetChanged, &observed));

    // A CHANGED state re-fires: the same call with a different notice returns `true`.
    let index = ChainFallback::Step {
        selector: "3".to_string(),
        step: Resolution::ByIndex,
        output: "HDMI-A-1".to_string(),
    };
    assert!(
        warning.note_chain(
            WarningTarget::ResolvedSetChanged,
            std::slice::from_ref(&index)
        ),
        "a changed state is a new event"
    );
    assert_eq!(warning.chain_state(), std::slice::from_ref(&index));
}

/// Every sub-Stable identity is announced once, ascending by registry name, with the report's own
/// `registry-N` spelling for a below-v4 bind — and a fully Stable set records nothing.
#[test]
fn a_below_v4_and_best_effort_identity_are_announced_by_their_labels() {
    let outputs = vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        output(7, "", "", SelectorQuality::Index),
        output(8, "HDMI-A-1", "", SelectorQuality::BestEffort),
    ];
    let mut warning = OutputWarning::new();
    resolve_set(
        &selection(&["eDP-1"]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(
        warning.chain_state().to_vec(),
        vec![
            ChainFallback::Index {
                label: "registry-7".to_string(),
                registry_name: 7
            },
            ChainFallback::BestEffort {
                label: "HDMI-A-1".to_string(),
                registry_name: 8
            },
        ],
        "one notice per sub-Stable output, ascending by registry name"
    );

    // The positive control: the same selection over a fully Stable set records nothing, so the
    // notices are the data and not the shape of the fixture.
    let mut warning = OutputWarning::new();
    resolve_set(
        &selection(&["eDP-1"]),
        &three_live_outputs(),
        &mut warning,
        WarningTarget::Startup,
    );
    assert!(warning.chain_state().is_empty());
}

/// 🔴 **OUTPUTS-3: THE DOCUMENTED CLAIM AND THE MACHINERY ARE PINNED TO EACH OTHER.**
///
/// Half 1 asserts the README's words verbatim — the best-effort statement and the `wl_output`
/// name spec's two clauses ("not guaranteed to be persistent across sessions", "not necessarily
/// a DRM connector name") — and half 2 asserts the behaviour those words promise, from the SAME
/// literals: "a match at a lower step prints a warning naming the selector and the output it
/// matched". A doc edit that survives must still be a true statement about the code, the same
/// way 06-02's empty-include witness pins its README sentence against `resolve_set`'s behaviour
/// (the 05-05 lesson: a heading once satisfied a scope assertion while the body sentence was
/// corrupted, so this witness pins SENTENCES).
#[test]
fn the_docs_state_selectors_are_best_effort_and_quote_the_spec() {
    // ---- Half 1: the sentences are in the shipped documentation, verbatim.
    let readme = include_str!("../README.md");
    for needle in [
        "best-effort and never guaranteed",
        "not guaranteed to be persistent across sessions",
        "not necessarily a DRM connector name",
    ] {
        assert!(
            readme.contains(needle),
            "README.md must state {needle:?} — the Output Selection section's own words"
        );
    }

    // ---- Half 2: the behaviour the sentences promise, from the SAME literals.
    //
    // "a match at a lower step prints a warning naming the selector and the output it matched" —
    // the description-only selector is that lower-step match, and the machine must HOLD the
    // notice. (The line itself goes to stderr; `chain_state` is the observable decision, exactly
    // as `is_active` is for the selector-level warning.)
    let outputs = three_live_outputs();
    let mut warning = OutputWarning::new();
    resolve_set(
        &selection(&["Dell U2723QE 27\""]),
        &outputs,
        &mut warning,
        WarningTarget::Startup,
    );
    let observed = warning.chain_state().to_vec();
    assert!(
        !observed.is_empty(),
        "the README promises 'a match at a lower step prints a warning'; the machinery must hold one"
    );
    assert_eq!(
        observed,
        vec![ChainFallback::Step {
            selector: "Dell U2723QE 27\"".to_string(),
            step: Resolution::ByDescription,
            output: "HDMI-A-1".to_string(),
        }],
        "…naming the selector and the output it matched"
    );
}

// ---------------------------------------------------------------------------
// The quality reaches a CONSUMER, not just this test's fixtures
// ---------------------------------------------------------------------------

/// OUTPUTS-2's end-to-end half: a selector quality published on the event stream arrives at the
/// consumer intact, for all three tiers.
///
/// ⚠️ SCOPED HONESTLY. The wire-level derivation of the quality is witnessed in
/// `tests/protocol_below_v4.rs`, which drives the real Hyprland adapter over a real session. What
/// this test adds is the *transport*: `BackendEvent::OutputsChanged(Vec<OutputInfo>)` carries the
/// value a consumer will read, and the chain answers a payload that came off that channel exactly as
/// it answers a hand-built one. `FakeBackend` cannot produce an `Index` output itself (its fixtures
/// are all `Stable`, by design — see `src/adapters/fake.rs`), so the payload here is constructed
/// directly; the claim being witnessed is that nothing between the adapter's derivation and the
/// consumer launders it.
#[test]
fn every_selector_quality_survives_the_outputs_changed_event() {
    let published = vec![
        OutputInfo {
            registry_name: 7,
            bound_version: 3,
            output_name: String::new(),
            description: String::new(),
            selector_quality: SelectorQuality::Index,
            mirror_of: None,
        },
        OutputInfo {
            registry_name: 8,
            bound_version: 4,
            output_name: "HDMI-A-1".to_string(),
            description: String::new(),
            selector_quality: SelectorQuality::BestEffort,
            mirror_of: None,
        },
        OutputInfo {
            registry_name: 9,
            bound_version: 4,
            output_name: "DP-1".to_string(),
            description: "AMD Radeon PRO WX 3200".to_string(),
            selector_quality: SelectorQuality::Stable,
            mirror_of: None,
        },
    ];

    let mut backend = FakeBackend::new(vec![FakeOutput {
        id: 7,
        mirror_of: None,
    }]);
    backend.push_event(BackendEvent::OutputsChanged(published.clone()));
    let events = backend.events();
    let received = match events.try_recv() {
        Ok(BackendEvent::OutputsChanged(v)) => v,
        other => panic!("expected OutputsChanged, got {other:?}"),
    };

    assert_eq!(
        received, published,
        "the payload must arrive byte-for-byte: no tier is dropped or substituted on the way"
    );
    let qualities: Vec<SelectorQuality> = received.iter().map(|o| o.selector_quality).collect();
    assert_eq!(
        qualities,
        vec![
            SelectorQuality::Index,
            SelectorQuality::BestEffort,
            SelectorQuality::Stable
        ],
        "a consumer can read the quality of EVERY live output"
    );

    // And the chain treats the transported payload exactly as it treats a fixture.
    assert_eq!(
        resolve_selector("HDMI-A-1", &received).map(|r| (r.registry_name, r.resolution, r.quality)),
        Some((8, Resolution::ByName, SelectorQuality::BestEffort))
    );
    assert_eq!(
        resolve_selector("DP-1", &received).map(|r| r.resolution),
        Some(Resolution::ByName)
    );
    assert_eq!(
        resolve_selector("7", &received).map(|r| (r.registry_name, r.resolution)),
        Some((7, Resolution::ByIndex)),
        "the Index output answers only by its registry name, off the event payload too"
    );
}

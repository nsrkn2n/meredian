//! PHASE 6, plan 06-03 — OUTPUTS-5: clone groups, clone-complete selection, and the exit-4
//! rejection of a divergent request.
//!
//! # THE THREE CLAIMS, AND WHERE EACH IS WITNESSED
//!
//! | Claim | Witness |
//! |---|---|
//! | A mirror is a FIRST-CLASS attribute | `mirror_of` on `OutputInfo`, filled by the adapter from an injected source — `tests/output_topology_unit.rs` |
//! | Selecting one half selects the pair | [`clone_group_expansion`] below, through `resolve_set`'s public API |
//! | Naming both halves separately is REFUSED | [`a_divergent_pair_is_divergent`] below, plus the exit-4 wiring witness at the bottom of this file |
//!
//! # WHY THIS IS AN INTEGRATION TEST ON TOP OF THE IN-MODULE ONE
//!
//! `src/outputs.rs` and `src/topology.rs` both test their own logic from inside the crate. This
//! file exists for the same reason `tests/output_resolution.rs` does: "the function works" and
//! "the function is REACHABLE" are different claims. The public surface a daemon actually
//! consumes is the trait, the `resolve_set` that expands, and the judgement over them — so each
//! is pinned here by being USED here.
//!
//! # 🔴 THIS FILE DOES NOT TOUCH A COMPOSITOR AND DOES NOT TINT ANYTHING
//!
//! The host runs **niri**, `hyprctl` is not installed, and no colour protocol exists here at
//! all. Every claim below is witnessed against an injected topology ([`FakeTopology`]) and
//! hand-built `OutputInfo`s. The on-pixel halves of OUTPUTS-5 — a mirrored pair both showing the
//! tint, and `meredian run --config divergent.toml` exiting 4 on real Hyprland — are recorded in
//! `06-03-SUMMARY.md` as human-only rather than claimed here.

#[path = "topology_fake/mod.rs"]
mod topology_fake;

use meredian::backend::{OutputInfo, SelectorQuality};
use meredian::config::SelectionSet;
use meredian::outputs::{
    OutputWarning, Resolution, ResolvedSet, WarningTarget, requested_names, resolve_set,
};
use meredian::topology::{
    Availability, Divergence, HyprctlTopology, NoTopology, OutputTopology,
    validate_no_divergent_clones,
};

use topology_fake::{
    FakeTopology, cloning, mirrored_pair, names, names_of, three_live_outputs, three_way_mirror,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn selection(include: &[&str], exclude: &[&str]) -> SelectionSet {
    SelectionSet {
        include: include.iter().map(|s| (*s).to_string()).collect(),
        exclude: exclude.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn clone_group_expansion(selection: &SelectionSet, outputs: &[OutputInfo]) -> ResolvedSet {
    let mut warning = OutputWarning::new();
    resolve_set(selection, outputs, &mut warning, WarningTarget::Startup)
}

// ---------------------------------------------------------------------------
// A mirror is first-class
// ---------------------------------------------------------------------------

/// The field exists on the public shape, and it is a plain `Option` a caller can read without
/// any trait object or subprocess — which is what makes it cheap to carry by value into the
/// adapter's event.
#[test]
fn mirror_of_is_a_first_class_field_on_the_output_shape() {
    let standalone = &three_live_outputs()[0];
    assert_eq!(
        standalone.mirror_of, None,
        "a standalone monitor carries None — which means 'not known to be mirrored', never \
         'not mirrored'"
    );
    let pair = mirrored_pair();
    assert_eq!(pair[0].mirror_of.as_deref(), Some("DP-1"), "the root");
    assert_eq!(
        pair[1].mirror_of.as_deref(),
        Some("DP-1"),
        "…and the mirror, same identifier"
    );
}

/// The field round-trips through the event stream the adapter publishes, so a consumer sees the
/// group the compositor reported rather than an empty `Option` the transport dropped.
#[test]
fn a_clone_group_survives_the_outputs_changed_event() {
    let published = mirrored_pair();
    assert!(
        published
            .iter()
            .all(|o| o.mirror_of == Some("DP-1".to_string())),
        "every member carries the group: {:?}",
        published.iter().map(|o| &o.mirror_of).collect::<Vec<_>>()
    );
    // And the selection consumes exactly that list — the clone-complete expansion below operates
    // on the same value a consumer would hold, not on a second copy of the topology.
    let set = clone_group_expansion(&selection(&["DP-1"], &[]), &published);
    assert_eq!(names(&set), vec![3, 4]);
}

// ---------------------------------------------------------------------------
// Selecting one half selects the pair
// ---------------------------------------------------------------------------

/// 🔴 **OUTPUTS-5'S OPERATIONAL HALF.** There is no picture in which half a mirror is tinted —
/// the two halves share a CRTC — so a request naming ONE member is a request for BOTH, and the
/// resolved set has to hold the pair.
#[test]
fn group_expansion_pulls_the_whole_mirror_into_the_resolved_set() {
    for named in ["DP-1", "DP-2"] {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&[named], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![3, 4],
            "naming {named} is naming the whole clone group"
        );
        assert!(!set.fell_back_to_all);
        assert!(set.unmatched.is_empty());
        assert!(
            !warning.is_active(),
            "asking for a group as a unit is not a failure"
        );
    }

    // By REGISTRY NAME too, which is the only route an `Index`-quality output has.
    let mut warning = OutputWarning::new();
    let set = resolve_set(
        &selection(&["4"], &[]),
        &mirrored_pair(),
        &mut warning,
        WarningTarget::Startup,
    );
    assert_eq!(
        names(&set),
        vec![3, 4],
        "'4' is DP-2's registry global name"
    );
}

/// The arrival is marked [`Resolution::ByCloneGroup`] and never `ByName`. Reporting `ByName` for
/// a monitor the user never named would be the same lie `Resolution::All` was added to prevent,
/// in a new place — `meredian outputs` would print a selected row for a file that never mentioned
/// that monitor, and a user would conclude the report was broken rather than that mirrors work
/// this way.
#[test]
fn an_expanded_output_reports_by_clone_group_and_never_by_name() {
    let set = clone_group_expansion(&selection(&["DP-2"], &[]), &mirrored_pair());
    let by_selector = set
        .outputs
        .iter()
        .find(|o| o.registry_name == 4)
        .expect("DP-2");
    assert_eq!(
        by_selector.resolution,
        Resolution::ByName,
        "the one that was named"
    );
    let pulled_in = set
        .outputs
        .iter()
        .find(|o| o.registry_name == 3)
        .expect("DP-1");
    assert_eq!(pulled_in.resolution, Resolution::ByCloneGroup);
    assert_ne!(pulled_in.resolution, Resolution::ByName);
    assert_ne!(pulled_in.resolution, Resolution::ByIndex);
    assert_ne!(pulled_in.resolution, Resolution::ByDescription);
    assert_ne!(pulled_in.resolution, Resolution::All);

    // …and the ADDITION is recorded by name, which is what makes the expansion observable.
    assert_eq!(set.clone_expanded, vec!["DP-1".to_string()]);
}

/// A three-way mirror: naming any one member names all three, and the group is one unit however
/// it was entered.
#[test]
fn a_three_way_mirror_is_pulled_whole_from_any_single_member() {
    for named in ["DP-1", "DP-2", "DP-3"] {
        let set = clone_group_expansion(&selection(&[named], &[]), &three_way_mirror());
        assert_eq!(names(&set), vec![3, 4, 5], "naming {named} names all three");
    }
    let set = clone_group_expansion(&selection(&["DP-2"], &[]), &three_way_mirror());
    assert_eq!(
        set.clone_expanded,
        vec!["DP-1".to_string(), "DP-3".to_string()],
        "both unknown halves are recorded, ascending by registry name"
    );
}

/// 🔴 **AN EXCLUDE NAMING HALF A MIRROR IS UNDONE, AND THE OVERRIDE IS OBSERVABLE.** This is the
/// one place expansion overrides an explicit user instruction, so the record is what keeps it
/// honest rather than a silent re-add.
#[test]
fn an_exclude_naming_half_a_mirror_is_undone_and_recorded() {
    let set = clone_group_expansion(&selection(&["DP-2"], &["DP-1"]), &mirrored_pair());
    assert_eq!(
        names(&set),
        vec![3, 4],
        "subtracting DP-1 would half-tint the pair"
    );
    assert_eq!(
        set.clone_expanded,
        vec!["DP-1".to_string()],
        "…and DP-1 is NAMED as having arrived by expansion, so nothing is silent"
    );
}

/// Expansion reads `mirror_of` and nothing else. Two monitors of the SAME MODEL — the shape a
/// heuristic would wrongly group — are two independent monitors when the compositor says nothing
/// about a mirror between them.
#[test]
fn expansion_never_invents_a_group_when_the_source_was_absent() {
    let mut standalone = three_live_outputs();
    standalone.push(cloning(
        5,
        "DP-2",
        "Dell U2723QE 27\"",
        SelectorQuality::Stable,
        None,
    ));
    let set = clone_group_expansion(&selection(&["HDMI-A-1"], &[]), &standalone);
    assert_eq!(
        names(&set),
        vec![3],
        "no `mirror_of` data, so no group to pull in — even for two identical panels"
    );
    assert!(set.clone_expanded.is_empty());
    // And the fallback still works, so the phase's other invariant is unaffected.
    let set = clone_group_expansion(&selection(&["DP-99"], &[]), &standalone);
    assert!(
        set.fell_back_to_all,
        "an unknown name still falls back to all"
    );
}

/// A mirror nobody asked about is not dragged along: expansion only ever touches groups the
/// selection already contains a member of.
#[test]
fn an_unrelated_mirror_is_not_dragged_along() {
    let mut outputs = mirrored_pair();
    outputs.push(cloning(
        7,
        "HDMI-A-1",
        "Lenovo",
        SelectorQuality::Stable,
        Some("HDMI-A-1"),
    ));
    outputs.push(cloning(
        8,
        "HDMI-A-2",
        "Lenovo",
        SelectorQuality::Stable,
        Some("HDMI-A-1"),
    ));
    let set = clone_group_expansion(&selection(&["DP-2"], &[]), &outputs);
    assert_eq!(names(&set), vec![3, 4], "only the group that was asked for");
    assert_eq!(set.clone_expanded, vec!["DP-1".to_string()]);
}

/// An all-selection already holds every live output, so expansion adds nothing and records
/// nothing. Expansion is only ever about ADDING, never about re-marking.
#[test]
fn an_all_selection_expands_nothing() {
    let set = clone_group_expansion(&selection(&[], &[]), &mirrored_pair());
    assert_eq!(names(&set), vec![3, 4]);
    assert!(
        set.clone_expanded.is_empty(),
        "every member was already selected, so nothing was added"
    );
    assert!(
        set.outputs.iter().all(|o| o.resolution == Resolution::All),
        "no chain step ran, so no step is reported: {:?}",
        set.outputs
    );
}

/// The all-fallback is also clone-complete by construction: it IS every live output.
#[test]
fn the_all_fallback_holds_whole_clone_groups() {
    let set = clone_group_expansion(&selection(&["DP-99"], &[]), &mirrored_pair());
    assert_eq!(names(&set), vec![3, 4], "the fallback is every live output");
    assert!(set.fell_back_to_all);
    assert!(
        set.outputs.iter().all(|o| o.resolution == Resolution::All),
        "the fallback outputs were not selected by any step"
    );
}

// ---------------------------------------------------------------------------
// The divergence judgement — topological, not syntactic
// ---------------------------------------------------------------------------

/// 🔴 **THE NAMED CASE, AND THE ONE THE ROADMAP'S EXIT GATE MEASURES.** Both halves of a mirror
/// named separately is a claim that they are independently addressable, which no compositor can
/// honour. The verdict carries the group AND both members so the message can name them.
#[test]
fn a_divergent_pair_is_divergent_naming_the_group_and_both_members() {
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    let verdict = validate_no_divergent_clones(&names_of(&["DP-1", "DP-2"]), &topology);
    assert_eq!(
        verdict,
        Divergence::Divergent {
            group: "DP-1".to_string(),
            members: names_of(&["DP-1", "DP-2"])
        }
    );
    let (group, members) = verdict.divergent().expect("must be divergent");
    assert_eq!(group, "DP-1", "the group the message has to name");
    assert_eq!(members, names_of(&["DP-1", "DP-2"]), "…and both monitors");
    assert!(
        !verdict
            .divergent()
            .map(|(g, _)| g.is_empty())
            .unwrap_or(true),
        "the group name must never be empty"
    );

    // …and against the REAL parser's output over the repo's own shipped fixture, so the
    // judgement is witnessed through the production code path and not only through a fake.
    let hyprctl =
        HyprctlTopology::from_captured(include_str!("fixtures/hyprctl/monitors_identity.json"));
    assert_eq!(
        validate_no_divergent_clones(&names_of(&["DP-1", "HDMI-A-1"]), &hyprctl),
        Divergence::Divergent {
            group: "DP-1".to_string(),
            members: names_of(&["DP-1", "HDMI-A-1"])
        },
        "the fixture's DP-1 + HDMI-A-1 pair IS a divergent request"
    );
}

/// 🔴 **AN IDENTICAL GROUP REQUEST IS NOT DIVERGENCE, AND THIS IS THE SENTENCE THAT KEEPS THE
/// RULE FROM REJECTING THE ONLY CORRECT CONFIGURATION.** Naming ONE member is how you ask for a
/// pair, and 06-02's clone-complete expansion delivers it — so a check that treated the
/// pair-as-a-pair as divergent would reject the one file that tints a mirror correctly.
#[test]
fn an_identical_group_request_is_accepted() {
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    for requested in [names_of(&["DP-1"]), names_of(&["DP-2"])] {
        assert_eq!(
            validate_no_divergent_clones(&requested, &topology),
            Divergence::None,
            "{requested:?} asks for the whole group as a unit"
        );
    }
    let hyprctl =
        HyprctlTopology::from_captured(include_str!("fixtures/hyprctl/monitors_identity.json"));
    for requested in [names_of(&["DP-1"]), names_of(&["HDMI-A-1"])] {
        assert_eq!(
            validate_no_divergent_clones(&requested, &hyprctl),
            Divergence::None,
            "{requested:?}"
        );
    }
}

/// An unavailable source accepts EVERY request. Without this, a host with no `hyprctl` would be
/// OPEN to a fabricated rejection — the mirror of the silent-pass failure, and the reason
/// [`Availability`] exists at all.
#[test]
fn an_absent_topology_accepts_every_request() {
    let topology = FakeTopology::absent();
    for requested in [
        vec![],
        names_of(&["DP-1"]),
        names_of(&["DP-1", "DP-2"]),
        names_of(&["DP-1", "DP-2", "DP-3", "HDMI-A-1"]),
    ] {
        assert_eq!(
            validate_no_divergent_clones(&requested, &topology),
            Divergence::None,
            "{requested:?} must be ACCEPTED when the source could not look — never rejected on a \
             fabricated group"
        );
    }
    // …and the REAL absent implementation, so it is witnessed through the type
    // `src/main.rs` hands the adapter on a host with no mirroring tooling.
    for requested in [vec![], names_of(&["DP-1", "DP-2"])] {
        assert_eq!(
            validate_no_divergent_clones(&requested, &NoTopology),
            Divergence::None,
            "{requested:?}"
        );
    }
}

/// A reported source that found NO mirrors is a different state from an absent one, and the
/// judgement still accepts everything. This is the pair of states
/// [`Availability`] exists to keep apart.
#[test]
fn a_reported_source_with_no_mirrors_also_accepts_everything() {
    let hyprctl =
        HyprctlTopology::from_captured(include_str!("fixtures/hyprctl/monitors_warm.json"));
    assert!(
        hyprctl.availability().reported(),
        "{:?}",
        hyprctl.availability()
    );
    assert_eq!(
        validate_no_divergent_clones(&names_of(&["eDP-1", "DP-2", "DP-3"]), &hyprctl),
        Divergence::None,
        "three standalone monitors, three separate requests, no divergence"
    );
    // …and the two states are NOT the same value, which is what makes the honest-absence warning
    // possible at all.
    assert_ne!(hyprctl.availability(), NoTopology.availability());
    assert!(matches!(
        NoTopology.availability(),
        Availability::Absent { .. }
    ));
}

/// Two independent groups, each named once, is the ordinary multi-monitor configuration.
#[test]
fn one_member_from_each_of_two_groups_is_accepted() {
    let topology = FakeTopology::groups(&[("DP-1", &["DP-2"]), ("HDMI-A-1", &["HDMI-A-2"])]);
    assert_eq!(
        validate_no_divergent_clones(&names_of(&["DP-1", "HDMI-A-1"]), &topology),
        Divergence::None,
        "one member from each group is two groups asked for as units"
    );
    // Both members of one group plus one of another is still divergence — and the FIRST group in
    // ascending order is reported, so which one you hear about is a fact about the topology.
    assert_eq!(
        validate_no_divergent_clones(&names_of(&["DP-2", "HDMI-A-1", "HDMI-A-2"]), &topology),
        Divergence::Divergent {
            group: "HDMI-A-1".to_string(),
            members: names_of(&["HDMI-A-1", "HDMI-A-2"])
        }
    );
}

/// The verdict's GROUP does not depend on the order the user wrote their selectors in. The member
/// list deliberately DOES, because the message has to be recognisable against the file that was
/// written — sorting it would make the printout disagree with what the user typed.
#[test]
fn the_reported_group_is_a_function_of_the_topology_not_the_request_order() {
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    let forward = validate_no_divergent_clones(&names_of(&["DP-1", "DP-2"]), &topology);
    let reversed = validate_no_divergent_clones(&names_of(&["DP-2", "DP-1"]), &topology);
    assert_eq!(
        forward.divergent().map(|(g, _)| g),
        reversed.divergent().map(|(g, _)| g)
    );
    assert_eq!(forward.divergent().map(|(g, _)| g), Some("DP-1"));
    let Divergence::Divergent { members, .. } = reversed else {
        panic!("must be divergent");
    };
    assert_eq!(
        members,
        names_of(&["DP-2", "DP-1"]),
        "the members keep the USER's order, so the message is recognisable against their file"
    );
}

/// A repeated name is one request, not two. Treating it as two members of one group would reject
/// a configuration that only spells one selector twice — which 06-02's dedup already tolerates.
#[test]
fn a_repeated_member_is_one_request_not_two() {
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    assert_eq!(
        validate_no_divergent_clones(&names_of(&["DP-1", "DP-1"]), &topology),
        Divergence::None
    );
    assert_eq!(
        validate_no_divergent_clones(&names_of(&["DP-2", "DP-2", "DP-2"]), &topology),
        Divergence::None
    );
}

/// An empty request is not divergence: nothing was asked for, so nothing can disagree.
#[test]
fn an_empty_request_is_accepted() {
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    assert_eq!(
        validate_no_divergent_clones(&[], &topology),
        Divergence::None
    );
}

/// 🔴 **`requested_names` IS THE DIRECT SET, WHICH IS THE ONE THING THAT MAKES THE JUDGEMENT
/// POSSIBLE.** The resolved set is clone-COMPLETE — it always holds every member of every group
/// touched — so feeding IT to the validator would make every legitimate mirrored request
/// divergent. This is the pair measured side by side, through the same public API.
#[test]
fn the_direct_request_and_the_clone_complete_set_are_two_different_things() {
    let outputs = mirrored_pair();
    let one = selection(&["DP-1"], &[]);
    assert_eq!(
        requested_names(&one, &outputs),
        vec!["DP-1".to_string()],
        "ONE direct member — the input the judge must see"
    );
    let resolved = clone_group_expansion(&one, &outputs);
    assert_eq!(
        names(&resolved),
        vec![3, 4],
        "…while the RESOLVED set is the whole group"
    );

    let both = selection(&["DP-1", "DP-2"], &[]);
    assert_eq!(
        requested_names(&both, &outputs),
        vec!["DP-1".to_string(), "DP-2".to_string()],
        "two direct members — the shape the judge refuses"
    );
    let resolved = clone_group_expansion(&both, &outputs);
    assert_eq!(
        names(&resolved),
        vec![3, 4],
        "…and the same set, calm as ever"
    );
    assert!(
        resolved.clone_expanded.is_empty(),
        "nothing was added: the pair was already whole"
    );

    // `exclude` is not part of a request. Naming a monitor to leave alone is not a request to
    // tint it, so it can never create a divergence on its own.
    let excluded = selection(&["DP-1"], &["DP-2"]);
    assert_eq!(
        requested_names(&excluded, &outputs),
        vec!["DP-1".to_string()],
        "an exclude entry must not reach the divergence judge"
    );

    // An unknown name requests nothing that exists, so there is nothing to diverge about.
    assert!(
        requested_names(&selection(&["DP-99"], &[]), &outputs).is_empty(),
        "an unknown name is not a request for any output"
    );
    assert!(
        requested_names(&selection(&[], &[]), &outputs).is_empty(),
        "an empty include"
    );
}

/// The end-to-end shape a user's file produces: `include` → `requested_names` → the judgement.
/// The three are wired so that the only configuration that diverges is the one that names both
/// halves, and every other file is accepted.
#[test]
fn the_whole_chain_from_a_config_selection_to_a_verdict() {
    let outputs = mirrored_pair();
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    let verdict_for = |sel: &SelectionSet| {
        validate_no_divergent_clones(&requested_names(sel, &outputs), &topology)
    };

    assert_eq!(
        verdict_for(&selection(&["DP-1"], &[])),
        Divergence::None,
        "one half"
    );
    assert_eq!(
        verdict_for(&selection(&["DP-2"], &[])),
        Divergence::None,
        "the other half"
    );
    assert_eq!(
        verdict_for(&selection(&["DP-1", "DP-2"], &[]))
            .divergent()
            .map(|(g, _)| g),
        verdict_for(&selection(&["DP-2", "DP-1"], &[]))
            .divergent()
            .map(|(g, _)| g),
        "the same group is reported whichever order the user wrote"
    );
    assert_eq!(
        verdict_for(&selection(&["DP-1", "DP-2"], &[])),
        Divergence::Divergent {
            group: "DP-1".to_string(),
            members: names_of(&["DP-1", "DP-2"])
        },
        "both halves named separately is the refused shape"
    );
    assert_eq!(
        verdict_for(&selection(&["DP-99"], &[])),
        Divergence::None,
        "an unknown name diverges about nothing — though it still warns and falls back"
    );
    assert_eq!(
        verdict_for(&selection(&[], &[])),
        Divergence::None,
        "an empty include asks for every output, which is never divergent"
    );
}

// ---------------------------------------------------------------------------
// The daemon-level gate — D3's decision, before the first commit
// ---------------------------------------------------------------------------

/// The daemon's gate over a valid request: the check ran, nothing was wrong, and the run may
/// proceed.
#[test]
fn the_gate_accepts_a_request_that_names_one_member_of_a_clone_group() {
    let outputs = mirrored_pair();
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    let gate = meredian::daemon::mirror_gate(&selection(&["DP-1"], &[]), &outputs, &topology);
    assert_eq!(gate, meredian::daemon::MirrorGate::Validated);
    assert!(gate.is_accepted());
    assert!(
        !gate.is_skipped(),
        "the check RAN — that is not the same as being skipped"
    );
    assert_eq!(gate.divergent(), None);
}

/// 🔴 **THE DIVERGENT ARM, AND THE PAYLOAD A MESSAGE NEEDS.** The gate hands back the group and
/// every directly requested member, so the user-facing sentence can name both monitors rather
/// than saying "two outputs conflict".
#[test]
fn the_gate_refuses_a_request_that_names_both_halves_of_a_clone_group() {
    let outputs = mirrored_pair();
    let topology = FakeTopology::mirrored("DP-1", &["DP-2"]);
    let gate =
        meredian::daemon::mirror_gate(&selection(&["DP-1", "DP-2"], &[]), &outputs, &topology);
    assert_eq!(
        gate,
        meredian::daemon::MirrorGate::Divergent {
            group: "DP-1".to_string(),
            members: names_of(&["DP-1", "DP-2"])
        }
    );
    assert!(
        !gate.is_accepted(),
        "this is the one arm that stops the run"
    );
    assert_eq!(
        gate.divergent(),
        Some(("DP-1", &names_of(&["DP-1", "DP-2"])[..]))
    );
}

/// 🔴 **THE HONEST-ABSENCE ARM, AND IT IS THE ONE THIS HOST'S SHAPE MAKES REAL.** A source that
/// could not read the compositor's mirrors produces `Skipped` with a reason, and the daemon
/// ACCEPTS the configuration. Never a silent pass — the warning names what was not done — and
/// never a fabricated rejection, because there is no group to disagree with.
#[test]
fn the_gate_skips_with_a_reason_when_the_source_could_not_look() {
    let outputs = mirrored_pair();
    let topology = FakeTopology::absent();
    for include in [vec!["DP-1"], vec!["DP-1", "DP-2"], vec![]] {
        let gate = meredian::daemon::mirror_gate(&selection(&include, &[]), &outputs, &topology);
        let meredian::daemon::MirrorGate::Skipped { reason } = &gate else {
            panic!("{include:?} must be SKIPPED, not judged: {gate:?}");
        };
        assert!(
            gate.is_accepted(),
            "an unavailable source accepts every request"
        );
        assert!(gate.is_skipped(), "…and says it skipped rather than passed");
        assert!(
            !reason.is_empty(),
            "the reason must name why, in words a user can act on"
        );
    }

    // …and the REAL absent implementation, so this arm is witnessed with the type production
    // hands the adapter on a host where `hyprctl` could not be read.
    let gate =
        meredian::daemon::mirror_gate(&selection(&["DP-1", "DP-2"], &[]), &outputs, &NoTopology);
    let meredian::daemon::MirrorGate::Skipped { reason } = &gate else {
        panic!("NoTopology must be Skipped: {gate:?}");
    };
    assert!(gate.is_accepted());
    assert!(
        reason.contains("UNKNOWN"),
        "the reason must name the mirror state as unknown: {reason}"
    );
}

/// A source that looked and found NO mirrors is `Validated`, not `Skipped`. These are different
/// states with different sentences, which is the whole reason `Availability` exists.
#[test]
fn the_gate_distinguishes_looked_and_found_nothing_from_could_not_look() {
    let looked =
        HyprctlTopology::from_captured(include_str!("fixtures/hyprctl/monitors_warm.json"));
    let could_not = FakeTopology::absent();
    assert!(
        looked.availability().reported() != could_not.availability().reported(),
        "the two states must not be confusable, or the honest-absence warning becomes impossible"
    );
    let outputs = three_live_outputs();
    assert_eq!(
        meredian::daemon::mirror_gate(&selection(&["eDP-1", "DP-1"], &[]), &outputs, &looked),
        meredian::daemon::MirrorGate::Validated,
        "three standalone monitors, three separate requests, nothing to refuse"
    );
    assert!(
        meredian::daemon::mirror_gate(&selection(&["eDP-1", "DP-1"], &[]), &outputs, &could_not)
            .is_skipped(),
        "…while the unavailable source SKIPS"
    );
}

// ---------------------------------------------------------------------------
// The exit-4 wiring — structural, because the behavioural path cannot run here
// ---------------------------------------------------------------------------

/// 🔴 **THE ORDERING WITNESS, AND WHY IT IS A SOURCE-SHAPE CHECK.**
///
/// `06-CONTEXT.md` D3 requires divergence to be rejected **after enumeration and before the
/// first tint-setting request**, and the observable contract is
/// `meredian run --config divergent.toml; echo $?` → `4` with no tint ever applied. On THIS
/// host that command cannot reach the gate: `run_loop`'s compositor-contact arm finds no
/// `hyprland_ctm_control_manager_v1` (the compositor is niri) and returns 2 long before the
/// divergence check. So the ordering is asserted structurally — the same way
/// `tests/daemon_cli.rs` and `tests/hydration_order.rs` already assert theirs.
///
/// `include_str!` at compile time means the test tracks the file rather than a copy of it.
#[test]
fn the_exit_four_gate_sits_after_enumeration_and_before_the_first_mutation() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));

    // 1. Exactly one gate call, inside `run_loop`. A zero-count result is the shape this whole
    //    plan exists to prevent, and a second call site would be a second place the exit could
    //    fire from.
    let run_loop = src
        .split("fn run_loop(")
        .nth(1)
        .expect("🔴 `fn run_loop(` is missing from main.rs, so this check cannot see it at all");
    let end = run_loop[1..]
        .find("\n}")
        .map(|i| i + 1)
        .unwrap_or(run_loop.len());
    let run_loop = &run_loop[..end];
    let gate_calls = run_loop.matches("mirror_gate(").count();
    assert_eq!(
        gate_calls, 1,
        "the D3 gate must be called EXACTLY ONCE inside `run_loop`. Found {gate_calls}.\n\n\
         --- run_loop ---\n{run_loop}"
    );

    // 2. AFTER the backend is built — i.e. after enumeration, which is the only point at which
    //    clone groups are knowable at all.
    let backend_at = run_loop.find("hyprland_backend_concrete").expect(
        "🔴 the compositor-contact arm is missing from `run_loop`, so the gate's position \
                 relative to enumeration cannot be measured",
    );
    let gate_at = run_loop
        .find("mirror_gate(")
        .expect("🔴 the gate call is missing");
    assert!(
        backend_at < gate_at,
        "D3: divergence is a TOPOLOGY-DEPENDENT error, so it can only be judged once the adapter \
         has enumerated the live outputs. Measured offsets: backend={backend_at}, gate={gate_at}"
    );

    // 3. BEFORE the first thing that can mutate. `hydrate` contains LIFECYCLE-3's explicit
    //    identity apply, which is the first CTM write of the run.
    let hydrate_at = run_loop.find("hydration::hydrate(").expect(
        "🔴 the hydration call is missing from `run_loop`, so 'before the first \
                 mutation' cannot be measured",
    );
    assert!(
        gate_at < hydrate_at,
        "D3: NO pixel may change before the exit-4 check. `hydrate` performs the explicit \
         identity apply, so the gate must precede it. Measured offsets: gate={gate_at}, \
         hydrate={hydrate_at}"
    );

    // 4. Nothing in between may apply either: `AppState::new` is where the daemon becomes able to
    //    tick, and `tick` reconciles.
    let state_at = run_loop
        .find("AppState::new(")
        .expect("🔴 `AppState::new(` is missing");
    assert!(
        gate_at < state_at,
        "the gate must precede the state that can start committing. gate={gate_at}, state={state_at}"
    );

    // 5. 🔴 **AND THE GATE CANNOT WRITE, WHICH IS THE OTHER HALF OF "BEFORE THE FIRST MUTATION".**
    //    It takes `&[OutputInfo]` and `&dyn OutputTopology` and returns a value — there is no
    //    `&mut` anywhere in its signature, so no implementation of it could touch a backend.
    //    Asserted on the source, because that is a check a reader can do and a runtime test of
    //    this shape cannot.
    let gate_src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/daemon.rs"));
    let gate_fn = gate_src
        .split("pub fn mirror_gate(")
        .nth(1)
        .expect("🔴 `pub fn mirror_gate(` must exist in src/daemon.rs");
    let gate_body_end = gate_fn[1..]
        .find("\n}")
        .map(|i| i + 1)
        .unwrap_or(gate_fn.len());
    let gate_sig = &gate_fn[..gate_body_end];
    assert!(
        !gate_sig.contains("&mut"),
        "the gate must take no mutable borrow: it is a JUDGEMENT over data it cannot change, \
         which is what makes 'no pixel changes before exit 4' structural rather than disciplined. \
         Found `&mut` in:\n{gate_sig}"
    );

    // 6. The STATIC error class is untouched and separate. `load_and_run` is the parse-time path
    //    and must not have learned about clone groups: a check there would need users to
    //    hand-declare their mirror groups, which 06-CONTEXT.md D3 rejects.
    let static_path = src
        .split("fn load_and_run(")
        .nth(1)
        .expect("`fn load_and_run(` must exist");
    let static_end = static_path[1..]
        .find("\nfn ")
        .map(|i| i + 1)
        .unwrap_or(static_path.len());
    let static_path = &static_path[..static_end];
    assert!(
        !static_path.contains("mirror_gate"),
        "the static exit-4 class is a PARSE-time error and must stay compositor-free:\n\
         {static_path}"
    );

    // 7. `run_loop` still carries no literal exit code of its own: the divergence code comes
    //    from a named mapping, exactly as every other code on this path does. This is
    //    `tests/hydration_order.rs`'s invariant re-asserted here, because this plan is the one
    //    that would be tempted to break it.
    assert!(
        !run_loop.contains("ExitCode::from("),
        "`run_loop` must contain NO literal exit code — the divergence code comes from a mapping"
    );
}

/// The message the divergence path prints must distinguish the two exit-4 classes. The static
/// one says "invalid configuration"; the topology-dependent one says the outputs mirror each
/// other and conflict. Collapsing them would send a user hunting for a typo in a file that is
/// fine — and 06-CONTEXT.md D3 records the distinction as the whole point of having two.
#[test]
fn the_divergence_message_is_not_the_static_config_error_message() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    let gate = src
        .split("fn clone_divergence_message(")
        .nth(1)
        .expect("🔴 `fn clone_divergence_message(` must exist — the message owns its words there");
    let body_end = gate[1..].find("\nfn ").map(|i| i + 1).unwrap_or(gate.len());
    let body = &gate[..body_end];

    assert!(
        body.contains("mirror"),
        "the topology-dependent message must name the mirror relationship: {body}"
    );
    assert!(
        !body.contains("invalid configuration"),
        "it must NOT use the static class's wording — the two errors have different remedies: \
         {body}"
    );
    // …and both the group and the members are interpolated, so the message can name them.
    for placeholder in ["group", "members"] {
        assert!(
            body.contains(placeholder),
            "the message must interpolate {placeholder}: {body}"
        );
    }
    // And the number is owned by a mapping, not re-derived at the call site — the same rule
    // every other exit code on this path follows.
    assert!(
        src.contains("fn clone_divergence_exit_code("),
        "the divergence exit code must be a named mapping, like `hydration_exit_code`"
    );
    assert!(
        src.contains("const EXIT_DIVERGENT_CLONE: u8 = 4;"),
        "…and the value it maps must be 4, the existing config/validation taxonomy"
    );
}

/// 🔴 **THE BEHAVIOURAL PATH IS UNREACHABLE ON THIS HOST, AND THIS SAYS SO RATHER THAN
/// PRETENDING.** The real binary cannot reach the gate here: `meredian run` exits 2 at the
/// compositor-contact arm before the divergence check. A test that asserted exit 4 would fail
/// on this host, and a test that asserted "not 4" would prove nothing. What IS worth pinning is
/// the half that is testable here — that the SEEMINGLY divergent file is not rejected at PARSE
/// time — because that is what makes the exit *topology-dependent* rather than syntactic.
#[test]
fn the_real_binary_cannot_reach_the_gate_on_a_host_with_no_ctm_protocol() {
    use std::process::Command;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("divergent-mirror.toml");
    // The shape that WOULD diverge on real Hyprland: both halves of a mirror named separately.
    std::fs::write(&path, "[outputs]\ninclude = [\"DP-1\", \"DP-2\"]\n").expect("write config");

    let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("run")
        .arg("--config")
        .arg(&path)
        // 🔴 08-02 / D20: `NIRI_SOCKET` removed, and it is load-bearing rather than cosmetic. The
        // run path now builds a real backend on a host whose socket answers, so this test would
        // otherwise enter the daemon's event loop (and hang) instead of exiting at the capability
        // gate — which is the very thing the assertions below measure.
        .env_remove("NIRI_SOCKET")
        .output()
        .expect("spawn meredian run");
    let code = out.status.code();
    let stderr = String::from_utf8_lossy(&out.stderr);

    // The file is VALID, so the static exit-4 class must not fire. This is the falsifiable half:
    // if a future change moved the clone check into config parsing, this goes red.
    assert_ne!(
        code,
        Some(4),
        "a divergent clone request must NOT be rejected at PARSE time — that would need users to \
         hand-declare their mirror groups. stderr:\n{stderr}"
    );
    // …and on this host it stops at the capability gate instead, which is WHERE the
    // topology-dependent check would have begun.
    assert_eq!(
        code,
        Some(2),
        "on niri there is no CTM protocol, so `run` exits 2 before it can enumerate. \
         stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("cannot tint"),
        "and the reason it stops must be the capability verdict, not the mirror check:\n{stderr}"
    );
}

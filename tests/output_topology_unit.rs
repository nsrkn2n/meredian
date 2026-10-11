//! PHASE 6, plan 06-03 — the topology SOURCE, driven through its PUBLIC API.
//!
//! # WHY THIS FILE EXISTS
//!
//! `src/topology.rs` tests the parser and the divergence judgement from inside the crate. This
//! file exists for the same reason `tests/output_resolution.rs` does: "the code works" and
//! "the code is REACHABLE from outside" are different claims. The trait, both implementations
//! and the parsed group map are the public surface a caller wires together, so they are pinned
//! here by being USED here — a visibility regression would leave the in-module suite green and
//! break `src/main.rs`'s exit-4 path at once.
//!
//! The judgement those sources feed (`validate_no_divergent_clones`) and the clone-complete
//! expansion it guards live in `tests/output_mirror.rs`, beside the daemon-level exit-4
//! witness, because that is where OUTPUTS-5's contract is stated as a whole.
//!
//! # 🔴 `hyprctl` NEVER RUNS ON THIS HOST, AND NO TEST HERE STARTS IT
//!
//! This machine runs **niri** and `hyprctl` is not installed — a fact `06-RESEARCH.md`
//! measured. So the whole Hyprland path is driven through [`HyprctlTopology::from_captured`],
//! a **pure** entry point over canned JSON. That is the point of the seam rather than a
//! convenience: a test that spawned the real binary would pass trivially via `NotFound`, and
//! would pass identically if the parser were deleted. The one test that does exercise the
//! failing constructor ([`absent_when_the_program_cannot_be_run`]) points at a program name
//! that cannot exist, so it proves the degradation rather than the success path.

use std::collections::BTreeMap;

use meredian::topology::{
    Availability, Divergence, HyprctlTopology, NoTopology, OutputTopology, TopologyError,
    MONITORS_ARGS, NO_TOPOLOGY_REASON,
};

// ---------------------------------------------------------------------------
// A fake source, so a caller can be driven with no subprocess
// ---------------------------------------------------------------------------

/// Fixed groups, no subprocess. The trait's PUBLIC surface, implemented by a test's own type —
/// which is also the proof that a caller in a different crate can inject one.
struct FakeTopology {
    groups: BTreeMap<String, String>,
    reported: bool,
}

impl FakeTopology {
    fn mirrored(source: &str, members: &[&str]) -> Self {
        let mut groups = BTreeMap::new();
        // The root is a member of its own group — the rule `groups_from` implements and the one
        // a hand-built fake has to reproduce honestly, or it models a different topology.
        groups.insert(source.to_string(), source.to_string());
        for member in members {
            groups.insert((*member).to_string(), source.to_string());
        }
        Self { groups, reported: true }
    }
}

impl OutputTopology for FakeTopology {
    fn clone_group(&self, output_name: &str) -> Option<String> {
        self.groups.get(output_name).cloned()
    }

    fn availability(&self) -> Availability {
        if self.reported {
            Availability::Reported
        } else {
            Availability::Absent { reason: "a fake that could not look".to_string() }
        }
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

// ---------------------------------------------------------------------------
// The trait object is reachable, and the honest default answers nothing
// ---------------------------------------------------------------------------

/// 🔴 **THE DEFAULT IS HONEST RATHER THAN SILENT.** `NoTopology` answers `None` for every
/// name — including strings that are not output names at all — and reports itself as unable to
/// have looked. A source that folded those two states together would let a host with no
/// `hyprctl` reach a confident "your mirrors agree" from a check that never executed.
#[test]
fn no_topology_answers_none_for_every_name_and_admits_it_could_not_look() {
    let topology: Box<dyn OutputTopology> = Box::new(NoTopology);
    for name in ["DP-1", "HDMI-A-1", "eDP-1", "", "not a real output", "3"] {
        assert_eq!(
            topology.clone_group(name),
            None,
            "NoTopology must place {name:?} in no group"
        );
    }
    let availability = topology.availability();
    assert!(!availability.reported(), "…and it must say it could not look");
    assert!(matches!(availability, Availability::Absent { .. }));
    assert!(
        availability.to_string().contains("UNKNOWN"),
        "the rendered reason must name the mirror state as unknown, not as 'no mirrors': \
         {availability}"
    );
    assert!(
        NO_TOPOLOGY_REASON.contains("UNKNOWN"),
        "the constant itself must carry the same wording: {NO_TOPOLOGY_REASON}"
    );
}

/// The dynamic dispatch is real rather than an artefact of the concrete types: `&dyn
/// OutputTopology` is what every production caller actually receives, and a `Box<dyn _>` is
/// what the adapter holds, so both shapes have to work.
#[test]
fn the_trait_is_usable_through_a_trait_object_parameter() {
    fn ask(t: &dyn OutputTopology, name: &str) -> Option<String> {
        t.clone_group(name)
    }
    let hyprctl = HyprctlTopology::from_captured(
        r#"[{"name": "DP-1", "mirrorOf": "none"}, {"name": "DP-2", "mirrorOf": "DP-1"}]"#,
    );
    let fake = FakeTopology::mirrored("DP-1", &["DP-2"]);
    assert_eq!(ask(&hyprctl, "DP-2").as_deref(), Some("DP-1"));
    assert_eq!(ask(&fake, "DP-2").as_deref(), Some("DP-1"));
    assert_eq!(ask(&NoTopology, "DP-2"), None, "the absent source agrees with nothing");
    // The default impl is `Copy`, so a host that injects nothing can hand the same value around.
    let copied = NoTopology;
    assert_eq!(copied.availability(), NoTopology.availability());
}

// ---------------------------------------------------------------------------
// The parser runs over CANNED JSON and never spawns
// ---------------------------------------------------------------------------

/// The payload shipped in `tests/fixtures/hyprctl/monitors_identity.json`, which carries the
/// only real mirror in the repo's fixture set: `HDMI-A-1` mirroring `DP-1`.
///
/// 🔴 Read through `include_str!` so the test tracks the file rather than a copy of it — and so
/// the claim is about bytes this repository already ships, not about an idealisation of them.
/// `monitors_warm.json` is the same payload with no mirrors at all, and it is loaded for the
/// same reason.
#[test]
fn the_shipped_fixture_parses_into_the_group_the_repo_already_ships() {
    let topology = HyprctlTopology::from_captured(include_str!("fixtures/hyprctl/monitors_identity.json"));
    assert!(topology.availability().reported(), "{:?}", topology.availability());
    assert_eq!(topology.clone_group("DP-1").as_deref(), Some("DP-1"));
    assert_eq!(topology.clone_group("HDMI-A-1").as_deref(), Some("DP-1"));

    // Three monitors, `"mirrorOf": "none"` on every one: the REPORTED-but-empty case, which
    // must be distinguishable from the absent one. The fixture's third monitor is `disabled`,
    // and it still parses — the active-only choice is `monitors -j`'s, not the parser's.
    let warm = HyprctlTopology::from_captured(include_str!("fixtures/hyprctl/monitors_warm.json"));
    assert!(warm.availability().reported(), "{:?}", warm.availability());
    assert!(warm.groups().is_empty(), "warm's three monitors are all standalone");
    for name in ["eDP-1", "DP-2", "DP-3"] {
        assert_eq!(warm.clone_group(name), None, "{name}");
    }
}

/// 🔴 **THE ROOT-OF-GROUP RULE, WHICH IS THE ONE THAT CAN SILENTLY SWALLOW A DIVERGENCE.**
///
/// Hyprland puts `mirrorOf` on the *mirroring* monitor only. If the root were left out of its
/// own group, `DP-1` would answer `None`, the group would have exactly one member, and a
/// request naming both halves of a mirror would look perfectly fine — the check's entire
/// purpose disabled by one missing line.
#[test]
fn both_halves_of_a_mirror_carry_the_same_group_including_the_root() {
    let topology = HyprctlTopology::from_captured(
        r#"[{"name": "DP-1", "mirrorOf": "none"}, {"name": "DP-2", "mirrorOf": "DP-1"}]"#,
    );
    assert_eq!(topology.clone_group("DP-2").as_deref(), Some("DP-1"));
    assert_eq!(
        topology.clone_group("DP-1").as_deref(),
        Some("DP-1"),
        "the mirrored-FROM monitor is a member of the group it is the root of"
    );
    assert_eq!(topology.groups().len(), 2, "both monitors, one group");
    // 🔴 AND WHAT THE RULE BUYS: the judgement now sees the pair.
    assert_eq!(
        meredian::topology::validate_no_divergent_clones(
            &names(&["DP-1", "DP-2"]),
            &topology
        ),
        Divergence::Divergent { group: "DP-1".to_string(), members: names(&["DP-1", "DP-2"]) },
        "without the root in its own group this verdict would be Divergence::None"
    );
}

/// Every spelling of "not a mirror" — absent, `""`, `null`, `"none"` — is the same answer, and
/// none of them is a group. A future Hyprland that spells it differently must land here rather
/// than be read as a mirror of a monitor called "none".
#[test]
fn every_spelling_of_not_a_mirror_is_no_group() {
    let topology = HyprctlTopology::from_captured(
        r#"[
            {"name": "A", "mirrorOf": ""},
            {"name": "B"},
            {"name": "C", "mirrorOf": null},
            {"name": "D", "mirrorOf": "none"}
        ]"#,
    );
    assert!(topology.availability().reported(), "{:?}", topology.availability());
    assert!(topology.groups().is_empty(), "none of these four is a mirror");
    for name in ["A", "B", "C", "D"] {
        assert_eq!(topology.clone_group(name), None, "{name}");
    }
}

/// Two monitors mirroring the same source share a group, and so does the source: three
/// monitors, one CRTC, one identifier.
#[test]
fn two_monitors_mirroring_one_source_are_all_in_one_group() {
    let topology = HyprctlTopology::from_captured(
        r#"[{"name": "DP-1", "mirrorOf": "none"},
            {"name": "DP-2", "mirrorOf": "DP-1"},
            {"name": "DP-3", "mirrorOf": "DP-1"}]"#,
    );
    for name in ["DP-1", "DP-2", "DP-3"] {
        assert_eq!(topology.clone_group(name).as_deref(), Some("DP-1"), "{name}");
    }
}

/// `monitors -j` returns the ACTIVE set, so the source of a mirror may be absent from the
/// payload. The group still has to form: two monitors mirroring the same unseen source share a
/// CRTC with each other whether or not the source is listed.
#[test]
fn a_mirror_of_an_unlisted_monitor_still_forms_a_group() {
    let topology = HyprctlTopology::from_captured(r#"[{"name": "HDMI-A-1", "mirrorOf": "DP-9"}]"#);
    assert_eq!(topology.clone_group("HDMI-A-1").as_deref(), Some("DP-9"));
}

/// Unknown keys are tolerated, which is the same decision `src/adapters/inspect.rs` makes for
/// the same reason: a key in `hyprctl`'s output is a new Hyprland release, and rejecting the
/// document because it grew a field would turn a routine upstream addition into "meredian
/// cannot read its compositor".
#[test]
fn unknown_keys_in_the_payload_are_tolerated() {
    let topology = HyprctlTopology::from_captured(
        r#"[{"name": "DP-1", "mirrorOf": "none", "aFutureHyprlandKey": {"a": [1, 2]}}]"#,
    );
    assert!(topology.availability().reported(), "{:?}", topology.availability());
    assert_eq!(topology.clone_group("DP-1"), None);
}

/// Malformed and hostile payloads degrade to "absent, with a reason" and NEVER to a group.
/// The `## Unverified` note in `src/topology.rs` says the parser is written to survive being
/// wrong; this is that promise, tested. A fabricated group would make the divergence check
/// reject a configuration that was fine — the worse of the two available mistakes.
#[test]
fn unreadable_payloads_degrade_to_absent_with_a_reason_and_never_a_group() {
    for bad in [
        "",
        " ",
        "not json",
        "{}",
        "null",
        "42",
        "true",
        "\"a string\"",
        r#"{"name": "DP-1"}"#,
        r#"[{"name": "DP-1", "mirrorOf": 7}]"#,
        r#"[{"name": 5, "mirrorOf": "DP-1"}]"#,
    ] {
        let topology = HyprctlTopology::from_captured(bad);
        assert!(
            !topology.availability().reported(),
            "{bad:?} must not be read as a mirror report"
        );
        assert!(
            topology.groups().is_empty(),
            "{bad:?} must never produce a group — a fabricated group is worse than none"
        );
        assert_eq!(topology.clone_group("DP-1"), None, "{bad:?}");
        assert_eq!(topology.clone_group("anything"), None, "{bad:?}");
    }
}

/// A cycle of `mirrorOf` values terminates and keeps the cycle's members in one group rather
/// than spinning at enumeration. Malformed input must not hang the daemon.
#[test]
fn a_cycle_of_mirrors_terminates_and_keeps_them_in_one_group() {
    let topology =
        HyprctlTopology::from_captured(r#"[{"name": "A", "mirrorOf": "B"}, {"name": "B", "mirrorOf": "A"}]"#);
    assert_eq!(topology.clone_group("A").as_deref(), Some("A"));
    assert_eq!(topology.clone_group("B").as_deref(), Some("A"));
}

/// 🔴 **THE ONE TEST THAT EXERCISES THE FAILING CONSTRUCTOR, AND IT PROVES THE DEGRADATION
/// RATHER THAN THE SUCCESS PATH.**
///
/// A nonexistent program name is used so `hyprctl`'s absence on this host cannot make the test
/// pass vacuously — the outcome would be identical either way. What it pins is that a missing
/// tool produces `NotFound`, an empty group map and `None` everywhere: never a panic, never a
/// group, and never a fabricated error.
#[test]
fn absent_when_the_program_cannot_be_run() {
    let topology = HyprctlTopology::with_program("meredian-no-such-program-in-any-path-xyz-06-03");
    assert!(!topology.availability().reported(), "{:?}", topology.availability());
    assert!(topology.groups().is_empty());
    assert_eq!(topology.clone_group("DP-1"), None);
    assert_eq!(topology.clone_group("HDMI-A-1"), None);
    let Availability::Absent { reason } = topology.availability() else {
        panic!("must be Absent");
    };
    assert!(reason.contains("not installed"), "the reason must name the cause: {reason}");
}

/// The pure parse entry point, driven directly: `hyprctl monitors -j` bytes →
/// `(name, mirrorOf)` pairs, with a typed [`TopologyError`] for the unreadable cases.
#[test]
fn the_pure_parse_entry_point_returns_typed_errors() {
    let parsed = meredian::topology::parse_monitor_mirrors(
        "hyprctl",
        r#"[{"name": "DP-1", "mirrorOf": "none"}, {"name": "DP-2", "mirrorOf": "DP-1"}]"#,
    )
    .expect("valid payload");
    assert_eq!(
        parsed,
        vec![
            ("DP-1".to_string(), Some("none".to_string())),
            ("DP-2".to_string(), Some("DP-1".to_string())),
        ]
    );

    let err = meredian::topology::parse_monitor_mirrors("hyprctl", "not json")
        .expect_err("unreadable payload");
    assert!(
        matches!(err, TopologyError::InvalidJson { .. }),
        "a payload this build cannot read is InvalidJson, not a panic: {err:?}"
    );
    // And it renders as a sentence a user can read rather than a debug dump.
    assert!(!err.to_string().is_empty(), "{err}");
}

/// The command vector is exactly `monitors -j`, and it is **not** `monitors all -j`: the
/// active set is the live set, and `mirrorOf` on a disabled monitor describes a mirror that is
/// currently showing nothing.
#[test]
fn the_command_vector_is_monitors_dash_j_and_nothing_else() {
    assert_eq!(MONITORS_ARGS, ["monitors", "-j"]);
    assert_eq!(MONITORS_ARGS.len(), 2, "no extra arguments, ever");
    assert_eq!(meredian::topology::HYPRCTL, "hyprctl");
}

/// The group map is exposed, and it is a plain owned `BTreeMap` a caller can inspect without
/// going through the trait — which is what the adapter-side tests need, and what makes the
/// "one subprocess, one cached map" claim checkable.
#[test]
fn the_parsed_group_map_is_inspectable_and_owned() {
    let topology = HyprctlTopology::from_captured(
        r#"[{"name": "DP-1", "mirrorOf": "none"}, {"name": "DP-2", "mirrorOf": "DP-1"}]"#,
    );
    let map = topology.groups();
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("DP-1").map(String::as_str), Some("DP-1"));
    assert_eq!(map.get("DP-2").map(String::as_str), Some("DP-1"));
}

//! A shared clone-group FIXTURE, so no test file hand-builds its own topology.
//!
//! 🔴 **WHY THIS IS A `#[path]`-INCLUDED MODULE AND NOT A COPIED STRUCT.** A fake copied is a
//! fake that drifts, and the drift is invisible until a witness passes against a fixture that
//! no longer matches production. `tests/output_topology_unit.rs` and `tests/output_mirror.rs`
//! both need the same thing — a fixed `OutputTopology` implementation, and a live `OutputInfo`
//! list whose `mirror_of` fields are filled from it — so the definition lives here once. Each
//! including target uses a SUBSET, which is why the module carries `#![allow(dead_code)]` with
//! the reason written out rather than left for a reader to rediscover.
//!
//! The path has **no `../` prefix**: a `#[path]` on a `mod` declared inside
//! `tests/<name>.rs` resolves relative to `tests/`.
//!
//! This is a `mod`, not a `tests/topology_fake.rs`, on purpose: a top-level `tests/*.rs` file
//! becomes a test TARGET of its own, and a harness that compiles nothing but a fixture is not
//! a suite. `tests/location_bus/mod.rs` established the same shape for 05-05.
//!
//! 🔴 **NOTHING HERE SPAWNS ANYTHING.** `hyprctl` does not exist on this host and the compositor
//! is niri, so the Hyprland path is exercised through canned JSON in
//! `tests/output_topology_unit.rs` and through this fixed map everywhere else.

#![allow(dead_code)]

use std::collections::BTreeMap;

use meredian::backend::{OutputInfo, SelectorQuality};
use meredian::topology::{Availability, OutputTopology};

/// A fixed clone-group map, with an explicit availability.
///
/// 🔴 **IT IMPLEMENTS THE PUBLIC TRAIT FROM A TEST CRATE, AND THAT IS THE POINT.** An injection
/// seam is only real if a caller outside the crate can satisfy it; if this struct fails to
/// compile, so does the whole claim that mirroring arrives through a trait parameter.
pub struct FakeTopology {
    groups: BTreeMap<String, String>,
    reported: bool,
}

impl FakeTopology {
    /// A reported source whose clone group is `source`, with `members` alongside it. The source
    /// is a member of its own group — exactly what `HyprctlTopology` produces and what makes the
    /// pair visible to the divergence judgement.
    pub fn mirrored(source: &str, members: &[&str]) -> Self {
        let mut groups = BTreeMap::new();
        groups.insert(source.to_string(), source.to_string());
        for member in members {
            groups.insert((*member).to_string(), source.to_string());
        }
        Self {
            groups,
            reported: true,
        }
    }

    /// Two independent clone groups in one topology, so a multi-monitor configuration can be
    /// built: `(source, [members])` per group.
    pub fn groups(groups: &[(&str, &[&str])]) -> Self {
        let mut map = BTreeMap::new();
        for (source, members) in groups {
            map.insert((*source).to_string(), (*source).to_string());
            for member in *members {
                map.insert((*member).to_string(), (*source).to_string());
            }
        }
        Self {
            groups: map,
            reported: true,
        }
    }

    /// A source that COULD NOT LOOK: no groups, and an availability that says so. This is the
    /// state a host without `hyprctl` reaches, and the one that must be distinguishable from a
    /// source that looked and found nothing.
    pub fn absent() -> Self {
        Self {
            groups: BTreeMap::new(),
            reported: false,
        }
    }

    /// The map, for a witness that wants to inspect it rather than ask the trait.
    pub fn map(&self) -> &BTreeMap<String, String> {
        &self.groups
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
            Availability::Absent {
                reason: "the fixture's source could not look".to_string(),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// OutputInfo fixtures
// ---------------------------------------------------------------------------

/// One output by hand. `bound_version` follows the quality, because that is the production
/// relationship (`src/adapters/hyprland.rs`): a bind below v4 cannot produce a name, and a v4
/// bind always has both fields.
pub fn output(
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
        mirror_of: None,
    }
}

/// The same, with its clone group spelled out — the one field the plain fixture leaves empty.
pub fn cloning(
    registry_name: u32,
    output_name: &str,
    description: &str,
    quality: SelectorQuality,
    mirror_of: Option<&str>,
) -> OutputInfo {
    OutputInfo {
        mirror_of: mirror_of.map(str::to_string),
        ..output(registry_name, output_name, description, quality)
    }
}

/// 🔴 **THE MIRRORED PAIR THIS PHASE IS ABOUT.** `DP-1` and `DP-2` in group `DP-1`, BOTH
/// carrying the identifier — including the root — because that is what
/// [`meredian::topology::HyprctlTopology`] produces. A fixture that gave only the mirroring
/// side a group would model a topology no compositor reports and would let a divergent request
/// through.
pub fn mirrored_pair() -> Vec<OutputInfo> {
    vec![
        cloning(
            3,
            "DP-1",
            "Dell AW3423DW",
            SelectorQuality::Stable,
            Some("DP-1"),
        ),
        cloning(
            4,
            "DP-2",
            "Dell AW3423DW",
            SelectorQuality::Stable,
            Some("DP-1"),
        ),
    ]
}

/// The host's own measured enumeration — three `wl_output` v4 globals on niri, all `Stable`, no
/// mirrors at all. The baseline every no-mirror assertion is measured against.
pub fn three_live_outputs() -> Vec<OutputInfo> {
    vec![
        output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
        output(3, "HDMI-A-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
        output(4, "DP-1", "AMD Radeon PRO WX 3200", SelectorQuality::Stable),
    ]
}

/// A three-way mirror, for the case where more than two monitors share one CRTC.
pub fn three_way_mirror() -> Vec<OutputInfo> {
    vec![
        cloning(
            3,
            "DP-1",
            "Dell AW3423DW",
            SelectorQuality::Stable,
            Some("DP-1"),
        ),
        cloning(
            4,
            "DP-2",
            "Dell AW3423DW",
            SelectorQuality::Stable,
            Some("DP-1"),
        ),
        cloning(
            5,
            "DP-3",
            "Dell AW3423DW",
            SelectorQuality::Stable,
            Some("DP-1"),
        ),
    ]
}

/// The registry names a resolved set holds, in the order it reports them.
pub fn names(set: &meredian::outputs::ResolvedSet) -> Vec<u32> {
    set.outputs.iter().map(|o| o.registry_name).collect()
}

/// `["DP-1"]` as a `Vec<String>`, for the judgement's input.
pub fn names_of(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

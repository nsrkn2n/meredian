//! OUTPUTS-2 / OUTPUTS-3 — the pure output-selection chain, and the warning that says it fell back.
//!
//! # THE CHAIN, AS SHIPPED
//!
//! A selector string resolves to one live output in a documented, ordered chain. Each step is
//! tried in order, and [`Resolution`] records **which step produced the answer**, so
//! `meredian outputs` (plan 06-05) can report it rather than guess:
//!
//! | # | Source | Why it is here | [`Resolution`] |
//! |---|---|---|---|
//! | 1 | `wl_output` **v4** `name` | Q-7 answered on its first rung: Phase 2's live niri walk bound three outputs at v4 and received `eDP-1` / `HDMI-A-1` / `DP-1`, all `SelectorQuality::Stable` — measured, not assumed | `ByName` |
//! | 2 | `wl_output` **v4** `description` | A human string ("Dell U2723QE 27\"") for the case where a name is absent or disagreed with | `ByDescription` |
//! | 3 | the `wl_registry` **global name** | The only handle the adapter holds, and the only one that survives a `GlobalRemove`/`Global` cycle unambiguously (`src/backend.rs`) | `ByIndex` |
//!
//! 🔴 **MEASURED AMENDMENT: `zxdg_output_v1.name` is NOT a step.** `06-RESEARCH.md` answers the
//! roadmap's open question Q-7 by reading upstream: in `xdg-output-unstable-v1.xml`
//! (`wayland-protocols` 0.32.13, the version in the lock graph) the `name` event is
//! `deprecated-since="3"` **in favour of `wl_output.name`**, and this repository has no
//! `wayland-protocols` dependency at all — adding one for a step upstream deprecated would be a
//! regression dressed as completeness. So the three-source chain above IS the four-step chain the
//! requirement describes with the deprecated rung *recorded-removed*, and README.md says the same
//! in words a user can check. This paragraph exists so the omission can never be mistaken for a
//! silent drop.
//!
//! # THE LOAD-BEARING GUARD
//!
//! An output whose [`SelectorQuality`] is [`SelectorQuality::Index`] was bound **below
//! `wl_output` v4**, so `name`/`description` could not arrive and its `output_name` is empty in
//! production. A hand-built fixture can still put a string in that field — and that string is
//! exactly the "fabrication of a below-v4 bind" this module refuses to honour: matching it would
//! select the wrong screen and say nothing. So an `Index` output may be matched **only** by its
//! registry name (step 3). The other two qualities keep their strings, and step 2 is ranked
//! strictly below step 1 for the same reason: a name is the compositor's own handle, a description
//! is prose that two monitors of the same model share.
//!
//! # THE WARNING IS EVENT-DRIVEN, NEVER PER-FRAME
//!
//! `06-CONTEXT.md` D2 fixes it: an unusable selector warns **once at startup** and **again on
//! every change of the resolved output set** (topology or selector), holding an active
//! "falling back to all outputs" state until the selector resolves. It is never re-emitted per
//! frame, because a frame-rate warning meets journald's rate limiting and *disappears* — which is
//! the exact diagnostic the warning exists to deliver. The idiom is the repo-wide `meredian: …`
//! line on stderr (`src/main.rs:130,153,191`, `src/location.rs`), and this module's last test counts
//! how many times that call site appears so a refactor cannot quietly drop it. ⚠️ That prose
//! deliberately never spells the call's own argument: a grep that counts a literal is a grep that
//! measures the documentation, a trap this repository has already recorded more than once.
//!
//! Note the shape this produces: nothing here decides *what the daemon should do* with an
//! unusable selector. Plan 06-02 owns that (unknown selector → all outputs; empty selector → all
//! outputs). This module only answers "which output, and did it resolve?", plus "say so, once".

use crate::backend::{OutputInfo, SelectorQuality};

// ---------------------------------------------------------------------------
// The chain
// ---------------------------------------------------------------------------

/// Which step of the chain produced the answer.
///
/// Carried on [`Resolved`] so a report can say **how** an output was selected, not merely that one
/// was: `ByName` on a `SelectorQuality::Stable` output is trustworthy in a way that `ByIndex`
/// never is, and a user comparing `meredian outputs` against `hyprctl monitors -j` needs to know
/// which rung answered before believing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The `wl_output` v4 `name` matched exactly.
    ByName,
    /// The `wl_output` v4 `description` matched exactly.
    ByDescription,
    /// The selector parsed as the registry global name of the output.
    ByIndex,
}

/// One resolved selector, with the provenance of the answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    /// The `wl_registry` global name of the output that was selected.
    pub registry_name: u32,
    /// The quality of the identity that was matched — the SAME value the adapter published.
    pub quality: SelectorQuality,
    /// The step that produced this answer.
    pub resolution: Resolution,
}

/// Resolve `selector` against `outputs`, returning **which** step answered.
///
/// `outputs` must be the live list in the order the adapter publishes it, which is ascending by
/// registry name (`BTreeMap` iteration, `src/adapters/hyprland.rs:191-195`). This function does not
/// reorder it and does not sort it: determinism comes from that upstream order being deterministic,
/// and a second sort here would be a second source of truth for the same property.
///
/// The three steps, in order, and the rule that makes each one safe:
///
/// 1. **Name** — exact match on `output_name`, for any output whose quality is `Stable` or
///    `BestEffort`.
/// 2. **Description** — exact match on `description`, same quality gate, tried only after every
///    name.
/// 3. **Index** — the selector parsed as a `u32` and matched against `registry_name`, the
///    **registry global name** and never a position in the slice. Position matching would be the
///    same lie as a below-v4 bind's absent name: a hotplug shifts every later position, so
///    "the second output" is not a statement about any output.
///
/// [`None`] means no step answered. Two different answers are deliberately folded into that one
/// value: a selector that matches nothing, and a selector that means "no selector at all" (empty or
/// whitespace). Plan 06-02 distinguishes them — the first falls back to all outputs *with* a
/// warning, the second falls back *silently* — and folding them here keeps this function pure.
pub fn resolve_selector(selector: &str, outputs: &[OutputInfo]) -> Option<Resolved> {
    // An empty or whitespace-only selector means "no selector", which is 06-02's ALL. It is not a
    // lookup, and letting it fall through to the index step would parse nothing anyway.
    if selector.trim().is_empty() {
        return None;
    }

    // The quality gate for the two string steps. Written as an EXHAUSTIVE match with no wildcard
    // on purpose: removing or renaming a `SelectorQuality` variant must fail to compile HERE as
    // well as in `src/backend.rs`, because this function is the only place a wrong quality would
    // silently select the wrong screen.
    let nameable = |o: &OutputInfo| match o.selector_quality {
        SelectorQuality::Index => false,
        SelectorQuality::Stable | SelectorQuality::BestEffort => true,
    };

    // Step 1 — the `wl_output` v4 `name`, which is Q-7's measured answer.
    for o in outputs.iter().filter(|o| nameable(o)) {
        if o.output_name == selector {
            return Some(Resolved {
                registry_name: o.registry_name,
                quality: o.selector_quality,
                resolution: Resolution::ByName,
            });
        }
    }

    // Step 2 — the `wl_output` v4 `description`, ranked strictly below a name. A second pass over
    // the whole list, NOT an extra arm inside the loop above: ranking is the requirement, and an
    // in-loop arm would make the step a tie-break on slice order.
    for o in outputs.iter().filter(|o| nameable(o)) {
        if o.description == selector {
            return Some(Resolved {
                registry_name: o.registry_name,
                quality: o.selector_quality,
                resolution: Resolution::ByDescription,
            });
        }
    }

    // Step 3 — the registry global name, last resort, matching what the registry said rather than
    // where the output happens to sit in a vector. An `Index` output is reachable ONLY here.
    if let Ok(want) = selector.parse::<u32>() {
        for o in outputs {
            if o.registry_name == want {
                return Some(Resolved {
                    registry_name: o.registry_name,
                    quality: o.selector_quality,
                    resolution: Resolution::ByIndex,
                });
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// The warning state machine
// ---------------------------------------------------------------------------

/// What caused this note. Both are **events**: neither is a frame.
///
/// The distinction is only the wording, and the wording is the whole point — a user reading the
/// journal needs to know whether this is the daemon's first report about a selector or a later one
/// after the monitor set changed under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningTarget {
    /// The first event of the run: the daemon has just enumerated and is about to apply.
    Startup,
    /// The live output set, or the selector asked about it, changed.
    ResolvedSetChanged,
}

/// The fallback-warning state: one latch, one remembered set.
///
/// [`OutputWarning::note`] is called by 06-02's runtime on events, never per frame. The latching
/// rule is D2's: fire at startup, fire again when the resolved set actually changes, and hold an
/// active state until the selector resolves.
pub struct OutputWarning {
    /// Whether a "falling back to all outputs" warning is currently in effect.
    ///
    /// Read by [`OutputWarning::is_active`] and by the latch guard below, so it cannot become a
    /// write-only field.
    active: bool,
    /// The `(selector, resolved, total)` the current warning is about.
    ///
    /// 🔴 **This field was ADDED beyond the planned shape** (`pub struct OutputWarning { active:
    /// bool }`), and it was added because the planned shape cannot express the requirement. With a
    /// single `active` latch, "refires when the resolved set changes" is unimplementable: once
    /// latched, the machine has forgotten what it latched about, so a change is indistinguishable
    /// from a repeat. The latch-only version was written first and watched failing the requalifying
    /// test; this field is what closed it. Recorded as a measured amendment, not a preference.
    latched: Option<(Option<String>, usize, usize)>,
}

impl OutputWarning {
    /// A machine that has warned about nothing yet.
    pub fn new() -> Self {
        Self { active: false, latched: None }
    }

    /// Whether a fallback is currently in effect.
    ///
    /// 06-02's runtime needs this to describe its own state (and 06-05's `meredian outputs` needs
    /// it to report why it is about to tint everything), so it is exposed rather than left private.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Note one event, and return `true` iff this call emitted a warning line.
    ///
    /// `resolved` is how many outputs the selector actually resolved to and `total` is how many are
    /// live. `resolved == 0` with `total > 0` is the fallback case: the selector matched nothing,
    /// so the daemon is about to tint **every** output instead of the one that was named.
    ///
    /// The rules, in order:
    ///
    /// * **Not a fallback** (`resolved > 0`, or no outputs at all): the selector resolved, so the
    ///   warning *stands down* — the latch is cleared and `is_active()` becomes `false`. With
    ///   `total == 0` there is nothing to fall back TO, so the honest answer is silence here; a
    ///   host with no outputs is 06-05's report, not this warning's.
    /// * **Same state as last time**: return `false` and print nothing. This is the arm that makes
    ///   the warning event-driven: a caller that (wrongly) called `note` per frame would still
    ///   print exactly once.
    /// * **Anything else**: print the line, set the latch, return `true`.
    pub fn note(
        &mut self,
        target: WarningTarget,
        selector: Option<&str>,
        resolved: usize,
        total: usize,
    ) -> bool {
        if !(resolved == 0 && total > 0) {
            self.active = false;
            self.latched = None;
            return false;
        }

        let state = (selector.map(str::to_string), resolved, total);
        if self.active && self.latched.as_ref() == Some(&state) {
            return false;
        }

        self.active = true;
        self.latched = Some(state);
        eprintln!("meredian: {}", message(target, selector, resolved, total));
        true
    }
}

impl Default for OutputWarning {
    fn default() -> Self {
        Self::new()
    }
}

/// The exact line `note` prints. Separate so it can be asserted without capturing stderr — a
/// unit test cannot observe `eprintln!`'s output, only the decision that produced it.
fn message(target: WarningTarget, selector: Option<&str>, resolved: usize, total: usize) -> String {
    let selector = match selector {
        Some(s) => format!("output selector '{s}'"),
        None => "no output selector".to_string(),
    };
    let when = match target {
        WarningTarget::Startup => "at startup",
        WarningTarget::ResolvedSetChanged => "the live output set changed",
    };
    format!(
        "{when}, {selector} matched {resolved} of {total} live outputs; \
         tinting ALL {total} outputs until the selector resolves"
    )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// One fixture. `bound_version` follows the quality, because that is the production
    /// relationship (`src/adapters/hyprland.rs:196-215`): a bind below v4 cannot produce a name,
    /// and a v4 bind always has both fields.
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

    /// The host's own measured enumeration (three v4 outputs on niri, all `Stable`).
    fn three_live_outputs() -> Vec<OutputInfo> {
        vec![
            output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
            output(3, "HDMI-A-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
            output(4, "DP-1", "AMD Radeon PRO WX 3200", SelectorQuality::Stable),
        ]
    }

    // -- the chain ---------------------------------------------------------------

    #[test]
    fn chain_step_one_matches_a_stable_name() {
        let resolved = resolve_selector("HDMI-A-1", &three_live_outputs())
            .expect("a v4 name must resolve");
        assert_eq!(resolved.registry_name, 3);
        assert_eq!(resolved.quality, SelectorQuality::Stable);
        assert_eq!(resolved.resolution, Resolution::ByName);
    }

    #[test]
    fn chain_step_two_matches_a_description_when_no_name_did() {
        let resolved = resolve_selector("Dell U2723QE 27\"", &three_live_outputs())
            .expect("a description must resolve when no name matched");
        assert_eq!(resolved.resolution, Resolution::ByDescription);
        assert_eq!(resolved.registry_name, 3, "the description belongs to HDMI-A-1");
    }

    #[test]
    fn chain_a_name_outranks_a_description_even_when_both_would_match() {
        // The selector is one output's NAME and another output's DESCRIPTION. Step 1 must win, and
        // it must win on the NAME's registry — otherwise the ranking is slice order in disguise.
        let mut outputs = three_live_outputs();
        outputs.push(output(
            5,
            "SHARED",
            "HDMI-A-1",
            SelectorQuality::Stable,
        ));
        let resolved = resolve_selector("HDMI-A-1", &outputs)
            .expect("one of the two must resolve");
        assert_eq!(resolved.resolution, Resolution::ByName);
        assert_eq!(resolved.registry_name, 3, "HDMI-A-1 is output 3's NAME, not output 5's description");
    }

    #[test]
    fn chain_an_index_quality_name_is_never_matched_not_even_by_itself() {
        // 🔴 THE LOAD-BEARING GUARD, stated as the plan states it: a Stable name and an Index name
        // resolve to DIFFERENT outputs, so a below-v4 bind cannot silently claim one.
        //
        // 🔴 AND WHY THE INDEX OUTPUT IS FIRST IN THE SLICE: with it first, a chain whose guard
        // were removed would return registry 3 and the assertion below would fail. The first draft
        // of this test put the Stable output first, mutation M1 (`SelectorQuality::Index => true`)
        // deleted the guard outright, and the suite stayed GREEN — step 1 never reached the Index
        // entry, so nothing observed the refusal at all. The guard is only witnessed when the
        // refused entry is the one a guardless loop would reach first.
        let outputs = vec![
            output(3, "DP-1", "a below-v4 bind's nonsense", SelectorQuality::Index),
            output(2, "DP-1", "the honest, v4-bound one", SelectorQuality::Stable),
        ];
        let resolved = resolve_selector("DP-1", &outputs)
            .expect("the Stable output must answer, never the Index one");
        assert_eq!(
            resolved.registry_name, 2,
            "the Index-quality output claims the same name and must NOT be selected by it"
        );
        assert_eq!(resolved.resolution, Resolution::ByName);
        assert_eq!(resolved.quality, SelectorQuality::Stable);

        // The same for a description, and with the Index claim first for the same reason.
        let by_description = vec![
            output(3, "", "shared string", SelectorQuality::Index),
            output(2, "", "shared string", SelectorQuality::Stable),
        ];
        let resolved = resolve_selector("shared string", &by_description).expect("Stable answers");
        assert_eq!(resolved.registry_name, 2, "the Index description must be refused too");
        assert_eq!(resolved.resolution, Resolution::ByDescription);
    }

    #[test]
    fn chain_an_index_output_is_reachable_only_by_its_registry_name() {
        let outputs = vec![
            output(2, "", "", SelectorQuality::Index),
            output(3, "", "", SelectorQuality::Index),
        ];
        for (selector, expected) in [("2", 2u32), ("3", 3)] {
            let resolved = resolve_selector(selector, &outputs)
                .unwrap_or_else(|| panic!("{selector} must resolve by index"));
            assert_eq!(resolved.resolution, Resolution::ByIndex);
            assert_eq!(resolved.registry_name, expected);
            assert_eq!(resolved.quality, SelectorQuality::Index);
        }
        assert_eq!(resolve_selector("4", &outputs), None, "no such registry name");
        assert_eq!(
            resolve_selector("0", &outputs),
            None,
            "a parseable number that names no global is not a match"
        );
    }

    #[test]
    fn chain_step_three_matches_the_registry_name_not_the_vector_position() {
        // Positions are 0,1,2 for registry names 2,3,4. A position-based step would answer "2"
        // with the third entry, and "4" with nothing.
        let outputs = three_live_outputs();
        let resolved = resolve_selector("2", &outputs).expect("registry name 2 exists");
        assert_eq!(resolved.registry_name, 2, "'2' is the global NAME of eDP-1, the FIRST entry");
        assert_eq!(
            resolve_selector("4", &outputs).map(|r| r.registry_name),
            Some(4),
            "'4' is DP-1's registry name, the THIRD entry — position matching cannot see it"
        );
    }

    #[test]
    fn chain_a_selector_matching_nothing_resolves_to_none() {
        let outputs = three_live_outputs();
        assert_eq!(resolve_selector("HDMI-A-2", &outputs), None);
        assert_eq!(resolve_selector("-1", &outputs), None, "not a registry name");
        assert_eq!(resolve_selector("4294967296", &outputs), None, "beyond u32");
    }

    #[test]
    fn chain_an_empty_or_whitespace_selector_is_no_selector_at_all() {
        // Not a failed lookup: 06-02 turns this into ALL, quietly and by design (D6).
        let outputs = three_live_outputs();
        for selector in ["", " ", "\t", "  \n "] {
            assert_eq!(
                resolve_selector(selector, &outputs),
                None,
                "selector {selector:?} means 'no selector'"
            );
        }
    }

    #[test]
    fn chain_the_first_match_is_stable_in_ascending_registry_order() {
        // Two Stable outputs claiming the same name: the lower registry name wins, because the
        // adapter's list is a BTreeMap and this function does not reorder it. Reversing the input
        // reverses the answer, which is exactly why the adapter's order is part of the contract.
        let mut outputs = vec![
            output(7, "DP-1", "older", SelectorQuality::Stable),
            output(3, "DP-1", "newer", SelectorQuality::Stable),
        ];
        assert_eq!(resolve_selector("DP-1", &outputs).map(|r| r.registry_name), Some(7));
        outputs.reverse();
        assert_eq!(resolve_selector("DP-1", &outputs).map(|r| r.registry_name), Some(3));
    }

    #[test]
    fn chain_a_mirrored_pair_sharing_a_description_is_still_two_distinct_outputs() {
        // A mirrored pair: same model, same description, different connectors. The description
        // alone cannot name one, and a name must resolve to exactly its own output.
        let outputs = vec![
            output(8, "DP-1", "Dell U2723QE 27\"", SelectorQuality::Stable),
            output(9, "DP-2", "Dell U2723QE 27\"", SelectorQuality::Stable),
        ];
        assert_eq!(
            resolve_selector("DP-1", &outputs).map(|r| (r.registry_name, r.resolution)),
            Some((8, Resolution::ByName)),
            "the shared description must not make one monitor stand in for the other"
        );
        assert_eq!(
            resolve_selector("DP-2", &outputs).map(|r| r.registry_name),
            Some(9)
        );
        // The shared description resolves to exactly ONE output — the first of the two — and never
        // to both, because `resolve_selector` returns one answer or none.
        let by_description = resolve_selector("Dell U2723QE 27\"", &outputs).unwrap();
        assert_eq!(by_description.resolution, Resolution::ByDescription);
        assert_eq!(by_description.registry_name, 8);
    }

    // -- the warning state machine ------------------------------------------------

    #[test]
    fn warning_fires_once_at_startup() {
        let mut warning = OutputWarning::new();
        assert!(!warning.is_active(), "nothing is wrong yet");
        assert!(
            warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3),
            "an unusable selector must say so, at startup"
        );
        assert!(warning.is_active(), "the fallback state is now active");
    }

    #[test]
    fn note_does_not_refire_on_identical_state() {
        // The per-frame arm. A caller that repeated the same event — even once per tick — would
        // still print exactly one line.
        let mut warning = OutputWarning::new();
        assert!(warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3));
        assert!(!warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3));
        assert!(!warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3));
        assert!(warning.is_active(), "still the same fallback, so still latched");
    }

    #[test]
    fn warning_refires_when_the_resolved_set_changes() {
        let mut warning = OutputWarning::new();
        assert!(warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3));
        assert!(!warning.note(WarningTarget::ResolvedSetChanged, Some("DP-99"), 0, 3));

        // Topology change: one output left, so the fallback set changed under the same selector.
        assert!(
            warning.note(WarningTarget::ResolvedSetChanged, Some("DP-99"), 0, 2),
            "a change of the live set is a new event even though the selector is the same"
        );
        assert!(!warning.note(WarningTarget::ResolvedSetChanged, Some("DP-99"), 0, 2));

        // Selector change: a different name, still matching nothing.
        assert!(
            warning.note(WarningTarget::ResolvedSetChanged, Some("DP-42"), 0, 2),
            "a change of the selector is a new event too"
        );
    }

    #[test]
    fn warning_stands_down_once_the_selector_resolves() {
        let mut warning = OutputWarning::new();
        assert!(warning.note(WarningTarget::Startup, Some("DP-99"), 0, 3));
        assert!(
            !warning.note(WarningTarget::ResolvedSetChanged, Some("DP-1"), 1, 3),
            "the selector now resolves, so the fallback is over and nothing is printed"
        );
        assert!(!warning.is_active());
        // And it can fire again afterwards: the latch is cleared, not merely bypassed.
        assert!(warning.note(WarningTarget::Startup, Some("DP-98"), 0, 3));
    }

    #[test]
    fn warning_is_silent_when_there_are_no_outputs_to_fall_back_to() {
        // "Falling back to ALL 0 outputs" would be a lie; a host with no outputs is 06-05's report.
        let mut warning = OutputWarning::new();
        assert!(!warning.note(WarningTarget::Startup, Some("DP-99"), 0, 0));
        assert!(!warning.is_active());
        assert!(!warning.note(WarningTarget::Startup, None, 0, 0));
    }

    #[test]
    fn the_warning_line_names_the_selector_the_resolution_and_the_fallback() {
        // Asserted exactly, not by "contains": a non-emptiness check would pass for any wording.
        assert_eq!(
            message(WarningTarget::Startup, Some("DP-99"), 0, 3),
            "at startup, output selector 'DP-99' matched 0 of 3 live outputs; tinting ALL 3 \
             outputs until the selector resolves"
        );
        assert_eq!(
            message(WarningTarget::ResolvedSetChanged, None, 0, 1),
            "the live output set changed, no output selector matched 0 of 1 live outputs; \
             tinting ALL 1 outputs until the selector resolves"
        );
        for target in [WarningTarget::Startup, WarningTarget::ResolvedSetChanged] {
            let line = message(target, Some("DP-99"), 0, 3);
            assert!(line.contains("DP-99"), "{line}");
            assert!(line.contains("0 of 3"), "{line}");
            assert!(line.contains("ALL 3"), "{line}");
        }
    }

    #[test]
    fn the_warning_uses_the_repo_wide_meredian_stderr_idiom_exactly_once() {
        // A SOURCE-SHAPE witness, labelled as one: it stands in for the fact that a unit test
        // cannot capture `eprintln!`. The filter is "a line that STARTS with the call", so prose
        // about the idiom — in a doc comment, in a comment, or in this very test — can never
        // satisfy it, which is the failure mode that killed the first draft of this assertion: it
        // matched the module's own documentation and reported two hits on correct code.
        let source = include_str!("outputs.rs");
        let calls: Vec<&str> = source
            .lines()
            .map(str::trim_start)
            .filter(|line| line.starts_with("eprintln!("))
            .collect();
        assert_eq!(calls.len(), 1, "exactly one warning line in this module: {calls:?}");
        assert!(
            calls[0].starts_with("eprintln!(\"meredian: "),
            "the one line must carry the repo's stderr prefix, not bare text: {:?}",
            calls[0]
        );
    }
}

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
//! unusable selector. [`resolve_set`] is the one that does — unknown selector → all outputs *with*
//! the warning; empty selector → all outputs *silently* — and it is a pure function of a
//! [`SelectionSet`](crate::config::SelectionSet), a live output list and this module's warning
//! machine. This module still answers only "which output, and did it resolve?", plus "say so,
//! once".

use crate::backend::{OutputInfo, SelectorQuality};
use crate::config::SelectionSet;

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
    /// 🔴 **NO STEP ANSWERED — the output is in the set because the set is "everything".**
    ///
    /// 🔴 **THIS VARIANT WAS ADDED BY 06-02, AND IT IS A MEASURED AMENDMENT TO 06-01'S TYPE.**
    /// `resolve_set` has to describe outputs that were never selected by anything: an empty
    /// `include` means "tint every output" without any chain step running, and so does the
    /// unknown-selector fallback. Reporting `ByName` for those would be a lie the `meredian
    /// outputs` table would then print, and reporting `ByIndex` would be a different lie, so the
    /// answer is a fourth value that says so. `ResolvedSet::fell_back_to_all` distinguishes the
    /// two reasons from OUTSIDE; this value only says "not by a selector".
    All,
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
// The set policy — include, then exclude, with an all-fallback that is never silent
// ---------------------------------------------------------------------------

/// One output that made it into the resolved set, with the provenance of how it got there.
///
/// The three fields are [`Resolved`]'s three fields, unchanged and in the same order, because one
/// entry in a resolved set IS one resolved selector. There is no fourth thing to add: the set's
/// own story (`fell_back_to_all`, `unmatched`) lives on [`ResolvedSet`], where it describes the
/// whole set rather than one member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedOutput {
    /// The `wl_registry` global name of the selected output.
    pub registry_name: u32,
    /// The quality of the identity that was matched — the SAME value the adapter published.
    pub quality: SelectorQuality,
    /// The step that produced this answer, or [`Resolution::All`] for the fallback.
    pub resolution: Resolution,
}

impl From<Resolved> for ResolvedOutput {
    fn from(r: Resolved) -> Self {
        Self {
            registry_name: r.registry_name,
            quality: r.quality,
            resolution: r.resolution,
        }
    }
}

/// What a selection resolved to, and what happened to the parts of it that did not resolve.
///
/// `outputs` is **ascending by registry name** — the adapter's own `BTreeMap` iteration order
/// (`src/adapters/hyprland.rs:191-195`) — so two runs against the same topology produce identical
/// vectors and a report is diffable. `unmatched` keeps the user's file order, because its job is
/// to point at the line that was written; the resolved set's job is to be reproducible.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedSet {
    /// The selected outputs, ascending by registry name.
    pub outputs: Vec<ResolvedOutput>,
    /// `true` when nothing could be selected and **every** live output was returned instead.
    ///
    /// This is the "never silently tint nothing" flag, and it is `false` — not `true` — when the
    /// host has no outputs at all: there is nothing to fall back TO, and a daemon that reported a
    /// fallback on an empty topology would be describing a host with no monitors as an error.
    pub fell_back_to_all: bool,
    /// Every `include` entry that no step of the chain answered, in the order the user wrote them.
    pub unmatched: Vec<String>,
}

/// Apply a [`SelectionSet`] to a live output list: **include, then exclude, with an all-fallback.**
///
/// # THE RULES, IN THE ORDER THEY APPLY
///
/// 1. **An empty `include` means EVERY output.** Not "no output". [`SelectionSet::is_all`] is the
///    predicate, an absent `[outputs]` table produces it, and the output vector is every live
///    output with [`Resolution::All`] — no chain step ran, so none is reported. This case is
///    **silent**: the warning machine is called with `resolved == total`, which stands down.
/// 2. **Every `include` entry is resolved through [`resolve_selector`]**, in the user's order.
///    A hit is added once (a repeated or aliased entry is deduplicated by registry name, so two
///    names for one monitor is one output). A miss is collected into [`ResolvedSet::unmatched`].
/// 3. **`exclude` subtracts**, resolved by the same chain. An exclude entry that matches nothing
///    is **ignored** — it is not an error and it does not warn, because a name that is not
///    plugged in right now is the normal case for an exclude.
/// 4. **If the result is empty and there is at least one live output, fall back to ALL** and set
///    [`ResolvedSet::fell_back_to_all`]. That covers an unknown selector, an exclude that
///    subtracted everything, and any future combination; the point is that "the selection
///    resolved to nothing" and "there is a screen to tint" together can never produce a dark
///    display.
/// 5. **The result is sorted ascending by registry name**, so the vector is a function of the
///    TOPOLOGY and not of the order the user wrote their selectors in.
///
/// # WHY `target` IS A PARAMETER
///
/// 🔴 **A MEASURED AMENDMENT TO THE PLANNED SIGNATURE.** The plan's sketch was
/// `resolve_set(selection, outputs, warn)` with no target, and that cannot express D2: the
/// warning's WORDING is "at startup" for the first event and "the live output set changed" for
/// every later one, and a hard-coded target would print "at startup" after a hotplug — which
/// takes the one line that tells a user WHY the screen changed and makes it a lie. The latch
/// already prevents re-emission on identical state, so the target is the only thing left to get
/// right, and only the caller knows it.
///
/// # WHAT THIS DOES NOT DO
///
/// It does not read a config file and it does not touch a compositor. `SelectionSet` is the only
/// selector vocabulary it accepts, so a TOML shape can never reach the chain twice and be
/// interpreted two ways.
pub fn resolve_set(
    selection: &SelectionSet,
    outputs: &[OutputInfo],
    warn: &mut OutputWarning,
    target: WarningTarget,
) -> ResolvedSet {
    let total = outputs.len();

    // Steps 1 and 2 — an empty include is EVERY output, quietly; otherwise each entry goes
    // through the chain and the misses are COLLECTED rather than discarded.
    let mut selected: Vec<ResolvedOutput>;
    let mut unmatched: Vec<String>;
    if selection.is_all() {
        selected = outputs.iter().map(every).collect();
        unmatched = Vec::new();
    } else {
        selected = Vec::with_capacity(selection.include.len());
        unmatched = Vec::new();
        for entry in &selection.include {
            match resolve_selector(entry, outputs) {
                Some(r) => {
                    let output: ResolvedOutput = r.into();
                    // Deduplicated by REGISTRY NAME, so two names for one monitor — or the same
                    // name twice — is one output rather than a doubled write.
                    if !selected.iter().any(|c| c.registry_name == output.registry_name) {
                        selected.push(output);
                    }
                }
                None => unmatched.push(entry.clone()),
            }
        }
    }

    // Step 3 — exclude subtracts, and it applies to the ALL-SELECTION TOO.
    // 🔴 **OUTSIDE THE BRANCH ABOVE, AND THAT WAS A REAL BUG.** The first draft put this loop
    // inside the `else`, on the reading that "exclude subtracts from what include selected" meant
    // the all-selection skipped it — which would have made `include = []` with
    // `exclude = ["HDMI-A-1"]` tint every output INCLUDING the one the user excluded. The test
    // `set_exclude_subtracts_from_an_all_selection` is what caught it, and it is the ordinary
    // real-world file (`exclude` is the documented way to name an output without selecting it).
    //
    // An entry that matches nothing is IGNORED: a monitor that is not plugged in right now is the
    // normal case for an exclude, and warning about it would be noise on every hotplug.
    for entry in &selection.exclude {
        if let Some(r) = resolve_selector(entry, outputs) {
            selected.retain(|c| c.registry_name != r.registry_name);
        }
    }

    // Step 4 — the all-fallback. `false` on an empty topology: there is nothing to fall back TO,
    // and reporting a fallback on a host with no monitors would be describing nothing as an error.
    let fell_back_to_all = selected.is_empty() && total > 0;
    if fell_back_to_all {
        selected = outputs.iter().map(every).collect();
    }

    // Step 5 — ascending registry name, the adapter's own order.
    selected.sort_unstable_by_key(|o| o.registry_name);

    // The warning, last: it is about the set that is about to be applied, so `resolved` is the
    // FINAL count — 0 on the fallback path, which is the arm that fires, and `total` on the quiet
    // all-selection, which is the arm that stands down. The selector argument is the whole
    // include list joined, so the machine's latch keys on EVERY name the user wrote: changing one
    // of them is a new event even when the count did not move.
    let selector: Option<String> = if selection.is_all() {
        None
    } else {
        Some(selection.include.join(", "))
    };
    let resolved_count = if fell_back_to_all { 0 } else { selected.len() };
    warn.note(target, selector.as_deref(), resolved_count, total);

    ResolvedSet {
        outputs: selected,
        fell_back_to_all,
        unmatched,
    }
}

/// One output in an all-selection: no chain step ran, so [`Resolution::All`] is the honest answer.
fn every(o: &OutputInfo) -> ResolvedOutput {
    ResolvedOutput {
        registry_name: o.registry_name,
        quality: o.selector_quality,
        resolution: Resolution::All,
    }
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
            // No compositor mirror report unless a test says otherwise. `None` means "not
            // known to be mirrored" — which is the honest answer for a fixture whose author
            // never thought about mirrors.
            mirror_of: None,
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

    // -- resolve_set ------------------------------------------------------------

    use crate::config::SelectionSet;

    fn selection(include: &[&str], exclude: &[&str]) -> SelectionSet {
        SelectionSet {
            include: include.iter().map(|s| (*s).to_string()).collect(),
            exclude: exclude.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    fn names(set: &ResolvedSet) -> Vec<u32> {
        set.outputs.iter().map(|o| o.registry_name).collect()
    }

    /// 🔴 **THE EMPTY-INCLUDE RULE, AND THE PLAN'S OWN TRAP.** Every output, no warning, no
    /// `fell_back_to_all` — and the resolution is [`Resolution::All`], because no chain step ran.
    /// The reading where an empty list means *nothing* would leave every monitor neutral.
    #[test]
    fn set_an_empty_include_is_every_output_and_is_silent() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&[], &[]), &three_live_outputs(), &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![2, 3, 4]);
        assert!(!set.fell_back_to_all, "an empty include is the DEFAULT, not a failure");
        assert!(set.unmatched.is_empty());
        assert!(
            set.outputs.iter().all(|o| o.resolution == Resolution::All),
            "no chain step ran, so no step is reported: {:?}",
            set.outputs
        );
        assert!(
            !warning.is_active(),
            "the quiet case must not latch a fallback warning"
        );
        // …and the same with an exclude that subtracts nothing.
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&[], &["DP-99"]), &three_live_outputs(), &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![2, 3, 4], "an exclude that matches nothing subtracts nothing");
        assert!(!set.fell_back_to_all);
        assert!(!warning.is_active());
    }

    #[test]
    fn set_a_named_include_is_exactly_that_one_output() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&["HDMI-A-1"], &[]), &three_live_outputs(), &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![3]);
        assert!(!set.fell_back_to_all);
        assert!(set.unmatched.is_empty());
        assert_eq!(set.outputs[0].resolution, Resolution::ByName);
        assert_eq!(set.outputs[0].quality, SelectorQuality::Stable);
        assert!(!warning.is_active());
    }

    /// 🔴 **THE UNKNOWN-SELECTOR FALLBACK, AND THE WARNING FIRING EXACTLY ONCE.** `note` is called
    /// once per resolve, and the machine's latch is what makes the SECOND call silent — so this
    /// asserts the count through the machine, which is the only observable thing here.
    #[test]
    fn set_an_unknown_include_name_warns_and_falls_back_to_every_output() {
        let outputs = three_live_outputs();
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&["DP-99"], &[]), &outputs, &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![2, 3, 4], "the fallback is every output");
        assert!(set.fell_back_to_all, "…and it is REPORTED as a fallback");
        assert_eq!(set.unmatched, vec!["DP-99".to_string()]);
        assert!(warning.is_active(), "the fallback state is now active");
        assert!(
            set.outputs.iter().all(|o| o.resolution == Resolution::All),
            "the fallback outputs were not selected by any step"
        );
        // A second resolve with the same selection is the per-frame case: same latch, no new line.
        let again = resolve_set(&selection(&["DP-99"], &[]), &outputs, &mut warning, WarningTarget::ResolvedSetChanged);
        assert_eq!(names(&again), vec![2, 3, 4]);
        assert!(again.fell_back_to_all);
        assert!(warning.is_active(), "still latched on the same selector and topology");
    }

    /// A partially-matching include is NOT a fallback: the hits are kept, the misses are named,
    /// and nothing warns. "One of three names is wrong" is not a reason to tint the wrong screen.
    #[test]
    fn set_a_partially_matching_include_keeps_its_hits_and_names_its_misses() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["eDP-1", "DP-99"], &[]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![2], "only the name that resolved is selected");
        assert!(!set.fell_back_to_all);
        assert_eq!(set.unmatched, vec!["DP-99".to_string()]);
        assert!(!warning.is_active(), "a partial hit is not a fallback, so nothing warns");
    }

    #[test]
    fn set_exclude_subtracts_from_an_all_selection() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&[], &["HDMI-A-1"]), &three_live_outputs(), &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![2, 4], "everything but the excluded one");
        assert!(!set.fell_back_to_all);
        assert!(set.unmatched.is_empty(), "an unmatched exclude is ignored, not collected");
        assert!(!warning.is_active());
        // And by DESCRIPTION, which is how a mirrored pair is named.
        let set = resolve_set(&selection(&[], &["Dell U2723QE 27\""]), &three_live_outputs(), &mut warning, WarningTarget::ResolvedSetChanged);
        assert_eq!(names(&set), vec![2, 4]);
        // …and by INDEX, which is the only way an `Index`-quality output is reachable.
        let set = resolve_set(&selection(&[], &["3"]), &three_live_outputs(), &mut warning, WarningTarget::ResolvedSetChanged);
        assert_eq!(names(&set), vec![2, 4], "'3' is HDMI-A-1's registry name");
    }

    /// 🔴 **AN EXCLUDE THAT EMPTIES THE SET IS THE FALLBACK, NOT A DARK SCREEN.** A user who writes
    /// `include = ["DP-1"]` and `exclude = ["DP-1"]` has cancelled themselves out, and the honest
    /// answer is every output plus a warning about it — never zero outputs and silence.
    #[test]
    fn set_an_exclude_that_removes_everything_falls_back_to_all_with_a_warning() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&["DP-1"], &["DP-1"]), &three_live_outputs(), &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![2, 3, 4]);
        assert!(set.fell_back_to_all);
        assert!(warning.is_active(), "the set emptied out, so this is a fallback and must say so");
    }

    /// Include and exclude together: two named in, one named out.
    #[test]
    fn set_include_then_exclude_interact() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["eDP-1", "HDMI-A-1"], &["HDMI-A-1"]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![2]);
        assert!(!set.fell_back_to_all);
        assert!(!warning.is_active());
        // Two names for the SAME output, one of them its description: deduplicated by registry.
        let set = resolve_set(
            &selection(&["HDMI-A-1", "Dell U2723QE 27\""], &[]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::ResolvedSetChanged,
        );
        assert_eq!(names(&set), vec![3], "two selectors, one monitor");
    }

    /// Deduplication and ORDERING-INDEPENDENCE. The user's order is not the output order: what comes
    /// out is ascending by registry name, so `["DP-1","eDP-1"]` and `["eDP-1","DP-1"]` are the same
    /// vector, and two runs are byte-identical.
    #[test]
    fn set_duplicates_dedupe_and_the_order_is_independent_of_the_users_order() {
        let outputs = three_live_outputs();
        let mut warning = OutputWarning::new();
        let forward = resolve_set(&selection(&["eDP-1", "DP-1", "eDP-1"], &[]), &outputs, &mut warning, WarningTarget::Startup);
        let mut warning = OutputWarning::new();
        let reversed = resolve_set(&selection(&["DP-1", "eDP-1"], &[]), &outputs, &mut warning, WarningTarget::Startup);
        assert_eq!(names(&forward), vec![2, 4]);
        assert_eq!(names(&reversed), vec![2, 4], "the same set in the same order, whatever the user wrote");
        assert_eq!(forward.outputs, reversed.outputs, "byte-identical, not merely equal as sets");
        // A second run of the forward case is identical too — the function is pure.
        let mut warning = OutputWarning::new();
        let again = resolve_set(&selection(&["eDP-1", "DP-1", "eDP-1"], &[]), &outputs, &mut warning, WarningTarget::Startup);
        assert_eq!(again.outputs, forward.outputs);
    }

    /// 🔴 **THE LOWER STEPS ARE VISIBLE IN THE SET.** A description-only match and an index-only
    /// match must carry their [`Resolution`], because the plan's requirement is that a user can SEE
    /// that a lower-quality match happened rather than having it laundered into `ByName`.
    #[test]
    fn set_a_description_match_and_an_index_match_report_their_lower_resolution() {
        let outputs = vec![
            output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
            // A below-v4 bind: no name, so its only route in is its registry name.
            output(7, "", "", SelectorQuality::Index),
        ];
        let mut warning = OutputWarning::new();
        let by_description = resolve_set(&selection(&["Chimei Innolux 0x14C3"], &[]), &outputs, &mut warning, WarningTarget::Startup);
        assert_eq!(names(&by_description), vec![2]);
        assert_eq!(by_description.outputs[0].resolution, Resolution::ByDescription);

        let mut warning = OutputWarning::new();
        let by_index = resolve_set(&selection(&["7"], &[]), &outputs, &mut warning, WarningTarget::Startup);
        assert_eq!(names(&by_index), vec![7]);
        assert_eq!(by_index.outputs[0].resolution, Resolution::ByIndex);
        assert_eq!(by_index.outputs[0].quality, SelectorQuality::Index);
        // …and it is reached ONLY by its exact registry name — a padded spelling is not one,
        // because the comparison is exact and the chain refuses to guess.
        let mut warning = OutputWarning::new();
        let refused = resolve_set(&selection(&["7 ", " 7"], &[]), &outputs, &mut warning, WarningTarget::ResolvedSetChanged);
        assert_eq!(
            names(&refused),
            vec![2, 7],
            "neither padded spelling matched, so the whole live set is returned"
        );
        assert!(refused.fell_back_to_all);
        assert_eq!(refused.unmatched, vec!["7 ".to_string(), " 7".to_string()]);
    }

    /// 🔴 **DEFENCE IN DEPTH, AND IT IS THE INVARIANT THE WHOLE MODULE EXISTS FOR.** An empty-string
    /// entry is rejected by config validation, so a production selection can never contain one.
    /// If one arrives anyway, the answer is still "every output, with a warning" — never zero
    /// outputs and never silence. The chain refuses to invent a match, and the SET refuses to
    /// become nothing.
    #[test]
    fn set_an_empty_string_entry_still_cannot_select_nothing() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&[""], &[]), &three_live_outputs(), &mut warning, WarningTarget::Startup);
        assert_eq!(names(&set), vec![2, 3, 4], "an unusable selector must not tint nothing");
        assert!(set.fell_back_to_all);
        assert_eq!(set.unmatched, vec![String::new()]);
        assert!(warning.is_active(), "and it must say so");
    }

    /// The empty topology. Nothing falls back to nothing, nothing warns, and nothing panics.
    #[test]
    fn set_an_empty_output_list_is_not_a_fallback() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&[], &[]), &[], &mut warning, WarningTarget::Startup);
        assert!(set.outputs.is_empty());
        assert!(!set.fell_back_to_all, "there is nothing to fall back TO");
        assert!(!warning.is_active());

        let mut warning = OutputWarning::new();
        let set = resolve_set(&selection(&["DP-1"], &[]), &[], &mut warning, WarningTarget::Startup);
        assert!(set.outputs.is_empty());
        assert!(!set.fell_back_to_all, "a host with no monitors is not a fallback");
        assert_eq!(set.unmatched, vec!["DP-1".to_string()], "but the miss is still recorded");
        assert!(!warning.is_active(), "and 06-01's machine is silent on an empty topology");
    }

    /// The two wordings, asserted as different strings. A hard-coded target would print "at
    /// startup" after a hotplug, which is the lie the 4th parameter exists to prevent.
    #[test]
    fn set_the_target_changes_the_warning_wording_between_the_first_event_and_a_later_one() {
        let outputs = three_live_outputs();
        let mut first = OutputWarning::new();
        resolve_set(&selection(&["DP-99"], &[]), &outputs, &mut first, WarningTarget::Startup);
        assert!(first.is_active());
        // A later event on a NEW state re-fires, and the message is the changed-set one.
        let outputs_now_two = outputs[..2].to_vec();
        let fired = first.note(
            WarningTarget::ResolvedSetChanged,
            Some("DP-99"),
            0,
            outputs_now_two.len(),
        );
        assert!(fired, "a topology change is a new event");
        // …and the two messages are different strings, which is what `target` buys.
        assert_ne!(
            message(WarningTarget::Startup, Some("DP-99"), 0, 3),
            message(WarningTarget::ResolvedSetChanged, Some("DP-99"), 0, 3),
            "the wording must distinguish the first report from a later one"
        );
    }
}

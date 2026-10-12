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
//! 06-07 extends the same machine to the chain's OWN degradation: a selector that resolved at a
//! lower rung than the `wl_output` v4 name, or a live output whose identity is below `Stable`, is
//! announced through [`ChainFallback`] on the same events — startup, a topology change, a report
//! run — and latched on the whole observed state, so an identical repeat is silent and only a
//! change re-fires. Both warning kinds reach stderr through ONE private emission point, so the
//! repo-wide `meredian: ` prefix is spelled once and the module's source-shape witness still
//! counts exactly one raw print call.
//!
//! Note the shape this produces: nothing here decides *what the daemon should do* with an
//! unusable selector. [`resolve_set`] is the one that does — unknown selector → all outputs *with*
//! the warning; empty selector → all outputs *silently* — and it is a pure function of a
//! [`SelectionSet`](crate::config::SelectionSet), a live output list and this module's warning
//! machine. This module still answers only "which output, and did it resolve?", plus "say so,
//! once".
//!
//! # 🔴 06-03 / OUTPUTS-5: THE RESOLVED SET IS CLONE-COMPLETE
//!
//! A mirrored pair shares a CRTC, so a request naming **one** member is a request for **both** —
//! there is no picture in which half a mirror is tinted. So [`resolve_set`] pulls the whole clone
//! group in ([`expand_clone_groups`]), marks the arrivals
//! [`Resolution::ByCloneGroup`] rather than `ByName`, and records what it added in
//! [`ResolvedSet::clone_expanded`] so nothing about it is silent.
//!
//! Two consequences worth stating outright, because both override what a user wrote:
//!
//! 1. an `exclude` naming one half of a mirror is **undone** by expansion — subtracting it would
//!    half-tint the pair, and `clone_expanded` names it;
//! 2. the judge-ability of "are two halves of a mirror being asked for separately?" does NOT come
//!    from here. That is [`validate_no_divergent_clones`](crate::topology), and it takes
//!    [`requested_names`] — the DIRECTLY named set — precisely because the resolved set is
//!    clone-complete and would otherwise flag every legitimate mirror as divergent.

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
    /// 🔴 **THE OUTPUT IS IN THE SET BECAUSE ITS CLONE GROUP WAS ASKED FOR — added by 06-03.**
    ///
    /// A mirrored pair cannot differ, so a selector naming ONE member is a request for BOTH:
    /// `resolve_set` pulls the whole group in. Reporting `ByName` for the half the user never
    /// named would be the same lie `All` was added to prevent, in a new place — a user reading
    /// `meredian outputs` would see a monitor marked as selected when their file never mentioned
    /// it, and would conclude the report was wrong rather than that mirrors work this way.
    ///
    /// The same reasoning makes the mirror's mirroring side indistinguishable from its root in
    /// the report: both carry [`ByCloneGroup`] when they arrived as a unit, and
    /// [`ResolvedSet::clone_expanded`] names exactly which ones were ADDED rather than asked for.
    ByCloneGroup,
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
    /// 🔴 **06-03 / OUTPUTS-5: THE OUTPUTS THAT ENTERED BY CLONE-GROUP EXPANSION.**
    ///
    /// Named by `output_name`, in ascending registry-name order, and containing ONLY the
    /// outputs expansion ADDED — an output that was already selected is not re-listed, so this
    /// vector is empty for every configuration that does not involve a mirror and for every
    /// `include` that already names the whole group.
    ///
    /// This is the plan's "record which outputs entered by group expansion so diagnostics can
    /// name it", and it exists because expansion OVERRIDES what the user wrote in two ways: it
    /// adds a monitor they never named, and it re-adds one they explicitly excluded. Neither is
    /// silent afterwards — a caller (06-05's `meredian outputs`, or a warning at the call site)
    /// can name every monitor that arrived this way, so a user who excluded half a mirror can
    /// be told why it is being tinted anyway.
    pub clone_expanded: Vec<String>,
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
/// 5. **CLONE-GROUP EXPANSION (06-03).** Every output carrying `mirror_of == Some(group)` for a
///    group the selection already touches joins the set, so a request naming one member of a
///    mirrored pair is a request for the pair. What it added lands in
///    [`ResolvedSet::clone_expanded`], and each arrival is marked
///    [`Resolution::ByCloneGroup`] rather than `ByName` — reporting `ByName` for a monitor the
///    user never named would be the lie `Resolution::All` was added to prevent, in a new place.
/// 6. **The result is sorted ascending by registry name**, so the vector is a function of the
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
    // 🔴 06-07: ONE RESOLVE EVENT'S chain-degradation evidence, collected here because this is the
    // ONE funnel every path already runs through — the daemon (startup via `with_output_selection`
    // / `new`, topology change via `tick` step 0, both through `AppState::reselect`) and
    // `meredian outputs` (via `run_outputs`). Collected, then handed to the machine ONCE at the
    // end: the notices describe the whole event, and the latch compares the whole state.
    let mut fallbacks: Vec<ChainFallback> = Vec::new();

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
                    // 🔴 06-07: a lower-rung match is ANNOUNCED, not merely reported. Recorded
                    // BEFORE the dedup check, because the notice is about the SELECTOR event, not
                    // about set membership: an aliased entry resolving to an already-selected
                    // output still fell back a step, and dropping its notice would be the silence
                    // this plan exists to close.
                    if r.resolution != Resolution::ByName {
                        fallbacks.push(step_fallback(entry, &r, outputs));
                    }
                    let output: ResolvedOutput = r.into();
                    // Deduplicated by REGISTRY NAME, so two names for one monitor — or the same
                    // name twice — is one output rather than a doubled write.
                    if !selected
                        .iter()
                        .any(|c| c.registry_name == output.registry_name)
                    {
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
            // 🔴 06-07: a resolved exclude at a lower rung is the same fallback as an include at
            // one — the user wrote a selector, and it did not answer by a name. An UNMATCHED
            // exclude stays silent, exactly as before: a monitor that is not plugged in right
            // now is the normal case for an exclude.
            if r.resolution != Resolution::ByName {
                fallbacks.push(step_fallback(entry, &r, outputs));
            }
            selected.retain(|c| c.registry_name != r.registry_name);
        }
    }

    // Step 4 — 🔴 CLONE-COMPLETE EXPANSION. **A request naming one member of a mirrored pair is
    // a request for the pair.** The two halves share a CRTC, so there is exactly one matrix to
    // write and asking for one half is asking for a picture no compositor can produce. The group
    // therefore joins the resolved set whole, and what it ADDED is recorded so a diagnostic can
    // name it.
    //
    // ⚠️ **AND IT IS NOT SILENT, WHICH IS THE OTHER HALF OF THE SAME RULE.** Expansion runs
    // AFTER the exclude loop, so an `exclude` naming one half of a mirror is UNDONE rather than
    // honoured: subtracting `DP-2` from a selection that contains `DP-1` would leave the mirror
    // half-tinted, which is the one outcome this phase exists to prevent. That is a deliberate
    // override of an explicit user instruction, and the reason it is acceptable is that it is
    // OBSERVABLE — `clone_expanded` names `DP-2` as having arrived by expansion — rather than a
    // silent re-add. Recorded rather than smoothed.
    let clone_expanded = expand_clone_groups(&mut selected, outputs);

    // Step 5 — the all-fallback. `false` on an empty topology: there is nothing to fall back TO,
    // and reporting a fallback on a host with no monitors would be describing nothing as an error.
    let fell_back_to_all = selected.is_empty() && total > 0;
    if fell_back_to_all {
        selected = outputs.iter().map(every).collect();
    }

    // Step 6 — ascending registry name, the adapter's own order.
    selected.sort_unstable_by_key(|o| o.registry_name);

    // 🔴 06-07: the sub-Stable identities, in the enumeration's own ascending registry-name
    // order. These are not selector events — the output's IDENTITY itself is below `Stable`, so
    // any selection on this host deserves to hear it once: a below-v4 bind can be selected only
    // by its registry index, and a BestEffort match is a weaker claim. `Stable` is the only
    // quality that needs no notice.
    for o in outputs {
        match o.selector_quality {
            SelectorQuality::Stable => {}
            SelectorQuality::Index => fallbacks.push(ChainFallback::Index {
                label: output_label(o),
                registry_name: o.registry_name,
            }),
            SelectorQuality::BestEffort => fallbacks.push(ChainFallback::BestEffort {
                label: output_label(o),
                registry_name: o.registry_name,
            }),
        }
    }

    // The warnings, last: the chain-degradation notes FIRST — the resolution detail precedes the
    // set-level consequence — then the selector-level fallback, which is about the set that is
    // about to be applied, so `resolved` is the FINAL count: 0 on the fallback path, which is the
    // arm that fires, and `total` on the quiet all-selection, which is the arm that stands down.
    // The selector argument is the whole include list joined, so the machine's latch keys on
    // EVERY name the user wrote: changing one of them is a new event even when the count did not
    // move. Each machine latches on its own state, so an identical event prints nothing.
    let selector: Option<String> = if selection.is_all() {
        None
    } else {
        Some(selection.include.join(", "))
    };
    let resolved_count = if fell_back_to_all { 0 } else { selected.len() };
    warn.note_chain(target, &fallbacks);
    warn.note(target, selector.as_deref(), resolved_count, total);

    ResolvedSet {
        outputs: selected,
        fell_back_to_all,
        unmatched,
        clone_expanded,
    }
}

/// The [`ChainFallback::Step`] for one lower-rung match: the selector as the user wrote it, the
/// step that actually answered, and the matched output's label — [`output_label`]'s spelling, so
/// the warning and the report row cannot name the output differently.
///
/// The lookup cannot fail in practice (`resolve_selector` returned a `registry_name` from this
/// same slice), and the fallback still spells the output the one honest way rather than panicking
/// on an invariant: `registry-N` is what an output with no name is called on every surface.
fn step_fallback(selector: &str, r: &Resolved, outputs: &[OutputInfo]) -> ChainFallback {
    let output = outputs
        .iter()
        .find(|o| o.registry_name == r.registry_name)
        .map(output_label)
        .unwrap_or_else(|| label(None, r.registry_name));
    ChainFallback::Step {
        selector: selector.to_string(),
        step: r.resolution,
        output,
    }
}

/// 🔴 **CLONE-GROUP EXPANSION — the whole mirror joins the set, or none of it does.**
///
/// Pure: it reads `outputs[i].mirror_of` (which the adapter filled from the injected topology
/// source) and mutates the selection. It never spawns anything and never invents a group — a
/// host whose source was absent produces `None` everywhere, so this is a no-op there rather
/// than a guess.
///
/// Returns the names the expansion ADDED, ascending by registry name. The per-entry
/// [`Resolution::ByCloneGroup`] is set at the same time, so a report can say how each output
/// arrived without re-deriving it from what the user wrote.
///
/// # WHY EXPANSION RUNS AFTER `exclude` AND NOT BEFORE
///
/// Before it, an `exclude` naming one half of a mirror would win and leave the pair
/// half-tinted. After it, expansion re-adds the excluded half — and [`ResolvedSet::clone_expanded`]
/// is what makes that visible instead of silent. The ordering is a decision with a reason, not
/// an accident of where the loop sits.
fn expand_clone_groups(selected: &mut Vec<ResolvedOutput>, outputs: &[OutputInfo]) -> Vec<String> {
    // Every group the CURRENT selection touches. A group is only pulled in when one of its
    // members is already selected, so a mirror nobody asked about is never dragged along.
    let mut touched: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in outputs {
        let Some(group) = o.mirror_of.as_ref() else {
            continue;
        };
        if selected.iter().any(|c| c.registry_name == o.registry_name) {
            touched.insert(group.clone());
        }
    }
    if touched.is_empty() {
        return Vec::new();
    }

    let mut added: Vec<String> = Vec::new();
    for o in outputs {
        let Some(group) = o.mirror_of.as_ref() else {
            continue;
        };
        if !touched.contains(group) {
            continue;
        }
        if selected.iter().any(|c| c.registry_name == o.registry_name) {
            continue;
        }
        selected.push(ResolvedOutput {
            registry_name: o.registry_name,
            quality: o.selector_quality,
            resolution: Resolution::ByCloneGroup,
        });
        added.push(o.output_name.clone());
    }
    added
}

/// 🔴 **THE OUTPUT NAMES A SELECTION ASKS FOR DIRECTLY — the input to the divergence judgement.**
///
/// Deliberately NOT the resolved set: [`ResolvedSet::outputs`] is clone-COMPLETE, so it always
/// holds every member of every group the selection touched. Passing that to
/// [`validate_no_divergent_clones`] would make every legitimate mirrored request divergent,
/// which is the exact failure the check exists to avoid. What it needs is the set of names the
/// user actually wrote, resolved to outputs — so a request naming ONE member of a mirror is one
/// member, and naming BOTH is two.
///
/// `exclude` is not part of a request: naming a monitor to leave alone is not a request to tint
/// it, and including it here would make `exclude` able to create a divergence by itself.
///
/// The vector is deduplicated by registry name (two spellings of one monitor are one request,
/// exactly as in [`resolve_set`]) and keeps the user's order.
pub fn requested_names(selection: &SelectionSet, outputs: &[OutputInfo]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut seen: Vec<u32> = Vec::new();
    for entry in &selection.include {
        let Some(resolved) = resolve_selector(entry, outputs) else {
            continue;
        };
        if seen.contains(&resolved.registry_name) {
            continue;
        }
        seen.push(resolved.registry_name);
        names.push(
            outputs
                .iter()
                .find(|o| o.registry_name == resolved.registry_name)
                .map(|o| o.output_name.clone())
                .unwrap_or_else(|| entry.clone()),
        );
    }
    names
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

/// 🔴 **ONE RESOLVE EVENT'S CHAIN-DEGRADATION EVIDENCE — 06-07's gap-2 closure.**
///
/// OUTPUTS-2's words are "each fallback emits a loud, persistent warning", and the chain's lower
/// rungs used to resolve silently: only the selector-level fallback (`resolved == 0`) warned,
/// while a match by `description` or by registry `index`, and an output whose identity is below
/// `Stable`, produced a report cell and nothing on stderr. This type is the notice for those
/// events, and — like [`OutputWarning::note`] — it is about an EVENT (a resolve), never a frame.
///
/// The three variants exist for three different degradations, and each names what a user can
/// check:
///
/// * [`ChainFallback::Step`] — the selector answered at a lower rung than the `wl_output` v4
///   name, so the name the user wrote did not match as a name. `step` is the [`Resolution`] that
///   did answer, spelled by the report's own `resolution_word` when the line is rendered, so a
///   warning and a `RESOLVED-BY` cell cannot disagree.
/// * [`ChainFallback::Index`] — a live output bound **below `wl_output` v4**, so no `name` or
///   `description` event exists; it can be selected only by its registry index, and its label is
///   `registry-N` rather than a fabricated name.
/// * [`ChainFallback::BestEffort`] — a live output whose `name`/`description` pair did not both
///   arrive, or disagreed; a match on it is a weaker claim, so the line says so.
///
/// `Eq` (not merely `PartialEq`) because the latch compares whole states: a repeated identical
/// event must be recognisable as identical, which is what makes the warning event-driven.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainFallback {
    /// A selector resolved at a lower rung than the `wl_output` v4 name.
    Step {
        /// The selector as the user wrote it.
        selector: String,
        /// The step that actually answered.
        step: Resolution,
        /// The label of the output it matched — [`output_label`]'s spelling.
        output: String,
    },
    /// A live output bound below `wl_output` v4: no name or description event exists.
    Index {
        /// The output's label: `registry-N`, the same spelling the report prints.
        label: String,
        /// The `wl_registry` global name — the handle this output can be selected by.
        registry_name: u32,
    },
    /// A live output whose name/description pair did not both arrive, or disagreed.
    BestEffort {
        /// The output's label: its `wl_output` v4 name, or `registry-N` when it has none.
        label: String,
        /// The `wl_registry` global name, for a reader cross-checking `meredian outputs`.
        registry_name: u32,
    },
}

/// The fallback-warning state: one latch, one remembered set.
///
/// [`OutputWarning::note`] is called by 06-02's runtime on events, never per frame. The latching
/// rule is D2's: fire at startup, fire again when the resolved set actually changes, and hold an
/// active state until the selector resolves.
///
/// [`OutputWarning::note_chain`] is the same rule for the chain's degradation notes: one latch
/// holding the whole observed [`ChainFallback`] state, so an identical event is silent and only a
/// change re-fires.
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
    /// 🔴 **06-07: THE CHAIN-DEGRADATION LATCH — the whole state of the last chain event noted.**
    ///
    /// `None` means "the last event had no degradation" (an empty slice stands the chain warning
    /// down); `Some(v)` is the exact vector the last event announced. The comparison is a whole
    /// vector equality, so an identical repeat is silent and any change — a different selector, a
    /// different step, an output that appeared or went `Stable` — re-fires. Never written on the
    /// frame path: `note_chain` is called once per `resolve_set`, and `resolve_set` runs on
    /// events (startup, a topology change, a report run).
    chain_latched: Option<Vec<ChainFallback>>,
}

impl OutputWarning {
    /// A machine that has warned about nothing yet.
    pub fn new() -> Self {
        Self {
            active: false,
            latched: None,
            chain_latched: None,
        }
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
        emit(&message(target, selector, resolved, total));
        true
    }

    /// Note the degraded resolutions of ONE resolve event — the chain's lower-rung matches and
    /// the live outputs whose identity is below `Stable` — and return `true` iff this call emitted
    /// at least one line.
    ///
    /// The rules mirror [`OutputWarning::note`]'s, in the same order:
    ///
    /// * **An empty slice stands the chain warning down**: the latch is cleared and nothing is
    ///   printed. An event with no degradation is the healthy case, and clearing (rather than
    ///   merely bypassing) is what lets the same degradation warn again after a recovery.
    /// * **The same state as last time**: return `false` and print nothing. This is the arm that
    ///   makes the chain warning event-driven: a caller that repeated the event would still print
    ///   exactly once per change.
    /// * **Anything else**: store a clone of the slice, print one line per notice, return `true`.
    ///   One line per notice and not one summary line, because each notice names a different
    ///   thing a user can check (a selector, or an output's identity).
    pub fn note_chain(&mut self, target: WarningTarget, fallbacks: &[ChainFallback]) -> bool {
        if fallbacks.is_empty() {
            self.chain_latched = None;
            return false;
        }
        if self.chain_latched.as_deref() == Some(fallbacks) {
            return false;
        }
        self.chain_latched = Some(fallbacks.to_vec());
        for f in fallbacks {
            emit(&chain_message(target, f));
        }
        true
    }

    /// The chain-degradation state currently announced — the same reason
    /// [`OutputWarning::is_active`] exists: the decisions must be observable without scraping
    /// stderr.
    ///
    /// Read by this plan's witnesses (which assert the exact content and use it to prove the latch
    /// through [`OutputWarning::note_chain`]'s return value) and available to a future report that
    /// wants to repeat what was announced. Empty when nothing is latched — the same value an empty
    /// event produced, which is why a silence proof in the tests must assert non-emptiness FIRST:
    /// `note_chain` on an empty slice clears the latch and returns `false`, so an empty state can
    /// never be the sole witness of a latch.
    pub fn chain_state(&self) -> &[ChainFallback] {
        self.chain_latched.as_deref().unwrap_or(&[])
    }
}

impl Default for OutputWarning {
    fn default() -> Self {
        Self::new()
    }
}

/// 🔴 **THE MODULE'S ONE EMISSION POINT.** Both warning kinds reach stderr through here, so the
/// repo-wide `meredian: ` prefix is spelled once and the module's source-shape witness (which
/// counts lines starting with the call) still finds exactly ONE raw line.
fn emit(body: &str) {
    eprintln!("meredian: {body}");
}

/// The opening words both warning kinds share, so they cannot drift apart: the same event means
/// the same phrase whether it is the selector-level fallback or a chain-degradation note.
fn when_word(target: WarningTarget) -> &'static str {
    match target {
        WarningTarget::Startup => "at startup",
        WarningTarget::ResolvedSetChanged => "the live output set changed",
    }
}

/// The exact line `note` prints. Separate so it can be asserted without capturing stderr — a
/// unit test cannot observe `eprintln!`'s output, only the decision that produced it.
fn message(target: WarningTarget, selector: Option<&str>, resolved: usize, total: usize) -> String {
    let selector = match selector {
        Some(s) => format!("output selector '{s}'"),
        None => "no output selector".to_string(),
    };
    let when = when_word(target);
    format!(
        "{when}, {selector} matched {resolved} of {total} live outputs; \
         tinting ALL {total} outputs until the selector resolves"
    )
}

/// The exact line one [`ChainFallback`] prints — pure, like [`message`], so the wording is
/// assertable exactly rather than by "contains".
///
/// A [`ChainFallback::Step`]'s `{step}` comes from the report's own `resolution_word`
/// (`description` / `index`), so the warning and a `RESOLVED-BY` cell cannot spell the same step
/// two ways. The two identity lines spell the output with [`output_label`] — the report's own
/// spelling — so a below-v4 output reads `registry-N` on both surfaces.
fn chain_message(target: WarningTarget, f: &ChainFallback) -> String {
    let when = when_word(target);
    match f {
        ChainFallback::Step {
            selector,
            step,
            output,
        } => format!(
            "{when}, output selector '{selector}' resolved by {}, not by a wl_output v4 name, \
             to '{output}'; the resolution chain fell back a step",
            resolution_word(*step)
        ),
        ChainFallback::Index {
            label,
            registry_name,
        } => format!(
            "{when}, output '{label}' (registry {registry_name}) has Index identity — it bound \
             below wl_output v4, so it can be selected only by its registry index"
        ),
        ChainFallback::BestEffort {
            label,
            registry_name,
        } => format!(
            "{when}, output '{label}' (registry {registry_name}) has BestEffort identity — only \
             one of the wl_output v4 name/description events arrived, so a match on it is a \
             weaker claim"
        ),
    }
}

// ---------------------------------------------------------------------------
// OUTPUTS-6 — the `meredian outputs` report: one row per live output
// ---------------------------------------------------------------------------

/// The NAME column's default width, in characters.
///
/// 🔴 **CHOSEN FOR A REAL HYPRLAND BOX, NOT FOR THIS ONE.** The host this was written on runs
/// niri and its longest connector name is `HDMI-A-1` (8 characters). A real Hyprland session can
/// also report `HDMI-A-10` (9) and hierarchical MST names such as `DP-1-1-1-1` (10), and
/// `--width` exists for everything longer. 20 leaves headroom so the common case needs no
/// recomputation — and the renderer grows the column when a name exceeds it anyway, because the
/// width is a FLOOR and never a truncation. Truncating would destroy the one string the report
/// exists to show.
pub const DEFAULT_NAME_WIDTH: usize = 20;

/// One line of the `meredian outputs` report: **every live output, exactly once.**
///
/// A plain value with no formatting decisions in it, so the text and JSON renderers are two
/// views of ONE document rather than two documents. The fields are the report's columns, in
/// column order:
///
/// * `name` — the `wl_output` v4 name, or `None` when the output has none (a below-v4 bind).
///   The renderers show `registry-N` for `None` and **never** a fabricated name.
/// * `quality` — the adapter's [`SelectorQuality`], verbatim.
/// * `resolution` — the step that answered for this output. For a SELECTED output it is the
///   resolution that admitted it to the resolved set — including [`Resolution::All`] (the
///   selection is "everything") and [`Resolution::ByCloneGroup`] (a mirror's other half), so a
///   row can never claim a selector answered when none did. For a NON-selected output it is the
///   step its identity resolves by (never `All`/`ByCloneGroup`) — the "which step of the chain
///   produced the name" half of OUTPUTS-6.
/// * `selected` — whether the output is in the resolved set: a tint target, or identity.
/// * `mirror_of` — the clone group, when the compositor reports one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputReportRow {
    /// The `wl_registry` global name — the handle an `Index` output is selected by, and the
    /// join key between the live enumeration and the resolved set.
    pub registry_name: u32,
    /// The `wl_output` v4 name, `None` when the bind was below v4 (or a BestEffort output whose
    /// name never arrived). Never filled with a fabricated value.
    pub name: Option<String>,
    /// The quality of this output's identity, as the adapter published it.
    pub quality: SelectorQuality,
    /// The chain step that answered for this output — see the type-level note for the two cases.
    pub resolution: Resolution,
    /// In the resolved set (a tint target) or not (identity).
    pub selected: bool,
    /// The clone group, when the compositor reported one. `None` means "not known to be
    /// mirrored", never "not mirrored" (`OutputInfo::mirror_of`'s own rule).
    pub mirror_of: Option<String>,
}

/// Build one row per live output, in the enumeration's own order.
///
/// `resolved` is the set [`resolve_set`] produced for the same `outputs`; the join is by
/// `registry_name`, the only handle both sides share. Every output in `outputs` produces exactly
/// one row whether or not it is selected — the report's first promise is that nothing live is
/// invisible — and the enumeration's order is preserved (ascending registry name, the adapter's
/// own `BTreeMap` order), so two runs against one topology are byte-identical.
pub fn report_rows(resolved: &ResolvedSet, outputs: &[OutputInfo]) -> Vec<OutputReportRow> {
    outputs
        .iter()
        .map(|o| {
            let entry = resolved
                .outputs
                .iter()
                .find(|r| r.registry_name == o.registry_name);
            OutputReportRow {
                registry_name: o.registry_name,
                name: (!o.output_name.is_empty()).then(|| o.output_name.clone()),
                quality: o.selector_quality,
                resolution: entry.map_or_else(|| identity_step(o), |r| r.resolution),
                selected: entry.is_some(),
                mirror_of: o.mirror_of.clone(),
            }
        })
        .collect()
}

/// Which chain step answers for an output **on its own identity**, with no selector involved.
///
/// This is the non-selected half of the `resolved-by` column, and it follows the chain's own
/// quality gate exactly ([`resolve_selector`]): an `Index` output may be matched only by its
/// registry name, and a `Stable`/`BestEffort` output is tried by name first, then by
/// description. A `BestEffort` output carrying neither string falls to `ByIndex`, which is the
/// honest answer — there is nothing else it could answer to.
fn identity_step(o: &OutputInfo) -> Resolution {
    match o.selector_quality {
        SelectorQuality::Index => Resolution::ByIndex,
        SelectorQuality::Stable | SelectorQuality::BestEffort => {
            if !o.output_name.is_empty() {
                Resolution::ByName
            } else if !o.description.is_empty() {
                Resolution::ByDescription
            } else {
                Resolution::ByIndex
            }
        }
    }
}

/// The label rule, stated ONCE: a name if the output has one, `registry-N` if it does not.
///
/// 🔴 **THE ONE SPELLING OF AN UNNAMED OUTPUT.** Both surfaces that print an output — the chain
/// warnings ([`output_label`]) and the report ([`display_name`]) — route through here, so a
/// warning line and a report row can never spell a below-v4 output differently. Two spellings
/// would read as two different monitors, which is the failure this exists to prevent.
fn label(name: Option<&str>, registry_name: u32) -> String {
    match name {
        Some(name) => name.to_string(),
        None => format!("registry-{registry_name}"),
    }
}

/// The label for a live [`OutputInfo`], as the chain warnings spell it: the `wl_output` v4 name,
/// or `registry-N` when there is none.
///
/// 🔴 **THE FALLBACK IS A LABEL, NOT A NAME.** A below-v4 bind has no name event to receive, so
/// `registry-N` says exactly which handle the output DOES have — its `wl_registry` global name,
/// the one thing an `Index` output can be selected by. Printing anything that looks like a
/// connector name here would be the fabrication `src/backend.rs` refuses.
fn output_label(o: &OutputInfo) -> String {
    label(
        (!o.output_name.is_empty()).then_some(o.output_name.as_str()),
        o.registry_name,
    )
}

/// The report row's display name — [`label`], the same function [`output_label`] uses, so the
/// two surfaces cannot drift.
fn display_name(row: &OutputReportRow) -> String {
    label(row.name.as_deref(), row.registry_name)
}

/// The quality column's word — the enum's own spelling, as the plan's table has it.
fn quality_word(q: SelectorQuality) -> &'static str {
    match q {
        SelectorQuality::Stable => "Stable",
        SelectorQuality::BestEffort => "BestEffort",
        SelectorQuality::Index => "Index",
    }
}

/// The resolved-by column's word, shared by both renderers so the text and the JSON cannot
/// disagree about a step. `clone-group` and not `byclonegroup`: the column names the STEP a
/// reader recognises (`name`, `description`, `index`) and the two set-level answers (`all`,
/// `clone-group`) in the same vocabulary the README uses.
fn resolution_word(r: Resolution) -> &'static str {
    match r {
        Resolution::ByName => "name",
        Resolution::ByDescription => "description",
        Resolution::ByIndex => "index",
        Resolution::All => "all",
        Resolution::ByCloneGroup => "clone-group",
    }
}

/// The JSON `quality` word: [`quality_word`]'s value lowercased, so a consumer keys on a fixed
/// lowercase token rather than on a display string.
fn quality_token(q: SelectorQuality) -> &'static str {
    match q {
        SelectorQuality::Stable => "stable",
        SelectorQuality::BestEffort => "besteffort",
        SelectorQuality::Index => "index",
    }
}

/// Render the report as aligned columns: NAME, QUALITY, RESOLVED-BY, STATE, MIRROR.
///
/// The NAME column is `name_width.max(longest display name)` — the requested width is a FLOOR,
/// so a long connector name widens the whole table instead of breaking the alignment or being
/// truncated. The remaining columns are sized from their own widest possible value, header
/// included (`BestEffort` → 10, `RESOLVED-BY`/`description`/`clone-group` → 11, `selected` → 8),
/// so they never move when the data changes.
///
/// A host with no outputs renders one honest line rather than a header with nothing under it:
/// an empty table reads like a bug, and "no outputs are connected" is a fact worth stating.
pub fn render_report(rows: &[OutputReportRow], name_width: usize) -> String {
    if rows.is_empty() {
        return "meredian: no outputs are connected to this compositor\n".to_string();
    }
    let name_col = name_width.max(
        rows.iter()
            .map(|r| display_name(r).len())
            .max()
            .unwrap_or(0),
    );
    let mut out = String::new();
    out.push_str(&format!(
        "{:<name_col$}  {:<10}  {:<11}  {:<8}  {}\n",
        "NAME", "QUALITY", "RESOLVED-BY", "STATE", "MIRROR"
    ));
    for row in rows {
        // Blank, never `none`: a monitor with no reported group says NOTHING here, because
        // `None` means "not known to be mirrored" and a word would turn that into "not mirrored".
        let mirror = row
            .mirror_of
            .as_deref()
            .map(|g| format!("group={g}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{:<name_col$}  {:<10}  {:<11}  {:<8}  {mirror}\n",
            display_name(row),
            quality_word(row.quality),
            resolution_word(row.resolution),
            if row.selected { "selected" } else { "identity" },
        ));
    }
    out
}

/// Render the same rows as one JSON array of objects.
///
/// The fields carry the columns' data: `name` (the `wl_output` v4 name, `null` when absent — the
/// `registry-N` fallback is a TEXT rendering and deliberately not repeated here, so a consumer
/// cannot mistake it for a connector name), `registry_name` (the handle an `Index` output is
/// selected by), `quality` and `resolution` as lowercase strings, `selected`, and `mirror_of`.
///
/// `serde_json` is already a direct dependency (`status --json`, 04-05), and the derived struct
/// fixes the field order to the declaration order rather than to a map's iteration order.
pub fn render_report_json(rows: &[OutputReportRow]) -> String {
    #[derive(serde::Serialize)]
    struct RowJson<'a> {
        name: Option<&'a str>,
        registry_name: u32,
        quality: &'static str,
        resolution: &'static str,
        selected: bool,
        mirror_of: Option<&'a str>,
    }
    let document: Vec<RowJson> = rows
        .iter()
        .map(|row| RowJson {
            name: row.name.as_deref(),
            registry_name: row.registry_name,
            quality: quality_token(row.quality),
            resolution: resolution_word(row.resolution),
            selected: row.selected,
            mirror_of: row.mirror_of.as_deref(),
        })
        .collect();
    serde_json::to_string(&document).unwrap_or_else(|_| String::from("[]"))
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
        let resolved =
            resolve_selector("HDMI-A-1", &three_live_outputs()).expect("a v4 name must resolve");
        assert_eq!(resolved.registry_name, 3);
        assert_eq!(resolved.quality, SelectorQuality::Stable);
        assert_eq!(resolved.resolution, Resolution::ByName);
    }

    #[test]
    fn chain_step_two_matches_a_description_when_no_name_did() {
        let resolved = resolve_selector("Dell U2723QE 27\"", &three_live_outputs())
            .expect("a description must resolve when no name matched");
        assert_eq!(resolved.resolution, Resolution::ByDescription);
        assert_eq!(
            resolved.registry_name, 3,
            "the description belongs to HDMI-A-1"
        );
    }

    #[test]
    fn chain_a_name_outranks_a_description_even_when_both_would_match() {
        // The selector is one output's NAME and another output's DESCRIPTION. Step 1 must win, and
        // it must win on the NAME's registry — otherwise the ranking is slice order in disguise.
        let mut outputs = three_live_outputs();
        outputs.push(output(5, "SHARED", "HDMI-A-1", SelectorQuality::Stable));
        let resolved = resolve_selector("HDMI-A-1", &outputs).expect("one of the two must resolve");
        assert_eq!(resolved.resolution, Resolution::ByName);
        assert_eq!(
            resolved.registry_name, 3,
            "HDMI-A-1 is output 3's NAME, not output 5's description"
        );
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
            output(
                3,
                "DP-1",
                "a below-v4 bind's nonsense",
                SelectorQuality::Index,
            ),
            output(
                2,
                "DP-1",
                "the honest, v4-bound one",
                SelectorQuality::Stable,
            ),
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
        assert_eq!(
            resolved.registry_name, 2,
            "the Index description must be refused too"
        );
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
        assert_eq!(
            resolve_selector("4", &outputs),
            None,
            "no such registry name"
        );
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
        assert_eq!(
            resolved.registry_name, 2,
            "'2' is the global NAME of eDP-1, the FIRST entry"
        );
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
        assert_eq!(
            resolve_selector("-1", &outputs),
            None,
            "not a registry name"
        );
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
        assert!(
            warning.is_active(),
            "still the same fallback, so still latched"
        );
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
        assert_eq!(
            calls.len(),
            1,
            "exactly one warning line in this module: {calls:?}"
        );
        assert!(
            calls[0].starts_with("eprintln!(\"meredian: "),
            "the one line must carry the repo's stderr prefix, not bare text: {:?}",
            calls[0]
        );
    }

    // -- 06-07: the chain-step and sub-Stable warning -----------------------------

    /// The four line shapes, asserted EXACTLY (the `message` precedent) — a "contains" check
    /// would pass for any wording, including one that dropped the step or the output.
    #[test]
    fn chain_messages_are_asserted_exactly() {
        assert_eq!(
            chain_message(
                WarningTarget::Startup,
                &ChainFallback::Step {
                    selector: "Dell U2723QE 27\"".to_string(),
                    step: Resolution::ByDescription,
                    output: "HDMI-A-1".to_string(),
                },
            ),
            "at startup, output selector 'Dell U2723QE 27\"' resolved by description, not by a \
             wl_output v4 name, to 'HDMI-A-1'; the resolution chain fell back a step"
        );
        assert_eq!(
            chain_message(
                WarningTarget::ResolvedSetChanged,
                &ChainFallback::Step {
                    selector: "3".to_string(),
                    step: Resolution::ByIndex,
                    output: "HDMI-A-1".to_string(),
                },
            ),
            "the live output set changed, output selector '3' resolved by index, not by a \
             wl_output v4 name, to 'HDMI-A-1'; the resolution chain fell back a step"
        );
        assert_eq!(
            chain_message(
                WarningTarget::Startup,
                &ChainFallback::Index {
                    label: "registry-7".to_string(),
                    registry_name: 7
                },
            ),
            "at startup, output 'registry-7' (registry 7) has Index identity — it bound below \
             wl_output v4, so it can be selected only by its registry index"
        );
        assert_eq!(
            chain_message(
                WarningTarget::Startup,
                &ChainFallback::BestEffort {
                    label: "HDMI-A-1".to_string(),
                    registry_name: 8
                },
            ),
            "at startup, output 'HDMI-A-1' (registry 8) has BestEffort identity — only one of \
             the wl_output v4 name/description events arrived, so a match on it is a weaker claim"
        );
    }

    /// The machine's own rules: fire once, silent on the identical state, re-fire on a changed
    /// state, stand down — and CLEAR the latch — on an empty slice, so a recovery does not make
    /// the next identical degradation permanent silence.
    #[test]
    fn note_chain_fires_once_refires_on_change_and_stands_down_on_empty() {
        let step = ChainFallback::Step {
            selector: "Dell U2723QE 27\"".to_string(),
            step: Resolution::ByDescription,
            output: "HDMI-A-1".to_string(),
        };
        let mut warning = OutputWarning::new();
        assert!(
            warning.note_chain(WarningTarget::Startup, std::slice::from_ref(&step)),
            "the first event must print"
        );
        assert_eq!(warning.chain_state(), std::slice::from_ref(&step));
        assert!(
            !warning.note_chain(WarningTarget::Startup, std::slice::from_ref(&step)),
            "the identical state must be silent"
        );
        assert!(
            !warning.note_chain(
                WarningTarget::ResolvedSetChanged,
                std::slice::from_ref(&step)
            ),
            "the latch is on the state, not on the target word"
        );

        let index = ChainFallback::Index {
            label: "registry-7".to_string(),
            registry_name: 7,
        };
        assert!(
            warning.note_chain(
                WarningTarget::ResolvedSetChanged,
                std::slice::from_ref(&index)
            ),
            "a changed state is a new event"
        );
        assert_eq!(warning.chain_state(), std::slice::from_ref(&index));

        assert!(
            !warning.note_chain(WarningTarget::ResolvedSetChanged, &[]),
            "an empty event stands the chain warning down"
        );
        assert!(warning.chain_state().is_empty(), "…and clears the latch");
        assert!(
            warning.note_chain(WarningTarget::Startup, std::slice::from_ref(&index)),
            "…so the same degradation can warn again after a recovery"
        );
    }

    /// 🔴 **THE DESCRIPTION STEP IS ANNOUNCED, AND THE SECOND IDENTICAL RESOLVE IS SILENT.** The
    /// silence is proved through the machine's return value — the only observable thing a stderr
    /// line has — and the non-empty assertion FIRST carries the RED if `resolve_set` never
    /// latched: `note_chain` on an empty slice stands down and returns `false`, so it must not be
    /// the sole witness.
    #[test]
    fn resolve_set_records_a_description_step_and_the_identical_second_run_is_silent() {
        let outputs = three_live_outputs();
        let mut warning = OutputWarning::new();
        resolve_set(
            &selection(&["Dell U2723QE 27\""], &[]),
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
        let observed = warning.chain_state().to_vec();
        assert!(
            !observed.is_empty(),
            "the lower-rung match must latch a notice — this assertion carries the RED if it did not"
        );
        assert_eq!(
            observed,
            vec![ChainFallback::Step {
                selector: "Dell U2723QE 27\"".to_string(),
                step: Resolution::ByDescription,
                output: "HDMI-A-1".to_string(),
            }],
            "exactly one Step, naming the selector, the step and the matched output's label"
        );

        // A second identical resolve is the per-frame case. The latch must not move, and the
        // machine must be silent on the state the first event left behind.
        resolve_set(
            &selection(&["Dell U2723QE 27\""], &[]),
            &outputs,
            &mut warning,
            WarningTarget::ResolvedSetChanged,
        );
        assert_eq!(
            warning.chain_state().to_vec(),
            observed,
            "the identical event must not double the latch"
        );
        assert!(
            !warning.note_chain(WarningTarget::ResolvedSetChanged, &observed),
            "an identical state is not re-announced"
        );
    }

    /// 🔴 **EVERY SUB-STABLE IDENTITY IS ANNOUNCED, ASCENDING BY REGISTRY NAME — AND A FULLY
    /// STABLE SET RECORDS NOTHING.** The positive control lives in the same test, so the notices
    /// are the DATA and not the shape of the fixture.
    #[test]
    fn resolve_set_records_sub_stable_qualities_ascending_and_none_for_an_all_stable_set() {
        let mut warning = OutputWarning::new();
        resolve_set(
            &selection(&["eDP-1"], &[]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert!(
            warning.chain_state().is_empty(),
            "a Stable-by-name resolve is not a degradation"
        );

        let outputs = vec![
            output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable),
            // A below-v4 bind: no name, no description, and its label must be `registry-7`.
            output(7, "", "", SelectorQuality::Index),
            // One of the two events arrived, so a match on it is a weaker claim.
            output(8, "HDMI-A-1", "", SelectorQuality::BestEffort),
        ];
        let mut warning = OutputWarning::new();
        resolve_set(
            &selection(&["eDP-1"], &[]),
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
            "one notice per sub-Stable output, in the enumeration's own ascending order"
        );
    }

    /// The label rule, shared with the report: a nameless output is spelled `registry-N` on BOTH
    /// surfaces — the same literal the report's below-v4 test pins.
    #[test]
    fn the_label_for_a_nameless_output_is_the_reports_own_registry_spelling() {
        let nameless = output(6, "", "", SelectorQuality::Index);
        assert_eq!(output_label(&nameless), "registry-6");
        let named = output(2, "eDP-1", "Chimei Innolux 0x14C3", SelectorQuality::Stable);
        assert_eq!(output_label(&named), "eDP-1");
        // …and the report row spells it the same way, because both go through `label`.
        let rows = report_rows(&ResolvedSet::default(), std::slice::from_ref(&nameless));
        assert_eq!(display_name(&rows[0]), output_label(&nameless));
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
        let set = resolve_set(
            &selection(&[], &[]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![2, 3, 4]);
        assert!(
            !set.fell_back_to_all,
            "an empty include is the DEFAULT, not a failure"
        );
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
        let set = resolve_set(
            &selection(&[], &["DP-99"]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![2, 3, 4],
            "an exclude that matches nothing subtracts nothing"
        );
        assert!(!set.fell_back_to_all);
        assert!(!warning.is_active());
    }

    #[test]
    fn set_a_named_include_is_exactly_that_one_output() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["HDMI-A-1"], &[]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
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
        let set = resolve_set(
            &selection(&["DP-99"], &[]),
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![2, 3, 4], "the fallback is every output");
        assert!(set.fell_back_to_all, "…and it is REPORTED as a fallback");
        assert_eq!(set.unmatched, vec!["DP-99".to_string()]);
        assert!(warning.is_active(), "the fallback state is now active");
        assert!(
            set.outputs.iter().all(|o| o.resolution == Resolution::All),
            "the fallback outputs were not selected by any step"
        );
        // A second resolve with the same selection is the per-frame case: same latch, no new line.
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
        assert_eq!(
            names(&set),
            vec![2],
            "only the name that resolved is selected"
        );
        assert!(!set.fell_back_to_all);
        assert_eq!(set.unmatched, vec!["DP-99".to_string()]);
        assert!(
            !warning.is_active(),
            "a partial hit is not a fallback, so nothing warns"
        );
    }

    // -- 06-03: clone-group expansion ---------------------------------------------

    /// One output, with its clone group spelled out.
    fn cloning(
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

    /// The mirrored pair this phase is about: `DP-1` and `DP-2`, one CRTC, one group. Both carry
    /// the SAME group identifier — including the root — because that is what
    /// `crate::topology::HyprctlTopology` produces and what makes the pair visible to the
    /// divergence judgement.
    fn mirrored_pair() -> Vec<OutputInfo> {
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

    /// 🔴 **OUTPUTS-5'S HEADLINE: naming ONE member of a mirror names the pair.** There is no
    /// picture in which half a mirror is tinted — the two halves share a CRTC — so a request for
    /// one half IS a request for both, and the resolved set has to say so.
    #[test]
    fn set_a_named_include_pulls_the_whole_clone_group() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-2"], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![3, 4],
            "the mirror's ROOT is pulled in even though the user named only DP-2"
        );
        assert!(!set.fell_back_to_all);
        assert!(
            !warning.is_active(),
            "asking for a group as a unit is not a failure"
        );

        // …and from the other side, so the rule is not an artefact of which half was named.
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-1"], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![3, 4], "…and naming DP-1 names both");
        assert_eq!(
            set.clone_expanded,
            vec!["DP-2".to_string()],
            "…and DP-2 is what expansion ADDED, so the record names exactly that"
        );
    }

    /// The arrival is marked [`Resolution::ByCloneGroup`], NOT `ByName`: reporting `ByName` for
    /// a monitor the user never named would be the lie `Resolution::All` was added to prevent,
    /// in a new place — `meredian outputs` would print a selected row for a file that never
    /// mentioned it.
    #[test]
    fn set_an_expanded_output_reports_by_clone_group_not_by_name() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-2"], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        let named = set
            .outputs
            .iter()
            .find(|o| o.registry_name == 4)
            .expect("DP-2");
        assert_eq!(
            named.resolution,
            Resolution::ByName,
            "the one the user named"
        );
        let pulled = set
            .outputs
            .iter()
            .find(|o| o.registry_name == 3)
            .expect("DP-1");
        assert_eq!(
            pulled.resolution,
            Resolution::ByCloneGroup,
            "the one that arrived with it must not claim a selector answered for it"
        );
        assert_ne!(pulled.resolution, Resolution::ByName);
        // And the group's expansion is recorded, by name, so a diagnostic can say it.
        assert_eq!(set.clone_expanded, vec!["DP-1".to_string()]);
    }

    /// 🔴 **AN EXCLUDE NAMING HALF A MIRROR IS UNDONE, AND THE OVERRIDE IS OBSERVABLE.** This is
    /// the one place expansion overrides an explicit user instruction, so the record is the
    /// thing that keeps it honest rather than a silent re-add.
    #[test]
    fn set_an_exclude_naming_half_a_mirror_is_undone_and_recorded() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-2"], &["DP-1"]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![3, 4],
            "subtracting DP-1 would half-tint the pair, so expansion re-adds it"
        );
        assert_eq!(
            set.clone_expanded,
            vec!["DP-1".to_string()],
            "…and DP-1 is NAMED as having arrived by expansion, so the override is not silent"
        );
    }

    /// Expansion reads `mirror_of` and nothing else. A host whose topology source was absent
    /// produces `None` everywhere, so expansion is a no-op there — never a guess about which
    /// monitors might share a connector.
    #[test]
    fn set_expansion_never_invents_a_group_when_the_source_was_absent() {
        let mut warning = OutputWarning::new();
        let mut standalone = three_live_outputs();
        // Two monitors of the SAME MODEL — the shape a heuristic would wrongly group.
        standalone.push(output(
            5,
            "DP-2",
            "Dell U2723QE 27\"",
            SelectorQuality::Stable,
        ));
        let set = resolve_set(
            &selection(&["HDMI-A-1"], &[]),
            &standalone,
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![3],
            "no `mirror_of`, so no group to pull in"
        );
        assert!(set.clone_expanded.is_empty());
        // …and the same selection on the mirrored pair, so the contrast is the DATA and not the
        // shape of the fixture. On the pair the same selector falls back — HDMI-A-1 is not one of
        // these monitors — and the fallback is REPORTED rather than silently returning nothing.
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["HDMI-A-1"], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![3, 4], "the fallback is every live output");
        assert!(set.fell_back_to_all);
        assert!(warning.is_active(), "…and it says so");
    }

    /// An all-selection already holds every live output, so expansion adds nothing and records
    /// nothing. Expansion is only ever about ADDING, never about re-marking.
    #[test]
    fn set_an_all_selection_expands_nothing() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&[], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![3, 4]);
        assert!(
            set.clone_expanded.is_empty(),
            "every member was already selected, so nothing was added"
        );
        assert!(
            set.outputs.iter().all(|o| o.resolution == Resolution::All),
            "no chain step ran, so no step is reported — expansion does not re-mark an all-set: {:?}",
            set.outputs
        );
    }

    /// Naming both halves explicitly expands nothing either: the pair was already whole. This is
    /// the shape the divergence check rejects at the DAEMON's gate, so the set-level view has to
    /// be the calm one — the set is right, it is the REQUEST that is refused.
    #[test]
    fn set_naming_both_halves_expands_nothing_but_the_request_is_still_reported_whole() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-1", "DP-2"], &[]),
            &mirrored_pair(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![3, 4], "the pair, as requested");
        assert!(set.clone_expanded.is_empty(), "nothing was added");
        // …and the REQUEST is two direct members, which is what the gate judges.
        assert_eq!(
            requested_names(&selection(&["DP-1", "DP-2"], &[]), &mirrored_pair()),
            vec!["DP-1".to_string(), "DP-2".to_string()],
        );
    }

    /// A mirror nobody asked about is not dragged along: expansion only ever touches groups the
    /// current selection already contains a member of.
    #[test]
    fn set_an_unrelated_mirror_is_not_dragged_along() {
        let mut outputs = mirrored_pair();
        // A second, independent pair the selection never mentions.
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
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-2"], &[]),
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![3, 4], "only the group that was asked for");
        assert_eq!(set.clone_expanded, vec!["DP-1".to_string()]);
    }

    /// 🔴 **`requested_names` IS THE DIRECT SET, NOT THE CLONE-COMPLETE ONE.** This is the
    /// distinction that makes the divergence judgement possible at all: the resolved set always
    /// holds every member of every group touched, so feeding IT to the validator would make
    /// every legitimate mirrored request divergent.
    #[test]
    fn requested_names_is_the_direct_set_and_the_resolved_set_is_the_complete_one() {
        let outputs = mirrored_pair();
        let one = selection(&["DP-1"], &[]);
        assert_eq!(
            requested_names(&one, &outputs),
            vec!["DP-1".to_string()],
            "ONE direct member: a request for the group, and not a divergence"
        );
        let mut warning = OutputWarning::new();
        let resolved = resolve_set(&one, &outputs, &mut warning, WarningTarget::Startup);
        assert_eq!(
            names(&resolved),
            vec![3, 4],
            "…and the resolved set is the WHOLE group"
        );

        // `exclude` is not part of a request: naming a monitor to leave alone is not a request
        // to tint it, so it can never create a divergence on its own.
        let excluded = selection(&["DP-1"], &["HDMI-A-1"]);
        assert_eq!(
            requested_names(&excluded, &outputs),
            vec!["DP-1".to_string()],
            "an exclude entry must not reach the divergence judge"
        );

        // Two spellings of one monitor are one request, exactly as in `resolve_set`. Here the
        // shared DESCRIPTION resolves to DP-1 — the adapter's first entry — and DP-2 is already
        // named, so the vector holds both members, which is exactly the pair the divergence judge
        // then refuses. `requested_names` reports; it does not second-guess.
        let aliased = selection(&["DP-2", "Dell AW3423DW"], &[]);
        assert_eq!(
            requested_names(&aliased, &outputs),
            vec!["DP-2".to_string(), "DP-1".to_string()],
        );
        // An unmatched entry is not in the direct set: it asked for nothing that exists.
        assert!(
            requested_names(&selection(&["DP-99"], &[]), &outputs).is_empty(),
            "an unknown name requests no output, so there is nothing to diverge about"
        );
        assert!(
            requested_names(&selection(&[], &[]), &outputs).is_empty(),
            "an empty include"
        );
    }

    /// Expansion is order-independent, which is the same property the rest of the module has: two
    /// runs on one topology produce the same SET. The provenance differs BY NECESSITY — whichever
    /// half was named carries `ByName` and the other carries [`Resolution::ByCloneGroup`] — and
    /// that is the honest answer, not an inconsistency: the two selections are different requests
    /// that resolve to the same picture.
    #[test]
    fn set_expansion_is_order_independent() {
        let outputs = mirrored_pair();
        let mut warning = OutputWarning::new();
        let forward = resolve_set(
            &selection(&["DP-1"], &[]),
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
        let mut warning = OutputWarning::new();
        let backward = resolve_set(
            &selection(&["DP-2"], &[]),
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&forward),
            names(&backward),
            "one group is one set, whichever half was named"
        );
        let forward_named: Vec<Resolution> = forward.outputs.iter().map(|o| o.resolution).collect();
        let backward_named: Vec<Resolution> =
            backward.outputs.iter().map(|o| o.resolution).collect();
        assert_eq!(
            forward_named,
            vec![Resolution::ByName, Resolution::ByCloneGroup],
            "DP-1 was named, DP-2 came with it"
        );
        assert_eq!(
            backward_named,
            vec![Resolution::ByCloneGroup, Resolution::ByName],
            "…and the mirror image, which is the honest report of the other file"
        );
        assert_ne!(
            forward.outputs, backward.outputs,
            "different requests, different provenance"
        );
    }

    #[test]
    fn set_exclude_subtracts_from_an_all_selection() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&[], &["HDMI-A-1"]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(names(&set), vec![2, 4], "everything but the excluded one");
        assert!(!set.fell_back_to_all);
        assert!(
            set.unmatched.is_empty(),
            "an unmatched exclude is ignored, not collected"
        );
        assert!(!warning.is_active());
        // And by DESCRIPTION, which is how a mirrored pair is named.
        let set = resolve_set(
            &selection(&[], &["Dell U2723QE 27\""]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::ResolvedSetChanged,
        );
        assert_eq!(names(&set), vec![2, 4]);
        // …and by INDEX, which is the only way an `Index`-quality output is reachable.
        let set = resolve_set(
            &selection(&[], &["3"]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::ResolvedSetChanged,
        );
        assert_eq!(names(&set), vec![2, 4], "'3' is HDMI-A-1's registry name");
    }

    /// 🔴 **AN EXCLUDE THAT EMPTIES THE SET IS THE FALLBACK, NOT A DARK SCREEN.** A user who writes
    /// `include = ["DP-1"]` and `exclude = ["DP-1"]` has cancelled themselves out, and the honest
    /// answer is every output plus a warning about it — never zero outputs and silence.
    #[test]
    fn set_an_exclude_that_removes_everything_falls_back_to_all_with_a_warning() {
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
            "the set emptied out, so this is a fallback and must say so"
        );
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
        assert_eq!(names(&forward), vec![2, 4]);
        assert_eq!(
            names(&reversed),
            vec![2, 4],
            "the same set in the same order, whatever the user wrote"
        );
        assert_eq!(
            forward.outputs, reversed.outputs,
            "byte-identical, not merely equal as sets"
        );
        // A second run of the forward case is identical too — the function is pure.
        let mut warning = OutputWarning::new();
        let again = resolve_set(
            &selection(&["eDP-1", "DP-1", "eDP-1"], &[]),
            &outputs,
            &mut warning,
            WarningTarget::Startup,
        );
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
        // …and it is reached ONLY by its exact registry name — a padded spelling is not one,
        // because the comparison is exact and the chain refuses to guess.
        let mut warning = OutputWarning::new();
        let refused = resolve_set(
            &selection(&["7 ", " 7"], &[]),
            &outputs,
            &mut warning,
            WarningTarget::ResolvedSetChanged,
        );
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
        let set = resolve_set(
            &selection(&[""], &[]),
            &three_live_outputs(),
            &mut warning,
            WarningTarget::Startup,
        );
        assert_eq!(
            names(&set),
            vec![2, 3, 4],
            "an unusable selector must not tint nothing"
        );
        assert!(set.fell_back_to_all);
        assert_eq!(set.unmatched, vec![String::new()]);
        assert!(warning.is_active(), "and it must say so");
    }

    /// The empty topology. Nothing falls back to nothing, nothing warns, and nothing panics.
    #[test]
    fn set_an_empty_output_list_is_not_a_fallback() {
        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&[], &[]),
            &[],
            &mut warning,
            WarningTarget::Startup,
        );
        assert!(set.outputs.is_empty());
        assert!(!set.fell_back_to_all, "there is nothing to fall back TO");
        assert!(!warning.is_active());

        let mut warning = OutputWarning::new();
        let set = resolve_set(
            &selection(&["DP-1"], &[]),
            &[],
            &mut warning,
            WarningTarget::Startup,
        );
        assert!(set.outputs.is_empty());
        assert!(
            !set.fell_back_to_all,
            "a host with no monitors is not a fallback"
        );
        assert_eq!(
            set.unmatched,
            vec!["DP-1".to_string()],
            "but the miss is still recorded"
        );
        assert!(
            !warning.is_active(),
            "and 06-01's machine is silent on an empty topology"
        );
    }

    /// The two wordings, asserted as different strings. A hard-coded target would print "at
    /// startup" after a hotplug, which is the lie the 4th parameter exists to prevent.
    #[test]
    fn set_the_target_changes_the_warning_wording_between_the_first_event_and_a_later_one() {
        let outputs = three_live_outputs();
        let mut first = OutputWarning::new();
        resolve_set(
            &selection(&["DP-99"], &[]),
            &outputs,
            &mut first,
            WarningTarget::Startup,
        );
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

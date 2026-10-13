//! Phase 8 / 08-03's witness: the README's niri section and `docs/niri-backend.md`
//! are pinned needle-by-needle, because a README that drifts from the code is a
//! README nobody can trust — and a contract doc that drifts from the adapter is
//! worse, because a user reads it *instead of* the code.
//!
//! # Why this file exists at all
//!
//! The niri backend has a write path with **no read-back**: the honest report is
//! BACKEND-9's literal, and the fork requirement is a hard precondition. Both are
//! one sentence away from being dropped by a later edit that "tidies" prose — and
//! nothing else in the suite would notice, because no test reads the README or the
//! doc except this one and Phase 7's `tests/readme_limitations.rs`. This witness is
//! what goes red when any of those sentences stops being true.
//!
//! # Why the needles are asserted against SLICES
//!
//! A needle found "anywhere in the README" is satisfied by any section, so the
//! niri paragraph could lose its fork requirement and this test would still pass if
//! the words lived on elsewhere. The niri needles are therefore asserted against
//! the section's own slice — from `### The niri backend` to the next level-2
//! heading — and the slice boundaries are pinned by controls, not by reading the
//! function. The `## Known limitations` assertions reuse Phase 7's own slice shape
//! so the six existing items are pinned *in place*.
//!
//! # The doc ↔ code link is a NUMBER, not a phrase
//!
//! The 100 ms budget appears in `docs/niri-backend.md` and as `READ_TIMEOUT_MS` in
//! `src/adapters/niri.rs`. A witness that pinned only the doc's spelling would pass
//! while the code moved to 200 ms — the exact drift the sentence exists to catch.
//! So the code's declaration is pinned here beside the doc's needle: changing
//! EITHER side goes red.

/// The README, as shipped.
const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"));

/// The adapter's contract doc, as shipped.
const DOC: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/niri-backend.md"));

/// The adapter itself — read here ONLY for the budget constant, so the doc and the
/// code cannot disagree about the number silently.
const ADAPTER: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/niri.rs"));

/// The niri section's heading, verbatim.
const NIRI_HEADING: &str = "### The niri backend";

/// Phase 7's limitations heading, verbatim — capital K, lowercase l. Pinned here
/// too because THIS plan edits that section, and Phase 7's own witness is a
/// different file that this plan must not have broken.
const LIMITATIONS_HEADING: &str = "## Known limitations";

/// The BACKEND-9 literal, with niri's own reason — the one string a user reads on
/// the present path, and the one string that must never become a bare success.
const NO_READ_BACK_LITERAL: &str = "applied, not verifiable (niri reports no CTM read-back)";

/// The adapter's budget declaration, verbatim from `src/adapters/niri.rs`.
const TIMEOUT_DECL: &str = "const READ_TIMEOUT_MS: u64 = 100;";

/// Phase 7's six items, as needles — the same six `tests/readme_limitations.rs`
/// pins, restated here because THIS plan appends to that section and must prove it
/// did not disturb them.
const PHASE7_NEEDLES: [&str; 6] = [
    "render:non_shader_cm",
    "non_shader_cm_interop",
    "cursor",
    "screenshot",
    "HDR",
    "16–235",
];

/// The text from `heading` to the next level-2 heading.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let start = text
        .find(heading)
        .unwrap_or_else(|| panic!("the file must carry the heading {heading:?}"));
    let body = &text[start + heading.len()..];
    let end = body.find("\n## ").unwrap_or(body.len());
    &body[..end]
}

/// Every needle absent from `slice`, as a `Vec` so a failure names all of them.
fn missing<'a>(slice: &str, needles: &[&'a str]) -> Vec<&'a str> {
    needles
        .iter()
        .filter(|needle| !slice.contains(**needle))
        .copied()
        .collect()
}

#[test]
fn the_readme_names_niri_as_supported_and_the_fork_requirement() {
    let slice = section(README, NIRI_HEADING);
    let needles = [
        "$NIRI_SOCKET",
        "requires a fork of",
        "upstream niri",
        "ColorMatrix",
    ];
    let absent = missing(slice, &needles);
    assert!(
        absent.is_empty(),
        "the README's niri section must name the socket, the fork requirement, upstream \
         niri's refusal and the ColorMatrix action; missing {absent:?}"
    );

    // Control: the slice really does stop at the next level-2 heading — a needle
    // planted after it must NOT be found.
    let planted = format!("{NIRI_HEADING}\n\nnothing here\n\n## Other\n\n{needles:?}\n");
    assert!(
        missing(section(&planted, NIRI_HEADING), &needles).len() == needles.len(),
        "the slice must end at the next `## ` heading: text below it cannot satisfy a needle"
    );
}

#[test]
fn the_readme_carries_the_no_read_back_sentence() {
    let slice = section(README, NIRI_HEADING);
    let absent = missing(
        slice,
        &[
            NO_READ_BACK_LITERAL,
            "no CTM read-back",
            "never a bare success",
        ],
    );
    assert!(
        absent.is_empty(),
        "the README must say, in the same breath, that there is no CTM read-back and that the \
         BACKEND-9 literal is what a user sees — never a bare success; missing {absent:?}"
    );
}

#[test]
fn the_readme_points_at_the_contract_doc() {
    let slice = section(README, NIRI_HEADING);
    assert!(
        slice.contains("docs/niri-backend.md"),
        "the README is an index and the doc is the contract: the niri section must link \
         `docs/niri-backend.md`"
    );
}

#[test]
fn the_readme_states_the_budget_and_that_it_is_not_a_guarantee() {
    let slice = section(README, NIRI_HEADING);
    let absent = missing(
        slice,
        &["100 ms", "application budget, not a niri guarantee"],
    );
    assert!(
        absent.is_empty(),
        "the README must carry the 100 ms budget AND the claim that it is meredian's own \
         application budget rather than a niri guarantee; missing {absent:?}"
    );
}

#[test]
fn the_known_limitations_section_keeps_phase_sevens_six_items_and_adds_niris() {
    let slice = section(README, LIMITATIONS_HEADING);

    // Phase 7's six items, verbatim — never a total count, so a future addition
    // cannot fail this test.
    let absent = missing(slice, &PHASE7_NEEDLES);
    assert!(
        absent.is_empty(),
        "Phase 7's six limitation items must still be present verbatim in the section; \
         missing {absent:?}"
    );

    // …and this plan's own item, so the niri limitation cannot be quietly dropped.
    let niri = missing(
        slice,
        &["niri backend needs the CTM fork", "cannot be confirmed"],
    );
    assert!(
        niri.is_empty(),
        "the section must carry the niri item (fork requirement + unconfirmable writes); \
         missing {niri:?}"
    );

    // Controls: both slice boundaries, and both search outcomes.
    let inside =
        format!("{LIMITATIONS_HEADING}\n\n- planted: render:non_shader_cm is 3\n\n## Status\n");
    assert!(
        missing(
            section(&inside, LIMITATIONS_HEADING),
            &["render:non_shader_cm"]
        )
        .is_empty(),
        "positive control: a needle planted inside the section must be found"
    );
    let absent = format!("{LIMITATIONS_HEADING}\n\n- nothing named here\n\n## Status\n");
    assert!(
        missing(
            section(&absent, LIMITATIONS_HEADING),
            &["render:non_shader_cm"]
        )
        .len()
            == 1,
        "negative control: the search must report a needle that is not there"
    );
    let after =
        format!("{LIMITATIONS_HEADING}\n\n- nothing\n\n## Other\n\n- render:non_shader_cm is 3\n");
    assert!(
        missing(
            section(&after, LIMITATIONS_HEADING),
            &["render:non_shader_cm"]
        )
        .len()
            == 1,
        "the slice must end at the next `## ` heading"
    );
}

#[test]
fn the_doc_carries_the_wire_shapes_as_json() {
    let absent = missing(
        DOC,
        &[
            r#"{"Version":null}"#,
            r#"{"Outputs":null}"#,
            r#"{"Outputs":None}"#,
            "NOT JSON",
            r#""action":{"ColorMatrix":{"matrix":{"Set":{"matrix":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}}}}}}"#,
            r#""action":{"ColorMatrix":{"matrix":{"Reset":null}}}}}"#,
            r#"{"Ok":{"OutputConfigChanged":"Applied"}}"#,
            r#"{"Err":"error parsing request"}"#,
        ],
    );
    assert!(
        absent.is_empty(),
        "the doc must carry the exact JSON wire shapes (Version, Outputs, Set, Reset), their \
         replies, and the measured sentence that `None` is not JSON; missing {absent:?}"
    );

    // The Rust-ism must be named AS a non-JSON spelling, so nobody "fixes" the code
    // back to it. Both halves of that claim, in one assertion.
    assert!(
        DOC.contains("`None` is not a JSON literal") && DOC.contains(r#"{"Outputs":None}"#),
        "the doc must say plainly that `None` is not a JSON literal — the measured \
         `{{\"Outputs\":None}}` line alone does not state the lesson"
    );
}

#[test]
fn the_doc_carries_the_budget_and_the_code_agrees() {
    let absent = missing(DOC, &["100 ms", "application budget, not a niri guarantee"]);
    assert!(
        absent.is_empty(),
        "the doc must carry the 100 ms budget as meredian's application budget, not a niri \
         guarantee; missing {absent:?}"
    );

    // The doc ↔ code link: the code's declaration is pinned beside the doc's needle,
    // so changing either number goes red here. Without this half, the doc could say
    // 100 ms while the adapter waited 200.
    assert!(
        ADAPTER.contains(TIMEOUT_DECL),
        "the adapter must still declare {TIMEOUT_DECL:?} — if this fails, the code's budget \
         moved and the doc's `100 ms` needle above must be re-measured, not merely re-spelled"
    );
}

#[test]
fn the_doc_carries_the_standardization_answer() {
    let absent = missing(
        DOC,
        &["hyprland_ctm_control_manager_v1", "not standardization"],
    );
    assert!(
        absent.is_empty(),
        "the doc must answer the standardization question with the published extension's name \
         and the reuse-versus-standardization distinction; missing {absent:?}"
    );
    assert!(
        DOC.contains("**reuse**"),
        "the distinction must be stated as REUSE — adopting another compositor's extension is \
         not standardization, and the doc must say so in those terms"
    );
}

#[test]
fn the_doc_carries_the_backend_nine_literal_and_the_every_output_rule() {
    let absent = missing(
        DOC,
        &[
            NO_READ_BACK_LITERAL,
            "every live output",
            "name-sorted",
            "no read-back",
        ],
    );
    assert!(
        absent.is_empty(),
        "the doc must carry the BACKEND-9 literal verbatim, the BACKEND-6 every-output rule and \
         the name-sorted ordering; missing {absent:?}"
    );

    // The literal is the README's too — one spelling, two surfaces, so a reader who
    // follows the link sees the same sentence rather than a paraphrase.
    assert!(
        section(README, NIRI_HEADING).contains(NO_READ_BACK_LITERAL),
        "the README's niri section and the doc must carry the SAME BACKEND-9 literal, verbatim"
    );
}

#[test]
fn the_doc_carries_the_dated_verified_on_this_host_evidence() {
    // If the heading is dropped the slice helper PANICS with the heading named, so
    // "the section was deleted" is a failure here rather than a silent pass.
    let slice = section(DOC, "## Verified on this host");
    let absent = missing(
        slice,
        &[
            "unstable 2026-10-08 (commit cf4c504cfb858d71f96154dd63ee66006fb33c2e)",
            "2026-10-12",
            r#"applied: "warm""#,
            "identity reset sent to every niri output",
            "does **not** restore the panels",
        ],
    );
    assert!(
        absent.is_empty(),
        "the doc's live-evidence section must name the measured niri build, the date, the warm \
         applied frame, the every-output reset and the measured correction that the daemon's own \
         shutdown does not restore; missing {absent:?}"
    );
}

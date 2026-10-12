//! RESILIENCE-9's witness: the 10 Hz D-Bus throttle policy is stated in TWO places — on the
//! `CtmBackend` contract (the next adapter's) and in the README (the user's) — and this test is
//! what goes red when either stops saying it, or when the two start saying different numbers.
//!
//! # 🔴 Why the policy is DOCUMENTATION and not code
//!
//! No D-Bus backend ships in v0.1 (Q-3/Q-6/G-8: Hyprland is the only write path), so there is
//! nothing to enforce the rate on and a throttle count in production code would be dead code
//! dressed as a guarantee. The number is a DESIGN DECISION that dies if it is not written on the
//! contract the next adapter reads — hence a doc paragraph, a README paragraph, and this witness
//! pinning the two together. `tests/` cannot assert a rate that nothing implements; it CAN assert
//! that the rate is stated, stated ON THE CONTRACT, and stated identically twice.
//!
//! # 🔴 Why the needles are asserted against the TRAIT's declaration, not the whole file
//!
//! A needle found "anywhere in `src/backend.rs`" is satisfied by any corner doc, so the policy
//! could migrate onto the `s24.8` codec (where no adapter author looks) and the must-have "stated
//! on the backend contract itself" would stop being true while every assertion stayed green. The
//! needles are therefore asserted against the `CtmBackend` declaration's own slice.
//!
//! ⚠️ **MEASURED, and the reason the slice starts ABOVE the declaration rather than at it.**
//! A Rust doc comment cannot float inside a trait body: one that ends the item list fails to
//! compile (`error: expected item after doc comment` — measured), and one that precedes an item
//! becomes THAT ITEM's doc, so a trait-WIDE section there would silently become a method note.
//! The only place a trait-level `#` section can live is the trait's own doc block, so the slice
//! is that block plus the body — from the last non-`///` line above `pub trait CtmBackend` to the
//! first `}` in column 0. Both boundaries are pinned by controls below, not by reading the
//! helper.

/// `src/backend.rs`, as shipped — the contract the next adapter inherits.
const BACKEND: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/backend.rs"));

/// `README.md`, as shipped — the user-facing half of the same policy.
const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"));

/// The three numbers the policy is made of, each with the criterion it stands for, so a
/// failure names which half of the policy was lost rather than saying "needle missing".
const NEEDLES: [(&str, &str); 3] = [
    (
        "10 Hz",
        "the throttle ceiling — a D-Bus-backed adapter writes at most ten times a second",
    ),
    (
        "120",
        "the flagged bottleneck: six outputs at the 20 Hz fade rate is 120 calls per second",
    ),
    (
        "two or more outputs",
        "the threshold the ceiling is tied to — below two outputs the policy does not bite",
    ),
];

/// The section heading on the contract, verbatim.
const POLICY_HEADING: &str =
    "# Throttle policy for future D-Bus-backed capabilities (RESILIENCE-9)";

/// The README paragraph's lead-in, verbatim — the user-facing name for the same policy.
const README_LEAD: &str = "**Throttle discipline for future backends.**";

/// The `CtmBackend` declaration: its doc block (where a trait-level section must live) plus
/// its body up to the first `}` in column 0.
///
/// See this module's doc for the measurement that forces the doc block into the slice.
fn ctm_backend_declaration(src: &str) -> &str {
    let decl = src.find("pub trait CtmBackend").expect(
        "src/backend.rs must declare `pub trait CtmBackend` — the contract this witness pins",
    );

    // Backwards over the maximal run of `///` lines directly above the declaration. The search
    // excludes the newline that TERMINATES the line under inspection (`head[..doc_start - 1]`),
    // which is what makes `head[line_start..doc_start]` that line rather than an empty slice.
    let head = src[..decl].strip_suffix('\n').unwrap_or(&src[..decl]);
    let mut doc_start = head.len();
    while doc_start > 0 {
        let line_start = head[..doc_start - 1]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        if head[line_start..doc_start].trim_start().starts_with("///") {
            doc_start = line_start;
        } else {
            break;
        }
    }

    // Forwards to the end of the declaration block. Every method body in this trait is
    // indented, so the first column-0 `}` after the declaration IS the trait's end.
    let rest = &src[decl..];
    let end = rest.find("\n}").map(|i| i + 2).unwrap_or(rest.len());
    &src[doc_start..decl + end]
}

/// The needles absent from a slice, with their criteria.
fn missing_needles(slice: &str) -> Vec<(&'static str, &'static str)> {
    NEEDLES
        .iter()
        .filter(|(needle, _)| !slice.contains(needle))
        .copied()
        .collect()
}

/// Whether one named needle is absent from a slice.
fn is_missing(slice: &str, needle: &str) -> bool {
    missing_needles(slice)
        .iter()
        .any(|(found, _)| *found == needle)
}

/// Every byte offset at which `needle` occurs in `text`.
fn offsets(text: &str, needle: &str) -> Vec<usize> {
    text.match_indices(needle).map(|(i, _)| i).collect()
}

/// Whether `needle` occurs within `radius` bytes of ANY offset in `anchors`.
///
/// The radius is measured on the RAW slice, so the proximity claim is about the text as
/// written and not about a re-flowed or re-punctuated rendering of it.
fn near_any(text: &str, anchors: &[usize], needle: &str, radius: usize) -> bool {
    anchors.iter().any(|&a| {
        let from = a.saturating_sub(radius);
        let to = (a + needle.len() + radius).min(text.len());
        text[from..to].contains(needle)
    })
}

#[test]
fn the_policy_is_on_the_ctm_backend_contract_itself() {
    let slice = ctm_backend_declaration(BACKEND);
    let missing = missing_needles(slice);
    assert!(
        missing.is_empty(),
        "RESILIENCE-9: the 10 Hz throttle policy must be stated INSIDE the `CtmBackend` \
         declaration, because that is the contract the next adapter reads; missing {missing:?}. \
         A needle that lives elsewhere in src/backend.rs is a corner doc and does not count."
    );

    // The policy must name the requirement it discharges, or a reader cannot trace it.
    assert!(
        slice.contains("RESILIENCE-9"),
        "the contract's policy section must name RESILIENCE-9 so the number is traceable to \
         the requirement that fixed it"
    );

    // …and the section must carry a HEADING, not just bare numbers: rustdoc lists a trait's
    // named sections in the page's own navigation, and an anonymous paragraph of numbers is
    // exactly the "corner doc" this witness exists to prevent.
    assert!(
        slice.contains(POLICY_HEADING),
        "the contract's policy must be a NAMED section (`{POLICY_HEADING}`), so it appears in \
         the `CtmBackend` page's section list and the next adapter cannot miss it"
    );

    // Controls — the slice's two boundaries and the search's two outcomes. Without these a
    // `ctm_backend_declaration` that returned the whole file (or a `missing_needles` that
    // always returned empty) could pass the assertion above.
    let planted = "/// A trait.\npub trait CtmBackend {\n    fn a(&self);\n    /// 10 Hz, 120 calls, \
                   two or more outputs\n}\n";
    assert!(
        !is_missing(ctm_backend_declaration(planted), "10 Hz"),
        "positive control: a needle planted inside the trait declaration must be found"
    );

    let bare = "/// A trait.\npub trait CtmBackend {\n    fn a(&self);\n}\n";
    assert!(
        is_missing(ctm_backend_declaration(bare), "10 Hz"),
        "negative control: the search must report a needle that is not there"
    );

    // START boundary: a doc block above the trait belongs to the trait, so text in the trait's
    // OWN doc counts — and text in a LATER, unrelated doc does not.
    let above =
        "/// 10 Hz, 120, two or more outputs\npub trait CtmBackend {\n    fn a(&self);\n}\n";
    assert!(
        !is_missing(ctm_backend_declaration(above), "10 Hz"),
        "the slice must START at the trait's doc block: a trait-level policy section lives \
         there and nowhere else (see this module's doc for the measurement)"
    );

    let below = "/// A trait.\npub trait CtmBackend {\n    fn a(&self);\n}\n\n/// 10 Hz, 120, \
                 two or more outputs\npub struct Other;\n";
    assert!(
        is_missing(ctm_backend_declaration(below), "10 Hz"),
        "the slice must END at the trait's closing brace: a needle in a later declaration's \
         doc is a corner and cannot satisfy the contract"
    );
}

#[test]
fn the_readme_carries_the_same_policy_in_user_facing_prose() {
    let missing = missing_needles(README);
    assert!(
        missing.is_empty(),
        "RESILIENCE-9: the README must carry the same three numbers as the contract, or the \
         user-facing half can drift from the one the next adapter inherits; missing {missing:?}"
    );

    // The README must say WHERE the authoritative copy lives, so a user who reads one and an
    // adapter author who reads the other are pointed at the same text.
    assert!(
        README.contains("CtmBackend") && README.contains("src/backend.rs"),
        "the README's throttle paragraph must name the contract that carries the authoritative \
         policy (`CtmBackend` in `src/backend.rs`)"
    );

    // …and the paragraph must be NAMED, for the same reason the contract's section is.
    assert!(
        README.contains(README_LEAD),
        "the README's throttle paragraph must carry its lead-in ({README_LEAD:?}) so it reads as \
         one deliberate statement of the policy rather than stray numbers"
    );

    // Placement: the paragraph belongs in `## How It Works`, the user-facing explanation, and
    // must not have landed inside `## Known limitations` (07-05's section, which describes what
    // meredian CANNOT do rather than how a future backend behaves).
    let how_it_works = README
        .find("\n## How It Works")
        .expect("the How It Works heading exists");
    let limitations = README
        .find("\n## Known limitations")
        .expect("the Known limitations heading exists");
    let throttle = README.find("Throttle").expect("asserted above");
    assert!(
        how_it_works < throttle && throttle < limitations,
        "the throttle paragraph belongs AFTER `## How It Works` opens and BEFORE \
         `## Known limitations`; got how_it_works@{how_it_works}, throttle@{throttle}, \
         limitations@{limitations}"
    );
}

#[test]
fn the_two_texts_cannot_state_a_different_throttle_rate() {
    for (name, text) in [("src/backend.rs", BACKEND), ("README.md", README)] {
        // A contradictory ceiling, stated outright. `5 Hz` is not a rate this policy could ever
        // have meant, so its presence anywhere is a defect rather than a different number.
        assert!(
            !text.contains("5 Hz"),
            "{name}: no throttle rate other than 10 Hz may appear — `5 Hz` is a contradictory \
             ceiling and must not be stated"
        );

        // Every claim about throttling must be tied to 10 Hz. Measured on the raw text, so a
        // re-flowed rendering cannot satisfy it and a sentence that throttles to something else
        // cannot hide behind a `10 Hz` elsewhere in the file.
        let throttle_claims = offsets(text, "throttle")
            .into_iter()
            .chain(offsets(text, "Throttle"))
            .collect::<Vec<_>>();
        assert!(
            !throttle_claims.is_empty(),
            "{name}: the policy must be stated with the word `throttle`, or the proximity check \
             below has nothing to measure"
        );
        for claim in &throttle_claims {
            assert!(
                near_any(text, &[*claim], "10 Hz", 400),
                "{name}: the throttle claim at byte {claim} has no `10 Hz` within 400 characters, \
                 so the text throttles to something it never names"
            );
        }

        // `20 Hz` appears in BOTH texts as the FADE rate — the reason the 120 calls/s figure
        // exists — and must never be readable as the throttle itself. Each occurrence has to
        // sit close to the word that makes it a fade.
        for fade_rate in offsets(text, "20 Hz") {
            assert!(
                near_any(text, &[fade_rate], "fade", 60),
                "{name}: `20 Hz` at byte {fade_rate} is only ever the FADE rate, so it must name \
                 the fade it belongs to; a bare `20 Hz` reads as a second throttle rate"
            );
        }
    }
}

#[test]
fn the_policy_names_the_mechanism_a_throttled_adapter_would_use() {
    let slice = ctm_backend_declaration(BACKEND);
    for needle in [
        "FadeDriving::CompositorAnimatesTheTarget",
        "Reconciler::assume_applied",
    ] {
        assert!(
            slice.contains(needle),
            "the contract's policy must point at `{needle}`: write the target once and let the \
             compositor animate is HOW a D-Bus-backed adapter stays under 10 Hz, and a future \
             adapter that is told only the number would re-derive it badly"
        );
    }
}

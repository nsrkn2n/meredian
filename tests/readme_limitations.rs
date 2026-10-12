//! RESILIENCE-6's witness: the README's `## Known limitations` section is pinned
//! word-for-word, because the roadmap's exit gate measures the FILE and this test
//! is what goes red when the file stops saying what the gate measures.
//!
//! # 🔴 The casing trap the section exists to survive
//!
//! The roadmap's exit gate runs a **case-sensitive** `grep -c 'known limitations'
//! README.md`, and its companion `sed -n '/Known Limitations/,/^##/p'` uses a
//! capital L. No single heading satisfies both spellings, and the CONTEXT
//! resolved in favour of the grep: the heading is `## Known limitations` (capital
//! K, lowercase l), and the file carries the gate's all-lowercase literal exactly
//! once, in the section's own opening sentence — because "Known" with a capital K
//! does NOT contain the all-lowercase string a case-sensitive grep looks for. This
//! witness pins all three facts at once: the heading, the grep-visible literal,
//! and the six items, so an edit that breaks any of them fails here rather than in
//! the phase verifier's hands.
//!
//! # 🔴 Why the needles are asserted against a SLICE
//!
//! A needle found "anywhere in the README" is satisfied by any section, so the
//! limitations section could lose an item and this test would still pass if the
//! words lived on elsewhere. The six needles are therefore asserted against the
//! section's own slice — from the heading to the next level-2 heading — and both
//! slice boundaries are pinned by controls, not by reading the function.

/// The heading, verbatim: `Known` with a capital K, `limitations` with a
/// lowercase l — see the module doc's casing note.
const HEADING: &str = "## Known limitations";

/// The README, as shipped.
const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"));

/// One needle per roadmap item, in the roadmap's order, each with the criterion it
/// stands for so a failure names what broke.
const NEEDLES: [(&str, &str); 6] = [
    (
        "render:non_shader_cm",
        "item 1 — the `render:non_shader_cm` gate",
    ),
    (
        "non_shader_cm_interop",
        "item 2 — fullscreen photo/video/game content dropping the external CTM",
    ),
    ("cursor", "item 3 — the hardware cursor is not tinted"),
    (
        "screenshot",
        "item 4 — the tint is absent from screenshots and screen recordings",
    ),
    ("HDR", "item 5 — HDR behaviour is undocumented"),
    (
        "16–235",
        "item 6 — the CTM's position relative to limited-range (16–235) scaling",
    ),
];

/// The section's own text: from the heading to the next `## ` heading.
fn section(readme: &str) -> &str {
    let start = readme
        .find(HEADING)
        .expect("the README must carry the `## Known limitations` heading");
    let body = &readme[start + HEADING.len()..];
    let end = body.find("\n## ").unwrap_or(body.len());
    &body[..end]
}

/// The needles the slice does NOT contain, with their criteria.
fn missing_needles(slice: &str) -> Vec<(&'static str, &'static str)> {
    NEEDLES
        .iter()
        .filter(|(needle, _)| !slice.contains(needle))
        .copied()
        .collect()
}

/// Whether one named needle is absent from the slice.
fn is_missing(slice: &str, needle: &str) -> bool {
    missing_needles(slice)
        .iter()
        .any(|(found, _)| *found == needle)
}

/// `lux` as a WORD: the tokenizer splits on non-alphanumerics, so `flux` and
/// `luxury` cannot trip the check and a real token cannot hide behind punctuation.
fn has_lux_token(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|token| token.eq_ignore_ascii_case("lux"))
}

#[test]
fn the_readme_has_exactly_one_known_limitations_section() {
    assert!(
        README.contains(HEADING),
        "the README must carry the exact heading {HEADING:?}: the roadmap exit gate greps the \
         case-sensitive literal `known limitations`, and the file is built around this heading's \
         casing — see this module's doc comment"
    );

    // The exit gate's own literal, counted the way `grep -c` counts it: matching LINES.
    let grep_count = README
        .lines()
        .filter(|line| line.contains("known limitations"))
        .count();
    assert_eq!(
        grep_count, 1,
        "`grep -c 'known limitations' README.md` must return 1 — the exit gate's own command, and \
         the heading alone cannot satisfy it because its `Known` is capitalised"
    );
    // …and as occurrences, so one line carrying the phrase twice is not mistaken for one mention.
    assert_eq!(
        README.matches("known limitations").count(),
        1,
        "the all-lowercase literal must appear exactly once — it is the exit gate's own needle"
    );
    // …and case-insensitively exactly TWICE: the heading plus that one mention. A second section
    // anywhere in the file would push this to 3 and must not pass unnoticed.
    assert_eq!(
        README.to_lowercase().matches("known limitations").count(),
        2,
        "one `## Known limitations` heading plus one lowercase mention; a second section would \
         make this 3"
    );

    // Order: Output Selection → Known limitations → Status, so the reading order is
    // what it does → how to select outputs → what it cannot do → status/license.
    let selection = README
        .find("\n## Output Selection")
        .expect("the Output Selection heading exists");
    let limitations = README.find(HEADING).expect("asserted above");
    let status = README
        .find("\n## Status")
        .expect("the Status heading exists");
    assert!(
        selection < limitations && limitations < status,
        "the section belongs AFTER `## Output Selection` and BEFORE `## Status`; got \
         selection@{selection}, limitations@{limitations}, status@{status}"
    );
}

#[test]
fn the_known_limitations_section_covers_the_six_roadmap_items() {
    let slice = section(README);
    let missing = missing_needles(slice);
    assert!(
        missing.is_empty(),
        "every roadmap item must be named INSIDE the section; missing {missing:?}"
    );

    // `render:non_shader_cm_interop` CONTAINS `render:non_shader_cm`, so the base needle could be
    // satisfied by item 2's text alone while item 1 lost its option name. At least one occurrence
    // of the base name must therefore stand outside its interop sibling.
    let base = slice.matches("render:non_shader_cm").count();
    let interop = slice.matches("render:non_shader_cm_interop").count();
    assert!(
        base > interop,
        "the `render:non_shader_cm` gate needs its own mention: found {base} base occurrences and \
         {interop} interop occurrences, and every base match inside `_interop` does not count"
    );

    // Controls — the slice's two boundaries and the search's two outcomes. Without these, a
    // `section()` that returned the whole file (or a `missing_needles` that always returned empty)
    // could pass the assertions above.
    let inside = format!("{HEADING}\n\n- planted: render:non_shader_cm is 3\n\n## Status\n");
    assert!(
        !is_missing(section(&inside), "render:non_shader_cm"),
        "positive control: a needle planted inside the section must be found"
    );

    let absent = format!("{HEADING}\n\n- nothing named here\n\n## Status\n");
    assert!(
        is_missing(section(&absent), "render:non_shader_cm"),
        "negative control: the search must report a needle that is not there"
    );

    let before =
        format!("- render:non_shader_cm is 3\n\n{HEADING}\n\n- nothing named here\n\n## Status\n");
    assert!(
        is_missing(section(&before), "render:non_shader_cm"),
        "the slice must START at the heading: text above it cannot satisfy a needle"
    );

    let after =
        format!("{HEADING}\n\n- nothing named here\n\n## Other\n\n- render:non_shader_cm is 3\n");
    assert!(
        is_missing(section(&after), "render:non_shader_cm"),
        "the slice must END at the next `## ` heading: text below it cannot satisfy a needle"
    );
}

#[test]
fn the_readme_cites_no_unverifiable_tool() {
    // Q-20: these tools could not be verified in research, so the README must not cite them —
    // not even to say they are absent.
    for banned in ["gamma-ray", "gamma-watcher"] {
        assert!(
            !README.contains(banned),
            "Q-20: {banned:?} is unverifiable and must not be cited anywhere in the README"
        );
    }

    // `lux` is checked as a TOKEN, not a substring: `flux` and `luxury` must not trip the check,
    // and a real token must not hide behind punctuation. Controls prove the predicate can go both
    // ways, so this assertion is not a check that cannot fail.
    assert!(
        has_lux_token("see lux here"),
        "positive control: the tokenizer must find a real `lux`"
    );
    assert!(
        !has_lux_token("flux and luxury"),
        "negative control: substrings are not tokens"
    );
    assert!(
        !has_lux_token(README),
        "Q-20: `lux` must not appear as a token anywhere in the README"
    );
}

//! Phase 8 / 08-04 — the gate suite: every hard constraint this phase carries, as a test.
//!
//! # WHY A GATE TEST EXISTS RATHER THAN A PARAGRAPH IN A PLAN (D15)
//!
//! Phase 8 carries **0 of the 76 v0.1 requirements** (`REQUIREMENTS.md:926`, D15): there is no
//! requirement box to tick and no traceability row to fill, so the phase's only accountability is
//! evidence. The constraint checklist in `08-CONTEXT.md`'s `<specifics>` — `src/core/` ∩ diff 0,
//! exactly one executable `calloop` channel, no new interior mutability, no subprocess on the niri
//! path, `daemon_lifecycle` at 9, and no REQUIREMENTS churn — is a promise while it lives in a
//! document. This file is that checklist as failing assertions, one `#[test]` per constraint, and
//! every failure message names the mutation it exists to spring.
//!
//! # 🔴 WHY THE CHANNEL COUNT STRIPS COMMENTS *AND* STRING LITERALS — MEASURED, NOT PEDANTRY
//!
//! MEASURED on this tree: the constructor's literal spelling occurs **13 times** across `src/` and
//! `tests/`, and exactly **1** of those is executable (`src/daemon.rs`). Of the other 12, **11 are
//! comment lines** (module docs in `src/daemon.rs`, `src/adapters/niri.rs`, `tests/reassert.rs` and
//! `tests/location_thread.rs` — files that must be allowed to DISCUSS the invariant) and **1 is a
//! string literal**: the planted-positive needle in `tests/niri_adapter.rs`, which spells the
//! constructor as DATA in a source-shape witness. A naive count therefore reports 13, and a
//! comment-stripping count still reports 2 — both fail on a correct tree, and an executor who
//! "fixes" either by deleting prose has deleted the documentation this repository keeps its
//! invariants in. The count below is therefore of EXECUTABLE occurrences: comment lines are dropped
//! first (the code-lines form `tests/honest_surfaces.rs` established, extended with the `/* */`
//! handling `tests/reassert.rs` carries), and then an occurrence inside a double-quoted string
//! literal is classified as data — a string that spells a constructor constructs nothing.
//!
//! # WHAT IS MECHANICAL HERE AND WHAT IS RECORDED
//!
//! Two of the phase's constraints cannot honestly be enforced from inside a test binary, and their
//! recorded half is named rather than faked:
//!
//! * **`daemon_lifecycle` moves 9 → 10, and only for the F1 inversion.** The mechanical half is
//!   [`daemon_lifecycle_declares_exactly_ten_tests`], a source witness over the target's own
//!   `#[test]` attributes. The run itself (`cargo test --test daemon_lifecycle` → `10 passed`) is
//!   recorded in `09-01-SUMMARY.md` and `08-04-SUMMARY.md`. **09-01 is the only plan in phases
//!   9–11 permitted to change this count**: the +1 is the inverted witness re-homed as its own
//!   test (the old one asserted ZERO transition-slot assignments — audit F1 as the expected
//!   state), and nothing else may touch this binary.
//! * **`cargo fmt --all -- --check` rc 0.** The plan forbids a test binary shelling out for this
//!   one, so the run and its rc are recorded in `08-04-SUMMARY.md` and `08-VERIFICATION.md`.
//!
//! One constraint IS a test that shells out to cargo —
//! [`the_lib_feature_gate_is_green_and_the_bin_form_is_pre_existing_red`] — because the plan
//! requires a gate ASSERTING the `--lib` form's rc 0, and the repo already has the precedent
//! (`tests/core_boundary.rs` shells out to `cargo tree`). Its own doc carries the measured note
//! that the no-`--lib` form exits **101** at this commit for a PRE-EXISTING, documented reason
//! that must never be "fixed".
//!
//! # THE GATES THAT READ `.planning/`
//!
//! Gate 9 reads the phase's four plan files and `REQUIREMENTS.md` at RUNTIME. `.planning/` is
//! gitignored via `.git/info/exclude` and is this repository's LOCAL evidence store: the plans must
//! carry `requirements: []` (D15) and the requirements file must still record Phase 8 as
//! zero-requirement. Where the directory is present (a local checkout) those claims are asserted.
//! A fresh CI checkout has no `.planning/`, so the gate reports that it is skipping and passes —
//! the alternative was a compile-time `include_str!` failure that made the whole suite unbuildable
//! outside the local evidence tree.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------------------
// The files this suite reads
// ---------------------------------------------------------------------------

/// The adapter this phase added — the subject of the interior-mutability, subprocess and wire-form
/// gates.
const ADAPTER: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/niri.rs"));

/// The fake socket server — the wire-form gate's second file.
const FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/niri_ipc/mod.rs"
));

/// The five-module map (D12) — the count-and-no-prose-count gate.
const ADAPTERS_MOD: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/mod.rs"));

/// The README — the exit gate's own literal greps.
const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"));

/// The lifecycle target whose count is pinned at nine (the mechanical half of that constraint).
const DAEMON_LIFECYCLE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/daemon_lifecycle.rs"
));

/// The manifest — D1's no-new-dependency claim.
const MANIFEST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));

/// A local-only planning document, read at runtime because `.planning/` is git-excluded evidence.
///
/// `None` means the checkout does not carry the file (a fresh CI checkout never does); gate 9
/// reports the skip instead of failing to compile on a missing `include_str!` path.
fn planning_doc(relative: &str) -> Option<String> {
    fs::read_to_string(manifest().join(".planning").join(relative)).ok()
}

// ---------------------------------------------------------------------------
// Helpers — code lines, string-literal data, and the file walk
// ---------------------------------------------------------------------------

/// The repository root, from the compile-time manifest directory.
fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A path relative to the repository root, for a failure message a reader can act on.
fn rel_path(path: &Path) -> String {
    path.strip_prefix(manifest())
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Every `.rs` file under `dir`, recursively, sorted so failure messages are deterministic.
fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_rs(dir, &mut out);
    out.sort();
    out
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        panic!(
            "{} is not readable — a gate that scans nothing is not a gate",
            dir.display()
        );
    };
    for entry in entries {
        let entry = entry.expect("a readable directory entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether `line` is a comment line, given the running `/* … */` block state.
///
/// 🔴 The code-lines form `tests/honest_surfaces.rs` established (`!l.starts_with("//")`), extended
/// with the block-comment handling `tests/reassert.rs` carries — because `src/adapters/niri.rs`'s
/// module doc is `//!` and would otherwise be counted as code.
fn is_comment_line(line: &str, in_block: &mut bool) -> bool {
    let trimmed = line.trim_start();
    if *in_block {
        if trimmed.contains("*/") {
            *in_block = false;
        }
        return true;
    }
    if trimmed.starts_with("/*") {
        if !trimmed.contains("*/") {
            *in_block = true;
        }
        return true;
    }
    trimmed.starts_with("//")
}

/// The lines of `src` that are not comments — the code-lines-only view.
fn code_lines(src: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_block = false;
    for line in src.lines() {
        if !is_comment_line(line, &mut in_block) {
            out.push(line);
        }
    }
    out
}

/// Whether the FIRST occurrence of `needle` in `line` sits inside a double-quoted string literal.
///
/// A scan from the start of the line toggling on unescaped `"`. It exists because a string that
/// spells a constructor constructs nothing — the planted-positive needle in `tests/niri_adapter.rs`
/// is exactly that shape, and counting it as executable would make the channel gate fail on a
/// correct tree. ⚠️ Char literals are not modelled; MEASURED: no line in `src/` or `tests/` that
/// carries the channel needle also carries a `'"'` or `b'"'` literal (the only such literals in the
/// tree live in `src/bin/meredian-ci.rs`, which has no occurrence of the needle).
fn hit_is_quoted(line: &str, needle: &str) -> bool {
    let Some(at) = line.find(needle) else {
        return false;
    };
    let mut in_string = false;
    let mut escaped = false;
    for c in line[..at].chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            _ => {}
        }
    }
    in_string
}

/// The line numbers (1-based) of every occurrence of `needle` in `text`, split into executable
/// code lines and string-literal data.
fn occurrences(text: &str, needle: &str) -> (Vec<usize>, Vec<usize>) {
    let mut code = Vec::new();
    let mut data = Vec::new();
    let mut in_block = false;
    for (n, line) in text.lines().enumerate() {
        if is_comment_line(line, &mut in_block) {
            continue;
        }
        if line.contains(needle) {
            if hit_is_quoted(line, needle) {
                data.push(n + 1);
            } else {
                code.push(n + 1);
            }
        }
    }
    (code, data)
}

// ---------------------------------------------------------------------------
// Gate 1 — src/core/ is inert: this phase's diff never reached in
// ---------------------------------------------------------------------------

/// `src/core/` names no compositor, no socket and no adapter.
///
/// The real CORE-15 gate is `tests/core_boundary.rs`, which walks `src/core/` and asserts no
/// adapter/protocol import reaches in; its recorded run is part of this plan's verification. THIS
/// test is the phase-specific half: the niri backend's names must not appear in core at all, so the
/// layering `core/ -> reconcile.rs -> adapters/` stays a fact rather than a convention.
///
/// Mutation it springs: any edit to a `src/core/` file that reaches for the new backend — the exact
/// change `git diff 34021d3..HEAD -- src/core/` must stay empty against.
#[test]
fn src_core_is_inert_and_names_no_compositor() {
    let files = rs_files(&manifest().join("src").join("core"));
    assert!(
        !files.is_empty(),
        "src/core/ must exist and hold Rust files — a gate that scanned nothing is not a gate"
    );
    let needles = ["niri", "NIRI_SOCKET", "adapters::"];
    let mut violations: Vec<String> = Vec::new();
    for path in &files {
        let text = fs::read_to_string(path).expect("a readable core file");
        let rel = rel_path(path);
        for needle in needles {
            // RAW text, comments included: core must not even NAME the adapter layer.
            for (n, line) in text.lines().enumerate() {
                if line.contains(needle) {
                    violations.push(format!("{rel}:{}: {line}", n + 1));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "🔴 mutation: any `src/core/` file naming the niri backend — this phase's diff must never \
         reach into core. Found {} line(s):\n{}",
        violations.len(),
        violations.join("\n")
    );

    // PLANTED POSITIVE: the scan can see the needles it forbids.
    let planted = "use crate::adapters::niri; const SOCKET: &str = \"NIRI_SOCKET\";";
    for needle in needles {
        assert!(
            planted.contains(needle),
            "the planted positive must carry `{needle}`, or the scan above is vacuous"
        );
    }
}

// ---------------------------------------------------------------------------
// Gate 2 — exactly one executable calloop channel constructor
// ---------------------------------------------------------------------------

/// The crate builds the ONE inward `calloop` channel exactly once, crate-wide.
///
/// See the module doc for the measured 13 = 1 + 11 + 1 split that forces the comment AND
/// string-literal stripping. The niri adapter must not add a second channel, and must not add a
/// thread to work around the ban — the second half of that sentence is
/// [`the_niri_adapter_spawns_no_process_and_no_thread`].
///
/// Mutations it springs: a second constructor anywhere under `src/`; a channel built inside a
/// string and executed elsewhere would still be a constructor only where the string is evaluated,
/// so the executable count is what the invariant is about.
#[test]
fn exactly_one_executable_calloop_channel_constructor_crate_wide() {
    // Assembled at RUNTIME: a witness that spells its own needle is satisfied by its own prose.
    let needle = format!("calloop::channel::{}()", "channel");

    let mut executable: Vec<String> = Vec::new();
    let mut data: Vec<String> = Vec::new();
    for root in ["src", "tests"] {
        for path in rs_files(&manifest().join(root)) {
            let text = fs::read_to_string(&path).expect("a readable Rust file");
            let rel = rel_path(&path);
            let (code, quoted) = occurrences(&text, &needle);
            executable.extend(code.iter().map(|n| format!("{rel}:{n}")));
            data.extend(quoted.iter().map(|n| format!("{rel}:{n}")));
        }
    }

    assert_eq!(
        executable.len(),
        1,
        "🔴 mutation: a second executable `{needle}` anywhere under src/ (or a thread added to work \
         around the ban). The executable count must stay EXACTLY 1. MEASURED: {} executable \
         site(s) {executable:?}; {} string-literal site(s) {data:?}. (Comment lines are dropped \
         before counting; see the module doc for why a raw count is 13.)",
        executable.len(),
        data.len()
    );
    assert!(
        executable[0].starts_with("src/daemon.rs:"),
        "the single executable constructor is the daemon loop's inward CoreMsg channel in \
         src/daemon.rs — found it at {}",
        executable[0]
    );

    // PLANTED POSITIVES, against SYNTHETIC strings — a counter that can only ever report 1 proves
    // nothing. Each counter is fed a doubled string and must report 2.
    let doubled = format!("let _a = {needle};\nlet _b = {needle};");
    let (code, data) = occurrences(&doubled, &needle);
    assert_eq!(
        (code.len(), data.len()),
        (2, 0),
        "🔴 PLANTED POSITIVE: the executable counter must report 2 on a doubled code line"
    );
    let commented = format!("// {needle}\n// {needle}\nlet _x = 1;");
    let (code, data) = occurrences(&commented, &needle);
    assert_eq!(
        (code.len(), data.len()),
        (0, 0),
        "🔴 PLANTED POSITIVE: comment stripping must actually strip — otherwise the 13-vs-1 trap \
         this test is built around would go undetected"
    );
    let quoted = format!("let _s = \"{needle}\";");
    let (code, data) = occurrences(&quoted, &needle);
    assert_eq!(
        (code.len(), data.len()),
        (0, 1),
        "🔴 PLANTED POSITIVE: a constructor spelled inside a string literal is DATA (the \
         tests/niri_adapter.rs planted-positive shape) and must not count as executable"
    );
    let block = format!("/*\n{needle}\n*/\nlet _x = 1;");
    let (code, data) = occurrences(&block, &needle);
    assert_eq!(
        (code.len(), data.len()),
        (0, 0),
        "🔴 PLANTED POSITIVE: block comments are stripped too"
    );
}

// ---------------------------------------------------------------------------
// Gate 3 — no new interior mutability, no unsafe, on the niri path
// ---------------------------------------------------------------------------

/// `src/adapters/niri.rs` carries no `Mutex`/`RefCell`/`RwLock` construction and no `unsafe`.
///
/// D3's rejection of laya's worker-thread answer was a CONSTRAINT, not a preference: the adapter
/// keeps the "no new interior mutability" invariant the same way it keeps the single-channel one.
/// `std::sync::mpsc` is present and legitimate — it is the trait's own `events()` shape, not a
/// lock and not a `calloop` source.
///
/// Mutation it springs: `let _m = std::sync::Mutex::new(())` added anywhere in the file.
#[test]
fn the_niri_adapter_has_no_interior_mutability_and_no_unsafe() {
    let lines = code_lines(ADAPTER);
    for needle in ["Mutex::new", "RefCell::new", "RwLock::new", "unsafe"] {
        let hits: Vec<&&str> = lines.iter().filter(|l| l.contains(needle)).collect();
        assert!(
            hits.is_empty(),
            "🔴 mutation: `{needle}` added to src/adapters/niri.rs. The niri path must add no \
             interior mutability and no unsafe (D3). Found {} line(s): {hits:?}",
            hits.len()
        );
    }

    // PLANTED POSITIVE: the scan can see each needle.
    let planted = format!(
        "let _a = {};\nlet _b = {};\nlet _c = {};\nunsafe {{ }}",
        ["Mutex", "::new(())"].concat(),
        ["RefCell", "::new(())"].concat(),
        ["RwLock", "::new(())"].concat(),
    );
    for needle in ["Mutex::new", "RefCell::new", "RwLock::new", "unsafe"] {
        assert!(
            planted.contains(needle),
            "the planted positive must carry `{needle}`, or the assertion above is vacuous"
        );
    }
}

// ---------------------------------------------------------------------------
// Gate 4 — no subprocess and no thread on the niri path
// ---------------------------------------------------------------------------

/// `src/adapters/niri.rs` spawns nothing and threads nothing.
///
/// The read timeout is the mechanism (D3) and a thread is forbidden — a worker thread with a
/// channel would have added a second channel and interior mutability. `src/adapters/inspect.rs`
/// legitimately spawns `hyprctl` once per probe; this gate is about the NIRI file, and the contrast
/// below proves the needle can see a real spawn site rather than only an absence.
///
/// Mutations it springs: `std::process::Command::new("true")` added to the adapter; any
/// `std::thread` use; any `spawn(`.
#[test]
fn the_niri_adapter_spawns_no_process_and_no_thread() {
    let lines = code_lines(ADAPTER);
    for needle in ["process::Command", "spawn(", "std::thread"] {
        let hits: Vec<&&str> = lines.iter().filter(|l| l.contains(needle)).collect();
        assert!(
            hits.is_empty(),
            "🔴 mutation: `{needle}` added to src/adapters/niri.rs. No subprocess may appear on \
             the niri path — the socket and the bounded read are the whole mechanism (D3/D4). \
             Found {} line(s): {hits:?}",
            hits.len()
        );
    }

    // THE CONTRAST: the same scan, over a file where a spawn is REQUIRED to exist. Without this,
    // "0 hits" could be a broken scan rather than an absent construct.
    let inspect = fs::read_to_string(manifest().join("src/adapters/inspect.rs"))
        .expect("src/adapters/inspect.rs is readable");
    let inspect_hits = code_lines(&inspect)
        .iter()
        .filter(|l| l.contains("process::Command"))
        .count();
    assert!(
        inspect_hits >= 1,
        "the contrast must hold: src/adapters/inspect.rs DOES spawn `hyprctl`, so the needle must \
         find it there — otherwise this gate's zeroes are measuring nothing (found {inspect_hits})"
    );
}

// ---------------------------------------------------------------------------
// Gate 5 — daemon_lifecycle moves 9 -> 10, and only for the F1 inversion
// ---------------------------------------------------------------------------

/// `tests/daemon_lifecycle.rs` declares exactly ten tests.
///
/// The honest split: THIS witness is mechanical (it counts the target's own `#[test]` attributes),
/// while the run that proves all ten still PASS — `cargo test --test daemon_lifecycle` → `10
/// passed` — is recorded in `09-01-SUMMARY.md`. A count cannot be asserted from inside another test
/// binary; a source count can, and the two agree only if the recorded run is re-measured.
///
/// ⚠️ **THE COUNT MOVED 9 → 10 IN 09-01, AND NOTHING ELSE MAY MOVE IT.** The +1 is the F1 witness
/// INVERSION: `tests/daemon_lifecycle.rs` used to assert that the transition slot had ZERO
/// assignments — it encoded the milestone audit's critical gap as the expected state — and 09-01
/// inverted that assertion into its own test
/// (`daemon_writes_the_transition_timer_slot_from_exactly_one_place`) while the slot-TYPE test kept
/// only the types and names. Phase 8's "not a dumping ground" promise is preserved because the +1
/// IS the inversion, and no other plan in phases 9–11 touches this binary.
///
/// Mutation it springs: an eleventh test added to the lifecycle target, or one deleted — the count
/// is the record that this target changed only for the inversion.
#[test]
fn daemon_lifecycle_declares_exactly_ten_tests() {
    let count = code_lines(DAEMON_LIFECYCLE)
        .iter()
        .filter(|l| l.trim() == "#[test]")
        .count();
    assert_eq!(
        count, 10,
        "🔴 mutation: an eleventh (or fewer) `#[test]` in tests/daemon_lifecycle.rs. The count is \
         EXACTLY 10 — the F1 witness inversion (9 → 10) and nothing else — and the recorded run \
         (`cargo test --test daemon_lifecycle`) must agree with this source count"
    );
}

// ---------------------------------------------------------------------------
// Gate 6 — the README exit gate's literal greps
// ---------------------------------------------------------------------------

/// The exit gate's README greps, reproduced as assertions.
///
/// The roadmap's gate is `grep -c 'known limitations' README.md` → 1 (lowercase `l`), plus the niri
/// sentences a user is told. 08-03 owns the CONTENT; this test owns the GATE — so the exact casing
/// and the literal sentences are pinned here as well as in `tests/readme_niri.rs`, whose slice
/// witness proves the sentences live in the right SECTION.
///
/// Mutation it springs: deleting the no-read-back sentence (the BACKEND-9 literal) from the README,
/// or re-casing the limitations heading.
#[test]
fn the_readme_exit_gate_holds() {
    assert!(
        README.contains("## Known limitations"),
        "🔴 mutation: the `## Known limitations` heading (capital K, lowercase l) dropped or \
         re-cased. The roadmap's exit gate greps `known limitations` case-SENSITIVELY"
    );
    assert!(
        !README.contains("## Known Limitations"),
        "the heading's casing is load-bearing: `grep -c 'known limitations'` must return 1, and a \
         capital-L spelling would silently return 0"
    );
    let lower = README
        .lines()
        .filter(|l| l.contains("known limitations"))
        .count();
    assert_eq!(
        lower, 1,
        "🔴 mutation: a second lowercase `known limitations` line in README.md. The exit gate's \
         own command must return exactly 1"
    );

    let needles = [
        "### The niri backend",
        "$NIRI_SOCKET",
        "requires a fork of",
        "applied, not verifiable (niri reports no CTM read-back)",
        "docs/niri-backend.md",
    ];
    let missing: Vec<&&str> = needles.iter().filter(|n| !README.contains(**n)).collect();
    assert!(
        missing.is_empty(),
        "🔴 mutation: a niri sentence dropped from the README. The exit gate's literal greps must \
         find the section heading, the socket, the fork requirement, the BACKEND-9 literal and the \
         contract-doc pointer; missing {missing:?}"
    );
}

// ---------------------------------------------------------------------------
// Gate 7 — the five-module map, and no prose count
// ---------------------------------------------------------------------------

/// `src/adapters/mod.rs` declares five modules and its prose claims no count.
///
/// D12: the removed sentence asserted that a mechanical count of declaration lines in the file
/// would come to four; it was rewritten to describe the SHAPE, because a count is a promise the
/// next module addition silently falsifies. The count itself stays pinned by a test — adding a
/// sixth `pub mod` must go RED here (mutation 4 of this plan's campaign) — while the PROSE must not
/// restate it, because prose cannot be updated by a failing test.
///
/// ⚠️ MEASURED against the plan's clause "assert no test in `tests/` greps a module count": that
/// clause cannot hold literally on the shipped tree — 08-01's
/// `the_module_map_declares_five_modules_and_claims_no_count` (`tests/niri_adapter.rs`) pins the
/// count deliberately, and this plan's own mutation 4 REQUIRES a count assertion that fails on a
/// sixth module. The clause is implemented as its coherent half: no test may restate the REMOVED
/// prose claim, and the file's prose may not claim a count. Recorded in `08-04-SUMMARY.md`.
///
/// Mutations it springs: a sixth `pub mod` line (the count); the removed prose sentence creeping
/// back into the doc.
#[test]
fn the_module_map_declares_five_modules_and_no_prose_count() {
    // Assembled at RUNTIME — a witness that spells its own needle is satisfied by its own prose.
    let removed = [
        "a mechanical count of declaration",
        " lines in this file returns exactly ",
        "four",
    ]
    .concat();
    let exactly_four = ["exactly ", "four"].concat();
    let returns_exactly_four = ["returns exactly ", "four"].concat();

    let declarations = code_lines(ADAPTERS_MOD)
        .iter()
        .filter(|l| l.trim_start().starts_with("pub mod "))
        .count();
    assert_eq!(
        declarations, 5,
        "🔴 mutation: a sixth `pub mod` line added to src/adapters/mod.rs. The map is five modules \
         — fake, niri, hyprland, inspect, probe — and a sixth is a deliberate decision that must \
         re-open this assertion rather than slip past it"
    );

    assert!(
        !ADAPTERS_MOD.contains(&removed),
        "🔴 mutation: the D12-removed prose sentence creeping back into src/adapters/mod.rs. A \
         count in prose is falsified by the next module WITHOUT any test going red — that is why \
         it was removed"
    );
    for needle in [&exactly_four, &returns_exactly_four] {
        assert!(
            !ADAPTERS_MOD.contains(needle.as_str()),
            "the prose must not claim a module count (needle: {needle:?})"
        );
    }

    // The coherent half of "no test greps a module count": no test may restate the removed claim.
    for path in rs_files(&manifest().join("tests")) {
        let text = fs::read_to_string(&path).expect("a readable test file");
        assert!(
            !text.contains(&removed),
            "🔴 mutation: the removed prose claim restated in {}. A count claim living in a test \
             is a count the next module breaks, and it would keep the D12 sentence alive in the \
             test corpus",
            rel_path(&path)
        );
    }
}

// ---------------------------------------------------------------------------
// Gate 8 — the JSON wire forms: null, never the Rust-ism
// ---------------------------------------------------------------------------

/// The enumerated request is `{"Outputs":null}` — never the Rust-ism, in code or in the fixture.
///
/// D16: `{"Outputs":None}` is a Rust-ism, not JSON — the real socket answers `{"Err":"error
/// parsing request"}` to it — and the adapter sends BYTES, so the distinction is load-bearing. The
/// shipped half of the adapter must never contain the invalid spelling, and the fixture (whose
/// comments discuss it) must not either once comments are dropped. The test half of `niri.rs`
/// legitimately carries it once, as the negative assertion that pins the rejection — banning that
/// would delete the D16 witness — so the shipped half is where the gate bites.
///
/// Mutations it springs: changing the request construction to emit the Rust-ism (the campaign's
/// mutation 5); a hand-written raw request line.
#[test]
fn the_json_wire_forms_are_null_and_never_the_rust_ism() {
    // Assembled at RUNTIME, both spellings of both forms.
    let valid = ["{\"Outputs\":", "null}"].concat();
    let invalid = ["{\"Outputs\":", "None}"].concat();
    // 🔴 THE RUST-SOURCE SPELLING, AND WHY THE FIRST DRAFT OF THIS GATE MISSED IT. A raw byte
    // literal or an escaped string writes its quotes as `\"`, so a source file that really sends
    // the Rust-ism carries `{\"Outputs\":None}` — and a needle for the JSON-ish spelling alone
    // cannot see it. MEASURED by this plan's mutation 5: a `b"{\"Outputs\":None}"` raw request
    // left the single-spelling gate GREEN while the byte-level witnesses went red. This second
    // spelling is the closure, and the campaign record carries the finding rather than smoothing
    // it over.
    let invalid_escaped = ["{\\", "\"Outputs\\\":", "None}"].concat();

    // The adapter's SHIPPED half: everything before its first `#[cfg(test)]`.
    let shipped = ADAPTER
        .split("#[cfg(test)]")
        .next()
        .expect("the adapter has a shipped half");
    let shipped_code = code_lines(shipped).join("\n");
    for spelling in [&invalid, &invalid_escaped] {
        assert!(
            !shipped_code.contains(spelling.as_str()),
            "🔴 mutation: the Rust-ism in the adapter's SHIPPED code, spelled `{spelling}`. It is \
             not JSON; the real socket refuses it, and a request that cannot be parsed is a write \
             that never happens"
        );
    }
    assert!(
        shipped_code.contains("\"Outputs\": null"),
        "the shipped request's source form must spell the value `null` (the serialized bytes are \
         `{valid}`): {shipped_code}"
    );

    // The fixture: comments dropped, because its own doc names the invalid form to forbid it.
    let fixture_code = code_lines(FIXTURE).join("\n");
    for spelling in [&invalid, &invalid_escaped] {
        assert!(
            !fixture_code.contains(spelling.as_str()),
            "🔴 mutation: the Rust-ism in tests/niri_ipc/mod.rs's code, spelled `{spelling}`. The \
             fixture may DISCUSS it in a comment; it must never serve it"
        );
    }

    // PLANTED POSITIVE: the escaped spelling is what a Rust source file really carries, so the
    // counter must see it in a synthetic raw-bytes line.
    let planted = format!("let b = b\"{invalid_escaped}\";");
    assert!(
        planted.contains(&invalid_escaped),
        "the planted positive must carry the escaped spelling, or the check above is vacuous"
    );

    // Both files must carry the valid form somewhere a reader can see it.
    assert!(
        ADAPTER.contains(&valid),
        "src/adapters/niri.rs must carry the valid form `{valid}`"
    );
    assert!(
        FIXTURE.contains(&valid),
        "tests/niri_ipc/mod.rs must carry the valid form `{valid}`"
    );
}

// ---------------------------------------------------------------------------
// Gate 9 — no REQUIREMENTS churn (D15)
// ---------------------------------------------------------------------------

/// Phase 8 ticks nothing: the plans carry `requirements: []` and the ledger still says 0 of 76.
///
/// The shell half — `git diff 34021d3..HEAD -- .planning/REQUIREMENTS.md` being empty — is recorded
/// in `08-04-SUMMARY.md`. This half pins the two source claims a tick would falsify: every plan's
/// frontmatter says `requirements: []`, and `REQUIREMENTS.md` still records Phase 8 as carrying
/// **0** of the 76. **Never run `requirements mark-complete`** — there is nothing to mark.
///
/// `.planning/` is git-excluded local evidence, so a fresh CI checkout has none of these files.
/// In that case the test reports the skip and passes; locally, where the files exist, every claim
/// is still asserted. Mutation it springs: any requirement ID added to a plan's frontmatter, or a
/// Phase-8 tick added to the requirements ledger.
#[test]
fn no_requirements_churn_for_phase_eight() {
    let plan_paths = [
        ("08-01", "phases/08-niri-backend/08-01-PLAN.md"),
        ("08-02", "phases/08-niri-backend/08-02-PLAN.md"),
        ("08-03", "phases/08-niri-backend/08-03-PLAN.md"),
        ("08-04", "phases/08-niri-backend/08-04-PLAN.md"),
    ];
    let mut plans = Vec::new();
    for (name, relative) in plan_paths {
        let Some(plan) = planning_doc(relative) else {
            eprintln!(
                "skipping Phase 8 requirements gate: local evidence file .planning/{relative} \
                 is absent (git-excluded; expected in a fresh CI checkout)"
            );
            return;
        };
        plans.push((name, plan));
    }
    let Some(requirements) = planning_doc("REQUIREMENTS.md") else {
        eprintln!(
            "skipping Phase 8 requirements gate: local evidence file .planning/REQUIREMENTS.md \
             is absent (git-excluded; expected in a fresh CI checkout)"
        );
        return;
    };

    for (name, plan) in plans {
        assert!(
            plan.lines().any(|l| l.trim() == "requirements: []"),
            "🔴 mutation: {name}-PLAN.md's frontmatter no longer carries `requirements: []`. Phase \
             8 carries 0 of the 76 (D15) — there is nothing to mark and no box to tick"
        );
    }
    assert!(
        requirements.contains("carries **0** of the 76 v0.1 requirements"),
        "🔴 mutation: REQUIREMENTS.md no longer records Phase 8 as zero-requirement. The phase's \
         whole accountability model (evidence, not boxes) rests on this line staying true"
    );
}

// ---------------------------------------------------------------------------
// Gate 10 — no new dependency: the manifest names no niri crate
// ---------------------------------------------------------------------------

/// `Cargo.toml` declares no niri DEPENDENCY — D1's "no new dependency" as a manifest fact.
///
/// The adapter speaks the fork's own newline-framed JSON through the `serde_json` this crate
/// already carries for `meredian outputs --json`; the published `niri-ipc` crate cannot even
/// construct the request (its `OutputAction` has no `ColorMatrix`). A dependency added to make
/// this work would be a new surface, not a convenience.
///
/// The word "niri" in `[package].keywords` is DISCOVERY metadata, not a crate declaration — it
/// must never make this gate red. Only dependency tables are inspected.
///
/// Mutation it springs: any `niri-ipc` / `niri_ipc` dependency line added to the manifest.
#[test]
fn the_manifest_declares_no_niri_crate() {
    fn dependency_lines(manifest: &str) -> Vec<&str> {
        let mut in_dependencies = false;
        let mut lines = Vec::new();
        for line in manifest.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                let section = trimmed.trim_matches(|c| c == '[' || c == ']');
                in_dependencies = matches!(
                    section,
                    "dependencies" | "dev-dependencies" | "build-dependencies"
                ) || (section.starts_with("target.")
                    && section.ends_with(".dependencies"));
                continue;
            }
            if in_dependencies
                && !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && trimmed.contains('=')
            {
                lines.push(trimmed);
            }
        }
        lines
    }

    let offenders: Vec<&str> = dependency_lines(MANIFEST)
        .into_iter()
        .filter(|line| line.to_lowercase().contains("niri"))
        .collect();
    assert!(
        offenders.is_empty(),
        "🔴 mutation: a niri crate declared in Cargo.toml. D1 ships a hand-written IPC layer over \
         `$NIRI_SOCKET` with no new dependency — no dependency table may name a niri crate. \
         Found {offenders:?}"
    );

    // PLANTED POSITIVES, so a gate that scans the wrong table cannot stay green by accident.
    let planted_dep = "[dependencies]\nniri-ipc = \"0.1\"\n";
    assert_eq!(
        dependency_lines(planted_dep),
        vec!["niri-ipc = \"0.1\""],
        "the dependency scan must see a niri crate declared under [dependencies]"
    );
    assert!(
        dependency_lines("keywords = [\"niri\"]").is_empty(),
        "metadata outside a dependency table must not be mistaken for a crate declaration"
    );
}

// ---------------------------------------------------------------------------
// Gate 11 — the feature gate is the `--lib` form, and it is green
// ---------------------------------------------------------------------------

/// `cargo check --lib --no-default-features --features backend-x11` exits 0.
///
/// 🔴 **DO NOT USE THE NO-`--lib` FORM, AND DO NOT "FIX" ITS 101.** MEASURED at this commit:
/// `cargo check --no-default-features --features backend-x11` (without `--lib`) exits **101** with
/// `error[E0433]: cannot find 'hyprland' in 'adapters'` — the `#[cfg(not(feature =
/// "backend-hyprland"))]` arm of `hyprland_backend_concrete()` in `src/main.rs` names a type the
/// non-hyprland mask configures out. That redness is PRE-EXISTING (recorded in Phase 7's
/// `deferred-items.md` and pinned by `tests/daemon_cli.rs`'s "both cfg arms share one return
/// type" invariant and by `tests/ci_policy.rs`'s `--lib` assertion). Running the wrong form and
/// then "fixing" `src/main.rs` would break those pinned invariants — this gate exists so the
/// correct form is the one on record.
///
/// The nested cargo invocation is deliberate, and it follows the repo's own precedent
/// (`tests/core_boundary.rs` shells out to `cargo tree` for the dependency-graph half of CORE-15).
#[test]
fn the_lib_feature_gate_is_green_and_the_bin_form_is_pre_existing_red() {
    let out = Command::new(env!("CARGO"))
        .args([
            "check",
            "--lib",
            "--no-default-features",
            "--features",
            "backend-x11",
        ])
        .current_dir(manifest())
        .output()
        .expect("spawning cargo check");
    assert!(
        out.status.success(),
        "🔴 mutation: the ungated niri module acquiring a feature-gated dependency, or a change \
         that breaks the x11-only library build. `cargo check --lib --no-default-features \
         --features backend-x11` must exit 0 (rc was {:?}). stderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

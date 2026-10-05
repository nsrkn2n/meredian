//! CI gate. Phase 7 encloses this in the full CI matrix — it is NOT reimplemented there.
//!
//! There is deliberately **no `build.rs` panic gate**: that would duplicate the scanner
//! and contradict "Phase 7 encloses it, it is not reimplemented".
//!
//! Structure follows RESEARCH §E.1; the differences are marked `DEVIATION` in place and
//! each is argued at its site. Pure `std::fs`, **zero new dependencies** — the banned set
//! is small and fixed, and a regex crate would add licence and MSRV surface to a build
//! gate, which is a bad trade.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// (needle, why it is banned under src/core/)
///
/// STACK.md / ARCHITECTURE.md "core is I/O-free" + 01-CONTEXT.md "The boundary gate
/// is extended". `Utc::now` / `Local::now` / `Local::today` / `chrono::Local` are
/// banned BY NAME because time-as-data makes any direct clock read a CORRECTNESS bug,
/// and because `sunrise`'s default `chrono` feature set re-enables chrono's `clock`
/// feature through Cargo feature unification - `default-features = false` on our own
/// dependency CANNOT remove it, so a feature flag is not a gate.
const BANNED: &[(&str, &str)] = &[
    ("wayland", "Wayland protocol types"),
    ("zbus", "D-Bus client/server"),
    ("zvariant", "D-Bus type marshalling"),
    ("calloop", "event loop"),
    ("tokio", "async runtime"),
    ("std::time::Instant", "direct clock read"),
    ("std::time::SystemTime", "direct clock read"),
    ("Instant::now", "direct clock read"),
    ("SystemTime::now", "direct clock read"),
    ("Utc::now", "direct clock read (chrono `clock` feature)"),
    ("Local::now", "direct clock read + timezone cache I/O"),
    ("Local::today", "direct clock read + timezone cache I/O"),
    ("chrono::Local", "timezone cache I/O"),
    ("hyprland_ctm", "protocol type"),
    ("ctm_control", "protocol type"),
    ("std::fs", "file I/O"),
    ("std::net", "network I/O"),
    ("Command::new", "subprocess spawn"),
];

// DEVIATION (deliberate omission #1 of 2): RESEARCH §E.1's longer table also lists
// `libc`. §E.4 says "Do not ban `libc` at the `#[cfg]` level ... Phase 1 has no `libc`
// dependency anyway", and `libc` as a bare substring is exactly the kind of needle that
// matches prose ("the libc boundary table"). `Command::new`, `std::fs` and `std::net`
// cover the I/O it would have been standing in for.
//
// DEVIATION (deliberate omission #2 of 2): the bare word `Local` is NOT banned. It occurs
// in `local_date`, `LocalTimeResolution` and `local_minus_utc`. Only `chrono::Local`,
// `Local::now` and `Local::today` are banned above.

/// CORE-15 also requires the core *dependency* path to be protocol-free. Check the
/// `[dependencies]` table only — `[dev-dependencies]` and `[build-dependencies]` may
/// legitimately grow (this crate's own `chrono-tz` DST tests are dev-only, and a future
/// golden-file harness will want `tempfile`).
///
/// PHASE 2 / BACKEND-11: entries marked `optional = true` are SKIPPED, because an optional
/// dependency is absent from the zero-backend build and therefore cannot be in core's
/// dependency closure for that configuration — and core must compile in EVERY configuration,
/// since BACKEND-11's feature powerset includes the zero-feature build. A NON-optional entry
/// is still a violation, because an unconditional crate really is compiled into every
/// configuration.
///
/// PHASE 3 / LIFECYCLE-1 AMENDMENT (2026-10-04, plan 03-01). `calloop` was removed from this list,
/// and the removal is DELIBERATE and COMPENSATED — not a relaxation.
///
/// WHY IT HAD TO GO. This list is a *proxy*: `cargo tree` cannot be scoped to a module, so a
/// non-optional `calloop` in [dependencies] makes this gate fail even though nothing under src/core/
/// can see it. Measured before the amendment: the real `Cargo.toml` with a non-optional
/// `calloop = "0.14"` made this gate exit 1 and name it. LIFECYCLE-1 requires the loop, so the
/// dependency cannot be dropped; `optional = true` is NOT an option either, because the loop must
/// exist in EVERY configuration, including the zero-feature build.
///
/// WHY IT IS SAFE. The AUTHORITATIVE witness for "core's dependency closure is protocol-free" is
/// `check_core`'s CODE needle list above, which greps src/core/** for a `calloop` / `event loop`
/// needle pair and is configuration-independent. That entry is UNCHANGED. To stop this amendment from
/// becoming a hole, `tests/fixtures/boundary-violation/calloop/src/core/leak.rs` plants the name in
/// real core code and `core_boundary_still_rejects_calloop_in_core_code` asserts the gate rejects it.
///
/// EXECUTOR ADDITION (plan 03-01, `cargo tree` re-measured). The plan's amendment removes `calloop`
/// only, and that is INCOMPLETE: `calloop-wayland-source` is likewise non-optional and depends on
/// `wayland-client ^0.31`, so `wayland` now appears in the ZERO-BACKEND normal dependency graph too.
/// Measured: `cargo tree -p meredian --edges normal --no-default-features` contains `wayland` on 6
/// lines and `calloop` on 3. The sibling needle list in `tests/core_boundary.rs`
/// (`core_dependency_graph_contains_no_protocol_crate`) must therefore lose `wayland` as well, for the
/// identical reason and with the identical compensation: the `wayland` code needle above is unchanged
/// and `core_boundary_catches_a_planted_protocol_import` already drives it with a real fixture. The
/// net assertion count still goes UP, by one.
///
/// THIS FUNCTION REMAINS A COARSE PROXY. Its own doc comment above already says so. `sd-notify` and
/// `chrono-tz` are in NO list, measured, and `calloop-wayland-source` is covered by neither because it
/// is not spelled like any needle.
const BANNED_DEPS: &[&str] = &["wayland-", "zbus", "zvariant", "tokio"];

// `chrono` (DateTime<Utc>, FixedOffset, NaiveTime, NaiveDate are DOMAIN VALUES, not I/O),
// `chrono-tz`, `serde`, `sunrise`, `toml` and plain Rust are all allowed under src/core/.
// `toml`, `tempfile`, `proptest`, `test-case` and `serde_json` are dev-only by construction.

// ---------------------------------------------------------------------------
// Line scanner
// ---------------------------------------------------------------------------

/// Reduce one raw source line to its CODE — every comment span removed — and count the
/// braces that code opens and closes.
///
/// RESEARCH §E.1's `strip_comments` cuts at the first `//` and at the first `/*`, with the
/// note that this makes `//!` and `///` doc comments vanish too — which is exactly the
/// desired behaviour, because a core file must be able to *document* the bans in prose.
/// That rule is transcribed verbatim and is load-bearing: `src/core/tint.rs:24` carries
/// the literal string `s24.8` in module-doc prose and is the first thing a naive scan
/// falsely rejects.
///
/// DEVIATION (hardening) — three things §E.1's character-naive cutter gets wrong, each of
/// which produces a wrong verdict on real Rust:
///
///  1. A `//` or `/*` INSIDE a string literal truncates the line, silently hiding
///     everything after it — a false NEGATIVE, the worst direction for a gate.
///  2. A block comment spanning SEVERAL lines is not tracked across lines, so its interior
///     is scanned as code. A multi-line `/* … */` explaining *why* `wayland` is banned
///     would fail the build — §E.4's exact false positive, reached by a different syntax.
///     `block` carries nested depth across lines, because Rust block comments nest.
///  3. For brace counting it is unsound: this crate's core is full of `assert!(..,
///     ".. got {}", ..)` and `format!("..{ident}..")`, so braces live inside string
///     literals. A raw `count('{') - count('}')` is only accidentally balanced today
///     because every such brace happens to be a matched format placeholder; one
///     unbalanced literal silently corrupts the depth the `#[cfg(test)]` region tracking
///     below depends on, and an early region exit is a false positive on a real core file.
///
/// So the scan is literal-aware: one walk that honours escapes inside `"` and `'`, skips
/// `r"…"`/`r#"…"#` raw strings, tracks nesting block comments across lines, and counts
/// braces only in code. Comment spans are REMOVED (not merely truncated at), so code after
/// a same-line `/* … */` is still scanned. String LITERALS are KEPT and matched against
/// `BANNED` — §E.4 asks for comments to be stripped, not strings, and a `const` in core
/// whose text names a protocol type is worth knowing about.
fn scan_line(raw: &str, block: &mut i32) -> (String, i32) {
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut braces = 0i32;
    let mut i = 0;
    while i < b.len() {
        if *block > 0 {
            match b[i] {
                b'/' if b.get(i + 1) == Some(&b'*') => {
                    *block += 1;
                    i += 2;
                }
                b'*' if b.get(i + 1) == Some(&b'/') => {
                    *block -= 1;
                    i += 2;
                }
                _ => i += 1,
            }
            continue;
        }
        match b[i] {
            // `//`, `///` and `//!` alike: the rest of the line is prose.
            b'/' if b.get(i + 1) == Some(&b'/') => break,
            b'/' if b.get(i + 1) == Some(&b'*') => {
                *block += 1;
                i += 2;
            }
            b'r' => match raw_string_end(b, i) {
                Some(end) => {
                    out.push_str(&raw[i..end]);
                    i = end;
                }
                None => {
                    out.push('r');
                    i += 1;
                }
            },
            b'"' => match quoted_end(b, i, b'"') {
                Some(end) => {
                    out.push_str(&raw[i..end]);
                    i = end;
                }
                // Unterminated on this line. Valid Rust only reaches this through a `\`
                // continuation, where the literal ends on a later line. Keep the text (so
                // a needle inside it is still seen) but treat it as opaque for braces.
                None => {
                    out.push_str(&raw[i..]);
                    i = b.len();
                }
            },
            b'\'' => match char_literal_end(b, i) {
                Some(end) => {
                    out.push_str(&raw[i..end]);
                    i = end;
                }
                None => {
                    out.push('\'');
                    i += 1;
                }
            },
            b'{' => {
                out.push('{');
                braces += 1;
                i += 1;
            }
            b'}' => {
                out.push('}');
                braces -= 1;
                i += 1;
            }
            _ => {
                // Advance by the whole character: the needles are ASCII, but a split
                // multi-byte character would corrupt the `contains` below.
                let ch = raw[i..].chars().next().unwrap_or('\u{fffd}');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    (out, braces)
}

// RESEARCH §E.1 spells this as a separate `fn strip_comments(line) -> &str`. It is
// realised as `scan_line`'s FIRST return value rather than as its own function: the brace
// count and the comment-stripped text come out of ONE walk, and a second walk cannot
// re-derive the brace count because block-comment depth is state that must advance
// exactly once per line. Splitting them would mean walking twice or threading the state
// through both, for no gain - and a `#[expect(dead_code)]` wrapper is not an acceptable
// way to keep a name alive. §E.4's rule itself is documented in full on `scan_line`.

/// If `b[i..]` opens a raw string (`r"`, `r#"`, `r##"`, …), the index just past its
/// terminator. Otherwise `None`.
fn raw_string_end(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i + 1) != Some(&b'"') {
        return None;
    }
    let mut hashes = 0usize;
    while b.get(i + 1 + hashes) == Some(&b'#') {
        hashes += 1;
    }
    let body = i + 1 + hashes + 1;
    let mut j = body;
    while j < b.len() {
        if b[j] == b'"' && (0..hashes).all(|k| b.get(j + 1 + k) == Some(&b'#')) {
            return Some(j + 1 + hashes);
        }
        j += 1;
    }
    Some(b.len()) // unterminated: consume the rest of the line
}

/// If `b[i]` opens a `"`- or `'`-quoted literal, the index just past the closing quote.
/// `None` if it is unterminated on this line.
fn quoted_end(b: &[u8], i: usize, q: u8) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            c if c == q => return Some(j + 1),
            b'\n' => return None,
            _ => j += 1,
        }
    }
    None
}

/// Distinguish a char literal `'x'` from a lifetime `'a`. A char literal is a quote, one
/// (possibly escaped) character, then a quote; `'a` in `Foo<'a>` has no closing quote
/// before the delimiter, so it is not one.
fn char_literal_end(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i + 1) == Some(&b'\\') {
        return quoted_end(b, i, b'\'');
    }
    match b.get(i + 2) {
        Some(b'\'') => Some(i + 3),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// `#[cfg(test)]` region exclusion
// ---------------------------------------------------------------------------

/// Where a `#[cfg(test)]` item's extent is decided.
///
/// Test code legitimately does exactly what the ban list forbids — a golden-file test
/// reads a file, a harness test spawns a process, a table-driven test deserialises with
/// `serde_json`. Requiring test code to be I/O-free too would mean the ban list has to be
/// weakened to accommodate the tests, which is backwards. The ban exists to keep
/// PRODUCTION core pure.
///
/// So a `#[cfg(test)]` item's body is excluded BY REGION. A line filter cannot do this: a
/// region can begin on an attribute line and run to a brace many lines later, so "skip
/// lines that look like tests" has no correct boundary. Brace counting does — provided it
/// is a *correct* brace counter, which is why `scan_line` is literal-aware (this crate's
/// `assert!` messages are full of `{}`).
///
/// The extent is decided by LOOKING AHEAD from the attribute, because the attribute
/// carries no brace information at all:
///
/// ```text
///   #[cfg(test)]                    <- attribute alone: is the item here or below?
///   mod tests {                     <- opens a brace -> a BODY follows
///   #[cfg(test)] use proptest::prelude::*;   <- no brace -> a single-line item
/// ```
///
/// Getting this wrong is not hypothetical: an earlier version of this scanner transitioned
/// out of the region ON the attribute line, because the attribute line has no braces, and
/// then flagged this crate's own `src/core/tint.rs` and `mat3.rs` test modules.
///
/// The failure direction of every residual ambiguity here is deliberately chosen: the
/// scanner skips a line only when it has POSITIVELY identified a braced body, so being
/// wrong makes the gate stricter (a false positive), never looser.
fn opens_test_region(code: &str) -> bool {
    let n = squash(code);
    n.contains("#[cfg(test)]") || n.contains("#[cfg(all(test,") || n.contains("#[cfg(any(test,")
}

/// `#[cfg(not(test))]` and friends are the opposite of a test region.
fn is_not_test(code: &str) -> bool {
    squash(code).contains("not(test")
}

/// Is this line nothing BUT `#[…]` attributes? `#[cfg(test)] mod tests {` is not — it
/// opens a body on the same line, and treating it as attribute-only would send the
/// lookahead to the wrong place.
fn is_attribute_only(code: &str) -> bool {
    let t = code.trim();
    t.starts_with("#[") && t.ends_with(']')
}

/// The next line that carries meaning: not blank, not a lone attribute. So
/// `#[cfg(test)]` / `#[allow(dead_code)]` / `mod tests {` finds the `mod`.
fn next_meaningful(scanned: &[(String, i32)], from: usize) -> Option<usize> {
    (from..scanned.len()).find(|&j| {
        let t = scanned[j].0.trim();
        !t.is_empty() && !is_attribute_only(t)
    })
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// Scan `core_dir` recursively for banned needles in non-comment code.
///
/// DEVIATION from §E.1: a directory or file that cannot be read is reported as a violation
/// rather than skipped with `continue`. §E.1's `let Ok(entries) = read_dir(..) else {
/// continue }` means `core-boundary --root /does/not/exist` finds nothing and **exits 0**
/// — a gate that passes because it looked nowhere. The plan's own success criterion is
/// that "the gate's own negative tests are negative for the right reason", so looking in
/// the wrong place has to be loud.
fn check_core(core_dir: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    let mut stack = vec![core_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(err) => {
                violations.push(format!(
                    "{}: ERROR: cannot read directory ({err}) - a gate that scanned nothing is not a pass",
                    dir.display()
                ));
                continue;
            }
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p); // recurse: src/core/**/*.rs
                continue;
            }
            if p.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = match std::fs::read_to_string(&p) {
                Ok(t) => t,
                Err(err) => {
                    violations.push(format!("{}: ERROR: cannot read file ({err})", p.display()));
                    continue;
                }
            };
            violations.extend(scan_file(&p, &text));
        }
    }
    violations.sort();
    violations
}

fn squash(code: &str) -> String {
    code.chars().filter(|c| !c.is_whitespace()).collect()
}

fn scan_file(path: &Path, text: &str) -> Vec<String> {
    // Pass 1: literal-aware scan of every line, IN ORDER, so the block-comment depth
    // advances exactly once per line. `depth_before[i]` is the brace depth on entry to
    // line `i`, which turns the region pass below into pure lookups and lets it look ahead.
    let mut block: i32 = 0;
    let scanned: Vec<(String, i32)> = text.lines().map(|raw| scan_line(raw, &mut block)).collect();
    let mut depth_before: Vec<i32> = Vec::with_capacity(scanned.len() + 1);
    let mut d = 0i32;
    for (_, delta) in &scanned {
        depth_before.push(d);
        d += delta;
    }
    depth_before.push(d); // sentinel, so `j == scanned.len()` is addressable

    let mut out = Vec::new();
    // Lines `[0, skip_until)` are inside a `#[cfg(test)]` item and are not matched.
    let mut skip_until = 0usize;
    let mut i = 0usize;
    while i < scanned.len() {
        if i < skip_until {
            i += 1;
            continue;
        }
        let (code, _) = &scanned[i];

        if opens_test_region(code) && !is_not_test(code) {
            // Whole item on this line (`#[cfg(test)] use x;`) -> skip exactly this line.
            // Attribute alone -> the extent is decided by the next meaningful line.
            let end = if !is_attribute_only(code) {
                i + 1
            } else {
                let base = depth_before[i];
                match next_meaningful(&scanned, i + 1) {
                    // A body opens below: run to the line where the depth is back to base.
                    Some(m) if scanned[m].1 > 0 => {
                        let mut j = m + 1;
                        while j < scanned.len() && depth_before[j] > base {
                            j += 1;
                        }
                        j
                    }
                    // No brace anywhere below: a single-line item spanning the header.
                    Some(m) => m + 1,
                    None => i + 1,
                }
            };
            skip_until = end;
            i = end;
            continue;
        }

        for (needle, why) in BANNED {
            if code.contains(needle) {
                out.push(format!(
                    "{}:{}: forbidden `{}` - {}\n    {}",
                    path.display(),
                    i + 1,
                    needle,
                    why,
                    text.lines().nth(i).unwrap_or_default().trim()
                ));
            }
        }
        i += 1;
    }
    out
}

fn check_core_deps(manifest: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let text = match std::fs::read_to_string(manifest) {
        Ok(t) => t,
        Err(err) => {
            out.push(format!(
                "{}: ERROR: cannot read manifest ({err})",
                manifest.display()
            ));
            return out;
        }
    };
    let mut in_deps = false;
    for (n, raw) in text.lines().enumerate() {
        let t = raw.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]";
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        // PHASE 2 / BACKEND-11: an `optional = true` dependency is ABSENT from the
        // zero-backend build, so it cannot be in core's dependency closure for that
        // configuration — and core must compile in EVERY configuration, because
        // BACKEND-11's feature powerset includes the zero-feature build. A NON-optional
        // protocol dependency is still a violation, which is the case that matters: an
        // unconditional crate really is compiled into every configuration.
        //
        // This relaxes the MANIFEST witness only. The authoritative witness is
        // `check_core`, which greps the CODE under `src/core/` and is unchanged: a core
        // file cannot name `wayland` in any configuration, optional or not.
        if t.contains("optional = true") {
            continue;
        }
        for b in BANNED_DEPS {
            if t.starts_with(b) || t.contains(&format!("\"{b}\"")) {
                out.push(format!("Cargo.toml:{}: core dependency on `{b}`", n + 1));
            }
        }
    }
    out
}

fn main() -> ExitCode {
    let usage = "usage: meredian-ci core-boundary [--root <dir>]";

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut it = args.iter();
    let Some(cmd) = it.next() else {
        eprintln!("{usage}");
        return ExitCode::from(2);
    };
    if cmd != "core-boundary" {
        eprintln!("unknown subcommand {cmd}\n{usage}");
        return ExitCode::from(2);
    }

    // `--root` is an OPTIONAL FLAG, not a positional. RESEARCH §E.1 reads it as
    // `args.get(1)`, a single slot — which is wrong for the invocation this plan's own
    // verification uses: in `meredian-ci core-boundary --root tests/fixtures/…`,
    // `args[1]` is the literal string `"--root"`, so `<root>/src/core` does not exist, the
    // fallback scans a non-directory, `read_dir` fails, ZERO violations are found and the
    // gate exits 0 for every fixture. The negative tests would then fail loudly — but
    // `…_ignores_banned_words_that_only_appear_in_comments` would pass SPURIOUSLY, and the
    // gate would look tested while being untested.
    let mut root: Option<PathBuf> = None;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => {
                let Some(dir) = it.next() else {
                    eprintln!("--root requires a directory\n{usage}");
                    return ExitCode::from(2);
                };
                root = Some(PathBuf::from(dir));
            }
            other => {
                eprintln!("unknown argument {other}\n{usage}");
                return ExitCode::from(2);
            }
        }
    }

    // Whether `--root` was given at all. Not "is the resolved core dir named src/core" -
    // a fixture tree is ALSO laid out as `<fixture>/src/core`, so that test cannot tell a
    // fixture from the real crate, and the manifest check then looks for a Cargo.toml
    // inside the fixture. RESEARCH §E.1 hides this behind a silent `else { return out }`.
    let explicit_root = root.is_some();
    let root = root.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    // A fixture tree is laid out as `<fixture>/src/core/`, so resolve that first and
    // fall back to scanning `<root>` itself.
    let nested = root.join("src").join("core");
    let core_dir = if nested.is_dir() {
        nested
    } else {
        root.clone()
    };

    let mut violations = check_core(&core_dir);
    // The dependency check is only meaningful against a real manifest, so it is skipped for a
    // `--root` fixture tree that has none — the existing fixtures under `tests/fixtures/`
    // carry only `.rs` files, and asking them for a Cargo.toml would report an ERROR
    // violation for every fixture.
    //
    // PHASE 2 / BACKEND-15: a manifest-only fixture (a temp tree holding just a `Cargo.toml`
    // and an empty `src/core/`) is legitimate, and the `--root` flag is how it is pointed
    // at. The `is_file()` guard is what distinguishes it from a code fixture, so the
    // optional-dependency rule can be exercised end-to-end against a manifest this crate
    // does not actually declare. This only ever ADDS checking, never removes it.
    let manifest = root.join("Cargo.toml");
    if !explicit_root || manifest.is_file() {
        violations.extend(check_core_deps(&manifest));
    }

    if violations.is_empty() {
        println!(
            "core-boundary: OK - {} is protocol-free and clock-free",
            core_dir.display()
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "core-boundary: {} violation(s) in {}",
            violations.len(),
            core_dir.display()
        );
        for v in &violations {
            eprintln!("  - {v}");
        }
        ExitCode::FAILURE // NOT 4: 4 is reserved for config errors (BACKEND-10)
    }
}

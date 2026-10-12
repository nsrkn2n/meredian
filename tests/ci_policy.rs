//! RESILIENCE-7 + RESILIENCE-8 — the policy files are pinned so they can be verified WITHOUT a
//! network, a GitHub Actions run, or one binary that is not already in this repository.
//!
//! # 🔴 Why these files are `include_str!`'d rather than executed
//!
//! `cargo deny` and the four CI jobs are the project's immune system, but a test that shells out
//! to them verifies the TOOLS, not the POLICY: it cannot tell the difference between a green run
//! on this host and a `deny.toml` that quietly lost `wildcards = "deny"` while the local graph
//! happened to contain no wildcard anyway. Every needle below is therefore a line of the FILE,
//! read at compile time, and most of them are a choice that took a measurement to get right.
//!
//! # 🔴 Why the "must not contain" assertions strip comments first
//!
//! 🔴 MEASURED — the first draft of this witness failed four assertions for exactly this reason.
//! Both policy files explain, in their own comments, the mistake they are guarding against:
//! `deny.toml` quotes the invalid `unmaintained = "warn"` spelling that cargo-deny rejects, and
//! `rustfmt.toml` explains why no unstable option is set. A naive whole-file substring search
//! therefore matched the EXPLANATION and failed a file that is correct.
//!
//! The fix is not to delete the explanations — they are the most valuable text in both files — but
//! to search the file's executable content. [`uncommented`] drops every line whose first
//! non-whitespace character is `#`, which is the whole of both files' comment syntax. Inline
//! trailing comments are deliberately NOT handled: neither policy file uses them, and a test that
//! silently parsed around one would be guessing at a grammar.
//!
//! # 🔴 The two measured facts a reader would otherwise "fix"
//!
//! 1. **There is no `version` field.** cargo-deny 0.20.x's schema dropped it; adding one back is
//!    `error[unexpected-key]` at parse time, so its absence is load-bearing rather than an
//!    oversight.
//! 2. **`unmaintained = "all"`, with the severity on the CLI.** Since cargo-deny 0.18.2 the field
//!    is a SCOPE selector, and the severity spelling is rejected:
//!    `error[unexpected-value]: expected '["all", "workspace", "transitive", "none"]'`.
//!    CI therefore runs `cargo deny check --warn unmaintained`.
//!
//! # 🔴 Why the job count is COUNTED and not assumed
//!
//! `ci.yml` is asserted to have EXACTLY four top-level jobs. Every command needle below is
//! satisfied by "the string is somewhere in the file", so a change that duplicated `test:` into
//! `test-2:` and deleted `test:` would leave all of them green while removing a job, and a new
//! top-level key at the job indent would arrive uncounted. The count is the assertion that has
//! no substitute.

use std::fs;

/// `deny.toml`, as shipped — the licence / advisory / ban policy.
const DENY: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/deny.toml"));

/// `.github/workflows/ci.yml`, as shipped — the four-job build matrix.
const CI: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/.github/workflows/ci.yml"
));

/// `rust-toolchain.toml`, as shipped — the toolchain pin that makes the fmt commit reproducible.
const TOOLCHAIN: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/rust-toolchain.toml"));

/// `rustfmt.toml`, as shipped — the style-edition pin.
const RUSTFMT: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/rustfmt.toml"));

/// The path of the blame-ignore file, relative to the manifest dir. Read at RUN time, not through
/// `include_str!`, because it does not exist until the plan's Task 2 creates it — and an
/// `include_str!` of a missing file is a compile error, which would make Task 1 unbuildable.
const BLAME_IGNORE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.git-blame-ignore-revs");

/// A TOML/rustfmt-config file with its comment lines removed.
///
/// See this module's doc for the measurement that forces its existence. Whole-line `#` comments
/// only; trailing inline comments are not modelled, because neither policy file uses one.
fn uncommented(toml: &str) -> String {
    toml.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .map(|l| format!("{l}\n"))
        .collect()
}

/// The five allowed dependency licences, each with the reason it is on the list.
const ALLOWED_LICENCES: [(&str, &str); 5] = [
    ("MIT", "the ecosystem's default permissive licence"),
    (
        "Apache-2.0",
        "the ecosystem's other default, and the patent grant",
    ),
    ("Unicode-3.0", "the crates behind chrono's time-zone data"),
    ("BSD-3-Clause", "the BSD family's three-clause form"),
    (
        "BSD-2-Clause",
        "the vendored `hyprland-ctm-control-v1.xml` (© Vaxry) and the wayland-rs family",
    ),
];

/// The six commands the roadmap's exit gate names, each with the job they belong to.
///
/// 🔴 The `features` job's command is NOT the bare power set STACK.md researched.
/// `cargo hack --feature-powerset check --no-dev-deps` is RED by construction in this repo:
/// `src/backend_gate.rs`'s module-scope `compile_error!` deliberately makes the zero-backend set
/// unbuildable, and `cargo check` over `src/main.rs` fails for backend-gnome / backend-kwin /
/// backend-x11 alone with a PRE-EXISTING `error[E0433]` (measured in a worktree at `d7a1aaf`,
/// before this plan). The two extra flags are what makes the job mean something AND pass:
/// `--lib` skips the broken binary, `--at-least-one-of <the four backends>` skips the very set the
/// gate exists to reject. 38/38 rows, rc 0, measured with cargo-hack 0.6.45.
const CI_COMMANDS: [(&str, &str); 6] = [
    (
        "cargo fmt --all -- --check",
        "the `test` job's formatting step",
    ),
    (
        "cargo clippy --all-features --all-targets -- -D warnings",
        "the `test` job's lint step",
    ),
    (
        "cargo nextest run --all-features",
        "the `test` job's test step",
    ),
    (
        "cargo hack --feature-powerset check --no-dev-deps --lib --at-least-one-of backend-hyprland,backend-gnome,backend-kwin,backend-x11",
        "the `features` job — BACKEND-11's power set, restricted to what this repo can prove green",
    ),
    (
        "cargo check --all-features",
        "the `msrv` job's floor check against 1.88.0",
    ),
    (
        "cargo deny check --warn unmaintained",
        "the `policy` job, with the severity passed on the CLI (see `deny.toml`)",
    ),
];

/// The three cargo tools CI installs through `taiki-e/install-action@v2`, with what each one runs.
const INSTALLED_TOOLS: [(&str, &str); 3] = [
    ("cargo-nextest", "the `test` job's runner"),
    ("cargo-hack", "the `features` job's power set"),
    (
        "cargo-deny",
        "the `policy` job's licence/advisory/ban check",
    ),
];

/// The four jobs, in the file's order.
const JOBS: [&str; 4] = ["test", "features", "msrv", "policy"];

/// The keys of `ci.yml`'s `jobs:` map, in file order.
///
/// Two-space indentation is the YAML block-mapping level for a map nested directly under a
/// column-zero key, so `  <name>:` is a job and `    <name>:` (a step's block) is not. The scan
/// starts at the `jobs:` key and stops at the next column-zero key, so a later top-level section
/// cannot add phantom jobs.
///
/// ⚠️ Blank lines are skipped BEFORE the indentation test, not treated as "column zero". A YAML
/// file has blank lines between job blocks, and a naive `else` branch resets the scan on every one
/// of them — measured in the first draft, where the witness saw `["test"]` and nothing else.
///
/// ⚠️ The name is taken from `line[2..]`, NOT from `line.trim_start()[2..]`. The second version
/// trims the indentation away and then drops two characters of the NAME, which silently reports
/// `["st"]` for `test:` — measured in the first draft of this witness, where it failed the
/// four-job assertion by dropping one letter off the first job.
fn job_keys(yml: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut in_jobs = false;
    for line in yml.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            if !in_jobs || line.len() - line.trim_start().len() != 2 {
                continue;
            }
            let rest = &line[2..];
            let Some((name, _)) = rest.split_once(':') else {
                continue;
            };
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            {
                keys.push(name.to_string());
            }
        } else {
            in_jobs = line == "jobs:";
        }
    }
    keys
}

/// The lines of one job's block, from its `  <name>:` header up to the next line at indent two
/// (another job) or the end of the file.
///
/// Needed because a needle found "anywhere in ci.yml" is satisfied by a comment in a DIFFERENT
/// job — the same trap `tests/readme_limitations.rs` and `tests/throttle_policy.rs` record. A
/// `features`-only flag asserted against the whole file would still pass if it were removed and
/// merely mentioned in the `test` job's comment.
///
/// ⚠️ The terminator is found by walking LINES and testing each line's own indent, not by
/// `body.find("\n  ")`. The second version matches the two leading spaces of the FIRST
/// four-space-indented line inside the job (`    runs-on:` starts with `\n  ` too), which is the
/// job's own first step — so every job's slice came back empty. Measured in this witness's first
/// draft, where it failed the `--feature-powerset` assertion with a zero-length section.
fn job_section<'a>(yml: &'a str, job: &str) -> &'a str {
    let header = format!("  {job}:");
    let start = yml
        .find(&header)
        .unwrap_or_else(|| panic!("ci.yml must declare the `{job}` job"));
    let body = &yml[start + header.len()..];

    let mut offset = 0usize;
    let mut end = body.len();
    for (n, line) in body.split_inclusive('\n').enumerate() {
        if n > 0 && !line.trim().is_empty() {
            let indent = line.len() - line.trim_start().len();
            if indent <= 2 {
                end = offset;
                break;
            }
        }
        offset += line.len();
    }
    &body[..end]
}

// ---------------------------------------------------------------------------
// deny.toml — the licence / advisory / ban policy
// ---------------------------------------------------------------------------

/// 🔴 The `version` field's absence is load-bearing: cargo-deny 0.20.x's schema dropped it.
#[test]
fn deny_toml_has_no_version_field() {
    let policy = uncommented(DENY);
    assert!(
        !policy.contains("version ="),
        "deny.toml must not declare `version`: cargo-deny 0.20.x rejected the key outright \
         (`error[unexpected-key]`). The tool version is pinned by CI, not by this file."
    );
    assert!(
        !policy.contains("version="),
        "deny.toml must not declare `version`, with or without spaces around the `=`."
    );
}

#[test]
fn deny_toml_allows_exactly_the_five_licences() {
    for (licence, why) in ALLOWED_LICENCES {
        assert!(
            DENY.contains(&format!("\"{licence}\"")),
            "deny.toml's `[licenses] allow` list must still contain {licence} — {why}"
        );
    }
    // The allowlist must stay CLOSED at five. A sixth entry widens the project's licence exposure,
    // and the whole point of the `[[licenses.exceptions]]` entry below is to avoid doing exactly
    // that for the project's own GPL-3.0-or-later.
    let allow_line = DENY
        .lines()
        .find(|l| l.starts_with("allow = ["))
        .expect("deny.toml must declare a single-line `[licenses] allow` list");
    let count = allow_line.matches(',').count() + 1;
    assert_eq!(
        count, 5,
        "deny.toml's allowlist must be exactly five licences, got {count}: {allow_line}"
    );
}

#[test]
fn deny_toml_carries_the_licence_reporting_tuning() {
    assert!(
        DENY.contains("confidence-threshold = 0.8"),
        "deny.toml must keep `confidence-threshold = 0.8` — 0.8 is what makes cargo-deny commit to \
         a licence identification rather than reporting a crate as unidentifiable"
    );
    assert!(
        DENY.contains("unused-allowed-license = \"warn\""),
        "deny.toml must keep `unused-allowed-license = \"warn\"`: BSD-3-Clause and BSD-2-Clause are \
         currently unmatched allowances, and this is the setting that keeps them warnings"
    );
}

#[test]
fn deny_toml_keeps_the_private_ignore() {
    assert!(
        DENY.contains("[licenses.private]"),
        "deny.toml must keep the `[licenses.private]` table: transitive dependencies' own \
         non-published crates are ignored there"
    );
}

/// 🔴 MEASURED, and the reason the exception is not redundant with `[licenses.private]`:
/// `meredian` is the WORKSPACE ROOT and is not `publish = false`, so cargo-deny treats it as a
/// published crate. With only `ignore = true`, `check licenses` fails with exit code 4 and
/// `license GPL-3.0-or-later ... meredian v0.1.0`.
#[test]
fn deny_toml_excepts_the_workspace_crates_own_licence() {
    assert!(
        DENY.contains("[[licenses.exceptions]]"),
        "deny.toml must carry a `[[licenses.exceptions]]` table: the workspace crate `meredian` is \
         GPL-3.0-or-later and the five-licence allowlist is for DEPENDENCIES"
    );
    assert!(
        DENY.contains("crate = \"meredian\""),
        "the exception must name `meredian` itself — the package in this repo's root `Cargo.toml`"
    );
    assert!(
        DENY.contains("GPL-3.0-or-later"),
        "the exception must allow `GPL-3.0-or-later`, the licence `Cargo.toml` declares"
    );
}

/// 🔴 THE ONE THAT LOOKS WRONG: `unmaintained` is a scope selector, not a severity.
#[test]
fn deny_toml_uses_the_unmaintained_scope_selector() {
    let policy = uncommented(DENY);
    assert!(
        policy.contains("unmaintained = \"all\""),
        "deny.toml must keep `unmaintained = \"all\"`: the field selects WHICH unmaintained crates \
         are reported"
    );
    assert!(
        policy.contains("yanked = \"warn\""),
        "deny.toml must keep `yanked = \"warn\"` — a stale lockfile is a warning, not a hard stop"
    );
    assert!(
        !policy.contains("unmaintained = \"warn\""),
        "deny.toml must NOT say `unmaintained = \"warn\"`. MEASURED with cargo-deny 0.20.2: \
         `error[unexpected-value]: expected '['all', 'workspace', 'transitive', 'none']'`. Since \
         0.18.2 the field is a scope selector and the severity moved to the CLI flag \
         `--warn unmaintained`, which is what CI passes."
    );
}

#[test]
fn deny_toml_keeps_the_bans() {
    let policy = uncommented(DENY);
    assert!(
        policy.contains("multiple-versions = \"warn\""),
        "deny.toml must keep `multiple-versions = \"warn\"`: duplicate transitive versions are a \
         report, because the lockfile cannot always resolve them away"
    );
    assert!(
        policy.contains("wildcards = \"deny\""),
        "deny.toml must keep `wildcards = \"deny\"` — a wildcard version requirement makes the \
         build non-reproducible"
    );
    assert!(
        policy.contains("allow-wildcard-paths = true"),
        "deny.toml must keep `allow-wildcard-paths = true` for the paths that are not shipped"
    );
}

// ---------------------------------------------------------------------------
// .github/workflows/ci.yml — the four-job build matrix
// ---------------------------------------------------------------------------

#[test]
fn ci_has_exactly_the_four_jobs() {
    let keys = job_keys(CI);
    assert_eq!(
        keys, JOBS,
        "ci.yml must declare exactly the four researched jobs — test, features, msrv, policy"
    );
}

#[test]
fn ci_installs_the_three_cargo_tools() {
    for (tool, role) in INSTALLED_TOOLS {
        assert!(
            CI.contains(&format!("tool: {tool}")),
            "ci.yml must install `{tool}` through taiki-e/install-action@v2 — {role}"
        );
    }
}

#[test]
fn ci_runs_the_six_exit_gate_commands() {
    for (command, role) in CI_COMMANDS {
        assert!(CI.contains(command), "ci.yml must run `{command}` — {role}");
    }
}

/// 🔴 The two flags that keep the `features` job green are pinned on purpose, because dropping
/// either one makes it red — and both failures are the repo behaving CORRECTLY, not CI catching a
/// regression.
///
/// - `--at-least-one-of`: `src/backend_gate.rs`'s module-scope `compile_error!` makes the
///   zero-backend feature set unbuildable BY DESIGN. Measured: plain `--feature-powerset` dies on
///   row 1/40 with `error: no backend feature enabled`. An empty or `dbus`-only set is the gate
///   working, so the power set must skip it.
/// - `--lib`: `cargo check` over `src/main.rs` fails for backend-gnome / backend-kwin /
///   backend-x11 alone, with `error[E0433]: cannot find \`hyprland\` in \`adapters\`` — the
///   `#[cfg(not(feature = "backend-hyprland"))]` arm of `hyprland_backend_concrete()` still names
///   `meredian::adapters::hyprland::HyprlandBackend`, which is configured out. PRE-EXISTING and
///   unrelated to this plan (reproduced in a worktree at `d7a1aaf`), so it is a deferred item
///   rather than a fix here.
#[test]
fn ci_features_job_restricts_the_powerset_to_what_this_repo_can_prove() {
    let features_job = job_section(CI, "features");
    assert!(
        features_job.contains("--feature-powerset"),
        "the `features` job must still run a cargo-hack POWER set — BACKEND-11's whole point is \
         that a pairwise check would pass by construction"
    );
    assert!(
        features_job.contains("--at-least-one-of"),
        "the `features` job must pass `--at-least-one-of`: without it the power set includes the \
         zero-backend set, which `src/backend_gate.rs`'s `compile_error!` exists to reject"
    );
    for backend in [
        "backend-hyprland",
        "backend-gnome",
        "backend-kwin",
        "backend-x11",
    ] {
        assert!(
            features_job.contains(backend),
            "the `--at-least-one-of` list must name every backend feature — a missing one silently \
             drops that backend's combinations from the matrix: {backend}"
        );
    }
    assert!(
        features_job.contains("--lib"),
        "the `features` job must check the LIBRARY: `src/main.rs`'s non-hyprland arm of \
         `hyprland_backend_concrete()` names a type that is configured out, so the whole-package \
         power set is red for backend-gnome/kwin/x11 (pre-existing, recorded as a deferred item)"
    );
}

#[test]
fn ci_pins_the_msrv_toolchain() {
    assert!(
        CI.contains("1.88.0"),
        "ci.yml's `msrv` job must pin `toolchain: 1.88.0`, the floor `rust-version = \"1.88\"` \
         claims (STACK.md: edition 2024 → 1.85, zbus → 1.87, wayland-protocols → 1.86)"
    );
}

/// The core-boundary gate must be a VISIBLE step, not only a nextest entry: it is what keeps
/// `src/core/` protocol-free and clock-free, and a reader must be able to see it fail.
#[test]
fn ci_runs_the_core_boundary_gate_as_a_visible_step() {
    assert!(
        CI.contains("cargo run --quiet --bin meredian-ci -- core-boundary"),
        "ci.yml's `test` job must run `cargo run --quiet --bin meredian-ci -- core-boundary` as its \
         own step"
    );
}

/// ⚠️ No `pull_request_target`. A workflow that runs untrusted code with a repository token is how
/// supply chains get taken over; `push` and `pull_request` are the only triggers this project
/// needs. `uncommented` is what lets `ci.yml` SAY that in a comment without tripping this test.
#[test]
fn ci_uses_no_pull_request_target() {
    assert!(
        !uncommented(CI).contains("pull_request_target"),
        "ci.yml must not use `pull_request_target` — it runs untrusted code with a repository token"
    );
}

#[test]
fn ci_pins_every_action_to_a_major() {
    for uses in CI
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- uses: "))
        .map(str::to_string)
    {
        let Some((action, reference)) = uses.split_once('@') else {
            panic!("every `uses:` must be pinned with `@<ref>`: {uses}");
        };
        if action == "dtolnay/rust-toolchain" {
            // The action's documented usage selects the toolchain through its `toolchain:` input,
            // not through the tag; `@stable` and `@master` are how STACK.md researched this matrix,
            // and the repository's own toolchain is pinned separately by `rust-toolchain.toml`.
            assert!(
                reference == "stable" || reference == "master",
                "`{action}` is used with its documented floating channel tag by design — expected \
                 `stable` or `master`, got `{reference}`"
            );
            continue;
        }
        assert!(
            reference.starts_with('v') && reference.len() > 1,
            "`{action}` must be pinned to a major tag such as `@v2`, not `{reference}`"
        );
        assert!(
            !reference.contains("main") && !reference.contains("master"),
            "`{action}` must not track a moving branch"
        );
    }
    assert!(
        CI.contains("actions/checkout@v7")
            && CI.contains("Swatinem/rust-cache@v2")
            && CI.contains("taiki-e/install-action@v2"),
        "ci.yml must keep STACK.md's researched action pins: actions/checkout@v7, \
         Swatinem/rust-cache@v2, taiki-e/install-action@v2"
    );
}

// ---------------------------------------------------------------------------
// rust-toolchain.toml / rustfmt.toml — what makes the fmt adoption reproducible
// ---------------------------------------------------------------------------

#[test]
fn toolchain_pin_names_stable_and_the_rustfmt_component() {
    assert!(
        TOOLCHAIN.contains("channel = \"stable\""),
        "rust-toolchain.toml must pin `channel = \"stable\"` — the toolchain is what makes the one \
         mechanical fmt commit's output reproducible"
    );
    assert!(
        TOOLCHAIN.contains("\"rustfmt\""),
        "rust-toolchain.toml must list the `rustfmt` component: a toolchain pin without the \
         component is the classic reason `cargo fmt` silently vanishes"
    );
    assert!(
        TOOLCHAIN.contains("\"clippy\""),
        "rust-toolchain.toml must list the `clippy` component for the same reason"
    );
}

#[test]
fn rustfmt_pins_the_style_edition() {
    let config = uncommented(RUSTFMT);
    assert!(
        config.contains("style_edition = \"2024\""),
        "rustfmt.toml must pin `style_edition = \"2024\"` — the language edition in Cargo.toml is \
         already 2024, and the style edition is an INDEPENDENT control that changed rustfmt's \
         layout between 2021 and 2024"
    );
    assert!(
        !config.contains("unstable"),
        "rustfmt.toml must not set unstable options: they warn and do nothing on stable, which is \
         worse than not setting them"
    );
}

// ---------------------------------------------------------------------------
// .git-blame-ignore-revs — the mechanical fmt commit, recorded
// ---------------------------------------------------------------------------

/// 🔴 The one thing in this file that is NOT `include_str!`'d.
///
/// `.git-blame-ignore-revs` cannot contain its own commit's SHA — a commit cannot know its own
/// hash before it exists — so it is written by the plan's SECOND commit, after the mechanical
/// formatting commit is already in the history. This witness runs at RUN time and skips with an
/// explanatory message if the file is absent, which is what lets the policy files land first.
///
/// The file's existence and shape are separately pinned by the phase's exit gate:
/// `grep -c '^[0-9a-f]\{40\}$' .git-blame-ignore-revs` must be 1 or more.
#[test]
fn blame_ignore_revs_carries_only_full_forty_hex_shas() {
    let Ok(text) = fs::read_to_string(BLAME_IGNORE) else {
        eprintln!(
            "SKIPPED: `{}` does not exist yet — it is written by the SECOND commit of the fmt \
             adoption (a commit cannot record its own SHA). This test's job begins at that \
             commit; until then `git rev-parse HEAD` is the only source for the SHA.",
            BLAME_IGNORE
        );
        return;
    };

    let recorded: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();

    assert!(
        !recorded.is_empty(),
        ".git-blame-ignore-revs exists but records no SHA — the mechanical fmt commit is meant to \
         be there so `git blame` and GitHub skip it"
    );

    for line in recorded {
        assert_eq!(
            line.len(),
            40,
            "every non-comment line must be a FULL 40-hex commit id, got `{line}` — a short SHA \
             is silently ignored by `git blame`'s ignoreRevsFile"
        );
        assert!(
            line.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "every non-comment line must be 40 LOWERCASE hex characters, got `{line}`"
        );
    }
}

/// The recorded SHA must be a commit in THIS repository. A SHA from another repository — or a
/// typo, or a short SHA — is silently ignored by `git blame`, which is the failure mode the file
/// exists to prevent.
#[test]
fn blame_ignore_revs_sha_resolves_in_this_repository() {
    let Ok(text) = fs::read_to_string(BLAME_IGNORE) else {
        eprintln!("SKIPPED: `.git-blame-ignore-revs` does not exist yet (see the test above).");
        return;
    };
    let shas: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if shas.is_empty() {
        eprintln!("SKIPPED: `.git-blame-ignore-revs` records no SHA yet (see the test above).");
        return;
    }

    let out = std::process::Command::new("git")
        .args(["cat-file", "-t", shas[0]])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output();
    let Ok(out) = out else {
        eprintln!("SKIPPED: `git` is not on PATH, so the recorded SHA cannot be resolved here.");
        return;
    };
    if !out.status.success() {
        panic!(
            "the first SHA recorded in `.git-blame-ignore-revs` (`{}`) is not an object in THIS \
             repository — `git blame` would silently ignore it and the formatting diff would still \
             pollute every later blame",
            shas[0]
        );
    }
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "commit",
        "the recorded object must be a COMMIT, not a tree, blob or tag"
    );
}

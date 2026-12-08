//! BACKEND-2's second named reporting surface, exercised against the **binary**.
//!
//! An integration test rather than a unit test, for the same reason `tests/probe_cli.rs` is one:
//! it is the *process* contract. A library that formats a correct string proves nothing if the
//! dispatcher never reaches it — which is precisely how BACKEND-2's `meredian status` clause went
//! undelivered for a whole phase while every unit test stayed green.
//!
//! # TWO CONSTRAINTS REUSED FROM `tests/probe_cli.rs`
//!
//! 1. `CARGO_BIN_EXE_meredian` is the **bin-target name exactly as-is** (`meredian`, not
//!    `CARGO_CRATE_NAME`, which would strip the hyphen), and that variable is set **only** for
//!    integration tests and benchmarks — which is the whole reason this file lives under `tests/`.
//!    `.code()` is used, never `ExitStatusExt::exit_code()`, so the suite stays portable.
//! 2. **Live tests need a real session; they fail loudly when one exists.** CI has
//!    `XDG_RUNTIME_DIR` but no compositor, so the live tests below key off `WAYLAND_DISPLAY` and
//!    print a SKIP notice when it is absent. The headless contract is still asserted for real by
//!    `status_without_a_wayland_environment_exits_four`, which removes the environment for real.
//!    Where a session exists, `.planning/gsd-autonomous-needs-human.md` §4 applies: *"let an
//!    unreachable-backend test fail loudly rather than being skipped or marked passed without
//!    evidence."*
//!
//! # THE ASSERTION SHAPE IS THE POINT OF TWO OF THESE TESTS
//!
//! The usage arm and a gutted `status` both exit **2**, so an exit-code assertion passes on the
//! very mutant `status_is_a_dispatched_subcommand_not_a_usage_error` exists to kill. That test
//! therefore asserts on **stdout content**. This is the 02-04 lesson (`cmp` proves a file changed,
//! not that a manipulation means what its label claims) applied to exit codes.

use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_meredian")
}

fn run(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn meredian")
}

/// `DISPLAY` goes too, so a future heuristic cannot accidentally find a "session" through XWayland.
fn run_without_wayland_env(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .output()
        .expect("spawn meredian with no Wayland env")
}

/// A session with **only** `XDG_RUNTIME_DIR` set.
///
/// This shape is what tells "the gate accepts either variable" apart from "the gate accepts the
/// first one it looks at". See the long comment in
/// `status_without_a_wayland_environment_exits_four` for why the plan's version of that test could
/// not tell them apart.
fn run_with_runtime_dir_only(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XDG_RUNTIME_DIR", "/run/user/0")
        .output()
        .expect("spawn meredian with only XDG_RUNTIME_DIR")
}

fn code(out: &Output) -> i32 {
    out.status
        .code()
        .expect("the binary exited via a code, not a signal")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A real Wayland session, not merely a runtime directory. CI has `XDG_RUNTIME_DIR` but no
/// compositor; `status_without_a_wayland_environment_exits_four` covers that shape explicitly.
fn live_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// BACKEND-2's clause is "`meredian status`" — a named, dispatched subcommand.
///
/// \u26a0\ufe0f Asserts **stdout content**, never the exit code: the usage arm also exits 2, so an
/// exit-code assertion here would pass on a binary whose `status` was replaced by a usage error.
/// The stdout assertions do the work; the stderr assertion is the belt to that braces, because the
/// usage arm's one distinguishing behaviour IS that it writes to stderr.
#[test]
fn status_is_a_dispatched_subcommand_not_a_usage_error() {
    let out = run(&["status"]);
    let text = stdout(&out);
    let err = stderr(&out);
    assert!(
        text.contains("compositor:"),
        "status must report on stdout, not be a usage error: {text:?}"
    );
    assert!(
        text.contains("capability:"),
        "status must report a capability: {text:?}"
    );
    assert!(
        !err.contains("usage:"),
        "a dispatched subcommand must not print usage on stderr: {err}"
    );
}

fn capability_line(text: &str) -> String {
    text.lines()
        .find(|l| l.starts_with("capability:"))
        .unwrap_or_else(|| panic!("no `capability:` line in {text:?}"))
        .to_string()
}

/// \u26a0\ufe0f **Secondary** to the unit test `status_render_prints_the_capability_it_was_given`.
///
/// On niri both binaries say `None`, so a renderer hardcoded to `None` passes this test. It is kept
/// because it checks something the unit test cannot — that the binary really routes both surfaces
/// through the same formatter — and it must never be promoted to the primary check. The primary
/// check is the unit test, because it is the only one that can see a non-`None` capability at all.
#[test]
fn status_and_probe_report_the_same_capability() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: this test needs a Wayland session; see the module doc");
        return;
    }
    let status_cap = capability_line(&stdout(&run(&["status"])));
    let probe_cap = capability_line(&stdout(&run(&["probe"])));
    assert_eq!(
        status_cap, probe_cap,
        "both surfaces print the same string from the same function; if they differ, one of them \
         has been re-implemented"
    );
}

/// ⚠️ THE observer B3 asked for: `02-07-SUMMARY.md:56` delivers "status and probe cannot disagree,
/// sharing one `exit_for`" **in prose**, and nothing watched it. Mutating `run_status`'s final
/// `exit_for` to `ExitCode::SUCCESS` left the whole suite green — instance #15 of this project's
/// defect class. Modelled on `probe_cli.rs:273`, which is the sibling that already reads a verdict
/// out of stdout and only then trusts an exit code.
///
/// ⚠️ **AGREEMENT, never a literal.** Both are 2 on niri today. `assert_eq!(…, 2)` would pass on a
/// binary where BOTH sides were wrong in the same direction, which is the wire-neutral-mutant
/// mistake recorded in 02-03 and restated in the M11 disclosure. The property under test is that
/// the two surfaces cannot diverge, and only a comparison can fail when one of them does.
///
/// ⚠️ **The branch is load-bearing, not decorative.** A run that stops at the environment gate exits
/// **4 with an empty stdout** — `status_without_a_wayland_environment_exits_four` pins exactly that.
/// So without this guard a broken session would have both surfaces "agree" on 4 while having
/// answered nothing at all, and the test would report success by not measuring anything.
#[test]
fn status_and_probe_agree_on_the_exit_code() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: this test needs a Wayland session; see the module doc");
        return;
    }
    let status_out = run(&["status"]);
    let probe_out = run(&["probe"]);
    let status_text = stdout(&status_out);
    let probe_text = stdout(&probe_out);

    // ⚠️ The assertion lives INSIDE the branch stdout justifies, not beside the other three
    // `code(` assertions in this file — those are all env-gate or `--help` cases that never reach a
    // live session, so none of them can witness a live divergence.
    if !status_text.is_empty() && !probe_text.is_empty() {
        // The stdout half, reusing the ONE parser that already exists. A second one here would
        // recreate the very duplication `status_and_probe_report_the_same_capability` forbids, and
        // it is the precondition for comparing codes: two runs that disagree about the capability
        // are answering different questions.
        assert_eq!(
            capability_line(&status_text),
            capability_line(&probe_text),
            "both surfaces print the same string from the same function; if they differ, one of \
             them has been re-implemented\nstatus stdout:\n{status_text}\nprobe stdout:\n{probe_text}"
        );
        assert_eq!(
            code(&status_out),
            code(&probe_out),
            "`run_status` and `run_probe` share ONE `exit_for`, so on a single session they cannot \
             return different codes.\nstatus stdout:\n{status_text}\nprobe stdout:\n{probe_text}"
        );
    } else {
        panic!(
            "a live session must produce a report from BOTH surfaces. An empty stdout means one of \
             them stopped before rendering — its exit code would be the environment error 4, not a \
             capability verdict, so agreement between the two would be meaningless.\nstatus \
             stdout: {status_text:?}\nstatus stderr: {}\nprobe stdout: {probe_text:?}\nprobe \
             stderr: {}",
            stderr(&status_out),
            stderr(&probe_out)
        );
    }
}

/// A compositor WITH a write path reports `available`; a probe-only one carries a reason longer
/// than the word.
///
/// ⚠️ 08-02: **on this host the answer is now `available`, and the assertion had to grow a branch
/// for it.** Before the niri tier every kind reached `probe only`, so a reason-length check was
/// the whole test. niri genuinely has a write path (D9), so the honest form is the pair: `available`
/// stated verbatim, or a reason longer than the bare word. The `available` branch is not weaker
/// than the reason one — it is pinned to the exact literal, which a wording drift cannot satisfy.
#[test]
fn status_reports_the_compositor_and_a_write_path_reason() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: this test needs a Wayland session; see the module doc");
        return;
    }
    let text = stdout(&run(&["status"]));
    assert!(text.contains("compositor:"), "{text}");
    let line = text
        .lines()
        .find(|l| l.starts_with("write path:"))
        .unwrap_or_else(|| panic!("no `write path:` line in {text:?}"));
    let reason = line.trim_start_matches("write path:").trim();
    if reason == "available" {
        // Hyprland or niri: a real write path, reported as exactly that.
        assert_eq!(line.trim(), "write path: available");
    } else {
        assert!(
            !reason.is_empty(),
            "the write-path line must say something: {line:?}"
        );
        assert!(
            reason.len() > "probe only".len(),
            "a probe-only path must carry its reason, not just the word; got {line:?}"
        );
    }
}

/// ⚠️ **STRENGTHENED beyond the plan's text, and deliberately so.** The plan named mutation M13
/// — gating on `WAYLAND_DISPLAY` alone instead of the application's OR gate — as something
/// this test "must turn red". It cannot: this test removes **both** variables, so a
/// `WAYLAND_DISPLAY`-only gate exits 4 here exactly as the OR gate does. The half of the OR that
/// distinguishes them is a session with `XDG_RUNTIME_DIR` and **no** `WAYLAND_DISPLAY`, and that is
/// what the second half of this test asserts. Nothing was weakened; the assertion that can tell
/// the two gates apart was added. (`live_wayland_session()` now only gates the live tests; this
/// test does not use it.)
#[test]
fn status_without_a_wayland_environment_exits_four() {
    let out = run_without_wayland_env(&["status"]);
    let err = stderr(&out);
    assert_eq!(code(&out), 4, "a broken environment is 4, not 2: {err}");
    assert!(
        err.contains("WAYLAND_DISPLAY") || err.contains("XDG_RUNTIME_DIR"),
        "the message must name the environment problem: {err}"
    );
    // ⚠️ NOT `!err.contains("capability")`: the message correctly reads "not a missing
    // capability", so substring-matching that word asserts the OPPOSITE of the intent. The honest
    // form of "this is an environment error, not a capability answer" is that **no report was
    // rendered at all** — an environment error has no capability verdict to print.
    assert!(
        stdout(&out).is_empty(),
        "an environment error renders no report; stdout was {:?}",
        stdout(&out)
    );
    assert!(
        !stdout(&out).contains("capability:"),
        "no capability verdict may be printed on this path: {:?}",
        stdout(&out)
    );

    // The OR-property. `XDG_RUNTIME_DIR` alone satisfies the application's OR gate, so this must NOT
    // be an environment error. A `WAYLAND_DISPLAY`-only gate exits 4 and fails exactly here.
    let only = run_with_runtime_dir_only(&["status"]);
    assert_ne!(
        code(&only),
        4,
        "XDG_RUNTIME_DIR alone satisfies the gate, so this is not a broken environment: {}",
        stderr(&only)
    );
}

#[test]
fn usage_lists_the_status_subcommand() {
    let out = run(&["--help"]);
    let text = stdout(&out);
    assert!(
        text.contains("meredian status"),
        "BACKEND-2 names a `status` surface; {text}"
    );
    assert_eq!(code(&out), 0, "--help is a success: {}", stderr(&out));
}

/// 🔴 07-04 / D7-6 — **THE TEXT FORM MUST SAY THAT IT DOES NOT KNOW WHAT IT DOES NOT KNOW.**
///
/// `meredian status` is a LOCAL assembler: it reads the config file, the location cache and the
/// compositor, and it never contacts the daemon. 07-03 extended `Status()` from five keys to EIGHT,
/// and the three new ones are all daemon state — so this surface carried none of them and said
/// nothing about their absence. A user who typed `status` and got a complete-looking report had no
/// way to learn that the honesty half of the interface was one flag away. The unit witness for this
/// is `src/status.rs::the_text_form_names_the_daemon_keys_it_cannot_answer`; this one is the
/// PROCESS-level check that the shipped binary really prints it.
///
/// ⚠️ **It does NOT assert a value for the three keys, and that is the point.** A `desired:` line
/// with `n/a` in it would read like a measurement of zero — the silent omission in a new shape.
/// What must appear is the SENTENCE naming the keys and the command that answers, and what must
/// NOT appear is any `desired:`/`applied:`/`verified:` line.
#[test]
fn the_text_form_of_status_names_the_daemon_keys_it_does_not_report() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: this test needs a Wayland session; see the module doc");
        return;
    }
    let out = run(&["status"]);
    let text = stdout(&out);
    assert!(
        text.contains("compositor:"),
        "the report must still be the report: {text}"
    );

    // The sentence, from the shipped constant — not a copy in this file.
    assert!(
        text.contains(meredian::status::DAEMON_NOT_CONTACTED_LINE.trim_end()),
        "the TEXT form must state plainly that it never contacted the daemon: {text}"
    );
    for key in ["desired", "applied", "verified"] {
        assert!(text.contains(key), "the sentence must name `{key}`: {text}");
        let label = format!("{key}:");
        assert!(
            !text.lines().any(|l| l.starts_with(&label)),
            "this surface has no daemon to read, so it must not render a `{label}` value line"
        );
    }
    assert!(
        text.contains("--json"),
        "and it must name the reader that answers: {text}"
    );

    // The exit code is unchanged: adding a line to a report is not a change to the verdict.
    assert_eq!(
        code(&out),
        code(&run(&["probe"])),
        "status and probe share ONE exit mapping"
    );
}

/// Two runs of the same session must produce byte-identical stdout.
///
/// \u26a0\ufe0f If this ever fails, the cause is a **nondeterministic signal in the rendered
/// report** — and the fix is to drop that signal from the status output, never to weaken or delete
/// this test. `status::signal_lines` is deliberately built from two presence/absence facts and
/// carries **no count** for exactly this reason: `detect.rs`'s `[dbus] … 84 names …` evidence line
/// changes whenever any process joins the session bus, and 02-05's own report of it is what made
/// that measurable.
#[test]
fn status_output_is_identical_across_two_invocations() {
    if !live_wayland_session() {
        eprintln!("SKIPPING LIVE: this test needs a Wayland session; see the module doc");
        return;
    }
    let first = stdout(&run(&["status"]));
    let second = stdout(&run(&["status"]));
    assert_eq!(
        first, second,
        "two runs of one session must render identically; a difference means something \
         nondeterministic reached the report"
    );
}

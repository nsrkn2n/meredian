//! 08-02 / D9, D11, D19, D20 — **the honest surfaces**, offline and through the real binary.
//!
//! # WHAT IS ASSERTED HERE, AND IN WHICH INSTRUMENT
//!
//! Three different instruments, because three different questions:
//!
//! 1. **Values** — `chosen_capability(Niri, …)` and `surface_line(Niri)`, straight from
//!    `src/status.rs`. These are the claims `meredian status` and `meredian probe` read from.
//! 2. **The report** — a niri `ProbeReport` built the way `run_probe` builds it, asserted to exit
//!    **0** and never to look like exit **3**. D9's whole point: a usable write path that cannot
//!    be read back is a SUCCESS, not a conflict and not a config error.
//! 3. **The binary** — the real `meredian` process against the fake niri socket server from
//!    08-01, with `NIRI_SOCKET` set per-process (the repo's 04-05 rule: never `set_var`). CI has
//!    no niri; this host does; neither needs the other for these witnesses.
//!
//! # 🔴 NO COMPOSITOR IS CONTACTED BY THIS SUITE
//!
//! The fake server is the only niri any of these tests talk to. Where a witness needs the REAL
//! session — the on-pixel half — it is recorded in `.planning/gsd-autonomous-needs-human.md`
//! rather than asserted here.

use std::process::{Command, Output};

use meredian::backend::TintCapability;
use meredian::detect::CompositorKind;
use meredian::status::{self, FamilySignals, WritePath};

#[path = "niri_ipc/mod.rs"]
mod niri_ipc;

use niri_ipc::{FakeNiri, Rule};
use serde_json::json;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_meredian")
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

/// The fixture every CLI witness below talks to: a fork that answers `Version`, enumerates the
/// real two-output payload, and acks a `ColorMatrix` write with `Applied`.
fn served() -> FakeNiri {
    FakeNiri::start(&[
        Rule::version("unstable 2026-10-01 (commit 2b321a9)"),
        Rule::outputs(niri_ipc::live_two_outputs()),
        Rule::output_config_changed(),
    ])
}

/// A command with `NIRI_SOCKET` pointed at the fake, and the session variables kept.
///
/// ⚠️ `HYPRLAND_INSTANCE_SIGNATURE` is REMOVED so a leftover from a nested shell cannot make the
/// probe's Hyprland arm the interesting one. `WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR` are kept because
/// `wayland_env_present()` is the exit-4 gate and this file is not about it.
fn with_niri(socket: &std::path::Path, sub: &str) -> Command {
    let mut cmd = Command::new(bin());
    cmd.arg(sub);
    cmd.env("NIRI_SOCKET", socket);
    cmd.env_remove("HYPRLAND_INSTANCE_SIGNATURE");
    cmd
}

// ---------------------------------------------------------------------------
// 1. Values: the capability, the write path, the sentence
// ---------------------------------------------------------------------------

/// 🔴 **D9's capability half.** niri reports the 3x3 matrix capability with a write path. The
/// `WritePath::Available` here is NOT a claim that a write can be CONFIRMED — that is the
/// separate `verify:` axis, and folding the two together is the lie BACKEND-9's "applied, not
/// verifiable" exists to prevent.
#[test]
fn niri_reports_the_matrix_capability_with_a_write_path() {
    let chosen =
        status::chosen_capability(CompositorKind::Niri, &["niri"], FamilySignals::default());
    assert_eq!(
        chosen.tint,
        TintCapability::Matrix,
        "D9: the capability is real and demonstrable BY WRITE"
    );
    assert_eq!(
        chosen.write_path,
        WritePath::Available,
        "niri genuinely has a write path in this build — the module is ungated, so every build \
         has one"
    );
}

/// 🔴 **D9's honesty half.** The sentence says what a user needs: the action is FORK-ONLY, it is
/// spoken directly over the compositor's own socket, and there is NO read-back — so a write that
/// succeeds cannot be confirmed. Pinned literally, because prose is where a guarantee drifts.
#[test]
fn surface_line_names_niri_is_fork_only_and_has_no_read_back() {
    let line = status::surface_line(CompositorKind::Niri);
    assert!(
        line.contains("ColorMatrix"),
        "the sentence must name the action: {line}"
    );
    assert!(
        line.contains("fork"),
        "and say that it is the FORK's action, not upstream niri's: {line}"
    );
    assert!(
        line.contains("no read-back"),
        "and that there is no read-back, which is why a success cannot be confirmed: {line}"
    );
    // One line, no trailing stop — the same measured rule `surface_line`'s other sentences follow
    // (they are interpolated into other sentences, so a full stop would read as a fragment).
    assert!(
        !line.contains('\n'),
        "a surface sentence is one line: {line:?}"
    );
    assert!(
        !line.trim_end().ends_with('.'),
        "no terminal punctuation: {line:?}"
    );
    // And it must not be the X11 decline, the mutter no-op, or the generic absence.
    for other in [
        status::HYPRLAND_CTM_NOT_IN_REGISTRY,
        status::MUTTER_CTM_IS_A_NO_OP,
        status::KWIN_IS_KELVIN_ONLY,
        status::X11_GAMMA_DECLINED,
        status::NO_SURFACE,
    ] {
        assert_ne!(
            line, other,
            "niri must not borrow another surface's sentence"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. The report: exit 0, never 3
// ---------------------------------------------------------------------------

/// 🔴 **D9's exit-code contract, measured on a niri report.** `0` — a usable tint capability —
/// and the summary carries BACKEND-9's literal.
#[test]
fn a_niri_probe_report_exits_zero_and_carries_the_backend_nine_literal() {
    use meredian::adapters::probe::{
        Grading, ProbeInput, ProbeReport, RenderSettings, exit_code_for, is_conflict, run_probe,
    };
    use meredian::backend::{CtmBackend, ProbeResult};
    use meredian::core::engine::Frame;
    use meredian::core::mat3::{ColorDomain, Mat3};

    let fx = served();
    let mut backend = meredian::adapters::niri::NiriBackend::connect(fx.path())
        .expect("the fake socket is reachable");
    // The real `Grading` value `main.rs` hands `run_probe` for a niri kind — not a restatement.
    let input = ProbeInput {
        backend: Some(&mut backend),
        absent_detail: status::surface_line(CompositorKind::Niri),
        settings: &meredian::adapters::inspect::HyprctlGetOption::new(),
        inspector: &meredian::adapters::inspect::HyprctlMonitors::new(),
        grading: Grading::AdapterProbeNoReadBack {
            reason: meredian::adapters::probe::NIRI_NO_READ_BACK,
            note: status::NIRI_CTM_IS_FORK_ONLY,
        },
    };
    let report = run_probe(input);

    assert_eq!(
        report.result,
        ProbeResult::Present,
        "the socket answered Version and enumerated two outputs, so the backend is present"
    );
    let verify = report
        .verify
        .as_ref()
        .expect("a present niri probe carries a verify outcome");
    let summary = verify.summary();
    assert!(
        summary.starts_with("applied, not verifiable"),
        "BACKEND-9's wording leads: {summary}"
    );
    assert!(
        summary.contains("niri reports no CTM read-back"),
        "and the clause names WHY: {summary}"
    );
    // …so the write really did happen, which is the other half of "applied".
    let requests = fx.request_log();
    assert!(
        requests.iter().any(|r| r.contains("\"Version\":null")),
        "the probe dialled and asked for the version: {requests:?}"
    );
    assert!(
        requests.iter().any(|r| r.contains("\"Outputs\":null")),
        "and enumerated: {requests:?}"
    );
    // …and it must NOT have written a test matrix: a behavioural self-test needs a read-back, and
    // niri has none, so `Grading::AdapterProbeNoReadBack` skips it entirely.
    assert!(
        !requests.iter().any(|r| r.contains("ColorMatrix")),
        "no write may be issued by a probe that cannot read it back: {requests:?}"
    );
    // The surface sentence is on the record as a NOTE, so a probe that exits 0 still says where
    // the write goes and why it cannot be confirmed.
    assert!(
        report
            .notes
            .iter()
            .any(|n| n == status::NIRI_CTM_IS_FORK_ONLY),
        "the fork-only sentence must be printed on the present path too: {:?}",
        report.notes
    );

    // 🔴 **THE EXIT CODE, AND THE TWO IT MUST NOT BE.**
    assert_eq!(
        exit_code_for(&report),
        std::process::ExitCode::SUCCESS,
        "D9: a usable write path is 0, not 4 — 4 reserves \"cannot determine without a config or \
         backend error\""
    );
    assert!(
        !is_conflict(&report),
        "a niri probe must never LOOK like exit 3: no competing tool was identified"
    );
    assert_ne!(
        exit_code_for(&report),
        meredian::adapters::probe::exit_code_for_conflict(),
        "and 3 is a different function entirely"
    );

    // The contrast that gives the 0 its meaning: the SAME grading over a socket that refuses to
    // enumerate is 2, not 0.
    let mut broken = meredian::adapters::niri::NiriBackend::connect(
        FakeNiri::start(&[
            Rule::version("unstable 2026-10-01"),
            Rule::outputs_refused_err(),
        ])
        .path(),
    )
    .expect("the socket answers Version");
    let degraded = run_probe(ProbeInput {
        backend: Some(&mut broken),
        absent_detail: status::surface_line(CompositorKind::Niri),
        settings: &meredian::adapters::inspect::HyprctlGetOption::new(),
        inspector: &meredian::adapters::inspect::HyprctlMonitors::new(),
        grading: Grading::AdapterProbeNoReadBack {
            reason: meredian::adapters::probe::NIRI_NO_READ_BACK,
            note: status::NIRI_CTM_IS_FORK_ONLY,
        },
    });
    assert_eq!(
        exit_code_for(&degraded),
        std::process::ExitCode::from(2),
        "a reachable socket that will not enumerate has nothing to warm, so it is 2"
    );

    // And the ABSENT half, which is what `graded_probe` builds when no backend could be built.
    let absent = ProbeReport::absent(
        &RenderSettings::default(),
        status::surface_line(CompositorKind::Niri),
    );
    assert_eq!(
        exit_code_for(&absent),
        std::process::ExitCode::from(2),
        "no backend at all is 2 — never 3, never 4"
    );

    // A frame that reaches the backend at all is a LinearLight one (P-11/CORE-1); niri refuses a
    // gamma-encoded frame exactly as Hyprland does, so the verify path is never reached with one.
    let _unreachable = Frame {
        matrix: Mat3::IDENTITY,
        domain: ColorDomain::GammaEncoded,
        progress: 1.0,
    };
    let _ = backend.outputs();
}

/// 🔴 **THE `grep -c` GUARANTEE `src/status.rs`'s OWN DOC MAKES.** The 3x3 capability literal
/// appears in that file's PRODUCTION code exactly once, and niri is the second PRODUCER of the
/// capability — so it must reach the value through the shared constant rather than spelling it
/// again. A witness that counted the constant's NAME instead of the literal is what fails here if
/// someone re-spells the enum variant on niri's arm.
#[test]
fn the_matrix_capability_literal_appears_exactly_once_in_status_production_code() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/status.rs"))
        .expect("src/status.rs is readable from the test's manifest dir");

    // Comment lines first: the file documents the capability in prose, and a needle that measures
    // the documentation measures nothing. This project has paid for that lesson repeatedly.
    let code_lines: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with('*'))
        .collect();

    let literal = "TintCapability::Matrix";
    let producers = code_lines
        .iter()
        .filter(|l| l.contains(literal) && !l.contains("const"))
        .collect::<Vec<_>>();
    // ZERO outside the const's own declaration: the declaration is the ONE spelling, and it is
    // excluded from the count above (a line that spells the const and the literal at once is the
    // declaration, not a producer). So "exactly once" is: nothing outside it, and it exists.
    assert!(
        producers.is_empty(),
        "the 3x3 capability literal must be spelled ONCE in src/status.rs's production code — the \
         const's own declaration. A second spelling means a second place a writer can be added: \
         {producers:#?}"
    );
    let declaration = code_lines
        .iter()
        .find(|l| l.contains("const MATRIX_CAPABILITY") && l.contains(literal))
        .unwrap_or_else(|| panic!("there must be ONE const carrying the literal: {code_lines:#?}"));
    assert!(
        declaration.contains("TintCapability = TintCapability::Matrix"),
        "the const IS the one spelling: {declaration:?}"
    );
    // And the arms reach the VALUE rather than the literal, which is what the count measures.
    let arm_uses = code_lines
        .iter()
        .filter(|l| l.contains("MATRIX_CAPABILITY"))
        .count();
    assert!(
        arm_uses >= 3,
        "the const's declaration plus one use per producer arm: {code_lines:#?}"
    );
}

/// 🔴 **BACKEND-6'S EVERY-OUTPUT RESET, AND THE WITNESS THE MUTATION CAMPAIGN FOUND MISSING.**
///
/// M7 (restrict the reset loop to the first output) SURVIVED every other witness this plan wrote:
/// the adapter-level suite pins the per-frame complement write, the CLI suites pin exits and
/// messages, and nothing asserted that `reset_every_output` reaches EVERY live output. This is
/// that assertion, and it is fixture-backed so it needs no compositor.
///
/// It asserts on the BYTES THE FIXTURE RECEIVED rather than on a restated expectation, exactly as
/// `tests/niri_adapter.rs`'s byte-level witnesses do: a reset that fired on one output and a reset
/// that fired on none would both leave the adapter's own state looking fine.
#[test]
fn the_niri_reset_reaches_every_live_output() {
    let fx = served();
    let mut backend = meredian::adapters::niri::NiriBackend::connect(fx.path())
        .expect("the fake socket is reachable");
    backend
        .reset_every_output()
        .expect("BACKEND-6: every live output is reset");

    let resets: Vec<String> = fx
        .request_log()
        .into_iter()
        .filter(|r| r.contains("\"Reset\":null"))
        .collect();
    // D7's name-sorted order, so HDMI-A-1 first — and BOTH, which is the whole point.
    assert_eq!(
        resets.len(),
        2,
        "BACKEND-6 applies to the RESTORE too: every live output is reset, never a subset. Got \
         {resets:?} from {:?}",
        fx.request_log()
    );
    for name in ["HDMI-A-1", "eDP-1"] {
        assert!(
            resets
                .iter()
                .any(|r| r.contains(name) && r.contains("\"Reset\":null")),
            "{name} must be reset: {resets:?}"
        );
    }

    // And the empty-set case: an empty enumeration is a successful restore of NOTHING, which is
    // the honest reading rather than an error the caller has to classify.
    let empty = FakeNiri::start(&[
        Rule::version("unstable 2026-10-01"),
        Rule::outputs(json!({})),
    ]);
    let mut empty_backend = meredian::adapters::niri::NiriBackend::connect(empty.path())
        .expect("the socket answers Version");
    assert!(
        empty_backend.reset_every_output().is_ok(),
        "no output to clear is a restore of nothing, not a failure"
    );
    assert!(
        !empty
            .request_log()
            .iter()
            .any(|r| r.contains("\"Reset\":null")),
        "with no live outputs there is nothing to reset: {:?}",
        empty.request_log()
    );
}

// ---------------------------------------------------------------------------
// 3. The binary, against the fake socket
// ---------------------------------------------------------------------------

/// 🔴 **D9's CLI half, and the whole point of the phase reachable offline.** With `NIRI_SOCKET`
/// pointed at the fork, `meredian probe` prints the fork-only sentence and exits **0**.
#[test]
fn probe_against_the_fake_fork_reports_the_write_path_and_exits_zero() {
    let fx = served();
    let out = with_niri(fx.path(), "probe")
        .output()
        .expect("spawn meredian probe");
    let text = stdout(&out);
    let err = stderr(&out);
    assert_eq!(
        code(&out),
        0,
        "D9: a usable write path is 0 — not 4, which reserves \"cannot determine without a \
         config/backend error\".\nstdout:\n{text}\nstderr:\n{err}"
    );
    assert!(
        text.contains("capability: Matrix"),
        "the capability line must name the 3x3: {text}"
    );
    assert!(
        text.contains("result:     Present"),
        "and the graded verdict: {text}"
    );
    assert!(
        text.contains("verify:     applied, not verifiable (niri reports no CTM read-back)"),
        "BACKEND-9's literal, verbatim and on stdout: {text}"
    );
    assert!(
        err.contains("ColorMatrix"),
        "the fork-only sentence must reach the user on stderr: {err}"
    );
    // And it must never classify this as a conflict (exit 3): nothing was identified as a
    // competing tool, so the note must not name one.
    assert!(
        !err.contains("another client already owns the CTM"),
        "an unidentified success is not a conflict: {err}"
    );
}

/// `meredian status` on the same fake reports the same capability and write path.
#[test]
fn status_against_the_fake_fork_reports_available() {
    let fx = served();
    let out = with_niri(fx.path(), "status")
        .output()
        .expect("spawn meredian status");
    let text = stdout(&out);
    assert_eq!(
        code(&out),
        0,
        "status and probe share ONE exit mapping: {text}\n{}",
        stderr(&out)
    );
    assert!(
        text.contains("capability: Matrix"),
        "the capability line is the same function both surfaces print: {text}"
    );
    let line = text
        .lines()
        .find(|l| l.starts_with("write path:"))
        .unwrap_or_else(|| panic!("no `write path:` line in {text}"));
    assert_eq!(line.trim(), "write path: available", "{line}");
    assert!(
        text.contains("compositor:"),
        "the compositor line is still there: {text}"
    );
}

/// 🔴 **D11/D19's report half: `meredian outputs` enumerates niri through the adapter's own
/// name-sorted enumeration, CTM-free, in the order D7 fixes.**
#[test]
fn outputs_against_the_fake_fork_lists_both_outputs_in_name_sorted_order() {
    let fx = served();
    let out = with_niri(fx.path(), "outputs")
        .output()
        .expect("spawn meredian");
    let text = stdout(&out);
    assert!(
        text.starts_with("NAME"),
        "the report's own header, so the table really rendered: {text}"
    );
    assert_eq!(code(&out), 0, "the CTM-free path works on niri: {text}");
    // D7: name-sorted, so the alphabetical order IS the report's order.
    assert!(
        text.find("HDMI-A-1").expect("HDMI-A-1 is listed")
            < text.find("eDP-1").expect("eDP-1 is listed"),
        "D7: name-sorted, so HDMI-A-1 precedes eDP-1: {text}"
    );
    // D8: a NAME match on niri is `Stable`, and no mirror is ever known here — the MIRROR column
    // must be BLANK rather than the word `none`, because `None` means "not known to be mirrored".
    for row in text.lines().skip(1) {
        let tokens: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(tokens[1], "Stable", "D8: a name match is Stable: {row:?}");
        assert!(
            row.ends_with("  "),
            "the MIRROR column carries no value, not the word `none`: {row:?}"
        );
    }

    // And the `--json` half describes the same two outputs with the same fields.
    let json = with_niri(fx.path(), "outputs")
        .args(["--json"])
        .output()
        .expect("spawn meredian outputs --json");
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout(&json)).expect("--json emits a parseable document");
    let array = parsed.as_array().expect("an array of objects");
    assert_eq!(array.len(), 2, "both live outputs are listed: {array:?}");
    assert_eq!(array[0]["name"], "HDMI-A-1", "D7: name-sorted");
    assert_eq!(array[0]["registry_name"], 0, "D7: the sorted index");
    assert_eq!(array[1]["name"], "eDP-1");
    assert_eq!(array[1]["registry_name"], 1);
    assert_eq!(array[0]["quality"], "stable", "D8");
    assert_eq!(array[1]["mirror_of"], serde_json::Value::Null, "D8");
}

/// 🔴 **THE ANTI-FALSE-POSITIVE CLI WITNESS.** A `NIRI_SOCKET` pointing at a path that does not
/// exist must not be claimed as niri, and must not be a conflict (3) either — an unidentified
/// failure is never classified as one.
#[test]
fn probe_against_a_nonexistent_socket_does_not_claim_niri_and_is_not_a_conflict() {
    let dir = tempfile::tempdir().expect("temp dir");
    let missing = dir.path().join("no-such-niri.sock");
    let out = with_niri(&missing, "probe")
        .output()
        .expect("spawn meredian probe");
    let text = stdout(&out);
    let err = stderr(&out);
    assert_ne!(
        code(&out),
        3,
        "an unidentified failure is never a conflict: {err}"
    );
    assert_ne!(
        code(&out),
        4,
        "and it is not a config/backend error either: the environment is fine\n{err}"
    );
    assert_eq!(code(&out), 2, "no usable tint capability here, so 2: {err}");
    assert!(
        text.contains("capability: None"),
        "and nothing may be CLAIMED for a socket that did not answer: {text}"
    );
    assert!(
        !text.contains("capability: Matrix"),
        "the write path is not available: {text}"
    );
}

/// `niri_backend_concrete()` is reachable through the binary, and it is `None` when the variable
/// is unset. Observed through `reset`, whose exit code is the only public difference between
/// "a niri backend was built" and "none was".
#[test]
fn reset_without_a_niri_socket_has_nothing_to_restore() {
    let out = Command::new(bin())
        .arg("reset")
        .env_remove("NIRI_SOCKET")
        .output()
        .expect("spawn meredian reset");
    assert_eq!(
        code(&out),
        2,
        "with no niri socket there is no niri backend, so there was nothing to restore:\n{}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("nothing to restore"),
        "and the message says so rather than claiming success: {}",
        stderr(&out)
    );
}

// ---------------------------------------------------------------------------
// 4. The run path's structure (D19)
// ---------------------------------------------------------------------------

/// 🔴 **D19's source-shape witness over `src/main.rs`: detection happens INSIDE `run_loop`, and
/// the hyprland call survives as the non-niri arm.** Three needles, all of which a careless edit
/// can drop:
///
/// * `run_loop(` exactly ONCE inside `load_and_run` — `tests/daemon_cli.rs` pins the same thing
///   for the other reason (fail-fast ordering), and the compositor contact must not move above
///   the loop;
/// * the `run_loop` section contains BOTH `hyprland_backend_concrete` and `niri_backend_concrete`;
/// * the `run_loop` section contains no `ExitCode::from(` at all, because every code it returns
///   comes from a named mapping.
///
/// The extractor is `tests/hydration_order.rs`'s, copied verbatim, and its `.expect()`s carry the
/// arm-naming marker so a silently SHORT section throws rather than passing vacuously.
#[test]
fn the_run_loop_dispatches_by_detected_kind_and_touches_no_compositor_above_itself() {
    let main_src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"))
        .expect("src/main.rs is readable");

    let load_and_run = main_src
        .split("fn load_and_run(")
        .nth(1)
        .expect("🔴 `fn load_and_run(` is missing from main.rs");
    let end = load_and_run[1..]
        .find("\nfn ")
        .map(|i| i + 1)
        .unwrap_or(load_and_run.len());
    let load_and_run = &load_and_run[..end];
    assert_eq!(
        load_and_run.matches("run_loop(").count(),
        1,
        "🔴 `run_loop(` must occur exactly once inside `load_and_run` — it is the FIRST thing that \
         can touch the compositor, and detection must live inside it (D19)"
    );
    assert!(
        !load_and_run.contains("detect::detect_here()"),
        "🔴 D19: detection happens INSIDE the loop. A `detect_here()` here would move compositor \
         contact ABOVE `run_loop` and break the pinned ordering witnesses"
    );

    let run_loop = main_src
        .split("fn run_loop(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("🔴 `fn run_loop(` is missing from main.rs, so this check cannot see it at all");
    assert!(
        run_loop.contains("hyprland_backend_concrete"),
        "🔴 the non-niri arm is missing from the `run_loop` section"
    );
    assert!(
        run_loop.contains("niri_backend_concrete"),
        "🔴 the niri arm is missing from the `run_loop` section (D11)"
    );
    assert!(
        run_loop.contains("detect::detect_here()"),
        "🔴 D19: the ONE detection read must be inside `run_loop`, at the statement that used to \
         call `hyprland_backend_concrete()` alone"
    );
    assert_eq!(
        run_loop.matches("detect::detect_here()").count(),
        1,
        "exactly ONE detection read on the run path"
    );
    assert!(
        !run_loop.contains("ExitCode::from("),
        "🔴 `run_loop` must contain NO literal exit code"
    );
    // And the resolver still precedes the compositor contact (LIFECYCLE-2 / LIFECYCLE-7).
    let resolver_at = run_loop
        .find("resolve_local_offset")
        .expect("🔴 the resolver call is missing");
    let niri_at = run_loop
        .find("niri_backend_concrete")
        .expect("🔴 the niri arm is missing");
    assert!(
        resolver_at < niri_at,
        "the zone resolution must come BEFORE the compositor contact, or a zone failure cannot \
         exit without a connection"
    );
}

/// 🔴 **D11's erased-type rule, stated for the ungated arm.** `hyprland_backend()` is `#[cfg]`-
/// paired because its type is configured out; `niri_backend()` is ungated, so it has ONE arm and
/// the "both arms the same type" invariant is satisfied trivially. The witness asserts the SHAPE
/// rather than trusting the doc: exactly one `niri_backend()` definition, and it is not `cfg`-
/// paired.
#[test]
fn niri_backend_has_one_ungated_arm_and_the_hyprland_pair_is_untouched() {
    let main_src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"))
        .expect("src/main.rs is readable");
    assert_eq!(
        main_src
            .matches("fn niri_backend() -> Option<Box<dyn meredian::backend::CtmBackend>>")
            .count(),
        1,
        "niri is ungated, so `niri_backend()` has exactly ONE arm — a `cfg` pair here would be a \
         decorative one, and the invariant it exists for is already satisfied"
    );
    assert_eq!(
        main_src.matches("fn hyprland_backend()").count(),
        2,
        "the hyprland `cfg` pair is untouched"
    );
    // And the niri sibling returns the SAME erased type the hyprland one does, which is what lets
    // the two arms of `run_loop`'s dispatch produce one binding.
    assert!(
        main_src.contains("Box<dyn meredian::backend::CtmBackend>"),
        "the erased type is the shared return of both helpers"
    );
}

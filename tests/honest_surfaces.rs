//! RESILIENCE-5's second half: **every non-Hyprland surface says an HONEST, SPECIFIC sentence**,
//! and `meredian probe` never disguises a surface without a write path as a failure or a success.
//!
//! An integration test rather than more cases in `src/status.rs`'s own module, because three of the
//! properties under test are about the *shipped binary* and about the SHAPE of `src/status.rs`
//! itself — neither of which a unit test inside the file can see. The unit tests in `status.rs`
//! prove the mapping; this file proves that what `meredian probe` prints comes FROM that mapping
//! and from nowhere else, and that it exits **2**.
//!
//! # THE FIVE PROPERTIES
//!
//! 1. **One sentence per surface.** `surface_line(kind)` returns the constant for that kind, and
//!    the constant is the SAME one `chosen_capability` puts in `WritePath::ProbeOnly`. A second
//!    copy of the mutter sentence could drift and a user would be told two different things about
//!    the same session by two surfaces.
//! 2. **The exit code is 2, and only ever 2.** Every one of the four surfaces is a *capability*
//!    answer ("there is no colour matrix to write here"), never a conflict (**3**, reserved for an
//!    identified competing tool) and never a broken environment (**4**). 07-CONTEXT.md locked this;
//!    `probe::exit_code_for` is the one mapping, and this file asserts a report built from each
//!    surface's own sentence lands on it.
//! 3. **`Gamma` is not a capability claim.** `chosen_capability(X11)` yields
//!    `TintCapability::Gamma` — a *named* surface — with `WritePath::ProbeOnly` and an
//!    `Unchecked` evidence line. `Available` must be reachable from exactly ONE kind.
//! 4. **The binary prints the sentence it was given.** The CLI witnesses below run the real binary
//!    in the environment shapes each surface presents and read the sentence out of stderr.
//! 5. **Nothing here counts globals or asserts a pixel.** No compositor speaks in these tests.
//!
//! # 🔴 WHY THE X11 CLI WITNESS SETS THE ENVIRONMENT ITSELF
//!
//! This host is niri, so every surface except "unknown" must be *constructed* by the environment.
//! Removing `WAYLAND_DISPLAY` while setting `DISPLAY` is not a simulation of an X11 box — it IS the
//! signature an X11 box presents, and it is the signature [`meredian::detect::env_pass`] reads.
//! `XDG_CURRENT_DESKTOP` and `HYPRLAND_INSTANCE_SIGNATURE` are removed as well: the first would
//! hand `surface_kind` a hint and route the answer to the DE's own sentence (which is CORRECT —
//! there is a sibling witness for it — but is a different property), and the second would make
//! `detect` claim Hyprland. Each variable is set on the `Command`, never with `set_var`, so no
//! process-global state is mutated — the repo's 04-05 rule.

use std::process::{Command, Output};

use meredian::adapters::probe::{self, ProbeReport};
use meredian::backend::TintCapability;
use meredian::conflict::surface_kind;
use meredian::detect::CompositorKind;
use meredian::status::{
    self, CapabilityEvidence, FamilySignals, KWIN_IS_KELVIN_ONLY, MUTTER_CTM_IS_A_NO_OP,
    NO_SURFACE, WritePath, X11_GAMMA_DECLINED,
};

// ---------------------------------------------------------------------------
// The binary
// ---------------------------------------------------------------------------

fn bin() -> &'static str {
    // `CARGO_BIN_EXE_meredian` is set ONLY for integration tests, and the spelling is the bin
    // target name exactly as-is (`meredian`, not `CARGO_CRATE_NAME`, which would strip the hyphen).
    // Phase 1's `tests/config_failfast.rs` established the pattern.
    env!("CARGO_BIN_EXE_meredian")
}

fn code(out: &Output) -> i32 {
    out.status
        .code()
        .expect("the binary exited via a code, not a signal")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The environment an X11-only session presents: an X display, and no Wayland display at all.
fn x11_command(sub: &str, desktop: Option<&str>) -> Command {
    let mut cmd = Command::new(bin());
    cmd.arg(sub);
    cmd.env_remove("WAYLAND_DISPLAY");
    cmd.env_remove("NIRI_SOCKET");
    cmd.env_remove("HYPRLAND_INSTANCE_SIGNATURE");
    cmd.env("DISPLAY", ":0");
    // `XDG_RUNTIME_DIR` is what keeps `wayland_env_present()`'s gate satisfied with
    // `WAYLAND_DISPLAY` gone; without it the binary exits 4 before detecting anything and this
    // witness would be asserting the environment gate instead of the X11 surface. The value is
    // never read on this path — `connect_to_env` returns `NoCompositor` the moment it finds
    // `WAYLAND_DISPLAY` unset, before it looks at the runtime directory.
    cmd.env("XDG_RUNTIME_DIR", "/run/user/1000");
    match desktop {
        Some(d) => {
            cmd.env("XDG_CURRENT_DESKTOP", d);
        }
        None => {
            cmd.env_remove("XDG_CURRENT_DESKTOP");
        }
    }
    cmd
}

// ---------------------------------------------------------------------------
// 1. One sentence per surface
// ---------------------------------------------------------------------------

/// The whole cross product, in one table: every kind that reports a probe-only surface must give
/// the SAME string as its `WritePath::ProbeOnly` reason and as the sentence the probe prints.
///
/// 🔴 08-02: **the kinds with a usable write path grew from one to two.** Hyprland has its write
/// path through the reconciler (02-06); niri has one through its own adapter, because the fork's
/// `ColorMatrix` is a real, settable 3x3 (D9). The assertion that has teeth is the negation: if a
/// THIRD kind ever reaches `Available`, this test names it rather than letting the generic arm
/// hide it.
#[test]
fn one_string_per_surface_and_no_second_copy() {
    let kinds = [
        CompositorKind::Hyprland,
        CompositorKind::Gnome,
        CompositorKind::Kde,
        CompositorKind::X11,
        CompositorKind::Niri,
        CompositorKind::Sway,
        CompositorKind::Wlroots,
        CompositorKind::Unknown,
    ];
    let mut available: Vec<CompositorKind> = Vec::new();
    for kind in kinds {
        let chosen = status::chosen_capability(
            kind,
            &["hyprland", "gnome", "kwin", "x11"],
            FamilySignals::default(),
        );
        let line = status::surface_line(kind);
        match chosen.write_path {
            WritePath::Available => available.push(kind),
            // The load-bearing comparison: the probe's sentence and the capability's reason are
            // THE SAME STRING, not two strings that happen to agree.
            WritePath::ProbeOnly(reason) => assert_eq!(
                line, reason,
                "{kind:?}: the probe line and the write-path reason have drifted apart"
            ),
        }
    }
    assert_eq!(
        available,
        vec![CompositorKind::Hyprland, CompositorKind::Niri],
        "exactly Hyprland and niri have a write path; any other kind here is the defect this suite \
         exists to catch"
    );
    // Hyprland still HAS a sentence — it is the one `main.rs` used to hardcode — so the surface
    // table covers all eight kinds even where there is nothing to decline.
    assert_eq!(
        status::surface_line(CompositorKind::Hyprland),
        status::HYPRLAND_CTM_NOT_IN_REGISTRY
    );
    // 🔴 08-02: niri's is the fork-only/no-read-back sentence, and it is NOT a `ProbeOnly` reason
    // — niri has a write path, so this is the one arm where the pairing above cannot apply.
    assert_eq!(
        status::surface_line(CompositorKind::Niri),
        status::NIRI_CTM_IS_FORK_ONLY
    );
}

/// The roadmap's own literal, verbatim: `meredian probe` on mutter prints a line containing
/// `SetOutputCTM is a no-op on this mutter`.
///
/// ⚠️ Asserted with `contains`, never `==`: the sentence continues past the literal ("…, so there
/// is no colour matrix to write…"), and an equality assertion would measure the whole string
/// rather than the clause the success criterion names. The full string is pinned separately, in
/// `src/status.rs`'s own tests.
#[test]
fn the_mutter_line_carries_the_roadmaps_literal_verbatim() {
    assert_eq!(
        status::surface_line(CompositorKind::Gnome),
        MUTTER_CTM_IS_A_NO_OP
    );
    assert!(
        MUTTER_CTM_IS_A_NO_OP.contains("SetOutputCTM is a no-op on this mutter"),
        "the roadmap success criterion's literal must survive in the shipped string: \
         {MUTTER_CTM_IS_A_NO_OP}"
    );
    assert!(
        MUTTER_CTM_IS_A_NO_OP.contains("never ships the write path"),
        "and it must say the write path will not appear, not that it is switched off: \
         {MUTTER_CTM_IS_A_NO_OP}"
    );
}

/// The five sentences are five DIFFERENT sentences.
///
/// This is the assertion a collapse would pass without: an implementation that returned one generic
/// "no surface" string for every non-Hyprland kind satisfies every per-kind expectation above while
/// telling four different users the same useless thing. 07-CONTEXT.md names this the X11 third
/// state — "I could not find a surface" is not "I declined this one". 08-02 adds the fork-only
/// sentence as a fifth.
#[test]
fn the_four_honest_sentences_are_four_different_sentences() {
    let lines = [
        status::surface_line(CompositorKind::Gnome),
        status::surface_line(CompositorKind::Kde),
        status::surface_line(CompositorKind::X11),
        status::surface_line(CompositorKind::Sway),
        status::surface_line(CompositorKind::Niri),
    ];
    for (i, a) in lines.iter().enumerate() {
        for (j, b) in lines.iter().enumerate() {
            if i != j {
                assert_ne!(
                    a, b,
                    "surfaces {i} and {j} share one sentence — the collapse is here"
                );
            }
        }
    }
    // Wlroots and Unknown are ALLOWED to share one answer — 02-05's decision that they genuinely
    // have the same surface — but that answer must be its own, not the X11 one and not the mutter
    // one. Asserted so the sharing stays deliberate.
    assert_eq!(status::surface_line(CompositorKind::Wlroots), NO_SURFACE);
    assert_eq!(status::surface_line(CompositorKind::Unknown), NO_SURFACE);
    assert_ne!(status::surface_line(CompositorKind::X11), NO_SURFACE);
}

/// The KDE sentence names the capability the report gives and the expiry that undoes it.
#[test]
fn the_kde_line_names_the_temperature_capability_and_its_expiry() {
    assert_eq!(
        status::surface_line(CompositorKind::Kde),
        KWIN_IS_KELVIN_ONLY
    );
    assert!(
        KWIN_IS_KELVIN_ONLY.contains("Temperature"),
        "the capability the report shows must be the capability the sentence names"
    );
    assert!(
        KWIN_IS_KELVIN_ONLY.contains("15 s"),
        "and the 15-second preview expiry must be stated, because a preview that expires undoes \
         itself: {KWIN_IS_KELVIN_ONLY}"
    );
    assert!(
        !KWIN_IS_KELVIN_ONLY.contains("gamma LUT"),
        "the earlier wording implied KWin exposes a settable ramp, which it does not"
    );
}

// ---------------------------------------------------------------------------
// 2. Exit 2, for every surface
// ---------------------------------------------------------------------------

/// No usable tint capability is **2** — the same code for all four surfaces, and never 3 and never
/// 4. The report is built from each surface's OWN sentence, exactly as `graded_probe` builds it,
/// so this measures the wiring and not only the mapping.
///
/// 🔴 08-02: **`Niri` is excluded from the loop, and that is the change, not an omission.** niri HAS
/// a usable write path (D9), so the "no capability ⇒ 2" property does not apply to it; what
/// substitutes for it is `tests/niri_surfaces.rs::a_niri_probe_report_exits_zero_and_carries_the_
/// backend_nine_literal`, which asserts the opposite code for the opposite reason.
#[test]
fn every_surface_without_a_write_path_exits_two() {
    let settings = meredian::adapters::probe::RenderSettings::default();
    for kind in [
        CompositorKind::Hyprland,
        CompositorKind::Gnome,
        CompositorKind::Kde,
        CompositorKind::X11,
        CompositorKind::Sway,
        CompositorKind::Wlroots,
        CompositorKind::Unknown,
    ] {
        let report = ProbeReport::absent(&settings, status::surface_line(kind));
        let code = probe::exit_code_for(&report);
        assert_eq!(
            code,
            std::process::ExitCode::from(2),
            "{kind:?} must be exit 2, got {code:?}"
        );
        // The detail must be IN the report — an absent detail would still exit 2 while saying
        // nothing, which is the silent-omission failure this plan exists to close.
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains(status::surface_line(kind))),
            "{kind:?}: the surface's own sentence must reach the notes: {:?}",
            report.notes
        );
    }

    // And the two codes it must NOT be, from their own functions, so this is a comparison rather
    // than a literal: 3 is a conflict and 4 is a broken environment.
    assert_ne!(
        probe::exit_code_for_conflict(),
        std::process::ExitCode::from(2)
    );
    assert_eq!(
        probe::exit_code_for_conflict(),
        std::process::ExitCode::from(3)
    );
}

// ---------------------------------------------------------------------------
// 3. `Gamma` is a named surface, not a capability claim
// ---------------------------------------------------------------------------

/// The X11 arm's whole shape, in one test: `Gamma` (a surface NAME), `ProbeOnly` (no write path),
/// `Unchecked` (nothing was read). The evidence half is the one that matters — a `Confirmed` here
/// would be a fabricated corroborating read for a surface meredian has declined to touch.
#[test]
fn x11_is_a_named_surface_with_no_write_path_and_no_invented_read() {
    let chosen = status::chosen_capability(
        CompositorKind::X11,
        &["hyprland", "x11"],
        FamilySignals::default(),
    );
    assert_eq!(
        chosen.tint,
        TintCapability::Gamma,
        "X11's surface IS a gamma ramp"
    );
    match chosen.write_path {
        WritePath::ProbeOnly(reason) => assert_eq!(reason, X11_GAMMA_DECLINED),
        other => panic!("X11 must never reach a usable write path: {other:?}"),
    }
    match &chosen.evidence {
        CapabilityEvidence::Confirmed(_) => {
            panic!("nothing was read on a declined surface, so nothing may be confirmed")
        }
        CapabilityEvidence::Unchecked(s) => {
            assert!(s.contains("Q-15"), "the reason must name the decision: {s}");
            assert!(
                s.contains("nothing was read"),
                "and it must say so rather than implying a measurement: {s}"
            );
        }
        other => panic!("the X11 evidence must be Unchecked, got {other:?}"),
    }
}

/// KDE reports `Temperature`, and `capability_line` renders exactly that word.
///
/// BACKEND-2's clause: "GNOME/KDE report `Temperature` and are never presented as a matrix." The
/// corroborating signal is `Present` here because a COMPILED backend plus a present signal is the
/// case 02-05's `temperature_for` answers with the capability; the point of this test is that the
/// capability is the Kelvin one and that the rendered line says so.
#[test]
fn kde_reports_the_temperature_capability_and_renders_that_word() {
    let chosen = status::chosen_capability(
        CompositorKind::Kde,
        &["hyprland", "kwin"],
        FamilySignals {
            gnome_shell: meredian::status::Signal::Absent,
            kwin_bus_name: meredian::status::Signal::Present,
        },
    );
    assert_eq!(chosen.tint, TintCapability::Temperature);
    let line = status::capability_line(&chosen);
    assert_eq!(
        line, "capability: Temperature",
        "BACKEND-2 names the word: {line}"
    );
    match chosen.write_path {
        WritePath::ProbeOnly(reason) => assert_eq!(reason, KWIN_IS_KELVIN_ONLY),
        other => panic!("KDE must never reach a usable write path: {other:?}"),
    }
}

/// GNOME reports `Temperature` on the same shape — the mutter half of BACKEND-2's clause.
#[test]
fn gnome_reports_the_temperature_capability_too() {
    let chosen = status::chosen_capability(
        CompositorKind::Gnome,
        &["hyprland", "gnome"],
        FamilySignals {
            gnome_shell: meredian::status::Signal::Present,
            kwin_bus_name: meredian::status::Signal::Absent,
        },
    );
    assert_eq!(chosen.tint, TintCapability::Temperature);
    assert_eq!(status::capability_line(&chosen), "capability: Temperature");
    match chosen.write_path {
        WritePath::ProbeOnly(reason) => assert_eq!(reason, MUTTER_CTM_IS_A_NO_OP),
        other => panic!("GNOME must never reach a usable write path: {other:?}"),
    }
}

/// `WritePath::Available` is PRODUCED in `src/status.rs` exactly once, on Hyprland's arm.
///
/// A SOURCE-SHAPE witness, and it has to be one: `chosen_capability` has one arm per kind, so a
/// second `Available` on a non-Hyprland arm would be invisible to every behavioural test this host
/// can run — there is no mutter, KWin or X11 session here to run it against.
///
/// ⚠️ **THE NEEDLE IS A PRODUCER POSITION, NOT THE VARIANT'S NAME.** Counting bare
/// `WritePath::Available` gives **5** in this file: one producer and four READERS (the `render`
/// match, and three in the test module). Counting `=> WritePath::Available` — the arm that DECIDES
/// a write path — gives **1**. A witness that counted the name would fail on correct code for
/// exactly the reason `src/status.rs`'s own doc records: a grep that measures the name is not a grep
/// that measures the decision. The 5-vs-1 pair is asserted so the filter cannot silently stop
/// working.
#[test]
fn exactly_one_kind_reaches_a_usable_write_path() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/status.rs"))
        .expect("src/status.rs is readable from the test's manifest dir");

    let code = |needle: &str| -> Vec<String> {
        src.lines()
            .map(str::trim)
            // A `//` or `///` or `*` line is prose; the file's own doc comments discuss the variant
            // and would otherwise satisfy a name-only count.
            .filter(|l| {
                !l.is_empty() && !l.starts_with("//") && !l.starts_with('*') && l.contains(needle)
            })
            .map(str::to_string)
            .collect()
    };

    let producers = code("=> WritePath::Available");
    assert_eq!(
        producers.len(),
        1,
        "exactly one arm may DECIDE a usable write path; found {}: {producers:#?}",
        producers.len()
    );
    assert!(
        producers[0].contains("Hyprland"),
        "and that one arm is Hyprland's: {}",
        producers[0]
    );

    // The negative control, and it is load-bearing: the variant is READ four more times, so the
    // narrow needle is doing real work rather than matching because the string is rare.
    assert_eq!(
        code("WritePath::Available").len(),
        5,
        "the variant appears in five code lines — one producer, four readers. A different number \
         means the shape of this file moved and this witness's needle must be re-measured, not \
         left to pass by accident."
    );
    // And at least one of those readers is a match ARM, which is the shape the narrow needle
    // excludes. Without this the 5 could be five producers.
    assert!(
        code("WritePath::Available =>").len() >= 2,
        "the reader arms must be there for the narrow needle to be filtering anything: {:#?}",
        code("WritePath::Available =>")
    );
}

/// `src/main.rs` no longer carries the Hyprland sentence as a literal.
///
/// Before 07-04 the absent detail was hardcoded in `graded_probe`, which is why every non-Hyprland
/// surface was told the protocol was missing from a registry that was never the surface in
/// question. The sentence now lives in `src/status.rs` and `main.rs` reads it. This is a
/// source-shape witness because the failure mode it guards against is a call site growing a string
/// literal again — invisible on this host, where the answer is "no surface" either way.
#[test]
fn the_absent_detail_is_not_a_literal_in_main_rs() {
    let needle = hyprland_sentence_needle();
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"))
        .expect("src/main.rs is readable");
    let code_lines: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("//"))
        .collect();
    let hits = code_lines.iter().filter(|l| l.contains(&needle)).count();
    assert_eq!(
        hits, 0,
        "the Hyprland absent detail must live in ONE place (status.rs) and be read from there; \
         found {hits} code line(s) in src/main.rs still spelling it"
    );
    // The planted positive: the wiring that replaced the literal is really there.
    assert!(
        src.contains("status::surface_line(kind)"),
        "main.rs must read the sentence from status::surface_line, so the count above is \
         measuring a real replacement rather than an accidentally deleted string"
    );
}

/// Assembles the needle at RUNTIME so a literal in this file's own prose cannot satisfy the
/// witness above. This is the repo's recorded defence, applied to a test written specifically to
/// catch that trap.
fn hyprland_sentence_needle() -> String {
    let mut s = String::from("hyprland_ctm_control_manager_v1");
    s.push_str(" is not in this compositor's wl_registry");
    s
}

// ---------------------------------------------------------------------------
// 4. The binary prints the sentence it was given
// ---------------------------------------------------------------------------

/// The plain X11 session — `DISPLAY` set, `WAYLAND_DISPLAY` unset, no desktop named — gets the
/// DECLINED X11 sentence and exits 2.
///
/// This is the witness that the X11 kind is reachable through the real binary. It is here because
/// it is the case that a unit test cannot see: `detect()`'s X11 arm depends on the probe failing to
/// connect, which is an environment fact rather than an injected fake.
#[test]
fn a_display_only_session_reports_the_declined_x11_surface_and_exits_two() {
    let out = x11_command("probe", None)
        .output()
        .expect("spawn meredian probe");
    let err = stderr(&out);
    assert_eq!(
        code(&out),
        2,
        "no usable tint capability is 2, never 4: {err}"
    );
    assert!(
        err.contains(X11_GAMMA_DECLINED),
        "an X11-only session must hear the DECLINED surface named, not a generic absence: {err}"
    );
    assert!(
        !err.contains("hyprland_ctm_control_manager_v1"),
        "and must not be told about a Hyprland protocol it never had: {err}"
    );
    // The capability half and the sentence half must agree in ONE report.
    let out_text = stdout(&out);
    assert!(
        out_text.contains("capability: Gamma"),
        "the capability line must name the same surface the sentence does: {out_text}"
    );
}

/// The sibling: a desktop NAME on the same DISPLAY-only session routes the answer to that DE's own
/// sentence — mutter's on GNOME, KWin's on KDE.
///
/// ⚠️ This is `surface_kind` doing its job, NOT a contradiction of the test above: a
/// GNOME-on-X11 session has BOTH surfaces in story and mutter's is the one that governs the user's
/// screen. Asserting it here is what stops a future change from making `surface_kind` inert — if
/// the hint stopped winning, this test goes red.
///
/// 🔴 **AND THE CAPABILITY HALF MUST AGREE WITH THE PROBE HALF.** `main.rs`'s `chosen_capability`
/// used to pass `detection.kind` while `graded_probe` passed `surface_kind(...)`, so this same
/// session produced ONE report naming TWO surfaces: the mutter sentence in the note and
/// `Gamma` / the X11 reason on the `write path:` line. The `status` half of this witness is what
/// makes that drift visible — a mutation that puts `detection.kind` back fails HERE, not nowhere.
#[test]
fn a_named_desktop_on_a_display_only_session_gets_that_desktops_sentence() {
    for (desktop, needle) in [
        ("ubuntu:GNOME", MUTTER_CTM_IS_A_NO_OP),
        ("KDE", KWIN_IS_KELVIN_ONLY),
    ] {
        let out = x11_command("probe", Some(desktop))
            .output()
            .expect("spawn meredian probe");
        let err = stderr(&out);
        assert_eq!(
            code(&out),
            2,
            "{desktop} has no write path, so the code is still 2: {err}"
        );
        assert!(
            err.contains(needle),
            "{desktop} on a DISPLAY-only session must hear ITS OWN sentence, not a generic one: \
             {err}"
        );

        // The second surface, on the SAME session, must carry the SAME sentence.
        let status = x11_command("status", Some(desktop))
            .output()
            .expect("spawn meredian status");
        assert_eq!(
            code(&status),
            2,
            "{desktop}: status and probe share ONE exit mapping"
        );
        let line = stdout(&status)
            .lines()
            .find(|l| l.starts_with("write path:"))
            .unwrap_or_else(|| panic!("no `write path:` line in {status:?}"))
            .to_string();
        assert!(
            line.contains(needle),
            "{desktop}: the capability half must read the SAME surface the probe did — its write \
             path must be {needle:?}, got {line:?}"
        );
    }
}

/// 🔴 **08-02 / D9: THE LIVE SESSION ON THIS HOST IS NOW A *WRITE PATH*, AND THE TEST SAYS SO.**
///
/// Before 08-02 this host answered `Unknown`: niri advertises no
/// `hyprland_ctm_control_manager_v1`, so the read-only probe's negative forced `Unknown` and the
/// whole suite "knew" `meredian probe` exited 2 here. With the niri tier that is gone — the socket
/// answers a `Version` roundtrip, `detect()` names it, and the fork's `ColorMatrix` is a real
/// write path. So the live property is no longer "capability answer, exit 2" but "capability
/// answer, exit **0**, and the summary says it cannot be confirmed".
///
/// ⚠️ It does NOT assert which of the two the host is, because a test that hard-coded `0` would
/// fail on a Hyprland box and one that hard-coded `2` would fail here. What it asserts is the
/// property every host must hold: the answer is a capability answer (never the environment error
/// 4, never a conflict 3), the verdict is on stdout, and the summary is one of the enumerated
/// honest ones rather than an empty note.
#[test]
fn the_live_session_is_a_capability_answer_not_a_failure() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none()
        && std::env::var_os("XDG_RUNTIME_DIR").is_none()
    {
        // No Wayland session at all: the environment gate answers 4 and there is no capability
        // verdict to read. That is a different property, pinned by `tests/probe_cli.rs`.
        eprintln!("no Wayland session on this host; the capability half is not reachable here");
        return;
    }
    let out = Command::new(bin())
        .arg("probe")
        .output()
        .expect("spawn meredian probe");
    let err = stderr(&out);
    let text = stdout(&out);
    assert_ne!(
        code(&out),
        4,
        "a capability answer is never the environment error: {err}"
    );
    assert_ne!(
        code(&out),
        3,
        "and never a conflict: 3 reserves an IDENTIFIED competing tool: {err}"
    );
    if text.contains("result:     Present") {
        // A compositor with a settable 3x3: Hyprland today, and niri since 08-02.
        assert_eq!(
            code(&out),
            0,
            "a usable write path is 0 — never 4, which reserves \"cannot determine without a \
             config/backend error\": {err}"
        );
        assert!(
            text.contains("verify:     applied, not verifiable (niri reports no CTM read-back)")
                || text.contains("verify:     verified:"),
            "the self-test's answer must be on stdout: {text}"
        );
    } else {
        assert!(
            text.contains("result:     Absent") || text.contains("result:     PresentButDisabled"),
            "the verdict is on stdout: {text}"
        );
        assert_eq!(
            code(&out),
            2,
            "no capability is 2, never 3 and never 4: {err}"
        );
        let note = err
            .lines()
            .find(|l| l.contains("this compositor exposes no colour-transform protocol"))
            .unwrap_or_else(|| panic!("the absent note must be present: {err}"));
        let known = [
            MUTTER_CTM_IS_A_NO_OP,
            KWIN_IS_KELVIN_ONLY,
            X11_GAMMA_DECLINED,
            NO_SURFACE,
            "hyprland_ctm_control_manager_v1 is not in this compositor's wl_registry",
        ];
        assert!(
            known.iter().any(|k| note.contains(k)),
            "the note must carry one of the enumerated sentences, and not be empty or generic: \
             {note}"
        );
    }
}

// ---------------------------------------------------------------------------
// The capability half reads the same surface the probe does
// ---------------------------------------------------------------------------

/// 🔴 **THE DRIFT WITNESS, AND IT IS THE ONE THAT HAD A REAL BUG BEHIND IT.**
///
/// `run_probe` and `run_status` both call `chosen_capability(&detection)`, which used to pass
/// `detection.kind` while `graded_probe` passed `surface_kind(detection.kind, detection.hint)`.
/// On a GNOME-on-X11 session those are DIFFERENT kinds, so ONE report named two surfaces: the
/// capability line said `Gamma` / the X11 reason while the probe's note said mutter's sentence.
///
/// This asserts the property directly, on `surface_kind`'s own contract, so it cannot regress
/// without a test noticing: for every kind and every hint, the surface the probe reads and the
/// surface the capability report reads are the same value.
#[test]
fn the_capability_half_reads_the_surface_the_probe_reads() {
    let kinds = [
        CompositorKind::Hyprland,
        CompositorKind::Gnome,
        CompositorKind::Kde,
        CompositorKind::X11,
        CompositorKind::Niri,
        CompositorKind::Sway,
        CompositorKind::Wlroots,
        CompositorKind::Unknown,
    ];
    let hints = [None, Some(CompositorKind::Gnome), Some(CompositorKind::Kde)];
    for kind in kinds {
        for hint in hints {
            let surface = surface_kind(kind, hint);
            // Hyprland and Niri are the two kinds that outrank the hint — the probe bound the CTM
            // global, and the niri socket answered a roundtrip. 08-02: this host sets
            // `XDG_CURRENT_DESKTOP=niri` AND owns the Mutter D-Bus names, so a hint that
            // overrode niri would route the report to mutter's sentence on a niri session — the
            // exact two-surfaces-in-one-report defect 07-04 closed for X11.
            let expected = match kind {
                CompositorKind::Hyprland | CompositorKind::Niri => kind,
                _ => hint.unwrap_or(kind),
            };
            assert_eq!(
                surface, expected,
                "{kind:?} + {hint:?} must resolve to one surface both halves can read"
            );
            // And that surface's sentence and reason agree, for EVERY resolution.
            let chosen = status::chosen_capability(
                surface,
                &["hyprland", "gnome", "kwin", "x11"],
                FamilySignals::default(),
            );
            assert_eq!(
                status::surface_line(surface),
                match chosen.write_path {
                    WritePath::ProbeOnly(r) => r,
                    WritePath::Available => continue,
                },
                "surface {surface:?} resolved from {kind:?}+{hint:?} must still be one string"
            );
        }
    }
}

/// The X11-only build's honest refusal — a kind that is REAL (it has a Cargo feature) but has no
/// write path must be `UnsupportedEnvironment`, never `NotCompiledIn`. The plan's own must-have;
/// `detect`'s in-file tests cover the mapping and this is the cross-check from outside.
#[test]
fn an_x11_kind_is_a_declined_surface_not_a_missing_build() {
    let chosen = status::chosen_capability(CompositorKind::X11, &[], FamilySignals::default());
    // With NOTHING compiled in the X11 arm still names its surface: the decision to decline does
    // not depend on a Cargo feature, which is the difference between "declined" and "not built".
    assert_eq!(chosen.tint, TintCapability::Gamma);
    assert!(matches!(
        chosen.write_path,
        WritePath::ProbeOnly(X11_GAMMA_DECLINED)
    ));
}

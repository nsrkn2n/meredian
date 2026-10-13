//! 08-02 / D5 — **the niri detection tier**, offline, against an injected seam.
//!
//! # WHY THIS FILE EXISTS AS ITS OWN TARGET
//!
//! `src/detect.rs`'s own module already walks every kind, and this file is not a copy of it. What
//! lives here is the part 08-02 added and the part only an OUTSIDE caller can see: the fifth
//! injected seam ([`NiriSocket`]), the environment tier that decides `niri` from
//! `NIRI_SOCKET` **plus a `Version` roundtrip**, and the fact that the kind is selectable through
//! `backend_gate::compiled_backends()` — which is about `src/backend_gate.rs`, a different file.
//!
//! # THE THREE PROPERTIES, AND THE ORDER THEY ARE IN
//!
//! 1. **No claim when the variable is unset.** Every pre-existing detection expectation is
//!    re-asserted here with a seam that PANICS if it is called. A fake that merely answered
//!    `Unavailable` would let `detect` dial a socket on every environment and still pass, so the
//!    default fake is the loud one.
//! 2. **A live socket decides, above the Hyprland probe's negative.** This is the case that used to
//!    yield `Unknown` on this very host: niri advertises no `hyprland_ctm_control_manager_v1`, so
//!    `ProbeOutcome::Absent` used to have the last word and the compositor nobody could name.
//! 3. **A dead socket never produces a false `Niri`.** D5's guard clause, in both failure shapes:
//!    a socket that was read and is not usable (`Absent`) and a socket that could not be read
//!    (`Unavailable`). The two are kept DISTINCT on purpose — "I looked" and "I could not look"
//!    have collapsed before in this file (07-04's `Absent`-on-a-display-only-session finding) and
//!    the collapse is what makes a negative look like an answer.
//!
//! # 🔴 WHAT IS NOT HERE
//!
//! No test in this file touches the real `$NIRI_SOCKET`. Every seam is injected, so the suite runs
//! on CI, where there is no niri. The live wire is 08-03's evidence run.

use meredian::detect::{
    self, CompositorKind, Environment, NIRI_SOCKET_VAR, NiriOutcome, NiriSocket,
};

// ---------------------------------------------------------------------------
// The fakes
// ---------------------------------------------------------------------------

struct FakeEnv(BTreeMap<String, String>);

impl FakeEnv {
    fn new(pairs: &[(&str, &str)]) -> Self {
        Self(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }
    fn empty() -> Self {
        Self(BTreeMap::new())
    }
}

impl Environment for FakeEnv {
    fn var(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

/// The D-Bus name list, as `detect`'s own tests script it. Unavailable here, because nothing in
/// this file is about the bus — and an unavailable bus is recorded as unavailable rather than as a
/// negative, which is the same three-state discipline the niri seam follows.
struct NoBus;

impl detect::NameSource for NoBus {
    fn well_known_names(&self) -> Result<Vec<String>, detect::DetectError> {
        Err(detect::DetectError::NamesUnavailable {
            detail: "no bus in this fixture".into(),
        })
    }
}

struct FakeProbe(detect::ProbeOutcome);

impl detect::SurfaceProbe for FakeProbe {
    fn hyprland_surface(&self) -> detect::ProbeOutcome {
        self.0.clone()
    }
}

fn absent() -> FakeProbe {
    FakeProbe(detect::ProbeOutcome::Absent {
        detail: "no CTM protocol on this compositor".into(),
    })
}

fn present() -> FakeProbe {
    FakeProbe(detect::ProbeOutcome::Present)
}

/// 🔴 **THE DEFAULT NIRI SEAM, AND IT IS A PANICKING ONE ON PURPOSE.**
///
/// `niri_pass` returns `None` when `NIRI_SOCKET` is unset, so the seam must never be reached in any
/// environment that does not name a socket. A fake that answered `Unavailable` instead would let
/// `detect` dial a socket on every environment and still pass every regression test below — the
/// exact shape of defect 07-04's X11 fixture, which stayed green against a fake while the real
/// arm never ran. So: loud.
struct MustNotCallNiri;

impl NiriSocket for MustNotCallNiri {
    fn version(&self, _socket: &str) -> NiriOutcome {
        panic!(
            "the niri seam must not be called when {NIRI_SOCKET_VAR} is unset — `niri_pass` has \
             to answer `None` without touching the socket"
        )
    }
}

/// A scripted seam.
struct FakeNiriSocket(NiriOutcome);

impl NiriSocket for FakeNiriSocket {
    fn version(&self, _socket: &str) -> NiriOutcome {
        self.0.clone()
    }
}

fn reachable(version: &str) -> FakeNiriSocket {
    FakeNiriSocket(NiriOutcome::Reachable {
        version: version.to_string(),
    })
}

fn unusable(detail: &str) -> FakeNiriSocket {
    FakeNiriSocket(NiriOutcome::Absent {
        detail: detail.to_string(),
    })
}

fn unreadable(reason: &str) -> FakeNiriSocket {
    FakeNiriSocket(NiriOutcome::Unavailable {
        reason: reason.to_string(),
    })
}

use std::collections::BTreeMap;

/// The one environment a niri host presents, with the socket named.
fn niri_env(socket: &str) -> FakeEnv {
    FakeEnv::new(&[
        (NIRI_SOCKET_VAR, socket),
        ("WAYLAND_DISPLAY", "wayland-1"),
        ("XDG_CURRENT_DESKTOP", "niri"),
    ])
}

// ---------------------------------------------------------------------------
// 1. No claim when the variable is unset — every pre-existing expectation
// ---------------------------------------------------------------------------

/// 🔴 **THE REGRESSION PAIR.** Four environment shapes that `detect` already answered, each
/// re-asserted with the panicking niri seam. If `detect` ever calls the socket on an environment
/// that does not name one, these panic rather than pass — which is the only form of "the tier is
/// inert" a test can actually check.
#[test]
fn an_environment_without_niri_socket_is_unchanged_and_never_calls_the_seam() {
    // A Hyprland claim the probe confirms.
    let hyprland = FakeEnv::new(&[("HYPRLAND_INSTANCE_SIGNATURE", "abc123")]);
    let d = detect::detect(&hyprland, &NoBus, &present(), &MustNotCallNiri);
    assert_eq!(d.kind, CompositorKind::Hyprland);
    assert!(d.authoritative, "the probe decided it");

    // …and the one it refutes, which is what this host answers today.
    let refuted = detect::detect(&hyprland, &NoBus, &absent(), &MustNotCallNiri);
    assert_eq!(
        refuted.kind,
        CompositorKind::Unknown,
        "an environment variable cannot outvote the compositor's own registry"
    );
    assert!(refuted.authoritative);

    // X11-only: a display with no Wayland display at all.
    let x11 = FakeEnv::new(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "x11")]);
    let d = detect::detect(&x11, &NoBus, &absent(), &MustNotCallNiri);
    assert_eq!(d.kind, CompositorKind::X11);

    // A desktop name alone still decides nothing.
    let desktop = FakeEnv::new(&[("XDG_CURRENT_DESKTOP", "GNOME")]);
    let d = detect::detect(&desktop, &NoBus, &absent(), &MustNotCallNiri);
    assert_eq!(d.kind, CompositorKind::Unknown);
    assert_eq!(d.hint, Some(CompositorKind::Gnome));
    assert_ne!(d.kind, CompositorKind::Gnome);

    // And the empty environment: `Unknown`, nothing confirmed.
    let d = detect::detect(&FakeEnv::empty(), &NoBus, &absent(), &MustNotCallNiri);
    assert_eq!(d.kind, CompositorKind::Unknown);

    // Every one of them carries the socket variable in the reported set, as `<unset>` — so the
    // evidence trail shows the tier was CONSIDERED, not skipped.
    for env in [&hyprland, &x11, &desktop] {
        let report = detect::env_pass(env);
        assert_eq!(report.niri_socket, None, "{report:?}");
        assert!(
            report.reported.iter().any(|(k, _)| *k == NIRI_SOCKET_VAR),
            "NIRI_SOCKET must be reported even when it decides nothing: {:?}",
            report.reported
        );
    }
}

/// D5's own words: the variable is **reported**, and only the roundtrip decides.
#[test]
fn niri_socket_is_one_of_the_reported_variables_and_is_not_decisive_on_its_own() {
    assert!(
        detect::REPORTED_VARS.contains(&NIRI_SOCKET_VAR),
        "D5: NIRI_SOCKET joins the reported set, in the order REPORTED_VARS names"
    );
    let env = niri_env("/run/user/1000/niri.wayland-1.sock");
    let report = detect::env_pass(&env);
    assert_eq!(
        report.niri_socket.as_deref(),
        Some("/run/user/1000/niri.wayland-1.sock")
    );
    // …and `env_pass` still makes NO decision from it: the decision needs the roundtrip.
    assert_eq!(report.decisive, None);
    // The evidence line names the value, so a reader can see the socket that was not dialled.
    let d = detect::detect(&env, &NoBus, &absent(), &unreadable("connect refused"));
    assert!(
        d.evidence
            .iter()
            .any(|e| e.contains("NIRI_SOCKET=/run/user/1000/niri.wayland-1.sock")),
        "the evidence trail must show the socket: {:?}",
        d.evidence
    );
}

// ---------------------------------------------------------------------------
// 2. A live socket decides — ABOVE the Hyprland probe's negative
// ---------------------------------------------------------------------------

/// 🔴 **THE CASE THIS HOST USED TO GET WRONG.** On niri the Wayland probe cannot bind
/// `hyprland_ctm_control_manager_v1`, so it answers `Absent` — which used to force `Unknown` even
/// though a perfectly good compositor was running and answering. With the niri tier ABOVE that
/// arm, the socket roundtrip decides.
#[test]
fn a_live_socket_decides_niri_even_when_the_hyprland_probe_finds_no_global() {
    let env = niri_env("/run/user/1000/niri.wayland-1.2388.sock");
    let d = detect::detect(
        &env,
        &NoBus,
        &absent(),
        &reachable("unstable 2026-10-01 (commit 2b321a9)"),
    );
    assert_eq!(
        d.kind,
        CompositorKind::Niri,
        "D5: NIRI_SOCKET plus a `Version` roundtrip is the niri decision, and it sits ABOVE the \
         Hyprland probe's negative — this is the host that used to answer `Unknown`"
    );
    assert!(
        d.authoritative,
        "a roundtrip on the compositor's own socket is authoritative evidence, not a hint"
    );
    assert!(
        d.evidence
            .iter()
            .any(|e| e.contains("[niri] DECIDER")
                && e.contains("unstable 2026-10-01 (commit 2b321a9)")),
        "the evidence trail must QUOTE the served version: {:?}",
        d.evidence
    );
    // A desktop name is still only a hint, even here.
    assert_eq!(d.hint, None, "'niri' is not in the desktop-name hint table");
}

/// The sibling the plan names: an UNAVAILABLE probe (no Wayland connection at all) also loses to
/// a live niri socket. That is the reason the tier is not "just another arm" — it has to win in
/// both probe shapes, or a host with no registry would still be named `Unknown`.
#[test]
fn a_live_socket_decides_niri_even_when_the_probe_cannot_run() {
    let env = niri_env("/run/user/1000/niri.wayland-1.2388.sock");
    let d = detect::detect(
        &env,
        &NoBus,
        &FakeProbe(detect::ProbeOutcome::Unavailable {
            reason: "no Wayland connection".into(),
        }),
        &reachable("unstable 2026-10-01 (commit 2b321a9)"),
    );
    assert_eq!(d.kind, CompositorKind::Niri);
    assert!(d.authoritative);
}

/// 🔴 **D11's CONFLICT, RESOLVED TOWARDS NIRI AND RECORDED.** A socket that answers while the
/// Wayland probe ALSO finds Hyprland's global is an ambiguous host, and D11's rationale is that on
/// any host running the CTM fork the Hyprland protocol is absent — so the substantive answer is
/// niri. The note is what keeps the ambiguity visible instead of resolved silently.
#[test]
fn a_live_socket_wins_over_a_present_hyprland_probe_and_records_the_conflict() {
    let env = niri_env("/run/user/1000/niri.wayland-1.2388.sock");
    let d = detect::detect(&env, &NoBus, &present(), &reachable("unstable 2026-10-01"));
    assert_eq!(d.kind, CompositorKind::Niri, "D11: niri wins the ambiguity");
    assert!(
        d.notes.iter().any(|n| n.contains("Hyprland")),
        "the conflict must be RECORDED, not silently dropped: {:?}",
        d.notes
    );
}

// ---------------------------------------------------------------------------
// 3. A dead socket never produces a false `Niri`
// ---------------------------------------------------------------------------

/// 🔴 **THE ANTI-FALSE-POSITIVE WITNESS, and the reason a stale `NIRI_SOCKET` is safe.** A
/// variable inherited from a dead session must never name a compositor that is not there.
#[test]
fn a_socket_that_answered_and_is_not_usable_does_not_conclude_niri() {
    let env = niri_env("/run/user/1000/stale-niri.sock");
    let d = detect::detect(
        &env,
        &NoBus,
        &absent(),
        &unusable("the niri socket refused the Version request: not this fork"),
    );
    assert_ne!(
        d.kind,
        CompositorKind::Niri,
        "a socket that answered and refused is NOT a niri meredian can talk to"
    );
    assert_eq!(
        d.kind,
        CompositorKind::Unknown,
        "and it falls through to the ordinary logic untouched"
    );
    let note = d
        .notes
        .iter()
        .find(|n| n.contains("niri"))
        .unwrap_or_else(|| panic!("a non-answering socket must leave a note: {:?}", d.notes));
    assert!(
        note.contains("not usable"),
        "the ABSENT note says the IPC is not usable there: {note}"
    );
    assert!(
        !note.contains("could not be read"),
        "and it must NOT read like the Unavailable note — 'I looked' and 'I could not look' are \
         different answers: {note}"
    );
}

/// The other dead-socket shape: the path exists in the environment but nothing answers.
///
/// ⚠️ **MEASURED, AND IT IS THE SHAPE THIS HOST ACTUALLY PRESENTS FOR A STALE VARIABLE.**
/// `NiriBackend::connect` maps a dial failure to `AdapterError::Unavailable`, so a socket that
/// cannot be reached at all arrives here as `Unavailable`, not `Absent`. The plan glossed a dead
/// socket path as `Absent`; the property it was protecting — never conclude niri — is what is
/// asserted, in BOTH shapes, below and above.
#[test]
fn a_socket_that_could_not_be_read_does_not_conclude_niri() {
    let env = niri_env("/run/user/1000/no-such-niri.sock");
    let d = detect::detect(
        &env,
        &NoBus,
        &absent(),
        &unreadable("connect(/run/user/1000/no-such-niri.sock): No such file or directory"),
    );
    assert_ne!(
        d.kind,
        CompositorKind::Niri,
        "an unreadable socket is not a compositor"
    );
    assert_eq!(d.kind, CompositorKind::Unknown);
    let note = d
        .notes
        .iter()
        .find(|n| n.contains("niri"))
        .unwrap_or_else(|| panic!("an unreadable socket must leave a note: {:?}", d.notes));
    assert!(
        note.contains("could not be read"),
        "the UNAVAILABLE note says the socket could not be read: {note}"
    );
}

/// The pair above, side by side, because an implementation that got one right and the other wrong
/// would pass whichever test covered only the other. This is the file's own 07-04 lesson restated.
#[test]
fn the_two_dead_socket_shapes_are_distinguishable_in_the_notes() {
    let env = niri_env("/run/user/1000/x.sock");
    let read = detect::detect(&env, &NoBus, &absent(), &unusable("refused"));
    let unread = detect::detect(&env, &NoBus, &absent(), &unreadable("no route to socket"));
    assert!(
        read.notes != unread.notes,
        "an Absent and an Unavailable socket must not leave the SAME note: {:?}",
        read.notes
    );
}

// ---------------------------------------------------------------------------
// The vocabulary: short name, round trip, and selectability
// ---------------------------------------------------------------------------

#[test]
fn niri_round_trips_through_the_short_name() {
    assert_eq!(CompositorKind::Niri.short_name(), "niri");
    assert_eq!(
        CompositorKind::from_short_name("niri"),
        CompositorKind::Niri
    );
    // 🔴 D5: UNGATED. No Cargo feature names the adapter, so `feature_key` is `None` — which is
    // not a capability claim, it is the reason a `--features …` rebuild hint would be a lie here.
    assert_eq!(
        CompositorKind::Niri.feature_key(),
        None,
        "niri is ungated: nothing in `[features]` compiles it, so there is no flag to name"
    );
    // And an unrecognised name still falls back rather than reaching for niri.
    assert_eq!(
        CompositorKind::from_short_name("niri-fork"),
        CompositorKind::Unknown
    );
}

/// 🔴 **D19: `compiled_backends()` CARRIES `niri` UNCONDITIONALLY, SO A NIRI SELECTION IS
/// HONOURABLE.** `backend = "niri"` in the config is a policy that can be kept rather than a
/// request that fails with "not compiled in". That is the whole point of the entry.
#[test]
fn niri_is_a_compiled_backend_so_a_named_selection_succeeds() {
    let compiled = meredian::backend_gate::compiled_backends();
    assert!(
        compiled.contains(&"niri"),
        "compiled_backends() must carry `niri` unconditionally — the adapter is ungated, so the \
         list cannot disagree with the binary; got {compiled:?}"
    );
    assert_eq!(
        detect::select(Some(CompositorKind::Niri)),
        Ok(CompositorKind::Niri)
    );
    assert_eq!(
        detect::select_compiled(CompositorKind::Niri),
        Ok(CompositorKind::Niri)
    );
}

/// 🔴 **D19: `AUTO_PRIORITY` DELIBERATELY DOES NOT GAIN NIRI.** `choose_auto` answers a
/// compile-time question that cannot see the compositor, so an ungated kind listed there would
/// win on every host — Hyprland included. The exclusion is now a substantive claim rather than a
/// consequence of the variant's absence, so it has to be pinned.
#[test]
fn auto_selection_still_excludes_niri() {
    assert!(
        !detect::AUTO_PRIORITY.contains(&CompositorKind::Niri),
        "`auto` must never pick niri: it is ungated, so it is present in every build and would \
         win everywhere"
    );
    assert_eq!(
        detect::choose_auto(&["niri"]),
        None,
        "a niri-only list has no documented-priority member, so `auto` refuses rather than guessing"
    );
    assert_eq!(
        detect::choose_auto(&["niri", "hyprland"]),
        Some(CompositorKind::Hyprland),
        "the documented priority still decides when several are compiled in"
    );
}

/// X11's exclusion is intact and the CONTRAST is now explicit: X11 is excluded because nothing in
/// v0.1 can drive it (Q-15), niri because it needs no feature and would always win. Two different
/// reasons for one absence, and a reader who merges them loses both.
#[test]
fn the_two_documented_exclusions_from_auto_priority_are_different_reasons() {
    assert!(!detect::AUTO_PRIORITY.contains(&CompositorKind::X11));
    assert!(!detect::AUTO_PRIORITY.contains(&CompositorKind::Niri));
    // X11's is a capability exclusion: it is compiled, and it still cannot tint.
    assert_eq!(detect::choose_auto(&["x11"]), None);
    // niri's is a visibility exclusion: it is compiled AND it can tint, so the only reason it is
    // absent is that `auto` cannot see the compositor.
    let niri_capability = meredian::status::chosen_capability(
        CompositorKind::Niri,
        &["niri"],
        meredian::status::FamilySignals::default(),
    );
    assert_eq!(
        niri_capability.tint,
        meredian::backend::TintCapability::Matrix
    );
}

/// `env_pass`'s `niri_socket` mirrors the variable, and an EMPTY value is still present — the
/// same rule `env_pass_treats_an_empty_signature_as_present` records for the Hyprland signature.
#[test]
fn env_pass_records_an_empty_niri_socket_as_present() {
    let env = FakeEnv::new(&[(NIRI_SOCKET_VAR, "")]);
    let report = detect::env_pass(&env);
    assert_eq!(report.niri_socket.as_deref(), Some(""));
}

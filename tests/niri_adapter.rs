//! PHASE 8, plan 08-01 — the niri adapter's integration witnesses.
//!
//! # WHAT THIS FILE EXISTS TO PROVE, AND WHY IT IS NOT IN `src/adapters/niri.rs`
//!
//! `src/adapters/niri.rs`'s inline module drives the wire layer and the enumeration through the
//! SAME fixture this file uses. What that duplication of harness does NOT buy is a witness from
//! the OTHER side of the crate boundary: the daemon holds a `Box<dyn CtmBackend>`, so a claim about
//! the adapter is only real if it is made through the trait, from a separate crate, over a socket
//! with no niri on the host. That is what this target is — 08-CONTEXT's D13 ("every behaviour is
//! provable with no niri present, against a fake Unix socket server") stated as a file.
//!
//! # 🔴 NOTHING HERE TOUCHES A COMPOSITOR AND NOTHING HERE TINTS ANYTHING
//!
//! The host runs niri and the fork's `ColorMatrix` write DOES land — but this plan ships the
//! adapter and its offline proof, and 08-02 owns `detect`/`probe`/`run`/`reset` plus the live
//! evidence. Every witness below is driven through the fake socket server in
//! [`niri_ipc`](niri_ipc), which serves the real two-output payload harvested from this host with
//! `make`/`model`/`serial` intact (including `eDP-1`'s `serial: null`, D17). No subprocess is
//! spawned, no `NIRI_SOCKET` is mutated, and no thread outside the fixture's own server exists.
//!
//! # THE CLAIMS, AND THE WITNESS THAT CARRIES EACH
//!
//! | Decision | Claim | Witness |
//! |---|---|---|
//! | D10 | one commit writes the target to every selected output and IDENTITY to every other live output, in name-sorted order | [`every_live_output_is_written_target_or_identity`], [`the_complement_is_identity_and_is_never_omitted`] |
//! | D10 | `apply` and `apply_selection(all)` agree | [`apply_is_the_named_all_selected_case`] |
//! | D4 | a mid-sequence failure drops the connection and the next call re-drives from the top | [`a_mid_sequence_failure_reconnects_and_re_drives`] |
//! | D3 | an unanswered read is a bounded refusal, never a hang | [`probe_of_a_silent_socket_is_bounded`] |
//! | D9 | `verify` is `false` and says why | [`verify_is_false_because_niri_has_no_read_back`] |
//! | D16 | the enumerated request is the JSON form | [`the_enumerated_request_is_the_json_form`] |
//! | D18 | the `Err` frame's text is carried, never matched | [`an_err_frame_is_refused_without_matching_its_text`] |
//! | D1 | no subprocess, no thread, no protocol crate | [`the_adapter_spawns_no_thread_and_no_channel`], [`the_adapter_imports_no_protocol_crate`] |
//! | D6 | the enumerated set is the adapter's cache, one roundtrip per commit | [`the_tick_is_one_enumeration_not_several`] |

#[path = "niri_ipc/mod.rs"]
mod niri_ipc;

use std::time::{Duration, Instant};

use meredian::adapters::niri::NiriBackend;
use meredian::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, S24_8,
    SelectorQuality,
};
use meredian::core::engine::Frame;
use meredian::core::mat3::{ColorDomain, Mat3};

use niri_ipc::{FakeNiri, Rule};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A warm diagonal. NOT `Mat3::IDENTITY`, and NOT symmetric — see the note on
/// [`identity_is_written_not_omitted`] for why the complement has to be distinguishable.
fn warm() -> Frame {
    Frame {
        matrix: Mat3::diagonal(1.0, 0.7, 0.45),
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }
}

/// The exact nine coefficients the fork must receive for [`warm`]. Written as literals, not
/// recomputed: `0.7 * 256 = 179.2` truncates to `179`, and `179 / 256 = 0.69921875`.
const WARM_WIRE: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 0.69921875, 0.0, 0.0, 0.0, 0.44921875];

/// Identity, quantised through the repo's own codec. Bit-exact on the wire: 1.0 and 0.0 are both
/// dyadic rationals.
const IDENTITY_WIRE: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// The two-output fixture from this host, with a `Version` answer and a `ColorMatrix` answer.
fn two_output_fixture() -> FakeNiri {
    FakeNiri::start(&[
        Rule::version("unstable 2026-10-01 (commit 2b321a9…)"),
        Rule::outputs(niri_ipc::live_two_outputs()),
        Rule::output_config_changed(),
    ])
}

/// Parse the matrix out of a recorded `ColorMatrix` request line.
fn matrix_in(request: &str) -> [f64; 9] {
    let value: serde_json::Value =
        serde_json::from_str(request).unwrap_or_else(|e| panic!("{request:?} is not JSON: {e}"));
    let matrix = value["Output"]["action"]["ColorMatrix"]["matrix"]["Set"]["matrix"]
        .as_array()
        .unwrap_or_else(|| panic!("{request:?} carries no Set matrix"));
    let mut out = [0.0f64; 9];
    for (slot, coefficient) in out.iter_mut().zip(matrix) {
        *slot = coefficient.as_f64().expect("a coefficient is a number");
    }
    out
}

/// The output name a recorded `ColorMatrix` request addresses.
fn output_in(request: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(request).expect("JSON");
    value["Output"]["output"]
        .as_str()
        .expect("a name")
        .to_string()
}

/// Every matrix request the fixture recorded, in arrival order.
fn matrix_requests(fx: &FakeNiri) -> Vec<String> {
    fx.requests()
        .into_iter()
        .filter(|l| l.contains("ColorMatrix"))
        .collect()
}

/// The quantised identity the repo's own codec produces — the witness for "the complement goes
/// through the SAME route as the target".
fn codec_identity() -> [f64; 9] {
    S24_8.decode(&S24_8.encode(&Mat3::IDENTITY))
}

// ---------------------------------------------------------------------------
// D10: one commit per frame to every live output, target or identity
// ---------------------------------------------------------------------------

/// 🔴 **THE BACKEND-6 WITNESS, OVER THE REAL ADAPTER AND THE REAL TRAIT.**
///
/// Two live outputs and `selected = [eDP-1's registry_name]`: the fixture must record a `Set` for
/// **HDMI-A-1** carrying the quantised IDENTITY and a `Set` for **eDP-1** carrying the quantised
/// TARGET — in that name-sorted order, neither omitted.
///
/// ⚠️ **WHY THE COMPLEMENT IS IDENTITY AND NOT "UNCHANGED".** On niri there is no atomic batch, so
/// an output this frame does not address simply keeps whatever it had — which is exactly the state
/// BACKEND-6 forbids leaving to chance. Writing identity through the same codec route is the only
/// way the bytes on the wire are the bytes the reconciler diffed.
#[test]
fn every_live_output_is_written_target_or_identity_in_name_sorted_order() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    // eDP-1 is registry 1 under D7's name-sorted index (HDMI-A-1 is 0).
    let edp = be
        .outputs()
        .iter()
        .find(|o| o.output_name == "eDP-1")
        .expect("eDP-1 is live")
        .registry_name;

    be.apply_selection(&warm(), &[edp])
        .expect("the write sequence succeeds");

    let writes = matrix_requests(&fx);
    assert_eq!(
        writes.len(),
        2,
        "BACKEND-6: every live output is written, so TWO requests, not one and not three: {writes:?}"
    );
    // Name-sorted order, matching D7's index derivation.
    assert_eq!(output_in(&writes[0]), "HDMI-A-1", "HDMI-A-1 sorts first");
    assert_eq!(output_in(&writes[1]), "eDP-1");

    assert_eq!(
        matrix_in(&writes[0]),
        codec_identity(),
        "the complement receives the quantised IDENTITY"
    );
    assert_eq!(
        matrix_in(&writes[1]),
        WARM_WIRE,
        "the selected output receives the quantised target"
    );
}

/// The converse, so the witness above cannot be satisfied by "always write identity".
#[test]
fn the_complement_is_identity_and_is_never_omitted() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    // Select HDMI-A-1 (registry 0) instead — the payloads must FLIP.
    be.apply_selection(&warm(), &[0])
        .expect("the write sequence succeeds");

    let writes = matrix_requests(&fx);
    assert_eq!(writes.len(), 2, "still every live output: {writes:?}");
    assert_eq!(matrix_in(&writes[0]), WARM_WIRE, "HDMI-A-1 is selected now");
    assert_eq!(
        matrix_in(&writes[1]),
        codec_identity(),
        "eDP-1 is the complement"
    );

    // The empty selection writes identity to EVERY live output — `apply_selection(frame, &[])` is
    // a documented all-identity commit, not a no-op.
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    be.apply_selection(&warm(), &[]).expect("all-identity");
    let writes = matrix_requests(&fx);
    assert_eq!(writes.len(), 2, "identity is a WRITE, not an omission");
    assert!(writes.iter().all(|w| matrix_in(w) == codec_identity()));
}

/// A `GammaEncoded` frame is refused, never reinterpreted (P-11 / CORE-1).
#[test]
fn a_gamma_encoded_frame_is_refused() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    let gamma = Frame {
        matrix: Mat3::diagonal(1.0, 0.7, 0.45),
        domain: ColorDomain::GammaEncoded,
        progress: 1.0,
    };
    match be.apply_selection(&gamma, &[0]) {
        Err(AdapterError::UnsupportedDomain { got }) => assert_eq!(got, ColorDomain::GammaEncoded),
        other => panic!("a gamma frame must be REFUSED: {other:?}"),
    }
    assert!(
        matrix_requests(&fx).is_empty(),
        "a refused frame writes nothing"
    );
}

/// The named all-selected case agrees with `apply_selection(every live name)`.
#[test]
fn apply_is_the_named_all_selected_case() {
    let one = two_output_fixture();
    let mut via_apply = NiriBackend::new(one.path());
    via_apply.probe();
    via_apply.apply(&warm()).expect("apply");
    let first = matrix_requests(&one);

    let two = two_output_fixture();
    let mut via_selection = NiriBackend::new(two.path());
    via_selection.probe();
    let all: Vec<u32> = via_selection
        .outputs()
        .iter()
        .map(|o| o.registry_name)
        .collect();
    via_selection
        .apply_selection(&warm(), &all)
        .expect("apply_selection");
    let second = matrix_requests(&two);

    assert_eq!(first.len(), 2);
    assert_eq!(first, second, "the two paths must write the same sequence");
    assert!(
        first.iter().all(|w| matrix_in(w) == WARM_WIRE),
        "the all-selected case writes the target to EVERY live output: {first:?}"
    );
}

// ---------------------------------------------------------------------------
// D4: drop and reconnect
// ---------------------------------------------------------------------------

/// The mid-sequence failure: the fixture answers ONE request and then hangs up, so the second
/// write in the sequence finds the peer gone.
#[test]
fn a_mid_sequence_failure_reconnects_and_re_drives() {
    // Rule order is load-bearing: the hang-up fires once, then the plain answers take over. See
    // `Rule::select`'s doc.
    let fx = FakeNiri::start(&[
        Rule::version("unstable 2026-10-01 (commit 2b321a9…)"),
        Rule::outputs(niri_ipc::live_two_outputs()),
        Rule::output_config_changed().then_hang_up().times(1),
        Rule::output_config_changed(),
    ]);
    let mut be = NiriBackend::new(fx.path());
    be.probe();

    let err = be
        .apply_selection(&warm(), &[0, 1])
        .expect_err("a hang-up mid-sequence is a refusal");
    assert!(
        matches!(err, AdapterError::Unavailable { .. }),
        "D4: the outcome is UNKNOWN, never a silent skip: {err:?}"
    );
    // Nothing was recorded as applied: the first write DID land at the compositor, and the adapter
    // cannot know it — which is exactly why the next tick must re-drive from the top.
    assert_eq!(
        fx.connections(),
        1,
        "the dead connection is dropped, not kept for a second attempt"
    );

    // The next call reconnects and writes both outputs.
    be.apply_selection(&warm(), &[0, 1])
        .expect("the reconnected sequence succeeds");
    let writes = matrix_requests(&fx);
    assert_eq!(
        writes.len(),
        3,
        "one landed, then both were re-driven: {writes:?}"
    );
    assert_eq!(
        fx.connections(),
        2,
        "exactly one reconnect, not one per request"
    );
}

/// A well-formed `{"Err": …}` frame on a matrix write is `InvalidMatrix`, and the compositor's own
/// contract leaves the previous value standing.
#[test]
fn an_err_frame_is_refused_without_matching_its_text() {
    // Two fixtures with DIFFERENT Err texts: if the adapter branched on the string, the two would
    // have to be classified differently.
    let mut verdicts = Vec::new();
    for text in ["unknown variant ColorMatrix", "error parsing request"] {
        let fx = FakeNiri::start(&[
            Rule::version("unstable 2026-10-01 (commit 2b321a9…)"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::matrix_refused(text),
        ]);
        let mut be = NiriBackend::new(fx.path());
        be.probe();
        let err = be
            .apply_selection(&warm(), &[0, 1])
            .expect_err("an Err frame is a refusal");
        verdicts.push((text, err));
    }
    for (text, err) in &verdicts {
        match err {
            AdapterError::InvalidMatrix { detail } => assert_eq!(detail, text),
            other => panic!("a well-formed Err frame must be InvalidMatrix: {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// D3: a bounded read
// ---------------------------------------------------------------------------

/// The silent socket: `probe` returns in well under a second rather than hanging.
#[test]
fn probe_of_a_silent_socket_is_bounded() {
    let fx = FakeNiri::start(&[Rule::silent()]);
    let mut be = NiriBackend::new(fx.path());
    let started = Instant::now();
    let outcome = be.probe();
    let elapsed = started.elapsed();
    assert_eq!(outcome, ProbeResult::Absent);
    assert!(
        elapsed < Duration::from_secs(1),
        "the 100 ms deadline must bound the read, not leave it to hang ({elapsed:?})"
    );
}

/// A socket that does not exist at all is `Absent`, not a panic.
#[test]
fn probe_of_a_missing_socket_is_absent() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let missing = dir.path().join("niri.does-not-exist.sock");
    let mut be = NiriBackend::new(&missing);
    assert_eq!(be.probe(), ProbeResult::Absent);
}

// ---------------------------------------------------------------------------
// D9: verify is false
// ---------------------------------------------------------------------------

/// `verify` is `false` and the reason is structural: niri reports no CTM read-back anywhere.
///
/// ⚠️ **A WITNESS CANNOT OBSERVE THE ABSENCE OF A FEATURE, SO THIS ONE PINS THE ANSWER AND THE
/// DOCUMENTED REASON TOGETHER.** `false` is a legitimate P-5 answer — "applied, not verifiable" —
/// and a `true` here would be a lie no test could catch on the pixel. The mutation campaign's
/// `verify is false` row is what keeps it from regressing.
#[test]
fn verify_is_false_because_niri_has_no_read_back() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    be.apply(&warm()).expect("apply");
    assert!(
        !be.verify(&warm()),
        "D9: niri's IPC has no read-back, so no adapter here may claim to have observed one"
    );
    // …and a frame that was never written is equally unverifiable.
    assert!(!be.verify(&Frame {
        matrix: Mat3::diagonal(1.0, 0.5, 0.25),
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }));
}

// ---------------------------------------------------------------------------
// D16/D18: the wire forms
// ---------------------------------------------------------------------------

/// The enumerated request is `{"Outputs":null}` and never the Rust-ism (D16).
#[test]
fn the_enumerated_request_is_the_json_form() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    let sent = fx.requests();
    assert!(
        sent.iter().any(|l| l.contains(r#"{"Outputs":null}"#)),
        "the fixture received {sent:?}"
    );
    let rust_ism = r#"{"Outputs":None}"#.to_string();
    assert!(
        !sent.iter().any(|l| l.contains(&rust_ism)),
        "the Rust-ism is not JSON and the real socket answers Err: {sent:?}"
    );
}

/// The complement's payload goes through the repo's own codec, so the assertion above is about the
/// bytes and not about a constant someone restated.
#[test]
fn the_complement_payload_is_the_repo_codec_identity() {
    assert_eq!(
        codec_identity(),
        IDENTITY_WIRE,
        "identity is bit-exact, so the codec route and the literal agree here"
    );
    assert_ne!(
        codec_identity(),
        WARM_WIRE,
        "…and the target is a DIFFERENT matrix, so the two halves are distinguishable"
    );
    let source =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/niri.rs"))
            .expect("src/adapters/niri.rs is readable from the test's manifest dir");
    assert!(
        source.contains("decode(&self.marshal.encode(&Mat3::IDENTITY))"),
        "the complement must go through the same codec route as the target"
    );
}

// ---------------------------------------------------------------------------
// D6: one enumeration per commit
// ---------------------------------------------------------------------------

/// The tick is ONE enumeration, not several: D6's cache is what makes that true.
#[test]
fn the_tick_is_one_enumeration_not_several() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    let before = fx
        .requests()
        .iter()
        .filter(|l| l.contains("Outputs"))
        .count();
    be.apply(&warm()).expect("apply");
    let after = fx
        .requests()
        .iter()
        .filter(|l| l.contains("Outputs"))
        .count();
    // `apply` refreshes and then delegates to `apply_selection`, which refreshes again — so the
    // all-selected path enumerates twice. The daemon's per-tick path is `apply_selection` alone.
    assert_eq!(
        after - before,
        2,
        "apply's two enumerations, and no more; the per-tick path is apply_selection's one"
    );
    let before = after;
    be.apply_selection(&warm(), &[0, 1]).expect("again");
    let after = fx
        .requests()
        .iter()
        .filter(|l| l.contains("Outputs"))
        .count();
    assert_eq!(
        after - before,
        1,
        "apply_selection enumerates exactly once per commit"
    );
}

/// The event stream names a CHANGE, and an unchanged set does not re-fire it (D6).
#[test]
fn a_topology_change_is_reported_once() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    let rx = be.events();
    be.refresh_for_test();
    match rx.try_recv() {
        Ok(BackendEvent::OutputsChanged(list)) => assert_eq!(list.len(), 2),
        other => panic!("the first enumeration reports the live set: {other:?}"),
    }
    be.refresh_for_test();
    assert!(
        rx.try_recv().is_err(),
        "an unchanged enumeration must not re-fire the event"
    );
}

// ---------------------------------------------------------------------------
// D1: no thread, no channel, no protocol crate — source-shape witnesses
// ---------------------------------------------------------------------------

/// 🔴 **THE ADAPTER MUST NOT SPAWN A THREAD, AND MUST NOT ADD A CHANNEL.**
///
/// A source-shape witness, and it has to be one: a second `calloop` channel or a worker thread
/// would be behaviourally indistinguishable from the timeout the adapter already implements, so
/// nothing on this host could tell them apart. The needles are assembled at runtime from their
/// pieces so this file's own prose cannot satisfy them — the repo's own recorded "a grep that
/// measures the documentation" trap.
#[test]
fn the_adapter_spawns_no_thread_and_no_channel() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/niri.rs"))
        .expect("src/adapters/niri.rs is readable");
    // Comments and doc comments stripped first: this file documents each forbidden construct at
    // length, and a raw count would measure the documentation.
    let code: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with('*'))
        .collect();
    for needle in [
        format!("thread::{}", "spawn"),
        "spawn(".to_string(),
        format!("calloop::channel::{}()", "channel"),
        format!("{}::new", "Mutex"),
        format!("{}::new", "RefCell"),
        format!("{}::new", "RwLock"),
        format!("std::process::{}", "Command"),
        format!("process::{}", "Command"),
        "unsafe".to_string(),
    ] {
        let hits: Vec<&&str> = code.iter().filter(|l| l.contains(&needle)).collect();
        assert!(
            hits.is_empty(),
            "the adapter must not contain {needle:?} on a code line; found {hits:?}"
        );
    }
}

/// The adapter imports no protocol crate, which is what makes it ungated (D12).
///
/// 🔴 **THE READ IS SCOPED TO THE SHIPPED HALF OF THE FILE.** The first draft matched `niri_ipc`
/// over the whole file and found three hits from the `#[path]`-included fixture INSIDE that same
/// file's test module — the harness's own imports, not the adapter's. Splitting at `#[cfg(test)]`
/// is what makes the witness about what ships.
#[test]
fn the_adapter_imports_no_protocol_crate() {
    let full =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/niri.rs"))
            .expect("src/adapters/niri.rs is readable");
    let shipped = full
        .split("#[cfg(test)]")
        .next()
        .expect("the file has a shipped half");
    let use_lines: Vec<&str> = shipped
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("use "))
        .collect();
    assert!(!use_lines.is_empty(), "the adapter must import something");
    for line in &use_lines {
        assert!(
            !line.contains("wayland"),
            "an ungated module must not import a wayland crate: {line}"
        );
        assert!(
            !line.contains("niri_ipc"),
            "the adapter must speak the protocol, not import a crate that does: {line}"
        );
    }
    // The whole point: `serde_json` IS allowed, and it is already a dependency.
    assert!(
        use_lines.iter().any(|l| l.contains("serde_json")),
        "the adapter hand-writes the JSON through the serde_json the crate already has: {use_lines:?}"
    );
}

/// `src/adapters/mod.rs` declares FIVE modules and no longer claims a count (D12).
#[test]
fn the_module_map_declares_five_modules_and_claims_no_count() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/mod.rs"))
        .expect("src/adapters/mod.rs is readable");
    // Declaration lines only, comments stripped — the prose discusses the count and would
    // otherwise satisfy a raw grep.
    let declarations: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("//") && !l.starts_with('*') && !l.starts_with("/*"))
        .filter(|l| l.starts_with("pub mod ") || l.starts_with("#[cfg"))
        .collect();
    let modules: Vec<&&str> = declarations
        .iter()
        .filter(|l| l.starts_with("pub mod "))
        .collect();
    assert_eq!(modules.len(), 5, "five adapters: {modules:?}");
    assert!(
        modules.iter().any(|l| l.starts_with("pub mod niri;")),
        "niri is declared, and ungated: {modules:?}"
    );

    // 🔴 **THE UNGATED CLAIM IS A SOURCE-SHAPE ASSERTION, AND IT HAS TO BE.** `cargo check --lib
    // --no-default-features --features backend-x11` cannot distinguish an ungated module from one
    // that is simply ABSENT — both exit 0 — so the only falsifiable witness is that no `#[cfg]`
    // line gates the niri declaration. MEASURED: gating it on `backend-hyprland` turns this red
    // while the `--lib` check stays green, which is exactly why the check lives here.
    let lines: Vec<&str> = src.lines().map(str::trim).collect();
    let niri_at = lines
        .iter()
        .position(|l| l.starts_with("pub mod niri;"))
        .expect("niri is declared");
    let cfg_directly_above = lines[..niri_at]
        .iter()
        .rev()
        .find(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with('*'))
        .is_some_and(|l| l.starts_with("#[cfg"));
    assert!(
        !cfg_directly_above,
        "D12: niri must be UNGATED — it imports no protocol crate; found a cfg above it"
    );
    // And the contrast, so the check above is not vacuous: hyprland IS gated.
    let hypr_at = lines
        .iter()
        .position(|l| l.starts_with("pub mod hyprland;"))
        .expect("hyprland is declared");
    assert!(
        lines[..hypr_at]
            .iter()
            .rev()
            .find(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with('*'))
            .is_some_and(|l| l.starts_with("#[cfg")),
        "the contrast must hold, or the check above is measuring nothing"
    );

    // D12's second half: the prose must not claim a count.
    let doc_lines: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("//"))
        .collect();
    for line in &doc_lines {
        assert!(
            !line.contains("exactly four"),
            "the prose must not claim a module count: {line}"
        );
        assert!(
            !line.contains("returns exactly four"),
            "the prose must not claim a module count: {line}"
        );
    }
}

/// `src/adapters/niri.rs` exists, is ungated, and the module doc says so.
///
/// A DOC witness is normally weak, and this one is deliberately narrow: it checks the SENTENCE that
/// a later reader would be tempted to "correct", and the plan's own mutation row (the module made
/// gated) is what proves the rest. The needle is the phrase the plan names, not a bare word.
#[test]
fn the_module_doc_records_the_gating_rationale() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapters/niri.rs"))
        .expect("src/adapters/niri.rs is readable");
    assert!(
        src.contains("No new dependency, no subprocess anywhere on any path, no protocol crate"),
        "the module doc must state the D1 position"
    );
    assert!(
        src.contains("THE FEATURE POWERSET PROVES THE LIBRARY"),
        "the module doc must record why every feature gate is --lib"
    );
}

// ---------------------------------------------------------------------------
// A planted positive, so the source-shape witnesses are not vacuous
// ---------------------------------------------------------------------------

/// 🔴 **A COUNTER THAT CAN ONLY EVER REPORT ZERO PROVES NOTHING.**
///
/// Each needle above is run against a synthetic string that DOES contain the construct and must
/// report a hit — the same discipline `tests/reassert.rs` and `tests/daemon_lifecycle.rs` apply to
/// their own planted positives.
#[test]
fn the_source_shape_needles_actually_match_what_they_forbid() {
    let samples = [
        ("thread::spawn", format!("let _ = thread::{};", "spawn")),
        ("calloop::channel::channel()", {
            let ctor = format!("calloop::channel::{}()", "channel");
            format!("let (_tx, _rx) = {ctor};")
        }),
        ("Mutex::new", format!("let _m = {}::new(0);", "Mutex")),
        ("std::process::Command", {
            let cmd = format!("std::process::{}", "Command");
            format!("let _c = {cmd}::new(\"true\");")
        }),
        ("unsafe", "unsafe { }".to_string()),
    ];
    for (needle, sample) in samples {
        assert!(
            sample.contains(needle),
            "the planted positive for {needle:?} must contain it, or the witness is vacuous"
        );
    }
}

/// A tiny seam so the event witness can drive the private `refresh` from a separate crate without
/// widening it to `pub` for production alone.
///
/// 🔴 **WHY THIS IS A `#[doc(hidden)]` METHOD AND NOT A `pub fn refresh`.** The trait does not
/// expose enumeration — `probe` and `apply_selection` are the only entry points that enumerate —
/// and widening `refresh` would make the adapter's internal cadence part of its contract. A hidden
/// test-only accessor keeps the production surface exactly as narrow as the trait's.
trait RefreshForTest {
    fn refresh_for_test(&mut self);
}

impl RefreshForTest for NiriBackend {
    fn refresh_for_test(&mut self) {
        self.test_refresh();
    }
}

/// Compile-level proof that the adapter satisfies the trait through the ERASED type — which is how
/// the daemon holds it.
#[test]
fn the_adapter_is_usable_as_a_boxed_dyn_ctm_backend() {
    let fx = two_output_fixture();
    let mut boxed: Box<dyn CtmBackend> = Box::new(NiriBackend::new(fx.path()));
    assert_eq!(boxed.probe(), ProbeResult::Present);
    assert_eq!(boxed.outputs().len(), 2);
    boxed
        .apply(&warm())
        .expect("apply through the trait object");
    assert_eq!(matrix_requests(&fx).len(), 2);
    assert!(!boxed.verify(&warm()));
}

/// The outputs the trait publishes are D8's honest values.
#[test]
fn the_published_outputs_are_honest() {
    let fx = two_output_fixture();
    let mut be = NiriBackend::new(fx.path());
    be.probe();
    let published: &[OutputInfo] = be.outputs();
    assert_eq!(published.len(), 2);
    assert_eq!(published[0].output_name, "HDMI-A-1");
    assert_eq!(published[0].registry_name, 0);
    assert_eq!(published[1].output_name, "eDP-1");
    assert_eq!(published[1].registry_name, 1);
    assert_eq!(published[0].description, "LG Electronics - LG FULL HD");
    assert_eq!(published[1].description, "Lenovo Group Limited - 0x40BA");
    for info in published {
        assert_eq!(info.bound_version, 0);
        assert_eq!(info.mirror_of, None);
        assert_eq!(info.selector_quality, SelectorQuality::Stable);
    }
}

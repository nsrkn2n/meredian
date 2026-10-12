// 🔴 TDD RED for plan 08-01, Task 1: the framed IPC layer over `$NIRI_SOCKET`.
// The tests come first; the implementation is written against them.

#[cfg(test)]
#[path = "../../tests/niri_ipc/mod.rs"]
mod niri_ipc;

#[cfg(test)]
mod tests {
    use super::*;

    // 🔴 THE `#[path]` IS TWO LEVELS UP, AND ITS ANCHOR IS `src/adapters/` — the directory holding
    // `niri.rs`. This module is declared at the FILE's top level rather than inside an inline
    // module, and that is load-bearing: a `#[path]` on a `mod` inside an INLINE module is anchored
    // at the directory that inline module would live in, which for `src/adapters/niri.rs` is
    // `src/adapters/niri/tests/` — a directory that does not exist, so every `..` in the joined
    // path has to traverse nothing. MEASURED: the inline form fails to compile with
    // `couldn't read` at both `../../../…` and `../../../../…`; this form resolves. The
    // `tests/niri_adapter.rs` target includes the SAME FILE the ordinary way — `"niri_ipc/mod.rs"`
    // with no prefix, anchored at `tests/` — exactly as `tests/output_mirror.rs` includes
    // `tests/topology_fake/mod.rs`. ONE definition, two including targets, no copy.
    use niri_ipc::{FakeNiri, Matcher, Rule};
    use std::time::Instant;

    fn fixture(rules: &[Rule]) -> FakeNiri {
        FakeNiri::start(rules)
    }

    // -- D13 fixture 1: a Version roundtrip -------------------------------------------

    #[test]
    fn niri_version_roundtrip_returns_the_served_string() {
        let fx = fixture(&[Rule::version("unstable 2026-10-01 (commit 2b321a9…)")]);
        let mut be = NiriBackend::new(fx.path());
        assert_eq!(be.version().unwrap(), "unstable 2026-10-01 (commit 2b321a9…)");
    }

    // -- D16: the enumerated request's byte form --------------------------------------

    #[test]
    fn niri_outputs_is_the_exact_json_form_and_never_the_rust_ism() {
        let fx = fixture(&[Rule::version("v"), Rule::outputs(niri_ipc::live_two_outputs())]);
        let mut be = NiriBackend::new(fx.path());
        let _ = be.outputs_map().unwrap();
        let sent = fx.requests();
        assert!(
            sent.iter().any(|l| l.contains(r#"{"Outputs":null}"#)),
            "the enumerated request must be the JSON form; the fixture received {sent:?}"
        );
        let rust_ism = format!("{}", r#"{"Outputs":None}"#);
        assert!(
            !sent.iter().any(|l| l.contains(&rust_ism)),
            "the Rust-ism is not JSON and the real socket answers Err; found it in {sent:?}"
        );
    }

    // -- D18/D9: an Err frame is recognised, and its text is never matched -------------

    #[test]
    fn niri_a_well_formed_err_frame_is_recognised_and_its_text_is_never_matched() {
        let fork_text = "unknown variant ColorMatrix";
        let other_text = "error parsing request";
        let mut errors = Vec::new();
        for text in [fork_text, other_text] {
            let fx = fixture(&[
                Rule::version("v"),
                Rule::outputs(niri_ipc::live_two_outputs()),
                Rule::matrix_refused(text),
            ]);
            let mut be = NiriBackend::new(fx.path());
            let err = be
                .set_matrix("eDP-1", [1.0; 9])
                .expect_err("an Err frame is not a success");
            errors.push((text, err));
        }
        // The two texts are DIFFERENT, so a build that branched on the string would have to treat
        // them differently; the adapter carries the text and decides on the VARIANT.
        assert_ne!(fork_text, other_text);
        for (text, err) in &errors {
            match err {
                NiriIpcError::Refused { message } => assert_eq!(message, text),
                other => panic!("a well-formed Err frame must be the Refused variant: {other:?}"),
            }
        }
    }

    // -- D13 fixture 4: the 100 ms deadline -------------------------------------------

    #[test]
    fn niri_the_silent_socket_refuses_within_the_deadline_rather_than_hanging() {
        let fx = fixture(&[Rule::silent()]);
        let mut be = NiriBackend::new(fx.path());
        let started = Instant::now();
        let err = be.version().expect_err("a silent socket is not a reply");
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "the read must be bounded by the adapter's own deadline, not left to hang ({elapsed:?})"
        );
        assert!(
            matches!(err, NiriIpcError::OutcomeUnknown { .. }),
            "a timeout is OUTCOME-UNKNOWN, never a silent skip: {err:?}"
        );
    }

    // -- D13 fixture 5: drop and reconnect --------------------------------------------

    #[test]
    fn niri_the_mid_sequence_eof_drops_the_connection_and_the_next_request_reconnects() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::any_reply_then_hang_up_once(),
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::output_config_changed(),
        ]);
        let mut be = NiriBackend::new(fx.path());
        assert!(be.version().is_ok(), "the roundtrip that the hang-up follows");
        assert!(
            be.outputs_map().is_err(),
            "the follow-up request must fail: the connection was dropped mid-sequence"
        );
        assert_eq!(fx.connections(), 2, "the failure reconnects on the next request");
        assert!(be.outputs_map().is_ok(), "and the reconnected socket serves it");
    }

    // -- the read bound needs a LENGTH cap, not only a timeout ------------------------

    #[test]
    fn niri_an_over_long_reply_is_the_same_outcome_unknown_refusal_as_a_timeout() {
        let huge = "x".repeat(70_000);
        let fx = fixture(&[
            Rule::version("v"),
            Rule::line(Matcher::Version, &huge),
        ]);
        let mut be = NiriBackend::new(fx.path());
        let err = be.version().expect_err("an over-long line is a refusal");
        assert!(
            matches!(err, NiriIpcError::OutcomeUnknown { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn niri_a_malformed_reply_is_an_outcome_unknown_refusal() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::line(Matcher::Version, "this is not json"),
        ]);
        let mut be = NiriBackend::new(fx.path());
        let err = be.version().expect_err("a malformed reply is a refusal");
        assert!(
            matches!(err, NiriIpcError::OutcomeUnknown { .. }),
            "{err:?}"
        );
    }

    // -- D18: the two envelopes' exact byte forms -------------------------------------

    #[test]
    fn niri_set_matrix_writes_the_set_envelope_for_the_named_output() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::output_config_changed(),
        ]);
        let mut be = NiriBackend::new(fx.path());
        let matrix = [1.0, 0.0, 0.0, 0.0, 0.69921875, 0.0, 0.0, 0.0, 0.44921875];
        be.set_matrix("eDP-1", matrix).unwrap();
        let sent = fx.requests();
        let last = sent.last().expect("the fixture recorded the request");
        assert!(last.contains(r#""output":"eDP-1""#), "{last}");
        assert!(last.contains(r#""ColorMatrix""#), "{last}");
        assert!(last.contains(r#""Set""#), "{last}");
        assert!(last.contains("0.69921875"), "{last}");
    }

    #[test]
    fn niri_reset_output_writes_the_reset_envelope() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::output_config_changed(),
        ]);
        let mut be = NiriBackend::new(fx.path());
        be.reset_output("eDP-1").unwrap();
        let sent = fx.requests();
        let last = sent.last().expect("the fixture recorded the request");
        assert!(last.contains(r#""output":"eDP-1""#), "{last}");
        assert!(last.contains(r#""ColorMatrix""#), "{last}");
        assert!(last.contains(r#""Reset":null"#), "{last}");
        assert!(!last.contains(r#""Set""#), "{last}");
    }
}

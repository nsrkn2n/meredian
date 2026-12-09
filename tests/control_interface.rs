//! L1: the override state machine, exhaustively, plus CONTROL-2's method set as the bus exposes it.
//!
//! Run with `cargo test --test control_interface`. NEVER `--lib` — this project has shipped a plan
//! that used `--lib` to run a `tests/*.rs` file and got a vacuous pass.
//!
//! ## WHY THE MATRIX IS BUILT FROM `ALL`, NOT RESTATED
//!
//! If the test lists the pairs it wants to check, a state or verb added later is silently untested
//! and the matrix reports success anyway. Building it from `Override::ALL` x `Verb::ALL` means a new
//! variant cannot be added without the test's own pair count changing, and `pairs.len() == 25` is
//! asserted so an emptied `ALL` fails rather than passing vacuously.
//!
//! ## WHY THE INVARIANT IS RE-CHECKED AFTER EVERY TRANSITION
//!
//! A transition table can be perfectly self-consistent and still contradict CONTROL-5's "two distinct
//! override states" if some pair yields `Disabled` while the caller believes the schedule is still
//! running. The invariant `enabled() == !is_standing()` is asserted on the RESULT of every
//! single pair, not once at the end.
//!
//! ## WHY THE METHOD SET IS READ FROM THE GENERATED XML, NOT FROM A CONSTANT
//!
//! CONTROL-2's requirement is a *fixed set of three names*. Asserting "does not contain SetStrength"
//! against a constant that the test itself defines is satisfied by an empty string. So the names here
//! are collected from the introspection XML that zbus's macro generates from the real impl, via
//! `meredian::control::dbus_iface::interface_xml` — the same macro that will serve the calls.
//!
//! ## 🔴 XML COMMENTS ARE STRIPPED BEFORE ANY NAME IS COLLECTED
//!
//! zbus embeds doc comments into the introspection as `<!-- ... -->` blocks (measured — see the dump
//! in `04-01-SUMMARY.md`), and this file's own doc comments quote D-Bus method names. A scanner that
//! ran over the raw XML could therefore "find" a method name that exists only inside a comment, which
//! is the same defect as the grep-counted assertion in a different costume. `strip_xml_comments` runs
//! first, so a name must come from a real element to be counted.

use meredian::control::{Override, STATUS_KEYS, Verb, apply};

#[test]
fn override_machine_is_a_pure_function_over_every_state_and_verb() {
    // Assert the array lengths FIRST, so a failure names which array shrank instead of reporting a
    // confusing pair count.
    assert_eq!(
        Override::ALL.len(),
        5,
        "Override::ALL lost a state; the matrix below is enumerated from it (four pins + none)"
    );
    assert_eq!(
        Verb::ALL.len(),
        4,
        "Verb::ALL lost a variant; the matrix below is enumerated from it"
    );

    // `SetEnabled` takes an argument, so its two argument values are separate ROWS rather than being
    // folded into one: a row that passes for `Some(true)` says nothing about `Some(false)`.
    let mut pairs: Vec<(Override, Verb, Option<bool>)> = Vec::new();
    for state in Override::ALL {
        for verb in Verb::ALL {
            match verb {
                Verb::SetEnabled => {
                    pairs.push((state, verb, Some(true)));
                    pairs.push((state, verb, Some(false)));
                }
                _ => pairs.push((state, verb, None)),
            }
        }
    }

    assert_eq!(
        pairs.len(),
        25,
        "5 states x 3 non-SetEnabled verbs (Toggle, On, Off) = 15 rows, plus SetEnabled with 2 \
         argument values x 5 states = 10 rows. 15 + 10 = 25. Asserted rather than computed so that \
         adding a verb, a state or an argument value fails here instead of silently enlarging the \
         matrix."
    );

    // BOTH phases: normalization is phase-dependent (`Toggle`/`On` collapse to `None` when the
    // pin agrees with the schedule), so a matrix that only ran at night would miss the day arm
    // where a warm ephemeral pin is the honest result.
    for night in [false, true] {
        for &(state, verb, arg) in &pairs {
            let result = apply(state, verb, arg, night);
            let where_ = format!("apply({state:?}, {verb:?}, {arg:?}, night = {night})");

            // The result must be a real state, or `apply` invented one.
            assert!(
                Override::ALL.contains(&result),
                "{where_} produced {result:?}, which is not in Override::ALL"
            );

            // 🔴 THE INVARIANT, per row. CONTROL-5's two policies are only distinct if exactly one
            // of them means "the schedule may not act", and `is_standing()` is the only place that
            // is decided; `enabled()` must be its negation.
            assert_eq!(
                result.enabled(),
                !result.is_standing(),
                "{where_} produced {result:?}, violating enabled() == !is_standing()"
            );

            // A standing pin is exactly what suppresses the schedule's next transition, so the
            // two helpers must partition the pins and agree on `None` being neither.
            assert!(
                !(result.is_standing() && result.is_ephemeral()),
                "{where_}: a pin cannot be both standing and ephemeral"
            );
            if result != Override::None {
                assert!(
                    result.is_standing() || result.is_ephemeral(),
                    "{where_}: every non-`None` state is a pin with one lifetime"
                );
            }

            // The wire and JSON conversions must round-trip, or a `PropertiesChanged` client
            // reads a different value from the one the state machine chose.
            assert_eq!(
                Override::from_u(result.as_u()),
                Some(result),
                "{where_}: as_u/from_u do not round-trip for {result:?}"
            );
            assert_eq!(
                Override::from_key(result.as_str()),
                Some(result),
                "{where_}: as_str/from_key do not round-trip for {result:?}"
            );
        }
    }
}

#[test]
fn toggle_from_off_for_now_resumes_the_schedule_and_never_disables() {
    use meredian::core::engine::{PinLifetime, PinValue};

    let warm_ephemeral = Override::Pin {
        value: PinValue::Warm,
        lifetime: PinLifetime::UntilNextTransition,
    };
    // A WHOLE-VECTOR assertion, not a `contains`. A `contains` here would be satisfied by this
    // file's own doc comments and by a table with any one correct entry.
    //
    // TWO vectors, one per phase, because normalization is the phase-dependent half: at night a
    // warm pin agrees with the schedule and collapses; by day a neutral one does.
    let toggles_at = |night: bool| -> Vec<Override> {
        Override::ALL
            .iter()
            .map(|s| apply(*s, Verb::Toggle, None, night))
            .collect()
    };
    assert_eq!(
        toggles_at(true),
        vec![
            Override::OffForNow, // none          -> neutral pin (the schedule is warm)
            Override::None,      // off-for-now   -> warm agrees with the night schedule: collapses
            Override::None,      // disabled      -> standing pin lifted
            Override::OffForNow, // warm ephemeral -> neutral does NOT agree: kept
            Override::None,      // warm standing -> standing pin lifted
        ],
        "Toggle over Override::ALL at NIGHT must be exactly this, in Override::ALL order"
    );
    assert_eq!(
        toggles_at(false),
        vec![
            warm_ephemeral, // none          -> warm pin (the schedule is neutral)
            warm_ephemeral, // off-for-now   -> warm does NOT agree: kept
            Override::None, // disabled      -> standing pin lifted
            Override::None, // warm ephemeral -> neutral agrees with the day schedule: collapses
            Override::None, // warm standing -> standing pin lifted
        ],
        "Toggle over Override::ALL by DAY must be exactly this, in Override::ALL order"
    );
}

#[test]
fn the_forbidden_direction_is_refused() {
    // `off-for-now -> disabled` would silently upgrade a temporary command into a standing override
    // and make Toggle non-invertible in user terms. Asserted PRESENT and asserted REFUSED.
    let from = Override::OffForNow;
    let to = apply(from, Verb::Toggle, None, true);
    assert_eq!(
        to,
        Override::None,
        "Toggle from OffForNow at night must resume, not disable"
    );
    // BOTH phases: by day the toggle honestly lands on a warm ephemeral pin, but it must NEVER
    // become standing. That is the forbidden direction, and it is refused in either phase.
    for night in [false, true] {
        let to = apply(from, Verb::Toggle, None, night);
        assert_ne!(
            to,
            Override::Disabled,
            "🔴 the forbidden off-for-now -> disabled transition must never be reachable \
             (night = {night})"
        );
        assert!(
            !to.is_standing(),
            "🔴 Toggle must never construct a standing pin from an ephemeral one; got {to:?} \
             (night = {night})"
        );
    }
}

#[test]
fn off_does_not_lift_a_standing_override() {
    // `off` means "stop tinting now". It must NOT hand control back to the schedule for free, or a
    // client can clear a standing override without asking for it.
    assert_eq!(
        apply(Override::Disabled, Verb::Off, None, true),
        Override::Disabled,
        "`off` must not lift a standing user override"
    );
}

#[test]
fn set_enabled_true_clears_any_ephemeral_override() {
    // This is the forcing function for CONTROL-2's RECORDED `Override` property: on this transition
    // `Enabled` stays TRUE, so a client watching only `Enabled` observes nothing at all.
    assert_eq!(
        apply(Override::OffForNow, Verb::SetEnabled, Some(true), true),
        Override::None,
        "SetEnabled(true) is POLICY (the schedule governs), so it clears an ephemeral override"
    );
    assert_eq!(
        apply(Override::OffForNow, Verb::Toggle, None, true),
        Override::None,
        "Toggle from OffForNow lands in the same state as SetEnabled(true), which is why the \
         Override property exists: Enabled is true in both cases"
    );
}

/// 🔴 THE STATUS KEY SET IS **NINE**, AND THE COUNT IS PART OF THE CONTRACT.
///
/// ## ⚠️ WHY THIS WAS FIVE, BECAME EIGHT, AND IS NOW NINE — RECORDED, NOT DISCOVERED
///
/// The sentence this assertion replaced read *"a sixth key is a silent interface change"*, and it
/// was TRUE when `04-CONTEXT.md` wrote it. `07-CONTEXT.md` (RESILIENCE-4 / RESILIENCE-5, plan
/// 07-03) deliberately extended the set with `desired`, `applied` and `verified` — the three
/// honest-status strings. The NINTH, `fade` — the engine's derived fade direction — is recorded in
/// the comment above [`STATUS_KEYS`] (`src/control/mod.rs`), which is the record this test holds
/// the interface to.
///
/// The rule that survived every extension is the one this test enforces: the set is
/// whole-set-equal to the documented names, so an **unrecorded** tenth key fails here instead of
/// shipping. The message below says so in the same words the old one used, because the next
/// reader is the one who has to record the next addition.
#[test]
fn status_key_set_is_exactly_the_nine_documented_keys() {
    assert_eq!(
        STATUS_KEYS.len(),
        9,
        "🔴 the status key count is itself part of the contract. 04-CONTEXT fixed five; 07-CONTEXT \
         recorded `desired`/`applied`/`verified` as the deliberate 5 -> 8 extension (RESILIENCE-4 + \
         RESILIENCE-5); the NINTH, `fade` (the engine's fade direction), is recorded in \
         `src/control/mod.rs` above the constant. An UNRECORDED tenth key is a silent interface \
         change."
    );
    let mut got = STATUS_KEYS.to_vec();
    got.sort_unstable();
    let mut want = vec![
        // 04-CONTEXT's five.
        "enabled",
        "override",
        "t",
        "transitioning",
        "next_transition",
        // 07-CONTEXT's three, recorded in `src/control/mod.rs` above the constant.
        "desired",
        "applied",
        "verified",
        // The recorded NINTH — the engine's fade direction, four spellings from
        // `FadeState::as_str`.
        "fade",
    ];
    want.sort_unstable();
    assert_eq!(
        got, want,
        "🔴 Status() must emit EXACTLY these nine keys — a tenth is a silent interface change"
    );

    // 🔴 ORDER IS THE CONTRACT TOO, and the whole-set comparison above cannot see it: `got` and
    // `want` are both sorted. `render_status_json` emits its fields in declaration order and the
    // ROADMAP gate reads `{desired, applied, verified}` by NAME from the rendered line, so an
    // interleaved append would silently move every downstream reader's field order. Asserted on the
    // UNSORTED array so the first eight positions are demonstrably untouched by the ninth-key
    // append.
    assert_eq!(
        STATUS_KEYS.to_vec(),
        vec![
            // 04-CONTEXT's five, in their recorded positions — 07-03 did not interleave.
            "enabled",
            "override",
            "t",
            "transitioning",
            "next_transition",
            // 07-CONTEXT's three, appended in the order it records them.
            "desired",
            "applied",
            "verified",
            // The recorded ninth, APPENDED after the trio; the producer
            // (`dbus_iface::status`) and the renderer append it in this same position.
            "fade",
        ],
        "🔴 STATUS_KEYS order IS the contract: 07-03 appended three keys and the ninth-key change \
         appended `fade`; neither interleaved"
    );
}

#[test]
fn a_positive_control_proves_the_matrix_scans_real_variants() {
    // A matrix test over an emptied or mis-sized `ALL` reports success. These assertions are what
    // make the matrix's own pass meaningful.
    assert_eq!(Override::ALL.len(), 5);
    assert_eq!(
        Override::from_u(99),
        None,
        "an out-of-range wire value must not decode"
    );
    assert_eq!(
        Override::from_key("OFF-FOR-NOW"),
        None,
        "the JSON spelling is case-sensitive; accepting a variant would be a second spelling"
    );
    assert_eq!(Override::from_key("off-for-now"), Some(Override::OffForNow));
}

// ─────────────────────────────────────────────────────────────────────────────────────────────
// CONTROL-2's fixed method set, read from the introspection zbus's macro really generates.
// Requires the `dbus` feature; the override machine above is deliberately feature-independent so it
// stays runnable in the no-D-Bus closure that `tests/core_boundary.rs` guards.
// ─────────────────────────────────────────────────────────────────────────────────────────────

#[cfg(feature = "dbus")]
mod method_set {
    use super::*;
    use meredian::control::dbus_iface;
    use meredian::control::{METHOD_NAMES, PROPERTY_NAMES, SIGNAL_NAME};

    /// A dispatcher that answers nothing. Introspection reads the interface definition, not instance
    /// state, so this never needs a loop, a bus or a compositor.
    struct Inert;
    impl meredian::control::ControlDispatch for Inert {
        fn current(&self) -> Override {
            Override::None
        }
        fn dispatch(
            &self,
            _verb: Verb,
            _arg: Option<bool>,
            _reply: meredian::daemon::Reply<(Override, bool, f64, bool)>,
        ) {
        }
        /// 🔴 RESILIENCE-4: the unknown triple, SPELLED OUT HERE rather than left to the trait's
        /// default, so this impl is a complete statement of what "a dispatcher with no loop" says.
        ///
        /// ⚠️ The override is load-bearing as a WITNESS, not as a requirement: the trait's own
        /// default already returns exactly this, so the two agree by construction today — and the
        /// point is that a dispatcher with nothing to read must say `unknown`, never a success
        /// word. `daemon::ControlPlane` overrides it with a real round trip; see `src/daemon.rs`.
        fn status_extras(&self) -> (String, String, String) {
            let unknown = || String::from("unknown");
            (unknown(), unknown(), unknown())
        }
    }

    /// Remove `<!-- ... -->` so a name quoted in a doc comment cannot be mistaken for an element.
    fn strip_xml_comments(xml: &str) -> String {
        let mut out = String::with_capacity(xml.len());
        let mut rest = xml;
        while let Some(open) = rest.find("<!--") {
            out.push_str(&rest[..open]);
            match rest[open..].find("-->") {
                Some(close) => rest = &rest[open + close + 3..],
                None => return out,
            }
        }
        out.push_str(rest);
        out
    }

    /// Collect `name="..."` from every `<tag name="...">` occurrence of the given tag.
    fn element_names(xml: &str, tag: &str) -> Vec<String> {
        let needle = format!("<{tag} name=\"");
        let mut names = Vec::new();
        let mut rest = xml;
        while let Some(at) = rest.find(&needle) {
            let after = &rest[at + needle.len()..];
            match after.find('"') {
                Some(end) => {
                    names.push(after[..end].to_string());
                    rest = &after[end..];
                }
                None => break,
            }
        }
        names
    }

    fn introspected() -> String {
        strip_xml_comments(&dbus_iface::interface_xml(Inert))
    }

    /// 🔴 FOUR methods now: `Off()` is CONTROL-2's RECORDED fourth, added because `apply(_, Verb::Off,
    /// _)` produced `OffForNow` from a path no user command could reach.
    ///
    /// ⚠️ THE TWO `Set*` REFUSALS BELOW ARE THE POINT, and they are unchanged. CONTROL-2's *named*
    /// prohibition is on methods that would reach adapter internals, and `Off()` is not one — it is
    /// a scheduling command over the same channel `Toggle` already uses. Widening the set is exactly
    /// what makes refusing these two load-bearing rather than decorative, so if someone "tidies" the
    /// widening by dropping them, the CONTROL-2 boundary stops being witnessed at all.
    #[test]
    fn the_interface_exposes_exactly_the_four_named_methods() {
        let mut names = element_names(&introspected(), "method");
        let count = names.len();
        names.sort();
        let mut want = vec!["Off", "SetEnabled", "Status", "Toggle"];
        want.sort();

        // 🔴 PLANTED POSITIVE FIRST. Without it, a collector returning an EMPTY list satisfies
        // "contains no SetStrength" perfectly — the vacuous-pass trap this project has hit before.
        assert!(
            names.iter().any(|n| n == "Toggle"),
            "the collected method names must contain Toggle; got {names:?}. An empty collection \
             would otherwise satisfy every 'must not contain' assertion below."
        );

        // ⚠️ `assert!(!…)`, NOT `assert_ne!(…, true)`. Clippy's `bool_assert_comparison` is a
        // `-D warnings` failure and this suite is part of `--all-targets`, so the literal-bool
        // spelling would break the crate's own gate. The message text is load-bearing, not the
        // macro: it is what a reader sees when CONTROL-2 is widened by accident.
        assert!(
            !names.iter().any(|n| n == "SetStrength"),
            "🔴 CONTROL-2's set is fixed: SetStrength must not be exposed"
        );
        assert!(
            !names.iter().any(|n| n == "SetSchedule"),
            "🔴 CONTROL-2's set is fixed: SetSchedule must not be exposed"
        );
        assert_eq!(
            names, want,
            "🔴 the method set must be EXACTLY Toggle/SetEnabled/Status/Off"
        );
        assert_eq!(
            count, 4,
            "the method COUNT is part of the contract: an added method must be a deliberate act"
        );
    }

    #[test]
    fn the_fallback_constant_agrees_with_the_generated_interface() {
        // The constant is NOT the evidence — the XML is. This test only makes sure the documented
        // fallback cannot quietly drift away from what the macro emits.
        let mut from_xml = element_names(&introspected(), "method");
        from_xml.sort();
        let mut from_const = METHOD_NAMES.to_vec();
        from_const.sort();
        assert_eq!(
            from_xml, from_const,
            "METHOD_NAMES has drifted from the macro's real output"
        );
    }

    #[test]
    fn the_signal_is_fade_start_and_end_only() {
        let signals = element_names(&introspected(), "signal");
        assert_eq!(
            signals,
            vec![SIGNAL_NAME.to_string()],
            "exactly one signal, named StateChanged — no per-tick progress broadcast"
        );
    }

    #[test]
    fn the_interface_carries_both_properties() {
        let mut props = element_names(&introspected(), "property");
        props.sort();
        let mut want = PROPERTY_NAMES.to_vec();
        want.sort();
        assert_eq!(
            props, want,
            "Enabled plus the RECORDED AMENDMENT Override; the amendment is what makes \
             off-for-now -> none observable to a signal-only client"
        );
    }

    #[test]
    fn the_interface_is_named_from_the_one_constant() {
        let xml = introspected();
        assert!(
            xml.contains(&format!(
                "<interface name=\"{}\">",
                meredian::control::IFACE_NAME
            )),
            "the interface must be named from IFACE_NAME so bus, server and client cannot disagree"
        );
    }
}

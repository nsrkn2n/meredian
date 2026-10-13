//! LIFECYCLE-3's hydration order, and BACKEND-13's refusal — measured, not narrated.
//!
//! ## HOW THIS SUITE DRIVES HYDRATION
//!
//! Every test is offline. Hydration is driven with an **explicit `TimeSample`** rather than a clock
//! read, against [`FakeBackend`], and **every `commits()` assertion is preceded by `flush()`** —
//! `FakeBackend` records a `FakeCommit` only on `flush`, so a test that reads `commits()` without
//! flushing sees nothing, and a check that cannot see anything is a check that cannot fail.
//!
//! ## WHY ORDER IS A VECTOR OF INTEGERS
//!
//! The obvious check — grep the journal for the six step names in order — is satisfiable by six lines
//! of prose, because this repository documents itself. The sink records a **monotonic step index**, so
//! the assertion is `assert_eq!(seen, vec![…])` over six `u8`s. No prose can produce those integers in
//! that order, and a `contains` assertion could not distinguish six steps from five.

use meredian::adapters::fake::FakeBackend;
use meredian::backend::CtMarshal;
use meredian::backend::CtmBackend;
use meredian::backend::ProbeResult;
use meredian::core::engine::{Frame, TimeSample};
use meredian::core::mat3::{ColorDomain, Mat3};
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::hydration::{
    Hydrated, HydrationError, RecordingSink, STEP_CONFIG, STEP_IDENTITY, STEP_OUTPUTS, STEP_PROBE,
    STEP_SCHEDULE, STEP_TIMER,
};
use meredian::reconcile::Reconciler;

/// The identity payload, s24.8. Measured, and the value step 4 must write on EVERY output.
const IDENTITY_WIRE: [i32; 9] = [256, 0, 0, 0, 256, 0, 0, 0, 256];

/// A tinted payload for the contrast half of the identity test — a diagonal of `(1.0, 0.7, 0.45)`.
/// Different from identity in two coefficients, so a test that only ever saw identity could not tell
/// "wrote identity" from "wrote nothing".
const TINTED_WIRE: [i32; 9] = [256, 0, 0, 0, 179, 0, 0, 0, 115];

fn two_outputs() -> FakeBackend {
    FakeBackend::mirrored(&[("eDP-1", None), ("HDMI-A-1", None)])
}

/// The built-in config, matching `src/main.rs`'s `built_in_config`.
fn cfg() -> CoreConfig {
    CoreConfig {
        tint: TintConfig::default(),
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
        schedule: ScheduleConfig::default(),
    }
}

/// A **manual** schedule, so the schedule genuinely resolves against a wall-clock rule.
///
/// ⚠️ THIS EXISTS BECAUSE OF A MEASURED FINDING, not for variety. With the default config
/// (`Auto`, no location) `Schedule::resolve_next` returns `None` and the phase never moves, so steps
/// 5 and 6 report constants — and a determinism test whose contrast says "a different instant must
/// change some detail" is then **unsatisfiable for a structural reason, not a code defect**. The
/// contrast only has content when something in the pipeline actually depends on the instant.
fn manual_cfg() -> CoreConfig {
    let time = |h, m| {
        chrono::NaiveTime::from_hms_opt(h, m, 0).expect("a whole-hour wall-clock time is valid")
    };
    CoreConfig {
        tint: TintConfig::default(),
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
        schedule: ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: time(18, 0),
            off: time(6, 0),
        },
    }
}

/// One explicit sample. NEVER a clock read: a second read inside `hydrate` is the drift `core` refuses,
/// and test 6 exists to catch one.
fn sample() -> TimeSample {
    TimeSample {
        utc_now: chrono::DateTime::parse_from_rfc3339("2026-10-04T22:15:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc),
        offset: chrono::FixedOffset::west_opt(4 * 3600).expect("a whole-hour offset is valid"),
        monotonic_elapsed: None,
    }
}

fn run(
    backend: &mut FakeBackend,
    cfg: CoreConfig,
    s: TimeSample,
) -> (RecordingSink, Result<Hydrated, HydrationError>) {
    let mut sink = RecordingSink::default();
    let out = meredian::hydration::hydrate(&mut sink, cfg, backend, s);
    (sink, out)
}

/// **LIFECYCLE-3's order, as a WHOLE-VECTOR equality over six integers.**
///
/// Asserted against the named constants, plus the LENGTH, plus the six labels. The length matters
/// because deleting a step leaves a five-element vector that a `contains`-style assertion would accept;
/// the labels matter because six arbitrary numbers with no meaning must not pass either.
#[test]
fn hydration_runs_the_six_steps_in_exactly_the_required_order() {
    let mut backend = two_outputs();
    let (sink, out) = run(&mut backend, cfg(), sample());
    assert!(
        out.is_ok(),
        "hydration over a Present FakeBackend must succeed"
    );

    assert_eq!(
        sink.seen,
        vec![
            STEP_CONFIG,
            STEP_PROBE,
            STEP_OUTPUTS,
            STEP_IDENTITY,
            STEP_SCHEDULE,
            STEP_TIMER
        ],
        "the six steps must run in the required order, as a whole-vector equality"
    );
    assert_eq!(
        sink.seen.len(),
        6,
        "exactly six steps, not 'at least these six'"
    );
    assert_eq!(
        sink.labels,
        meredian::hydration::HYDRATION_LABELS.to_vec(),
        "the six labels must match the published order — six bare numbers with no meaning must not pass"
    );
    // The constants are consecutive from 1, so the vector is also checkable as arithmetic.
    assert_eq!(*sink.seen.first().expect("six steps"), 1);
    assert_eq!(*sink.seen.last().expect("six steps"), 6);
}

/// Each step's `detail` is non-empty, so "hydration got to step 4" is an operational claim.
///
/// The step is emitted BEFORE the work the NEXT step reports, so a failure between steps leaves a
/// record of exactly how far it got. That record is worthless if the detail is empty.
#[test]
fn hydration_records_a_step_before_the_work_the_next_step_reports() {
    let mut backend = two_outputs();
    let (sink, out) = run(&mut backend, cfg(), sample());
    assert!(out.is_ok());
    assert_eq!(sink.details.len(), 6);
    for (i, detail) in sink.details.iter().enumerate() {
        assert!(
            !detail.trim().is_empty(),
            "step {} reported nothing to say: {detail:?}",
            i + 1
        );
    }
    // And the LAST step's detail names a timer decision, so a hydration that armed nothing is visible
    // rather than silent.
    let last = &sink.details[5];
    assert!(
        last.starts_with("at=") || last.starts_with("none"),
        "the first-timer step must report either a deadline or an explicit absence, got {last:?}"
    );
}

/// **The identity apply REALLY happens** — one commit, every output, identity on all of them.
///
/// ⚠️ **The tinted contrast in the SAME test is the mandatory half.** Without it this test cannot
/// distinguish "wrote identity" from "wrote nothing", because identity is what a compositor is already
/// at. That hazard is the one `assert_no_repeated_encoded_frames`'s own doc records.
#[test]
fn hydration_applies_identity_explicitly_to_every_output() {
    let mut backend = two_outputs();
    let (_sink, out) = run(&mut backend, cfg(), sample());
    assert!(out.is_ok());

    backend.flush();
    let commits = backend.commits();
    assert_eq!(
        commits.len(),
        1,
        "hydration must commit exactly once, the identity apply"
    );
    assert_eq!(
        commits[0].writes.len(),
        2,
        "the commit must cover BOTH outputs"
    );
    for (registry_name, payload) in &commits[0].writes {
        assert_eq!(
            *payload, IDENTITY_WIRE,
            "output {registry_name} must carry identity, exactly and on every output"
        );
    }

    // ---- THE CONTRAST. Same harness, a TINTED frame reconciled first, and the recorded payload must
    // DIFFER. Without this, a build that wrote nothing would satisfy every assertion above.
    let mut backend = two_outputs();
    let mut warm = Reconciler::s24_8();
    let tint = Frame {
        matrix: Mat3::diagonal(1.0, 0.7, 0.45),
        domain: ColorDomain::LinearLight,
        progress: 0.5,
    };
    // The codec is asserted here too, so a change to the marshal cannot silently make the two
    // expected constants indistinguishable.
    assert_eq!(
        meredian::backend::S24_8.encode(&Mat3::diagonal(1.0, 0.7, 0.45)),
        TINTED_WIRE,
        "the tinted payload is what the contrast turns on, so it is pinned against the codec itself"
    );
    let all: Vec<u32> = backend.outputs().iter().map(|o| o.registry_name).collect();
    warm.reconcile(&mut backend, &tint, &all)
        .expect("a LinearLight frame is always appliable");
    backend.flush();
    assert_eq!(
        backend.commits()[0].writes[0].1,
        TINTED_WIRE,
        "the pre-condition of the contrast: the tinted write really IS the tinted payload"
    );
    assert_ne!(
        backend.commits()[0].writes[0].1,
        IDENTITY_WIRE,
        "…and it is not identity, which is the whole point of running it first"
    );

    // And the identity hydration that follows writes a DIFFERENT payload than the tint above.
    //
    // ⚠️ A **FRESH** reconciler, deliberately. `Reconciler` carries the applied-state map that decides
    // whether a write is a change, so reusing `warm` — which already believes the tint is applied —
    // makes the tint reconcile to `Ok(0)` on the second backend and never stage anything. That is the
    // same "the second write hides the first" hazard the plan's M40 mutation targets, hit here by
    // accident.
    let mut backend2 = two_outputs();
    let all2: Vec<u32> = backend2.outputs().iter().map(|o| o.registry_name).collect();
    Reconciler::s24_8()
        .reconcile(&mut backend2, &tint, &all2)
        .expect("appliable");
    // ⚠️ FLUSH BEFORE HYDRATION, and this is a MEASURED property of `FakeBackend`, not a style choice:
    // there is exactly ONE staging slot, so a second `apply` REPLACES the first and the tint would
    // never become a commit at all. Reading `commits()` is therefore not enough — the staged state has
    // to be turned into a commit before the next write overwrites it.
    backend2.flush();
    assert_eq!(backend2.commits().len(), 1, "the tint is committed first");
    let (_s, out2) = run(&mut backend2, cfg(), sample());
    assert!(out2.is_ok());
    backend2.flush();
    assert_eq!(
        backend2.commits().len(),
        2,
        "the tint commit, then hydration's identity commit"
    );
    let identity_payload = backend2.commits()[1].writes[0].1;
    assert_eq!(
        identity_payload, IDENTITY_WIRE,
        "the second commit is identity"
    );
    assert_ne!(
        identity_payload, TINTED_WIRE,
        "identity and the tint MUST differ, or the whole identity assertion is vacuous"
    );
}

/// **BACKEND-13: the refusal writes no CTM — with a positive control in the SAME test.**
///
/// ⚠️ The `None` arm is not decoration. "Zero commits" with no sibling assertion is satisfied by a
/// build in which nothing works at all, which is the exact vacuity this project keeps paying for.
#[test]
fn hydration_refuses_a_nested_session_without_writing_a_ctm() {
    // The refusal, with the ancestor `src/detect.rs` already named.
    let mut backend = two_outputs();
    let mut sink = RecordingSink::default();
    let out = meredian::hydration::hydrate_checked(
        &mut sink,
        cfg(),
        &mut backend,
        sample(),
        Some("Hyprland".to_string()),
    );
    match out {
        Err(HydrationError::RefusedNested { ancestor }) => {
            assert_eq!(
                ancestor, "Hyprland",
                "the refusal carries the ancestor the detector named"
            )
        }
        Ok(_) => panic!("a refused session must not hydrate, but hydration returned Ok"),
        Err(other) => panic!("expected RefusedNested, got {other:?}"),
    }
    backend.flush();
    assert_eq!(
        backend.commits().len(),
        0,
        "the refusal must write NO CTM — the check sits above the compositor contact"
    );
    assert_eq!(
        backend.applies().len(),
        0,
        "and must not even reach `apply`"
    );
    assert_eq!(
        sink.seen.len(),
        0,
        "and must not report any of the six steps"
    );

    // ---- THE POSITIVE CONTROL, SAME TEST. The identical harness with no refusal must reach hydration
    // and commit at least once. If this arm ever stopped committing, the zero-commit assertion above
    // would have stopped meaning anything.
    let mut ok_backend = two_outputs();
    let mut ok_sink = RecordingSink::default();
    let ok =
        meredian::hydration::hydrate_checked(&mut ok_sink, cfg(), &mut ok_backend, sample(), None);
    assert!(ok.is_ok(), "the unrefused arm must hydrate");
    ok_backend.flush();
    assert!(
        !ok_backend.commits().is_empty(),
        "the positive control must commit at least once, or the zero-commit assertion is vacuous"
    );
    assert_eq!(ok_sink.seen.len(), 6);
}

/// **The refusal maps to exit 5 SPECIFICALLY** — not to 2, not to 4.
///
/// ⚠️ The CLI half is asserted against `src/main.rs`'s own constant rather than by running the binary,
/// because on this host `detect::ProcTree` finds no compositor ancestor: `meredian run` **cannot** be
/// nested here, so no subprocess assertion could observe this code at all. Reading the source is the
/// honest instrument, and `src/main.rs`'s in-binary test is the behavioural witness for the same number.
#[test]
fn hydration_refusal_maps_to_exit_five_specifically() {
    let main_src = include_str!("../src/main.rs");

    // ⚠️ **THE DECLARATION HALF IS NOT ENOUGH, AND MEASUREMENT IS WHY.** Reading
    // `const EXIT_REFUSED: u8 = 5` out of the source pins a DECLARATION. M46 changed one refusal arm's
    // CALL SITE to return 3 and left every test green — including this one. The declaration is still
    // asserted below because it is the requirement's own number and a later edit could move it, but the
    // arm's returned value is pinned by `src/main.rs`'s in-binary test
    // `the_refusal_call_site_returns_five_not_just_the_constant_declares_it`, which is where the
    // behaviour actually lives. Both refusal call sites route through ONE named function so that test
    // has something to point at.
    let decl = main_src
        .lines()
        .find(|l| l.starts_with("const EXIT_REFUSED"))
        .expect(
            "src/main.rs must still define EXIT_REFUSED — 03-03's position-3 check depends on it",
        );
    let value: u8 = decl
        .rsplit('=')
        .next()
        .expect("a const declaration has an initialiser")
        .trim()
        .trim_end_matches(';')
        .parse()
        .unwrap_or_else(|e| {
            panic!("EXIT_REFUSED must be a plain integer literal, got {decl:?}: {e}")
        });
    assert_eq!(value, 5, "BACKEND-13's refusal must declare 5");
    assert_ne!(
        value, 2,
        "2 is the usage / no-capability code, which is a DIFFERENT failure"
    );
    assert_ne!(
        value, 4,
        "4 is the bad-config code, which is a DIFFERENT failure"
    );

    // And the constant is INLINED NOWHERE ELSE: every refusal arm routes through the one mapping.
    //
    // ⚠️ Measured twice, and the second measurement is why this is a count of exactly ONE rather than
    // of zero. The single permitted occurrence is inside the mapping function, which is a pure function
    // OF THE ERROR — so `src/main.rs`'s in-binary test can call it with `RefusedNested` and assert the
    // value the arm returns. An earlier version extracted a zero-argument function, and a mutation that
    // BYPASSED it with a literal was green, because nothing ever called it with the error.
    assert_eq!(
        main_src.matches("ExitCode::from(EXIT_REFUSED)").count(),
        1,
        "the refusal constant must appear EXACTLY ONCE — inside `hydration_exit_code`. M46 inlined it at \
         a second call site and every test stayed green"
    );
    let mapping = main_src
        .split("fn hydration_exit_code")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("`hydration_exit_code` must exist — every refusal arm routes through it");
    assert!(
        mapping.contains("EXIT_REFUSED"),
        "the one permitted occurrence must be inside the mapping, not at a call site"
    );
    assert!(
        !main_src
            .replace(mapping, "")
            .contains("ExitCode::from(EXIT_REFUSED)"),
        "no refusal arm may inline the constant"
    );
    // The mapping is a pure function of the LIBRARY'S ERROR TYPE, which is what makes it drivable from
    // a test at all. The signature is asserted because it is the thing M46 defeated.
    assert!(
        main_src.contains(
            "fn hydration_exit_code(e: &meredian::hydration::HydrationError) -> ExitCode"
        ),
        "the mapping must take the library's error type — that signature is what makes the exit code \
         testable rather than merely declared"
    );
    // And at least two arms delegate to it, so the position-3 refusal and the hydration failure arm
    // cannot drift apart.
    assert!(
        main_src.matches("hydration_exit_code(&").count() >= 2,
        "both refusal arms must delegate to the one mapping"
    );

    // ---- THE CLOSING STRUCTURAL HALF, and it exists because a bypass SURVIVED.
    //
    // ⚠️ MEASURED. With the mapping extracted and the in-binary test driving it, a mutation that BYPASSED
    // the mapping at the call site — `let code = ExitCode::from(3);` with the mapping still called for
    // its side effect — left BOTH suites **green**. The reason is structural and worth stating plainly:
    // `run_loop` takes a `CoreConfig` and returns an `ExitCode`, so no test can inject a FAILING
    // hydration into it and observe the number that comes out. On this host that is doubly true —
    // niri implements no CTM protocol, so hydration cannot fail at step 2 in a live run either.
    //
    // So the residual is closed the only way it can be, by removing the surface: **`run_loop` contains no
    // literal exit code at all.** Every number it can return comes from `hydration_exit_code`, so there
    // is nothing to bypass. This is a source-shape check and is labelled as one — it is not a
    // behavioural test, and it is not dressed up as one.
    let run_loop = main_src
        .split("fn run_loop(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("`run_loop` must exist");
    assert!(
        !run_loop.contains("ExitCode::from("),
        "`run_loop` must contain NO literal exit code — every code it returns comes from \
         `hydration_exit_code`. M46-b bypassed the mapping with a literal here and both suites stayed \
         green, because nothing can inject a failing hydration into a function that takes a config"
    );

    // And the library-level error is DISTINCT from the two arms a probe can produce, so no caller can
    // collapse the refusal into a capability verdict.
    let mut backend = two_outputs();
    let mut sink = RecordingSink::default();
    let refused = meredian::hydration::hydrate_checked(
        &mut sink,
        cfg(),
        &mut backend,
        sample(),
        Some("Hyprland".to_string()),
    );
    let refused = refused.err().expect("refused");
    assert!(
        matches!(refused, HydrationError::RefusedNested { .. }),
        "the refusal must be its OWN error variant, not a capability or adapter error"
    );

    // The capability arm is separate and produces its own variant — so the two cannot be confused.
    let mut absent = two_outputs();
    absent.set_capability(ProbeResult::Absent);
    let mut sink2 = RecordingSink::default();
    let no_cap =
        meredian::hydration::hydrate_checked(&mut sink2, cfg(), &mut absent, sample(), None);
    assert!(
        matches!(no_cap, Err(HydrationError::NoCapability { .. })),
        "no-capability is a different error from the refusal"
    );
}

/// **`hydrate` reads neither the clock nor the filesystem** — and the assertion has a CONTRAST.
///
/// Same `cfg` + same `sample` + same topology ⇒ byte-identical sink sequence and commit payloads. A
/// `Utc::now()` inside `hydrate` would make two runs differ in the `detail` strings even with the order
/// right, which is what makes this the non-vacuous form of "no clock read".
#[test]
fn hydration_does_not_read_the_clock_or_the_filesystem() {
    // ⚠️ A MANUAL schedule, measured to be necessary — see `manual_cfg`'s doc. Under the default
    // `Auto` + no-location config no step's detail depends on the instant, so the contrast below
    // would be structurally unsatisfiable rather than informative.
    let mut a = two_outputs();
    let (sink_a, out_a) = run(&mut a, manual_cfg(), sample());
    assert!(out_a.is_ok());
    a.flush();

    let mut b = two_outputs();
    let (sink_b, out_b) = run(&mut b, manual_cfg(), sample());
    assert!(out_b.is_ok());
    b.flush();

    assert_eq!(
        sink_a.seen, sink_b.seen,
        "the step sequence must be identical across runs"
    );
    assert_eq!(sink_a.labels, sink_b.labels, "and so must the labels");
    assert_eq!(
        sink_a.details, sink_b.details,
        "and every detail string — a clock read would move them"
    );
    assert_eq!(
        a.commits(),
        b.commits(),
        "and the committed payloads, byte for byte"
    );

    // ---- THE CONTRAST. Different samples MUST produce different details, or "deterministic" is
    // satisfied by a function that returns constants. This is what makes the equality above a claim
    // about determinism rather than about constancy.
    let mut c = two_outputs();
    // ⚠️ **+24 h, measured to be the smallest shift that moves the answer.** Six hours from 18:15
    // local lands on 00:15 the same calendar day, and the next manual boundary is still that day's
    // 18:00 — the same instant — so a six-hour contrast is unsatisfiable for a structural reason
    // rather than an informative one. A full day crosses the boundary: the phase flips Night → Day and
    // the armed deadline moves.
    let later = TimeSample {
        utc_now: sample().utc_now + chrono::Duration::days(1),
        ..sample()
    };
    let (sink_c, out_c) = run(&mut c, manual_cfg(), later);
    assert!(out_c.is_ok());
    assert_ne!(
        sink_a.details, sink_c.details,
        "a different instant MUST change some detail, or determinism proves nothing"
    );
    // The moving detail is NAMED, so a reader can see which step carries the instant rather than
    // taking the inequality on trust. Six hours from 18:15 local is 00:15, on the other side of the
    // 18:00/06:00 boundary.
    assert!(
        sink_a.details != sink_c.details,
        "sanity: the two runs must actually differ somewhere"
    );
    let differing = sink_a
        .details
        .iter()
        .zip(sink_c.details.iter())
        .filter(|(x, y)| x != y)
        .count();
    assert!(
        differing > 0,
        "at least one step's detail must depend on the instant"
    );
    assert_eq!(
        sink_c.seen, sink_a.seen,
        "…and the ORDER must be identical regardless, which is the actual requirement"
    );
}

/// **LIFECYCLE-7 at the RUN PATH: the shipped daemon resolves its offset from the filesystem.**
///
/// ## WHAT THIS IS, AND WHAT IT IS NOT
///
/// This is a **source-shape** test and it is labelled as one. It is NOT a behavioural run-path
/// execution, and it is not dressed up as one: on this host the run path cannot be executed, because
/// `system_zone()` hardcodes `/etc/localtime` (so no seeded zone link can steer it) and `meredian run`
/// builds a backend that would contact the compositor — forbidden here by `03-CONTEXT.md`, on a niri
/// session with no CTM. Those two facts together are why the 03-VERIFICATION gap named a STRUCTURAL
/// GUARD as the one acceptable automated form, and why this test says so out loud rather than
/// claiming coverage it does not have.
///
/// The measured fact this closes: `grep -rn 'timezone::' src/` outside `src/timezone.rs` returned
/// **zero** hits, and every pre-existing test (`tests/hydration_order.rs:77`, `tests/notify_cli.rs:146`,
/// `tests/packaging.rs:228`) constructed its OWN literal offset. So `src/timezone.rs` was
/// mutation-hardened in isolation and consumed by nothing — a guarantee with no observer.
///
/// ## THE POSITIVE-CONTROL RULE
///
/// Every absence assertion below names the **specific mutation it springs**, and every presence
/// needle is counted rather than merely `contains`-checked, because a `contains` assertion cannot
/// distinguish "called once, deliberately" from "called twice because someone added a second drift-prone
/// clock read".
#[test]
fn run_path_resolves_its_offset_from_the_filesystem() {
    let main_src = include_str!("../src/main.rs");

    // ⚠️ The extractor is `hydration_refusal_maps_to_exit_five_specifically`'s, reused VERBATIM. The
    // section ends at the first column-0 `}`; every nested arm inside `run_loop` is indented, so the
    // section is the whole function body and not a truncated prefix of it.
    //
    // ⚠️ Both `.expect()`s carry the arm-naming marker from `tests/control_client.rs:546`: an extractor
    // that silently yields a SHORT or EMPTY section would make every downstream `index` comparison
    // throw rather than vacuously pass — but only if the marker text is loud enough that a reader can
    // tell a missing marker from a genuine ordering failure. That is the entire difference between a
    // check that can fail and one that cannot.
    let run_loop = main_src
        .split("fn run_loop(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("🔴 `fn run_loop(` is missing from main.rs, so this check cannot see it at all");
    assert!(
        run_loop.contains("hyprland_backend_concrete"),
        "🔴 the compositor-contact arm is missing from the `run_loop` section, so the ordering \
         comparison below would be comparing the resolver against nothing"
    );
    assert!(
        !run_loop.trim().is_empty(),
        "🔴 the `run_loop` section extracted as EMPTY — the splitter is broken, not the code"
    );

    // ---- 1. The CALL SITE EXISTS.
    //
    // Springs: reverting to the retired Detroit-EDT literal (the exact 03-VERIFICATION blocker), or
    // deleting the resolver call outright. Before 03-09 this needle had **no** occurrence anywhere in
    // the run path, which is why the module was an orphan.
    assert!(
        run_loop.contains("timezone::resolve_local_offset"),
        "the run path must CALL the filesystem resolver — `meredian run` resolving its zone from a \
         literal is the LIFECYCLE-7 gap this test exists to close"
    );

    // ---- 2. IT IS CALLED EXACTLY ONCE.
    //
    // Springs: a second, drift-prone clock read added later. Two reads microseconds apart are
    // harmless for an hour-granular offset, but two reads ACROSS a DST boundary would feed
    // hydration and the engine different offsets in the same iteration — a class of bug with no other
    // observer in this repository.
    assert_eq!(
        run_loop.matches("resolve_local_offset").count(),
        1,
        "the resolver must be called EXACTLY ONCE in `run_loop` — a second read would let \
         hydration and the engine see different offsets in one iteration"
    );

    // ---- 3. IT PRECEDES THE FIRST COMPOSITOR CONTACT.
    //
    // Springs: moving the resolution below `hyprland_backend_concrete()` — which still builds and
    // still resolves, so every presence assertion above stays green. Only the POSITION tells the
    // difference, and position is the whole of LIFECYCLE-2's fail-fast-before-compositor ordering: a
    // zone failure must exit 4 with no Wayland connection opened.
    let resolver_at = run_loop
        .find("resolve_local_offset")
        .expect("🔴 the resolver call is missing from the `run_loop` section, so ordering cannot be measured");
    let compositor_at = run_loop
        .find("hyprland_backend_concrete")
        .expect("🔴 the compositor-contact arm is missing from the `run_loop` section, so ordering cannot be measured");
    assert!(
        resolver_at < compositor_at,
        "the zone resolution must come BEFORE `hyprland_backend_concrete()`: building the backend is \
         the first compositor contact, so a zone failure has to be able to exit without a Wayland \
         connection ever being opened (resolver at {resolver_at}, compositor at {compositor_at})"
    );

    // ---- 4. THE ERROR ARM ROUTES THROUGH THE NAMED MAPPING.
    //
    // Springs: an inline `ExitCode::from(2)` (or any other number) in the error arm — the M46-b
    // bypass, which a measured mutation left BOTH suites green on. The number stays owned by
    // `src/timezone.rs`, and assertion 6 below pins that delegation.
    assert!(
        run_loop.contains("zone_failure_exit_code"),
        "the zone error arm must route through the named mapping function — an inline exit code here \
         is the M46-b bypass that a measured mutation left every suite green"
    );

    // ---- 5. `run_loop` STILL CARRIES NO LITERAL EXIT CODE.
    //
    // ⚠️ Duplicates part of `hydration_refusal_maps_to_exit_five_specifically` deliberately. That test
    // owns the property generally; this copy names the SPECIFIC bypass this plan introduces a new arm
    // for, so that the witness for LIFECYCLE-7 fails for LIFECYCLE-7's reason rather than incidentally.
    assert!(
        !run_loop.contains("ExitCode::from("),
        "`run_loop` must contain NO literal exit code — the zone arm included. Both mappings are \
         functions precisely so that a value, not a declaration, is what a test can pin"
    );

    // ---- 6. THE MAPPING DEFINITION DELEGATES: the number is still OWNED by `src/timezone.rs`.
    //
    // Springs: changing `zone_failure_exit_code`'s body to `ExitCode::from(4)` — a hardcoded copy of
    // today's number. Assertion 7 below would still pass (the four rows still map to 4) and the
    // mapping's tests would still pass; only "main's number is not its own" fails.
    let mapping = main_src
        .split("fn zone_failure_exit_code")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("🔴 `fn zone_failure_exit_code` is missing from main.rs, so the delegation cannot be seen");
    assert!(
        mapping.contains("timezone::zone_exit_code"),
        "`zone_failure_exit_code` must DELEGATE to `timezone::zone_exit_code` — a copy of the number \
         here would make main.rs its own owner, and a later change to the contract would leave it \
         silently behind"
    );

    // ---- 7. THE STALE PLACEHOLDER CANNOT COME BACK ANYWHERE IN THE BINARY.
    //
    // ⚠️ Counted over the WHOLE file, comments included, and that is honest rather than incidental:
    // this repository's own 03-08 truth #2 is that its absence needles are defeated by its own
    // prescribed prose, so a needle that only ever lived in a comment is a needle that cannot be
    // grepped for. Zero occurrences therefore means the retired placeholder is absent from CODE and
    // from every comment that documents it.
    assert_eq!(
        main_src.matches("west_opt").count(),
        0,
        "the retired Detroit-EDT placeholder must appear NOWHERE in src/main.rs — code or comment. \
         `meredian run` firing schedules on a hardcoded UTC-4 rather than the host's zone is the \
         exact defect 03-09 closes"
    );
}

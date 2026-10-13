//! BACKEND-7 (the graded probe), BACKEND-9 (the behavioural self-test) and BACKEND-10 (the
//! exit-code contract).
//!
//! Deliberately **NOT** gated on any backend feature, and that is load-bearing rather than
//! cosmetic: BACKEND-9's self-test is the **decider** for an unknown compositor, so it has to be
//! runnable in a build with **no** backend at all. A `cfg` here would make it unrunnable exactly
//! when it is most needed. For the same reason this module imports **no** `wayland` crate — every
//! protocol detail arrives through [`crate::backend::CtmBackend`].
//!
//! It also contains **no** subprocess call of any kind: `hyprctl` spawning belongs to
//! [`crate::adapters::inspect`] alone, which is what makes every test in this file runnable with
//! no compositor and no subprocess. The mechanical check is a grep for the process-spawning
//! constructor in this file, which must report **zero** lines once comments are stripped — see
//! `probe_never_executes_the_remediation_line` for why that is a check with teeth rather than an
//! assertion of good intentions.
//!
//! ⚠️ **This paragraph deliberately never spells that constructor's name.** The check greps this
//! file, and prose naming it would make the check report a hit on its own documentation — the same
//! false positive 02-CONTEXT.md §Specific Ideas warns about ("a grep-based gate needs the same
//! discipline, or it will fail on prose"), which this phase has now walked into twice.
//!
//! # P-16 GENERALISED: WE NEVER TOUCH THE USER'S COMPOSITOR
//!
//! `render:ctm_animation` is **read and reported, never configured**, and **no code path in this
//! file writes a `hyprctl keyword` line**. Every remediation string here is **data** — emitted for
//! the user to run themselves. The remediation constants are `&'static str` precisely so that
//! running one would require someone to write new code.
//!
//! # THE HEADLINE IS THE UNCOMFORTABLE ONE
//!
//! `render:non_shader_cm` **really does default to `3`** on current Hyprland (verified from
//! `hyprwm/Hyprland@main` `src/config/values/ConfigValues.cpp`, 02-RESEARCH.md §C.2). A perfectly
//! correct client — valid matrices, zero protocol errors — changes *nothing* on a default install.
//! So [`probe_from_settings`]'s `Some(3)` row is the **common** case, not the edge case, and this
//! probe's job is to say so out loud rather than report success.
//!
//! # TEST FILTER
//!
//! `cargo test -p meredian --lib probe` selects every test in this file plus
//! `inspect_a_non_numeric_ctm_element_yields_none` (whose name contains "probe"). That is harmless
//! — both are pure and both pass — but a verifier expecting an exact count should read the
//! `--list` output rather than the filter's arithmetic.
//!
//! # 🔴 08-02 — ONE FILE, TWO PROTOCOLS, AND THE SECOND CHANGE IS A STRATEGY NOT A PATH
//!
//! BACKEND-7's table is Hyprland's; niri has no `render:non_shader_cm` to read and no `hyprctl`
//! to read it with. [`Grading`] is therefore how one [`run_probe`] serves both: the report shape,
//! the conflict drain and the capability constant stay spelled exactly once, and only the strategy
//! that decides the graded verdict differs. `main.rs` still has exactly ONE
//! `probe::run_probe(` call site, so 02-07's single-path guarantee is unchanged.

use std::process::ExitCode;

use crate::adapters::inspect::MonitorInspector;
use crate::backend::{BackendEvent, CtMarshal, CtmBackend, ProbeResult, S24_8, TintCapability};
use crate::core::engine::Frame;
use crate::core::mat3::{ColorDomain, Mat3};

/// What `hyprctl getoption` reported.
///
/// **Every field is `Option`** because "this option does not exist on this Hyprland version" is
/// **UNKNOWN**, never `0`. A pre-0.52 build spells these `misc:…` and may have no
/// `non_shader_cm_interop` at all; a build from a future release may return an integer outside
/// the documented map. All of those are unknown, and unknown is decided by the behavioural
/// self-test — never by guessing "disable".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderSettings {
    /// `render:non_shader_cm`. Default on current Hyprland is **`3`**.
    pub non_shader_cm: Option<i64>,
    /// `render:non_shader_cm_interop` — documented upstream as *"non_shader_cm interaction with ctm
    /// proto (hyprsunset and similar)"*, i.e. specifically the knob governing whether
    /// CTM-protocol writes take effect.
    pub non_shader_cm_interop: Option<i64>,
    /// `render:ctm_animation`. **REPORTED ONLY** — see [`CTM_ANIMATION_NOTE`]. P-16: meredian
    /// reads this and never configures it.
    pub ctm_animation: Option<i64>,
}

/// The read side of the settings contract, as a trait, so the probe's whole input surface is
/// injectable and no `probe_*` test needs a subprocess.
pub trait RenderSettingsReader {
    /// At most three `hyprctl getoption <name> -j` invocations. Any failure — missing binary,
    /// non-zero exit, unparseable payload — is `None`, never `0`.
    fn render_settings(&self) -> RenderSettings;
}

// ---------------------------------------------------------------------------
// The remediation lines — DATA, never executed (P-16)
// ---------------------------------------------------------------------------

/// **DATA.** `render:` is the current namespace; the pre-0.52 `misc:` spelling is mentioned only in
/// message text and never run.
pub const REMEDIATION_NON_SHADER_CM: &str = "hyprctl keyword render:non_shader_cm 1";

/// **DATA.** ⚠️ **## Unverified** — this value is **derived from the option's declared value map**
/// (`OptionMap{{"disable",0},{"enable",1},{"auto",2}}` in Hyprland's `ConfigValues.cpp`), **not
/// quoted from Hyprland**. Hyprland ships no canonical "copy this line" text for this option, so
/// nobody has ever seen this exact string in Hyprland's own output. It is the honest reading of the
/// option's own declared vocabulary, and it should be **sanity-checked on real hardware** before
/// it is treated as a known-good expected string in any test.
pub const REMEDIATION_INTEROP: &str = "hyprctl keyword render:non_shader_cm_interop 2";

/// Q-2's answer, reported as **INFO** and never acted on. Emitted when the compositor will animate
/// every commit, because a client-side fade would then be double-animated.
///
/// The mitigation is to write the target once and let the compositor animate it — which does not
/// change this phase, since P-16 forbids configuring the user's compositor. It is data.
pub const CTM_ANIMATION_NOTE: &str = "render:ctm_animation is 2 (auto), which resolves to ENABLED on \
non-NVIDIA GPUs, so the compositor animates every commit. A client-side fade will be \
double-animated. If that is ever measured to stutter: hyprctl keyword render:ctm_animation 0. \
meredian does not change this setting.";

// ---------------------------------------------------------------------------
// BACKEND-7 — the graded decision table, as a pure function
// ---------------------------------------------------------------------------

/// BACKEND-7's whole decision table, exhaustively matched. Five rows; the fifth is not optional.
///
/// | `non_shader_cm` | interop | result |
/// |---|---|---|
/// | `Some(0)` | any | `PresentButDisabled`, non-shader-cm remediation |
/// | `Some(3)` | any | `PresentButDisabled`, non-shader-cm remediation |
/// | `Some(1)` or `Some(2)` | `Some(0)` | `PresentButDisabled`, interop remediation |
/// | `Some(1)` or `Some(2)` | anything else | `Present` — proceed to the self-test |
/// | **anything else** — `None`, and any `Some(n)` outside `0..=3` | any | `Present` — **unknown, not disabled** |
///
/// ⚠️ **`non_shader_cm` is `Option<i64>`, so `Some(4)`, `Some(-1)` and every other out-of-range
/// value are representable.** A `match` written from only the first four rows is
/// `error[E0004]: non-exhaustive patterns: `Some(i64::MIN..=-1_i64)` and
/// `Some(4_i64..=i64::MAX) not covered`` — measured. The fifth row is what makes it compile, and
/// it is also the honest reading: an unrecognised enum value from a future Hyprland is *unknown*,
/// so the behavioural self-test decides, exactly as for `None`. That is precisely why BACKEND-9
/// exists.
///
/// A `match` on the **tuple**, not a chain of `if`s, so adding a case is a compile error rather than
/// a silently dead branch.
pub fn probe_from_settings(s: &RenderSettings) -> ProbeResult {
    match (s.non_shader_cm, s.non_shader_cm_interop) {
        // ⚠️ THIS IS THE DEFAULT on current Hyprland. A correct client with valid matrices and
        // zero protocol errors changes nothing. **Exit 2 is the common case, not the edge case.**
        (Some(0), _) => ProbeResult::PresentButDisabled {
            reason: "render:non_shader_cm is 0 (disable): the compositor will not colour-manage \
without a shader"
                .into(),
            remediation: REMEDIATION_NON_SHADER_CM.into(),
        },
        (Some(3), _) => ProbeResult::PresentButDisabled {
            reason: "render:non_shader_cm is 3 (ignore): the compositor has not been told to \
colour-manage, so set_ctm_for_output writes are ignored"
                .into(),
            remediation: REMEDIATION_NON_SHADER_CM.into(),
        },
        (Some(1), Some(0)) | (Some(2), Some(0)) => ProbeResult::PresentButDisabled {
            reason: "render:non_shader_cm_interop is 0 (disable): CTM-protocol writes are \
explicitly ignored"
                .into(),
            remediation: REMEDIATION_INTEROP.into(),
        },
        // `_` covers `None`, any `Some(n)` outside 0..=3, and (1|2) with interop != Some(0).
        _ => ProbeResult::Present,
    }
}

// ---------------------------------------------------------------------------
// BACKEND-9 — the behavioural self-test
// ---------------------------------------------------------------------------

/// One quantum of s24.8: the tolerance every read-back comparison is expressed in.
const LSB: f64 = 1.0 / 256.0;

/// The unmistakable matrix the self-test writes.
///
/// `diagonal(0.5, 0.25, 0.125)` — three values no plausible previous state coincides with, and
/// all three are **exact** in s24.8 (`0.5 = 128/256`, `0.25 = 64/256`, `0.125 = 32/256`), so the
/// round trip is bit-exact and the read-back comparison isolates the *compositor's* answer from
/// our own quantisation.
///
/// ⚠️ It is a diagonal, so it **cannot** prove row-major — a diagonal is invariant under
/// transposition, which is the defect 02-03 found in its own wire test. Row-major on the read-back
/// side is therefore pinned by [`probe_the_read_back_comparison_is_asymmetric`], which feeds an
/// off-diagonal perturbation: the only kind of input a column-major reader gets wrong.
pub fn extreme_matrix() -> Mat3 {
    Mat3::diagonal(0.5, 0.25, 0.125)
}

/// The extreme matrix as a linear-light frame — P-11/CORE-1: this protocol operates on linear RGB.
pub fn extreme_frame() -> Frame {
    Frame {
        matrix: extreme_matrix(),
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }
}

fn linear(matrix: Mat3) -> Frame {
    Frame {
        matrix,
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }
}

/// What the compositor's own state should read back as: our matrix after the wire codec, i.e.
/// **not** the pre-quantisation `f64`.
///
/// This is the comparison's reference, and it is deliberately on the far side of the codec. An
/// exact-equality assertion against `extreme_matrix()` would be wrong: truncation toward zero makes
/// the decoded value `<=` the input for every positive input.
fn expected_after_wire() -> [f64; 9] {
    S24_8.decode(&S24_8.encode(&extreme_matrix()))
}

/// Does `observed` reflect what we wrote, to within one s24.8 quantum per coefficient?
///
/// **Symmetric** tolerance. One-signedness is a property of **our** codec, not a constraint on what
/// the compositor may report — asserting `observed <= expected` here would risk a false
/// `NotApplied` against a compositor that rounds rather than truncates. The one-signed property is
/// asserted separately, on the codec, by `probe_the_s24_8_round_trip_is_one_signed`.
fn reflects_write(observed: &[f64; 9], expected: &[f64; 9]) -> bool {
    observed
        .iter()
        .zip(expected.iter())
        .all(|(o, e)| (o - e).abs() <= LSB)
}

/// What a behavioural read-back concluded.
#[derive(Clone, Debug, PartialEq)]
pub enum VerifyOutcome {
    /// The compositor's own state reflects what we wrote, on `monitors` live outputs.
    Verified { monitors: usize },
    /// Applied, but read-back was impossible or inconclusive. **BACKEND-9's exact wording**, and a
    /// first-class answer rather than an error path to be tidied away.
    AppliedNotVerifiable { reason: String },
    /// The write did not take effect: read-back worked and disagreed. That is a
    /// `PresentButDisabled`-shaped failure, **not** a success — P-1 arriving through the read-back
    /// path instead of the settings path.
    NotApplied { reason: String },
}

/// 🔴 **08-02 / D9: THE ONE SPELLING OF NIRI'S READ-BACK CLAUSE.**
///
/// It is the parenthesised half of [`VerifyOutcome::AppliedNotVerifiable`]'s own rendering, so the
/// whole line a user reads is `applied, not verifiable (niri reports no CTM read-back)` — BACKEND-9's
/// literal with the fork's reason inside it. A `const` because the plan's own grep gate requires the
/// reason be spelled through exactly ONE constant: two spellings is how a reason drifts from the
/// wording a test pins.
pub const NIRI_NO_READ_BACK: &str = "niri reports no CTM read-back";

/// 🔴 **08-02 / D9: HOW ONE `run_probe` DECIDES ITS GRADED VERDICT, AND WHETHER A READ-BACK EXISTS.**
///
/// Before 08-02 there was exactly one way to grade a backend and it was Hyprland's. niri needs a
/// different one for a measured reason, not a stylistic one:
///
/// * the Hyprland table reads `render:non_shader_cm`, an option **niri does not have**, so feeding
///   niri's settings through it would answer `Present` for a reason that has nothing to do with
///   niri — and `Absent` settings (`None`) already mean "unknown, not disabled" in that table, so
///   the answer would be arbitrary rather than wrong;
/// * the behavioural self-test (`self_test`) writes a test matrix and then reads it back through
///   `hyprctl monitors -j`. On niri there is no `hyprctl` AND no read-back, so it would tint the
///   screen twice and then report a failure to read it back through the WRONG instrument.
///
/// So the niri arm takes the verdict from the backend's own graded probe — which is what the fork's
/// `Version` and `Outputs` roundtrips can actually establish — and states plainly that there is no
/// read-back to be had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grading {
    /// BACKEND-7's `render:` settings table decides, and [`self_test`] provides the read-back
    /// through the inspector. Hyprland.
    SettingsReadBack,
    /// The backend's own [`CtmBackend::probe`] decides, and **no read-back exists at all**.
    ///
    /// `reason` is BACKEND-9's clause (see [`NIRI_NO_READ_BACK`]). `note` is the surface sentence,
    /// printed as a note on the PRESENT path, because a probe that exits **0** must still say where
    /// the write goes and why a success cannot be confirmed — the alternative is a bare `0` on a
    /// fork-only, unconfirmable surface, which is exactly the silence this crate refuses.
    AdapterProbeNoReadBack {
        reason: &'static str,
        note: &'static str,
    },
}

impl VerifyOutcome {
    /// ⚠️ [`Self::AppliedNotVerifiable`]'s summary **begins with the literal string below**, so a
    /// substring assertion on BACKEND-9's wording cannot drift.
    pub fn summary(&self) -> String {
        match self {
            Self::Verified { monitors } => {
                format!("verified: {monitors} monitor(s) reflect the test matrix")
            }
            Self::AppliedNotVerifiable { reason } => {
                format!("applied, not verifiable ({reason})")
            }
            Self::NotApplied { reason } => format!("applied but NOT observed ({reason})"),
        }
    }
}

/// BACKEND-9 / P-5: the behavioural self-test. Write something unmistakable, ask the compositor,
/// then put the screen back.
///
/// Sequence:
///
/// 1. write [`extreme_frame`];
/// 2. **one** [`MonitorInspector::monitors`];
/// 3. compare every **live** (`!disabled`) monitor's `ctm` against [`expected_after_wire`], within
///    one quantum per coefficient;
/// 4. restore, and **commit**, so a failed probe does not leave the user's screen tinted.
///
/// # ⚠️ DEVIATION FROM THE PLAN — STEP 1's "REMEMBER THE PRIOR STATE" COSTS NO SPAWN
///
/// 02-04-PLAN.md's step 1 says *"remember the current observed state per output (best effort)"*,
/// while its step 3 says *"**one** `inspector.monitors()`"*, and its own
/// `probe_never_executes_the_remediation_line` test demands that *"the only `Command`s issued are
/// `getoption` reads plus **one** `monitors -j`"*. Those three statements cannot all hold: reading
/// the prior state through the inspector **is** a `monitors()` call.
///
/// Measured, not assumed: with a counting inspector this function issues **exactly one**
/// `monitors()` per call, which is what satisfies the test specification. The prior state is
/// obtained from the **backend** instead — `be.outputs()`, the live output list — and the restore
/// target is the **desirable** state, `Mat3::IDENTITY`.
///
/// That resolves the plan's own `"prior/desirable"` slash in favour of *desirable*, and it is the
/// safe choice: `meredian probe` is a separate short-lived process, so the CTM in Hyprland when it
/// starts is by definition **not** this process's to restore, and identity is the only restore
/// value that is correct without knowing what was there. Recorded as **D-8** in
/// `02-04-SUMMARY.md`.
///
/// # ⚠️ RESIDUAL, NOT FIXABLE HERE: A READ-BACK RACE
///
/// [`CtmBackend`] offers no synchronous flush, so after `apply` returns, the requests may still be
/// in the socket buffer while `hyprctl` is a *different* client whose request the compositor could
/// in principle dispatch first. On a real compositor this is overwhelmingly unlikely (our bytes were
/// written before the fork) but it is not impossible, and closing it needs a round-trip on the
/// trait — which is `src/adapters/hyprland.rs`, **not this plan's file**. Recorded as **D-10**.
pub fn self_test(be: &mut dyn CtmBackend, inspector: &dyn MonitorInspector) -> VerifyOutcome {
    let expected = expected_after_wire();

    // 1. WRITE THE TEST MATRIX.
    let write = be.apply(&extreme_frame());
    // 3+4. ONE read-back, then restore — in that order, and the restore happens on **every** exit
    // path below, so a probe can never leave the user's screen tinted.
    let observed = inspector.monitors();
    let _ = be.apply(&linear(Mat3::IDENTITY));

    if let Err(e) = write {
        return VerifyOutcome::NotApplied {
            reason: format!("the test write was refused: {e}"),
        };
    }

    let monitors = match observed {
        Ok(monitors) => monitors,
        Err(e) => {
            return VerifyOutcome::AppliedNotVerifiable {
                reason: e.to_string(),
            };
        }
    };

    // `active` is derived, so a `disabled` output's stored matrix is never compared: BACKEND-6's
    // invariant is about LIVE outputs.
    let live: Vec<_> = monitors.iter().filter(|m| m.active()).collect();
    if live.is_empty() {
        return VerifyOutcome::AppliedNotVerifiable {
            reason: "hyprctl reported no live monitor to compare the write against".into(),
        };
    }

    for monitor in &live {
        let Some(ctm) = monitor.ctm else {
            return VerifyOutcome::AppliedNotVerifiable {
                reason: format!(
                    "monitor {} ({}) reported no well-formed `ctm`, so the write cannot be \
confirmed either way",
                    monitor.id, monitor.name
                ),
            };
        };
        if !reflects_write(&ctm, &expected) {
            return VerifyOutcome::NotApplied {
                reason: format!(
                    "monitor {} ({}) reports a CTM that does not reflect the test write (expected \
diag ~{:.6}/{:.6}/{:.6})",
                    monitor.id, monitor.name, expected[0], expected[4], expected[8]
                ),
            };
        }
    }

    VerifyOutcome::Verified {
        monitors: live.len(),
    }
}

// ---------------------------------------------------------------------------
// The report, and BACKEND-10's exit-code contract
// ---------------------------------------------------------------------------

/// Everything one `meredian probe` decided.
#[derive(Clone, Debug)]
pub struct ProbeReport {
    pub capability: TintCapability,
    pub result: ProbeResult,
    pub verify: Option<VerifyOutcome>,
    /// The values read, including `ctm_animation` — **reported, never set**.
    pub rendered_settings: RenderSettings,
    pub registry_dump: Option<Vec<(String, u32)>>,
    pub notes: Vec<String>,
}

impl ProbeReport {
    /// BACKEND-10's *"no capability"* answer for a compositor that exposes no CTM protocol at all
    /// — the niri case, and the one that must be **2**, never 4.
    ///
    /// `Absent` means the protocol is not here. It is a different problem from a broken
    /// environment (`4`) and conflating them would make `meredian probe` useless as a diagnostic.
    pub fn absent(settings: &RenderSettings, detail: &str) -> Self {
        Self {
            capability: TintCapability::None,
            result: ProbeResult::Absent,
            verify: None,
            rendered_settings: *settings,
            registry_dump: None,
            notes: vec![format!(
                "this compositor exposes no colour-transform protocol, so there is nothing to \
probe: {detail}"
            )],
        }
    }
}

/// Everything [`run_probe`] needs. A struct rather than four positional arguments, because two of
/// them are `Option`-shaped and one is a trait object, and a positional call site would be
/// unreadable.
pub struct ProbeInput<'a> {
    /// `None` when the backend could not be connected at all — see [`ProbeReport::absent`].
    pub backend: Option<&'a mut dyn CtmBackend>,
    /// Why the backend is absent. Only read when `backend` is `None`.
    pub absent_detail: &'a str,
    pub settings: &'a dyn RenderSettingsReader,
    pub inspector: &'a dyn MonitorInspector,
    /// How the graded verdict is decided and whether a read-back exists. See [`Grading`].
    pub grading: Grading,
}

/// The graded probe, end to end, with every input injected — so it is testable with no compositor
/// and no subprocess, which is the whole reason [`MonitorInspector`] and [`RenderSettingsReader`]
/// exist.
///
/// ## 🔴 08-02 — ONE FUNCTION, TWO GRADINGS, AND WHY THAT IS NOT TWO PATHS
///
/// `run_probe` stays THE single probe path: the report shape, the conflict drain, the capability
/// constant and `notes_for` are spelled exactly once, and the only thing [`Grading`] changes is
/// which of two strategies decides the graded verdict. A second function would have duplicated the
/// conflict drain — and a conflict drained twice is a conflict that can be missed once.
///
/// ⚠️ The settings are READ before the grading branch even on the niri arm, because the report's
/// `rendered_settings` is what `meredian status` prints; an option this build could not read must
/// render as `unknown`, never as `0`, whichever compositor is running.
pub fn run_probe(input: ProbeInput<'_>) -> ProbeReport {
    let settings = input.settings.render_settings();
    let Some(backend) = input.backend else {
        return ProbeReport::absent(&settings, input.absent_detail);
    };

    let (result, verify) = match input.grading {
        // The self-test only runs when the settings did not already settle the question. It is the
        // DECIDER for an unknown compositor, and there is nothing to decide when the user is
        // already being told the compositor ignores colour management.
        Grading::SettingsReadBack => {
            let result = probe_from_settings(&settings);
            let verify = match result {
                ProbeResult::Present => Some(self_test(backend, input.inspector)),
                ProbeResult::PresentButDisabled { .. } | ProbeResult::Absent => None,
            };
            (result, verify)
        }
        // 08-02 / D9: the backend's OWN verdict, and no write at all — a behavioural self-test
        // needs a read-back, and there is none, so writing one would tint a screen in order to
        // learn nothing.
        Grading::AdapterProbeNoReadBack { reason, .. } => {
            let result = backend.probe();
            let verify = match result {
                ProbeResult::Present => Some(VerifyOutcome::AppliedNotVerifiable {
                    reason: reason.to_string(),
                }),
                ProbeResult::PresentButDisabled { .. } | ProbeResult::Absent => None,
            };
            (result, verify)
        }
    };

    // BACKEND-8's exit 3: drain the adapter's event stream for a `Conflict`. A conflict discovered
    // mid-probe must produce 3, not 0. `events()` is taken exactly once — `Receiver` is not
    // `Clone`, which is why the trait takes `&mut self`.
    let mut conflict: Option<String> = None;
    let rx = backend.events();
    while let Ok(event) = rx.try_recv() {
        if let BackendEvent::Conflict { holder } = event {
            conflict = Some(holder);
        }
    }

    let mut notes = notes_for(&result, &settings, conflict.as_deref());

    // 🔴 08-02: the surface sentence rides along on EVERY niri outcome, not only `Present`. A
    // socket that refused to enumerate is exactly when a user most needs to be told the action is
    // fork-only and unconfirmable — and a probe that exits 0 must still say where the write goes.
    if let Grading::AdapterProbeNoReadBack { note, .. } = input.grading {
        notes.push(note.to_string());
    }

    // `CtmBackend` has no capability accessor (BACKEND-2 fixed `ProbeResult`'s shape and it must
    // not grow), and `hyprland_ctm_control_manager_v1` carries a general 3x3 and nothing else, so a
    // connected backend in v0.1 is `Matrix`. Pinned by a test.
    let capability = TintCapability::Matrix;

    ProbeReport {
        capability,
        result,
        verify,
        rendered_settings: settings,
        registry_dump: None,
        notes,
    }
}

/// INFO-level notes. `ctm_animation` is reported here and **nowhere configured**.
fn notes_for(
    result: &ProbeResult,
    settings: &RenderSettings,
    conflict: Option<&str>,
) -> Vec<String> {
    let mut notes = Vec::new();
    if let ProbeResult::Present = result
        && settings.ctm_animation == Some(2)
    {
        notes.push(CTM_ANIMATION_NOTE.to_string());
    }
    if let Some(holder) = conflict {
        notes.push(format!(
            "another client already owns the CTM, so meredian is not writing to it: {holder}"
        ));
    }
    notes
}

/// BACKEND-10: the single mapping from a report to a process exit code.
///
/// `0` ok · `2` no capability (including `non_shader_cm == 3`) · `3` CTM conflict ·
/// `4` config/environment error.
///
/// ⚠️ **`4` is deliberately NOT here.** It comes from
/// [`crate::config::exit_code_for`], because a bad configuration file and a missing colour
/// protocol are different problems and routing them through one function is exactly the conflation
/// BACKEND-10 exists to prevent. `probe_exit_code_contract` asserts all four, from both places.
pub fn exit_code_for(r: &ProbeReport) -> ExitCode {
    // A `NotApplied` with a WORKING read-back is the one case that must not report success: the
    // write went out, the compositor's own state disagrees, so the honest answer is that the CTM
    // did not take effect.
    if matches!(r.verify, Some(VerifyOutcome::NotApplied { .. })) {
        return ExitCode::from(2);
    }
    match &r.result {
        ProbeResult::Present => ExitCode::SUCCESS,
        ProbeResult::PresentButDisabled { .. } => ExitCode::from(2),
        ProbeResult::Absent => ExitCode::from(2),
    }
}

/// BACKEND-8's exit **3**, kept beside [`exit_code_for`] so all four codes live in one place, and
/// given its own function so the two cannot be confused: **a conflict is not "no capability"**.
///
/// It is produced by the adapter reporting [`BackendEvent::Conflict`], not by [`ProbeResult`] — the
/// CTM is present and reachable, and something *else* owns it.
pub fn exit_code_for_conflict() -> ExitCode {
    ExitCode::from(3)
}

/// Whether this report's answer should be exit **3** rather than [`exit_code_for`]'s.
///
/// A `note`, not a `ProbeResult` variant: a conflict is an adapter event, and folding it into the
/// capability result would be the exact conflation this file avoids.
pub fn is_conflict(r: &ProbeReport) -> bool {
    r.notes
        .iter()
        .any(|n| n.contains("another client already owns the CTM"))
}

// ---------------------------------------------------------------------------
// `probe --registry-dump` — the permanent, five-second answer to Q-1
// ---------------------------------------------------------------------------

/// The **interface** name, which is what appears in `wl_registry`. The protocol name
/// `hyprland-ctm-control-v1` never does, and searching for that is a silent "absent".
pub const CTM_MANAGER_INTERFACE: &str = "hyprland_ctm_control_manager_v1";

/// The verdict on presence alone. **Never a bind's return value** — a raw bind of a nonexistent
/// global returns a proxy with a non-null `ObjectId`, `version() == 1` and `is_alive() == true`,
/// which the compositor rejects only on a *later*, unrelated roundtrip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryVerdict {
    /// The global is listed. Bind it.
    Present,
    /// The registry answered and the global is not listed — the honest niri answer, and exit 2.
    Absent { listed: usize },
}

impl RegistryVerdict {
    pub fn of(globals: &[(String, u32)]) -> Self {
        if globals
            .iter()
            .any(|(interface, _)| interface == CTM_MANAGER_INTERFACE)
        {
            Self::Present
        } else {
            Self::Absent {
                listed: globals.len(),
            }
        }
    }

    /// The single verdict line. Names the target whether or not it was found, so `grep` for the
    /// interface always answers the question.
    pub fn line(&self) -> String {
        match self {
            Self::Present => format!(
                "verdict: {CTM_MANAGER_INTERFACE} IS PRESENT in wl_registry (presence checked \
before any bind — a bind's return value proves nothing)"
            ),
            Self::Absent { listed } => format!(
                "verdict: {CTM_MANAGER_INTERFACE} is ABSENT from wl_registry ({listed} globals \
listed, none matching) — this compositor exposes no Hyprland CTM protocol"
            ),
        }
    }

    /// 0 when listed, 2 when not. **Never 4** — that is reserved for a genuinely broken
    /// environment, and reporting "absent" as 4 is the conflation this whole subcommand exists to
    /// prevent.
    pub fn exit_code(&self) -> ExitCode {
        match self {
            Self::Present => ExitCode::SUCCESS,
            Self::Absent { .. } => ExitCode::from(2),
        }
    }
}

/// The full dump: one line per global, then the verdict.
pub fn format_registry_dump(globals: &[(String, u32)]) -> String {
    let mut out = String::new();
    for (interface, version) in globals {
        out.push_str(&format!("  {interface} v{version}\n"));
    }
    out.push_str(&RegistryVerdict::of(globals).line());
    out.push('\n');
    out
}
// ---------------------------------------------------------------------------
// Tests — every one of them runs with no compositor and no subprocess
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::inspect::{InspectError, ObservedMonitor};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// One quantum of s24.8, restated so a test never has to reach into the parent's `const`.
    const L: f64 = 1.0 / 256.0;

    // -- fakes -----------------------------------------------------------------------

    /// A `CtmBackend` that records the exact matrices it was asked to write and can be told to
    /// refuse. No protocol, no socket, no compositor.
    struct FakeBackend {
        applied: Vec<[f64; 9]>,
        outputs: Vec<(u32, String)>,
        refuse: bool,
        events: std::sync::mpsc::Receiver<BackendEvent>,
        sender: std::sync::mpsc::Sender<BackendEvent>,
        probed: usize,
        outputs_calls: std::cell::Cell<usize>,
    }

    impl FakeBackend {
        fn new() -> Self {
            let (sender, events) = std::sync::mpsc::channel();
            Self {
                applied: Vec::new(),
                outputs: vec![(7, "DP-1".to_string()), (9, "HDMI-A-1".to_string())],
                refuse: false,
                events,
                sender,
                probed: 0,
                outputs_calls: std::cell::Cell::new(0),
            }
        }

        fn refusing() -> Self {
            Self {
                refuse: true,
                ..Self::new()
            }
        }

        fn with_conflict(holder: &str) -> Self {
            let be = Self::new();
            be.sender
                .send(BackendEvent::Conflict {
                    holder: holder.to_string(),
                })
                .expect("send conflict");
            be
        }

        /// The live output count this backend advertises — BACKEND-6's per-frame obligation, which
        /// belongs to the **adapter**, never to the probe.
        fn output_count(&self) -> usize {
            self.outputs.len()
        }

        /// How often [`CtmBackend::outputs`] was consulted. Pins deviation **D-8**: the self-test's
        /// restore target is `Mat3::IDENTITY`, derived from **nothing** the backend reports, so the
        /// read-back path never depends on the output list.
        fn outputs_calls(&self) -> usize {
            self.outputs_calls.get()
        }
    }

    impl CtmBackend for FakeBackend {
        fn probe(&mut self) -> ProbeResult {
            self.probed += 1;
            ProbeResult::Present
        }

        fn outputs(&self) -> &[crate::backend::OutputInfo] {
            self.outputs_calls.set(self.outputs_calls.get() + 1);
            &[]
        }

        /// The probe's self-test calls this (the named all-selected case). It stays this fake's
        /// OWN override — deliberately NOT delegating — and records `frame.matrix.c` without
        /// consulting `outputs()`, which is what keeps the D-8 assertion
        /// (`outputs_calls() == 0`) green.
        fn apply(&mut self, frame: &Frame) -> Result<(), crate::backend::AdapterError> {
            if self.refuse {
                return Err(crate::backend::AdapterError::Unavailable {
                    detail: "faked refusal".into(),
                });
            }
            self.applied.push(frame.matrix.c);
            Ok(())
        }

        /// 06-06 / OUTPUTS-1: the per-output seam, recording exactly as `apply` does. The
        /// selection is not modelled here — `self_test` never selects a subset — and the D-8
        /// property (the read-back path derives nothing from the output list) holds for both.
        fn apply_selection(
            &mut self,
            frame: &Frame,
            _selected: &[u32],
        ) -> Result<(), crate::backend::AdapterError> {
            if self.refuse {
                return Err(crate::backend::AdapterError::Unavailable {
                    detail: "faked refusal".into(),
                });
            }
            self.applied.push(frame.matrix.c);
            Ok(())
        }

        /// The real trait takes the receiver **by value** and cannot be called twice. So this fake
        /// keeps a *fresh* channel per call and re-sends whatever was queued, which is what makes
        /// `run_probe`'s drain observable without the fake needing interior mutability.
        fn events(&mut self) -> std::sync::mpsc::Receiver<BackendEvent> {
            let (tx, rx) = std::sync::mpsc::channel();
            while let Ok(event) = self.events.try_recv() {
                let _ = tx.send(event);
            }
            self.sender = tx;
            rx
        }

        fn verify(&mut self, _probe: &Frame) -> bool {
            false
        }
    }

    /// A `MonitorInspector` that **counts** its calls — that counter is what makes P-17 and P-16
    /// testable rather than merely asserted.
    struct CountingInspector {
        monitors: Vec<ObservedMonitor>,
        failure: Option<&'static str>,
        calls: AtomicUsize,
    }

    impl CountingInspector {
        fn returning(monitors: Vec<ObservedMonitor>) -> Self {
            Self {
                monitors,
                failure: None,
                calls: AtomicUsize::new(0),
            }
        }

        fn failing(detail: &'static str) -> Self {
            Self {
                monitors: Vec::new(),
                failure: Some(detail),
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl MonitorInspector for CountingInspector {
        fn monitors(&self) -> Result<Vec<ObservedMonitor>, InspectError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.failure {
                // Mirrors the real `InspectError::NotFound`, so the reason a probe degrades is
                // the same string it would degrade to in production.
                Some(detail) => Err(InspectError::NotFound {
                    program: detail.to_string(),
                }),
                None => Ok(self.monitors.clone()),
            }
        }
    }

    /// A `RenderSettingsReader` that **records the argv it was asked for**, so
    /// `probe_never_executes_the_remediation_line` can assert the exact multiset of subprocesses
    /// the probe path issues — including that nothing spells `keyword`.
    struct RecordingSettings {
        settings: RenderSettings,
        /// `RefCell` rather than `&mut self`: the trait takes `&self` because the production
        /// reader holds no mutable state, and a test fake should not force the production
        /// signature to widen just so it can count.
        argv: std::cell::RefCell<Vec<Vec<String>>>,
    }

    impl RecordingSettings {
        fn new(settings: RenderSettings) -> Self {
            Self {
                settings,
                argv: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn argv(&self) -> Vec<String> {
            self.argv.borrow().iter().map(|a| a.join(" ")).collect()
        }
    }

    impl RenderSettingsReader for RecordingSettings {
        fn render_settings(&self) -> RenderSettings {
            // Mirror exactly what `HyprctlGetOption` really issues, so the recorded argv is the
            // real shape and not a convenient fiction.
            for option in [
                crate::adapters::inspect::OPTION_NON_SHADER_CM,
                crate::adapters::inspect::OPTION_NON_SHADER_CM_INTEROP,
                crate::adapters::inspect::OPTION_CTM_ANIMATION,
            ] {
                self.argv.borrow_mut().push(vec![
                    "hyprctl".to_string(),
                    "getoption".to_string(),
                    option.to_string(),
                    "-j".to_string(),
                ]);
            }
            self.settings
        }
    }

    // -- fixtures for the read-back ---------------------------------------------------

    fn monitor(id: i64, name: &str, ctm: Option<[f64; 9]>, disabled: bool) -> ObservedMonitor {
        ObservedMonitor {
            id,
            name: name.to_string(),
            make: "Dell Inc.".to_string(),
            model: "AW3423DW".to_string(),
            description: format!("Dell AW3423DW #{name}"),
            disabled,
            ctm,
        }
    }

    /// A monitor reporting exactly what the wire carried.
    fn reflecting(name: &str) -> ObservedMonitor {
        monitor(0, name, Some(expected_after_wire()), false)
    }

    fn identity_ctm() -> [f64; 9] {
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
    }

    fn settings_with(non_shader_cm: Option<i64>, interop: Option<i64>) -> RenderSettings {
        RenderSettings {
            non_shader_cm,
            non_shader_cm_interop: interop,
            ctm_animation: Some(2),
        }
    }

    /// Run the whole probe with fakes, and hand back everything a test may want to inspect.
    struct Run {
        report: ProbeReport,
        backend: FakeBackend,
        inspector_calls: usize,
        /// Joined argv, e.g. `hyprctl getoption render:non_shader_cm -j`.
        settings_argv: Vec<String>,
    }

    fn run_with(
        settings: RenderSettings,
        monitors: Vec<ObservedMonitor>,
        backend: FakeBackend,
    ) -> Run {
        let reader = RecordingSettings::new(settings);
        let inspector = CountingInspector::returning(monitors);
        let mut be = backend;
        let report = {
            let inspector = &inspector;
            run_probe(ProbeInput {
                backend: Some(&mut be),
                absent_detail: "",
                settings: &reader,
                inspector,
                grading: Grading::SettingsReadBack,
            })
        };
        Run {
            report,
            backend: be,
            inspector_calls: inspector.calls(),
            settings_argv: reader.argv(),
        }
    }

    fn run_ok(settings: RenderSettings) -> Run {
        run_with(
            settings,
            vec![reflecting("DP-1"), reflecting("HDMI-A-1")],
            FakeBackend::new(),
        )
    }

    // -- BACKEND-7: the decision table, row by row ------------------------------------

    /// The headline. `non_shader_cm == 3` is Hyprland's **default**, so this is the common case:
    /// a correct client changes nothing and must be told so with exit **2**.
    #[test]
    fn probe_reports_disabled_and_exit_two_when_non_shader_cm_is_three() {
        let run = run_ok(settings_with(Some(3), Some(2)));
        match &run.report.result {
            ProbeResult::PresentButDisabled {
                reason,
                remediation,
            } => {
                assert!(
                    reason.contains("non_shader_cm is 3"),
                    "the reason must name the value: {reason}"
                );
                assert!(
                    reason.contains("set_ctm_for_output writes are ignored"),
                    "the reason must say the writes are ignored: {reason}"
                );
                assert_eq!(
                    remediation, REMEDIATION_NON_SHADER_CM,
                    "the literal keyword line"
                );
                assert_eq!(remediation, "hyprctl keyword render:non_shader_cm 1");
            }
            other => panic!("non_shader_cm == 3 must be PresentButDisabled, got {other:?}"),
        }
        assert_eq!(
            exit_code_for(&run.report),
            ExitCode::from(2),
            "P-1's exit code"
        );
        assert_eq!(run.report.capability, TintCapability::Matrix);
        assert_eq!(
            run.report.rendered_settings.non_shader_cm,
            Some(3),
            "the value is reported"
        );
    }

    #[test]
    fn probe_reports_disabled_when_non_shader_cm_is_zero() {
        for interop in [None, Some(0), Some(1), Some(2), Some(3), Some(99)] {
            let run = run_ok(settings_with(Some(0), interop));
            match &run.report.result {
                ProbeResult::PresentButDisabled { remediation, .. } => {
                    assert_eq!(
                        remediation, REMEDIATION_NON_SHADER_CM,
                        "interop {interop:?} must not change the remediation"
                    );
                }
                other => panic!(
                    "non_shader_cm == 0 must be PresentButDisabled whatever interop is, got {other:?}"
                ),
            }
            assert_eq!(exit_code_for(&run.report), ExitCode::from(2));
        }
    }

    /// The second knob must be genuinely consulted: `1` and `2` are both "colour-manage on", so
    /// only `interop == 0` can disable them.
    #[test]
    fn probe_reports_disabled_when_interop_is_zero() {
        for non_shader_cm in [Some(1), Some(2)] {
            let run = run_ok(settings_with(non_shader_cm, Some(0)));
            match &run.report.result {
                ProbeResult::PresentButDisabled {
                    reason,
                    remediation,
                } => {
                    assert!(reason.contains("non_shader_cm_interop is 0"), "{reason}");
                    assert_eq!(remediation, REMEDIATION_INTEROP);
                    assert_eq!(
                        remediation,
                        "hyprctl keyword render:non_shader_cm_interop 2"
                    );
                }
                other => panic!(
                    "interop 0 must disable even non_shader_cm {non_shader_cm:?}, got {other:?}"
                ),
            }
            assert_eq!(exit_code_for(&run.report), ExitCode::from(2));
        }
    }

    #[test]
    fn probe_reports_present_when_non_shader_cm_is_one_and_interop_is_two() {
        for (a, b) in [
            (Some(1), Some(2)),
            (Some(1), Some(1)),
            (Some(2), Some(1)),
            (Some(2), None),
        ] {
            let run = run_ok(settings_with(a, b));
            assert_eq!(
                run.report.result,
                ProbeResult::Present,
                "non_shader_cm {a:?} with interop {b:?} is a working configuration"
            );
            assert_eq!(exit_code_for(&run.report), ExitCode::SUCCESS);
        }
    }

    /// The fifth row: unknown is **not** disabled. Both `None` (option absent) and an
    /// out-of-range integer (future enum) land here.
    #[test]
    fn probe_treats_an_unknown_option_as_present_not_disabled() {
        // `RenderSettings::default()` — all three options unknown, e.g. a pre-0.52 build or no
        // `hyprctl` at all.
        let run = run_ok(RenderSettings::default());
        assert_eq!(
            run.report.result,
            ProbeResult::Present,
            "unknown must not read as disabled"
        );
        assert_eq!(exit_code_for(&run.report), ExitCode::SUCCESS);

        // And every out-of-range integer, in both directions, at both extremes of `i64`.
        for unknown in [Some(-1), Some(4), Some(7), Some(i64::MAX), Some(i64::MIN)] {
            let run = run_ok(settings_with(unknown, Some(0)));
            assert_eq!(
                run.report.result,
                ProbeResult::Present,
                "non_shader_cm {unknown:?} is outside the declared map 0..=3, so it is UNKNOWN \
and the self-test decides — never guessed as `disable`"
            );
            assert_eq!(exit_code_for(&run.report), ExitCode::SUCCESS, "{unknown:?}");
        }
    }

    /// Exhaustive over the **whole declared value map** of both options, so no row is untested and
    /// the catch-all arm cannot be widened without this going red.
    #[test]
    fn probe_decision_table_covers_every_declared_value() {
        let values = [None, Some(0), Some(1), Some(2), Some(3)];
        for n in values {
            for i in values {
                let got = probe_from_settings(&settings_with(n, i));
                let expected = match (n, i) {
                    (Some(0), _) | (Some(3), _) => "non-shader-cm",
                    (Some(1) | Some(2), Some(0)) => "interop",
                    _ => "present",
                };
                let label = format!("non_shader_cm={n:?} interop={i:?}");
                match expected {
                    "non-shader-cm" => assert!(
                        matches!(&got, ProbeResult::PresentButDisabled { remediation, .. }
                                 if remediation == REMEDIATION_NON_SHADER_CM),
                        "{label} -> {got:?}"
                    ),
                    "interop" => assert!(
                        matches!(&got, ProbeResult::PresentButDisabled { remediation, .. }
                                 if remediation == REMEDIATION_INTEROP),
                        "{label} -> {got:?}"
                    ),
                    _ => assert_eq!(got, ProbeResult::Present, "{label}"),
                }
            }
        }
    }

    // -- BACKEND-9: the behavioural self-test -----------------------------------------

    #[test]
    fn probe_self_test_reports_verified_when_the_read_back_reflects_the_write() {
        let mut be = FakeBackend::new();
        let inspector =
            CountingInspector::returning(vec![reflecting("DP-1"), reflecting("HDMI-A-1")]);
        let outcome = self_test(&mut be, &inspector);
        assert_eq!(
            outcome,
            VerifyOutcome::Verified { monitors: 2 },
            "{outcome:?}"
        );
        assert!(
            outcome.summary().starts_with("verified: 2 monitor(s)"),
            "{}",
            outcome.summary()
        );
        assert_eq!(
            inspector.calls(),
            1,
            "P-17: exactly one read-back per self-test"
        );

        // Two writes: the test matrix, then the restore. And the restore is identity.
        assert_eq!(
            be.applied.len(),
            2,
            "the probe must put the screen back: {:?}",
            be.applied
        );
        assert_eq!(
            be.applied[0],
            extreme_matrix().c,
            "the first write is the test matrix"
        );
        assert_eq!(
            be.applied[1],
            Mat3::IDENTITY.c,
            "the second write is identity"
        );
        // D-8: the restore target is derived from nothing the backend reports, so no read of the
        // output list can be what makes it correct — and no second `monitors()` is needed to know it.
        assert_eq!(
            be.outputs_calls(),
            0,
            "self_test must not consult `outputs()`: the restore target is identity by design"
        );
        // BACKEND-6's boundary: the probe issues TWO applies whatever the output count is, because
        // fanning one matrix out to every live output is the **adapter's** job. A probe that fanned
        // out itself would be doing adapter work, and would double-write on a real backend.
        assert_eq!(
            be.output_count(),
            2,
            "this fake advertises two live outputs"
        );
        assert_eq!(be.applied.len(), 2, "two applies, not two-per-output");
    }

    /// A `disabled` output's stored matrix is NOT what the user sees, so it must not be compared.
    #[test]
    fn probe_self_test_ignores_disabled_outputs() {
        let mut be = FakeBackend::new();
        let inspector = CountingInspector::returning(vec![
            reflecting("DP-1"),
            monitor(9, "DP-9", Some(identity_ctm()), true), // disabled, stale identity
        ]);
        let outcome = self_test(&mut be, &inspector);
        assert_eq!(
            outcome,
            VerifyOutcome::Verified { monitors: 1 },
            "only LIVE outputs count: {outcome:?}"
        );
    }

    /// BACKEND-9's literal string, asserted as a prefix so the wording cannot drift.
    #[test]
    fn probe_self_test_reports_applied_not_verifiable_when_hyprctl_is_missing() {
        let mut be = FakeBackend::new();
        let inspector = CountingInspector::failing("/usr/bin/hyprctl");
        let outcome = self_test(&mut be, &inspector);
        match &outcome {
            VerifyOutcome::AppliedNotVerifiable { reason } => {
                assert!(
                    reason.contains("not installed"),
                    "the reason must say why: {reason}"
                );
            }
            other => panic!("a missing hyprctl is AppliedNotVerifiable, not {other:?}"),
        }
        let summary = outcome.summary();
        assert!(
            summary.starts_with("applied, not verifiable"),
            "BACKEND-9's exact wording must be the PREFIX: {summary}"
        );
        assert_eq!(
            summary,
            "applied, not verifiable (`/usr/bin/hyprctl` is not installed or not on PATH, so there is no read-back)"
        );
        // It is NOT a success and NOT a failure-with-evidence: the settings path already said
        // `Present`, so this is exit 0 with an honest caveat.
        assert!(!matches!(outcome, VerifyOutcome::Verified { .. }));
        assert!(!matches!(outcome, VerifyOutcome::NotApplied { .. }));
        assert_eq!(
            be.applied.len(),
            2,
            "the screen is still restored even when the read-back fails"
        );
    }

    #[test]
    fn probe_self_test_reports_applied_not_verifiable_when_the_ctm_field_is_malformed() {
        // The REAL chain: fixture bytes -> the production parser -> `ObservedMonitor` -> the
        // self-test. Hand-building an `ObservedMonitor` here would assert on a value the parser
        // cannot produce, which is the "verification that cannot fail" shape.
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/hyprctl/monitors_malformed_ctm.json"
        ))
        .expect("the malformed fixture must be readable");
        let parsed = crate::adapters::inspect::parse_monitors_json("hyprctl", &raw)
            .expect("document parses");
        assert_eq!(
            parsed[0].ctm, None,
            "the eight-element ctm collapses to None in the parser"
        );
        assert!(
            parsed[0].active(),
            "and the monitor itself is still a live one"
        );

        let mut be = FakeBackend::new();
        let inspector = CountingInspector::returning(parsed);
        let outcome = self_test(&mut be, &inspector);
        let summary = outcome.summary();
        assert!(
            summary.starts_with("applied, not verifiable"),
            "a malformed ctm must degrade to BACKEND-9's wording, not be read as identity: {summary}"
        );
        assert!(
            summary.contains("well-formed"),
            "and must say why: {summary}"
        );
        assert_eq!(
            summary,
            "applied, not verifiable (monitor 0 (DP-1) reported no well-formed `ctm`, so the write cannot be confirmed either way)"
        );
        // The field-absent case is the same answer, by construction of `Option`.
        let mut be = FakeBackend::new();
        let inspector = CountingInspector::returning(vec![monitor(0, "DP-1", None, false)]);
        assert!(
            self_test(&mut be, &inspector)
                .summary()
                .starts_with("applied, not verifiable")
        );
    }

    #[test]
    fn probe_self_test_reports_applied_not_verifiable_when_no_live_monitor_exists() {
        let mut be = FakeBackend::new();
        let inspector = CountingInspector::returning(vec![monitor(
            0,
            "DP-1",
            Some(expected_after_wire()),
            true,
        )]);
        let outcome = self_test(&mut be, &inspector);
        assert!(
            outcome.summary().starts_with("applied, not verifiable"),
            "an all-disabled set has nothing to compare against: {}",
            outcome.summary()
        );
    }

    /// A working read-back that **disagrees** must exit 2, not 0.
    #[test]
    fn probe_self_test_reports_not_applied_when_the_read_back_disagrees() {
        let mut be = FakeBackend::new();
        // Identity: the write went out and the compositor says it has nothing — P-1 arriving
        // through the read-back path.
        let inspector =
            CountingInspector::returning(vec![monitor(0, "DP-1", Some(identity_ctm()), false)]);
        let outcome = self_test(&mut be, &inspector);
        match &outcome {
            VerifyOutcome::NotApplied { reason } => {
                assert!(reason.contains("does not reflect"), "{reason}");
                assert!(
                    reason.contains("DP-1"),
                    "the reason must name the monitor: {reason}"
                );
            }
            other => panic!("a disagreeing read-back is NotApplied, not {other:?}"),
        }
        assert!(
            outcome.summary().starts_with("applied but NOT observed"),
            "{}",
            outcome.summary()
        );

        // And through the whole report, it must be exit 2.
        let reader = RecordingSettings::new(settings_with(Some(1), Some(2)));
        let mut be = FakeBackend::new();
        let inspector =
            CountingInspector::returning(vec![monitor(0, "DP-1", Some(identity_ctm()), false)]);
        let report = {
            let inspector = &inspector;
            run_probe(ProbeInput {
                backend: Some(&mut be),
                absent_detail: "",
                settings: &reader,
                inspector,
                grading: Grading::SettingsReadBack,
            })
        };
        assert_eq!(
            report.result,
            ProbeResult::Present,
            "the settings said Present"
        );
        assert_eq!(
            exit_code_for(&report),
            ExitCode::from(2),
            "a NotApplied read-back must NOT exit 0 even though the settings said Present"
        );
        assert_eq!(be.applied.len(), 2, "and the screen is still restored");
    }

    /// A refused write is `NotApplied` — the compositor never even got it.
    #[test]
    fn probe_self_test_reports_not_applied_when_the_write_is_refused() {
        let mut be = FakeBackend::refusing();
        let inspector = CountingInspector::returning(vec![reflecting("DP-1")]);
        let outcome = self_test(&mut be, &inspector);
        match &outcome {
            VerifyOutcome::NotApplied { reason } => assert!(reason.contains("refused"), "{reason}"),
            other => panic!("a refused write is NotApplied, not {other:?}"),
        }
        // A backend that refuses EVERYTHING refuses the restore too, so the record is empty —
        // which is the honest outcome: nothing this process asked for reached the compositor.
        assert_eq!(
            be.applied.len(),
            0,
            "neither the test write nor the restore was accepted"
        );
    }

    /// One quantum is accepted; two is not. The direction matters too — see the next test.
    #[test]
    fn probe_self_test_accepts_a_one_lsb_difference_and_rejects_more() {
        let base = expected_after_wire();
        for (delta, should_verify) in [
            (0.0, true),
            (L, true),
            (-L, true),
            (1.5 * L, false),
            (2.0 * L, false),
            (-2.0 * L, false),
        ] {
            let mut perturbed = base;
            // Perturb the green coefficient ONLY, so a test cannot pass by luck on the other eight.
            perturbed[4] += delta;
            let mut be = FakeBackend::new();
            let inspector =
                CountingInspector::returning(vec![monitor(0, "DP-1", Some(perturbed), false)]);
            let outcome = self_test(&mut be, &inspector);
            let verified = matches!(outcome, VerifyOutcome::Verified { .. });
            assert_eq!(
                verified,
                should_verify,
                "a {delta:+.6} (= {:.2} LSB) perturbation must {}",
                delta.abs() / L,
                if should_verify {
                    "verify"
                } else {
                    "NOT verify"
                }
            );
        }
    }

    /// ⚠️ The one-signed property is a fact about **our codec**, not a constraint on what the
    /// compositor may report. `truncation toward zero` ⇒ `decode(encode(x)) <= x` for a non-negative
    /// `x`. A test asserting `round_trip(x) >= x` would be asserting the wrong direction, which is
    /// the failure shape 02-04-PLAN.md warns about by name.
    #[test]
    fn probe_the_s24_8_round_trip_is_one_signed() {
        for value in [0.0, 0.125, 0.25, 0.3, 0.5, 0.7, 0.999, 1.0, 1.5, 100.0] {
            let wire = S24_8.encode(&Mat3::diagonal(value, value, value));
            let back = S24_8.decode(&wire);
            assert!(
                back[0] <= value,
                "truncation is toward zero, so {back:?} <= {value}"
            );
            assert!(
                (value - back[0]).abs() <= L,
                "{value} -> {back:?} is within one quantum"
            );
        }
    }

    /// ⚠️ **The diagonal cannot prove row-major** — a diagonal is invariant under transposition,
    /// which is the defect 02-03 found in its own wire test. So this perturbs ONE off-diagonal
    /// coefficient: the only kind of input a column-major reader gets wrong, and therefore the only
    /// one that can prove the read-back comparison is element-wise.
    #[test]
    fn probe_the_read_back_comparison_is_asymmetric() {
        let base = expected_after_wire();
        let mut off_diagonal = base;
        off_diagonal[1] += 0.25; // row 0, column 1 — never touched by a diagonal
        let mut be = FakeBackend::new();
        let inspector =
            CountingInspector::returning(vec![monitor(0, "DP-1", Some(off_diagonal), false)]);
        assert!(
            !matches!(
                self_test(&mut be, &inspector),
                VerifyOutcome::Verified { .. }
            ),
            "a matrix that differs ONLY off the diagonal must not verify"
        );
        // And the exact expected vector, written out, so the nine positions are pinned rather than
        // recomputed by the same code that produced them.
        assert_eq!(
            base,
            [0.5, 0.0, 0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 0.125],
            "0.5/0.25/0.125 are exact in s24.8 (128/64/32), so the round trip is bit-exact"
        );
        // The transpose of an asymmetric matrix differs from it, so a transposition bug in either
        // the write or the read is caught by the two assertions above together.
        assert_ne!(off_diagonal, {
            let mut t = off_diagonal;
            t.swap(1, 3);
            t
        });
    }

    // -- P-16: we print the remediation, we never run it -------------------------------

    /// **P-16 with teeth.** Not "the report contains the string" — the whole point is that
    /// producing it costs **zero** subprocesses.
    ///
    /// The claim is measured three ways:
    ///
    /// 1. the report **contains** both literal remediation lines;
    /// 2. the exact multiset of `hyprctl` invocations the probe path issues is three `getoption`
    ///    reads plus **one** `monitors -j`, and **no token anywhere in it is `keyword`**;
    /// 3. the backend received exactly one test write and one restore — a `hyprctl keyword`
    ///    invocation would have shown up as an extra spawned process, and this file spawns none
    ///    (a grep for the process-spawning constructor here reports **zero** once comments are
    ///    stripped; mutation-verified by adding one and watching that check go red).
    #[test]
    fn probe_never_executes_the_remediation_line() {
        let run = run_ok(settings_with(Some(3), Some(2)));

        // 1. It is DATA, and it is in the report.
        let dumped = format!("{:?}", run.report.result);
        assert!(
            dumped.contains("hyprctl keyword render:non_shader_cm 1"),
            "{dumped}"
        );
        match &run.report.result {
            ProbeResult::PresentButDisabled { remediation, .. } => {
                assert_eq!(remediation, REMEDIATION_NON_SHADER_CM);
            }
            other => panic!("{other:?}"),
        }
        let interop_report = run_ok(settings_with(Some(1), Some(0)));
        match &interop_report.report.result {
            ProbeResult::PresentButDisabled { remediation, .. } => {
                assert_eq!(remediation, REMEDIATION_INTEROP);
            }
            other => panic!("{other:?}"),
        }

        // 2. The exact subprocess multiset — measured on a run that actually DOES the self-test.
        //    The two runs above are `PresentButDisabled`, and `probe_skips_the_self_test_when_the_
        //    settings_already_decided` proves they issue **no** read-back at all, so the counts
        //    below have to come from a third, `Present`, run.
        let live = run_ok(settings_with(Some(1), Some(2)));
        assert_eq!(live.report.result, ProbeResult::Present);
        let all: Vec<String> = live.settings_argv.clone();
        assert_eq!(all.len(), 3, "exactly three getoption reads: {all:?}");
        assert_eq!(
            all,
            vec![
                "hyprctl getoption render:non_shader_cm -j",
                "hyprctl getoption render:non_shader_cm_interop -j",
                "hyprctl getoption render:ctm_animation -j",
            ]
        );
        assert_eq!(
            live.inspector_calls, 1,
            "one monitors -j for the whole probe"
        );
        assert!(
            all.iter().all(|a| !a.contains("keyword")),
            "NO invocation may spell `keyword`: {all:?}"
        );
        // ...and the disabled runs spawned nothing beyond their three getoption reads.
        assert_eq!(
            run.inspector_calls, 0,
            "a decided probe never reads back: {all:?}"
        );

        // 3. The screen went test-then-identity, and nothing else was written.
        assert_eq!(
            live.backend.applied.len(),
            2,
            "test write + restore: {:?}",
            live.backend.applied
        );
        assert_eq!(
            live.backend.applied[1],
            Mat3::IDENTITY.c,
            "and the restore is identity"
        );
    }

    // -- BACKEND-10: the exit-code contract as a TABLE --------------------------------

    /// All four codes, each from the function that owns it. A prose claim about exit codes is not
    /// a contract; this is.
    #[test]
    fn probe_exit_code_contract() {
        // 0 — Present, verified.
        let ok = run_ok(settings_with(Some(1), Some(2)));
        assert_eq!(ok.report.result, ProbeResult::Present);
        assert_eq!(
            ok.report.verify,
            Some(VerifyOutcome::Verified { monitors: 2 })
        );
        assert_eq!(exit_code_for(&ok.report), ExitCode::SUCCESS);

        // 2 — no capability. Three distinct reasons, one code.
        let disabled = run_ok(settings_with(Some(3), Some(2)));
        assert_eq!(exit_code_for(&disabled.report), ExitCode::from(2));

        let absent = ProbeReport::absent(&RenderSettings::default(), "not in wl_registry");
        assert_eq!(absent.result, ProbeResult::Absent);
        assert_eq!(
            exit_code_for(&absent),
            ExitCode::from(2),
            "absent is 2, NOT 4"
        );

        let mut refusing = FakeBackend::refusing();
        let inspector = CountingInspector::returning(vec![reflecting("DP-1")]);
        let reader = RecordingSettings::new(settings_with(Some(1), Some(2)));
        let not_applied = {
            let inspector = &inspector;
            run_probe(ProbeInput {
                backend: Some(&mut refusing),
                absent_detail: "",
                settings: &reader,
                inspector,
                grading: Grading::SettingsReadBack,
            })
        };
        assert_eq!(
            exit_code_for(&not_applied),
            ExitCode::from(2),
            "NotApplied is 2"
        );

        // 3 — a CTM conflict, from its OWN function, deliberately not from ProbeResult.
        assert_eq!(exit_code_for_conflict(), ExitCode::from(3));

        // 4 — configuration, from config::exit_code_for, NOT from this module.
        // A variant with no external payload type, so the table needs no `toml::de::Error`.
        let at = chrono::NaiveTime::from_hms_opt(20, 0, 0).expect("20:00 is a valid time");
        let cfg_err = crate::config::ConfigError::OnEqualsOff { at };
        assert_eq!(crate::config::exit_code_for(&cfg_err), ExitCode::from(4));

        // And the two 2-vs-4 answers are not the same function, which is the point.
        assert_ne!(
            exit_code_for(&absent),
            crate::config::exit_code_for(&cfg_err),
            "no capability and a bad config file are different problems with different codes"
        );
    }

    /// BACKEND-8's exit 3 comes from a real `BackendEvent::Conflict` off the adapter's channel, and
    /// `is_conflict` recognises it. **A conflict is not "no capability"** — the CTM is present.
    #[test]
    fn probe_conflict_yields_three_and_is_not_modelled_as_no_capability() {
        let be = FakeBackend::with_conflict("hyprsunset");
        let run = run_with(
            settings_with(Some(1), Some(2)),
            vec![reflecting("DP-1")],
            be,
        );
        assert_eq!(
            run.report.result,
            ProbeResult::Present,
            "the CTM protocol IS present"
        );
        assert!(
            is_conflict(&run.report),
            "the conflict note must be recognised: {:?}",
            run.report.notes
        );
        assert!(
            run.report.notes.iter().any(|n| n.contains("hyprsunset")),
            "{:?}",
            run.report.notes
        );
        // exit_code_for itself does NOT know about 3 — that is the deliberate separation.
        assert_eq!(exit_code_for(&run.report), ExitCode::SUCCESS);
        assert_eq!(exit_code_for_conflict(), ExitCode::from(3));
        assert_ne!(exit_code_for(&run.report), exit_code_for_conflict());
        assert_eq!(
            run.report
                .notes
                .iter()
                .filter(|n| n.contains("hyprsunset"))
                .count(),
            1
        );
    }

    /// No conflict ⇒ `is_conflict` is false, so a caller cannot accidentally exit 3.
    #[test]
    fn probe_a_clean_probe_is_not_a_conflict() {
        let run = run_ok(settings_with(Some(1), Some(2)));
        assert!(!is_conflict(&run.report), "{:?}", run.report.notes);
    }

    // -- P-16 on ctm_animation: report it, never configure it -------------------------

    #[test]
    fn probe_renders_the_ctm_animation_note_without_configuring_it() {
        let run = run_ok(settings_with(Some(1), Some(2)));
        assert_eq!(
            run.report.rendered_settings.ctm_animation,
            Some(2),
            "the value is REPORTED"
        );
        let note = run
            .report
            .notes
            .iter()
            .find(|n| n.contains("render:ctm_animation"))
            .expect("the ctm_animation note must be present");
        assert!(note.contains("auto"), "{note}");
        assert!(note.contains("double-animated"), "{note}");
        assert!(
            note.contains("hyprctl keyword render:ctm_animation 0"),
            "the remediation line: {note}"
        );
        assert!(
            note.contains("meredian does not change this setting"),
            "and it must say so out loud: {note}"
        );
        assert_eq!(
            note, CTM_ANIMATION_NOTE,
            "the note is the constant, verbatim"
        );
        // Not configured: the only writes were the test matrix and the restore.
        assert_eq!(
            run.backend.applied,
            vec![extreme_matrix().c, Mat3::IDENTITY.c]
        );

        // Not a note when the value is not 2, and not a note when the probe is not `Present`.
        let other = run_ok(RenderSettings {
            ctm_animation: Some(0),
            ..settings_with(Some(1), Some(2))
        });
        assert!(
            !other
                .report
                .notes
                .iter()
                .any(|n| n.contains("render:ctm_animation")),
            "ctm_animation 0 needs no note: {:?}",
            other.report.notes
        );
        let disabled = run_ok(RenderSettings {
            ctm_animation: Some(2),
            ..settings_with(Some(3), Some(2))
        });
        assert!(
            !disabled
                .report
                .notes
                .iter()
                .any(|n| n.contains("double-animated")),
            "the note is for a working compositor, not for a disabled one: {:?}",
            disabled.report.notes
        );
    }

    // -- BACKEND-9's other honest answer ----------------------------------------------

    /// `AppliedNotVerifiable` is a FIRST-CLASS outcome, and through the whole report it still
    /// exits 0 — with the caveat attached. Never a bare success, never a lie.
    #[test]
    fn probe_an_unverifiable_probe_reports_the_caveat_and_still_exits_zero() {
        let reader = RecordingSettings::new(settings_with(Some(1), Some(2)));
        let mut be = FakeBackend::new();
        let inspector = CountingInspector::failing("hyprctl");
        let report = {
            let inspector = &inspector;
            run_probe(ProbeInput {
                backend: Some(&mut be),
                absent_detail: "",
                settings: &reader,
                inspector,
                grading: Grading::SettingsReadBack,
            })
        };
        match &report.verify {
            Some(VerifyOutcome::AppliedNotVerifiable { .. }) => {}
            other => panic!("{other:?}"),
        }
        let summary = report.verify.as_ref().expect("verify is Some").summary();
        assert!(summary.starts_with("applied, not verifiable"), "{summary}");
        assert_eq!(
            exit_code_for(&report),
            ExitCode::SUCCESS,
            "an unverifiable apply is not a failure"
        );
    }

    /// The self-test runs only when the settings did not already settle it. Running it on a
    /// `PresentButDisabled` compositor would write a test matrix to a screen that is being ignored
    /// — pointless, and one more subprocess.
    #[test]
    fn probe_skips_the_self_test_when_the_settings_already_decided() {
        let run = run_ok(settings_with(Some(3), Some(2)));
        assert!(matches!(
            run.report.result,
            ProbeResult::PresentButDisabled { .. }
        ));
        assert_eq!(
            run.report.verify, None,
            "no self-test on a known-disabled compositor"
        );
        assert_eq!(run.inspector_calls, 0, "and therefore no read-back");
        assert!(
            run.backend.applied.is_empty(),
            "and no write at all: {:?}",
            run.backend.applied
        );
    }

    /// The absent path spawns nothing and writes nothing.
    #[test]
    fn probe_an_absent_backend_is_two_with_no_subprocess_and_no_write() {
        let reader = RecordingSettings::new(RenderSettings::default());
        let inspector = CountingInspector::returning(vec![]);
        let report = run_probe(ProbeInput {
            backend: None,
            absent_detail: "hyprland_ctm_control_manager_v1 is not in wl_registry",
            settings: &reader,
            inspector: &inspector,
            grading: Grading::SettingsReadBack,
        });
        assert_eq!(report.result, ProbeResult::Absent);
        assert_eq!(report.capability, TintCapability::None);
        assert_eq!(report.verify, None);
        assert_eq!(
            exit_code_for(&report),
            ExitCode::from(2),
            "absent is 2, never 4"
        );
        assert_eq!(inspector.calls(), 0, "nothing to read back from");
        assert!(
            report.notes.iter().any(|n| n.contains("wl_registry")),
            "{:?}",
            report.notes
        );
    }

    // -- the registry dump: the permanent five-second answer to Q-1 --------------------

    #[test]
    fn probe_registry_verdict_is_presence_only_and_names_the_target_either_way() {
        let niri = vec![
            ("wl_compositor".to_string(), 6),
            ("wl_output".to_string(), 4),
            ("zwlr_gamma_control_manager_v1".to_string(), 1),
        ];
        let absent = RegistryVerdict::of(&niri);
        assert_eq!(absent, RegistryVerdict::Absent { listed: 3 });
        let line = absent.line();
        assert!(
            line.contains(CTM_MANAGER_INTERFACE),
            "the verdict must name the target: {line}"
        );
        assert!(line.contains("ABSENT"), "{line}");
        assert_eq!(absent.exit_code(), ExitCode::from(2));

        let present = RegistryVerdict::of(&[
            ("wl_output".to_string(), 4),
            (CTM_MANAGER_INTERFACE.to_string(), 2),
        ]);
        assert_eq!(present, RegistryVerdict::Present);
        assert!(present.line().contains("IS PRESENT"), "{}", present.line());
        assert_eq!(present.exit_code(), ExitCode::SUCCESS);

        // Presence, not a substring of the protocol name: the wrong search term is a silent
        // "absent", which is the exact bug this constant exists to make impossible.
        assert!(present.line().contains("hyprland_ctm_control_manager_v1"));
        assert_eq!(
            RegistryVerdict::of(&[("hyprland-ctm-control-v1".to_string(), 1)]),
            RegistryVerdict::Absent { listed: 1 }
        );
    }

    #[test]
    fn probe_registry_dump_lists_every_global_and_ends_with_the_verdict() {
        let globals = vec![
            ("wl_compositor".to_string(), 6),
            ("wl_output".to_string(), 4),
            (CTM_MANAGER_INTERFACE.to_string(), 2),
        ];
        let text = format_registry_dump(&globals);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "three globals plus the verdict: {text:?}");
        for (interface, version) in &globals {
            assert!(
                lines.contains(&format!("  {interface} v{version}").as_str()),
                "missing {interface}: {text:?}"
            );
        }
        assert!(
            lines[3].starts_with("verdict: "),
            "the verdict must come LAST: {text:?}"
        );
    }

    /// The single capability this protocol can express is a general 3×3.
    #[test]
    fn probe_a_connected_backend_reports_matrix_capability() {
        let run = run_ok(settings_with(Some(1), Some(2)));
        assert_eq!(run.report.capability, TintCapability::Matrix);
        assert_ne!(
            run.report.capability,
            TintCapability::Temperature,
            "CORE-1: no policy moves into the adapter"
        );
    }
}

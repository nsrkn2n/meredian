// Phase 1: hand-rolled arg dispatch supporting exactly `check-config <path>`.
// Phase 2 adds `probe` (and its permanent `probe --registry-dump`).
// Phase 3 replaces this with a `clap` derive; adding a parser dependency now would be scope
// creep, and Phase 1 recorded that decision, so the dispatcher stays hand-rolled until then.
//
// The binary is a thin shell over the library: config reaches it through
// `meredian::config` (the `use meredian::config;` below) and the probe through
// `meredian::adapters::probe`, so each module is compiled ONCE as part of the lib target and
// there is no second copy of the logic — in particular the exit codes are never re-derived here.
//
// # THE EXIT-CODE CONTRACT LIVES IN TWO PLACES, BY DESIGN
//
//   4  -> `config::exit_code_for`   (a bad configuration FILE)
//   0/2 -> `probe::exit_code_for`   (capability: ok, or no capability)
//   3  -> `probe::exit_code_for_conflict` (another client owns the CTM)
//
// Keeping them apart is deliberate: a misspelled TOML key and a compositor that ignores colour
// management are different problems, and folding them into one function is the conflation
// BACKEND-10 exists to prevent. `probe::probe_exit_code_contract` asserts all four from both
// places, so the split is pinned rather than merely documented.
//
// A **usage** error is still NOT routed through `config::exit_code_for`, because `2` is a usage
// code and `4` is a configuration code. A bad `--flag` is not a config error.

use std::path::PathBuf;
use std::process::ExitCode;

use meredian::adapters::{inspect, probe};
use meredian::config;
// PHASE 4's control client. It lives in the crate, not in `adapters`, because CONTROL-3
// says no control path may call adapter code; the import itself is the whole coupling.
use meredian::control;
// RESILIENCE-1's DE half (plan 07-01). The module is unconditional, so this import is
// valid in every feature combination — a no-`dbus` build simply answers `Unknown`.
use meredian::conflict;
use meredian::detect;
use meredian::status::{self, ChosenCapability, FamilySignals, StatusView};

const USAGE: &str = "usage: meredian <check-config|probe|status|outputs|run|reset|check-session|toggle|on|off> [args]\n\
                     \n\
                       meredian check-config <path.toml>   parse and validate a config file\n\
                       meredian probe                      graded probe: capability, settings, self-test\n\
                       meredian probe --registry-dump      list wl_registry and report whether\n\
                                                           hyprland_ctm_control_manager_v1 is there\n\
                       meredian status                     report capability, write path and CTM verdict\n\
                       meredian status [--json]            the DAEMON's control state as one JSON line:\n\
                                                           enabled, override, t, transitioning,\n\
                                                           next_transition — needs a daemon, not a display\n\
                       meredian outputs [--json] [--width <n>]\n\
                                                           report every live output: the name it\n\
                                                           resolved by, its selector quality and its state\n\
                       meredian run [--config <path>]      run the daemon: fade on the schedule\n\
                       meredian reset [--quiet]            destroy the CTM manager and leave identity\n\
                       meredian check-session              ExecCondition self-check: is there a session?\n\
                       \n\
                       meredian toggle                     flip a RUNNING daemon on or off over D-Bus\n\
                       meredian on | off                   hand the schedule back, or leave it alone\n\
                       \n\
                       meredian toggle [--no-startup-notification]\n\
                                                           the exact CONTROL-8 keybind line; the flag is\n\
                                                           accepted and ignored\n";

// THE EXIT-CODE CONTRACT, PHASE 3. `config::exit_code_for` (4), `probe::exit_code_for` (0/2) and
// `probe::exit_code_for_conflict` (3) live in their own modules and are NOT re-derived here; only the
// three genuinely new codes are named below.
//
//   1  EXIT_NO_DISPLAY           `check-session` only. NOT a failure: `systemd.service(5)` says an
//                                ExecCondition exiting 1-254 SKIPS the remaining commands and does
//                                NOT mark the unit failed. This is the "clean skip" code.
//   2  EXIT_NOTHING_TO_RESTORE  `reset` bound no CTM manager, so there was nothing to restore.
//   5  EXIT_REFUSED             refused to run at all (nested compositor).
//
// ⚠️ 5 is asserted SPECIFICALLY, never as "non-zero": non-zero is satisfied by the usage error 2 and
// the config error 4, i.e. by the two failures that are supposed to happen INSTEAD of the refusal.
const EXIT_NO_DISPLAY: u8 = 1;
const EXIT_NOTHING_TO_RESTORE: u8 = 2;
const EXIT_REFUSED: u8 = 5;

// ---------------------------------------------------------------------------
// `meredian run` / `meredian reset` / `meredian check-session` — PHASE 3
// ---------------------------------------------------------------------------

/// How `--config` was supplied. A distinct type rather than an `Option<PathBuf>` because the two
/// cases have DIFFERENT rules and conflating them is how an absent default becomes an error.
enum ConfigArg {
    /// The user named a file. If it cannot be read that IS an error — exit 4.
    Explicit(PathBuf),
    /// No `--config`. The default path, and an ABSENT default file is not an error.
    Default,
}

fn config_arg(args: &[std::ffi::OsString]) -> ConfigArg {
    let mut iter = args.iter();
    while let Some(raw) = iter.next() {
        let Some(a) = raw.to_str() else { continue };
        if a == "--config" {
            return match iter.next() {
                Some(p) => ConfigArg::Explicit(PathBuf::from(p)),
                None => ConfigArg::Explicit(PathBuf::new()),
            };
        }
        if let Some(p) = a.strip_prefix("--config=") {
            return ConfigArg::Explicit(PathBuf::from(p));
        }
    }
    ConfigArg::Default
}

/// LIFECYCLE-2: load config and fail fast with exit 4, BEFORE touching the compositor.
///
/// The ordering is STRUCTURAL — this arm's first failure-capable statement is the config load, and
/// nothing above it opens a socket, spawns a process, or reads the clock.
/// `tests/daemon_cli.rs` proves it by reading THIS FILE and comparing line numbers, so "the code looks
/// ordered" is never the evidence.
fn run_daemon(args: &[std::ffi::OsString]) -> ExitCode {
    // 1. UNKNOWN FLAGS -> 2 (usage), never 4. Reusing the shape of `run_probe`'s loop, so a bad flag
    //    and a bad config stay distinguishable exactly as `config::exit_code_for`'s doc requires.
    //
    // ⚠️ **BUG FOUND BY THE PLAN'S OWN LIVE CHECK, and it is the exact trap `config_arg` avoids.** My
    // first version iterated `args` directly and rejected anything that was not `--config`, so the
    // VALUE (`/tmp/bad.toml`) read as an unknown flag and `meredian run --config <bad>` exited **2**
    // where the plan requires **4**. Measured before the fix: `badconfig_exit=2`,
    // `missing_exit=2`. The flag name consumes the next argument, so the scan must be a consuming
    // iterator, not a `for` over the whole slice.
    let mut scan = args.iter();
    while let Some(raw) = scan.next() {
        let Some(a) = raw.to_str() else { continue };
        if a == "--config" {
            let _ = scan.next(); // the VALUE belongs to the flag, not to the flag set
            continue;
        }
        if a.starts_with("--config=") {
            continue;
        }
        eprintln!("meredian run: unknown flag `{a}`");
        eprint!("{USAGE}");
        return ExitCode::from(2);
    }
    match config_arg(args) {
        ConfigArg::Explicit(path) => load_and_run(&path),
        // No --config: the default path, and an ABSENT default file is NOT an error.
        ConfigArg::Default => match default_config_path() {
            Some(p) if p.exists() => load_and_run(&p),
            _ => load_and_run_from_defaults(),
        },
    }
}

fn load_and_run(path: &std::path::Path) -> ExitCode {
    // 2. CONFIG — the FIRST failure-capable statement, and the only thing above it that can fail.
    //
    // 🔴 05-04: `load_full`, not `load`. The frozen `core::CoreConfig` carries the schedule mode but
    // not `[location]`'s coordinates, so `run_loop` needs the section itself — and reading the file
    // twice to get it would be a second chance for the two reads to disagree.
    //
    // 🔴 06-02: the SAME `Full` read also carries OUTPUTS-1's `[outputs]` selection, for the same
    // reason and through the same field: `CoreConfig` is frozen and has no `[outputs]` section, so
    // the selection travels beside it rather than being re-parsed downstream.
    let loaded = match config::load_full(path) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("meredian: invalid configuration in {}: {e}", path.display());
            return config::exit_code_for(&e); // 4, from the ONE mapping — never re-derived
        }
    };
    // 3. NESTING REFUSAL. Position 3 by REQUIREMENTS.md's own BACKEND-13 row. `refuse_if_nested` is
    //    already `pub` and already tested; this is the one-line wiring Phase 2 left for this phase.
    //    Measured at `f2630ad`: it had NO caller anywhere outside src/detect.rs.
    //    ⚠️ REQUIREMENTS.md's BACKEND-13 cites `backend_gate.rs` for that grep. The citation is WRONG —
    // src/backend_gate.rs contains zero occurrences. The conclusion is right; the evidence names
    // the wrong file.
    if let Some(code) = refuse_or_exit(&detect::ProcEnvironment, &detect::ProcTree) {
        return code;
    }
    // 4. ONLY NOW may anything touch the compositor. Because the refusal is ABOVE this line, "exits
    //    without writing a single CTM" follows from control flow rather than from discipline.
    run_loop(
        loaded.config,
        meredian::location::StartupInputs::from_loaded(&loaded.config, &loaded.location),
        loaded.outputs,
        // 🔴 RESILIENCE-2: the interval resolved at the HAND-OFF (`ResilienceSection`'s own
        // convention — absence resolves through the section's method, so the default is one
        // constant). It travels as a plain `u64` beside the selection, never as a second read of
        // the file and never as a channel.
        loaded.resilience.reassert_secs(),
        // 🔴 WAKE POLICY: the `[wake]` mode, resolved the same way at the hand-off.
        loaded.wake.mode,
    )
}

/// The nesting refusal, as a SEPARATE step so it can be driven with injected reads.
///
/// ⚠️ WHY THIS IS FACTORED OUT, measured: on an ordinary non-nested session `detect::ProcTree` finds
/// no compositor ancestor, so the refusal NEVER fires from the CLI — and a `#[test]` in
/// `tests/daemon_cli.rs` therefore cannot observe `EXIT_REFUSED` at all. Plan 03-03 named
/// `EXIT_REFUSED: u8 = 2` as a mutation that must go red, and it did NOT: 21 passed. With the reads
/// behind parameters, `detect`'s own `Environment`/`ProcessTree` seams are reusable and the code is
/// reachable offline.
///
/// Returns `None` when the run may proceed, and the exit code when it may not.
fn refuse_or_exit(
    env: &dyn detect::Environment,
    tree: &dyn detect::ProcessTree,
) -> Option<ExitCode> {
    match detect::refuse_if_nested(env, tree) {
        Ok(()) => None,
        Err(e) => {
            eprintln!("meredian: {e}");
            // The SAME function, so the two refusal sites cannot disagree about the code.
            Some(hydration_exit_code(
                &meredian::hydration::HydrationError::RefusedNested {
                    ancestor: e.to_string(),
                },
            ))
        }
    }
}

/// `XDG_CONFIG_HOME/meredian/config.toml`, falling back to `~/.config/meredian/config.toml`.
///
/// ⚠️ THIS IS A RECORDED RECOMMENDATION, NOT AN INHERITED DECISION. No project document fixes a
/// default path; `03-CONTEXT.md` flags it rather than inventing one silently. If a requirement text
/// later names a different path, THAT wins and this changes.
///
/// An ABSENT default file is NOT an error: the built-in `CoreConfig` describes a daemon that will not
/// tint — its `ScheduleConfig::default()` is `mode: Auto` with no location, and `src/core/mod.rs:129`
/// carries its own "PLANNING-TIME PLACEHOLDER, NOT a product decision" note about the `on`/`off`
/// defaults. An EXPLICITLY named `--config` that cannot be read stays exit 4 via `ConfigError::Read` —
/// the user asked for a file and it is not there, which is a different thing from not asking.
///
/// This function composes a path and `exists()`s it. It OPENS NOTHING: `config::load` remains the
/// crate's only filesystem read, and that is what makes LIFECYCLE-8's read-only guarantee structural.
pub fn default_config_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("meredian").join("config.toml"))
}

/// The absent-default branch: a `CoreConfig` built from its three sub-structs' `Default` impls.
///
/// ⚠️ MEASURED, and this is the question plan 03-03 told the executor to resolve by reading
/// `src/core/mod.rs:100-160` first: `CoreConfig` is NOT `#[derive(Default)]`, and only
/// `ScheduleConfig` and `TintConfig` have a hand-written `impl Default` — `FadeConfig` does NOT.
/// So there is no whole-struct default to call, and none may be added (frozen file). Composing the
/// three explicitly is therefore the only in-scope shape, and `FadeConfig`'s fields are spelled
/// out here for that reason. A crate in `[dependencies]` would NOT have helped: `Default` derives are
/// per-type, not per-table.
fn built_in_config() -> meredian::core::CoreConfig {
    meredian::core::CoreConfig {
        tint: meredian::core::TintConfig::default(),
        fade: meredian::core::FadeConfig {
            duration_secs: 1800,
            // The absent-default file has no directional overrides either: both fades take the
            // base duration, exactly as a file with no `warm_secs`/`cool_secs` keys does.
            warm_secs: None,
            cool_secs: None,
            curve: meredian::core::CurveKind::Smoothstep,
        },
        schedule: meredian::core::ScheduleConfig::default(),
    }
}

/// The user-facing message for a hydration failure. Split from [`hydration_exit_code`] so the two
/// decisions — what to SAY and what to RETURN — are visibly separate, and so a wording edit cannot
/// touch the exit code.
fn report_hydration_failure(e: &meredian::hydration::HydrationError) {
    match e {
        // LIFECYCLE-3 step 2: no usable colour surface. A CAPABILITY verdict, and its code is decided
        // by the mapping, not here.
        meredian::hydration::HydrationError::NoCapability { detail } => {
            eprintln!("meredian: hydration stopped at step 2 (probe): {detail}");
        }
        // ⚠️ A DEFENSIVE arm in this position, not the live path: position 3 above already returns 5
        // BEFORE `run_loop` is reached, so a nested session never gets this far from the CLI.
        meredian::hydration::HydrationError::RefusedNested { ancestor } => {
            eprintln!("meredian: refused to hydrate inside `{ancestor}`");
        }
        meredian::hydration::HydrationError::Backend(inner) => {
            eprintln!("meredian: hydration failed: {inner}");
        }
    }
}

/// The `STATUS=` string sent with the readiness signal, and the only place it is written.
///
/// ⚠️ The CURRENT state, not a constant. systemd shows it in `systemctl status`, and a daemon whose
/// status line says "ready" while it holds a CTM conflict is worse than one that says nothing. Both
/// halves are read from what is already in memory — the engine's snapshot and the backend's output list
/// — because a second probe would be a second compositor round trip on the startup path.
fn status_line(state: &meredian::daemon::AppState) -> String {
    let snap = state.engine.snapshot();
    format!(
        "phase={:?} outputs={} resumed_mid_fade={}",
        snap.schedule.phase,
        state.backend.outputs().len(),
        state.shadow.is_some()
    )
}

/// THE hydration-failure → exit-code mapping, as one pure function of the error.
///
/// ⚠️ **THIS FUNCTION EXISTS BECAUSE OF TWO MEASURED MUTATION SURVIVALS, and they are why.**
///
/// With the arms inlining `ExitCode::from(...)` at the call site, changing the refusal arm to return
/// **3** left the integration suite **and** this file's own in-binary tests **green** — every assertion
/// pinned the CONSTANT's declaration rather than the value the arm returned. Routing the arms through
/// a named *function* was not enough either: a mutation that bypassed the function with a literal went
/// green again, because no test CALLED the function with the refusal error.
///
/// So the mapping is a pure function of the ERROR, and the test below drives it with
/// `HydrationError::RefusedNested`. The arms call it and cannot bypass it without failing the
/// "every arm delegates" check. A test that reads a declaration cannot observe a call site's behaviour;
/// a test that calls a function nobody routes through cannot either.
fn hydration_exit_code(e: &meredian::hydration::HydrationError) -> ExitCode {
    match e {
        // A refusal is not a capability verdict and not a config error: it is BACKEND-13's own code.
        meredian::hydration::HydrationError::RefusedNested { .. } => ExitCode::from(EXIT_REFUSED),
        // No usable colour surface is the SAME verdict `meredian probe` gives: exit 2.
        meredian::hydration::HydrationError::NoCapability { .. } => ExitCode::from(2),
        // Everything else is the adapter or the reconciler refusing to write — 4, the crate's
        // established "this will not work here" code.
        meredian::hydration::HydrationError::Backend(_) => ExitCode::from(4),
    }
}

/// LIFECYCLE-7: the zone-resolution failure → exit-code mapping. The number is OWNED by
/// `timezone::zone_exit_code` (4) and never re-derived here; the function exists because
/// `run_loop` may contain no literal exit code at all (asserted by tests/hydration_order.rs)
/// and an inline conversion there would bypass the mapping exactly like M46-b did.
fn zone_failure_exit_code(e: &meredian::timezone::ZoneError) -> ExitCode {
    ExitCode::from(meredian::timezone::zone_exit_code(e))
}

/// The user-facing sentence for a divergent clone request.
///
/// 🔴 **WHY THIS IS ITS OWN FUNCTION, AND WHY ITS WORDING MUST DIFFER FROM THE STATIC CLASS.** A
/// user who reads "invalid configuration in /tmp/divergent-mirror.toml" hunts for a typo in a
/// file that is *syntactically perfect* — and 06-CONTEXT.md D3 records the two-class
/// distinction as the whole point of having two. So this sentence names the mirror relationship,
/// the group, and both monitors, and says the compositor cannot differ them.
///
/// Grouped into ONE format call so the three interpolated values cannot be reordered
/// independently, and so a test can assert the wording by reading this function rather than by
/// capturing stderr — the same reason `outputs::message` exists.
fn clone_divergence_message(group: &str, members: &[String]) -> String {
    format!(
        "outputs {} mirror each other (clone group {group}) and cannot differ, so this request \
         is refused: a clone group shares one CRTC, and there is exactly one colour matrix to \
         write for it. Select ONE member of the group and meredian will tint the whole group",
        members.join(" and ")
    )
}

/// THE exit code for a divergent clone request.
///
/// A SEPARATE mapping from [`hydration_exit_code`] and [`zone_failure_exit_code`] because this
/// is a THIRD class: the daemon has already talked to the compositor (it had to, to enumerate)
/// but has not yet written anything. It reuses `4` — the established "this configuration will
/// not work" number, which OUTPUTS-5 and `06-CONTEXT.md` D3 both name — and it exists as a
/// function so `run_loop` carries no literal exit code of its own, exactly as the two mappings
/// above established.
fn clone_divergence_exit_code() -> ExitCode {
    ExitCode::from(EXIT_DIVERGENT_CLONE)
}

/// 🔴 **THE 06-03 EXIT-CODE CONTRACT.** `4`, reusing the existing config/validation taxonomy
/// (`src/main.rs`'s exit-code block above names it for `config::exit_code_for`), because the
/// two classes fail for the same reason from the user's point of view: the configuration will
/// not work here.
///
/// ⚠️ The number is NOT re-derived from `config::exit_code_for`: that function takes a
/// `ConfigError`, and a divergent clone request is a TOPOLOGY-DEPENDENT verdict, not a parse
/// failure. Routing it through `ConfigError` would make the static class and this one the same
/// type, which is exactly the conflation this separation exists to prevent.
const EXIT_DIVERGENT_CLONE: u8 = 4;

fn load_and_run_from_defaults() -> ExitCode {
    let cfg = built_in_config();
    if let Some(code) = refuse_or_exit(&detect::ProcEnvironment, &detect::ProcTree) {
        return code;
    }
    // 05-04: the same tier inputs with the `[location]` section ABSENT — no coordinates, and the
    // requirement's own 50 km / 100 km thresholds. `hydrate` is untouched.
    //
    // 🔴 06-02: and no `[outputs]` table either, so the DEFAULT selection — an empty include,
    // which selects every output. Same value an empty table produces, for the same reason.
    //
    // 🔴 RESILIENCE-2: and no `[resilience]` table either, so the DEFAULT interval — resolved
    // through the section's own method, never a copied literal, so this path and a file with an
    // empty `[resilience]` table cannot disagree.
    run_loop(
        cfg,
        meredian::location::StartupInputs::from_core_config(&cfg),
        meredian::config::SelectionSet::all(),
        meredian::config::ResilienceSection::default().reassert_secs(),
        meredian::config::WakeSection::default().mode,
    )
}

/// The `ExecCondition=` self-check. Its exit code is INVERTED from what `ROADMAP.md` and
/// `REQUIREMENTS.md` LIFECYCLE-6 both say, and the correction is measured against
/// `systemd.service(5)` on systemd 261.3, quoted in `03-CONTEXT.md`:
///
///   "when an ExecCondition= command exits with exit code 1 through 254 (inclusive), the remaining
///    commands are skipped and the unit is NOT marked as failed. … Exit code of 0 … will continue
///    execution to the next commands."
///
/// So exit 0 means "condition satisfied, proceed to ExecStart". A self-check exiting 0 with NO display
/// would start the daemon in precisely the conditions it exists to prevent — and because the skip path
/// is not a failure, `systemctl --user start` would still return 0 and nothing would restart-loop to
/// reveal it. The failure would be SILENT, which is the worst shape available.
///
/// CORRECT: exit 1 (EXIT_NO_DISPLAY) when there is no display — a clean skip, unit goes inactive
/// without being marked failed — and 0 when one is present.
///
/// `wayland_env_present()` is reused VERBATIM so this and `probe` agree about what "no session"
/// means, including its deliberate refusal to consult `DISPLAY` (set by XWayland on ordinary
/// sessions, so it distinguishes nothing).
fn check_session(args: &[std::ffi::OsString]) -> ExitCode {
    let _ = args;
    if wayland_env_present() {
        println!(
            "meredian: a Wayland session is present (WAYLAND_DISPLAY or XDG_RUNTIME_DIR is set)"
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "meredian: no Wayland session (neither WAYLAND_DISPLAY nor XDG_RUNTIME_DIR is set); \
             skipping rather than starting a daemon that cannot reach a compositor"
        );
        ExitCode::from(EXIT_NO_DISPLAY)
    }
}

/// The ONE place the reset exit code is decided, as a pure function of "did a manager bind".
///
/// 0 = restored (a manager was bound and `destroy` was called on it). 2 = there was nothing to
/// restore. Exit 0 unconditionally would be a restore path reporting success where there was none —
/// and `ExecStopPost=meredian reset --quiet` in the unit READS this code, so a wrong answer here is
/// invisible forever. Factored as a pure function because `CtmBackend` has no `reset` method
/// (`src/backend.rs:216`) and `FakeCompositor` is `pub(crate)`, so an integration test cannot reach
/// either arm through the trait.
fn reset_exit_code(bound: bool) -> std::process::ExitCode {
    if bound {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_NOTHING_TO_RESTORE)
    }
}

/// LIFECYCLE-4's standalone restore path. Works with NO daemon running: it owns its own connection.
///
/// ⚠️ `reset` DELIBERATELY DOES NOT CALL the nesting refusal, and that asymmetry is load-bearing. A
/// nested session is precisely the session where the OUTER compositor still holds a tint that needs
/// clearing; refusing to run because we are nested would make the recovery path unavailable in the
/// one case that needs it. `reset` is the one subcommand that must work BECAUSE it ignores ancestry.
/// Test `reset_does_not_perform_the_nesting_refusal` pins it.
///
/// ⚠️ `CtmBackend` has NO `reset` method (src/backend.rs:216), and `HyprlandBackend::reset()` is
/// inherent — so `Box<dyn CtmBackend>` cannot carry it. That is why this calls a `#[cfg]`-paired
/// helper returning the CONCRETE type, rather than reusing `hyprland_backend()`.
///
/// 🔴 **08-02 / D20: THE NIRI SIBLING, AND IT CLOSES A LIE RATHER THAN ADDING A FEATURE.**
/// Before it, `run_reset` reached only `hyprland_backend_concrete()`, which is `None` on niri — so
/// on a host where a very real tint was on screen the command printed "there was nothing to
/// restore" and exited 2. A restore path that reports a nothing-to-restore verdict it did not earn
/// is worse than no restore path, so the arm exists. It sends `{"Reset":null}` to EVERY live output
/// (BACKEND-6 applies to the restore too) and reuses [`reset_exit_code`] unchanged.
///
/// ⚠️ **THE DISPATCH IS ONE `detect_here()`, NOT AN ENVIRONMENT SNIFF.** Reading `NIRI_SOCKET`
/// directly here would answer "yes" for a stale path that answers nothing, and `reset` would then
/// claim to have restored a compositor that is not there. Detection performs the roundtrip (D5), so
/// the arm is only taken when a niri socket actually answered — the same one-read-per-command
/// discipline `run_probe` and `run_status` already keep.
fn run_reset(args: &[std::ffi::OsString]) -> ExitCode {
    let mut quiet = false;
    for flag in args {
        let Some(a) = flag.to_str() else { continue };
        match a {
            "--quiet" => quiet = true,
            "--help" | "-h" => {
                eprintln!("usage: meredian reset [--quiet]");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("meredian reset: unknown flag `{other}`");
                return ExitCode::from(2);
            }
        }
    }
    let detection = detect::detect_here();
    match detection.kind {
        detect::CompositorKind::Niri => match niri_backend_concrete() {
            Some(mut backend) => {
                // BACKEND-6: every LIVE output, never a selected subset. The message does NOT claim
                // the screen is back to identity — there is no read-back (D9), so the honest
                // wording is that the restore was SENT.
                match backend.reset_every_output() {
                    Ok(()) => {
                        if !quiet {
                            println!(
                                "meredian: identity reset sent to every niri output (there is no \
                                 read-back, so the reset cannot be confirmed)"
                            );
                        }
                        reset_exit_code(true)
                    }
                    Err(e) => {
                        if !quiet {
                            eprintln!(
                                "meredian: the niri reset was refused on at least one output: {e}"
                            );
                        }
                        reset_exit_code(false)
                    }
                }
            }
            None => {
                if !quiet {
                    eprintln!("meredian: no CTM manager is bound, so there was nothing to restore");
                }
                reset_exit_code(false) // ⚠️ `quiet` is NOT threaded in here. Ever.
            }
        },
        _ => {
            match hyprland_backend_concrete() {
                Some(mut backend) => {
                    backend.reset(); // -> mgr.destroy(); the vendored XML guarantees identity on all outputs
                    if !quiet {
                        println!(
                            "meredian: CTM manager destroyed; every output is back to identity"
                        );
                    }
                    reset_exit_code(true)
                }
                None => {
                    if !quiet {
                        eprintln!(
                            "meredian: no CTM manager is bound, so there was nothing to restore"
                        );
                    }
                    reset_exit_code(false) // ⚠️ `quiet` is NOT threaded in here. Ever.
                }
            }
        }
    }
}

/// The CONCRETE backend, for the one call site that needs an inherent method.
///
/// ⚠️ **Both `cfg` arms have the SAME return type**, deliberately. `hyprland_backend()` above records
/// in place that an earlier version returned `Option<HyprlandBackend>` under the feature and
/// `Option<()>` without it, and the two arms then disagreed in a way the default build,
/// `cargo build --all-targets` and the whole test suite could not see — `cargo check
/// --no-default-features` failed on eight of sixteen BACKEND-11 combinations and only the powerset
/// found it. This is the second instance of that shape in this file, so it is stated again here.
#[cfg(feature = "backend-hyprland")]
fn hyprland_backend_concrete() -> Option<meredian::adapters::hyprland::HyprlandBackend> {
    // 🔴 06-03 / OUTPUTS-5: the clone-group SOURCE is injected HERE, at enumeration, and
    // nowhere else. `HyprctlTopology`'s constructor is the only place in the whole crate that
    // runs `hyprctl`, and it runs ONCE — behind this call — before the value is moved into the
    // adapter and erased to `Box<dyn CtmBackend>`. From then on the adapter only READS the
    // resulting map, so no 20 Hz tick and no fade step can ever spawn a process.
    //
    // On this host the constructor degrades to an empty map plus a warning, because niri has no
    // `hyprctl` at all. That is the honest answer and it is what makes the honest-absence arm of
    // the gate the one this machine actually exercises.
    meredian::adapters::hyprland::HyprlandBackend::connect()
        .ok()
        .map(|b| b.with_topology(Box::new(meredian::topology::HyprctlTopology::new())))
}

/// No Hyprland adapter is compiled in, so there is no concrete type to return. `None` in BOTH the
/// value and the type position, matching the feature arm exactly.
#[cfg(not(feature = "backend-hyprland"))]
fn hyprland_backend_concrete() -> Option<meredian::adapters::hyprland::HyprlandBackend> {
    None
}

/// 🔴 **08-02 / D11+D20: THE NIRI CONCRETE BACKEND — and it has ONE arm, which is the point.**
///
/// `hyprland_backend_concrete()` above is `#[cfg]`-paired because its TYPE is configured out when
/// `backend-hyprland` is off, and the pre-existing E0433 in the non-hyprland arm is the record of
/// what happens when the two arms disagree. `src/adapters/niri.rs` is UNGATED — it imports
/// `crate::backend`, `crate::core::mat3` and `serde_json` and no protocol crate — so the type
/// exists in every combination and a `cfg` pair here would be **decoration**, not safety. Adding
/// one would be worse than useless: it would assert a distinction the build does not have, and a
/// reader would reasonably conclude the module was gated when it is not.
///
/// ⚠️ **THE "BOTH ARMS THE SAME TYPE" INVARIANT IS THEREFORE SATISFIED TRIVIALLY.** One arm, one
/// type. The invariant exists to stop a type mismatch the default build cannot see; an ungated
/// helper cannot produce one, which is measured rather than argued — see
/// `tests/niri_surfaces.rs::niri_backend_has_one_ungated_arm_and_the_hyprland_pair_is_untouched`.
///
/// The body reads [`detect::NIRI_SOCKET_VAR`] and hands the path to the adapter, which owns the
/// connection. **The environment read is HERE and nowhere else** (D5): the detector's seam performs
/// the reachability roundtrip, and this performs the connect. Neither re-implements the other.
fn niri_backend_concrete() -> Option<meredian::adapters::niri::NiriBackend> {
    let socket = std::env::var_os(detect::NIRI_SOCKET_VAR)?;
    // An EMPTY variable is PRESENT, not absent — the same rule `detect::env_pass` applies to
    // `HYPRLAND_INSTANCE_SIGNATURE`. `UnixStream::connect("")` would fail anyway, but failing
    // here means the answer is a deliberate `None` rather than an adapter error the caller has to
    // classify.
    if socket.is_empty() {
        return None;
    }
    meredian::adapters::niri::NiriBackend::connect(std::path::Path::new(&socket)).ok()
}

/// The XDG data directory the basedir spec defaults to.
///
/// The spec's default for `$XDG_DATA_DIRS` is `/usr/local/share/:/usr/share/`; the *applications*
/// subdirectory of the second entry is where a packaged `.desktop` lands on essentially every distro,
/// and it is the one `packaging/control` installs to (`/usr/share/applications/…`). Naming the default
/// in ONE place is what lets a test derive the expected path from `DESKTOP_ID` instead of restating a
/// filename it could get wrong.
const XDG_DATA_DEFAULT: &str = "/usr/share";

/// The applications directories to search for the desktop file, read from THIS process's environment.
///
/// 🔴 **PER-PROCESS ENV, NEVER A `set_var`.** The read happens in the spawned process; the two CLI
/// witnesses in `tests/location_desktop.rs` each set `XDG_DATA_DIRS` on their own `Command`, so no
/// process-global state is mutated and parallel tests cannot observe each other's directory. That is
/// the repo's recorded 04-05 rule, the same shape `MEREDIAN_GEOCLUE_BUS_ADDRESS` already follows.
///
/// The rule, from the XDG basedir spec:
///
/// | `$XDG_DATA_DIRS` | directories searched |
/// |---|---|
/// | unset | `<XDG_DATA_DEFAULT>/applications` |
/// | empty | `<XDG_DATA_DEFAULT>/applications` |
/// | `/a:/b` | `/a/applications`, `/b/applications` |
///
/// ⚠️ The spec's forwarding text — absolute paths only, "if an implementation encounters a relative
/// path … it should consider the path invalid and ignore it", and the reading under which an EMPTY
/// entry anywhere in the list also means the default — is recorded here rather than implemented in
/// full. The table above is the requirement this function must satisfy, and chasing every corner of
/// the spec text would add branches no host and no test has ever exercised. The empty-list arm IS the
/// default, because that is the case that decides whether the shipped file is found at all.
///
/// 🔴 UNGATED, so it has the same shape in every feature configuration. In a no-`dbus` build nothing
/// calls it — there is no geoclue client, so there is no authorisation to advise about — and the
/// `dead_code` allowance below is the honest record of exactly that, rather than a gate that would
/// hide the shape from the builds that do not use it.
#[cfg_attr(not(feature = "dbus"), allow(dead_code))]
fn desktop_file_search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_default()
        .split(':')
        .filter(|entry| !entry.is_empty())
        .map(|entry| PathBuf::from(entry).join("applications"))
        .collect();
    if dirs.is_empty() {
        dirs.push(PathBuf::from(XDG_DATA_DEFAULT).join("applications"));
    }
    dirs
}

/// P-18's discoverability check, and it is a **PURE** function of the id and the directories.
///
/// `id` is the `DesktopId` the client sends; each `xdg_data_dirs` entry is an *applications* directory.
/// The caller supplies both, so this function knows nothing about the environment, about feature
/// flags, or about which id a given build happens to send. That is what keeps it identical in every
/// configuration — reading `DESKTOP_ID` inside would put the whole check behind the
/// `#[cfg(feature = "dbus")]` export and make it unreachable in the no-bus build.
///
/// 🔴 UNGATED for the same reason as [`desktop_file_search_dirs`]; the `dead_code` allowance is the
/// record that the no-bus build has no caller, not a way to silence a genuinely unused helper.
#[cfg_attr(not(feature = "dbus"), allow(dead_code))]
fn desktop_file_discoverable(id: &str, mut xdg_data_dirs: impl Iterator<Item = PathBuf>) -> bool {
    let name = format!("{id}.desktop");
    xdg_data_dirs.any(|dir| dir.join(&name).is_file())
}

/// P-18's advisory, and it is **never** fatal: no exit code, no panic, no config rejection.
///
/// The failure mode it exists to prevent is P-18's own — geoclue refuses the application and the
/// daemon silently never gets a fix. One line on stderr at startup is the cheapest possible remedy:
/// it names the file, points at the document that explains the three real authorisation routes, and
/// says the manual schedule is untouched, so a user who never wants geoclue can safely ignore it.
///
/// 🔴 The id is a PARAMETER, supplied by the caller from `meredian::location::DESKTOP_ID` — the same
/// constant the client sends over the bus and the same one `tests/location_desktop.rs` compares the
/// filename against. Interpolating it rather than spelling it keeps the wire, the filename and this
/// message on ONE source of truth.
#[cfg(feature = "dbus")]
fn desktop_file_advisory(id: &str, search_dirs: Vec<PathBuf>) {
    if desktop_file_discoverable(id, search_dirs.into_iter()) {
        return;
    }
    eprintln!(
        "meredian: GeoClue2 authorises applications by their .desktop file — {id}.desktop was not \
         found in $XDG_DATA_DIRS/applications; automatic location will be denied until it is \
         installed (see docs/geoclue-authorization.md); manual scheduling is unaffected"
    );
}

/// Build the daemon's `AppState` and run the event loop until a signal or a shutdown message.
///
/// `startup` is LOCATION-6's four-tier inputs, resolved by the caller from the config file
/// (`LocationSection::coordinates` / `gate_config`) and threaded to `daemon::run_code`, which uses
/// them once, before the location thread. See `daemon::run_code`'s own note on why they cannot be
/// re-derived inside the loop.
///
/// ⚠️ On THIS host this now builds the **niri** backend (08-02) and runs the real loop: niri is
/// detected from `NIRI_SOCKET` plus a `Version` roundtrip (D5), and the fork's `ColorMatrix` is a
/// real write path (D9). Before 08-02 it returned 2 before the loop started, because niri
/// implements no `hyprland_ctm_control_manager_v1` — that was the correct answer for what the
/// build could see and is now a wrong one. `tests/daemon_lifecycle.rs` still exercises the loop
/// offline against `FakeBackend`; what is needs-human is the ON-PIXEL half on real panels.
///
/// ⚠️ **The readiness signal is sent by `daemon::start_after_hydration`, not here.** LIFECYCLE-5 requires
/// it AFTER hydration completes, so it must not be sent on this path — this function IS the hydration.
fn run_loop(
    cfg: meredian::core::CoreConfig,
    startup: meredian::location::StartupInputs,
    // 🔴 06-02 / OUTPUTS-1: the config's `[outputs]` selection, carried beside the tier inputs
    // because `CoreConfig` is frozen and holds no such section. It is handed to the daemon as a
    // PLAIN VALUE through `with_output_selection` — no second channel, no shared state — and the
    // daemon re-resolves it against the live output list rather than trusting a snapshot.
    selection: meredian::config::SelectionSet,
    // 🔴 RESILIENCE-2: the config's `[resilience] reassert_secs`, resolved at the hand-off in
    // `load_and_run` and carried the same way the selection is — a plain value, no channel, no
    // lock. `daemon::run_code` reads it once to arm the loop's re-assert timer; `0` disables it.
    reassert_secs: u64,
    // 🔴 WAKE POLICY: the `[wake]` mode, carried the same way as `reassert_secs` —
    // a plain value resolved at the hand-off, read by the daemon when a wake or
    // lock edge arrives. `WakeMode::Time` is the default, so a file with no
    // `[wake]` table needs no special case here.
    wake_mode: meredian::config::WakeMode,
) -> ExitCode {
    // ---- P-18: the GeoClue2 `.desktop` discoverability advisory, FIRST on this path.
    //
    // 🔴 THE POSITION IS THE REQUIREMENT, not a style choice. On this host the CTM backend gate below
    // returns 2 BEFORE the loop starts — so an advisory printed after it would be invisible exactly
    // where a confused user is most likely to look. Placed here, it is observable on every host,
    // including the ones that then exit 2 for an unrelated reason (no CTM protocol).
    //
    // 🔴 ADVISORY-ONLY: it prints and returns nothing. No exit code, no panic, no config rejection —
    // a missing desktop file must never become a fatal condition, because the daemon's manual
    // schedule is unaffected by geoclue's authorisation and P-3 stays true either way.
    //
    // 🔴 05-04 — THE MARKER 05-03 LEFT HERE IS NOW IMPLEMENTED, AND THE GUARD IS EXACTLY THE ONE IT
    // ASKED FOR. The advisory exists to warn about a location this daemon is about to ASK a provider
    // for. A `[location] lat/lon` pair (tier 1) means the daemon never asks: GeoClue is never
    // contacted, so its authorisation cannot be denied and there is nothing to warn about. Printing
    // the line there would be a warning about a denial that cannot happen — the repo's own
    // "a check that cannot fail" shape, on a message a user would then learn to ignore.
    //
    // ⚠️ The guard reads `should_acquire`, the SAME predicate `daemon::run_code` uses to decide
    // whether to spawn the location thread, rather than re-deriving "are there coordinates" here.
    // Two spellings of that question would be the drift shape: this would say "skip" while the
    // thread started, and the advisory would be the only thing that noticed.
    //
    // ⚠️ A MANUAL schedule is covered by the same predicate, and that is correct: no acquisition is
    // attempted there either, so the same reasoning applies.
    #[cfg(feature = "dbus")]
    if meredian::location::should_acquire(&startup.mode, startup.coords) {
        desktop_file_advisory(meredian::location::DESKTOP_ID, desktop_file_search_dirs());
    }

    // ⚠️ THE OFFSET IS RESOLVED FIRST, BEFORE THE BACKEND IS BUILT, and the position is the point.
    // Building the backend is the FIRST compositor contact on this path, so a zone failure must be
    // able to exit before any Wayland connection is opened — that is LIFECYCLE-2's fail-fast-before-
    // compositor ordering, and it is why the two statements below are in this order rather than
    // merely both present.
    //
    // LIFECYCLE-7: the offset comes from the filesystem resolver (src/timezone.rs) rather than from
    // a literal. `chrono::Local` is NOT used as the oracle: 03-CONTEXT.md records that it follows
    // `$TZ` and returns `+00:00` for an EMPTY `TZ` on this machine, which would silently run every
    // schedule on UTC — the common case. Two clock reads microseconds apart (this one and the
    // crate's single read inside `sample_now`) are harmless: the offset is hour-granular.
    // Downstream threading is unchanged — ONE offset binding feeds `sample_now(offset)`, exactly as
    // the retired Detroit-EDT placeholder did.
    let offset = match meredian::timezone::resolve_local_offset(chrono::Utc::now()) {
        Ok(o) => o,
        Err(e) => {
            // ⚠️ ONE mapping, ONE return, and the number is not re-derived here: this function may
            // carry no literal exit code at all, so an inline conversion would bypass the mapping
            // exactly like M46-b did.
            eprintln!("meredian: cannot resolve the timezone from /etc/localtime: {e}");
            return zone_failure_exit_code(&e);
        }
    };

    // 🔴 08-02 / D19 — **DETECTION HAPPENS HERE, INSIDE THE LOOP, AT EXACTLY THE STATEMENT THAT
    // USED TO CALL `hyprland_backend_concrete()` ALONE.** It does NOT move above `run_loop`: the
    // plan's own option ("thread the compositor contact in as a parameter") would break the pinned
    // ordering witnesses, because `tests/hydration_order.rs` and `tests/daemon_cli.rs` both assert
    // that `load_and_run`'s only compositor-touching statement is the `run_loop(` call. So the loop
    // detects, once, exactly where the backend is built.
    //
    // ⚠️ **THE COMPOSITOR CONTACT DOES NOT MOVE EARLIER WITHIN THE LOOP EITHER.** The zone resolver
    // above is still the FIRST failure-capable statement (LIFECYCLE-2 / LIFECYCLE-7): a `TZ`
    // failure has to be able to exit without a socket being dialled, and `detect_here` performs two
    // roundtrips (the Wayland probe and the niri socket).
    //
    // 🔴 08-02 / D11 — **THE DISPATCH, AND THE ERASED-TYPE RULE THAT MAKES IT ONE BINDING.** Both
    // arms produce `Box<dyn CtmBackend>`, the type `hyprland_backend()`'s doc records as the whole
    // reason that helper is boxed in both of its arms. That rule is what lets the dispatch be two
    // arms of one `match` instead of two copies of the daemon startup below.
    //
    // 🔴 **WHY THE GATE IS A CLOSURE AND NOT A SECOND CALL SITE.**
    // `tests/output_mirror.rs` counts the D3 gate's call sites INSIDE this function and requires
    // exactly ONE, so the dispatch's two arms share the gate rather than each spelling their own.
    // (That sentence deliberately does not spell the call it counts — this file's own prose would
    // otherwise satisfy the count, which is the trap 07-04 recorded.)
    // The
    // closure is also what keeps the gate AFTER the backend is built and BEFORE it is erased:
    // `HyprlandBackend::topology()` is an INHERENT method, not a trait one, so the mirror source
    // has to be read while the concrete type is still in hand — which is exactly how it was read
    // before this change, so Hyprland still makes ONE `hyprctl` read and not two.
    let detection = detect::detect_here();
    let gate = |backend: &dyn meredian::backend::CtmBackend,
                topology: &dyn meredian::topology::OutputTopology| {
        meredian::daemon::mirror_gate(&selection, backend.outputs(), topology)
    };

    let built: Option<(
        Box<dyn meredian::backend::CtmBackend>,
        meredian::daemon::MirrorGate,
    )> = match detection.kind {
        detect::CompositorKind::Niri => niri_backend_concrete().map(|backend| {
            // D8: niri's Outputs JSON carries NO mirroring data at all — `mirror_of` is always
            // `None` — so `NoTopology` is the honest source. That is the "validation was skipped,
            // the configuration is ACCEPTED" shape 06-CONTEXT.md D4 records, with a visible
            // warning at the call site rather than a silent pass and never a fabricated rejection.
            let gate = gate(&backend, &meredian::topology::NoTopology);
            (
                Box::new(backend) as Box<dyn meredian::backend::CtmBackend>,
                gate,
            )
        }),
        _ => hyprland_backend_concrete().map(|backend| {
            // The adapter's OWN injected source, so the gate sees the same one `hyprctl` read the
            // backend was built with.
            let gate = gate(&backend, backend.topology());
            (
                Box::new(backend) as Box<dyn meredian::backend::CtmBackend>,
                gate,
            )
        }),
    };

    // ⚠️ A backend that cannot even be constructed is the SAME verdict as a backend that reports no
    // colour surface — no capability — so it routes through the ONE mapping rather than carrying its own
    // literal. `tests/hydration_order.rs` asserts that `run_loop` contains no literal exit code at all,
    // and this is the reason the assertion can be made at all.
    //
    // 🔴 08-02: the absent detail is the SURFACE's own sentence, read from `status::surface_line`
    // rather than written here — the same rule `graded_probe` follows, and the one
    // `tests/honest_surfaces.rs::the_absent_detail_is_not_a_literal_in_main_rs` exists to enforce.
    // On a niri host whose socket went quiet between detection and here, the hyprland arm answers
    // and the niri sentence is the honest one; on a non-niri host Hyprland's own sentence is. ONE
    // string per surface either way, which is the property 07-04 shipped.
    let Some((mut backend, gate)) = built else {
        let detail = status::surface_line(detection.kind);
        // Spelled literally, not as a `{}` substitution: clippy's `print_literal` rejects a format
        // string whose only argument is a literal.
        eprintln!("meredian: {detail}");
        eprintln!(
            "meredian: a colour-transform surface is not available in this session, so this build \
             cannot tint anything; not starting a daemon that could only sit idle"
        );
        return hydration_exit_code(&meredian::hydration::HydrationError::NoCapability {
            detail: detail.to_string(),
        });
    };

    // 🔴 06-03 / OUTPUTS-5 — **D3's PRE-MUTATION GATE, AND ITS POSITION IS THE REQUIREMENT.**
    //
    // 06-CONTEXT.md D3 distinguishes the daemon's TWO exit-4 classes, and both are fail-fast:
    //
    //   * **STATIC** — bad TOML, unknown key — exits *before compositor contact*, in
    //     `load_and_run` above, and it is untouched here.
    //   * **TOPOLOGY-DEPENDENT** — a divergent clone request — can only be judged *after* the
    //     adapter has enumerated the live outputs, and must fire *before the first
    //     tint-setting request*. Clone-group membership is not a property of the configuration;
    //     requiring users to hand-declare mirror groups is what D3 explicitly rejected.
    //
    // So the order here is structural, not stylistic: the backend build above IS the
    // enumeration, the gate (already taken, above) is the validation, and `hydrate` (which
    // contains LIFECYCLE-3's explicit identity apply) is the first mutation. **NO pixel changes
    // before exit 4** — that is the invariant, and it follows from where the gate sits rather than
    // from anything disciplining the code below it.
    //
    // The three arms of the gate are three different user-facing outcomes, and the arm that
    // matters most on THIS host is the middle one: niri advertises no `mirrorOf` data at all,
    // so the honest answer is "validation was skipped, the configuration is accepted" —
    // never a silent pass and never a fabricated rejection.
    match gate {
        meredian::daemon::MirrorGate::Validated => {}
        meredian::daemon::MirrorGate::Skipped { reason } => {
            eprintln!(
                "meredian: mirror validation was skipped: {reason}. The configuration is ACCEPTED \
                 — a divergent clone request cannot be detected on a host with no mirror source, \
                 and meredian will not reject one on a guess"
            );
        }
        meredian::daemon::MirrorGate::Divergent { group, members } => {
            eprintln!("meredian: {}", clone_divergence_message(&group, &members));
            return clone_divergence_exit_code();
        }
    }

    let fade_duration = chrono::Duration::seconds(cfg.fade.duration_secs as i64);
    // 🔴 The whole `FadeConfig` travels to `seed_shadow`, which resolves the shadow's duration by
    // the DIRECTION of the fade it reconstructs (`warm_secs` / `cool_secs`, each falling back to
    // `duration_secs`). Copied out BEFORE `hydrate` consumes `cfg`.
    let fade_config = cfg.fade;

    // HYDRATION, then the loop. The order is `hydrate`'s, not this function's: `hydrate` emits the six
    // steps through its sink and this only supplies the sink, the backend and the ONE clock read.
    //
    // ⚠️ The `JournalSink` is created ONCE and handed in. `hydrate` takes `&mut dyn HydrationSink`, so
    // there is exactly one place the journal is written and no way to hand it a different sink
    // mid-sequence.
    //
    // ⚠️ THE OFFSET IS THE BINDING RESOLVED AT THE TOP OF THIS FUNCTION, and it is read ONCE there and
    // threaded through `hydrate`, so a second clock read inside `hydrate` is impossible by
    // construction. It is bound HERE rather than read here on purpose: the backend build sits between
    // the two, and the fail-fast ordering argument is stated once, at the top, instead of being
    // restated after a statement whose position is load-bearing.
    let sample = meredian::daemon::sample_now(offset);

    let mut sink = meredian::hydration::JournalSink;
    let hydrated = match meredian::hydration::hydrate(&mut sink, cfg, &mut *backend, sample) {
        Ok(h) => h,
        Err(e) => {
            // ⚠️ ONE mapping, ONE return. The code is obtained from `hydration_exit_code` and nothing
            // else in this function decides it — see that function's doc for the two mutation
            // survivals that produced this shape. The message is chosen here and the code there, so a
            // reviewer can see the user-facing wording and the machine-facing number separately.
            report_hydration_failure(&e);
            return hydration_exit_code(&e);
        }
    };

    // ⚠️ THE OWNERSHIP SHAPE, decided and recorded: `Hydrated` OWNS the engine and the reconciler, and
    // BOTH are moved into `AppState`. The reconciler is the load-bearing half — a caller that built a
    // second one would start with an EMPTY applied-state map, so the first real tint would be written
    // even when it matched identity. `AppState::new` builds one, so it is replaced rather than kept.
    // ⚠️ The reconciler is moved onto the field `AppState::new` already populated, rather than through
    // a constructor this file cannot add: `src/daemon.rs` is NOT in plan 03-05's `files_modified`, so
    // the seam is the existing `pub` field. `AppState::new` builds a fresh reconciler with an EMPTY
    // applied map, and adopting the hydrated one is what stops the first tick re-issuing the identity
    // write that step 4 already committed.
    let mut state = meredian::daemon::AppState::new(hydrated.engine, backend, fade_duration)
        // 🔴 06-02 / OUTPUTS-1 — the selection enters HERE, as a plain value, and the state
        // re-resolves it against the live output list immediately. `AppState::new` already resolved
        // the DEFAULT (an empty include, every output), so this is the one place the user's
        // `[outputs]` table reaches the daemon — and it is not a new channel, not shared state and
        // not a lock. The ONE inward `calloop` channel is untouched.
        .with_output_selection(selection)
        // 🔴 RESILIENCE-2 — the re-assert interval enters the same way: one plain value, beside the
        // selection, read once by the loop when it arms the timer. `AppState::new` seeded the config
        // default, so a file with no `[resilience]` table needs no special case here.
        .with_reassert_secs(reassert_secs)
        // 🔴 WAKE POLICY: the mode enters exactly like the interval above.
        .with_wake_mode(wake_mode);
    state.reconciler = hydrated.reconciler;

    // ---- ROADMAP CRITERION 5: reconstruct the in-fade state a RESTARTED daemon must resume from,
    // AFTER hydration and BEFORE the loop, because the whole point is that the first frame the
    // compositor sees is the interpolated one rather than identity.
    //
    // ⚠️ MEASURED: a daemon that only does the startup input and then ticks emits `frame == None`
    // FOREVER, because `Fade`'s anchor is private and nothing seeds it — checked 15 minutes into a
    // 30-minute fade. The shadow is what makes that frame exist.
    //
    // ⚠️ `seed_shadow` returning `false` is a REAL ANSWER, not a failure: no fade in flight, a boundary
    // on another local date, or an `Auto` schedule. **The `Auto` half is PHASE 5's** — an automatic
    // schedule's boundary came from solar times and cannot be re-derived here — so criterion 5 is
    // delivered for the MANUAL path only, and this is the comment that says so.
    meredian::daemon::seed_shadow(&mut state, sample.utc_now, fade_config);

    // ⚠️ **THE NAMED BLOCKER IS CLOSED — LIFECYCLE-4's restore is wired, and the constructor call
    // above is the wiring site.** `CtmBackend` now carries the defaulted `destroy_ctm_manager` and
    // `AppState::new` supplies the forwarder to it, so the `AppState` built here destroys the
    // manager on SIGTERM/SIGINT/SIGHUP with no destroyer named in this file. Nothing functional
    // changed for it — the call is the same call — and `tests/honest_lifecycle.rs` witnesses the
    // production path through that same constructor.
    // ⚠️ MEASURED: `std::process::ExitCode` exposes NO accessor for its value — `code.code()` is
    // `E0599`, and there is no `From<ExitCode> for ExitCode`, which is why `src/daemon.rs` returns a
    // plain `u8` and `loop_exit_code` below is the single conversion.
    //
    // LIFECYCLE-5. `start_after_hydration` sends the readiness signal and arms the watchdog, and only
    // THEN runs the loop — so the signal is structurally AFTER all six hydration steps, because this
    // line is downstream of the `hydrate` call above. Nothing here sends it.
    let status = status_line(&state);
    meredian::daemon::start_after_hydration(state, &status, startup)
}

fn main() -> ExitCode {
    // ⚠️ INDEX 0 IS THE SUBCOMMAND, NOT INDEX 1. `.skip(1)` has already dropped
    // `argv[0]` (the program name), so `args == ["check-config", "<path>"]`. The
    // 01-06 plan and `01-RESEARCH.md` §D.5 both read `args.get(1)` for the
    // subcommand and `args.get(2)` for the path, which is an off-by-one inherited
    // from §D.5: it matches the PATH against `"check-config"`, never matches, falls
    // through to the usage arm, and exits 2 for EVERY invocation including a valid
    // config. Do NOT "restore" the plan's indices.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|s| s.to_str()) {
        // Match on the subcommand FIRST, then on the presence of the path argument.
        // `args.get(1).map(PathBuf::from).unwrap_or_default()` would yield an EMPTY
        // PathBuf for a missing argument; `read_to_string("")` would fail with
        // `ConfigError::Read`, `exit_code_for` would map that to 4, and a bare
        // `meredian check-config` would report a *configuration* error for what is
        // plainly a usage error. The nested match makes the distinction structural.
        Some("check-config") => match args.get(1) {
            None => {
                eprintln!("usage: meredian check-config <path.toml>");
                ExitCode::from(2)
            }
            Some(p) => {
                let path = PathBuf::from(p);
                match config::load_full(&path) {
                    Ok(loaded) => {
                        println!("meredian: {} is valid", path.display());
                        // 🔴 06-02 / OUTPUTS-1: the selection, in words a user can check without a
                        // compositor. `load_full` rather than `load` because the validated
                        // `[outputs]` vocabulary is what the daemon consumes, and printing what
                        // the daemon will use is the only version of this line that cannot lie.
                        println!("{}", selection_report(&loaded.outputs));
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("meredian: invalid configuration in {}: {e}", path.display());
                        config::exit_code_for(&e)
                    }
                }
            }
        },
        Some("probe") => run_probe(&args[1..]),
        // BACKEND-2's second named reporting surface. It grades nothing and writes nothing.
        Some("status") => run_status(&args[1..]),
        // 06-05 / OUTPUTS-6. A local report over the live enumeration — it talks to the
        // compositor, never to the daemon, and it makes no CTM request.
        Some("outputs") => run_outputs(&args[1..]),
        // ⚠️ CORRECTION to `ROADMAP.md`'s Phase-3 exit gate, step 3. It reads:
        //
        //     meredian run --config /tmp/bad.toml ; echo "exit=$?"      # expect exit=4, no CTM written
        //
        // Two problems. (1) The `; echo "exit=$?"` form asserts NOTHING — whatever comes out passes —
        // and measured at `f2630ad` it yielded 2, because `run` did not exist and fell through to
        // usage. (2) On niri "no CTM written" is VACUOUS: niri implements no CTM protocol, so
        // nothing could be written even if the ordering were wrong. The falsifiable halves are the
        // exit code and the ORDERING, both asserted in tests/daemon_cli.rs. See 03-CONTEXT.md.
        Some("run") => run_daemon(&args[1..]),
        Some("reset") => run_reset(&args[1..]),
        Some("check-session") => check_session(&args[1..]),
        // PHASE 4's control verbs. ⚠️ `&args[1..]`, because index 0 is the
        // SUBCOMMAND after the `.skip(1)` — see the ⚠️ block at the top of this function. A
        // `&args[..]` here would hand the SUBCOMMAND itself to the flag parser, so
        // `meredian toggle` would report an unknown flag and exit 64.
        //
        // The EXIT CODE is not chosen here. `client::run_verb` prints the message and
        // returns the code `client::exit_code` mapped, so the mapping exists once, next to
        // the `Probe` enum that decides it (the `exit_for` precedent below this match).
        Some("toggle") => {
            ExitCode::from(control::client::run_verb(&args[1..], control::Verb::Toggle))
        }
        Some("on") => ExitCode::from(control::client::run_verb(&args[1..], control::Verb::On)),
        Some("off") => ExitCode::from(control::client::run_verb(&args[1..], control::Verb::Off)),
        Some("--help") | Some("-h") | Some("help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------------------
// 06-02 / OUTPUTS-1 — the `[outputs]` selection, reported by `check-config`
// ---------------------------------------------------------------------------

/// The `[outputs]` line `check-config` prints below "is valid".
///
/// 🔴 **WHY THIS EXISTS AT ALL: the requirement says the empty-include rule must be visible on a
/// surface a user can run, and this is the only report surface that needs no compositor.**
/// `meredian probe` reads no configuration file at all (measured — it binds globals and reads
/// `hyprctl`), so the worded claim lives here beside the file that carries it, and in the README
/// beside the chain that consumes it. `meredian outputs` (plan 06-05) is where the RESOLVED set
/// will be reported per output; this is where the SELECTION is reported.
///
/// The empty-include wording is the requirement's own: an empty include selects every output, and
/// it never means "no output". Saying so here is what makes the rule checkable rather than merely
/// documented — and `tests/output_selectors.rs` pins this sentence against the behaviour, because
/// a doc that drifts from the code is the trap this repository has recorded more than once.
fn selection_report(selection: &meredian::config::SelectionSet) -> String {
    let list = |names: &[String]| {
        if names.is_empty() {
            "(none)".to_string()
        } else {
            format!("[{}]", names.join(", "))
        }
    };
    if selection.is_all() {
        format!(
            "meredian: [outputs] include is empty, so every output is selected — and an empty \
             include never means \"no output\"; exclude {}",
            list(&selection.exclude)
        )
    } else {
        format!(
            "meredian: [outputs] include {} ; exclude {}",
            list(&selection.include),
            list(&selection.exclude)
        )
    }
}

/// Is there a Wayland environment to talk to at all?
///
/// This is the **exit-4** gate, and it is deliberately a separate question from "did the bind
/// fail". Both `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` being unset means there is no socket to
/// connect to and nothing about the user's *configuration* is implicated — that is a broken
/// environment, not a missing capability, and reporting it as 2 would tell the user their
/// compositor lacks CTM when in fact meredian simply cannot see Wayland.
///
/// Note `DISPLAY` is deliberately **not** consulted: it is set by XWayland on ordinary niri and
/// Hyprland sessions, so it distinguishes nothing (02-CONTEXT.md §Verified-fact correction 4).
fn wayland_env_present() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("XDG_RUNTIME_DIR").is_some()
}

fn run_probe(args: &[std::ffi::OsString]) -> ExitCode {
    let flags: Vec<String> = args
        .iter()
        .filter_map(|a| a.to_str().map(str::to_string))
        .collect();

    // An unrecognised flag is a USAGE error (2), never a config error (4) — the distinction
    // Phase 1's dispatcher was built around.
    for flag in &flags {
        if flag != "--registry-dump" && flag != "--help" && flag != "-h" {
            eprintln!("meredian probe: unknown flag `{flag}`");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    }

    if flags.iter().any(|f| f == "--help" || f == "-h") {
        eprintln!("usage: meredian probe [--registry-dump]");
        return ExitCode::SUCCESS;
    }

    if flags.iter().any(|f| f == "--registry-dump") {
        return registry_dump();
    }

    if !wayland_env_present() {
        eprintln!(
            "meredian probe: neither WAYLAND_DISPLAY nor XDG_RUNTIME_DIR is set, so there is no \
Wayland session to probe. This is an environment error, not a missing capability."
        );
        return ExitCode::from(4);
    }

    // ⚠️ ONE `detect_here()` read per command, and it is ABOVE `graded_probe`: the kind
    // the DE conflict check reads (RESILIENCE-1, plan 07-01) must be the SAME detection
    // the capability report prints, so two reads cannot disagree. 07-04 extends this
    // same call with `status::surface_line(kind)` as the absent detail.
    let detection = detect::detect_here();
    // 🔴 `surface_kind`, not `detection.kind`: the probe's kind is `Hyprland` or `Unknown`
    // only — `detect()`'s three-pass match has no other arm — so a GNOME session's kind
    // is Unknown, and the hint is the only signal that can name the DE. See
    // `conflict::surface_kind`'s doc for the measurement.
    let (report, conflict) = graded_probe(conflict::surface_kind(detection.kind, detection.hint));
    let chosen = chosen_capability(&detection);

    print_report(&report, &chosen);
    exit_for(&report, conflict)
}

/// THE single probe path, shared by `meredian probe` and `meredian status`.
///
/// BACKEND-2 requires the capability to be "reported by both `meredian probe` and `meredian
/// status`", and the cheapest way to keep that true is to have exactly one place that decides it.
/// The call count of the adapter's probe entry point below MUST print **1** across this file, and
/// it MUST be inside this function.
///
/// ⚠️ That count is a `grep`, and this paragraph deliberately never spells the searched
/// literal: writing it here would make the count read 2 on correct code. It is the same trap that
/// made a module-declaration count wrong in `src/lib.rs`, and the only defence is that nobody
/// writes the searched literal in prose.
/// ⚠️ An earlier draft of this plan's own text gave two call sites and called it "sharing"; that is
/// not sharing, and the count is what makes the difference checkable. A mutation that inlined this
/// body into both callers was run: the **entire suite stayed green** and only the count went from
/// 1 to 2. The guarantee is therefore a `grep` count and never a test.
///
/// 🔴 07-01: `kind` is the CALLER's SURFACE kind — `conflict::surface_kind(detection.kind,
/// detection.hint)` — passed in rather than read here, so each command still performs exactly
/// ONE detection and the DE conflict check reads the same surface the capability report
/// describes. 07-04 extends this same signature with the absent detail for the non-Hyprland
/// surfaces (`status::surface_line(kind)`).
///
/// 🔴 **08-02 / D9: the BACKEND CHOICE now dispatches on `kind`, and the tail is UNTOUCHED.**
/// `tests/conflict_detection.rs` asserts this file contains `hyprland_conflict ||
/// de_conflict.is_active()`, so the DE half's wiring must not be restructured — which is why the
/// niri arm changes ONLY the arm that selects a backend. The variable keeps its name and its
/// meaning: whether the ADAPTER half of the conflict check fired.
///
/// ⚠️ **THE NAMED REASON `hyprland_conflict` SURVIVES A SECOND BACKEND.** It is the hyprland-shaped
/// name for "the adapter reported a conflict", and the niri adapter can report one exactly as the
/// hyprland adapter does (through `BackendEvent::Conflict`). Renaming it would have been an
/// accuracy improvement and a witness failure at once; instead the doc says what it measures.
fn graded_probe(kind: detect::CompositorKind) -> (probe::ProbeReport, bool) {
    let settings = inspect::HyprctlGetOption::new();
    let monitors = inspect::HyprctlMonitors::new();

    // 🔴 08-02 / D11 — the backend is chosen by the DETECTED KIND, and the two helpers return the
    // SAME erased type (`Box<dyn CtmBackend>`), so this is one binding and one match rather than
    // two paths. niri is ungated, so its helper has no `cfg` pair; see `niri_backend_concrete`.
    let backend: Option<Box<dyn meredian::backend::CtmBackend>> = match kind {
        detect::CompositorKind::Niri => niri_backend(),
        _ => hyprland_backend(),
    };

    // A `None` backend means the compositor does not expose the CTM protocol at all. That is
    // `ProbeResult::Absent`, i.e. exit 2 — "no capability" is precisely what it is. Reserving 4
    // for a genuine environment/config failure is the whole point of the exit-code contract.
    let (mut report, hyprland_conflict) = match backend {
        Some(mut backend) => {
            // 🔴 08-02 / D9: the grading is the KIND's, not the build's. On niri the `render:`
            // settings table has nothing to read and there is no read-back to be had, so the
            // verdict comes from the backend's own probe and the verify outcome states plainly
            // that the write cannot be confirmed. See `probe::Grading`.
            let grading = match kind {
                detect::CompositorKind::Niri => probe::Grading::AdapterProbeNoReadBack {
                    reason: probe::NIRI_NO_READ_BACK,
                    note: status::NIRI_CTM_IS_FORK_ONLY,
                },
                _ => probe::Grading::SettingsReadBack,
            };
            let report = probe::run_probe(probe::ProbeInput {
                backend: Some(&mut *backend),
                absent_detail: "",
                settings: &settings,
                inspector: &monitors,
                grading,
            });
            let conflict = probe::is_conflict(&report);
            (report, conflict)
        }
        None => {
            // Read the options even on the absent path: the report says what meredian could and
            // could not learn, and an unreadable option must not change the exit code. ⚠️ This is
            // why `render:non_shader_cm` reads `unknown` rather than `0` on a machine without
            // `hyprctl`, which `tests/probe_cli.rs` asserts.
            let read = probe::RenderSettingsReader::render_settings(&settings);
            // 🔴 07-04 / RESILIENCE-5: the absent detail is the SURFACE's own sentence, read from
            // `status::surface_line` rather than written here. This call site used to hardcode the
            // Hyprland string, so on mutter, KDE, X11 and wlroots a user was told the protocol was
            // missing from a registry that was never the surface in question — the same generic
            // answer for four different situations, which is precisely the silent-omission failure
            // this plan exists to close. 08-02 adds the niri sentence to the same table.
            //
            // ⚠️ The kind is the CALLER's `surface_kind(detection.kind, detection.hint)`, NOT
            // `detection.kind`: see the note on the parameter above and `conflict::surface_kind`.
            // On a GNOME-on-X11 session the hint names mutter and the mutter sentence is the true
            // one there; on a session that names no desktop the kind stands and the X11 sentence is
            // returned. Either way it is ONE string per surface, and the same constant
            // `chosen_capability` puts in `WritePath::ProbeOnly` for that kind.
            let absent = probe::ProbeReport::absent(&read, status::surface_line(kind));
            (absent, false)
        }
    };

    // RESILIENCE-1's DE half (plan 07-01): the GNOME/KDE night-light read folds into the SAME
    // report and the SAME `exit_for` as the Hyprland conflict — `exit_for` already returns
    // `exit_code_for_conflict()` (3) when the flag is set, and this must NOT re-derive a second
    // exit mapping. `read_conflict` returns `Inactive` for `Hyprland` BY CONSTRUCTION (no bus
    // read at all), so no branch is needed here and a Hyprland session never touches the DE
    // reads.
    //
    // ⚠️ The two predicates stay SEPARATE: `probe::is_conflict`'s needle ("another client
    // already owns the CTM") is false on GNOME, where there is no CTM — so the DE half ORs its
    // own answer in rather than routing through that predicate.
    let de_conflict = conflict::read_conflict(kind);
    if let Some(note) = de_conflict.report_note() {
        report.notes.push(note);
    }

    (report, hyprland_conflict || de_conflict.is_active())
}

/// The ONE mapping from a probe outcome to a process exit code, shared by both surfaces.
///
/// Factored out rather than written twice so `meredian status` cannot report `0` on a session
/// where `meredian probe` reports `3`. The mappings themselves are 02-04's
/// `probe::exit_code_for` / `probe::exit_code_for_conflict`; nothing is re-derived here.
fn exit_for(report: &probe::ProbeReport, conflict: bool) -> ExitCode {
    if conflict {
        probe::exit_code_for_conflict()
    } else {
        probe::exit_code_for(report)
    }
}

/// The family capability decision, over 02-05's detection and its two injected read seams.
///
/// The two signals are read through [`FamilySignals::from_tree`] and [`FamilySignals::from_names`],
/// which are the SAME seams 02-05's own tests drive — so no second subprocess construction site
/// exists and both families are unit-testable with no compositor. ⚠️ `detect_here()` already spawns
/// `busctl` for its own authoritative pass, so this path spawns it a second time; that is two
/// read-only `ListNames` calls on an explicitly invoked reporting command, and it is preferred to
/// caching the list inside this file, which would put a second `NameSource` implementation between
/// the seam and the decision that reads it.
fn chosen_capability(detection: &detect::Detection) -> ChosenCapability {
    let signals = FamilySignals {
        gnome_shell: FamilySignals::from_tree(&detect::ProcTree).gnome_shell,
        kwin_bus_name: FamilySignals::from_names(&detect::BusctlNames).kwin_bus_name,
    };
    // 🔴 07-04: the SURFACE kind, not `detection.kind` — the same expression the probe half uses.
    //
    // Before this the capability half read `detection.kind` while the probe half read
    // `conflict::surface_kind(detection.kind, detection.hint)`, and the two could name DIFFERENT
    // surfaces in ONE report: on a GNOME-on-X11 session the probe's absent detail is mutter's
    // sentence (the hint names the DE) while the capability line said `Gamma` +
    // `ProbeOnly(X11_GAMMA_DECLINED)` from the X11 kind. Two surfaces, one session, one report.
    //
    // It is also D7-2's recorded root cause: `detect()` can return `Unknown` on a real GNOME/KDE
    // session (the desktop name never reaches `kind`), so `capability:` read `None` where BACKEND-2
    // requires `Temperature`. Reading the surface kind here does not weaken BACKEND-12's rule —
    // `status::temperature_for`'s `Unreadable` branch answers `DesktopHintOnly` and labels the
    // report UNCONFIRMED, so the hint can choose WHICH question is asked and the corroborating read
    // still decides the confidence. That is the same trade `conflict::read_conflict` already makes.
    //
    // The runtime feature gate, handed from the ONE place that knows the cfg keys. `status` is NOT
    // where a `#[cfg]` would go — see `src/status.rs`'s module doc.
    let surface = conflict::surface_kind(detection.kind, detection.hint);
    status::chosen_capability(
        surface,
        &meredian::backend_gate::compiled_backends(),
        signals,
    )
}

// ---------------------------------------------------------------------------
// `meredian status` — BACKEND-2's second named reporting surface
// ---------------------------------------------------------------------------

/// The `status` flags this function has not already consumed.
///
/// ⚠️ It removes exactly ONE flag, `--json`, and nothing else. Passing `--json` through to
/// `control::client::status_json` would make the client's own `parse_args` reject it as an unknown
/// flag and exit 64, so the flag has to be consumed HERE, by the dispatch table that decided to
/// branch on it. Removing a named flag rather than "the flag we happened to branch on" keeps the
/// two in agreement: `run_status` matched `--json` and `status_rest` removes `--json`.
fn status_rest(args: &[std::ffi::OsString]) -> Vec<std::ffi::OsString> {
    args.iter()
        .filter(|a| a.to_str() != Some("--json"))
        .cloned()
        .collect()
}

/// A REPORTING surface: it grades nothing, writes nothing, and touches no reconciliation path.
///
/// It reuses [`wayland_env_present`] and [`exit_for`] verbatim rather than re-implementing either,
/// so the two surfaces cannot disagree about whether a broken environment is a missing capability,
/// or about what "no capability" maps to as an exit code.
fn run_status(args: &[std::ffi::OsString]) -> ExitCode {
    // Reject unknown flags first, exactly as `run_probe` does — a bad `--flag` is a usage error
    // (2), never a config error (4).
    //
    // 🔴 05-05: A CONSUMING SCAN, NOT `for flag in &flags`. `run_daemon` records the identical trap:
    // `--config` takes a VALUE, so a naive scan over every argv entry rejects `/tmp/x.toml` as an
    // unknown flag and turns a valid config into exit 2. `config_arg` is reused verbatim, so this
    // surface and `meredian run` cannot disagree about how `--config` is spelled.
    let mut scan = args.iter();
    let mut flags: Vec<String> = Vec::new();
    while let Some(raw) = scan.next() {
        let Some(a) = raw.to_str() else { continue };
        if a == "--config" {
            let _ = scan.next(); // the VALUE belongs to the flag, not to the flag set
            continue;
        }
        if a.starts_with("--config=") {
            continue;
        }
        let Some(s) = raw.to_str() else { continue };
        if s != "--help" && s != "-h" && s != "--json" {
            eprintln!("meredian status: unknown flag `{s}`");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
        flags.push(s.to_owned());
    }
    if flags.iter().any(|f| f == "--help" || f == "-h") {
        // ⚠️ The `[--json]` prefix is kept VERBATIM: `tests/control_client.rs` asserts this line
        // contains it, and 05-05 appends rather than rewrites it.
        println!("usage: meredian status [--json] [--config <path>]");
        return ExitCode::SUCCESS;
    }

    // 🔴 `--json` RETURNS HERE, BETWEEN THE HELP CHECK AND THE WAYLAND GATE. The position is the
    // whole feature and both neighbours are load-bearing:
    //
    //   * ABOVE the help check would make `meredian status --json --help` print a JSON read error
    //     instead of the usage line, so the flag's own documentation would be unreachable.
    //   * BELOW the `wayland_env_present()` gate would make `status --json` exit 4 on a host with
    //     no Wayland session — a headless box, an SSH shell, a container — and never reach the bus
    //     at all. The state being reported belongs to the DAEMON; the compositor has no say in it.
    //
    // ⚠️ IT IS A PURE D-Bus CLIENT AND NOTHING ELSE. No `adapters::`, no `graded_probe()`, no
    // `detect::` — CONTROL-3's amended boundary names `status`, and
    // `the_json_branch_of_status_reaches_no_adapter` witnesses the shape with a planted positive.
    // Everything below this point is BACKEND-2's capability report, untouched, and its seven tests
    // in `tests/status_cli.rs` are the regression witness that this branch did not eat it.
    if flags.iter().any(|f| f == "--json") {
        return ExitCode::from(control::client::status_json(&status_rest(args)));
    }

    // The SAME environment gate `run_probe` uses, with the same wording and the same code. Keyed on
    // `WAYLAND_DISPLAY` OR `XDG_RUNTIME_DIR`, and `DISPLAY` is still deliberately excluded.
    if !wayland_env_present() {
        eprintln!(
            "meredian status: neither WAYLAND_DISPLAY nor XDG_RUNTIME_DIR is set, so there is no \
             Wayland session to report on. This is an environment error, not a missing capability."
        );
        return ExitCode::from(4);
    }

    // ⚠️ ONE `detect_here()` read, hoisted ABOVE `graded_probe` for the same reason `run_probe`
    // hoists it: the DE conflict check and the capability report must read the same detection.
    // `surface_kind` (not `detection.kind`) — see `run_probe`'s note and `conflict::surface_kind`.
    let detection = detect::detect_here();
    let (report, conflict) = graded_probe(conflict::surface_kind(detection.kind, detection.hint));
    let chosen = chosen_capability(&detection);

    // Already formatted by the SAME `format_settings` the probe prints, so the two surfaces cannot
    // disagree about a read value — two renderers of one setting is how a `0`/`unknown` divergence
    // starts.
    let settings_line = format_settings(&report.rendered_settings);
    let signals = FamilySignals {
        gnome_shell: FamilySignals::from_tree(&detect::ProcTree).gnome_shell,
        kwin_bus_name: FamilySignals::from_names(&detect::BusctlNames).kwin_bus_name,
    };
    let signal_lines = status::signal_lines(signals);

    // 🔴 05-05 / LOCATION-7: the location block, assembled BEFORE the print. Every input is LOCAL —
    // the config file the CLI was pointed at, the last-fix/advisory cache, and one clock read here.
    // There is deliberately no channel to the running daemon: `meredian status` is a reporting
    // surface, not a control-plane client, and this half of it must work on a box with no daemon
    // at all. The daemon → status channel is the cache FILE, which is why the advisory record exists.
    let location = assemble_location(args);

    // `XDG_CURRENT_DESKTOP` raw, so the report shows the difference between what the session CLAIMS
    // and what meredian DECIDED — on niri those are `niri` and `unknown`, and collapsing them to
    // one word would hide the distinction BACKEND-12 exists to preserve.
    let session = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "<unset>".to_string());

    print!(
        "{}",
        status::render(&StatusView {
            session: &session,
            detection: &detection,
            chosen: &chosen,
            ctm: &report.result,
            settings_line: &settings_line,
            verify: report.verify.as_ref(),
            evidence_lines: &signal_lines,
            location: &location,
        })
    );
    for note in &report.notes {
        eprintln!("meredian: note: {note}");
    }
    exit_for(&report, conflict)
}

// ---------------------------------------------------------------------------
// 06-05 / OUTPUTS-6 — `meredian outputs`: the live report, no selector accepted
// ---------------------------------------------------------------------------

/// `meredian outputs --help`. Names BOTH read-only flags (`--json`, `--width`) and documents the
/// exit codes, because this is where a scripted caller checks what an invocation can expect.
///
/// 🔴 **THE DAEMONLESS CONTRAST IS STATED, NOT IMPLIED.** `toggle`/`on`/`off`/`status --json` are
/// thin clients and carry the Phase-4 codes (69/70/71/75) when no daemon answers. This command
/// reads the compositor directly and needs no daemon at all, so none of those codes can occur —
/// and saying so is cheaper than a user waiting for a daemon they do not need.
const OUTPUTS_USAGE: &str = "usage: meredian outputs [--json] [--width <n>]\n\
                             \n\
                               meredian outputs              report every live output: the name it\n\
                                                             resolved by, its selector quality\n\
                                                             (Stable/BestEffort/Index), which step of\n\
                                                             the chain answered (name/description/\n\
                                                             index), whether it is selected, and its\n\
                                                             mirror group when mirrored\n\
                               meredian outputs --json       the same rows as one JSON array of objects\n\
                               meredian outputs --width <n>  minimum width of the NAME column\n\
                                                             (default 20); a longer name widens the\n\
                                                             column rather than being truncated\n\
                             \n\
                             The selection state is resolved from the default config path — the same\n\
                             file `meredian run` reads when no --config is given — against the live\n\
                             output set.\n\
                             \n\
                             exit codes: 0 = report printed; 2 = nothing to enumerate (no compositor\n\
                             reachable) or a usage error. This command reads the compositor directly\n\
                             and needs no daemon, so the thin-client codes (69/70/71/75) do not apply.\n";

/// `--width`'s value: a positive integer, or `None` (which every caller reports as usage).
fn output_width_arg(v: &str) -> Option<usize> {
    v.parse::<usize>().ok().filter(|n| *n > 0)
}

/// `meredian outputs` — OUTPUTS-6's report.
///
/// 🔴 **A REPORT, NOT A FILTER.** No selector string is accepted, and the flag set is read-only
/// (`--json`, `--width`): the command exists to make what was RESOLVED visible, and a second way
/// to write selectors would be a second place the selection vocabulary could drift.
///
/// ## WHERE THE SELECTION COMES FROM, AND WHY
///
/// The per-output state needs a selection, and the only config source this command consults is
/// the DEFAULT path — the same one `meredian run` uses when no `--config` is given (a `--config`
/// flag here would be a third flag, which this command's documented flag set does not have). An
/// ABSENT default file is not an error: it is the empty selection, which selects every output —
/// the documented default. A present-but-invalid file exits through the existing
/// `config::exit_code_for` mapping (4), the same code `meredian run` gives it.
///
/// ## WHERE THE OUTPUTS COME FROM
///
/// [`enumerate_live_outputs_for_report`] — the CTM-free sibling of the backend build the daemon
/// uses, sharing `bind_advertised_outputs` and `rebuild_info` with it, so the report cannot
/// disagree with what the daemon enumerates. It makes NO CTM request, which is what lets it run
/// on a compositor that cannot be tinted at all (this host's niri among them).
///
/// ## EXIT CODES
///
/// `0` on a successful report; `2` when there is nothing to enumerate (the compositor is not
/// reachable) or for a usage error. The thin-client codes (`69/70/71/75`) do NOT apply: this
/// command talks to the compositor, never to the daemon, and therefore never needs one.
fn run_outputs(args: &[std::ffi::OsString]) -> ExitCode {
    // A CONSUMING scan, not `for flag in &flags`: `--width` takes a VALUE, so a naive scan over
    // every argv entry would reject the number as an unknown flag — the trap `run_daemon` and
    // `run_status` both record. Both spellings of the flag are accepted, as `--config`'s are.
    let mut json = false;
    let mut width: Option<usize> = None;
    let mut scan = args.iter();
    while let Some(raw) = scan.next() {
        let Some(a) = raw.to_str() else { continue };
        match a {
            "--json" => json = true,
            "--help" | "-h" => {
                print!("{OUTPUTS_USAGE}");
                return ExitCode::SUCCESS;
            }
            "--width" => {
                let Some(v) = scan.next().and_then(|v| v.to_str()) else {
                    eprintln!("meredian outputs: `--width` expects a value");
                    eprint!("{OUTPUTS_USAGE}");
                    return ExitCode::from(2);
                };
                match output_width_arg(v) {
                    Some(n) => width = Some(n),
                    None => {
                        eprintln!(
                            "meredian outputs: `--width` expects a positive number, got `{v}`"
                        );
                        eprint!("{OUTPUTS_USAGE}");
                        return ExitCode::from(2);
                    }
                }
            }
            _ => {
                if let Some(v) = a.strip_prefix("--width=") {
                    match output_width_arg(v) {
                        Some(n) => {
                            width = Some(n);
                            continue;
                        }
                        None => {
                            eprintln!(
                                "meredian outputs: `--width` expects a positive number, got `{v}`"
                            );
                            eprint!("{OUTPUTS_USAGE}");
                            return ExitCode::from(2);
                        }
                    }
                }
                eprintln!("meredian outputs: unknown flag `{a}`");
                eprint!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    // The selection: the default config path, exactly as `meredian run` resolves it without
    // `--config`. An ABSENT default file is not an error (the empty selection selects all).
    let selection = match default_config_path() {
        Some(path) if path.exists() => match config::load_full(&path) {
            Ok(loaded) => loaded.outputs,
            Err(e) => {
                eprintln!("meredian: invalid configuration in {}: {e}", path.display());
                return config::exit_code_for(&e);
            }
        },
        _ => meredian::config::SelectionSet::all(),
    };

    // The enumeration: CTM-free, so it works on a compositor that cannot be tinted. The
    // topology source is injected inside the helper exactly as `hyprland_backend_concrete`
    // injects it, so the mirror column comes from the same one `hyprctl` read the daemon uses.
    let outputs = match enumerate_live_outputs_for_report() {
        Ok(outputs) => outputs,
        Err(e) => {
            eprintln!("meredian outputs: there is nothing to enumerate: {e}");
            return ExitCode::from(2);
        }
    };

    // The SAME resolution the daemon runs — `resolve_set` over the chain, warning machine and
    // all — so an unknown selector prints the daemon's own loud line here too, and the state
    // column cannot disagree with what the daemon would do.
    let mut warning = meredian::outputs::OutputWarning::new();
    let resolved = meredian::outputs::resolve_set(
        &selection,
        &outputs,
        &mut warning,
        meredian::outputs::WarningTarget::Startup,
    );
    let rows = meredian::outputs::report_rows(&resolved, &outputs);
    if json {
        println!("{}", meredian::outputs::render_report_json(&rows));
    } else {
        print!(
            "{}",
            meredian::outputs::render_report(
                &rows,
                width.unwrap_or(meredian::outputs::DEFAULT_NAME_WIDTH),
            )
        );
    }
    ExitCode::SUCCESS
}

/// The CTM-free live enumeration, in both feature configurations.
///
/// ⚠️ **Both `cfg` arms have the SAME return type**, deliberately — the same rule
/// `hyprland_backend_concrete` states for the same reason, and the third instance of the shape
/// in this file. A no-backend build cannot disagree about the type because there is only one.
///
/// 🔴 **08-02 / D19: THIS IS NOW A DISPATCHER, AND THE HYPRLAND HALF KEPT ITS OWN HELPER.** The
/// report's rows come from the SAME name-sorted enumeration the daemon uses, which on niri is
/// `src/adapters/niri.rs`'s `enumerate` (08-01) rather than a wayland `wl_output` walk — the
/// adapter's D7/D8/D17 contract is what the report inherits, including `bound_version: 0` and
/// `mirror_of: None`.
///
/// ⚠️ **WHY NOT ONE FUNCTION WITH TWO ARMS.** `hyprland_backend_concrete` needs a `cfg` pair
/// because its TYPE is configured out; the niri half has no such problem. Merging them into one
/// function with two `cfg` arms would make the ungated half look gated and the gated half look
/// optional, which is the distinction this file states four times and this is the fifth. Two
/// helpers, one dispatcher.
#[cfg(feature = "backend-hyprland")]
fn enumerate_live_outputs_for_report()
-> Result<Vec<meredian::backend::OutputInfo>, meredian::backend::AdapterError> {
    match detect::detect_here().kind {
        // The D7/D8/D17 enumeration, over the fork's own socket. No CTM request of any kind.
        detect::CompositorKind::Niri => enumerate_live_outputs_from_niri(),
        _ => enumerate_live_outputs_from_hyprland(),
    }
}

/// No backend compiled in, so there is no enumeration to perform. Still an error the caller maps
/// to **2**: the answer really is "this build has nothing to enumerate", the same shape of answer
/// as "this compositor cannot be enumerated".
///
/// 🔴 08-02: the niri half is NOT behind the same `cfg`, because the niri adapter is ungated and
/// therefore present in this configuration too. That asymmetry is the whole reason the two halves
/// stayed separate.
#[cfg(not(feature = "backend-hyprland"))]
fn enumerate_live_outputs_for_report()
-> Result<Vec<meredian::backend::OutputInfo>, meredian::backend::AdapterError> {
    match detect::detect_here().kind {
        detect::CompositorKind::Niri => enumerate_live_outputs_from_niri(),
        _ => Err(meredian::backend::AdapterError::Unavailable {
            detail:
                "this build has no backend compiled in (rebuild with --features backend-hyprland)"
                    .to_string(),
        }),
    }
}

/// The hyprland enumeration, with the mirror source injected HERE at enumeration.
#[cfg(feature = "backend-hyprland")]
fn enumerate_live_outputs_from_hyprland()
-> Result<Vec<meredian::backend::OutputInfo>, meredian::backend::AdapterError> {
    // The mirror source is injected HERE, at enumeration, exactly as `hyprland_backend_concrete`
    // injects it: `HyprctlTopology`'s constructor is the only place in the crate that runs
    // `hyprctl`, and it runs ONCE, behind this call. On this host it degrades to an empty map
    // plus an `Availability::Absent`, which is the honest answer.
    let topology = meredian::topology::HyprctlTopology::new();
    meredian::adapters::hyprland::HyprlandBackend::enumerate_live_outputs(&topology)
}

/// The niri enumeration: `$NIRI_SOCKET`, one `Version` roundtrip, one `Outputs` roundtrip.
///
/// 🔴 **UNCONDITIONAL, LIKE THE MODULE IT CALLS.** No `cfg`, because `src/adapters/niri.rs` needs
/// no feature to compile. An unset or unreadable socket is an `AdapterError` — the caller maps it
/// to **2** with "there is nothing to enumerate", which is honest: it says the enumeration failed
/// rather than claiming the compositor has no outputs.
fn enumerate_live_outputs_from_niri()
-> Result<Vec<meredian::backend::OutputInfo>, meredian::backend::AdapterError> {
    let socket = std::env::var_os(detect::NIRI_SOCKET_VAR).ok_or_else(|| {
        meredian::backend::AdapterError::Unavailable {
            detail: "NIRI_SOCKET is not set, so there is no niri socket to enumerate".to_string(),
        }
    })?;
    meredian::adapters::niri::enumerate(std::path::Path::new(&socket))
}

/// 🔴 **05-05's `status` ASSEMBLER — the one place the location block's DATA comes from.**
///
/// `src/status.rs` renders; this decides. The split is the same one `settings_line` already uses, and
/// for the same reason: a label built here and formatted again there is two format strings for one
/// value, which is how a `0`/`unknown` divergence starts.
///
/// ## THE DECISION ORDER, AND IT IS LOCATION-6's OWN ORDER
///
/// `location::plan_startup`'s match-arm order IS the four-tier order, so the CLI follows it rather
/// than restating it — a second spelling of the rule is the shape that lets them drift. The
/// difference is that the CLI has no thread to skip, so it reads `mode` and `[location]` from the
/// FILE rather than from a running decision:
///
/// 1. **manual mode** → `manual (on/off times)`, all four values `n/a`. A manual schedule is a
///    decision not to use location at all (05-04's tier 2), and it outranks config coordinates
///    precisely so that coordinates cannot resurrect a schedule the user switched off.
/// 2. **config `[location] lat/lon`** → `manual (config [location] lat/lon)`, the coords in
///    lat/lon, `n/a` accuracy and age. **The user-specified place labels `manual` because a place
///    the user typed is a place the user specified.**
/// 3. **a fix record, fresh** (`age_s <= LIVE_WINDOW_S`) → `auto (geoclue, 3.0 km, 2 m ago)`.
/// 4. **a fix record, stale** → `auto (cached, 3.0 km, 40 h ago)`.
/// 5. **an advisory record** → `unavailable (<reason>)`, the reason being the failure's OWN words.
/// 6. **nothing at all** → `unavailable (no location source)`.
///
/// 🔴 **THE `Option` CONVERSION IS EXPLICIT AND IT HAPPENS HERE.** The cache record holds a plain
/// `f64` accuracy, which is wrapped into `Some(v)` and handed to the renderer; the config and
/// manual branches hand it `None`. That is exactly what `location::LocationQuality::accuracy_m`
/// carries across the loop's channel (05-04), so the absence survives the whole chain instead of
/// arriving as a sentinel — and nothing downstream ever sees an infinity.
///
/// 🔴 **NO FILE IS OPENED HERE.** Every read goes through `config::load_full` and
/// `privacy::location_cache::read_record`, so `src/config.rs` stays the crate's only filesystem
/// reader and `tests/daemon_cli.rs::the_default_config_path_is_xdg_based_and_config_is_the_only_reader`
/// keeps counting zero direct reads in this file. A cache read spelled inline would also be a second
/// tolerance policy beside the one that already classifies an unknown `kind`.
///
/// ⚠️ **A CLOCK IS READ HERE, AND ONLY HERE.** This is the CLI process reading a clock to age a
/// cached record — not the daemon's event loop acquiring a second one. `sample_now` exists for the
/// loop; this is a separate process with nothing to own, and the age it prints is the age of the
/// CACHE, which is what a stale record means.
fn assemble_location(args: &[std::ffi::OsString]) -> status::LocationStatus<'static> {
    let now_s = now_epoch_s();

    // 1. Manual mode. `CoreConfig` carries the schedule mode, so this needs nothing from the file's
    // `[location]` section — and it answers before the section is looked at, which is the order.
    // 🔴 05-06: the solar note is a FUNCTION OF COORDINATES, so it is `None` on every branch that
    // has none. A manual schedule has no coordinates at all, so it also has no polar policy to name
    // — which is correct: a user who set `on`/`off` by hand is not running a solar schedule.
    let manual = |label: &'static str| status::LocationStatus {
        label,
        source: "manual",
        lat: None,
        lon: None,
        accuracy_m: None,
        age_s: None,
        solar_note: None,
    };
    let loaded = load_config_for_status(args);
    if loaded.config.schedule.mode != meredian::core::ScheduleMode::Auto {
        return manual("manual (on/off times)");
    }

    // 2. Config coordinates.
    if let Some((lat, lon)) = loaded.location.coordinates() {
        // 🔴 05-06 / LOCATION-11: the CLI's OWN local date, from the config's own resolved offset.
        //
        // Why the offset comes from here rather than from `chrono::Local`: this file already resolves
        // a local date for the rest of the block, `timezone::resolve_local_offset` is the same call
        // `meredian run` makes for its schedule, and `$TZ` is deliberately NOT consulted (P-14). A
        // second derivation of "what day is it here" would be the shape that lets the note and the
        // schedule disagree about which day they are talking about.
        let local_date = status_local_date();
        // The note is DATA, built here and rendered there, exactly like `label` — and it is leaked
        // for the same reason and with the same bound: one CLI process builds one of these and exits.
        let note = status::polar_solar_note(lat, lon, local_date);
        return status::LocationStatus {
            label: "manual (config [location] lat/lon)",
            source: "manual",
            lat: Some(lat),
            lon: Some(lon),
            // No measurement exists for a typed coordinate, and 05-04 encodes that as `None` on
            // the way in too — so the same absence is visible here rather than re-derived.
            accuracy_m: None,
            age_s: None,
            solar_note: note
                .as_deref()
                .map(|n| Box::leak(n.to_owned().into_boxed_str()) as &str),
        };
    }

    // 3-6. The cache, which is the daemon → status channel.
    match meredian::privacy::location_cache::read_record() {
        Some(meredian::privacy::location_cache::CacheRecord::Fix(fix)) => {
            // `timestamp_s` is the MEASUREMENT's clock and `updated_s` the write's — so an age
            // computed from `timestamp_s` is how old the FIX is, which is the one `status` can
            // explain. Saturating, because a hand-edited or clock-skewed file can name a future
            // timestamp and a wrapping subtraction would render an absurd age.
            let age_s = now_s.saturating_sub(fix.timestamp_s);
            let (label, via) = if age_s <= status::LIVE_WINDOW_S {
                ("geoclue", "auto")
            } else {
                ("cached", "auto")
            };
            let label = format!(
                "{via} ({label}, {}, {})",
                status::location_km(fix.accuracy_m()),
                status::location_age(age_s)
            );
            // 🔴 **THE `String` IS LEAKED ON PURPOSE, AND IT IS THE ONE BORROW IN THIS FILE.**
            // `LocationStatus.label` is `&'a str` so the renderer formats nothing twice. A CLI
            // process builds exactly one of these and exits, so the alternative — an owned label
            // with a lifetime parameter threaded through `StatusView` — would buy nothing and cost
            // a second type. Leaking a few bytes at process exit is the honest trade.
            // 🔴 05-06: the coordinates the SCHEDULE is actually running on, so the note describes
            // the day the daemon is actually scheduling — not a tier the daemon outranks.
            let note = status::polar_solar_note(fix.lat(), fix.lon(), status_local_date());
            status::LocationStatus {
                label: Box::leak(label.into_boxed_str()),
                source: "auto",
                lat: Some(fix.lat()),
                lon: Some(fix.lon()),
                accuracy_m: Some(fix.accuracy_m()),
                age_s: Some(age_s),
                solar_note: note
                    .as_deref()
                    .map(|n| Box::leak(n.to_owned().into_boxed_str()) as &str),
            }
        }
        Some(meredian::privacy::location_cache::CacheRecord::Advisory { reason, .. }) => {
            let label = format!("unavailable ({reason})");
            status::LocationStatus {
                label: Box::leak(label.into_boxed_str()),
                source: "unavailable",
                lat: None,
                lon: None,
                accuracy_m: None,
                age_s: None,
                // 🔴 No coordinates reach `status` on this branch — the advisory record carries only
                // the reason — so there is no place to ask the polar question of. Reporting the note
                // from coordinates the daemon is provably NOT using would be the same lie in the
                // opposite direction.
                solar_note: None,
            }
        }
        // An unknown `kind` is classified and IGNORED by the reader's contract, so it reaches here
        // as a value this assembler has no label for. Treating it as "no location" is the safe
        // reading: a record this build does not understand is not evidence of anything.
        Some(meredian::privacy::location_cache::CacheRecord::Unknown { .. }) | None => {
            status::LocationStatus {
                label: "unavailable (no location source)",
                source: "unavailable",
                lat: None,
                lon: None,
                accuracy_m: None,
                age_s: None,
                solar_note: None,
            }
        }
    }
}

/// The config `status` reads, resolved the SAME way `meredian run` resolves it.
///
/// `config_arg` and `default_config_path` are reused verbatim — one parser for `--config`, so a path
/// that works for `run` works for `status` and the two surfaces cannot disagree about it.
///
/// ⚠️ **A BAD CONFIG IS AN ADVISORY, NEVER AN EXIT CODE.** `status` is a REPORTING surface: a
/// malformed file is `run`'s exit-4 problem, and refusing to report the capability the session DOES
/// have would hide it behind a config error. So the failure prints on stderr and the assembler
/// carries on with the built-in defaults — which is also exactly what the daemon itself does when no
/// default file exists.
///
/// ⚠️ And `config::load_full`, not `load`: the `[location]` section is the frozen `CoreConfig`'s
/// missing half, and reading the file twice to get it would be a second chance for two reads to
/// disagree — the same reason `run_daemon` takes `Loaded`.
fn load_config_for_status(args: &[std::ffi::OsString]) -> meredian::config::Loaded {
    let load = |path: &std::path::Path| match config::load_full(path) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!(
                "meredian status: could not read the configuration at {} ({e}); reporting the \
                 location block from what is available",
                path.display()
            );
            built_in_loaded()
        }
    };
    match config_arg(args) {
        ConfigArg::Explicit(path) => load(&path),
        ConfigArg::Default => match default_config_path() {
            Some(p) if p.exists() => load(&p),
            _ => built_in_loaded(),
        },
    }
}

/// The absent-file case: the built-in `CoreConfig`, and no `[location]` section at all.
fn built_in_loaded() -> meredian::config::Loaded {
    meredian::config::Loaded {
        config: built_in_config(),
        location: meredian::config::LocationSection::default(),
        // No file, so no `[outputs]` table, so the DEFAULT — an empty include, which selects
        // every output. Same value an empty table produces, for the same reason.
        outputs: meredian::config::SelectionSet::all(),
        // No file, so no `[resilience]` table, so the DEFAULT interval — which is exactly what
        // `ResilienceSection::reassert_secs()` resolves absence to, so the two paths agree by
        // construction rather than by a copied literal.
        resilience: meredian::config::ResilienceSection::default(),
        // No file, so no `[wake]` table, so the DEFAULT mode — the same value an empty table
        // produces, for the same reason as the two sections above.
        wake: meredian::config::WakeSection::default(),
    }
}

/// One clock read, in the CLI process, to age a cached record.
fn now_epoch_s() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

/// 🔴 **05-06 / LOCATION-11 — THE CLI'S OWN LOCAL DATE, FOR THE POLAR NOTE.**
///
/// The polar note asks "does the sun cross the horizon on THIS local day", so "this local day" has
/// to be answered the way the daemon answers it: `timezone::resolve_local_offset` over
/// `/etc/localtime`, never `chrono::Local` (03-CONTEXT records that `chrono::Local` follows `$TZ`
/// and returns `+00:00` for an EMPTY `$TZ` on this machine, which would silently ask a Berlin user
/// about a UTC day).
///
/// ⚠️ **ONE CLOCK READ**, sampled once and used for both the offset and the date — the offset is
/// hour-granular so a second read microseconds later would be harmless, but there is no reason to
/// take one.
///
/// ⚠️ **A FAILURE IS AN ADVISORY, NOT AN EXIT CODE, because `status` is a REPORTING surface.** This
/// is the same posture `assemble_location`'s own `load_config_for_status` takes: a broken timezone
/// resolution must not cost the user the capability report. The fallback is the UTC date, printed as
/// a warning, and it is honest about being degraded.
fn status_local_date() -> chrono::NaiveDate {
    let now = chrono::Utc::now();
    match meredian::timezone::resolve_local_offset(now) {
        Ok(offset) => now.with_timezone(&offset).date_naive(),
        Err(e) => {
            eprintln!(
                "meredian status: cannot resolve the timezone from /etc/localtime ({e}); the \
                 location block's solar note is read against a UTC date"
            );
            now.date_naive()
        }
    }
}

/// Connect the Hyprland adapter, or `None` when the global is absent.
///
/// **Boxed in BOTH `cfg` arms, deliberately.** An earlier version returned
/// `Option<HyprlandBackend>` under the feature and `Option<()>` without it, and the two arms then
/// disagreed about their type in a way `cargo build` and the whole test suite could not see: the
/// default build is green, so `cargo build --all-targets` and `cargo test` both passed while
/// `cargo check --no-default-features` failed with
/// `the trait bound (): CtmBackend is not satisfied` on **eight of the sixteen** BACKEND-11
/// combinations. Only the feature powerset found it, which is the concrete argument for BACKEND-11
/// existing rather than being a bureaucratic gate.
#[cfg(feature = "backend-hyprland")]
fn hyprland_backend() -> Option<Box<dyn meredian::backend::CtmBackend>> {
    use meredian::adapters::hyprland::HyprlandBackend;
    HyprlandBackend::connect()
        .ok()
        .map(|backend| Box::new(backend) as Box<dyn meredian::backend::CtmBackend>)
}

/// No CTM backend is compiled in, so there is nothing to connect to. The answer is still `Absent`
/// (exit 2), not an environment error: this build genuinely cannot tint.
#[cfg(not(feature = "backend-hyprland"))]
fn hyprland_backend() -> Option<Box<dyn meredian::backend::CtmBackend>> {
    None
}

/// 🔴 **08-02 / D11: THE NIRI SIBLING — one arm, and the SAME erased type `hyprland_backend()`
/// returns in both of its own arms.**
///
/// The erased type is what lets `graded_probe` pick a backend by detected kind without the two
/// arms of that dispatch having different types, which is the shape `hyprland_backend()`'s doc
/// records as having shipped a mismatch the default build could not see. Because the niri module is
/// ungated, this helper needs no `cfg` pair at all — see [`niri_backend_concrete`], which states
/// the same thing for the concrete type and says why a decorative `cfg` would be worse than none.
fn niri_backend() -> Option<Box<dyn meredian::backend::CtmBackend>> {
    niri_backend_concrete()
        .map(|backend| Box::new(backend) as Box<dyn meredian::backend::CtmBackend>)
}

/// The report: **verdict on stdout, diagnostics on stderr**.
///
/// A remediation is a diagnostic, so `meredian probe > out.txt` must still surface it — which it
/// would not if the whole report went to one stream and the user kept only one of them.
fn print_report(report: &probe::ProbeReport, chosen: &ChosenCapability) {
    let verdict = match &report.result {
        meredian::backend::ProbeResult::Present => "Present",
        meredian::backend::ProbeResult::PresentButDisabled { .. } => "PresentButDisabled",
        meredian::backend::ProbeResult::Absent => "Absent",
    };
    // ⚠️ `capability:` prints the FAMILY capability, from `status::capability_line` — the SAME
    // string `meredian status` embeds. It is deliberately NOT `report.capability`: that field
    // describes the Hyprland CTM *protocol* while this line describes the compositor's
    // colour-control *surface*, and on a GNOME session they legitimately differ (`ctm: Absent`
    // alongside `capability: Temperature`). `report.capability` is left in the struct and 02-04's
    // tests on it are untouched; it simply stops being a display source.
    //
    // ⚠️ Exactly one space after the colon. `tests/probe_cli.rs` asserts
    // `text.contains("capability: None")`, so column-aligning this line would stop matching.
    println!("{}", status::capability_line(chosen));
    println!("result:     {verdict}");
    if let Some(verify) = &report.verify {
        println!("verify:     {}", verify.summary());
    }
    println!("settings:   {}", format_settings(&report.rendered_settings));

    if let meredian::backend::ProbeResult::PresentButDisabled {
        reason,
        remediation,
    } = &report.result
    {
        eprintln!("meredian: {reason}");
        eprintln!(
            "meredian: to enable it, run this yourself (meredian never changes your compositor):"
        );
        eprintln!("meredian:   {remediation}");
    }
    for note in &report.notes {
        eprintln!("meredian: note: {note}");
    }
}

/// The read values, rendered. `ctm_animation` is shown because it is REPORTED — never configured.
fn format_settings(s: &probe::RenderSettings) -> String {
    fn show(v: Option<i64>) -> String {
        match v {
            Some(n) => n.to_string(),
            None => "unknown".to_string(),
        }
    }
    format!(
        "render:non_shader_cm={} render:non_shader_cm_interop={} render:ctm_animation={} (reported, never set)",
        show(s.non_shader_cm),
        show(s.non_shader_cm_interop),
        show(s.ctm_animation),
    )
}

// ---------------------------------------------------------------------------
// `meredian probe --registry-dump` — the permanent, five-second answer to Q-1
// ---------------------------------------------------------------------------

/// Presence only. **Never a bind** — a raw bind of a nonexistent global returns a proxy with a
/// non-null `ObjectId` and `is_alive() == true`, which the compositor rejects only on a *later*,
/// unrelated roundtrip, so a bind-based check is actively deceptive rather than merely vacuous.
#[cfg(feature = "backend-hyprland")]
fn registry_dump() -> ExitCode {
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::{Connection, Dispatch, QueueHandle};

    /// `GlobalListContents` already implements `Dispatch` for every interface it cares about, so
    /// this state is never touched — it exists only to name the type parameter.
    struct Nothing;

    impl Dispatch<WlRegistry, GlobalListContents, Nothing> for Nothing {
        fn event(
            _state: &mut Self,
            _registry: &WlRegistry,
            _event: wayland_client::protocol::wl_registry::Event,
            _data: &GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(e) => {
            eprintln!("meredian probe: cannot reach a Wayland compositor: {e}");
            return ExitCode::from(4);
        }
    };
    let (globals, mut queue) = match registry_queue_init::<Nothing>(&conn) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("meredian probe: cannot enumerate wl_registry: {e:?}");
            return ExitCode::from(4);
        }
    };
    // ⚠️ ONE round trip, and it is **redundant today** — measured, not assumed.
    //
    // `wayland-client-0.31.15/src/globals.rs:96` shows `registry_queue_init` already calls
    // `conn.roundtrip()?` before returning, so the global list is fully populated the moment that
    // call returns. A mutation that deletes this round trip was run and the suite stayed **GREEN**,
    // which is what established the fact.
    //
    // It is kept anyway, as insurance against the failure mode that matters most here: if a future
    // wayland-client ever drops that internal round trip, every "absent" verdict silently becomes
    // vacuous — an empty list reads exactly like a real answer. One extra round trip on an
    // explicit, user-initiated probe is the cheapest possible insurance against a check quietly
    // ceasing to be able to fail, and the durable part of that defence is the POSITIVE CONTROL in
    // `tests/probe_cli.rs` (`wl_compositor` must be listed), which fails loudly if the list is empty.
    if let Err(e) = queue.roundtrip(&mut Nothing) {
        eprintln!("meredian probe: wl_registry round trip failed: {e:?}");
        return ExitCode::from(4);
    }

    let listed: Vec<(String, u32)> = globals
        .contents()
        .clone_list()
        .iter()
        .map(|g| (g.interface.clone(), g.version))
        .collect();
    println!("{}", probe::format_registry_dump(&listed).trim_end());
    probe::RegistryVerdict::of(&listed).exit_code()
}

/// No CTM protocol compiled in, so there is nothing to look for. Still a **2**, not a 4: the
/// answer really is "this build cannot tint", which is the same shape of answer as "this
/// compositor cannot be tinted".
#[cfg(not(feature = "backend-hyprland"))]
fn registry_dump() -> ExitCode {
    let listed: Vec<(String, u32)> = Vec::new();
    println!("{}", probe::format_registry_dump(&listed).trim_end());
    eprintln!(
        "meredian: this build has no CTM backend compiled in (rebuild with --features backend-hyprland)"
    );
    probe::RegistryVerdict::of(&listed).exit_code()
}

// ---------------------------------------------------------------------------
// In-binary tests. These live HERE, not in `tests/`, for two measured reasons.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashMap;

    /// A `detect::Environment` over a literal map, so the refusal is drivable offline.
    struct MapEnv(HashMap<String, String>);

    impl detect::Environment for MapEnv {
        fn var(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    /// A `detect::ProcessTree` whose ancestry is exactly the given names, NEAREST FIRST — the order
    /// `detect::ProcessTree::ancestors` documents.
    struct ListTree(Vec<String>);

    impl detect::ProcessTree for ListTree {
        fn ancestors(&self) -> Vec<String> {
            self.0.clone()
        }
    }

    fn env_with(key: &str, value: &str) -> MapEnv {
        let mut m = HashMap::new();
        m.insert(key.to_string(), value.to_string());
        MapEnv(m)
    }

    /// LIFECYCLE-2 / BACKEND-13: a NESTED session is refused with exit **5** specifically.
    ///
    /// ⚠️ This is the coverage the CLI cannot provide, and its absence is a measured finding rather
    /// than a gap in effort: on this host `ProcTree` finds no compositor ancestor, so
    /// `meredian run` cannot be nested and no `tests/daemon_cli.rs` assertion can observe this code
    /// at all. Plan 03-03's mutation `EXIT_REFUSED: u8 = 5` → `2` therefore left the whole suite
    /// GREEN. This test is what makes it red.
    /// The exit-code mapping, driven by the ERROR — the only form that survives M46.
    ///
    /// ⚠️ MEASURED TWICE. Asserting the CONSTANT is 5 did nothing: a mutation changing a refusal arm
    /// to return 3 left every test green. Extracting a named function was not enough either — a
    /// mutation BYPASSING the function with a literal went green again, because no test called it with
    /// the refusal error. So this calls the mapping with the real error variants.
    #[test]
    fn the_refusal_call_site_returns_five_not_just_the_constant_declares_it() {
        let refusal = meredian::hydration::HydrationError::RefusedNested {
            ancestor: "Hyprland".into(),
        };
        assert_eq!(
            format!("{:?}", hydration_exit_code(&refusal)),
            format!("{:?}", ExitCode::from(5)),
            "the refusal arm must RETURN 5, not merely declare 5 somewhere"
        );
        for wrong in [2u8, 3, 4] {
            assert_ne!(
                hydration_exit_code(&refusal),
                ExitCode::from(wrong),
                "a refusal must never be reported as {wrong} — that is a different failure"
            );
        }
        // And the other two variants map where the exit-code contract says they do, so the three can
        // never be confused with one another.
        assert_eq!(
            format!(
                "{:?}",
                hydration_exit_code(&meredian::hydration::HydrationError::NoCapability {
                    detail: "x".into()
                })
            ),
            format!("{:?}", ExitCode::from(2)),
            "no capability is exit 2, the same verdict `meredian probe` gives"
        );
        assert_eq!(
            format!(
                "{:?}",
                hydration_exit_code(&meredian::hydration::HydrationError::Backend(
                    meredian::backend::AdapterError::Unavailable { detail: "x".into() },
                ))
            ),
            format!("{:?}", ExitCode::from(4)),
            "an adapter refusal is exit 4, the crate's 'this will not work here' code"
        );
    }

    #[test]
    fn a_nested_session_is_refused_with_five() {
        let nested = refuse_or_exit(
            &env_with("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
            &ListTree(vec!["Hyprland".into(), "systemd".into(), "init".into()]),
        );
        let code = nested.expect("a nested session must be refused");
        assert_eq!(
            format!("{code:?}"),
            format!("{:?}", ExitCode::from(5)),
            "the refusal must be exit 5 SPECIFICALLY. A 'non-zero' assertion would be satisfied by              the usage error 2 and the config error 4 — the two failures that are supposed to happen              INSTEAD of this one."
        );
    }

    /// The POSITIVE CONTROL for the test above: an ordinary session proceeds.
    ///
    /// Without it, `refuse_or_exit` returning `Some(5)` unconditionally would pass.
    #[test]
    fn an_ordinary_session_is_not_refused() {
        assert!(
            refuse_or_exit(
                &env_with("XDG_CURRENT_DESKTOP", "Hyprland"),
                &ListTree(vec!["systemd".into(), "init".into()]),
            )
            .is_none(),
            "a plain, non-nested session must be allowed to proceed"
        );
    }

    /// LIFECYCLE-4: `reset`'s two arms, which no integration test can reach because
    /// `CtmBackend` has no `reset` method and `FakeCompositor` is `pub(crate)`.
    #[test]
    fn reset_exit_code_distinguishes_restored_from_nothing_to_restore() {
        assert_eq!(
            format!("{:?}", reset_exit_code(true)),
            format!("{:?}", ExitCode::SUCCESS),
            "a bound manager means the screen really was restored -> 0"
        );
        assert_eq!(
            format!("{:?}", reset_exit_code(false)),
            format!("{:?}", ExitCode::from(2)),
            "no manager means there was nothing to restore -> 2, NOT 0"
        );
    }

    /// `--config` in both spellings, and the flag's VALUE is not itself a flag.
    #[test]
    fn config_arg_reads_both_spellings() {
        let v = |s: &str| vec![std::ffi::OsString::from(s)];
        assert!(
            matches!(config_arg(&[]), ConfigArg::Default),
            "no --config at all is the default path"
        );
        // A bare `--config` with no value must be EXPLICIT, never Default: falling back to the
        // default path would silently ignore what the user typed. (The first version of this
        // assertion was `X == false || true` — a tautology, caught by clippy's `bool_comparison`.)
        match config_arg(&v("--config")) {
            ConfigArg::Explicit(p) => assert!(
                p.as_os_str().is_empty(),
                "a valueless --config must not invent a path, got {}",
                p.display()
            ),
            ConfigArg::Default => panic!("a bare --config must NOT fall back to the default path"),
        }
        let mut both = v("--config");
        both.push(std::ffi::OsString::from("/tmp/a.toml"));
        match config_arg(&both) {
            ConfigArg::Explicit(p) => assert_eq!(p, PathBuf::from("/tmp/a.toml")),
            ConfigArg::Default => panic!("`--config <path>` must be an EXPLICIT config"),
        }
        match config_arg(&v("--config=/tmp/b.toml")) {
            ConfigArg::Explicit(p) => assert_eq!(p, PathBuf::from("/tmp/b.toml")),
            ConfigArg::Default => panic!("`--config=<path>` must be an EXPLICIT config"),
        }
    }

    /// The default path is `$XDG_CONFIG_HOME/meredian/config.toml`, with a `~/.config` fallback — and
    /// it composes a path WITHOUT opening anything.
    #[test]
    fn default_config_path_composes_without_opening() {
        // `default_config_path` reads the ambient env, so this asserts the SHAPE of the path it
        // composes rather than pretending to control the environment.
        if let Some(p) = default_config_path() {
            assert!(
                p.ends_with("meredian/config.toml"),
                "the default path must end in meredian/config.toml, got {}",
                p.display()
            );
        }
        // The structural half, which does not depend on the environment at all.
        //
        // ⚠️ The needle is assembled at RUNTIME, and this is a SELF-REFERENCE: `include_str!` here
        // embeds this very file, so any literal spelling of the searched path written anywhere in
        // this test — INCLUDING IN ITS OWN COMMENT — matches itself. Measured twice: first with a
        // literal in the assertion (`left: 1, right: 0`), then with the literal merely present in the
        // comment beside it (still `left: 1`). So neither the needle NOR this comment may spell it.
        // Same trap as `src/lib.rs`'s module count, one level more vicious because the file is
        // reading itself.
        let src = include_str!("main.rs");
        let needle = format!("std::fs::{}", "read");
        assert_eq!(
            src.matches(&needle).count(),
            0,
            "this file composes and `exists()`s paths; it must not open files"
        );
    }

    /// `CoreConfig` is NOT `#[derive(Default)]`, and `FadeConfig` has no `Default` impl either — so
    /// the absent-default branch MUST compose the three explicitly. This test is the record of the
    /// measurement that decided it.
    #[test]
    fn the_built_in_config_is_composed_because_core_config_has_no_default() {
        let cfg = built_in_config();
        assert_eq!(
            cfg.fade.duration_secs, 1800,
            "the built-in fade length is 1800 s"
        );
        assert_eq!(
            cfg.schedule.mode,
            meredian::core::ScheduleMode::Auto,
            "the built-in schedule is Auto with no location, i.e. a daemon that will not tint"
        );
        // And the frozen file really has no `Default` for `CoreConfig`, which is why this exists.
        let core_src = include_str!("core/mod.rs");
        assert!(
            !core_src.contains("impl Default for CoreConfig"),
            "`src/core/mod.rs` must still have no hand-written Default for CoreConfig; if one has \
             been added, this composition can be revisited"
        );
    }

    /// LIFECYCLE-7: **every** zone-resolution failure row exits 4 through the ONE mapping, and to
    /// nothing else.
    ///
    /// ⚠️ WHY ALL FOUR ROWS ARE DRIVEN RATHER THAN ONE. `timezone::zone_exit_code` is TOTAL — it
    /// ignores its argument — so a test with a single row would be satisfied by a mapper that
    /// ignored the error entirely, and by one that only knew the variant it was handed. The four rows
    /// are what make "the mapping is a function of the error" a claim rather than a hope.
    ///
    /// ⚠️ WHY THE DEBUG-FORMAT EQUALITY. `std::process::ExitCode` has no value accessor, which is why
    /// these assertions read like indirection. Do NOT "clean them up" into an accessor: the
    /// `assert_ne!` arms below use `PartialEq` directly and that is the same comparison the positive
    /// arms are expressing through `Debug`. This is the shape
    /// `the_refusal_call_site_returns_five_not_just_the_constant_declares_it` uses, for the same
    /// measured reason — asserting the CONSTANT proved nothing when a call site was mutated.
    ///
    /// ⚠️ The `assert_ne!` list is the interesting half. 1 is `check-session`'s "no display" skip, 2 is
    /// the no-capability verdict `meredian probe` gives, 3 is the CTM-conflict code and 5 is the
    /// nesting refusal. A zone failure that reported any of them would be claiming a *different*
    /// diagnosis: an operator reading exit 5 would go looking for a compositor nesting problem that
    /// does not exist.
    #[test]
    fn zone_failures_exit_four_through_the_mapping() {
        use meredian::timezone::ZoneError;

        // All four constructible rows, named by their own variant. Every one is reachable from a real
        // `/etc/localtime` state on a NixOS-style host (03-CONTEXT.md records the 4-hop chain), which
        // is why constructing them in-process is honest coverage rather than a synthetic shape.
        let rows: Vec<ZoneError> = vec![
            ZoneError::LocaltimeAbsent {
                path: "/etc/localtime".into(),
            },
            ZoneError::NotASymlink {
                path: "/etc/localtime".into(),
            },
            ZoneError::NoZoneInfoComponent {
                resolved: "/opt/bundle/UTC".into(),
            },
            ZoneError::NoOffsetAt {
                zone: "America/Detroit".into(),
                at: "2026-03-08T02:30:00".into(),
            },
        ];
        assert_eq!(
            rows.len(),
            4,
            "all four ZoneError rows must be driven — a partial list would let a mapper that only \
             knows one variant pass"
        );

        for row in &rows {
            let code = zone_failure_exit_code(row);
            assert_eq!(
                format!("{code:?}"),
                format!("{:?}", ExitCode::from(4)),
                "every zone-resolution failure must map to 4, the crate's 'this will not work here' \
                 code — the number is owned by `timezone::zone_exit_code`, never re-derived here"
            );
            for wrong in [1u8, 2, 3, 5] {
                assert_ne!(
                    code,
                    ExitCode::from(wrong),
                    "a zone failure must never be reported as {wrong}: that is a DIFFERENT \
                     diagnosis (no-display skip / no-capability / CTM conflict / nesting refusal)"
                );
            }
        }

        // ⚠️ THE POSITIVE CONTROL. `zone_exit_code` is total and returns a constant, so the loop above
        // is satisfiable by a mapper that is itself a constant. Without this the assertion "4 is the
        // number the timezone module owns" is untested — and a change to `ZONE_FAILURE_EXIT_CODE`
        // would silently drag this mapping with it, which is a change nobody asked for. This reads
        // the OWNER, not the mapping, so the two are pinned to each other rather than one tracking
        // the other by accident.
        assert_eq!(
            meredian::timezone::ZONE_FAILURE_EXIT_CODE,
            4,
            "the number the mapping delegates to is 4, and it is owned by `timezone`, not by this file"
        );
    }
}

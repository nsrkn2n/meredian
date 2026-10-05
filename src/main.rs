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
use meredian::detect;
use meredian::status::{self, ChosenCapability, FamilySignals, StatusView};

const USAGE: &str = "usage: meredian <check-config|probe|status> [args]\n\
                     \n\
                       meredian check-config <path.toml>   parse and validate a config file\n\
                       meredian probe                      graded probe: capability, settings, self-test\n\
                       meredian probe --registry-dump      list wl_registry and report whether\n\
                                                           hyprland_ctm_control_manager_v1 is there\n\
                       meredian status                     report capability, write path and CTM verdict\n";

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
                match config::load(&path) {
                    Ok(_) => {
                        println!("meredian: {} is valid", path.display());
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
// `meredian probe`
// ---------------------------------------------------------------------------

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
    let flags: Vec<String> = args.iter().filter_map(|a| a.to_str().map(str::to_string)).collect();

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

    let (report, conflict) = graded_probe();
    let detection = detect::detect_here();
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
fn graded_probe() -> (probe::ProbeReport, bool) {
    let settings = inspect::HyprctlGetOption::new();
    let monitors = inspect::HyprctlMonitors::new();

    // A `None` backend means the compositor does not expose the CTM protocol at all. That is
    // `ProbeResult::Absent`, i.e. exit 2 — "no capability" is precisely what it is. Reserving 4
    // for a genuine environment/config failure is the whole point of the exit-code contract.
    let (report, conflict) = match hyprland_backend() {
        Some(mut backend) => {
            let report = probe::run_probe(probe::ProbeInput {
                backend: Some(&mut *backend),
                absent_detail: "",
                settings: &settings,
                inspector: &monitors,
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
            let absent = probe::ProbeReport::absent(
                &read,
                "hyprland_ctm_control_manager_v1 is not in this compositor's wl_registry",
            );
            (absent, false)
        }
    };
    (report, conflict)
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
    // The runtime feature gate, handed from the ONE place that knows the cfg keys. `status` is NOT
    // where a `#[cfg]` would go — see `src/status.rs`'s module doc.
    status::chosen_capability(detection.kind, &meredian::backend_gate::compiled_backends(), signals)
}

// ---------------------------------------------------------------------------
// `meredian status` — BACKEND-2's second named reporting surface
// ---------------------------------------------------------------------------

/// A REPORTING surface: it grades nothing, writes nothing, and touches no reconciliation path.
///
/// It reuses [`wayland_env_present`] and [`exit_for`] verbatim rather than re-implementing either,
/// so the two surfaces cannot disagree about whether a broken environment is a missing capability,
/// or about what "no capability" maps to as an exit code.
fn run_status(args: &[std::ffi::OsString]) -> ExitCode {
    // Reject unknown flags first, exactly as `run_probe` does — a bad `--flag` is a usage error
    // (2), never a config error (4).
    let flags: Vec<String> = args.iter().filter_map(|a| a.to_str().map(str::to_string)).collect();
    for flag in &flags {
        if flag != "--help" && flag != "-h" {
            eprintln!("meredian status: unknown flag `{flag}`");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    if flags.iter().any(|f| f == "--help" || f == "-h") {
        println!("usage: meredian status");
        return ExitCode::SUCCESS;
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

    let (report, conflict) = graded_probe();
    let detection = detect::detect_here();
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
        })
    );
    for note in &report.notes {
        eprintln!("meredian: note: {note}");
    }
    exit_for(&report, conflict)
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
    HyprlandBackend::connect().ok().map(|backend| Box::new(backend) as Box<dyn meredian::backend::CtmBackend>)
}

/// No CTM backend is compiled in, so there is nothing to connect to. The answer is still `Absent`
/// (exit 2), not an environment error: this build genuinely cannot tint.
#[cfg(not(feature = "backend-hyprland"))]
fn hyprland_backend() -> Option<Box<dyn meredian::backend::CtmBackend>> {
    None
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

    if let meredian::backend::ProbeResult::PresentButDisabled { reason, remediation } = &report.result {
        eprintln!("meredian: {reason}");
        eprintln!("meredian: to enable it, run this yourself (meredian never changes your compositor):");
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
    eprintln!("meredian: this build has no CTM backend compiled in (rebuild with --features backend-hyprland)");
    probe::RegistryVerdict::of(&listed).exit_code()
}
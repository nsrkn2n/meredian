// Phase 1: hand-rolled arg dispatch supporting exactly `check-config <path>`.
// Phase 3 replaces this with a `clap` derive; the exit-code contract already lives
// in `config::exit_code_for`, so that swap does not touch it.
//
// The binary is a thin shell over the library: config reaches it through
// `meredian::config` (the `use meredian::config;` below), so the module is compiled
// ONCE as part of the lib target and there is no second copy of the schema to drift.

use std::path::PathBuf;
use std::process::ExitCode;

use meredian::config;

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
        _ => {
            eprintln!("usage: meredian check-config <path.toml>");
            ExitCode::from(2)
        }
    }
}
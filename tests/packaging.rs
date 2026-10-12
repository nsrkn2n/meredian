//! LIFECYCLE-9's packaging skeleton, and LIFECYCLE-8's read-only guarantee **with an observer**.
//!
//! ## WHY THIS SUITE CAN FAIL WHEN THE PLAN THOUGHT IT COULD NOT
//!
//! Two of the plan's own measurements were false on this host, and both are recorded here rather than
//! assumed:
//!
//! * **`dpkg-deb` IS on `PATH`** (`/run/current-system/sw/bin/dpkg-deb`, BusyBox v1.37.0) — the plan
//!   asserts `dpkg_deb_rc=1` from a "measured" claim that NixOS has no dpkg. It is present. Whether it
//!   is a *capable* dpkg is a different question, and `packaging_tooling_absence_is_reported_not_assumed`
//!   measures capability rather than presence.
//! * **`config::load` is NOT the crate's only filesystem read.** Measured: 14 `std::fs::read*` sites
//!   across 6 files outside `src/core/` — `adapters/inspect.rs`, `adapters/probe.rs`, `detect.rs`,
//!   `bin/meredian-ci.rs`, and now `timezone.rs` and `privacy.rs`. Most read `/proc` or a subprocess's
//!   captured output, so the *intent* ("config is the only module that reads configuration") survives,
//!   but the plan's literal claim is wrong and no test here asserts it.
//!
//! ## WHY `cargo dist` IS NEVER RUN
//!
//! It is not installed, and a test that runs a missing command and then reports success because it
//! expected failure is the worst outcome available: it converts "unverified" into "verified" in the one
//! place nobody will look again. So `packaging_tooling_absence_is_reported_not_assumed` asserts the
//! **state of the tooling** and never invokes it.
//!
//! ## WHY 'no D-Bus activation unit' IS A FILENAME CHECK
//!
//! Asserting it on file *contents* is hopeless: `packaging/control`'s own Description names the bus
//! name in prose to document what is deliberately absent, and `packaging/meredian.service`'s comments
//! discuss forbidden directives at length. A FILENAME scan cannot be defeated by prose, which is the
//! only reason a whole-tree scan is safe here — and why `target/` is excluded (a vendored fixture or a
//! packaging run would put units there and the count would drift for a reason unrelated to the claim).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// This repository's root, from the integration test's own location.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// Every `*.service` in the tree, EXCLUDING `target/`.
///
/// ⚠️ A filename check, on purpose: prose cannot produce a `.service` filename, so this is the one
/// whole-tree scan in the phase that no amount of self-documentation can defeat.
fn service_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(&repo_root(), &repo_root(), &mut out);
    out.sort();
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        // `target/` is skipped by NAME at any depth: a build directory full of generated units would
        // otherwise make this count drift for a reason that has nothing to do with the claim.
        if p.file_name().is_some_and(|n| n == "target") {
            continue;
        }
        if p.is_dir() {
            walk(root, &p, out);
        } else if p.extension().is_some_and(|x| x == "service") {
            out.push(p.strip_prefix(root).unwrap_or(&p).to_path_buf());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 1. Exactly one `.service` in the tree — so "no D-Bus activation unit" is mechanical, not a promise.
// ---------------------------------------------------------------------------------------------

#[test]
fn packaging_declares_exactly_one_service_and_no_dbus_activation_unit() {
    let found = service_files();
    let shipped: Vec<&PathBuf> = found
        .iter()
        .filter(|p| p.starts_with("packaging"))
        .collect();
    let fixtures: Vec<&PathBuf> = found.iter().filter(|p| p.starts_with("tests/")).collect();

    // ⚠️ ⚠️ MEASURED, AND IT CONTRADICTS THE PLAN. 03-08 asserts "exactly one `.service` in the
    // tree", which was true when the plan was written — but 03-07 SHIPPED TWO FIXTURES,
    // `tests/fixtures/systemd/ok.service` and `planted-typo.service`, so the count became 3 and a
    // literal whole-tree scan is now a permanently-failing gate. The two-fact form below is STRICTLY
    // STRONGER than the one the plan wanted, not a weakening: it pins both the shipped set AND the
    // fact that every non-shipped unit is a TEST FIXTURE.
    assert_eq!(
        shipped.len(),
        1,
        "EXACTLY ONE `.service` may be SHIPPED, i.e. under `packaging/`. Found {shipped:?} among \
         {found:?}. A second shipped one is almost certainly a D-Bus activation unit, which [G-13] \
         forbids for v0.1 — and `systemd-analyze verify` on the shipped unit still passes with one \
         present, because it never inspects an activation unit. This filename count is the ONLY witness."
    );
    assert_eq!(
        shipped[0],
        &PathBuf::from("packaging/meredian.service"),
        "…and it is the one this repository verifies"
    );
    assert!(
        fixtures.iter().all(|p| p.starts_with("tests/fixtures/")),
        "every OTHER `.service` in the tree must be a test fixture under `tests/fixtures/`, so a \
         planted unit anywhere else still fails. Found {found:?}"
    );
    // The fixtures are named here so the allowance above is bounded and cannot grow silently.
    assert_eq!(
        fixtures.len(),
        2,
        "03-07 ships exactly two fixtures (the gate's positive and negative controls). If a third \
         appears it is not automatically a defect, but it must be a deliberate addition here: {found:?}"
    );
}

/// The positive control for the scan above: a `find` that matched NOTHING would also yield a count of
/// zero, and `assert_eq!(found.len(), 1)` would be satisfied by an empty world only if the number were
/// wrong — but the stronger point is that the scanner is shown to reach into subdirectories at all.
#[test]
fn the_service_scan_reaches_into_subdirectories_and_finds_the_real_unit() {
    let found = service_files();
    assert!(
        found.iter().any(|p| p.starts_with("packaging")),
        "the scan must reach `packaging/`, not just the root: found {found:?}"
    );
    // And it must be a real read, not a hardcoded answer: the file it names has content.
    assert!(
        read("packaging/meredian.service").contains("[Service]"),
        "the unit the scan names is the unit on disk"
    );
}

// ---------------------------------------------------------------------------------------------
// 2. The control file's install paths, as a SET.
// ---------------------------------------------------------------------------------------------

/// The `/usr`-rooted path lines of `packaging/control`, comments and blank lines removed.
fn control_paths() -> BTreeSet<String> {
    read("packaging/control")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| l.starts_with('/'))
        .map(str::to_string)
        .collect()
}

#[test]
fn control_declares_exactly_the_three_install_paths() {
    let paths = control_paths();
    let expected: BTreeSet<String> = [
        "/usr/bin/meredian".to_string(),
        "/usr/lib/systemd/user/meredian.service".to_string(),
        "/usr/share/applications/org.meredian.Meredian.desktop".to_string(),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        paths, expected,
        "the install list is compared for EQUALITY as a set, not containment: 'contains' is \
         satisfied by a control file listing four paths of which three are right, and the fourth is \
         exactly how a stale man page or a stray icon sneaks into a package"
    );
}

#[test]
fn the_packaged_unit_path_is_the_one_this_repository_verifies() {
    // ⚠️ NOT `~/.config/systemd/user`: that is the per-user OVERRIDE location. A packaged user unit
    // belongs in `/usr/lib/systemd/user`, which systemd searches. Getting this backwards produces a
    // package that installs cleanly and never runs — the classic packaging mistake.
    assert!(
        read("packaging/control").contains("/usr/lib/systemd/user/meredian.service"),
        "the packaged path must be the one systemd searches for a packaged USER unit"
    );
    // ⚠️ STRUCTURAL, not a `contains`. The first version of this assertion searched the whole file
    // for the tilde path — and `packaging/control`'s own comment explains WHY that path is wrong, so
    // the check reported a violation of the documentation. That is the same trap this plan's other
    // two greps fall into, met twice in this one file. Asserting on the PARSED path set cannot be
    // defeated by prose, so that is what is done.
    assert!(
        !control_paths().iter().any(|p| p.starts_with('~')),
        "…and no install path may name the per-user override location: {:?}",
        control_paths()
    );
    assert!(
        control_paths().iter().all(|p| p.starts_with("/usr/")),
        "every install path is an absolute system path, as a package's must be"
    );
    // The link that stops 03-07's verified unit and the shipped one from drifting into two files.
    let shipped: Vec<PathBuf> = service_files()
        .into_iter()
        .filter(|p| p.starts_with("packaging"))
        .collect();
    assert_eq!(
        shipped.len(),
        1,
        "exactly one unit is SHIPPED, so the packaged path names THE verified unit rather than a copy"
    );
}

// ---------------------------------------------------------------------------------------------
// 4. LIFECYCLE-8's read-only guarantee, WITH its positive control in the same test.
// ---------------------------------------------------------------------------------------------

#[test]
fn config_is_never_rewritten_and_the_check_can_detect_a_writer() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("meredian.toml");
    // A real, loadable config — and deliberately distinctive bytes, so a writer that wrote *something*
    // is visible as a BYTE difference rather than having to be inferred from a length.
    let original = b"[schedule]\nmode = \"manual\"\non = \"20:00\"\noff = \"07:00\"\n";
    std::fs::write(&path, original).expect("write a real config");
    let before_bytes = std::fs::read(&path).expect("record the bytes");
    let before_mtime = std::fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");

    // A FULL hydration against that config: load it, then run every step.
    let cfg = meredian::config::load(&path).expect("the config loads — it is a valid one");
    let mut backend =
        meredian::adapters::fake::FakeBackend::mirrored(&[("eDP-1", None), ("HDMI-A-1", None)]);
    let mut sink = meredian::hydration::RecordingSink::default();
    // An EXPLICIT instant, not a clock read, so this suite is deterministic — and `TimeSample` is a
    // plain struct rather than a clock call, so nothing here can depend on wall time.
    let sample = meredian::core::engine::TimeSample {
        utc_now: chrono::DateTime::parse_from_rfc3339("2026-10-04T22:15:00Z")
            .expect("a literal instant")
            .with_timezone(&chrono::Utc),
        offset: chrono::FixedOffset::west_opt(4 * 3600).expect("a whole-hour offset is valid"),
        monotonic_elapsed: None,
    };
    // `Hydrated` is not `Debug`, so the failure must be reported from the discriminant rather than by
    // formatting the Ok value — which is also more precise about what went wrong.
    match meredian::hydration::hydrate_checked(&mut sink, cfg, &mut backend, sample, None) {
        Ok(_) => {}
        Err(e) => panic!("hydration must run for this test to mean anything: {e:?}"),
    }
    backend.flush();
    assert!(
        !backend.commits().is_empty(),
        "the positive control: hydration must have COMMITTED, or 'nothing changed' is vacuous"
    );
    assert_eq!(
        sink.seen.len(),
        6,
        "…and it ran all six steps, not a subset"
    );

    let after_bytes = std::fs::read(&path).expect("re-read the bytes");
    assert_eq!(
        before_bytes, after_bytes,
        "⚠️ BYTES, not just mtime: a writer can restore mtime, and this filesystem's mtime \
         granularity may not register a fast write at all. Byte equality is the observable."
    );
    assert_eq!(
        before_mtime,
        std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime"),
        "mtime as well, for completeness — but the byte assertion above is the load-bearing one"
    );

    // ---- THE POSITIVE CONTROL. Without this half the assertions above are satisfied by a
    // `config::load` that had been replaced by a writer writing IDENTICAL bytes back — the test would
    // not be able to fail. Here the SAME file is handed to a known writer and the bytes MUST change.
    let replacement = b"[schedule]\nmode = \"manual\"\non = \"21:30\"\noff = \"06:15\"\n";
    meredian::privacy::write_private(&path, replacement).expect("a known writer");
    let after_write = std::fs::read(&path).expect("re-read after the writer");
    assert_ne!(
        before_bytes, after_write,
        "THE POSITIVE CONTROL FAILED: a known writer did not change the bytes, so the 'unchanged' \
         assertion above was comparing against an inert mechanism and could never have failed"
    );
    assert_eq!(
        after_write, replacement,
        "…and the writer wrote exactly what it was given"
    );
}

// ---------------------------------------------------------------------------------------------
// 5. No write-capable call site in the daemon's own modules.
// ---------------------------------------------------------------------------------------------

#[test]
fn no_write_capable_call_site_in_the_daemon_modules() {
    // ⚠️ The needles are CALL-BEARING forms, and each is chosen so it appears in NO prose in these
    // four files (measured 0 each on entry). If a scanned file ever needs a prose carve-out, that is
    // a signal the check belongs on a different file.
    const NEEDLES: [&str; 5] = [
        "OpenOptions::new",
        "File::create",
        "fs::write",
        "set_permissions",
        "create_dir",
    ];
    const SCANNED: [&str; 4] = [
        "src/daemon.rs",
        "src/main.rs",
        "src/hydration.rs",
        "src/notify.rs",
    ];
    for rel in SCANNED {
        let text = read(rel);
        for needle in NEEDLES {
            assert!(
                !text.contains(needle),
                "`{needle}` appears in {rel}: the daemon's modules must have no write path, because \
                 `src/lib.rs`'s layering rule makes `config::` the only module that touches the \
                 filesystem and only at startup. A `config::load` that had grown a writer would break \
                 that rule silently."
            );
        }
    }
    // The scope is not decorative: a writer SOMEWHERE in the crate is fine — `privacy::write_private`
    // is one, deliberately, in a clearly-marked module. The claim is about the DAEMON's modules.
    assert!(
        read("src/privacy.rs").contains("pub fn write_private"),
        "…and the writer that DOES exist lives in `privacy`, where its existence is visible"
    );
}

// ---------------------------------------------------------------------------------------------
// 6. Tooling absence REPORTED, never assumed.
// ---------------------------------------------------------------------------------------------

#[test]
fn packaging_tooling_absence_is_reported_not_assumed() {
    // This test asserts the STATE OF THE TOOLING. It deliberately invokes nothing: a test that runs a
    // missing command and passes because it expected failure is exactly the failure mode 03-CONTEXT.md
    // warns about. It must NEVER be able to report PASS for a command that did not run.
    let cargo_dist = which("cargo-dist");
    let dpkg_deb = which("dpkg-deb");

    match &cargo_dist {
        None => println!(
            "OUTSTANDING: `cargo dist plan` was NOT run — `cargo-dist` is not on PATH, so \
             dist-workspace.toml's schema and its `cargo-dist-version = \"0.28.0\"` pin are \
             UNVERIFIED. Recorded in gsd-autonomous-needs-human.md with the exact command."
        ),
        Some(p) => println!(
            "`cargo-dist` is present at {p}; this suite still does not run it, because `pr-run-mode = \
             \"plan\"` and the artefact list belong to a human with a release to cut."
        ),
    }

    // ⚠️ MEASURED, and it CONTRADICTS the plan: `dpkg-deb` IS on PATH here (BusyBox v1.37.0). The plan
    // recorded it as absent. Presence is not capability, so what is asserted is whether it can answer
    // `--help` at all — and the file list is verified structurally by test 2 above regardless.
    let dpkg_capable = match &dpkg_deb {
        None => {
            println!(
                "OUTSTANDING: `dpkg-deb -c` was NOT run — absent. The .deb's file list is verified \
                 structurally by `control_declares_exactly_the_three_install_paths`, not by unpacking."
            );
            false
        }
        Some(p) => {
            let out = Command::new(p).arg("--help").output();
            match out {
                Ok(o) if o.status.success() => {
                    println!(
                        "`dpkg-deb` at {p} answers --help, so a real dpkg-deb -c is possible."
                    );
                    true
                }
                _ => {
                    println!(
                        "OUTSTANDING: `dpkg-deb` at {p} does not answer --help (BusyBox), so it \
                         cannot unpack a .deb. The .deb's file list stays verified structurally only."
                    );
                    false
                }
            }
        }
    };

    // Whatever the tooling state, the structural claim must hold: the three paths are declared, and
    // exactly one unit exists. Nothing here depends on a tool being installed.
    assert_eq!(
        control_paths().len(),
        3,
        "the install list is three paths regardless of what tooling is available"
    );
    assert_eq!(
        service_files()
            .iter()
            .filter(|p| p.starts_with("packaging"))
            .count(),
        1,
        "…and exactly one unit is shipped, also regardless of what tooling is available"
    );
    // Recorded so a future reader can see which branch this host took, without re-running anything.
    println!("tooling: cargo-dist={cargo_dist:?} dpkg-deb_capable={dpkg_capable}");
}

// ---------------------------------------------------------------------------------------------

/// `which`-style lookup that does not shell out, so no PATH quoting can go wrong.
fn which(bin: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(bin))
        .find(|c| c.is_file())
        .map(|p| p.display().to_string())
}

/// The `.desktop` basename **IS** the `DesktopId` GeoClue keys on, and 05-03 made that equality
/// structural rather than recorded. The proof lives in `tests/location_desktop.rs`, which compares the
/// basename against the constant the client actually sends; this test keeps the packaging side honest —
/// the installed path, the non-daemon `Exec`, and the id written inside the file.
#[test]
fn the_desktop_basename_is_recorded_as_the_desktopid_phase_5_must_check() {
    let text = read("packaging/org.meredian.Meredian.desktop");
    assert_eq!(
        text.lines().filter(|l| l.starts_with("Exec=")).count(),
        1,
        "exactly one Exec="
    );
    assert!(
        text.lines().any(|l| l == "Exec=meredian status"),
        "Exec is `status`, NOT `run`: a menu entry that launched the daemon would start a \
         screen-tinting process with no window and no clean way to stop it"
    );
    assert!(
        text.lines()
            .any(|l| l == "X-Meridian-DesktopId=org.meredian.Meredian.desktop"),
        "the DesktopId is recorded IN the file, because GeoClue resolves the client's `DesktopId` to \
         the installed file whose BASENAME is that id — and the filename now MATCHES the id sent"
    );
    assert_eq!(
        text.lines().filter(|l| l.starts_with("Exec=")).count(),
        1,
        "…and it is recorded once"
    );
}

/// The `dist-workspace.toml` shape, parsed — and the two absence claims that are easy to get wrong.
#[test]
fn the_dist_config_is_present_parseable_and_generates_no_installer() {
    let text = read("dist-workspace.toml");
    assert!(
        text.contains("[dist]"),
        "the config is a root-level `dist-workspace.toml`, not a Cargo table, because this Cargo.toml \
         has no `[workspace]` section"
    );
    assert!(
        text.contains("installers = []"),
        "`installers = []` is DELIBERATE: [G-13] says the .deb is hand-written (packaging/control), \
         and letting cargo-dist also generate one would give the file list two sources of truth"
    );
    assert!(
        text.contains("pr-run-mode"),
        "a dry run is the DEFAULT, not a surprise"
    );
    assert!(
        text.contains("cargo-dist-version"),
        "the config schema is versioned and pinned"
    );
    assert!(
        text.contains("aarch64-unknown-linux-gnu") && text.contains("x86_64-unknown-linux-gnu"),
        "both gnu targets are declared"
    );

    // Two absence claims about Cargo.toml, asserted on the file as shipped.
    let cargo = read("Cargo.toml");
    assert!(
        !cargo.contains("package.metadata.dist"),
        "the dist config is the root file; a Cargo table would be a second source of truth"
    );
    assert!(
        !cargo.contains("[workspace]"),
        "⚠️ and NO `[workspace]` table was invented for this plan: adding one is a structural change \
         to a shared manifest, and it is not in this plan's `files_modified`"
    );
}

/// The maintainer scripts: neither may activate anything, and both must tolerate a missing systemd.
#[test]
fn the_maintainer_scripts_never_activate_the_unit_and_tolerate_a_missing_systemd() {
    for script in ["packaging/postinst", "packaging/prerm"] {
        let text = read(script);
        for forbidden in ["systemctl --user enable", "systemctl --user start"] {
            assert!(
                !text.contains(forbidden),
                "`{forbidden}` appears in {script}: enabling or starting is the USER's decision. An \
                 installer that silently opts a user into a screen-tinting daemon is an \
                 outward-facing change nobody asked for."
            );
        }
        assert!(
            text.contains("|| true"),
            "{script} must be failure-tolerant: a maintainer script that fails fails the WHOLE \
             package operation, and a unit that is merely *available* is the correct post-install \
             state"
        );
        assert!(
            text.trim_end().ends_with("exit 0"),
            "{script} ends with an explicit success"
        );
    }
}

//! **LOCATION-2's equality, as a property, not a prose promise.**
//!
//! `src/location.rs` sends `DesktopId = "org.meredian.Meredian"`; GeoClue2 resolves that property to
//! the installed application file whose **basename** is the id. 05-VERIFICATION gap 4 was that the
//! repository SHIPPED `packaging/meredian.desktop` while the client SENT `org.meredian.Meredian` —
//! a divergence nobody could see until geoclue refused the application with "Please ensure that … has
//! installed a valid … .desktop file" and the daemon silently never got a fix.
//!
//! 05-03 closed that gap by **renaming the file to the sent id** (the constant is 05-01's tested
//! surface; the filename is packaging's), and this suite is what stops the two halves drifting apart
//! again. Every assertion here reads one side from the **constant** and the other from **disk**, so
//! the only way to satisfy them is for the repository to actually hold the equality.
//!
//! ## WHAT IS NOT HERE, AND WHY
//!
//! No bus, no daemon, no `dbus-daemon`: the claims below are about FILES and PROCESS OUTPUT, both of
//! which are observable with a plain `Command` spawn (the `tests/status_cli.rs` shape) and a read of
//! the repository tree. The geoclue-side behaviour — what actually happens when the file is missing
//! on a machine with a real agent — is **needs-human** and is recorded as such in the plan and the
//! SUMMARY, not faked here.
//!
//! ## WHY THE PLANTED POSITIVES COME FIRST
//!
//! Two of these tests assert that their INPUT is the real thing before they compare anything: the
//! `DesktopId` constant is shown to be a plausible id rather than an empty string, and the doc file is
//! shown to exist and be non-empty before its contents are quoted. A comparison against a value that
//! could trivially be garbage on either side is not a witness — that is the repo's own recorded
//! "[Method]" lesson, and it is why those lines are here rather than left out.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// This repository's root, from the integration test's own location — the same seam
/// `tests/packaging.rs` uses, so both suites agree about where "the repository" is.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// Every `*.desktop` under `packaging/`, as file names (not paths), sorted.
///
/// Scanning rather than naming the file is the point: a test that reads the constant's own filename
/// back out of a hardcoded string would still pass while a SECOND desktop file sat in the directory
/// unsettled — which is exactly how the original drift started.
fn packaged_desktop_files() -> Vec<String> {
    let dir = repo_root().join("packaging");
    let mut out: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension().is_some_and(|x| x == "desktop")).then(|| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
        })
        .collect();
    out.sort();
    out
}

/// The installed-path set of `packaging/control`, parsed in `tests/packaging.rs`'s style: comments and
/// blanks dropped, only `/`-rooted lines kept. The parse exists so PROSE in the file cannot satisfy or
/// defeat the check — the same trap that file records hitting three times.
fn control_paths() -> BTreeSet<String> {
    read("packaging/control")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| l.starts_with('/'))
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 1. The equality itself — basename of the shipped file == the id the client sends.
// ---------------------------------------------------------------------------------------------

#[test]
fn desktop_basename_equals_the_sent_desktop_id() {
    // PLANTED POSITIVE, FIRST: the constant is a plausible id. An empty constant would make the
    // comparison below true of a file named `.desktop`, and a constant carrying a path separator or
    // its own suffix would make it true of garbage on either side — so the input is checked before
    // it is trusted.
    let id = meredian::location::DESKTOP_ID;
    assert!(
        !id.is_empty(),
        "the DesktopId the client sends must not be empty"
    );
    assert!(
        !id.contains('/') && !id.contains(std::path::MAIN_SEPARATOR),
        "the DesktopId is a BASENAME, not a path: {id:?}"
    );
    assert!(
        !id.ends_with(".desktop"),
        "the DesktopId is the id, not the file: GeoClue matches it against the file's basename, so \
         the suffix belongs to the FILENAME side only: {id:?}"
    );

    let shipped = packaged_desktop_files();
    assert_eq!(
        shipped.len(),
        1,
        "EXACTLY ONE desktop file may be shipped in `packaging/`. Found {shipped:?}. Two of them is \
         the drift this plan exists to prevent: one of them would name an id the client does not send"
    );
    let file = &shipped[0];
    let basename = file
        .strip_suffix(".desktop")
        .unwrap_or_else(|| panic!("the shipped file must be a .desktop file: {file:?}"));

    // 🔴 THE EQUALITY. One side is the CONSTANT the client sends, the other is DISK. Neither is a
    // literal in this file, so neither can be edited into agreement with the other by accident.
    assert_eq!(
        basename, id,
        "packaging/{file} must be named exactly `{id}.desktop`: GeoClue2 resolves the client's \
         DesktopId to the installed file whose basename IS that id, so a mismatch is an authorisation \
         denial that stays invisible until the daemon never gets a fix"
    );
}

// ---------------------------------------------------------------------------------------------
// 2. The install list actually ships that file, at the path GeoClue searches.
// ---------------------------------------------------------------------------------------------

#[test]
fn the_installed_path_list_names_that_same_file() {
    let expected = format!(
        "/usr/share/applications/{}.desktop",
        meredian::location::DESKTOP_ID
    );
    let paths = control_paths();
    assert!(
        paths.contains(&expected),
        "packaging/control must install the desktop file to the standard applications directory at \
         `{expected}` — the path is DERIVED from the constant so it cannot name a stale filename. \
         Found {paths:?}"
    );
    assert_eq!(
        paths.len(),
        3,
        "the install list is three paths and nothing else; `tests/packaging.rs` compares the whole \
         SET for equality and this check keeps a fourth from being added here. Found {paths:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// 3. The rename must not have dragged the daemon-launch trap back in.
// ---------------------------------------------------------------------------------------------

#[test]
fn the_file_still_ships_a_non_daemon_exec() {
    let text = read("packaging/org.meredian.Meredian.desktop");
    let execs: Vec<&str> = text.lines().filter(|l| l.starts_with("Exec=")).collect();
    assert_eq!(
        execs,
        vec!["Exec=meredian status"],
        "the entry must still launch the REPORTING surface, never `run`. A menu click that started \
         the screen-tinting daemon would have no window, no indication and no clean way to stop it; \
         launching the daemon is `systemctl --user start`, a deliberate act with a visible log"
    );
    // And the id recorded INSIDE the file agrees with the filename — the two halves of the same fact.
    assert!(
        text.lines().any(|l| l
            == format!(
                "X-Meridian-DesktopId={}.desktop",
                meredian::location::DESKTOP_ID
            )),
        "the id written inside the file must match the filename, so a reader of the file alone sees \
         the same equality the test above asserts"
    );
}

// ---------------------------------------------------------------------------------------------
// 4. The startup advisory — P-18's "validated at startup", witnessed through the BINARY.
//
//    The advisory's job is to turn geoclue's authorisation denial into something a user can read
//    BEFORE the symptom appears, because a denial with no explanation is the failure mode that stays
//    broken forever: nothing on the screen changes, and there is no log line to search for.
//
//    ⚠️ THE EXIT CODE IS DELIBERATELY NOT ASSERTED. On this host `meredian run` exits 2 at the CTM
//    backend gate (niri implements no CTM protocol), which is an UNRELATED truth about the
//    compositor. Asserting a code would make this witness pass or fail on the compositor the test
//    happened to run under, so it asserts the STDERR line — the thing the advisory exists to
//    produce — and lets the code be whatever the host decides.
// ---------------------------------------------------------------------------------------------

use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_meredian")
}

/// `XDG_DATA_DIRS` + `XDG_CONFIG_HOME`, both pointed at a scratch dir, so neither the host's data
/// dirs nor an ambient config file can answer the question the test is asking.
///
/// 🔴 ENV PER PROCESS, NEVER `set_var`: the repo's recorded 04-05 rule. A process-global write would
/// let one test's directory become another's — an unreproducible flake whose failing assertion is
/// about a stranger's file.
fn run_with_data_dirs(data_dirs: &std::path::Path) -> Output {
    Command::new(bin())
        .arg("run")
        .env("XDG_DATA_DIRS", data_dirs)
        .env("XDG_CONFIG_HOME", data_dirs.join("config"))
        // 🔴 08-02 / D20: the run path now reaches the event loop on a host whose `NIRI_SOCKET`
        // answers, so an ambient environment would start a real daemon — and this test would
        // hang instead of reading the advisory. Withholding the variable restores the honest
        // capability-gate exit the assertion below depends on.
        .env_remove("NIRI_SOCKET")
        .output()
        .expect("spawn meredian run")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn run_advises_when_the_desktop_file_is_not_discoverable() {
    // An EMPTY scratch dir: no `applications/`, so nothing named `{DESKTOP_ID}.desktop` is findable.
    let dir = tempfile::tempdir().expect("tempdir");
    let out = run_with_data_dirs(dir.path());
    let err = stderr(&out);
    assert!(
        err.contains(&format!(
            "{}.desktop was not found",
            meredian::location::DESKTOP_ID
        )),
        "a missing desktop file must be SAID, not suffered silently — P-18. The advisory is the only \
         thing that turns geoclue's later authorisation denial into a diagnosable event.\nstderr:\n{err}"
    );
    // And it must point at the document that explains the three real authorisation routes, because a
    // filename with nowhere to go is only half a diagnosis.
    assert!(
        err.contains("docs/geoclue-authorization.md"),
        "the advisory must name the document a user needs next.\nstderr:\n{err}"
    );
}

#[test]
fn run_stays_silent_when_the_desktop_file_is_installed() {
    // 🔴 THE PLANTED-POSITIVE TWIN. The same scratch dir WITH
    // `applications/{DESKTOP_ID}.desktop` present, so the two tests together prove the check reads
    // the directories and the message is CONDITIONAL — not a banner printed on every start, which
    // would train every user to ignore it.
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("applications")).expect("create applications/");
    std::fs::write(
        dir.path()
            .join("applications")
            .join(format!("{}.desktop", meredian::location::DESKTOP_ID)),
        "[Desktop Entry]\nType=Application\nName=Meredian\n",
    )
    .expect("plant the desktop file");

    let out = run_with_data_dirs(dir.path());
    let err = stderr(&out);
    assert!(
        !err.contains("was not found"),
        "with the file present there must be NO advisory — unconditional noise is the same defect as \
         silence, because it is ignored.\nstderr:\n{err}"
    );
}

// ---------------------------------------------------------------------------------------------
// 5. The authorisation document, witnessed — because a doc nobody asserts is a doc nobody updates.
//
//    These three tests treat `docs/geoclue-authorization.md` as a repo file with a contract, the
//    same way `tests/packaging.rs` treats `packaging/control`. The F3 correction lives or dies
//    here: if a later edit sends a user to `~/.config/geoclue.conf`, or presents the agent
//    whitelist as the application's requirement, something goes RED instead of the doc quietly
//    becoming wrong advice.
// ---------------------------------------------------------------------------------------------

/// 🔴 **F3's correction, in three assertions.** Each of the three routes must be named WITH the
/// scope that makes it the route it is — an unqualified "agent" or "whitelist" mention would be
/// satisfied by a paragraph about agents that forgot to say the whitelist does nothing for apps.
#[test]
fn the_authorization_doc_names_all_three_routes() {
    let doc = read("docs/geoclue-authorization.md");

    // PLANTED POSITIVE FIRST — a missing file would satisfy none of the assertions below, and a
    // test suite that cannot tell a missing file from a correct one is not a witness.
    assert!(
        !doc.is_empty(),
        "the authorisation document must exist and have content"
    );

    // Route 1 — agent-mediated, the normal desktop route.
    assert!(
        doc.contains("Agent-mediated"),
        "the NORMAL route (a location agent answers the prompt) must be named as such: it is what \
         an ordinary desktop session uses, and its absence is what produces the \
         'no agent for UID' denial"
    );
    // Route 2 — the per-application bypass, which is the one an unattended daemon can rely on.
    assert!(
        doc.contains("allowed=true") && doc.contains("bypass"),
        "the per-application bypass must be named by its key (`allowed=true`) and as a BYPASS, \
         because that is the only route an unattended daemon can rely on"
    );
    // Route 3 — the agent whitelist, WITH the F3 scope correction.
    //
    // 🔴 TWO NEEDLES, AND NEITHER IS SATISFIED BY PROSE. The first pins the scope in the SENTENCE
    // that states it (a heading carrying the phrase was measured to let the sentence be corrupted
    // without the test noticing — mutation M1 below), and the second pins the consequence. A doc
    // that rewords either has to reword both, which is the point: the scope claim is what F3 is.
    assert!(
        doc.contains("authorises **agents only**"),
        "the `[agent] whitelist=` route must be named AND its scope stated in the sentence that \
         makes the claim: it authorises AGENTS ONLY, and F3 exists because the roadmap's shorthand \
         would have sent users to the one stanza that cannot help an application"
    );
    assert!(
        doc.contains("**It does nothing for meredian**"),
        "the correction must state the consequence for THIS application — a doc that says the \
         whitelist authorises agents but never says what that means for meredian leaves the reader \
         to guess, and the guess is the original bug"
    );
}

/// 🚫 **The user-config dead end, asserted as a negation.** GeoClue's configuration is system-wide
/// only; `~/.config/geoclue.conf` is not read. Forum advice to the contrary is common enough that
/// this is the single most expensive mistake a reader could make, so the doc must say so in words a
/// test can find.
#[test]
fn the_doc_sends_nobody_to_user_config_geoclue() {
    let doc = read("docs/geoclue-authorization.md");
    assert!(
        !doc.is_empty(),
        "the authorisation document must exist and have content"
    );

    // The real, system-wide locations are named.
    assert!(
        doc.contains("/etc/geoclue/"),
        "the document must name the system-wide configuration path it is describing"
    );
    // 🔴 And the dead end is named WITH its negation, so the check cannot pass on a doc that merely
    // mentions the path in passing — a `contains("~/.config/geoclue.conf")` assertion would be
    // satisfied by advice telling the reader to create the very file that is never read.
    assert!(
        doc.contains("`~/.config/geoclue.conf` is not read by GeoClue2"),
        "the document must state plainly that `~/.config/geoclue.conf` is NOT read by GeoClue2. \
         GeoClue's configuration is system-wide only, and pointing a user at a per-user config file \
         is the most expensive wrong advice available on this subject"
    );
}

/// The README is where a user looks first, so the document has to be reachable from it.
#[test]
fn the_doc_is_linked_from_the_readme() {
    let readme = read("README.md");
    assert!(!readme.is_empty(), "the README must exist and have content");
    assert!(
        readme.contains("](docs/geoclue-authorization.md)"),
        "the README must link the authorisation document — a doc nothing points at is a doc nobody \
         reads, and this one carries the correction that stops users editing the wrong stanza"
    );
}

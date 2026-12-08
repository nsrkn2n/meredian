//! LIFECYCLE-7: the timezone is resolved from the FILESYSTEM, not from `$TZ`.
//!
//! ## WHY THE PROCESS-LOCAL TYPE IS NOT THE ORACLE — MEASURED, IN CHILD PROCESSES
//!
//! On this host, whose `/etc/localtime` resolves to `America/Detroit`:
//!
//! | child process environment | its offset |
//! |---|---|
//! | `TZ` unset | `-04:00` (correct) |
//! | `TZ=Asia/Tokyo` | **`+09:00` — followed `$TZ`** |
//! | `TZ=UTC` | **`+00:00` — followed `$TZ`** |
//! | `TZ=America/Los_Angeles` | **`-07:00` — followed `$TZ`** |
//! | **`TZ=` (empty)** | **`+00:00` — silently UTC** |
//!
//! LIFECYCLE-7 requires the offset from the system's configured zone, NOT the environment. An oracle that
//! follows `$TZ` runs the daemon on UTC whenever something exports an empty `TZ` — and **`$TZ` is unset
//! on this host**, which is the condition the requirement exists for. So the process-local type is used
//! here ONLY as a cross-check in the one test where that is legitimate, never as a source.
//!
//! ⚠️ **AND THE IN-PROCESS FORM CANNOT DEMONSTRATE ANY OF THAT.** Measured: setting `TZ` inside a running
//! process does **not** move that process's offset — the value is resolved once and cached, so an
//! in-process test that "sets `TZ` and checks" passes while proving nothing. Every `$TZ` row above was
//! produced by a **child process**, which is the only instrument that can exercise the independence.
//!
//! ## WHY A NAIVE SPLIT IS FORBIDDEN
//!
//! `"…".split("zoneinfo/").last()` returns **the whole original string** when there is no match, rather
//! than failing. Measured on this host:
//!
//! ```text
//! "/etc/localtime".split("zoneinfo/").last()  ->  Some("/etc/localtime")
//! "/usr/lib/tz/UTC".split("zoneinfo/").last() ->  Some("/usr/lib/tz/UTC")
//! ```
//!
//! So an implementation that splits and then falls back to UTC converts an unrecognised layout into a
//! confidently WRONG tint — on a Detroit machine the screen would warm at 22:00 instead of 18:00 with
//! nothing in the journal. **The match is REQUIRED and its absence is a named error.**
//!
//! ## THE CHAIN ON THIS HOST IS FOUR HOPS, and `/usr/share/zoneinfo` DOES NOT EXIST
//!
//! ```text
//! /etc/localtime          -> /etc/zoneinfo/America/Detroit
//! /etc/zoneinfo           -> /etc/static/zoneinfo
//! /etc/static/zoneinfo    -> /nix/store/n8fq…-tzdata-2026d/share/zoneinfo
//! ```
//!
//! (plus `/etc/static` itself, which is a real link). MEASURED: `ls -d /usr/share/zoneinfo` → **No such
//! file or directory**. So that path must never be hardcoded, and a single read-plus-split happens to
//! work here only because the FIRST hop already contains `zoneinfo/` — which is luck, not design. The
//! resolver walks the chain to a real file and requires the match.

use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, NaiveDateTime, Offset as _, TimeZone as _, Utc};
use chrono_tz::Tz;

/// The four ways this can fail, as FOUR DISTINCT outcomes.
///
/// ⚠️ They must not collapse into one, and **NONE may fall back to UTC**. A fallback is the "silently
/// wrong answer" trap wearing a different hat: it turns an unresolvable layout into a confidently wrong
/// schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZoneError {
    /// The link does not exist at all.
    LocaltimeAbsent { path: String },
    /// It exists but is not a symlink. ⚠️ A TZif file carries **no IANA zone name** — the name lives in
    /// the path, never in the file — and hand-parsing TZif v2/v3 (64-bit transition tables, a POSIX-TZ
    /// footer string, an is-this-an-abbreviation ambiguity) is Don't-Hand-Roll. `chrono-tz` is the answer.
    NotASymlink { path: String },
    /// The chain resolved to a real file whose path contains no `zoneinfo/` component. This is REAL, not
    /// hypothetical: `TZ`-string layouts, `/usr/lib/tz/…`, and containers symlinking into an app's
    /// bundled tzdata all produce it.
    NoZoneInfoComponent { resolved: String },
    /// The zone name parsed but no offset exists at that local instant — a DST gap.
    ///
    /// Distinct from the rows above because [`crate::core::localtime::resolve_local`] HAS an answer for
    /// it, via `DstResolutionPolicy`, and this module defers to it rather than re-deciding what a gap
    /// means.
    NoOffsetAt { zone: String, at: String },
}

impl std::fmt::Display for ZoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocaltimeAbsent { path } => write!(
                f,
                "{path} does not exist, so the system's timezone cannot be read. Set TZ explicitly, or \
                 install tzdata. Refusing to guess UTC: a wrong zone warms the screen at the wrong hour \
                 with nothing in the journal to say so"
            ),
            Self::NotASymlink { path } => write!(
                f,
                "{path} is a regular file rather than a symlink. A TZif file carries no IANA zone name — \
                 the name lives in the path — so there is nothing here to resolve"
            ),
            Self::NoZoneInfoComponent { resolved } => write!(
                f,
                "the chain resolved to {resolved}, which contains no `zoneinfo/` component, so no zone \
                 NAME can be recovered from it. Refusing to treat the whole path as a zone name, which \
                 is what a naive split would do"
            ),
            Self::NoOffsetAt { zone, at } => {
                write!(
                    f,
                    "no offset exists for zone {zone} at {at} — that local time is in a DST gap"
                )
            }
        }
    }
}

impl std::error::Error for ZoneError {}

/// How many symlink hops to follow before giving up.
///
/// ⚠️ A BOUND, because a symlink LOOP would otherwise spin forever. Measured chain depth here is 4 hops,
/// so 16 is four times the deepest real layout with room to spare — and a loop produces
/// `LocaltimeAbsent`… no, it produces `NoZoneInfoComponent` or the loop error below, both named.
const MAX_HOPS: usize = 16;

/// Resolve the zone NAME for this host, by reading the `/etc/localtime` symlink chain.
///
/// ⚠️ The chain is walked **link by link**, and each hop is re-examined for the `zoneinfo/` marker,
/// because on this NixOS host the FIRST hop (`/etc/zoneinfo/America/Detroit`) already contains it while
/// a Debian-style layout would only reveal it at the last hop. Trying only one, or only the first, is
/// what makes an implementation accidentally correct on one distribution and silently wrong on another.
///
/// The returned value is a NAME (`Area/City`), never an offset: the name is what `chrono-tz` resolves,
/// and keeping the two apart is what makes the `$TZ`-independence test possible at all.
pub fn system_zone() -> Result<String, ZoneError> {
    zone_from_link(Path::new("/etc/localtime"))
}

/// The same resolver over an ARBITRARY link, which is what makes the failure rows testable offline.
///
/// ⚠️ **THIS IS THE PARAMETERISATION THAT MAKES THE `$TZ` TEST NECESSARY-FREE.** The plan notes that
/// chrono reads `TZ` once per process, so an in-process `$TZ` test "would pass while proving nothing".
/// Taking the link as a parameter sidesteps that entirely: the tests point it at fixtures and never
/// touch the environment. The child-process `$TZ` test still exists, because it exercises the one thing
/// a fixture cannot — that the real resolver ignores the environment.
pub fn zone_from_link(link: &Path) -> Result<String, ZoneError> {
    let display = link.display().to_string();
    // `symlink_metadata` does NOT follow the link, which is exactly what distinguishes "absent" from
    // "present but not a symlink". `metadata` would follow it and report both as a plain file.
    let meta = std::fs::symlink_metadata(link).map_err(|_| ZoneError::LocaltimeAbsent {
        path: display.clone(),
    })?;
    if !meta.file_type().is_symlink() {
        return Err(ZoneError::NotASymlink { path: display });
    }

    // Walk the chain, following each hop and re-testing for the marker every time.
    let mut current = link.to_path_buf();
    let mut seen: Vec<PathBuf> = Vec::new();
    for _ in 0..MAX_HOPS {
        if seen.contains(&current) {
            // A symlink loop. Named rather than looped on, and deliberately distinct from the other rows.
            return Err(ZoneError::NoZoneInfoComponent {
                resolved: format!("<symlink loop through {}>", current.display()),
            });
        }
        seen.push(current.clone());

        let target = std::fs::read_link(&current).map_err(|_| ZoneError::NotASymlink {
            path: current.display().to_string(),
        })?;
        let resolved = if target.is_absolute() {
            target
        } else {
            current.parent().unwrap_or(Path::new("/")).join(target)
        };

        // ⚠️ THE REQUIRED MATCH. `rsplit_once` yields `None` when the marker is absent, and that `None`
        // is turned into an error — NOT into a fallback and NOT into the whole path. This one expression
        // is the whole reason the naive `split(..).last()` form is forbidden.
        if let Some((_, name)) = resolved.to_string_lossy().rsplit_once("zoneinfo/")
            && !name.is_empty()
        {
            return Ok(name.to_string());
        }

        // Keep following: the marker may only appear further along (a Debian-style single hop into
        // `/usr/share/zoneinfo` reaches it immediately, a bundled-tzdata layout may take several).
        match std::fs::canonicalize(&resolved) {
            Ok(real) => {
                // A real FILE with no marker anywhere: the chain is done and the answer is "no name".
                if real.is_file() {
                    return Err(ZoneError::NoZoneInfoComponent {
                        resolved: real.display().to_string(),
                    });
                }
                current = real;
            }
            Err(_) => {
                // Dangling: report what we resolved to, which is the most useful thing to print.
                return Err(ZoneError::NoZoneInfoComponent {
                    resolved: resolved.display().to_string(),
                });
            }
        }
    }
    Err(ZoneError::NoZoneInfoComponent {
        resolved: format!("more than {MAX_HOPS} hops from {}", link.display()),
    })
}

/// The zone NAME → a `FixedOffset` at a given **UTC** instant, via `chrono-tz`.
///
/// ⚠️ `resolve_local` and `LocalTimeResolution` belong to `core` and are NOT re-implemented here: core
/// owns `DstResolutionPolicy` and the ambiguous/nonexistent arms. This turns a NAME into an OFFSET; the
/// daemon then hands that offset to core's own resolver.
pub fn offset_for(zone: &str, at: DateTime<Utc>) -> Result<FixedOffset, ZoneError> {
    let tz: Tz = zone.parse().map_err(|_| ZoneError::NoZoneInfoComponent {
        resolved: zone.to_string(),
    })?;
    let offset = tz.offset_from_utc_datetime(&at.naive_utc());
    // `offset_from_utc_datetime` on a `Tz` yields a `TzOffset`, which is always Single for a real
    // instant; the fallible direction is the LOCAL direction, which core owns. So this row cannot fire
    // here, and constructing it would be dead code pretending to be a guard.
    Ok(offset.fix())
}

/// The resolved zone → a `FixedOffset` at an instant, resolving **through core's DST policy**.
///
/// ⚠️ **THIS IS THE SEAM, and it is why `src/core/` is not edited.** `core::localtime::resolve_local` is
/// generic over any `TimeZone` "because the whole point is that the ambiguous and nonexistent arms must
/// be exercisable at all", and its module doc says it "performs no zoneinfo read". So core is right: the
/// zoneinfo read belongs here, and the ambiguity policy belongs there.
pub fn resolve_local_offset(at: DateTime<Utc>) -> Result<FixedOffset, ZoneError> {
    let zone = system_zone()?;
    offset_for(&zone, at)
}

/// Resolve a LOCAL wall-clock reading to a UTC instant, through core's own policy.
///
/// ⚠️ **The one place `NoOffsetAt` can arise**, and it arises through core's `choose` rather than
/// through a guess: a nonexistent local time (spring-forward gap) is resolved by
/// `DstResolutionPolicy::default()`, which is `FirstValidAfterGap`. Re-deciding that here would be a
/// second policy, and two policies for one question is how they start disagreeing.
pub fn local_to_utc(zone: &str, local: NaiveDateTime) -> Result<DateTime<Utc>, ZoneError> {
    let tz: Tz = zone.parse().map_err(|_| ZoneError::NoZoneInfoComponent {
        resolved: zone.to_string(),
    })?;
    let resolution = crate::core::localtime::resolve_local(
        local,
        &tz,
        crate::core::localtime::DstResolutionPolicy::default(),
    );
    Ok(resolution.choose(crate::core::localtime::DstResolutionPolicy::default()))
}

/// The exit code every failure row maps to: **4**, the crate's established "this environment or
/// configuration will not work here" code, owned by `config::exit_code_for` and reused rather than
/// re-derived.
///
/// ⚠️ **ALL FOUR ROWS MAP TO THE SAME CODE, AND THAT IS NOT A COLLAPSE.** The four rows stay distinct for
/// the *message* — a user needs to know which of the four happened — while the exit code is one number
/// because the machine's answer is the same either way: this daemon cannot start here.
pub const ZONE_FAILURE_EXIT_CODE: u8 = 4;

/// The exit code for a resolution failure. Total, so no caller can invent a fifth code for it.
pub fn zone_exit_code(_e: &ZoneError) -> u8 {
    ZONE_FAILURE_EXIT_CODE
}

// ---------------------------------------------------------------------------
// In-crate tests. Fixture-driven: no negative row reads the host.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Serialises the tests that mutate process-global state.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temp dir")
    }

    /// A symlink at `link` pointing at `target`, creating intermediate dirs as needed.
    fn make_link(link: &Path, target: &Path) {
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent).expect("create the link's parent");
        }
        std::os::unix::fs::symlink(target, link).expect("create the symlink");
    }

    // ---- 1. A direct symlink whose target already names the zone.

    #[test]
    fn zone_resolves_from_a_direct_zoneinfo_symlink() {
        let dir = temp();
        let zoneinfo = dir.path().join("zoneinfo/America");
        std::fs::create_dir_all(&zoneinfo).expect("create the zone tree");
        let file = zoneinfo.join("Detroit");
        std::fs::write(&file, b"TZif2").expect("a stand-in TZif");
        let link_path = dir.path().join("localtime");
        make_link(&link_path, &file);

        assert_eq!(
            zone_from_link(&link_path).unwrap(),
            "America/Detroit",
            "everything after the marker is the zone name"
        );
    }

    // ---- 2. THIS HOST'S SHAPE: a four-hop chain, where only the FIRST hop carries the marker.

    #[test]
    fn zone_resolves_through_a_multi_hop_chain() {
        // This host's EXACT shape, and the point of the fixture is that **only the FIRST hop carries the
        // marker**: `/etc/localtime -> /etc/zoneinfo/America/Detroit` already contains `zoneinfo/`, while
        // the hops below it do not. A resolver that tested only the LAST hop, or only the first hop of a
        // Debian-style chain, would be accidentally correct on one distribution and wrong on the other.
        let root = temp();

        let store_zoneinfo = root.path().join("store/tzdata/share/zoneinfo");
        std::fs::create_dir_all(store_zoneinfo.join("America"))
            .expect("create the store zone tree");
        std::fs::write(store_zoneinfo.join("America/Detroit"), b"TZif2").expect("a stand-in TZif");

        let real_static = root.path().join("real-static");
        std::fs::create_dir_all(real_static.join("zoneinfo")).expect("create its zoneinfo dir");

        let etc = root.path().join("etc");
        std::fs::create_dir_all(&etc).expect("create etc");
        make_link(&etc.join("static"), &real_static);
        make_link(&etc.join("zoneinfo"), Path::new("static/zoneinfo"));
        let localtime = etc.join("localtime");
        make_link(&localtime, Path::new("zoneinfo/America/Detroit"));

        // Every hop is a relative link on purpose: it exercises the "resolve against the link's own
        // directory" rule at each step, which a chain of absolute links would not.
        assert_eq!(
            zone_from_link(&localtime).unwrap(),
            "America/Detroit",
            "a four-hop chain resolves to the same name as a direct link"
        );
    }

    // ---- 3. A RELATIVE target, resolved against the link's own directory.

    #[test]
    fn zone_resolves_a_relative_symlink() {
        let root = temp();
        let zoneinfo = root.path().join("usr/share/zoneinfo/Europe");
        std::fs::create_dir_all(&zoneinfo).expect("create the zone tree");
        std::fs::write(zoneinfo.join("Berlin"), b"TZif2").expect("a stand-in TZif");

        let link_path = root.path().join("etc/localtime");
        // Relative, and it climbs: the marker is two hops up from the link's directory.
        make_link(&link_path, Path::new("../usr/share/zoneinfo/Europe/Berlin"));

        assert_eq!(
            zone_from_link(&link_path).unwrap(),
            "Europe/Berlin",
            "a relative target resolves against the LINK's directory, not the process's cwd"
        );
    }

    // ---- 4. Absent.

    #[test]
    fn zone_absent_is_its_own_error() {
        let dir = temp();
        let missing = dir.path().join("nowhere/localtime");
        assert_eq!(
            zone_from_link(&missing),
            Err(ZoneError::LocaltimeAbsent {
                path: missing.display().to_string()
            }),
            "a missing link is its own row and must NOT be reported as a non-symlink"
        );
    }

    // ---- 5. A regular file. ⚠️ This is M65's row's sibling: a TZif carries no zone NAME.

    #[test]
    fn zone_not_a_symlink_is_its_own_error() {
        let dir = temp();
        let file = dir.path().join("localtime");
        std::fs::write(&file, b"TZif2\0\0\0\0").expect("a stand-in TZif");
        assert_eq!(
            zone_from_link(&file),
            Err(ZoneError::NotASymlink {
                path: file.display().to_string()
            }),
            "a regular file is its own row: a TZif carries no IANA zone name, so there is nothing to \
             resolve and hand-parsing the format is Don't-Hand-Roll"
        );
    }

    // ---- 6. ⚠️ M63's ROW: resolvable, but no `zoneinfo/` component anywhere.

    #[test]
    fn zone_without_a_zoneinfo_component_is_its_own_error() {
        let dir = temp();
        let real = dir.path().join("opt/mybundle/utcdata/UTC");
        std::fs::create_dir_all(real.parent().expect("a parent")).expect("create the bundle dir");
        std::fs::write(&real, b"TZif2").expect("a stand-in TZif");
        let link_path = dir.path().join("localtime");
        make_link(&link_path, &real);

        assert_eq!(
            zone_from_link(&link_path),
            Err(ZoneError::NoZoneInfoComponent {
                resolved: real
                    .canonicalize()
                    .expect("canonical")
                    .display()
                    .to_string()
            }),
            "a bundled-tzdata layout resolves to a real file with no marker — and it must be an ERROR, \\
             not the whole path treated as a zone name"
        );
        // And the trap it replaces, stated as an executable fact: the naive split returns the WHOLE path.
        assert_eq!(
            real.canonicalize()
                .expect("canonical")
                .to_string_lossy()
                .split("zoneinfo/")
                .last(),
            Some(
                real.canonicalize()
                    .expect("canonical")
                    .to_string_lossy()
                    .as_ref()
            ),
            "MEASURED: on no match, `split(..).last()` returns the entire path — which is why the \\
             resolver REQUIRES the match instead of defaulting"
        );
    }

    // ---- 7. THE POSITIVE CONTROL: this host's real 4-hop chain.

    #[test]
    fn zone_resolves_the_real_localtime_on_this_host() {
        let zone = system_zone().expect("this host's /etc/localtime resolves to a zone name");
        let parsed: Tz = zone
            .parse()
            .unwrap_or_else(|_| panic!("the resolved zone {zone:?} must be a valid IANA name"));

        // The offset at a known instant, checked against chrono-tz's own answer for the zone the
        // FILESYSTEM resolved. The host's zone is data, not a constant: a CI runner is usually UTC
        // and a NixOS desktop may be Detroit, so neither may be hardcoded here.
        let at = Utc.with_ymd_and_hms(2026, 10, 4, 22, 15, 0).unwrap();
        let expected = parsed.offset_from_utc_datetime(&at.naive_utc()).fix();
        let offset = offset_for(&zone, at).expect("an offset exists at that instant");
        assert_eq!(
            offset, expected,
            "offset_for must agree with chrono-tz for the host's resolved zone {zone}"
        );

        // ⚠️ **THE CROSS-CHECK, AND IT IS THE ONLY LEGITIMATE USE OF THE PROCESS-LOCAL TYPE.** With `TZ`
        // unset — measured on this host — it agrees. It is a check, never a source; see the module doc
        // for the four rows where it does NOT agree.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("TZ");
        unsafe { std::env::remove_var("TZ") };
        let cross_check = chrono::Local::now().offset().local_minus_utc();
        unsafe {
            match previous {
                Some(v) => std::env::set_var("TZ", v),
                None => std::env::remove_var("TZ"),
            }
        }
        assert!(
            (cross_check - offset.local_minus_utc()).abs() <= 3600,
            "with TZ unset the process-local type and the filesystem answer must be the same HOUR. \
             process-local={cross_check}s filesystem={}s",
            offset.local_minus_utc()
        );
    }

    // ---- 8. `$TZ` INDEPENDENCE, in CHILD PROCESSES — because in-process it cannot be shown.

    #[test]
    fn zone_does_not_move_when_tz_changes() {
        // Second, independent guard: a child must never spawn children. The `--exact` filter on the
        // child command is the primary defence; this is the backstop, so that losing the filter
        // degrades to "the child prints nothing and the parent asserts on an empty zone" — a loud
        // red test — rather than to an unbounded fork bomb.
        if std::env::var_os("MEREDIAN_TZ_CHILD").is_some() {
            return;
        }
        // ⚠️ **THE INSTRUMENT IS THE POINT.** Measured: setting `TZ` inside a running process does not move
        // that process's offset — it is resolved once and cached — so an in-process test that "sets TZ
        // and checks" passes while proving NOTHING. A child process is the only thing that can exercise
        // the independence.
        //
        // The child is THIS test binary re-invoked with an environment marker, which is the standard way
        // to get a child that can call the crate.
        let exe = std::env::current_exe().expect("this test binary's path");
        let mut results: Vec<(String, Option<String>)> = Vec::new();
        for tz in [None, Some("Asia/Tokyo".to_string()), Some(String::new())] {
            let mut cmd = std::process::Command::new(&exe);
            cmd.env("MEREDIAN_TZ_CHILD", "1");
            match &tz {
                Some(v) => {
                    cmd.env("TZ", v);
                }
                // Unsetting a variable on the CHILD is spelled `env_remove`.
                None => {
                    cmd.env_remove("TZ");
                }
            }
            // The child MUST be told which test to run. Without a filter it re-runs the whole
            // suite, re-entering this test and spawning three more full-suite children: an
            // exponential fork bomb. `--exact` also makes the child's stdout be only this one
            // test's output, which is what the parent parses.
            // `--nocapture` is equally load-bearing: libtest captures a *passing* test's
            // `println!`, so without it the child's stdout is empty and the parent sees "".
            cmd.arg("--exact")
                .arg("--nocapture")
                .arg("timezone::tests::tz_child_reports_the_resolved_zone");
            let out = cmd.output().expect("spawn the child");
            // ⚠️ **THE CHILD MUST HAVE RUN EXACTLY ONE TEST, asserted structurally.** Without this, a
            // child that re-runs the whole suite can still be *accepted*: it prints the sentinel, but
            // 297 parallel tests interleave libtest's newline-less `test <name> ... ` progress
            // prefixes, so the sentinel usually lands mid-line and fails the `strip_prefix` below —
            // which is a RACE, not a guarantee. MEASURED: with no filter the child's own summary read
            // `ok. 295 passed`, and whether the parent noticed depended on where the sentinel fell.
            // A check that only sometimes fails is not a check, so the count is asserted directly.
            let summary = String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|l| l.strip_prefix("test result: "))
                .unwrap_or_else(|| {
                    panic!(
                        "the child must print a `test result:` line; stdout was {:?}",
                        String::from_utf8_lossy(&out.stdout)
                    )
                })
                .to_string();
            assert!(
                summary.starts_with("ok. 1 passed"),
                "the child must run EXACTLY ONE test — a child that re-runs the suite is the \
                 fork-bomb shape, and the `MEREDIAN_TZ_CHILD` backstop above is what stops it \
                 recursing. Its summary was {summary:?}"
            );
            let zone = String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|l| l.strip_prefix("MEREDIAN_TZ="))
                .unwrap_or_else(|| {
                    panic!(
                        "the child must print a MEREDIAN_TZ= line; stdout was {:?}, stderr was {:?}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    )
                })
                .trim()
                .to_string();
            assert!(
                out.status.success(),
                "the child must succeed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            results.push((tz.unwrap_or_else(|| "<unset>".into()), Some(zone)));
        }

        let zones: Vec<&str> = results
            .iter()
            .map(|(_, z)| z.as_deref().unwrap_or(""))
            .collect();
        assert!(
            zones.windows(2).all(|w| w[0] == w[1]),
            "the resolver MUST return the same zone for every TZ — {results:?}"
        );
        assert!(
            zones[0].parse::<Tz>().is_ok(),
            "…and the zone every child reported must be a valid IANA name, regardless of what TZ \
             claims — got {:?}",
            zones[0]
        );
    }

    // ---- 9. Every row maps to exit 4, ASSERTED PER ROW.

    #[test]
    fn every_zone_error_maps_to_exit_four() {
        let rows = [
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
        for row in &rows {
            assert_eq!(
                zone_exit_code(row),
                4,
                "{row:?} must map to exit 4 — the crate's 'this will not work here' code. A different \
                 code would read as a usage error or a capability verdict"
            );
        }
        // And they stay DISTINCT: a user needs to know which of the four happened, even though the
        // machine's answer is the same.
        let mut seen = std::collections::BTreeSet::new();
        for row in &rows {
            assert!(
                seen.insert(format!("{row:?}")),
                "the four rows must not collapse: {row:?}"
            );
        }
        assert_eq!(seen.len(), 4, "four rows, four distinct messages");
    }

    // ---- 10. ⚠️ A SOURCE-SHAPE GUARD, and it is here because MEASURED mutation M64b SURVIVED.

    /// The one forbidden expression: a UTC fallback dressed up as a default.
    ///
    /// ⚠️ **This is a source-shape check, not a behavioural one, and the distinction is the point.**
    /// MEASURED: mutating `resolve_local_offset` to swallow its error with
    /// `FixedOffset::east_opt(0)` left **every** test in the crate green — the timezone filter (10
    /// passed) and the whole lib suite (295 passed, rc=0) — because on this host `/etc/localtime`
    /// always resolves, so the error arm is never taken. A test that cannot fail is not a test, and
    /// the plan's own shell grep was the only thing standing between the code and that fallback.
    /// Promoting the grep into the suite means `cargo test` enforces it forever instead of a shell
    /// command nobody is obliged to run.
    ///
    /// The needle is a CALL-BEARING form with an opening paren, which is why the module doc can
    /// discuss `unwrap_or` freely without matching — the same discipline as `grep -c 'round()'` in
    /// 03-08 and `grep -c 'fn smoothstep'` in 03-02.
    #[test]
    fn no_utc_fallback_is_hidden_behind_an_offset_default() {
        let source = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/timezone.rs"),
        )
        .expect("this module's own source is readable");
        // ⚠️ **The needles are built from FRAGMENTS, and that is load-bearing rather than cute.**
        // This test reads its own source file, so a needle written out in full would match *itself*
        // and the guard would be red on correct code — which is exactly what happened the first
        // time it was written. Splitting every needle so the contiguous form never appears in this
        // file is what makes the check a statement about the CODE instead of a statement about the
        // guard.
        let forbidden = [
            ["unwrap_or", "(FixedOffset"].concat(),
            ["unwrap_or", "default()"].concat(),
            ["or(", "FixedOffset::east_opt(0)"].concat(),
        ];
        for needle in forbidden {
            assert!(
                !source.contains(needle.as_str()),
                "the forbidden UTC fallback `{needle}` must not appear in src/timezone.rs: an \
                 unresolvable layout converted into a confidently wrong tint is the F1 trap wearing \
                 a different hat, and M64b measured that NO behavioural test catches it"
            );
        }
    }

    // ---- The child half of test 8. Runs only when the marker is set.

    #[test]
    fn tz_child_reports_the_resolved_zone() {
        if std::env::var_os("MEREDIAN_TZ_CHILD").is_none() {
            return; // not a child: nothing to do
        }
        let zone = system_zone().expect("this host's /etc/localtime resolves");
        // A sentinel, because the child's stdout also carries libtest's own harness lines
        // ("running 1 test", "test ... ok", "test result: ..."). Parsing "the trimmed stdout"
        // would silently capture the harness, not the zone.
        println!("MEREDIAN_TZ={zone}");
    }
}

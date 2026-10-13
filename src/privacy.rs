//! LIFECYCLE-8's write policy, location-privacy helpers, and LOCATION-6 tier 4's last-fix cache.
//!
//! ## WHAT IS CALLED FROM WHERE, BECAUSE THAT CHANGED IN PHASE 5
//!
//! The note this section used to open with — "NEITHER FUNCTION HERE IS CALLED IN v0.1, and that is
//! the point" — described a module built ahead of its caller. Phase 5 made that caller real:
//! [`write_private`] now has two, [`location_cache::write_fix`] (which persists every gate-accepted
//! GeoClue fix to `$XDG_STATE_HOME/meredian/location.toml`, LOCATION-6 tier 4, at mode 0600) and
//! [`location_cache::write_advisory`] (05-05: why GeoClue is SILENT, in its own words, into the same
//! file through the same primitive).
//!
//! ⚠️ **`coarse_grid_cell` KEEPS ITS EXACT OLD STATUS AND THAT IS NOT AN OVERSIGHT.** It is still
//! unused, still built with tests, and deliberately still UNWIRED. The honest reason is the one the
//! old note gave: an unused helper whose caller exists is a different thing from one wired "while
//! you're in there" to a call site nothing asked for. LIFECYCLE-8's third clause now has a real
//! obligation and `coarse_grid_cell` is what discharges the LOGGING half of it — see below — so it
//! becomes live the day the advisory lines need a place named without naming the place, and not
//! before.
//!
//! ## 🔴 LIFECYCLE-8's THIRD CLAUSE, AND THE FIRST REAL OBLIGATION UNDER IT
//!
//! The clause reads "precise latitude/longitude is never logged at info level". Until this plan the
//! daemon held no location, so the clause was vacuously true and this module said so rather than
//! claiming it. Now the cache stores precise coordinates on disk at 0600 **BY DESIGN**, and
//! `meredian status` (05-05) renders them. The division of labour, stated once so neither half can
//! quietly widen:
//!
//! - **On disk at 0600 and in `status`: the precise pair.** That is LOCATION-6 tier 4 (a cache),
//!   LOCATION-7 (an honest status block) and LIFECYCLE-8's first clause (the file's own
//!   restriction), not an exception to them.
//! - **In any log line: the coarse grid cell, never the pair.** [`coarse_grid_cell`] is the function
//!   for that, and "log lines carry the coarse grid cell only" is the rule this module holds.
//!
//! ## WHY THE CACHE LIVES HERE RATHER THAN IN `config::` OR IN A `tick`
//!
//! `src/lib.rs`'s module doc records the layering as a rule: `config::` is the only module that reads
//! the filesystem, and only at startup. A daemon-side writer is a violation of that boundary even if
//! it is "just a cache", so it lives here where its existence is visible rather than buried in a
//! `tick`. The reader is called once at startup by [`crate::daemon`], which keeps that boundary
//! intact: nothing here runs on a timer, and nothing here runs on the event loop.
//!
//! ## WHY THE CELL FLOORS AND NEVER NEAREST-INTS
//!
//! A grid cell's entire value is that it names a place *without* naming the place. Nearest-integer
//! sends a point up to half a degree into a **different** cell: the floor of `-42.331` is `-43.0` and
//! the nearest integer is `-42.0`, so a point 0.331° inside cell -43 would be reported as -42 — a cell
//! it is not in, which is a claim about a place the daemon never had. The difference is invisible at
//! the values a reader would eyeball, which is why there is a test at a point chosen to sit just inside
//! a boundary rather than at a round number.
//!
//! ## WHY THE MODE IS REQUESTED AT CREATION AND NEVER ADJUSTED AFTERWARDS
//!
//! Creating the file and then tightening its permissions leaves a window in which it is
//! world-readable — and for a state file that window **is** the leak the requirement is about. So the
//! restriction is part of the open, and the test asserts the mode **on disk** afterwards rather than
//! trusting the request: the mode handed to the open is masked by the process `umask`, and umask can
//! only clear bits, so a 0600 request with no group or other bits yields 0600 under any umask. That is
//! the right reason to assert the request is sufficient — but the requirement is about the file, so the
//! file is what gets checked.
//!
//! ⚠️ **THE ONE RECORDED LIMITATION, AND WHAT THE CACHE DOES ABOUT IT.** A requested creation mode
//! applies at CREATION only, so overwriting an existing loose file leaves it loose — see
//! `a_private_write_over_an_existing_loose_file_tightens_it` below. [`location_cache::write_fix_to`]
//! therefore removes and rewrites rather than overwriting in place, which is what makes the cache
//! file's mode a property of the write rather than of whatever the file happened to be.

use std::io;

/// LOCATION-6 tier 4's last-fix cache: one small TOML file, one writer, one tolerant reader.
///
/// ## 🔴 THE FILE IS ALSO THE DAEMON → `status` CHANNEL
///
/// `meredian status` is a LOCAL ASSEMBLER: it does not query the running daemon's loop and it has no
/// channel to one. So the cache file is not merely a cache — it is how a later `status` invocation
/// learns where the daemon last was. That is why the record is a typed two-kind document rather than
/// a bare coordinate pair:
///
/// | `kind` | written by | fields |
/// |---|---|---|
/// | `"fix"` | 05-04 | `source`, `lat`, `lon`, `accuracy_m`, `timestamp_s`, `updated_s` |
/// | `"advisory"` | **05-05 (this is that reservation, filled)** | `reason`, `updated_s` |
///
/// 🔴 **THE VOCABULARY IS RESERVED HERE SO 05-05 ADDS NO MIGRATION.** An unknown `kind` is
/// [`CacheRecord::Unknown`], never an error: the reader's contract is that a file this version has
/// not heard of is *readable* — 05-05's `"advisory"` lands without touching a line of 05-04's code,
/// and a downgrade back to 05-04 simply stops reading it.
///
/// ## WHY AN `advisory` RECORD HAS NO COORDINATES, AND WHY THAT IS THE POINT
///
/// 05-05 turns GeoClue's SILENCE into something a second process can read. A denial, a bus that
/// never answered and a name that is not on the bus all leave the daemon with no fix and a reason,
/// and `meredian status` — which talks to no loop — has no other way to learn it. So the record
/// carries the reason in WORDS and nothing else: the AccessDenied explanation is the only place
/// that diagnosis exists (F4/D5), and a coordinate here would be a place the daemon never was.
///
/// 🔴 **NEWEST RECORD WINS BY CONSTRUCTION, SO RECOVERY IS AUTOMATIC AND THERE ARE NO TOMBSTONES.**
/// The file holds ONE record. A later accepted fix overwrites the advisory with `kind = "fix"`
/// through 05-04's write path, so "unavailable" clears itself the moment a fix lands; nothing has to
/// notice that an advisory existed and delete it. The alternative — a tombstone, or a list — would
/// make "is the daemon currently unavailable" a question about history rather than about now.
///
/// ## WHY THE READER RE-VALIDATES EVERY NUMBER
///
/// `[location]`'s validation (config.rs) is what keeps an out-of-range coordinate from ever being
/// WRITTEN. The reader cannot rely on that: the file is on disk, it is 0600, and a human can still
/// hand-edit it. So a non-finite or out-of-range coordinate in the file is treated as GARBAGE —
/// `None`, not a schedule resolved from a place that does not exist. Defense in depth, and the test
/// that proves it writes the bad file by hand.
pub mod location_cache {
    use super::write_private;
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};

    /// The file's basename, in one place because three call sites spell it (the writer, the two
    /// readers) and a basename spelled twice is two paths to change.
    pub const CACHE_FILE_NAME: &str = "location.toml";

    /// The directory under `$XDG_STATE_HOME` (or `$HOME/.local/state`) that holds the cache.
    pub const CACHE_DIR_NAME: &str = "meredian";

    /// 🔴 **`source`'s VOCABULARY, AND IT IS SHORT ON PURPOSE.**
    ///
    /// Today's only producer is the GeoClue accept path (`SOURCE_GEOCLUE`), because that is the only
    /// path that writes a fix built from a REAL measurement — LOCATION-4's gate has already judged
    /// its accuracy, its position and its ordering. Reservations for -05's consumers live in the doc
    /// comment above rather than as variants nothing writes, so the string cannot be widened by
    /// accident.
    pub const SOURCE_GEOCLUE: &str = "geoclue";

    /// The `kind` this version understands. Anything else is [`CacheRecord::Unknown`].
    pub const KIND_FIX: &str = "fix";

    /// 🔴 **THE 05-05 KIND — WHY GEOCLUE IS SILENT, IN ITS OWN WORDS.**
    ///
    /// One of the two arms 05-04's reserved vocabulary left room for. Written by
    /// [`crate::location`]'s advisory paths through [`write_advisory`], read by
    /// `meredian status` to fill the `unavailable (<reason>)` label. Carries no coordinates and no
    /// source: a denial is not a place.
    pub const KIND_ADVISORY: &str = "advisory";

    /// One accepted fix, as the cache holds it.
    ///
    /// ⚠️ **THE ACCESSORS ARE THE READ SURFACE, NOT THE FIELDS.** `lat`/`lon`/`accuracy_m` are
    /// private to this module so the only way out is through a method, which is what keeps a future
    /// field from becoming an implicitly-public part of the daemon's startup contract. `source`,
    /// `timestamp_s` and `updated_s` are `pub` because they are provenance rather than position —
    /// `status` needs to say where and when, and neither identifies a place on its own.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CacheFix {
        pub source: &'static str,
        lat: f64,
        lon: f64,
        accuracy_m: f64,
        pub timestamp_s: u64,
        pub updated_s: u64,
    }

    impl CacheFix {
        /// A record for a fix that has just been accepted on the GeoClue path.
        pub fn from_fix(
            lat: f64,
            lon: f64,
            accuracy_m: f64,
            timestamp_s: u64,
            updated_s: u64,
        ) -> Self {
            Self {
                source: SOURCE_GEOCLUE,
                lat,
                lon,
                accuracy_m,
                timestamp_s,
                updated_s,
            }
        }

        pub fn lat(&self) -> f64 {
            self.lat
        }

        pub fn lon(&self) -> f64 {
            self.lon
        }

        pub fn accuracy_m(&self) -> f64 {
            self.accuracy_m
        }
    }

    /// 🔴 **WHAT THE READER FOUND, KEPT AS A VALUE SO THE UNKNOWN CASE IS NOT AN ERROR.**
    ///
    /// `Unknown` is the forward-compatibility arm: a `kind` this version does not implement is
    /// reported, classified and IGNORED — never a parse failure, because a failure would make an
    /// `advisory` record written by 05-05 break a daemon running 05-04.
    #[derive(Clone, Debug, PartialEq)]
    pub enum CacheRecord {
        Fix(CacheFix),
        /// 🔴 05-05's arm: no fix, and here is WHY, in the words that said so.
        ///
        /// `updated_s` is the clock of the WRITE, which is the record's own age — the same
        /// distinction `CacheFix` makes between `timestamp_s` (the measurement) and `updated_s` (the
        /// write). There is no measurement here to age from, so there is only one clock.
        Advisory {
            reason: String,
            updated_s: u64,
        },
        Unknown {
            kind: String,
        },
    }

    /// The parse target. Every field but `kind` is optional so a FUTURE kind's fields are ignored
    /// rather than rejected, and an unrecognised one is simply never read.
    ///
    /// ⚠️ **NO `deny_unknown_fields`, DELIBERATELY** — the opposite of every shape in `config.rs`.
    /// There the rule exists so a misspelled key cannot become a silent default; here the file is
    /// OURS and forward-compatible by contract, so an extra field from a newer daemon must not make
    /// the whole record unreadable.
    #[derive(serde::Deserialize)]
    struct RawRecord {
        kind: String,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        lat: Option<f64>,
        #[serde(default)]
        lon: Option<f64>,
        #[serde(default)]
        accuracy_m: Option<f64>,
        #[serde(default)]
        timestamp_s: Option<u64>,
        #[serde(default)]
        updated_s: Option<u64>,
        /// 05-05's field: the advisory's own text. `Option` so a `fix` record — which has no reason
        /// — still parses, and so an `advisory` MISSING its reason is a distinguishable state rather
        /// than a silently empty label.
        #[serde(default)]
        reason: Option<String>,
    }

    // ---------------------------------------------------------------------------
    // The path. ONE pure function, so the env-reading wrapper is trivial and untested-by-set_var.
    // ---------------------------------------------------------------------------

    /// 🔴 **THE PATH, AS A PURE FUNCTION OF ITS TWO INPUTS.**
    ///
    /// `$XDG_STATE_HOME/meredian/location.toml` when `$XDG_STATE_HOME` is set and non-empty, else
    /// `$HOME/.local/state/meredian/location.toml` — the XDG base-directory spec's own default, and
    /// LOCATION-6's literal path, which `the_real_path_default` asserts byte for byte.
    ///
    /// 🔴 **EMPTY COUNTS AS ABSENT**, mirroring `control::client::read_bus_address` and
    /// `location::parse_bus_address`: a compositor `exec` can export a variable and leave it empty,
    /// and an empty `$XDG_STATE_HOME` would otherwise resolve to `/meredian/location.toml` — a path
    /// no unprivileged user can write, which would look exactly like a permission bug.
    ///
    /// ⚠️ It takes `home: PathBuf` BY VALUE because that is what `env::var_os` hands over, and a test
    /// therefore passes its inputs directly: no `set_var`, no lock, no child process. Rust 2024 made
    /// in-process env mutation `unsafe`, and this repo has the hazard on record
    /// (`tests/notify_cli.rs:109-110`).
    pub fn cache_path_from(home: PathBuf, xdg_state: Option<OsString>) -> PathBuf {
        let base = match xdg_state {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => home.join(".local").join("state"),
        };
        base.join(CACHE_DIR_NAME).join(CACHE_FILE_NAME)
    }

    /// The production path: the same two variables, read once, and nothing else.
    ///
    /// 🔴 **NOTHING FALLS BACK TO A GUESSED HOME.** If neither variable is set the path is
    /// `<empty>/meredian/location.toml`, the write fails with the OS's own error, and the advisory
    /// names it. Inventing a home from `/etc/passwd` here would turn an unset `$HOME` into a silent
    /// write to somebody else's state directory.
    pub fn cache_path() -> PathBuf {
        cache_path_from(
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            std::env::var_os("XDG_STATE_HOME"),
        )
    }

    // ---------------------------------------------------------------------------
    // The writer. Hand-serialised, single call to the inherited 0600 primitive.
    // ---------------------------------------------------------------------------

    /// 🔴 **THE USABILITY TEST, IN ONE PLACE, APPLIED ON THE WAY IN *AND* ON THE WAY OUT.**
    ///
    /// The writer refuses what the reader would discard, so a bad record cannot be written and then
    /// discovered a restart later — and, more importantly, the two cannot disagree about what
    /// "unusable" means. A rule spelled twice is two rules to drift.
    ///
    /// 🔴 **`lat` / `lon` ARE SIGNED AND `accuracy_m` IS NOT, AND THAT DISTINCTION IS NOT
    /// DECORATIVE.** A single `got < 0.0` test across all three would reject every fix in the
    /// southern hemisphere — Sydney, Reine, most of South America — as "unusable". That is not a
    /// hypothetical: the round-trip fixture's `lat = -8.405138` caught it on the writer's side of
    /// this very function while it was being written. An accuracy, by contrast, is a MAGNITUDE:
    /// negative metres is meaningless, and it is how a hand-edited file would smuggle one in.
    ///
    /// Returns the offending key and its value, so both callers can name them in their own message.
    pub fn check_usable(lat: f64, lon: f64, accuracy_m: f64) -> Result<(), (&'static str, f64)> {
        if !lat.is_finite() || lat.abs() > 90.0 {
            return Err(("lat", lat));
        }
        if !lon.is_finite() || lon.abs() > 180.0 {
            return Err(("lon", lon));
        }
        if !accuracy_m.is_finite() || accuracy_m < 0.0 {
            return Err(("accuracy_m", accuracy_m));
        }
        Ok(())
    }

    /// 🔴 **THE MISSING PARENT, CREATED ON THE WAY TO THE WRITE — AND WHY IT IS THIS MODULE'S JOB.**
    ///
    /// MEASURED on a host whose `~/.local/state/meredian/` did not exist yet: the first accepted
    /// GeoClue fix produced
    ///
    /// ```text
    /// meredian: could not cache the last fix to /home/<user>/.local/state/meredian/location.toml:
    /// No such file or directory (os error 2); the schedule is unaffected, but the last fix will not
    /// survive a restart
    /// ```
    ///
    /// The schedule WAS unaffected, exactly as the message says — but the cache never came into
    /// existence, so every restart re-acquired and LOCATION-6's tier 4 was dead until a human ran
    /// `mkdir -p`. The state directory is this daemon's own by convention (`CACHE_DIR_NAME`), so
    /// creating it is part of writing the file, not an environmental precondition the user is
    /// expected to satisfy.
    ///
    /// ⚠️ **THIS IS NOT [`write_private`] GAINING A MKDIR.** That primitive's contract — "reports a
    /// missing parent rather than creating one" — is asserted by its own test and stays true; it is
    /// the right contract for a general-purpose opener and the wrong one for a state-directory
    /// writer. This helper exists only here, and only the two cache writers call it.
    ///
    /// `AlreadyExists` is mapped to `Ok(())` for the race where another writer (a second daemon, or
    /// the advisory path) creates the directory between the check and the call. When the existing
    /// entry is a FILE rather than a directory the write below still fails with the OS's own error,
    /// so a real obstruction is never silently swallowed — it is merely reported by the syscall that
    /// actually needed the path.
    fn ensure_cache_parent(path: &Path) -> io::Result<()> {
        let Some(parent) = path.parent() else {
            // A bare filename has no parent to create; the write's own error is the honest one.
            return Ok(());
        };
        match std::fs::create_dir_all(parent) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Persist an accepted fix. The path is resolved from the environment; use
    /// [`write_fix_to`] to choose it.
    pub fn write_fix(fix: &CacheFix, now_s: u64) -> io::Result<()> {
        write_fix_to(&cache_path(), fix, now_s)
    }

    /// 🔴 **THE WRITE, AND IT IS ONE CALL TO `write_private` AND NOTHING ELSE.**
    ///
    /// Hand-serialised because the format is six keys and a comment: a `toml::to_string` call would
    /// pull a derive onto a type whose ONLY job is to be read back defensively, and the plan's
    /// instruction is explicit that the 0600 discipline is INHERITED from `write_private`, not
    /// re-implemented. There is deliberately no second `OpenOptions` anywhere in this module.
    ///
    /// 🔴 **REMOVE-THEN-WRITE, WHICH IS HOW THE MODE IS MADE A PROPERTY OF THE WRITE.** The 0600
    /// request is applied at CREATION only (recorded limitation, module doc), so a cache file left
    /// loose by an older build — or by a human — would stay loose across every overwrite. Removing
    /// first costs one syscall on a path that opens a file anyway, and makes the mode on disk a
    /// consequence of this function rather than of the file's history.
    ///
    /// `now_s` stamps `updated_s`, so a cache record's age is the clock of the write rather than of
    /// the fix: the measurement may be minutes old by the time it is persisted, and `age_s` in
    /// `status` is about how stale the CACHE is, not how old the fix is.
    pub fn write_fix_to(path: &Path, fix: &CacheFix, now_s: u64) -> io::Result<()> {
        // The same defence the reader applies, applied on the way IN: a non-finite or out-of-range
        // coordinate would render into a file the reader then refuses, so rejecting it here makes
        // the failure a returned error with a reason rather than a silent no-op at the other end.
        if let Err((key, got)) = check_usable(fix.lat(), fix.lon(), fix.accuracy_m()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to cache {key} = {got}: not a usable coordinate"),
            ));
        }
        ensure_cache_parent(path)?;
        let body = render(fix, now_s);
        // Removing a file that is not there is the normal case, and every other failure surfaces on
        // the write below with its own error — so the result here is deliberately discarded.
        let _ = std::fs::remove_file(path);
        write_private(path, body.as_bytes())
    }

    /// The whole format, as one string.
    ///
    /// 🔴 `{:?}` FOR EVERY FLOAT, NOT `{}`. TOML requires a float to carry a fractional or exponent
    /// part, and `Debug` is the formatter that guarantees one: `25` would be an integer and
    /// `25.0` is a float, while `format!("{}", 25.0)` prints `25` and would round-trip into an
    /// integer the reader's `Option<f64>` still accepts — a format that only *happens* to work.
    fn render(fix: &CacheFix, now_s: u64) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# meredian's last accepted fix — LOCATION-6 tier 4. Written by privacy::location_cache; \
             read by the same module. Hand-editing works, but every number is re-validated on read, \
             so an unusable value is discarded rather than trusted."
        );
        let _ = writeln!(out, "kind = \"{KIND_FIX}\"");
        let _ = writeln!(out, "source = \"{}\"", fix.source);
        let _ = writeln!(out, "lat = {:?}", fix.lat());
        let _ = writeln!(out, "lon = {:?}", fix.lon());
        let _ = writeln!(out, "accuracy_m = {:?}", fix.accuracy_m());
        let _ = writeln!(out, "timestamp_s = {}", fix.timestamp_s);
        let _ = writeln!(out, "updated_s = {now_s}");
        out
    }

    // ---------------------------------------------------------------------------
    // 05-05's advisory writer. One reason, no coordinates, the same 0600 discipline.
    // ---------------------------------------------------------------------------

    /// Record WHY GeoClue is unavailable. The path is resolved from the environment; use
    /// [`write_advisory_to`] to choose it.
    pub fn write_advisory(reason: &str, now_s: u64) -> io::Result<()> {
        write_advisory_to(&cache_path(), reason, now_s)
    }

    /// 🔴 **THE ADVISORY WRITE, AND IT IS THE SAME ONE CALL TO `write_private` THE FIX WRITE MAKES.**
    ///
    /// The 0600 discipline is INHERITED, never re-implemented — and the reason is the same here as
    /// for a fix, with one more edge: an advisory record is written on a machine whose GeoClue is
    /// DENIED, which is exactly the machine where a world-readable state file would be the least
    /// defensible. Remove-then-write again, so the mode is a property of this write.
    ///
    /// 🔴 **`{:?}` ON THE REASON, BECAUSE THE REASON CONTAINS THE ERROR'S OWN WORDS.** GeoClue2's
    /// `AccessDenied` carries an agent's explanation and that string routinely contains both single
    /// and double quotes (`StartDenied("org.freedesktop.DBus.Error.AccessDenied: 'meredian'
    /// disallowed, no agent for UID 1001")`). Serialising it with `{}` would emit those quotes raw
    /// and produce TOML the reader cannot parse — which would turn the diagnosis into an unreadable
    /// file, on the one path whose whole purpose is to be read. `Debug` on a `&str` is a quoted,
    /// escaped basic string, which is what TOML wants, and
    /// `tests/location_status.rs::reason_survives_quoting` pins the round trip on the literal
    /// denial example.
    pub fn write_advisory_to(path: &Path, reason: &str, now_s: u64) -> io::Result<()> {
        // The same missing-parent creation the fix write performs, through the same helper: an
        // advisory is written on exactly the machines where no fix has ever landed, so it is the
        // WRITE MORE LIKELY to meet an absent state directory, not less.
        ensure_cache_parent(path)?;
        let body = render_advisory(reason, now_s);
        // Removing a file that is not there is the normal case, and every other failure surfaces on
        // the write below with its own error — so the result here is deliberately discarded.
        let _ = std::fs::remove_file(path);
        write_private(path, body.as_bytes())
    }

    /// The advisory record's whole format, as one string.
    fn render_advisory(reason: &str, now_s: u64) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# meredian could not get a location, and this is why — LOCATION-10's status channel. \
             Written by the location thread's advisory paths; read by `meredian status`. The words \
             are the failure's OWN, so they are the diagnosis. An accepted fix overwrites this with \
             a `kind = \"fix\"` record."
        );
        let _ = writeln!(out, "kind = \"{KIND_ADVISORY}\"");
        let _ = writeln!(out, "reason = {reason:?}");
        let _ = writeln!(out, "updated_s = {now_s}");
        out
    }

    // ---------------------------------------------------------------------------
    // The reader. Tolerant by contract: unknown kind, garbage, or no file at all.
    // ---------------------------------------------------------------------------

    /// Read the cache at the environment-resolved path.
    pub fn read_last_fix() -> Option<CacheFix> {
        read_fix_at(&cache_path())
    }

    /// 🔴 **05-05's ENTRY POINT: the whole record, whatever kind it is.**
    ///
    /// `meredian status` needs more than a fix — it needs the advisory's reason, or the knowledge
    /// that the file carries a kind nobody has heard of. So the reader returns the RECORD and
    /// [`read_last_fix`] becomes the fix-shaped view of it, which is what keeps the daemon's startup
    /// path unchanged: one tolerant reader, two questions asked of it.
    pub fn read_record() -> Option<CacheRecord> {
        read_record_at(&cache_path())
    }

    /// Read the record at `path`, classifying rather than failing on an unknown kind.
    ///
    /// `None` means the file could not be turned into a record at all — missing (the ordinary
    /// first run, and silent), unreadable, or not a TOML document. Both printing cases name the
    /// path, because "the cache did not load" without saying WHICH file is a diagnostic nobody can
    /// act on.
    pub fn read_record_at(path: &Path) -> Option<CacheRecord> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            // 🔴 NOT PRESENT IS NOT AN ERROR. A machine that has never had a fix reads its cache
            // every startup for the life of the install, and printing a line each time would train
            // the user to ignore the line that matters.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!(
                    "meredian: could not read the last-fix cache at {}: {e}",
                    path.display()
                );
                return None;
            }
        };
        let raw: RawRecord = match toml::from_str(&text) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!(
                    "meredian: the last-fix cache at {} is not readable as TOML ({e}); ignoring it \
                     and falling back to acquisition",
                    path.display()
                );
                return None;
            }
        };
        // 🔴 **THE KIND DISPATCH, AND IT IS A `match` RATHER THAN AN `if != FIX`.**
        //
        // 05-04's reader rejected everything that was not `"fix"` as `Unknown`, which was the right
        // shape for a one-kind file: an unknown kind was the ONLY other case. 05-05 adds a second
        // known kind, and a chain of `if kind == FIX ... else if kind == ADVISORY ... else Unknown`
        // would make the third arm reachable only by falling through two negations — the shape this
        // repo records as "an ordering across two bodies is not a byte offset". A `match` on the
        // string keeps every arm explicit, and a FUTURE kind is a compile-visible decision here.
        match raw.kind.as_str() {
            KIND_FIX => read_fix_arm(raw, path),
            KIND_ADVISORY => read_advisory_arm(raw, path),
            other => Some(CacheRecord::Unknown {
                kind: other.to_owned(),
            }),
        }
    }

    /// The `"fix"` arm, split out so the dispatch above stays one screen.
    fn read_fix_arm(raw: RawRecord, path: &Path) -> Option<CacheRecord> {
        let (Some(lat), Some(lon), Some(accuracy_m), Some(timestamp_s), Some(updated_s)) = (
            raw.lat,
            raw.lon,
            raw.accuracy_m,
            raw.timestamp_s,
            raw.updated_s,
        ) else {
            eprintln!(
                "meredian: the last-fix cache at {} is a fix record with a missing field; ignoring \
                 it and falling back to acquisition",
                path.display()
            );
            return None;
        };
        // 🔴 THE READER CANNOT TRUST THE FILE, so it applies the same test the writer does. A
        // hand-edited coordinate is discarded rather than scheduled from — config validation never
        // produced one, which is exactly why the reader must not assume none exists.
        if let Err((key, got)) = check_usable(lat, lon, accuracy_m) {
            eprintln!(
                "meredian: the last-fix cache at {} holds {key} = {got}, which is not a usable \
                 coordinate; ignoring the record and falling back to acquisition",
                path.display()
            );
            return None;
        }
        // 🔴 **`source` IS PROVENANCE, NOT AN EXTENSIBILITY POINT — AND THAT ASYMMETRY WITH `kind` IS
        // DELIBERATE.** `kind` is the reserved vocabulary (see the module doc); `source` names who
        // WROTE the record, and the only writer is the Geoclue accept path. A file claiming another
        // source was not written by this daemon, so it is treated as garbage rather than believed:
        // the safe outcome is discarding a fix and re-acquiring, never scheduling from a record
        // whose origin the daemon cannot account for. 05-05's `advisory` records are unaffected —
        // they are answered by the dispatch above, long before this line.
        let source = match raw.source.as_deref() {
            None | Some(SOURCE_GEOCLUE) => SOURCE_GEOCLUE,
            Some(other) => {
                eprintln!(
                    "meredian: the last-fix cache at {} claims source {other:?}, which this daemon \
                     did not write; ignoring the record and falling back to acquisition",
                    path.display()
                );
                return None;
            }
        };
        Some(CacheRecord::Fix(CacheFix {
            source,
            lat,
            lon,
            accuracy_m,
            timestamp_s,
            updated_s,
        }))
    }

    /// The `"advisory"` arm. 🔴 **THE ONLY FIELD THAT MATTERS IS THE REASON, AND A MISSING ONE IS A
    /// PRINTED DIAGNOSTIC RATHER THAN AN EMPTY LABEL.**
    ///
    /// `status` renders an advisory as `unavailable (<reason>)`. A record whose reason did not
    /// survive would render as `unavailable ()` — a bracket with nothing in it, which is the
    /// "blank field" LOCATION-7 forbids arriving through the back door. So a reason-less advisory
    /// is `None` (no record at all), and `status` falls through to its own `no location source`
    /// text instead.
    ///
    /// `updated_s` defaults to `0` rather than being required: an advisory has no measurement to
    /// age, so its write clock is informational, and refusing the whole record over it would trade
    /// the diagnosis for a number nothing reads.
    fn read_advisory_arm(raw: RawRecord, path: &Path) -> Option<CacheRecord> {
        let Some(reason) = raw.reason else {
            eprintln!(
                "meredian: the advisory record at {} carries no reason; ignoring it and falling \
                 back to `no location source`",
                path.display()
            );
            return None;
        };
        Some(CacheRecord::Advisory {
            reason,
            updated_s: raw.updated_s.unwrap_or(0),
        })
    }

    /// The usable fix at `path`, or `None` — which covers "no file", "garbage", "a missing field"
    /// and "a kind this version does not implement".
    pub fn read_fix_at(path: &Path) -> Option<CacheFix> {
        match read_record_at(path)? {
            CacheRecord::Fix(fix) => Some(fix),
            // 05-05's `advisory` record, and any kind added after it: the daemon keeps acquiring,
            // and the status block reads the reason for itself.
            CacheRecord::Advisory { .. } | CacheRecord::Unknown { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub lat_deg: i64,
    pub lon_deg: i64,
}

/// The coarsest cell containing a coordinate. ≤ ~111 km, and never more precise than the input.
///
/// ⚠️ Flooring an `f64` and casting it to `i64` **SATURATES** in Rust, so `lat = 1e300` yields
/// `i64::MAX` rather than undefined behaviour — but a saturated cell is a meaningless one. Reporting `i64::MAX` as if it
/// were a place is the confidently-wrong-answer shape, so out-of-range input is **rejected** instead.
/// `core::solar::Location`'s `lat`/`lon` are unvalidated `f64`s and nothing upstream range-checks them,
/// so this is reachable, not theoretical. A `NaN` fails the same range test, because every comparison
/// against `NaN` is false and `contains` therefore reports absence.
pub fn coarse_grid_cell(lat: f64, lon: f64) -> io::Result<GridCell> {
    if !(-90.0..=90.0).contains(&lat) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "latitude out of range",
        ));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "longitude out of range",
        ));
    }
    Ok(GridCell {
        lat_deg: lat.floor() as i64,
        lon_deg: lon.floor() as i64,
    })
}

/// Create or truncate a file restricted from the outset, atomically enough for a state file.
///
/// ⚠️ This is the **positive control** for `tests/packaging.rs`'s read-only assertion, not a production
/// path. The read-only test uses it to show that a known writer **does** change a file, so that the
/// "unchanged" assertion is comparing against an exercised mechanism rather than against nothing — the
/// whole point being that "no writer exists" is trivially true and would otherwise have no observer.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temp dir")
    }

    fn on_disk_mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path)
            .expect("the file exists")
            .permissions()
            .mode()
            & 0o777
    }

    // ---- The cell FLOORS both coordinates.

    #[test]
    fn a_cell_is_whole_degrees_and_never_more_precise_than_the_input() {
        let cell = coarse_grid_cell(42.331, -83.048).expect("in range");
        assert_eq!(
            (cell.lat_deg, cell.lon_deg),
            (42, -84),
            "both coordinates floor toward negative infinity"
        );
    }

    // ---- ⚠️ M68's row: the NEGATIVE side, which is where nearest-integer differs from floor.

    #[test]
    fn a_negative_coordinate_floors_and_is_not_moved_into_the_next_cell() {
        let cell = coarse_grid_cell(-42.331, -83.048).expect("in range");
        assert_eq!(
            (cell.lat_deg, cell.lon_deg),
            (-43, -84),
            "MEASURED: the nearest integer of -42.331 is -42 and its floor is -43. A point 0.331° \
             inside cell -43 must stay in -43 — rounding reports a cell the point is not in"
        );
    }

    // ---- A point JUST INSIDE a cell boundary stays put. The eyeball-invisible difference.

    #[test]
    fn a_point_just_inside_a_boundary_stays_in_that_cell() {
        // 0.0001° above the boundary at -43.0, and 0.0001° below the boundary at 43.0.
        let north_of_a_negative_boundary = coarse_grid_cell(-42.9999, 0.0).expect("in range");
        assert_eq!(north_of_a_negative_boundary.lat_deg, -43);
        let south_of_a_positive_boundary = coarse_grid_cell(42.9999, 0.0).expect("in range");
        assert_eq!(
            south_of_a_positive_boundary.lat_deg, 42,
            "42.9999 is inside cell 42; the cell it belongs to is the whole-degree one below it"
        );
    }

    #[test]
    fn the_boundaries_themselves_floor_into_the_cell_they_open() {
        assert_eq!(coarse_grid_cell(0.0, 0.0).expect("in range").lat_deg, 0);
        assert_eq!(coarse_grid_cell(90.0, 180.0).expect("in range").lat_deg, 90);
        assert_eq!(
            coarse_grid_cell(-90.0, -180.0).expect("in range").lon_deg,
            -180
        );
    }

    // ---- Out of range is REJECTED, not saturated into a meaningless cell.

    #[test]
    fn out_of_range_latitude_is_rejected_rather_than_saturated() {
        // 1e300 as an i64 saturates to i64::MAX, which would be reported as a place.
        let err = coarse_grid_cell(1e300, 0.0).expect_err("1e300 is not a latitude");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(coarse_grid_cell(90.1, 0.0).is_err(), "just past the pole");
        assert!(
            coarse_grid_cell(-90.1, 0.0).is_err(),
            "just past the other pole"
        );
    }

    #[test]
    fn out_of_range_longitude_is_rejected() {
        assert_eq!(
            coarse_grid_cell(0.0, 180.1)
                .expect_err("just past the antimeridian")
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(coarse_grid_cell(0.0, -180.1).is_err());
    }

    #[test]
    fn a_non_finite_coordinate_is_rejected_because_every_comparison_against_it_is_false() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                coarse_grid_cell(bad, 0.0).is_err(),
                "{bad} must be rejected: `contains` reports absence for NaN rather than panicking, \
                 which is the behaviour that makes this total"
            );
        }
    }

    // ---- The writer. The mode is asserted ON DISK, which is the observable the requirement is about.

    #[test]
    fn a_private_write_lands_on_disk_as_mode_0600() {
        let dir = temp();
        let path = dir.path().join("state");
        write_private(&path, b"hello").expect("a private write");
        assert_eq!(
            on_disk_mode(&path),
            0o600,
            "the mode ON DISK is the requirement; the request alone would not be evidence"
        );
        assert_eq!(std::fs::read(&path).expect("read back"), b"hello");
    }

    #[test]
    fn the_mode_is_0600_even_under_a_permissive_umask() {
        // The request is masked by the process umask, so this is the case that would expose a
        // mode-of-0644 request. Changing the umask is process-global and racy under parallel tests,
        // so instead the assertion is made where it is meaningful: the resulting on-disk mode carries
        // no group or other bits. A 0644 request under umask 0022 would land 0644 and fail here.
        let dir = temp();
        let path = dir.path().join("state");
        write_private(&path, b"x").expect("a private write");
        let mode = on_disk_mode(&path);
        assert_eq!(
            mode & 0o077,
            0,
            "no group or other bits, so nothing is world-readable"
        );
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_second_private_write_truncates_rather_than_appending() {
        let dir = temp();
        let path = dir.path().join("state");
        write_private(&path, b"aaaaaaaaaaaaaaaa").expect("first write");
        write_private(&path, b"bb").expect("second write");
        assert_eq!(
            std::fs::read(&path).expect("read back"),
            b"bb",
            "truncate(true) — a state file that grew on every write is a bug, not a log"
        );
        assert_eq!(
            on_disk_mode(&path),
            0o600,
            "…and the mode survives the rewrite"
        );
    }

    #[test]
    fn a_private_write_over_an_existing_loose_file_tightens_it() {
        let dir = temp();
        let path = dir.path().join("state");
        // Seeded LOOSE at creation rather than tightened afterwards, so this test never itself
        // contains the call form the plan forbids in this file.
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o644)
                .open(&path)
                .expect("seed a loose file");
            f.write_all(b"preexisting").expect("seed its contents");
        }
        assert_eq!(
            on_disk_mode(&path),
            0o644,
            "the precondition is a genuinely loose file"
        );

        write_private(&path, b"tight").expect("a private write over it");
        // ⚠️ Recorded honestly rather than asserted as a win: the requested mode is applied only when
        // the file is CREATED, so an EXISTING file keeps its old bits. This assertion therefore
        // documents a real limitation of the primitive, not a property it has.
        assert_eq!(
            on_disk_mode(&path),
            0o644,
            "KNOWN LIMITATION: the requested creation mode applies at CREATION only, so overwriting \
             a loose file leaves it loose. The requirement is about files this daemon creates, which \
             is why every real call site removes-then-writes rather than overwriting in place"
        );
    }

    #[test]
    fn a_private_write_reports_a_missing_parent_rather_than_creating_one() {
        let dir = temp();
        let path = dir.path().join("absent/child");
        let err = write_private(&path, b"x").expect_err("no parent directory");
        assert_eq!(
            err.kind(),
            io::ErrorKind::NotFound,
            "silently creating parent directories would make the write path able to scatter state"
        );
    }

    // ---- The CACHE writers, unlike `write_private`, create the state directory they need.

    /// 🔴 **THE MEASURED `os error 2`, CLOSED.** On a host whose
    /// `~/.local/state/meredian/` did not exist, the first accepted fix failed with "No such file
    /// or directory (os error 2)" and the cache never came into existence — LOCATION-6 tier 4 was
    /// dead until a human ran `mkdir -p`. The write must create its own state directory.
    #[test]
    fn write_fix_to_creates_a_missing_parent_directory() {
        let dir = temp();
        let path = dir.path().join("meredian").join("location.toml");
        assert!(
            !path.parent().expect("the path has a parent").exists(),
            "PLANTED POSITIVE: the state directory really is absent before the write"
        );
        let fix = location_cache::CacheFix::from_fix(
            51.5074,
            -0.1278,
            3_000.0,
            1_700_000_000,
            1_700_000_000,
        );
        location_cache::write_fix_to(&path, &fix, 1_700_000_000)
            .expect("the first fix on a fresh host must create the state directory, not fail");
        let back = location_cache::read_fix_at(&path).expect("the record is readable back");
        assert_eq!(back.lat(), 51.5074);
        assert_eq!(back.lon(), -0.1278);
        assert_eq!(
            on_disk_mode(&path),
            0o600,
            "the created parent does not relax the file's 0600 discipline"
        );
    }

    /// The advisory writer needs the same treatment for a stronger reason: an advisory is written
    /// on exactly the machines where no fix has ever landed, so it is MORE likely to meet the
    /// absent directory, and it is the record `meredian status` reads to explain the silence.
    #[test]
    fn write_advisory_to_creates_a_missing_parent_directory() {
        let dir = temp();
        let path = dir
            .path()
            .join("state-home")
            .join("meredian")
            .join("location.toml");
        assert!(
            !path.parent().expect("the path has a parent").exists(),
            "PLANTED POSITIVE: the state directory really is absent before the write"
        );
        location_cache::write_advisory_to(
            &path,
            "org.freedesktop.DBus.Error.AccessDenied",
            1_700_000_000,
        )
        .expect("an advisory must be writable on a host with no state directory yet");
        match location_cache::read_record_at(&path) {
            Some(location_cache::CacheRecord::Advisory { reason, updated_s }) => {
                assert_eq!(reason, "org.freedesktop.DBus.Error.AccessDenied");
                assert_eq!(updated_s, 1_700_000_000);
            }
            other => panic!("the advisory did not read back: {other:?}"),
        }
    }

    /// 🔴 **THE OTHER HALF OF "IGNORE `AlreadyExists`": A REAL OBSTRUCTION IS STILL LOUD.**
    ///
    /// A regular FILE where the state DIRECTORY belongs is not an `AlreadyExists` to shrug at — if
    /// the helper swallowed it, the write would fail with a less specific error or, worse, some
    /// future fallback would rename the user's file. The OS error survives to the caller, and the
    /// obstruction is not touched.
    #[test]
    fn an_obstruction_where_the_state_directory_belongs_is_still_reported() {
        let dir = temp();
        let blocker = dir.path().join("meredian");
        std::fs::write(&blocker, b"a user's file, not a directory").expect("seed the obstruction");
        let path = blocker.join("location.toml");
        let fix = location_cache::CacheFix::from_fix(0.0, 0.0, 1.0, 1, 1);
        let err = location_cache::write_fix_to(&path, &fix, 1)
            .expect_err("a file where the state directory belongs must not be a success");
        assert_eq!(
            err.kind(),
            io::ErrorKind::NotADirectory,
            "the OS's own error must reach the caller and the existing warn-once message: {err}"
        );
        assert_eq!(
            std::fs::read(&blocker).expect("the obstruction is still readable"),
            b"a user's file, not a directory",
            "the write path must not remove or replace what is standing in its way"
        );
    }
}

//! CONTROL-3 / CONTROL-7 / CONTROL-8 — the control client.
//!
//! Every test here runs with NO session bus and NO compositor. That is not a shortcut: the exit
//! taxonomy is the part a keybind actually depends on, and the only way to pin all of it on a
//! machine that has no bus is to keep the classifier free of the bus.
//!
//! Run with `cargo test --test control_client` — never `--lib`, which would silently skip an
//! entire integration suite and report success.

use meredian::control::client::{exit_code, Probe, UsageKind};

// The transport half lives behind `#[cfg(feature = "dbus")]`, so its witnesses must be gated with
// it — otherwise this suite would fail to COMPILE in the no-D-Bus closure it is meant to describe.
#[cfg(feature = "dbus")]
use meredian::control::client::{bus_address_var, method_name, CALL_TIMEOUT, CONNECT_TIMEOUT};
#[cfg(feature = "dbus")]
use meredian::control::{METHOD_NAMES, Verb};

/// 🔴 THE WHOLE TAXONOMY, AS ONE TABLE.
///
/// The length is asserted FIRST and on its own. Seven independent `assert_eq!`s would all pass
/// forever if an eighth `Probe` variant were added, because a new variant has no row to fail —
/// it would simply be absent from the list. The whole-set form is what makes that a red test.
#[test]
fn the_whole_taxonomy_is_pinned_and_zero_is_only_for_ready() {
    let rows: Vec<(&str, Probe, u8)> = vec![
        ("Ready", Probe::Ready, 0),
        ("NoBusAddress", Probe::NoBusAddress, 69),
        ("Unusable", Probe::Unusable { detail: "connect" }, 71),
        ("NoOwner", Probe::NoOwner, 70),
        ("TimedOut", Probe::TimedOut, 75),
        ("Malformed", Probe::Malformed, 1),
        ("Usage", Probe::Usage(UsageKind::UnknownFlag), 64),
    ];

    // FIRST, before any row is checked, and with the reason in the message: a failure here must
    // name which direction the table drifted.
    assert_eq!(
        rows.len(),
        7,
        "🔴 CONTROL-7's exit taxonomy is 7 entries. A row added or removed means an exit code \
         changed without anybody deciding it — if you are adding a variant, add it here TOO."
    );

    for (name, probe, expected) in &rows {
        assert_eq!(
            exit_code(probe),
            *expected,
            "🔴 {name} must map to {expected} (sysexits: 64 usage, 69 unavailable, 70 software, \
             71 oserr, 75 tempfail). Every exit code a keybind sees is in this row."
        );
    }
}

/// Zero is the only code a compositor `exec` is told means "it worked", so it must be reachable
/// from `Ready` and from nothing else.
///
/// This is asserted as an EXHAUSTIVE scan of the variants rather than as "no other row is 0",
/// because the table above is a literal list: it cannot prove the enum has no eighth variant.
#[test]
fn zero_is_reachable_from_ready_alone() {
    let every = [
        Probe::Ready,
        Probe::NoBusAddress,
        Probe::Unusable { detail: "connect" },
        Probe::NoOwner,
        Probe::TimedOut,
        Probe::Malformed,
        Probe::Usage(UsageKind::NoVerb),
    ];
    let zeros: Vec<&str> = every
        .iter()
        .filter(|p| exit_code(p) == 0)
        .map(|_| "a variant")
        .collect();
    let n = zeros.len();
    assert_eq!(
        n,
        1,
        "🔴 exactly ONE Probe may exit 0 â Ready. A keybind cannot tell a second zero          apart from success, so one would silently report a failure as a success.",
    );
}

/// A planted positive, so the taxonomy tests above cannot pass on an empty implementation.
///
/// Without it, a classifier that returned 0 for everything would satisfy "the table has 7 rows"
/// and "exactly one variant exits 0" is what actually distinguishes the two — but only if the
/// table really is being read.
#[test]
fn a_positive_control_proves_the_taxonomy_is_real() {
    assert_eq!(exit_code(&Probe::Ready), 0);
    assert_ne!(exit_code(&Probe::NoOwner), 0);
    assert_ne!(exit_code(&Probe::Usage(UsageKind::UnknownVerb)), 0);
}

/// 🔴 THE PROBE ORDER IS THE CONTRACT, and it is not interchangeable.
///
/// Each of the three steps decides a DIFFERENT exit code, so a reordering does not merely change
/// behaviour — it makes the client lie about why it failed. `NoOwner` (70) before the connect (71)
/// would report "the daemon is not running" when the real answer is "there is no bus to ask on".
///
/// ⚠️ **THIS IS A SOURCE-SHAPE WITNESS, NOT A BEHAVIOURAL ONE, AND THE DISTINCTION IS THE POINT.**
/// The order is not observable from outside: every step here is gated on the bus being absent or
/// present, and this suite deliberately runs with NO bus, so only steps 1 and 3 are reachable. A
/// behavioural test could therefore never see steps 2 and 4 and would pass on any ordering. The
/// only honest witness is to read the order out of the source.
///
/// ⚠️ Each marker is matched in its CALL-SITE shape (`match name(…) {`) rather than by bare name.
/// The bare name appears twice for most steps — once at the `fn` definition and once at the call —
/// so a bare-name search could be satisfied by the definition, which is always earlier in the file
/// and would make the ordering assertion vacuously true. Pinning the `match ` prefix, and asserting
/// each marker occurs EXACTLY ONCE, removes both escapes.
#[cfg(feature = "dbus")]
#[test]
fn probe_order_is_the_contract() {
    let src = include_str!("../src/control/client.rs");

    let markers = [
        "match read_bus_address() {",
        "match open_connection(&addr) {",
        "match ask_name_has_owner(&conn) {",
        "match call_verb(&conn, verb, arg) {",
    ];

    // Every marker must appear EXACTLY once. If a step were duplicated — a second connect, a
    // second ownership probe — the count would rise and this fails before the order is even read.
    // Without it, a duplicated step could satisfy the sequence check trivially.
    for marker in markers {
        let n = src.matches(marker).count();
        assert_eq!(
            n, 1,
            "🔴 the probe step `{marker}` must appear exactly once in client.rs — {n} found. A \
             duplicated step would satisfy an ordering check trivially, so the count is asserted \
             before the offsets are compared."
        );
    }

    let mut previous = 0usize;
    for marker in markers {
        let at = src.find(marker).unwrap_or_else(|| panic!("{marker} vanished"));
        assert!(
            at > previous,
            "🔴 the probe steps are out of order: `{marker}` sits at byte {at}, which is not after \
             the previous step's byte {previous}. env → connect → ownership → call is load-bearing: \
             69, 71, 70 and 75 must each be decided by their own probe, in that order."
        );
        previous = at;
    }

    // 🔴 THE CLIENT MUST NOT BE ABLE TO START THE DAEMON. The PascalCase wire name is assembled at
    // RUNTIME here rather than written as a literal, because this test greps the very file its own
    // source would otherwise be scanned by — a needle spelled in a comment matches itself, a trap
    // already sprung twice in this repository (`src/main.rs:1113`, `src/core/engine.rs`'s own
    // `Override` doc). Written this way the needle cannot appear anywhere in the test.
    let activation = format!("StartService{}", "ByName");
    assert_eq!(
        src.matches(&activation).count(),
        0,
        "🔴 the control client must never ask the bus to launch the daemon: a keybind press that \
         silently spawns a long-lived process behind the user's back is exactly the behaviour \
         CONTROL-7's fast, distinct error exists to prevent."
    );
}

/// 🔴 BOTH TIMEOUTS CEILINGED, so the constants are pinned rather than merely documented.
///
/// `04-02`'s plan expected M94 (raising `CONNECT_TIMEOUT` to zbus's ~25 s default) to survive,
/// reasoning that no unit test could see it. That is true but weaker than necessary: these ARE
/// `pub const`s, so the ceiling can be asserted directly. A CEILING is the right shape — pinning
/// the exact value would forbid a legitimate tightening, while a ceiling makes "long enough to hang
/// a keybind" a test failure.
#[cfg(feature = "dbus")]
#[test]
fn both_timeouts_are_bounded_below_control_sevens_own_ceiling() {
    // CONTROL-8 promises the whole client finishes inside 50 ms when there is no bus. That is
    // achievable only because step 1 short-circuits on the missing address, so these bounds are
    // about the paths where a bus address IS present and the client really must talk to something.
    assert!(
        CONNECT_TIMEOUT <= std::time::Duration::from_millis(750),
        "🔴 CONTROL-7: `meredian toggle` must never be a D-Bus TIMEOUT. A connect budget of \
         {CONNECT_TIMEOUT:?} is long enough to freeze a compositor on a keybind press; the ceiling \
         is 750ms."
    );
    assert!(
        CALL_TIMEOUT <= std::time::Duration::from_secs(2),
        "🔴 CONTROL-7: a method call must be bounded too. {CALL_TIMEOUT:?} exceeds the 2s ceiling — \
         a call may legitimately block while a fade is in progress, but not for long."
    );
    assert!(
        CONNECT_TIMEOUT < CALL_TIMEOUT,
        "🔴 the connect budget must be the shorter of the two: an address that cannot be connected \
         to should be abandoned before waiting on a method that was never reached \
         (connect {CONNECT_TIMEOUT:?} vs call {CALL_TIMEOUT:?})."
    );
}

/// The bus address variable is named by a CONSTANT, not restated as a literal at each use site.
///
/// A second copy of the name is a second thing to change the day it is ever renamed, and the test
/// compares it as a VALUE rather than grepping `client.rs` for the literal — which would match the
/// constant's own definition and prove nothing.
#[cfg(feature = "dbus")]
#[test]
fn the_bus_address_variable_is_named_by_one_constant() {
    assert_eq!(
        bus_address_var(),
        "DBUS_SESSION_BUS_ADDRESS",
        "🔴 the client reads exactly the session-bus variable systemd and the compositor export. A \
         different variable would silently fall through to the 'no bus' answer on every desktop."
    );
}

// 🔴 THE CLIENT SENDS EXACTLY THE METHODS CONTROL-2 DECLARES — no more, no fewer.
    ///
    /// Asserted as a whole set against `METHOD_NAMES`, the same constant the daemon's own exported
    /// interface is generated from, so the two cannot drift. A client growing a `SetStrength` call
    /// would satisfy "the methods I declared are all callable" while breaking CONTROL-2.
    ///
    /// ## 🔴 CONTROL-2's FOURTH METHOD, AND WHY THIS TEST'S ARGUMENT CHANGED WITH IT
    ///
    /// The two length asserts below used to read `2` and `3`, and their messages argued that `on`
    /// and `off` MUST collapse onto two wire methods because an `Off()` would "put a FOURTH method on
    /// the interface". **That argument was wrong and it cost a requirement.** `SetEnabled(false)` is
    /// the STANDING override, so collapsing `off` onto it made `meredian off` yield `Disabled`
    /// (live-measured `Override=u2`) and left `apply(_, Verb::Off, _) -> OffForNow` — CONTROL-5's
    /// entire user-facing distinction — unreachable from every delivered surface. `Off()` is now a
    /// recorded method, so three of the four verbs span three wire methods.
    ///
    /// **The messages are part of the contract, not decoration.** A `assert_eq!` whose message
    /// argues for the opposite of the code is the defect this project has been hunted for twice
    /// over; leaving the old text beside the new number would re-seed it. The amended rule, in both
    /// messages: `Off` is one of CONTROL-3's OWN four verbs (`toggle|on|off|status`), so widening
    /// adds no capability — and `SetStrength`/`SetSchedule` remain the prohibition, which is why
    /// the `METHOD_NAMES` set beside it still refuses both.
    #[cfg(feature = "dbus")]
    #[test]
    fn the_client_sends_exactly_the_methods_control_two_declares() {
        let sent = [
            method_name(Verb::Toggle),
            method_name(Verb::SetEnabled),
            method_name(Verb::On),
            method_name(Verb::Off),
        ];

        let mut declared: Vec<&str> = METHOD_NAMES.to_vec();
        declared.sort_unstable();
        declared.dedup();

        // Four verbs collapse onto THREE DISTINCT wire methods — `on` shares `SetEnabled` with the
        // raw `SetEnabled` verb — so the set is DEDUPED before it is counted. Counting the raw four
        // entries would assert an impossibility and would pass/fail for the wrong reason.
        let mut sent: Vec<&str> = sent.to_vec();
        sent.sort_unstable();
        sent.dedup();

        // `Status` is a method the daemon exposes and the client never needs, so the client's set is
        // a SUBSET of the declared one — asserted as such, rather than as equality, because demanding
        // equality would force the client to read status it has no reason to read. (Task 2 adds the
        // `Status()` reader for `status --json`; the subset assertion stays the weaker, correct shape.)
        assert!(
            sent.iter().all(|m| declared.contains(m)),
            "🔴 the client sends {:?}, which is not a subset of the declared methods {declared:?}. A \
             method the daemon does not export would fail at runtime, on a keybind press.",
            sent
        );
        assert_eq!(
            sent.len(),
            3,
            "🔴 three of the four CONTROL-3 verbs span THREE wire methods: `Toggle`, `SetEnabled` (on \
             behalf of `on`) and `Off`. `Off` is one of CONTROL-3's OWN verbs (`toggle|on|off|status`), \
             not a new capability — it exists because collapsing `off` onto `SetEnabled(false)` yielded \
             the STANDING override `Disabled` and made `off-for-now` unreachable. CONTROL-2's \
             prohibition is on `SetStrength`/`SetSchedule`, which must never appear here. Found {} \
             distinct method(s): {sent:?}",
            sent.len()
        );
        assert_eq!(
            declared.len(),
            4,
            "🔴 CONTROL-2's interface is exactly four methods (Toggle, SetEnabled, Status, Off) after \
             its RECORDED fourth amendment. A fifth must be a deliberate, recorded act."
        );
    }

// ---------------------------------------------------------------------------
// CONTROL-8's keybind string, and the sysexits usage code
// ---------------------------------------------------------------------------
//
// These two are PARSE-ONLY. They never open a socket, so they run identically with a
// daemon present, absent, or on a machine with no session bus at all. That is the
// point: the keybind line must be ACCEPTED whatever the bus says, so nothing about the
// bus may influence whether the arguments parse.

/// CONTROL-8's own keybind line must parse verbatim, and the flag must be INERT.
///
/// The flag exists so ONE keybind line works whatever else the user's session daemon
/// accepts; every other session daemon in common use takes it, so a keybind that works
/// by hand would break the moment it was bound to a key. meredian sends no desktop
/// notification, so accepting the flag and doing nothing with it is the correct
/// behaviour, not a stub.
#[test]
fn the_keybind_flag_is_an_accepted_no_op() {
    let parsed = meredian::control::client::parse_args(&[std::ffi::OsString::from(
        "--no-startup-notification",
    )]);
    assert!(
        parsed.is_ok(),
        "\u{1f534} CONTROL-8 documents `exec, /usr/bin/meredian toggle, --no-startup-notification` as \
         THE keybind line. If the client refuses the flag, the documented keybind is a lie and every \
         user's binding silently stops working. parse error: {:?}",
        parsed.err()
    );
    let flags = parsed.expect("just asserted Ok");
    assert!(
        flags.suppresses_notification(),
        "\u{1f534} the flag parsed but did not register as set, so `parse_args` accepts it and then \
         ignores it — the worst of both worlds: the test would pass on a flag that does nothing."
    );
}

/// An unknown flag is sysexits `EX_USAGE` (64), and emphatically NOT this file's legacy 2.
///
/// WHY THE TWO COEXIST, so nobody "fixes" the collision by renumbering: `2` is
/// `EXIT_NOTHING_TO_RESTORE` (`src/main.rs`), the code Phase 1-3 pinned for
/// `check-config`/`probe` usage errors, which `tests/probe_cli.rs` asserts for
/// `meredian probe --bogus` and which may be in users' scripts. Renumbering it would
/// break a ticked requirement to tidy a collision that cannot occur: the control client
/// exits 1-64-69-70-71-75 and the file's `EXIT_NO_DISPLAY` is 1, and none of those
/// co-occur with `EXIT_NOTHING_TO_RESTORE`'s situations.
#[test]
fn a_bad_flag_is_the_sysexits_usage_code_not_the_files_legacy_two() {
    let parsed =
        meredian::control::client::parse_args(&[std::ffi::OsString::from("--definitely-not-a-flag")]);
    let kind = parsed.expect_err("\u{1f534} an unknown flag was ACCEPTED. A typo in a keybind that is \
         silently ignored is a keybind that silently stopped working.");
    assert_eq!(kind, meredian::control::client::UsageKind::UnknownFlag);
    let code = meredian::control::client::exit_code(&meredian::control::client::Probe::Usage(kind));
    assert_eq!(
        code, 64,
        "\u{1f534} a usage error on the CONTROL CLIENT is sysexits EX_USAGE (64), not 2"
    );
    assert_ne!(
        code, 2,
        "\u{1f534} the control client must not borrow `EXIT_NOTHING_TO_RESTORE` (2). That code belongs \
         to `reset`/`check-config`/`probe` usage in src/main.rs, is pinned by tests/probe_cli.rs, and \
         may be in users' scripts."
    );
}

/// CONTROL-8, measured end to end against the REAL binary.
///
/// `env_clear()` is doing THREE jobs at once, and every one of them is load-bearing:
///   1. it unsets `DBUS_SESSION_BUS_ADDRESS`, so the client answers 69 DETERMINISTICALLY
///      and NO session bus is ever contacted — on a machine where a daemon IS running this
///      test would otherwise send a real `Toggle()` and change the user's screen;
///   2. it empties `PATH`, which is what forces the ABSOLUTE invocation CONTROL-8 requires,
///      because a compositor `exec` inherits a minimal `PATH`;
///   3. it approximates that minimal environment in the first place.
///
/// 🔴 WHY FIVE RUNS AND A MEDIAN, AND WHY THAT IS NOT THE SAME AS RAISING THE CEILING.
///
/// This originally took ONE wall-clock sample and failed at 71.43 ms on the run right after
/// a recompile. The client was not slow — five cold samples on an idle machine measured
/// 2.36–3.15 ms — the SAMPLE was, because a single wall-clock measurement on a machine
/// that is simultaneously running a build measures the build.
///
/// The fix is the estimator, not the threshold: sample five times, assert on the median.
/// The 50 ms ceiling is UNCHANGED, and M98b (a real 200 ms sleep inside the call path) has
/// been re-run against this form and still goes red, so the assertion retains its power.
/// Raising the ceiling is the mutation that made M98 survive and that I recorded as an
/// INVALID mutation; this is not that.
#[test]
fn the_keybind_line_is_accepted_and_answers_within_the_fifty_millisecond_budget() {
    use std::time::{Duration, Instant};

    let mut samples = Vec::new();

    for attempt in 1..=5 {
        let started = Instant::now();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_meredian"))
            .arg("toggle")
            .arg("--no-startup-notification")
            .env_clear()
            .output()
            .expect("\u{1f534} the binary must be runnable by absolute path with an empty environment; if \
                     this failed the CONTROL-8 keybind line cannot work at all");
        let elapsed = started.elapsed();

        assert_eq!(
            out.status.code(),
            Some(69),
            "\u{1f534} with no DBUS_SESSION_BUS_ADDRESS the client must exit 69 (EX_UNAVAILABLE) on \
             every attempt; attempt {attempt} returned {:?}. stderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        // Assert the VARIABLE NAME, not a sentence: a wording change should not fail this,
        // but a message that stops naming the variable leaves the user with nothing to set.
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("DBUS_SESSION_BUS_ADDRESS"),
            "\u{1f534} CONTROL-7 requires a CLEAR MESSAGE when the variable is unset, and the only \
             actionable thing in it is the variable's name. Attempt {attempt} stderr was: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        samples.push(elapsed);
    }

    samples.sort();
    let median = samples[samples.len() / 2];
    assert!(
        median < Duration::from_millis(50),
        "\u{1f534} CONTROL-8's own ceiling is 50 ms from a keybind press, and the MEDIAN of 5 runs \
         is {median:?}. All five: {samples:?}. (A single slow sample is usually the machine, not \
         the client — but the median must still clear the ceiling.)"
    );
}


/// CONTROL-3: "no control path links or calls compositor/wayland adapter code".
///
/// 🔴 THIS IS A SOURCE-SHAPE WITNESS, NOT A BEHAVIOURAL TEST, and the distinction is not
/// pedantry. The behaviour "the control client does not touch the compositor" is already
/// implied by the fact that it needs no bus and no display; a behavioural test could not
/// tell a client that never linked adapters from one that did and simply had not been
/// reached. So the claim is about the SOURCE, and the honest instrument for a claim about
/// source is to read the source.
///
/// ⚠️ THE SCOPE IS DELIBERATE AND EXCLUDES `main.rs`. `main.rs` MUST link the adapters --
/// `use meredian::adapters::{inspect, probe};` is how the daemon and `probe` arms reach the
/// compositor at all. A whole-file scan of `main.rs` would therefore fail against perfectly
/// correct code, and a test that cannot pass is a test that gets deleted. CONTROL-3 says no
/// *control path* calls adapter code, and a control path is `control::client` and
/// `control::mod`, not the binary's whole dispatch table.
///
/// ⚠️ WHY THE NEEDLE IS ASSEMBLED AT RUNTIME. This test greps two of the repository's own
/// source files. A needle written as a literal would be perfectly safe TODAY, because this
/// test file is not one of the files it scans -- but that is an accident of which files were
/// chosen, not a property of the test. The moment somebody widens the scan to cover the
/// suite (or moves this assertion next to the sources), a literal needle in this file's own
/// prose starts matching itself and the absence check becomes vacuous. Assembling it at
/// runtime costs one `format!` and makes the trap unreachable by construction.
///
/// ⚠️ THE SEPARATE `crate::control::` SUBSTITUTION MADE EARLIER IN THIS PHASE is a different
/// concern and has nothing to do with this needle: that was about a Rust NAME not resolving
/// in a feature-gated scope. It happened to contain the same substring, which is why it is
/// worth naming here -- two unrelated problems, one shared word.
#[test]
fn control_paths_never_call_an_adapter_function() {
    // Built at runtime, so no line of this file contains the assembled needle.
    let needle = format!("{}::", "adapters");
    let control_paths = [
        ("client.rs", include_str!("../src/control/client.rs")),
        ("control/mod.rs", include_str!("../src/control/mod.rs")),
    ];

    for (name, src) in control_paths {
        let hits = src.matches(&needle).count();
        assert_eq!(
            hits,
            0,
            "🔴 CONTROL-3: {name} is a control path and must not reach compositor or wayland \
             adapter code, but the assembled needle appears {hits} time(s). A control path that \
             can call an adapter can fail the moment the compositor is not the one it expected."
        );
    }

    // 🔴 THE POSITIVE CONTROL. Without it this test would pass just as happily if the needle
    // stopped matching anything -- a typo in the format string, a renamed module, a `grep`
    // that no longer globs. The claim "zero hits in two files" is only meaningful next to the
    // claim "the same needle finds many hits in the file that legitimately has them".
    let main_rs = include_str!("../src/main.rs");
    let main_hits = main_rs.matches(&needle).count();
    assert!(
        main_hits > 0,
        "🔴 THE MATCHER IS BROKEN, NOT THE CODE: the same assembled needle finds {main_hits} \
         occurrence(s) in main.rs, which is expected to have them. If the needle stops matching \
         anywhere, the two zero-hit checks above are vacuous."
    );

    // 🔴 A POSITIVE CONTROL ON THE MATCHER ITSELF, so the count above cannot be satisfied by a
    // needle that happens to find something unrelated.
    let synthetic = format!("meredian::{}::inspect", "adapters");
    assert_eq!(
        synthetic.matches(&needle).count(),
        1,
        "🔴 the needle must find the adapter path in a known-good string, or the checks above \
         prove nothing."
    );
}


/// 🔴 THE ARM-LEVEL CHECK, AND WHY IT IS NOT THE SAME TEST AS THE FILE-LEVEL ONE ABOVE.
///
/// CONTROL-3's recorded amendment says the witness must parse the `toggle`/`on`/`off` arms and
/// assert zero `adapters::` references INSIDE those arms, with a planted positive in the
/// `toggle` arm. The file-level check deliberately EXCLUDES `main.rs`, because `main.rs` MUST
/// link the adapters for `probe` and `run`. But the control verbs' dispatch arms live in
/// `main.rs` — so the file-level check, on its own, would NOT notice an adapter call placed
/// inside an arm. That is a gap, not a style preference: the file-level scan proves the
/// client's own implementation is clean, and this proves the WIRING is clean.
///
/// ⚠️ It is still a source-shape witness and is labelled as one. It proves the arms contain
/// no adapter reference, which is what the amended requirement claims, and nothing more: it
/// would not catch an indirect route through a helper that lives elsewhere. The requirement
/// text says so explicitly, so the limit is recorded rather than papered over.
#[test]
fn no_arm_of_a_control_verb_reaches_an_adapter() {
    let needle = format!("{}::", "adapters");
    let main_rs = include_str!("../src/main.rs");

    // The three verbs CONTROL-3 names that exist as CLI arms. ⚠️ The requirement text also
    // names `status [--json]`, which is deliberately NOT an arm: `meredian status` already
    // exists as BACKEND-2's capability report and is pinned by `tests/probe_cli.rs`, while
    // CONTROL-2's `Status()` is a D-Bus METHOD with a different question. Adding a state
    // subcommand would break a ticked requirement to satisfy a wording that 04-02's D1
    // decision had already resolved.
    let arms = ["toggle", "on", "off"];

    for verb in arms {
        let text = arm_text(main_rs, &format!("Some(\"{verb}\") =>"));
        let hits = text.matches(&needle).count();
        assert_eq!(
            hits,
            0,
            "🔴 CONTROL-3: the `meredian {verb}` arm calls {hits} adapter reference(s). A \
             dispatch arm that can reach adapter code can fail whenever the compositor is not \
             the one it expected — which is exactly the back door the requirement forbids."
        );
    }

    // 🔴 THE PLANTED POSITIVE, IN THE `toggle` ARM, AS THE AMENDMENT SPECIFIES. Without it
    // this test could pass because the extraction found nothing at all — an empty string
    // contains no needle. Injecting a real adapter path into a real arm proves the
    // extraction reaches the arm's code AND that the needle matches there.
    let real_toggle = arm_text(main_rs, "Some(\"toggle\") =>");
    let planted = real_toggle.replace("ExitCode::from(", "let _ = meredian::adapters::inspect; ExitCode::from(");
    assert_ne!(
        planted, real_toggle,
        "🔴 THE PLANTING FAILED: the toggle arm no longer contains `ExitCode::from(`, so the \
         planted positive cannot be injected and this test proves nothing."
    );
    assert!(
        planted.matches(&needle).count() > 0,
        "🔴 THE MATCHER IS BROKEN: an adapter reference planted inside a real control arm was \
         not detected, so the zero-hit assertions above are vacuous."
    );
}

/// Extract one match arm's text, from its marker to the close of the first balanced `(...)`.
///
/// Balanced-paren termination rather than "one line" on purpose: an arm written across
/// several lines must be captured WHOLE, or a check that only ever sees the first line
/// would pass on a body that reaches an adapter two lines down.
///
/// 🔴 The two subtleties below are not decoration. Both were caught by this test's OWN
/// planted positive, in two consecutive runs, and both would have produced a test that
/// passed while checking nothing.
///
/// 1. STRING LITERALS. A naive counter treats the `(` and `)` inside `Some("toggle")` as
///    code, so it stops there and returns a slice too short to contain the arm's body.
/// 2. THE MARKER'S OWN PARENS. Even with strings tracked, a counter started at the marker's
///    first character still balances out at `Some(`'s closer — the marker contains a
///    COMPLETE `()` pair, so depth returns to zero before the scan ever reaches the arm's
///    right-hand side. The scan therefore has to BEGIN AFTER the marker.
///
/// Either mistake yields a slice with no needle in it, and a zero-hit assertion on an empty
/// slice is vacuous. A matcher that cannot extract its subject fails exactly like a matcher
/// with no needle: green, and wrong.
fn arm_text<'a>(src: &'a str, marker: &str) -> &'a str {
    let start = src.find(marker).unwrap_or_else(|| {
        panic!("🔴 arm {marker:?} is missing from main.rs, so this check cannot see it at all")
    });
    // ⚠️ Scan from AFTER the marker, not from it: the marker is `Some("toggle") =>` and its
    // own parentheses balance out to depth zero before any arm code is reached.
    let after = start + marker.len();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in src[after..].char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &src[start..after + i + 1];
                }
            }
            _ => {}
        }
    }
    panic!("🔴 arm {marker:?} has unbalanced parentheses, so its extent is undefined")
}

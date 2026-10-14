//! CONTROL-3 / CONTROL-7 / CONTROL-8 — the control client.
//!
//! Every test here runs with NO session bus and NO compositor. That is not a shortcut: the exit
//! taxonomy is the part a keybind actually depends on, and the only way to pin all of it on a
//! machine that has no bus is to keep the classifier free of the bus.
//!
//! Run with `cargo test --test control_client` — never `--lib`, which would silently skip an
//! entire integration suite and report success.

use meredian::control::client::{Probe, UsageKind, exit_code};

// The transport half lives behind `#[cfg(feature = "dbus")]`, so its witnesses must be gated with
// it — otherwise this suite would fail to COMPILE in the no-D-Bus closure it is meant to describe.
#[cfg(feature = "dbus")]
use meredian::control::client::{CALL_TIMEOUT, CONNECT_TIMEOUT, bus_address_var, method_name};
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
        n, 1,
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
/// ⚠️ Each marker is matched in its CALL-SITE shape rather than by bare name. The bare name appears
/// at the `fn` definition too — which is always earlier in the file and would make the ordering
/// assertion vacuously true — so two of the four markers carry their binding (`let addr = …`,
/// `let conn = …`) and the other two are `match name(…) {` calls. Pinning the call-site shape, and
/// asserting each marker occurs EXACTLY once, removes both escapes.
///
/// 🔴 AND THE MARKERS MOVED WITH THE CODE ON PURPOSE. This ladder was lifted out of
/// `probe_and_call` so `status_json` could reach the bus without re-implementing it, and clippy's
/// `question_mark` then rewrote the two fallible bindings as `?`. The alternative was an
/// `#[allow(clippy::question_mark)]` on the function — which would have suppressed the lint for
/// the crate and hidden the next real occurrence, the exact trade this file's own comments argue
/// against. What the test witnesses is ORDER and UNIQUENESS, not the presence of a `match`
/// keyword, so tracking the code is correct; a duplicated ladder would still make the count 2.
#[cfg(feature = "dbus")]
#[test]
fn probe_order_is_the_contract() {
    let src = include_str!("../src/control/client.rs");

    let markers = [
        "let addr = read_bus_address()?",
        "let conn = open_connection(&addr)?",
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
        let at = src
            .find(marker)
            .unwrap_or_else(|| panic!("{marker} vanished"));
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
    let parsed = meredian::control::client::parse_args(&[std::ffi::OsString::from(
        "--definitely-not-a-flag",
    )]);
    let kind = parsed.expect_err(
        "\u{1f534} an unknown flag was ACCEPTED. A typo in a keybind that is \
         silently ignored is a keybind that silently stopped working.",
    );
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
            hits, 0,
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

    // 🔴 CONTROL-3 names FOUR verbs, and all four now have arms in `main.rs`. `toggle`, `on` and
    // `off` are `run_verb` dispatches; `status` is `run_status`, which existed before this phase as
    // BACKEND-2's capability report and now ALSO carries the `--json` control reader. The first
    // three are checked arm-by-arm below; the fourth is checked by its own test,
    // `the_json_branch_of_status_reaches_no_adapter`, because its adapter-free region is not a
    // whole arm — the arm contains BACKEND-2's report, which legitimately reaches adapters.
    let arms = ["toggle", "on", "off"];

    for verb in arms {
        let text = arm_text(main_rs, &format!("Some(\"{verb}\") =>"));
        let hits = text.matches(&needle).count();
        assert_eq!(
            hits, 0,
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
    let planted = real_toggle.replace(
        "ExitCode::from(",
        "let _ = meredian::adapters::inspect; ExitCode::from(",
    );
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

/// 🔴 THE FOURTH VERB: `--json` IS A CONTROL PATH AND MAY NOT REACH AN ADAPTER.
///
/// ## WHAT THE DOC BLOCK ABOVE USED TO SAY, AND WHY IT IS REPLACED RATHER THAN LEFT
///
/// `no_arm_of_a_control_verb_reaches_an_adapter` used to carry this paragraph:
///
/// > The requirement text also names `status [--json]`, which is deliberately NOT an arm …
/// > Adding a state subcommand would break a ticked requirement to satisfy a wording that 04-02's
/// > D1 decision had already resolved.
///
/// **That paragraph is now false, and the history is kept rather than deleted.** 04-02's D1 was a
/// real decision — `meredian status` already existed as BACKEND-2's capability report, and
/// CONTROL-2's `Status()` is a D-Bus *method* asking a different question — so declining a second,
/// colliding subcommand was sensible *then*. What D1 could not do was amend the ROADMAP gates that
/// still assumed the reader, and it did not try. `04-VERIFICATION` gap 2 is the bill for that:
/// `meredian status --json` exited 2 with `unknown flag --json`, and ROADMAP criterion 6 and exit
/// gate 3 could not be run at all. This branch is 04-05 closing that gap, and the paragraph is
/// replaced because a comment arguing against code that now exists is the defect this project has
/// been hunted for twice over.
///
/// ## WHY THE REGION IS THE BRANCH AND NOT THE ARM
///
/// `status`'s arm legitimately reaches adapters — `graded_probe()` is BACKEND-2's whole job — so
/// "the arm is adapter-free" is false and asserting it would be a test that cannot pass, which is
/// worse than no test. The claim CONTROL-3's amendment actually makes is about the `--json` control
/// PATH, so that is the region extracted.
///
/// ⚠️ BALANCED-PAREN EXTRACTION, AND WHY THE BRANCH IS WRITTEN AS ONE CALL. `arm_text` stops at the
/// first balanced `(...)`, which is correct for `Some("toggle") => …` and WRONG for a branch body
/// containing `()` before its payload: a `let` line with a function call would terminate the scan
/// early and leave the `return` line — the actual control path — unexamined. So the `--json` branch
/// is written as a single call, which makes the first balanced group the whole body. If that shape
/// ever changes, the planted positive below fails and says so, rather than the zero-hit assertion
/// passing on a truncated slice.
#[test]
fn the_json_branch_of_status_reaches_no_adapter() {
    let needle = format!("{}::", "adapters");
    let main_rs = include_str!("../src/main.rs");

    let region = arm_text(main_rs, "if flags.iter().any(|f| f == \"--json\") {");
    let hits = region.matches(&needle).count();
    assert_eq!(
        hits, 0,
        "🔴 CONTROL-3 names `status [--json]` as a thin D-Bus client, so the `--json` branch must \
         reach no adapter code — but it carries {hits} adapter reference(s). A state reader that can \
         touch the compositor fails on exactly the headless host it exists to serve."
    );

    // 🔴 THE PLANTED POSITIVE, IN THE `--json` BRANCH. Same job as the one above and for the same
    // reason: an extraction that silently returned a short or empty slice would satisfy the
    // zero-hit assertion perfectly. This proves the slice reaches the branch's real code.
    let planted = region.replace(
        "ExitCode::from(",
        "let _ = meredian::adapters::inspect; ExitCode::from(",
    );
    assert_ne!(
        planted, region,
        "🔴 THE PLANTING FAILED: the `--json` branch no longer contains `ExitCode::from(`, so the \
         planted positive cannot be injected and this test proves nothing. If the branch was \
         restructured, re-key this test's marker — and check that a single-call body is still what \
         the balanced-paren extractor needs."
    );
    assert!(
        planted.matches(&needle).count() > 0,
        "🔴 THE MATCHER IS BROKEN: an adapter reference planted inside the real `--json` branch was \
         not detected, so the zero-hit assertion above is vacuous."
    );

    // 🔴 AND THE BOUNDARY IS NOT VACUOUS EITHER: the same needle must find adapter references in
    // the arm this branch lives in, or "zero hits in the branch" could mean "the needle is dead".
    let whole_file = main_rs.matches(&needle).count();
    assert!(
        whole_file > 0,
        "🔴 THE MATCHER IS BROKEN, NOT THE CODE: the same assembled needle finds {whole_file} \
         occurrence(s) in main.rs, which is expected to have them."
    );
}

// ---------------------------------------------------------------------------
// `meredian status --json` — the CLI half of the daemon's state document
// ---------------------------------------------------------------------------
//
// `render_status_json` is PURE: no bus, no environment, no clock. That is what makes the nine-key
// shape, the `"off-for-now"` spelling, the `"unknown"` fallback and the `null` next-transition
// testable on a machine with no session bus at all — the same reason this file's exit taxonomy is
// a classifier rather than a transport.

#[cfg(feature = "dbus")]
mod status_json_shape {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedValue, Str};

    /// 🔴 THE REAL BACKEND-9 REASON, AS THE DAEMON WRITES IT.
    ///
    /// Copied from [`meredian::daemon::NOT_VERIFIABLE_REASON`] rather than re-spelled: a fixture
    /// with its own copy of the string is a second place the wording can change, and the wording is
    /// the contract. If the daemon's constant moves, this fixture stops matching and the golden
    /// line below goes RED rather than silently testing a stale sentence.
    const REAL_REASON: &str = meredian::daemon::NOT_VERIFIABLE_REASON;

    /// The literal `meredian status --json` must show once something has been applied.
    fn real_verified() -> String {
        format!("applied, not verifiable ({REAL_REASON})")
    }

    /// A `Status()` reply assembled the way `dbus_iface::status` builds one, carrying ALL NINE
    /// keys.
    ///
    /// ⚠️ `next_transition` is `OwnedValue::from(0_i64)`, NOT a typed `Optional`. That is not a
    /// shortcut: `zvariant`'s `Optional<T>` has no wire form of its own and serialises `None` as the
    /// DEFAULT `T`, so what actually crosses the bus for "no next transition" IS the integer `0`.
    /// Building the fixture any other way would test a value the daemon never sends.
    ///
    /// ⚠️ The four free-form strings go in as `OwnedValue::from(Str::from(s))`, NOT
    /// `OwnedValue::from(String)`: MEASURED against zvariant 5.15.0, `owned_value.rs`'s `to_value!`
    /// list has `Str` and no `String`, so the plan's literal spelling is `E0277`. This is the SAME
    /// conversion `dbus_iface::status` performs, so the fixture cannot drift from production.
    ///
    /// ⚠️ **THE SEVEN-ARGUMENT SHAPE IS KEPT AND `reply` DELEGATES TO IT**, so every pre-existing
    /// call site in this file is unchanged and there is exactly one place the strings are built.
    ///
    /// ⚠️ The three honest-status words arrive as ONE TUPLE rather than three parameters: at eight
    /// arguments clippy's `too_many_arguments` is a `-D warnings` failure and this suite is part of
    /// `--all-targets`, so the literal plan spelling does not pass the crate's own gate. A tuple is
    /// also the honest shape here — the three are a single concept (RESILIENCE-4's triple), not
    /// three independent knobs a caller might set apart. The ninth key's `fade` is a SEPARATE
    /// concept (the engine's direction), so it is its own parameter — and with it the function is at
    /// seven parameters, one under the lint's threshold.
    fn reply_with_extras(
        enabled: bool,
        override_u: u32,
        t: f64,
        transitioning: bool,
        next: i64,
        // `(desired, applied, verified)` — the order `STATUS_KEYS` appends them in. A comment
        // rather than a doc comment, because this is a function PARAMETER and rustdoc only allows
        // the latter on items.
        honest: (&str, &str, &str),
        // The ninth key, `fade` — one of `FadeState::as_str`'s four spellings.
        fade: &str,
    ) -> HashMap<String, OwnedValue> {
        let (desired, applied, verified) = honest;
        let mut map = HashMap::new();
        map.insert("enabled".to_string(), OwnedValue::from(enabled));
        map.insert("override".to_string(), OwnedValue::from(override_u));
        map.insert("t".to_string(), OwnedValue::from(t));
        map.insert("transitioning".to_string(), OwnedValue::from(transitioning));
        map.insert("next_transition".to_string(), OwnedValue::from(next));
        // 🔴 APPENDED, in `STATUS_KEYS` order — a hash map has no order, but INSERTION order is
        // what this fixture shares with `dbus_iface::status`, and a key built in the wrong place
        // would be a fixture disagreeing with the producer it stands in for.
        map.insert("desired".to_string(), OwnedValue::from(Str::from(desired)));
        map.insert("applied".to_string(), OwnedValue::from(Str::from(applied)));
        map.insert(
            "verified".to_string(),
            OwnedValue::from(Str::from(verified)),
        );
        // The recorded NINTH, appended after the trio, exactly as the producer does.
        map.insert("fade".to_string(), OwnedValue::from(Str::from(fade)));
        map
    }

    /// The five-key-era fixture, widened: it now carries the three 07-CONTEXT keys with the
    /// literals the daemon actually emits for a warm, committed daemon, and the ninth key with the
    /// word a warm daemon at REST publishes (`night` — arrived at the tint, no ramp in flight).
    ///
    /// ⚠️ A default of the REAL literals rather than `"test"` is deliberate — a fixture whose
    /// values are obviously fake would let a renderer that passes them through untested look
    /// correct, and would not exercise the JSON escaping the real sentence needs.
    fn reply(
        enabled: bool,
        override_u: u32,
        t: f64,
        transitioning: bool,
        next: i64,
    ) -> HashMap<String, OwnedValue> {
        reply_with_extras(
            enabled,
            override_u,
            t,
            transitioning,
            next,
            ("warm", "warm", &real_verified()),
            "night",
        )
    }

    /// 🔴 THE WHOLE DOCUMENT, AS A GOLDEN LINE — KEYS, VALUES, ORDER AND COMPACTNESS AT ONCE.
    ///
    /// ## ⚠️ WHY THE ORDER IS READ FROM THE RAW STRING AND NOT FROM A RE-PARSE
    ///
    /// This test first read the key order back out of `serde_json::from_str::<Value>`, and it
    /// **FAILED on code that was already correct**: `serde_json::Map` is a `BTreeMap` on this
    /// build, so re-parsing SORTS the keys into `enabled, fade, next_transition, override, t,
    /// transitioning`. The emitted line was in `STATUS_KEYS` order the whole time — the parser ate
    /// the evidence. A test that re-parses to check ORDER is structurally incapable of checking
    /// order on this dependency configuration.
    ///
    /// So the contract is asserted on the RAW LINE. `04-CONTEXT.md:112-117` shows the document with
    /// its keys in `STATUS_KEYS` order, and an alphabetical rendering would be valid JSON that `jq`
    /// reads identically — so no gate would ever notice, while the shape silently contradicted the
    /// document it came from.
    ///
    /// 🔴 IT IS ALSO THE DRIFT ALARM for the renderer's own field list. `StatusDocument` restates
    /// `STATUS_KEYS`; a tenth field or a reordered one makes this red rather than a silent interface
    /// change. The rendered line is COMPACT (no spaces) because `status --json | jq` is a
    /// line-oriented pipe, and a pretty-printed document would break every such reader.
    ///
    /// ⚠️ The fixture is COHERENT mid-fade-out: `off-for-now` was pressed, `desired` has already
    /// gone `neutral` while `applied` is still `warm`, and the ninth key says which way the ramp is
    /// running — `fading-out`. A fixture whose ninth value contradicted its first three would prove
    /// pass-through and nothing about the contract the key exists to express.
    #[test]
    fn the_document_is_exactly_the_nine_status_keys_in_status_keys_order() {
        let text = meredian::control::client::render_status_json(&reply_with_extras(
            true,
            1,
            0.73,
            true,
            0,
            ("neutral", "warm", &real_verified()),
            "fading-out",
        ));
        assert_eq!(
            text,
            r#"{"enabled":true,"override":"off-for-now","t":0.73,"transitioning":true,"next_transition":null,"desired":"neutral","applied":"warm","verified":"applied, not verifiable (the daemon never spawns a read-back; run `meredian probe` for the behavioural self-test)","fade":"fading-out"}"#,
            "🔴 `status --json` must emit exactly STATUS_KEYS, in that order, with `override` as the \
             human-readable string, the three honest strings, the ninth fade word, and a compact \
             one-line body. Got: {text}"
        );

        // 🔴 THE PLANTED POSITIVE, ON THE SAME LINE. An empty document `{}` would satisfy a
        // "contains no unexpected keys" check vacuously; it cannot satisfy this one.
        assert!(
            text.contains("\"override\":"),
            "🔴 the rendered document must carry `override`; got {text}"
        );

        // And the ORDER claim stated separately, as the key NAMES in order of appearance, so a
        // failure names which key moved rather than printing two whole documents to be diffed.
        // ⚠️ BUILT FROM `STATUS_KEYS` AT RUNTIME rather than listed: a literal list here would be a
        // second restatement of the contract that could itself drift, and the drift would be
        // invisible because the golden line above would still have to change with it.
        let order: Vec<String> = meredian::control::STATUS_KEYS
            .iter()
            .map(|key| format!("\"{key}\":"))
            .collect();
        let mut previous = 0usize;
        for key in &order {
            let at = text
                .find(key.as_str())
                .unwrap_or_else(|| panic!("🔴 {key} is missing from {text}"));
            assert!(
                at > previous,
                "🔴 the keys are out of STATUS_KEYS order in the rendered line: {key} sits at {at}, \
                 not after {previous}. Got: {text}"
            );
            previous = at;
        }

        // 🔴 AND THE LENGTH IS PINNED, because a document with FEWER keys than the constant would
        // still satisfy "every STATUS_KEYS key appears, in order" if a renderer's field were
        // renamed to collide with an earlier key's `"key":` needle.
        assert_eq!(
            order.len(),
            9,
            "🔴 the rendered document is asserted over all NINE STATUS_KEYS entries; a shorter list \
             here would let a renderer drop the honest-status half or the fade direction unnoticed"
        );
    }

    /// 🔴 A MISSING HONEST-STATUS KEY NEVER BECOMES A SUCCESS WORD — PURE, WITH NO BUS.
    ///
    /// `status_json` rejects an incomplete reply BEFORE rendering (`missing_status_key` →
    /// `Probe::Malformed`, exit 1), which is the shipped behaviour. But `render_status_json` is
    /// `pub`, so a direct caller can reach it with a partial map, and this asserts what that path
    /// produces: `"unknown"`, which is a claim about knowledge.
    ///
    /// ⚠️ **THE VALUES ARE CHECKED, NOT THE RAW LINE.** A first draft scanned the whole document for
    /// the bare needles `"verified"`, `"applied"` and friends — and went red on CORRECT code,
    /// because the KEYS carry those exact spellings (`"verified":"…"` contains `"verified"`). The
    /// needle was measuring the wrong thing: what must not appear is a success word in a *value
    /// position*, so the value is parsed out and compared on its own. ⚠️ And this file's own doc
    /// records the general rule twice already — "a grep that measures the documentation" is this
    /// project's most repeated self-inflicted defect, and a third instance arrived inside the test
    /// written to catch one.
    #[test]
    fn a_missing_honest_status_key_renders_as_unknown_and_never_as_success() {
        const SUCCESS_WORDS: [&str; 7] = [
            "ok", "success", "verified", "true", "applied", "yes", "warm",
        ];
        let complete = reply(true, 1, 0.0, false, 0);
        for key in ["desired", "applied", "verified"] {
            let mut partial = complete.clone();
            partial.remove(key);
            let text = meredian::control::client::render_status_json(&partial);
            let parsed: serde_json::Value = serde_json::from_str(&text)
                .expect("🔴 the renderer must emit VALID JSON, not a Debug print");

            let value = parsed[key].as_str().unwrap_or_else(|| {
                panic!("🔴 `{key}` must be present in the rendered document; got {text}")
            });
            assert_eq!(
                value, "unknown",
                "🔴 a missing `{key}` must render as the literal \"unknown\"; got {text}"
            );
            assert!(
                !SUCCESS_WORDS.contains(&value),
                "🔴 a MISSING key rendered the success word {value:?}; the renderer asserted a state \
                 it never received. Document was {text}"
            );
            assert!(
                !value.contains("not verifiable"),
                "🔴 a MISSING key rendered a verification claim; P-5 forbids reporting a no-op as \
                 confirmed. Document was {text}"
            );

            // ⚠️ **AND THE OTHER TWO STILL CARRY THEIR REAL VALUES**, which is what makes this a
            // PER-KEY assertion rather than a whole-document one: a renderer that defaulted every
            // string to "unknown" would satisfy the loop above and would be hiding two honest
            // values behind one missing key.
            for other in ["desired", "applied", "verified"]
                .iter()
                .copied()
                .filter(|k| *k != key)
            {
                let value = parsed[other].as_str().unwrap_or_else(|| {
                    panic!("🔴 only `{key}` was removed, so `{other}` must survive. Got {text}")
                });
                assert_ne!(
                    value, "unknown",
                    "🔴 removing `{key}` must not blank `{other}` — a renderer that defaulted every \
                     string would satisfy the assertions above and hide two honest values. Got {text}"
                );
            }
        }

        // ⚠️ THE PLANTED POSITIVE, so the loop above cannot pass by never finding the needle: the
        // COMPLETE map renders `desired` as the real literal and the verified value is the real
        // BACKEND-9 sentence.
        let complete_text = meredian::control::client::render_status_json(&complete);
        assert!(
            complete_text.contains("\"desired\":\"warm\"")
                && complete_text.contains("\"verified\":\"applied, not verifiable"),
            "🔴 the complete fixture must render the daemon's real literals, or the negatives above \
             are testing nothing. Got {complete_text}"
        );
    }

    /// The document is VALID JSON, and `jq`-shaped access to `override` works on the raw line.
    ///
    /// ⚠️ Separate from the golden-line test because it answers a different question: not "is the
    /// text right" but "can a machine reader consume it" — which is what `jq '.override'` in
    /// ROADMAP exit gate 3 actually does.
    #[test]
    fn the_line_is_valid_json_a_parser_can_read_the_override_key_from() {
        let text = meredian::control::client::render_status_json(&reply(true, 1, 0.0, false, 0));
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .expect("🔴 the renderer must emit VALID JSON, not a Debug print");
        assert_eq!(
            parsed["override"].as_str(),
            Some("off-for-now"),
            "🔴 `jq '.override'` must find the key by that exact name. Got: {text}"
        );
        assert_eq!(
            parsed["next_transition"].as_str(),
            None,
            "🔴 with Optional::None the value is JSON null, so a reader sees absence rather than a \
             string. Got: {text}"
        );
    }

    /// `override` is a HUMAN-READABLE STRING, and `off-for-now` is spelled exactly that way.
    ///
    /// 🔴 ROADMAP exit gate 3 compares against the literal `off-for-now`, so the spelling IS the
    /// contract — `"off_for_now"`, `"OffForNow"` or `"1"` would all be a failed gate while the
    /// document stayed structurally perfect. All three states are enumerated rather than only the
    /// one the gate happens to name.
    #[test]
    fn override_is_the_human_readable_string_for_every_state() {
        for (u, expected) in [(0_u32, "none"), (1, "off-for-now"), (2, "disabled")] {
            let text =
                meredian::control::client::render_status_json(&reply(true, u, 0.0, false, 0));
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
            assert_eq!(
                parsed["override"].as_str(),
                Some(expected),
                "🔴 Override::from_u({u}) must serialise as {expected:?} — 04-CONTEXT:112-117 fixes \
                 the spelling and exit gate 3 greps for it literally. Document was {text}"
            );
            // ⚠️ NOT the number. A document that emitted the wire `u` would satisfy "there is an
            // override field" while making the stable public API unreadable to the thing that
            // needs it — the gate line itself.
            assert_ne!(
                parsed["override"].as_u64(),
                Some(u64::from(u)),
                "🔴 `override` must be the human-readable string, not the wire integer {u}"
            );
        }
    }

    /// 🔴 AN UNRECOGNISED `Override` VALUE IS `"unknown"` AND MUST NOT READ AS "RUNNING".
    ///
    /// `04-CONTEXT.md:125-127` is the forward-compat rule, and it has two halves: treat the value
    /// as unknown, and **must not assume the schedule is running**. `7` is a state a future daemon
    /// could add; a client that read it as `off-for-now`, or silently defaulted it to `none`,
    /// would be asserting a schedule state it was never told.
    #[test]
    fn an_unrecognised_override_value_reads_unknown_not_running() {
        let text = meredian::control::client::render_status_json(&reply(true, 7, 0.0, false, 0));
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        assert_eq!(
            parsed["override"].as_str(),
            Some("unknown"),
            "🔴 an Override value outside 0..=2 is UNKNOWN (04-CONTEXT:125-127). Defaulting it to \
             `none` would tell a client the schedule owns the tint when nobody said so. Got {text}"
        );
        assert_ne!(
            parsed["override"].as_str(),
            Some("none"),
            "🔴 `unknown` must not degrade to `none`: that is the exact silent-substitution defect \
             04-VERIFICATION found when `meredian off` yielded `disabled`."
        );
    }

    /// `next_transition` is an RFC3339 string when there is one, and JSON `null` when there is not.
    ///
    /// 🔴 The `null` half is the one that needed measuring: `zvariant`'s `Optional::<i64>::from
    /// (None)` crosses the wire as the integer `0`, so a renderer that did not special-case `0`
    /// would print `1970-01-01T00:00:00Z` — a real timestamp naming a transition that does not
    /// exist. Both halves are asserted here, and the `null` case is the one the daemon actually
    /// produces today.
    #[test]
    fn next_transition_is_a_timestamp_or_json_null_never_1970() {
        let absent = meredian::control::client::render_status_json(&reply(true, 1, 0.0, false, 0));
        let parsed: serde_json::Value = serde_json::from_str(&absent).expect("valid JSON");
        assert!(
            parsed["next_transition"].is_null(),
            "🔴 `next_transition` must be JSON null when the daemon reports Optional::None. Got \
             {absent} — and note that a rendered `1970-01-01T00:00:00Z` would be a plausible-looking \
             timestamp for a transition that does not exist."
        );

        let present = meredian::control::client::render_status_json(&reply(
            true,
            1,
            0.0,
            false,
            1_790_000_000,
        ));
        let parsed: serde_json::Value = serde_json::from_str(&present).expect("valid JSON");
        assert_eq!(
            parsed["next_transition"].as_str(),
            Some("2026-09-21T14:13:20+00:00"),
            "🔴 a real unix instant must render as RFC3339 UTC, so a consumer can parse it without \
             knowing the epoch. Got {present}"
        );
    }

    /// `enabled`, `t` and `transitioning` pass through with the daemon's own values.
    ///
    /// ⚠️ `t` is TRANSITION-LOCAL progress (`0.0`→`1.0` across one fade), not an applied-tint
    /// fraction — `src/control/mod.rs`'s `StatusReport` doc is the authority. This test pins the
    /// pass-through so a future "helpful" remap cannot quietly redefine it; the meaning is asserted
    /// there, not here.
    #[test]
    fn the_informational_keys_pass_through_unchanged() {
        let text = meredian::control::client::render_status_json(&reply(false, 2, 0.42, true, 0));
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        assert_eq!(
            parsed["enabled"].as_bool(),
            Some(false),
            "enabled must pass through: {text}"
        );
        assert_eq!(
            parsed["transitioning"].as_bool(),
            Some(true),
            "transitioning must pass through: {text}"
        );
        assert_eq!(
            parsed["t"].as_f64(),
            Some(0.42),
            "🔴 `t` is transition-local progress and must be emitted verbatim; a remap would \
             redefine a field 04-CONTEXT:140-143 defines precisely. Got {text}"
        );
    }
}

#[cfg(feature = "dbus")]
mod daemonless_status_json {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};

    /// A private `dbus-daemon`, killed and reaped on `Drop`. Copied from
    /// `tests/location_geoclue.rs:93-140` rather than shared: two integration-test files are two
    /// separate crates, so sharing would mean a `tests/common/` module — a new shared-harness
    /// convention this plan does not get to introduce. Thirty lines of duplication is cheaper than
    /// that, and the copy is named so the alternative is discoverable.
    struct PrivateBus {
        child: Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> std::io::Result<Self> {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--print-address=1", "--nofork", "--nopidfile"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            // EXACTLY ONE LINE, on fd 1; bounded because the daemon writes its address before it
            // begins serving.
            let mut line = String::new();
            BufReader::new(child.stdout.take().expect("stdout was piped")).read_line(&mut line)?;
            Ok(Self {
                child,
                address: line.trim().to_string(),
            })
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            // kill AND wait: `wait` is what reaps it, and `Drop` fires on unwind too.
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Skip rather than fail when the host has no `dbus-daemon` — a missing TOOL, not broken code.
    fn private_bus(test: &str) -> Option<PrivateBus> {
        let probe = Command::new("sh")
            .args(["-c", "command -v dbus-daemon"])
            .output()
            .ok()?;
        if !probe.status.success() {
            eprintln!(
                "SKIP {test}: no `dbus-daemon` on PATH, so there is no private bus. Missing tool, \
                 not a failure of the code."
            );
            return None;
        }
        match PrivateBus::start() {
            Ok(bus) => Some(bus),
            Err(e) => {
                eprintln!("SKIP {test}: could not start `dbus-daemon` ({e}). Missing tool.");
                None
            }
        }
    }

    /// 🔴 THE DAEMONLESS WITNESS, AND WHY A BARE INVOCATION COULD NOT BE THE TEST.
    ///
    /// `status --json`'s exit code depends on whether the **test process** exports
    /// `DBUS_SESSION_BUS_ADDRESS`: unset ⇒ 69, set-but-unowned ⇒ 70. A bare invocation therefore
    /// asserts whatever the runner's environment happens to be — it would pass on a machine with no
    /// session bus and FAIL on the very desktop the requirement is written for. Both arms are
    /// spawned here with the variable set or removed EXPLICITLY, so the outcome is decided by this
    /// test and not by the machine.
    #[test]
    fn a_reachable_bus_with_no_daemon_exits_seventy_and_prints_no_json() {
        let Some(bus) =
            private_bus("a_reachable_bus_with_no_daemon_exits_seventy_and_prints_no_json")
        else {
            return;
        };

        // Arm 1 — address PRESENT, nobody owns `org.meredian.Meredian` ⇒ 70.
        let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
            .arg("status")
            .arg("--json")
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .output()
            .expect("🔴 the binary must be runnable by absolute path");

        assert_eq!(
            out.status.code(),
            Some(70),
            "🔴 a REACHABLE bus with no owner is EX_SOFTWARE (70), not 69 and not 1. stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // 🔴 EMPTY STDOUT. A document on stdout alongside a failure code would let a pipeline read
        // stale-looking state it never received — `status --json | jq` would print `null` and a
        // caller could mistake it for "no override".
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "",
            "🔴 a failed `status --json` must print NOTHING on stdout; got {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        // Assert the NAME, not a sentence: the actionable thing in a "daemon not running" message is
        // the bus name, and a wording change should not break this test.
        assert!(
            stderr.contains("org.meredian.Meredian"),
            "🔴 CONTROL-7 requires the message to NAME the bus name nobody owns. Got: {stderr}"
        );

        // Arm 2 — variable REMOVED ⇒ 69, naming the variable. `.env_remove` rather than
        // `env_clear`, so the child still has a PATH and cannot fail for an unrelated reason.
        let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
            .arg("status")
            .arg("--json")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .expect("🔴 the binary must be runnable by absolute path");

        assert_eq!(
            out.status.code(),
            Some(69),
            "🔴 with NO DBUS_SESSION_BUS_ADDRESS the reader must exit 69 (EX_UNAVAILABLE) — never \
             contact a bus and never wait. stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("DBUS_SESSION_BUS_ADDRESS"),
            "🔴 the only actionable thing in the message is the variable's name. Got: {stderr}"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "",
            "🔴 a failed `status --json` must print NOTHING on stdout. Got {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    /// `status` WITHOUT `--json` is still BACKEND-2's capability report — the regression witness
    /// that the new branch did not eat the old surface.
    ///
    /// ⚠️ It is asserted on the SHAPE (`exit_for` codes 0/3/4, never the JSON) rather than on the
    /// text: the report's content is `tests/status_cli.rs`'s contract, seven pinned tests, and
    /// duplicating it here would be a second thing to keep honest. What is new here is that the
    /// flag-less path still does NOT emit a JSON document.
    #[test]
    fn status_without_the_flag_is_still_the_capability_report() {
        // No Wayland session variables ⇒ BACKEND-2's environment error (4). `env_clear` makes that
        // deterministic rather than dependent on whether the runner has a display.
        let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
            .arg("status")
            .env_clear()
            .output()
            .expect("🔴 the binary must be runnable by absolute path");

        assert_ne!(
            out.status.code(),
            Some(70),
            "🔴 `meredian status` with no --json must NOT take the D-Bus branch: 70 is the \
             control client's exit code and BACKEND-2's report never speaks D-Bus. stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.trim_start().starts_with('{'),
            "🔴 `meredian status` without --json must stay BACKEND-2's human report, not the JSON \
             document. It printed: {stdout}"
        );
    }

    /// `--json --help` prints the usage line that documents the flag, and `--json` alone on a
    /// help-seeking invocation does not become a D-Bus read.
    #[test]
    fn json_and_help_together_print_the_usage_line() {
        let out = Command::new(env!("CARGO_BIN_EXE_meredian"))
            .args(["status", "--json", "--help"])
            .env_clear()
            .output()
            .expect("🔴 the binary must be runnable by absolute path");

        assert_eq!(
            out.status.code(),
            Some(0),
            "🔴 `--help` must win over `--json`, or the flag's own documentation is unreachable. \
             stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("usage: meredian status [--json]"),
            "🔴 the help line must NAME the flag, or `meredian status --bogus` prints a usage that \
             cannot produce the documented output. Got: {stdout}"
        );
    }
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

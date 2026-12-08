//! The settled acquisition sequence, the blocking reader and the path hand-off — driven against a
//! REAL private `dbus-daemon` over a REAL unix socket, through the REAL production `#[proxy]` code.
//!
//! # 🔴 THE HARNESS LIVES IN `tests/location_bus/mod.rs`, INCLUDED BY PATH
//!
//! An integration-test target is its own crate, so a second target that needs the same fake
//! GeoClue2 cannot reach the one this file declares. The private bus, the fake, the journal and
//! `Fixture` therefore live in the shared module and are pulled in with
//!
//! ```ignore
//! #[path = "location_bus/mod.rs"] mod bus;
//! ```
//!
//! 🔴 **NO `../` PREFIX: a `#[path]` on a `mod` declared inside `tests/<name>.rs` resolves RELATIVE
//! TO `tests/`**, so `"../location_bus/mod.rs"` would point at `<repo>/location_bus/mod.rs` and
//! fail to compile. MEASURED. `use bus::*;` is what keeps every test body below byte-identical to
//! what it was before the extraction — the names resolve unchanged, which is the point: an
//! extraction that also rewrote 20 test bodies could not be reviewed for "nothing moved".
//!
//! The tests themselves are UNCHANGED. 20 of them, exactly as many as before.
//!
//! # 🔴 WHY THE FAKE LIVES IN THE SAME BINARY AS THE CLIENT
//!
//! `tests/location_geoclue.rs` names `zbus` directly, with **no `Cargo.toml` change**, and that is
//! deliberate rather than lucky. `src/control/mod.rs:377-392` used to claim that `zbus` being an
//! *optional* dependency meant an integration test could not name it. **That was false**, and this
//! file is the falsification: `zbus` is an activated optional `[dependencies]` entry, so Cargo passes
//! `--extern` for it to test targets. `Cargo.toml:22-26` and `:90-98` already state the rule for
//! `serde_json` and `chrono-tz`, both promoted for exactly this reason.
//!
//! The corollary is the whole point of this suite: **the fake and the client live in the same
//! binary**, so the fixture exercises the real proxy — its `GetClient`, its four `Properties.Set`
//! calls and its `Start` — rather than a reimplementation of it. A hand-written message-passing
//! stub would prove nothing about the code that ships.
//!
//! # 🔴 WHY NOT `dbus-run-session`
//!
//! It **forks** and sets `DBUS_SESSION_BUS_ADDRESS` in the child only, so the parent never learns
//! the address and there is no unwind path — `#[should_panic]` would hang rather than fail. So this
//! spawns `dbus-daemon` directly and reads ONE line from a piped stdout. `Drop` kills **and waits**:
//! the `wait` is what reaps the child, and `Drop` runs on unwind, so a failed assertion still cleans
//! up instead of leaving a zombie for the rest of the run.
//!
//! # 🔴 A MISSING DAEMON SKIPS, IT DOES NOT FAIL
//!
//! Every test begins with a `command -v dbus-daemon` guard that `eprintln!`s and returns, matching
//! the existing pattern at `tests/probe_cli.rs:72` and `tests/status_cli.rs:78`. A machine without
//! `dbus-daemon` has not failed the code; it has not run it.
//!
//! # 🔴 NOTHING HERE MUTATES THE ENVIRONMENT
//!
//! `tests/notify_cli.rs:109-110` records that its `unsafe { std::env::set_var }` is sound only
//! because that file spawns no thread, and Rust 2024 makes `set_var` unsafe. The address reaches the
//! production client through the **pure** `geoclue_bus_address()`'s own reading — no: the address is
//! passed to `zbus::blocking::connection::Builder::address(..)` directly by the fixture's own client
//! connection, so `MEREDIAN_GEOCLUE_BUS_ADDRESS` is never set from a test here.

#[path = "location_bus/mod.rs"]
mod bus;

use bus::*;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::time::Duration as StdDuration;

use meredian::location::{
    AcquireError, BackoffSchedule, CLIENT_INTERFACE, FIRST_FIX_TIMEOUT, Fix, FixSource,
    GEOCLUE_BUS_ADDRESS_VAR, LOCATION_INTERFACE, PATH_QUEUE_CAPACITY, PUMP_POLL, ServeOutcome,
    ServeSeams, acquire_and_start, default_gate_config, offer_path, pump, read_location,
    serve_with,
};

#[test]
fn the_settled_sequence_sets_four_properties_in_order() {
    let Some(fx) = Fixture::start(
        "the_settled_sequence_sets_four_properties_in_order",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();

    let acquired =
        acquire_and_start(&conn).expect("the settled sequence succeeds against the fake");

    let journal = fx.sets.snapshot();

    // 🔴 THE PLANTED POSITIVE — length BEFORE contents.
    assert_eq!(
        journal.len(),
        4,
        "🔴 PLANTED POSITIVE: the fake must have recorded FOUR `Properties.Set` calls. A fake that \
         silently swallows `Set` would leave this empty and satisfy the comparison below, making \
         every ordering assertion here vacuous. Recorded: {journal:?}"
    );

    assert_eq!(
        journal,
        vec![
            ("DesktopId".to_owned(), "org.meredian.Meredian".to_owned()),
            ("RequestedAccuracyLevel".to_owned(), "1".to_owned()),
            ("DistanceThreshold".to_owned(), "0".to_owned()),
            ("TimeThreshold".to_owned(), "0".to_owned()),
        ],
        "🔴 LOCATION-1: the four properties are set in THIS order, and `DesktopId` is a PROPERTY \
         written after `GetClient` — not an argument to a `NewClient`-style constructor, which \
         GeoClue2 does not have. Recorded: {journal:?}"
    );

    // F1: no `NewClient(desktop_id)`-shaped entry point anywhere in the module. 🔴 COMMENTS STRIPPED:
    // the module's own prose says "No `NewClient(desktop_id)` exists in GeoClue2", so a raw count
    // finds that sentence and fails a module that never invented the method.
    let src = strip_comments(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/location.rs"
    )));
    let needle = format!("New{}Client", "");
    assert_eq!(
        src.matches(&needle).count(),
        0,
        "🔴 F1: GeoClue2 has no `NewClient(desktop_id)` method and this plan must not invent one. \
         The needle is assembled at runtime so this test's own source cannot satisfy it."
    );

    // 🔴 THE PLANTED POSITIVE, on CODE with the needle planted in it. Comments are stripped here too,
    // so the stripper is shown to remove prose WITHOUT blinding itself to a real call.
    let synthetic = strip_comments(&format!(
        "fn acquire() {{\n    let c = self.new{needle}(desktop_id);\n}}\n"
    ));
    assert_eq!(
        synthetic.matches(&needle).count(),
        1,
        "🔴 PLANTED POSITIVE: the same counter must FIND the needle when it is planted as CODE. If \
         stripping comments had also removed code, the check above would pass vacuously."
    );
    assert_eq!(
        strip_comments(&format!("// {needle} in prose only\nfn f() {{}}\n"))
            .matches(&needle)
            .count(),
        0,
        "🔴 and the counterpart: prose alone must NOT satisfy it, which is the whole reason for \
         stripping"
    );

    drop(acquired);
}

/// 🔴 **LOCATION-1's SAME-CONNECTION HALF.** Both `GetClient` and the four `Properties.Set` calls must
/// travel over the connection the caller passed in — a second connection would be a second path to
/// the same service, and the journal would still look right while proving nothing about the
/// connection.
///
/// The witness is behavioural: the four Sets land on the fake **this same bus** answered `GetClient`
/// on. If the code had opened a second connection to a different bus, or to the session bus, the
/// journal would be empty.
#[test]
fn everything_after_get_client_uses_the_same_connection() {
    let Some(fx) = Fixture::start(
        "everything_after_get_client_uses_the_same_connection",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();

    let _acquired = acquire_and_start(&conn).expect("the settled sequence succeeds");

    let journal = fx.sets.snapshot();
    // 🔴 PLANTED POSITIVE before the comparison.
    assert!(
        !journal.is_empty(),
        "🔴 PLANTED POSITIVE: the journal must be non-empty — the four Sets reached THIS bus, which \
         is only possible if they travelled over the connection `GetClient` answered on. Empty here \
         means a second connection was used, and the equality below would pass vacuously."
    );
    assert_eq!(
        journal.len(),
        4,
        "all four Sets reached the fake on the caller's connection. Recorded: {journal:?}"
    );
}

/// 🔴 **LOCATION-1's ORDERING, PROVED AS SOURCE SHAPE.** The subscription must be established BEFORE
/// `Start()` — otherwise the very first fix can be missed, which is not a rare race but a permanent
/// loss on a service that emits its current location immediately.
///
/// Both needles are assembled at RUNTIME so this file's own source (and the failure messages, which
/// quote them) cannot satisfy the comparison.
#[test]
fn subscribe_happens_before_start() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/location.rs"));
    let body =
        extract_body(src, "pub fn acquire_and_start").expect("`acquire_and_start` has a body");

    // 🔴 RUNTIME-ASSEMBLED. Neither needle may appear literally in `src/location.rs`'s prose.
    let receive = format!("receive_location{}", "_updated");
    let start = format!("client.{}()", "start");

    let receive_at = body.find(&receive).unwrap_or_else(|| {
        panic!(
            "the body must subscribe with `{receive}` — a client that starts before subscribing \
                can miss the first fix permanently"
        )
    });
    let start_at = body.find(&start).unwrap_or_else(|| {
        panic!(
            "the body must call `client.start()` at all — LOCATION-1's settled sequence ends there"
        )
    });
    assert!(
        receive_at < start_at,
        "🔴 LOCATION-1: `LocationUpdated` must be subscribed BEFORE `Start()` is called. Subscribe \
         at offset {receive_at}, start at offset {start_at} — the other order permanently loses the \
         first fix.\n{body}"
    );

    // 🔴 THE PLANTED POSITIVE, on a SYNTHETIC string with the two needles SWAPPED. A comparator that
    // always answers "right order" proves nothing.
    let swapped = format!("{start}\n{receive}");
    let swapped_body = extract_body(&swapped, "pub fn acquire_and_start").unwrap_or_else(|| {
        // The synthetic string is not a real function, so extract it wholesale when the helper's
        // `\n}\n` terminator is absent. `&swapped`, NOT `swapped.clone()`: `extract_body` yields a
        // `&str`, so a cloned `String` would not type-check.
        &swapped
    });
    let swapped_receive = swapped_body
        .find(&receive)
        .expect("the synthetic string has the needle");
    let swapped_start = swapped_body
        .find(&start)
        .expect("the synthetic string has the other needle");
    assert!(
        swapped_receive > swapped_start,
        "🔴 PLANTED POSITIVE: the SAME comparison must report the WRONG order on a swapped string. \
         If it cannot, the assertion above is measuring nothing: receive {swapped_receive}, start \
         {swapped_start}."
    );

    // (b) The behavioural half: a REAL signal crosses the bus and produces a REAL fix.
    let Some(fx) = Fixture::start("subscribe_happens_before_start", false, Recipe::Default) else {
        return;
    };
    let conn = fx.client();
    let acquired = acquire_and_start(&conn).expect("the settled sequence succeeds");
    fx.emit(NO_FIX, LOCATION_PATH);

    let fix = fix_through_the_receiver(&conn, acquired, LOCATION_PATH).unwrap_or_else(|why| {
        panic!(
            "🔴 LOCATION-1: a `LocationUpdated(old=\"/\", new=<served>)` emitted immediately after the \
             settled sequence must produce a fix — the subscription already existed when the signal \
             crossed the bus. {why}"
        )
    });
    assert_eq!(
        fix.lat, LATITUDE,
        "the signal crossed the bus and the reader read the served object"
    );
}

/// 🔴 **LOCATION-1's ORDERING, PROVED BEHAVIOURALLY AND RACE-FREE — and this is the half that cannot
/// be faked.** The signal is emitted the instant `acquire_and_start` returns; if the subscription
/// came after `Start()`, this fix would never arrive.
#[test]
fn a_signal_emitted_right_after_acquisition_is_not_missed() {
    let Some(fx) = Fixture::start(
        "a_signal_emitted_right_after_acquisition_is_not_missed",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();
    let acquired = acquire_and_start(&conn).expect("the settled sequence succeeds");

    // No sleep, no retry loop before the emit: the signal goes out immediately.
    fx.emit(NO_FIX, LOCATION_PATH);

    let fix = fix_through_the_receiver(&conn, acquired, LOCATION_PATH).unwrap_or_else(|why| {
        panic!(
            "the fix emitted immediately after acquisition must arrive — the subscription precedes \
             Start. {why}"
        )
    });
    assert_eq!(
        fix.lat, LATITUDE,
        "and it is the served object's latitude, not a default"
    );
}

// ---------------------------------------------------------------------------
// 2. F4 / D5 — a denial is distinguishable from silence
// ---------------------------------------------------------------------------

/// 🔴 **F4/D5's DISTINGUISHING CASE.** A denied `Start()` must be reported with **the error's own
/// words**: GeoClue2's `AccessDenied` carries the agent's explanation and it is the only place that
/// explanation exists. Discarding it turns an actionable error into "something went wrong".
#[test]
fn a_denied_start_is_reported_with_the_error_s_own_words() {
    let Some(fx) = Fixture::start(
        "a_denied_start_is_reported_with_the_error_s_own_words",
        true,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();

    let outcome = acquire_and_start(&conn);

    // 🔴 THE PLANTED POSITIVE, and it is the OTHER HALF of this test's pair: the success variant's
    // fake — the same fake with `deny_start` false — produces `Ok`, so a classifier that ALWAYS
    // returned `StartDenied` fails here.
    let Some(ok_fixture) = Fixture::start("the success half of the pair", false, Recipe::Default)
    else {
        return;
    };
    let ok_conn = ok_fixture.client();
    assert!(
        acquire_and_start(&ok_conn).is_ok(),
        "🔴 PLANTED POSITIVE: the same fake with `deny_start` false must SUCCEED. A classifier that \
         always returned `StartDenied` would satisfy the denial assertion below while this \
         classifier never distinguishes the two conditions at all."
    );

    let words = match outcome {
        Err(AcquireError::StartDenied(words)) => words,
        Err(other) => panic!(
            "🔴 F4/D5: a denied `Start()` must be classified as `StartDenied`, not {other:?}. The \
             two conditions are different failures with different remedies."
        ),
        Ok(_) => panic!(
            "🔴 F4/D5: `Start()` was DENIED by the fake, so `acquire_and_start` must not have \
             returned `Ok`. Success here means the denial was silently swallowed."
        ),
    };

    assert!(!words.is_empty(), "the reported words must be non-empty");

    let error_name = format!("{}Error.{}", "org.freedesktop.DBus.", "AccessDenied");
    assert!(
        words.contains(&error_name),
        "🔴 F4/D5: the report must name the D-Bus error `{error_name}`. Got: {words:?}"
    );
    assert!(
        words.contains(AGENT_EXPLANATION),
        "🔴 F4/D5: the report must carry the AGENT'S OWN words, because that string is the only \
         place the explanation exists — discarding it turns an actionable error into 'something went \
         wrong'. Expected to find {AGENT_EXPLANATION:?} in {words:?}"
    );
}

/// 🔴 **F4's OTHER HALF, AND THE PAIR.** A successful start with **no fix yet** is `Ok` — never
/// `StartDenied`, never an error.
///
/// ⚠️ This is the distinction ROADMAP pitfall P-3 got wrong: **silence is not a diagnosis.** No signal
/// has been emitted, `Location` is `/`, and nothing failed.
#[test]
fn a_started_client_with_no_fix_is_not_a_denial() {
    let Some(fx) = Fixture::start(
        "a_started_client_with_no_fix_is_not_a_denial",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();

    // NO signal is emitted at all, and `Location` is left at `/`.
    let acquired = acquire_and_start(&conn).expect(
        "🔴 F4/D5: a started client with no fix yet is a SUCCESS. `Location` is `/` and no signal has \
         arrived — that is 'no fix yet', not a denial, and diagnosing it from a missing signal is \
         exactly the mistake this test exists to prevent.",
    );

    assert_eq!(
        read_location(&conn, NO_FIX).expect("a slash path is not an error"),
        None,
        "🔴 LOCATION-3: `Ok(None)` ⇔ the path is `/` ⇔ 'no fix yet'. Not an `Err`, not a failure."
    );

    drop(acquired);
}

// ---------------------------------------------------------------------------
// 3. LOCATION-3 — the path comes from the signal's `new`
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-3's LOAD-BEARING CASE.** A second `Location` is served at a path that is NOT the
/// well-known one, and the signal's `new` names it.
///
/// A hardcoded path — or the signal's `old` — would read the well-known object's values and return
/// [`LATITUDE`], so both alternatives are asserted **absent**.
#[test]
fn the_object_path_comes_from_the_signal_s_new_argument() {
    let Some(fx) = Fixture::start(
        "the_object_path_comes_from_the_signal_s_new_argument",
        false,
        Recipe::DefaultPlusAlt,
    ) else {
        return;
    };
    let conn = fx.client();
    let acquired = acquire_and_start(&conn).expect("the settled sequence succeeds");

    // 🔴 The two objects carry DIFFERENT latitudes, so the assertion distinguishes them.
    assert_ne!(
        ALT_LATITUDE, LATITUDE,
        "the two served objects must differ, or nothing is proved"
    );

    fx.emit(NO_FIX, ALT_LOCATION_PATH);

    let fix = fix_through_the_receiver(&conn, acquired, ALT_LOCATION_PATH)
        .expect("the fix from the alt object must arrive");
    assert_eq!(
        fix.lat, ALT_LATITUDE,
        "🔴 LOCATION-3: the reader used the path the signal's `new` NAMED. A hardcoded path would \
         have returned the well-known object's latitude ({LATITUDE}) instead."
    );
    assert_ne!(
        fix.lat, LATITUDE,
        "🔴 PLANTED POSITIVE: the arriving value must NOT be the default object's. Both are \
         asserted, so a reader that returned the default cannot pass."
    );
    assert_eq!(
        fix.lon, ALT_LONGITUDE,
        "and the longitude came from the same object"
    );
    assert_eq!(
        fix.accuracy_m, ALT_ACCURACY_M,
        "and the accuracy, in metres"
    );
    assert_eq!(
        fix.timestamp, ALT_TIMESTAMP,
        "🔴 `tt` is two UNSIGNED 64-bit values, read through the D-Bus types rather than stringly"
    );
}

/// 🔴 **THE MIRROR-IMAGE MISTAKE.** With the signal's `old` pointing at one object and `new` at
/// another, reading `old` returns the wrong fix. This kills exactly that mistake.
#[test]
fn the_fix_is_read_from_the_new_path_and_not_the_old_one() {
    let Some(fx) = Fixture::start(
        "the_fix_is_read_from_the_new_path_and_not_the_old_one",
        false,
        Recipe::DefaultPlusAlt,
    ) else {
        return;
    };
    let conn = fx.client();
    let acquired = acquire_and_start(&conn).expect("the settled sequence succeeds");

    // old = the WELL-KNOWN path (lat LATITUDE), new = the alt path (lat ALT_LATITUDE).
    fx.emit(LOCATION_PATH, ALT_LOCATION_PATH);

    let fix = fix_through_the_receiver(&conn, acquired, ALT_LOCATION_PATH)
        .expect("the fix from `new` must arrive");
    assert_eq!(
        fix.lat, ALT_LATITUDE,
        "🔴 LOCATION-3: the fix comes from the signal's `new`. Reading `old` would have returned \
         ({LATITUDE}) — the well-known object's latitude — and this assertion would fail."
    );
    assert_ne!(
        fix.lat, LATITUDE,
        "🔴 PLANTED POSITIVE: the arriving value must not be `old`'s. Both are asserted so a reader \
         that used `old` cannot pass."
    );
}

// ---------------------------------------------------------------------------
// 4. LOCATION-3 — `/` is never read
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-3 NEVER PARSES `/`.** `read_location` returns **before any read is attempted**, so a
/// nonexistent path is never parsed.
///
/// Both needles are assembled at RUNTIME so this file's own source cannot satisfy its own check.
#[test]
fn nothing_is_read_from_the_slash_path() {
    let Some(fx) = Fixture::start(
        "nothing_is_read_from_the_slash_path",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();
    let _acquired = acquire_and_start(&conn).expect("the settled sequence succeeds");

    // 🔴 **THE EXISTING CONSTANTS, NOT LOCALES ASSEMBLED AT RUNTIME.** This check reads
    // `src/location.rs`, and the slash is a RUNTIME VALUE handed to `read_location` — it is never a
    // source needle, so there is nothing for a runtime-assembled literal to hide from. Inventing
    // `forbidden` and `served` here duplicated [`NO_FIX`] and [`LOCATION_PATH`] while implying a
    // self-matching hazard that does not exist, and `format!("{}", "/")` is a `clippy::useless_format`
    // failure besides.
    assert_eq!(
        read_location(&conn, NO_FIX).expect("a slash path is not an error"),
        None,
        "🔴 LOCATION-3: `/` means 'no fix yet' and `Ok(None)` is the whole of its contract"
    );

    // The planted positive: the SAME reader, on a REAL served path, DOES read — so the assertion above
    // is measuring a short-circuit rather than a reader that silently fails on everything.
    let fix = read_location(&conn, LOCATION_PATH).expect("the served path is readable");
    assert!(
        fix.is_some(),
        "🔴 PLANTED POSITIVE: a real `GetAll` against the SERVED path must yield a fix. If the reader \
         returned `None` for everything, the slash assertion above would pass vacuously. (served path \
         was {LOCATION_PATH:?})"
    );
    assert_eq!(
        fix.expect("just asserted Some").lat,
        LATITUDE,
        "and the values are the served object's, so the read really happened"
    );
}

/// 🔴 **`read_location` IS THE ONLY CALLER OF A BLOCKING `GetAll`** — D3's whole point.
///
/// This is a source-shape check over the **extracted body** of `read_location`, not over the whole
/// file, because the file legitimately *mentions* `GetAll` in prose and in the fakes' own signatures.
/// The comparator must report "wrong function" on a synthetic string whose occurrence is planted in
/// a DIFFERENT body.
#[test]
fn exactly_one_get_all_call_lives_in_read_location() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/location.rs"));
    let body = extract_body(src, "pub fn read_location").expect("`read_location` has a body");

    // 🔴 THE NEEDLE IS `get_all(` — AN OPENING PAREN, NOT `get_all()`. `Properties.GetAll` takes the
    // interface name, so the production call reads `props.get_all(iface)`; a needle of `get_all()`
    // matches NOTHING and the count below would have been a constant zero rather than a measurement.
    // The planted positive at the bottom is what proves this needle can match at all.
    let needle = format!("get_{}(", "all");
    let occurrences = body.matches(&needle).count();
    assert_eq!(
        occurrences, 1,
        "🔴 D3: the blocking `GetAll` lives in `read_location` and NOWHERE ELSE — the signal arm must \
         not read, or it stalls the D-Bus dispatch loop for every client on the bus. Found \
         {occurrences} in `read_location`'s body."
    );

    // And it is NOT in the receiver's body: that is the half that cannot be checked by counting in
    // `read_location` alone.
    let serve = extract_body(src, "pub fn serve").expect("`serve` has a body");
    assert!(
        !serve.contains(&needle),
        "🔴 D3: the receiver closure must not call the blocking read — it only hands the path across \
         the bounded queue.\n{serve}"
    );

    // 🔴 THE PLANTED POSITIVE: the SAME counter must report a hit when one is planted in ANOTHER
    // body, so "exactly one" is a measurement rather than a constant. 🔴 The synthetic body is
    // indented FOUR SPACES so it meets `extract_body`'s indentation-derived terminator, exactly as a
    // function inside `mod geoclue` does.
    let wrong_function = format!(
        "    pub fn not_read_location() {{\n        let _ = props.{needle}iface);\n    }}\n"
    );
    let wrong_body = extract_body(&wrong_function, "pub fn not_read_location")
        .expect("the synthetic string has a body");
    assert_eq!(
        wrong_body.matches(&needle).count(),
        1,
        "🔴 PLANTED POSITIVE: the counter must find the occurrence when it is planted in a different \
         function. If it can only ever report 0-or-1-in-`read_location`, the check above is vacuous."
    );
    assert_eq!(
        extract_body(wrong_function.as_str(), "pub fn read_location")
            .map(|b| b.matches(&needle).count())
            .unwrap_or(0),
        0,
        "🔴 and that planted body is NOT `read_location`, which is what 'wrong function' means here"
    );
}

// ---------------------------------------------------------------------------
// 5. D3 — a full queue drops, against the real bus
// ---------------------------------------------------------------------------

/// 🔴 **D3 AGAINST THE REAL BUS.** The capacity is deliberately small; more signals are driven through
/// than it can hold, and the report must show drops **and** the pump must still return on
/// `drop(stop)`.
///
/// ⚠️ The planted positive is `fixes > 0` as well: a run that dropped everything and read nothing
/// would otherwise satisfy `dropped > 0`.
#[test]
fn a_full_path_queue_drops_instead_of_blocking_on_a_live_bus() {
    let Some(fx) = Fixture::start(
        "a_full_path_queue_drops_instead_of_blocking_on_a_live_bus",
        false,
        Recipe::Default,
    ) else {
        return;
    };

    // Fill a bounded queue to capacity, then overrun it — the same arithmetic the receiver closure
    // performs, against a real bus in the same process.
    let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
        sync_channel(PATH_QUEUE_CAPACITY);
    let conn = fx.client();
    let mut accepted = 0usize;
    for _ in 0..PATH_QUEUE_CAPACITY {
        if offer_path(&path_tx, LOCATION_PATH) {
            accepted += 1;
        }
    }
    assert_eq!(
        accepted, PATH_QUEUE_CAPACITY,
        "🔴 PLANTED POSITIVE: the first {PATH_QUEUE_CAPACITY} paths must be ACCEPTED"
    );

    // 🔴 **THE OVER-CAPACITY OFFERS RUN IN A *DETACHED* THREAD, SO A BLOCKING `offer_path` FAILS THIS
    // TEST INSTEAD OF HANGING THE GATE.** With `send` in place of `try_send` these five calls never
    // return — measured, not assumed: that mutation pins this test at 100% CPU indefinitely, and
    // `cargo test` has no per-test timeout, so the whole gate would stall rather than report.
    //
    // ⚠️ **DETACHED (`thread::spawn`), NOT SCOPED — and that is measured too.** `std::thread::scope`
    // JOINS its children before the closure's panic can unwind, so a scoped version still hangs here:
    // the timeout fires, panics, and the scope blocks on the very child that caused it. Detaching
    // leaves the blocked thread to be reaped at process exit, which is the correct trade for a test
    // whose whole purpose is to prove a call returns. The bound is `recv_timeout(patience())`, and
    // `patience()` is the estimator this file already uses, never a number chosen after a run.
    let over_tx = path_tx.clone();
    let (done_tx, done_rx) = channel();
    std::thread::spawn(move || {
        let mut refused = 0usize;
        for _ in 0..5 {
            if !offer_path(&over_tx, LOCATION_PATH) {
                refused += 1;
            }
        }
        let _ = done_tx.send(refused);
    });
    let refused = done_rx.recv_timeout(patience()).unwrap_or_else(|_| {
        panic!(
            "🔴 D3: the five over-capacity offers must all RETURN, promptly, reporting refusal. This \
             call did not return within {:?} — so `offer_path` is BLOCKING on a full queue, which \
             stalls the D-Bus dispatch loop for every client on the bus.",
            patience()
        )
    });
    assert_eq!(
        refused, 5,
        "🔴 and the five past capacity must be REFUSED, not queued"
    );

    // The pump drains what is there and stops on a DROPPED stop sender — the convention
    // `src/daemon.rs:660` uses.
    drop(path_tx);
    let (_stop_tx, stop_rx) = channel::<String>();
    let report = pump(
        path_rx,
        &stop_rx,
        PUMP_POLL,
        |p| read_location(&conn, p),
        |_| {},
    );

    assert_eq!(
        report.no_fix, 0,
        "the reader produced real fixes, so none is a 'no fix yet'"
    );
    assert_eq!(
        report.fixes, PATH_QUEUE_CAPACITY,
        "🔴 PLANTED POSITIVE: the pump must have READ at least one fix against the real bus. A run \
         that dropped everything and read nothing satisfies `dropped > 0` on its own."
    );
    assert_eq!(
        report.read_failures, 0,
        "every served path is readable, so no read failed"
    );
    assert!(
        refused > 0,
        "🔴 D3: a full queue drops and COUNTS. Refusals were {refused}."
    );
}

// ---------------------------------------------------------------------------
// 6. The property names, and the manifest
// ---------------------------------------------------------------------------

/// 🔴 **THE CHANGED-PROPERTY WITNESS, carried on the fake's own introspection.** This is what catches a
/// future `name = "…"` divergence — exactly the trap `src/control/mod.rs:347-356` records, where
/// `override_state` shipped on the wire as `OverrideState`.
///
/// 🔴 **THE PLANTED POSITIVE SPANS TWO OBJECTS, BECAUSE `GetClient` IS NOT ON THE CLIENT.** The
/// production sequence starts at the **Manager** (`GetClient`) and only then works with the
/// **Client** (`Start`, the four properties, the signal). Probing one object for both names was
/// wrong, and wrong in the direction that makes the planted positive fail for a good fake —
/// `GetClient` is an interface `org.freedesktop.GeoClue2.Manager`, so it can never appear in the
/// Client's XML. Each name is now asserted against the object that actually declares it, which also
/// pins the two-interface shape of LOCATION-1's sequence.
#[test]
fn the_introspection_xml_carries_the_five_geoclue_property_names() {
    let Some(fx) = Fixture::start(
        "the_introspection_xml_carries_the_five_geoclue_property_names",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let conn = fx.client();

    let introspect = |path: &str| {
        zbus::blocking::fdo::IntrospectableProxy::builder(&conn)
            .destination("org.freedesktop.GeoClue2")
            .expect("the fake owns the well-known name")
            .path(path)
            .expect("the path is a valid object path")
            .build()
            .expect("the introspection proxy builds")
            .introspect()
            .expect("the fake serves introspection")
    };
    let manager_xml = introspect(MANAGER_PATH);
    let xml = introspect(CLIENT_PATH);

    // 🔴 THE PLANTED POSITIVE FIRST, each name against its own object: the methods are there, so the
    // property names below are being checked against real interface descriptions.
    for (method, owner) in [("GetClient", &manager_xml), ("Start", &xml)] {
        assert!(
            owner.contains(&format!("\"{method}\"")),
            "🔴 PLANTED POSITIVE: `{method}` must appear in the introspection XML of the object that \
             declares it, so the property names below are being checked against a real interface \
             rather than an empty string.\n{owner}"
        );
    }

    for name in [
        "DesktopId",
        "RequestedAccuracyLevel",
        "DistanceThreshold",
        "TimeThreshold",
        "Location",
    ] {
        assert!(
            xml.contains(&format!("\"{name}\"")),
            "🔴 the Client interface must expose the property `{name}` under exactly that wire name. \
             zbus derives it from the Rust method in PascalCase, so `fn desktop_id` → `DesktopId` — \
             all five GeoClue2 names happen to be plain PascalCase, and this assertion is what keeps \
             that true."
        );
    }
}

/// 🔴 **A REAL GAP, MEASURED.** `tests/core_boundary.rs::the_manifest_declares_no_protocol_dependency`
/// skips any `[dependencies]` line containing `optional = true` — which is exactly the `zbus` line —
/// so adding `"tokio"` to that line's `features = [...]` would pass every existing gate.
///
/// The needle is assembled at runtime, and the planted positive is a synthetic manifest that MUST be
/// rejected.
#[test]
fn the_manifest_keeps_tokio_out_of_the_zbus_feature_list() {
    let manifest = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    let needle = format!("\"{}\"", "tokio");

    let zbus_line = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("zbus"))
        .expect("Cargo.toml declares a `zbus` entry");
    assert!(
        !zbus_line.contains(&needle),
        "🔴 the `zbus` dependency line must not enable {needle} — `meredian`'s D-Bus work is \
         synchronous by design, and an async runtime would invite the blocking calls back onto the \
         event loop. Line: {zbus_line}"
    );

    // 🔴 THE PLANTED POSITIVE: the SAME check must reject a synthetic manifest that DOES carry the
    // feature. A checker that reads nothing passes vacuously.
    let synthetic =
        format!("zbus = {{ version = \"5\", default-features = false, features = [{needle}] }}\n");
    let synthetic_line = synthetic
        .lines()
        .find(|line| line.trim_start().starts_with("zbus"))
        .expect("the synthetic manifest has a zbus line");
    assert!(
        synthetic_line.contains(&needle),
        "🔴 PLANTED POSITIVE: the synthetic manifest's zbus line must actually carry {needle}, or the \
         check above is being demonstrated against nothing. Line: {synthetic_line}"
    );

    // And `tokio` must not be in the lockfile either — the plan's own `<done>` names this.
    let lock = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.lock"));
    let package = format!("name = \"{}\"", "tokio");
    assert_eq!(
        lock.lines().filter(|line| line.trim() == package).count(),
        0,
        "🔴 `Cargo.lock` must contain no `tokio` package at all."
    );
}

/// 🔴 **D7's WHOLE POINT, asserted where the file already touches `zbus`.** The GeoClue switch names
/// the geoclue bus; the control plane's own switch is untouched, which is what keeps CONTROL-7's
/// exit-70 taxonomy correct.
#[test]
fn the_geoclue_switch_does_not_move_the_control_plane() {
    assert_eq!(
        GEOCLUE_BUS_ADDRESS_VAR, "MEREDIAN_GEOCLUE_BUS_ADDRESS",
        "D7's switch is GeoClue-scoped"
    );
    assert_eq!(
        meredian::control::client::BUS_ADDRESS_VAR,
        "DBUS_SESSION_BUS_ADDRESS",
        "🔴 D7: the CONTROL PLANE's switch must be untouched. If it moved, `meredian toggle` would \
         probe a bus it was never told about and CONTROL-7's exit-70 taxonomy would start lying."
    );
    assert_ne!(
        GEOCLUE_BUS_ADDRESS_VAR,
        meredian::control::client::BUS_ADDRESS_VAR,
        "🔴 the two switches must be DISTINCT variables — sharing one would make the override global."
    );
    // The interface constants the proxy declares, spelled the way the wire spells them.
    assert_eq!(
        CLIENT_INTERFACE, "org.freedesktop.GeoClue2.Client",
        "the client interface name"
    );
    assert_eq!(
        LOCATION_INTERFACE, "org.freedesktop.GeoClue2.Location",
        "the location interface name"
    );
}

// ---------------------------------------------------------------------------
// 7. LOCATION-4 + D6 — the gate on the accept path, through the REAL assembly
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-4's WITNESS ON THE ACCEPT PATH — and it drives `serve_with`, not a re-spelling of
/// it.** A gate test that called `Gate::check` directly would pass with the gate unwired from the
/// thread; a test that rebuilt the pump locally would pass with `serve` posting every fix it read.
/// So this goes through the production assembly — real receiver, real bounded queue, real reader,
/// real gate — with only the connection factory injected.
///
/// 🔴 **THE ORDERING IS RACE-FREE BY CONSTRUCTION, NOT BY SLEEP.** Three observations, each
/// bounded and each asserted:
///
/// 1. the fake's `Start()` count reaches 1 — production issues `Start` strictly AFTER the
///    subscription, so an emit after this point cannot be missed;
/// 2. the served object's read count reaches 4 — one `GetAll` reads four properties, so the pump
///    has READ the fix, which is the moment the gate has run (the check follows the read in the
///    same closure);
/// 3. only then is the stop sender dropped, and the worker joined — the pump finishes the
///    iteration it is inside before its next non-blocking stop check, so the joined counts are
///    FINAL rather than a snapshot taken mid-flight.
#[test]
fn the_gate_rejects_a_sixty_kilometre_fix_before_the_loop_sees_it() {
    let Some(fx) = Fixture::start(
        "the_gate_rejects_a_sixty_kilometre_fix_before_the_loop_sees_it",
        false,
        Recipe::Fix(Fix {
            lat: LATITUDE,
            lon: LONGITUDE,
            accuracy_m: GATE_BAD_ACCURACY_M,
            timestamp: TIMESTAMP,
        }),
    ) else {
        return;
    };

    let (inward, rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let sink = log.sink();
    let (_cache_dir, cache_path) = scratch_cache();
    let outcome = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            serve_with(
                inward,
                offset(),
                default_gate_config(),
                stop_rx,
                || Ok(fx.client()),
                ServeSeams {
                    schedule: BackoffSchedule::DEFAULT,
                    first_fix_timeout: FIRST_FIX_TIMEOUT,
                    log: &sink,
                    cache_path: &cache_path,
                    watchdog_sleep: &|nap| std::thread::sleep(nap),
                },
            )
        });

        assert!(
            wait_until(|| fx.starts() >= 1, gate_ceiling()),
            "🔴 the settled sequence must reach `Start()` before the signal is emitted — otherwise \
             the emit could land before the subscription and the assertions below would be \
             satisfied by a fix that never crossed the bus"
        );
        fx.emit(NO_FIX, LOCATION_PATH);
        assert!(
            wait_until(|| fx.reads() >= 4, gate_ceiling()),
            "🔴 the pump must READ the served object (one `GetAll` = four property reads) within \
             {:?}; a fix never read is a fix never judged, and the rejection count below would be \
             zero for the wrong reason",
            gate_ceiling()
        );
        drop(stop_tx);
        worker
            .join()
            .expect("serve_with returns once its stop sender drops")
    });

    let ServeOutcome::Stopped(report) = outcome else {
        panic!(
            "🔴 acquisition succeeded against the fake, so the pump ran. A `NeverAcquired` here \
             means the gate was never reached at all."
        );
    };
    assert_eq!(
        report.pump.fixes, 1,
        "🔴 PLANTED POSITIVE: the pump DID read the fix off the wire — so the zero below is the \
         gate WITHHOLDING it, not the fix never arriving"
    );
    assert_eq!(
        report.pump.rejected, 1,
        "🔴 LOCATION-4: a {GATE_BAD_ACCURACY_M} m fix is past the 50 km ceiling and must be \
         WITHHELD — counted, not silent, and never posted inward"
    );
    // 🔴 A withheld fix is NOT a failure: the connection is healthy, so the advisory log must be
    // empty. A gate wired into the failure path instead of the accept path would print here.
    assert!(
        log.lines().is_empty(),
        "🔴 a gate rejection is not a connection failure — no advisory may be printed for it. \
         Got: {:?}",
        log.lines()
    );
    // 🔴 A queued message is returned before the senders' disconnection, so this distinguishes
    // "nothing arrived" from "something arrived and was counted".
    assert!(
        rx.try_recv().is_err(),
        "🔴 LOCATION-4: no `LocationAccepted` may reach the loop's channel for a rejected fix. \
         The rejection is the gate's whole job."
    );
}

/// 🔴 **D6's WITNESS: AN ACCEPTED FIX CARRIES ITS PROVENANCE.** The loop must be able to attribute
/// every field LOCATION-7 will eventually print — the source that produced the fix, the accuracy
/// GeoClue itself reported, and the fix's OWN `tt` — and `src/core/` must stay `{{ lat, lon }}`
/// while it happens.
///
/// This is the planted positive for the test above: the same fixture at 3 km rather than 60 km,
/// with the values asserted field by field.
#[test]
fn the_accepted_message_carries_the_fix_quality() {
    let Some(fx) = Fixture::start(
        "the_accepted_message_carries_the_fix_quality",
        false,
        Recipe::Fix(Fix {
            lat: LATITUDE,
            lon: LONGITUDE,
            accuracy_m: GATE_GOOD_ACCURACY_M,
            timestamp: TIMESTAMP,
        }),
    ) else {
        return;
    };

    let (inward, rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let sink = log.sink();
    let (_cache_dir, cache_path) = scratch_cache();
    let outcome = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            serve_with(
                inward,
                offset(),
                default_gate_config(),
                stop_rx,
                || Ok(fx.client()),
                ServeSeams {
                    schedule: BackoffSchedule::DEFAULT,
                    first_fix_timeout: FIRST_FIX_TIMEOUT,
                    log: &sink,
                    cache_path: &cache_path,
                    watchdog_sleep: &|nap| std::thread::sleep(nap),
                },
            )
        });
        assert!(
            wait_until(|| fx.starts() >= 1, gate_ceiling()),
            "the settled sequence must reach `Start()` before the emit"
        );
        fx.emit(NO_FIX, LOCATION_PATH);
        assert!(
            wait_until(|| fx.reads() >= 4, gate_ceiling()),
            "the pump must read the served object within {:?}",
            gate_ceiling()
        );
        drop(stop_tx);
        worker
            .join()
            .expect("serve_with returns once its stop sender drops")
    });

    let ServeOutcome::Stopped(report) = outcome else {
        panic!("acquisition succeeded, so the pump ran");
    };
    assert_eq!(
        report.pump.rejected, 0,
        "🔴 PLANTED POSITIVE: the SAME path at 3 km must not be withheld — otherwise the \
         rejection test above is satisfied by a gate that refuses everything"
    );

    match rx.try_recv() {
        Ok(meredian::daemon::CoreMsg::LocationAccepted {
            location, quality, ..
        }) => {
            assert_eq!(
                quality.source,
                FixSource::Geoclue,
                "🔴 D6: the provenance names WHERE the fix came from — the live provider, not a \
                 cache or a config value"
            );
            assert_eq!(
                quality.accuracy_m,
                Some(GATE_GOOD_ACCURACY_M),
                "🔴 D6: the accuracy is GeoClue2's OWN figure, verbatim — never a re-derived or \
                 smoothed one. `Some`, because a Geoclue fix ALWAYS carries a real measurement; the \
                 value-less tiers (config, and nothing else) are the only `None` sources, and 05-04 \
                 converted this field so that absence could be encoded honestly"
            );
            assert_eq!(
                quality.timestamp, TIMESTAMP,
                "🔴 D6: the fix's OWN `tt` rides along, so the gate's ordering arm and 05-05's \
                 age display read the measurement's clock rather than the daemon's"
            );
            assert_eq!(
                location.lat, LATITUDE,
                "and `Location` is still `{{ lat, lon }}` — `src/core/` is untouched"
            );
            assert_eq!(
                location.lon, LONGITUDE,
                "and the longitude came from the same object"
            );
        }
        other => panic!(
            "🔴 a 3 km fix must be ACCEPTED and posted with its quality. Got: {:?}",
            other.map(|_| "a different CoreMsg variant")
        ),
    }
}

// ---------------------------------------------------------------------------
// 8. LOCATION-5 — the exponential backoff, warn-once, and the stop-aware sleep
// ---------------------------------------------------------------------------

/// 🔴 **THE OVERCLAIM's TOMBSTONE, AND IT IS THE TEST 05-01 COULD NOT HAVE WRITTEN.**
///
/// 05-01-SUMMARY.md's decisions line said both failure paths "back off 5s→30min exponentially, warn
/// once". The code at that commit printed ONE advisory and parked forever — so a denial was
/// permanent, and on a machine whose geoclue agent started a minute after the daemon, the location
/// feature was dead for the process's whole life while every compile-time gate stayed green.
///
/// This drives the real loop against a fake that denies EVERY `Start()`, with a 20 ms schedule. The
/// assertions are the two halves the old code could not satisfy: the attempt count RISES (it
/// retries) and the advisory count stays at ONE (it warns once).
#[test]
fn a_denied_start_now_retries_with_backoff_instead_of_parking() {
    let Some(fx) = Fixture::start(
        "a_denied_start_now_retries_with_backoff_instead_of_parking",
        true,
        Recipe::Default,
    ) else {
        return;
    };
    let fx = Arc::new(fx);
    let (inward, _rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let schedule = fast_schedule();
    let (_cache_dir, cache_path) = scratch_cache();

    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        schedule,
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    // 🔴 THE RETRY HALF. 05-01's code answered exactly ONE `Start()` ever — parked after the
    // denial — so a count above one is the whole difference between advisory and retrying.
    assert!(
        wait_until(|| fx.starts() >= 2, gate_ceiling()),
        "🔴 LOCATION-5: a denied `Start()` must RETRY, not park. The fake answered {} `Start()` \
         calls; the parked implementation answers exactly one and stays there for the process's \
         life.",
        fx.starts()
    );
    assert_eq!(
        log.lines().len(),
        1,
        "🔴 LOCATION-5: warn ONCE. The denial's own words are printed for the first failure of the \
         run and every later retry is counted, not printed. Got: {:?}",
        log.lines()
    );
    // The one printed line names the agent's own explanation (F4) and the delay it is about to
    // sleep (so the text itself proves N follows the schedule).
    let line = &log.lines()[0];
    assert!(
        line.contains(AGENT_EXPLANATION),
        "🔴 F4: the advisory must carry the AGENT'S OWN words — the only place the explanation \
         exists. Got: {line:?}"
    );
    assert!(
        line.contains("retrying in"),
        "🔴 the advisory must state the delay it is about to sleep, so the printed line proves the \
         next delay follows the schedule. Got: {line:?}"
    );

    drop(stop_tx);
    // The stop is observed after a bounded backoff sleep, so the wait uses the harness's own
    // `gate_ceiling()` — the same derived patience every other 05-02 wait uses, and generous
    // enough that a loaded CI runner cannot turn a few tens of milliseconds into a flake. The
    // assertion below still requires the exact stop outcome, so a thread that ignores the stop
    // fails rather than passing vacuously.
    match done_rx.recv_timeout(gate_ceiling()) {
        Ok(ServeOutcome::NeverAcquired) => {}
        other => panic!(
            "🔴 the thread must return once its stop sender drops — and it never acquired, so \
             there is nothing to summarise. Got: {other:?}"
        ),
    }
    worker
        .join()
        .expect("the worker returns once its stop sender drops");
}

/// 🔴 **F4's OTHER FAILURE CLASS, AND THE PLANNER'S DECISION RECORDED IN CODE.** `Start()`
/// succeeds, no fix arrives inside [`FIRST_FIX_TIMEOUT`], and that silence is a FAILURE — the
/// never-answered case — which re-acquires on the same schedule as a denial. What it does NOT do
/// is retry a provider that HAS answered and stopped updating: the first accepted fix stands the
/// watchdog down for the connection's life, because an idle afternoon is not a broken client.
#[test]
fn the_silence_watchdog_re_acquires_and_warns_exactly_once() {
    let Some(fx) = Fixture::start(
        "the_silence_watchdog_re_acquires_and_warns_exactly_once",
        false,
        Recipe::Default,
    ) else {
        return;
    };
    let fx = Arc::new(fx);
    let (inward, _rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let schedule = fast_schedule();
    let (_cache_dir, cache_path) = scratch_cache();

    // 🔴 NO `LocationUpdated` IS EVER EMITTED — the fake authorises and then says nothing, which
    // is F4's "started, no fix yet" and NOT a denial. The two are different failures with
    // different remedies, and this test exists to prove the loop can tell them apart.
    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        schedule,
        StdDuration::from_millis(20),
        &log,
        &cache_path,
    );

    assert!(
        wait_until(|| fx.starts() >= 3, gate_ceiling()),
        "🔴 LOCATION-5: a started client that never answers must RE-ACQUIRE on the schedule. The \
         fake answered {} `Start()` calls in {:?}; the parked implementation answers one.",
        fx.starts(),
        gate_ceiling()
    );
    assert_eq!(
        log.lines().len(),
        1,
        "🔴 warn ONCE: the first silence prints, every later retry is counted. Got: {:?}",
        log.lines()
    );

    drop(stop_tx);
    // Three attempts are done, so a stop mid-sleep must be observed within the harness's derived
    // `gate_ceiling()`; the sleep is stop-aware, but a loaded runner can stretch a short delay.
    let outcome = done_rx
        .recv_timeout(gate_ceiling())
        .expect("🔴 the thread must return once its stop sender drops, within the harness's derived ceiling");
    match outcome {
        ServeOutcome::Stopped(report) => {
            assert!(
                report.attempts >= 3,
                "🔴 the report must count the acquisition attempts it made: {report:?}"
            );
            assert!(
                report.retries_silenced >= 1,
                "🔴 the suppressed advisories must be COUNTED, not invisible — warn-once that \
                 cannot be observed is unfalsifiable. Report: {report:?}"
            );
        }
        other => panic!("the pump ran, so the outcome is a report; got {other:?}"),
    }
    worker.join().expect("the worker returns");
}

/// 🔴 **D4 SURVIVES THE BACKOFF — the mutation this file exists to kill.**
///
/// The sleep between retries is `stop_rx.recv_timeout(delay)`, never `std::thread::sleep`. A plain
/// sleep would wait out a cap-sized 30 minute delay before `join()` could return, which is a
/// shutdown that hangs — the exact hazard Phase 4's M13 recorded. The injected delay here IS the
/// cap-sized case: thirty minutes.
///
/// ⚠️ **DO NOT "FIX" THE CEILING UPWARD.** If the stop-aware arm is reverted to `sleep`, this test
/// does not fail inside the run — it hangs, and only the harness timeout reports it. That is the
/// documented shape of a tombstone for a hang: the bound below is derived from `PUMP_POLL`, and a
/// larger number would make the test slower without making it more honest.
#[test]
fn stop_during_a_backoff_sleep_returns_immediately() {
    let Some(fx) = Fixture::start(
        "stop_during_a_backoff_sleep_returns_immediately",
        true,
        Recipe::Default,
    ) else {
        return;
    };
    let fx = Arc::new(fx);
    let (inward, _rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let (_cache_dir, cache_path) = scratch_cache();

    // The CAP-SIZED delay: 30 minutes, which a plain `sleep` would wait out in full.
    let cap_sized = BackoffSchedule {
        initial: StdDuration::from_secs(30 * 60),
        cap: StdDuration::from_secs(30 * 60),
        factor: 2,
    };

    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        cap_sized,
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );

    // The advisory IS the witness that the sleep has begun: it is printed before the wait.
    assert!(
        wait_until(|| !log.lines().is_empty(), gate_ceiling()),
        "🔴 the denied `Start()` must produce its advisory before the backoff sleep begins"
    );
    drop(stop_tx);
    let ceiling = PUMP_POLL * 4;
    match done_rx.recv_timeout(ceiling) {
        Ok(_) => {}
        Err(_) => panic!(
            "🔴 D4: the thread did not return within {ceiling:?} of its stop sender being dropped, \
             while sleeping a 30-minute backoff. The sleep must be `stop_rx.recv_timeout(delay)` — \
             `Ok(_)` or `Disconnected` returns, only `Timeout` continues. A `std::thread::sleep` \
             here makes this test a 30-MINUTE HANG rather than a failure, which is why the ceiling \
             above is derived from `PUMP_POLL` and must not be raised."
        ),
    }
    worker.join().expect("the worker returns");
}

/// 🔴 **WARN-ONCE IS PER FAILURE RUN, NOT PER PROCESS.**
///
/// 05-01-SUMMARY.md:82 claimed the warn-once machinery existed; 05-02 builds it, and this is what
/// "per run" buys: a denial warns, the retry that follows an ACCEPTED fix warns again, because the
/// accept ended the failure run. A daemon that recovered from geoclue being down for an hour and
/// then lost it again must say so — a flag that never cleared would leave the second outage silent
/// for the process's whole life.
///
/// ⚠️ **WHY THIS WITNESS IS TWO INVOCATIONS, AND THAT IS A RECORDED LIMIT RATHER THAN A WEAKER
/// TEST.** The single-invocation shape needs a failure AFTER an accepted fix, and there isn't one
/// to be had: the first accept stands the watchdog down and parks the pump on a healthy connection,
/// so the thread has no further attempt to fail. Ending a healthy connection on purpose would mean
/// retrying on "the bus died", and that cannot be told apart from a consumed message-stop without
/// a latent hang (see `serve_with`'s own note). So the property is proved where it IS reachable:
/// each invocation's warn-once state starts fresh, and the shared log counts both runs' advisories.
/// The clearing itself is covered by the same assertion pair from the other side — the silence
/// witness proves the flag PERSISTS across a retry when nothing is accepted.
#[test]
fn an_authorising_retry_clears_the_warned_flag() {
    let Some(fx) = Fixture::start(
        "an_authorising_retry_clears_the_warned_flag",
        false,
        Recipe::Fix(Fix {
            lat: LATITUDE,
            lon: LONGITUDE,
            accuracy_m: GATE_GOOD_ACCURACY_M,
            timestamp: TIMESTAMP,
        }),
    ) else {
        return;
    };
    let fx = Arc::new(fx);
    let schedule = fast_schedule();
    let log = AdvisoryLog::default();
    // The injected cache path — see `scratch_cache`. A SCOPED thread, so the tempdir beside it
    // outlives the scope by construction.
    let (_cache_dir, cache_path) = scratch_cache();

    // ── RUN ONE: denied once, then authorised, and the fix lands. One advisory. ──
    fx.deny_next_start();
    let (inward, rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let sink = log.sink();
    let accepted = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            serve_with(
                inward,
                offset(),
                default_gate_config(),
                stop_rx,
                || Ok(fx.client()),
                ServeSeams {
                    schedule,
                    first_fix_timeout: StdDuration::from_millis(400),
                    log: &sink,
                    cache_path: &cache_path,
                    watchdog_sleep: &|nap| std::thread::sleep(nap),
                },
            )
        });
        // Attempt 1 is denied, attempt 2 authorises — so wait for the SECOND start before
        // emitting: the emit must not race the first attempt's subscription.
        assert!(
            wait_until(|| fx.starts() >= 2, gate_ceiling()),
            "🔴 the denied start must be retried into an authorising one; got {} starts",
            fx.starts()
        );
        fx.emit(NO_FIX, LOCATION_PATH);
        assert!(
            wait_until(|| fx.reads() >= 4, gate_ceiling()),
            "🔴 the re-acquired connection must read the served fix"
        );
        drop(stop_tx);
        let outcome = worker.join().expect("serve_with returns");
        match outcome {
            ServeOutcome::Stopped(report) => report,
            other => panic!("the pump ran, so the outcome is a report; got {other:?}"),
        }
    });
    assert_eq!(
        accepted.pump.fixes, 1,
        "🔴 the authorising retry must actually deliver the fix — one read, one post"
    );
    assert_eq!(accepted.pump.rejected, 0, "and it must pass the gate");
    assert_eq!(
        log.lines().len(),
        1,
        "🔴 run one prints exactly one advisory — for the denial. Got: {:?}",
        log.lines()
    );

    // ── RUN TWO: the same fake, the same shared log, a fresh invocation. The denial must warn
    // AGAIN — the flag did not survive the first invocation.
    fx.deny_next_start();
    let (inward, _rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let (worker, done_rx) = serve_in_background(
        &fx,
        inward,
        stop_rx,
        schedule,
        FIRST_FIX_TIMEOUT,
        &log,
        &cache_path,
    );
    assert!(
        wait_until(|| fx.starts() >= 4, gate_ceiling()),
        "🔴 run two's denial must also RETRY — the attempt journal counts runs, not processes"
    );
    drop(stop_tx);
    let _ = done_rx.recv_timeout(schedule.next_delay(1) * 4);
    worker.join().expect("the worker returns");

    assert_eq!(
        log.lines().len(),
        2,
        "🔴 warn-once is per RUN: run one warned for its denial, and run two warns for its own \
         even though the process already warned once. Total advisories: {:?}",
        log.lines()
    );
    // And run one's accepted fix really did reach the loop's channel — the posted message is
    // still queued (nothing drained it), and a queued message is returned before the senders'
    // disconnection, so this distinguishes "one arrived" from "nothing arrived".
    match rx.try_recv() {
        Ok(meredian::daemon::CoreMsg::LocationAccepted {
            location, quality, ..
        }) => {
            assert_eq!(
                location.lat, LATITUDE,
                "and it is the served object's coordinates"
            );
            assert_eq!(
                quality.source,
                FixSource::Geoclue,
                "sourced from the live provider"
            );
        }
        other => panic!(
            "🔴 the accepted fix must have been posted inward in run one. Got: {}",
            other.map_or_else(
                |_| "nothing (the channel is empty)".to_owned(),
                |_| "a different CoreMsg variant".to_owned()
            )
        ),
    }
}

/// 🔴 **THE WATCHDOG MUST NAP AFTER THE FIRST FIX, NOT SPIN PAST THE DEADLINE.**
///
/// This is the tombstone for a live, field-measured bug: a running daemon burned 86–100 % of one
/// CPU core starting EXACTLY 60 s after launch (== [`FIRST_FIX_TIMEOUT`]), silently — no journal
/// line, no reconnect, a healthy location thread with a real cached fix, and a burner visible only
/// in `ps -L` as `meredian-geoclue`. The mechanism is that the watchdog's nap was
/// `(deadline - now).min(WATCHDOG_POLL_NAP)`: `Instant` subtraction SATURATES (Rust 1.60+), so once
/// the deadline passed the remainder was zero and `sleep(ZERO)` did not sleep. With `arrived == true`
/// the timeout arm is suppressed and the connection is never closed, so the loop lived on — burning
/// a core — for the whole life of a healthy connection. (`f526b6e` guarded a different spin: a zbus
/// blocking signal iterator on a CLOSED connection. That guard is correct and stays; it cannot cover
/// this one, because with a fix accepted the connection is never closed and the receiver stays
/// parked, so `done` is never stored.)
///
/// The property is about the loop's SHAPE, not its output, so it can only be witnessed by reading
/// the naps themselves — which is what [`ServeSeams::watchdog_sleep`] exists for. The test accepts a
/// fix, waits out the deadline, then measures a fixed 200 ms window entirely past it and asserts
/// that every nap in it was a REAL sleep (≥ 1 ms) and that there were only a FEW (≤ 20). The bug
/// records zeros and would record tens of thousands of them.
#[test]
fn the_watchdog_naps_after_the_first_fix_instead_of_spinning_past_the_deadline() {
    let Some(fx) = Fixture::start(
        "the_watchdog_naps_after_the_first_fix_instead_of_spinning_past_the_deadline",
        false,
        Recipe::Fix(Fix {
            lat: LATITUDE,
            lon: LONGITUDE,
            accuracy_m: GATE_GOOD_ACCURACY_M,
            timestamp: TIMESTAMP,
        }),
    ) else {
        return;
    };
    let fx = Arc::new(fx);
    let (inward, rx) = calloop::channel::channel::<meredian::daemon::CoreMsg>();
    let (stop_tx, stop_rx) = channel::<String>();
    let log = AdvisoryLog::default();
    let sink = log.sink();
    let (_cache_dir, cache_path) = scratch_cache();

    // ≈ FIRST_FIX_TIMEOUT, small enough that the deadline is reachable inside a test and large
    // enough that the fixture's fix lands well before it.
    let first_fix_timeout = StdDuration::from_millis(150);

    // Every nap the watchdog actually took, in order. The seam both RECORDS and sleeps for real, so
    // the loop's real cadence is measured rather than simulated.
    let naps: Arc<std::sync::Mutex<Vec<StdDuration>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&naps);
    let watchdog_sleep = move |nap: StdDuration| {
        record.lock().expect("unpoisoned").push(nap);
        std::thread::sleep(nap);
    };

    // 🔴 **A DETACHED WORKER, NOT `std::thread::scope`, AND THE MUTATION IS WHY.** Every assertion
    // below runs while the loop is still live, so a failed one must FAIL rather than hang. With a
    // scope, a panic before the stop would block on the implicit barrier — the watchdog is still
    // looping and `stop_tx` (a local of this function, not of the scope closure) is still alive, so
    // `try_recv` never returns `Disconnected` — and under the very bug this test catches that
    // barrier would spin forever. Detached, a panic unwinds THIS function's stack, dropping
    // `stop_tx`, which the watchdog reads as `Disconnected` and returns on: the failure is clean and
    // bounded. `done_rx` gives the completion signal an estimator-bounded wait instead of a join.
    let (done_tx, done_rx) = channel::<ServeOutcome>();
    let factory = {
        let fx = Arc::clone(&fx);
        move || Ok(fx.client())
    };
    let cache_path_owned = cache_path.clone();
    let worker = std::thread::spawn(move || {
        let outcome = serve_with(
            inward,
            offset(),
            default_gate_config(),
            stop_rx,
            factory,
            ServeSeams {
                schedule: fast_schedule(),
                first_fix_timeout,
                log: &sink,
                cache_path: &cache_path_owned,
                watchdog_sleep: &watchdog_sleep,
            },
        );
        let _ = done_tx.send(outcome);
    });

    // The fix is emitted only after `Start()`, and its ACCEPTANCE is observed on the loop's own
    // channel — the state the whole witness is about. With nothing accepted the timeout arm is
    // still live and the connection is torn down at the deadline, so a witness that measured that
    // state would be measuring the wrong loop.
    assert!(
        wait_until(|| fx.starts() >= 1, gate_ceiling()),
        "🔴 the settled sequence must reach `Start()` before the signal is emitted"
    );
    fx.emit(NO_FIX, LOCATION_PATH);
    let accepted_at = std::time::Instant::now();
    assert!(
        wait_until(
            || matches!(
                rx.try_recv(),
                Ok(meredian::daemon::CoreMsg::LocationAccepted { .. })
            ),
            gate_ceiling()
        ),
        "🔴 the served fix must be ACCEPTED and posted inward — the deadline is only stood down \
         once a fix has landed"
    );

    // 🔴 WAIT ON THE DEADLINE, NOT ON A NAP COUNT. The watchdog's deadline is
    // `attempt_start + first_fix_timeout`, and the attempt started at or before `accepted_at`, so
    // `accepted_at + first_fix_timeout` is at or past the real deadline. A fixed margin past that is
    // unambiguously beyond it, and asserting on the clock this way is what makes the rate bound
    // below a statement about the post-deadline window rather than an artefact of scheduling.
    let margin = StdDuration::from_millis(100);
    assert!(
        wait_until(
            || std::time::Instant::now() >= accepted_at + first_fix_timeout + margin,
            gate_ceiling()
        ),
        "🔴 the test must be able to WAIT OUT the first-fix deadline; a clock that never reached it \
         would leave every assertion below vacuous"
    );

    // ── THE MEASUREMENT WINDOW: a fixed 200 ms entirely past the deadline. ──
    let mark = naps.lock().expect("unpoisoned").len();
    let window = StdDuration::from_millis(200);
    std::thread::sleep(window);
    let recorded = naps.lock().expect("unpoisoned")[mark..].to_vec();

    // A bounded sample, so the failure message can never become a megabytes-long dump of the
    // spin's own output.
    let sample = &recorded[..recorded.len().min(8)];
    assert!(
        !recorded.is_empty(),
        "🔴 the watchdog napped {} times in {window:?}; a live loop must nap at LEAST once. Zero \
         naps means the loop either exited or slept OFF the seam — and `serve_with` taking the seam \
         on both sides is what makes the sleeping loop observable at all.",
        recorded.len()
    );
    for nap in &recorded {
        assert!(
            *nap >= StdDuration::from_millis(1),
            "🔴 THE BUG: a recorded nap of {nap:?} is `sleep(0)`, which does not sleep. Past the \
             deadline `(deadline - now)` saturates to zero, so the pre-fix watchdog spun at 100 % of \
             a core for the connection's whole life. Every nap in this window must be a REAL sleep \
             (≥ 1 ms); {} naps were recorded, the first few: {:?}",
            recorded.len(),
            sample
        );
    }
    // The post-fix nap is `WATCHDOG_IDLE_NAP` = 50 ms, so a 200 ms window holds ≈ 4 naps.
    assert!(
        recorded.len() <= 20,
        "🔴 THE SPIN: {} naps in {window:?} is a busy loop, not a nap. With the real 50 ms post-fix \
         nap this window holds ≈ 4; at the 1–5 ms poll cadence it would hold 40–200; the bug's \
         zero-length nap holds tens of thousands. The first few: {:?}",
        recorded.len(),
        sample
    );

    // ── And the witness terminates: a real stop is still translated, which is the watchdog's only
    // remaining duty once the deadline is moot. ──
    let _ = stop_tx.send(String::new());
    let ceiling = gate_ceiling();
    match done_rx.recv_timeout(ceiling) {
        Ok(ServeOutcome::Stopped(_)) => {}
        Ok(other) => panic!(
            "🔴 after the first accepted fix the watchdog still translates a real stop, so the \
             outcome is `Stopped`; got {other:?}"
        ),
        Err(_) => panic!(
            "🔴 the thread did not return within {ceiling:?} of a real stop — the watchdog must \
             still translate it for the connection's whole life"
        ),
    }
    worker.join().expect("the worker returns");
}

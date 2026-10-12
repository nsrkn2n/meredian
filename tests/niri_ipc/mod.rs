//! The scripted **fake niri socket server** — the offline witness for the whole niri backend.
//!
//! 🔴 **WHY THIS IS A `#[path]`-INCLUDED MODULE AND NOT A COPIED STRUCT.** A fake copied is a fake
//! that drifts, and the drift is invisible until a witness passes against a fixture that no longer
//! matches the compositor. `tests/niri_adapter.rs` and the `#[cfg(test)]` module inside
//! `src/adapters/niri.rs` both need the same server, so the definition lives here once. Each
//! including target uses a SUBSET, which is why the module carries `#![allow(dead_code)]` with the
//! reason written out rather than left for a reader to rediscover. `tests/topology_fake/mod.rs`
//! (06-03) and `tests/location_bus/mod.rs` (05-05) established the same shape for the same reason.
//!
//! The path has **no `../` prefix** when included from `tests/<name>.rs`: a `#[path]` on a `mod`
//! declared inside `tests/<name>.rs` resolves relative to `tests/`. (The lib's own test module uses
//! a longer relative path because a `#[path]` inside `src/adapters/niri.rs` resolves relative to
//! `src/adapters/`.)
//!
//! This is a `mod`, not a `tests/niri_ipc.rs`, on purpose: a top-level `tests/*.rs` file becomes a
//! test TARGET of its own, and a harness that compiles nothing but a fixture is not a suite.
//!
//! # 🔴 WHAT THIS FILE IS ALLOWED TO DO THAT `src/adapters/niri.rs` IS NOT
//!
//! The fixture spawns threads. **That is the whole distinction, and it is not a loophole.** The
//! adapter is on the daemon's 20 Hz commit path and must add no thread, no channel and no interior
//! mutability (08-CONTEXT D3); a fixture that could not block on a peer could not serve the silent
//! socket at all. So the thread lives HERE, entirely under `tests/`, and the adapter spawns
//! nothing — which `tests/niri_adapter.rs` pins with a source-shape witness over the adapter's own
//! bytes rather than trusting this file's discipline.
//!
//! # THE FIVE D13 FIXTURES, AND NOTHING ELSE
//!
//! | # | Fixture | What it proves |
//! |---|---|---|
//! | 1 | [`Rule::version`] | a `Version` roundtrip returns the served string |
//! | 2 | [`Rule::outputs`] | enumeration over the real two-output payload, `serial: null` intact |
//! | 3 | [`Rule::matrix_refused`] | a non-fork niri's well-formed `{"Err":…}` frame is RECOGNISED and its text is CARRIED, never matched |
//! | 4 | [`Rule::silent`] | the adapter's own 100 ms deadline turns an unanswered read into a refusal |
//! | 5 | [`Rule::then_hang_up`] | a mid-sequence EOF drops the connection and the next request reconnects |
//!
//! Replies are selected by **MATCHING THE PARSED REQUEST**, never by call order, so a witness can
//! assert ordering separately from content. Every request the server ever received is recorded, so
//! a witness asserts on the BYTES THE FIXTURE RECEIVED rather than on a constant restated in the
//! test.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::{Value, json};

/// Which requests a rule answers.
///
/// Matching is over the PARSED request value, so the framing newline and the whitespace are
/// irrelevant — the adapter's writer is the only thing that decides those.
#[derive(Clone, Debug, PartialEq)]
pub enum Matcher {
    /// `{"Version":null}` — the ordinary request that needs no handshake (D2).
    Version,
    /// `{"Outputs":null}` — 🔴 NEVER `{"Outputs":None}`, which is not JSON and the real socket
    /// answers with `{"Err":"error parsing request"}` (D16).
    Outputs,
    /// Any `Output`/`ColorMatrix` envelope, whether `Set` or `Reset`.
    ColorMatrix,
    /// Anything at all — the silent socket, and the "answer everything" fallback.
    Any,
}

impl Matcher {
    /// Does this matcher accept `request`?
    pub fn matches(&self, request: &Value) -> bool {
        let obj = match request.as_object() {
            Some(obj) => obj,
            None => return matches!(self, Matcher::Any),
        };
        match self {
            Matcher::Version => obj.contains_key("Version"),
            Matcher::Outputs => obj.contains_key("Outputs"),
            Matcher::ColorMatrix => obj
                .get("Output")
                .and_then(Value::as_object)
                .and_then(|o| o.get("action"))
                .and_then(Value::as_object)
                .is_some_and(|a| a.contains_key("ColorMatrix")),
            Matcher::Any => true,
        }
    }
}

/// What the server sends back for a matched request.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// A JSON value, serialized and sent as one newline-terminated line.
    Json(Value),
    /// An arbitrary line, sent verbatim plus the framing newline. For a malformed reply and for
    /// the over-long reply that must trip the adapter's `MAX_REPLY_BYTES` budget.
    Line(String),
    /// Accept the connection and never answer — D13 fixture 4, the 100 ms deadline.
    Silent,
}

/// One scripted `(matcher, reply)` rule.
///
/// Rules are tried IN ORDER and the first one whose matcher accepts the request — and whose
/// [`Rule::times`] budget is not spent — answers it.
#[derive(Clone)]
pub struct Rule {
    matcher: Matcher,
    reply: Reply,
    /// Close the connection right after this reply — D13 fixture 5.
    hang_up: bool,
    /// `Some(n)`: this rule fires at most `n` times across the whole fixture, after which later
    /// rules get their turn. This is how "reply once, then EOF" is expressed without the script
    /// depending on process-global state.
    budget: Option<Arc<AtomicUsize>>,
}

impl Rule {
    /// A rule answering `matcher` with `reply`.
    pub fn new(matcher: Matcher, reply: Reply) -> Self {
        Self {
            matcher,
            reply,
            hang_up: false,
            budget: None,
        }
    }

    /// `Version` answered with the fork's own unstable banner.
    pub fn version(banner: &str) -> Self {
        Self::new(
            Matcher::Version,
            Reply::Json(json!({ "Ok": { "Version": banner } })),
        )
    }

    /// `Outputs` answered with `map` wrapped in the `Ok` envelope.
    pub fn outputs(map: Value) -> Self {
        Self::new(
            Matcher::Outputs,
            Reply::Json(json!({ "Ok": { "Outputs": map } })),
        )
    }

    /// `Outputs` answered with a line assembled by the caller — the only way to serve the map in an
    /// order `serde_json` itself would never produce. See [`live_two_outputs_reversed_line`].
    pub fn outputs_line(line: &str) -> Self {
        Self::new(Matcher::Outputs, Reply::Line(line.to_string()))
    }

    /// `Outputs` answered with a well-formed `{"Err": …}` frame.
    pub fn outputs_refused_err() -> Self {
        Self::new(
            Matcher::Outputs,
            Reply::Json(json!({ "Err": "error parsing request" })),
        )
    }

    /// A `ColorMatrix` request answered with the fork's success frame. There is no read-back
    /// anywhere in the protocol (D9), so `Applied` is the whole of what the compositor will say.
    pub fn output_config_changed() -> Self {
        Self::new(
            Matcher::ColorMatrix,
            Reply::Json(json!({ "Ok": { "OutputConfigChanged": "Applied" } })),
        )
    }

    /// A `ColorMatrix` request answered with a well-formed `{"Err": …}` frame — the non-fork niri.
    pub fn matrix_refused(message: &str) -> Self {
        Self::new(Matcher::ColorMatrix, Reply::Json(json!({ "Err": message })))
    }

    /// Every request accepted, nothing ever answered. The 100 ms deadline fixture.
    pub fn silent() -> Self {
        Self::new(Matcher::Any, Reply::Silent)
    }

    /// Answer the FIRST request with `Applied`, then hang up — D13 fixture 5 in its purest form:
    /// one good reply, then a mid-sequence EOF on the very next request.
    pub fn any_reply_then_hang_up_once() -> Self {
        Self::new(
            Matcher::Any,
            Reply::Json(json!({ "Ok": { "OutputConfigChanged": "Applied" } })),
        )
        .then_hang_up()
        .times(1)
    }

    /// Answer the FIRST request with a valid `Version` reply, then hang up — D13 fixture 5 when the
    /// request under test IS a `Version` roundtrip.
    pub fn version_then_hang_up_once(banner: &str) -> Self {
        Self::new(
            Matcher::Version,
            Reply::Json(json!({ "Ok": { "Version": banner } })),
        )
        .then_hang_up()
        .times(1)
    }

    /// Answer `line` verbatim (plus the framing newline). A malformed or over-long reply.
    pub fn line(matcher: Matcher, line: &str) -> Self {
        Self::new(matcher, Reply::Line(line.to_string()))
    }

    /// Close the connection immediately after this reply — D13 fixture 5.
    pub fn then_hang_up(mut self) -> Self {
        self.hang_up = true;
        self
    }

    /// This rule fires at most `n` times, then falls through to the next matching rule.
    pub fn times(mut self, n: usize) -> Self {
        self.budget = Some(Arc::new(AtomicUsize::new(n)));
        self
    }

    /// The rule's index in the script, or `None` when nothing matches (or every matcher's budget
    /// is spent).
    ///
    /// 🔴 **RULES ARE TRIED IN SCRIPT ORDER, SO A TEST THAT WANTS THE SECOND RULE TO ANSWER MUST
    /// PUT IT FIRST.** MEASURED: a `Rule::version("v")` placed before `Rule::line(Matcher::Version,
    /// …)` shadows it and every reply-under-test got the plain string — three tests "failed" while
    /// the adapter was correct. The order is the test author's to get right, and the script is the
    /// only thing that decides it.
    fn select(rules: &[Rule], request: &Value) -> Option<usize> {
        for (index, rule) in rules.iter().enumerate() {
            if !rule.matcher.matches(request) {
                continue;
            }
            let Some(budget) = rule.budget.as_ref() else {
                return Some(index);
            };
            // Take one from the budget; a rule with nothing left falls through to the next matcher.
            let mut left = budget.load(Ordering::SeqCst);
            while left > 0 {
                match budget.compare_exchange(left, left - 1, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => return Some(index),
                    Err(actual) => left = actual,
                }
            }
        }
        None
    }
}

impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rule")
            .field("matcher", &self.matcher)
            .field("reply", &self.reply)
            .field("hang_up", &self.hang_up)
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------------
// The live two-output payload, harvested from this host
// ---------------------------------------------------------------------------

/// The real `Outputs` reply from this host's fork, as a `serde_json` map keyed by output name.
///
/// 🔴 **`serial` IS `null` FOR `eDP-1`, AND THAT IS THE POINT OF CARRYING IT VERBATIM.** D17
/// records that the earlier note reading `0x01010101` for `eDP-1` was wrong — that serial belongs
/// to `HDMI-A-1`. A `description` built by interpolating `serial` would therefore be blank on a
/// live panel, which is why the adapter must never require the field.
///
/// The `modes` arrays are carried in SHORTENED form, and that is the one place this fixture is not
/// byte-identical to the socket: the adapter reads none of them, and the fields it does read —
/// `name`, `make`, `model`, `serial`, `physical_size`, `logical`, `current_mode`, `max_bpc` — are
/// verbatim, as are both entries' key spellings.
pub fn live_two_outputs() -> Value {
    json!({
        "eDP-1": {
            "name": "eDP-1",
            "make": "Lenovo Group Limited",
            "model": "0x40BA",
            "serial": null,
            "physical_size": [340, 190],
            "modes": [
                { "width": 1920, "height": 1080, "refresh_rate": 60030, "is_preferred": true },
                { "width": 1680, "height": 1050, "refresh_rate": 60030, "is_preferred": false }
            ],
            "current_mode": 0,
            "is_custom_mode": false,
            "vrr_supported": true,
            "vrr_enabled": false,
            "logical": { "x": 0, "y": 0, "width": 1920, "height": 1080, "scale": 1.0, "transform": "Normal" },
            "max_bpc": 16
        },
        "HDMI-A-1": {
            "name": "HDMI-A-1",
            "make": "LG Electronics",
            "model": "LG FULL HD",
            "serial": "0x01010101",
            "physical_size": [480, 270],
            "modes": [
                { "width": 1920, "height": 1080, "refresh_rate": 60000, "is_preferred": true },
                { "width": 1920, "height": 1080, "refresh_rate": 74973, "is_preferred": false }
            ],
            "current_mode": 0,
            "is_custom_mode": false,
            "vrr_supported": false,
            "vrr_enabled": false,
            "logical": { "x": 1920, "y": 0, "width": 1920, "height": 1080, "scale": 1.0, "transform": "Normal" },
            "max_bpc": 16
        }
    })
}

/// The same two entries as [`live_two_outputs`], serialized with **`eDP-1` first**.
///
/// 🔴 **WHY THIS EXISTS, AND THE MEASURED LIMIT ON WHAT IT CAN PROVE.** D17 records that the real
/// server sends the map alphabetically (`HDMI-A-1` before `eDP-1`) and that this is a property of
/// the SERVER, not a contract — so the adapter is expected to re-derive its own ordering (D7)
/// rather than trust the reply's. The entries are re-assembled as TEXT because building the
/// `Value` again cannot produce the reversed order.
///
/// ⚠️ **MEASURED, AND IT BOUNDS WHAT THIS FIXTURE CAN WITNESS:** `serde_json`'s default `Map` is a
/// `BTreeMap`, so `from_str` RE-SORTS the map and the reversed order never reaches
/// `infos_from_outputs`. The fixture therefore proves that the reversed BYTES parse into the right
/// two outputs with the right descriptions — not that the adapter sorts something it was handed
/// unsorted. The ordering contract itself is pinned by the `registry_name` assertions in
/// `src/adapters/niri.rs`'s own test and by `tests/niri_adapter.rs`'s
/// `the_published_outputs_are_honest`, and mutation M2' (reversing the index) is what goes red.
/// Deleting `names.sort()` from the adapter is a NO-OP for the same reason, and that is recorded in
/// the adapter's own doc rather than smoothed over.
pub fn live_two_outputs_reversed_line() -> String {
    let map = live_two_outputs();
    let edp = serde_json::to_string(&map["eDP-1"]).expect("a Value always serializes");
    let hdmi = serde_json::to_string(&map["HDMI-A-1"]).expect("a Value always serializes");
    format!("{{\"Ok\":{{\"Outputs\":{{\"eDP-1\":{edp},\"HDMI-A-1\":{hdmi}}}}}}}")
}

/// A single output whose `model` is ABSENT and whose `serial` is `null`, with `logical: null` too
/// (an unmapped output carries no logical rectangle at all — D17).
pub fn one_output_without_model() -> Value {
    json!({
        "DP-1": {
            "name": "DP-1",
            "make": "Unknown Manufacturer",
            "serial": null,
            "physical_size": [0, 0],
            "modes": [],
            "current_mode": 0,
            "is_custom_mode": false,
            "vrr_supported": false,
            "vrr_enabled": false,
            "logical": null,
            "max_bpc": 8
        }
    })
}

/// An `Outputs` payload that is not a map keyed by output name — the malformed fixture. It is the
/// INNER value: `Rule::outputs` wraps it in the `Ok`/`Outputs` envelope itself.
pub fn malformed_outputs() -> Value {
    json!(["eDP-1", "HDMI-A-1"])
}

/// A `{"Err": …}` frame for `Outputs`, the shape a compositor that will not enumerate gives.
pub fn outputs_refused_line() -> String {
    serde_json::to_string(&json!({ "Err": "error parsing request" }))
        .expect("a Value always serializes")
}

// ---------------------------------------------------------------------------
// The server
// ---------------------------------------------------------------------------

/// A `UnixListener` in a temp dir, serving a scripted table.
///
/// One thread accepts connections and one thread serves each of them, because a connection that
/// never replies (fixture 4) must not stop the listener from accepting the reconnect that fixture
/// 5 produces. Both are TEST-HARNESS-ONLY; see the module doc.
pub struct FakeNiri {
    /// Owns the directory the socket lives in; removing it is what cleans the fixture up.
    _dir: tempfile::TempDir,
    path: PathBuf,
    /// Every request line the server ever received, in arrival order across all connections.
    requests: Arc<Mutex<Vec<String>>>,
    /// How many connections the listener accepted — the reconnect witness.
    connections: Arc<Mutex<usize>>,
    /// Flipped by `Drop` so the accept loop can be unblocked without waiting for a test to end.
    stop: Arc<std::sync::atomic::AtomicBool>,
    _accept: Option<JoinHandle<()>>,
}

impl FakeNiri {
    /// Bind a fresh socket and serve `rules`.
    ///
    /// # Panics
    /// If a temp directory or socket path cannot be created. Both are fixture-authoring failures.
    pub fn start(rules: &[Rule]) -> Self {
        let dir = tempfile::tempdir().expect("a temp dir for the fake niri socket");
        // A per-instance suffix so two fixtures in one process cannot share a path.
        let unique = std::process::id();
        let path = dir.path().join(format!("niri.{unique}.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&path)
            .expect("binding the fake niri socket in its own temp dir");

        let script = Arc::new(rules.to_vec());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(Mutex::new(0usize));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let accept_script = Arc::clone(&script);
        let accept_requests = Arc::clone(&requests);
        let accept_connections = Arc::clone(&connections);
        let accept_stop = Arc::clone(&stop);
        let accept = std::thread::Builder::new()
            .name("fake-niri-accept".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if accept_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { break };
                    *accept_connections.lock().expect("the connection counter") += 1;
                    let script = Arc::clone(&accept_script);
                    let requests = Arc::clone(&accept_requests);
                    // One thread PER CONNECTION: a silent connection must not block the listener.
                    let served = std::thread::Builder::new()
                        .name("fake-niri-serve".into())
                        .spawn(move || serve(stream, &script, &requests));
                    if served.is_err() {
                        break;
                    }
                }
            })
            .expect("spawning the fake niri accept thread");

        Self {
            _dir: dir,
            path,
            requests,
            connections,
            stop,
            _accept: Some(accept),
        }
    }

    /// The socket path, for a witness that points `NIRI_SOCKET` at it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every request line the server received, in arrival order. A witness asserts on these BYTES
    /// rather than on a constant restated in the test.
    pub fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("the request record")
            .iter()
            .cloned()
            .collect()
    }

    /// How many connections the listener accepted — one more than the initial dial is a reconnect.
    pub fn connections(&self) -> usize {
        *self.connections.lock().expect("the connection counter")
    }

    /// Serve `count` more requests on ONE connection and return what was sent.
    ///
    /// 🔴 **THE BYTE-LEVEL WITNESS.** The adapter owns its connection and never hands it out, so a
    /// witness cannot read what it wrote directly. Instead the FIXTURE records it, and this helper
    /// is the accessor a test uses when it wants to assert the exact envelope — for D16's
    /// `{"Outputs":null}` and D18's `ColorMatrix` shape — rather than only the adapter's behaviour.
    pub fn request_log(&self) -> Vec<String> {
        self.requests()
    }
}

impl Drop for FakeNiri {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock `accept()`: one dial makes the iterator yield, and the loop then sees `stop`.
        let _ = std::os::unix::net::UnixStream::connect(&self.path);
    }
}

/// Serve every request on one connection until the peer goes away.
fn serve(stream: std::os::unix::net::UnixStream, script: &[Rule], requests: &Mutex<Vec<String>>) {
    // A generous read timeout purely so a leaked silent-socket handler cannot outlive the test
    // binary. The ADAPTER's 100 ms is its own budget and is not this value.
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return, // the peer hung up
            Ok(_) => {}
            Err(_) => return, // the read timeout, or a reset connection
        }
        if line.trim().is_empty() {
            continue;
        }
        requests
            .lock()
            .expect("the request record")
            .push(line.trim_end_matches('\n').to_string());

        let Ok(request) = serde_json::from_str::<Value>(line.trim()) else {
            return; // an unparseable request is not a request this fixture knows how to answer
        };
        let Some(index) = Rule::select(script, &request) else {
            return; // nothing in the script matches: the connection is dropped
        };
        let rule = &script[index];
        // 🔴 **A SILENT REPLY KEEPS THE CONNECTION OPEN.** The first draft RETURNED here, which
        // dropped the stream and gave the client an immediate EOF — so the "silent socket" fixture
        // was really a closed one, and every deadline witness it was supposed to prove was instead
        // measuring the EOF path. MEASURED: with `return`, mutation M6c (both timeout sites
        // removed) still passed, because the read never had to wait for anything. Continuing the
        // loop instead blocks the handler on the next `read_line`, so the client's read genuinely
        // waits — and the handler self-terminates after its own generous server-side timeout.
        if matches!(rule.reply, Reply::Silent) {
            continue;
        }
        let mut bytes = match &rule.reply {
            Reply::Json(value) => serde_json::to_vec(value).expect("a Value always serializes"),
            Reply::Line(text) => text.clone().into_bytes(),
            Reply::Silent => unreachable!("handled above"),
        };
        // 🔴 THE FRAMING NEWLINE IS THE FIXTURE'S JOB TO SEND, AND THE ADAPTER'S JOB TO REQUIRE.
        // The protocol is one JSON value per line (D2), so a reply without the terminator is a
        // reply the adapter will wait forever on. MEASURED: with this line missing, every wire
        // test failed with `no reply line arrived within 100 ms` while the fixture's own record
        // was correct — the adapter was reading a complete reply that had no newline after it.
        bytes.push(b'\n');
        if reader.get_ref().write_all(&bytes).is_err() {
            return;
        }
        if reader.get_ref().flush().is_err() {
            return;
        }
        bytes.clear();
        if rule.hang_up {
            return; // the mid-sequence EOF
        }
    }
}

//! The niri CTM adapter — the fifth `CtmBackend`, and the second that moves pixels.
//!
//! # WHAT SURFACE THIS IS, AND WHY IT IS NOT A WAYLAND PROTOCOL (D1)
//!
//! The user's compositor is a **fork of niri** whose colour-transform surface is the compositor's
//! own IPC over `$NIRI_SOCKET`: one JSON value per line, one outstanding request per connection,
//! no request serials (D2). It is not a Wayland protocol at all, so there is nothing to bind and no
//! global to look for — and the `niri-ipc` crate's published `OutputAction` enum has no
//! `ColorMatrix` variant (verified against 26.4.0), which means the crate cannot even construct the
//! request. The adapter therefore hand-writes the JSON with the `serde_json` this crate already
//! depends on. **No new dependency, no subprocess anywhere on any path, no protocol crate import.**
//!
//! # UNGATED, AND WHAT THAT MEASURES (D12)
//!
//! The declaration in [`super`](crate::adapters) is NOT behind a feature. `backend-hyprland` is the
//! only feature in `[features]` naming a `dep:`, so it is the only one that can pull a protocol
//! crate into the build; this module imports `crate::backend`, `crate::core::mat3` and
//! `serde_json`, and nothing else outside `std`. Measured: it compiles under `backend-x11` alone,
//! where `wayland-client` is absent.
//!
//! 🔴 **THE FEATURE POWERSET PROVES THE LIBRARY, NOT THE BINARIES — AND THAT IS WHY EVERY
//! FEATURE GATE HERE IS `--lib`.** `cargo check --no-default-features --features backend-x11`
//! (without `--lib`) exits **101** at this plan's base commit with
//! `error[E0433]: cannot find 'hyprland' in 'adapters'`: the `#[cfg(not(feature =
//! "backend-hyprland"))]` arm of `hyprland_backend_concrete()` in `src/main.rs` names a type the
//! non-hyprland mask configures out. That redness is **PRE-EXISTING**, is pinned in place by
//! `tests/daemon_cli.rs`'s "both cfg arms share one return type" invariant, and is recorded in
//! Phase 7's `deferred-items.md` and in
//! `tests/ci_policy.rs::ci_features_job_restricts_the_powerset_to_what_this_repo_can_prove`.
//! **This plan does not fix it and does not let its own ungated module be blamed for it.** The
//! library is the feature model that ships, and the CI `features` job therefore runs the power set
//! over `--lib` with `--at-least-one-of <the four backends>`.
//!
//! # NO THREAD, NO CHANNEL, NO INTERIOR MUTABILITY (D3)
//!
//! `Conn` owns one `std::os::unix::net::UnixStream` and nothing else. A reply read is bounded by
//! [`READ_TIMEOUT_MS`] — **our** application budget, not a niri guarantee — plus a
//! [`MAX_REPLY_BYTES`] length cap, because `set_read_timeout` alone is not a bound (see
//! [`Conn::read_one_line`]). Nothing here spawns, and there is no second `calloop` channel and no
//! `Mutex`/`RefCell`/`RwLock`; `tests/niri_adapter.rs` pins all three as source-shape witnesses
//! over this file's own bytes.
//!
//! # A TIMEOUT IS AN OUTCOME-UNKNOWN, NOT A WRITE FAILURE (D4)
//!
//! With no request serials, a late reply arriving on a REUSED connection could be mistaken for the
//! NEXT request's reply. So on timeout, partial line, malformed JSON, over-long reply, connection
//! error or unexpected EOF the connection is DROPPED and re-dialled on the next request, and the
//! write is never reported as applied. Every [`NiriIpcError::OutcomeUnknown`] carries that meaning
//! in its name so no call site can launder it into a success.
//!
//! # NO READ-BACK EXISTS ANYWHERE (D9)
//!
//! The `Outputs` reply has no CTM field, and the protocol has no CTM query: `Set`/`Reset` and the
//! `OutputConfigChanged: "Applied"` ack are the whole surface. [`CtmBackend::verify`] therefore
//! answers `false`, and `src/probe.rs`'s BACKEND-9 wording (`applied, not verifiable`) is what a
//! caller may honestly print.
//!
//! # 🔴 `src/core/` IS NEVER IMPORTED FROM HERE
//!
//! 02-CONTEXT.md fixes the layering as `core/ -> reconcile.rs -> adapters/`. This file MAY use
//! `crate::core::mat3` and `crate::backend` and MUST NOT be used by either. `Mat3` is Phase 1's
//! type and is not redefined; `Mat3.c` is already row-major, which is also what the fork's
//! nine-float matrix takes, so marshalling is a straight element-wise pass with no transpose.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::backend::AdapterError;

/// 🔴 **OUR OWN APPLICATION BUDGET, NOT A NIRI GUARANTEE (D3).**
///
/// The IPC contract documents framing and ordering, not a maximum response time, so 100 ms is a
/// choice this crate makes and defends rather than a property of the compositor. It is applied to
/// the WHOLE read of one reply line, not to one syscall: see [`Conn::read_one_line`], whose doc
/// records why per-syscall alone is not a bound.
const READ_TIMEOUT_MS: u64 = 100;

/// 🔴 **THE READ BOUND NEEDS A LENGTH CAP, NOT ONLY A TIMEOUT.**
///
/// A peer that drips one byte at a time keeps every individual `read` inside the deadline while the
/// call as a whole never returns, so `set_read_timeout` alone bounds nothing about a drain attack
/// or a wedged compositor. An accumulated reply line longer than this is treated as the SAME
/// outcome-unknown refusal as a timeout (D4).
///
/// The real `Outputs` reply for a two-output host is ~3.4 kB, so 64 KiB is generous by more than an
/// order of magnitude while still refusing an unbounded drain.
const MAX_REPLY_BYTES: u64 = 64 * 1024;

// ---------------------------------------------------------------------------
// The wire error — every variant is a refusal, and none is a success
// ---------------------------------------------------------------------------

/// Everything the socket layer can answer, and what each one licenses a caller to believe.
///
/// 🔴 **D4: THE VARIANT NAMES THE OUTCOME.** [`NiriIpcError::OutcomeUnknown`] means "I do not know
/// whether the compositor did this" — the ONLY honest answer for a timeout, a partial line, a
/// malformed reply, an over-long reply, a connection error or an unexpected EOF, none of which can
/// be distinguished from "the write landed and the reply was lost". A caller must therefore never
/// record such a write as applied, and [`CtmBackend::apply_selection`] propagates it as a refusal.
#[derive(Clone, Debug, PartialEq)]
pub enum NiriIpcError {
    /// The compositor may or may not have done what was asked. The detail names WHICH of the
    /// outcome-unknown shapes it was; it is diagnostic prose, never something a caller branches on
    /// to decide a policy.
    OutcomeUnknown { detail: String },
    /// A well-formed `{"Err": "<string>"}` frame (D9/D18).
    ///
    /// 🔴 **THE TEXT IS CARRIED AND NEVER MATCHED.** Nothing in this file — and nothing any
    /// caller is allowed to add — compares `message` against a known string. The exact text a
    /// non-fork niri returns for `ColorMatrix` is specified nowhere; the fork's own answer for an
    /// unknown inner variant is `"error parsing request"`, and the reported string is not pinned by
    /// any spec. Recognising that a well-formed Err frame came back is the whole of what is known;
    /// `niri_a_well_formed_err_frame_is_recognised_and_its_text_is_never_matched` pins that two
    /// DIFFERENT texts take the same branch.
    Refused { message: String },
}

impl NiriIpcError {
    /// An outcome-unknown refusal, the shape D4 is about.
    fn unknown(detail: impl Into<String>) -> Self {
        Self::OutcomeUnknown {
            detail: detail.into(),
        }
    }

    /// Map onto the contract every adapter actually returns.
    ///
    /// 🔴 **NEITHER ARM IS A SUCCESS, AND NEITHER ARM CLAIMS A WRITE LANDED.** `Refused` becomes
    /// [`AdapterError::InvalidMatrix`] because a well-formed Err frame on a matrix write means the
    /// compositor processed the request and said no — and per the protocol's own contract its
    /// stored matrix is left untouched, so the previous frame's value still stands, which is the
    /// reason this variant exists on `AdapterError` at all. Everything else becomes
    /// [`AdapterError::Unavailable`]: the compositor is not on a surface this adapter can drive.
    pub fn into_adapter_error(self) -> AdapterError {
        match self {
            Self::OutcomeUnknown { detail } => AdapterError::Unavailable { detail },
            Self::Refused { message } => AdapterError::InvalidMatrix { detail: message },
        }
    }
}

impl std::fmt::Display for NiriIpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutcomeUnknown { detail } => {
                write!(f, "the niri socket left the outcome unknown: {detail}")
            }
            Self::Refused { message } => {
                write!(f, "the niri socket refused the request: {message}")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The request envelopes, built once so the byte form has exactly one author
// ---------------------------------------------------------------------------

/// The per-output matrix write: nine row-major `f64`s inside the fork's own envelope (D18).
///
/// Measured on this host against `$NIRI_SOCKET`:
/// `{"Output":{"output":"eDP-1","action":{"ColorMatrix":{"matrix":{"Set":{"matrix":[1.0,0.0,0.0,
/// 0.0,1.0,0.0,0.0,0.0,1.0]}}}}}}` + `\n` → `{"Ok":{"OutputConfigChanged":"Applied"}}`.
fn set_matrix_request(output: &str, matrix: [f64; 9]) -> Value {
    json!({
        "Output": {
            "output": output,
            "action": { "ColorMatrix": { "matrix": { "Set": { "matrix": matrix } } } }
        }
    })
}

/// The per-output reset, in the SAME envelope (D18).
///
/// Measured: `…{"matrix":{"Reset":null}}}` → `{"Ok":{"OutputConfigChanged":"Applied"}}`.
fn reset_request(output: &str) -> Value {
    json!({
        "Output": {
            "output": output,
            "action": { "ColorMatrix": { "matrix": { "Reset": null } } }
        }
    })
}

/// Unwrap a reply line into the `Ok` payload.
///
/// `{"Ok": …}` → the inner value. `{"Err":"…"}` → [`NiriIpcError::Refused`] carrying the string,
/// which is the ONLY thing the protocol guarantees about it. Anything else — invalid JSON, a frame
/// with neither field — is an outcome-unknown refusal, because a reply that cannot be parsed tells
/// us nothing about whether the compositor acted.
fn parse_reply(line: &str) -> Result<Value, NiriIpcError> {
    let value: Value = serde_json::from_str(line).map_err(|e| {
        NiriIpcError::unknown(format!("the reply was not valid JSON ({e}): {line:?}"))
    })?;
    // 🔴 D9/D18: RECOGNISE THE FRAME, CARRY THE TEXT, NEVER MATCH IT.
    if let Some(message) = value.get("Err").and_then(Value::as_str) {
        return Err(NiriIpcError::Refused {
            message: message.to_string(),
        });
    }
    value.get("Ok").cloned().ok_or_else(|| {
        NiriIpcError::unknown(format!(
            "the reply carried neither an Ok nor an Err field, so nothing is known about the outcome: \
             {line:?}"
        ))
    })
}

// ---------------------------------------------------------------------------
// The framed connection
// ---------------------------------------------------------------------------

/// One newline-framed connection to the compositor's socket.
///
/// Owns a `UnixStream` and nothing else. D4's drop rule lives in
/// [`NiriBackend::request`], which takes this out of its `Option` and only puts it back on
/// success — so "never reused after a failure" is structural rather than a convention to remember.
struct Conn {
    stream: UnixStream,
}

impl Conn {
    /// Dial `path` and set the deadline **immediately** (D3).
    ///
    /// A connection whose timeout is set late has a window in which a read can block forever, and
    /// that window covers exactly the first reply — the one most likely to be slow.
    fn dial(path: &Path) -> Result<Self, NiriIpcError> {
        let stream = UnixStream::connect(path)
            .map_err(|e| NiriIpcError::unknown(format!("connect({}): {e}", path.display())))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(READ_TIMEOUT_MS)))
            .map_err(|e| {
                NiriIpcError::unknown(format!("set_read_timeout on {}: {e}", path.display()))
            })?;
        Ok(Self { stream })
    }

    /// Send one request and read EXACTLY ONE reply line (D2).
    ///
    /// There are no serials and requests are processed sequentially and in order, so this is the
    /// whole protocol: write the line, read one line, return. The caller must not read again.
    fn request(&mut self, value: &Value) -> Result<Value, NiriIpcError> {
        // `to_vec` on a `Value` cannot fail — `Value` has no non-string map keys and no
        // non-finite floats — so an `expect` here would be unreachable. `write_all` on a blocking
        // `UnixStream` loops internally, so a short write is not a partial request.
        let mut bytes = serde_json::to_vec(value)
            .map_err(|e| NiriIpcError::unknown(format!("serialising the request: {e}")))?;
        bytes.push(b'\n');
        self.stream
            .write_all(&bytes)
            .map_err(|e| NiriIpcError::unknown(format!("writing the request: {e}")))?;
        let line = self.read_one_line()?;
        parse_reply(&line)
    }

    /// Read one newline-terminated line, bounded by BOTH the deadline and the length cap.
    ///
    /// 🔴 **WHY `BufReader::read_line` IS NOT USED, AND WHY A PER-CALL TIMEOUT IS NOT A BOUND.**
    /// `read_line` performs one syscall per chunk, so a peer that drips a byte at a time keeps
    /// every individual syscall inside the 100 ms deadline while the call as a whole never returns.
    /// Two mechanisms close that:
    ///
    /// 1. **The deadline covers the WHOLE read.** It is taken once, before the first byte, and the
    ///    per-syscall timeout is refreshed each iteration to whatever is LEFT of it. A read that
    ///    still has budget therefore cannot be cut short mid-line, and a read that has run out is
    ///    refused however many syscalls it took to get there.
    /// 2. **The accumulated length is capped.** See [`MAX_REPLY_BYTES`]; an over-long line is the
    ///    same outcome-unknown refusal as a timeout, and it trips on a flooding peer that would
    ///    otherwise be caught only by the deadline.
    ///
    /// The bytes are read into a caller-owned buffer rather than through a `BufReader` because the
    /// cap has to be enforced on the accumulated line, and a `BufReader` would buffer past it
    /// invisibly. Reading stops at the first `\n`: the rest of that line, if any, belongs to a
    /// reply that will never be asked for.
    fn read_one_line(&mut self) -> Result<String, NiriIpcError> {
        let deadline = Instant::now() + Duration::from_millis(READ_TIMEOUT_MS);
        let mut line: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(NiriIpcError::unknown(if line.is_empty() {
                    format!("no reply line arrived within {READ_TIMEOUT_MS} ms")
                } else {
                    format!(
                        "a partial reply line ({} byte(s)) was still arriving when the \
                         {READ_TIMEOUT_MS} ms deadline passed",
                        line.len()
                    )
                }));
            }
            // Refresh the per-syscall timeout to what is LEFT of the whole-read budget. This is
            // what makes the deadline end-to-end rather than per-chunk.
            self.stream
                .set_read_timeout(Some(left))
                .map_err(|e| NiriIpcError::unknown(format!("set_read_timeout: {e}")))?;
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(NiriIpcError::unknown(
                        "the compositor closed the connection before the reply line ended",
                    ));
                }
                Ok(n) => {
                    line.extend_from_slice(&chunk[..n]);
                    if line.len() as u64 > MAX_REPLY_BYTES {
                        return Err(NiriIpcError::unknown(format!(
                            "the reply line exceeded the {MAX_REPLY_BYTES}-byte budget, so the \
                             outcome is unknown (the real two-output Outputs reply is ~3.4 kB)"
                        )));
                    }
                    if let Some(at) = line.iter().position(|&b| b == b'\n') {
                        line.truncate(at);
                        return String::from_utf8(line).map_err(|e| {
                            NiriIpcError::unknown(format!("the reply line was not UTF-8: {e}"))
                        });
                    }
                }
                // A signal interrupted the syscall before any byte arrived: retry, with the
                // deadline still governing the total.
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // `WouldBlock` and `TimedOut` are the two spellings the std `UnixStream` timeout
                // produces across platforms; both mean "no byte inside the remaining budget".
                Err(ref e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(NiriIpcError::unknown(format!(
                        "no reply line arrived within {READ_TIMEOUT_MS} ms"
                    )));
                }
                Err(e) => return Err(NiriIpcError::unknown(format!("reading the reply: {e}"))),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The adapter
// ---------------------------------------------------------------------------

/// The niri backend: the fork's own IPC, and nothing else.
///
/// `conn` is `Option`-backed so D4's drop is expressible: a failure sets it to `None`, and the next
/// request dials again. It is never reused after a failure because [`NiriBackend::request`] only
/// puts a connection back on success.
pub struct NiriBackend {
    /// Where to dial. Kept rather than a connected stream so a dropped connection can be
    /// re-established without the caller knowing.
    socket: PathBuf,
    /// The live connection, or `None` when the last request failed (D4).
    conn: Option<Conn>,
}

impl NiriBackend {
    /// A backend that has not dialled anything yet (D3: connect lazily, on first use).
    pub fn new(socket: &Path) -> Self {
        Self {
            socket: socket.to_path_buf(),
            conn: None,
        }
    }

    /// Dial the socket and prove it answers with one `Version` roundtrip.
    ///
    /// `Version` is an ordinary request needing no handshake and no state change (D2), which is
    /// what makes it the right reachability probe — and the reason D5 puts a roundtrip rather than
    /// a socket-existence check at the front of detection (08-02 owns that wiring).
    pub fn connect(socket: &Path) -> Result<Self, AdapterError> {
        let mut backend = Self::new(socket);
        backend
            .version()
            .map_err(|e| e.into_adapter_error())
            .map(|_| backend)
    }

    /// The compositor's banner, e.g. `unstable 2026-10-01 (commit 2b321a9…)`.
    pub fn version(&mut self) -> Result<String, NiriIpcError> {
        // `{"Ok":{"Version":"unstable …"}}` — the reply is nested one level deeper than the other
        // two: `Ok` wraps the STRINGIFIED Version object, whose `"Version"` key carries the banner.
        let reply = self.request(&json!({ "Version": null }))?;
        reply
            .get("Version")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                NiriIpcError::unknown(format!("Version replied with a non-string: {reply}"))
            })
    }

    /// 🔴 **THE ENUMERATED REQUEST IS `{"Outputs":null}`, NEVER `{"Outputs":None}` (D16).**
    ///
    /// MEASURED ON THIS HOST against `$NIRI_SOCKET`: `{"Outputs":null}\n` →
    /// `{"Ok":{"Outputs":{…two outputs…}}}`. The CONTEXT's earlier `{"Outputs":None}` wording is a
    /// Rust-ism — `None` is not a JSON literal and no deserializer accepts it — and the real socket
    /// answers `{"Err":"error parsing request"}`. The adapter sends BYTES, so the distinction is
    /// load-bearing rather than cosmetic, and the test
    /// `niri_outputs_is_the_exact_json_form_and_never_the_rust_ism` asserts on the bytes the
    /// fixture received so no later reader "corrects" it back.
    ///
    /// Returns the raw map, because D17's shape (keyed by output name, `serial` nullable) is the
    /// adapter's own concern and a caller should not have to re-parse it.
    pub fn outputs_map(&mut self) -> Result<Value, NiriIpcError> {
        self.request(&json!({ "Outputs": null }))
    }

    /// Write the quantised matrix to one output (D10, D18).
    pub fn set_matrix(&mut self, output: &str, matrix: [f64; 9]) -> Result<Value, NiriIpcError> {
        self.request(&set_matrix_request(output, matrix))
    }

    /// Reset one output to whatever the fork's identity is (D18, D20).
    pub fn reset_output(&mut self, output: &str) -> Result<Value, NiriIpcError> {
        self.request(&reset_request(output))
    }

    /// One request over the live connection, re-dialling if the last one failed.
    ///
    /// 🔴 **D4, EXPRESSED AS CONTROL FLOW rather than as a rule to remember.** The connection is
    /// TAKEN out of the `Option`; a failure drops it (the local binding is simply not put back),
    /// and only a success restores it. So "never reused after a failure" cannot be broken by
    /// forgetting a branch, and a late reply on a wedged socket is structurally unable to be
    /// mistaken for the next request's reply.
    fn request(&mut self, value: &Value) -> Result<Value, NiriIpcError> {
        let mut conn = match self.conn.take() {
            Some(conn) => conn,
            None => Conn::dial(&self.socket)?,
        };
        let reply = conn.request(value);
        if reply.is_ok() {
            self.conn = Some(conn);
        }
        reply
    }
}

#[cfg(test)]
#[path = "../../tests/niri_ipc/mod.rs"]
mod niri_ipc;

#[cfg(test)]
mod tests {
    use super::*;

    // 🔴 THE `#[path]` IS TWO LEVELS UP, AND ITS ANCHOR IS `src/adapters/` — the directory holding
    // `niri.rs`. This module is declared at the FILE's top level rather than inside an inline
    // module, and that is load-bearing: a `#[path]` on a `mod` inside an INLINE module is anchored
    // at the directory that inline module would live in, which for `src/adapters/niri.rs` is
    // `src/adapters/niri/tests/` — a directory that does not exist, so every `..` in the joined
    // path has to traverse nothing. MEASURED: the inline form fails to compile with
    // `couldn't read` at both `../../../…` and `../../../../…`; this form resolves. The
    // `tests/niri_adapter.rs` target includes the SAME FILE the ordinary way — `"niri_ipc/mod.rs"`
    // with no prefix, anchored at `tests/` — exactly as `tests/output_mirror.rs` includes
    // `tests/topology_fake/mod.rs`. ONE definition, two including targets, no copy.
    use niri_ipc::{FakeNiri, Matcher, Rule};
    use std::time::Instant;

    fn fixture(rules: &[Rule]) -> FakeNiri {
        FakeNiri::start(rules)
    }
    // -- D13 fixture 1: a Version roundtrip -------------------------------------------

    #[test]
    fn niri_version_roundtrip_returns_the_served_string() {
        let fx = fixture(&[Rule::version("unstable 2026-10-01 (commit 2b321a9…)")]);
        let mut be = NiriBackend::new(fx.path());
        assert_eq!(
            be.version().unwrap(),
            "unstable 2026-10-01 (commit 2b321a9…)"
        );
    }

    // -- D16: the enumerated request's byte form --------------------------------------

    #[test]
    fn niri_outputs_is_the_exact_json_form_and_never_the_rust_ism() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
        ]);
        let mut be = NiriBackend::new(fx.path());
        let _ = be.outputs_map().unwrap();
        let sent = fx.requests();
        assert!(
            sent.iter().any(|l| l.contains(r#"{"Outputs":null}"#)),
            "the enumerated request must be the JSON form; the fixture received {sent:?}"
        );
        let rust_ism = r#"{"Outputs":None}"#.to_string();
        assert!(
            !sent.iter().any(|l| l.contains(&rust_ism)),
            "the Rust-ism is not JSON and the real socket answers Err; found it in {sent:?}"
        );
    }

    // -- D18/D9: an Err frame is recognised, and its text is never matched -------------

    #[test]
    fn niri_a_well_formed_err_frame_is_recognised_and_its_text_is_never_matched() {
        let fork_text = "unknown variant ColorMatrix";
        let other_text = "error parsing request";
        let mut errors = Vec::new();
        for text in [fork_text, other_text] {
            let fx = fixture(&[
                Rule::version("v"),
                Rule::outputs(niri_ipc::live_two_outputs()),
                Rule::matrix_refused(text),
            ]);
            let mut be = NiriBackend::new(fx.path());
            let err = be
                .set_matrix("eDP-1", [1.0; 9])
                .expect_err("an Err frame is not a success");
            errors.push((text, err));
        }
        // The two texts are DIFFERENT, so a build that branched on the string would have to treat
        // them differently; the adapter carries the text and decides on the VARIANT.
        assert_ne!(fork_text, other_text);
        for (text, err) in &errors {
            match err {
                NiriIpcError::Refused { message } => assert_eq!(message, text),
                other => panic!("a well-formed Err frame must be the Refused variant: {other:?}"),
            }
        }
    }

    // -- D13 fixture 4: the 100 ms deadline -------------------------------------------

    #[test]
    fn niri_the_silent_socket_refuses_within_the_deadline_rather_than_hanging() {
        let fx = fixture(&[Rule::silent()]);
        let mut be = NiriBackend::new(fx.path());
        let started = Instant::now();
        let err = be.version().expect_err("a silent socket is not a reply");
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "the read must be bounded by the adapter's own deadline, not left to hang ({elapsed:?})"
        );
        assert!(
            matches!(err, NiriIpcError::OutcomeUnknown { .. }),
            "a timeout is OUTCOME-UNKNOWN, never a silent skip: {err:?}"
        );
    }

    // -- D13 fixture 5: drop and reconnect --------------------------------------------

    #[test]
    fn niri_the_mid_sequence_eof_drops_the_connection_and_the_next_request_reconnects() {
        // The FIRST request on a connection gets one good reply and then the socket hangs up:
        // `times(1)` spends the budget after one firing, and `then_hang_up` closes the stream
        // right after the reply. So the first `version()` succeeds, and the request that follows
        // it on the SAME connection finds the peer gone.
        let fx = fixture(&[
            Rule::version_then_hang_up_once("unstable 2026-10-01 (commit 2b321a9…)"),
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
        ]);
        let mut be = NiriBackend::new(fx.path());
        assert!(
            be.version().is_ok(),
            "the roundtrip that the hang-up follows"
        );
        assert!(
            be.outputs_map().is_err(),
            "the follow-up request must fail: the connection was dropped mid-sequence"
        );
        assert!(
            be.outputs_map().is_ok(),
            "and the reconnected socket serves the enumeration"
        );
        assert_eq!(
            fx.connections(),
            2,
            "the failure must reconnect on the next request, never reuse the dead socket"
        );
        assert_eq!(
            fx.requests().len(),
            2,
            "the dead connection's request never reached the server, and the two that did are the \
             version roundtrip and the reconnected enumeration"
        );
    }

    // -- the read bound needs a LENGTH cap, not only a timeout ------------------------

    #[test]
    fn niri_an_over_long_reply_is_the_same_outcome_unknown_refusal_as_a_timeout() {
        let huge = "x".repeat(70_000);
        let fx = fixture(&[Rule::line(Matcher::Version, &huge)]);
        let mut be = NiriBackend::new(fx.path());
        let err = be.version().expect_err("an over-long line is a refusal");
        assert!(
            matches!(err, NiriIpcError::OutcomeUnknown { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn niri_a_malformed_reply_is_an_outcome_unknown_refusal() {
        let fx = fixture(&[Rule::line(Matcher::Version, "this is not json")]);
        let mut be = NiriBackend::new(fx.path());
        let err = be.version().expect_err("a malformed reply is a refusal");
        assert!(
            matches!(err, NiriIpcError::OutcomeUnknown { .. }),
            "{err:?}"
        );
    }

    // -- D18: the two envelopes' exact byte forms -------------------------------------

    #[test]
    fn niri_set_matrix_writes_the_set_envelope_for_the_named_output() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::output_config_changed(),
        ]);
        let mut be = NiriBackend::new(fx.path());
        let matrix = [1.0, 0.0, 0.0, 0.0, 0.69921875, 0.0, 0.0, 0.0, 0.44921875];
        be.set_matrix("eDP-1", matrix).unwrap();
        let sent = fx.requests();
        let last = sent.last().expect("the fixture recorded the request");
        assert!(last.contains(r#""output":"eDP-1""#), "{last}");
        assert!(last.contains(r#""ColorMatrix""#), "{last}");
        assert!(last.contains(r#""Set""#), "{last}");
        assert!(last.contains("0.69921875"), "{last}");
    }

    #[test]
    fn niri_reset_output_writes_the_reset_envelope() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::output_config_changed(),
        ]);
        let mut be = NiriBackend::new(fx.path());
        be.reset_output("eDP-1").unwrap();
        let sent = fx.requests();
        let last = sent.last().expect("the fixture recorded the request");
        assert!(last.contains(r#""output":"eDP-1""#), "{last}");
        assert!(last.contains(r#""ColorMatrix""#), "{last}");
        assert!(last.contains(r#""Reset":null"#), "{last}");
        assert!(!last.contains(r#""Set""#), "{last}");
    }
}

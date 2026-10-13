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
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, S24_8,
    SelectorQuality,
};
use crate::core::engine::Frame;
use crate::core::mat3::{ColorDomain, Mat3, clamp_non_negative};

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
    /// 🔴 **D6: THE ENUMERATED SET IS THE ADAPTER'S OWN CACHE.** One `Outputs` roundtrip per
    /// commit, held here, so a frame is one socket roundtrip rather than several — and so
    /// [`CtmBackend::outputs`] can hand back a `&[OutputInfo]` from `&self`, which is the only
    /// shape the trait offers.
    info: Vec<OutputInfo>,
    /// The output-name set of the last successful enumeration, in the same order as `info`.
    /// A difference is the only topology signal there is: niri's `EventStream` would need a second
    /// connection that stops reading requests (D6), so every-commit enumeration IS the hotplug
    /// mechanism and this field is what makes a change observable.
    seen: Vec<String>,
    events_tx: Sender<BackendEvent>,
    /// Taken by the first `events()` call — `Receiver` is not `Clone`, which is exactly
    /// why the trait takes `&mut self`.
    events_rx: Option<Receiver<BackendEvent>>,
    /// The wire codec. `S24_8` is BACKEND-3's unit struct, so the initialiser is bare.
    marshal: S24_8,
}

impl NiriBackend {
    /// A backend that has not dialled anything yet (D3: connect lazily, on first use).
    pub fn new(socket: &Path) -> Self {
        let (events_tx, events_rx) = channel();
        Self {
            socket: socket.to_path_buf(),
            conn: None,
            info: Vec::new(),
            seen: Vec::new(),
            events_tx,
            events_rx: Some(events_rx),
            marshal: S24_8,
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
    /// Returns the INNER map, not the frame that carries it: `parse_reply` unwraps the `Ok`, and
    /// this unwraps the `"Outputs"` key it was already holding — so a caller gets exactly the map
    /// keyed by output name (D17) and never a one-key object named after the request.
    pub fn outputs_map(&mut self) -> Result<Value, NiriIpcError> {
        let reply = self.request(&json!({ "Outputs": null }))?;
        reply.get("Outputs").cloned().ok_or_else(|| {
            NiriIpcError::unknown(format!(
                "the Outputs reply carried no Outputs field: {reply}"
            ))
        })
    }

    /// Write the quantised matrix to one output (D10, D18).
    pub fn set_matrix(&mut self, output: &str, matrix: [f64; 9]) -> Result<Value, NiriIpcError> {
        self.request(&set_matrix_request(output, matrix))
    }

    /// Reset one output to whatever the fork's identity is (D18, D20).
    pub fn reset_output(&mut self, output: &str) -> Result<Value, NiriIpcError> {
        self.request(&reset_request(output))
    }

    /// 🔴 **08-02 / D20: THE EVERY-OUTPUT RESTORE — the niri sibling of
    /// [`crate::adapters::hyprland::HyprlandBackend::reset`], and it lives HERE because it has to.**
    ///
    /// `CtmBackend` has no `reset` method (`src/backend.rs:216`) — the trait's contract is the
    /// per-frame write seam and a whole-surface restore is a different shape — so a caller that
    /// needs an inherent restore has to reach the CONCRETE type. That is why `src/main.rs`'s
    /// `run_reset` goes through `niri_backend_concrete()` rather than `niri_backend()`.
    ///
    /// ## BACKEND-6 APPLIES TO THE RESTORE TOO
    ///
    /// Every LIVE output gets its own `{"Reset":null}` request. An output that is merely skipped
    /// would keep whatever the last frame wrote, and the complement-is-never-omitted rule is
    /// exactly what makes this a RESTORE rather than a partial one. There is no atomic batch to
    /// lean on (D10: multiple requests are explicitly not one), so the sequence is name-sorted —
    /// the same D7 order every write path uses — and a mid-sequence failure drops the connection
    /// (D4) and reports an error rather than claiming the restore completed.
    ///
    /// ## AND IT READS BACK NOTHING (D9)
    ///
    /// `Applied` is the whole of what the fork says. There is no read-back to confirm the restore
    /// with, so a caller must not treat `Ok(())` as "the screen is back to identity" — it is "the
    /// compositor accepted the request on every live output". `meredian reset` says so out loud.
    pub fn reset_every_output(&mut self) -> Result<(), AdapterError> {
        // D6's every-commit enumeration, read at call time. An empty set is a successful restore
        // of nothing, not an error: there is no output to clear.
        self.refresh().map_err(|e| e.into_adapter_error())?;
        let live: Vec<String> = self.info.iter().map(|o| o.output_name.clone()).collect();
        if live.is_empty() {
            return Ok(());
        }
        for name in live {
            // D4: on the first outcome-unknown the connection is dropped and the loop bails. The
            // next request would re-dial, but a restore that has already fired on some outputs is
            // not one this function should pretend completed.
            self.reset_output(&name)
                .map_err(|e| e.into_adapter_error())?;
        }
        Ok(())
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

    /// One `Outputs` roundtrip, rebuilding [`Self::info`] and reporting a topology change (D6).
    ///
    /// 🔴 **THIS IS THE EVERY-COMMIT ENUMERATION**, reused verbatim from Phase 6's `06-04`: the
    /// commit path lists the adapter's live outputs at call time and the newcomer is framed by the
    /// very next commit. There is no `EventStream` subscription — it would need a second
    /// connection that stops reading requests — so the change is OBSERVED at each enumeration
    /// rather than pushed.
    fn refresh(&mut self) -> Result<(), NiriIpcError> {
        let map = self.outputs_map()?;
        let infos = infos_from_outputs(&map).map_err(|e| NiriIpcError::unknown(e.to_string()))?;
        self.info = infos;
        let names: Vec<String> = self.info.iter().map(|o| o.output_name.clone()).collect();
        if self.seen != names {
            // A closed receiver is not an error worth propagating: the runtime simply asked for the
            // events after they were produced, and dropping them is better than panicking here.
            let _ = self
                .events_tx
                .send(BackendEvent::OutputsChanged(self.info.clone()));
            self.seen = names;
        }
        Ok(())
    }

    /// 🔴 **A `#[doc(hidden)]` TEST-ONLY ACCESSOR, AND WHY IT IS NOT A `pub fn refresh`.** The
    /// trait exposes enumeration only through `probe` and `apply_selection`; widening `refresh` to
    /// `pub` would make the adapter's internal cadence part of its contract. A hidden method keeps
    /// the production surface exactly as narrow as the trait's, and `tests/niri_adapter.rs`'s
    /// `RefreshForTest` shim is what drives it from a separate crate.
    ///
    /// Harmless in production: nothing in `src/` calls it.
    #[doc(hidden)]
    pub fn test_refresh(&mut self) {
        let _ = self.refresh();
    }

    /// The two payloads one commit writes: the frame's quantised target and the complement's
    /// identity, both round-tripped through the repo's own codec.
    ///
    /// 🔴 **WHY `decode(encode(…))` AND NOT THE `i32`s DIRECTLY (06-06).** The reconciler diffs
    /// QUANTISED payloads, so what goes on the wire must be the bytes it diffed. Handing the
    /// compositor `decode(encode(m))` gives exactly the `f64`s whose `(x * 256.) as i32`
    /// reproduces the payload, and the identity half goes through the SAME route — so "the bytes
    /// on the wire are the bytes the reconciler diffed" holds for the complement too, not only for
    /// the selected outputs.
    fn payloads(&self, frame: &Frame) -> ([f64; 9], [f64; 9]) {
        // Clamp here, in the adapter, before the codec — the same belt-and-braces
        // `HyprlandBackend::apply_selection` carries. `S24_8::encode` clamps independently; doing
        // it twice is what makes the guarantee this file's own.
        let clamped = Mat3 {
            c: std::array::from_fn(|i| clamp_non_negative(frame.matrix.c[i])),
        };
        let target = self.marshal.decode(&self.marshal.encode(&clamped));
        let identity = self.marshal.decode(&self.marshal.encode(&Mat3::IDENTITY));
        (target, identity)
    }

    /// Write `live`'s outputs, target or identity, in the order given (D7/D10).
    ///
    /// `live` is a parameter rather than a `self.info` re-read so `apply` and `apply_selection` can
    /// agree on ONE enumeration while the daemon's per-tick path pays exactly one roundtrip.
    fn write_live(
        &mut self,
        frame: &Frame,
        selected: &[u32],
        live: &[OutputInfo],
    ) -> Result<(), AdapterError> {
        if live.is_empty() {
            // Nothing to write means no commit either: a frame that addresses no output is not a
            // frame the compositor can act on, and writing nothing is the honest reading.
            return Ok(());
        }
        let (target, identity) = self.payloads(frame);
        for info in live {
            // The SELECTION decides the PAYLOAD; the ENUMERATION decides the WRITE SET. A name in
            // `selected` that is not live is therefore ignored — the write set is never the
            // selection.
            let payload = if selected.contains(&info.registry_name) {
                target
            } else {
                identity
            };
            match self.set_matrix(&info.output_name, payload) {
                // `Applied` is the ONLY thing the fork ever says back, and there is no read-back
                // to confirm it with (D9): `verify` answers `false` for exactly that reason.
                Ok(_applied) => {}
                // D18: a well-formed Err frame on a matrix write. The compositor processed the
                // request and refused, and per the protocol's own contract its stored matrix is
                // left untouched — so the previous frame's value still stands, which is why this
                // is `InvalidMatrix` and not a softer refusal.
                Err(NiriIpcError::Refused { message }) => {
                    return Err(AdapterError::InvalidMatrix { detail: message });
                }
                // D4: anything else is OUTCOME-UNKNOWN. `into_adapter_error` refuses, and the
                // next tick re-dials and re-drives from the top.
                Err(other) => return Err(other.into_adapter_error()),
            }
        }
        Ok(())
    }
}
// ---------------------------------------------------------------------------
// D7/D8/D17: enumeration into `OutputInfo`
// ---------------------------------------------------------------------------

/// Turn the `Outputs` map into `OutputInfo`s, in **name-sorted** order.
///
/// 🔴 **D7: `registry_name` IS A STABLE INDEX IN NAME-SORTED ORDER, REBUILT AT EACH ENUMERATION.**
/// `OutputInfo::registry_name` is "the only handle the adapter holds" and every selection keys on
/// it, so it has to be deterministic across processes and forks (a hash is not), can never collide
/// (a truncated hash can), and must not require the name-only change that would rip through every
/// existing selection plumbing. A sorted index is re-derived from an authoritative list, so an
/// output that disappears and returns lands on its old slot.
///
/// 🔴 **D17: THE REPLY IS A MAP KEYED BY OUTPUT NAME, NOT AN ARRAY.** The server happens to send
/// it alphabetically, and that is a property of the server rather than a contract — so the order is
/// re-derived here rather than trusted, and `niri_enumeration_is_name_sorted_regardless_of_the_
/// order_the_fixture_serves` drives the reversed fixture through the real bytes.
///
/// A malformed map yields an [`AdapterError`] and never a panic and never a partially-filled
/// vector: the list is built locally and only moved into place by the caller on success.
fn infos_from_outputs(value: &Value) -> Result<Vec<OutputInfo>, AdapterError> {
    let map = value.as_object().ok_or_else(|| AdapterError::Unavailable {
        detail: format!("the Outputs reply is not a map keyed by output name: {value}"),
    })?;

    // Sort the KEYS and assign 0..n. Rebuilt on every enumeration — D7.
    //
    // 🔴 **MEASURED: THE SORT IS DEFENCE-IN-DEPTH, NOT THE LOAD-BEARING STEP, AND THE MUTATION
    // CAMPAIGN PROVED IT.** Deleting this line changes nothing, because `serde_json`'s default
    // `Map` is a `BTreeMap` and `keys()` is already sorted — so the ordering guarantee is
    // serde_json's as much as it is this function's. Recorded rather than papered over: the
    // alternative is a test that appears to prove order-independence while the ORDER of the reply
    // is discarded by the parser before this function sees it. The witness
    // `niri_enumeration_is_name_sorted_and_registry_names_follow_the_sort` pins the RESULT
    // contract (0..n in name-sorted order), and mutation M2' — reversing the index assignment —
    // is what goes red.
    let mut names: Vec<&String> = map.keys().collect();
    names.sort();

    let mut infos = Vec::with_capacity(names.len());
    for (registry_name, name) in names.into_iter().enumerate() {
        let entry = &map[name];
        let object = entry.as_object().ok_or_else(|| AdapterError::Unavailable {
            detail: format!("the Outputs entry for {name} is not an object: {entry}"),
        })?;
        let make = optional_string(object, "make")?;
        let model = optional_string(object, "model")?;
        infos.push(OutputInfo {
            registry_name: registry_name as u32,
            // 🔴 D8: ZERO, DELIBERATELY. niri's IPC has no `wl_output` version to bind, so the
            // Index/BestEffort machinery and the sub-v4 warning are UNREACHABLE BY CONSTRUCTION.
            // That is honest — it is not a fake version claim, because no version is being claimed.
            bound_version: 0,
            // The map key. `niri` also carries an inner `name` field, and it agrees; the key is the
            // authority because it is what the server addresses the output by.
            output_name: name.clone(),
            description: describe(make.as_deref(), model.as_deref(), name),
            // 🔴 D8: a NAME match on niri is `Stable`. The IPC reports connector names, which match
            // meredian's model exactly.
            selector_quality: SelectorQuality::Stable,
            // 🔴 D8: ALWAYS `None`. niri's Outputs JSON carries no mirroring data at all, and the
            // field's own warning reads "None MEANS 'NOT KNOWN TO BE MIRRORED', NEVER 'NOT
            // MIRRORED'" — which is precisely the state a compositor that reports no mirrors puts
            // every output in.
            mirror_of: None,
        });
    }
    Ok(infos)
}

/// A string field that may be absent, `null`, or a string.
///
/// 🔴 **`serial` IS NEVER REQUIRED, AND THIS IS WHY THE HELPER RETURNS `Option`.** D17 measured
/// `eDP-1`'s `serial` as `null` on this very host — one of the two live outputs has none — so a
/// field that required it would be blank on a live panel. A PRESENT-but-non-string field is a
/// malformed reply rather than an absent one, and that distinction is the whole job.
fn optional_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, AdapterError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(AdapterError::Unavailable {
            detail: format!("the Outputs field {key} is not a string: {other}"),
        }),
    }
}

/// `"<make> - <model>"`, degrading rather than inventing (D9/D17).
///
/// 🔴 **`serial` IS NEVER INTERPOLATED.** It is not an argument to this function at all, which is
/// how "never interpolate serial" is made structural rather than a rule someone has to remember.
/// `model` degrades to the make alone when absent or empty; with neither, the output's own name is
/// the last honest description — a blank one would be a report that says nothing.
fn describe(make: Option<&str>, model: Option<&str>, name: &str) -> String {
    let make = make.map(str::trim).filter(|m| !m.is_empty());
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    match (make, model) {
        (Some(make), Some(model)) => format!("{make} - {model}"),
        (Some(make), None) => make.to_string(),
        (None, Some(model)) => model.to_string(),
        (None, None) => name.to_string(),
    }
}

/// The CTM-free enumeration entry point, for a report that must not construct a backend.
///
/// 🔴 **WHY THIS EXISTS AND WHAT IT DOES NOT DO (06-05's pattern, D13).** `meredian outputs` has to
/// list the live outputs on a compositor and make no CTM request, so it needs the enumeration
/// without the write path. This does exactly that: dial, one `Version` roundtrip, one `Outputs`
/// roundtrip, done. It binds no manager, writes no matrix, and starts no daemon. 08-02 wires it
/// into the report; this task only provides and tests it.
pub fn enumerate(socket: &Path) -> Result<Vec<OutputInfo>, AdapterError> {
    let mut backend = NiriBackend::connect(socket)?;
    backend.refresh().map_err(|e| e.into_adapter_error())?;
    Ok(backend.info)
}

// ---------------------------------------------------------------------------
// D3/D4/D6/D10: the every-output write seam
// ---------------------------------------------------------------------------

impl CtmBackend for NiriBackend {
    /// A graded answer derived from what the socket actually established.
    ///
    /// 🔴 **WHAT THIS DOES NOT DECIDE: WHETHER THE FORK'S `ColorMatrix` ACTION ACTUALLY LANDS.**
    /// That is D9's honesty and 08-02's to own: the probe answers "can I talk to this compositor
    /// and does it have outputs to tint", which is a different and much weaker claim than "the
    /// tint is on screen". Nothing here reads back a matrix, because there is no read-back to read
    /// (D9).
    ///
    /// The three answers, ordered by how much they tell the user:
    ///
    /// * the socket is absent, unconnectable, or the roundtrip fails ⇒ `Absent`. This protocol is
    ///   not here, and a host running upstream niri rather than the fork lands here too.
    /// * `Version` succeeds and the enumeration is non-empty ⇒ `Present`.
    /// * `Version` succeeds but the enumeration is EMPTY ⇒ `Absent`, not `PresentButDisabled`. An
    ///   empty output set means there is nothing to tint, which is genuinely `Absent` — the exact
    ///   reading `HyprlandBackend::probe` takes for an empty `wl_output` set.
    /// * `Version` succeeds and `Outputs` is REFUSED ⇒ `PresentButDisabled`: the socket answers,
    ///   so the compositor is reachable, but it will not enumerate. That is the "here and being
    ///   ignored" case `ProbeResult`'s own doc names, and collapsing it into `Absent` would claim
    ///   the protocol is missing when it is merely unhelpful.
    fn probe(&mut self) -> ProbeResult {
        let Ok(version) = self.version() else {
            return ProbeResult::Absent;
        };
        match self.refresh() {
            Ok(()) if self.info.is_empty() => ProbeResult::Absent,
            Ok(()) => ProbeResult::Present,
            Err(NiriIpcError::Refused { message }) => ProbeResult::PresentButDisabled {
                reason: format!(
                    "the socket answered Version ({version}) but refused the Outputs request: \
                     {message}"
                ),
                remediation: "this compositor is reachable but will not enumerate its outputs, so \
                              there is nothing to warm. If it is upstream niri rather than the CTM \
                              fork, run meredian on the fork; if it is the fork, the socket may be \
                              busy — the next probe re-dials"
                    .into(),
            },
            // D4: every other failure is OUTCOME-UNKNOWN, and an unknown compositor is not a
            // present one. The next probe re-dials from scratch.
            Err(_) => ProbeResult::Absent,
        }
    }

    fn outputs(&self) -> &[OutputInfo] {
        &self.info
    }

    /// D10 / BACKEND-6 / 06-06: write EVERY live output, target or identity, in one name-sorted
    /// sequence over the one persistent connection.
    ///
    /// 🔴 **ONE COMMIT PER FRAME TO EVERY LIVE OUTPUT — NOT ATOMIC, AND THAT IS THE CORRECT
    /// SHAPE.** Perplexity confirms multiple requests are explicitly NOT an atomic batch on niri:
    /// time passes between them. So the ordering is deterministic — name-sorted, matching D7's
    /// index — and a mid-sequence failure drops the connection, refuses, and lets the next tick
    /// reconnect and re-drive from the top. The reconciler's per-output diff already tolerates
    /// exactly that, because a refused commit records nothing as applied.
    ///
    /// 🔴 **THE COMPLEMENT IS NEVER OMITTED: BACKEND-6.** An output outside the selection is
    /// written `Mat3::IDENTITY` in the same sequence, never skipped. The protocol equivalent of
    /// Hyprland's reset rule is a `Reset` request the adapter never sends here: this path writes
    /// IDENTITY through the SAME codec route as the target, so the bytes on the wire are the bytes
    /// the reconciler diffed for the complement too.
    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError> {
        // P-11 / CORE-1: this protocol operates on LINEAR RGB. A gamma-encoded frame is REFUSED,
        // never reinterpreted — reinterpreting it is precisely the failure the `ColorDomain`
        // marker on the matrix exists to make impossible. `HyprlandBackend` refuses identically.
        if frame.domain != ColorDomain::LinearLight {
            return Err(AdapterError::UnsupportedDomain { got: frame.domain });
        }

        // 🔴 D6: ONE ENUMERATION PER COMMIT, AND IT IS THE WRITE SET. Read at call time, never a
        // cached snapshot — the exact rule `daemon::commit_all`'s doc states.
        self.refresh().map_err(|e| e.into_adapter_error())?;
        // Cloned so the borrow of `self.info` ends before the writes need `&mut self`.
        let live = self.info.clone();
        self.write_live(frame, selected, &live)
    }

    /// The named all-selected case: [`Self::apply_selection`] with every live output.
    ///
    /// 🔴 **`apply` REFRESHES FIRST AND `apply_selection` REFRESHES AGAIN, SO THIS PAYS TWO
    /// ENUMERATIONS.** That is deliberate and it is what `HyprlandBackend` does too — except there
    /// the second refresh is a free local rebuild, while here it is a socket roundtrip. The
    /// alternative — handing `apply_selection` a pre-built list — would make the two paths pay
    /// different amounts and drift apart in what they actually write. Two roundtrips on a path the
    /// daemon calls at the re-assert cadence, not per tick, is the cheaper of the two mistakes.
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        self.refresh().map_err(|e| e.into_adapter_error())?;
        let all: Vec<u32> = self.info.iter().map(|o| o.registry_name).collect();
        self.apply_selection(frame, &all)
    }

    /// Hand the caller the event stream.
    ///
    /// 🔴 **THE RECEIVER IS HANDED OUT ONCE, AND A SECOND CALL OPENS A FRESH CHANNEL.**
    /// `std::sync::mpsc::Receiver` is deliberately not `Clone`, which is exactly why the trait
    /// takes `&mut self` — so this cannot return the same stream twice. A later call therefore
    /// rotates the sender and drops whatever was queued in the gap: a caller that asks twice has
    /// said it wants a new stream, and an unbounded replay buffer is not this adapter's problem.
    /// [`crate::adapters::hyprland::HyprlandBackend::events`] takes the same shape.
    ///
    /// 🔴 **NO NEW CHANNEL IS CREATED HERE, AND NONE IS NEEDED.** The pair was built by `new`,
    /// alongside the sender `refresh` sends on; this is the plain `std::sync::mpsc` channel
    /// `CtmBackend::events` has always returned, and NOT a `calloop` event source. The single
    /// executable `calloop::channel::channel()` in `src/daemon.rs` is untouched.
    fn events(&mut self) -> Receiver<BackendEvent> {
        match self.events_rx.take() {
            Some(rx) => rx,
            None => {
                let (tx, rx) = channel();
                self.events_tx = tx;
                rx
            }
        }
    }

    /// P-5: a behavioural read-back, **never a declaration of success**.
    ///
    /// 🔴 **ALWAYS `false`, AND THAT IS THE HONEST ANSWER RATHER THAN A STUB.** niri's IPC has no
    /// CTM read-back anywhere: the `Outputs` map has no CTM field, and there is no protocol-level
    /// CTM query — `Set`/`Reset` and the `OutputConfigChanged: "Applied"` ack are the whole
    /// surface (D9). So there is nothing to OBSERVE, and a `true` here would claim an observation
    /// this adapter cannot make. This is the state BACKEND-9's `applied, not verifiable` wording
    /// exists to describe, and `src/probe.rs` renders it.
    fn verify(&mut self, _probe: &Frame) -> bool {
        false
    }

    /// 🔴 **LIFECYCLE-4 / D20 / BACKEND-6: ONE `{"Reset":null}` PER LIVE OUTPUT, AND THE RETURN
    /// SAYS WHETHER THE SEQUENCE COMPLETED.**
    ///
    /// [`NiriBackend::reset_every_output`] is the whole restore: every live output gets its own
    /// `Reset` request, never an omission — an output that were merely skipped would keep the
    /// last frame the daemon wrote. A mid-sequence failure is reported honestly as `false` (the
    /// connection is dropped and the next re-assert re-drives from the top) rather than claiming
    /// a restore that only completed on some outputs.
    fn destroy_ctm_manager(&mut self) -> bool {
        self.reset_every_output().is_ok()
    }

    // `resync` is deliberately NOT overridden: the default `false` is the correct answer. There is
    // no CTM manager to re-bind — the socket is the whole surface and a lost connection is simply
    // re-dialled by the next request — so a rebind has nothing to do. Re-asserting is the
    // reconciler's per-output diff (D6), and the 300 s re-assert (07-02) is the recovery for a
    // forgotten temporary output change.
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

    use crate::adapters::niri;
    use crate::backend::{AdapterError, BackendEvent, SelectorQuality};

    fn fixture(rules: &[Rule]) -> FakeNiri {
        FakeNiri::start(rules)
    }

    // -- Task 2: enumeration into OutputInfo — D7's index, D8's honesty ----------------

    /// The two live outputs from this host, in **name-sorted** order regardless of the order the
    /// fixture serves them.
    ///
    /// 🔴 **WHAT THIS WITNESS DOES AND DOES NOT PROVE, MEASURED.** It pins the RESULT contract —
    /// `registry_name` is 0..n in name-sorted order — which mutation M2' (reversing the index)
    /// breaks and which a hash or a stable-per-process id would break differently. It does NOT
    /// prove that the adapter sorts an UNSORTED map, because `serde_json`'s default `Map` is a
    /// `BTreeMap` that re-sorts on parse; see `infos_from_outputs`'s own note. The two halves are
    /// deliberately separated rather than claimed together.
    #[test]
    fn niri_enumeration_is_name_sorted_and_registry_names_follow_the_sort() {
        // The fixture serves eDP-1 FIRST — the opposite of what the real socket does — so the
        // assertion below cannot be satisfied by the server's own ordering.
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs_line(&niri_ipc::live_two_outputs_reversed_line()),
        ]);
        let infos = niri::enumerate(fx.path()).expect("the reversed map enumerates");
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0].output_name, "HDMI-A-1");
        assert_eq!(infos[1].output_name, "eDP-1");
        assert_eq!(
            infos.iter().map(|o| o.registry_name).collect::<Vec<_>>(),
            vec![0, 1],
            "D7: registry_name is the index in name-sorted order"
        );
    }

    /// The D17 payload verbatim: `serial` is null for eDP-1 and a string for HDMI-A-1, and neither
    /// reaches the description.
    #[test]
    fn niri_enumeration_never_interpolates_serial_into_the_description() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
        ]);
        let infos = niri::enumerate(fx.path()).expect("the live map enumerates");
        let find = |name: &str| {
            infos
                .iter()
                .find(|o| o.output_name == name)
                .unwrap()
                .clone()
        };
        let hdmi = find("HDMI-A-1");
        let edp = find("eDP-1");
        assert_eq!(hdmi.description, "LG Electronics - LG FULL HD");
        // The one whose serial is null must not produce a blank, a "null", or a dash.
        assert_eq!(edp.description, "Lenovo Group Limited - 0x40BA");
        for info in &infos {
            assert!(
                !info.description.contains("null"),
                "a null serial must never reach the description: {:?}",
                info.description
            );
        }
    }

    /// D8's three honesty constants, in one witness.
    #[test]
    fn niri_enumeration_is_honest_by_construction_on_version_and_mirroring() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
        ]);
        let infos = niri::enumerate(fx.path()).expect("the live map enumerates");
        for info in &infos {
            assert_eq!(info.bound_version, 0, "D8: no wl_output version is claimed");
            assert_eq!(info.mirror_of, None, "D8: mirroring is NEVER known here");
            assert_eq!(
                info.selector_quality,
                SelectorQuality::Stable,
                "D8: niri's IPC reports connector names"
            );
        }
    }

    /// The degrading description: a `model` that is absent entirely degrades to the make alone.
    #[test]
    fn niri_enumeration_degrades_the_description_when_model_is_absent() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::one_output_without_model()),
        ]);
        let infos = niri::enumerate(fx.path()).expect("the single-output map enumerates");
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].output_name, "DP-1");
        assert_eq!(infos[0].description, "Unknown Manufacturer");
        assert_eq!(infos[0].registry_name, 0);
    }

    /// A malformed `Outputs` value is an [`AdapterError`], never a panic and never a partial list.
    #[test]
    fn niri_enumeration_refuses_a_malformed_outputs_map() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::malformed_outputs()),
        ]);
        let err = niri::enumerate(fx.path()).expect_err("an array is not the map");
        assert!(matches!(err, AdapterError::Unavailable { .. }), "{err:?}");
        // …and the same for a well-formed frame that refused the request outright.
        let fx = fixture(&[Rule::version("v"), Rule::outputs_refused_err()]);
        let err = niri::enumerate(fx.path()).expect_err("an Err frame is a refusal");
        assert!(matches!(err, AdapterError::InvalidMatrix { .. }), "{err:?}");
    }

    /// The `{"Outputs":null}` byte form is what goes out, asserted on the fixture's own record.
    #[test]
    fn niri_the_enumeration_sends_the_json_form_and_not_the_rust_ism() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
        ]);
        let _ = niri::enumerate(fx.path()).expect("enumerate");
        let sent = fx.requests();
        assert!(
            sent.iter().any(|l| l.contains(r#"{"Outputs":null}"#)),
            "the fixture received {sent:?}"
        );
    }

    /// D6: a change in the live set is OBSERVED at the enumeration, because there is no
    /// `EventStream` to subscribe to.
    ///
    /// 🔴 **THE EVENT IS READ THROUGH THE PRIVATE `events()` TASK 3 WILL PROMOTE TO THE TRAIT
    /// METHOD**, so this witness uses `super::` rather than the public trait. That is deliberate:
    /// the sender half ships here, the receiver half ships with the impl, and a witness that only
    /// exercised the sender could not tell a live channel from a drop.
    #[test]
    fn niri_a_topology_change_is_reported_as_an_outputs_changed_event() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
        ]);
        let mut backend = NiriBackend::new(fx.path());
        let rx = backend
            .events_rx
            .take()
            .expect("a fresh backend holds a receiver");
        backend.refresh().expect("the first enumeration");
        match rx.try_recv() {
            Ok(BackendEvent::OutputsChanged(list)) => assert_eq!(list.len(), 2),
            other => panic!("the first enumeration reports the live set: {other:?}"),
        }
        // …and an unchanged set reports nothing: the event names a CHANGE, not every tick.
        backend.refresh().expect("the second enumeration");
        assert!(
            rx.try_recv().is_err(),
            "an unchanged enumeration must not re-fire the event"
        );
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

    /// 🔴 **LIFECYCLE-4: THE TRAIT METHOD SENDS ONE `{"Reset":null}` PER LIVE OUTPUT AND REPORTS
    /// `true`.**
    ///
    /// D20/BACKEND-6: the restore is one `Reset` per live output, never an omission — an output
    /// that were merely skipped would keep whatever the last frame wrote. The fixture serves TWO
    /// live outputs, so the witness asserts BOTH names on the recorded bytes; a method that
    /// returned `true` without resetting (mutation M3) finds zero `Reset` requests and goes red.
    #[test]
    fn niri_destroy_ctm_manager_resets_every_live_output_and_reports_true() {
        let fx = fixture(&[
            Rule::version("v"),
            Rule::outputs(niri_ipc::live_two_outputs()),
            Rule::output_config_changed(),
        ]);
        let mut be = NiriBackend::new(fx.path());

        assert!(
            be.destroy_ctm_manager(),
            "a backend whose manager exists must report the restore"
        );

        let sent = fx.requests();
        let resets: Vec<&String> = sent
            .iter()
            .filter(|l| l.contains(r#""Reset":null"#))
            .collect();
        assert_eq!(
            resets.len(),
            2,
            "one `Reset` per live output, never an omission; the fixture received {sent:?}"
        );
        for name in ["eDP-1", "HDMI-A-1"] {
            let needle = format!(r#""output":"{name}""#);
            assert!(
                resets.iter().any(|l| l.contains(&needle)),
                "output {name} must receive its own `Reset`: {sent:?}"
            );
        }
    }
}

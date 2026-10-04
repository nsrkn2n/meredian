//! BACKEND-6 / BACKEND-14 — a `CtmBackend` that records instead of writing.
//!
//! It records the ORDERED list of `(output registry name, quantised payload)` pairs per commit,
//! not merely a count, so a test can assert both the per-frame output COUNT **and** that a
//! mirrored pair received identical matrices. `mirror_of` exists so the mirrored-pair topology is
//! expressible at all: two `wl_output`s sharing a connector are two globals with different
//! registry names, and a fake that only holds names cannot tell that case from two independent
//! monitors.
//!
//! Deliberately NOT gated on any feature: 02-06's reconciler tests need it under **every**
//! combination, and gating it would break the very tests BACKEND-14 is verified by. The
//! declaration in `src/adapters/mod.rs` is therefore ungated, and the plan that owns this file
//! does not get to change that.
//!
//! # ⚠️ `apply` here DEFERS the commit; the real adapter does not
//!
//! `CtmBackend` has no `commit` method — `apply` is what carries the write, and
//! `HyprlandBackend::apply` issues N × `set_ctm_for_output` followed by exactly one `commit`
//! itself. This fake splits that into two steps so a test can inspect the writes `apply` produced
//! *before* a commit exists:
//!
//! * `apply` records the frames it was handed and stages a `pending` write list;
//! * [`FakeBackend::flush`] turns `pending` into one [`FakeCommit`].
//!
//! That asymmetry is a property of the *test seam*, not a difference in contract, and it has one
//! consequence a caller must respect: **two `apply` calls with no `flush` between them collapse
//! into one commit.** A test that reconciles a whole sequence and flushes once at the end records
//! exactly ONE commit and would therefore make any "no redundant commit" assertion vacuous. The
//! fade test in `src/reconcile.rs` flushes after every frame *and* asserts the commit count, which
//! is what closes that hole.
//!
//! # What `verify` means here
//!
//! [`CtmBackend::verify`] is a **behavioural read-back** (P-5): `false` is the honest answer for
//! any adapter that has not observed the compositor. This fake's `verify` answers from **its own
//! record** — "was I told to write exactly this payload for every output" — which is a self-check,
//! never a compositor observation. It exists so the seam is exercisable in this crate; it is not
//! evidence that a real compositor holds the matrix.

use std::sync::mpsc::{channel, Receiver, Sender};

use crate::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, SelectorQuality, S24_8,
};
use crate::core::engine::Frame;
use crate::core::mat3::{ColorDomain, Mat3};

/// The first registry name a [`FakeBackend::mirrored`] fixture hands out.
///
/// Chosen non-zero and non-adjacent to anything real so a test can never confuse a fake name for
/// a `wl_registry` global name it observed live.
pub const FIRST_FAKE_REGISTRY_NAME: u32 = 10;

/// `mirror_of: Some(id)` marks this output as mirroring the named one.
///
/// ⚠️ This is **TEST TOPOLOGY**, not a claim about the protocol. `wl_output` exposes no mirror
/// relationship, and meredian discovers mirroring from `hyprctl monitors -j` (Phase 6 owns the
/// selector work). Here it only shapes the fixture — and
/// [`crate::backend::OutputInfo`] deliberately has no `mirror_of` field for exactly that reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeOutput {
    /// The `wl_registry` global name this output is addressed by, standing in for a live one.
    pub id: u32,
    /// The `id` of the output this one mirrors, if any.
    pub mirror_of: Option<u32>,
}

/// One `commit`'s worth of writes: the ordered `(output, payload)` pairs.
///
/// Ascending `output` order is guaranteed by construction — [`FakeBackend`] stages the list from
/// its ascending-keyed `OutputInfo` vector — so a test can index into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeCommit {
    pub writes: Vec<(u32, [i32; 9])>,
}

/// A `CtmBackend` that records what it was asked to write and never touches a socket.
///
/// Fields are private so a test cannot mutate the record behind the type's back; the accessors
/// below are the only way in, and each one is named for the question it answers.
pub struct FakeBackend {
    /// Ascending registry name — the order every recorded write list is built in.
    outputs: Vec<OutputInfo>,
    /// The fixture topology, kept so `mirror_of` is observable after construction. The display
    /// names live on `outputs[i].output_name`, index-aligned with this, so there is no second copy.
    topology: Vec<FakeOutput>,
    /// One entry per `commit`, in order. This is the whole point of the type.
    commits: Vec<FakeCommit>,
    /// Payloads `apply` was asked for, before any commit — lets a test tell "apply was called and
    /// wrote nothing" from "apply was never called", which BACKEND-8's blocked case needs.
    applies: Vec<Frame>,
    /// Staged writes, awaiting `flush`. `None` means "no `apply` since the last commit".
    pending: Option<Vec<(u32, [i32; 9])>>,
    fail_next_apply: bool,
    capability: ProbeResult,
    events_rx: Option<Receiver<BackendEvent>>,
    events_tx: Sender<BackendEvent>,
}

impl FakeBackend {
    /// A backend over the given topology, in the given order.
    ///
    /// # Panics
    /// If two `FakeOutput`s share an `id`, or an `mirror_of` names an id that is not in the list.
    /// Both are fixture-authoring mistakes that would otherwise make a mirrored-pair assertion
    /// quietly meaningless.
    pub fn new(outputs: Vec<FakeOutput>) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        for o in &outputs {
            assert!(seen.insert(o.id), "duplicate FakeOutput id {}", o.id);
        }
        for o in &outputs {
            if let Some(m) = o.mirror_of {
                assert!(seen.contains(&m), "FakeOutput {} mirrors unknown id {m}", o.id);
            }
        }
        let names = outputs.iter().map(|o| format!("fake-{}", o.id)).collect();
        Self::with_names(outputs, names)
    }

    /// The convenience the mirrored-pair test wants: a topology given as
    /// `(connector name, mirrored output's name)`.
    ///
    /// Registry names are assigned by position from [`FIRST_FAKE_REGISTRY_NAME`], so the resulting
    /// order is ascending and the `mirror_of` references resolve to real ids.
    ///
    /// # Panics
    /// If a `Some(..)` name is not itself one of the listed names.
    pub fn mirrored(ids: &[(&str, Option<&str>)]) -> Self {
        let id_of = |name: &str| -> Option<u32> {
            ids.iter()
                .position(|(n, _)| *n == name)
                .map(|i| i as u32 + FIRST_FAKE_REGISTRY_NAME)
        };
        let outputs = ids
            .iter()
            .enumerate()
            .map(|(i, (_, mirror))| FakeOutput {
                id: i as u32 + FIRST_FAKE_REGISTRY_NAME,
                mirror_of: mirror.map(|m| {
                    id_of(m).unwrap_or_else(|| panic!("mirrored(): no output named {m:?} in this fixture"))
                }),
            })
            .collect();
        let names = ids.iter().map(|(n, _)| (*n).to_string()).collect();
        Self::with_names(outputs, names)
    }

    fn with_names(outputs: Vec<FakeOutput>, names: Vec<String>) -> Self {
        assert_eq!(outputs.len(), names.len());
        let infos = outputs
            .iter()
            .zip(&names)
            .map(|(o, n)| OutputInfo {
                registry_name: o.id,
                bound_version: 4,
                output_name: n.clone(),
                description: format!("meredian fake output {}", n),
                // `Stable`, never `Index`: a fake claiming a weaker identity would make unrelated
                // selector tests lie, and Phase 6 owns the weaker cases.
                selector_quality: SelectorQuality::Stable,
            })
            .collect();
        let (events_tx, events_rx) = channel();
        Self {
            outputs: infos,
            topology: outputs,
            commits: Vec::new(),
            applies: Vec::new(),
            pending: None,
            fail_next_apply: false,
            capability: ProbeResult::Present,
            events_rx: Some(events_rx),
            events_tx,
        }
    }

    /// Make the **next** `apply` fail, then behave normally again.
    pub fn fail_next_apply(&mut self) -> &mut Self {
        self.fail_next_apply = true;
        self
    }

    /// Report something other than `ProbeResult::Present` from [`CtmBackend::probe`].
    pub fn set_capability(&mut self, capability: ProbeResult) -> &mut Self {
        self.capability = capability;
        self
    }

    /// Turn staged writes into one [`FakeCommit`]. A no-op when nothing is staged.
    pub fn flush(&mut self) {
        if let Some(writes) = self.pending.take() {
            self.commits.push(FakeCommit { writes });
        }
    }

    /// Every commit so far, in order.
    pub fn commits(&self) -> &[FakeCommit] {
        &self.commits
    }

    /// Every `Frame` handed to `apply`, in order — including one whose commit was never flushed,
    /// and **excluding** one `apply` refused.
    pub fn applies(&self) -> &[Frame] {
        &self.applies
    }

    /// Writes staged by the most recent successful `apply` and not yet flushed.
    pub fn pending_writes(&self) -> Option<&[(u32, [i32; 9])]> {
        self.pending.as_deref()
    }

    /// The fixture topology, in the order it was given.
    pub fn topology(&self) -> &[FakeOutput] {
        &self.topology
    }

    /// The display name for a registry name, if this backend has one.
    pub fn name(&self, id: u32) -> Option<&str> {
        self.outputs
            .iter()
            .find(|o| o.registry_name == id)
            .map(|o| o.output_name.as_str())
    }

    /// The output mirroring `id`, if the fixture says one does.
    pub fn mirror_of(&self, id: u32) -> Option<u32> {
        self.topology.iter().find(|o| o.id == id).and_then(|o| o.mirror_of)
    }

    /// Emit a [`BackendEvent`] into the stream [`CtmBackend::events`] hands out.
    pub fn push_event(&self, event: BackendEvent) {
        let _ = self.events_tx.send(event);
    }
}

impl CtmBackend for FakeBackend {
    fn probe(&mut self) -> ProbeResult {
        self.capability.clone()
    }

    fn outputs(&self) -> &[OutputInfo] {
        &self.outputs
    }

    /// Follows the adapter's contract exactly, because a fake that behaves differently from the
    /// real thing tests nothing.
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        if self.fail_next_apply {
            self.fail_next_apply = false;
            return Err(AdapterError::Unavailable { detail: "fake".into() });
        }
        // P-11 / CORE-1, honoured exactly as `HyprlandBackend::apply` honours it: the CTM
        // protocol is linear-RGB, so a `GammaEncoded` frame is REFUSED, never reinterpreted.
        if frame.domain != ColorDomain::LinearLight {
            return Err(AdapterError::UnsupportedDomain { got: frame.domain });
        }
        self.applies.push(*frame);
        let payload = S24_8.encode(&frame.matrix);
        // BACKEND-6, in the fake too: EVERY live output, in ascending registry-name order — not
        // just the changed ones, and not one per mirror group. `destroy` resets any output not
        // set in a frame, so omitting one inside a committed frame would reset it.
        self.pending = Some(self.outputs.iter().map(|o| (o.registry_name, payload)).collect());
        Ok(())
    }

    fn events(&mut self) -> Receiver<BackendEvent> {
        match self.events_rx.take() {
            Some(rx) => rx,
            None => {
                // Same rule as `HyprlandBackend::events`: a second caller asked for a new stream,
                // so it gets a fresh channel and the events queued in the gap are dropped rather
                // than replayed.
                let (tx, rx) = channel();
                self.events_tx = tx;
                rx
            }
        }
    }

    /// Answers from **this fake's own record**, never from a compositor.
    ///
    /// `true` means "every live output was told to write exactly the probe's quantised payload",
    /// which is a self-check. No adapter in this crate returns `true` after observing a real
    /// compositor, and this one cannot observe one at all.
    fn verify(&mut self, probe: &Frame) -> bool {
        self.flush();
        let want = S24_8.encode(&probe.matrix);
        self.commits.last().is_some_and(|c| {
            !c.writes.is_empty() && c.writes.len() == self.outputs.len() && c.writes.iter().all(|(_, w)| *w == want)
        })
    }
}

/// A linear-light frame wrapping `matrix`. `progress` is the caller's; nothing in this module
/// reads it.
pub fn linear(matrix: Mat3) -> Frame {
    Frame { matrix, domain: ColorDomain::LinearLight, progress: 1.0 }
}

// ---------------------------------------------------------------------------
// Nothing below is protocol, clock, or I/O related, and that is CHECKED rather than asserted.
// Two greps over this file must each print 0:
//
//   * the `std::process` process-spawn constructor, counted over the whole file -> 0
//   * `use` lines naming the protocol crate family, matched only at the start of a `use`
//     line rather than anywhere in the file -> 0
//
// ⚠️ Neither search token is spelled in this note, and that is the point: 02-04's D10.2 recorded
// a gate that counted FIVE hits, every one of them the plan's own prose explaining the gate.
// Anchoring the second check to the start of a `use` line is what keeps it honest; the first has
// no line form to anchor on, so omitting the token here is what keeps IT honest. Do not
// "improve" this comment by naming what is being searched for.
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn _protocol_freedom_is_structural_here() -> Box<dyn CtMarshal> {
    Box::new(S24_8)
}
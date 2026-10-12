//! BACKEND-6 / BACKEND-14 — a `CtmBackend` that records instead of writing.
//!
//! It records the ORDERED list of `(output registry name, quantised payload)` pairs per commit,
//! not merely a count, so a test can assert both the per-frame output COUNT **and** that a
//! mirrored pair received identical matrices. 🔴 06-06 / OUTPUTS-1: the payload is **per output**
//! — a selected output records the frame's payload and the complement records IDENTITY — which is
//! what makes the selection witnesses possible. `mirror_of` exists so the mirrored-pair topology is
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
//! `CtmBackend` has no `commit` method — `apply_selection` (and its all-selected case `apply`) is
//! what carries the write, and `HyprlandBackend::apply_selection` issues N × `set_ctm_for_output`
//! followed by exactly one `commit` itself. This fake splits that into two steps so a test can
//! inspect the writes `apply_selection` produced *before* a commit exists:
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

use std::sync::mpsc::{Receiver, Sender, channel};

use crate::backend::{
    AdapterError, BackendEvent, CtMarshal, CtmBackend, OutputInfo, ProbeResult, S24_8,
    SelectorQuality,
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
/// relationship, and meredian discovers mirroring from `hyprctl monitors -j` through an
/// INJECTED topology source (`crate::topology::OutputTopology`, plan 06-03) — which is also
/// where `OutputInfo::mirror_of` is now filled from, so the field is real and this fixture's
/// own copy deliberately is not propagated onto it. Here it only shapes the fixture: two
/// `wl_output`s sharing a connector are two globals with different registry names, and a fake
/// that only holds names cannot tell that case from two independent monitors.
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
                assert!(
                    seen.contains(&m),
                    "FakeOutput {} mirrors unknown id {m}",
                    o.id
                );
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
                    id_of(m).unwrap_or_else(|| {
                        panic!("mirrored(): no output named {m:?} in this fixture")
                    })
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
                // `None` — this fake models a compositor with no mirror report at all, and
                // inventing one here would put a fabricated clone group into every test that
                // never asked about mirrors. 06-03 drives mirroring through an injected
                // topology instead, which is the point of the seam.
                mirror_of: None,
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

    /// Add an output, as a hotplug would.
    ///
    /// # Panics
    /// If `o.id` is not strictly greater than every existing id. Appending keeps the ascending
    /// registry-name order that every recorded write list depends on, and a fixture that broke that
    /// order would make an index-based assertion meaningless.
    pub fn add_output(&mut self, o: FakeOutput) -> &mut Self {
        assert!(
            self.outputs
                .last()
                .is_none_or(|last| last.registry_name < o.id),
            "add_output must keep ids ascending; {} does not follow {}",
            o.id,
            self.outputs.last().map(|l| l.registry_name).unwrap_or(0)
        );
        let mirror_ok = o
            .mirror_of
            .is_none_or(|m| self.outputs.iter().any(|e| e.registry_name == m) || m == o.id);
        assert!(
            mirror_ok,
            "add_output: {} mirrors unknown id {:?}",
            o.id, o.mirror_of
        );
        let name = format!("fake-{}", o.id);
        self.outputs.push(OutputInfo {
            registry_name: o.id,
            bound_version: 4,
            output_name: name.clone(),
            description: format!("meredian fake output {name}"),
            selector_quality: SelectorQuality::Stable,
            mirror_of: None,
        });
        self.topology.push(o);
        self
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
        self.topology
            .iter()
            .find(|o| o.id == id)
            .and_then(|o| o.mirror_of)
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
    /// real thing tests nothing: the selected outputs receive the frame's payload and every other
    /// live output receives IDENTITY, in one staged commit.
    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError> {
        if self.fail_next_apply {
            self.fail_next_apply = false;
            return Err(AdapterError::Unavailable {
                detail: "fake".into(),
            });
        }
        // P-11 / CORE-1, honoured exactly as `HyprlandBackend::apply_selection` honours it: the
        // CTM protocol is linear-RGB, so a `GammaEncoded` frame is REFUSED, never reinterpreted.
        if frame.domain != ColorDomain::LinearLight {
            return Err(AdapterError::UnsupportedDomain { got: frame.domain });
        }
        self.applies.push(*frame);
        let payload = S24_8.encode(&frame.matrix);
        let identity = S24_8.encode(&Mat3::IDENTITY);
        // BACKEND-6, in the fake too: EVERY live output, in ascending registry-name order — not
        // just the changed ones, and not one per mirror group. `destroy` resets any output not
        // set in a frame, so omitting one inside a committed frame would reset it. The SELECTION
        // decides each output's payload: the complement is written identity, never omitted.
        self.pending = Some(
            self.outputs
                .iter()
                .map(|o| {
                    (
                        o.registry_name,
                        if selected.contains(&o.registry_name) {
                            payload
                        } else {
                            identity
                        },
                    )
                })
                .collect(),
        );
        Ok(())
    }

    /// The named all-selected case: [`Self::apply_selection`] with every live output.
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError> {
        let all: Vec<u32> = self.outputs.iter().map(|o| o.registry_name).collect();
        self.apply_selection(frame, &all)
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
            !c.writes.is_empty()
                && c.writes.len() == self.outputs.len()
                && c.writes.iter().all(|(_, w)| *w == want)
        })
    }
}

/// A linear-light frame wrapping `matrix`. `progress` is the caller's; nothing in this module
/// reads it.
pub fn linear(matrix: Mat3) -> Frame {
    Frame {
        matrix,
        domain: ColorDomain::LinearLight,
        progress: 1.0,
    }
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::mat3::Mat3;
    use crate::reconcile::Reconciler;

    // ⚠️ PREFIX. Every test here is `fake_backend_` so the roadmap's exit-gate filter
    // `cargo test fake_backend` selects them verbatim. (The roadmap's other filter,
    // `cargo test adapter::wl_fixed`, presumes a module layout this phase superseded;
    // `cargo test s24_8` is the working equivalent, a substitution 02-02 already recorded.)

    /// A matrix that is **ASYMMETRIC**, non-diagonal, and all-non-negative.
    ///
    /// ⚠️⚠️ This is load-bearing and the reason is a trap this project has already fallen into.
    /// 02-03's M2 survived because a **diagonal is invariant under transposition**, so a
    /// row-major/column-major test built only on diagonals cannot fail. The same fact applies here:
    /// `Diagonal::identity` is 1.0 at 0/4/8 and 0 elsewhere, and any such matrix transposes to
    /// itself — so a mirrored-pair test asserting "the two payloads are identical" would pass
    /// identically for a correct implementation and for one that wrote a transposed matrix.
    ///
    /// This matrix has `c[0][1] = 0.10 != 0.05 = c[1][0]`, `c[0][2] = 0.20 != 0.15 = c[2][0]`
    /// and `c[1][2] = 0.30 != 0.25 = c[2][1]`, and
    /// `fake_backend_the_mirrored_pair_fixture_is_not_transposition_invariant` pins that as a
    /// property of the fixture rather than a hope.
    const ASYMMETRIC: Mat3 = Mat3 {
        c: [1.0, 0.10, 0.20, 0.05, 0.90, 0.30, 0.15, 0.25, 0.80],
    };

    /// The exact payload `ASYMMETRIC` must encode to. Written as literals, not recomputed:
    /// `0.10 * 256 = 25.6 -> 25`, `0.20 * 256 = 51.2 -> 51`, `0.05 * 256 = 12.8 -> 12`,
    /// `0.30 * 256 = 76.8 -> 76`, `0.15 * 256 = 38.4 -> 38`, `0.25 * 256 = 64.0 -> 64`.
    const ASYMMETRIC_WIRE: [i32; 9] = [256, 25, 51, 12, 230, 76, 38, 64, 204];

    /// The identity payload on the wire — the complement's payload under the selection seam.
    const IDENTITY_WIRE: [i32; 9] = [256, 0, 0, 0, 256, 0, 0, 0, 256];

    fn transpose(m: Mat3) -> Mat3 {
        Mat3 {
            c: [
                m.c[0], m.c[3], m.c[6], m.c[1], m.c[4], m.c[7], m.c[2], m.c[5], m.c[8],
            ],
        }
    }

    /// The BACKEND-6 fixture: three live outputs, `DP-2` mirroring `DP-1`, plus the identity
    /// payload every "absent => identity" claim needs.
    fn mirrored_trio() -> FakeBackend {
        FakeBackend::mirrored(&[("DP-1", None), ("HDMI-A-1", None), ("DP-2", Some("DP-1"))])
    }

    // -- BACKEND-6's named case ---------------------------------------------------------

    /// **BACKEND-6, verbatim: "A `FakeBackend` regression test asserts the per-frame output count,
    /// including the mirrored-pair case."**
    #[test]
    fn fake_backend_writes_every_live_output_including_the_mirrored_pair() {
        let mut be = mirrored_trio();
        // Drive it through the reconciler so this is the real path, not a hand-made `apply`.
        let mut r = Reconciler::s24_8();
        let frame = linear(ASYMMETRIC);

        assert_eq!(r.reconcile(&mut be, &frame, &[10, 11, 12]).unwrap(), 3);
        be.flush();

        // 1. exactly one commit
        assert_eq!(be.commits().len(), 1);

        // 2. THREE writes — the per-frame output count BACKEND-6 requires, mirrors INCLUDED.
        //    A collapsed mirrored pair would make this 2, which is the whole regression.
        let commit = &be.commits()[0];
        assert_eq!(
            commit.writes.len(),
            3,
            "BACKEND-6: every live output is written, not one per connector"
        );

        // 3. ascending registry-name order, so a test can index into the record
        assert_eq!(
            commit.writes.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![10, 11, 12]
        );
        let names: Vec<&str> = commit
            .writes
            .iter()
            .map(|(id, _)| be.name(*id).unwrap())
            .collect();
        assert_eq!(names, vec!["DP-1", "HDMI-A-1", "DP-2"]);

        // 4. the mirrored pair received BYTE-IDENTICAL payloads
        let (dp1_id, dp2_id) = (be.topology()[0].id, be.topology()[2].id);
        assert_eq!(
            be.mirror_of(dp2_id),
            Some(dp1_id),
            "the fixture must actually express the mirror"
        );
        let dp1 = commit.writes.iter().find(|(id, _)| *id == dp1_id).unwrap();
        let dp2 = commit.writes.iter().find(|(id, _)| *id == dp2_id).unwrap();
        assert_eq!(
            dp1.1, dp2.1,
            "the mirrored pair must receive identical matrices"
        );

        // 5. all three are equal, because the adapter has ONE `Frame` and Phase 2 has no per-output
        //    matrix at all. That is STRUCTURAL, and the test's value is catching an implementation
        //    that wrongly collapsed the pair into one write — which is assertion 2, not 5.
        assert!(commit.writes.iter().all(|(_, w)| *w == dp1.1));

        // …and the payload is the ASYMMETRIC one, so "identical" is a fact about the write and not
        // an artefact of a symmetric fixture.
        assert_eq!(dp1.1, ASYMMETRIC_WIRE);
        assert_eq!(dp1.1, S24_8.encode(&ASYMMETRIC));
    }

    /// The fixture's own falsifiability, asserted as a property of the fixture.
    ///
    /// Without this, the mirrored-pair test's "identical payloads" assertion could be satisfied by
    /// an implementation that wrote a **transposed** matrix — because a diagonal (and only a
    /// diagonal among the shapes the tint model produces) transposes to itself. That is 02-03's M2,
    /// and it is why `ASYMMETRIC` is not a diagonal.
    #[test]
    fn fake_backend_the_mirrored_pair_fixture_is_not_transposition_invariant() {
        // Positivity first: the codec CLAMPS negatives to 0, which would make the transpose
        // comparison meaningless if any coefficient were negative.
        assert!(
            ASYMMETRIC.c.iter().all(|v| *v >= 0.0),
            "the encoder clamps, so the fixture must be non-negative"
        );
        for i in 0..3usize {
            for j in (i + 1)..3usize {
                assert_ne!(
                    ASYMMETRIC.c[i * 3 + j],
                    ASYMMETRIC.c[j * 3 + i],
                    "coefficient ({i},{j}) must differ from ({j},{i}) or the fixture is transposition-invariant"
                );
            }
        }
        // The decisive one: the transpose encodes DIFFERENTLY, so a transposing implementation is
        // detectable from the recorded payload alone.
        assert_ne!(
            S24_8.encode(&ASYMMETRIC),
            S24_8.encode(&transpose(ASYMMETRIC)),
            "if these were equal the mirrored-pair assertion could not distinguish a transposed write"
        );
        // And the literals the main test asserts are the ones the production encoder produces.
        assert_eq!(S24_8.encode(&ASYMMETRIC), ASYMMETRIC_WIRE);
        assert!(
            !QuantizedIdentity::of(&ASYMMETRIC).0,
            "the fixture must not be the identity CTM"
        );
    }

    /// Small local alias so the fixture test above does not import the reconciler's newtype just to
    /// say "this is not identity" — and so the statement goes through the SAME encoder.
    struct QuantizedIdentity;
    impl QuantizedIdentity {
        fn of(m: &Mat3) -> (bool, [i32; 9]) {
            let wire = S24_8.encode(m);
            (wire == [256, 0, 0, 0, 256, 0, 0, 0, 256], wire)
        }
    }

    /// The case that gives BACKEND-6's invariant teeth: an output added AFTER the first commit is
    /// written on the next frame.
    #[test]
    fn fake_backend_writes_an_output_added_after_the_first_commit() {
        let mut be = FakeBackend::mirrored(&[("DP-1", None)]);
        let mut r = Reconciler::s24_8();
        let frame = linear(ASYMMETRIC);

        assert_eq!(r.reconcile(&mut be, &frame, &[10]).unwrap(), 1);
        be.flush();
        assert_eq!(be.commits()[0].writes.len(), 1);

        // A hotplug. The new output has never been written, so the compositor is still holding it
        // at identity — an adapter that skipped "unchanged" outputs would leave it wrong.
        be.add_output(FakeOutput {
            id: 12,
            mirror_of: Some(10),
        });
        r.invalidate();
        assert_eq!(
            r.reconcile(&mut be, &frame, &[10, 12]).unwrap(),
            2,
            "the new output is counted"
        );
        be.flush();

        assert_eq!(be.commits().len(), 2);
        let commit = &be.commits()[1];
        assert_eq!(
            commit.writes.len(),
            2,
            "the new output IS written, not just counted"
        );
        assert_eq!(
            commit.writes.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![10, 12]
        );
        assert_eq!(commit.writes[1].1, ASYMMETRIC_WIRE);
        assert!(commit.writes.iter().all(|(_, w)| *w == ASYMMETRIC_WIRE));
    }

    /// "Absent ⇒ identity" is expressed as a **MATRIX**, never as a skip — and a fake that returned
    /// zero writes for identity would let a real adapter get BACKEND-6 wrong with nothing failing.
    #[test]
    fn fake_backend_writes_every_output_for_the_identity_matrix() {
        let mut be = mirrored_trio();
        let mut r = Reconciler::s24_8();
        let identity = linear(Mat3::IDENTITY);

        assert_eq!(
            r.reconcile(&mut be, &identity, &[10, 11, 12]).unwrap(),
            3,
            "identity is a WRITE, not a no-op"
        );
        be.flush();

        assert_eq!(be.commits().len(), 1);
        let commit = &be.commits()[0];
        assert_eq!(
            commit.writes.len(),
            3,
            "three outputs means three writes even at identity"
        );
        assert!(
            commit
                .writes
                .iter()
                .all(|(_, w)| *w == [256, 0, 0, 0, 256, 0, 0, 0, 256]),
            "and they carry the identity payload: {commit:?}"
        );

        // And the converse, so the pair cannot be satisfied by "always skip identity":
        assert_eq!(
            r.reconcile(&mut be, &linear(ASYMMETRIC), &[10, 11, 12])
                .unwrap(),
            3,
            "a non-identity frame after identity is a change"
        );
        be.flush();
        assert_eq!(be.commits().len(), 2);
        assert_ne!(
            be.commits()[1].writes[0].1,
            [256, 0, 0, 0, 256, 0, 0, 0, 256]
        );
    }

    /// 🔴 **06-06 / OUTPUTS-1: the fake records the SELECTION's complement as IDENTITY.**
    ///
    /// A narrow selection over the mirrored trio: the selected output stages the frame's payload,
    /// every other live output stages identity — WRITTEN, never omitted, which is what makes the
    /// staged commit a faithful model of the adapter's per-output write.
    #[test]
    fn fake_backend_records_the_identity_complement() {
        let mut be = mirrored_trio();
        let frame = linear(ASYMMETRIC);
        be.apply_selection(&frame, &[10])
            .expect("the fake does not refuse unless told to");
        be.flush();

        assert_eq!(
            be.applies().len(),
            1,
            "the frame WAS handed to apply_selection"
        );
        assert_eq!(
            be.commits()[0].writes,
            vec![
                (10, ASYMMETRIC_WIRE),
                (11, IDENTITY_WIRE),
                (12, IDENTITY_WIRE)
            ],
            "the selected output carries the target; every other live output carries identity"
        );

        // The converse, so the fixture cannot be satisfied by "always write identity": selecting
        // the mirrored partner instead flips which output carries the target.
        be.apply_selection(&frame, &[12])
            .expect("apply_selection again");
        be.flush();
        assert_eq!(
            be.commits()[1].writes,
            vec![
                (10, IDENTITY_WIRE),
                (11, IDENTITY_WIRE),
                (12, ASYMMETRIC_WIRE)
            ],
            "the payloads follow the selection, not the enumeration"
        );
    }

    // -- the recording, which is the point of the type -----------------------------------

    /// BACKEND-8's blocked case needs to tell "apply was called and wrote nothing" from "apply was
    /// never called". This is the "called but not yet committed" answer.
    #[test]
    fn fake_backend_records_the_applied_frame_even_when_no_commit_follows() {
        let mut be = mirrored_trio();
        let frame = linear(ASYMMETRIC);
        be.apply(&frame)
            .expect("the fake does not refuse unless told to");

        assert_eq!(be.applies().len(), 1, "the frame WAS handed to apply");
        assert_eq!(be.applies()[0].matrix, ASYMMETRIC);
        assert!(be.commits().is_empty(), "no commit has been flushed");
        let pending = be.pending_writes().expect("the writes are staged");
        assert_eq!(pending.len(), 3);
        assert!(pending.iter().all(|(_, w)| *w == ASYMMETRIC_WIRE));

        // Flushing is what turns staged writes into a commit — and flushing twice records nothing
        // extra, because `pending` is taken.
        be.flush();
        assert_eq!(be.commits().len(), 1);
        be.flush();
        assert_eq!(
            be.commits().len(),
            1,
            "a second flush with nothing staged is a no-op"
        );
        assert!(be.pending_writes().is_none());
        assert_eq!(
            be.applies().len(),
            1,
            "and flushing does not re-record the apply"
        );
    }

    #[test]
    fn fake_backend_refuses_a_gamma_encoded_frame() {
        // P-11, honoured exactly as the real adapter honours it. If the fake did NOT refuse, every
        // reconciler test built on it would be testing a backend that silently reinterprets colour.
        let mut be = mirrored_trio();
        let gamma = Frame {
            matrix: ASYMMETRIC,
            domain: ColorDomain::GammaEncoded,
            progress: 1.0,
        };
        let err = be
            .apply(&gamma)
            .expect_err("a GammaEncoded frame must be refused");

        match err {
            AdapterError::UnsupportedDomain { got } => assert_eq!(got, ColorDomain::GammaEncoded),
            other => panic!("wrong variant: {other:?}"),
        }
        assert!(
            be.applies().is_empty(),
            "a refused frame is NOT recorded as applied"
        );
        assert!(be.commits().is_empty());
        assert!(
            be.pending_writes().is_none(),
            "and nothing is staged for a commit"
        );

        // The same frame in the right domain IS accepted, so the refusal is the domain and not a
        // blanket failure.
        assert!(be.apply(&linear(ASYMMETRIC)).is_ok());
        assert_eq!(be.applies().len(), 1);
    }

    #[test]
    fn fake_backend_reports_a_failed_apply_without_recording_a_commit() {
        let mut be = mirrored_trio();
        be.fail_next_apply();
        let frame = linear(ASYMMETRIC);

        let err = be
            .apply(&frame)
            .expect_err("the faked failure must surface");
        match err {
            AdapterError::Unavailable { ref detail } => assert_eq!(detail, "fake"),
            other => panic!("wrong variant: {other:?}"),
        }
        assert!(
            be.applies().is_empty(),
            "a failed apply is not an applied frame"
        );
        assert!(be.commits().is_empty(), "and produces no commit");
        assert!(be.pending_writes().is_none(), "and stages nothing");

        // `fail_next_apply` means NEXT, not always — so the suite cannot accidentally build a
        // world in which the fake always fails.
        be.apply(&frame).expect("the second apply must succeed");
        be.flush();
        assert_eq!(be.applies().len(), 1);
        assert_eq!(be.commits().len(), 1);
        assert_eq!(be.commits()[0].writes.len(), 3);
    }

    /// `verify` answers from the fake's OWN record. This is a self-check, not a compositor
    /// read-back — the doc on `CtmBackend::verify` explains why that distinction matters (P-5).
    #[test]
    fn fake_backend_verify_answers_from_recorded_state() {
        let mut be = mirrored_trio();
        let frame = linear(ASYMMETRIC);

        // Nothing recorded yet -> `false`. P-5's "applied, not verifiable" answer.
        assert!(
            !be.verify(&frame),
            "nothing was written, so nothing can be verified"
        );

        be.apply(&frame).expect("apply");
        assert!(
            be.verify(&frame),
            "every live output was told to write exactly this payload"
        );
        assert!(
            !be.verify(&linear(Mat3::diagonal(1.0, 0.7, 0.45))),
            "a different payload is not what was written"
        );
        assert!(!be.verify(&linear(Mat3::IDENTITY)));

        // A backend with no live outputs has nothing to have written, so it can never verify.
        let mut empty = FakeBackend::new(vec![]);
        assert!(
            !empty.verify(&frame),
            "no outputs means no writes means no verification"
        );
    }

    #[test]
    fn fake_backend_probe_reports_the_configured_capability_and_streams_events() {
        use crate::backend::ProbeResult;

        let mut be = mirrored_trio();
        assert_eq!(
            be.probe(),
            ProbeResult::Present,
            "the default is a usable backend"
        );

        let disabled = ProbeResult::PresentButDisabled {
            reason: "render:non_shader_cm == 3".into(),
            remediation: "hyprctl keyword render:non_shader_cm 1".into(),
        };
        be.set_capability(disabled.clone());
        assert_eq!(
            be.probe(),
            disabled,
            "Absent and PresentButDisabled are different answers"
        );

        // Events: the stream is handed out ONCE, and a second caller gets a fresh channel rather
        // than a panic — the same rule `HyprlandBackend::events` follows.
        be.push_event(BackendEvent::Conflict {
            holder: "hyprsunset".into(),
        });
        let rx = be.events();
        assert_eq!(
            rx.try_recv().ok(),
            Some(BackendEvent::Conflict {
                holder: "hyprsunset".into()
            })
        );
        assert!(
            rx.try_recv().is_err(),
            "and only the events that were pushed"
        );

        // A second `events()` call rotates the channel. Anything pushed BEFORE the rotation went to
        // the first channel — which is the documented behaviour of `HyprlandBackend::events` too:
        // "a caller that asks twice has said it wants a new stream, and an unbounded replay buffer
        // is not this adapter's problem". So push AFTER the rotation.
        let rx2 = be.events();
        be.push_event(BackendEvent::OutputsChanged(be.outputs().to_vec()));
        assert!(
            matches!(rx2.try_recv().ok(), Some(BackendEvent::OutputsChanged(v)) if v.len() == 3),
            "a second events() call yields a working channel"
        );
        // …and the first receiver saw nothing new, which is the whole of the rotation contract.
        assert!(
            rx.try_recv().is_err(),
            "the rotated-from channel receives nothing further"
        );
    }

    // -- fixture hygiene, because a fixture that lies makes every assertion above meaningless ---

    #[test]
    fn fake_backend_rejects_a_fixture_that_cannot_express_what_it_claims() {
        // A duplicate id would make a per-output assertion ambiguous.
        let dup = std::panic::catch_unwind(|| {
            FakeBackend::new(vec![
                FakeOutput {
                    id: 10,
                    mirror_of: None,
                },
                FakeOutput {
                    id: 10,
                    mirror_of: None,
                },
            ])
        });
        assert!(dup.is_err(), "two outputs cannot share one registry name");

        // A mirror pointing at an id that is not in the fixture is the exact failure that would
        // make the mirrored-pair test silently vacuous.
        let dangling = std::panic::catch_unwind(|| {
            FakeBackend::new(vec![
                FakeOutput {
                    id: 10,
                    mirror_of: None,
                },
                FakeOutput {
                    id: 11,
                    mirror_of: Some(99),
                },
            ])
        });
        assert!(
            dangling.is_err(),
            "a mirror must name an output that exists"
        );

        let unknown_name = std::panic::catch_unwind(|| {
            FakeBackend::mirrored(&[("DP-1", None), ("DP-2", Some("DP-9"))])
        });
        assert!(
            unknown_name.is_err(),
            "mirrored() must reject a name it was not given"
        );

        // add_output must keep ids ascending, or the recorded order stops being deterministic.
        let mut be = FakeBackend::mirrored(&[("DP-1", None), ("DP-2", None)]);
        let out_of_order = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            be.add_output(FakeOutput {
                id: 9,
                mirror_of: None,
            });
        }));
        assert!(
            out_of_order.is_err(),
            "add_output must keep the ascending invariant"
        );

        // …and the invariants that DID hold are readable back.
        let t = mirrored_trio();
        assert_eq!(t.outputs().len(), 3);
        assert_eq!(t.topology().len(), 3);
        assert_eq!(t.mirror_of(12), Some(10));
        assert_eq!(t.mirror_of(10), None);
        assert_eq!(t.name(11), Some("HDMI-A-1"));
        assert_eq!(t.name(999), None);
        // Every reported output is `Stable`, never `Index` — a fake claiming a weaker identity
        // would make Phase 6's selector tests lie.
        assert!(
            t.outputs()
                .iter()
                .all(|o| o.selector_quality == SelectorQuality::Stable)
        );
    }
}

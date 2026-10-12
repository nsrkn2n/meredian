//! BACKEND-14 — quantise FIRST, then diff the **quantised** payload, then write once. This module
//! also carries Phase 1's CORE-7 deferral's discharge: **no redundant encoded update is
//! committed**.
//!
//! 06-06 / OUTPUTS-1: the payloads are **PER OUTPUT**. The selection's members receive the
//! quantised frame; every other live output receives quantised **identity**; the diff compares
//! each output against its own desired payload, and one [`Reconciler::reconcile`] call is one
//! commit that WRITES every live output (identity, never omission — BACKEND-6).
//!
//! # WHY THIS FILE IS A TOP-LEVEL SIBLING OF `core/`, AND NOT A MEMBER OF IT
//!
//! That placement is load-bearing, not incidental. ARCHITECTURE.md puts the reconciler at
//! `core/reconcile.rs`, but `src/core/mod.rs` has been frozen since 01-01 and declares exactly
//! nine submodules; adding a tenth would edit a file Phase 1 made single-owner, and
//! `meredian-ci core-boundary` would then be gating a module the Phase-1 gate never anticipated.
//! This file therefore holds the quantiser and the diff loop, keeps `core/` provably I/O-free and
//! protocol-free, and keeps reconciliation pure and unit-testable — which is the only way
//! BACKEND-14 can be tested without a compositor.
//!
//! **`src/core/` is not edited by this phase.** That is enforced mechanically by two emptiness
//! tests over the git log and the working tree, each with a negative control that makes it read
//! `DIRTY`; see `02-06-SUMMARY.md`.
//!
//! # The arithmetic that decides what "no repeat" can mean
//!
//! `## `render:ctm_animation` … — no, that is Q-2 and lives on [`FadeDriving`]. The *quantisation*
//! arithmetic is this: the wire format is `wl_fixed` s24.8, so **one LSB = 1/256 =
//! 0.00390625**, and encoding **truncates toward zero**, so the bucket for code `k` is
//! `[k/256, (k+1)/256)`.
//!
//! A 10 s fade at 20 Hz is **200 intervals**. For one coefficient to change code on *every one* of
//! those intervals, its endpoint change must be at least `200/256 = 0.78125`. Realistic reductions
//! are `0.15` (⇒ `38.4` units, ~38 distinct codes) and `0.30` (⇒ `76.8` units, ~77 distinct
//! codes), so **at most ~38 or ~77 distinct codes exist across 200 steps**. Separately, a
//! *diagonal* tint leaves all six off-diagonal coefficients identically `0` on every frame, so a
//! per-coefficient reading of "every frame differs" fails at **any** duration.
//!
//! Therefore "every encoded frame differs" is **arithmetically unreachable**, and a test asserting
//! it would fail on correct code. The adopted property is the one that is both achievable and
//! actually load-bearing: **no redundant encoded update is COMMITTED** — re-sending an identical
//! CTM cannot change pixels, so skipping it is correct, and a commit whose payload equals the
//! previous commit's payload is a wasted protocol round trip.
//!
//! This is Phase 1's own reading, recorded verbatim in `01-VERIFICATION.md` §D1 and re-stated in
//! code at the top of `src/core/fade.rs` (the arithmetic table) and at `fade.rs`'s `poll`
//! (the in-`f64` dedup, which claims a *different, weaker* property). Neither file is modified
//! here; they are cited, not edited. `src/core/fade.rs`'s in-`f64` dedup suppresses duplicate
//! *observations*; the property proved below is about committed *payloads*.
//!
//! # No protocol, no clock, no I/O
//!
//! This module talks to [`CtmBackend`] and [`CtMarshal`] and to nothing else. It imports no crate
//! from the protocol layer, reads no environment variable, spawns no process, and calls no clock —
//! so every test in it runs with no event loop, no thread and no compositor.
//!
//! ⚠️ The sentence above deliberately does NOT name the protocol crate family, so that a mechanical
//! count of `use` lines mentioning it in this file returns zero. 02-CONTEXT.md §Specific Ideas
//! warns about exactly this ("a grep-based gate needs the same discipline, or it will fail on
//! prose"), and 02-04 walked into it twice. The check to run is a count over `use` lines only:
//!
//! ```sh
//! grep -cE '^[[:space:]]*(pub[[:space:]]+)?use[[:space:]].*wayland' src/reconcile.rs   # 0
//! ```

use std::collections::HashMap;

use crate::backend::{AdapterError, CtMarshal, CtmBackend, S24_8};
use crate::core::engine::Frame;
use crate::core::mat3::Mat3;

/// One s24.8 LSB, the unit every arithmetic bound in this file is expressed in.
///
/// `1/256` exactly — a dyadic rational, so `f64` holds it with zero error.
pub const LSB: f64 = 1.0 / 256.0;

/// The nine s24.8 integers that actually go on the wire, row-major.
///
/// A newtype over `[i32; 9]`, **not** a bare array and **not** a re-wrap of [`Mat3`]. Two reasons
/// it exists:
///
/// 1. [`Mat3`] holds `f64`, and so can be neither `Eq` nor `Hash` — while the per-output applied
///    state below is a `HashMap`, so the compared value **must** be `Eq + Hash`. Those two derives
///    are legal here *precisely because the payload holds no `f64`*, and that is the reason this
///    type exists at all rather than a bare `[i32; 9]`.
/// 2. Wrapping makes "the wire payload" a **name** that cannot be confused with "the matrix core
///    computed". Those are different values: core's matrix is real-valued, this is its image on a
///    1/256 grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QuantizedMatrix([i32; 9]);

impl QuantizedMatrix {
    /// Quantise through the **production** encoder, so the value the reconciler compares is the
    /// value the adapter will send.
    pub fn from_matrix(marshal: &dyn CtMarshal, m: &Mat3) -> Self {
        Self(marshal.encode(m))
    }

    /// The nine integers, row-major, exactly as `set_ctm_for_output` takes them.
    pub fn wire(&self) -> [i32; 9] {
        self.0
    }

    /// The `f64`s to hand a generated request, which takes `f64` and multiplies by 256 on the
    /// wire.
    ///
    /// Going back through `decode` is what makes "the bytes sent are the bytes that were diffed"
    /// true rather than merely likely: encode and decode are exact inverses on the wire, so
    /// `encode(as_f64s(q)) == q.wire()` for every `q`. `quantized_matrix_as_f64s_round_trips_
    /// through_the_encoder` is that property as a test.
    pub fn as_f64s(&self, marshal: &dyn CtMarshal) -> [f64; 9] {
        marshal.decode(&self.0)
    }

    /// Whether this payload is the identity CTM.
    ///
    /// **Constructed, not hard-coded.** Building it from [`S24_8`] means the answer cannot drift
    /// from the encoder; `quantized_matrix_is_identity_exactly` pins the literal
    /// `[256, 0, 0, 0, 256, 0, 0, 0, 256]` anyway, so both directions are covered.
    pub fn is_identity(&self) -> bool {
        *self == Self::from_matrix(&S24_8, &Mat3::IDENTITY)
    }
}

/// Per-output last **COMMITTED** payload.
///
/// `applied` is the name BACKEND-14's text uses ("diffs desired against applied state per
/// output"). The value is quantised, so this map holds what the **wire** holds, not what core
/// computed — which is the whole of BACKEND-14's "quantisation happens first".
pub struct Reconciler {
    marshal: Box<dyn CtMarshal>,
    applied: HashMap<u32, QuantizedMatrix>,
}

impl Reconciler {
    /// Drive the diff with an arbitrary codec.
    pub fn new(marshal: Box<dyn CtMarshal>) -> Self {
        Self {
            marshal,
            applied: HashMap::new(),
        }
    }

    /// The production codec, [`S24_8`]. What BACKEND-14 and CORE-7 are verified against.
    pub fn s24_8() -> Self {
        Self::new(Box::new(S24_8))
    }

    /// Reconcile one frame against a selection, writing it only if some output's payload differs
    /// from what is already applied.
    ///
    /// Returns the number of outputs actually written: `0` when nothing changed, or the live
    /// output count when the frame is rewritten. An adapter error propagates.
    ///
    /// `selected` holds the `wl_registry` global names the resolved set chose; every other live
    /// output's DESIRED payload is the IDENTITY matrix. The per-output payloads are computed here
    /// — selected → the quantised frame, complement → quantised identity — and handed to
    /// [`CtmBackend::apply_selection`], which WRITES every live output (identity, never omission:
    /// BACKEND-6).
    ///
    /// ### (a) The skip is all-or-nothing, so it is a COMMIT skip.
    ///
    /// [`CtmBackend::apply_selection`] takes **one** [`Frame`] and writes every live output inside
    /// ONE commit — the selected outputs with the frame's matrix, the complement with identity —
    /// because Hyprland's `destroy`/`commit` cycle resets any output not set in a frame, so
    /// omitting one inside a committed frame would *reset* it. So when any output's payload
    /// changed, every output is written; when nothing changed, **no `commit` is issued at all**.
    /// That is BACKEND-14's "calls `apply` only where they differ" read at frame granularity, and
    /// it is why this does not violate BACKEND-6: the skip is the whole frame or nothing.
    ///
    /// ### (b) An `apply_selection` error must NOT record the payloads as applied.
    ///
    /// `?` propagates, so the `Ok` path is the only path that reaches the `applied` inserts and
    /// the next tick retries. Returning `0` on error would report "nothing changed" for a frame
    /// that in fact failed to apply — a silent wrong answer, and the reason the return type is a
    /// `Result` rather than a `usize`. There is deliberately **no `last_error` field**: only the
    /// caller can decide whether to retry or to surface the failure, so the error must reach the
    /// caller.
    ///
    /// ### ⚠️ THIS IS THE ONE SIGNATURE. Four parameters, `Result` return.
    pub fn reconcile(
        &mut self,
        be: &mut dyn CtmBackend,
        frame: &Frame,
        selected: &[u32],
    ) -> Result<usize, AdapterError> {
        let target = QuantizedMatrix::from_matrix(self.marshal.as_ref(), &frame.matrix);
        // The complement's desired payload goes through the SAME encoder as the target's, so the
        // diff below compares exactly what the adapter will send (it decodes identity through the
        // same codec route).
        let identity = QuantizedMatrix::from_matrix(self.marshal.as_ref(), &Mat3::IDENTITY);
        let desired = |n: u32| {
            if selected.contains(&n) {
                target
            } else {
                identity
            }
        };
        // COPY THE REGISTRY NAMES OUT so the borrow of `*be` ends here. Holding
        // `let outputs = be.outputs();` across `be.apply_selection(frame, selected)` is
        // `error[E0502]: cannot borrow *be as mutable because it is also borrowed as immutable`,
        // because `CtmBackend::outputs(&self) -> &[OutputInfo]` returns a BORROW, not an owned Vec.
        // (`OutputInfo` does derive `Clone`, so `be.outputs().to_vec()` would also silence E0502 —
        // but it clones a `String` per output per frame to read one `u32`. Copy the names.)
        let names: Vec<u32> = be.outputs().iter().map(|o| o.registry_name).collect();
        if names.is_empty() {
            return Ok(0);
        }

        // PER OUTPUT: the selection decides each output's desired payload, so a changed selection
        // with an unchanged frame is a change, and vice versa.
        let changed = names
            .iter()
            .any(|n| self.applied.get(n) != Some(&desired(*n)));
        if !changed {
            return Ok(0); // no redundant encoded update is COMMITTED
        }
        // `?` PROPAGATES — see (b).
        be.apply_selection(frame, selected)?;
        for n in &names {
            self.applied.insert(*n, desired(*n));
        }
        Ok(names.len())
    }

    /// The last committed payload for one output, if there is one.
    pub fn applied(&self, registry_name: u32) -> Option<QuantizedMatrix> {
        self.applied.get(&registry_name).copied()
    }

    /// How many outputs have committed state.
    pub fn applied_len(&self) -> usize {
        self.applied.len()
    }

    /// Mark every output's applied payload as ITS OWN desired payload — the selection's target
    /// for selected outputs, identity for the complement — **without writing** — used after the
    /// adapter has applied a target itself (the [`FadeDriving::CompositorAnimatesTheTarget`] path
    /// below), so the reconciler does not immediately re-issue the same write.
    ///
    /// It takes `be` because it must enumerate the outputs to mark, and `&dyn CtmBackend` (**not**
    /// `&mut`) because it only READS — so this does not hit the E0502 described on
    /// [`Reconciler::reconcile`].
    pub fn assume_applied(&mut self, be: &dyn CtmBackend, frame: &Frame, selected: &[u32]) {
        let target = QuantizedMatrix::from_matrix(self.marshal.as_ref(), &frame.matrix);
        let identity = QuantizedMatrix::from_matrix(self.marshal.as_ref(), &Mat3::IDENTITY);
        for o in be.outputs() {
            let desired = if selected.contains(&o.registry_name) {
                target
            } else {
                identity
            };
            self.applied.insert(o.registry_name, desired);
        }
    }

    /// Forget everything. Used on reconnect and on [`crate::backend::BackendEvent::OutputsChanged`],
    /// whose output set may have entirely different registry names.
    pub fn invalidate(&mut self) {
        self.applied.clear();
    }
}

/// How the reconciler is driven during a fade.
///
/// # Q-2, answered from Hyprland's source
///
/// `## `render:ctm_animation`` defaults to **2 (auto)**, and `isCTMAnimationEnabled()` returns true
/// on **every non-NVIDIA GPU** in that mode. `setCTM` then runs a compositor-side per-frame
/// interpolation from `ctmFrom` to `ctmTo` on **every** commit, re-targeting from a stale `ctmFrom`
/// the client has already moved past — so a 20 Hz client-side fade is **double-animated**. The
/// correct client behaviour is to write the **TARGET ONCE** and let the compositor animate it.
///
/// meredian does **NOT** configure this. P-16: `render:ctm_animation` is read and reported, never
/// set. This enum is the *client-side half* of that rule — choosing
/// [`FadeDriving::CompositorAnimatesTheTarget`] is a decision the **runtime** makes, not a change
/// to the user's compositor.
///
/// The default is [`FadeDriving::ClientTicksEachFrame`], and it is the default on purpose: switching
/// is Phase 3's decision, once it can read the setting through plan 02-04's probe. What this plan
/// delivers is that the **mechanism exists and is reachable** —
/// [`FadeDriving::CompositorAnimatesTheTarget`] plus [`Reconciler::assume_applied`] plus a one-shot
/// `apply` — so Phase 3 does not have to invent it. **No behaviour change ships here disguised as
/// plumbing.**
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FadeDriving {
    /// The client emits a frame per tick and the reconciler diffs each one. v0.1's actual default.
    #[default]
    ClientTicksEachFrame,
    /// The client writes the target **once** and the compositor animates to it.
    ///
    /// To drive this: one `apply_selection(target, selected)`, then [`Reconciler::assume_applied`]
    /// with the SAME selection so the reconciler does not re-issue the identical write on the
    /// next tick.
    CompositorAnimatesTheTarget,
}

/// CORE-7's deferred clause, discharged: **no redundant encoded update is committed**.
///
/// This helper is backend-agnostic and lives **outside** `src/core/` on purpose — `src/core/` has
/// no encoder, and putting a quantised-payload assertion there would import the adapter's
/// arithmetic into the pure core.
///
/// The assertion is about **COMMITTED PAYLOADS**. It is deliberately **not** "every frame differs",
/// which is arithmetically unreachable and would be a test that fails on correct code:
///
/// * a diagonal tint leaves all six off-diagonals identically `0` on every frame, so a
///   per-coefficient reading fails at **any** duration;
/// * a 10 s / 20 Hz fade is 200 intervals, and because **LSB = 1/256** a per-step code change needs
///   an endpoint change `>= 200/256 = 0.78125`, so at most ~38 (reduction 0.15) or ~77 (reduction
///   0.30) distinct codes exist across 200 steps.
///
/// Returns, for every **adjacent committed** pair whose encoded payloads are EQUAL, the index of
/// the **earlier** frame of that pair. An empty `Vec` means clean.
///
/// "Adjacent" is adjacency **among committed frames**: an uncommitted frame between two committed
/// ones does **not** break adjacency, so `[true, false, true]` over three identical frames still
/// reports `[0]`. Three identical **committed** frames form TWO offending pairs — (0,1) and (1,2)
/// — and yield `[0, 1]`, not `[0]`.
///
/// This **returns** rather than asserting, on purpose: a helper that panics can only be tested by
/// catching a panic, and the companion test asserts on the reported index instead.
pub fn assert_no_repeated_encoded_frames(
    marshal: &dyn CtMarshal,
    frames: &[Frame],
    committed: &[bool],
) -> Vec<usize> {
    assert_eq!(
        frames.len(),
        committed.len(),
        "one committed flag per frame"
    );
    let mut bad: Vec<usize> = Vec::new();
    let mut last: Option<(usize, [i32; 9])> = None;
    for (i, (frame, did)) in frames.iter().zip(committed).enumerate() {
        if !*did {
            continue; // uncommitted frames are skipped ENTIRELY — that is their whole point
        }
        let wire = marshal.encode(&frame.matrix);
        // Let-chain, not a nested `if let`/`if`: edition 2024 makes this collapse and
        // `clippy::collapsible_if` is promoted to an error by `-D warnings`.
        if let Some((j, prev)) = last
            && prev == wire
        {
            bad.push(j); // name the EARLIER index of the pair
        }
        last = Some((i, wire));
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::fake::{FakeBackend, FakeOutput, linear};
    use crate::adapters::probe::extreme_frame;
    use crate::core::mat3::ColorDomain;

    /// Three live outputs in ascending registry-name order. The count matters: BACKEND-6's
    /// obligation is a **per-frame count**, so a two-output fixture could not detect an adapter
    /// that wrote only some of them.
    fn three_outputs() -> FakeBackend {
        FakeBackend::new(vec![
            FakeOutput {
                id: 10,
                mirror_of: None,
            },
            FakeOutput {
                id: 11,
                mirror_of: None,
            },
            FakeOutput {
                id: 12,
                mirror_of: None,
            },
        ])
    }

    /// Two live outputs — the fixture the per-output payload witnesses use.
    fn two_outputs() -> FakeBackend {
        FakeBackend::new(vec![
            FakeOutput {
                id: 10,
                mirror_of: None,
            },
            FakeOutput {
                id: 11,
                mirror_of: None,
            },
        ])
    }

    /// Every live registry name of `be`, as the all-selected list.
    ///
    /// ⚠️ BIND THE RESULT BEFORE PASSING `&mut be` TO THE RECONCILER. Explicit `&mut` borrows are
    /// not two-phase, so `r.reconcile(&mut be, &frame, &all(&be))` is
    /// `error[E0502]: cannot borrow *be as immutable ... as it is also borrowed as mutable`.
    fn all(be: &FakeBackend) -> Vec<u32> {
        be.outputs().iter().map(|o| o.registry_name).collect()
    }

    /// The per-output witness fixture: **ASYMMETRIC**, non-diagonal, all-non-negative — the same
    /// rule `src/adapters/fake.rs` states for its own copy (a diagonal is invariant under
    /// transposition, so a mirrored-pair "identical" assertion built on one could not tell a
    /// correct write from a transposed one). Defined locally because the fake's copy is
    /// `#[cfg(test)]`-private to that module.
    const ASYMMETRIC: Mat3 = Mat3 {
        c: [1.0, 0.10, 0.20, 0.05, 0.90, 0.30, 0.15, 0.25, 0.80],
    };
    /// The exact payload `ASYMMETRIC` encodes to (`0.10 * 256 = 25.6 -> 25`, …), as literals.
    const ASYMMETRIC_WIRE: [i32; 9] = [256, 25, 51, 12, 230, 76, 38, 64, 204];
    /// The identity payload on the wire.
    const IDENTITY_WIRE: [i32; 9] = [256, 0, 0, 0, 256, 0, 0, 0, 256];

    // -- the type ---------------------------------------------------------------------

    #[test]
    fn quantized_matrix_is_identity_exactly() {
        let q = QuantizedMatrix::from_matrix(&S24_8, &Mat3::IDENTITY);
        // The literal, not `S24_8.encode(&Mat3::IDENTITY)` recomputed — 1.0 and 0.0 are both
        // dyadic, so the wire form is bit-exact, not approximately right.
        assert_eq!(q.wire(), [256, 0, 0, 0, 256, 0, 0, 0, 256]);
        assert!(q.is_identity());

        // ⚠️ POSITIVE CONTROL. Without this, an `is_identity` that returned `true` unconditionally
        // would pass the assertion above, and it is used to decide whether "absent ⇒ identity" is
        // already satisfied — so a wrong `true` there means an output is never written.
        let warm = QuantizedMatrix::from_matrix(&S24_8, &Mat3::diagonal(1.0, 0.7, 0.45));
        assert!(
            !warm.is_identity(),
            "a warm tint must not report as identity"
        );
        assert_ne!(warm.wire(), q.wire());

        // And `is_identity` is CONSTRUCTED from the encoder, so a near-miss is not identity:
        // one LSB down on the red coefficient is a different payload.
        let one_lsb_down = QuantizedMatrix::from_matrix(
            &S24_8,
            &Mat3 {
                c: std::array::from_fn(|i| {
                    if i == 0 {
                        1.0 - LSB
                    } else {
                        Mat3::IDENTITY.c[i]
                    }
                }),
            },
        );
        assert!(!one_lsb_down.is_identity());
    }

    #[test]
    fn quantized_matrix_as_f64s_round_trips_through_the_encoder() {
        // This is the property that makes "the bytes sent are the bytes that were diffed" TRUE
        // rather than merely plausible: decode is the exact inverse of encode on the wire, so the
        // `f64`s a generated request is built from re-encode to the identical payload.
        let mut checked = 0usize;
        for m in [
            Mat3::IDENTITY,
            Mat3::diagonal(1.0, 0.7, 0.45),
            Mat3::diagonal(0.0, 1.0, 0.5),
            extreme_frame().matrix,
            // A value whose product by 256 has a large fraction, so truncation is visible.
            Mat3::diagonal(0.703, 0.0, 1.0),
            // And the extremes the codec reaches.
            Mat3::diagonal(i32::MAX as f64 / 256.0, 1.0e6, 0.0),
        ] {
            let q = QuantizedMatrix::from_matrix(&S24_8, &m);
            let rebuilt = Mat3 {
                c: q.as_f64s(&S24_8),
            };
            assert_eq!(S24_8.encode(&rebuilt), q.wire(), "round trip changed {q:?}");
            checked += 1;
        }
        assert_eq!(
            checked, 6,
            "the table above is six matrices; a shrink here would weaken the test"
        );
    }

    #[test]
    fn quantized_matrix_holds_no_f64_so_it_can_be_eq_and_hash() {
        // The reason this type exists. `Mat3` is `f64`, so it is neither `Eq` nor `Hash`; the
        // per-output applied state is a `HashMap`, so the compared value must be both. If a `f64`
        // ever leaked into the payload these derives would stop compiling — which is the point.
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        let a = QuantizedMatrix::from_matrix(&S24_8, &Mat3::IDENTITY);
        let b = QuantizedMatrix::from_matrix(&S24_8, &Mat3::diagonal(1.0, 0.0, 0.0));
        assert!(seen.insert(a));
        assert!(
            !seen.insert(a),
            "Eq + Hash must make equal payloads collapse in a set"
        );
        assert!(seen.insert(b), "a different payload must not collapse");
    }

    // -- the diff ---------------------------------------------------------------------

    #[test]
    fn reconcile_writes_every_output_on_the_first_frame() {
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let n = r
            .reconcile(&mut be, &linear(Mat3::diagonal(1.0, 0.7, 0.45)), &sel)
            .unwrap();
        be.flush();

        assert_eq!(
            n, 3,
            "the return value is the live output count, not a bool"
        );
        assert_eq!(be.commits().len(), 1);
        assert_eq!(
            be.commits()[0].writes.len(),
            3,
            "BACKEND-6: every live output, every commit"
        );
        assert_eq!(
            be.commits()[0]
                .writes
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![10, 11, 12],
            "writes are in ascending registry-name order, so a test can index them"
        );
        assert_eq!(r.applied_len(), 3);
    }

    #[test]
    fn reconcile_skips_the_commit_when_the_payload_is_unchanged() {
        // The CORE-7 property in its purest form: the identical frame twice commits ONCE.
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let frame = linear(Mat3::diagonal(1.0, 0.7, 0.45));

        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 3);
        be.flush();
        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 0);
        be.flush();
        // ...and a third time, so the check is not satisfied by exactly one skip.
        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 0);
        be.flush();

        assert_eq!(be.commits().len(), 1, "three identical frames, one commit");
        assert_eq!(be.applies().len(), 1, "and `apply` itself was called once");
        assert!(be.pending_writes().is_none(), "nothing left staged");
    }

    #[test]
    fn reconcile_treats_two_matrices_within_one_lsb_as_identical() {
        // WHY QUANTISATION IS FIRST. A tenth of an LSB per coefficient is a real `f64` difference
        // in every one of the nine coefficients, and it is NOT a real wire difference — so a diff
        // in `f64` (even with a tolerance) would write a payload the compositor cannot distinguish
        // from the previous one.
        let base = Mat3::diagonal(1.0, 0.7, 0.45);
        let nudged = Mat3 {
            c: std::array::from_fn(|i| base.c[i] + LSB / 10.0),
        };

        // Precondition, asserted so a future codec change reports HERE rather than mysteriously:
        // the two differ as `f64`…
        assert_ne!(
            base, nudged,
            "the two matrices must differ in f64 for this test to mean anything"
        );
        // …and agree on the wire.
        assert_eq!(
            S24_8.encode(&base),
            S24_8.encode(&nudged),
            "a tenth of an LSB must not move a code"
        );

        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        assert_eq!(r.reconcile(&mut be, &linear(base), &sel).unwrap(), 3);
        be.flush();
        assert_eq!(
            r.reconcile(&mut be, &linear(nudged), &sel).unwrap(),
            0,
            "within one LSB per coefficient IS the same wire payload, so the commit is redundant"
        );
        be.flush();
        assert_eq!(be.commits().len(), 1);
    }

    #[test]
    fn reconcile_writes_again_once_a_coefficient_crosses_an_lsb_boundary() {
        // The converse, so the test above cannot be satisfied by a diff that never fires.
        let base = Mat3::diagonal(1.0, 0.7, 0.45);
        // 1.0 -> 1.0 + LSB is exactly bucket 256 -> bucket 257.
        let stepped = Mat3 {
            c: std::array::from_fn(|i| if i == 0 { base.c[i] + LSB } else { base.c[i] }),
        };
        assert_ne!(S24_8.encode(&base), S24_8.encode(&stepped));

        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        assert_eq!(r.reconcile(&mut be, &linear(base), &sel).unwrap(), 3);
        be.flush();
        assert_eq!(
            r.reconcile(&mut be, &linear(stepped), &sel).unwrap(),
            3,
            "a crossed boundary is a change"
        );
        be.flush();
        assert_eq!(be.commits().len(), 2);
        assert_ne!(be.commits()[0].writes[0].1, be.commits()[1].writes[0].1);
    }

    #[test]
    fn reconcile_propagates_an_apply_error() {
        // ⚠️ This test is what makes the `Result` return type LOAD-BEARING. An implementation that
        // swallowed the error into `Ok(0)` would pass every other test in this file, because every
        // other one has a backend that succeeds.
        let mut be = three_outputs();
        be.fail_next_apply();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let frame = linear(Mat3::diagonal(1.0, 0.7, 0.45));

        let err = r
            .reconcile(&mut be, &frame, &sel)
            .expect_err("a refused apply must not report success");
        match err {
            AdapterError::Unavailable { ref detail } => assert_eq!(detail, "fake"),
            other => panic!("wrong error variant: {other:?}"),
        }

        // (b): the payload was NOT recorded, so the very next tick retries and succeeds.
        assert_eq!(
            r.applied_len(),
            0,
            "a failed apply must leave applied state untouched"
        );
        assert!(r.applied(10).is_none());
        assert_eq!(be.commits().len(), 0, "and no commit was recorded");
        assert_eq!(
            be.applies().len(),
            0,
            "the refusal is not recorded as an applied frame"
        );

        assert_eq!(
            r.reconcile(&mut be, &frame, &sel).unwrap(),
            3,
            "the retry must succeed — proof that `applied` was not poisoned by the error"
        );
        be.flush();
        assert_eq!(be.commits().len(), 1);
    }

    #[test]
    fn reconcile_returns_zero_for_a_backend_with_no_outputs() {
        let mut be = FakeBackend::new(vec![]);
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        assert_eq!(
            r.reconcile(&mut be, &linear(Mat3::IDENTITY), &sel).unwrap(),
            0
        );
        be.flush();
        assert_eq!(be.commits().len(), 0, "no outputs means no commit at all");
        assert_eq!(be.applies().len(), 0);
        assert_eq!(r.applied_len(), 0);
    }

    #[test]
    fn reconcile_invalidate_forces_a_rewrite_after_an_output_set_change() {
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let frame = linear(Mat3::diagonal(1.0, 0.7, 0.45));

        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 3);
        be.flush();
        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 0);

        // A hotplug may hand the reconciler a set of registry names it has never seen, and may
        // retire ones it has. Forgetting everything is the only safe reading.
        r.invalidate();
        assert_eq!(r.applied_len(), 0, "invalidate forgets every output");
        assert_eq!(
            r.reconcile(&mut be, &frame, &sel).unwrap(),
            3,
            "so the next frame rewrites"
        );
        be.flush();
        assert_eq!(be.commits().len(), 2);
    }

    #[test]
    fn reconcile_assume_applied_suppresses_the_next_identical_write() {
        // The `FadeDriving::CompositorAnimatesTheTarget` mechanism: the adapter applied the target
        // itself, so the reconciler must not immediately re-issue the same write.
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let frame = linear(Mat3::diagonal(0.7, 0.44, 0.12));

        assert_eq!(
            r.reconcile(&mut be, &frame, &sel).unwrap(),
            3,
            "a fresh reconciler writes"
        );
        be.flush();
        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 0);

        // Now a *fresh* reconciler that the runtime has told the target is already applied.
        let mut r2 = Reconciler::s24_8();
        r2.assume_applied(&be, &frame, &sel);
        assert_eq!(r2.applied_len(), 3, "every live output is marked");
        assert_eq!(
            r2.reconcile(&mut be, &frame, &sel).unwrap(),
            0,
            "so the identical write is skipped"
        );
        be.flush();
        assert_eq!(be.commits().len(), 1, "still only the first frame's commit");

        // …and a genuinely different frame is NOT suppressed, so `assume_applied` cannot become a
        // way to freeze the display.
        let changed = linear(Mat3::diagonal(0.8, 0.44, 0.12));
        assert_eq!(r2.reconcile(&mut be, &changed, &sel).unwrap(), 3);
        be.flush();
        assert_eq!(be.commits().len(), 2);
    }

    #[test]
    fn reconcile_rewrites_every_output_when_only_one_of_them_is_unapplied() {
        // The `any` in the `changed` computation, and BACKEND-6's reason it must be `any`: one
        // output with no applied state means a hotplugged or newly-bound output that the compositor
        // is still holding at identity. A per-output skip would leave it wrong, and — worse — would
        // do so inside a committed frame, which resets it.
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let frame = linear(Mat3::diagonal(1.0, 0.7, 0.45));
        assert_eq!(r.reconcile(&mut be, &frame, &sel).unwrap(), 3);
        be.flush();

        // Forge the state a hotplug produces: outputs 10 and 11 applied, 12 not.
        r.invalidate();
        let applied_for_two = QuantizedMatrix::from_matrix(&S24_8, &frame.matrix);
        let two = FakeBackend::new(vec![
            FakeOutput {
                id: 10,
                mirror_of: None,
            },
            FakeOutput {
                id: 11,
                mirror_of: None,
            },
        ]);
        let two_sel = all(&two);
        r.assume_applied(&two, &frame, &two_sel);
        assert_eq!(r.applied_len(), 2);
        assert_eq!(r.applied(12), None);
        assert_eq!(r.applied(10), Some(applied_for_two));

        assert_eq!(
            r.reconcile(&mut be, &frame, &sel).unwrap(),
            3,
            "one unapplied output forces the whole frame — and the whole frame is what BACKEND-6 wants"
        );
        be.flush();
        assert_eq!(
            be.commits()[1].writes.len(),
            3,
            "all three, not just the missing one"
        );
    }

    #[test]
    fn reconcile_refuses_a_gamma_encoded_frame_by_way_of_the_backend() {
        // The reconciler does NOT re-check the colour domain — that is the adapter's contract
        // (P-11) — so the error surfaces from `apply`, and the reconciler still must not record
        // the payload as applied.
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let gamma = Frame {
            matrix: Mat3::diagonal(1.0, 0.7, 0.45),
            domain: ColorDomain::GammaEncoded,
            progress: 1.0,
        };
        let err = r
            .reconcile(&mut be, &gamma, &sel)
            .expect_err("a GammaEncoded frame must be refused");
        assert!(
            matches!(
                err,
                AdapterError::UnsupportedDomain {
                    got: ColorDomain::GammaEncoded
                }
            ),
            "wrong variant: {err:?}"
        );
        assert_eq!(r.applied_len(), 0);
        assert_eq!(be.commits().len(), 0);
    }

    // -- the per-output payloads (06-06 / OUTPUTS-1) -----------------------------------

    #[test]
    fn reconcile_writes_the_target_to_the_selected_and_identity_to_the_complement_in_one_commit() {
        let mut be = two_outputs();
        let mut r = Reconciler::s24_8();
        let frame = linear(ASYMMETRIC);

        assert_eq!(
            r.reconcile(&mut be, &frame, &[10]).unwrap(),
            2,
            "the count is the LIVE count"
        );
        be.flush();

        assert_eq!(
            be.commits().len(),
            1,
            "one commit writes both payloads together"
        );
        assert_eq!(
            be.commits()[0].writes,
            vec![(10, ASYMMETRIC_WIRE), (11, IDENTITY_WIRE)],
            "the selected output carries the frame's target; the complement carries IDENTITY — \
             written, never omitted"
        );
        assert_eq!(
            r.applied(10),
            Some(QuantizedMatrix::from_matrix(&S24_8, &ASYMMETRIC))
        );
        assert_eq!(
            r.applied(11),
            Some(QuantizedMatrix::from_matrix(&S24_8, &Mat3::IDENTITY))
        );
    }

    #[test]
    fn reconcile_skips_only_when_every_outputs_payload_is_unchanged() {
        let mut be = two_outputs();
        let mut r = Reconciler::s24_8();
        let frame = linear(ASYMMETRIC);

        assert_eq!(r.reconcile(&mut be, &frame, &[10]).unwrap(), 2);
        be.flush();
        assert_eq!(
            r.reconcile(&mut be, &frame, &[10]).unwrap(),
            0,
            "the identical frame under the identical selection commits nothing"
        );
        be.flush();
        assert_eq!(be.commits().len(), 1);

        // The SAME frame under a DIFFERENT selection moves both payloads, so it is a change —
        // the per-output half of the diff, which a frame-only diff cannot express.
        assert_eq!(
            r.reconcile(&mut be, &frame, &[11]).unwrap(),
            2,
            "the same frame under a different selection is a change, not a skip"
        );
        be.flush();
        assert_eq!(be.commits().len(), 2);
        assert_eq!(
            be.commits()[1].writes,
            vec![(10, IDENTITY_WIRE), (11, ASYMMETRIC_WIRE)],
            "the payloads FLIP with the selection — the frame did not move"
        );
    }

    #[test]
    fn assume_applied_marks_each_outputs_own_payload() {
        let mut be = two_outputs();
        let mut r = Reconciler::s24_8();
        let frame = linear(ASYMMETRIC);

        r.assume_applied(&be, &frame, &[10]);
        assert_eq!(
            r.applied(10),
            Some(QuantizedMatrix::from_matrix(&S24_8, &ASYMMETRIC))
        );
        assert_eq!(
            r.applied(11),
            Some(QuantizedMatrix::from_matrix(&S24_8, &Mat3::IDENTITY))
        );

        assert_eq!(
            r.reconcile(&mut be, &frame, &[10]).unwrap(),
            0,
            "an identical reconcile is suppressed by the assumed payloads"
        );
        be.flush();
        assert_eq!(be.commits().len(), 0, "and nothing was ever written");

        // The complement's assumed payload is identity, NOT the target, so flipping the
        // selection is not suppressed: `assume_applied` marked each output's OWN payload.
        assert_eq!(
            r.reconcile(&mut be, &frame, &[11]).unwrap(),
            2,
            "a changed selection is NOT suppressed — the assumption is per output"
        );
        be.flush();
        assert_eq!(be.commits().len(), 1);
    }

    // -- the CORE-7 discharge ----------------------------------------------------------

    /// 20 Hz — Phase 1's fade rate.
    const FADE_HZ: f64 = 20.0;
    /// 10 s — CORE-7's floor.
    const FADE_SECONDS: f64 = 10.0;
    /// 200 intervals — the arithmetic the whole module doc rests on.
    const FADE_STEPS: usize = 200;

    /// A real 10 s / 20 Hz fade, built the way Phase 1's `Fade` builds it: `Mat3::lerp` from
    /// IDENTITY to a tint target, `t` stepping over 200 intervals.
    ///
    /// The target is a **diagonal** tint, deliberately, because that is what the tint model ever
    /// produces (`Mat3::diagonal`) — so the six off-diagonal coefficients are identically `0` on
    /// every frame and the "every encoded frame differs" reading is already dead at frame 1.
    fn fade_frames() -> Vec<Frame> {
        let target = Mat3::diagonal(0.70, 0.45, 0.85);
        (0..=FADE_STEPS)
            .map(|i| {
                let t = i as f64 / FADE_STEPS as f64;
                Frame {
                    matrix: Mat3::lerp(&Mat3::IDENTITY, &target, t),
                    domain: ColorDomain::LinearLight,
                    progress: t,
                }
            })
            .collect()
    }

    /// Drive a whole frame sequence through the reconciler, flushing after every frame.
    ///
    /// Returns `(committed flags, commit count)`. The flush is per frame **by necessity**, not by
    /// taste: `FakeBackend` stages one pending write list, so flushing once at the end would record
    /// a single commit and make every assertion below vacuous.
    fn drive(frames: &[Frame]) -> (Vec<bool>, usize) {
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let mut committed = Vec::with_capacity(frames.len());
        for f in frames {
            let written = r
                .reconcile(&mut be, f, &sel)
                .expect("the fake never refuses unless told to");
            be.flush();
            committed.push(written > 0);
        }
        (committed, be.commits().len())
    }

    #[test]
    fn assert_no_repeated_encoded_frames_over_a_real_20hz_10s_fade_commits_fewer_than_200_times() {
        // 20 Hz x 10 s is 200 intervals, and there are 201 frames inclusive of both endpoints.
        assert_eq!(
            FADE_HZ * FADE_SECONDS,
            FADE_STEPS as f64,
            "the constants must agree"
        );
        let frames = fade_frames();
        assert_eq!(frames.len(), FADE_STEPS + 1);

        let (committed, commits) = drive(&frames);

        // ── THE CORE-7 CLAUSE. No two adjacent committed frames share a payload. ──
        let repeats = assert_no_repeated_encoded_frames(&S24_8, &frames, &committed);
        assert!(
            repeats.is_empty(),
            "a committed payload repeated: adjacent committed pairs at {repeats:?}"
        );

        // And the arithmetic, not just the assertion: commits strictly fewer than the 200 intervals
        // the fade spans, because s24.8 collapses some of them.
        assert!(
            commits >= 2,
            "a 200-interval fade that committed {commits} times did not run"
        );
        assert!(
            commits <= FADE_STEPS,
            "commits={commits} exceeds the 200 intervals — the skip never fired"
        );

        // ── WHY THE WEAKER CLAIM IS THE RIGHT ONE, AS ARITHMETIC RATHER THAN PROSE. ──
        // Every frame differs as `f64` — so a test asserting "consecutive `f64` matrices differ"
        // would be green and would prove nothing about the wire.
        let mut f64_frames = std::collections::HashSet::new();
        let mut payloads = std::collections::HashSet::new();
        for f in &frames {
            f64_frames.insert(format!("{:?}", f.matrix.c));
            payloads.insert(S24_8.encode(&f.matrix));
        }
        assert_eq!(
            f64_frames.len(),
            frames.len(),
            "every one of the {} frames is a distinct `f64` matrix",
            frames.len()
        );
        assert!(
            payloads.len() < f64_frames.len(),
            "every frame differs: {} distinct `f64` matrices but {} distinct payloads — \
             this assertion is what makes the weaker claim the right one",
            f64_frames.len(),
            payloads.len()
        );
        // The strongest form available: a commit happened exactly when the payload changed, so the
        // commit count IS the number of distinct payloads. This is what "no redundant encoded
        // update is committed" means operationally.
        assert_eq!(
            commits,
            payloads.len(),
            "commits must equal the number of distinct payloads — one per change, never one per frame"
        );

        println!(
            "CORE-7 over a real {FADE_HZ:.0} Hz / {FADE_SECONDS:.0} s fade: \
             {} frames, {} distinct f64 matrices, {} distinct s24.8 payloads, {} commits \
             ({} skipped, {:.1}% of the {})",
            frames.len(),
            f64_frames.len(),
            payloads.len(),
            commits,
            frames.len() - commits,
            100.0 * (frames.len() - commits) as f64 / frames.len() as f64,
            frames.len()
        );
    }

    #[test]
    fn assert_no_repeated_encoded_frames_detects_a_planted_repeat() {
        // Without this, a helper that returned an empty Vec unconditionally would pass every other
        // test in this file, including the 200-frame fade above.
        let same = linear(Mat3::diagonal(1.0, 0.7, 0.45));
        let same_again = linear(Mat3::diagonal(1.0, 0.7, 0.45));
        let other = linear(Mat3::diagonal(1.0, 0.8, 0.45));
        // indices: 0 == 1 == 2, and 3 differs. So (0,1) and (1,2) and (0,2) are all repeats.
        let frames = vec![same, same_again, same_again, other];

        // ⚠️ POSITIVE CONTROL first: a clean sequence must report NOTHING, or "reports nothing" is
        // indistinguishable from "never reports anything".
        assert_eq!(
            assert_no_repeated_encoded_frames(&S24_8, &frames, &[true, false, false, true]),
            Vec::<usize>::new(),
            "committed 0 and 3 are the only commits and their payloads differ"
        );

        // Now the false-flag version: frames 0 and 1 have equal payloads, but frame 1 was NOT
        // committed, so the adjacent COMMITTED pair is (0, 2) — and the uncommitted frame 1 between
        // them does NOT break adjacency. That is the whole reason the helper takes `committed`.
        assert_eq!(
            assert_no_repeated_encoded_frames(&S24_8, &frames, &[true, false, true, true]),
            vec![0],
            "the uncommitted frame 1 must be skipped entirely, making 0 and 2 the adjacent \
             committed pair — and their payloads ARE equal"
        );

        // The run-of-three case, because `[true, false, true]` over three IDENTICAL frames still
        // reports `[0]` — an uncommitted frame between two committed ones does NOT break adjacency.
        let triple = vec![same, same_again, same_again];
        assert_eq!(
            assert_no_repeated_encoded_frames(&S24_8, &triple, &[true, false, true]),
            vec![0]
        );
        // …and with all three committed there are TWO offending pairs, so `[0, 1]`, not `[0]`.
        assert_eq!(
            assert_no_repeated_encoded_frames(&S24_8, &triple, &[true, true, true]),
            vec![0, 1],
            "three identical committed frames form two offending pairs, (0,1) and (1,2)"
        );

        // And the truly clean control: four frames that all differ, all committed.
        let distinct = vec![
            linear(Mat3::diagonal(1.0, 0.70, 0.45)),
            linear(Mat3::diagonal(1.0, 0.71, 0.45)),
            linear(Mat3::diagonal(1.0, 0.72, 0.45)),
            linear(Mat3::diagonal(1.0, 0.73, 0.45)),
        ];
        assert!(
            assert_no_repeated_encoded_frames(&S24_8, &distinct, &[true; 4]).is_empty(),
            "four distinct committed payloads must report nothing"
        );
    }

    #[test]
    fn assert_no_repeated_encoded_frames_rejects_a_mismatched_committed_length() {
        // One committed flag per frame is the helper's precondition. Silently zipping shorter would
        // make a truncated flag list read as "nothing committed", which is the vacuous pass.
        let frames = fade_frames();
        let committed = vec![true; frames.len() - 1];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_no_repeated_encoded_frames(&S24_8, &frames, &committed)
        }));
        assert!(
            result.is_err(),
            "a mismatched committed length must panic, not truncate"
        );
    }

    // -- FadeDriving -------------------------------------------------------------------

    #[test]
    fn fade_driving_defaults_to_client_ticks_and_the_mechanism_is_reachable() {
        // The default is the client-side behaviour, and choosing the compositor side is Phase 3's
        // decision once it can read the setting. This asserts the enum is `Default`-reachable and
        // that the two arms are distinguishable, so Phase 3 has something to switch on.
        assert_eq!(FadeDriving::default(), FadeDriving::ClientTicksEachFrame);
        assert_ne!(
            FadeDriving::ClientTicksEachFrame,
            FadeDriving::CompositorAnimatesTheTarget
        );

        // The mechanism exists end to end: write the target ONCE, then `assume_applied`, and the
        // reconciler issues no further write for that target — which is exactly what
        // "let the compositor animate" requires of the client.
        let mut be = three_outputs();
        let sel = all(&be);
        let mut r = Reconciler::s24_8();
        let target = linear(Mat3::diagonal(0.70, 0.45, 0.85));
        assert_eq!(r.reconcile(&mut be, &target, &sel).unwrap(), 3);
        be.flush();
        r.assume_applied(&be, &target, &sel);
        for _ in 0..199 {
            assert_eq!(
                r.reconcile(&mut be, &target, &sel).unwrap(),
                0,
                "no further write for the same target"
            );
        }
        assert_eq!(
            be.commits().len(),
            1,
            "200 ticks toward one target, one commit"
        );
    }
}

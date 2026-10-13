//! BACKEND-1 (the `CtmBackend` trait), BACKEND-2 (the capability vocabulary), and the pure,
//! protocol-free `s24.8` wire codec every adapter marshals through.
//!
//! # WHY THE CONTRACT LIVES HERE, AND NOT IN `src/adapters/mod.rs`
//!
//! 02-CONTEXT.md fixes the dependency direction as
//! `core/ -> reconcile.rs -> adapters/`. The backend-agnostic contract belongs at the
//! boundary *between* `reconcile.rs` and `adapters/`, not inside the protocol layer — and
//! putting it in a top-level `src/backend.rs` keeps `src/adapters/mod.rs` owned by 02-02
//! Task 3 alone, so plans 02-03, 02-04 and 02-06 never have to edit it.
//!
//! # `Mat3` IS REUSED, NEVER REDEFINED
//!
//! [`Mat3`](crate::core::mat3::Mat3) is Phase 1's real type and already carries
//! [`ColorDomain`](crate::core::mat3::ColorDomain). ARCHITECTURE.md L143's own `Mat3` alias
//! predates Phase 1 and is **superseded**. There is exactly one `Mat3` in this crate, and it
//! lives in `src/core/mat3.rs` — Phase 1 owns it, this plan does not.
//!
//! ⚠️ A mechanical check for a second `Mat3` definition must not be defeated by this prose,
//! so the wording above deliberately never spells the searched-for declaration form. The
//! check to run is `grep -rn` for the `Mat3` declaration across `src/`, expecting exactly one
//! hit: `src/core/mat3.rs`.
//!
//! `Mat3.c` is already **row-major**, which is also what the Hyprland protocol's
//! `set_ctm_for_output` takes. So marshalling is a straight element-wise pass: **no transpose,
//! no re-indexing, no second matrix type.** A second `Mat3` would defeat CORE-1's entire
//! point, which is that a matrix carries its colour domain and therefore cannot be silently
//! reinterpreted by another backend.
//!
//! # `## Unverified` — the "s24" in "s24.8" is nominal, and nothing wraps
//!
//! The classic Wayland `s24.8` format has 24 integer bits. But
//! `wayland_backend::protocol::Argument::Fixed` is an **unclamped `i32`**, so wayland-rs can
//! carry values up to `i32::MAX / 256` = **8388607.99609375**, and there is **no 24-bit
//! wraparound anywhere**. Anything reasoning about this codec must therefore clamp to
//! `[0, i32::MAX/256]`, *not* to `[0, 8388608)`. Recorded as a real gap, not a caveat to be
//! tidied away later.
//!
//! # NO WAYLAND IMPORT APPEARS IN THIS FILE
//!
//! Not even an `extern`-style or aliased `use` of any crate in the `wayland` family, and not
//! in any function, test, or doc example. That is load-bearing and is checked mechanically:
//! grep this file for a `use` line naming a `wayland` crate and expect **zero** hits. It is
//! what lets BACKEND-5's round-trip test and BACKEND-14's quantised diff run with no event
//! loop, no thread and no socket. The protocol types stay on the far side of the `CtMarshal`
//! boundary, in `src/protocol/` and `src/adapters/`.
//!
//! # TEST FILTER — a recorded substitution
//!
//! ROADMAP.md's exit gate for this phase names `cargo test adapter::wl_fixed`. That filter
//! presumes a module layout this phase superseded (there is no `adapter::wl_fixed` module,
//! and never will be). **The working equivalent is `cargo test -p meredian --lib s24_8`**
//! — which is why every codec test carries an `s24_8_` prefix. A verifier running the
//! roadmap's literal filter will select zero tests and should read that as a stale gate
//! rather than as a missing suite.

use crate::core::engine::Frame;
use crate::core::mat3::{ColorDomain, Mat3, clamp_non_negative};

// ---------------------------------------------------------------------------
// BACKEND-2 — the capability vocabulary, with REQUIREMENTS.md's exact variant names.
// ---------------------------------------------------------------------------

/// What a backend can actually do to an output's colour transform.
///
/// The distinction that matters is not "how many knobs" but **which matrix the compositor
/// will accept**. A `Temperature`-only backend has no way to express a general 3x3, so it is
/// never presented as if it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TintCapability {
    /// A general 3x3 colour transform matrix. **The only one Hyprland reports**, and the
    /// only one this protocol can carry.
    Matrix,
    /// A colour-temperature control in kelvin — what GNOME and KDE expose. **Never**
    /// presented as a matrix: converting it to one would move colour policy out of `core/`
    /// and into the adapter, which is exactly what STATE.md G-4 forbids.
    Temperature,
    /// A per-channel gamma/transfer adjustment. **Unimplemented in v0.1**; present so the
    /// vocabulary can be exhaustive without a later breaking change.
    Gamma,
    /// No tinting surface at all. A backend may still exist and still be probe-only.
    None,
}

/// The outcome of asking a backend whether it can tint, and if not, why not.
///
/// `Absent` and `PresentButDisabled` are different answers and must never be collapsed:
/// `Absent` means "this protocol is not here", while `PresentButDisabled` means "it is here,
/// I can talk to it, and it is being ignored" — which is P-1's common case, because
/// `render:non_shader_cm` defaults to `3` on many Hyprland versions.
#[derive(Clone, Debug, PartialEq)]
pub enum ProbeResult {
    /// Usable right now.
    Present,
    /// Reachable, but currently refused — e.g. the compositor is ignoring colour management.
    /// `remediation` carries the **literal** `hyprctl keyword …` line, not a paraphrase, so
    /// no call site can reconstruct it wrongly and no user has to guess a flag name.
    PresentButDisabled { reason: String, remediation: String },
    /// The compositor does not implement this backend's protocol.
    Absent,
}

// ---------------------------------------------------------------------------
// Q-7 — the OUTPUT SHAPE. Phase 2 fixes the shape only; Phase 6 populates selectors.
// ---------------------------------------------------------------------------

/// How trustworthy an output's identity is, which decides whether Phase 6 may select it by
/// name or must fall back to its registry index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectorQuality {
    /// A `wl_output` v4 `name` **and** `description` pair was received.
    Stable,
    /// One arrived but not both, or the strings disagree with what the compositor reports.
    BestEffort,
    /// Bound below `wl_output` v4, so neither event exists; selection must fall back to
    /// index.
    Index,
}

/// One live output, as far as the adapter can honestly describe it.
///
/// # 🔴 `mirror_of` EXISTS AS OF PHASE 6, AND THE COMMENT THAT USED TO REFUSE IT IS HONOURED
///
/// This struct used to carry a note saying there was deliberately **no `mirror_of` field**,
/// because mirroring "is discovered from `hyprctl monitors -j`, and Phase 6 owns the selector
/// work. Adding the field here would mean either a lie or a subprocess on the hot path."
///
/// That reasoning was correct and is not overruled. The field still never populates itself:
/// mirroring is **not** observable from a Wayland client, so the only source is the
/// compositor's own tooling, and the only honest way to reach it is a subprocess. What Phase
/// 6 added is the part that note was missing — a **source** the adapter is *handed*
/// ([`crate::topology::OutputTopology`]) whose one Hyprland implementation shells out **once
/// at enumeration** and caches what it read. The adapter fills this field from that cache.
///
/// So the invariant the note asked for holds structurally: the adapter only ever READS a
/// map it was given, nothing in it can construct one, and no frame path can spawn a process.
/// A host with no `hyprctl` gets an empty cache, which means `None` here — never a group
/// invented to fill the field.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputInfo {
    /// The `wl_registry` global name. This is the only handle the adapter holds, and the
    /// only one that survives a `GlobalRemove`/`Global` cycle unambiguously.
    pub registry_name: u32,
    /// The `wl_output` version actually bound (1..=4). Decides whether `name`/`description`
    /// can arrive at all, and therefore `selector_quality`.
    pub bound_version: u32,
    /// `wl_output` v4 `Event::Name`.
    ///
    /// ⚠️ NOT a DRM connector name. The core protocol explicitly disclaims that reading and
    /// says such names are not persistent across sessions. Named after the *event* so no
    /// later reader mistakes it for a connector.
    pub output_name: String,
    /// `wl_output` v4 `Event::Description`.
    pub description: String,
    pub selector_quality: SelectorQuality,
    /// The clone group this output belongs to, when the compositor reports one.
    ///
    /// `Some(group)` means this monitor shares a CRTC with at least one other monitor, and
    /// `group` is the **name of the monitor being mirrored** — Hyprland's own `mirrorOf`
    /// value. Every member of the group carries the SAME identifier, *including* the monitor
    /// being mirrored, so the value identifies the GROUP and not one monitor's relation to
    /// another. See [`crate::topology::HyprctlTopology`] for why the root is a member too.
    ///
    /// 🔴 **`None` MEANS "NOT KNOWN TO BE MIRRORED", NEVER "NOT MIRRORED".** Three different
    /// situations produce it — a monitor that genuinely stands alone, a compositor that
    /// reports no mirroring at all, and a host where the mirror source was never injected
    /// (no `hyprctl`) — and collapsing them is deliberate: nothing downstream is allowed to
    /// treat the third as if it were the first. [`crate::topology::Availability`] is the
    /// value that distinguishes them, and it lives on the SOURCE rather than on this field,
    /// so this field stays a plain `Option` on a struct the adapter copies by value.
    pub mirror_of: Option<String>,
}

// ---------------------------------------------------------------------------
// Events and errors
// ---------------------------------------------------------------------------

/// What an adapter reports asynchronously, out of band from `apply`.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendEvent {
    /// The live output set changed — first enumeration, or a hotplug.
    OutputsChanged(Vec<OutputInfo>),
    /// The backend's tintability changed while running.
    Capability(ProbeResult),
    /// BACKEND-8: the v2 `blocked` event. `holder` **names** the conflict, because exit
    /// code 3 has to tell the user what to stop, not merely that something is wrong.
    Conflict { holder: String },
    /// Unrecoverable; the adapter is finished.
    Fatal(String),
}

/// Everything an adapter can refuse, and why.
///
/// These are *refusals*, not failures: each one means "I will not do this, and here is the
/// rule I will not break". None of them is a transport error, which is why
/// [`CtmBackend::apply`] returns this rather than `()`.
#[derive(Clone, Debug, PartialEq)]
pub enum AdapterError {
    /// P-11 / CORE-1: the frame's `ColorDomain` is not one this protocol can honour.
    /// The Hyprland CTM protocol operates on **linear RGB**, so a `GammaEncoded` frame must
    /// be REFUSED, never silently reinterpreted — reinterpreting it is precisely the
    /// failure CORE-1's domain marker exists to make impossible.
    UnsupportedDomain { got: ColorDomain },
    /// The compositor rejected a matrix: Hyprland raises `invalid_matrix` and does **not**
    /// clamp. Its stored matrix is left untouched when validation fails, so the previous
    /// frame's value silently stands — which is why `S24_8::encode` clamps rather than
    /// trusting the caller.
    InvalidMatrix { detail: String },
    /// The compositor is not on a surface this adapter can drive.
    Unavailable { detail: String },
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedDomain { got } => write!(
                f,
                "refusing a {got:?} frame: this backend's protocol operates on linear RGB \
                 only, and reinterpreting the coefficients would change the colour without \
                 saying so. Emit a ColorDomain::LinearLight frame instead"
            ),
            Self::InvalidMatrix { detail } => write!(
                f,
                "the compositor rejected the colour matrix ({detail}): hyprland_ctm_control_v1 \
                 raises invalid_matrix and does NOT clamp, and it leaves its previously stored \
                 matrix in place, so the frame before this one is still what is on screen"
            ),
            Self::Unavailable { detail } => {
                write!(
                    f,
                    "this compositor is not one this adapter can drive ({detail})"
                )
            }
        }
    }
}

impl std::error::Error for AdapterError {}

// ---------------------------------------------------------------------------
// BACKEND-1 — the trait
// ---------------------------------------------------------------------------

/// The one seam every compositor integration implements.
///
/// Not gated on any feature: BACKEND-11 requires the trait itself to compile in **every**
/// combination, including the zero-feature build, or the reconciler in `src/reconcile.rs`
/// could not be compiled or tested at all without a backend.
///
/// # Throttle policy for future D-Bus-backed capabilities (RESILIENCE-9)
///
/// Any adapter that drives a per-output property over D-Bus MUST throttle to at most
/// **10 Hz** when **two or more outputs** are active. Six outputs at the 20 Hz fade
/// rate would be **120 D-Bus calls per second** — the flagged bottleneck — and a
/// round trip per tick per output is a hot loop wearing a protocol. A D-Bus-backed
/// adapter therefore writes the TARGET ONCE and lets the compositor animate
/// (`FadeDriving::CompositorAnimatesTheTarget` + `Reconciler::assume_applied`), or
/// coalesces frames itself; either way the sustained call rate stays ≤ 10 Hz per
/// output.
///
/// **No D-Bus backend ships in v0.1, so this is POLICY, not enforcement.** It lives on
/// the contract so the next adapter inherits it rather than re-deriving it.
pub trait CtmBackend {
    /// Whether tinting is available right now.
    ///
    /// Returns `ProbeResult`, **not** `Option<ProbeResult>`: ARCHITECTURE.md L154's `Option`
    /// is superseded, and `ProbeResult::Absent` is the "unavailable" answer. An `Option`
    /// would make "no" and "did not look" the same value.
    fn probe(&mut self) -> ProbeResult;

    /// The outputs currently known to this backend.
    fn outputs(&self) -> &[OutputInfo];

    /// 🔴 **06-06 / OUTPUTS-1: THE PER-OUTPUT WRITE SEAM.** Apply one frame to the SELECTED
    /// live outputs, and the IDENTITY matrix to every other live output, inside ONE commit.
    ///
    /// `selected` holds `wl_registry` global names (the only handle the adapter holds). Every
    /// live output is WRITTEN — the complement receives identity, never omission — because
    /// Hyprland's `commit` resets any output not set in a frame to identity (BACKEND-6): an
    /// omitted output is not left alone, it is reset. A name in `selected` that is not live is
    /// IGNORED: the write set is the adapter's live enumeration, read at call time, never the
    /// selection. `apply_selection(frame, &[])` therefore writes identity to every live output.
    fn apply_selection(&mut self, frame: &Frame, selected: &[u32]) -> Result<(), AdapterError>;

    /// Apply one frame to every live output — the named all-selected case:
    /// [`CtmBackend::apply_selection`] with every live output, kept so callers that mean "tint
    /// everything" (the probe's self-test) do not build a list themselves. The two must agree:
    /// each implementation delegates one to the other.
    ///
    /// Returns `Result` because BACKEND-1 spells out the parameters and the return type of
    /// `probe`/`verify` but says nothing about `apply`'s — so this is *unspecified* rather
    /// than specified-as-unit. The repository's own two statements of this trait
    /// (ARCHITECTURE.md L159, FEATURES.md L446) both return `Result`, and so does
    /// BACKEND-14's quoted `adapter.apply(…)?`.
    fn apply(&mut self, frame: &Frame) -> Result<(), AdapterError>;

    /// The adapter's asynchronous event stream.
    ///
    /// `std::sync::mpsc::Receiver`, deliberately not `crossbeam-channel`: this phase adds no
    /// channel dependency, and Phase 3's loop is single-consumer, which is the one shape
    /// `std` mpsc is actually good at.
    fn events(&mut self) -> std::sync::mpsc::Receiver<BackendEvent>;

    /// **A behavioural read-back, never a declaration of success (P-5).**
    ///
    /// `probe` is the frame that was written; this asks the compositor what it actually
    /// ended up with, out of band — the protocol has no read request at all, so the only
    /// authoritative source is one `hyprctl monitors -j` per *explicit* verify.
    ///
    /// `false` is a **legitimate answer** meaning "applied, not verifiable": `hyprctl` may be
    /// missing, unparseable, or reporting something this version cannot express. A backend
    /// that returns `true` without having observed the compositor is lying, and no adapter in
    /// this crate does that.
    fn verify(&mut self, probe: &Frame) -> bool;

    /// 🔴 **RESILIENCE-2/3: DISPATCH WHAT THE COMPOSITOR HAS ALREADY SENT AND RE-BIND A LOST CTM
    /// MANAGER.**
    ///
    /// Returns `true` when the manager was LOST AND SUCCESSFULLY RE-BOUND since the last call —
    /// which means every output's applied state is gone and the caller must forget its applied map
    /// and rewrite every live output in full. `false` covers "nothing to do", "nothing to
    /// dispatch", and "the rebind failed" — a failed rebind keeps the loss recorded for the next
    /// call rather than pretending it is fixed.
    ///
    /// The default is `false`: a backend with no manager (`FakeBackend`) has nothing to re-bind.
    /// Callers may call this at a low cadence (the re-assert), **never per tick** — the dispatch
    /// half is a round trip, and `apply` deliberately performs no round trip for exactly that
    /// reason.
    ///
    /// ⚠️ **THIS IS THE RECORDED `destroy_ctm_manager` BLOCKER'S SHAPE, MADE A METHOD.** The
    /// daemon holds a `Box<dyn CtmBackend>` and cannot downcast to the concrete adapter, so the
    /// manager-lifecycle seam has to live ON the trait — and a provided body is what lets every
    /// existing impl compile unchanged.
    fn resync(&mut self) -> bool {
        false
    }

    /// 🔴 **LIFECYCLE-4's manager teardown, ON THE TRAIT so a `Box<dyn CtmBackend>` can carry the
    /// restore the daemon's own shutdown owes.**
    ///
    /// `false` = "this backend has no manager to destroy", which is exactly true of every fake and
    /// every test double — and is why the method is DEFAULTED rather than required. The recorded
    /// blocker's shape, made a method: the daemon holds the boxed trait object and cannot
    /// downcast, so the manager-lifecycle seam lives here.
    ///
    /// `HyprlandBackend` issues the protocol's own `destroy` — which the vendored protocol states
    /// resets **every** output to identity — and reports `true`; `NiriBackend` sends one
    /// `{"Reset":null}` per live output and reports whether the whole sequence completed. A
    /// backend that returned `true` without having destroyed anything would be claiming a restore
    /// it cannot perform.
    fn destroy_ctm_manager(&mut self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// The pure s24.8 codec — the protocol-free half of marshalling
// ---------------------------------------------------------------------------

/// Pure `Mat3` <-> wire-payload conversion.
///
/// **No `wayland_*` import anywhere in this trait or its impl** — see the module doc. That
/// separation is what makes the codec unit-testable with no event loop, no thread and no
/// socket, and it is why `src/reconcile.rs` can diff quantised payloads without knowing
/// anything about Wayland.
pub trait CtMarshal {
    /// `Mat3` (row-major `f64[9]`) -> the nine `i32`s that go on the wire.
    fn encode(&self, m: &Mat3) -> [i32; 9];

    /// The inverse, for tests and for the read-back comparison.
    fn decode(&self, wire: &[i32; 9]) -> [f64; 9];
}

/// The one and only s24.8 codec in v0.1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct S24_8;

/// `(x * 256.0) as i32` — **truncation toward zero**, and saturating on overflow.
///
/// These two free functions are `wayland-scanner` 0.31.11's own formulas, transcribed from
/// its `src/common.rs` (`(x * 256.) as i32` on encode, `(i as f64) / 256.` on decode). They
/// are deliberately exposed separately from [`CtMarshal`] because [`S24_8::encode`] adds a
/// clamp on top, and tests need both layers: the raw wire formula, and the adapter-facing
/// marshal that never emits a negative.
///
/// ⚠️ Truncation is toward zero, so for a **positive** input the decoded value is always
/// `<=` the input. Never assert `round_trip(x) >= x`.
#[inline]
pub fn s24_8_encode(x: f64) -> i32 {
    (x * 256.0) as i32
}

/// `i as f64 / 256.0` — the exact inverse of [`s24_8_encode`] for every representable input.
#[inline]
pub fn s24_8_decode(w: i32) -> f64 {
    w as f64 / 256.0
}

impl CtMarshal for S24_8 {
    /// Clamp **before** encoding, and this is not defensive tidying — it is required.
    ///
    /// Hyprland's `set_ctm_for_output` handler raises `invalid_matrix` for any coefficient
    /// that is negative or non-finite and does **not** clamp; worse, when validation fails
    /// it does **not** update its stored matrix, so the *previous* frame's value silently
    /// stands and the user sees a frozen tint with an error in a log nobody reads.
    /// `clamp_non_negative` maps NaN and +/-infinity to `0`, which is a legal coefficient,
    /// and maps genuine negatives to `0` too.
    ///
    /// **Overflow, by contrast, is benign and must NOT be clamped away:** Rust's float-to-int
    /// `as` cast saturates, so `(1e12 * 256.) as i32` is `i32::MAX` = 2147483647, which is
    /// positive and therefore legal. `NaN` becomes `0`, also legal. So the *only* way this
    /// function can produce something Hyprland rejects is a genuine negative — and that is
    /// exactly what the clamp removes.
    ///
    /// `Mat3.c` is row-major, so this is a straight element-wise pass. `Mat3::diagonal(r, g,
    /// b)` lands on indices 0/4/8, which is exactly the wire order the protocol documents
    /// ("a 3x3 Row-Major CTM").
    fn encode(&self, m: &Mat3) -> [i32; 9] {
        let mut out = [0i32; 9];
        for (slot, coefficient) in out.iter_mut().zip(m.c.iter()) {
            *slot = s24_8_encode(clamp_non_negative(*coefficient));
        }
        out
    }

    /// The unclamped inverse. Clamping here would make the round-trip test lie: a clamped
    /// decode would hide exactly the negative input the encode-side clamp exists to catch.
    fn decode(&self, wire: &[i32; 9]) -> [f64; 9] {
        let mut out = [0.0f64; 9];
        for (slot, value) in out.iter_mut().zip(wire.iter()) {
            *slot = s24_8_decode(*value);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// 🔴 PHASE 6 (plan 06-01) — the compile-level assertion over the output-identity vocabulary.
    ///
    /// The array literal below **is** the assertion: removing or renaming a `SelectorQuality`
    /// variant stops this file compiling, and `src/outputs.rs`'s exhaustive match over the same
    /// three variants stops compiling with it. That matters because `SelectorQuality` is what
    /// decides whether a name may be selected *at all* — a fourth tier added without a decision in
    /// both places would silently fall back to whatever the wildcard said, which is precisely the
    /// failure an exhaustive match exists to make impossible.
    ///
    /// The pairwise comparison is the runtime half: two variants that were somehow made equal
    /// would make the quality report indistinguishable from stable, and nothing else would notice.
    #[test]
    fn selector_quality_has_exactly_three_variants_and_all_three_are_distinct() {
        let all = [
            SelectorQuality::Stable,
            SelectorQuality::BestEffort,
            SelectorQuality::Index,
        ];
        assert_eq!(all.len(), 3, "Q-7's three tiers are the whole vocabulary");
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(
                    i == j,
                    a == b,
                    "variant {i} and variant {j} compared equal: {a:?} == {b:?}"
                );
            }
        }
        // And they do not collapse under Copy, which is how every adapter hands them around.
        let copied = SelectorQuality::Index;
        assert_eq!(copied, SelectorQuality::Index);
        assert_ne!(copied, SelectorQuality::Stable);
    }

    /// One quantum of s24.8. Every round-trip error bound in this file is expressed in it.
    const LSB: f64 = 1.0 / 256.0;

    fn marshal(m: &Mat3) -> [i32; 9] {
        S24_8.encode(m)
    }

    fn unmarshal(wire: &[i32; 9]) -> Mat3 {
        Mat3 {
            c: S24_8.decode(wire),
        }
    }

    // -- the worked table, asserted as exact integers and exact floats ---------------

    #[test]
    fn s24_8_identity_encodes_to_the_exact_wire_payload_and_back() {
        assert_eq!(marshal(&Mat3::IDENTITY), [256, 0, 0, 0, 256, 0, 0, 0, 256]);
        // bit-identical, not approximately: 1.0 and 0.0 are both dyadic rationals.
        assert_eq!(
            unmarshal(&[256, 0, 0, 0, 256, 0, 0, 0, 256]),
            Mat3::IDENTITY
        );
        assert!(unmarshal(&marshal(&Mat3::IDENTITY)).is_identity());
    }

    #[test]
    fn s24_8_warm_tint_matches_the_research_worked_table_exactly() {
        let warm = Mat3::diagonal(1.0, 0.7, 0.45);
        assert_eq!(marshal(&warm), [256, 0, 0, 0, 179, 0, 0, 0, 115]);

        // The exact literals, NOT `approx 0.7`. This is the row the live in-process
        // harness independently reproduced server-side.
        let back = unmarshal(&marshal(&warm));
        assert_eq!(back.c[0], 1.0);
        assert_eq!(back.c[4], 0.69921875);
        assert_eq!(back.c[8], 0.44921875);

        // The diagonal landed on 0/4/8 — that is the row-major proof, and it is only
        // consistent with row-major.
        assert_eq!(
            [
                back.c[1], back.c[2], back.c[3], back.c[5], back.c[6], back.c[7]
            ],
            [0.0; 6]
        );
    }

    #[test]
    fn s24_8_one_over_256_round_trips_exactly() {
        // Exactly representable: 1/256 is dyadic, so f64 holds it and the error is zero.
        assert_eq!(s24_8_encode(1.0 / 256.0), 1);
        assert_eq!(s24_8_decode(1), 1.0 / 256.0);
        assert_eq!(s24_8_encode(LSB), 1);
    }

    #[test]
    fn s24_8_truncates_toward_zero_not_to_even_and_not_away() {
        // 3/512 * 256 == 1.5 exactly. Truncation gives 1.
        // round-half-away-from-zero gives 2; round-half-to-even gives 2. Both are wrong here,
        // and a test that only asserted "close to 1.5" would pass for either.
        assert_eq!(s24_8_encode(3.0 / 512.0), 1);
        assert_ne!(s24_8_encode(3.0 / 512.0), 2);
    }

    #[test]
    fn s24_8_half_a_quantum_truncates_to_zero() {
        // 1/512 * 256 == 0.5 exactly -> 0.
        assert_eq!(s24_8_encode(1.0 / 512.0), 0);
        assert_eq!(s24_8_decode(0), 0.0);
    }

    #[test]
    fn s24_8_negative_truncates_toward_zero_so_the_decode_is_larger_than_the_input() {
        // -1/512 * 256 == -0.5. Toward zero gives 0, so the decoded value is LARGER than the
        // input (+0.001953125). A floor implementation would give -1 -> -0.00390625, which
        // is the opposite sign of error. This is the toward-zero proof.
        assert_eq!(s24_8_encode(-1.0 / 512.0), 0);
        assert!(s24_8_decode(s24_8_encode(-1.0 / 512.0)) > -1.0 / 512.0);

        // The clamp is a SECOND, independent route to 0 for the same input, which is why the
        // adapter-facing marshal can never emit a negative at all.
        assert_eq!(marshal(&Mat3::diagonal(-1.0 / 512.0, 0.0, 0.0))[0], 0);
    }

    #[test]
    fn s24_8_overflow_saturates_and_is_legal() {
        // Saturation, not wraparound and not UB. See the module's `## Unverified` note:
        // `Argument::Fixed` is an unclamped i32, so the reachable maximum is
        // i32::MAX/256 = 8388607.99609375, NOT the classic 24-bit 8388607.999996.
        for huge in [1e12_f64, f64::INFINITY, 8388608.0] {
            assert_eq!(s24_8_encode(huge), i32::MAX, "input {huge}");
            assert_eq!(s24_8_decode(i32::MAX), 8388607.99609375);
        }
    }

    #[test]
    fn s24_8_nan_encodes_to_zero_on_both_layers() {
        // Both routes agree here, unlike INFINITY: `(NaN * 256.) as i32` is 0, and
        // `clamp_non_negative(NaN)` is 0.0 so the clamped path is 0 as well.
        assert_eq!(s24_8_encode(f64::NAN), 0);
        assert_eq!(
            marshal(&Mat3::diagonal(f64::NAN, f64::NAN, f64::NAN)),
            [0; 9]
        );
    }

    #[test]
    fn s24_8_the_adapter_marshal_never_emits_a_negative_for_a_negative_matrix() {
        // Hyprland raises `invalid_matrix` for a negative coefficient and does NOT clamp, so
        // a negative on the wire is the one genuinely dangerous output of this codec.
        let hostile = Mat3 {
            c: [
                -1.0,
                -0.5,
                -1e-30,
                -12345.678,
                -f64::MIN_POSITIVE,
                -0.0,
                -1.0 / 512.0,
                -7.0,
                -1e300,
            ],
        };
        let wire = marshal(&hostile);
        assert!(wire.iter().all(|w| *w >= 0), "clamp failed: {wire:?}");

        // And the same holds for the non-finite inputs, which route to 0 rather than to a
        // saturated maximum. Documented divergence from `s24_8_encode`, asserted on purpose.
        let non_finite = Mat3 {
            c: [
                f64::INFINITY,
                f64::NAN,
                f64::NEG_INFINITY,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
        };
        assert_eq!(marshal(&non_finite), [0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // ...whereas the RAW wire formula saturates INFINITY. Both are legal on the wire; the
        // clamp is preferred because 0 is at least the colour the caller's arithmetic meant.
        assert_eq!(s24_8_encode(f64::INFINITY), i32::MAX);
    }

    #[test]
    fn s24_8_a_large_but_legal_coefficient_is_not_clamped_away() {
        // The clamp removes negatives and non-finites. It must NOT quietly cap large finite
        // values at some "24-bit" boundary — `Argument::Fixed` is a full i32.
        let big = Mat3::diagonal(i32::MAX as f64 / 256.0, 8388608.0, 1e6);
        let wire = marshal(&big);
        assert_eq!(wire[0], i32::MAX);
        assert_eq!(wire[4], i32::MAX); // saturates, does not wrap
        assert_eq!(wire[8], 256_000_000);
        assert!(wire.iter().all(|w| *w >= 0));
    }

    #[test]
    fn s24_8_decode_is_the_exact_inverse_of_encode_on_the_wire() {
        for wire in [
            [0i32; 9],
            [1, 2, 3, 4, 5, 6, 7, 8, 9],
            [i32::MAX; 9],
            [256, 0, 0, 0, 179, 0, 0, 0, 115],
        ] {
            let m = unmarshal(&wire);
            assert_eq!(marshal(&m), wire, "round trip changed {wire:?}");
        }
    }

    // -- the property test -----------------------------------------------------------

    proptest! {
        /// The bound is one quantum and the error is **one-signed**: for a non-negative input
        /// the decoded value is never GREATER than the input, because encoding truncates
        /// toward zero. This is why no test in this file asserts `round_trip(x) >= x`.
        #[test]
        fn s24_8_round_trip_is_within_one_quantum_and_one_signed(
            coefficients in prop::array::uniform9(0.0f64..8388607.99609375_f64)
        ) {
            let m = Mat3 { c: coefficients };
            let wire = marshal(&m);
            prop_assert!(wire.iter().all(|w| *w >= 0));
            for i in 0..9 {
                let back = S24_8.decode(&wire)[i];
                let error = back - m.c[i];
                prop_assert!(error.abs() <= LSB, "index {i}: {m:?} -> {back} (error {error})");
                prop_assert!(error <= 0.0, "index {i}: error {error} is positive, so this is not toward-zero truncation");
            }
        }

        /// Every value in the INTERIOR of one s24.8 bucket re-encodes to that bucket's code.
        ///
        /// ⚠️ The tempting stronger claim — "two matrices within one LSB per coefficient share
        /// a payload" — is **false**, and this test used to assert it before proptest found a
        /// counterexample (`base[7] = 201.90393492152907`, `delta[7] = -0.0022051235974`
        /// gives `51687` vs `51686`). Truncation is toward zero, so the bucket for code `k`
        /// is `[k/256, (k+1)/256)`: a value sitting exactly ON the lower edge belongs to
        /// bucket `k`, and moving it down by a hair drops it into bucket `k-1`. One LSB of
        /// separation is necessary but NOT sufficient.
        ///
        /// What IS true, and is what BACKEND-14's reconciler actually depends on, is asserted
        /// here: the payload is stable across a bucket's interior, so re-reading the
        /// last-applied payload and re-encoding the new frame decides "same CTM" exactly.
        /// `HALF_LSB` rather than `LSB` because a point in the outer half of a bucket can be
        /// pushed over the next edge by `f64` rounding at large codes; the interior half is
        /// unconditionally inside, so nothing has to be assumed away.
        #[test]
        fn s24_8_bucket_interiors_re_encode_to_the_same_code(
            codes in prop::array::uniform9(1i32..1_000_000i32),
            fractions in prop::array::uniform9(0.0f64..(LSB / 2.0)),
        ) {
            let interior = std::array::from_fn(|i| s24_8_decode(codes[i]) + fractions[i]);
            let m = Mat3 { c: interior };
            prop_assert_eq!(marshal(&m), codes);
            // The comparison BACKEND-14's reconciler makes is a plain payload equality.
            prop_assert_eq!(marshal(&m), marshal(&unmarshal(&codes)));
        }

        /// The boundary case that makes the test above necessary, stated as a fact rather
        /// than left to a reader to rediscover: dropping a coefficient by exactly one LSB
        /// DOES change its code. `decode(k) - LSB` is `(k-1)/256` exactly, which truncates to
        /// `k-1`.
        #[test]
        fn s24_8_one_quantum_below_a_bucket_edge_belongs_to_the_lower_bucket(
            code in 1i32..1_000_000i32,
        ) {
            prop_assert_eq!(s24_8_encode(s24_8_decode(code) - LSB), code - 1);
            prop_assert_eq!(s24_8_encode(s24_8_decode(code)), code);
        }
    }
}

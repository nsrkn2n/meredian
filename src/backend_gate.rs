//! BACKEND-11 — the compile-time half of backend selection.
//!
//! Features are ADDITIVE. There is deliberately NO "more than one backend" compile error: Cargo
//! resolves features as a UNION across the graph, separate dependencies can independently request
//! different features, and BACKEND-11 requires `cargo hack check --feature-powerset` to build
//! every combination — a pairwise check would make that command fail by construction.
//!
//! What IS enforced is the one case that is genuinely unbuildable: NO backend at all. `cfg`
//! predicates are OR-ed inside `all()`, hence `not(any(…))` rather than `!any(…)`.
//!
//! # ⚠️ PLACEMENT IS LOAD-BEARING
//!
//! A compile error at module scope fires whenever the module is COMPILED. Inside a
//! `#[cfg(feature = "backend-hyprland")] mod … { … }` it would never be compiled in the
//! zero-feature case and would silently do nothing — the exact bug this gate exists to catch.
//! `src/lib.rs` therefore declares `pub mod backend_gate;` UNCONDITIONALLY (plan 02-02 added that
//! line), and this file has no `cfg` attribute of its own on the compile error beyond the
//! `not(any(…))` predicate. Measured at the commit this plan started from: the zero-feature build
//! exited **0**, i.e. the gate was genuinely absent, so its absence is observable rather than
//! merely claimed.
//!
//! # `cargo-hack`: INSTALLABLE, AND NOW IN CI
//!
//! BACKEND-11's named command is `cargo hack check --feature-powerset`. It was not on this
//! machine's PATH when 02-05 ran, so plan 02-05 runs the full 16-combination powerset as a shell
//! loop and records the per-combination exit codes in `02-05-SUMMARY.md`. That loop was a
//! substitute for how the command runs HERE, not a change to what the command is — and the
//! substitute is now the fallback rather than the only option: cargo-hack 0.6.45 is reachable via
//! `nix shell nixpkgs#cargo-hack` (measured), so
//! `cargo hack --feature-powerset check --no-dev-deps` runs locally as well as in CI's `features`
//! job (`.github/workflows/ci.yml`, installed by `taiki-e/install-action@v2`).
//!
//! The offline substitute is kept because the Nix path is a network fetch and a git checkout
//! without it has nothing to run, and it carries a specific trap recorded in this phase's
//! `deferred-items.md` (D13): the feature list must be a shell ARRAY. As a space-joined STRING it
//! word-splits, so `"${FEATS[0]}"` yields the same first element on every iteration and a "16/16"
//! result is one build repeated sixteen times.

#[cfg(not(any(
    feature = "backend-hyprland",
    feature = "backend-gnome",
    feature = "backend-kwin",
    feature = "backend-x11",
)))]
compile_error!(
    "no backend feature enabled: rebuild with --features backend-hyprland \
     (or backend-gnome / backend-kwin / backend-x11)"
);

/// The backend features compiled into **this** build, in declaration order.
///
/// This is the one place that knows which `cfg` keys exist, and `crate::detect`'s "requested
/// backend was not compiled in" error reads its list from here — so the message a user sees cannot
/// disagree with what the binary actually contains.
///
/// The strings are the lowercase short forms (`"hyprland"`), not the Cargo feature keys
/// (`"backend-hyprland"`), because these are the same tokens the `backend` config key and CLI flag
/// accept; the translation from short form to feature key happens once, in the message
/// `crate::detect` builds, so a call site never has to spell both.
///
/// Returns a fresh `Vec` per call rather than a lazily built `&'static [&'static str]`: a static
/// slice would need a `OnceLock`/`LazyLock` to be honest about being built at most once, and this
/// is called at most once per error report. The signature and this paragraph agree.
///
/// Each element carries its OWN `#[cfg]`, which is the only reason this is a sequence of pushes
/// rather than a `vec![…]` literal — `vec!` has no per-element attribute syntax, so the
/// cfg-per-backend shape is not expressible any other way. The capacity is the number of
/// declared backend features, an upper bound fixed by the `cfg` keys rather than a guess.
///
/// 🔴 MEASURED — why the `#[allow]` below is load-bearing, and why no earlier phase saw the lint.
/// `clippy::vec_init_then_push` fires only when TWO OR MORE pushes survive, so every clippy run in
/// this project's history used the DEFAULT feature set (`backend-hyprland` + `dbus`), compiled
/// exactly ONE push, and stayed green. `cargo clippy --all-features --all-targets -- -D warnings`
/// — the command CI's `test` job runs — enables all four backends at once and fails with
/// `error: calls to push immediately after creation`. The fix the lint wants (a `vec![…]`
/// literal) is precisely the one the paragraph above rules out, so the allowance records a
/// false positive rather than a preference.
///
/// 🔴 08-02 — **THE FIFTH ENTRY HAS NO `#[cfg]`, AND THAT IS THE POINT RATHER THAN AN OMISSION.**
/// `src/adapters/niri.rs` imports `crate::backend`, `crate::core::mat3` and `serde_json` and no
/// protocol crate at all, so no Cargo feature compiles it in — it is present in EVERY
/// configuration, which is why the list cannot disagree with the binary about it. Each of the four
/// entries above is behind its own feature because the feature is what decides its existence;
/// niri's existence is a property of the source, so a `#[cfg(not(any(...)))]` guard here would be
/// decoration that could only ever be wrong.
///
/// ⚠️ **IT IS PUSHED LAST, AND THE POSITION IS NOT ARBITRARY.** The four cfg'd entries keep the
/// declaration order the file documents (and that
/// `backend_gate_reports_hyprland_in_the_default_build` pins on the FIRST element), while niri has
/// no cfg position to sit in. Appending it after the feature-ordered prefix is the only arrangement
/// that leaves both properties true at once.
///
/// ⚠️ **THE ZERO-BACKEND `compile_error!` ABOVE IS UNAFFECTED**, and deliberately: niri adds no
/// feature, so it cannot satisfy the gate and the four-backend requirement still means four
/// features. A build with none of them remains unbuildable on purpose.
#[allow(clippy::vec_init_then_push)]
pub fn compiled_backends() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::with_capacity(5);
    #[cfg(feature = "backend-hyprland")]
    v.push("hyprland");
    #[cfg(feature = "backend-gnome")]
    v.push("gnome");
    #[cfg(feature = "backend-kwin")]
    v.push("kwin");
    #[cfg(feature = "backend-x11")]
    v.push("x11");
    // 08-02 / D19: ungated, unconditional, last. See the doc above.
    v.push("niri");
    v
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(all(test, feature = "backend-hyprland"))]
mod tests {
    use super::compiled_backends;

    /// Gated on the feature, not merely on `test`: the claim is about the DEFAULT feature set, so
    /// it is only true when `backend-hyprland` is on. Under, say,
    /// `--no-default-features --features backend-x11` this whole module vanishes and the
    /// assertion is honestly absent rather than silently false.
    ///
    /// ⚠️ Assertions are on the FIRST element only, never on the length. A future two-feature
    /// build would then fail this test for no reason at all, and a test that fails on a correct
    /// build gets deleted rather than fixed.
    #[test]
    fn backend_gate_reports_hyprland_in_the_default_build() {
        let got = compiled_backends();
        assert_eq!(
            got.first().copied(),
            Some("hyprland"),
            "default = [\"backend-hyprland\"] must put hyprland first; got {got:?}"
        );
    }

    /// The zero-length case is the one this file's compile error handles, and it is UNREACHABLE as
    /// a runtime observation: with no backend feature on, the crate does not compile. This test
    /// pins that reasoning so a later reader does not "helpfully" add a runtime branch for it —
    /// such a branch would be dead code in every build that can exist.
    #[test]
    fn backend_gate_zero_length_is_unreachable_because_the_crate_would_not_compile() {
        assert!(
            !compiled_backends().is_empty(),
            "a build with no compiled backends cannot exist: the module-scope compile error above \
             rejects it first"
        );
    }
}

/// 🔴 **08-02 / D19: the UNGATED half, and it is deliberately NOT inside the feature-gated module
/// above.**
///
/// The claim under test is that `niri` survives EVERY feature combination — including the ones that
/// do not compile the Hyprland backend. Gating this module on `backend-hyprland` would make the
/// witness absent in exactly the builds where it is worth something: a `#[cfg]` on the entry itself
/// would be invisible to a hyprland-only build, which is the shape 08-01's M9 measured (gating
/// `niri` on `backend-hyprland` was green under that gate and red under a source-shape witness).
#[cfg(test)]
mod ungated_tests {
    use super::compiled_backends;

    /// The entry exists in every build, so `select(Some(Niri))` can be honoured rather than
    /// refused as "not compiled in".
    #[test]
    fn backend_gate_reports_niri_unconditionally() {
        let got = compiled_backends();
        assert!(
            got.contains(&"niri"),
            "niri is ungated — the adapter is always compiled, so the list cannot disagree with \
             the binary; got {got:?}"
        );
        // …and the four cfg'd entries keep their order ahead of it, which is what makes the
        // hyprland-first assertion in the gated module still true.
        assert_eq!(
            got.last().copied(),
            Some("niri"),
            "niri is pushed last: {got:?}"
        );
        assert_eq!(
            crate::detect::select(Some(crate::detect::CompositorKind::Niri)),
            Ok(crate::detect::CompositorKind::Niri),
            "a `backend = \"niri\"` selection must be honourable"
        );
    }

    /// The zero-backend `compile_error!` still means four FEATURES: niri contributes none, so the
    /// gate's own text is unchanged and a zero-backend build is still unbuildable on purpose.
    #[test]
    fn niri_adds_no_feature_so_the_zero_backend_gate_is_unchanged() {
        assert_eq!(
            crate::detect::CompositorKind::Niri.feature_key(),
            None,
            "niri needs no rebuild, so a `--features` hint for it would be a lie"
        );
        assert!(
            detect_compile_error_names_four_features(),
            "the compile_error! above still names exactly the four backend features"
        );
    }

    /// The gate's own text, read from this file rather than restated: a fifth backend in the error
    /// message would claim a feature that does not exist.
    fn detect_compile_error_names_four_features() -> bool {
        let src = include_str!("backend_gate.rs");
        let gate = src
            .split("compile_error!(")
            .nth(1)
            .expect("the compile error is present");
        gate.contains("backend-hyprland")
            && gate.contains("backend-gnome")
            && gate.contains("backend-kwin")
            && gate.contains("backend-x11")
            && !gate.contains("backend-niri")
    }
}

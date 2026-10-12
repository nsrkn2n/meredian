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
#[allow(clippy::vec_init_then_push)]
pub fn compiled_backends() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::with_capacity(4);
    #[cfg(feature = "backend-hyprland")]
    v.push("hyprland");
    #[cfg(feature = "backend-gnome")]
    v.push("gnome");
    #[cfg(feature = "backend-kwin")]
    v.push("kwin");
    #[cfg(feature = "backend-x11")]
    v.push("x11");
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

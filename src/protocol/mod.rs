//! Generated bindings for `hyprland_ctm_control_v1`, from the VENDORED XML.
//!
//! # WHERE THE BINDINGS COME FROM — and the only two ways they could
//!
//! 1. [`protocols/hyprland-ctm-control-v1.xml`](../../protocols/hyprland-ctm-control-v1.xml),
//!    vendored into this repository and hash-pinned. This is the ONLY source. The generated
//!    API below is produced from those bytes at build time, so it cannot drift from the
//!    protocol revision this file claims.
//! 2. Never the LGPL-only `wayland-protocols-hyprland` mirror, which is not in
//!    `Cargo.toml` and must never be added — see the PROVENANCE block below.
//!
//! # PROVENANCE of `protocols/hyprland-ctm-control-v1.xml`
//!
//! * **Canonical URL** (fetched 2026-10-04, byte-for-byte, never edited):
//!   `https://raw.githubusercontent.com/hyprwm/hyprland-protocols/main/protocols/hyprland-ctm-control-v1.xml`
//! * **Size / digest:** 4425 bytes,
//!   `sha256 7e1bef7a2a935c05a7fb65d1bf98c2434037d869276248c926b56ea80a8bd2f4`.
//!   The shipped file is byte-identical to upstream: no provenance comment was inserted
//!   into it, because a comment would change that digest and destroy the property that
//!   makes it useful — `sha256sum protocols/hyprland-ctm-control-v1.xml` must print the
//!   value above, and nothing else. This block is where the provenance lives instead.
//! * **The same file is what hyprsunset consumes**, so this is not a private fork.
//!   `hyprwm/hyprsunset`'s `CMakeLists.txt` line 104 reads
//!   `pkg_check_modules(hyprland_protocols_dep REQUIRED IMPORTED_TARGET hyprland-protocols>=0.4.0)`
//!   and line 108 reads
//!   `protocolnew("${HYPRLAND_PROTOCOLS}/protocols" "hyprland-ctm-control-v1" true)`,
//!   generating its bindings from the installed copy of this exact file. Verified against
//!   upstream on 2026-10-04; `hyprland-protocols` was then at version 0.7.1.
//! * **There is no standalone `hyprland-ctm-control` repository.** All three plausible
//!   spellings 404 against the GitHub API (checked 2026-10-04):
//!   `Vaxry/hyprland-ctm-control`, `Vaxry/hyprland-ctm-control-manager`,
//!   `hyprwm/hyprland-ctm-control`. `hyprwm/hyprland-protocols` is 200. So there is
//!   nowhere else for these bindings to come from.
//! * **The LGPL-only `wayland-protocols-hyprland` mirror is deliberately NOT used.** It
//!   vendors the same XML under LGPL-3.0, which would place a licensing obligation on
//!   this GPL project's protocol bindings for no gain, and it is not the file hyprsunset
//!   consumes. `grep -i 'protocols-hyprland' Cargo.toml` must stay empty.
//! * **Licence:** BSD-3-Clause — THREE numbered conditions plus the non-endorsement
//!   clause, taken from the XML's own `<copyright>` element. Reproduced in
//!   `LICENSES/hyprland-ctm-control-v1-BSD-3-Clause.txt`. BACKEND-3's text in
//!   `.planning/REQUIREMENTS.md` says "BSD-2-Clause"; that is a recorded, deliberate
//!   correction, because a two-clause notice for a three-clause work misstates the
//!   grantor's terms. The upstream repository's own LICENSE file says
//!   "BSD 3-Clause License" and agrees.
//!
//! # TWO DEVIATIONS FROM BACKEND-3's WORDING, both deliberate
//!
//! 1. **NO `build.rs`.** BACKEND-3 says "code-generated in `build.rs`". There is
//!    deliberately no build script, because `wayland-scanner` 0.31.11 sets
//!    `autobins = false`, declares no `[[bin]]` and ships no `main.rs`: it is a
//!    **proc-macro-only** crate, so the `client-header` command recorded in
//!    02-CONTEXT.md does not exist and cannot be run. The in-crate proc macro below is
//!    exactly how the currently-published `wayland-protocols-wlr` 0.3.12 solves the
//!    identical problem — XML vendored into the package, macro invoked in-crate, no
//!    build script.
//! 2. **The bindings are NOT committed as expanded `.rs`.** They are generated during the
//!    build from the pinned XML. `cargo expand`, the only route to a committed `.rs`,
//!    needs a nightly toolchain, which this repository does not have — a real
//!    constraint, not a preference.
//!
//! Everything those words were FOR is preserved: the bindings come from the vendored XML
//! and from nowhere else, never from the LGPL mirror; the API is pinned to a vendored
//! protocol revision whose digest a reviewer can check in one command; and the build
//! needs no codegen step at any call site.
//!
//! # `wayland-backend` MUST be a direct dependency
//!
//! `wayland_client` re-exports plenty of `wayland_backend` items, but the generated
//! `__interfaces` module names the **bare crate path**
//! `wayland_backend::protocol::Interface`, which is not among them. Relying on the
//! transitive dependency therefore fails with
//! `error[E0433]: cannot find module or crate wayland_backend`. It is declared
//! `optional = true` only to keep it out of the zero-backend build (BACKEND-11's powerset
//! includes `--no-default-features`, and CORE-15's manifest gate reads `[dependencies]`).
//! It is nameable at the macro site whenever `backend-hyprland` is on, which is exactly
//! when the macro runs.
//!
//! # The XML path is resolved relative to `CARGO_MANIFEST_DIR`
//!
//! That is the **crate root**, not this source file's directory. `"../protocols/…"` fails
//! at build time with `Failed to open protocol file <manifest>/../protocols/…`.

#![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
#![allow(
    non_upper_case_globals,
    non_snake_case,
    unused_imports,
    missing_docs,
    clippy::all
)]

#[cfg(feature = "backend-hyprland")]
pub mod hyprland_ctm_control_v1 {
    //! Client-side API. Module and type names come from the XML: the PROTOCOL is
    //! `hyprland_ctm_control_v1`, the INTERFACE is `hyprland_ctm_control_manager_v1`.
    //!
    //! Verified generated shapes (BACKEND-4/5 depend on all three):
    //!
    //! ```text
    //! pub mod __interfaces { pub static HYPRLAND_CTM_CONTROL_MANAGER_V1_INTERFACE:
    //!                          wayland_backend::protocol::Interface; }
    //! impl HyprlandCtmControlManagerV1 {
    //!     fn set_ctm_for_output(&self, output: &WlOutput,
    //!         mat0: f64, …, mat8: f64);   // `output` FIRST, then row-major mat0..mat8
    //!     fn commit(&self);               // ZERO arguments
    //!     fn destroy(&self);              // ZERO arguments — NOT Proxy::destroy(&qh, ())
    //! }
    //! impl HyprlandCtmControlManagerV1 { pub enum Event { Blocked } }   // exactly ONE variant
    //! ```
    //!
    //! `Event` is generated `#[non_exhaustive]`, which only bites ACROSS a crate
    //! boundary. Inside this crate the enum is exhaustive, so a match must NOT carry a
    //! `_` arm: that is an `unreachable_patterns` warning. Write `let cli::Event::Blocked = e;`
    //! — no wildcard, no `#[allow]`.
    pub mod client {
        // REQUIRED, not decorative: this is how the generated code refers to its own
        // crate. `wayland_client::protocol::*` is what makes `wl_output` nameable inside
        // `set_ctm_for_output`'s signature.
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/hyprland-ctm-control-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/hyprland-ctm-control-v1.xml");
    }

    /// Server-side API. **TEST-ONLY**: compiled only under `cfg(test)`, so the shipped
    /// binary never links `wayland-server`. This half exists for one reason — the Q-17
    /// harness in `super::harness` needs a real peer to speak the real protocol to — and
    /// `wayland-server` is a `[dev-dependencies]` entry for exactly that reason. A
    /// `Display`/`ListeningSocket` in a shipped binary would be a real defect.
    ///
    /// Verified generated shapes, and the two that have already bitten:
    ///
    /// ```text
    /// pub enum Request { SetCtmForOutput { output, mat0 … mat8 }, Commit, Destroy }
    /// impl HyprlandCtmControlManagerV1 { pub fn blocked(&self); }
    /// ```
    ///
    /// * `Request` has **no lifetime parameter** — the scanner gives a lifetime only to the
    ///   *sender* side — so writing `Request<'static>` is `error[E0107]`.
    /// * `Request` **is** `#[non_exhaustive]`, hence the required `_ => {}` arm.
    /// * The event method is named after the EVENT, `blocked`, with **no `send_` prefix**.
    #[cfg(test)]
    pub mod server {
        // `use wayland_server;` is required for the same reason `use wayland_client;` is on
        // the client side: it is how the generated code names its own crate.
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/hyprland-ctm-control-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/hyprland-ctm-control-v1.xml");
    }
}

/// The Q-17 in-process fake compositor — a real `wayland_server::Display` on its own thread,
/// advertising the **real** generated interface descriptors, so a real client speaks the real
/// protocol to it over a `UnixStream::pair()`. No compositor and no `Display` socket is
/// needed: `UnixStream::pair()` is enough, which is why this runs anywhere.
///
/// `feature = "backend-hyprland"` is **required** in addition to `test`, and not merely
/// tidy: without it the `#[no-default-features]` test build would compile this module with
/// neither the generated `client`/`server` halves nor `wayland_client` present, and fail with
/// `E0433`. Verified red — see 02-02-SUMMARY.md.
///
/// ⚠️ **`pub(crate)`, widened by plan 02-03 and only for this.** 02-02 declared the module
/// private, which is right for its own tests (they live in this subtree) but leaves plan
/// 02-03's adapter tests unable to name it: measured `error[E0603]: module `harness` is
/// private` / ``struct `FakeCompositor` is not publicly re-exported`` at
/// `src/adapters/hyprland.rs`. `02-03-PLAN.md`'s `key_links` require exactly this edge — its
/// harness-backed BACKEND-4/5/6/8 tests must drive the adapter from `src/adapters/`, and a
/// scratch transcription of the fixture would duplicate 625 lines of 02-02's work and prove
/// nothing about the real one. So the visibility is widened and NOTHING else changes: the gate
/// above still compiles this out of every shipped build, and no item inside was made more
/// public than it already was (`FakeCompositor`, `Recorded` were already `pub`). This is the only
/// edit any plan after 02-02 makes to this file.
#[cfg(all(test, feature = "backend-hyprland"))]
pub(crate) mod harness;

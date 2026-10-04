//! PLACEHOLDER — owned by plan 02-03 (BACKEND-4, BACKEND-5, BACKEND-8). Do not implement in this plan.
//!
//! The one adapter that moves pixels: registry bind, N x `set_ctm_for_output` then exactly one
//! `commit`, and the every-output invariant (BACKEND-6) because `destroy` resets ALL outputs
//! to identity. The only adapter with a `wayland_client` import, which is why its declaration
//! in `super` carries `#[cfg(feature = "backend-hyprland")]`: `wayland-client` is optional and
//! reachable only through that feature, so an ungated declaration fails three of the seven
// non-empty feature combinations with `error[E0433]`.

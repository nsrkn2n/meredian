// FIXTURE: a planted CORE-15 violation. Never compiled — Cargo only auto-discovers
// integration tests from `tests/*.rs` at the top level, so `tests/fixtures/**` is inert
// data. That is what lets this file contain an unresolvable `use` at all.
//
// This is the ONLY banned token on this line, and it sits in real code — not in a
// comment, not inside `#[cfg(test)]`. `meredian-ci core-boundary --root` here MUST exit
// non-zero and name this file and this line.
use wayland_client::protocol::hyprland_ctm_control_v1::zv1::ctm_control_v1::Request as _;

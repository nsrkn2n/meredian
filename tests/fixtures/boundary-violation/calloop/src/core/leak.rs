// FIXTURE: a planted CORE-15 violation for the dependency this phase had to permit. Never compiled —
// Cargo only auto-discovers integration tests from `tests/*.rs` at the top level, so
// `tests/fixtures/**` is inert data. That is what lets this file contain an unresolvable `use`.
//
// WHY THIS FIXTURE EXISTS. Phase 3 removed `calloop` from `BANNED_DEPS` (the manifest witness) and
// from the two needle lists in tests/core_boundary.rs, because none of those three can distinguish
// "a core-adjacent dependency exists" from "a core FILE imports it". The surviving witness is
// `check_core`'s code list, which still carries the name. This fixture is the proof that it does.
//
// This is the ONLY banned token on this line, and it sits in real code — not in a comment, not inside
// `#[cfg(test)]`. `meredian-ci core-boundary --root` here MUST exit non-zero and name this file and
// this line.
use calloop::EventLoop as _;

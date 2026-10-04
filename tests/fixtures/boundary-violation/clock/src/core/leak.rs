// FIXTURE: a planted CORE-15 violation (extended ban). Never compiled.
//
// CORE-15's own three names are `wayland_*`, `zbus` and `zvariant`; the gate is EXTENDED
// past them because time-as-data makes any direct clock read in core a CORRECTNESS bug,
// not merely a layering smell. Core is handed a `TimeSample` and must never call `now()`.
pub fn elapsed() -> u128 {
    std::time::Instant::now().elapsed().as_millis()
}

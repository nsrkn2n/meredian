// FIXTURE: a planted CORE-15 violation. Never compiled.
//
// The gate scans ONLY `src/core/**` plus the `[dependencies]` table. `src/config.rs` is a
// SIBLING and `std::fs` is legal there — it is the config *reader*. The same read inside
// `src/core/` is a violation, because core reads nothing at runtime.
pub fn read_config() -> String {
    std::fs::read_to_string("config.toml").unwrap_or_default()
}

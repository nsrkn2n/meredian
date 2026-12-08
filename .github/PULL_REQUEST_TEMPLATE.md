## Summary

What does this change, and why?

## Related issue

Closes #

## Testing

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --all-features --all-targets -- -D warnings`
- [ ] `cargo nextest run --all-features` (or `cargo test --workspace`)
- [ ] `cargo run --quiet --bin meredian-ci -- core-boundary`

## Real-desktop testing

If this touches a backend, scheduling, fades or output selection: which compositor and version did
you test on, and what did you actually see on the panels? Screenshots do not capture the CTM tint,
so describe the visible result or attach a photo.

## Documentation

- [ ] README / `docs/` updated if behavior or commands changed
- [ ] `CHANGELOG.md` updated for user-visible changes

See [CONTRIBUTING.md](../CONTRIBUTING.md) for the areas where help is most needed. Keep changes
focused; open an issue first for a new backend, a config-format change or a scope change.

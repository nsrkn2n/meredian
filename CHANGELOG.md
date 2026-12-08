# Changelog

All notable changes to Meredian are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- README quickstart, troubleshooting, and a comparison of Meredian's CTM approach with typical
  gamma-based night-light tools.
- `CONTRIBUTING.md`, issue templates, a pull-request template, a security policy and a code of
  conduct.
- A `nix run github:nsrkn2n/meredian -- probe` path via a new `apps` flake output.
- A 1280x640 social preview image for GitHub link sharing (`docs/social-preview.png`).

## [0.1.0] - 2026-10-13

### Added

- First release, "First Light".
- Night-light scheduling from a four-tier location chain: config coordinates, manual times,
  GeoClue2, then a cached location fix. Failures are advisory and reported in `meredian status`.
- Elevation overrides, apparent upper-limb defaults and a polar policy for days without a horizon
  crossing.
- Configurable fade-in / fade-out by interpolating the 3x3 color matrix, with separate warm and
  cool durations.
- Per-output selection with documented name resolution, plus `meredian probe`, `meredian status`,
  `meredian outputs`, `meredian check-config`, `meredian check-session`, `meredian toggle`, `meredian on`,
  `meredian off` and `meredian reset`.
- A compositor adapter layer: Hyprland CTM writes, a niri fork path, and honest probe-only reporting
  for GNOME/Mutter, KWin and X11.
- A systemd user service, a Home Manager module, a Nix package and flake, and a D-Bus control
  surface.
- Documentation covering color science, GeoClue authorization, the niri backend, outputs reports
  and the polar policy.

[Unreleased]: https://github.com/nsrkn2n/meredian/compare/v0.1...HEAD
[0.1.0]: https://github.com/nsrkn2n/meredian/releases/tag/v0.1

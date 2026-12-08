# Contributing to Meredian

All contributions are welcome. Bug reports, a correction to the docs, a note about what your
desktop actually does, a new test, a fix, or a whole new backend — all of it helps.

Meredian is early (v0.1) and has been developed on a single machine running niri. Most of the
logic is covered by automated tests, but the interesting part happens on real desktops with real
panels. That means the most valuable contribution right now is **another person's machine**.

## Where we need contributors most

### 1. Live Hyprland testing

The Hyprland write path is implemented and covered by protocol-level tests, but nobody has watched
it on a real Hyprland session yet. If you run Hyprland, please check:

- `meredian probe` on your session — does it find `hyprland_ctm_control_manager_v1`, and what does
  it report for `render:non_shader_cm`?
- Whether the screen actually warms and cools across a fade, smoothly and without flicker.
- Whether `hyprctl monitors -j | jq '.[].ctm'` becomes non-null after a write.
- What happens with `hyprsunset` or another night-light tool running at the same time; Meredian is
  supposed to report the conflict rather than fight over the display.
- Multiple monitors: selecting one output, mirrored pairs, and a monitor hotplugged mid-fade.
- Recovery after DPMS off→on, a modeset, or a compositor restart.
- Fullscreen video, photos and games — these can bypass the external CTM by design, and we need to
  know how often that happens in practice.

### 2. niri, both the fork and upstream

The niri backend works against a fork that adds the `ColorMatrix` output action. Still unverified:

- The visible tint across a fade on **both** panels (the fork reports `Applied`, but no read-back
  proves the pixels changed).
- Smoothness across the 300-second re-assert boundary.
- A monitor unplugged and replugged during a fade — the newcomer should arrive already tinted.
- The exact refusal text from **upstream** niri, which has no `ColorMatrix` action.

If you test the niri path, end with `meredian reset`: the daemon's own shutdown does not restore
the panels on that backend. Exact commands are in `.planning/gsd-autonomous-needs-human.md` §27.

### 3. Other window managers and desktop environments

Today GNOME/Mutter, KWin and X11 are probe-only — Meredian reports what it finds and writes
nothing. We need people to confirm those reports on real sessions:

- **GNOME / Mutter 45+** — does `SetOutputCTM` remain a no-op (exit 2)?
- **KDE Plasma 6 / KWin** — does probing report `Temperature` with no write path, and does its
  night-light `preview()` really expire after 15 seconds?
- **X11** — does probing report `Gamma` as probe-only, with `authoritative: false`?
- **Any other compositor with a real 3×3 colour-matrix surface** — tell us what it exposes. That is
  the starting point for a new backend.

Compositors with no CTM surface are deliberately out of scope; see `.planning/PROJECT.md`.

### 4. Session, service and packaging

- Starting the systemd user service under **UWSM** and under a plain display manager (GDM, SDDM,
  LightDM). `TZ`, `WAYLAND_DISPLAY`, `DISPLAY`, `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS`
  must reach the daemon in both cases, or the schedule can fire an hour off.
- Real suspend/resume and a real daylight-saving boundary during a long-running fade.
- Live systemd watchdog supervision and the restore of normal colors when the service stops.
- Installing the packaged unit and desktop file on a real system.

### 5. Code and tests

- New backends behind the `CtmBackend` seam in `src/backend.rs`; each adapter lives in
  `src/adapters/`.
- Tests using the existing fake backend in `tests/` — especially cases that are hard to reproduce
  on hardware.
- Bug fixes in the config, scheduling, fade, output-selection and D-Bus control code.

The pure core in `src/core/` must stay free of protocol, I/O and clock dependencies. The
`meredian-ci core-boundary` check enforces this, so run it before opening a pull request.

### 6. Documentation and usability

- Quickstart and troubleshooting recipes that work on a real machine.
- Plain-language explanations of the more unusual features — automatic sunrise/sunset scheduling,
  per-output control, mirrored pairs, honest status reporting — without hiding the technical
  detail that makes Meredian different.
- Corrections to `docs/` and to the README whenever real hardware disagrees with them.

## Reporting a problem

Please include:

- your compositor and its version, and your Linux distribution;
- the output of `meredian probe`, `meredian status` and `meredian outputs --json`;
- the config file you used (remove anything private first);
- the exact command you ran, what you expected, and what happened instead;
- relevant logs, for example `journalctl --user -u meredian`.

Screenshots and screen recordings do not contain the tint (the transform happens after capture),
so describe what you saw on the panels or send a photo.

## Before opening a pull request

Run the same checks CI runs:

```sh
cargo fmt --all -- --check
cargo clippy --all-features --all-targets -- -D warnings
cargo nextest run --all-features          # cargo test --workspace also works
cargo run --quiet --bin meredian-ci -- core-boundary
```

Keep changes focused, and open an issue first for anything large — a new backend, a config format
change, or a change to the project's scope. That way we can agree on the shape before you spend
time on it.

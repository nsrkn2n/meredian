# Meredian

A night-light daemon for Linux desktops. Meredian applies a warm tint to your
displays by driving the compositor's **color matrix** (CTM) control surface —
on a schedule, with smooth fades — on any window manager or desktop
environment that supports the feature.

## Features

- **Automatic sunrise/sunset scheduling** — `mode = "auto"` resolves a location through a
  four-tier chain and computes the transitions from real solar times:
  1. `[location] lat` / `lon` in the config file — a place you named is a place you specified, so
     geoclue is never contacted at all;
  2. manual `[schedule]` on/off times — no location machinery wanted;
  3. GeoClue2, when it is running and answering;
  4. the cached last fix, at `~/.local/state/meredian/location.toml`.

  Errors at every tier are **advisory, never fatal**: geoclue absent, denied, or returning nothing
  leaves the daemon running and scheduling from whatever the chain resolved. `meredian status` names
  the reason, with the retry count, rather than showing silence.
  Authorisation needs the shipped `org.meredian.Meredian.desktop` file plus one of geoclue's three
  routes — see [docs/geoclue-authorization.md](docs/geoclue-authorization.md), which also names the
  `whitelist=` stanza that authorises *agents* and does nothing for applications.
- **Elevation overrides** — `[location] elevation_high_deg` / `elevation_low_deg`. Any finite
  degree of depression in `-1.0..=18.0` is honoured: deeper moves the evening transition later and
  the morning one earlier, and a negative value starts it while the sun is still above the horizon.
  Omit them for the apparent upper-limb crossing.
- **The polar policy** — above the polar circle a day with no horizon crossing is treated as that
  phase for the whole local day and re-evaluated at every midnight, so the sun's return gets a real
  deadline. `meredian status` names the policy rather than leaving a screen that never tints. See
  [docs/polar-policy.md](docs/polar-policy.md).
- **Manual schedule override** — prefer explicit on/off times? Specify them yourself.
- **Fade-in / fade-out** — configurable transition duration when the tint engages or
  releases (interpolates the 3x3 matrix coefficients over time).
- **Tint specification** — control how warm the screen gets.
- **Per-output control** — target individual monitors by name.
- **On/off switch** — daemon can be toggled (e.g. from a keybind calling the daemon).
- **Compositor backends** — a small adapter layer translates Meredian's neutral core
  into whatever control surface each WM/DE exposes.

## How It Works

Meredian targets the display **color transformation matrix (CTM)**: a 3x3 matrix
applied to linear RGB (`R' = M * [R, G, B]`), exposed by compositors that support
the feature. Warm tints scale down the blue/green channels relative to red.
Compositor-specific backends (e.g. IPC, protocol extensions, or DRM properties)
plug into a shared core, so any WM/DE with a color-matrix control surface can be
supported.

> Note: a linear 3x3 matrix can tint/scale channels but cannot bend the gamma
> curve like a real temperature ramp. Curve-based tools target gamma LUT
> interfaces instead; Meredian focuses on the color-matrix surface.

## Status

Work in progress — scaffold only.

## License

GPL-3.0-or-later — see [LICENSE](LICENSE).

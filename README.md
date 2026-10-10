# Meredian

A night-light daemon for Linux desktops. Meredian applies a warm tint to your
displays by driving the compositor's **color matrix** (CTM) control surface —
on a schedule, with smooth fades — on any window manager or desktop
environment that supports the feature.

## Planned Features

- **Automatic sunrise/sunset scheduling** — get your location from geoclue and compute
  sunset/sunrise times automatically. No fixed times needed. Automatic location is
  **advisory, never fatal**: geoclue being absent, denied, or returning nothing leaves the daemon
  running on your manual times. Authorisation needs the shipped
  `org.meredian.Meredian.desktop` file plus one of geoclue's three routes — see
  [docs/geoclue-authorization.md](docs/geoclue-authorization.md), which also names the `whitelist=`
  stanza that authorises *agents* and does nothing for applications.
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

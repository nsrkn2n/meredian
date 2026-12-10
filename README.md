<p align="center">
  <img src="logo.png" alt="Meredian — a red-to-orange circle beside the word Meredian" width="600">
</p>

# Meredian

A night-light daemon for Linux desktops. Meredian applies a warm tint to your
displays by driving the compositor's **color matrix** (CTM) control surface —
on a schedule, with smooth fades — on any window manager or desktop
environment that supports the feature.

[![CI](https://github.com/nsrkn2n/meredian/actions/workflows/ci.yml/badge.svg)](https://github.com/nsrkn2n/meredian/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/nsrkn2n/meredian)](https://github.com/nsrkn2n/meredian/releases)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](rust-toolchain.toml)

> **New here?** Start with [Get started](#get-started), [Configuration basics](#configuration-basics) and
> [Troubleshooting](#troubleshooting). Everything from [How It Works](#how-it-works) onward is the detailed
> technical reference — all of it describes features Meredian actually ships.

- [Requirements](#requirements) · [Install](#install) · [Quick start](#quick-start) · [Configuration basics](#configuration-basics)
- [Everyday commands](#everyday-commands) · [Troubleshooting](#troubleshooting) · [Technical reference](#how-it-works) · [Limits](#known-limitations)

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
  releases, with a separate time for warming and cooling (interpolates the 3x3 matrix
  coefficients over time).
- **Tint specification** — control how warm the screen gets.
- **Per-output control** — target individual monitors by name; the name-resolution chain is
  documented below, including which step each output resolves by and what happens when a
  selector matches nothing.
- **On/off switch** — daemon can be toggled (e.g. from a keybind calling the daemon).
- **Wake and lock handling** — after a sleep/hibernation resume or a session lock, the
  warm/neutral status is reset either against the schedule for the current time and timezone
  or against the last status you set by hand (`[wake] mode`, fed by systemd-logind events).
- **Compositor backends** — a small adapter layer translates Meredian's neutral core
  into whatever control surface each WM/DE exposes.

## Why Meredian?

The name is a mash-up of **meridian** — the sun's high point that the schedule
follows — and **red**, the warm end of the spectrum the tint moves toward. It's
the red line in the logo, and the solar line the daemon computes from.

The popular alternatives are `hyprsunset` on Hyprland, `wlsunset` and
`gammastep` (plus the older `redshift`) elsewhere, and the built-in GNOME and
Plasma night-light features. Meredian is built around a different control
surface and a different standard of honesty about what it can actually do.

✓ yes · ≈ partial/workaround · ✗ no documented support

| Feature | Meredian | hyprsunset | wlsunset | gammastep / redshift | GNOME / Plasma built-in |
|---|---|---|---|---|---|
| **3×3 CTM + configurable tint spec** | ✓ | ✓¹ | ✗ gamma tables | ✗ gamma ramps | ✗ built-in switch |
| **Solar schedule with manual fallback** | ✓ | ✗ wall-clock profiles | ≈ manual coordinates only | ✓ | ✓ |
| **Advisory failures + honest status** | ✓ | ✗ | ✗ | ✗ | ✗ |
| **Elevation overrides** | ✓ | ✗ | ✗ | ✗ | ✗ |
| **Polar-day policy** | ✓ | ✗ | ✗ | ✗ | ✗ |
| **Separate warm/cool fades** | ✓ | ✗ | ≈ one duration, manual times only | ≈ one interval | ≈ Plasma custom times only |
| **Per-output control** | ✓ | ✗ | ≈ select outputs, settings shared | ≈ X11 `crtc=` only | ✗ all outputs |
| **On/off, D-Bus + reset on stop** | ✓ | ≈ `hyprctl`, no D-Bus | ≈ SIGUSR1 | ✗ | ≈ GSettings/tray |
| **Backend/refusal reporting** | ✓ `status`, `probe`, JSON | ✗ | ✗ | ✗ | ✗ |
| **Cross-compositor adapter layer** | ✓ | ✗ Hyprland only | ✗ wlroots gamma only | ≈ X11 + wlroots, gamma only | ✗ one desktop only |

¹ hyprsunset does write a CTM on Hyprland, but only a diagonal matrix derived
from Kelvin + gamma. Redshift is unmaintained; gammastep is its maintained fork.
See the [Hyprland wiki](https://wiki.hypr.land/hypr-ecosystem/user/hyprsunset/),
[wlsunset](https://sr.ht/~kennylevinsen/wlsunset/) and
[gammastep](https://man.archlinux.org/man/extra/gammastep/gammastep.1.en) docs.

Meredian is not a drop-in replacement for every night-light tool yet:
GNOME/Mutter, KWin and X11 are **probe-only** today, and upstream niri does not
expose the action Meredian needs. As of 2026-12-08 upstream niri
(`niri-wm/niri`, `main`) has not added a per-output `ColorMatrix` action or a
client-settable 3×3 matrix API; its only CTM work is a narrow internal gamma
fallback. The niri fork remains required. See the
[limits section](#known-limitations) before you decide. If your compositor has
a real 3×3 CTM surface, Meredian's
combination of solar scheduling, elevation overrides, polar handling, fades,
per-output control and D-Bus control is the thing no other daemon bundles into
one service.

## Get started

### Requirements

- **Linux with a Wayland session.** Meredian reads `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR`; it does not use `DISPLAY`.
- **A compositor with a color-matrix control surface:**
  - **Hyprland** — needs `hyprctl` on your `PATH` and the `hyprland_ctm_control_manager_v1` protocol. Check with `meredian probe`.
  - **niri** — needs a fork that adds the `ColorMatrix` output action and a working `$NIRI_SOCKET`. Upstream niri cannot be tinted by Meredian.
  - **GNOME/Mutter, KWin and X11** — `meredian probe` can inspect them, but there is no write path yet.
- **For automatic sunrise/sunset times:** GeoClue2, plus the shipped `org.meredian.Meredian.desktop` file authorised with it. You can skip GeoClue entirely by putting `lat` and `lon` in the config, or by using a manual schedule.

> [!NOTE]
> Meredian changes the colors **your display shows**. It does not alter the files, photos or videos themselves.

### Install

**Try it first, no install:**

```sh
nix run github:nsrkn2n/meredian -- probe
```

**Nix / Home Manager (recommended).** Add this flake as a Home Manager input and import
`inputs.meredian.homeModules.default`. Then enable it:

```nix
services.meredian.enable = true;

services.meredian.settings = {
  schedule.mode = "auto";
  tint.temperature = 4000;
};
```

Apply with `home-manager switch`. This installs the binary, writes `~/.config/meredian/config.toml` from
`settings`, and sets up a systemd user service that starts with your graphical session and resets the tint
when it stops.

**Nix build, no module.** From a checkout of this repository:

```sh
nix build
./result/bin/meredian probe
```

**Build from source.** Rust 1.88 or newer:

```sh
cargo build --release
./target/release/meredian probe
```

### Quick start

1. Check what your compositor supports:

   ```console
   $ meredian probe
   ```

2. Create `~/.config/meredian/config.toml` (or set `$XDG_CONFIG_HOME`):

   ```toml
   [schedule]
   mode = "manual"   # try "auto" for real sunrise/sunset times
   on = "20:00"      # start warming at 8 pm
   off = "07:00"     # return to normal at 7 am

   [tint]
   temperature = 4500.0
   ```

3. Validate the file before starting the daemon:

   ```console
   $ meredian check-config ~/.config/meredian/config.toml
   meredian: /home/you/.config/meredian/config.toml is valid
   ```

4. Start it:

   ```console
   $ meredian run
   ```

5. In another terminal, see what it decided:

   ```console
   $ meredian status
   $ meredian outputs
   ```

`meredian run` stays in the foreground. For an always-on setup, use the Home Manager module above or run the
shipped `packaging/meredian.service` as a systemd user service.

### Configuration basics

The config file lives at `$XDG_CONFIG_HOME/meredian/config.toml`, or `~/.config/meredian/config.toml` when
that variable is unset. A missing file is not an error — the defaults apply.

| What you want | Where to set it |
|---|---|
| Follow sunrise and sunset automatically | `[schedule] mode = "auto"` (GeoClue2 supplies your location) |
| Use fixed on/off times | `[schedule] mode = "manual"` with `on` and `off` as `HH:MM` |
| Skip GeoClue completely | `[location] lat` and `lon` (or use a manual schedule) |
| Warmer or cooler tint | `[tint] temperature` in Kelvin — lower is warmer, default `4500.0` |
| Softer or stronger tint | `[tint] intensity` from `0.0` to `1.0` |
| Longer or shorter fades | `[fade] duration_secs`, or `warm_secs` / `cool_secs` separately |
| Tint only some monitors | `[outputs] include = ["DP-1"]`, and/or `exclude = [...]` |

All keys are optional. `[outputs] include = []` means **all** monitors, never "none". For the complete rules,
see [Tint Specification](#tint-specification), [Fade Specification](#fade-specification) and
[Selecting Outputs](#selecting-outputs) below.

### Everyday commands

| Command | What it does |
|---|---|
| `meredian run [--config <path>]` | Start the daemon and its fade schedule |
| `meredian check-config <path.toml>` | Check a config file before starting |
| `meredian probe` | Check what your compositor supports |
| `meredian status` | See the current tint and schedule state |
| `meredian status --json` | The same daemon state as one line of JSON, for scripts |
| `meredian outputs [--json]` | See every monitor and whether it is selected |
| `meredian toggle` | Flip a running daemon on or off — handy for a keybind |
| `meredian on` / `meredian off` | Give control back to the schedule / pause the tint for now |
| `meredian reset [--quiet]` | Restore normal colors |

`meredian help` or `meredian --help` prints the full usage.

### Troubleshooting

**The screen never changes on Hyprland.** Run `meredian probe`. If it reports `render:non_shader_cm=3`, the
compositor is ignoring color writes for ordinary window content. Set it to `1`:

```sh
hyprctl keyword render:non_shader_cm 1
```

Meredian reports this setting but never changes it for you. If the value is already `1` and fullscreen video or
games still look normal, check `render:non_shader_cm_interop` too (set it to `2` if it is `0`); fullscreen
content can bypass the external tint by design.

**Sunrise/sunset times are missing or wrong.** GeoClue2 may not know you are authorised. Install the shipped
`org.meredian.Meredian.desktop` file in `~/.local/share/applications/` (or `/usr/share/applications/` when
packaging), then authorise it with GeoClue. See [docs/geoclue-authorization.md](docs/geoclue-authorization.md).
To skip GeoClue entirely, set `[location] lat` and `lon`, or use a manual schedule.

**A monitor name does not match, or nothing gets tinted.** An unknown selector warns once and tints **all**
monitors until it resolves. Run `meredian outputs` and compare its names with what your compositor reports
(`hyprctl monitors -j` on Hyprland). See [docs/outputs-report.md](docs/outputs-report.md).

**niri refuses the request.** You need the niri fork with the `ColorMatrix` output action and a working
`$NIRI_SOCKET`; upstream niri has no such action. The fork also offers no read-back, so a successful write is
reported as "applied, not verifiable" rather than as a confirmed tint. See
[docs/niri-backend.md](docs/niri-backend.md).

**The fade takes 30 minutes with no config file.** With no config file at all, the built-in fallback fade is
1800 seconds. Writing a config file — even one without a `[fade]` table — uses the documented 3-second default.

**Not sure the config is valid.** `meredian check-config <path.toml>` exits with an error and names the bad key
instead of starting with a broken file.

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

**Throttle discipline for future backends.** A future D-Bus-backed tint surface
writes one property per output per update, so it throttles to at most 10 Hz when
two or more outputs are active: six outputs at the fade rate of 20 Hz would be 120
D-Bus calls per second. No D-Bus backend ships in v0.1 — the policy is stated here
and on the backend contract (`CtmBackend` in `src/backend.rs`) so the next adapter
inherits it.

### The niri backend

Meredian speaks niri's own IPC over `$NIRI_SOCKET`, and **it requires a fork of
niri that carries the `ColorMatrix` output action**. Upstream niri has no
per-output 3x3 matrix action at all, so on upstream niri the request is refused
and `meredian probe` says so rather than failing opaquely. On the fork,
`meredian run` drives the fade schedule on every live output through the same
`CtmBackend` seam as any other backend.

Checked against upstream `main` on 2026-12-08: no per-output `ColorMatrix`
action or client-settable matrix API has landed there. Upstream's only CTM work
is a diagonal internal gamma fallback, and its colour-matrix PR was closed
unmerged. See [upstream status](docs/niri-backend.md#upstream-status-checked-2026-12-08).

- 🔴 **There is no CTM read-back on niri.** The protocol has no matrix query, so
  a write's success is the compositor's `Applied` reply and nothing more.
  `meredian probe` therefore reports the BACKEND-9 literal
  `applied, not verifiable (niri reports no CTM read-back)` — never a bare success —
  and `meredian status`'s `verified` value is that same sentence, never a
  boolean `true`.
- **The 100 ms read deadline is Meredian's application budget, not a niri guarantee.**
  niri's IPC contract documents framing and ordering, not a maximum response
  time. A timeout is an outcome-unknown: the connection is dropped and
  re-dialled on the next tick, and the write is never reported as applied.
- **The full contract** — the exact wire shapes, the invariants, the exit codes
  and the standardization answer — is
  [docs/niri-backend.md](docs/niri-backend.md).

## Tint Specification

The `[tint]` table decides what the screen fades to. Every key is optional:

```toml
[tint]
temperature = 4500.0            # Kelvin, 1000–10000 (out-of-band values clamp
                                # and are announced, never silently accepted)
intensity = 1.0                 # 0.0–1.0, scales the whole target matrix
preserve_luminance = false      # CORE-5: raise red to put back the luminance a
                                # warm diagonal tint removes
# multipliers = { r = 1.0, g = 0.8, b = 0.6 }   # per-channel override of temperature
```

Want content re-routed rather than just warmed? `matrix` is a **full 3×3
override**, row-major, that replaces both `temperature` and `multipliers`. Every
coefficient must be a finite number `>= 0` — a negative or `nan` entry is rejected
with a message naming the element (`tint.matrix[1][2] = -0.5 is negative`), never
silently clamped. Under `matrix`, `intensity` still multiplies all nine
coefficients, while `preserve_luminance` is ignored: the compensation exists to
undo the luminance a *diagonal* warm tint removes, and on a custom matrix there is
nothing to put back. The red-mono example sends every channel into red at Rec.709
luma weights, so the screen shows the picture's brightness in red and nothing in
green or blue:

```toml
[tint]
matrix = [[0.2126, 0.7152, 0.0722],
          [0.0,    0.0,    0.0   ],
          [0.0,    0.0,    0.0   ]]
```

Because the matrix is interpolated coefficient-by-coefficient, a custom matrix
fades in and out exactly like a temperature tint does. `meredian check-config`
validates the file before the daemon starts.

## Fade Specification

The `[fade]` table decides how long a transition takes. Every key is optional:

```toml
[fade]
duration_secs = 3          # seconds, the fallback for both directions (default 3, minimum 1)
warm_secs = 4              # optional: a fade TOWARD the tint
cool_secs = 3              # optional: a fade back to neutral
# curve = "smoothstep"     # "linear" or "smoothstep"
```

A fade toward the tint WARMS the screen and takes `warm_secs`; a fade back to
identity COOLS it and takes `cool_secs` — whether it was started by a scheduled
boundary, a location change that flips the phase, or a manual on/off toggle. Either
key omitted falls back to `duration_secs`, so a file that sets only the base behaves
exactly as before the directional keys existed. Fades are transitions, not ramps: the
default is 3 s and the shortest legal value is 1 s — 0 is rejected with a message
naming the key, because a zero-length "fade" would be a switch with no ramp at all.

## Wake Specification

The `[wake]` table decides what the warm/neutral status is reset against when
the session comes back from sleep or hibernation, or is locked:

```toml
[wake]
mode = "time"    # "time" (default) or "manual"
```

- `time` (the default) drops an **ephemeral** pin (a warm or neutral override
  made by hand) so the schedule for the current time and timezone decides what
  the screen should be. A **standing** pin is the user's explicit "ignore the
  schedule" and survives.
- `manual` re-applies the last status the user set by hand, so a warm screen
  stays warm across a suspend even when the schedule would have cooled it. The
  remembered status lives in memory only: a daemon restart starts from the
  schedule again.

The events come from systemd-logind: `PrepareForSleep` (the resume half) and
the session's `Lock` signal. A lockscreen that does not tell logind it locked
(for example a bare compositor screensaver) is not observed. The listener is
part of the D-Bus build (`dbus`, on by default); without it the table is
accepted and nothing listens.

## Output Selection

A selector (an output name you wrote, e.g. `DP-1`) is resolved against the live
output set through a fixed, ordered chain. Each output carries a **selector
quality**, decided by the compositor and reported verbatim:

| Quality | How it arises |
|---|---|
| `Stable` | a `wl_output` **v4** `name` *and* `description` pair was received |
| `BestEffort` | only one arrived, or they disagreed with each other |
| `Index` | the output bound **below** `wl_output` v4, so neither event exists |

The chain, in order:

1. **`wl_output` v4 `name`** — the compositor's own handle (e.g. `DP-1`,
   `HDMI-A-1`), and the only source trusted for a `Stable` or `BestEffort`
   output.
2. **`wl_output` v4 `description`** — the human string ("Dell U2723QE 27\""),
   tried only after every name. Two monitors of the same model share it, so it
   can name neither of them.
3. **The `wl_registry` global name** — the index the compositor itself
   assigned. This is the last resort, and it is the *only* way an `Index`
   output may be selected: a below-v4 bind has no name, so anything pretending
   to be one is a fabrication, and matching it would silently tint the wrong
   screen.

An `Index` output's name therefore never matches. An empty (or whitespace-only)
selector means **all** outputs. A selector that matches **nothing** also falls
back to all outputs — but says so, once, on stderr:

```text
meredian: at startup, output selector 'DP-99' matched 0 of 3 live outputs; tinting ALL 3 outputs until the selector resolves
```

That warning is **event-driven, never per frame**: it fires at startup and again
whenever the resolved output set changes (a monitor hotplugging, or a change of
selector), and it latches until the selector resolves. A per-frame warning would
meet journald's rate limiting and *disappear* — taking with it the one line that
would have told you why nothing got tinted.

**Selectors are best-effort and never guaranteed.** The `wl_output` v4 `name` event's own
specification says these names are *not guaranteed to be persistent across sessions*, and they
are *not necessarily a DRM connector name* — a compositor may report a different string after a
reboot, and the string need not match any `/sys/class/drm` connector. A selector is therefore a
request resolved against what the compositor reports *now*: the chain above is the fallback, and
a match at a lower step prints a warning naming the selector and the output it matched.

## Selecting Outputs

Which monitors get tinted is decided by the `[outputs]` table. It is optional, and
an absent table means the same thing as an empty one.

```toml
[outputs]
include = ["DP-1", "HDMI-A-1"]   # the outputs to tint
exclude = ["eDP-1"]              # the outputs to leave alone
```

- **An empty `include` selects every output** — and it never means "no output". A
  file with no `[outputs]` table at all, an empty `[outputs]`, and
  `include = []` are the same configuration, and all three tint everything. The
  reading where an empty list means *nothing* is the one footgun this table
  refuses: it would leave every monitor neutral with no error and no warning.
- **An unknown name warns loudly and falls back to all outputs.** It does not
  error and it does not silently tint nothing: the daemon prints the warning
  above, keeps printing it whenever the resolved set changes, and tints every
  output until the name resolves.
- **`exclude` subtracts** from whatever `include` selected, and it is the only way
  to name an output *without* selecting it — so `exclude` on its own means
  "everything except that one". An `exclude` entry that matches nothing is
  ignored rather than reported, because a monitor that is not plugged in right
  now is the normal case.
- **The result is reported in ascending registry-name order**, the same order the
  compositor enumerates outputs in, so two runs on the same topology select the
  identical set and a report is diffable.

Each entry goes through the same resolution chain above, so `exclude = ["Dell
U2723QE 27\""]` works and so does `exclude = ["3"]` — and the step that answered
is reported, so a match by description or by registry index is visible rather
than laundered into a name. `meredian check-config` prints the selection it
parsed, without needing a compositor:

```console
$ meredian check-config config.toml
meredian: config.toml is valid
meredian: [outputs] include is empty, so every output is selected — and an empty include never means "no output"; exclude (none)
```

**The selection decides what is written.** `include`/`exclude` have pixel effect:
the resolved set decides each output's payload — the outputs you named receive the
tint target and every other live output receives the **identity matrix**, inside
one commit. An excluded monitor stays neutral because identity is *written* to it,
never because a commit omitted it: Hyprland resets any output a frame does not set
(BACKEND-6), which is exactly why meredian writes every live output every time.
`meredian outputs` reports the resolved set per output; confirming on pixels that
a *named* monitor tints while another stays neutral is a hardware step — it needs
a real Hyprland session with a CTM-capable GPU:

```sh
printf '[outputs]\ninclude = ["DP-1"]\n' > /tmp/one.toml
meredian run --config /tmp/one.toml &
sleep 20; hyprctl monitors -j | jq -r '.[] | "\(.name) ctm=\(.ctm)"'
# EXPECT: DP-1 carries the tint; EVERY other output carries the identity matrix.
```

`meredian outputs` reports which step each output resolved by and its selector
quality, so you can check a name against what the compositor says
(`hyprctl monitors -j` on Hyprland) rather than trust this table.

### Mirrored monitors are tinted as a pair

Two monitors can be made to mirror each other — Hyprland's `hyprctl monitors -j`
reports it as `"mirrorOf": <name>` on the mirroring side. A mirrored pair shares
**one CRTC**, so there is exactly one colour matrix to write for it and no picture
in which half a mirror is tinted. Meredian therefore treats a mirror as a unit:

- **Naming one member tints the pair.** `include = ["DP-1"]` on a pair
  `DP-1`/`DP-2` resolves to both, and `meredian outputs` marks the monitor you did
  not name as `by clone group` rather than pretending you selected it. This is how
  a mirrored pair is tinted — you do not need to list both.
- **Naming both members separately is refused.** `include = ["DP-1", "DP-2"]`
  says the two halves are independently addressable, which no compositor can
  honour, so `meredian run` exits **4** and names the group and both monitors —
  *before* it writes a single pixel. That is a different error from a
  configuration typo, and it is reported separately for that reason: the file is
  syntactically fine.
- **Mirroring is the compositor's report, not our guess.** Meredian reads it from
  Hyprland's own tooling at enumeration, once, and never on the frame path. On a
  compositor that reports no mirroring — or a host where the tooling is absent —
  mirroring is simply **unknown**: nothing is invented, nothing is refused, and the
  daemon says so on one line:

  ```text
  meredian: mirror validation was skipped: no compositor mirror source is available on this host, so mirroring is UNKNOWN and clone-group validation could not run. The configuration is ACCEPTED — a divergent clone request cannot be detected on a host with no mirror source, and meredian will not reject one on a guess
  ```

≈ **A mirrored pair both showing the tint has not been observed on real hardware.**
This host runs niri, which mirrors nothing and advertises no colour protocol, so
that half is a hardware test in `.planning/gsd-autonomous-needs-human.md`.

### Amendment: the `xdg_output_v1` step is deliberately absent

The original Phase 6 description of this chain included a second step,
`zxdg_output_v1.name`, between the `wl_output` name and the description. **That
step was removed, and this paragraph records it rather than letting the table
above quietly shrink.** Upstream deprecated the event in favour of
`wl_output.name` (`deprecated-since="3"` in `xdg-output-unstable-v1.xml` of the
`wayland-protocols` version in this project's lock graph), and this repository
depends on `wayland-protocols` for nothing else — so adding it back would mean a
new dependency for a path upstream itself points away from. `wl_output` v4 is
therefore the authoritative connector-name source, and its `description` and the
registry index are the whole fallback ladder.

🔴 **The shipped chain labels are `name` / `description` / `index`** — three, not
the four the original roadmap text listed. This is the measured Q-7 substitution
(`06-RESEARCH.md`), and `meredian outputs` prints exactly these words in its
`RESOLVED-BY` column.

### Reading the report: `meredian outputs`

`meredian outputs` lists **every live output** with the name it resolved by, its
selector quality, and what the current selection does with it:

```console
$ meredian outputs            # with [outputs] include = ["DP-1"] on a DP-1/DP-2 mirror
NAME                  QUALITY     RESOLVED-BY  STATE     MIRROR
DP-1                  Stable      name         selected  group=DP-1
DP-2                  Stable      clone-group  selected  group=DP-1
HDMI-A-1              Stable      name         identity
```

- **`RESOLVED-BY`** names the chain step: `name`, `description` or `index` — the
  shipped labels recorded in the amendment above. A **selected** row can also
  read `all` (the selection is everything, so no chain step answered) or
  `clone-group` (a mirror's other half joined the set), so a row never claims a
  selector answered when none did.
- **`STATE`** is `selected` (the row is a tint target) or `identity`.
- **`MIRROR`** prints `group=<name>` when the compositor reports the output in a
  clone group, and **nothing** otherwise — never `none`, because "not known to be
  mirrored" is not the same claim as "not mirrored".
- An output bound **below `wl_output` v4** has no name event to receive, so its
  row reads `registry-N` — the `wl_registry` global name it *can* be selected by —
  and never a fabricated connector name.

The report is derived from the same live enumeration the daemon uses (the same
`wl_output` binds and the same identity derivation), so it cannot disagree with
what the daemon sees, and it makes **no CTM request** — it is a report, not a
filter, and it works on compositors that cannot be tinted at all. It needs **no
daemon**: the selection state is resolved from the default config path (the same
file `meredian run` reads when no `--config` is given) against the live outputs.

- `--json` prints the same rows as one JSON array of objects for scripts
  (`name` is `null` for a below-v4 bind, with `registry_name` carrying the
  handle; `quality` and `resolution` are lowercase strings).
- `--width <n>` sets a **minimum** width for the name column; a longer name
  widens the column rather than being truncated.

Exit codes: **0** on a successful report; **2** when there is nothing to
enumerate (no compositor reachable) or for a usage error. This command talks to
the compositor, never to the daemon, so the thin-client codes (`69`/`70`/`71`/`75`
— see `meredian status --json`) never apply to it.

≈ **Cross-checking against real Hyprland is a human step.** This host runs niri,
so the `meredian outputs` / `hyprctl monitors -j` agreement in the Phase 6 exit
gate has not been observed here — see `.planning/gsd-autonomous-needs-human.md`.

## Known limitations

A linear 3x3 colour matrix has boundaries, and the compositor surface it is
written to has more. These are Meredian's known limitations — each is a limit of
the design or of the platform, stated here so that a screen which never changes
is not a mystery:

- **The `render:non_shader_cm` gate.** Hyprland's `render:non_shader_cm` option
  decides whether the compositor colour-manages content that is not drawn through
  a shader. It defaults to `3` (*ignore*) on current releases, and with `3` the
  compositor has not been told to colour-manage: CTM-protocol writes are ignored
  for that content, so the tint never appears. `meredian probe` and
  `meredian status` report the value they read on their `settings:` line
  (`render:non_shader_cm=3 … (reported, never set)`); Meredian never changes the
  option for you. If your screen never changes, set it to `1`:
  `hyprctl keyword render:non_shader_cm 1`.
- **Fullscreen photo/video/game content drops the external CTM.** Hyprland's
  `render:non_shader_cm_interop` path lets a fullscreen client's buffer go to a
  hardware plane without the compositor's colour management, so a fullscreen
  video, photo viewer or game can appear untinted while the desktop around it is
  tinted. Meredian writes the CTM and cannot change this — the interop path
  bypasses the external CTM by design.
- **The hardware cursor is not tinted.** The cursor is composited outside the
  colour transform, so it keeps its own colours while the rest of the screen is
  tinted.
- **The tint is absent from screenshots and screen recordings.** Capture reads the
  buffer before the colour transform is applied, so a screenshot of a tinted
  screen comes out untinted.
- **HDR behaviour is undocumented.** Whether the CTM is honoured, bypassed or
  composed differently in HDR mode is not documented by the compositors. Meredian
  does not detect HDR, promises no result, and HDR is out of scope for v0.1.
- **The CTM's position relative to limited-range (16–235) scaling is not
  documented.** Meredian's coefficients are applied as the DRM colour transform
  describes, in linear light; but where the CTM sits relative to the compositor's
  intermediate buffer and its limited-range (16–235) scaling is not specified by
  the compositors, so the colour-science claim carries that caveat.
- **The niri backend needs the CTM fork, and its writes cannot be confirmed.**
  Meredian's niri backend speaks the fork's own `ColorMatrix` IPC action;
  **upstream niri does not have it**, so on a non-fork niri the request is
  refused and `meredian probe` reports the refusal rather than attempting a
  silent fallback. The fork exposes **no CTM read-back**, so a write that
  succeeds cannot be confirmed — the honest report is the BACKEND-9 literal
  `applied, not verifiable (niri reports no CTM read-back)`, and
  `meredian status`'s `verified` value is that same sentence, never a boolean
  success. Upstream niri (`niri-wm/niri`, `main`, checked 2026-12-08) has not
  added the action or a client-facing matrix API; its colour-matrix PR was
  closed unmerged under the project's LLM policy. See
  [upstream status](docs/niri-backend.md#upstream-status-checked-2026-12-08).
  The 100 ms read deadline is
  Meredian's own application budget, not a niri guarantee; see
  [docs/niri-backend.md](docs/niri-backend.md) for the full contract.

## More documentation

- [docs/color-science.md](docs/color-science.md) — why the temperature setting works the way it does
- [docs/geoclue-authorization.md](docs/geoclue-authorization.md) — authorising automatic location
- [docs/niri-backend.md](docs/niri-backend.md) — the niri fork and its limits
- [docs/outputs-report.md](docs/outputs-report.md) — reading `meredian outputs`
- [docs/polar-policy.md](docs/polar-policy.md) — what happens above the polar circles

Run `meredian --help` for the command reference. Contributions are welcome — see
[CONTRIBUTING.md](CONTRIBUTING.md).

## Status

Meredian v0.1 ("First Light") is released. The Hyprland CTM backend and the
scheduling, fade, output-selection and D-Bus control layers are implemented and
covered by an automated test suite. The niri backend needs a compositor fork;
GNOME/Mutter, KWin and X11 are probe-only — they report what they find but do
not write a tint. Real-desktop testing on those compositors is the main open
work; see [CONTRIBUTING.md](CONTRIBUTING.md) and the [limits section](#known-limitations).

## License

GPL-3.0-or-later — see [LICENSE](LICENSE).

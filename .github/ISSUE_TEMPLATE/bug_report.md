---
name: Bug report
about: Report something that does not work as documented
title: "[Bug] "
labels: bug
assignees: ""
---

### What happened

Describe the problem in one or two sentences.

### What you expected

What should Meredian have done instead?

### How to reproduce

1. ...
2. ...
3. ...

### Environment

- Meredian version or commit (`meredian --version`):
- Distribution and version:
- Compositor and version (Hyprland, niri fork, GNOME/Mutter, KWin, X11, other):
- Session type (Wayland / X11) and display manager:
- Is another night-light tool running (`hyprsunset`, GNOME Night Light, KWin Night Light, ...)?

### Commands and output

Please paste the real output of these commands. They tell us far more than a description alone:

```console
$ meredian probe
$ meredian status --json
$ meredian outputs --json
$ meredian check-config ~/.config/meredian/config.toml
```

### Config

Paste the config file you used. Remove paths, coordinates or anything private first.

### Logs

```console
$ journalctl --user -u meredian --since "10 minutes ago"
```

### Screenshots

Screenshots and screen recordings do **not** capture the tint — the color transform happens after
capture. If the visual result matters, describe what you saw on the panels or send a photo taken
with a phone.

### Anything else

Multiple monitors, a hotplug, a modeset, suspend/resume or a compositor restart during the problem?
Those details often change the diagnosis.

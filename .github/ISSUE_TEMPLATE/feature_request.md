---
name: Feature request
about: Suggest a capability, a new backend, or a documentation improvement
title: "[Feature] "
labels: enhancement
assignees: ""
---

### The problem

What are you trying to do that Meredian does not let you do today?

### Proposed behavior

Describe what you would like to see. A config snippet, a command or a short scenario is more useful
than a abstract description.

### Compositor and backend

Which compositor are you running, and does it expose a real 3x3 color-matrix (CTM) surface?
Meredian deliberately does not support gamma-only or Kelvin-only write paths, so this matters for
scope. Existing backends and their limits are listed in the README.

### Alternatives you considered

Have you tried another night-light tool? What did it do better, and what did it miss?

### Can you test it?

Meredian is early and most of its logic is covered by automated tests, but the interesting part
happens on real desktops. If you can run a development build and report what actually appears on
the screen, say so here — that is often the fastest route to a new backend.

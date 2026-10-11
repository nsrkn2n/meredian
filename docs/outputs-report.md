# `meredian outputs` — the live output report

**Requirement:** OUTPUTS-6 — *`meredian outputs` lists connector names, selector quality
and per-output state.*

`meredian outputs` enumerates the compositor's live `wl_output`s and prints one aligned
row per output: the name it resolved by, its selector quality, the chain step that
answered for it, whether the current selection makes it a tint target, and its clone
group when the compositor reports one.

```console
$ meredian outputs
NAME                  QUALITY     RESOLVED-BY  STATE     MIRROR
DP-1                  Stable      name         selected  group=DP-1
DP-2                  Stable      clone-group  selected  group=DP-1
HDMI-A-1              Stable      name         identity
```

## Synopsis

```text
meredian outputs [--json] [--width <n>]
```

It is a **report, not a filter**: no selector string is accepted, and a positional
argument or selector-shaped flag is a usage error. The flag set is read-only:

| Flag | Meaning |
|---|---|
| `--json` | the same rows as one JSON array of objects |
| `--width <n>` | **minimum** width of the NAME column (default 20); a longer name widens the column rather than being truncated |

## The columns

| Column | Values | Notes |
|---|---|---|
| `NAME` | the `wl_output` v4 `name`, or `registry-N` | A bind **below v4** has no name event to receive, so its row reads `registry-N` — the `wl_registry` global name it *can* be selected by. Never a fabricated name. |
| `QUALITY` | `Stable` / `BestEffort` / `Index` | `OutputInfo::selector_quality`, reported verbatim. |
| `RESOLVED-BY` | `name` / `description` / `index` / `all` / `clone-group` | For a **selected** output: the resolution that admitted it to the set, so `all` (the empty-include selection — no chain step answered) and `clone-group` (a mirror's other half) are named rather than laundered into `name`. For an **unselected** output: the step its own identity resolves by. |
| `STATE` | `selected` / `identity` | Whether the output is in the resolved set. `selected` = a tint target; `identity` = the complement of the selection, **written identity in the same commit** — never "left to the compositor's identity reset", because an omitted output is exactly what that reset touches. |
| `MIRROR` | `group=<name>` or **blank** | Blank means "not known to be mirrored" — never `none`, which would turn that into the stronger claim "not mirrored". |

🔴 **The shipped chain labels are `name` / `description` / `index`.** The original
roadmap text listed a four-label chain whose second rung was `zxdg_output_v1.name`;
upstream deprecated that event in favour of `wl_output.name`, and this repository has
no `wayland-protocols` dependency to add it back with. The substitution is the measured
Q-7 answer recorded in `06-RESEARCH.md` and in the README's amendment section.

## `--json`

One array of objects, in enumeration order (ascending registry name):

```json
[{"name":"DP-1","registry_name":49,"quality":"stable","resolution":"name","selected":true,"mirror_of":"DP-1"}]
```

- `name` is `null` for a below-v4 bind — the `registry-N` fallback is a **text**
  rendering and is deliberately not repeated here, so no consumer can mistake it for a
  connector name. `registry_name` carries the integer handle.
- `quality` and `resolution` are lowercase strings; `mirror_of` is `null` when the
  compositor reported no group.

## Where the data comes from

The report is derived from the **same live enumeration the daemon uses** — the same
`wl_output` binds, the same single roundtrip, the same identity derivation
(`rebuild_info`). It differs in one way, and only one: it does **not** bind the CTM
manager, so it makes **no CTM request** and works on compositors that cannot be tinted
at all. The mirror column is filled from the same injected `HyprctlTopology` source the
daemon uses (one `hyprctl monitors -j` at enumeration; an absent `hyprctl` means an
empty map, and the column stays blank).

The **selection state** is resolved from the default config path — the same file
`meredian run` reads when no `--config` is given — against the live outputs, through
the same `resolve_set` the daemon runs. An absent default file is not an error: it is
the empty selection, which selects every output. A present-but-invalid file exits 4
through the same config-error mapping `meredian run` uses, before any compositor
contact.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | the report printed |
| `2` | nothing to enumerate (no compositor reachable), or a usage error |

`meredian outputs` talks to the compositor, never to the daemon, and needs no daemon:
the thin-client codes (`69` no bus address / `70` no daemon / `71` unusable bus / `75`
timeout) that `toggle`, `on`, `off` and `status --json` carry **do not apply** here.

## What a human must verify

The Phase 6 exit gate's report step is a **cross-check against real Hyprland**:

```sh
meredian outputs
hyprctl monitors -j | jq -r '.[].name'
```

The two must agree on connector names, and each output must report the quality and step
the chain actually used. This host runs **niri**, which advertises `wl_output` v4 and no
CTM protocol, so the command's own output is exercised live here but the Hyprland
agreement is not — it is recorded as a human-only step in
`.planning/gsd-autonomous-needs-human.md`.

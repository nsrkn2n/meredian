# The niri backend — the fork's own IPC, and what it can and cannot promise

Meredian's fifth `CtmBackend` speaks a **fork of niri** that adds a per-output
`ColorMatrix` action to niri's own IPC. This document is the adapter's contract:
the exact wire shapes, the invariants each one rests on, and the honest limits —
so that a reader can trust the write path without having to read
`src/adapters/niri.rs` first.

**Requirement:** Phase 8 of the roadmap (re-scoped 2026-10-12 from the GNOME
temperature shim). It carries none of the 76 v0.1 requirement IDs; its success
is the exit-gate evidence plus a green suite.

## The surface: niri's IPC, not a Wayland protocol

The surface is niri's **own IPC** over `$NIRI_SOCKET`: a `UnixStream`, one JSON
value per line, one outstanding request per connection, no request serials. It
is not a Wayland protocol at all, so there is nothing to bind and no global to
look for.

Meredian hand-writes that JSON with the `serde_json` the crate already depends
on. **The `niri-ipc` crate cannot be used**, and this is not a preference: the
crate's published `OutputAction` enum (verified against 26.4.0: `Off`, `On`,
`Mode`, `CustomMode`, `Modeline`, `Scale`, `Transform`, `Position`, `Vrr`) has
no `ColorMatrix` variant — the action is **fork-only**, so the crate cannot even
construct the request. Hand-writing the frames means no new dependency, no
protocol crate import, and no subprocess anywhere on any path.

The adapter is **ungated**: it imports only `crate::backend`, `crate::core::mat3`
and `serde_json`, none of which is behind a feature. (The only feature in this
crate that names a `dep:` is `backend-hyprland`, so it is the only one that can
pull a protocol crate into the build.)

## The wire shapes

One JSON value per line, newline-framed, over one persistent connection. Each
request below was measured on this host against `$NIRI_SOCKET`; the replies are
the socket's own bytes.

### Version

```json
{"Version":null}
```

```json
{"Ok":{"Version":"unstable 2026-10-08 (commit cf4c504cfb858d71f96154dd63ee66006fb33c2e)"}}
```

`Version` is an ordinary request needing no handshake and no state change,
which is what makes it the right reachability probe: a `Version` roundtrip is
the compositor-specific signal that decides the `niri` kind (see
`meredian status`'s `decided:` field).

### Outputs

```json
{"Outputs":null}
```

```json
{"Ok":{"Outputs":{"eDP-1":{"name":"eDP-1","make":"Lenovo Group Limited","model":"0x40BA","serial":null,"physical_size":[340,190],"modes":[…],"current_mode":0,"is_custom_mode":false,"vrr_supported":true,"vrr_enabled":false,"logical":{"x":0,"y":0,"width":1920,"height":1080,"scale":1.0,"transform":"Normal"},"max_bpc":16},"HDMI-A-1":{…}}}
```

🔴 **`{"Outputs":None}` is NOT JSON.** It is a Rust-ism — `None` is not a JSON literal
and no deserializer accepts it — and the real socket answers it with
`{"Err":"error parsing request"}`. The adapter sends **bytes**, so this
distinction is load-bearing rather than cosmetic: every spelling in this
document and in the code is the JSON form `{"Outputs":null}`.

### The ColorMatrix write

```json
{"Output":{"output":"eDP-1","action":{"ColorMatrix":{"matrix":{"Set":{"matrix":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}}}}}}
```

```json
{"Ok":{"OutputConfigChanged":"Applied"}}
```

The matrix is nine row-major floats. A quantised `Mat3` (the repository's
`S24_8` codec) marshals to that row-major form with no transpose, because
`Mat3.c` is already row-major.

### The reset

```json
{"Output":{"output":"eDP-1","action":{"ColorMatrix":{"matrix":{"Reset":null}}}}}
```

```json
{"Ok":{"OutputConfigChanged":"Applied"}}
```

The reset is the same `ColorMatrix` envelope with the inner action swapped.
`meredian reset` sends one `Reset` to **every live output** — see the
every-output rule below.

### The refusal

A compositor that does not carry the fork's action (or rejects any other
request) answers with a well-formed error frame:

```json
{"Err":"error parsing request"}
```

The text is **carried and never matched**. Nothing in the adapter — and nothing
any caller is allowed to add — compares the string against a known value. The
exact text a non-fork niri returns for `ColorMatrix` is specified nowhere, so
recognising that a well-formed `Err` frame came back is the whole of what is
known. A reported refusal is surfaced verbatim; it is never smoothed into a
guessed sentence.

## 🔴 The honesty rule: there is no CTM read-back anywhere

**This is the paragraph to read if you read nothing else.**

niri has **no CTM read-back**. `niri msg -j outputs` carries no matrix field,
and the protocol has no CTM query of any kind. `Set` and `Reset` are writes;
the `{"Ok":{"OutputConfigChanged":"Applied"}}` ack is the whole of what the
compositor says back. There is no way — for meredian or for anyone else — to
ask the compositor what matrix an output is currently applying.

Two consequences follow, and both are user-visible:

1. **`meredian probe` exits `0` on the fork.** The write path is usable, and a
   usable path is not a failure. The probe's `verify:` line reports
   `applied, not verifiable (niri reports no CTM read-back)` — BACKEND-9's
   literal, with niri's own reason — and it **never reports a bare success**.
   The probe does not write at all on niri: a behavioural self-test needs a
   read-back to compare against, and there is none to have.
2. **`meredian status`'s `verified` value is that same sentence, never a
   boolean `true`.** It is built from the daemon's last committed frame; if
   nothing has been applied it reads `nothing applied yet` instead. There is no
   reachable state in which this string claims a verified write.

## The 100 ms read budget

The adapter bounds every reply read by a **100 ms deadline** — and that number
is **Meredian's own application budget, not a niri guarantee**. niri's IPC
contract documents framing and ordering; it does not promise a maximum response
time, and this project will not pretend it does. The same read is additionally
capped at 64 KiB of accumulated line, because a deadline alone bounds one
syscall and not the call: a peer that drips one byte at a time stays inside
every individual deadline while the read as a whole never returns.

A deadline that expires is an **outcome-unknown**, never a write failure. With
no request serials, a late reply arriving on a reused connection could be
mistaken for the *next* request's reply — so on a timeout, a partial line, an
over-long reply, malformed JSON or an EOF, the connection is **dropped and
re-dialled on the next request**, and the write is **never reported as
applied**. The error type's variant is named `OutcomeUnknown` so no call site
can launder it into a success.

## What the adapter refuses to add

- **No threads.** The read is bounded on the calling thread; a worker thread
  would need a second channel to report back.
- **No second `calloop` channel.** The daemon has exactly one executable
  `calloop::channel::channel()`, and this adapter adds none.
- **No subprocess on any path.** The `niri msg` CLI exists, but shelling out to
  it would make the write path depend on a binary's argv contract, on a fork of
  it at that; the socket is spoken directly.

Each refusal is the same invariant seen from a different side: the daemon's
single-channel, single-loop design. An adapter that needed a second channel to
work would be a second path into the same state, which is the failure mode the
design forbids by construction.

## BACKEND-6 on niri: every live output, every commit

BACKEND-6's rule is that a commit **writes every live output — target or
identity, never omitted** — and it applies to niri exactly as it does to
Hyprland, with one niri-specific reason and one niri-specific shape:

- **There is no atomic batch.** Multiple requests on one connection are
  explicitly *not* one atomic operation, and time passes between them. So the
  per-output requests are sent in **name-sorted order** — the same order the
  adapter's name-sorted `registry_name` index uses — which makes the sequence
  deterministic and diffable.
- **The complement is written identity, never omitted.** An output outside the
  selection receives the quantised identity matrix, because an omitted output
  keeps whatever the last frame wrote.
- **The restore is the same rule.** `meredian reset` sends one `Reset` to every
  live output; a reset that restored only some panels would leave the rest
  tinted.

## OutputInfo: what niri's reply can honestly fill

The `Outputs` reply is a **map keyed by output name**. Three fields deserve
their own explanation because they look like stubs and are not:

| Field | Value on niri | Why that is honest |
|---|---|---|
| `registry_name` | the output's index in **name-sorted order**, rebuilt at every enumeration | The only handle the adapter holds, and every selection keys on it. A deterministic, collision-free index re-derived from an authoritative sorted list — an output that disappears and returns lands on its old slot. |
| `bound_version` | **0** | niri's IPC carries no `wl_output` version to bind. 0 is the truth; a fabricated version would be a fake claim, and the sub-v4 warning machinery correctly does not fire. |
| `mirror_of` | **always `None`** | niri's reply has no mirroring data at all. `None` means "not known to be mirrored", never "not mirrored". |

`serial` **may be `null`** (on this host, `eDP-1` has none and `HDMI-A-1` has
`"0x01010101"`), so it is never required and never interpolated into a
description. Descriptions are the `"<make> - <model>"` pair, degrading to the
make alone — or the name — when `model` is absent. The map's iteration order is
a property of the server and must not be relied on; the adapter re-derives its
own name-sorted order on every enumeration, which is also the hotplug mechanism:
the newcomer is framed by the very next commit.

## The fork requirement, stated as a requirement

**Meredian's niri backend requires the fork.** On upstream niri the
`ColorMatrix` action does not exist, so the request is answered with an
`{"Err":…}` frame. The adapter reports that frame's text verbatim and never
guesses a replacement; `meredian probe` on upstream niri therefore reads as
"not supported" — a stated refusal — rather than an opaque failure. If you run
upstream niri, this backend is not for you yet; nothing is silently attempted.
For the current upstream state and the public intent behind it, see
[Upstream status](#upstream-status-checked-2026-12-08) below.

## Upstream status (checked 2026-12-08)

The fork requirement above is still the live state. Upstream niri has moved to
[`niri-wm/niri`](https://github.com/niri-wm/niri), its default branch is `main`
(not `master`), and old `YaLTeR/niri` URLs redirect. This check was made against
`main` at commit `b116e1af`.

**What upstream has not added:** a per-output `ColorMatrix` action on niri's IPC,
a client-settable arbitrary 3x3 matrix surface, or any CTM read-back. The
published outputs configuration page contains no `color-matrix` setting, and a
code search on `main` for `ColorMatrix`, `color-matrix` and `CtmProps` returns
no results. The write shape above is therefore still fork-only.

**What upstream did add:** PR [#4629](https://github.com/niri-wm/niri/pull/4629),
"use CTM hardware acceleration when GAMMA_LUT is not available", was merged
2026-10-01 as commit
`c7616326a60d00cafba8c5e0c92bc7a02c8c10f2`. It is an **internal fallback** for
hardware with neither `GAMMA_LUT` nor legacy gamma (Asahi/Apple Silicon, msm):
it approximates a gamma ramp with a **diagonal** 3x3 CTM scaling matrix so
existing `zwlr_gamma_control_v1` clients (wlsunset, gammastep, sunsetr) keep
working. It is not a general matrix API, exposes no read-back, and cannot
express Meredian's off-diagonal tint coefficients. Issue
[#3672](https://github.com/niri-wm/niri/issues/3672) was closed as completed.

**What was closed:** PR [#4543](https://github.com/niri-wm/niri/pull/4543),
"feat(output): add hardware color matrix (DRM CTM) support", would have added
exactly the missing surface: a `color-matrix <9 coeffs>` output config option
and a `niri msg output <name> color-matrix` IPC action that programs the DRM
CRTC CTM. It was opened 2026-09-07 from `nsrkn2n:color-matrix` at `f825d8530`
with 10 commits, and closed 2026-10-27 with `merged_at: null`. It was labelled
`probabilistically generated`, and maintainer Sempyos wrote: "Closing as per
the LLM policy, feel free to reopen the PR after making the needed changes to
follow the LLM policy." A later Copilot finding about applying `current_ctm` on
apply failure was fixed in follow-up commits, so the code had been corrected;
the stated blocker was the policy label, not a maintainer request for a
different design.

**Intent, as stated publicly:** in discussion
[#3622](https://github.com/niri-wm/niri/discussions/3622), YaLTeR said a 3x3 CTM
cannot implement the gamma-control-v1 protocol and Sempyos replied "As said
above, it can't really work". In
[#2963](https://github.com/niri-wm/niri/discussions/2963), Sempyos said "we
don't support colour management yet, we are waiting for upstream stuff in
Smithay and Cosmic-comp to land first". A 2026-08-06 request for persistent
per-output tint/filters ([#4405](https://github.com/niri-wm/niri/discussions/4405))
was only redirected to the long-running shaders issue #913. There are no open
issues or PRs for `hyprland_ctm_control_manager_v1` or a general colour-matrix
feature; that protocol remains Hyprland-only and third-party trackers still
mark niri unsupported.

**Bottom line:** no upstream implementation and no stated intent to implement
the backend Meredian needs. The fork stays the supported path. A community
plugin set (Noctalia) also pins to the unmerged PR revision `e18cc4e` for
AMD/Intel users, which corroborates that others depend on the fork. The
clearest upstream route is to reopen and rework #4543 so it complies with
niri's LLM policy; no maintainer has said the feature is wanted.

## Standardization: there is no standard Wayland protocol for a per-output 3x3 matrix

As of 2026 there is **no standard Wayland protocol for a per-output 3x3
colour matrix**. The candidates that look close are not it:

- `wp_color_management_v1` / `wp_image_description_v1` describes colourimetry;
  it does not set an output transform.
- `zwlr_gamma_control_manager_v1` sets per-channel **ramps** with no
  cross-channel mixing — a gamma LUT surface, not a matrix.
- The only published, directly applicable CTM extension is
  `hyprland_ctm_control_manager_v1` (`set_ctm_for_output(wl_output, nine
  fixed-point coefficients)` plus commit; row-major; nonnegative coefficients;
  unspecified outputs reset to identity on commit; manager destruction resets;
  privileged).

So the recorded answer is: **keep the fork's IPC** — meredian speaks it
directly. If the fork later wants interoperability with existing clients,
implementing `hyprland_ctm_control_manager_v1` is the *published* option, and it
would make meredian's own Hyprland adapter work on the fork with zero changes —
but adopting another compositor's extension is protocol **reuse** —
not standardization — and it is not required.

## Exit codes

| Code | When |
|---|---|
| `0` | `meredian probe` on the fork: `Matrix` capability, `WritePath::Available`, `applied, not verifiable (niri reports no CTM read-back)` |
| `0` | `meredian reset` when the restore was sent to every live output (the restore cannot be confirmed — there is no read-back) |
| `2` | `meredian reset` when no backend could be built, so there was nothing to restore |
| `3` | a night-light conflict (niri has none to fight; this arm is inert on niri by construction) |
| `4` | a config or topology error, reported by the paths that own those codes |

## See also

- `meredian probe`, `meredian status`, `meredian outputs` — the live surfaces
  this document describes.
- `docs/outputs-report.md` — the output report every backend shares.
- `src/adapters/niri.rs` — the adapter itself; its module doc carries the same
  invariants at the code's own altitude.

## Verified on this host

Everything above was measured against a live fork on this machine — not taken
from a specification, and not paraphrased. The host runs niri
`unstable 2026-10-08 (commit cf4c504cfb858d71f96154dd63ee66006fb33c2e)` at
`$NIRI_SOCKET=/run/user/1000/niri.wayland-1.2437.sock`; the date is 2026-10-12.

- `meredian probe` → **exit 0**: `capability: Matrix` · `result: Present` ·
  `verify: applied, not verifiable (niri reports no CTM read-back)`.
- `meredian status` → **exit 0**: `compositor: niri (decided: niri, hint: none,
  authoritative: true)` · `capability: Matrix` · `write path: available`.
- `meredian outputs` → **exit 0**: both live outputs — `HDMI-A-1` and `eDP-1` —
  reported `Stable` and `selected`, and `--json` carried `mirror_of: null` for
  both, as the no-mirroring-data rule requires.
- **The raw socket, by hand:** `{"Version":null}` answered the banner above;
  `{"Outputs":null}` answered the two-output map; an identity `Set` and a
  `Reset` each answered `{"Ok":{"OutputConfigChanged":"Applied"}}` — so the
  fork's action is live on this build.
- **A short `meredian run` against the real socket:** hydration's identity apply
  reported `outputs=2 committed=2`, the daemon resumed a mid-fade startup window
  ("the first frame will be the interpolated value rather than identity"), and
  while it ran, `meredian status --json` reported `desired: "warm"` and
  **`applied: "warm"`** — a real non-identity frame written through this adapter,
  which the daemon records only after a successful reconcile. `SIGTERM` produced
  a clean shutdown (**exit 0**), then `meredian reset` sent the identity `Reset`
  to every live output (**exit 0** — "identity reset sent to every niri output
  (there is no read-back, so the reset cannot be confirmed)"), and a follow-up
  `meredian probe` still exited 0.
- ⚠️ **Measured, and it corrects an assumption worth knowing:** the `run`
  process's own shutdown does **not** restore the panels — the production
  destroyer is unset, so shutdown destroys nothing — which makes the explicit
  `meredian reset` the restore, not a belt-and-braces duplicate of one.

⚠️ **What this host does not witness: the pixels.** Whether the panels visibly
warm and cool, and how the fade looks at the 300 s re-assert boundary or across
a hotplug, is a human check. It is recorded in
`.planning/gsd-autonomous-needs-human.md` (§27) and nothing in this repository
claims it until a human has looked.

# The polar policy

**What meredian does above the polar circle, stated before you find out by watching a screen that
never changes.**

Phase 5 owns this policy. It was *provisional* in Phase 1 — `src/core/schedule.rs`'s comment says
so out loud — and this document is what makes it a contract rather than a behaviour.

## The policy, in one paragraph

At a site whose **local day has no horizon crossing**, meredian treats the whole day as the phase
the sun never leaves:

| Site and day | The sun | The whole local day | A transition timer |
|---|---|---|---|
| **Polar night** (e.g. Tromsø in December) | never rises | **Night** — the warm side | **none armed** |
| **Polar day** (e.g. Reine in June) | never sets | **Day** — the cool side | **none armed** |

…and it **re-evaluates at every local midnight**, so the first day the sun comes back gets a real
deadline. Nothing is stranded: a polar season ends, tomorrow's recompute notices, and the schedule
resumes.

This is not a special case bolted on. `src/core/solar.rs` returns `SolarError::PolarNight` or
`SolarError::PolarDay` as **typed variants**, deliberately distinct from `Ok(None)`, which means
"no location yet". That distinction is load-bearing: it is what makes a midnight-sun site
unmistakable for missing data, and it is why the `NaN` that the underlying ephemeris produces above
the polar circles can never reach a comparison.

## Why this is never silent

A screen that warms on schedule and then quietly stops is the failure mode this whole project is
built against. Three things make the polar case visible:

1. **This document.** It names the behaviour, the two canonical sites, and the dates.
2. **`meredian status`** prints a `location solar:` line naming the policy in words:

   ```text
   location solar: polar night — the whole day is Night and no transition is armed (docs/polar-policy.md)
   ```

   The mirror, for a polar day:

   ```text
   location solar: polar day — the whole day is Day and no transition is armed (docs/polar-policy.md)
   ```

   The line is **omitted entirely** on a non-polar day. A `location solar: none` would be a claim
   about every mid-latitude day, and silence is the honest statement there.
3. **The schedule's own `Notice`** — `Notice::PolarNight { date }` / `Notice::PolarDay { date }` —
   which the daemon logs, so a journal tells you the same thing without reading the policy.

## The two canonical sites

Both coordinates are the repository's own frozen fixtures in `tests/fixtures/solar/`, so the policy
is pinned against captured US Naval Observatory data rather than against a hand-typed place:

| Fixture | Site | Date | Expected |
|---|---|---|---|
| `polar_night_tromso.json` | Tromsø, **69.65°N 18.96°E** | **December** (2025-12-21) | `SolarError::PolarNight`, horizon `AlwaysBelow` |
| `polar_day_reine.json` | Reine, **67.93°N 13.09°E** | **June** (2025-06-21) | `SolarError::PolarDay`, horizon `AlwaysAbove` |

Reine sits only ~2.07° inside the Arctic Circle. Near-boundary polar sites can flip between
"crosses" and "does not cross" under a small convention change, which is why its assertion is
**categorical** (`Err(PolarDay)`) rather than a tolerance comparison — no fabricated instant can
satisfy it either way.

## The elevation interaction, measured

`[location] elevation_high_deg` / `elevation_low_deg` (LOCATION-9) choose which depression the
transitions use. **The polar decision does not follow them.** The civil-twilight probe that
distinguishes polar night from polar day is fixed, and it is only consulted when the requested
events do not reach.

Measured at Tromsø on 2025-12-21, on the locked `sunrise` 3.0.0:

| Both angles at | Horizon reached? | Result |
|---|---|---|
| default (0.8333°) | no | `PolarNight` |
| −1.0° (1° above) | no | `PolarNight` |
| 6° (civil) | yes, 08:31→12:53 UTC | a real crossing |
| 12° (nautical) | yes, 06:46→14:37 UTC | a real crossing |
| 18° (astronomical) | yes, 05:28→15:56 UTC | a real crossing |

**So a deepened elevation can turn a polar night into a real twilight-driven schedule.** At Tromsø
in December the sun does get above −6° for four and a half hours, and a user who asks for 18°
depression gets a schedule over that window instead of an all-day Night. That is the honest reading
of what they asked for, and it is pinned by `tests/location_elevation.rs`.

The mirror holds on the polar-day side: at Reine in June the sun is never 18° below the horizon
either, so **no legal angle turns a polar day into a crossing.**

`meredian status`'s note describes the **default** schedule, because it cannot see the user's
elevation keys and because that is the policy this document states. A user running a deepened
schedule at a formerly-polar site therefore sees no note — correctly, since their screen is not a
silently-never-tinting one.

## The location-jump interaction

The two canonical sites are **303.7 km apart**. LOCATION-4's jump gate rejects a fix that moves more
than `max_jump_m` (default 100 km) from the last accepted one, so **travel directly between them is
jump-rejected** and the first fix after arriving is dropped.

Two honest consequences, and both are fine:

- Expect the first fix at a new polar site to be the jump-exempt one, or
- set `[location] lat` / `lon` in the config, which is tier 1 and never touches the gate at all.

What must **not** happen is a test that chains the two sites through the accept path and then asserts
the polar outcome — it would be asserting the wrong thing for the wrong reason. Every polar case in
this repository seeds through tier-1 config coordinates with a fresh engine state, and the 303.7 km
figure is cited where that choice is made.

## What is not claimed here

- **No claim about observed visual twilight.** These are computational conventions at a sea-level
  horizon, chosen so they are comparable with the reference data the fixtures were captured from.
- **No `Ok(None)` for a polar site.** That variant means "no location available yet" and nothing
  else; it is asserted unreachable for both canonical cases.
- **Nothing is tuned.** The phase a polar day resolves to is a reading of `src/core/schedule.rs`'s
  existing `2037`-era provisional policy, which this document ratifies rather than changes.

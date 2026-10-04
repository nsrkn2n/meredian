# Colour science in Meredian

This document is the rationale beside `src/core/tint.rs` and the numbers in
`tests/fixtures/tint/*.txt`. It exists because the honest version of what this code
does is narrower than "converts a colour temperature to RGB", and because a colour
claim nobody can audit is not worth making.

---

## 1. "Kelvin" is a label, not a physical claim

The `temperature = 4500` config key names **a point on Tanner Helland's approximation
curve**. That is the whole of what it means.

It is **not** a measurement. It is **not** a correlated-colour-temperature claim about
the light leaving the display, and it does **not** correspond to a Planckian radiator.
The curve Helland fitted is a least-squares approximation to two data sets — CIE 1964
10° colour matching functions and Mitchell Charity's blackbody colour table — over a
range he himself describes as "somewhere between 1000 and 40000". It is a *lookup
curve*, not a radiometric model.

We call the value "Kelvin" because that is what everyone calls it, and because
converting units would not make the number more true. It is a knob.

### Where a real physical conversion would go

The physically correct pipeline is: Planck's law → spectral power distribution →
tristimulus integration against the CIE CMFs → XYZ → linear sRGB. That is what
`planckian_rgb_unit` approximates, and it is deliberately **not** the shipped path.
Making it the default is a candidate for a future explicit `algorithm` config value
(v0.2+), not a v0.1 behaviour.

---

## 2. sRGB-encoded chroma values are used as linear channel scales (G-4)

**This is the single most important caveat in this document, and it is a deliberate,
documented compromise.**

Helland's curves were fit against **already sRGB-encoded** data. His algorithm's output
is therefore **directly 8-bit sRGB-encoded**. Concretely:

- The string `0.055` appears **nowhere** in his algorithm.
- The exponent `2.4` appears **nowhere** in his algorithm.
- There is **no gamma stage**. No decode, no encode, no transfer function.

We divide each channel by 255 and use the result as a **linear** channel scale on the
CTM diagonal. That is a category error in the strict sense — an sRGB-encoded value
being multiplied into linear light is not the same operation as a linear scale — and we
do it anyway because:

1. The Hyprland CTM operates on **linear RGB**, and a value in `[0, 1]` scaled by an
   `f64` is exactly what the protocol expects.
2. The alternative — a proper decode of Helland's output — would make the *numbers in
   the goldens* less reproducible against the published reference, which is the thing
   Q-8 actually wants pinned.
3. The compromise is **bounded and monotonic**: both encodings are monotone functions
   of the same underlying chromaticity, so warm stays warm and cool stays cool.

If we ever ship a physical conversion, this section gets deleted, not amended.

---

## 3. The cross-check and its measured bounds

There is no verified Kelvin → linear-RGB reference corpus, so Q-8's oracle has two
halves: reviewed goldens of our own output (§6) and a second prior-art formula run
side by side so that divergence from it is *visible and intentional*.

### The second opinion

`planckian_rgb_unit` mirrors the mutter/GNOME Planckian path
(`cd_color_get_blackbody_rgb_full(..., CD_COLOR_BLACKBODY_FLAG_USE_PLANCKIAN)`) by
going through the published **Kim et al. (2002)** CIE 1931 2° CCT → xy cubic fit and a
real **CIE XYZ → linear sRGB** conversion (IEC 61966-2-1:1999 4-decimal matrix, sRGB
transfer constants 12.92 / 0.0031308 / 1.055 / 1/2.4 / 0.055).

Note what this is *not*: libcolord, which GNOME actually uses, does **no** chromaticity
maths. It bilinearly interpolates two hardcoded 91-entry, 100 K-resolution RGB tables
that are already normalised sRGB. We deliberately do **not** copy those tables — their
LGPL provenance is not clean for a GPL-3 project, and they carry the same §2
compromise anyway. Reimplementing the *physics* instead of the *table* is precisely
why this function disagrees with Helland, and that disagreement is the point.

The output is peak-normalised to `max == 1.0` rather than clamped, because the raw
matrix legitimately produces negative components outside the sRGB gamut and clamping
would shift the hue.

### Measured divergence, over the Kim fit's valid domain

Both formulas were compared at **every whole kelvin** across 1667 K – 10000 K. The
maximum absolute per-channel difference:

| Channel | Measured maximum | Occurs at | Bound asserted in `crosscheck_tests` |
|---|---|---|---|
| Red | `0.022083958` | 8081 K | `0.023` |
| Green | `0.029381148` | 2990 K | `0.030` |
| Blue | `0.049308621` | 2058 K | `0.051` |

Each bound is that maximum rounded up with 2–4 % headroom, so a future edit to either
formula fails loudly instead of silently moving the number.

**Blue diverges most**, and the reason is structural: Helland's blue is the *steep*
branch between 1900 K and 6600 K (`138.5177312231·ln(t − 10) − 305.0447927307`), while
the Planckian blue rises smoothly. Red diverges least because Helland's red is pinned
at exactly 255 across most of the band below 6600 K, so there is little room for two
methods to differ.

For scale: a maximum divergence of `0.049` on the blue channel is about 12 of 255
code values. That is the honest size of the disagreement between these two
formulations, and it is the number a reviewer should judge rather than either curve.

### The cross-check is out of its domain at the bottom of our band

The Kim et al. cubic is fitted over **1667 K – 25000 K**. Our accepted Kelvin band is
**1000 K – 10000 K**. The bottom of our band is therefore **outside the fit's
domain**, and below approximately **1189 K** the cubic's `y_c` comes out **negative** —
a chromaticity coordinate off the physical locus.

The consequence is visible and must not be mistaken for a colour-science result:

| Region | Max red delta | Max green delta | Max blue delta |
|---|---|---|---|
| 1667 – 10000 K (fit valid) | `0.022` | `0.029` | `0.049` |
| 1000 – 1666 K (fit extrapolated) | `1.000` | `0.734` | `1.000` |

A delta of `1.000` is not disagreement between two colour theories; it is one formula
returning nonsense and the peak normalisation saturating a channel. Asserting a bound
over that range would be **vacuous** (the difference of two values in `[0,1]` cannot
exceed `1.0`, so the assertion could never fail) *and* would dress an extrapolation
artifact up as a finding. So `crosscheck_tests` asserts divergence only over the valid
domain, and asserts separately — in `planckian_is_outside_its_fit_domain_below_1189_k`
— that the out-of-domain behaviour is exactly the artifact it is.

**This is a limitation of the second opinion, never of the shipped path.**
`TintSpec` does not call `planckian_rgb_unit`. The shipped 1000 K tint is a clean
non-negative band-diagonal.

---

## 4. The Kelvin band, and what clamping means

Accepted band: **1000 K – 10000 K**, inclusive at both ends.

Out-of-band values are **clamped and flagged**, never silently accepted.
`clamp_kelvin` returns `(clamped, was_clamped)`; `TintSpec::kelvin_clamped()` exposes
the flag; plan 01-03 turns it into a `Notice::KelvinClamped { requested, applied }` in
`Output.notices`. A non-finite request (`NaN`, `±inf`) is treated as out of band too
and lands on the band low edge, so a garbage temperature is announced rather than
silently becoming a valid-looking default.

Why this band: it is the band every incumbent which *clamps* uses.
GNOME's `cd_color_get_blackbody_rgb_full` clamps to exactly 1000–10000 K, and
libcolord's blackbody LUT spans the same range in 100 K steps. hyprsunset accepts
1000–20000 K, redshift 1000–25000 K and sct 1000–10000 K, so 1000–10000 is the
conservative intersection of the clamping incumbents rather than the widest possible
one. Widening it later is behaviour-preserving for every in-band value.

### Two boundary facts worth writing down, because they look like bugs

**6600 K is near-neutral, not exactly neutral.** At `t == 66.0` the *high* branch
applies to green, giving `288.1221695283 · 6^-0.0755148492 = 251.66029536205446`, so
green lands at `0.9869031190668802`, not `1.0`. Red and blue are exactly 255. The low
branch at `t → 66⁻` would give `99.4708025861·ln 66 − 161.1195681661 = 255.62875158192827`,
which clamps to 255 — so green jumps about 1.3 % at exactly 6600 K. That discontinuity
is a property of Helland's published form, not of our code. It is also **why 4500 K is
the default and 6600 K is avoided**: a near-neutral target makes any "the fade reaches
its target" assertion weaker without making it vacuous.

**Blue is `0.0` from 1000 K through about 1904 K, and that is correct.** Helland's
blue polynomial `138.5177312231·ln(t − 10) − 305.0447927307` is negative — and
therefore clamped to `0.0` — for every `k ≤ 1904.4958624089747` (the root is
`t = 10 + e^(305.0447927307/138.5177312231) = 19.044958624089748`). If you sweep
"canonical blue is positive", start at **1905**, not 1900.

---

## 5. The `19000` transcription defect

Several popular copies of Helland's algorithm branch on `t <= 19000` instead of
`t <= 19`. That is a **transcription defect**, and it is not shipped. Worked through:

- `t >= 6600.0` is tested first, so for every `t < 6600` the guard `t <= 19000.0` is
  unconditionally true. The polynomial arm is **dead code** and Blue degenerates into
  a binary 0/255 step with a hard discontinuity at 6600 K.
- Measured Blue damage: **−13.90 at 2000 K, −109.92 at 3000 K, −187.43 at 4500 K** —
  each exactly minus Helland's own Blue value, because the defective arm returns `0.0`.
- Green in that form is separately broken: fed the un-normalised temperature, it
  carries a constant **+458.08** offset below 6600 K and is out of range.

The likely causal chain is a transcriber omitting the `/100`, seeing Blue values well
above 255, and "repairing" the symptom by rewriting `1900` → `19000`.

`mod regression_tests` pins all of it to `1e-4`, so this section cannot drift from the
code: the exact deltas, the binary-step sweep below 6600 K, the constant green offset,
and the 1905 K positivity threshold.

---

## 6. Where the numbers live, and why they cannot be rewritten

The reviewed tint matrices are in `tests/fixtures/tint/`:

| File | What it pins |
|---|---|
| `helland_1000k.txt` | band low edge; blue exactly `0.0` |
| `helland_1900k.txt` | the `t <= 19` blue-zero branch boundary |
| `helland_4500k.txt` | **the default** tint |
| `helland_6600k.txt` | the red/green branch boundary; near-neutral green |
| `helland_10000k.txt` | band high edge; red below 1.0 for the first time |

They are embedded with `include_str!`, which resolves at **compile time**. The
consequence is the whole point: **a test run cannot rewrite the oracle.** When a
divergence happens, the suite fails, the diff shows up in review, and accepting it
requires an explicit commit that updates the `.txt` file *and* this document together.

This was chosen over `insta`, which rewrites `.snap` files on mismatch **by default**.
For this oracle that is precisely backwards: a colour-science claim needs a human to
consciously accept a numeric change, not a test suite that approves its own numbers.
`Mat3`'s derived `Debug` is the stable serialisation contract, and `f64`'s
shortest-round-trip formatting makes the files byte-identical across platforms.

---

## 7. Q-10 — a limitation of this document's claims, not engineered around

The position of the compositor CTM relative to **limited-range 16–235 scaling** is
**undocumented in the compositor protocols we target**. We do not know whether a CTM
applies before or after studio-swing range compression, and we have not assumed either
way.

This is recorded here as a limit on how strongly the colours above can be claimed, not
as an engineering problem to be solved. If it turns out the CTM is applied in a
different colour space than we assume, §2's compromise matters more than it does
today. Revisit in Phase 7, where real hardware will exist to measure it.

---

## 8. Not modelled here (deferred)

- **HDR behaviour (Q-9/Q-13).** How the CTM composes with an HDR pipeline is unknown
  and is not engineered around in v0.1. Recorded in the roadmap; surfaced in Phase 7.
- **Solar azimuth / directional tint.** Would justify the heavier `spa` crate. v0.2+.
- **Physical Planckian → XYZ as an explicit `algorithm` config value.** v0.2+.
- **`chrono-tz` / named time zones.** v0.1 needs only wall-clock `HH:MM` plus an offset
  sample, never an IANA zone lookup.

---

## Related

- `src/core/tint.rs` — the implementation and its inline tests
- `.planning/phases/01-pure-core/01-CONTEXT.md` — the decisions this document records

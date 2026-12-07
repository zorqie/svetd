# Fixture Parameter Model (discussion)

> Status: **discussion only, not an action plan.** Extracted from the easing discussion (former O4).
> Scope: how fixture parameters are represented as values, and how the render step turns them into DMX bytes. Easing and effects work on these parameters and shouldn't care about DMX channels.

---

## 1. Current state (checked in the code)

- **One `FloatParam` per DMX channel name** in the mode ([fixture.rs L18-L62](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fixture.rs#L18-L62)). Values are floats from 0 to 255.
- **The OFL loader reads only `type` and `color`** ([profile.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/profile.rs)). `fineChannelAliases`, capabilities, ranges and angles are ignored.
- **Render** writes `val as u8` per channel (truncation, [fixture.rs L235](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fixture.rs#L235)). Virtual dimmer: colour channels are multiplied by `Dimmer/255` when there's no physical intensity channel.
- **Order:** effects/eases → fixture render → raw channel merge. This already matches your intention.
- **The bundled profiles** (generic RGB/RGBW/RGBWAUV, 6-channel moving head) have no fine channels and no multi-function channels.

---

## 2. Decided so far

1. **16-bit:** one logical parameter per function. The render writes 1 or 2 bytes depending on profile and mode. Easing and effects don't care.
2. **Raw channel commands** override that DMX address directly, whatever its logical function. They're for special cases and testing. *(Future idea, not now: make the fixture id the default target, so `1@50` = fixture 1 at 50%.)*
3. **No commands that address fine channels.** Fine control comes from parameter resolution (e.g. `f1.pan@93.391` in degrees, or `f1.tilt@31.58%`).

---

## 3. Value scales: 0–255 vs. meaningful units

| | 0–255 everywhere (today) | Per-type units (intensity/colour %, pan/tilt degrees or ±100) |
|---|---|---|
| Pros | No conversion. Matches 8-bit DMX. Existing cues, presets and effects (`fx(cycle,0,255…)`) keep working. Simple parser. | Values are fixture-independent (the same `pan@45` aims the same on different heads). 16-bit and fine control come naturally. Offsets/invert are natural. Effects read as intent (`fx(cycle,-45,45)`). Matches how operators think. |
| Cons | Meaningless for 16-bit and for physical position (255 = 540° on one head, 360° on another). `%` → ×2.55 conversions everywhere. Can't express sub-step resolution meaningfully. | The render must convert per fixture. Profiles without angle data need a fallback (±100%). **Breaking change** for existing cue/preset/effect files. Effects or presets that span different parameter types need units per parameter. Unknown/generic channels still need a raw-ish scale. |

Proposed direction (for discussion):
- **Intensity and colour emitters:** 0–100%.
- **Pan/Tilt:** degrees centred on 0 when the profile gives an angle range (e.g. 540° → [-270, 270]); otherwise [-100, 100].
- **Generic/unknown channels:** 0–255 (or 0–100%).

Storing a unit-less normalized value (0..1, or -1..1) internally and converting only at parse and display time is an alternative worth weighing.

---

## 4. Per-fixture calibration (render-time, after easing/effects)

- **Pan/Tilt:** offset, invert, maybe swap. Possibly an offset curve/table for non-linear mechanics.
- **Colour matching:** per-emitter offset/scale or a curve, so different fixtures render the same colour the same way.
- **Dimmer response curve:** already listed in Phase 2. It belongs to this same calibration layer.
- **Where it lives:** per fixture in `patch.json` (or a calibration file referenced from it). It's applied in the fixture render, so cues stay fixture-independent.

---

## 5. Multi-function channels (capability ranges)

Examples you raised:
- **Spark machine**, one channel: 0–31 all off, 32–127 heater on, 128–255 sparks min→max. Logical parameters: `Heater` (on/off) and `Sparks` (level). Heater off overrides the sparks level.
- **Shutter/strobe:** `Shutter` (open/closed) overrides `Strobe` speed.
- **Gobo rotation:** [stopped, CW fast→slow, stopped, CCW slow→fast], or [stopped, index, stopped, CW speed, stopped, CCW speed]. Logical parameters: rotation mode (stopped/index/CW/CCW), angle (index), speed.

Two concerns:
1. Part of a channel can be eased and part can't.
2. One logical parameter overrides another.

**Proposed model: logical parameters plus a channel composer.**
- A fixture exposes **logical parameters**, each with a kind:
  - **continuous** (eases): `Sparks`, `StrobeSpeed`, `RotationSpeed`, `RotationAngle`
  - **enumerated** (snaps): `Heater`, `Shutter`, `RotationMode`
- Each DMX channel has a **composer**: an ordered list of ranges. Each range has a condition on enumerated parameters and an optional continuous parameter mapped into the range, in either direction. The **first matching range wins**, which encodes the override rules.
  - Spark machine:
    1. `Heater = off` → 0.
    2. `Sparks > 0` → map `Sparks` 0–100% onto 128–255.
    3. otherwise → 32 (heater only).
  - Shutter:
    1. `Shutter = closed` → closed value.
    2. `StrobeSpeed > 0` → strobe range.
    3. otherwise → open value.
  - Gobo:
    1. `RotationMode = index` → map `RotationAngle` into the index range.
    2. `CW` → map `RotationSpeed` into the CW range (reversed if the range is fast→slow).
    3. …
- Easing and effects run on logical parameters, so concern 1 disappears: continuous parameters ease, enumerated ones snap. The composer runs at render time, after easing (the same place as 16-bit splitting and calibration).
- **Source of the mapping:** OFL `capabilities` describe ranges (`ShutterStrobe` with `shutterEffect`, `Rotation` with speeds, `Generic`…). Some cases can be inferred, but many (like the spark machine, likely `Generic`) need a **hand-written logical mapping** per profile. Open: inference vs. override file vs. both.

Open questions:
1. Is a "first matching range wins" composer expressive enough, or do some fixtures need more complex rules?
2. How do commands address logical parameters (`f1.sparks@50%`, `f1.shutter@closed`)? How are enumerated values named?
3. What about a continuous parameter while its range is inactive (e.g. `Sparks` easing while `Heater = off`)? It keeps easing invisibly, so the output jumps to the current value when the heater turns on. Is that acceptable?

---

## 6. Rounding: which is closer to linear?

For a fade from 0.0 to 255.0, with the true value `v(t)` rising linearly:
- **Truncation** (`floor`): the output is always ≤ `v`. Error is between 0 and −1 step, averaging **−0.5 step**. 255 is reached only at the very end.
- **Rounding** (`round`): error is within **±0.5 step**, averaging **0**. Each output step happens centred on the true crossing point.

So **rounding is closer to linear**, with half the maximum error and no bias. The same holds for u16, though there the error (1/65535) is negligible either way. Note: I checked that `100% × 2.55` in f32 gives exactly 255.0, so full stays full even with truncation; the difference is mid-range (e.g. 50% = 127.5 → 127 truncated vs. 128 rounded).

---

## 7. Before or after the easing backlog?

| | Do the parameter model **before** the backlog | Do it **after** |
|---|---|---|
| Pros | Render-level tests (T0, A1) and the easeability rules (`is_fixture_param_easeable`, B4) get written once, against the final model. Logical parameters make "what eases" natural. A breaking value-scale change happens before more show data accumulates. | Known high-severity bugs (A2–A4) get fixed first, so the system becomes usable and testable now. The backlog is mostly independent (LiveWorkspace, processor, timing). Smaller, verifiable steps; no two large changes mixed. The design here isn't settled yet. |
| Cons | A large undecided design blocks fixes for visible bugs. Two big changes at once make regressions hard to attribute. | Some render tests and easeability code will be touched again. |

My suggestion: **after**, with two cheap hedges.
- T0 (`render_frame` extraction) is useful in both cases. Write the render tests so they use logical values (via the `TestRig`) rather than relying on channel internals.
- Keep the B4 and `is_fixture_param_easeable` changes minimal.

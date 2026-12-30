# SvetD Effects Reference (`@fx(...)`)

Complete reference for inline effects, periodic scheduling, element-level phase spread, and live effect control implemented in `src/engine/fx/` and `src/input/parser/fx.rs`. For targets, durations, activation/release timing slots, and general CLI grammar, see [parser_syntax.md](parser_syntax.md).

---

## 1. Overview & Saved Effects

Effects attach to targets using `@fx(...)` or a saved effect reference `@fx<id|name>`:

```text
<target>@fx(<spec>)[/<activation-timing>]      -> inline Wave, Random, or PresetChase
<target>@fx<id|name>[/<activation-timing>]     -> saved effect from config/show/effects.json
<target>@fx(<control>)                         -> live mutation (FxControl) on running EffectGroup(s)
```

- **Case-insensitive:** `fx(...)`, `Fx(...)`, and `FX(...)` are all accepted.
- **Saved effects (`config/show/effects.json`):** Store `{ name, raw }` and are always re-parsed from `raw` on load (compiled specs are never persisted to disk). CLI lookup resolves numeric ID first, then name (`_` matches spaces, quoted names supported: `f1@fx'Cycle slow'`).
- **Envelope timing:** Append standard activation timing slots after the closing `)`:
  ```text
  f1@fx(bell,100%,1b)/2s
  f1@fx(tri,100%,1s,op=abs)/1s/2s/3s/4s
  f1@fx(chase,Red,Green,4b)/1s/2s         -> eases PresetChase `mix` 0% -> 100% over 2s
  ```

---

## 2. Shared Periodic Parameters (`PeriodicParams`)

`Wave`, `Random` (`rnd`/`rnd0`), and `PresetChase` (`chase`) all share the same scheduling, phase spread, layout, and looping parameters:

| Parameter | Aliases | Default | Description |
|---|---|---|---|
| `t` | `time`, `duration`, `speed`, `rate` | `1b` | Cycle period (`s`, `b`, ratios `1:4b`, or unitless using `settings.default.time_unit`). |
| `w` | `width` | `100%` | Portion of the period/segment occupied by the wave or easing ramp (remainder holds `0` on `Wave`, `v2`/`0` on `rnd`/`rnd0`, or target preset on `chase`). Values `> 100%` are permitted everywhere: `Wave` uses `w > 100%` directly (e.g. `bell` at `w=200%` gives a smooth S-curve followed by a hard jump), while `rnd`/`rnd0`/`chase` clamp easing progress to `[0, 1]`. |
| `ph` | `phase`, `spread`, `phase_spread` | `100%` | Spatial phase spread across elements within a section (`%`, negative flips travel direction, or `random`). |
| `op` | `method` | `add` (`Wave`/`rnd`/`rnd0`), `abs` (`chase`) | `MathOp`: `add`, `sub` (`subtract`), `mul` (`multiply`), `abs` (`absolute`/`replace`). |
| `into` | `split` | `1` | Divide grouped blocks into `S ≥ 1` sections; phase spread applies within each section. |
| `mirror` | `mirror=true\|false\|on\|off` or bare flag | `false` | Spatially mirror alternate sections when `split >= 2` (ignored when `split == 1`). |
| `by` | `groupby`, `group_by`, `group` | `1` | Group adjacent elements into blocks of `G ≥ 1` moving (and rolling RNG) in lockstep. |
| `dir` | `direction` | `forward` | Time progression (or bare flag): `forward`, `backward`, `bounce` (alternates forward/backward each period), `random` (picks forward/backward per activation), `alternate` (flips forward/backward per activation). |
| `offset` | — | `0b` | Beat-grid offset in beats/ratios (`+` delays relative to the global Ableton Link beat clock). |
| `once` / `loop` | `loop=N`, `loop=0`, `loop=inf`, bare `once`/`loop` | infinite | Finite cycle count (`once` = `loop=1`; omitted / `0` / `inf` / `loop` = infinite until released). Finite effects start at local `t = 0` and retire after the last staggered element finishes (`bounce, once` completes a full round-trip). |
| `ease_param` | `ease` | `height` (`Wave`/`rnd`/`rnd0`), `mix` (`chase`) | Parameter faded by Cue/Step/CueList activation/release envelopes: `height` (or `mix` on `chase`), `width`, or `time`. |

### Global Beat Sync (`G24`)

Looping beat-timed `Wave`, `Random`, and `PresetChase` effects lock directly to the global Ableton Link beat clock (`current_beat - offset`). BPM swings and dynamic duration modulation never jump `period_idx`.

### Inline Parameter Ramps, Named Variables & Nested Sub-Effects

Numeric/percentage arguments (`h`, `w`, `mix`) and durations (`t`) accept inline linear ramps (`100%/2s`), **symbolic variable references** (`ParamRef::Named`), or nested `fx(...)` sub-effects via `ParamRef`:

- **Global variables:** `$name` (shorthand for `global.<name>`) or explicit `global.<name>`, backed by `config/show/globals.json` (plus built-ins `global.tempo` and `global.master`).
- **Playback references:** `pb.<id>` (normalized `0..100`% fader position, matching wire `0..1` × 100) and `pb.<id>.value` (mapped to the playback's `min..max` range).
- **Duration unit suffixes:** Append `:b` or `:s` on variable durations (`t=$fx_time:b`, `t=pb.3.value:s`); omitting uses `settings.default.time_unit` and normalizes with an explicit unit on save.
- **Uncapped `height` & `width`:** Both literal and variable-driven `height` and `width` remain uncapped above `100%`.
- **Reload-safe symbolic storage:** `ParamRef::Named` is preserved inside cues, saved effects, and Programmer (never baked to a runtime `ParamId`) and resolves dynamically at bind time across `load show`.
- **Live & timed modulation:** Update globals anytime with `//fx_size=80` or ease smoothly frame-by-frame with `//fx_size=100/2s`. Live `t=$var` changes integrate phase incrementally with zero phase jumps and guard values `<= 0.0` safely.
- **Missing-variable fallback & isolation:** Missing variables emit a warning and fall back safely to `0.0`. Cue `ease_in`/`ease_out` envelopes and live `FxControl` mutations (`h=50%`, `h=2x`, `t=2x`, `w=2x`) never mutate shared `global.*` or `pb.*` parameters (live `FxControl` detaches that running instance to a literal).

```text
f1@fx(bell, 100%/2s, 1:2b)
f1@fx(rnd, h=fx(sine, 50%, 4s), t=2b)
f1@fx(chase, Red, Green, mix=100%/2s, t=4b)
f1..16@fx(sine, h=$fx_size, w=$fx_width, t=$fx_time:b)
f1..8@fx(chase, Red, Blue, m=pb.1, t=pb.3.value:s)
//fx_size=100/2s
```

---

## 3. Periodic Easing (`Easing::apply_periodic`)

Used by `rnd`, `rnd0`, and `chase` to interpolate over progress `p = clamp(u / w, 0, 1)`:

| Keyword | Formula | Notes |
|---|---|---|
| `linear` *(default)* | `p` | Straight ramp `0 → 1`. |
| `sine` | `(1 - cos(πp)) / 2` | Smooth S-curve `0 → 1`. |
| `step` | `0` if `p < 0.5`, else `1` | Snaps at midpoint (`0.5`) so `rnd` and `rnd0` behave identically when `w = 100%`. |

> Note: One-shot Cue/Command easing (`Easing::apply_one_way`) is unchanged and still snaps immediately to `1.0` on `Step`.

---

## 4. `Wave` Effects (`fx([wave,] <shape>, ...)`)

Format:

```text
<target>@fx([wave,] <shape>, <args...>)[/<activation-timing>]
```

- **Shapes (`u ∈ [0, 1)` → `[-1, +1]`):**
  - `sine` — `sin(2πu)`
  - `bell` — `(1 - cos(2πu)) / 2` (`0 → 1 → 0`)
  - `triangle` (`tri`) — linear `0 → 1 → 0`
  - `ramp_up` (`linear`) — linear `0 → 1`
  - `ramp_down` — linear `1 → 0`
  - `square` (`step`) — `1` for `u < 0.5`, `0` otherwise
- **Positional shorthand:** `wave` is optional; omitting it defaults to `Wave` with `op=add`, `shape=sine`, `h=100%`, `t=1b`.
  - 1st value → `height` (always `%`; negative allowed, e.g. `-50%`)
  - 2nd bare value or explicit `s`/`b`/`:` token → `time`
- **Height scaling:**
  - `Fixture` / `Channel`: `add`/`sub`/`abs` scale by `(h / 100) * 255`; `mul` scales by `h / 100` (e.g. `h=83%` → `0.83`).
  - `Effect` sub-effects: `add`/`sub`/`abs` use `h` directly; `mul` uses `h / 100`.
- **Examples:**
  ```text
  f1..16@fx(sine, 100, 4b)
  f1..16@fx(bell, 255, 2b, w=50%)
  f1..16@fx(bell,h=-50%,t=1:4b,w=200%,ph=-100%,op=mul,into=2,mirror,by=2,bounce,offset=1:2b,once)
  f1@fx(tri,100%,1s,w=100%,op=abs,ease_param=width)/2s
  ```

---

## 5. Unified `Random` Effects (`fx(rnd, ...)` / `fx(rnd0, ...)`)

Format:

```text
<target>@fx(rnd|rnd0, <args...>)[/<activation-timing>]
```

- **Unified parameters:** Uses `%` `height` (negative allowed; scaled identically to `Wave`), `PeriodicParams`, and `Easing::apply_periodic` (`linear` default, `sine`, `step`). Default `op=add`, `h=100%`, `t=1b`, `w=100%`, `ease_param=height`.
- **Behavior:**
  - **`rnd`:** Interpolates from the previous period's random value `v1` to the current period's random value `v2` over `width` of the period, then holds `v2`.
  - **`rnd0`:** Starts at the current period's random value `v1` and eases to `0` over `width` of the period, then holds `0`. With `step` and `w=100%`, holds `v1` for the first half and snaps to `0` at `0.5`.
- **Deterministic synced RNG:** Uses pure `hash_rand(group_seed, block_slot, period_idx) ∈ [0.0, 1.0]` with no mutable per-instance RNG state. All fixtures in a `by=G` block or `gN` group element roll the exact same random value in lockstep, with zero drift across `pause`/`resume`, `reverse`, `bounce`, BPM swings, or live mutations.
- **Positional shorthand:**
  - 1st value → `height` (`%`, negative allowed)
  - 2nd bare value or explicit `s`/`b`/`:` token → `time`
  - Bare easing keywords: `linear`, `sine`, `step`
  - Named: `h`/`height`, `easing`/`shape`, plus all `PeriodicParams` and `ease_param` (`height`, `width`, `time`)
- **Examples:**
  ```text
  f1..10@fx(rnd, 100%, 2b)
  f1..10@fx(rnd0, 50%, 1b, sine)
  f1..10@fx(rnd, h=98%, t=1:2b, sine, op=abs)
  f1..16@fx(rnd0, h=100%, t=4b, w=40%, by=2, step)
  f1@fx(rnd, 100%, 2b, offset=1:2b)
  ```

---

## 6. `PresetChase` (`fx(chase, <p1>, <p2>, ...)`)

Multi-preset ring chase (`C2`, `N ≥ 2` presets): cycles `P_0 → P_1 → ... → P_{N-1} → P_0` (alternating `A ↔ B` for 2 presets). Each segment spans `1/N` of period `t`, easing `P_k → P_{(k+1)%N}` over `width` of the segment and holding `P_{(k+1)%N}` for the remainder.

Format:

```text
<target>@fx(chase, <preset1>, <preset2>[, <preset3>...], <args...>)[/<activation-timing>]
```

- **Defaults:** `op=abs` (`Replace`), `mix=100%`, `easing=linear`, `t=1b`, `w=100%`, `ease_param=mix`.
- **Quoted preset names:** Wrap names containing spaces, delimiters (`, ( ) = / \ ' "`), leading digits, `fx(`, or bare keywords (`sine`, `step`, `once`, `add`, etc.) in `'...'` or `"..."` (escaping `\` as `\\` and the quote as `\'`):
  ```text
  f1..8@fx(chase, 'Warm White', 'Cool, White', 4b, sine)
  f1@fx(chase, '50/50 Mix', 'Joe\'s / Red', 2s)/1s/2s
  ```
- **Crossfading (`mix` / `m`):** Blends the chase over the underlying live/base value (`input + (chase_val - input) * mix`), so `go q1/2s` and `stop q1/2s` smoothly crossfade into/out of whatever look is live without flashing through black. Finite `once`/`loop=N` chases hold `input` for inactive elements.
- **Parameter resolution & intersection:**
  - Preset names resolve dynamically (`fixture.presets` → `global_presets`) at bind time so edits to a preset update subsequent triggers.
  - Binds the **intersection** of parameters present in **all** listed presets (case-insensitive).
  - Emits warnings for: unknown preset(s), mismatched parameters (skipped while common parameters still run), and empty intersections (binding skipped).
- **Dot-parameter filtering:** Narrow bound parameters explicitly, e.g. `f1..16.pan@fx(chase, Left, Right, 4b)`.
- **Non-easeable parameters:** Parameters where `is_fixture_param_easeable` is `false` (e.g. `Gobo`, `Shutter`) snap at `eased >= 0.5` (and `mix >= 0.5`).
- **Raw DMX channels:** Rejected at both parse time and engine bind time.
- **Examples:**
  ```text
  f1..8@fx(chase, Red, Green, 4b)
  f1..8@fx(chase, Red, Green, Blue, 3b, sine, w=50%)
  g1..4@fx(chase, Red, Blue, 2b, step)
  f1..8.pan@fx(chase, Left, Right, 4b, bounce)
  ```

---

## 7. Element-Level Phase Spread (`E1`) & Overlapping Targets

Targets preserve exact left-to-right token order (`P16`) and support group ranges (`g1..4`, `g1..8*2+1`):

- **Smart Rule E1:**
  - **Single group** (`gTop@fx(...)`, `gAll@fx(...)`, `g1*2-f3@fx(...)`) → spreads across its resolved fixtures.
  - **Single fixture or cell-group** (`f1@fx(...)`, `f301.RGB@fx(...)`) → keeps a fixture's parameters together in 1 element (or 1 element per cell on matrix fixtures/cell-groups).
  - **Multi-element targets containing groups** (`g1..4`, `g1,g2`, `f1,g1,f2,g2`) → each comma-separated token / range-expanded group counts as **1 element** regardless of how many fixtures are inside it (empty group buckets preserve spread spacing).
- **Overlapping targets:** When a fixture/parameter appears in multiple elements (e.g. `f1,g1,f2,g2` where `f1 ∈ g1`), a single `EffectInstance` holds all element offsets (`phase_offsets: Vec<f32>`, `rng_slots: Vec<usize>`). On every tick, the **most-recently-triggered element wins** (smallest elapsed phase since entry), so `f1` restarts cleanly in lockstep with `g1` when `g1`'s offset begins.

---

## 8. Live Effect Control (`FxControl`)

Mutate matching running `EffectGroup`(s) in place without restarting phase:

```text
f1..16@fx(pause)                      -> freeze effect advancement
f1..16@fx(resume)                     -> unfreeze (alias: unpause) with zero phase jump
f1..16@fx(reverse)                    -> flip forward <-> backward with zero phase jump
f1..16@fx(forward|backward|bounce|random|alternate)
f1..16@fx(t=2x, h=0.5x)               -> relative multipliers (also supports m=/mix=, w=, ph=, h=-1x)
f1..16@fx(w=75%, into=2, mirror)      -> live absolute overrides & layout recomputation
f1..16@fx(easing=step)                -> live easing change (`linear`/`sine`/`step`)
```

- **Exact target matching:**
  - **Bare targets** (e.g. `f1..32@fx(t=2s)` or `@fx(w=50%)`) match bare-target running `EffectGroup`(s) by their **resolved target entities** (fixtures, cells, or channels), so they control non-`Dimmer` effects like `PresetChase` and work across equivalent group aliases (e.g. `g1` ↔ `f1..32`).
  - **Explicit `.param` filters** (e.g. `f1..32.dimmer@fx(h=50%)`) match the exact running parameter set, allowing independent control of e.g. a `Dimmer` wave alongside an RGB `PresetChase` on the same fixtures.
  - Partial subsets (e.g. `f1..8` of an `f1..16` effect, or `f1..32.red` of a full RGB chase) are rejected with a warning.
- **Programmer folding:** If Programmer already holds a matching `Wave`, `Random`, or `PresetChase` on the exact target, mutations fold directly into that Programmer entry and update live output immediately (`pause`/`resume` do not fold). Otherwise, the `FxControl` stays in Programmer as its own command (saveable into a Cue) and executes live.
- **Programmer deduplication & layering:**
  - `PresetChase` deduplicates by its preset parameter intersection (so `g1..4@fx(chase,red,blue)` coexists with `g1..4@full` and disjoint chases in either order, and unknown/empty intersections never collide with `Dimmer`).
  - Layering effects (`op=add`/`sub`/`mul`, or `PresetChase` with `mix < 100%` / dynamic `mix`) preserve an earlier static `Level`/`Preset` base on the same target in Programmer so both save into a Cue. `op=abs` (and `mix=100%` chases) or a later static level/preset still replaces overlapping entries.

# SvetD Parser Syntax & CLI Grammar Reference

This reference documents the current CLI and cue command grammar implemented in `src/input/parser/`:

- `mod.rs` — `ParserState`, `parse_command_line`, and verb-first dispatch
- `commands.rs` — non-`@` system, playback, workspace, and reload verbs
- `at.rs` — `<target>@<value>` commands, bare target selection, and raw normalization
- `target.rs` — fixtures, matrix cells/groups, groups, raw channels, and CLI validation (`G30`)
- `fx.rs` — inline `fx(...)` specifications and normalization
- `timing.rs` — duration literals, top-level slash splitting, and activation/release timing slots

When a line is parsed, leading verbs (`swap`, `clear`, `save`, `load`, `go`, `next`, `prev`, `pause`, `stop`, `add q...`, `sub`) are dispatched first. Everything else falls through to `@` command / target selection parsing. Leading/trailing whitespace is trimmed and empty lines are ignored.

---

## 1. Targets (`target.rs`)

### Stored Numeric IDs & Sigils

All 7 numeric stores (`fixtures`, `groups`, `cues`, `cuelists`, `executors`, `effects`, `playbacks`) store **purely numeric string IDs** (`"1"`, `"2"`, `"301"`). **Decimal IDs (`"10.1"`) are allowed on cues only**; all other numeric stores are integer-only. `presets.json` remains named.

- CLI commands keep lowercase **type sigils** (`f`, `g`, `q`, `s`, `fx`) for readability.
- Every sigil resolves **numeric ID first**, then entity **name** (case-insensitive; `_` matches spaces in stored names).
- **Quoted names:** Single- or double-quoted names right after a sigil allow spaces and delimiter characters (e.g. `f'Par 1'`, `f"Pix Bar".P1..4`, `g'Left-Right'`, `go q'Slow Fade'/2s`, `go q"A/B"/1s`, `go s"Simple red-green"`, `f1@fx'Cycle slow'`). Unquoted names stop at delimiters (`@ , - + / * ? =`).
- Canonical `format_cli()` / `format_web()` output uses lowercase sigils (`f1`, `f1..4`, `f4.P1..16`, `g1`, `gAll`, `add q1`).

### Target Types

- **Fixtures (`f` prefix):** Case-insensitive; single IDs/names, inclusive ranges, stepped ranges (`*N`, optional `+K` offset), and comma-separated lists.
  - `f1` → Fixture `1`
  - `f1..10` → Inclusive range `1` through `10`
  - `f1..16*2` → Every 2nd fixture starting at 1 (`1, 3, 5, ...`)
  - `f1..16*2+1` → Every 2nd fixture with offset 1 (`2, 4, 6, ...`)
  - `f1..5,f8` → Combined range and list
  - `fPar_1` / `f'Par 1'` → Resolves by name to numeric ID
- **Matrix Cells, Cell Ranges & Cell Groups (`.` after fixture ID/name):** Resolved against fixture profile metadata (`FixtureCellMeta`). Spaces in OFL names are normalized to `_` (e.g. `Beam_1`, `Warm_White`).
  - `f4.p3` → Single cell `4.P3`
  - `f4.beam_1` → Single cell `4.Beam_1`
  - `f"Pix Bar".p1..4` → Cell range on fixture matched by quoted name
  - `f4.p1..16` / `f4.p1..16*2` / `f4.p1..16*2+1` / `f4.beam_1..12` → Cell range (optionally stepped with offset; expanded to individual cell targets)
  - `f4.rgb` / `f4.beams` → Cell group (kept unexpanded so effects can spread sequentially across cells)
  - `f4.p3.red` / `f4.p1..16.red` / `f4.rgb.blue` → Cell(s) filtered to a parameter
- **Groups (`g` prefix):** Matches by group ID (`g1`) or group name (`gTop`, `g'Left-Right'`, case-insensitive; `_` matches spaces).
  - **Virtual `gAll`:** Always available and resolves to all patched fixtures (sorted in numeric ID order via `cmp_numeric_id`, e.g. `gAll@red`, `gAll.pan@50`, `sub gAll`). If `groups.json` defines a group named `"All"` (or ID `gAll`/`all`), that stored group takes precedence over virtual `gAll`.
  - **Stepping & offset (`*N`, `*N+K`):** Applied dynamically to the group's resolved fixture list (e.g. `g1*2` = `[1, 3, 5, ...]`, `g1*2+1` = `[2, 4, 6, ...]`, `gAll*3`).
  - **Symbolic exclusions (repeated `-`):** Subtract global fixtures, ranges, cells, or groups dynamically at activation time (**step is applied before exclude**):
    - `g1-f2-f4` → group 1 excluding fixtures 2 and 4 (`,` stays the top-level union separator, so `g1-f2,f4` means `(g1 minus f2) plus f4`)
    - `g1-f2..4` / `g1-f2..10*2` → exclude fixture ranges (optionally stepped)
    - `g1-g2` / `gAll-f13..15-f201` → exclude another group or list of fixtures
    - `g1*2-f3` → apply `*2` step first, then exclude fixture 3
    - `g1-f2.red` → dot-parameters must appear at the end and apply to the whole group term
    - `g'Left-Right'*2-f'Par 1'-g'Sub-Group'.red` → quoted names preserve `-` and `*` inside quotes
- **Raw DMX Channels (no prefix):** Direct 1-based DMX addresses (`1..=512`).
  - `1` → Channel 1
  - `1..12` → Inclusive range 1..=12
  - `1,3,5,7..12` → Combined list and range
  - `1..100*3` / `1..10*2+1` → Stepped range with optional offset
  - Raw channels do **not** support `.param` filters or presets.

### Mixing Targets & Parameter Filters

- **Mixing fixtures and groups** produces a single `At` command:
  - `gTop,f2@Blue` → One `At` targeting fixture `2` + group `1`
- **Mixing raw channels with fixtures/groups** splits into separate `Channel` and `At` commands sharing the same timing:
  - `1,f2@50/2s` → `Channel([1], 50)/2s` + `At([2], 50)/2s`
- **Parameter filters (`.` notation):** Filter a fixture, cell, or group target to specific logical parameters (capitalized automatically):
  - `f1.red@100`
  - `f1.red.green@100`
  - `gTop.red@100`
  - `f2.pan@45`

### Selection Memory (`last_target`)

Entering a bare target updates `last_target` without emitting a command. Subsequent commands can omit the target or start with `.`:

```text
f1              -> selects fixture 1 (no command emitted)
@50             -> normalizes and stores as f1@50
.blue@100/2     -> normalizes and stores as f1.blue@100/2s
1,f2            -> selects channels [1] + fixture 2
@50             -> emits Channel([1], 50) + At([2], 50); normalizes as 1,f2@50
```

### Strict CLI Validation vs. Lenient Stored Cues (`G30`)

- **CLI input (`parse_command_line`):** Rejects malformed/out-of-range channels (`0`, `513`, `10..2`, `123abc`), unknown groups (`g999`, `grwega89`), unpatched single fixtures (`f999`), empty-match ranges (`f50..60`), invalid cell ranges/typos (`f4.p99`, `f4.p1..99`), unknown dot-parameters (`f1.bogus`, `gTop.bogus`), and `.param` on raw channels (`1.green`). Partial fixture ranges (e.g. `f1..4` when only `1`, `2`, `4` are patched) filter to patched fixtures. Rejected CLI targets do not overwrite `last_target`.
- **Right-hand unknown presets:** Remain accepted on valid targets (e.g. `f1@gy897`) and are flagged missing in the web UI.
- **Stored cue files (`parse_command`):** Loaded leniently so cues created on a different rig still load without rewriting their raw `commands` strings.

---

## 2. Values & `@` Commands (`at.rs`)

Format:

```text
<target>@<value>[<activation-timing>][?]
```

| Value form | Example | Result |
|---|---|---|
| Raw numeric (`0..=255` scale) | `f5@50`, `1@128` | `Level(50.0)`, `Level(128.0)` |
| Percentage (`%` multiplies by `2.55`) | `f1@50%` | `Level(127.5)` |
| Full intensity | `f1@full` | `Level(255.0)` |
| Preset name (case-insensitive on lookup) | `f1@Red`, `f1@Locate`, `f4.beams@Warm_White` | `Preset("Red")` (forbidden on raw channels) |
| Saved effect (`effects.json`) | `f1@fx1`, `f1@fxCycle_slow`, `f1@fx'Cycle slow'` | `Effect(...)` (ID first, then name; checked **before** presets; malformed/missing quoted effect errors, unquoted unknown falls through to `Preset`) |
| Inline effect / live fx control | `f1@fx(sine,100,4b)`, `f1..16@fx(pause)` | `Effect(...)` or `FxControl(...)` |

- Appending `?` routes the command to the **blind** workspace instead of the **programmer** (`f1@50/2s?`).
- A trailing `!` on a non-`fx()` value is stripped (e.g. `f1@100!`).
- A command without a value (e.g. `f1@`) or bare target (`f1`) updates `last_target` without emitting commands.
- `add q<id|name>[/<activation-timing>]` is also accepted inside stored cue `commands` as `Command::IncludeCue`.

---

## 3. Durations & Timing Slots (`timing.rs`)

### Duration Literals

| Format | Examples | Meaning |
|---|---|---|
| Seconds | `2s`, `0.5s` | Wall-clock duration in seconds |
| Beats | `4b`, `0.25b` | Tempo-synced duration in beats |
| Beat ratios | `1:2b`, `1:4b`, `1:16b`, `3:4b` | Fractional beats (`0.5b`, `0.25b`, `0.0625b`, `0.75b`); `1/2b` and `1:0b` are invalid |
| Unitless | `2`, `0`, `1:4` (when default is `beats`) | Uses `settings.default.time_unit` (`seconds` or `beats`). Stored commands are normalized with explicit `s`/`b` so later setting changes do not alter saved cues. |

- An explicit `0` (`1@100/0`) is distinct from an omitted slot (`None`).
- Slashes inside parentheses (e.g. `fx(cycle, 100/2s, sine, 1:2b)`) are ignored when splitting command timing slots.

### Activation Timing Slots

Used by `@` commands, `go`, `next`, `prev`, and `add q...`:

| Slash count | Form | Fields set |
|---|---|---|
| `0` | `f1@100` | all `None` |
| `1` | `/<in>` | `ease_in` |
| `2` | `/<delay>/<in>` | `delay`, `ease_in` |
| `4` | `/<delay>/<in>/<hold>/<out>` | `delay`, `ease_in`, `hold`, `ease_out` |

- `3` or `5+` slots return a parse error.
- An empty `<hold>` slot means `UntilRelease` (e.g. `1@100//2s//5s` sets `in = 2s`, `hold = UntilRelease`, `out = 5s`).

### Release Timing Slots

Used by `stop`, `clear`, and `sub`:

| Slash count | Form | Fields set |
|---|---|---|
| `0` | `stop q1` | all `None` |
| `1` | `/<out>` | `ease_out` |
| `2` | `/<hold>/<out>` | `hold`, `ease_out` |

- `3+` slots return a parse error.

---

## 4. Inline Effects `fx(...)` (`fx.rs`)

### `Wave` Effects (Default — `G28`)

Format:

```text
<target>@fx([wave,] <shape>, <args...>)[/<activation-timing>]
```

- **Shape-first positional shorthand:** `wave` is optional; omitting it defaults to `Wave` with `op=add`:
  ```text
  f1..16@fx(sine, 100, 4b)
  f1..16@fx(bell, 255, 2b, w=50%)
  ```
- **Shapes (`[-1, +1]` over `t ∈ [0, 1]`):** `sine`, `bell` (`(1 - cos(2πt))/2` ∈ `[0, 1]`), `triangle` (`tri`), `ramp_up` (`linear`), `ramp_down`, `square` (`step`).
- **Positional arguments:**
  - `shape` (required if `wave` is given, else defaults to `sine`)
  - 1st value → `height` (always `%`; negative allowed, e.g. `-50%`)
  - 2nd bare value or explicit `s`/`b`/`:` token → `time` (default `1b`; uses `settings.default.time_unit` when unitless)
  - Bare flags/keywords: `mirror`, `once`, `loop`, direction (`forward`, `backward`, `bounce`, `random`, `alternate`), method (`add`, `sub`/`subtract`, `mul`/`multiply`, `abs`/`absolute`/`replace`)
- **Named arguments (`key=value`):**
  - `shape` — waveform name: `sine`, `bell`, `triangle` (`tri`), `ramp_up` (`linear`), `ramp_down`, `square` (`step`)
  - `h` / `height` — amplitude in `%` (negative allowed; default `100%`). On `Fixture`/`Channel`: `add`/`sub`/`abs` scale by `(h / 100) * 255`; `mul` scales by `h / 100` (e.g. `h=83%` → `0.83`). On `Effect` sub-effects: `add`/`sub`/`abs` use `h` directly; `mul` uses `h / 100`.
  - `t` / `time` (`duration` / `speed` / `rate`) — cycle period (`s`, `b`, ratios `1:4b`, or unitless)
  - `w` / `width` — duty cycle `%` (default `100%`; `> 100%` allowed, e.g. `bell` at `w=200%` produces a smooth S-curve followed by a hard jump)
  - `ph` / `phase` (`spread` / `phase_spread`) — spatial phase spread across targets (`%`, negative flips travel direction, or `random`; default `100%`)
  - `op` / `method` — `add` (default), `sub` (`subtract`), `mul` (`multiply`), `abs` (`absolute`/`replace`)
  - `into` / `split` — divide blocks into `S ≥ 1` sections (default `1`)
  - `mirror` (`true`/`false`/`on`/`off` or bare flag) — mirror alternate sections spatially when `split >= 2` (ignored when `split == 1`)
  - `by` / `groupby` (`group_by` / `group`) — group adjacent targets into blocks of `G ≥ 1` moving in sync (default `1`)
  - `dir` / `direction` — time progression: `forward` (default), `backward`, `bounce` (alternates forward/backward each period), `random` (picks forward/backward on each activation), `alternate` (flips forward/backward on each activation)
  - `offset` — beat-grid offset in beats/ratios (positive delays from the global Ableton Link beat clock; default `0b`)
  - `once` / `loop=N` / `loop=0` / `loop=inf` / `loop` — finite cycle count (`once` = `loop=1`; omitted / `0` / `inf` / `loop` = infinite until released). Finite waves start at local `t = 0` and retire after the last staggered fixture finishes (`bounce, once` completes a full round-trip).
  - `ease_param` / `ease` — parameter faded by Cue/Step/CueList envelopes: `height` (default), `width`, or `time`
- **Inline parameter ramps & nesting:**
  - `h=100%/2s`, `w=50%/2b`, or nested `fx(...)` sub-effects work via `ParamRef`.
- **Example (full named):**
  ```text
  f1..16@fx(bell,h=-50%,t=1:4b,w=200%,ph=-100%,op=mul,into=2,mirror,by=2,bounce,offset=1:2b,once)
  ```

### Live Effect Control (`FxControl`)

Mutate matching running `EffectGroup`(s) in place without restarting phase:

```text
f1..16@fx(pause)                      -> freeze effect advancement
f1..16@fx(resume)                     -> unfreeze (alias: unpause) with zero phase jump
f1..16@fx(reverse)                    -> flip forward <-> backward with zero phase jump
f1..16@fx(forward|backward|bounce|random|alternate)
f1..16@fx(t=2x, h=0.5x)               -> relative multipliers (also supports w=, ph=, h=-1x)
f1..16@fx(w=75%, into=2, mirror)      -> live absolute overrides & layout recomputation
```

- **Exact target-set matching:** The command target must exactly match the running `EffectGroup`'s target set; partial subsets (e.g. `f1..8` of an `f1..16` wave) fail and emit a warning.
- **Programmer folding:** If Programmer already holds a matching `Wave` on the exact target, mutations fold directly into that Programmer entry and update live output immediately. Otherwise, the `FxControl` stays in Programmer as its own command (saveable into a Cue) and executes live.

### `Random` (`rnd` / `rnd0`)

- `rnd` (random) and `rnd0` (random returning to 0) **sync to the global Ableton Link beat clock** for beat-timed durations (BPM changes never jump `period_idx`) and accept `offset=<beats|ratio>` (e.g. `f1@fx(rnd,0,100,2b,offset=1:2b)`).
- **Positional arguments (`rnd` / `rnd0`):**
  - 1 numeric arg → `max` (unless `max=` is given as a named arg, in which case it sets `min`). Default `min = 0`, `max = 100`.
  - 2 numeric args → `min`, `max`.
  - Duration (explicit `s`/`b`/`:` token, or unitless after wave/method or 2 numeric args). Default `1b`.
  - Wave keywords: `linear` (default), `sine`, `step`.
  - Method/op keywords: `abs`/`absolute`/`replace` (default), `add`, `sub`/`subtract`, `mul`/`multiply`.
- **Envelope timing:** Append standard activation timing slots after the closing `)`:
  ```text
  f1@fx(bell,100,1b)/2s
  f1@fx(tri,100%,1s,op=abs)/1s/2s/3s/4s
  f1@fx(tri,100%,1s,w=100%,op=abs,ease_param=width)/2s
  ```

---

## 5. System, Playback & Reload Commands (`commands.rs`)

### Playback

```text
go[/<activation-timing>]               -> activate blind workspace into live
go q<id|name>[/<activation-timing>]    -> start cue in live (resolves ID, decimal ID, or name)
go s<id|name>[/<activation-timing>]    -> start or advance cue list (or resume paused list)
next s<id|name>[/<activation-timing>]  -> advance cue list to next step
prev s<id|name>[/<activation-timing>]  -> step cue list back to previous step
pause s<id|name>                       -> pause cue list auto-advance (no timing slots accepted)
stop q<id|name>[/<release-timing>]     -> release cue from live
stop blind[/<release-timing>]          -> release blind output from live
stop s<id|name>[/<release-timing>]     -> release cue list
```

### Programmer & Blind

```text
add q<id|name>[/<activation-timing>][?]    -> include cue in pgm (or blind with `?`); also allowed in stored cues
sub q<id|name>[/<release-timing>][?]       -> remove cue from pgm (or blind with `?`); CLI only (rejected in stored cues)
sub <target>[/<release-timing>][?]         -> remove matching target from pgm (or blind with `?`), e.g. sub f5, sub f4.p3, sub f1..4/2s, sub g1, sub 1..4; against a group, appends symbolic exclusions (e.g. `g1@red` + `sub f3` -> `g1-f3@red`) and releases excluded fixtures in Live
swap                                       -> swap pgm and blind workspaces
clear [pgm|live|blind|all][/<release-timing>] -> clear workspace (default: pgm; `clear all` clears pgm, blind, and live)
save <name>                                -> save programmer as a new cue (auto-assigned next numeric ID)
save q<id>=<name>                          -> save programmer with explicit integer or decimal cue ID (unquoted, e.g. `save q10.5=Halfway`)
```

> Note: `clear live` leaves `pgm` output active; use `clear all` to empty Live completely (including Programmer output).

### Show & Store Reloading (`load`)

```text
load show                              -> reload all 10 stores from configured `config/show/*` paths
load show <path>                       -> reload show from directory, `.zip`, or `<path>.zip`
load <store>                           -> reload one store from its configured `config/show/*` path
load <store> <path>                    -> reload one store from exact file (`.json` or `.zip`), dir, `<path>.json`, or `<path>.zip`
```

- **Exact `<store>` names (case-insensitive, no aliases):** `patch`, `effects`, `cues`, `cuelists`, `presets`, `groups`, `layouts`, `playbacks`, `executors`, `bindings`. (`layouts` is directory-backed: `config/show/layouts/*.json` on disk and `layouts/*.json` entries inside `.zip` archives.)
- **Paths:** Single unquoted token or `'single-quoted'` / `"double-quoted"` path (e.g. `load show "my shows/night 1.zip"`). Trailing arguments, empty quotes, and unclosed quotes are rejected.
- **Read-only `<path>`:** `config/show/*` remains the working folder for auto-`save`.
- **Safety & reboot:** Every `load` is refused if Live or Programmer output is active (`clear all` first). On success, Programmer and Blind are silently cleared, runtime state is re-hydrated (fixtures, playbacks, `EffectEngine`, `Origin::Default`, `ParserState`, cues, and `MidiManager`'s Tier 2 → Tier 1 active-control mask), and the web server broadcasts a fresh `"init"` payload to connected clients.

### MIDI Control Surface (`midi`)

```text
midi list                              -> scan and list available OS MIDI input ports
midi status                            -> show configured devices, active surface, and connection status
midi connect <id|all>                  -> connect (or reconnect) a configured device or all enabled devices
midi disconnect <id|all>               -> disconnect a configured device or all devices
midi surface <id> <surface>            -> hot-swap a device's Tier 1 surface (`config/surfaces/<surface>.json`), preserving the active-control mask
```

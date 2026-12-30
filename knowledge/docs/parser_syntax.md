# SvetD Parser Syntax & CLI Grammar Reference

This reference documents the current CLI and cue command grammar implemented in `src/input/parser/`:

- `mod.rs` — `ParserState`, `parse_command_line`, and verb-first dispatch
- `commands.rs` — non-`@` system, playback, workspace, and reload verbs
- `path.rs` — leading-slash transient live controls (`//...`, `/live/...`) and persisted store property edits (`/...=value`)
- `at.rs` — `<target>@<value>` commands, bare target selection, and raw normalization
- `target.rs` — fixtures, matrix cells/groups, groups, raw channels, and CLI validation (`G30`)
- `fx.rs` — inline `fx(...)` specifications and normalization
- `timing.rs` — duration literals, top-level slash splitting, and activation/release timing slots

When a line is parsed, leading `/` path commands are dispatched first, then leading verbs (`swap`, `clear`, `save`, `load`, `midi`, `output`, `osc`, `go`, `next`, `prev`, `pause`, `stop`, `add q...`, `sub`). Everything else falls through to `@` command / target selection parsing. Leading/trailing whitespace is trimmed and empty lines are ignored.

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
  - **Group ranges:** Inclusive numeric ranges and stepped ranges with optional offset (`g1..4`, `g1..8*2+1`). Strict CLI mode filters partial ranges to existing groups (erroring if empty); stored cues expand leniently.
  - **Virtual `gAll`:** Always available and resolves to all patched fixtures (sorted in numeric ID order via `cmp_numeric_id`, e.g. `gAll@red`, `gAll.pan@50`, `sub gAll`). If `groups.json` defines a group named `"All"` (or ID `gAll`/`all`), that stored group takes precedence over virtual `gAll`.
  - **Stepping & offset (`*N`, `*N+K`):** Applied dynamically to the group's resolved fixture list (e.g. `g1*2` = `[1, 3, 5, ...]`, `g1*2+1` = `[2, 4, 6, ...]`, `gAll*3`).
  - **Symbolic exclusions (repeated `-`):** Subtract global fixtures, ranges, cells, or groups dynamically at activation time (**step is applied before exclude**):
    - `g1-f2-f4` → group 1 excluding fixtures 2 and 4 (`,` stays the top-level union separator, so `g1-f2,f4` means `(g1 minus f2) plus f4`)
    - `g1-f2..4` / `g1-f2..10*2` → exclude fixture ranges (optionally stepped)
    - `g1-g2` / `gAll-f13..15-f201` → exclude another group or list of fixtures
    - `g1*2-f3` → apply `*2` step first, then exclude fixture 3
    - `g1-f2.red` → dot-parameters must appear at the end and apply to the whole group term
    - `g'Left-Right'*2-f'Par 1'-g'Sub-Group'.red` → quoted names preserve `-` and `*` inside quotes
- **Raw DMX Channels (no prefix):** Direct 1-based DMX addresses across configured universes (default `4` universes → `1..=2048`, set via `config/outputs.json`'s `universe_count`).
  - **Flat channels:** `1` → channel 1 (`1..=512` = universe 1; `371` ≡ `1u371`), `1..12`, `513..2048`, `1,3,5,7..12`, `1..100*3`, `1..10*2+1`
  - **Universe-qualified channels (`<universe>u<channel>`, case-insensitive `u`/`U`):**
    - `3u217` → Universe 3, channel 217 (flat `1241`)
    - `3u1..16` / `3u1..3u16` → Shorthand (RHS inherits universe `3`) or explicit same-universe range
    - `3u1..32*2+1` → Stepped universe range with offset
    - `1u500..2u10` / `1u500..2u10*2` → Cross-universe range (optionally stepped)
  - Canonical `format_cli()` keeps universe 1 plain (`1..16`) and formats universes 2+ as `<u1>u<ch>` (`2u1..16`), splitting consecutive runs at 512-channel boundaries (`510..512,2u1..2`).
  - Raw channels do **not** support `.param` filters, presets, or `PresetChase`.

### Mixing Targets & Parameter Filters

- **Mixing fixtures and groups** produces a single `At` command and preserves exact left-to-right token order (`P16`):
  - `gTop,f2@Blue` → One `At` targeting group `1`, then fixture `2`
  - `f1,g1,f2,g2@50` → Preserves `[f1, g1, f2, g2]` order for effect element spread, `save g`, and `/g/<id>/fixtures=...`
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

- **CLI input (`parse_command_line`):** Rejects malformed/out-of-range channels (`0`, `2049`, `0u1`, `5u1`, `2u513`, `10..2`, `123abc`), unknown groups (`g999`, `grwega89`), unpatched single fixtures (`f999`), empty-match ranges (`f50..60`), invalid cell ranges/typos (`f4.p99`, `f4.p1..99`), unknown dot-parameters (`f1.bogus`, `gTop.bogus`), and `.param` on raw channels (`1.green`). Partial fixture ranges (e.g. `f1..4` when only `1`, `2`, `4` are patched) filter to patched fixtures. Rejected CLI targets do not overwrite `last_target`.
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
- Slashes inside parentheses (e.g. `fx(rnd, 100%/2s, sine, 1:2b)`) or quotes (e.g. `fx(chase, '50/50 Mix', 'Cool, White', 2s)/1s/2s`) are ignored when splitting command timing slots.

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

Full effect documentation — shared `PeriodicParams`, `Wave` shapes, unified `rnd`/`rnd0`, `PresetChase` (`chase`), element-level phase spread (`E1`), overlapping targets, and live `FxControl` — lives in **[effects.md](effects.md)**.

Quick overview:

```text
<target>@fx([wave,] <shape>, <args...>)[/<activation-timing>]   -> Wave (default: sine, h=100%, t=1b, op=add)
<target>@fx(rnd|rnd0, <args...>)[/<activation-timing>]          -> Random / Random-to-0 (default: h=100%, t=1b, linear, op=add)
<target>@fx(chase, <p1>, <p2>..., <args...>)[/<timing>]         -> PresetChase ring (default: mix=100%, t=1b, linear, op=abs)
<target>@fx<id|name>[/<activation-timing>]                      -> Saved effect from config/show/effects.json
<target>@fx(<control>)                                          -> Live FxControl (pause, resume, reverse, t=2x, h=0.5x, mix=50%, ...)
```

Examples:

```text
f1..16@fx(sine, 100, 4b)
f1..10@fx(rnd0, 50%, 1b, sine)
f1..8@fx(chase, 'Warm White', 'Cool, White', 4b, sine)/1s/2s
f1..16@fx(t=2x, h=0.5x)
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
save q=<name>                              -> symmetric alias for `save <name>` (validates name)
save q<id>=<name>                          -> save programmer with explicit integer or decimal cue ID (unquoted, e.g. `save q10.5=Halfway`)
save g=<name>                              -> save active programmer fixtures/cells as a new group (auto-assigned next integer ID)
save g<id>=<name>                          -> save active programmer fixtures/cells with explicit integer group ID (unquoted; refuses overwrite)
```

- `save g` captures active fixtures/cells in Programmer only (**no** `last_target` fallback), following `add qN` included cues recursively (with a cycle guard), flattening groups/steps/exclusions into deduplicated concrete IDs, preserving matrix cell/cell-group tokens, ignoring raw DMX channels (warns if none remain), refusing overwrite of existing IDs, and persisting to `config/show/groups.json`. Web UI refresh is deferred for `save g`.

> Note: `clear live` leaves `pgm` output active; use `clear all` to empty Live completely (including Programmer output).

### Show & Store Reloading (`load`)

```text
load show                              -> reload all 11 stores from configured `config/show/*` paths
load show <path>                       -> reload show from directory, `.zip`, or `<path>.zip`
load <store>                           -> reload one store from its configured `config/show/*` path
load <store> <path>                    -> reload one store from exact file (`.json` or `.zip`), dir, `<path>.json`, or `<path>.zip`
```

- **Exact `<store>` names (case-insensitive):** `patch`, `effects`, `cues`, `cuelists`, `presets`, `groups`, `layouts`, `playbacks`, `executors`, `bindings`, `globals` (alias `global`; optional `config/show/globals.json`). (`layouts` is directory-backed: `config/show/layouts/*.json` on disk and `layouts/*.json` entries inside `.zip` archives.)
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

### Output Rig (`output`)

```text
output status                          -> list configured outputs, routes, active state, and any bind/send error
output reload                          -> reload `config/outputs.json` and restart enabled outputs (warns if `universe_count` changed; daemon restart required to resize universes)
output enable <id>                     -> enable and start an output device
output disable <id>                    -> stop and disable an output device
output restart <id>                    -> stop and restart an enabled output device (e.g. after plugging in an Art-Net NIC)
```

### OSC Input (`osc`)

```text
osc status                             -> show OSC listener state, bound address, mappings/rule counts, and any bind error
osc reload                             -> reload `config/osc.json` and restart the UDP listener cleanly (keeps active listener if config is invalid)
```

### Daemon Lifecycle (CLI only)

```text
quit | exit                            -> trigger graceful shutdown (interactive CLI only; rejected in stored cues and web `/console`)
```

---

## 6. Leading-Slash Path Commands (`//...` & `/...=value`, `path.rs`)

Lines starting with `/` split on the **first** `=`, so spaces, `/`, and `=` are allowed unquoted on the right-hand side (e.g. `/q/316/name=Intro / Verse`, `/x/1/on_cmd=go q1/2s`, `/q/1/commands/1=f1@fx(h=50%)`). An empty RHS clears `Option<T>` fields to `None` (or deletes a preset param, refusing to leave 0 params).

Leading-slash commands follow the **S2 split** — `//` (shorthand for `/live/`) is strictly **transient**, while single `/` is strictly **persisted** — and are rejected inside stored cue `commands` and executor `on_cmd`/`off_cmd`.

### Transient Paths (`//...` or `/live/...` — allowed anytime, never persisted)

Forwarded through the input bus with `InputTriggerSource::Cli`, emitting `SyncEvent` to keep web/OSC clients in sync (executors emit `/Exec/<id>` on `SyncTarget` while CLI accepts `//x/`, `//exec/`, and `//executors/`).

| Path (with aliases) | Value Format | Target |
|---|---|---|
| `//<name>=<val>[/<dur>]` (aliases `/live/<name>=...`, `//global/<name>=...`, `/live/global/<name>=...`) | Built-ins: `master` (`0.0..=1.0` or `0%..100%`, optional `/<dur>` ease), `tempo` (finite BPM clamped `20..=300`, no ease), `quantize` (`off`/`0`/`false`, `1:2b`, `1b`/`true`, `2b`, `4b`, etc., no ease). User globals (`config/show/globals.json`): finite `f32` (optional `%` stripped), clamped to `min`/`max`, optional `/<dur>` ease (e.g. `//fx_size=100/2s`). Unknown names are rejected. | `SyncTarget` `/Global/<name>` |
| `//pb/<id>/level=<val>` (aliases `/live/pb/...`, `//playbacks/...`) | `0.0..=1.0` or `0%..100%` (e.g. `50%` → `0.5`; scales internal `pb.<id>` to `0..100`% and `pb.<id>.value` to `min..max`) | `SyncTarget` `/PB/<id>/Level` |
| `//pb/<id>/{flash\|go\|stop\|pause\|next\|prev}=<val>` | `0` / `1` / `true` / `false` / `on` / `off` | `SyncTarget` `/PB/<id>/<Action>` |
| `//x/<id>=<val>` (aliases `//exec/`, `//executors/`, `/live/x/...`; includes `//x/dbo=1`) | `0` / `1` / `true` / `false` / `on` / `off` | `SyncTarget` `/Exec/<id>` |

### Persisted Store Paths (`/...=value` — requires empty output via `clear all`)

Strictly validated by a typed router (`src/engine/store_mut.rs`), persisted to `config/show/<store>.json`, re-hydrated into runtime state, and broadcast as a fresh `"init"` payload via `EngineEvent::ShowReloaded`. Array indices are **1-based**.

| Store (sigil / full aliases) | ID Key | Supported Fields | Notes |
|---|---|---|---|
| `/q` \| `/cues` | `<id>` (incl. decimal `10.5`) | `name`, `priority`, `in`\|`ease_in`, `hold`, `out`\|`ease_out`, `override_times`, `quantize`, `commands/<1-based-idx>` | `commands/<idx>` validated leniently (rejects `/...` commands) |
| `/s` \| `/cuelists` | `<id>` (int) | `name`, `priority`, `release_on_advance`, `loop`, `in`\|`ease_in`, `out`\|`ease_out`, `override_times`, `quantize`, `cues`\|`steps/<1-based-idx>/<cue\|in\|ease_in\|length\|hold\|out\|ease_out\|override_times>` | 1-based step index; editing timing fields auto-promotes `Simple` → `Detailed` |
| `/g` \| `/groups` | `<id>` (int) | `name`, `fixtures` | `fixtures` parsed as target expression & flattened to concrete fixture/cell IDs |
| `/pb` \| `/playbacks` | `<id>` (int) | `name`, `cue_list`\|`cuelist`, `priority`, `min`, `max`, `at_min`, `above_min`, `at_max`, `below_max` | Re-hydrates runtime `Playback` config |
| `/x` \| `/exec` \| `/executors` | `<id>` (int, or `dbo`) | `name`, `type`\|`exec_type`, `on_cmd`, `off_cmd`, `in`\|`ease_in`, `out`\|`ease_out`, `priority`, `quantize` | `on_cmd`/`off_cmd` validated (rejects `/...` commands); `/x/dbo/<field>=<val>` edits the non-deletable system `"dbo"` executor |
| `/fx` \| `/effects` | `<id>` (int) | `name`, `raw` | `raw` validated as `EffectSpec`; updates `spec` & `saved_effects` |
| `/p` \| `/presets` | `<name>` | `kind`, `params/<param>` | Case-insensitive lookup; empty RHS removes param (refuses removing last param) |
| `/globals` | `<name>` | `default` (bare `/globals/<name>=<val>` creates/updates `default`), `min`, `max` | ASCII letter start, `[A-Za-z0-9_]`; reserved names rejected (`tempo`, `master`, `tap`, `quantize`, `pb`, `playbacks`, `x`, `exec`, `executors`, `live`, `global`, `globals`). Empty RHS clears `min`/`max`; validates `min <= default <= max` and clamps `default` when tightening bounds |
| `/f` \| `/patch`, `/layouts`, `/bindings` | — | *(read-only in v1)* | Rejected with a clear error message |

---

## 7. Live Show Controls: Grand Master, DBO, Tap Tempo & Quantization

### Global Parameters (`config/show/globals.json`)

Optional show file defining user global parameters registered in `ParamRegistry` alongside built-ins `global.tempo` and `global.master` (and exposed in `init.setup.globals`):

```json
{
  "globals": {
    "fx_size": { "default": 100.0, "min": 0.0, "max": 200.0 }
  }
}
```

- Missing `globals.json` defaults to an empty map with no error.
- Modulate live with `//fx_size=80` or ease smoothly with `//fx_size=100/2s`; unknown names are rejected instead of auto-created.
- Reference globals inside `@fx(...)` via `$name` or `global.<name>` (and playbacks via normalized `0..100`% `pb.<id>` / mapped `pb.<id>.value`). See [effects.md](effects.md).

### Grand Master (`global.master`)

Render-time intensity scaler (`0.0..=1.0`, default `1.0`), controllable via CLI (`//master=50%/2s`), Web/OSC (`/Global/master`), and LightShark OSC (`/LS/Level/GrandMaster` → `/Global/master`).

- Scales **physical 8/16-bit dimmers** and **virtual/cell dimmers** only. Pan, Tilt, Color, Gobo, Shutter, and raw DMX channels are immune.
- **`settings.default.gm_priority`** (default `200`): dimmer writes with priority `<= gm_priority` scale with Grand Master. Higher-priority override cues (`201..=254`) and Programmer (`255`) punch straight through a dimmed Grand Master. Set `gm_priority = 255` for strict safety scaling (including Programmer).
- **Per-fixture bypass:** Set `"ignore_grand_master": true` on a `PatchEntry` (exposed as `FixtureView.ignore_grand_master`) to exempt safety/house fixtures permanently.

### DBO System Executor (`"dbo"`) & Unified Executor Easing

`ExecutorStore` always auto-seeds a non-deletable system executor with reserved ID `"dbo"` (`system: true` in `init.setup.executors`), mapped from `/Exec/dbo` and LightShark OSC `/LS/DBO`:

```json
{
  "name": "DBO",
  "exec_type": "Toggle",
  "on_cmd": "gAll@0",
  "off_cmd": null,
  "ease_in": null,
  "ease_out": null,
  "priority": 255
}
```

- **Editable except ID:** Edit via JSON or `/x/dbo/<field>=<val>` (e.g. `/x/dbo/on_cmd=gAll-gHouse@0` to keep house lights on during blackout, or set `ease_in`/`ease_out` for soft blackouts).
- **LTP punch-through:** At `priority: 255` (same as Programmer), pressing DBO (seq `N`) blacks out running cues, effects (resuming in phase when released), and earlier Programmer values. Issuing a new Programmer command after DBO (e.g. `f1@full`, seq `N+1`) punches straight through the blackout.
- **Unified executor easing:** `exec.ease_in` applies directly as an activation easing override on `on_cmd`. When `off_cmd` is `None`, `exec.ease_out` is the release `ease_out` override for `on_cmd`; when `off_cmd` is `Some`, `exec.ease_out` is the activation `ease_in` override for `off_cmd`. There is no `0..1` `exec.<id>.master` multiply, so dim-downs (e.g. `200 -> 100`) and soft blackouts (`200 -> 0 -> 200`) crossfade smoothly without dipping to zero.

### Bidirectional Tempo & Beat-Aligned Tap Tempo

- **`global.tempo` ↔ Ableton Link:** Syncs bidirectionally (`20..=300` BPM). External Link tempo changes `> 0.05` BPM sync back to `global.tempo` and `/Global/tempo` after a `50 ms` debounce with zero echo loop.
- **Beat-aligned Tap Tempo:** Trigger via Web/OSC `/Global/tap` (`value >= 0.5`) or MIDI `bindings.json` `{ "kind": "global_tap" }`. Captures `link.clock_micros()` immediately on arrival, requires **≥ 4 taps** (rolling window `4..=8`, resets after a `2.5 s` gap), and snaps forward monotonically (`ceil()` at `quantum = 1.0`) using polite `request_beat_at_time` so solo beat start lands cleanly on the last tap without yanking connected Link peers mid-bar. (Interactive CLI `tap` mode is deferred to `G63`.)

### Quantized Triggering (`default.quantize` / `//quantize`)

- **Grids:** `off` (`0`/`false`), `1:2b`, `1b` (`true`), `2b`, `4b`, or any positive beat duration.
- **Config & live override:** Global default in `settings.default.quantize`; runtime override via `//quantize=<grid>` or `/Global/quantize` (exposed in `init.state.quantize`); optional per-entity `quantize` field on `Cue`, `CueList`, and `Executor` (editable via `/q`, `/s`, `/x`).
- **Timing & dedup:** `0.04`-beat late-tap grace window fires immediately just after a beat; rapid double-taps deduplicate per entity ID; render wake tightens to `5 ms` within `25 ms` of a beat deadline.
- **Scope:** Quantizes live `go`/`stop` cues, cue list triggers (`go`/`next`/`prev`/`stop`), and non-`"dbo"` executors. **Never** quantizes `"dbo"`, Grand Master, `PB Flash`, `tap`, Programmer edits (`@`, `add`, `sub`), or `clear`/`clear all`.

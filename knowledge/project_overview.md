# svetd + svet-i — Project Overview & Development Plan

> **Goal**: Headless, standards-based DMX lighting control engine for small-scale rigs (up to 4 Art-Net universes). Scriptable, OSC/MIDI/WebSocket controllable, with a companion web UI.

---

## Table of Contents

1. [System Architecture](#1-system-architecture)
2. [Module Reference](#2-module-reference)
3. [Implementation Status](#3-implementation-status)
4. [Comparison with Professional Consoles](#4-comparison-with-professional-consoles)
5. [Named Parameter System — Current State](#5-named-parameter-system--current-state)
6. [Forward Plan: Where to Go Next](#6-forward-plan-where-to-go-next)
7. [Proposed Feature: Named Global Parameters & Palettes](#7-proposed-feature-named-global-parameters--palettes)

---

## 1. System Architecture

```mermaid
graph TD
    subgraph Input
        CLI[CLI / stdin<br/>cli.rs]
        Web[Web Server<br/>web.rs · axum + socket.io]
        OSC[OSC Listener<br/>osc.rs · UDP]
        MIDI[MIDI Listener<br/>midi.rs · midir]
    end

    subgraph "Command Bus"
        SysTx[SystemCommand channel]
        InputTx[InputCommand channel<br/>SetLevel / SetButton]
    end

    subgraph "Engine Thread (mod.rs)"
        Exec[Command Executor<br/>cue / workspace logic]
        LW[LiveWorkspace<br/>priority + LTP merge]
        PGM[Programmer Workspace]
        BLIND[Blind Workspace]
    end

    subgraph Stores
        CueStore[CueStore · cues.json]
        CueListStore[CueListStore · cue_lists.json]
        PresetStore[PresetStore · presets.json]
        GroupStore[GroupStore · groups.json]
        LayoutStore[LayoutStore · layout.json]
        PlaybackStore[PlaybackStore · playbacks.json]
        ExecutorStore[ExecutorStore · executors.json]
    end

    subgraph "Effects Engine (fx/)"
        EE[EffectEngine<br/>slot-major evaluation]
        PR[ParamRegistry<br/>flat O(1) lookup]
        FxTypes["EffectFn: Static, Fade,<br/>Cycle, Random, Follow"]
    end

    subgraph "Parameter Layer (param/)"
        FP[FloatParam<br/>atomic f32 base + fx]
        PB[Playback Params<br/>PB1..30 faders]
    end

    subgraph "Output (output/)"
        ArtNet[Art-Net Sender<br/>artnet.rs · ~40Hz UDP]
    end

    subgraph "Timing (timing.rs)"
        Timer[Timer · Ableton Link<br/>tap tempo · BPM]
    end

    CLI --> SysTx
    Web --> SysTx
    Web --> InputTx
    OSC --> InputTx
    MIDI --> InputTx

    InputTx -->|SetLevel/SetButton| Exec
    SysTx --> Exec

    Exec --> LW
    Exec --> PGM
    Exec --> BLIND
    LW --> FP

    Exec --> EE
    EE --> PR
    PR --> FP
    FP --> ArtNet

    Timer --> EE
    Stores --> Exec

    subgraph "Frontend (svet-i/)"
        UI[Inferno.js SPA<br/>socket.io client]
    end
    UI <-->|WebSocket + POST /console| Web
```

### Threading Model

| Thread | Responsibility | Tick Rate |
|---|---|---|
| Main | Init, load config, start all threads | once |
| Render | `effect_engine.tick()` → fixture `render()` → DMX buffer | ~50 Hz |
| Art-Net Output | Read DMX buffer → UDP Art-Net packet | ~40 Hz |
| Engine/Command | Process `SystemCommand` queue — workspace, cue, LTP logic | event-driven |
| Input Dispatch | Route `InputCommand` (SetLevel/SetButton) to playbacks/sync | event-driven |
| CLI | Read stdin → parse → `SystemCommand` | blocking read |
| Web (Tokio) | axum HTTP + socket.io WebSocket | async |
| OSC | UDP receive → `InputCommand` | blocking recv |
| MIDI | midir callback → `InputCommand` | callback |
| Timing | Ableton Link sync → BPM/beat | ~60 Hz |

---

## 2. Module Reference

### `src/` — Root

| File | Role | Status |
|---|---|---|
| [`main.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/main.rs) | Entry point, settings load, engine init + start | ✅ Complete |
| [`settings.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/settings.rs) | Config via files + env vars (`SVETD__` prefix) | ✅ Complete |
| [`timing.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/timing.rs) | `Timer` with Ableton Link integration, tap tempo, fade modes | ✅ Functional — tap/BPM change exposed internally only |
| [`cpu_meter.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/cpu_meter.rs) | CPU usage utility | ⚠️ Utility, unused |

---

### `src/param/` — Parameter Layer

The atomic building block. Every controllable value in the system is a `FloatParam`.

| File | Role | Status |
|---|---|---|
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/mod.rs) | `FloatParam` (atomic `f32` base+fx), `Params` map, `PARAM_MAP` global | ✅ Complete |
| [`playback.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/playback.rs) | `Playback` struct: fader + value params, boundary events (Go/Stop on level cross), flash | ✅ Complete |
| [`executor.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/executor.rs) | `Executor` and `ExecutorPage` types for grid-based button executors | ✅ Structural |

**Key design**: `FloatParam` stores a `base_val` (set by engine/LTP logic) and an `fx_val` + `fx_method` (set by EffectEngine at 50Hz). The render thread reads `load()` which combines them. The `last_updated` timestamp is used for LTP conflict resolution between raw channels and fixture params — **not** for effect precedence.

---

### `src/engine/` — Core Engine

| File | Role | Status |
|---|---|---|
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs) | Main coordination: workspace management, command dispatch, LTP merge, target resolution | ✅ Complete |
| [`command.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/command.rs) | `Command` enum (SetLevel, SetColor, SetPosition, SetStrobe, StartEffect, StopEffect, IncludeCue, ExcludeCue), `SystemCommand` enum | ✅ Complete |
| [`fixture.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fixture.rs) | `Fixture`: OFL profile loading, parameter map, `handle_command()`, `render()` to DMX buffer | ✅ Complete |
| [`profile.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/profile.rs) | OFL-format JSON profile loader | ✅ Complete |
| [`patch.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/patch.rs) | Loads `patch.json` → fixture address + profile mappings | ✅ Complete |
| [`target.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/target.rs) | `Target` enum: Channels, Fixtures, Groups, Mixed, WithParameters | ✅ Complete |
| [`workspace.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/workspace.rs) | `LiveWorkspace` (priority+LTP merge), `ProgrammerWorkspace`, `Origin` enum | ✅ Complete |
| [`playback.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/playback.rs) | `PlaybackManager`: advances cue lists on beat ticks, holds, step sequencing | ✅ Functional |

#### `src/engine/fx/` — Effects Engine

The unified effects engine, designed per `effects_engine_design_final.md`. **All phases implemented.**

| File | Role | Status |
|---|---|---|
| [`types.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/types.rs) | `MathOp`, `Easing`, `RandomState`, `ParamRef`, `EffectDuration`, `ParamId`, `EffectId`, `EffectSpec`, `SubEffectSpec` | ✅ Complete |
| [`registry.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/registry.rs) | `ParamRegistry`: flat Vec of `ParamEntry`, O(1) by `ParamId`, string lookup for CLI | ✅ Complete |
| [`instance.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/instance.rs) | `EffectFn` (Static/Fade/Cycle/Random/Follow), `EffectInstance`, `EffectState`, `TickContext` | ✅ Complete |
| [`engine.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/engine.rs) | `EffectEngine`: slot-major evaluation, `add_effect()`, `clear_effects_for()`, `remove_origin()`, cycle detection, Fade retirement, Follow history ring | ✅ Complete |
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/mod.rs) | Re-exports | ✅ |

---

### `src/input/` — Input Layer

| File | Role | Status |
|---|---|---|
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/mod.rs) | `InputCommand` (SetLevel/SetButton), `SyncEvent`, `InputTriggerSource` | ✅ Complete |
| [`parser.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/parser.rs) | Text command parser — target syntax, `fx()` spec, fades, groups, cues | ✅ Substantial — see Parser Syntax section |
| [`cli.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/cli.rs) | Reads stdin → `parse_command_line()` → `SystemCommand` | ✅ Complete |
| [`web.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/web.rs) | axum server + socket.io: init payload (heads/groups/cues/executors/DMX), `input` events, `/console` POST, sync broadcast | ✅ Functional |
| [`osc.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/osc.rs) | OSC UDP receiver — `/LS/Level/PBN`, `/LS/PB/N/Flash`, `/LS/Exec/...` | ✅ Functional — **input only**, no OSC output |
| [`midi.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/midi.rs) | MIDI listener — hardcoded: CC 1–30 → PB1–30 levels, Note 60–89 → PB flash | ✅ Functional — **no configurable mapping** |
| [`socketio.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/socketio.rs) | (stub) | ❌ Empty |

#### Parser Syntax (current capabilities)

```
f1..10@full              # fixtures by range → dimmer 100%
g1@75%                   # group → dimmer 75%
1..48@0                  # raw DMX channels → 0
f1.Red@255               # specific parameter
f1,f3,f5@red             # comma-separated selection
@full                    # repeat last target
f1..10@fx(cycle, 0, 100%, 1b, sine)    # effect
f1..10@fx(rnd, 0, 100%, 2b)            # random effect
f1..10@100%/2b           # fade to 100% in 2 beats
fx(cycle, fx(rnd,...), ...) # nested (modulated) effects
go q3                    # fire cue by id
add q5                   # add cue to programmer
save q3=My Cue           # save programmer as cue
clear / clear live / clear all
swap                     # swap programmer ↔ blind
```

---

### `src/output/` — Output Layer

| File | Role | Status |
|---|---|---|
| [`artnet.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/output/artnet.rs) | Art-Net UDP output, single universe, ~40Hz. Hardcoded bind IP. | ✅ Functional — **single universe only**, hardcoded source IP |
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/output/mod.rs) | (stub) | ⚠️ Near-empty |

**Missing**: OSC output, multi-universe Art-Net, sACN/E1.31.

---

### `src/rosc/` — OSC Transport Utilities

| File | Role | Status |
|---|---|---|
| [`receiver.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/rosc/receiver.rs) | UDP OSC packet receiver | ✅ |
| [`receiver_tcp.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/rosc/receiver_tcp.rs) | TCP OSC receiver | ✅ |
| [`sender.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/rosc/sender.rs) | UDP OSC sender | ✅ (available but unused) |
| [`sender_tcp.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/rosc/sender_tcp.rs) | TCP OSC sender | ✅ (available but unused) |

---

### `src/store/` — Persistent Data Stores

All stores load from `config/*.json` on startup and save back on mutation.

| File | Config File | Status |
|---|---|---|
| [`cue_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/cue_store.rs) | `cues.json` | ✅ |
| [`cue_list_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/cue_list_store.rs) | `cue_lists.json` | ✅ |
| [`preset_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/preset_store.rs) | `presets.json` | ✅ |
| [`group_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/group_store.rs) | `groups.json` | ✅ |
| [`layout_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/layout_store.rs) | `layout.json` | ✅ |
| [`playback_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/playback_store.rs) | `playbacks.json` | ✅ |
| [`executor_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/executor_store.rs) | `executors.json` | ✅ |

---

### `svet-i/` — Frontend Web UI

> Located at `c:\Stuff\Apps\_work\2026\rust\svet-i\` (separate repo/workspace)

Built with **Inferno.js** (React-compatible VDOM library, ~4KB).

**What it does:**
- Connects via **socket.io** to `svetd`'s web server on port 8080
- On connect: receives `init` event with heads (fixtures), groups, cues, executors, DMX state
- Periodically receives `update` event with the full 512-channel DMX buffer (10Hz)
- Receives `sync` events when playback levels change (for fader feedback)
- Sends `input` events: `{ path, value }` for fader/button control
- Sends `/console` POST for text commands

**What it shows:**
- Fixture heads grid with current DMX values
- Group and cue list views
- Playback faders (PB1–30) with level feedback
- Executor button grid (multi-page)

**What's missing in svet-i:**
- Cue timeline / sequence view
- Named parameter display / palette browser
- Tempo/BPM display
- Effect preview / visualizer
- "Blind" workspace preview

---

## 3. Implementation Status

### By Module

| Module | Feature | Status |
|---|---|---|
| **Input / CLI** | Text command parsing | ✅ Robust |
| **Input / CLI** | Tap tempo via CLI | ❌ Not wired to parser |
| **Input / OSC** | Receive playback fader levels | ✅ |
| **Input / OSC** | Receive executor buttons | ✅ |
| **Input / OSC** | Receive arbitrary named param | ❌ Not implemented |
| **Input / OSC** | OSC output (feedback to controller) | ❌ Not started |
| **Input / MIDI** | Receive CC → PB faders | ✅ Hardcoded |
| **Input / MIDI** | Receive Note → PB flash | ✅ Hardcoded |
| **Input / MIDI** | Configurable MIDI mapping | ❌ Not implemented |
| **Input / MIDI** | MIDI output (feedback LEDs) | ❌ Not implemented |
| **Input / Web** | socket.io init/update/sync | ✅ |
| **Input / Web** | `/console` POST (text command) | ✅ |
| **Input / Web** | REST API for fixture/cue management | ❌ Not implemented |
| **Engine / Fixtures** | OFL profile loading | ✅ |
| **Engine / Fixtures** | Dimmer, RGB, moving head types | ✅ |
| **Engine / Fixtures** | Multi-universe patching | ❌ Single universe only |
| **Engine / Workspace** | Programmer / Blind / Live workspaces | ✅ |
| **Engine / Workspace** | Priority + LTP merge | ✅ |
| **Engine / Cues** | Cue save/load/fire | ✅ |
| **Engine / Cues** | Cue lists with step sequencing | ✅ |
| **Engine / Cues** | Cue-to-cue crossfade | ❌ No crossfade between cue steps |
| **Engine / Cues** | Include / Exclude cue composition | ✅ |
| **Engine / Playbacks** | PB1–30 faders with boundary events | ✅ |
| **Engine / Playbacks** | Executor grid with on/off commands | ✅ |
| **Engine / Groups** | Group selection in targets | ✅ |
| **Engine / Presets** | Named presets for color/intensity/position | ✅ |
| **Engine / Presets** | Preset look-up in `handle_command()` | ✅ |
| **Effects / Cycle** | Sine/Linear/Step oscillation | ✅ |
| **Effects / Random** | Interpolated random with zero-return | ✅ |
| **Effects / Fade** | Timed fade to value (beats or seconds) | ✅ |
| **Effects / Follow** | Parameter-follows-parameter with delay | ✅ |
| **Effects / Spread** | Phase offset across fixture group (width) | ✅ |
| **Effects / Nested** | Sub-effects modulating effect params | ✅ |
| **Effects / Global** | `global.tempo` as unified BPM source | ✅ (implicit via `timing`) |
| **Effects / Global** | Named global params (`global.fx_size`, etc.) | ❌ Registry exists, wiring incomplete |
| **Output / Art-Net** | Single universe DMX output | ✅ |
| **Output / Art-Net** | Multiple universes | ❌ |
| **Output / OSC** | OSC send (feedback, state push) | ❌ |
| **Output / sACN** | E1.31 streaming ACN | ❌ |
| **Timing** | Ableton Link BPM sync | ✅ |
| **Timing** | Tap tempo (internal) | ✅ |
| **Timing** | Tap tempo via CLI/OSC | ❌ Not wired |
| **Config** | File-based config with env overrides | ✅ |

---

## 4. Comparison with Professional Consoles

Target: **MA2/MA3 and ChamSys MagicQ** — the industry reference for small-to-mid scale rigs.

### Core Topology Comparison

| Capability | MA2/MA3 | ChamSys MagicQ | svetd (current) | Gap |
|---|---|---|---|---|
| DMX universes | 256+ (MA3) | 64+ | 1 | Large — but 4 is the stated goal |
| Fixture profiles | Own format + OFL | Own format | OFL (open-fixture-library) | ✅ Good choice |
| Programmer / Live merge | ✅ HTP/LTP | ✅ HTP/LTP | ✅ Priority+LTP | ✅ Solid |
| Blind workspace | ✅ | ✅ | ✅ | ✅ |
| Cue lists / sequences | ✅ | ✅ | ✅ | ✅ basic |
| Cue crossfade times | ✅ (in/out/path per attribute) | ✅ | ❌ (hard cut only) | Gap |
| Fader as master | ✅ | ✅ | ✅ (PB faders) | ✅ |
| Executor buttons | ✅ | ✅ | ✅ (grid) | ✅ |
| Groups | ✅ | ✅ | ✅ | ✅ |
| Presets / palettes | ✅ Named per type | ✅ | ✅ Named per type | Close — see §7 |
| Effects engine | ✅ Waveforms, fans, chases | ✅ | ✅ Waveforms + fan | Very close |
| Effects on effects | ✅ (MA3) | Limited | ✅ (sub-effects) | Good |
| Global speed master | ✅ | ✅ | Partial (BPM drives beats) | Needs named param |
| MIDI in | ✅ | ✅ | ✅ (hardcoded) | Mapping needed |
| MIDI out (feedback) | ✅ | ✅ | ❌ | Gap |
| OSC in | ✅ (via plugin) | ✅ | ✅ | ✅ |
| OSC out (feedback) | ✅ | ✅ | ❌ | Gap |
| Ableton Link | MA3 only | ✅ | ✅ | ✅ |
| Web remote | ✅ (MA remote app) | ✅ (MagicHD) | ✅ svet-i | ✅ |
| Headless operation | ✅ (MA3 NPU) | ✅ | ✅ | ✅ Core goal |
| Fixture layout visualization | ✅ | ✅ | Partial (grid) | Gap |
| Named global parameters | ✅ (MA3: variables) | ✅ | ❌ → Planned | **Key gap** |
| Palette recall | ✅ | ✅ | Presets only | Gap — see §7 |

### What svetd Does Better

- **Open format profiles** (OFL) vs. proprietary formats
- **Text/script command interface** — repeatable, version-controllable show files
- **Open WebSocket protocol** — easy to build custom UIs
- **Ableton Link** is first-class, not an afterthought
- **Sub-effect modulation** is architecturally richer than MA2's effect engine

### Key Missing Features (for small rig parity)

1. **Cue crossfade times** — smooth fades between cue steps
2. **OSC output** — feedback to TouchOSC/Lemur panels
3. **MIDI mapping** — configurable CC/note → parameter
4. **Named global parameters** — `global.tempo`, `global.color.background`, etc.
5. **Multi-universe output** — 4× Art-Net universes for the stated goal
6. **CLI tap tempo** — wire `tap` command through parser

---

## 5. Named Parameter System — Current State

The `ParamRegistry` in [`engine/fx/registry.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/registry.rs) already provides a flat, O(1)-lookup store for all parameters. At startup, the following are registered:

- `F1.Dimmer`, `F1.Red`, etc. — fixture parameters (`ParamCategory::Fixture`)
- `ch.1` through `ch.512` — raw DMX channels (`ParamCategory::Channel`)
- `PB1`, `PB1.value` — playback fader and scaled value (`ParamCategory::Input`)
- `_fx_sub_N` — transient sub-effect parameters (`ParamCategory::Effect`)

**What is NOT registered (yet):**

- `global.tempo` — BPM is read from `Timer` directly, not via `ParamRegistry`
- `global.fx_size`, `global.color.*` — no global parameter namespace exists
- Named palettes that map to sets of channel values

The design from `effects_engine_design_final.md` explicitly planned for these under "Phase 5: Global & input params."

**How `global.tempo` would work today:** The `EffectDuration::Beats` path already converts beats→seconds using the current BPM from the render loop's `timing` — so effects are implicitly tempo-synced. There is no `global.tempo` `FloatParam` that other effects can read as a `ParamRef::Param(tempo_id)`. To make it explicit and controllable, a `FloatParam` for `global.tempo` would be registered and kept in sync with the Ableton Link BPM.

---

## 6. Forward Plan: Where to Go Next

### Priority Ranking (suggested)

```
Tier 1 — Correctness & Completeness (current architecture)
  A. OSC output (feedback to TouchOSC etc.)
  B. Named global parameters (global.tempo as FloatParam)
  C. MIDI mapping config (JSON-configurable CC→target)
  D. Tap tempo wired through parser / OSC

Tier 2 — Power features
  E. Named global parameters + palette expansion (§7)
  F. Cue crossfade times (fade-in/out per cue step)
  G. Multi-universe Art-Net (up to 4)

Tier 3 — Polish & UX
  H. svet-i: BPM / beat display
  I. svet-i: Named parameter browser
  J. svet-i: Palette recall buttons
  K. REST API for show management (save/load cue lists)
```

---

## 7. Proposed Feature: Named Global Parameters & Palettes

### 7a. Extended Named Parameters

**Vision**: Any parameter can be named and referenced by other parameters or commands. This generalizes the existing `PB1` playback fader model.

**Examples:**
```
global.tempo          # BPM — currently implicit, make it a registered FloatParam
global.fx_size        # effect amplitude master (0..255)
global.fx_speed       # effect rate multiplier (1.0 = BPM-locked, 0.5 = half speed)
global.master         # grand master dimmer
f1..10@fx(cycle, 0, global.fx_size, 1b)   # effect reads global.fx_size as ParamRef::Param
```

**Implementation approach:**
- Register `global.*` params in `ParamRegistry` at startup with `ParamCategory::Global`
- Add parser rule: when `@` value is a dotted name matching a known `ParamId`, emit `ParamRef::Param(id)` instead of `ParamRef::Literal`
- MIDI/OSC handlers can write directly to `global.*` FloatParams (already supported architecture)

**Status**: The `ParamRegistry` is ready. Parser and MIDI/OSC wiring needed.

---

### 7b. Nested Parameters & Palette Groups (new concept)

This is the main new idea for the next development phase.

**Concept**: A named parameter can hold a **set** of key→value pairs (a palette/group), and assigning it sets all sub-parameters atomically.

```
# Define a palette (stored in config/palettes.json or inline)
global.color.palette7 = { background: red, foreground: blue, accent: white }

# This effectively sets:
#   global.color.background = red
#   global.color.foreground = blue
#   global.color.accent = white

# A cue references the palette slot, not the color directly:
g1@global.color.background      # group1 color tracks global.color.background
g2@global.color.foreground

# Then a command like:
global.color@palette7            # switches the whole palette at once
# → all fixtures tracking global.color.background get "red"
# → all fixtures tracking global.color.foreground get "blue"
```

**Design decisions needed:**

1. **Storage**: Are palette definitions stored in `config/palettes.json` and loaded at startup, or are they dynamic (settable at runtime)?

2. **Value types**: What can a palette value be? 
   - A named color (`red`) → resolved through existing `PresetStore`?
   - A raw float / percent?
   - A reference to another named param?

3. **How does `g1@global.color.background` work?**
   - Option A: The engine registers `global.color.background` as a `FloatParam`, and `g1@global.color.background` creates a `Follow { source: background_id, delay: 0, op: Replace }` effect on all of group1's dimmer/color channels. This is the cleanest extension of the existing model.
   - Option B: It's a stored "indirection" — the cue's command is stored as `SetColor { target: g1, color: Value::Semantic("global.color.background") }` and resolved lazily at fire time.

4. **Command syntax**: `global.color@palette7` — this is a `SetLevel`-style command where the target is a namespace and the value is a palette name. Needs parser support.

5. **Palette switching semantics**: Should `global.color@palette7` be:
   - Immediate (atomic store to all sub-params)
   - Faded (using current `FadeMode`)
   - An effect: `global.color@fx(cycle, palette5, palette7, 4b)` — cycling between palettes?

> [!IMPORTANT]
> **Open Questions for Design Review**
> 1. Should palette values be `FloatParam`-backed (feeds into the existing `Follow` effect mechanism), or a separate `PaletteParam` type?
> 2. How many levels of nesting should be supported? (`global.color.palette.warm.background`?)
> 3. Should `global.color@palette7` work via the existing command parser, or need a new `SystemCommand::SetPalette` variant?
> 4. The existing `PresetStore` already does fixture-type-aware color mapping. How does `global.color.background` relate to that? Should `global.color.background = red` mean "look up `red` in the PresetStore and expand to fixture channel values"?

**Suggested minimal implementation path:**

```
Step 1: Register global.* FloatParams
  - Add GlobalParamStore (loaded from config/globals.json)
  - Register each at startup in ParamRegistry
  - Expose via parser: allow "global.name" as a value reference

Step 2: Parser support for global.param as target/value
  - `global.tempo@120` → sets global.tempo FloatParam to 120
  - `f1..10@fx(cycle, 0, global.fx_size, 1b)` → already partially works if
    ParamRef::Param(id) lookup is wired in parse_fx_spec()

Step 3: Palette groups
  - PaletteStore loaded from config/palettes.json
  - A palette is HashMap<String, f32 or ParamRef>
  - `global.color@palette7` dispatches SetPalette SystemCommand
  - SetPalette expands to multiple SetLevel/SetColor commands on global.* params
  - All cues that reference global.color.background get updated via Follow effects

Step 4: Cue/effect references to global params
  - `g1@global.color.background` registers a Follow effect on g1's color params
    that mirrors global.color.background
```

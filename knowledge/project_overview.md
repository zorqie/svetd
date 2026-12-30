# svetd + svet-i — Project Overview & Development Plan

> **Updated:** 2026-12-30  
> **Goal:** Headless, cross-platform (Windows / Linux / Raspberry Pi) standards-based DMX lighting control engine for small-scale rigs (4 universes default, up to 32). Scriptable and WebSocket/MIDI/OSC controllable, with a companion `svet-i` web UI.

---

## Table of Contents

1. [System Architecture](#1-system-architecture)
2. [Module Reference](#2-module-reference)
3. [Implementation Status](#3-implementation-status)
4. [Comparison with Professional Consoles](#4-comparison-with-professional-consoles)
5. [Named Parameter System — Current State](#5-named-parameter-system--current-state)
6. [Revised Forward Plan (Roadmap)](#6-revised-forward-plan-roadmap)
7. [Design Notes for Upcoming Sprint Topics](#7-design-notes-for-upcoming-sprint-topics)

---

## 1. System Architecture

```mermaid
graph TD
    subgraph Input
        CLI["CLI / stdin<br/>cli.rs"]
        Web["Web Server<br/>web.rs · axum + socket.io :7838"]
        OSC["OSC Listener<br/>osc/ · config/osc.json :8001"]
        MIDI["MIDI Listener<br/>midi/ · config/midi.json + surfaces/"]
    end

    subgraph "EngineBus (bus.rs)"
        CmdTx["commands channel<br/>Vec&lt;SystemCommand&gt;"]
        InputTx["inputs channel<br/>InputCommand"]
        EventsTx["events broadcast<br/>EngineEvent"]
        SyncTx["sync broadcast<br/>SyncEvent"]
        DmxBuf["dmx RwLock<br/>Vec&lt;[u8; 512]&gt; (4 universes)"]
        StateSnap["state RwLock<br/>LiveSnapshot"]
    end

    subgraph "Engine Core (engine/)"
        Router["Input Router (mod.rs)<br/>bindings + Direct + Grid"]
        Proc["CommandProcessor<br/>processor.rs"]
        StoreMut["Store Mutator<br/>store_mut.rs ( /...=... )"]
        LW["LiveWorkspace<br/>priority + LTP + seq"]
        PGM["Programmer / Blind<br/>Workspaces"]
    end

    subgraph "Show Stores (store/show.rs · .zip / dir reload)"
        ShowCfg["config/show/*<br/>patch · cues · cuelists · presets · groups<br/>effects · playbacks · executors · bindings<br/>layouts/*.json"]
    end

    subgraph "Effects Engine (engine/fx/)"
        EE["EffectEngine<br/>slot-major evaluation"]
        PR["ParamRegistry<br/>flat O(1) lookup"]
        FxTypes["EffectFn: Static · Ease · Wave<br/>Random/Rnd0 · PresetChase · Follow"]
    end

    subgraph "Parameter & Timing Layer"
        FP["FloatParam<br/>atomic f32 + (priority, seq) key"]
        PB["Playbacks (1..N)<br/>fader + boundary triggers"]
        Timer["Timer (timing.rs)<br/>Ableton Link (cross-platform)"]
    end

    subgraph "Output (output/)"
        OutMgr["OutputManager<br/>config/outputs.json"]
        ArtNet["Art-Net Drivers (~40 Hz UDP)<br/>sACN & Pi dmx_serial planned"]
    end

    CLI --> CmdTx
    Web --> CmdTx
    Web --> InputTx
    OSC --> InputTx
    MIDI --> InputTx

    InputTx --> Router
    Router --> CmdTx
    Router --> SyncTx
    Router --> FP
    Router --> Timer

    CmdTx --> Proc
    Proc --> StoreMut
    Proc --> LW
    Proc --> PGM
    Proc --> EventsTx
    Proc --> StateSnap
    LW --> FP
    Proc --> EE
    ShowCfg --> Proc
    ShowCfg --> Router

    Timer --> EE
    EE --> PR
    PR --> FP
    FP --> DmxBuf
    DmxBuf --> OutMgr
    OutMgr --> ArtNet

    EventsTx --> Web
    SyncTx --> Web
    DmxBuf --> Web
    StateSnap --> Web

    subgraph "Frontend (svet-i/)"
        UI["Inferno.js SPA<br/>socket.io client"]
    end
    UI <-->|"WebSocket + POST /console"| Web
```

### Threading & Lifecycle Model

| Thread | Responsibility | Rate / Mode |
|---|---|---|
| Main | Settings load, `Engine::start()`, Tokio signal handler (`Ctrl-C`, Unix `SIGTERM`, CLI `quit`), graceful join (2nd `Ctrl-C` forces exit) | Lifecycle |
| Render | Deadline-based `Timer::tick` → `EffectEngine::tick` → `render_frame` (all universes) → `SharedDmx` (no spin-sleep under lock) | 50 Hz (20 ms period) |
| Art-Net Output(s) | Per-output worker thread reading `[u8; 512]` snapshots from `SharedDmx` | Configurable (~40 Hz) |
| Command | `CommandProcessor::advance()` + `SystemCommand` queue + deadline scheduling | Event + deadline driven |
| Input Router | Routes `InputCommand` (`SetLevel`/`SetButton`/`Direct`/`Grid`) via `bindings.json` and `LayoutStore` | Event-driven |
| CLI | Reads stdin lines → `parse_command_line()` → `SystemCommand` (`quit`/`exit` triggers clean shutdown; EOF keeps headless daemon alive) | Blocking read |
| Web (Tokio) | `axum` HTTP (`POST /console`) + `socketioxide` (`init`, `live`, `pgm`, `sync`, room-gated `dmx:1..N`, `warn`, `info`) | Async |
| OSC (`OscManager`) | Single UDP listener with 200 ms read timeout + `config/osc.json` rule mapper | Blocking recv |
| MIDI (`MidiManager`) | `midir` callbacks per configured device + `config/surfaces/*.json` | Callback |

*Cross-platform note:* Shutdown coordinates via `tokio::sync::watch::channel<bool>`, explicitly disconnects MIDI ports, disables `AblLink`, stops `axum`/Socket.IO/OSC/Art-Net cleanly, and joins all worker threads. On Windows MSVC, [`.cargo/config.toml`](../.cargo/config.toml) sets `/EHsc` for `rusty_link` so C++ stack unwinding closes UDP sockets on failed interface retries (fixing a 43k-handle overnight leak).

---

## 2. Module Reference

### `src/` — Root & Binary

| File | Role | Status |
|---|---|---|
| [`src/main.rs`](../src/main.rs) | Entry point, settings load, engine startup, `Ctrl-C`/`SIGTERM`/CLI graceful shutdown | ✅ Complete |
| [`src/lib.rs`](../src/lib.rs) | Library crate entry | ✅ Complete |
| [`src/settings.rs`](../src/settings.rs) | Layered config (`config/default`, `config/local`, `SVETD__` env vars) | ✅ Complete |
| [`src/timing.rs`](../src/timing.rs) | `Timer` wrapping Ableton Link (`SessionState` reused on render thread; `limit_fps` removed) | ✅ Link sync works; Tap Tempo & `global.tempo` sync missing |
| [`src/bin/list_midi.rs`](../src/bin/list_midi.rs) | Utility binary to list attached MIDI ports | ✅ Complete |

*(Removed: `cpu_meter.rs` and `sysinfo` dependency — future lightweight metrics tracked as `G55`.)*

### `src/param/` — Parameter Layer

| File | Role | Status |
|---|---|---|
| [`src/param/mod.rs`](../src/param/mod.rs) | `FloatParam` (atomic `f32` base + fx + packed `(priority, seq)` merge key) | ✅ Complete |
| [`src/param/playback.rs`](../src/param/playback.rs) | Numeric `Playback` structs: fader + value params, `at_min`/`at_max`/`below_max`/`above_min`, flash | ✅ Complete |
| [`src/param/executor.rs`](../src/param/executor.rs) | `Executor` definitions (pages moved to `LayoutStore`) | ✅ Complete |

### `src/engine/` — Core Engine

| File | Role | Status |
|---|---|---|
| [`src/engine/mod.rs`](../src/engine/mod.rs) | `Engine`, `EngineHandle`, `render_frame` (multi-universe), input router (`apply_param`, `route_input_command`) | ✅ Complete |
| [`src/engine/bus.rs`](../src/engine/bus.rs) | `EngineBus` (`commands`, `inputs`, `events`, `sync`, multi-universe `SharedDmx`, `state`) | ✅ Complete |
| [`src/engine/command.rs`](../src/engine/command.rs) | `Command`, `SystemCommand` (playback, workspace, store, `midi`/`osc`/`output` commands) | ✅ Complete (split tracked as `G1`) |
| [`src/engine/events.rs`](../src/engine/events.rs) | `EngineEvent`, `LifecycleState`, `LiveSnapshot` | ✅ Complete |
| [`src/engine/fixture.rs`](../src/engine/fixture.rs) | `Fixture`: pre-compiled OFL profiles, 16-bit (`fineChannelAliases`), `null` slots, matrix `Cell`s, cached `has_physical_dimmer`, `universe` | ✅ OFL Phase 1 complete (Phase 2 in `G2`) |
| [`src/engine/profile.rs`](../src/engine/profile.rs) | Open Fixture Library JSON loader | ✅ Complete |
| [`src/engine/patch.rs`](../src/engine/patch.rs) | `PatchStore` (`patch.json`) with 1-based `universe` (default `1`) and boundary warnings | ✅ Complete |
| [`src/engine/target.rs`](../src/engine/target.rs) | `Target` (left-to-right ordered `Mixed`, `<u1>u<ch>`, cell/group selectors, `*N[+K]`, `-` exclusions) | ✅ Complete |
| [`src/engine/workspace.rs`](../src/engine/workspace.rs) | `LiveWorkspace` (priority + LTP + `Deadline::AtBeat`), `ProgrammerWorkspace` / `Blind`, effect-preserving dedup | ✅ Complete |
| [`src/engine/playback.rs`](../src/engine/playback.rs) | `PlaybackManager`: cue-list step sequencing, R2 timing layering, drift-free timers, tracking vs `release_on_advance` | ✅ Complete |
| [`src/engine/processor.rs`](../src/engine/processor.rs) | `CommandProcessor`: cue/effect scheduling (`TimedEffectEntry`), `FxControl` scoping, reload, store mutations (`processor_tests.rs` holds 77 unit tests) | ✅ Complete |
| [`src/engine/store_mut.rs`](../src/engine/store_mut.rs) | Typed 1-based `/store/id/field=value` mutations across the 7 hot-mutable stores (live-empty guard) | ✅ Complete |

#### `src/engine/fx/` — Effects Engine

| File | Role | Status |
|---|---|---|
| [`src/engine/fx/types.rs`](../src/engine/fx/types.rs) | `MathOp`, `Easing` (+ `apply_periodic`), `WaveShape`, `WaveDirection`, `PhaseSpread`, `PeriodicParams`, `EffectDuration`, `EffectSpec`, `hash_rand` | ✅ Complete |
| [`src/engine/fx/registry.rs`](../src/engine/fx/registry.rs) | `ParamRegistry`: flat `Vec<ParamEntry>`, O(1) by `ParamId`, string lookup | ✅ Complete |
| [`src/engine/fx/instance.rs`](../src/engine/fx/instance.rs) | `EffectFn` (`Static`, `Ease`, `Wave`, `Random`, `PresetChase`, `Follow`), `EffectInstance`, `EffectState`, overlapping `phase_offsets` | ✅ Complete |
| [`src/engine/fx/engine.rs`](../src/engine/fx/engine.rs) | `EffectEngine`: slot-major evaluation, suppression & in-phase resume, `EffectGroup` (`target_keys`), live `FxControl`, Link beat sync | ✅ Complete |

### `src/input/` — Input Layer

| Path | Role | Status |
|---|---|---|
| [`src/input/mod.rs`](../src/input/mod.rs) | `InputCommand` (`SetLevel`/`SetButton`/`Direct`/`Grid`), `SyncTarget` (`/PB/...`, `/Exec/...`, `/Global/...`), `SyncEvent` | ✅ Complete |
| [`src/input/parser/`](../src/input/parser/) | Modular parser: `mod.rs`, `target.rs`, `at.rs`, `fx.rs`, `timing.rs`, `commands.rs`, `path.rs`, `tests.rs` | ✅ Complete |
| [`src/input/cli.rs`](../src/input/cli.rs) | stdin loop → `parse_command_line()` → `SystemCommand`, CLI-only `quit`/`exit` | ✅ Complete |
| [`src/input/display.rs`](../src/input/display.rs) | Web payloads: `init` (`setup`, `layouts`, `state`, `profiles`, `midi`, `outputs`), flattened `phase`/`duration` strings, numeric ID sorting | ✅ Complete |
| [`src/input/web.rs`](../src/input/web.rs) | `axum` + `socketioxide` (`:7838`), `POST /console`, room-gated `"dmx:1..N"`, `"live"`, `"pgm"`, `"sync"`, `"input"` | ✅ Complete |
| [`src/input/midi/`](../src/input/midi/) | `MidiManager`, `config/midi.json`, `config/surfaces/*.json` (e.g. `mc707.json`), `midi status/reload/learn` | ✅ Input complete; MIDI Out feedback missing |
| [`src/input/osc/`](../src/input/osc/) | `OscManager`, `OscConfig` (`config/osc.json`), rule mapper (`/LS/...` + `/SV/...`, `direct`/`grid`/`level`/`button`), `osc status/reload` | ✅ Input complete (v1 frozen) |
| [`src/input/socketio.rs`](../src/input/socketio.rs) | Empty stub | ❌ Unused |

### `src/output/` — Output Layer

| File | Role | Status |
|---|---|---|
| [`src/output/config.rs`](../src/output/config.rs) | `OutputsConfig` (`config/outputs.json`), `universe_count`, per-output routes | ✅ Complete |
| [`src/output/manager.rs`](../src/output/manager.rs) | `OutputManager`: lifecycle, `output status`/`output reload`, clean zero-output start | ✅ Complete |
| [`src/output/artnet.rs`](../src/output/artnet.rs) | Multi-universe Art-Net UDP driver (~40 Hz, per-thread socket, graceful shutdown) | ✅ Complete |

*(Planned drivers: `sACN` E1.31 `G53`, Raspberry Pi `dmx_serial` `G54`.)*

### `src/store/` — Persistent Data Stores

All show stores live under `config/show/` and support `.zip` / directory archive reload (`load <store|show> [file]`). Numeric IDs use `cmp_numeric_id` sorting across all stores (decimal IDs on cues only; `presets` remain named).

| Store | Config Path | Status |
|---|---|---|
| [`src/store/show.rs`](../src/store/show.rs) | Show orchestrator + `.zip`/dir import | ✅ |
| [`src/store/id.rs`](../src/store/id.rs) | `cmp_numeric_id`, ID/name validation, sorted map serialization | ✅ |
| [`src/store/patch`](../src/engine/patch.rs) | `config/show/patch.json` | ✅ |
| [`src/store/cue_store.rs`](../src/store/cue_store.rs) | `config/show/cues.json` (reparsed on load) | ✅ |
| [`src/store/cue_list_store.rs`](../src/store/cue_list_store.rs) | `config/show/cuelists.json` (`length`, `override_times`) | ✅ |
| [`src/store/preset_store.rs`](../src/store/preset_store.rs) | `config/show/presets.json` | ✅ |
| [`src/store/group_store.rs`](../src/store/group_store.rs) | `config/show/groups.json` | ✅ |
| [`src/store/layout_store.rs`](../src/store/layout_store.rs) | `config/show/layouts/*.json` (8 categories, 1-based, mixed guard on `executors` only, `row_span`/`col_span`) | ✅ |
| [`src/store/effect_store.rs`](../src/store/effect_store.rs) | `config/show/effects.json` (reparsed on load) | ✅ |
| [`src/store/playback_store.rs`](../src/store/playback_store.rs) | `config/show/playbacks.json` (numeric IDs) | ✅ |
| [`src/store/executor_store.rs`](../src/store/executor_store.rs) | `config/show/executors.json` (pages moved to `layouts/executors.json`) | ✅ |
| [`src/store/binding_store.rs`](../src/store/binding_store.rs) | `config/show/bindings.json` (Tier 2 mappings) | ✅ |

### Config Tree (`config/`)

```text
config/
├── midi.json              # Host-local MIDI device bindings
├── osc.json               # Host-local OSC listener & /LS/ + /SV/ rules
├── outputs.json           # Host-local universe count & Art-Net routes
├── profiles/*.json        # OFL fixture profiles (8 bundled)
├── surfaces/*.json        # MIDI hardware surface maps (mc707.json)
└── show/
    ├── patch.json         # Fixture patch (1-based universe)
    ├── cues.json
    ├── cuelists.json
    ├── presets.json
    ├── groups.json
    ├── effects.json
    ├── playbacks.json
    ├── executors.json
    ├── bindings.json
    └── layouts/           # Multi-page 2D grids per category
        ├── executors.json
        └── fixtures.json
```

### Parser Syntax Highlights

```text
# Targets, numeric IDs, quoted names, universes, matrices, group algebra
f1..10@full                           # fixtures range (1-based numeric IDs)
f'Par 1'@red                          # quoted name lookup (space <-> _ unquoted)
f301.P1..16@blue                      # OFL matrix cells / cell groups
3u1..16@128                           # universe 3 channels 1..16 (1..512 = u1)
g1..4@full                            # group ranges (left-to-right order preserved)
g1*2+1-f3@red                         # step-before-exclude + group exceptions

# 4-slot timing (delay / in / hold / out) & beats
f1..4@100/1s/2s/4s/1s                 # beats: 4b, 1:2b; default unit from settings
go q319/0/1b/2b/1b                    # timed cue activation

# Effects (Wave, Random, Rnd0, PresetChase) & live FxControl
f1..16@fx(sine, 100%, 2b, ph=100%, by=2, mirror=true)
f1..16@fx(rnd, 100%, 1b, ease=sine, w=50%)
f1..16@fx(rnd0, 100%, 4b, ease=linear)
f1..16@fx(chase, Red, Green, Blue, 4b, ph=100%)
f1..16@fx(t=2x, h=50%, pause)         # live effect control

# Workspaces, store commands, runtime management
add q5 / sub f3 / swap / clear / clear blind / clear live / clear all
save q=My Cue / save g=Front Wash / save g10=Back Truss
/pb/1/priority=80                     # persisted store edit (requires Live empty)
/global/tempo=128                     # transient runtime command
load show myshow.zip / load layouts   # archive or single-store reload
midi status|reload / osc status|reload / output status|reload
quit | exit                           # clean CLI-only shutdown
```

### `svet-i/` — Companion Web UI

- Inferno.js SPA connecting to `svetd` on `:7838` (default).
- Receives `init` (`setup` maps for all 8 categories, hydrated 2D `layouts`, `state`, `profiles`, `midi`, `outputs`), `live`, `pgm`, `sync`, `warn`, `info`, and room-gated binary `dmx` (`dmx:1..N`).
- Sends `input` (`{ path, value }`) and `POST /console` commands.
- **Next UI priorities:** `G47` mixed playback+executor grids with spans, BPM/Tap/Grand Master/DBO bar, Theme switcher, 2D XY & color picker widgets over Socket.IO, Blind preview, remote rig settings (`G57`).

---

## 3. Implementation Status

| Module | Feature | Status |
|---|---|---|
| **Input / CLI** | Text parser, sigils, ranges, group algebra, store `/...=...`, `save g` | ✅ Robust |
| **Input / CLI** | `tap` tempo command | ❌ Missing (`G60`) |
| **Input / Web** | Socket.IO `init`/`live`/`pgm`/`sync`/`dmx:1..N`/`input` + `/console` | ✅ Complete |
| **Input / Web** | Remote rig config UI / API (`outputs`/`midi`/`osc`) | ❌ Backlog (`G57`) |
| **Input / MIDI** | Configurable `config/midi.json` + `surfaces/*.json` + `midi` CLI | ✅ Complete |
| **Input / MIDI** | Direct fixture/channel param bindings (`Origin::Input`) | ❌ High priority (`G46`) |
| **Input / MIDI** | MIDI Out feedback (LED pads / motorized faders) | ❌ Missing (planned) |
| **Input / OSC** | Configurable `config/osc.json` (`/LS/...` + `/SV/...`) + `osc` CLI | ✅ Complete (v1 frozen) |
| **Input / OSC** | Multi-port listeners | ❌ Low priority (`G59`) |
| **Input / OSC** | OSC Out feedback / TouchOSC XY | ⏸ Deferred (`G11`, `G56`) |
| **Engine / Fixtures** | OFL Phase 1: pre-compiled, 16-bit, `null`, matrices, `defaultValue`, `.round()` | ✅ Complete |
| **Engine / Fixtures** | OFL Phase 2: value units, multi-function capabilities, strobe | ❌ Backlog (`G2`) |
| **Engine / Fixtures** | Multi-universe patching (1-based, 4 default) | ✅ Complete |
| **Engine / Workspace** | Programmer / Blind / Live, priority + LTP, unified `(priority, seq)` merge | ✅ Complete |
| **Engine / Workspace** | HTP for intensity | ❌ Blocked (`G27`) |
| **Engine / Cues** | Cue save/load/fire, `.zip`/dir reload, reparsing on load | ✅ Complete |
| **Engine / Cues** | 4-slot cue/command/step easing, R2 layering, `Deadline::AtBeat` | ✅ Complete |
| **Engine / Cues** | Quantized triggering (`default.quantize`) | ❌ High priority (`G23`) |
| **Engine / Cues** | Global Master Dimmer & Blackout (DBO) | ❌ High priority (`G58`, `G45`) |
| **Engine / Groups** | Numeric IDs, group ranges, `*N[+K]`, `-` exclusions, `save g` | ✅ Complete |
| **Engine / Presets** | Named presets + static lookup | ✅ Complete |
| **Engine / Presets** | Global Themes / symbolic palette variables | ❌ Upcoming (`G61`) |
| **Engine / Presets** | Static Gradient Presets / open-ended spatial spread | ❌ Upcoming (`G62`) |
| **Effects** | `Wave`, `Random`/`Rnd0`, `PresetChase` (C2 ring), `Ease`, `Follow` | ✅ Complete |
| **Effects** | Element-level phase spread (`E1`), overlapping `phase_offsets`, `FxControl`, Link beat sync, sub-effects | ✅ Complete |
| **Effects** | 2-preset Wave-on-Background (C1) | ❌ Backlog (`G50`) |
| **Globals** | `global.tempo` transient write (`/global/tempo=128`) | ⚠️ Special-cased; not registered as `FloatParam` |
| **Globals** | Registered `global.*` `FloatParam`s + Link→`global.tempo` sync + Tap Tempo | ❌ Next sprint (`G7`, `G60`) |
| **Output** | Multi-universe Art-Net via `OutputManager` + `output` CLI | ✅ Complete |
| **Output** | sACN (E1.31) & Raspberry Pi direct DMX (`dmx_serial`) | ❌ Backlog (`G53`, `G54`) |
| **Stability** | Cross-platform graceful shutdown, deadline render loop, MSVC `/EHsc` fix | ✅ Complete |

---

## 4. Comparison with Professional Consoles

Target: **grandMA2/MA3 and ChamSys MagicQ** — industry benchmarks, scoped to small-to-mid scale rigs.

| Capability | MA2/MA3 | ChamSys MagicQ | svetd (2026-12-30) | Gap / Status |
|---|---|---|---|---|
| DMX universes | 256+ (MA3) | 64+ | 4 default (up to 32) | ✅ Meets rig goal |
| Fixture profiles | Own + OFL | Own format | OFL Phase 1 (16-bit, matrices, `null`) | ⚠️ Phase 2 units/capabilities (`G2`) |
| Programmer / Live merge | ✅ HTP/LTP | ✅ HTP/LTP | ✅ Priority + LTP (unified `(prio, seq)`) | ⚠️ HTP intensity (`G27`) |
| Blind workspace | ✅ | ✅ | ✅ | ✅ Parity |
| Cue lists / sequences | ✅ | ✅ | ✅ (drift-free, tracking / release) | ✅ Parity (basic) |
| Cue crossfade / 4-slot timing | ✅ | ✅ | ✅ (`delay`/`in`/`hold`/`out`, R2, beat deadlines) | ✅ Major gap closed |
| Fader as master | ✅ | ✅ | ✅ (numeric playbacks + `Follow`) | ✅ Parity |
| Executor buttons & layouts | ✅ | ✅ | ✅ (multi-page `layouts/*.json`, mixed guard) | ⚠️ UI spans (`G47`) |
| Grand Master / Blackout (DBO) | ✅ | ✅ | ❌ Ignored DBO target; no master | **High priority (`G58`, `G45`)** |
| Groups & selection algebra | ✅ | ✅ | ✅ (ranges, `*N[+K]`, `-` exclusions, `save g`) | ✅ Strong |
| Presets / palettes | ✅ Named per type | ✅ | ✅ Named presets | ⚠️ Themes (`G61`), gradients (`G62`) |
| Effects engine | ✅ Wave, fan, chase | ✅ | ✅ `Wave`, `Rnd`/`Rnd0`, `PresetChase`, element spread, live `FxControl` | ⚠️ 2-preset wave (`G50`) |
| Effects on effects | ✅ (MA3) | Limited | ✅ (sub-effects) | ✅ Strong |
| Static spatial gradients | ✅ (MAtricks/Align) | ✅ (fan) | ❌ | **Upcoming (`G62`)** |
| Global speed / Tap Tempo | ✅ | ✅ | ⚠️ Link BPM drives beats; `/global/tempo` write only | **Next sprint (`G60`)** |
| Quantized triggering | ✅ | ✅ | ❌ | **Next sprint (`G23`)** |
| Named global parameters / vars | ✅ (MA3 vars) | ✅ | ⚠️ `ParamCategory::Global` exists, unwired | **Next sprint (`G7`)** |
| Global themes / palette recall | ✅ (presets/macros) | ✅ | ❌ | **Upcoming (`G61`)** |
| MIDI in | ✅ | ✅ | ✅ Configurable (`midi.json` + `surfaces/`) | ⚠️ Fixture/ch bindings (`G46`) |
| MIDI out (feedback) | ✅ | ✅ | ❌ | Planned (higher ROI than OSC out) |
| OSC in | ✅ (plugin) | ✅ | ✅ Configurable (`osc.json`, `/LS/` + `/SV/`) | ✅ v1 done (multi-port `G59` low) |
| OSC out (feedback) | ✅ | ✅ | ❌ | ⏸ Deferred (`G11`) |
| Ableton Link | MA3 only | ✅ | ✅ First-class (+ Windows `/EHsc` fixed) | ✅ Parity |
| Web remote | ✅ | ✅ | ✅ `svet-i` (Inferno + Socket.IO) | ✅ Active focus |
| Headless / Pi operation | ✅ (MA3 NPU) | ✅ | ✅ Cross-platform daemon + clean shutdown | ⚠️ Pi `dmx_serial` (`G54`) |
| sACN (E1.31) | ✅ | ✅ | ❌ (Art-Net only) | Backlog (`G53`) |
| Show archive / hot reload | ✅ | ✅ | ✅ `.zip` / dir + single-store reload | ✅ Parity |
| Fixture layout visualization | ✅ | ✅ | ⚠️ Multi-page grid data; UI growing | Parallel `svet-i` track |

### What svetd Does Better

- **Open fixture profiles (OFL)** and **JSON/ZIP version-controllable shows** instead of opaque proprietary binaries.
- **Scriptable text CLI** with numeric IDs, quoted names, group algebra, and `/store/id/field=value` mutations.
- **Open Socket.IO protocol** powering `svet-i` with room-gated DMX streams and zero custom touch-app dependency.
- **First-class Ableton Link** and **sub-effect modulation**.
- **Clean multi-driver output & input separation** (ready for sACN and Raspberry Pi direct DMX with zero engine rework).

### Key Remaining Gaps (for live-ready small-rig parity)

1. **Grand Master (`G58`) & Blackout/DBO (`G45`)** — essential live safety/show controls.
2. **Global parameters (`G7`), Tap Tempo & bidirectional `global.tempo` sync (`G60`)** — unlocks live tempo control and `G23`.
3. **Quantized triggering (`G23`)** — tight beat-aligned cues/chases with Ableton Link / MC-707.
4. **Global Themes (`G61`) & Static Gradients (`G62`)** — fast live look/color switching and multi-stop spreads.
5. **Tier 2 fixture/channel bindings (`G46`)** — lets MIDI knobs, Web XY pads, and OSC faders drive Pan/Tilt/Color directly.
6. **MIDI Out feedback** — pad LEDs and motorized faders for tactile live operation.

---

## 5. Named Parameter System — Current State

`ParamRegistry` ([`src/engine/fx/registry.rs`](../src/engine/fx/registry.rs)) already provides flat O(1) lookup with categories `Fixture`, `Channel`, `Input`, `Global`, and `Effect`:

- **Registered today:**
  - `F1.Dimmer`, `F1.Red`, `F301.P1.Red`, … (`ParamCategory::Fixture`)
  - `ch.1`..`ch.2048` (`ParamCategory::Channel`, 4 universes × 512)
  - `1`, `1.value`, … (`ParamCategory::Input`, numeric playback IDs)
  - `_fx_sub_N` (`ParamCategory::Effect`, transient nested effect params)
- **Partially wired:**
  - `apply_param` in [`src/engine/mod.rs`](../src/engine/mod.rs) already recognizes `"global.<name>"`:
    - `global.tempo` is special-cased to write `timing.change_beats_per_minute` and emit `SyncTarget::GlobalParam { name: "tempo" }`.
    - Other `global.*` names route to `ParamCategory::Global` entries in `ParamRegistry` and emit `/Global/<name>` sync events.
- **Still missing:**
  - No `global.*` `FloatParam`s are registered at startup yet (`global.tempo`, `global.master`, `global.fx_size`, `global.fx_speed`, user globals).
  - External Ableton Link BPM changes are **not** pushed back to `global.tempo` or Web UI `"sync"`.
  - No `Timer::tap()` or CLI `tap` / `/Global/tap` trigger.
  - Parser does not yet accept `global.*` references as `@` values or inside `@fx(...)` specs.
  - Tier 1 logical controls from `bindings.json` are not yet registered as `ParamCategory::Input`.

---

## 6. Revised Forward Plan (Roadmap)

*Strategic shift (2026-12-30):* OSC v1 (`config/osc.json`, `/LS/` + `/SV/`) is frozen as complete for machine-to-machine show control. Focus moves to **core live-show features**, **`svet-i` (Web UI)** for touch surfaces (incl. XY/color/mixed layouts), and **MIDI** for tactile controllers.

### Sprint Next — Live Show Backbone (Globals, Tempo & Quantization)
1. **`G7` Global parameters foundation** — register `global.*` `FloatParam`s (`ParamCategory::Global`), config/persistence rules, parser lookup for `global.<name>`.
2. **`G58` Global Grand Master (`global.master`)** — render-time global dimmer scaler, Web/MIDI/OSC (`/LS/Level/GrandMaster`, `/SV/Global/master`).
3. **`G45` Blackout / DBO** — default non-deletable system executor firing a top-priority blackout cue over `gAll`.
4. **`G60` Tap Tempo & bidirectional `global.tempo` sync** — `Timer::tap()` averaging, CLI `tap` + `/Global/tap`, external Link BPM → `global.tempo` + `"sync"`.
5. **`G23` Quantized triggering (`default.quantize`)** — beat-aligned cue/cuelist/executor firing on top of Link/tap tempo.

### Sprint After — Themes, Static Gradients & Direct Hardware Control
1. **`G61` Global Themes & symbolic palette variables** — semantic theme slots (`background`, `foreground`, `accent` / `color1`, `color2`, …) referenced from `@` commands, live-switching active cues.
2. **`G62` Static Gradient Presets & spatial spread** — open-ended multi-stop spreads (`[Green, White, Red]`) with cue easing and theme-slot stops.
3. **`G46` Tier 2 fixture/channel bindings (`Origin::Input`)** — enables direct MIDI knobs/encoders, `svet-i` 2D XY pads, and existing OSC faders to drive fixture/channel params.

### Core Lighting Polish
- **`G2` OFL Phase 2** — value units, multi-function capabilities, strobe mapping, `"full"` preset.
- **`G27` HTP for intensity** — standard console dimmer merge alongside LTP.
- **`G50` 2-preset Wave / Pulse-on-Background (C1)** — complement C2 ring `PresetChase`.
- **`G1` Command taxonomy split** → unblocks **`G21` step hooks** (`on_start`/`on_end`).

### Hardware, Rig & UI Expansion
- **`G54` Raspberry Pi direct DMX (`dmx_serial`)** — ENTTEC Pro USB-DMX & UART/RS-485 HAT.
- **`G53` sACN (E1.31)** output driver.
- **MIDI Out feedback** — LED pad colors & motorized fader sync (higher ROI than OSC out).
- **`G57` Remote Web UI rig configuration** (`outputs.json`, `midi.json`, `osc.json`).
- **`G59` Multi-port OSC input** *(Low priority)* — e.g. Resolume on one port and LightShark on another so visiting operators keep their existing configs.
- **`svet-i` parallel track:** `G47` mixed playback+executor layouts with spans, BPM/Tap/Grand Master/DBO bar, Theme switcher, 2D XY/color widgets over Socket.IO, Blind preview.

### Deferred
- **`G11` OSC outbound lifecycle events** — deferred (`svet-i` + Socket.IO covers touch feedback; MIDI Out is higher ROI).
- **`G56` TouchOSC-specific OSC 2D XY** — deferred (build XY in `svet-i` over Socket.IO first on top of `G46`).

---

## 7. Design Notes for Upcoming Sprint Topics

### 7a. Numeric Global Parameters (`G7`, `G58`, `G60`)
- Scalar `FloatParam`s (`global.tempo`, `global.master`, `global.fx_size`, `global.fx_speed`, user globals) fit `ParamRegistry` directly and are writable via `/Global/<name>`, MIDI/OSC bindings, and `ParamRef::Param(id)` inside effects.
- `global.tempo` needs **bidirectional** sync: local writes (`/global/tempo=128`, tap tempo) push into `Timer`, while external Ableton Link tempo changes update `global.tempo` and emit throttled/on-change `SyncEvent`s to `svet-i`.
- `global.master` applies at DMX render time (`render_frame`) so it scales everything uniformly without rewriting cue/workspace state.

### 7b. Global Themes & Symbolic Palette Variables (`G61`)
- Unlike scalar `FloatParam`s, a color slot like `global.theme.color.background` is **fixture-type-aware** (RGB, RGBW, RGBWAUV, ColorWheel, etc.) and best represented as a **Preset reference**, not a single `f32`.
- Keep the two layers clean:
  - **Numeric globals (`FloatParam`):** `global.master`, `global.tempo`, `global.fx_size`, …
  - **Theme slots (symbolic Preset mapping):** e.g. theme `"Warm"` maps `{ background: "Amber", foreground: "Warm White", accent: "Red" }`. Commands like `f1@theme.bg` (or `f1@"global.theme.color.background"`) store the slot reference so switching the active theme re-resolves and optionally crossfades every active cue tracking that slot.
- *Exact syntax, storage file (`themes.json` vs section in `presets.json`), and easing behavior to be finalized in the `G61` design pass.*

### 7c. Static Gradient Presets (`G62`) — Why Not `@fx(chase, ..., t=0)`?
Using `PresetChase` at `t=0` looks tempting, but has three concrete mismatches:
1. **Closed ring vs. open gradient:** `PresetChase` divides `[0, 1)` into **`N` equal segments** and wraps the last stop back to the first (`Green → White → Red → Green`), so across a fixture row the rightmost fixture blends back toward `Green` instead of ending cleanly on `Red`. A static gradient uses **`N - 1` segments** across `[0.0 ..= 1.0]` so fixture 1 is pure `Green`, the middle is pure `White`, and the last fixture is pure `Red`.
2. **Phase sign at `t=0`:** In `select_active_element`, `u_k = (0.0 - phase_offset).rem_euclid(1.0)` steps *backward* through stops when frozen at `p_t = 0`.
3. **No cue easing & unnecessary 50 Hz overhead:** `PresetChase` bypasses `Ease` transitions (`B005`: `@fx` snaps on/off), whereas a static gradient should resolve into ordinary target parameter values per element at activation time — giving full 4-slot cue `in`/`hold`/`out` fades, zero ongoing `EffectEngine` tick cost, and natural reuse of `P16` left-to-right ordering, `E1` element grouping, and future `G61` theme-slot stops.

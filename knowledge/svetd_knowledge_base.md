# SvetD Knowledge Base

This document serves as the centralized knowledge base for the `svetd` lighting control backend and its relation to the `svet-i` frontend. It outlines system architecture, file-by-file responsibilities, the roadmap for migrating to the unified Effects Engine, and references verified bug fixes.

---

## 1. System Architecture Overview

`svetd` is a multi-threaded lighting control daemon written in Rust. It processes command strings from the CLI and Web interfaces, resolves them to changes in fixture parameter values, modulates those parameters over time using an effects engine, and outputs the resulting DMX values via Art-Net.

```mermaid
graph TD
    CLI[CLI Thread: cli.rs] -->|SystemCommand| Engine[Engine Thread: mod.rs]
    Web[Web Thread: web.rs] -->|SystemCommand| Engine
    Engine -->|Updates| ParamMap[Atomics: param/mod.rs]
    Engine -->|Ticks| FxEngine[EffectEngine: fx/engine.rs]
    FxEngine -->|Modulates| ParamMap
    Output[Art-Net Thread: artnet.rs] -->|Reads 50Hz| ParamMap
    Output -->|Sends DMX| Network[Art-Net Universe]
```

### Threading & Synchronization Model
- **Command Thread:** Reads stdin (`cli.rs`) or accepts TCP connections (`web.rs`), parses inputs into `SystemCommand`s, and queues/executes them.
- **Engine Thread:** Owns the primary execution loop, manages the active workspace parameters (`programmer`, `blind`, `live`), tick rates, and cues.
- **Render/Output Thread:** Runs at ~50Hz (`artnet.rs`), reading modulated values from the parameter map and packetizing them over Art-Net.
- **Locks:** Core state is stored in `Arc<RwLock<...>>` wrappers, ensuring thread-safe access to stores (cues, cue lists, groups, etc.) across input and execution loops.

---

## 2. File-by-File Codebase Map

### Core Daemon (`src/`)

| File | Purpose / Role |
| :--- | :--- |
| [`main.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/main.rs) | Entry point. Parses CLI arguments, loads configuration settings, initializes the global `PARAM_MAP`, spawns output, CLI, and web server threads. |
| [`settings.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/settings.rs) | Loads configuration options and file paths from JSON/command arguments. |

### Parameter Layer (`src/param/`)

| File | Purpose / Role |
| :--- | :--- |
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/mod.rs) | Declares the parameter abstraction. `FloatParam` holds base values and modulated FX values. Uses atomic storage (`AtomicU32` storing IEEE-754 bitwise `f32`) for lock-free parameter reads in the high-frequency output thread. Contains `PARAM_MAP` registry. |
| [`playback.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/playback.rs) | Represents physical or virtual playback faders (`PB1` to `PB30`) that store levels, track boundary transitions (at_min, above_min, at_max, below_max), and execute automated play commands. |

### Input & Parse Layer (`src/input/`)

| File | Purpose / Role |
| :--- | :--- |
| [`cli.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/cli.rs) | Spawns the command-line interface thread, reads from `stdin`, feeds text to the parser, and forwards commands to the engine. |
| [`web.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/web.rs) | Actix-web server (running on port `8080` / `8081`). Exposes JSON endpoints for fixture configuration, playback control, cue trigger statuses, and parameter changes. Uses a resolver closure to locate named cues. |
| [`osc.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/osc.rs) | Decodes Open Sound Control packets via UDP. Detailed routing is documented in [osc_protocols.md](file:///c:/Stuff/Apps/_work/2026/rust/svetd/knowledge/docs/osc_protocols.md). |
| [`midi.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/midi.rs) | Spawns background listener for incoming MIDI messages via the `midir` library, parsing and logging channel and control changes. |
| [`parser.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/parser.rs) | Syntactic analyzer that converts command strings (e.g. `f1..10@full`, `go q3`, `add q5`, `sub q_red`) into `Command`s or `SystemCommand`s. |

### Stores (`src/store/`)

| File | Purpose / Role |
| :--- | :--- |
| [`cue_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/cue_store.rs) | Manages cue configurations (loaded from `config/cues.json`). |
| [`cue_list_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/cue_list_store.rs) | Manages cue lists and step configurations (loaded from `config/cue_lists.json`). |
| [`group_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/group_store.rs) | Manages groups of fixtures (loaded from `config/groups.json`). |
| [`preset_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/preset_store.rs) | Manages global presets for parameter values (loaded from `config/presets.json`). |
| [`layout_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/layout_store.rs) | Manages spatial arrangement layout of fixtures (loaded from `config/layout.json`). |

### Output Layer (`src/output/`)

| File | Purpose / Role |
| :--- | :--- |
| [`artnet.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/output/artnet.rs) | Establishes the socket connection and ticks at 50Hz, converting parameter states into raw DMX channel buffers and transmitting them over Art-Net. |

### Execution & Engine Layer (`src/engine/`)

| File | Purpose / Role |
| :--- | :--- |
| [`mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs) | The core coordination loop. Manages workspaces (`programmer`, `blind`, `live`), evaluates active cues, handles LTP merges, resolves command targets, and updates param values. |
| [`command.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/command.rs) | Defines enums like `SystemCommand` (engine-level instructions) and `Command` (parameter-level changes: level, color, strobe, effect trigger). |
| [`fixture.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fixture.rs) | Defines fixtures, their types (RGB, Dimmer, Moving Heads), DMX channels, and how individual parameter changes translate to DMX offsets. |
| [`target.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/target.rs) | Models selection targets (e.g. fixtures by range/ID, channels, groups). |
| [`workspace.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/workspace.rs) | Declares workspaces like `programmer` (uncommitted CLI modifications), `blind` (pre-audition workspace), and `live` (active output parameters). |
| [`playback.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/playback.rs) | Coordinates active cue lists, handles hold durations (tempo-based or time-based), advances steps in playbacks, and propagates fader metadata down to triggered workspace cues. |
| `effects.rs` *(Deprecated)* | Legacy effects engine. Superseded by the unified engine in `engine/fx/`. |
| `fx_graph.rs` *(Deprecated)* | Legacy graphics effect implementation. Superseded by `engine/fx/`. |

---

## 3. The New Effects Engine (`src/engine/fx/`)

Designed in accordance with `effects_engine_design_final.md` to unify and replace legacy engines. It introduces a slot-major, deterministic pipeline where fixture parameters, effect parameters, and globals are registered in a flat space.

| Module File | Purpose / Role |
| :--- | :--- |
| [`types.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/types.rs) | Defines core types: time-varying modulation functions (`EffectFn`: Static, Fade, Cycle, Random, Follow), mathematical application operators (`MathOp`: Add, Subtract, Multiply, Replace), and easing profiles. |
| [`registry.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/registry.rs) | Defines `ParamRegistry` and O(1) indexed `ParamId` mappings. Normalizes all parameters as peers in a flat register, preventing dynamic string lookups during runtime ticks. |
| [`instance.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/instance.rs) | Manages an active `EffectInstance` and its `EffectState` (accumulated phase, random state, and start times). |
| [`engine.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/engine.rs) | Implements **Slot-Major Evaluation**. Modulations are ticked slot-by-slot, ensuring inputs evaluated in earlier slots are immediately available for dependencies in later slots (e.g. a Fade modulating a Cycle). Performs cycle detection on bind to prevent infinite feedback. |
| [`convert.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx/convert.rs) | Handles legacy command structures and translates parsed text arguments into the new unified engine components. |

---

## 4. Sibling Frontend Client (`svet-i`)

The frontend application in `c:\Stuff\Apps\_work\2026\rust\svet-i` is a single-page web app built on **Inferno.js**.

- **Purpose:** Connects to the HTTP JSON endpoints exposed by `svetd/src/input/web.rs` to render visual status displays of running fixtures, levels, cue lists, and playback sliders.
- **Communication Flow:**
  - Performs GET requests to fetch patch layout, group memberships, and cues.
  - Sends POST/PUT requests to trigger command inputs (mimicking CLI commands), adjust playback master levels, and trigger/stop cues in the programmer or live workspace.

---

## 5. Verified Code Modifications & Bug Fixes

Details regarding codebase bug fixes and verified modifications have been moved to a dedicated file:
[verified_bug_fixes.md](verified_bug_fixes.md)

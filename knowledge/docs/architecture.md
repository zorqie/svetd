# SvetD System Architecture & Concurrency Model

This document outlines the multi-threaded execution pipeline, concurrency controls, lock acquisition ordering, and the workspace LTP (Latest Takes Precedence) resolution rules of the `svetd` lighting control daemon.

---

## 1. Multi-Threaded Execution Model

`svetd` runs five primary concurrent loops. Communication between these threads relies on thread-safe channels (`crossbeam_channel`) and synchronized shared state wrapped in thread-safe locks (`Arc<RwLock<...>>`).

```mermaid
sequenceDiagram
    participant CLI as CLI/Web/OSC Inputs
    participant Engine as Engine Loop
    participant Store as JSON Stores
    participant Output as Output Thread (50Hz)

    CLI->>Engine: Send command buffers via crossbeam channels
    Note over Engine: Lock Engine state
    Engine->>Store: Read Configs (Cues, Groups)
    Engine->>Engine: Run tick() & handle commands
    Engine->>Engine: Update workspace parameters (atomic FloatParam)
    Note over Output: Tick 50Hz (ArtNetSender)
    Output->>Engine: Read active FloatParam atomic values (lock-free)
    Output->>Output: Convert parameter levels to DMX buffer
    Output->>Output: Send UDP Art-Net packets
```

### Thread Descriptions
1. **CLI Thread (`input::cli`):** Blocks on standard input, parses raw text into command buffers, and dispatches them to the Engine.
2. **Web API Thread (`input::web`):** Runs Axum and Socket.io server. Handles HTTP POST requests (commands) and GET queries. Forwards modification commands to the Engine and directly inspects workspace states for queries.
3. **OSC Listener Thread (`input::osc`):** Binds to a UDP port, decodes incoming Open Sound Control (OSC) packets into `OscCommand`s, and pushes them onto a channel for routing inside the Engine context.
4. **Engine Thread (`engine::mod`):** Owns the state machine. Ticks the playbacks and effects, handles the LTP merge, processes queue items, and updates the shared global parameters.
5. **Art-Net Sender Thread (`output::artnet`):** Ticks at 50Hz, pulling active parameter values using lock-free atomic load operations, compiling them into universe channel maps, and sending UDP packets.

---

## 2. Concurrency & Deadlock Prevention (Lock Order Protocol)

Because multiple threads (Web, CLI, and Engine) read and write to the same stores and state, a strict lock acquisition hierarchy must be followed. Failing to observe this sequence will result in recursive deadlock.

> [!IMPORTANT]
> **Strict Lock Ordering Rule:**  
> When acquiring locks on multiple resources, threads MUST lock from top to bottom of this list. Never acquire a lock higher in the list while holding a lock lower in the list.

1. **`Engine`** (Outer system lock)
2. **`Workspace`** (Individual workspace lock)
3. **`CueStore`** / **`CueListStore`**
4. **`GroupStore`** / **`PresetStore`** / **`LayoutStore`**
5. **`Params`** / **`FloatParam`** (Internal parameter-level synchronization)

### Example Lock Pattern (Web Thread querying group status):
```rust
// CORRECT: Lock Engine first, then access individual stores.
let engine = engine_state.read().unwrap();
let group_store = engine.group_store.read().unwrap();
```

---

## 3. Workspaces & LTP (Latest Takes Precedence)

Parameter values are merged using a microsecond-precision Timestamp LTP tracking mechanism.

### Workspace Types
- **`programmer`**: Uncommitted CLI / manual controls. Has priority over all playbacks.
- **`live`**: Active output workspace holding values merged from running playbacks, cues, and the programmer.
- **`blind`**: Offline workspace for preparing lighting states without outputting DMX.

### LTP Merge Logic
For any parameter, the output value is determined by comparing update timestamps (`last_updated` field inside `FloatParam`):
1. The engine checks if the parameter exists in the `programmer` workspace. If present, it overrides all playback levels.
2. If not in the programmer, the engine evaluates all active playbacks and cues.
3. It takes the value with the **latest timestamp** (LTP).
4. If no active playbacks are modulating the parameter, it defaults to `0.0`.

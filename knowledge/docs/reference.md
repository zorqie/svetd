# Crate svetd — API Reference (Docs.rs Style)

This document provides a documentation reference for the modules, structs, enums, and functions in the `svetd` lighting control daemon.

---

## Crate Modules

* [`param`](#module-param) — Thread-safe atomic parameter mappings and playbacks.
* [`store`](#module-store) — Persistence layers for configurations (cues, lists, groups, presets, layout).
* [`input`](#module-input) — Terminal and Web-based API command parser and input loops.
* [`engine`](#module-engine) — Workspace manager, DMX target resolver, and the unified effects engine.
* [`output`](#module-output) — Art-Net packetizer and output loop.

---

<a name="module-param"></a>
## Module `svetd::param`

Thread-safe parameter system using Atomic representations of float types.

### Structs

#### `FloatParam`
An atomic parameter representing a base value modulated by an effects engine slot value.
```rust
pub struct FloatParam {
    base_val: AtomicU32,     // f32 representation in bits
    fx_val: AtomicU32,       // f32 representation of modulation
    fx_method: AtomicU8,     // 0=None, 1=Add, 2=Subtract, 3=Multiply, 4=Absolute
    last_updated: AtomicU64, // microsecond timestamp of last store update
}

impl FloatParam {
    pub fn new(value: f32) -> Self;
    pub fn new_with_time(value: f32, time: u64) -> Self;
    pub fn store(&self, value: f32);             // Writes base value and updates timestamp
    pub fn set_fx(&self, fx_value: f32, method: u8); // Writes FX value and activation method
    pub fn clear_fx(&self);                      // Disables FX modulation
    pub fn load_base(&self) -> f32;              // Returns base value
    pub fn load(&self) -> f32;                  // Returns calculated base modulated by active FX
}
```


#### `Params`
A name-to-parameter registry map.
```rust
pub struct Params {
    map: HashMap<String, Arc<FloatParam>>,
}

impl Params {
    pub fn new() -> Self;
    pub fn create_param(&mut self, name: &str) -> Arc<FloatParam>;
    pub fn insert(&mut self, name: String, param: FloatParam);
    pub fn get(&self, name: String) -> Option<Arc<FloatParam>>;
}
```

### Statics
* `pub static PARAM_MAP: LazyLock<Mutex<Params>>` — The global thread-safe parameter storage.

---

### Module `svetd::param::playback`

Virtual and physical playback master faders.

#### `Playback`
```rust
pub struct Playback {
    name: String,
    min: f32,
    max: f32,
    last: f32,
    pub param: Arc<FloatParam>,
    at_min: Option<PlayCommand>,
    above_min: Option<PlayCommand>,
    at_max: Option<PlayCommand>,
    below_max: Option<PlayCommand>,
    priority: usize,
}

impl Playback {
    pub fn new(name: String) -> Self;
    pub fn set_level(&mut self, level: f32);
    pub fn level(&self) -> f32;
    pub fn levels(&self) -> Vec<(usize, u8)>;
    pub fn handle_cmd(&mut self, cmd: PlayCommand);
}
```

#### `PlayCommand`
```rust
pub enum PlayCommand {
    At(f32),
    FlashOn,
    FlashOff,
    Go,
    Stop,
    Pause,
    Next,
    Prev,
}
```

* `pub static PLAYBACKS: LazyLock<HashMap<String, Arc<Playback>>>` — Static map of `PB1` to `PB29`.

---

<a name="module-store"></a>
## Module `svetd::store`

File-based configurations loaded and saved to the `config/` directory.

### Submodules

#### `cue_store`
* **`CueStore`**
  ```rust
  pub struct CueStore {
      pub cues: HashMap<String, Cue>,
      pub file_path: String,
  }
  impl CueStore {
      pub fn load(path: &str) -> Self;
      pub fn save(&self) -> std::io::Result<()>;
  }
  ```
* **`Cue`**
  ```rust
  pub struct Cue {
      pub name: String,
      pub commands: Vec<crate::engine::command::Command>,
      pub raw_commands: Vec<String>,
      pub priority: usize,
  }
  impl Cue {
      pub fn new(name: &str, commands: Vec<crate::engine::command::Command>) -> Self;
  }
  ```

#### `cue_list_store`
* **`CueListStore`**
  ```rust
  pub struct CueListStore {
      pub lists: HashMap<String, CueList>,
      pub file_path: String,
  }
  ```
* **`CueList`**
  ```rust
  pub struct CueList {
      pub name: String,
      pub cues: Vec<CueListStepConfig>,
  }
  ```
* **`CueListStepConfig`**
  ```rust
  pub enum CueListStepConfig {
      Simple(String),
      Detailed(CueListDetailedStep),
  }
  ```

#### `group_store`
* **`GroupStore`**
  ```rust
  pub struct GroupStore {
      pub groups: HashMap<String, Group>,
      pub file_path: String,
  }
  ```
* **`Group`**
  ```rust
  pub struct Group {
      pub id: String,
      pub name: String,
      pub fixtures: Vec<usize>,
  }
  ```

#### `preset_store`
* **`PresetStore`**
  ```rust
  pub struct PresetStore {
      pub presets: HashMap<String, Preset>,
      pub file_path: String,
  }
  ```
* **`Preset`**
  ```rust
  pub struct Preset {
      pub name: String,
      pub values: HashMap<String, f32>,
  }
  ```

#### `layout_store`
* **`LayoutStore`**
  ```rust
  pub struct LayoutStore {
      pub fixtures: HashMap<usize, LayoutFixture>,
      pub file_path: String,
  }
  ```

---

<a name="module-input"></a>
## Module `svetd::input`

User interfaces for command execution.

### Submodules

#### `parser`
Command CLI string compiler.
```rust
pub struct ParserState {
    pub last_target: Option<crate::engine::target::Target>,
}

pub fn parse_command_line(
    line: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Result<Option<Vec<crate::engine::command::SystemCommand>>, String>;

pub fn parse_command(
    line: &str,
    state: &mut ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Option<Vec<crate::engine::command::Command>>;
```
#### `cli`
Starts the interactive CLI stdin reading thread.
```rust
pub fn start_cli_thread(
    tx: crossbeam_channel::Sender<Vec<crate::engine::command::SystemCommand>>,
    group_store: Arc<std::sync::RwLock<crate::store::group_store::GroupStore>>,
    cue_store: Arc<std::sync::RwLock<crate::store::cue_store::CueStore>>,
);
```

#### `web`
Starts the Axum/Socket.io Web Server thread for communication with `svet-i`. Exposes endpoints to read workspaces, layouts, presets, groups, and post commands.
```rust
pub fn start_web_server(
    settings: crate::settings::WebSettings,
    fixtures: Arc<std::collections::HashMap<String, Arc<crate::engine::fixture::Fixture>>>,
    cue_store: Arc<std::sync::RwLock<crate::store::cue_store::CueStore>>,
    group_store: Arc<std::sync::RwLock<crate::store::group_store::GroupStore>>,
    layout_store: Arc<std::sync::RwLock<crate::store::layout_store::LayoutStore>>,
    sys_tx: crossbeam_channel::Sender<Vec<crate::engine::command::SystemCommand>>,
    dmx_data: Arc<std::sync::RwLock<Vec<u8>>>,
);
```

#### `osc`
Starts the UDP OSC listener thread for remote control inputs.
```rust
pub enum OscCommand {
    At { level: f32, target: String },
    On { target: String },
    Off { target: String },
}

pub fn start_osc_thread(
    settings: crate::settings::OscSettings,
) -> crossbeam_channel::Receiver<Option<OscCommand>>;
```

---
---

<a name="module-engine"></a>
## Module `svetd::engine`

Execution controller, lighting state machine, and workspace LTP merges.

### Structs

#### `Engine`
```rust
pub struct Engine {
    pub workspaces: HashMap<String, Workspace>,
    pub fixtures: HashMap<usize, Fixture>,
    pub playback_manager: PlaybackManager,
    pub effect_engine: Option<crate::engine::fx::EffectEngine>,
    // stores...
}

impl Engine {
    pub fn new(
        cue_store: Arc<RwLock<CueStore>>,
        cue_list_store: Arc<RwLock<CueListStore>>,
        group_store: Arc<RwLock<GroupStore>>,
        preset_store: Arc<RwLock<PresetStore>>,
        layout_store: Arc<RwLock<LayoutStore>>,
        sys_tx: crossbeam_channel::Sender<Vec<SystemCommand>>,
    ) -> Self;
    pub fn tick(&mut self, dt: f32, current_beat: f32);
    pub fn handle_system_commands(&mut self, cmds: Vec<SystemCommand>);
}
```

#### `Workspace`
Holds uncommitted and active parameter layers.
```rust
pub struct Workspace {
    pub name: String,
    pub values: HashMap<String, (f32, u64)>, // Param -> (Value, Timestamp)
    pub active_cues: HashMap<String, ActiveCueTracking>,
}
```

#### `Fixture`
```rust
pub struct Fixture {
    pub id: usize,
    pub name: String,
    pub start_channel: usize,
    pub channels: Vec<FixtureChannel>,
    pub params: HashMap<String, Arc<FloatParam>>,
}
```

---

### Module `svetd::engine::command`

Execution structures for lighting instructions.

```rust
pub enum Duration {
    Time(f32),
    Tempo(f32),
}

pub enum Value {
    Numeric(f32),
    Semantic(String),
}

pub enum Command {
    SetLevel { target: Target, value: Value },
    SetColor { target: Target, color: Value },
    SetPosition { target: Target, pos: Value },
    SetStrobe { target: Target, strobe: Value },
    SetTempo { bpm: f32 },
    StartEffect { target: Target, effect: Effect },
    StartFx { target: Target, fx: crate::engine::fx_graph::ParsedEffect },
    StopEffect { target: Target },
    IncludeCue { cue: String },
    ExcludeCue { cue: String },
}

pub enum SystemCommand {
    AddCue { workspace: String, cue: CueOrId, playback: Option<String> },
    RemoveCue { workspace: String, cue: String },
    StartCueList { list: String, playback: Option<String> },
    StopCueList { list: String, playback: Option<String> },
    ClearWorkspace { workspace: String },
    SaveWorkspace { workspace: String, cue_id: String },
}
```

---

### Module `svetd::engine::fx` (New Unified Effects Engine)

Handles slot-major time modulation functions.

#### `EffectEngine`
Slot-major ticks of parameterized effects.
```rust
pub struct EffectEngine {
    registry: ParamRegistry,
    slots: Vec<Vec<SlotEntry>>,
    param_slots: HashMap<ParamId, Vec<usize>>,
    history: VecDeque<Vec<f32>>,
    max_history_frames: usize,
}
```

#### `ParamRegistry`
Maintains `ParamId` (O(1) u32) lookups.
```rust
pub struct ParamRegistry {
    params: Vec<ParamEntry>,
    name_to_id: HashMap<String, ParamId>,
    next_id: u32,
}
```

#### Enums
```rust
pub enum EffectFn {
    Static { value: f32 },
    Fade { from_val: Option<f32>, to_val: f32, duration: EffectDuration },
    Cycle { min: ParamRef, max: ParamRef, duration: EffectDuration, easing: Easing },
    Random { min: ParamRef, max: ParamRef, duration: EffectDuration, easing: Easing, zero_return: bool },
    Follow { source: ParamId, delay: EffectDuration, offset: f32, scale: Option<f32> },
}

pub enum MathOp {
    Add,
    Subtract,
    Multiply,
    Replace,
}
```

---

<a name="module-output"></a>
## Module `svetd::output::artnet`

Art-Net Universe packet broadcasting layer.

```rust
pub struct ArtNetSender {
    socket: UdpSocket,
    addr: String,
    universe: u16,
}

impl ArtNetSender {
    pub fn new(bind_addr: &str, dest_addr: &str, universe: u16) -> Self;
    pub fn start_loop(self, engine: Arc<RwLock<Engine>>, fps: u32);
}
```

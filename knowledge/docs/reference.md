# Crate svetd — API Reference (Docs.rs Style)

This document provides a documentation reference for the modules, structs, enums, and functions in the `svetd` lighting control daemon.

---

## Crate Modules

* [`param`](#module-param) — Thread-safe atomic parameter mappings and playbacks.
* [`store`](#module-store) — Persistence layers for configurations (cues, lists, groups, presets, layout, playbacks, effects).
* [`input`](#module-input) — Terminal, Web, OSC, and MIDI APIs, command parser, and input loops.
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
    last_updated: std::sync::atomic::AtomicU64,
}

impl FloatParam {
    pub fn new(value: f32) -> Self;
    pub fn new_with_time(value: f32, time: u64) -> Self;
    pub fn store(&self, value: f32);             // Writes base value and updates timestamp
    pub fn set_fx(&self, fx_value: f32, method: u8); // Writes FX value and activation method
    pub fn clear_fx(&self);                      // Disables FX modulation
    pub fn load_base(&self) -> f32;              // Returns base value
    pub fn load(&self) -> f32;                   // Returns calculated base modulated by active FX
    pub fn last_updated(&self) -> u64;           // Returns last updated timestamp in micros
    pub fn load_u8(&self) -> u8;                 // Returns active value cast to u8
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
    pub name: String,
    pub cue_list: Option<String>,
    pub min: f32,
    pub max: f32,
    pub priority: usize,
    pub fader_param: Arc<FloatParam>,   // Physical fader level (0..255)
    pub value_param: Arc<FloatParam>,   // Mapped output value (min..max)
    pub at_min: Option<PlayCommand>,
    pub above_min: Option<PlayCommand>,
    pub at_max: Option<PlayCommand>,
    pub below_max: Option<PlayCommand>,
}

impl Playback {
    pub fn new(
        name: String,
        cue_list: Option<String>,
        min: f32,
        max: f32,
        priority: usize,
        at_min: Option<PlayCommand>,
        above_min: Option<PlayCommand>,
        at_max: Option<PlayCommand>,
        below_max: Option<PlayCommand>,
    ) -> Self;
    pub fn set_level(&self, level: f32) -> Option<PlayCommand>;
    pub fn level(&self) -> f32;
    pub fn value(&self) -> f32;
    pub fn handle_flash(&self, on: bool) -> Option<PlayCommand>;
}
```

* `pub static PLAYBACKS: LazyLock<RwLock<HashMap<String, Arc<Playback>>>>` — Static map of `PB1` to `PB29`.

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
      pub fn load_from_file(path: &str) -> Self;
      pub fn save_to_file(&self, path: &str);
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
      pub heads: Vec<String>,
  }
  ```

#### `preset_store`
* **`PresetStore`**
  ```rust
  pub struct PresetStore {
      pub intensity: HashMap<String, HashMap<String, f32>>,
      pub position: HashMap<String, HashMap<String, f32>>,
      pub color: HashMap<String, HashMap<String, f32>>,
      pub beam: HashMap<String, HashMap<String, f32>>,
      pub other: HashMap<String, HashMap<String, f32>>,
      pub file_path: String,
  }
  ```

#### `layout_store`
* **`LayoutStore`**
  ```rust
  pub struct LayoutStore {
      pub layouts: HashMap<String, LayoutConfig>,
      pub file_path: String,
  }
  ```

#### `playback_store`
* **`PlaybackStore`**
  ```rust
  pub struct PlaybackStore {
      pub playbacks: HashMap<String, PlaybackConfig>,
  }
  impl PlaybackStore {
      pub fn new() -> Self;
      pub fn load_from_file(path: &str) -> Self;
      pub fn save_to_file(&self, path: &str);
  }
  ```
* **`PlaybackConfig`**
  ```rust
  pub struct PlaybackConfig {
      pub name: String,
      pub cue_list: Option<String>,
      pub priority: usize,
      pub min: f32,
      pub max: f32,
      pub at_min: Option<PlayCommand>,
      pub above_min: Option<PlayCommand>,
      pub at_max: Option<PlayCommand>,
      pub below_max: Option<PlayCommand>,
  }
  ```
* **`PlayCommand`**
  ```rust
  pub enum PlayCommand {
      Go,
      Stop,
      Pause,
      Next,
      Prev,
  }
  ```

#### `effect_store`
* **`EffectStore`**
  ```rust
  pub struct EffectStore {
      pub effects: HashMap<String, SavedEffect>,
  }
  impl EffectStore {
      pub fn load_from_file(path: &str) -> Self;
  }
  ```
* **`SavedEffect`**
  ```rust
  pub struct SavedEffect {
      pub name: String,
      pub raw: String,
      pub params: Option<crate::engine::effects::LegacyEffect>,
  }
  ```

---

<a name="module-input"></a>
## Module `svetd::input`

User interfaces and parsers for command execution and external trigger sources.

### Core Types
```rust
pub enum InputTriggerSource {
    Osc,
    Midi,
    WebSocket,
}

pub enum InputCommand {
    SetLevel {
        target: String,
        value: f32, // Normalized 0.0..=1.0
        source: InputTriggerSource,
    },
    SetButton {
        target: String,
        pressed: bool,
        source: InputTriggerSource,
    },
}

pub enum SyncEvent {
    Level {
        target: String,
        value: f32, // Normalized 0.0..=1.0
    },
    Button {
        target: String,
        pressed: bool,
    },
}
```

### Submodules

#### `parser`
Command CLI string compiler.
```rust
pub struct ParserState {
    pub last_target: Option<crate::engine::target::Target>,
    pub saved_effects: HashMap<String, crate::engine::effects::LegacyEffect>,
    pub cue_store: Option<Arc<RwLock<crate::store::cue_store::CueStore>>>,
    pub group_store: Option<Arc<RwLock<crate::store::group_store::GroupStore>>>,
}

pub fn parse_command_line(
    line: &str,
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
    input_tx: crossbeam_channel::Sender<crate::input::InputCommand>,
    sync_rx: crossbeam_channel::Receiver<crate::input::SyncEvent>,
);
```

#### `osc`
Starts the UDP OSC listener thread for remote control inputs.
```rust
pub fn start_osc_thread(
    settings: crate::settings::OscSettings,
    input_tx: crossbeam_channel::Sender<crate::input::InputCommand>,
);
```

#### `midi`
Starts the background listener for incoming MIDI messages.
```rust
pub enum MidiEvent {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8, velocity: u8 },
    ControlChange { channel: u8, control: u8, value: u8 },
    PitchBend { channel: u8, value: u16 },
    Other { status: u8, data1: u8, data2: u8 },
}

pub fn start_midi_thread(
    settings: crate::settings::MidiSettings,
    input_tx: crossbeam_channel::Sender<crate::input::InputCommand>,
);
```

---

<a name="module-engine"></a>
## Module `svetd::engine`

Execution controller, lighting state machine, and workspace LTP merges.

### Structs

#### `Engine`
```rust
pub struct Engine {
    pub timing: Arc<RwLock<Timer>>,
    pub params: Params,
    pub fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub cue_store: Arc<RwLock<CueStore>>,
    pub cue_list_store: Arc<RwLock<crate::store::cue_list_store::CueListStore>>,
    pub preset_store: Arc<RwLock<crate::store::preset_store::PresetStore>>,
    pub group_store: Arc<RwLock<crate::store::group_store::GroupStore>>,
    pub layout_store: Arc<RwLock<crate::store::layout_store::LayoutStore>>,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
    pub ptr_to_param_id: Arc<HashMap<usize, crate::engine::fx::ParamId>>,
    pub playback_store: Arc<RwLock<crate::store::playback_store::PlaybackStore>>,
    pub settings: crate::settings::Settings,
}

impl Engine {
    pub fn new(settings: crate::settings::Settings) -> Self;
    pub fn start(&self);
}
```

#### `LiveWorkspace`
```rust
pub struct LiveWorkspace {
    param_states: HashMap<usize, ParameterState>,
}

impl LiveWorkspace {
    pub fn new() -> Self;
    pub fn set_value(&mut self, param: &Arc<FloatParam>, origin: Origin, priority: u8, value: f32);
    pub fn remove_origin(&mut self, origin: &Origin);
    pub fn clear_all(&mut self);
    pub fn clear_live(&mut self);
}
```

#### `ProgrammerWorkspace`
```rust
pub struct ProgrammerWorkspace {
    pub commands: Vec<crate::engine::command::Command>,
    pub raw_commands: Vec<String>,
}

impl ProgrammerWorkspace {
    pub fn new() -> Self;
    pub fn remove_origin(&mut self, origin: &str);
    pub fn clear(&mut self);
}
```

#### `Origin`
Indicates the source workspace or control layer of a parameter modification (used for priorities and LTP resolution).
```rust
pub enum Origin {
    Playback(String),
    Executor(String),
    CueList(String),
    Cue(String),
}
```

#### `ParameterState`
Tracks active control sources and priority tiers for a single parameter. Recalculates winning value on changes.
```rust
pub struct ParameterState {
    param: Arc<FloatParam>,
    active_sources: HashMap<Origin, SourceEntry>,
}

impl ParameterState {
    pub fn new(param: Arc<FloatParam>) -> Self;
    pub fn set_source(&mut self, origin: Origin, priority: u8, value: f32);
    pub fn remove_source(&mut self, origin: &Origin);
    pub fn clear(&mut self);
    pub fn clear_live(&mut self);
}
```

#### `Fixture`
```rust
pub struct Fixture {
    pub name: String,
    pub address: u16,
    pub universe: u16,
    pub profile: Arc<OflProfile>,
    pub mode_index: usize,
    pub parameters: HashMap<String, Arc<FloatParam>>,
    pub presets: crate::store::preset_store::PresetStore,
}

impl Fixture {
    pub fn new(name: &str, address: u16, profile: Arc<OflProfile>, mode_index: usize) -> Self;
    pub fn handle_command(&self, cmd: &Command, global_presets: &crate::store::preset_store::PresetStore) -> Vec<(Arc<FloatParam>, f32)>;
    pub fn render(&self, dmx_buffer: &mut [u8], times_buffer: &mut [u64]);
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

#### `EffectInstance`
An active effect function bound to a specific parameter slot depth.
```rust
pub struct EffectInstance {
    pub id: EffectId,
    pub effect: EffectFn,
    pub operation: MathOp,
    pub phase_offset: f32,
    pub origin: Origin,
    pub state: EffectState,
}

impl EffectInstance {
    pub fn evaluate(
        &mut self,
        input: f32,
        ctx: &TickContext,
        registry: &ParamRegistry,
        history: &VecDeque<Vec<f32>>,
    ) -> f32;
}
```

#### `EffectState`
Runtime, non-serialized execution state of an active effect.
```rust
pub struct EffectState {
    pub start_time: Instant,
    pub start_beat: f32,
    pub current_phase: f32,
    pub start_val: f32,
    pub random_state: Option<RandomState>,
    pub completed: bool,
}

impl EffectState {
    pub fn new(start_beat: f32, start_val: f32) -> Self;
}
```

#### `TickContext`
Shared time-step and tempo context passed to slot evaluations.
```rust
pub struct TickContext {
    pub dt: f32,
    pub beat_delta: f32,
    pub tempo_bpm: f32,
    pub now: Instant,
    pub current_beat: f32,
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

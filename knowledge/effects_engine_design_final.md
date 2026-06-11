# Unified Effects Engine Design — v2

## 1. Current State Summary

Two parallel engines (`EffectManager` in [effects.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/effects.rs), `FxGraph` in [fx_graph.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/fx_graph.rs)) with duplicate types, conflicting `set_fx()` writes, no composition, and no ordered evaluation. See v1 for detailed comparison.

---

## 2. `FloatParam::last_updated` — Remove from FX path

`last_updated` serves only the raw-channel-vs-fixture LTP merge ([mod.rs:202-209](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs#L202-L209)). Effects call `set_fx()` ~50Hz, making any effected param always "win" — wrong semantics.

**Fix (3 lines in [param/mod.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/mod.rs)):**
- `store()` → updates `last_updated` ✓
- `set_fx()` → stop updating `last_updated`
- `clear_fx()` → stop updating `last_updated`

This is safe to do independently, before anything else.

---

## 3. Core Principles (revised per feedback)

### 3.1 Effects are Functions of Time

An effect is `f(t) → f32`. Types:

| Type | Behavior | Completion |
|---|---|---|
| **Static** | `f(t) = c` (constant) | Never — it's a base value |
| **Fade** | `f(t) = lerp(from, to, t/dur)` | Self-replaces with Static at last value |
| **Cycle** | `f(t) = oscillate(min, max, easing, t)` | Never — runs until released |
| **Random/Random0** | `f(t) = interpolate(rng_prev, rng_next, t)` | Never — runs until released |
| **Follow** | `f(t) = source_param[t - delay]` | Never |
| *(future: Raindrop, custom fn)* | Pluggable via trait | Defined by implementation |

- **MathOp is per-effect**, not hardcoded (Fade can be Add, Multiply, etc. — not always Replace).
- **Fade gets optional `from_val`**: `Fade(from, to, duration)` so cues are repeatable. If `from` is `None`, uses current value at start time.
- **Future**: Fade between palette values — `FadeTo(Red, 2s)`. This means `from`/`to` may eventually resolve to multiple channel values, but the effect function itself remains the same interpolation.

### 3.2 Universal Parameter Model

**All parameters are peers.** Fixture params, effect params, and globals live in the same parameter space:

```
fixture1.dimmer          — fixture parameter
fixture7.zoom            — fixture parameter  
fx1.amplitude            — effect parameter (e.g. Cycle max_val)
fx2.duration             — effect parameter
global.tempo             — global
global.fx_size           — global, bound to MIDI CC22
playback1.fader          — user input
```

Any parameter can be the target of an effect, and any parameter can be read as input by another effect.

#### Efficient Referencing

String names are for CLI/serialization only. Internally, parameters are addressed by `ParamId`:

```rust
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
struct ParamId(u32);  // index into a flat registry

struct ParamRegistry {
    params: Vec<ParamEntry>,           // indexed by ParamId.0
    name_to_id: HashMap<String, ParamId>,  // CLI/deserialization lookup
}

struct ParamEntry {
    name: String,           // "fixture1.dimmer", "fx1.amplitude"
    param: Arc<FloatParam>, // the actual atomic value
    category: ParamCategory,
}

enum ParamCategory { Fixture, Effect, Global, Input }
```

- **Parse time**: CLI string → `ParamId` via `name_to_id` lookup (one-time cost)
- **Tick time**: All references are `ParamId` (u32 index, O(1) lookup)
- **Serialization**: `ParamId` → string via `params[id].name`

### 3.3 Slot-Major Evaluation

Instead of evaluating all slots per parameter, evaluate **all parameters at slot N** before moving to slot N+1:

```
Tick:
  Slot 0:  f1.dimmer, f2.dimmer, f3.dimmer, fx1.amplitude, ...
  Slot 1:  f1.dimmer, f2.dimmer, f3.dimmer, ...
  Slot 2:  f1.dimmer, ...
```

**Why this matters:**
- **Follow correctness**: If `f2.dimmer@Follow(f1.dimmer, 1b)`, `f1.dimmer` slot 0 runs before `f2.dimmer` slot 1 reads it.
- **Sub-effect correctness**: `fx1.amplitude` (a Fade driving Cycle amplitude) is evaluated at slot 0. The Cycle that reads `fx1.amplitude` is at slot 1. By the time we get to slot 1, the Fade value is already computed.
- **Multi-fixture sync**: All parameters at the same slot see the same `dt`/`beat_delta`.

#### Effect Placement Rules

When adding effect E to parameter P:

1. **Find slot index**: 
   - If E reads from other parameters that have effects, E's slot must be > max slot of those dependencies.
   - If P already has effects at slot N, E goes to slot N+1 (stacking) or slot N (replacing, if Add/Swap = Swap).
2. **Same-cue effects always stack** (append to next slot).
3. **Cross-cue effects stack by default**, replace if explicitly requested.

---

## 4. Data Model

```rust
/// An effect function — extensible via new variants or trait objects
enum EffectFn {
    Static { value: f32 },
    Fade { from_val: Option<f32>, to_val: f32, duration: EffectDuration },
    Cycle { min: ParamRef, max: ParamRef, duration: EffectDuration, easing: Easing },
    Random { min: ParamRef, max: ParamRef, duration: EffectDuration, 
             easing: Easing, zero_return: bool },
    Follow { source: ParamId, delay: EffectDuration, offset: f32 },
    // Future: Custom(Box<dyn EffectFunction>)
}

// Note: Follow only supports MathOp::Add and MathOp::Multiply.
// Replace/Subtract don't make semantic sense for delayed mirroring.

/// A value source — static or referencing another parameter
enum ParamRef {
    Literal(f32),
    Param(ParamId),  // reads from another param's current value
}

enum EffectDuration {
    Seconds(ParamRef),
    Beats(ParamRef),
}

// IMPORTANT: ParamRef::Param creates a named parameter in the registry
// ONLY when needed — i.e., when an effect parameter is modulated by
// another effect. Literal values (50%, 2s, etc.) use ParamRef::Literal
// and create NO registry entry. This keeps the registry small and
// simplifies GC — only modulated params need tracking.

/// One effect instance bound to a parameter
struct EffectInstance {
    id: EffectId,
    effect: EffectFn,
    operation: MathOp,      // Add, Subtract, Multiply, Replace
    phase_offset: f32,      // static for now, eventually ParamRef
    origin: Origin,
    state: EffectState,     // runtime: phase, random_state, start_time, etc.
}

/// Runtime state (not serialized)
struct EffectState {
    start_time: Instant,
    start_beat: f32,
    current_phase: f32,
    start_val: f32,         // captured at bind time (for Fade from=None)
    random_state: Option<RandomState>,
}
```

### The Slot Table

```rust
struct EffectEngine {
    registry: ParamRegistry,
    
    /// Sparse table: slots[slot_idx] contains all (ParamId, EffectInstance) at that depth
    slots: Vec<Vec<(ParamId, EffectInstance)>>,
    
    /// Quick lookup: which slots does a param have effects in?
    param_slots: HashMap<ParamId, Vec<usize>>,
    
    /// History ring buffer for Follow effects
    history: VecDeque<Vec<f32>>,  // indexed by ParamId.0
    max_history_frames: usize,
}
```

### Tick Algorithm

```rust
fn tick(&mut self, dt: f32, beat_delta: f32, tempo_bpm: f32) {
    // Sample tempo ONCE for this tick
    let tick_context = TickContext { dt, beat_delta, tempo_bpm };
    
    // Evaluate slot-by-slot
    for slot in &mut self.slots {
        for (param_id, effect) in slot.iter_mut() {
            let base = self.registry.params[param_id.0].param.load_base();
            let input = /* current value from previous slot, or base if slot 0 */;
            
            let output = effect.evaluate(input, &tick_context, &self.registry);
            let final_val = effect.operation.apply(input, output);
            
            // Write to param (set_fx for non-zero slots, or store for Static completion)
            self.registry.params[param_id.0].param.set_fx(final_val, ...);
        }
    }
    
    // Retire completed effects (Fade → promote to base)
    self.retire_completed();
    
    // Push history snapshot for Follow
    self.push_history();
}
```

---

## 5. Worked Examples

### 5.1 Fade + Cycle Wobble

```
f1@0                      → store(0) to f1.dimmer base
f1@fade(100%, 10s)        → Slot 0: Fade(from=0, to=255, 10s), op=Replace
f1@cycle(25%, 0.5s)       → Slot 1: Cycle(±25%, 0.5s), op=Add
```

Tick at t=5s:
- Slot 0 pass: Fade outputs 127.5 → written to f1.dimmer
- Slot 1 pass: Cycle reads f1.dimmer (127.5), adds oscillation → 143.5

Fade completes at t=10s: promotes 255 to base, removes from Slot 0. Cycle continues at Slot 1 (now Slot 0 effectively), reads base=255.

### 5.2 Modulated Cycle Amplitude

```
f1..10@cycle(fade(50%,100%,10s), sine, 1b)
```

Parser creates:
- Shared parameter `_fx1.max` registered in ParamRegistry
- Fade effect on `_fx1.max` at **Slot 0**: `Fade(from=127.5, to=255, 10s), op=Replace`
- 10× Cycle effects on `f1.dimmer`..`f10.dimmer` at **Slot 1**, each with:
  - `max: ParamRef::Param(_fx1.max_id)`
  - Individual `phase_offset` based on width

Tick:
- Slot 0: Fade on `_fx1.max` evaluated → value = 191 (at t=5s)
- Slot 1: All 10 Cycles read `_fx1.max` (191) as their max_val → synchronized, same dt/beat_delta

### 5.3 Playback Fader → Dimmer

```
fixture1.dimmer bound to playback1.fader
```

- `playback1.fader` is a parameter updated by MIDI/OSC input
- Binding is an effect: `Follow { source: playback1.fader_id, delay: 0 }` at Slot 0 on `fixture1.dimmer`, op=Multiply (fader scales the programmed value)

### 5.4 MIDI → Effect Size

```
global.fx_size bound to MIDI CC22
f1..10@cycle(global.fx_size, sine, 1b)
```

- `global.fx_size` updated by MIDI input handler (writes to `param.store()`)
- Cycle reads `max: ParamRef::Param(global.fx_size_id)`
- No extra slot needed — `global.fx_size` has no effect on it, just a base value updated externally

---

## 6. Additional Concerns You May Be Missing

### 6.1 Circular Dependency Detection

With universal parameters, nothing stops someone from doing:
```
fx1.amplitude → reads fx2.duration
fx2.duration  → reads fx1.amplitude
```

This is unlikely in practice but must be prevented. **Cycle detection at bind time** — when adding an effect, walk the dependency graph (DFS on `ParamRef::Param` edges) and reject if a cycle is found.

### 6.2 Effect Identity & Addressing

Effects get **auto-generated names** (`_fx1`, `_fx2`, ...). Named parameters are only created when an effect parameter is externally modulated:

- `f1..10@cycle(50%,sine,1b)` → no named params needed (all literals)
- `f1..10@cycle(rnd(100%,2b),sine,1b)` → creates `_fx1.amplitude` bound to the internal Random
- Future: `f1..10@cycle(50%,sine,1b) as fx:wash_cycle` → saves the effect definition to `effect_store` for reuse (syntax TBD, future enhancement)

### 6.3 Garbage Collection of Effect Parameters

Since named parameters are only created when externally modulated (not for literals), the GC surface is small. When an effect is released:

1. Collect its owned `ParamId`s (the ones it created, e.g. `_fx1.amplitude`)
2. Check `param_slots` for remaining references from other effects
3. Delete if reference count is zero

This simple approach works because the number of named effect params is small — most effect parameters are `ParamRef::Literal`.

### 6.4 Tempo Sampling

Tempo must be sampled **once per tick**, not per-effect. If tempo changes mid-tick (e.g., tap tempo from another thread), all effects in that tick should see the same value. The current code already does this (reads `tempo` before the loop), but worth making explicit in the architecture.

### 6.5 Slot Compaction

After a Fade completes and retires from Slot 0, parameters that had effects in Slots 0,1,2 now effectively have gaps. Options:
- **Don't compact** — skip empty slots, slight waste but simple
- **Compact lazily** — renumber slots periodically
- **Use slot indices, not positions** — each effect stores its slot index, the `slots` Vec may have empty entries

Recommendation: Don't compact. The max practical depth is 3-4 slots. Empty slots are trivially cheap to skip.

### 6.6 Serialization: Raw Commands Only

Currently cues store both `raw_commands` and `commands` (interpreted). The interpreted form is extremely verbose — e.g. `"4..48*6@50"` becomes 20 lines of JSON. Since our interpreter is robust:

- **Store only `raw_commands`** in `cues.json`
- **Interpret on load** — parse raw commands through the existing interpreter when cues are loaded
- **Drop the `commands` field** from serialized `Cue` format

This eliminates the serialization round-trip concern entirely — `ParamRef`, `ParamId`, and effect instances are never serialized. Only human-readable command strings are persisted.

> [!NOTE]
> This means the interpreter must be deterministic — same raw command always produces the same effect graph. This is already the case.

### 6.7 Thread Safety Model

Current: `Arc<RwLock<EffectManager>>` — command thread writes, render thread reads.

With the unified engine:
- **Render thread** calls `tick()` → needs `write` lock (mutates state)
- **Command thread** adds/removes effects → needs `write` lock
- **Input threads** (MIDI/OSC) update global params → can write directly to `FloatParam` atomics (no lock needed for base values)

The existing model works. The main risk is lock contention between tick and command execution, but at 50Hz tick rate and infrequent commands, this is negligible.

---

## 7. Migration Path

### Phase 1: Fix `last_updated` (independent)
Remove timestamp updates from `set_fx()` and `clear_fx()` in `FloatParam`.

### Phase 2: Create `engine/fx/` module
- `mod.rs` — `EffectEngine`, `TickContext`
- `types.rs` — `EffectFn`, `ParamRef`, `EffectDuration`, `MathOp`, `Easing`, `RandomState`
- `registry.rs` — `ParamRegistry`, `ParamId`, `ParamEntry`
- `instance.rs` — `EffectInstance`, `EffectState`

### Phase 3: Implement core engine
- `ParamRegistry` with fixture param registration at startup
- Slot table with slot-major evaluation
- Effect evaluation for Static, Fade, Cycle, Random
- Circular dependency detection on bind
- Fade completion/retirement

### Phase 4: Wire up
- Replace `effect_manager` + `fx_graph` in `Engine` with single `effect_engine`
- Merge `Command::StartEffect` + `Command::StartFx` into unified command
- Single `tick()` call in render loop
- Port all origin/clear/remove logic

### Phase 5: Global & input params
- Register `global.tempo`, `global.fx_size`, etc. in ParamRegistry
- Implement Follow effect
- Wire MIDI/OSC inputs to global params
- Implement playback fader bindings

### Phase 6: Clean up
- Delete `effects.rs`, `fx_graph.rs`
- Remove duplicate command variants

---

## 8. Resolved Decisions

| Question | Decision |
|---|---|
| Fade completion | Promote to base, remove from pipeline |
| Fade from_val | Optional — `None` means "current value at start" |
| Same-cue stacking | Always stack |
| Cross-cue stacking | Stack by default, replace if requested |
| Sub-effect scope | Shared parameter, evaluated in earlier slot |
| Phase offset | Static initially, design `ParamRef` for future modulation |
| Channels priority | Low priority — channels rarely used once effects work |
| Effect naming | Auto-generated `_fx{N}`, user naming is future enhancement |
| Named params | Only created when externally modulated, not for literals |
| Slot compaction | Don't compact, skip empty slots |
| Max slot depth | Unbounded (practical max ~4) |
| Follow MathOp | Restricted to Add and Multiply only |
| Follow offset | `f32` field, static (future: `ParamRef`) |
| Cue serialization | Raw commands only, interpret on load |
| Circular deps | Detect at bind time via DFS, reject |
| Thread safety | Keep existing `Arc<RwLock>` model, monitor |

All open questions from v1 are resolved. Ready for Phase 1 implementation.

# Command Model: current `Command` vs `AtCommand`

> Status: **implemented.** Migration plan and tests: [command_model_migration.md](command_model_migration.md).
> Related: [cue_composition.md](cue_composition.md) (programmer accumulation), [fixture_parameter_model.md](fixture_parameter_model.md) (units), [general_backlog.md](general_backlog.md) (G1 taxonomy, G6–G8 added by this review).

---

## 1. What the code does today

```rust
enum Value { Numeric(f32), Semantic(String) }

enum Command {
    SetLevel    { target, value: Value },
    SetColor    { target, color: Value },
    SetPosition { target, pos: Value },
    SetStrobe   { target, strobe: Value },
    SetTempo    { bpm: f32 },
    StartEffect { target, spec: EffectSpec },
    StopEffect  { target },
    IncludeCue  { cue }, ExcludeCue { cue },
}
```

Flow: the parser picks the variant → the processor calls `Fixture::handle_command` → that searches the preset category matching the variant → `(FloatParam, value)` pairs → `live_workspace.activate`.

### Problems found in the current code

| # | Problem | Where | Resolution |
|---|---|---|---|
| P1 | **The parser picks the type from hardcoded name lists**, not from the preset store. `f1@orange` (or cyan/yellow/magenta, or left/right/front/back) becomes `SetLevel`, which searches only intensity/beam/other and does nothing. | [parser.rs L453-L470](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/parser.rs#L453-L470) | ✅ Fixed by `AtValue::Preset` + lookup by name |
| P2 | `SetLevel` with a preset name on raw channels writes 255 whatever the preset is (`1@wide` → ch1 = 255). | [processor.rs L1160-L1171](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/processor.rs#L1160-L1171) | ✅ `1@<name>` is a parse error |
| P3 | `SetStrobe` is never produced by the parser and has no fixture handling. | fixture.rs | ✅ Variant removed; strobe goes through presets or `f1.strobe@x` (G5 updated) |
| P4 | `StopEffect` has no CLI syntax and nothing constructs it. | command.rs, processor.rs | Kept as is; syntax/semantics in backlog G6 (low) |
| P5 | Each variant names its value field differently, so a UI must special-case every variant. | command.rs | ✅ One `At { target, value }` shape |
| P6 | `Fixture.presets` is always empty. **Intent:** per-fixture overrides of global presets, e.g. `Purple` = (255,0,127) globally but (255,0,133) on a fixture that matches better that way. | fixture.rs | Kept; backlog G8 (low) |
| P7 | `SetTempo` has no target but shares the enum with fixture commands. | processor.rs | ✅ `SetTempo` removed; replaced later by a generic param command (`global.tempo`, G7). `IncludeCue`/`ExcludeCue` stay in `Command`, since they can be part of a cue's `parsed_commands`. |
| P8 | Units are mixed: presets are percent (×2.55 at apply time), numeric levels are 0–255. | fixture.rs, parser.rs | **Unchanged** for now (belongs to fixture_parameter_model) |
| P9 | `SetColor` has a **hardcoded fallback** for red/green/blue/purple/white when no preset matches. The test rig's preset store is empty, so the colour tests depend on this fallback. | fixture.rs | ✅ Fallback removed; the test rig seeds presets |
| P10 | **Data-loss risk:** if `presets.json` exists but fails to parse, `PresetStore::load_from_file` writes the built-in defaults **over the user's file**. Changing the file format makes this likely. | [preset_store.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/preset_store.rs) | ✅ Fixed (migration step M0) |

---

## 2. Decided model

```rust
enum Command {
    At { target: Target, value: AtValue },              // fixtures/groups → FloatParams → profile render
    Channel { channels: ChannelList, value: ChannelValue }, // raw DMX, no render, no presets
    StopEffect { target: Target },                      // kept, no CLI syntax yet (G6)
    IncludeCue { cue: String },
    ExcludeCue { cue: String },
}

enum AtValue {
    Level(f32),            // f1@50 → Dimmer; f1.pan@50 → the named params
    Preset(String),        // f1@Red → looked up in the preset store at execution time
    Effect(EffectSpec),    // f1@fx(...) or a saved effect name
}

enum ChannelValue { Level(f32), Effect(EffectSpec) }
```

- **Option A, not B.** You read it correctly: the main argument for B was the table layout, and displaying A is cheap. The web layer derives `kind` by looking up the preset when it serializes (one hash lookup per row). A is also cleaner: there are no invalid states (`kind: Color` + `Level(50)` can't be written).
- **Two more arguments for A came up:**
  1. **The parser doesn't need the preset store.** Number → `Level`; `fx(...)` or a saved effect → `Effect`; anything else → `Preset(name)`. Typos become an unresolved preset (flagged in the UI) instead of a silent wrong type.
  2. **Editing a preset needs no cue re-parse.** With B, the cached `kind` would go stale and every cue would need a re-parse. With A, the display recomputes it every time.
- **Effect is a value variant** (not an optional field beside the value). It matches the CLI and keeps timing unambiguous for Phase 2 effect envelopes.
- **Channels are split from fixtures.** A line that mixes channels with fixtures/groups (`1,f2@50`) is split by the parser into one `Channel` and one `At` command with the same timing. **Fixtures and groups can still be mixed** in one `At` target (`g1,f2@fx(...)`), so effects can spread across elements of different kinds.
- **`1@Red` is a parse error** (presets don't apply to raw channels). So are `1.green@...` and a preset name on a mixed line's channel part.

### Display (svet-i table)

| Target | Kind | Value | Delay | In | Hold | Out | Effect | Effect params |
|---|---|---|---|---|---|---|---|---|
| F1, F2 | Color | Red | | 2s | | 2s | | |
| F3 | Intensity | 50 | | | | | | |
| F1.Green | — | 100 | | | | | | |
| g1, F2 | — | | | | | | sine | … |
| 1..3 (channels) | — | 100 | | | | | | |
| F1 | ⚠ missing | Purpel | | | | | | |

`kind` is computed in the web payload: `Preset` → the preset's `kind` (or `null` if untyped, or `missing`); `Level` on a bare target → `Intensity`; anything else → `null`.

---

## 3. Preset store

```json
"Blue": { "kind": "Color", "params": { "Red": 0, "Green": 0, "Blue": 100 } },
"Test": { "params": { "Dimmer": 100, "Iris": 50 } }
```
```rust
enum PresetKind { Intensity, Color, Position, Beam, Other }
struct Preset { #[serde(default, skip_serializing_if = "Option::is_none")] kind: Option<PresetKind>, params: HashMap<String, f32> }
```

- The field is **`kind`** (not `type`), for consistency with Rust.
- **One global, case-insensitive namespace.** Accepted. Keys are indexed lowercase at load; the original spelling is kept for display and save.
- **`PresetKind` is an enum with `Other`.**
- **Units unchanged** (percent, ×2.55 at apply time).

### Lookup cost (your question about a fast reference id)

Not needed now. Preset (and target) lookups happen only at **activation** (`go`, step advance, a CLI line), not per frame. Once activated, `LiveWorkspace` and the `EffectEngine` work with `ParamId`s and resolved values, so per-tick work never touches names. Thousands of commands at one activation means thousands of hash lookups, which takes microseconds.

The real costs today are elsewhere, and the migration removes them:
- `activate_flat_commands_into` **deep-clones the whole `PresetStore` on every activation** ([processor.rs L1151](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/processor.rs#L1151)).
- `handle_command` uses **linear case-insensitive scans** over each category.

Interning to a `PresetId` can come later if profiling shows a need.

### Edit / delete semantics (execution-time resolution)

Commands store the preset **name**, and values are resolved when the command is activated.

| Event | Cues (stored/displayed) | Live output |
|---|---|---|
| **Preset edited** | Nothing to reload: the display looks up the current values and kind by name | Active entries keep the values they were activated with; the next activation (`go`, step, re-fire) uses the new values. *(Proposed; "refresh live on preset edit" can come later.)* |
| **Preset deleted** | Commands keep `Preset("Red")`; the UI flags them as missing | Activation skips that command with a warning; other commands in the cue still run (like A15) |
| **Preset re-created** with the same name | References heal automatically | Next activation uses it |
| **Preset renamed** | Same as delete + create; references break unless a future rename command updates the cues too | — |

There is no preset edit/delete command today (file only), so a "refuse to delete a preset still in use" rule can be decided when that UI or command exists.

---

## 4. Follow-up decisions (all agreed)

| # | Question | Decision |
|---|---|---|
| Q1 | Preset on a target with params (`f1.green@Red`) | Apply only the listed params from the preset (here Green = 0) |
| Q2 | Effect on a mixed channel + fixture line (`1,f2@fx(...)`) | Split into two independent effect instances. This becomes irrelevant as input moves from the CLI to the web UI and other triggers |
| Q3 | Live refresh when a preset is edited | Not now (next activation picks it up) |
| Q4 | Kind shown for `Effect` and explicit-param rows | `null` (UI shows "—"); the effect name goes in the Effect column |

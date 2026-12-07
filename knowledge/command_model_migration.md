# Command Model Migration Plan

> Status: **implemented (M0–M4 complete).**
> Design and decisions: [command_model.md](command_model.md). **Do not change anything decided there.**
> Each step must leave `cargo test --offline` green. Run cargo with `BypassSandbox` if the sandbox fails with `os error 650`.

## 0. Assumptions to confirm before starting

| # | Assumption | Why it matters |
|---|---|---|
| A1 | **The web payload shape changes.** `parsed_commands` becomes a list of display rows (§M4) instead of raw serde `Command` JSON. | You're building the svet-i table on top of this payload now. Build against the M4 row shape, not today's JSON. |
| A2 | `config/presets.json` is **converted once** to the new format (part of M1). Old-format files are not read at runtime. | No legacy loader. M0 makes sure an old file is never overwritten, only reported. |
| A3 | Duplicate preset names that differ only in case (`Red` / `red`): **log an error and keep one** (which one is unspecified). | The current file has none. |
| A4 | Removing `SetTempo` removes test `test_l2_set_tempo_updates_timer`. Tempo-by-command returns with G7. | Nothing in the CLI or the config files produces `SetTempo` today. |

---

## M0 — Stop `PresetStore` from overwriting a file it can't parse

- **Change:** in [preset_store.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/preset_store.rs) `load_from_file`, write the defaults **only when the file is missing**. On a parse error, log the error and return an empty store **without writing**.
- **Tests:** PS4, PS5.

## M1 — New preset store format

- **Change:**
  - `enum PresetKind { Intensity, Color, Position, Beam, Other }` (serde names as written).
  - `struct Preset { kind: Option<PresetKind>, params: HashMap<String, f32> }`, with `kind` skipped on save when `None`.
  - `PresetStore` holds the presets by original name, plus a lowercase index; `get(name)` is case-insensitive. On-disk shape: `{ "<Name>": { "kind": "...", "params": {...} } }`.
  - Built-in defaults (written only when the file is missing): the same presets as today, in the new shape.
  - Convert [config/presets.json](file:///c:/Stuff/Apps/_work/2026/rust/svetd/config/presets.json): `intensity`/`color`/`position`/`beam`/`other` → `kind` `Intensity`/`Color`/`Position`/`Beam`/`Other`. 32 presets; there are no name clashes.
  - Temporary adapter: `Fixture::handle_command` looks up by name via `get()` (still the old `Command`), and checks that the kind matches the variant (`SetColor` → `Color`; `SetPosition` → `Position`; `SetLevel` → `Intensity`/`Beam`/`Other`). Behaviour is unchanged.
- **Tests:** PS1–PS3, PS6, PS7. All existing tests stay green.

## M2 — New `Command` model (the big step)

- **command.rs:** replace `Value` and the `Set*`/`StartEffect` variants with `At { target, value: AtValue }` and `Channel { channels, value: ChannelValue }`. Keep `StopEffect`, `IncludeCue`, `ExcludeCue`. Remove `SetTempo`, `SetStrobe`, `Value`.
- **parser.rs** `parse_command`, value resolution order:
  1. `fx(...)` → `Effect`
  2. saved effect name → `Effect` (**effects win over presets**)
  3. number / `full` / `N%` → `Level` (same `%`, `!` and `full` handling as today)
  4. anything else → `Preset(name)` with the name as typed. The parser does **not** read the preset store.
  - **Splitting the target:** split the parsed target into its channel part and its fixture/group part. The channel part becomes `Channel` (Level/Effect only; a `Preset` value → **error for the whole line**). The fixture/group part becomes `At` (`Fixtures`/`Groups`/`Mixed` without channels, or `WithParameters`). Both commands share the line's timing.
  - Channels with params (`1.green@…`) → error.
  - D7 (timing on effects is an error) still applies to both kinds.
  - `last_target` behaviour is unchanged (it still stores the full mixed target and is split on every use).
- **fixture.rs:** replace `handle_command` with `resolve_at(&self, value: &AtValue, params: Option<&[String]>, presets: &PresetStore) -> Vec<(Arc<FloatParam>, f32)>`:
  - `Level(n)`: `params` given → each listed param = n; otherwise `Dimmer` = n.
  - `Preset(name)`: `presets.get(name)` → each preset param ×2.55, filtered to `params` when given (Q1). Missing preset → empty result plus a `warn!` once per activation.
  - Remove the hardcoded colour fallback (P9). Keep `Fixture.presets` untouched (G8).
- **processor.rs:**
  - `resolve_cmd_targets`: `At` → fixtures (+ param filter for `WithParameters`); `Channel` → raw params.
  - `collect_covered_state` and `activate_flat_commands_into`: one arm for `At{Level|Preset}`, one for `Channel{Level}`, and the existing effect arm reached by both `At{Effect}` and `Channel{Effect}`. Delete the `SetTempo` arm.
  - Remove the per-activation **deep clone** of `PresetStore` (L1151): clone the `Arc`, take a read guard, and drop it before calling `&mut self` methods (or collect the resolved pairs first).
- **effect_store.rs L37:** match `At{value: Effect(spec)}` / `Channel{value: Effect(spec)}`.
- **Test rig:** seed the preset store with `Red`, `Green`, `Blue`, `White` (old fallback values: Red = R100, Green = G100, Blue = B100, White = all 100, others 0) so the existing colour tests keep their expected values.
- **Tests:** CP1–CP14, CX1–CX11; update existing tests (§Existing tests).

## M3 — Web payload rows

- **Change:** pass `preset_store` into `start_web_server`. Replace `"parsed_commands": cue.parsed_commands` with `"rows": command_rows(&cue.parsed_commands, &presets)`. Keep `"commands"` (the strings) unchanged.
- `command_rows` is a pure function (unit-testable) in web.rs or a small `src/input/display.rs`. One row per command:
  ```json
  { "target": "F1, F2", "kind": "Color" | "Intensity" | ... | null, "missing": false,
    "value": "Red" | 50 | null, "delay": null, "in": "2s", "hold": null, "out": "2s",
    "effect": null | "cycle", "effect_params": null | {...},
    "op": "at" | "channel" | "include" | "exclude" | "stop_effect" }
  ```
  - `kind`: `Preset` → the preset's kind (`null` if untyped); `Level` on a bare `At` target → `"Intensity"`; otherwise `null` (Q4).
  - `missing: true` when a `Preset` name isn't found.
  - Times use the same formatting as `TimingSpec::format_cli_suffix` (e.g. `"2s"`, `"4b"`).
  - `target` is formatted like the CLI (`F1, F2`, `gTop`, `1..3`, `F1.Green`).
- **Tests:** W1–W5.

## M4 — Clean-up and docs

- Remove orphans left by M2 (unused imports, `Value` references in comments).
- Update [general_backlog.md](general_backlog.md) G5 if `SetStrobe` references remain; mark P1–P3, P5, P7, P9, P10 as done in command_model.md.

---

## Test specifications

Fixtures in `TestRig`: `F1` at 1..=3 (Red/Green/Blue + virtual Dimmer), `F2` at 4..=6, `F3` (physical dimmer) at 104..=107. Values are 0–255 unless noted.

### Preset store (`store::preset_store` unit tests)

| ID | Setup | Expect |
|---|---|---|
| PS1 | Load JSON with `Blue {kind: Color, params {Red 0, Green 0, Blue 100}}` and `Test {params {Dimmer 100, Iris 50}}` | `get("Blue").kind == Some(Color)`; `get("Test").kind == None`; params intact |
| PS2 | Same store | `get("blue")`, `get("BLUE")`, `get("Blue")` all return the same preset; `get("nope")` is `None` |
| PS3 | JSON with `Red` and `red` | Load succeeds; exactly one of them is reachable via `get("red")` |
| PS4 | Temp file with invalid JSON (or the old format) | `load_from_file` returns an empty store; **the file's bytes are unchanged** |
| PS5 | Path to a missing file | Defaults returned and written in the new format; reloading gives the same presets |
| PS6 | Load the converted `config/presets.json` | 32 presets; `Orange` → Color, `Left` → Position, `Flood` → Beam, `LampOn` → Other, `Gobo 1` reachable |
| PS7 | Save then reload a store with mixed-case names and an untyped preset | Names keep their original case; no `"kind"` key for the untyped preset; round trip is equal |

### Parser (`input::parser` unit tests, empty `ParserState` unless noted)

| ID | Input | Expect |
|---|---|---|
| CP1 | `f1@50` | `[At{Fixtures[F1], Level(50)}]` |
| CP2 | `f1@full`; `f1@50%` | `Level(255)`; `Level(127.5)` |
| CP3 | `f1,f2@Red` | `At{Fixtures[F1,F2], Preset("Red")}` (name as typed) |
| CP4 | `f1@orange` | `Preset("orange")` (no longer a level, fixes P1) |
| CP5 | `gTop,f2@Blue` | one `At` with a `Mixed(Groups, Fixtures)` target |
| CP6 | `1..3@100` | `[Channel{[1,2,3], Level(100)}]` |
| CP7 | `1,f2@50/2s` | two commands: `Channel{[1], Level 50}` and `At{[F2], Level 50}`, both with `in = 2s` |
| CP8 | `1@Red`; `1,f2@Red` | `Err` (whole line) |
| CP9 | `f1@fx(cycle,0,255,1s)`; `1@fx(cycle,0,255,1s)` | `At{Effect}`; `Channel{Effect}` |
| CP10 | `saved_effects` has `Red` → spec; parse `f1@Red` | `At{Effect}` (effects win over presets) |
| CP11 | `f1.green@100` | `At{WithParameters(F1, [Green]), Level(100)}` |
| CP12 | `1.green@100` | `Err` |
| CP13 | `f1@fx(...)/2s`; `1@fx(...)/2s` | `Err` (D7 unchanged) |
| CP14 | `1,f2` then `@50` | last target reused and split again → `Channel` + `At` |

Existing parser tests: `test_parser_semantic_and_fx_with_slashes` (expects `SetColor`) is rewritten to expect `At{Preset("red")}`; the others keep their assertions with new variant names.

### Processor (`engine::processor` tests via `TestRig`)

| ID | Steps | Expect |
|---|---|---|
| CX1 | Seed `Orange {Color: R100 G25 B0}`; `f1@Orange`; step | F1 Red 255, Green ≈ 63.75, Blue 0 (P1 fixed) |
| CX2 | Seed `Left {Position: Pan 100, Tilt 50}`; `f1@Left` | No change and no panic (F1 has no Pan/Tilt) |
| CX3 | Seed untyped `Test {Dimmer 100, Iris 50}`; `f3@Test` | F3 Dimmer 255; missing Iris ignored |
| CX4 | Cue with `f1@Missing`, `f2@50`; `go` | F1 unchanged; F2 Dimmer 50 |
| CX5 | `1@50` | ch 1 = 50 (raw); `test_a1_raw_channels_do_not_hide_fixtures` still passes |
| CX6 | `1,f2@50` | ch 1 = 50 and F2 Dimmer = 50 from the same origin |
| CX7 | Cue `f1@Red`; `go`; change preset `Red` to blue values in the store; step | F1 still red (Q3). `stop`, `go` again → F1 blue |
| CX8 | Cue `f1@Red`; remove `Red` from the store; `go` | F1 unchanged, no panic; cue still has `Preset("Red")` |
| CX9 | `f1@Blue`; then `f1.green@White` | F1 Green 255; Red/Blue unchanged from Blue (0, 255) (Q1) |
| CX10 | Seed `DimFull { Intensity: Dimmer 100 }`; `f3@DimFull/2s`; step 1s, 2s | F3 Dimmer eased halfway (~127) at 1s, 255 at 2s (easing applies to presets; *corrected: colour params are non-easeable*) |
| CX11 | Add group `gTop` = [F1] to the rig's group store; `gTop,f2@fx(cycle,0,255,1s)` | exactly **one** timed-effect entry covering F1 and F2 Dimmer |

### Web rows (`command_rows` unit tests)

| ID | Commands | Expect |
|---|---|---|
| W1 | `f1,f2@Red//2s//2s` with `Red` kind Color | `{target "F1, F2", kind "Color", value "Red", in "2s", out "2s", effect null, op "at"}` (4-slot syntax for empty delay/hold) |
| W2 | `f3@50` | `kind "Intensity"`, `value 50` |
| W3 | `f1.green@100` | `target "F1.Green"`, `kind null` |
| W4 | `f1@Purpel` (missing) | `kind null`, `missing true`, `value "Purpel"` |
| W5 | `1..3@fx(cycle,0,255,1s)` | `op "channel"`, `value null`, `effect "cycle"`, `effect_params` present |

### Existing tests to update or remove

| Test | Action |
|---|---|
| `test_l2_set_tempo_updates_timer` | **Remove** (A4; returns with G7) |
| Tests that build `Command::SetTempo` (`q_tempo`, ~L3748) | Remove with L2 |
| Tests matching `Command::StartEffect` (~L3724, L3741), `effect_store.rs` L37 | Match `At{value: AtValue::Effect(..)}` |
| Colour tests using `f1@red`, `f2@red`, `f3@red`, `f1@blue` (L11, B4, K1, q302, …) | No change in expectations; they pass because the rig seeds presets (M2) |
| `test_parser_semantic_and_fx_with_slashes` | Expect `At{Preset("red")}` |

**Done when:** all new tests pass, all existing tests pass except the ones removed above, and there are no new warnings in touched files.

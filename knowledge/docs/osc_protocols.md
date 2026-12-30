# OSC Input Protocol & Mapping Reference

SvetD runs a data-driven UDP OSC listener managed by `OscManager` (`src/input/osc/`: `config.rs`, `mapper.rs`, `manager.rs`) and configured in `config/osc.json`. Incoming OSC messages route through the exact same `InputCommand` and `SyncTarget` pipeline as the WebSocket/Socket.IO interface (see [socket_protocol.md](socket_protocol.md)).

---

## 1. Configuration & Runtime Lifecycle

- **Config path:** `settings.osc.config` (default `"config/osc.json"`). If the file is missing, OSC cleanly starts disabled.
- **Single UDP listener:** Configured by top-level `enabled` (default `true` when present), `bind` (default `"0.0.0.0"`), and `port` (default `8001`).
- **Runtime CLI commands:**
  - `osc status` — show listener state, bound address, mapping/rule counts, and any bind error.
  - `osc reload` — reload `config/osc.json` and restart the UDP listener cleanly (if the new file is invalid, the active listener stays running).
- **Packet & argument handling:**
  - Supports single OSC messages and recursive **OSC bundles**.
  - Coerces `Float`, `Double`, `Int`, `Long`, and `Bool` (`true → 1.0`, `false → 0.0`).
  - Missing arguments and non-finite floats (`NaN`, `Inf`) are safely ignored without panicking.
- **Rule evaluation order:** Named `mappings` (`{ id, enabled, rules }`) are evaluated in file order; the **first matching rule wins per `arg` index**, allowing multiple rules on the same address to read different arguments (e.g. `arg: 0` and `arg: 1`).
- **Outbound OSC:** Not currently implemented (deferred to `G11`; use Socket.IO in [socket_protocol.md](socket_protocol.md) for live feedback and touch surfaces).

---

## 2. Rule Schema & Action Kinds (`config/osc.json`)

Each rule matches an OSC address `pattern` and executes one of four `kind` actions:

- **Pattern syntax:** Must start with `/`. Literal segments match **case-insensitively**. Capture segments take the form `{var}` (one segment each; `[A-Za-z0-9_]+`, unique per rule) and are interpolated into template fields.
- **Optional scaling & trigger fields:**
  - `arg` (default `0`) — 0-based OSC argument index.
  - `in_range: [lo, hi]` & `out_range: [lo, hi]` — linear rescale clamped to `[0.0, 1.0]` on input (or raw passthrough when both are omitted).
  - `threshold` (default `0.5`) — press threshold used by `kind: "button"`.

| `kind` | Required Fields | Internal Event | Routing |
| :--- | :--- | :--- | :--- |
| `"direct"` | `target` (template) | `InputCommand::Direct` | Interpolates to a canonical `SyncTarget` path (`/PB/{id}/{Action}`, `/Exec/{id}`, `/Global/{name}`). Identical to Socket.IO `"input"`. |
| `"grid"` | `grid`, `page`, `row`, `col` (1-based) | `InputCommand::Grid` | Dynamically resolves against `LayoutStore` (hot-reloads with `load layouts`). `grid: "executors"` routes today and emits canonical `/Exec/<id>`. Other `LayoutCategory` values are accepted structurally for future use. |
| `"level"` | `target` (template) | `InputCommand::SetLevel` | Clamped `0.0..=1.0`, routed through Tier-2 `config/show/bindings.json` `levels`. |
| `"button"` | `target` (template) | `InputCommand::SetButton` | `pressed = scaled >= threshold`, routed through Tier-2 `config/show/bindings.json` `buttons`. |

---

## 3. Bundled Native `/SV/*` Mapping (`id: "svet"`)

Native mapping for TouchOSC and custom OSC controllers, matching SvetD's canonical `SyncTarget` paths directly:

| OSC Pattern | Action / Target | Value Scale & Behavior |
| :--- | :--- | :--- |
| `/SV/PB/{id}/Level` | `direct` → `/PB/{id}/Level` | `0.0..=1.0` fader position (maps internal `pb.<id>` to `0..100`% and `pb.<id>.value` to `min..max`). |
| `/SV/PB/{id}/{action}` | `direct` → `/PB/{id}/{action}` | Actions: `Flash`, `Go`, `Stop`, `Pause`, `Next`, `Prev` (`>= 0.5` press, `< 0.5` release). |
| `/SV/Exec/{id}` | `direct` → `/Exec/{id}` | `>= 0.5` press, `< 0.5` release. Includes system executor `/SV/Exec/dbo`. |
| `/SV/Global/{name}` | `direct` → `/Global/{name}` | Built-ins: `master` (`0.0..=1.0`), `tempo` (`20..=300` BPM), `tap` (`>= 0.5` triggers beat-aligned Tap Tempo), `quantize` (beat grid float; `0.0` = `off`). Also accepts user globals from `config/show/globals.json` (unknown names warn and are ignored). |

---

## 4. Bundled LightShark `/LS/*` Mapping (`id: "lightshark"`)

Compatibility mapping for LightShark OSC controllers. All `/LS/*` naming stays strictly inside `config/osc.json` — no `ls.*` internal identifiers exist in SvetD.

| OSC Pattern | Kind & Target | Scaling & Notes |
| :--- | :--- | :--- |
| `/LS/Level/PB/{id}` | `direct` → `/PB/{id}/Level` | `in_range: [0.0, 255.0]`, `out_range: [0.0, 1.0]`. Placed before `{action}` rule so it takes precedence. |
| `/LS/Level/GrandMaster` | `direct` → `/Global/master` | `in_range: [0.0, 255.0]`, `out_range: [0.0, 1.0]`. |
| `/LS/DBO` | `direct` → `/Exec/dbo` | Drives the non-deletable `"dbo"` system executor (`>= 0.5` press, `< 0.5` release). |
| `/LS/{action}/PB/{id}` | `direct` → `/PB/{id}/{action}` | Supports `Go`, `Pause`, `Next`, `Prev`, `Stop`, and `Flash` (`Select` is ignored cleanly). |
| `/LS/Executor/{page}/{col}/{row}` | `grid` (`grid: "executors"`) | Swaps LightShark's `{col}/{row}` into SvetD's `page`/`row`/`col` (1-based) and resolves against `config/show/layouts/`. |

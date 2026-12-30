# Socket.IO & HTTP Console Protocol

SvetD exposes an Axum HTTP + Socket.IO (`socketioxide`) server (`src/input/web.rs`) for web clients such as `svet-i`. It shares the exact same `InputCommand` / `SyncTarget` routing pipeline as OSC (see [osc_protocols.md](osc_protocols.md)) and accepts CLI lines over HTTP (see [parser_syntax.md](parser_syntax.md)).

---

## 1. Transport & HTTP Console

- **Bind address:** `settings.web.bind_address` (default `"0.0.0.0:8080"`), permissive CORS enabled.
- **Socket.IO namespace:** Single default namespace `/`.
- **HTTP `POST /console`:** Executes a CLI command line through `parse_command_line`.
  - Request JSON: `{ "form": { "command": "<cli line>" } }`
  - Response: `"OK"` (HTTP 200). Parse errors are logged and emitted to Socket.IO clients via `"warn"`.
  - CLI-only daemon commands (`quit`, `exit`) are rejected on `/console`.

---

## 2. Client → Server Socket.IO Events

### `"input"`

Sends a direct transient control trigger using a canonical `SyncTarget` path:

```json
{ "path": "/PB/1/Level", "value": 0.5 }
```

- `value` is optional and defaults to `0.0`.
- `path` **must start with `/`**; prefixes and action names match case-insensitively. Legacy paths without a leading `/` (e.g. `PB/Level/1`, `Exec/1/1/1`, `DBO`, `/DBO`) are rejected.

| Path | Value Scale & Behavior |
| :--- | :--- |
| `/PB/<id>/Level` | `0.0..=1.0` fader position (maps internal `pb.<id>` to `0..100`% and `pb.<id>.value` to `min..max`). |
| `/PB/<id>/{Flash\|Go\|Stop\|Pause\|Next\|Prev}` | `>= 0.5` press, `< 0.5` release. |
| `/Exec/<id>` | `>= 0.5` press, `< 0.5` release. Includes system executor `/Exec/dbo`. |
| `/Global/master` | `0.0..=1.0` Grand Master intensity scaler. |
| `/Global/tempo` | Tempo in BPM (clamped `20..=300`). |
| `/Global/tap` | `>= 0.5` triggers beat-aligned Tap Tempo (`>= 4` taps required to commit). |
| `/Global/quantize` | Beat quantization grid float (`0.0` = `off`, `0.5` = `1:2b`, `1.0` = `1b`, `2.0` = `2b`, `4.0` = `4b`, etc.). |
| `/Global/<name>` | User-defined global from `config/show/globals.json` (clamped to `min`/`max`; unknown names warn and are ignored). |

- **Echo prevention:** The sender's `socket.id` is stored in `InputTriggerSource::WebSocket(Some(sid))` so `"sync"` broadcasts exclude the originating client — **except** committed `/Global/tap`, which emits `/Global/tempo` with `InputTriggerSource::Link` to **all** clients in the `"sync"` room (including the tapper).

### `"subscribe"` & `"unsubscribe"`

Payload is a single room name string:

| Room | Case Sensitivity | Purpose |
| :--- | :--- | :--- |
| `"sync"` | Case-insensitive | Join/leave live `"sync"` event broadcasts. |
| `"dmx:<u1>"` | Lowercase `dmx:` + 1-based universe (`1..=universe_count`, e.g. `"dmx:1"`..`"dmx:4"`) | Join/leave binary 512-byte `"dmx"` frame updates for that universe. Subscribing immediately sends a snapshot frame. |

- Unknown room names and out-of-range universes are ignored with a warning.
- Duplicate subscribes/unsubscribes per socket are reference-counted idempotently, and all subscriptions are cleaned up automatically on disconnect.
- When no client is subscribed to a universe, the server skips DMX lock/allocation/emit work for it completely.

---

## 3. Server → Client Socket.IO Events

### `"init"`

Sent automatically to each newly connected client, and broadcast to all clients on `EngineEvent::ShowReloaded` (after `load ...` or persisted `/...=...` store edits).

```json
{
  "setup": {
    "fixtures": {},
    "groups": {},
    "cues": {},
    "cuelists": {},
    "presets": {},
    "effects": {},
    "playbacks": {},
    "executors": {},
    "globals": {},
    "universes": [1, 2, 3, 4]
  },
  "profiles": {},
  "layouts": {},
  "state": {
    "cues": {},
    "cuelists": {},
    "pgm": { "commands": [], "rows": [] },
    "quantize": "off"
  },
  "midi": [],
  "outputs": []
}
```

- `setup.fixtures.<id>` includes `ignore_grand_master`.
- `setup.executors.<id>` includes `system: true` on the non-deletable `"dbo"` executor.
- `setup.universes` is 1-based (`[1..=N]`).

### `"live"`

Broadcast on cue, cue list, and step lifecycle transitions (`state`: `"inactive" | "activating" | "active" | "releasing"`):

```json
{ "kind": "cue",     "id": "1", "state": "active" }
{ "kind": "cuelist", "id": "6", "state": "active", "step": 0 }
{ "kind": "step",    "list": "6", "index": 0, "cue": "1", "state": "activating" }
```

- `step` and `index` are 0-based (matching `state.cuelists`).

### `"pgm"`

Broadcast whenever Programmer contents change:

```json
{
  "commands": ["f1..4@full"],
  "rows": []
}
```

### `"sync"` *(room `"sync"` only)*

Broadcast when any input source (WebSocket, OSC, MIDI, CLI `//...`, or Ableton Link) updates a canonical `SyncTarget`:

```json
{ "path": "/PB/1/Level", "value": 0.5 }
```

### `"dmx"` *(room `"dmx:<u1>"` only)*

- Bare 512-byte binary payload (`Bytes`), emitted on subscribe (initial snapshot) and roughly every `33 ms` (~30 Hz) **only when the frame bytes have changed**.
- Intended for inspecting one universe tab at a time (each room emits the same `"dmx"` event name).

### `"warn"` & `"info"`

Plain string messages emitted for command/parser warnings (e.g. from `POST /console` or engine operations) and informational notifications.

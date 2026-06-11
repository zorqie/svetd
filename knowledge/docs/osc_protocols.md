# OSC Communication Protocol

SvetD includes a UDP listener thread (`src/input/osc.rs`) that accepts Open Sound Control (OSC) packets to trigger manual controls, playbacks, faders, and flash buttons.

---

## 1. Supported OSC Address Patterns

All accepted OSC messages are prefixed with `/LS/`.

| OSC Address | Arguments | Command Decoded | Description |
| :--- | :--- | :--- | :--- |
| `/LS/DBO` | `Float` (1.0 = On, 0.0 = Off) | `OscCommand::On` / `Off` | Dead Black Out master toggle. |
| `/LS/Level/<Target>` | `Float` (level 0.0 to 1.0) | `OscCommand::At` | Sets the level of `<Target>` directly. |
| `/LS/PB/Level/<Num>` | `Float` (level 0.0 to 1.0) | `OscCommand::At` (target: `PB<Num>`) | Sets the virtual fader level of playback fader `<Num>`. |
| `/LS/PB/Flash/<Num>` | `Float` (1.0 = Press, 0.0 = Release) | `OscCommand::On` / `Off` (target: `PB<Num>`) | Triggers the Flash button action of playback `<Num>`. |
| `/LS/Exec/<Page>/<Col>/<Row>` | `Float` (1.0 = Press, 0.0 = Release) | `OscCommand::On` / `Off` (target: `Exec <Page>.<Col>.<Row>`) | Triggers action/flash for executor on `<Page>` at column/row indices. |

---

## 2. Parameter Mapping Behavior

* **Level Translation:** Incoming level float values `0.0..=1.0` are mapped to `0.0..=255.0` parameters inside the `PLAYBACKS` and global parameter registries.
* **Command Routing:** Decoded OSC commands are routed into the system command channel in `src/engine/mod.rs` where they update playback fader states and execute boundary-crossing trigger actions.

# Chamsys MagicQ Architecture Analysis for Svetd

This document outlines the core concepts of the Chamsys MagicQ lighting control system, categorizing them into ideas we should emulate in `svetd` and `svet-i`, areas where we can improve upon MagicQ's design, and features we will intentionally omit.

## 1. Core Concepts to Emulate (The Engine Core)

The architectural foundation of MagicQ is highly robust for live and programmed lighting control. We should map these directly into `svetd`'s rust architecture.

*   **The Programmer:** 
    *   **Concept:** A high-priority temporary workspace where the user selects fixtures and modifies attributes manually. Its state can be stored entirely as a new Cue, or partially as a specific Palette type (e.g., storing only color values, or only position values).
    *   **Implementation in `svetd`:** The command parser targets the Programmer, which acts as a temporary "Cue" with the highest priority in the system (255). 
        *   **Priority vs. LTP:** While LTP means the most recently received value wins among equal priorities, the Programmer operates on absolute *Priority*. If a cue is running, Programmer values completely override it (no matter when the cue was triggered). 
        *   **Channel vs. Parameter Priority:** Within the Programmer's priority, explicitly setting a raw DMX channel overrides setting a broader fixture parameter (like color or position).
        *   We need commands to clear the Programmer and a command to save the Programmer's state into a Cue or Palette (saving a Programmer to a Cue changes its priority to the default 50).
*   **Playbacks, Cue Stacks & Executors:**
    *   **Concept:** Playbacks are the execution units (faders/buttons) that run Cue Stacks (sequences of Cues).
    *   **Implementation in `svetd`:** 
        *   **Playbacks:** (`param/playback.rs`) Keeps the state of its associated CueList and contains trigger instructions (e.g., "if level > min -> activate"). They respond to OSC commands (influenced by LightShark).
        *   **Executors:** Simpler than Playbacks. They act as on/off switches for a CueList (momentary or latching) with configurable priority. They can handle events like "On -> activate next Cue in CueList".
        *   **Priority Cascading:** A `Cue` has a default priority of 50. If executed inside a `CueList` that has a defined priority, it inherits the `CueList` priority. If the `CueList` is executed by a `Playback` or `Executor`, it inherits the `Playback` priority. Only higher priority (or equal priority via LTP) commands will affect the output.

## 1.5 Workspaces (State Management)

The engine should conceptually separate state into three workspaces:
1.  **Live:** Keeps track of active Cues, CueLists, Playbacks, and Executors that are currently affecting the output. It knows whether a command was issued directly or as part of a Cue.
2.  **Programmer:** A special staging workspace. It collects commands from the CLI and "Included" cues. Everything in the Programmer is flattened and injected into the Live workspace as a single top-priority Cue named `"PGM"` (Priority 255). When the Programmer is cleared, `"PGM"` is removed from Live, and output falls back to the active playbacks.
3.  **Blind:** Identical to the Programmer, but its exported `"PGM"` equivalent does *not* affect output. Used to stage looks in the background before committing them to Live.

## 1.6 Cue Nesting & The Programmer Hierarchy

To support manual editing and modularity, `cues.json` allows "Cue of Cues" (nesting). To maintain performance and predictability, the following rules apply:

*   **Top Container Wins:** When flattening nested cues, if there is a parameter conflict, the parent container overrides the child. (e.g., If `q_parent` sets Pan=100 and includes `q_child` which sets Pan=50, the result is Pan=100).
*   **Origin Tracking:** When a nested cue is "Included" (added) into the Programmer, it is flattened, but all its parameters are tagged with the origin of the top-level parent. This allows `sub q_parent` to instantly remove all associated parameters from the Programmer.
*   **CLI Priority:** Direct user commands (e.g., `f1..10@Red`) are added to the Programmer under the special origin `"CLI"`. Within the Programmer, `"CLI"` has a higher internal priority than any Included cues.
*   **Immutability of CLI:** You cannot `sub CLI`. You can only overwrite parameters with new CLI commands, or use `clear` to empty the entire Programmer workspace.
*   **Cues and Tracking:**
    *   **Concept:** Cues store levels and fade times. Tracking means only changed values are recorded, and values persist until explicitly changed.
    *   **Implementation in `svetd`:** Cues should store sparse data (only the attributes that change). We need a resolution engine that calculates the current state by looking backwards through the active cue stack to find the last known value for an attribute.
*   **Palettes (Presets):**
    *   **Concept:** Reusable references (e.g., "Purple", "Drums Position"). When a Cue uses a Palette, updating the Palette updates all Cues referencing it.
    *   **Implementation in `svetd`:** A multi-level referencing system:
        *   Cues reference Palettes (e.g., "Purple").
        *   Palettes reference Presets (e.g., `R:50%, G:0%, B:80%`).
        *   Presets can be overridden by *Fixture Presets* (e.g., `R:51%, G:0%, B:79%` for a specific fixture that needs color/position adjustment).
        *   Finally, Presets are rendered into 8- or 16-bit DMX values.
        *   *Important:* The engine must implement smooth fades between Palette values.
*   **FX Engine:**
    *   **Concept:** Mathematical waveforms (Sine, Cosine, PWM) applied over base values, defined by Size, Speed, and Spread/Offset across fixtures.
    *   **Implementation in `svetd`:** The current `effects.rs` implementation provides the foundation. FX must be calculated dynamically per-frame and layered with base values. *This is one of the most complex components and is our primary focus for development.*

## 2. Areas for Improvement (Modern Protocols & API)

MagicQ is a traditional monolithic console software. `svetd` (daemon) and `svet-i` (interface) have the advantage of being decoupled.

*   **First-Class Open Protocols:**
    *   Instead of bolting on OSC or MIDI as an afterthought, `svetd` should treat these as native input streams. 
    *   **OSC:** Full bidirectional OSC tree (e.g., `/playback/1/go`, `/programmer/fixture/1/dimmer`).
    *   **MIDI:** Flexible MIDI mapping for physical controllers (encoders, faders, note-on triggers).
*   **WebSocket Native:**
    *   `svet-i` communicates with `svetd` entirely over WebSockets. This allows multiple frontends (a tablet, a laptop, a mobile phone) to connect simultaneously, staying perfectly in sync because the state lives entirely in `svetd`.
*   **Headless by Design:**
    *   The engine (`svetd`) does not care about the UI. It receives commands, calculates DMX frames at 44Hz, and outputs them. This makes it incredibly lightweight compared to MagicQ.

## 3. Areas to Intentionally Ignore (Scope Reduction)

To keep the project lean and focused, we will explicitly NOT build the following MagicQ features:

*   **Integrated Visualization:** No built-in 3D visualizer (like MagicVis). Users can use external visualizers via Art-Net/sACN if needed.
*   **Media Server Capabilities:** No video playback or pixel mapping (MagicHD). Focus strictly on DMX/fixture control.
*   **Advanced Fixture Controls & RDM:** Ignore RDM feedback, complex fixture macros (lamp on/off sequences), and intricate matrix/pixel mapping tools unless absolutely necessary later.
*   **Window Management & Monolithic GUI:** `svet-i` will be a modern, responsive web app (Inferno/Qwik/React), avoiding the complex, multi-window, fixed-layout paradigm of MagicQ.
*   **Legacy Protocols:** Ignore older proprietary protocols. Stick to standard Art-Net, sACN, and raw DMX (via USB interfaces if needed).

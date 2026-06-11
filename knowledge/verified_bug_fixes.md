# SvetD Verified Bug Fixes & Modifications

This document tracks all verified bug fixes, modifications, and changes applied to the `svetd` codebase.

---

## 1. Double-Modulation Bug
- **Issue:** When a parameter had a modulation method active (e.g. an active effect modulating the level), `FloatParam::load()` applied the modulated FX value to the base value *twice*, leading to incorrect, elevated levels.
- **Fix Location:** [`src/param/mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/mod.rs)
- **Details:** Modified the `load()` method to return the pre-computed/modulated value `fx_val` directly when `fx_method != 0`.

---

## 2. Group Selection Discrepancy
- **Issue:** Selecting groups using the `"g"` prefix (e.g., `gTop`) failed to match the group name `"Top"` case-insensitively in target resolution, preventing group-level parameter modifications.
- **Fix Location:** [`src/engine/mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs)
- **Details:** Updated `resolve_target` under the `Target::Groups` variant to strip the `"g"` prefix case-insensitively when resolving group names and IDs against the group store.

---

## 3. Exclude Cue Support (Sub Cue)
- **Issue:** Cues lacked the ability to selectively exclude other cues dynamically from their list of raw commands.
- **Fix Location:**
  - [`src/engine/command.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/command.rs): Added `ExcludeCue { cue: String }` variant to the `Command` enum.
  - [`src/input/parser.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/parser.rs): Parsed `sub q` inside cues.
  - [`src/engine/mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs): Handled `Command::ExcludeCue` in the resolution queue to remove the targeted cue's tracking origin from the active workspace and the effect engine.

---

## 4. Playback Dimmer Scaling & Real-time Triggers
- **Issue:** Playbacks (faders) were only able to trigger cue lists statically without dynamically scaling dimmer intensities or triggering actions on boundary transitions (like hitting 100% or dropping from it).
- **Fix Locations:**
  - [`src/param/playback.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/param/playback.rs): Added triggers for maximum levels (`at_max`, `below_max`). Removed `Clone` to support atomic `last_fader_level` state tracking.
  - [`src/store/playback_store.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/store/playback_store.rs): Added serialization support for `at_max` and `below_max` fields to `PlaybackConfig`.
  - [`src/engine/command.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/command.rs): Added `playback: Option<String>` metadata field to `StartCueList`, `StopCueList`, and `AddCue` variants of `SystemCommand`.
  - [`src/input/parser.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/input/parser.rs): Initialized `playback` metadata as `None` for all parser commands.
  - [`src/engine/playback.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/playback.rs): Propagated `playback_name` from playbacks to active cue list tickers and triggered cues.
  - [`src/engine/mod.rs`](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs): 
    - Destructured and routed `playback` metadata inside the command loop.
    - Added automatic fader scaling logic that dynamically registers a `Follow` effect in the `EffectEngine` for any target param named `"Dimmer"` that has a `Playback` origin.
    - Updated command resolution queue and `IncludeCue`/`ExcludeCue` statements to support nested playback origin boundaries.

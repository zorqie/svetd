# SvetD Parser Syntax & CLI Grammar Reference

This document maps out the string grammar rules accepted by the parser (`src/input/parser.rs`), how command targets are resolved, and command syntax examples.

---

## 1. Grammatical Categories & Targets

Every command string operates on a resolved **Target** and applies a value or a state action.

### Target Types
- **Fixtures (f prefix):** Specified by ranges or list sequences. Comma-separated lists and ranges can be combined.
  - `f1` -> Single fixture ID 1.
  - `f1..10` -> Inclusive range of fixture IDs 1 to 10.
  - `f1..10,f15` -> Combined range and list of fixtures.
- **Groups (g prefix):** Specified by a name string.
  - `gTop` / `gwash` -> Resolves to a matched Group ID from the group store (stripped of the `"g"` prefix case-insensitively).
- **Channels (prefix-less):** Direct raw DMX address manipulation. Channels are designated by raw numbers without any prefix.
  - `1..12` -> Maps directly to DMX channel indices (1-indexed).
  - `1,3,5,7..12,15` -> Comma-separated list of individual channels and ranges.
  - `1..100*3` -> Step selection for every n-th channel. Sets channels 1, 4, 7, 10... (stepping by 3).

---

## 2. Command Grammar Examples

### Parameter & Level Operations
All commands (except SystemCommands) follow the `<target>@<value>` format. Level values can be a numeric float percentage (`0..=100`, which converts to `0..=255`), a raw DMX byte, or a semantic term (`full`).

To modulate specific attributes/parameters of a fixture or group, append the parameter name using dot notation (`.parameter`).

* **Fixture selection and intensity:**
  ```text
  f1..10@full          -> Set fixtures 1 through 10 intensity parameters to 100%
  f5@50                -> Set fixture 5 intensity parameter to 50%
  f1..5,f8@0           -> Set fixtures 1..5 and 8 intensity parameters to 0%
  ```
* **Fixture Parameter assignments (Color/Position/etc.):**
  ```text
  f1..10.color@red     -> Set fixtures 1 through 10 color parameters to Preset "red"
  f2.pan@45            -> Set fixture 2 pan parameter to 45
  ```

---

## 3. Workspace & Playback Controls (System Commands)

These commands perform system-level transitions rather than modulating fixture parameters directly.

* **Cue & CueList Playback:**
  ```text
  go q3            -> Start Cue 3 in the live workspace (uses LTP merge)
  stop q3          -> Stop Cue 3 execution
  add q5           -> Merges Cue 5's parameter definitions into the current cue/programmer
  sub q_red        -> Excludes or subtracts Cue "q_red" parameter definitions
  ```
* **Blind Mode & Previews:**
  ```text
  add q5?          -> Executes the merge operation inside the offline "blind" workspace
  clear blind      -> Clears the blind workspace 
  ```
* **Fader Playback Masters:**
  ```text
  PB3@50           -> Set virtual playback fader 3 master level to 50%
  ```
* **Workspace States:**
  ```text
  clear            -> Clears all parameters from the programmer workspace
  save q_blue      -> Saves the current programmer state as a new cue named "q_blue"
  ```

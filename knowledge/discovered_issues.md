# SvetD Discovered Issues

Log of bugs and omissions discovered during unrelated work.

## Workflow Policy

- **Non-blocking bugs** discovered during unrelated work: log here immediately without expanding the current diff. Address them after the current sprint finishes, and **block starting the next sprint** until every `Open` entry is either **Resolved** or **Deferred** (moving deferred items to the backlog).
- **Blocking bugs** discovered during the current work item: stop immediately, ask for confirmation, and add the fix to the current work item's description/scope before continuing.

---

## Issues

| ID | Status | Found During | Location | Summary |
|---|---|---|---|---|
| DI-001 | Resolved | `B097` | [processor.rs](../src/engine/processor.rs#L461-L550), [store_mut.rs](../src/engine/store_mut.rs#L352-L360) | Propagated `universe_count` into `ParserState` snapshots in `CommandProcessor::set_store_property`, `CommandProcessor::reload`, and `store_mut::apply_cue` (so `/x/...`, `/q/...`, and `load cues` honor the active show's configured universe count). Verified by `test_di001_set_store_property_respects_universe_count`. |
| DI-002 | Resolved | `B099` | [timing.rs](../src/timing.rs#L126-L300) | Extracted external-BPM delta and 50 ms debounce logic into `Timer::observe_external_bpm`, anchored synthetic tap timestamps in the past (`<= now_us`), and split `test_b098_tap_tempo_alignment_window_and_reset` from `test_b098_bidirectional_bpm_detection_debounce_and_no_echo` so unit tests no longer race `rusty_link`'s async commit thread. |

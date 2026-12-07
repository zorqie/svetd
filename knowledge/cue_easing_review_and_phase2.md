# Cue Easing: Open Discussion & Phase 2

> Actionable items: [cue_easing_backlog.md](cue_easing_backlog.md).
> Related discussions: [cue_composition.md](cue_composition.md) (programmer/blind/cue content), [fixture_parameter_model.md](fixture_parameter_model.md) (16-bit, units, multi-function channels).
> Non-cue features: [general_backlog.md](general_backlog.md).

---

## Decided (implementation is in the easing backlog)

| # | Decision | Backlog |
|---|---|---|
| Q1 | Step field renamed **`length`**: time from this step's trigger to the next, any unit. `in`/`out` are independent; a longer `in` is interrupted by the next step. | B013, B015 |
| Q2 | **R2, two layers:** cue overrides commands (cue flag), then step overrides the result (step flag). Flag `false` fills only `None`; flag `true` replaces wherever the higher level has `Some`. | B006 |
| Q3.3 | PB Flash stays instant. | K3 |
| Q3.5 | State-machine durations are literals only; **beat durations follow the live tempo** (revises D5). | B014 |
| Q3.7 | Stepping on long 8-bit fades is accepted. | — |
| O1 | A re-fire takes over by **LTP**, like any same-priority cue. **One live entry plus a list of scheduled entries** per (param, origin). A scheduled entry fires exactly as if activated by the CLI at that moment (LTP order taken at fire time). The visual ease is **always scheduled**, even when start = target. `stop qN` cancels qN's scheduled entries; `clear live`/`clear all` cancel all of them; advance cancels them only with `release_on_advance`. **Q4:** `clear` cancels programmer's scheduled entries; `clear blind` cancels blind's. **Timed `@fx`:** `@fx(...)` commands snap visually (no fade curves in Phase 1), but cues/commands targeting `@fx` honour `delay`, `in+hold`, `out`, cancellation, and beat deadlines like static commands. | K5, B005, B016, B017 |
| O2 | With `release_on_advance`, nested holds are cut at the step `length`; tracking keeps its own holds; `out` on advance follows R2. Already true in the code, except for the forced step `out`. | K4, B006 |
| K1 (rev) | **Non-easeable release snaps at the END of `Releasing`** (revised from snap-at-start): non-easeable parameters remain at their released values throughout `Releasing` and snap back when `Releasing` finishes, so easeable and non-easeable parameters stay under control for the same duration (e.g. `q302` fades `[255,0,0] -> [0,0,0]`). | K1, B004 |
| O3 | Step `on_start` / `on_end` hooks: `Option<String>` executed as if entered at CLI, bypassing Programmer, no loop guard, system-modifying commands ignored. **`on_end` fires on every step exit** (auto-advance, `next`, `prev`, `stop`), regardless of `release_on_advance`. **Hook level commands** use their own origin per hook at the step's cue priority (revisit after Phase 2). Still Phase 2; depends on G1. | Phase 2 |

---

## Phase 2: Deferred

| Item | Notes |
|---|---|
| **List-level `override_times` on `CueList`** | Support `override_times` on `CueList` (`src/store/cue_list_store.rs`) as a default/fallback for steps (currently only `CueListStep` has `override_times`, so `"override_times": true` on `s2` in `config/cue_lists.json` is ignored). |
| Envelopes on effects (`@fx(...)//2s//3s`), including how to choose which params they affect | Effect fade curves (`B004`/`B005` snap visually). Effect priority/LTP suppression & resume across sources is now handled by `B025`. |
| Easeable enhancements: OFL capability ranges, per-param overrides, perceptual colour fades, wheels snap at midpoint | Raw channels always ease (`B020`). Multi-function channels: see fixture_parameter_model.md. |
| Dimmer response curves per fixture type / per fixture | Part of the calibration layer in fixture_parameter_model.md. |
| `Quantize=true` (first trigger on the beat) | `B014`/`B015` cover tempo following and step length. |
| User-editable "default" cue over profile defaults | `B001` restores the merge behaviour first. |
| Auto-release of fully superseded cues | — |
| HTP for intensity | — |
| Revisit same-priority release (K2) after practical testing | Locked by test K2 until then. |
| Playback priority (`PlaybackConfig.priority` is ignored) | — |
| Playback/executor triggers as command strings, executor wiring | Executor `fade_in`/`fade_out` exist but nothing uses them. PB flash `on_press`/`on_release` comes after Phase 2. |
| **Step hooks `on_start`/`on_end`** | O3 above (open points 1–3); needs G1. |
| **Cue composition: Programmer/Blind as a mutable cue** (per-target LTP accumulation, `save` of the normalized state, splitting overlapping targets) | See cue_composition.md. The small, decided pieces (`sub` removes its `add`; include timing persisted) are already in backlog `B010`/`B021`. |
| Cue/CueList UI in svet-i | V2 checks the current payload first. |
| Per-command easing syntax | Only the global `default_easing` exists. |

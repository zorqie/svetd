# Cue Easing Backlog

> Purpose: finish and harden the cue easing feature (Phase 1 / 1b) so it behaves correctly on real output.
> Background (read first): [cue_easing_implementation_plan.md](file:///C:/Users/ilian/.gemini/antigravity/brain/f36a14a6-b4fb-464f-9396-785c7b372607/cue_easing_implementation_plan.md) (decisions D1–D7 and the test tables are binding).
> Open design questions live in [cue_easing_review_and_phase2.md](cue_easing_review_and_phase2.md). Programmer/cue composition questions live in [cue_composition.md](cue_composition.md). **Do not implement anything from those two docs.**

---

## 0. Rules & Definition of Done (read before touching code)

### Working rules
1. **Do exactly what the item says.** Don't improvise, don't "improve" neighbouring code, don't change semantics that aren't listed. If an item's expected behaviour is unclear or conflicts with the plan, **stop and ask the user**. Don't guess.
2. Items marked **BLOCKED** need a user decision first. Skip them.
3. One item (or a tightly related group) per change. Each changed line must trace back to an item.
4. If you find a new problem, **don't fix it**. Add it to the end of §5 and tell the user.
5. Mark an item ✅ only when **all** of its Definition of Done steps pass. Note anything you couldn't verify.

### Definition of Done (every item)
- [x] **Unit/integration tests** for the item's acceptance cases exist and pass: `cargo test --offline` (42/42 pass).
- [x] **Render-level assertion** where the item affects output: assert on the **DMX buffer** produced by the render merge (see T0), not only on `FloatParam` values. Most of the bugs below passed `FloatParam`-level tests while being wrong on the wire.
- [x] **All existing tests still pass** (all 15 pre-existing tests pass + 26 new/backlog tests = 41 passed).
- [ ] **Manual run** (§0.3) for any item touching the engine, processor, workspace, effects or render. Report what you observed.
- [x] **No new warnings** in files you touched.

### Environment notes
- On this machine the sandboxed build sometimes fails with `os error 650` (incremental cache / file move). If that happens, rerun the same `cargo test --offline` outside the sandbox (this needs user approval). Don't change build settings to work around it.
- Running the app needs network: Art-Net UDP and the web server on `0.0.0.0:8080`. Ask the user to approve running it outside the sandbox.
- Test helpers: `TestRig` in [processor.rs tests](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/processor.rs) (`exec`, `step_to`, `ch`, `f1_param`, `f2_param`, `f3_param`, `dmx`, `add_cue`), with `F1` at 1..=3, `F2` at 4..=6, `F3` (physical dimmer) at 104..=107.

### 0.3 Manual run checklist (sample config in `config/`)
`cargo run`, then watch the output in svet-i (it connects to `:8080` and shows DMX at about 10 Hz) or in any Art-Net monitor. If you don't know how the user runs svet-i, ask. Type commands at the svetd console (stdin):

| # | Do | Expect |
|---|---|---|
| M1 | start the app, touch nothing | all output at defaults; nothing flickers |
| M2 | `go q1` | channels 1–5, 10, 12–14 ease to 80 over 3s; the `gTop` chase is **visible** |
| M3 | `f1@50` while M2's chase runs on F1 | F1 (ch 1–3) shows 50 (the programmer beats the cue's chase), see B002 |
| M4 | `clear`, then `stop q1/2s` | programmer released; q1 eases out over 2s; the chase stops |
| M5 | `go s1`, wait several steps | q3/q4 alternate: 1s ease in, auto-advance on a 4-beat length, 1s release (Red stays Red while Dimmer eases out on step 1) |
| M6 | PB1 fader up (svet-i), then down to 0 | s1 starts; output scales with the fader; **no flash** when the fader reaches 0 (B003) |
| M7 | `1@100//2s//4s`, then `clear` | ch 1 eases up over 2s; after `clear` it eases down over 4s |
| M8 | `clear all` | everything returns to defaults with no jumps |

Manual notes (`V1` so far):
- **M4:** Previously clearing programmer snapped `F1` to `[0,0,0]` under `B002`; updated by **`B025`** so clearing programmer resumes `q1`'s `gTop` chase (awaiting manual re-verify).
- **M6:** Confirmed correct: `PB1` scales `q3` (fixture commands) while `q4` (direct channel commands) outputs directly at full.

---

## 1. Prerequisite

### T0 — Make the render merge testable — ✅
- **Problem:** the fixture render and the raw/fixture merge (timestamp comparison) are inline in the render thread in [mod.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs) (`Engine::start`, render loop), so no test can check the DMX output.
- **Do:** extract the body that builds the 512-byte buffer (`f.render(...)` for each fixture, then the per-address `raw_time > fixture_times[i]` merge) into a `pub fn render_frame(fixtures, raw_channels, out: &mut [u8])`. Call it from the render loop. **Pure extraction, no behaviour change.**
- **Then:** add `TestRig::dmx(addr) -> u8`, which calls `render_frame`.
- **Done when:** existing tests pass; one new test renders a simple `1@100` and reads 100 at address 1 (`test_t0_render_frame_and_dmx`).

---

## 2. High priority

### B001 — Raw channels hide fixture output / merge & override routing — ✅
- **Problem:**
  1. `ParameterState::new` stamped `last_updated` on startup, making untouched raw channels (0) win the render merge over fixture defaults/effects.
  2. `resolve_target_inner` redirected `Target::Channels` via `channel_to_fixture_param` into `Fixture.parameters`, so `1..100@255` wrote to fixture colour channels (multiplied by `Dimmer = 0`), and `2@100` clamped `f1@fx(cycle,0,255,1s)` instead of snapping DMX channel 2 to 100.
  3. Effects (`StartEffect`) never updated `last_updated`, so unpatched raw effects (e.g. `500@fx(...)`) and fixture effects after raw commands (e.g. `q1`) lost the render merge.
  4. Releasing a raw channel back to `Origin::Default` left `last_updated > 0`, hiding fixtures underneath.
- **Expected:**
  - `Target::Channels` always writes directly to `raw_channels[addr]` (`channel_to_fixture_param` removed); fixture parameters are addressed via `fN.<param>`.
  - `FloatParam` uses a monotonic `AtomicU64` sequence counter (untouched raw channels stay at `0`).
  - `StartEffect` calls `param.touch()`, and releasing a raw channel back to `Default` with no active effects resets `last_updated = 0` (`store_without_timestamp` on release transitions).
- **Acceptance (render-level, needs T0):** (`test_a1_raw_channels_do_not_hide_fixtures`)
  - (a) startup, then `f1@fx(cycle,0,255,1s)` → F1's DMX channels (1..3) change over time.
  - (b) a physical-dimmer fixture's (F3 at 104..107) default colour value appears in the DMX buffer (255) with nothing commanded.
  - (c) unpatched raw channel (`500@100`) outputs 100.
  - (d) `1..100@255` outputs 255 on all 100 addresses (patched and unpatched alike).
  - (e) `f1@fx(cycle,0,255,1s)` then `2@100` → DMX channel 2 outputs 100 steady while channels 1 & 3 keep cycling; `clear` reveals channel 2 cycling again.
  - (f) `500@fx(cycle,0,255,1s)` renders cycling output on DMX channel 500 (resolves F1).

### B002 — Static levels no longer clear other origins' effects — ✅ *(superseded for cross-origin takeovers by B025)*
- **Problem:** `SetLevel`/`SetColor`/`SetPosition` called `clear_effects_for_origin` instead of `clear_effects_for` (all origins). Also in `q1` (`1..5,10,12..14@80/3`, `gTop@fx(...)`), `channel_to_fixture_param` wrote `80` into `F1.RGB` so `f1@50` output `15`, `f1@full` output `80`, and `clear live` jumped to `255`.
- **Expected:** static value commands clear same-origin effects (and under `B025`, same-or-higher-priority LTP static takeovers suppress underlying other-origin effects and resume them on release; lower-priority static leaves higher-priority effects untouched), re-adding `Playback` master `Follow` as before; `1..5@80/3` goes to `raw_channels` while `gTop@fx(...)` bumps `Dimmer.touch()` so `gTop` shows over `1..5` until `f1@50` suppresses `F1`'s cycle cleanly.
- **Acceptance:** exact `q1` repro (`1..5,10,12..14@80/3` + `gtop@fx(cycle,0,255,4b)`): `go q1` → `F1` cycles and `dmx(13)` eases to 80; `f1@50` → `dmx(1..3) == 50` (not 15); `f1@full` → `dmx(1..3) == 255` (not 80); `clear live` → stops `q1`, `dmx(1..3)` stays 255, `dmx(13)` returns to 0 (`test_a2_static_level_clears_all_origins_effects`). Existing S9 still passes.

### B003 — Playback stop / `clear live` flashes, then eases out — ✅
- **Problem:** `StopCueList` / `ClearWorkspace` removed playback-master `Follow` before `release_origin`, making the release jump to unscaled base before easing out.
- **Expected:** keep the playback-master `Follow` until `LiveWorkspace` actually removes the source from the param (after release finishes, or immediate release after storing new base).
- **Acceptance:** PB1 at 50% running `f1@200`, `stop` / `clear live` with `out=2s` → render output goes `100 -> 0` monotonically and never exceeds 100. Fader at 0 → stays 0 throughout. Afterward, no `Follow` remains (`f1@200` outputs 200) (`test_a3_playback_stop_and_clear_live_keep_fader_master_during_release`).

### B004 — Cue-list step effects persist through later steps & colour release alignment — ✅
- **Problem:** with `release_on_advance == true`, a step's `fx(...)` kept running on untouched params; additionally, snapping non-easeable params (`Red`/`Green`/`Blue`) at the *start* of `Releasing` made `q302` (`["f2@red", "f2@full"]`) fade `[255,255,255] -> [0,0,0]` instead of Red `-> [0,0,0]` during `out=1b`.
- **Expected:** when `release_on_advance == true`, release the list origin's non-master effects on untouched params per R2 timing (`out=0` snaps off immediately; `out>0` holds through `Releasing`); keep them when `release_on_advance == false` (tracking). Combined with revised `K1`, non-easeable params stay at their released values until the end of `Releasing`.
- **Acceptance:** step 1 = `f1@fx(cycle,0,255,1s)`, step 2 (`in=1b, out=1b, length=4b`) = `q302` (`f2@red`, `f2@full`). With `release_on_advance=true`, `F1` stops cycling after `next`, and step 2 releases Red `[255,0,0] -> [0,0,0]` cleanly; with tracking on, `F1` keeps cycling (`test_a4_cue_list_step_effects_released_or_tracked`).

### B005 — Timed cue/command scheduling for `@fx(...)` (`StartEffect`) — 🧪 Scheduling/envelope manually verified; tempo-following pending manual test
- **Problem:** `Command::StartEffect` ignored `env` (`delay`, `in`, `hold`, `out`) and bound into `EffectEngine` immediately (`go q301/10s/2s/3s/4s` started at `t=0` instead of `t=10s`).
- **Expected:** while `@fx` value transitions remain un-eased (snapping on/off), commands and cues targeting `@fx(...)` follow the full `delay` / `in+hold` / `out` lifecycle via `TimedEffectEntry`, including beat deadlines following tempo (`B014`), fire-time `seq`, multiple overlapping scheduled entries (`B017`), `stop qN` / `clear` / `clear blind` / `clear live` / `clear all` / `release_on_advance` cancellation, and `Hold::For(h)` self-release after `out`.
- **Acceptance:** `go q301/10s/2s/3s/4s` stays dark `0..10s`, cycles `10..19s`, stops at `19s`; `stop q301` at `t=5s` cancels it; multiple scheduled `go q301` entries coexist; beat deadlines `4b/0/2b/0` follow tempo `120 -> 60 BPM` (`test_b005_timed_effect_delay_hold_release`).

### B025 — Temporary takeover preserves & resumes underlying effects — 🧪 Implemented & tests pass (awaiting manual run)
- **Problem:** Under `B002`, activating any static value command called `clear_effects_for(pid)`, permanently deleting every other origin's running effects on that parameter. Running a temporary higher-priority cue (e.g. `q88` "Blinder", prio 80, `hold 0.1s`, `out 0.2s`) over `q303` ("Three-O-three", prio 50) erased `q303`'s effects so they never resumed after `q88` released. Likewise `clear` after a programmer static override left `q1`'s `gTop` chase stopped (M4 note).
- **Expected (priority/LTP suppression & in-phase resume):**
  - Static and effect activations share a single monotonic LTP `seq` timeline (`LiveWorkspace::alloc_seq`).
  - Only a winning source with strictly higher `(priority, seq)` (including while `Releasing`) suppresses an underlying effect (`EffectInstance.suppressed`); lower-priority static sources do not suppress running effects, while programmer (prio 255) beats cue effects and same-origin static still clears same-origin non-master effects.
  - Suppressed effects keep advancing phase during `tick_at` while their output is skipped until the overriding source finishes `Releasing` and is removed, then resume **in phase** immediately on the release frame (`update_suppression`).
  - Playback-master `Follow`s follow the same controlling-origin rule across static and effect sources.
- **Acceptance:** (`test_b025_effect_priority_suppression_and_resume`)
  1. `go q303` (prio 50) then `go q88` (prio 80, `hold 0.1s`, `out 0.2s`): holds White Full, eases Dimmer down as White through `0.2s` release while `q303` stays suppressed, then resumes `q303` Dimmer/Red cycles + Green cleanly.
  2. Interrupted cue resumes frame-for-frame in phase with an uninterrupted reference rig.
  3. Programmer `f1@50` over `q1`, then `clear`, resumes `q1`'s `gTop` chase (closes M4).
  4. Lower-priority static (prio 30) does not suppress prio-50 effect; stopping the effect reveals the static value.
  5. Same-priority LTP static suppresses earlier effect and resumes on `stop`; effect after static beats it.
  6. Same-origin `f1@fx` then `f1@50` in programmer clears own effect (stays dark on `clear`).
  7. `PB1` master `Follow` suppressed under programmer `f1@255`, resumes scaling after `clear`.

### B026 — Fixture takeover permanently hides active raw-channel cues after release — 🧪 Implemented & tests pass (Option 1; awaiting manual run)
- **Problem / Root Cause:**
  1. In `render_frame` ([mod.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/mod.rs)), raw channels and fixture outputs merge via `if raw_time > fixture_times[i]`.
  2. `refresh_raw_timestamp` ([processor.rs](file:///c:/Stuff/Apps/_work/2026/rust/svetd/src/engine/processor.rs)) previously reset `last_updated = 0` only for raw channels returning to `Origin::Default`, while fixture parameters kept their higher timestamps permanently after `q88` released back to `Origin::Default`, hiding `q4` under `0`s.
  3. Additionally, raw monotonic timestamps had no `(priority, seq)` awareness between raw channels and fixture parameters.
- **Implemented (Option 1 — unified `(priority, seq)` merge key + cached `Fixture.has_physical_dimmer`):**
  - Store the controlling source's packed `(priority, seq)` key (`0` when only `Origin::Default` with no active effect; `((priority as u64) << 48) | (seq & 0x0000_FFFF_FFFF_FFFF)` otherwise) on every `FloatParam` (both raw channels and fixture params) in `EffectEngine::update_suppression`.
  - Initialize seeded fixture params (`Fixture::new` + `ParameterState::new`) with key `0`, and removed `raw_channel_pids` / `refresh_raw_timestamp` special-casing.
  - Cached `has_physical_dimmer` on `Fixture` at creation time instead of scanning `mode.channels` on every `Fixture::render`.
- **Acceptance:** (`test_b026_fixture_takeover_and_raw_channel_priority_merge`) `go q4` + `go q88` (`hold 0.1s`, `out 0.2s`) resumes `q4` green after `q88` finishes releasing; lower-priority fixture cues do not override higher-priority raw cues; multi-cue LTP preserves `q4` over an older prio-50 fixture cue after `q88` releases; `F1`/`F3` `has_physical_dimmer` flags verified; all existing `B001`/`B002`/`B025` tests pass.

---

## 3. Medium priority

### B006 — Implement the R2 layering for step vs. cue times — 🧪 Implemented & tests pass (fixed `go sN/delay/...` trigger timing; awaiting manual re-test)
- **Decided rule (R2):** cue overrides commands per the **cue's** `override_times`, *then* step overrides the result per the **step's** `override_times`.
  - Flag `false`: only `None` times are filled from the higher level's `Some`.
  - Flag `true`: every time for which the higher level has `Some` is replaced; times left `None` are untouched.
  - CLI times on `go sN/…` replace the step's persisted times for that run transiently, then apply per step's flag (including delaying the step activation and `length` timer start when `delay > 0`).
  - Release on `release_on_advance` passes no `out` override; each param uses its own resolved `out`.
- **Acceptance:** all 4 R2 cases + transient CLI `go sN/5s` (`test_a6_step_vs_cue_r2_layering`) and `go s3/5s/4s/3s/2s` / `next s3/5s` (`test_b006_go_list_delay_and_length`).

### B007 — Ease start value ignores modulators — ✅
- **Problem:** transitions started from post-modulator `param.load()`, causing a jump when a playback fader or effect modulated the param.
- **Expected:** capture slot-0 value (`current_slot0_val`) as transition `from`, and recompute the full slot pipeline immediately (`recompute_param_fx`) so modulators are never bypassed for one frame.
- **Acceptance:** PB1 at 50%, step 1 `f1@200` (renders 100), step 2 `f1@100` (`in=2s`) → output goes `100 -> 50` smoothly with zero jump (`test_a7_ease_start_value_respects_modulators`).

### B008 — Releasing several origins on one param in one batch jumps / is order-dependent — ✅
- **Expected:** snapshot pre-batch winner, remove all released origins atomically (`release_origins`, `release_live`, `release_all`), use pre-batch winner's `out`, transition to post-batch winner from current slot-0 value, order-independent.
- **Acceptance:** pgm `1@100//0//2s` over live `1@50//0//0`, `clear all` → identical `100 -> 0` over 2s across 20 runs (`test_a8_batch_release_order_independent`).

### B009 — One-frame flash race — 🧪 Implemented & tests pass (awaiting V1 manual run)
- **Expected:** base store and `Ease` become visible to the render thread atomically (`apply_workspace_updates_with_ee` holds `ee` write lock across `add_effect_at` + `recompute_param_fx` + `param.store`, and render thread in `Engine::start` holds `ee` write lock across `tick` + `render_frame` into `local_buf`).
- **Acceptance:** code review of lock scopes + `1@100/2s` without ticking keeps `dmx(1) == 0` (`test_a9_no_one_frame_flash_race`).

---

## 4. Low priority

| # | Status | Problem | Expected | Acceptance |
|---|---|---|---|---|
| B010 | 🧪 Implemented & tests pass (awaiting V1 manual run) | `sub qN` in pgm/blind leaves stale params covered by earlier commands and leaves `"add qN"` in `raw_commands` | Re-activate remaining covered commands with their timings; strip `add qN[/…]` from both `commands` and `raw_commands` in pgm & blind | `test_a10_sub_cue_in_pgm_and_blind` |
| B011 | 🧪 Implemented & tests pass (awaiting V1 manual run) | `stop q/hold/out` on still-`Delayed` source forces `Active` | Delayed source that gets a release cancels silently | `test_a11_stop_delayed_source_cancels_silently` |
| B012 | 🧪 Implemented & tests pass (awaiting V1 manual run) | `advance()` processes due deadlines in arbitrary order; delayed activations don't drop superseded `Releasing` sources | Process in deadline order (tie: lower `seq`); drop superseded `<= prio` `Releasing` sources | `test_a12_advance_ordered_and_drops_superseded_releasing` |
| B013 | 🧪 Implemented & tests pass (awaiting V1 manual run) | Step timers drift on late wake-ups; beat lengths advance on seconds fallback | Anchor next step `start_time`/`start_beat` to scheduled trigger; beat lengths advance on beat position only | `test_a13_step_timers_no_drift_and_beat_only` |
| B014 | 🧪 Implemented & tests pass (awaiting V1 manual run) | Beat durations in `LiveWorkspace` converted to seconds at schedule time (don't follow tempo changes) | Store beat deadlines as `Deadline::AtBeat` following Link `beat_progression` and live tempo | `test_n2_live_workspace_beat_deadlines_follow_tempo` |
| B015 | ✅ (serde/config) / 🧪 (runtime awaiting V1) | Rename step `hold` → `length` (Option C) | `CueListStep.length` with serde alias `"hold"`; update `config/cue_lists.json`; missing `length` waits for `next` (D3) | `test_n3_cue_list_step_length_serde_and_alias` & S4 |
| B016 | 🧪 Implemented & tests pass (awaiting V1 manual run) | LTP order (`seq`) for delayed activations assigned at schedule time instead of fire time | Assign `seq` when leaving `Delayed` (O1 / N4) | `test_n4_delayed_ltp_seq_assigned_at_fire_time` |
| B017 | 🧪 Implemented & tests pass (awaiting V1 manual run) | Second delayed activation overwrites pending one; unclear cancel rules | One live entry + `Vec<ScheduledEntry>` per `(param, origin)`; fire by LTP; cancel on `stop qN`, `clear` (pgm), `clear blind` (blind), `clear live`/`clear all`, `release_on_advance=true` | `test_n5_multiple_scheduled_and_cancel_rules` |
| B018 | 🧪 Implemented & tests pass (awaiting V1 manual run) | `SwapWorkspaces` doesn't swap `cue_params` | Included inside `ProgrammerWorkspace` (`commands`, `raw_commands`, `cue_params`) swapped atomically | `test_a14_swap_workspaces_swaps_cue_params` |
| B019 | ✅ | Cue command parse errors silently dropped | `log::warn!` with cue id, command, and error | `test_a15_invalid_cue_command_keeps_valid_ones` |
| B020 | 🧪 Implemented & tests pass (awaiting V1 manual run) | Raw channel commands on fixture addresses don't consistently target & ease raw channels | Raw channels (`Target::Channels`) always target & ease `raw_channels`; fixture commands keep Phase 1 easeability rules | `test_b4_raw_channel_on_fixture_addr_eases_fixture_cmd_snaps` |
| B021 | 🧪 Implemented & tests pass (awaiting V1 manual run) | `add qN/…` inside cue files not parsed; CLI `add qN/…` drops timing in `raw_commands` | Parse `add qN/…` activation slots identically in parser and cues; persist `raw_commands` with timing (`format_cli_suffix`) and resolve nested cue at activation | `test_b5_add_cue_timing_in_file_and_cli_persistence` |
| B022 | 🧪 Implemented & tests pass (awaiting V1 manual run) | First tick of `Ease` uses tick-to-tick `dt` instead of elapsed time since `add_effect_at` | Use `now - start_time` on first evaluation | `test_n1_ease_first_tick_uses_add_time_not_prev_tick` |
| B023 | ✅ | Cues parsed with empty `ParserState` (saved effects in `effects.json` fail) | Copy `PARSER_STATE.saved_effects` during cue parsing | `test_l1_cue_parsing_uses_saved_effects` |
| B024 | 🧪 Implemented & tests pass (awaiting V1 manual run) | `SetTempo` command does nothing | Sets `Timer.change_beats_per_minute` | `test_l2_set_tempo_updates_timer` |

### Tests that lock in confirmed behaviour (no code change expected)
- **K1 — Non-easeable release snaps at the END of `Releasing`** — 🧪 Implemented & tests pass (awaiting V1 manual run) (`test_k1_to_k5_confirmed_behaviours`, revised per user decision). `f1@red///1s/3s` → stays Red through `in+hold+out` until `t=4s`, then snaps back at `t=4s` so easeable and non-easeable params remain under control together (e.g. `q302` fades Red `[255,0,0] -> [0,0,0]`).
- **K2 — A release has no effect while a same-or-higher-priority source is Active** — 🧪 Implemented & tests pass (awaiting V1 manual run) (`test_k1_to_k5_confirmed_behaviours`). q1 `1@100` and q2 `1@20//0//2s` at same priority; `stop q2` → ch 1 snaps to 100.
- **K3 — PB Flash is instant** — ✅ (`test_k1_to_k5_confirmed_behaviours`). Flash on → fader param = 255 immediately; release → previous level immediately.
- **K4 — Step `length` cuts nested holds when `release_on_advance = true`; tracking keeps them** — 🧪 Implemented & tests pass (awaiting V1 manual run) (`test_k1_to_k5_confirmed_behaviours`).
- **K5 — Re-firing an active cue takes over by LTP** — 🧪 Implemented & tests pass (awaiting V1 manual run) (`test_k1_to_k5_confirmed_behaviours`).

### Verification tasks
- **V1 — Manual run** — ⏳ Ready for manual run (`M1–M8`) after fixes.
- **V2 — svet-i compatibility:** — ✅ Checked (`web.rs` `init` emits `cues: [{id, name}]`, unchanged; `svet-i` `cue-grid.js` / `cue-table.js` pre-existing mismatches reported without modifying `svet-i`).

### Report only (don't delete without the user's OK)
- Pre-existing/obsolete branch: the `AddCue{Cue}` live branch using `Origin::Cue(cue.name)` in `processor.rs` was left untouched; `EffectEngine::clear_effects_for` was removed as part of `B025`.

---

## 5. New findings (append here, don't fix)
- **F1 (resolved by B001):** Running an effect on an untouched unpatched raw channel (`500@fx(cycle,0,255,1s)`) previously failed to render in `render_frame` because `FloatParam::set_fx` did not update `last_updated`. Resolved by `param.touch()` on effect bind in `B001`.

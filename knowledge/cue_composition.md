# Cue Composition: Programmer/Blind vs Live (discussion)

> Status: **discussion; Phase 2** (see the Phase 2 table in [cue_easing_review_and_phase2.md](cue_easing_review_and_phase2.md)).
> Already-decided small fixes are in the easing backlog: **A10** (`sub qN` removes its `add qN`, Z1) and **B5** (include timing parsed and persisted).

---

## 1. Responsibilities (decided)

- **Live** (LiveWorkspace + EffectEngine) controls what happens on stage: easing, scheduling, priorities, modulation.
- **Programmer and Blind** are **collectors**. They resolve per-target overwrites of values and timings and hold the result. They don't ease or schedule anything themselves.
- **The only difference between them:** the Programmer forwards each command to Live as it's received; Blind holds everything until `go`.
- Everything that applies to the Programmer applies to Blind too.
- "Active" in the Programmer is not Live's "Active". `f1..10@100//2s/1s/2s` stays in the Programmer after Live has activated, held and released it.
- `save` stores the **Programmer's** end state, which can differ from Live's end state.
- The Programmer is kept after `save` (this enables `add q1`, `add q2`, `save`, `sub q2`, `add q3`, `save`…).
- `go` (blind → live) does **not** merge blind into the programmer.

**Your question: "From a UI perspective, Programmer and Blind are exactly like a mutable Cue. Am I wrong?"** Essentially right. A cue is a set of (target, value, timing) entries plus includes, name, priority, `in`/`hold`/`out` and `override_times`. Programmer and Blind hold the same kind of content. What they add is:
- a **forwarding policy** (immediate vs. on `go`);
- **CLI context** (the last target, used by `@50/2s`);
- a fixed priority today (255) and no name.

So modelling them as "a mutable cue plus a forwarding policy" fits, and a cue editor UI could edit all three the same way.

---

## 2. Accumulation rules (decided)

Follow **LTP per target**, where only **explicit** parts overwrite:
- A later command overwrites an earlier one's **value** for the same target, and only the **timing slots it specifies**.
  - `1@100`, then `@50/2s`, then `@100/3s/2s//5s` → persists as `["1@100/3s/2s//5s"]`.
- **Partial overlap splits targets:** `f1..100@50/3s`, then `f14@80` → `["f1..13,15..100@50/3s", "f14@80/3s"]`. f14 keeps `/3s` because the second command didn't specify timing.
- **Live execution** of a command uses that command's own timing as entered. `f14@80` snaps in Live even though the stored entry for f14 is `f14@80/3s`.
- **Includes** (`add qN[/timing]`) are stored as references, with their timing. The included cue's contents are resolved when the outer cue is **activated**, not when it's loaded.
- `sub qN` removes the matching `add qN` (Z1, backlog A10). This also makes `add qN … sub qN` histories disappear from saves and fixes the nesting-depth question.

---

## 3. Verification: go/stop vs add/sub (checked in the code)

Intention: `go`/`stop qN` act directly on Live (bypassing the Programmer); `add`/`sub qN` change the cue behind Programmer/Blind. Because the Programmer forwards immediately, the visible results should match.

What the code does:
- `go qN` → Live, origin `Cue(qN)`, **qN's own priority** ✓.
- `stop qN` → releases origin `Cue(qN)` ✓.
- `add qN` → Programmer list, then forwarded to Live under origin `Cue("pgm")` at **priority 255** ✓ (bypass and forwarding as intended).
- `sub qN` → removed from the Programmer list; releases only params no other programmer command covers (A10 fixes the leftover value).

Two visible differences:
1. **Priority:** `go` uses the cue's priority; `add` uses the Programmer's 255. With a higher-priority cue running on the same params, `go qN` may not show, but `add qN` will.
2. **Origins don't cross:** `go qN` followed by `sub qN` does nothing, and `add qN` followed by `stop qN` does nothing, because they are different origins. That's consistent with the intended separation, but worth knowing.

**Is that reasonable?** I think yes. The Programmer is meant to win (that's what 255 is for), and the two command pairs act on different things.

---

## 4. Open questions

1. **Groups in normalization.** Splitting `gTop@50` with a later `f3@80` (f3 ∈ gTop) would freeze the group's membership into a fixture list at save time. Options:
   - Keep the group reference plus an exception list ("gTop except f3").
   - Expand to fixtures.
   - Leave group entries unsplit and rely on order (the later fixture entry wins at activation).
2. **`sub qX` inside stored cues.** You were unsure how useful "exclude qX's params from this cue" is. With A10/Z1, `sub` mainly edits the Programmer. Should `ExcludeCue` in cue files be dropped, kept as "filter the flattened list" (current), or redefined?
3. **Removing plain commands from the Programmer** (future syntax), e.g. removing `f3` or a specific target from the collected state.
4. **What the Programmer forwards on overwrite.** It forwards the command as typed (`f14@80`, snapping in Live) rather than the merged stored entry (`f14@80/3s`). That's correct per the rules in §2, but it means re-forwarding the stored state later (e.g. after `swap`) would ease f14 over 3s. Is that acceptable?
5. **Programmer priority:** keep a fixed 255, or make it configurable like a cue's priority?

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use super::instance::{EffectFn, EffectInstance, EffectState, TickContext};
use super::registry::ParamRegistry;
use super::types::*;
use crate::engine::workspace::Origin;

/// Per-parameter pipeline entry in a slot.
struct SlotEntry {
    param_id: ParamId,
    instance: EffectInstance,
}

/// The unified effect engine.
/// Uses slot-major evaluation: all Slot 0 effects are evaluated before Slot 1, etc.
pub struct EffectEngine {
    pub registry: ParamRegistry,

    /// Sparse table: slots[depth] contains all (ParamId, EffectInstance) at that depth.
    /// Evaluated in order: all slot 0 entries, then all slot 1, etc.
    slots: Vec<Vec<SlotEntry>>,

    /// Quick lookup: which slot depths does a param currently have effects in?
    param_slots: HashMap<ParamId, Vec<usize>>,

    /// History ring buffer for Follow effects.
    /// Each frame stores a snapshot indexed by ParamId.0.
    history: VecDeque<Vec<f32>>,
    max_history_frames: usize,

    /// Counter for generating unique EffectIds.
    next_effect_id: u32,

    /// Counter for auto-naming effects (e.g. _fx1, _fx2).
    next_fx_name_id: u32,

    /// Tracks which ParamIds are "owned" by which EffectId (for GC).
    effect_owned_params: HashMap<EffectId, Vec<ParamId>>,

    /// Last tick timestamp.
    last_tick: Instant,
}

impl EffectEngine {
    pub fn new() -> Self {
        Self::new_at(Instant::now())
    }

    pub fn new_at(now: Instant) -> Self {
        Self {
            registry: ParamRegistry::new(),
            slots: Vec::new(),
            param_slots: HashMap::new(),
            history: VecDeque::with_capacity(250),
            max_history_frames: 250, // ~5 seconds at 50fps
            next_effect_id: 0,
            next_fx_name_id: 0,
            effect_owned_params: HashMap::new(),
            last_tick: now,
        }
    }

    /// Generate a unique EffectId.
    fn next_effect_id(&mut self) -> EffectId {
        let id = EffectId(self.next_effect_id);
        self.next_effect_id += 1;
        id
    }

    /// Generate an auto-name for an effect's internal parameter.
    fn next_fx_param_name(&mut self, suffix: &str) -> String {
        let name = format!("_fx{}.{}", self.next_fx_name_id, suffix);
        self.next_fx_name_id += 1;
        name
    }

    /// Allocate and register a unique internal `_fxN.<suffix>` parameter.
    pub fn alloc_fx_param(
        &mut self,
        suffix: &str,
        initial_val: f32,
    ) -> (ParamId, std::sync::Arc<crate::param::FloatParam>) {
        let name = self.next_fx_param_name(suffix);
        let param = std::sync::Arc::new(crate::param::FloatParam::new(initial_val));
        let pid = self
            .registry
            .register(name, param.clone(), super::registry::ParamCategory::Effect);
        (pid, param)
    }

    /// Associate owned internal parameter IDs with a root EffectId for GC.
    pub fn register_owned_params(&mut self, effect_id: EffectId, pids: Vec<ParamId>) {
        if !pids.is_empty() {
            self.effect_owned_params.insert(effect_id, pids);
        }
    }

    /// Add an effect to a parameter. Returns the EffectId.
    ///
    /// - `param_id`: The target parameter.
    /// - `effect`: The effect function to apply.
    /// - `operation`: How to combine with previous slot output.
    /// - `phase_offset`: Phase offset for this instance (e.g. for multi-fixture spread).
    /// - `origin`: The origin (cue/playback) that owns this effect.
    /// - `start_beat`: Current beat progression at bind time.
    /// - `replace`: If true, removes all existing effects on this param first.
    pub fn add_effect(
        &mut self,
        param_id: ParamId,
        effect: EffectFn,
        operation: MathOp,
        phase_offset: f32,
        origin: Origin,
        start_beat: f32,
        replace: bool,
    ) -> EffectId {
        self.add_effect_at(
            param_id,
            effect,
            operation,
            phase_offset,
            origin,
            start_beat,
            replace,
            Instant::now(),
        )
    }

    pub fn add_effect_at(
        &mut self,
        param_id: ParamId,
        effect: EffectFn,
        operation: MathOp,
        phase_offset: f32,
        origin: Origin,
        start_beat: f32,
        replace: bool,
        now: Instant,
    ) -> EffectId {
        self.add_effect_with_priority(
            param_id,
            effect,
            operation,
            phase_offset,
            origin,
            0,
            0,
            start_beat,
            replace,
            now,
        )
    }

    pub fn add_effect_with_priority(
        &mut self,
        param_id: ParamId,
        effect: EffectFn,
        operation: MathOp,
        phase_offset: f32,
        origin: Origin,
        priority: u8,
        seq: u64,
        start_beat: f32,
        replace: bool,
        now: Instant,
    ) -> EffectId {
        // Validate Follow MathOp restriction
        if matches!(&effect, EffectFn::Follow { .. }) {
            assert!(
                matches!(operation, MathOp::Add | MathOp::Multiply),
                "Follow effect only supports Add or Multiply operations"
            );
        }

        if replace {
            self.clear_effects_for_origin(param_id, &origin);
        }

        let effect_id = self.next_effect_id();

        // Determine slot depth:
        // One-shot Ease transitions sit at slot 0 so that downstream modulators
        // (such as Playback Follow Multiply) evaluate in later slots and scale the eased value.
        let is_ease = matches!(&effect, EffectFn::Ease { .. });
        let slot_depth = if is_ease {
            // Remove any existing Ease on this param regardless of origin
            self.clear_eases_for(param_id);
            0
        } else {
            self.param_slots
                .get(&param_id)
                .and_then(|slots| slots.last().copied())
                .map(|s| s + 1)
                .unwrap_or(1) // Leave slot 0 reserved for Ease transitions
        };

        // Capture current rendered value for Ease
        let start_val = match &effect {
            EffectFn::Ease {
                from_val: Some(f), ..
            } => *f,
            _ => self.registry.load_computed(param_id),
        };

        // Initialize random state if needed
        let mut state = EffectState::new_at(now, start_beat, start_val);
        match &effect {
            EffectFn::Random {
                min,
                max,
                zero_return,
                ..
            } => {
                let min_val = min.resolve(&self.registry);
                let max_val = max.resolve(&self.registry);
                let mut rs = RandomState::new(start_val, min_val, max_val);
                if *zero_return {
                    rs.prev_val = rs.next_val;
                    rs.next_val = 0.0;
                }
                state.random_state = Some(rs);
            }
            _ => {}
        }

        let instance = EffectInstance {
            id: effect_id,
            effect,
            operation,
            phase_offset,
            origin,
            priority,
            seq,
            suppressed: false,
            state,
        };

        while self.slots.len() <= slot_depth {
            self.slots.push(Vec::new());
        }

        self.slots[slot_depth].push(SlotEntry { param_id, instance });

        self.ensure_origin_masters_last(param_id);

        // A7: Recompute full slot pipeline into fx_val so slot 1+ modulators (e.g. Playback/CueList Follow)
        // are never bypassed before the next 50Hz render tick runs.
        if is_ease {
            self.recompute_param_fx(param_id, 120.0);
        }

        effect_id
    }

    /// Ensure all non-Ease, non-master effects on `param_id` sit below any `is_origin_master()`
    /// multipliers (which must evaluate last to scale all slot-0/effect output).
    fn ensure_origin_masters_last(&mut self, param_id: ParamId) {
        let mut normal: Vec<EffectInstance> = Vec::new();
        let mut masters: Vec<EffectInstance> = Vec::new();
        for slot_idx in 1..self.slots.len() {
            let mut extracted = Vec::new();
            let mut kept = Vec::with_capacity(self.slots[slot_idx].len());
            for entry in self.slots[slot_idx].drain(..) {
                if entry.param_id == param_id && !matches!(entry.instance.effect, EffectFn::Ease { .. }) {
                    extracted.push(entry.instance);
                } else {
                    kept.push(entry);
                }
            }
            self.slots[slot_idx] = kept;
            for inst in extracted {
                if inst.is_origin_master() {
                    masters.push(inst);
                } else {
                    normal.push(inst);
                }
            }
        }
        let total = normal.len() + masters.len();
        while self.slots.len() <= total {
            self.slots.push(Vec::new());
        }
        for (i, inst) in normal.into_iter().chain(masters).enumerate() {
            self.slots[i + 1].push(SlotEntry {
                param_id,
                instance: inst,
            });
        }
        self.rebuild_param_slots(param_id);
    }

    /// Return the current slot-0 value for `param_id`:
    /// if an `Ease` transition is running in slot 0, returns its current eased value;
    /// otherwise returns `base_val`.
    pub fn current_slot0_val(&self, param_id: ParamId) -> f32 {
        if let Some(slot0) = self.slots.first() {
            if let Some(entry) = slot0
                .iter()
                .find(|e| e.param_id == param_id && matches!(e.instance.effect, EffectFn::Ease { .. }))
            {
                return entry
                    .instance
                    .peek_value(&self.registry, &self.history, 120.0);
            }
        }
        self.registry.load(param_id)
    }

    /// Fold all active effect slots for `param_id` using their current values without advancing time,
    /// and update `FloatParam::set_fx` / `clear_fx`.
    pub fn recompute_param_fx(&self, param_id: ParamId, tempo_bpm: f32) {
        let Some(depths) = self.param_slots.get(&param_id) else {
            if let Some(param) = self.registry.get_param(param_id) {
                param.clear_fx();
            }
            return;
        };
        if depths.is_empty() {
            if let Some(param) = self.registry.get_param(param_id) {
                param.clear_fx();
            }
            return;
        }
        let mut val = self.registry.load(param_id);
        let mut last_op = 0u8;
        for &slot_idx in depths {
            if let Some(slot) = self.slots.get(slot_idx) {
                for entry in slot {
                    if entry.param_id == param_id && !entry.instance.suppressed {
                        let out =
                            entry
                                .instance
                                .peek_value(&self.registry, &self.history, tempo_bpm);
                        val = entry.instance.operation.apply(val, out);
                        last_op = entry.instance.operation.to_u8();
                    }
                }
            }
        }
        if let Some(param) = self.registry.get_param(param_id) {
            if last_op != 0 {
                param.set_fx(val, last_op);
            } else {
                param.clear_fx();
            }
        }
    }

    /// Remove any active Ease transition on a specific parameter.
    pub fn clear_eases_for(&mut self, param_id: ParamId) {
        if let Some(slot0) = self.slots.get_mut(0) {
            slot0.retain(|e| {
                !(e.param_id == param_id && matches!(e.instance.effect, EffectFn::Ease { .. }))
            });
        }
        self.rebuild_param_slots(param_id);
        self.recompute_param_fx(param_id, 120.0);
    }

    /// Remove all effects for a parameter (regardless of origin).
    pub fn clear_all_effects_for(&mut self, param_id: ParamId) {
        for slot in &mut self.slots {
            slot.retain(|e| e.param_id != param_id);
        }
        self.rebuild_param_slots(param_id);
        self.recompute_param_fx(param_id, 120.0);
    }

    /// Remove non-Ease effects for a specific parameter owned by a specific origin.
    pub fn clear_effects_for_origin(&mut self, param_id: ParamId, origin: &Origin) {
        for slot in &mut self.slots {
            slot.retain(|e| {
                !(e.param_id == param_id
                    && &e.instance.origin == origin
                    && !matches!(e.instance.effect, EffectFn::Ease { .. }))
            });
        }
        self.rebuild_param_slots(param_id);
        self.recompute_param_fx(param_id, 120.0);
        self.gc_effect_params();
    }

    /// A4: Remove non-master, non-Ease effects for a specific parameter owned by a specific origin.
    pub fn clear_non_master_effects_for_origin(
        &mut self,
        param_id: ParamId,
        origin: &Origin,
        tempo_bpm: f32,
    ) {
        for slot in &mut self.slots {
            slot.retain(|e| {
                !(e.param_id == param_id
                    && &e.instance.origin == origin
                    && !matches!(e.instance.effect, EffectFn::Ease { .. })
                    && !e.instance.is_origin_master())
            });
        }
        self.rebuild_param_slots(param_id);
        self.recompute_param_fx(param_id, tempo_bpm);
        self.gc_effect_params();
    }

    /// Update suppression flags for all non-Ease effects on `param_id` based on
    /// `controlling_static` (highest `(priority, seq)` non-Default static source, including Releasing)
    /// and any higher `(priority, seq)` `Replace` effect on the same param, then recompute `fx_val`.
    /// Returns true if any suppressed effect resumed.
    pub fn update_suppression(
        &mut self,
        param_id: ParamId,
        controlling_static: Option<(&Origin, u8, u64)>,
        tempo_bpm: f32,
    ) -> bool {
        let mut best_replace_fx: Option<(u8, u64)> = None;
        for slot in &self.slots {
            for e in slot {
                if e.param_id == param_id
                    && !matches!(e.instance.effect, EffectFn::Ease { .. })
                    && !e.instance.is_origin_master()
                    && e.instance.operation == MathOp::Replace
                {
                    let key = (e.instance.priority, e.instance.seq);
                    if best_replace_fx.map_or(true, |b| key > b) {
                        best_replace_fx = Some(key);
                    }
                }
            }
        }

        let mut resumed = false;
        let mut best_unsuppressed_fx: Option<(u8, u64, Origin)> = None;

        for slot in &mut self.slots {
            for e in slot {
                if e.param_id == param_id
                    && !matches!(e.instance.effect, EffectFn::Ease { .. })
                    && !e.instance.is_origin_master()
                {
                    let key = (e.instance.priority, e.instance.seq);
                    let beaten_by_static =
                        controlling_static.map_or(false, |(_, sp, sseq)| (sp, sseq) > key);
                    let beaten_by_fx = best_replace_fx.map_or(false, |(fp, fseq)| (fp, fseq) > key);
                    let new_suppressed = beaten_by_static || beaten_by_fx;
                    if e.instance.suppressed && !new_suppressed {
                        resumed = true;
                    }
                    e.instance.suppressed = new_suppressed;
                    if !new_suppressed
                        && best_unsuppressed_fx
                            .as_ref()
                            .map_or(true, |(bp, bseq, _)| key > (*bp, *bseq))
                    {
                        best_unsuppressed_fx = Some((key.0, key.1, e.instance.origin.clone()));
                    }
                }
            }
        }

        let controlling: Option<(Origin, u8, u64)> = match (controlling_static, best_unsuppressed_fx) {
            (Some((so, sp, sseq)), Some((fp, fseq, fo))) => {
                if (fp, fseq) > (sp, sseq) {
                    Some((fo, fp, fseq))
                } else {
                    Some((so.clone(), sp, sseq))
                }
            }
            (Some((so, sp, sseq)), None) => Some((so.clone(), sp, sseq)),
            (None, Some((fp, fseq, fo))) => Some((fo, fp, fseq)),
            (None, None) => None,
        };
        let controlling_origin = controlling.as_ref().map(|(o, _, _)| o);

        for slot in &mut self.slots {
            for e in slot {
                if e.param_id == param_id && e.instance.is_origin_master() {
                    let new_suppressed = controlling_origin != Some(&e.instance.origin);
                    if e.instance.suppressed && !new_suppressed {
                        resumed = true;
                    }
                    e.instance.suppressed = new_suppressed;
                }
            }
        }

        self.recompute_param_fx(param_id, tempo_bpm);
        let merge_key = match &controlling {
            Some((_, prio, seq)) => crate::param::FloatParam::pack_priority_seq(*prio, *seq),
            None => 0,
        };
        if let Some(param) = self.registry.get_param(param_id) {
            param.set_timestamp(merge_key);
        }
        resumed
    }

    pub fn has_origin_master(&self, param_id: ParamId, origin: &Origin, source_pid: ParamId) -> bool {
        self.slots.iter().any(|slot| {
            slot.iter().any(|e| {
                e.param_id == param_id
                    && &e.instance.origin == origin
                    && e.instance.is_origin_master()
                    && matches!(e.instance.effect, EffectFn::Follow { source, .. } if source == source_pid)
            })
        })
    }

    /// Remove all origin-master Follow effects for `(param_id, origin)`.
    pub fn remove_origin_masters(
        &mut self,
        param_id: ParamId,
        origin: &Origin,
        tempo_bpm: f32,
    ) {
        for slot in &mut self.slots {
            slot.retain(|e| {
                !(e.param_id == param_id
                    && &e.instance.origin == origin
                    && e.instance.is_origin_master())
            });
        }
        self.rebuild_param_slots(param_id);
        self.recompute_param_fx(param_id, tempo_bpm);
    }

    /// Remove all origin-master Follow effects owned by `origin` across all parameters.
    pub fn remove_all_origin_masters_for_origin(&mut self, origin: &Origin, tempo_bpm: f32) {
        let mut affected = HashSet::new();
        for slot in &mut self.slots {
            slot.retain(|e| {
                if &e.instance.origin == origin && e.instance.is_origin_master() {
                    affected.insert(e.param_id);
                    false
                } else {
                    true
                }
            });
        }
        for pid in affected {
            self.rebuild_param_slots(pid);
            self.recompute_param_fx(pid, tempo_bpm);
        }
    }

    /// Recompute every parameter that currently follows `source_pid`.
    pub fn recompute_followers_of(&self, source_pid: ParamId, tempo_bpm: f32) {
        let mut followers = HashSet::new();
        for slot in &self.slots {
            for e in slot {
                if matches!(e.instance.effect, EffectFn::Follow { source, .. } if source == source_pid) {
                    followers.insert(e.param_id);
                }
            }
        }
        for pid in followers {
            self.recompute_param_fx(pid, tempo_bpm);
        }
    }

    /// Remove all non-Ease, non-master effects with the given origin.
    pub fn remove_origin(&mut self, origin: &Origin) {
        let mut affected_params = HashSet::new();

        for slot in &mut self.slots {
            slot.retain(|entry| {
                if entry.instance.origin == *origin
                    && !matches!(entry.instance.effect, EffectFn::Ease { .. })
                    && !entry.instance.is_origin_master()
                {
                    affected_params.insert(entry.param_id);
                    false
                } else {
                    true
                }
            });
        }

        for param_id in &affected_params {
            self.rebuild_param_slots(*param_id);
            self.recompute_param_fx(*param_id, 120.0);
        }

        // GC effect-owned params
        self.gc_effect_params();
    }

    /// Rebuild param_slots index for a single param by scanning all slots.
    fn rebuild_param_slots(&mut self, param_id: ParamId) {
        let mut depths = Vec::new();
        for (depth, slot) in self.slots.iter().enumerate() {
            if slot.iter().any(|e| e.param_id == param_id) {
                depths.push(depth);
            }
        }
        if depths.is_empty() {
            self.param_slots.remove(&param_id);
        } else {
            self.param_slots.insert(param_id, depths);
        }
    }

    /// Remove effect-owned params whose owning effects are no longer live in `slots`.
    fn gc_effect_params(&mut self) {
        if self.effect_owned_params.is_empty() {
            return;
        }
        let mut live_ids: HashSet<EffectId> = HashSet::new();
        for slot in &self.slots {
            for entry in slot {
                live_ids.insert(entry.instance.id);
            }
        }

        let mut candidates: HashSet<ParamId> = HashSet::new();
        self.effect_owned_params.retain(|eid, pids| {
            if live_ids.contains(eid) {
                true
            } else {
                candidates.extend(pids.iter().copied());
                false
            }
        });

        if candidates.is_empty() {
            return;
        }

        let mut still_owned: HashSet<ParamId> = self
            .effect_owned_params
            .values()
            .flat_map(|v| v.iter().copied())
            .collect();

        let mut refs = Vec::new();
        for slot in &self.slots {
            for entry in slot {
                if !candidates.contains(&entry.param_id) {
                    refs.clear();
                    self.collect_param_refs(&entry.instance.effect, &mut refs);
                    for pid in &refs {
                        still_owned.insert(*pid);
                    }
                }
            }
        }

        let mut to_remove: Vec<ParamId> = candidates
            .into_iter()
            .filter(|pid| !still_owned.contains(pid))
            .collect();
        if to_remove.is_empty() {
            return;
        }
        to_remove.sort_by_key(|pid| pid.0);

        let remove_set: HashSet<ParamId> = to_remove.iter().copied().collect();
        for slot in &mut self.slots {
            slot.retain(|entry| !remove_set.contains(&entry.param_id));
        }
        for pid in to_remove {
            self.param_slots.remove(&pid);
            if let Some(param) = self.registry.get_param(pid) {
                param.clear_fx();
            }
            self.registry.remove(pid);
        }
    }

    /// Check for circular dependencies before adding an effect.
    /// Returns true if adding an effect on `target` that reads `sources` would create a cycle.
    pub fn would_create_cycle(&self, target: ParamId, sources: &[ParamId]) -> bool {
        // DFS from each source — if we can reach `target`, it's a cycle
        let mut visited = HashSet::new();
        let mut stack = Vec::new();

        for source in sources {
            stack.push(*source);
        }

        while let Some(current) = stack.pop() {
            if current == target {
                return true;
            }
            if visited.contains(&current) {
                continue;
            }
            visited.insert(current);

            // Find all params that `current` depends on (via its effects' ParamRefs)
            for slot in &self.slots {
                for entry in slot {
                    if entry.param_id == current {
                        self.collect_param_refs(&entry.instance.effect, &mut stack);
                    }
                }
            }
        }

        false
    }

    /// Collect all ParamId references from an effect function.
    fn collect_param_refs(&self, effect: &EffectFn, out: &mut Vec<ParamId>) {
        match effect {
            EffectFn::Cycle {
                min, max, duration, ..
            } => {
                if let ParamRef::Param(id) = min {
                    out.push(*id);
                }
                if let ParamRef::Param(id) = max {
                    out.push(*id);
                }
                match duration {
                    EffectDuration::Seconds(ParamRef::Param(id))
                    | EffectDuration::Beats(ParamRef::Param(id)) => out.push(*id),
                    _ => {}
                }
            }
            EffectFn::Random {
                min, max, duration, ..
            } => {
                if let ParamRef::Param(id) = min {
                    out.push(*id);
                }
                if let ParamRef::Param(id) = max {
                    out.push(*id);
                }
                match duration {
                    EffectDuration::Seconds(ParamRef::Param(id))
                    | EffectDuration::Beats(ParamRef::Param(id)) => out.push(*id),
                    _ => {}
                }
            }
            EffectFn::Follow { source, .. } => {
                out.push(*source);
            }
            EffectFn::Ease { duration, .. } => match duration {
                EffectDuration::Seconds(ParamRef::Param(id))
                | EffectDuration::Beats(ParamRef::Param(id)) => out.push(*id),
                _ => {}
            },
            EffectFn::Static { .. } => {}
        }
    }

    /// Main tick — slot-major evaluation using real wall-clock time.
    pub fn tick(&mut self, current_beat: f32, tempo_bpm: f32) {
        self.tick_at(Instant::now(), current_beat, tempo_bpm);
    }

    /// Main tick with injectable `now` timestamp for deterministic testing.
    pub fn tick_at(&mut self, now: Instant, current_beat: f32, tempo_bpm: f32) {
        let dt = now
            .checked_duration_since(self.last_tick)
            .unwrap_or_default()
            .as_secs_f32();
        self.last_tick = now;

        let ctx = TickContext {
            dt,
            beat_delta: dt * tempo_bpm / 60.0,
            tempo_bpm,
            now,
            current_beat,
        };

        // Track intermediate per-parameter values across slots within this tick.
        // Slot 0 (or the first active slot on a param) starts from registry.load(param_id) (base_val);
        // subsequent slots on the same param combine with the previous slot's output.
        let mut scratch_vals: HashMap<ParamId, f32> = HashMap::new();

        for slot_idx in 0..self.slots.len() {
            for entry_idx in 0..self.slots[slot_idx].len() {
                let param_id = self.slots[slot_idx][entry_idx].param_id;
                let input = scratch_vals
                    .get(&param_id)
                    .copied()
                    .unwrap_or_else(|| self.registry.load(param_id));

                let output = self.slots[slot_idx][entry_idx].instance.evaluate(
                    input,
                    &ctx,
                    &self.registry,
                    &self.history,
                );

                if self.slots[slot_idx][entry_idx].instance.suppressed {
                    continue;
                }

                let final_val = self.slots[slot_idx][entry_idx]
                    .instance
                    .operation
                    .apply(input, output);

                scratch_vals.insert(param_id, final_val);

                // Write to the underlying FloatParam
                if let Some(param) = self.registry.get_param(param_id) {
                    param.set_fx(
                        final_val,
                        self.slots[slot_idx][entry_idx].instance.operation.to_u8(),
                    );
                }
            }
        }

        // Retire completed effects (Ease → remove from slot; base_val is already managed by LiveWorkspace)
        self.retire_completed();

        // Push history snapshot for Follow effects
        self.push_history();
    }

    /// Retire completed effects (e.g. Ease that reached its target).
    fn retire_completed(&mut self) {
        let mut retired_params = HashSet::new();

        for slot in &mut self.slots {
            slot.retain(|entry| {
                if entry.instance.state.completed {
                    retired_params.insert(entry.param_id);
                    false
                } else {
                    true
                }
            });
        }

        // Rebuild param_slots for retired params; if no effects remain on a param, clear_fx()
        // so FloatParam.load() falls back to base_val.
        let had_retired = !retired_params.is_empty();
        for param_id in retired_params {
            self.rebuild_param_slots(param_id);
            if !self.param_slots.contains_key(&param_id) {
                if let Some(param) = self.registry.get_param(param_id) {
                    param.clear_fx();
                }
            }
        }
        if had_retired {
            self.gc_effect_params();
        }
    }

    /// Push current parameter values to history for Follow effects.
    fn push_history(&mut self) {
        let len = self.registry.len();
        let mut snapshot = vec![0.0f32; len];
        for i in 0..len {
            let id = ParamId(i as u32);
            snapshot[i] = self.registry.load_computed(id);
        }
        self.history.push_front(snapshot);
        if self.history.len() > self.max_history_frames {
            self.history.pop_back();
        }
    }

    /// Check if any effects are active.
    pub fn has_active_effects(&self) -> bool {
        self.slots.iter().any(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param::FloatParam;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn test_ease_linear_and_retirement_preserves_base() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(100.0)); // base already set to 100 by LiveWorkspace
        let pid = ee.registry.register("ch.1".into(), p.clone(), super::super::registry::ParamCategory::Channel);

        ee.add_effect_at(
            pid,
            EffectFn::Ease {
                from_val: Some(0.0),
                to_val: 100.0,
                duration: EffectDuration::seconds(2.0),
                easing: Easing::Linear,
            },
            MathOp::Replace,
            0.0,
            Origin::Cue("q1".into()),
            0.0,
            false,
            t0,
        );

        ee.tick_at(t0 + Duration::from_secs(1), 2.0, 120.0);
        assert!((p.load() - 50.0).abs() < 1e-3);
        assert!((p.load_base() - 100.0).abs() < 1e-3);

        ee.tick_at(t0 + Duration::from_secs(2), 4.0, 120.0);
        assert!(!ee.has_active_effects(), "Ease should retire at completion");
        assert!((p.load() - 100.0).abs() < 1e-3, "Output falls back to base_val=100");
    }

    #[test]
    fn test_ease_sine_curve() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(100.0));
        let pid = ee.registry.register("ch.1".into(), p.clone(), super::super::registry::ParamCategory::Channel);

        ee.add_effect_at(
            pid,
            EffectFn::Ease {
                from_val: Some(0.0),
                to_val: 100.0,
                duration: EffectDuration::seconds(2.0),
                easing: Easing::Sine,
            },
            MathOp::Replace,
            0.0,
            Origin::Cue("q1".into()),
            0.0,
            false,
            t0,
        );

        ee.tick_at(t0 + Duration::from_millis(500), 1.0, 120.0);
        assert!(p.load() < 25.0 && p.load() > 10.0, "Sine quarter-way should be < 25, got {}", p.load());

        ee.tick_at(t0 + Duration::from_millis(1000), 2.0, 120.0);
        assert!((p.load() - 50.0).abs() < 1e-3, "Sine midpoint should be 50, got {}", p.load());
    }

    #[test]
    fn test_ease_beat_duration_follows_tempo_change() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(100.0));
        let pid = ee.registry.register("ch.1".into(), p.clone(), super::super::registry::ParamCategory::Channel);

        // 4 beats at 120 BPM = 2s initially
        ee.add_effect_at(
            pid,
            EffectFn::Ease {
                from_val: Some(0.0),
                to_val: 100.0,
                duration: EffectDuration::beats(4.0),
                easing: Easing::Linear,
            },
            MathOp::Replace,
            0.0,
            Origin::Cue("q1".into()),
            0.0,
            false,
            t0,
        );

        // 1s at 120 BPM = 2 beats = 50% progress
        ee.tick_at(t0 + Duration::from_secs(1), 2.0, 120.0);
        assert!((p.load() - 50.0).abs() < 1e-3);

        // Tempo drops to 60 BPM (4 beats = 4s total, so remaining 50% takes 2 more seconds -> finishes at t=3s)
        ee.tick_at(t0 + Duration::from_secs(2), 3.0, 60.0);
        assert!((p.load() - 75.0).abs() < 1e-3);

        ee.tick_at(t0 + Duration::from_secs(3), 4.0, 60.0);
        assert!(!ee.has_active_effects());
        assert!((p.load() - 100.0).abs() < 1e-3);
    }

    #[test]
    fn test_slot_chaining_ease_and_follow_multiply() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(100.0));
        let pb = Arc::new(FloatParam::new(127.5)); // 50% fader
        let pid = ee.registry.register("F1.Dimmer".into(), p.clone(), super::super::registry::ParamCategory::Fixture);
        let pb_pid = ee.registry.register("PB1".into(), pb.clone(), super::super::registry::ParamCategory::Input);

        // Add Follow Multiply on PB1 (goes to slot 1)
        ee.add_effect_at(
            pid,
            EffectFn::Follow {
                source: pb_pid,
                delay: EffectDuration::zero(),
                offset: 0.0,
                scale: Some(1.0 / 255.0),
            },
            MathOp::Multiply,
            0.0,
            Origin::Playback("PB1".into()),
            0.0,
            false,
            t0,
        );

        // Add Ease 0 -> 100 over 2s (goes to slot 0)
        ee.add_effect_at(
            pid,
            EffectFn::Ease {
                from_val: Some(0.0),
                to_val: 100.0,
                duration: EffectDuration::seconds(2.0),
                easing: Easing::Linear,
            },
            MathOp::Replace,
            0.0,
            Origin::Playback("PB1".into()),
            0.0,
            false,
            t0,
        );

        // At t=1s, Ease is at 50.0, Follow multiplies by 0.5 -> output should be ~25.0
        ee.tick_at(t0 + Duration::from_secs(1), 2.0, 120.0);
        assert!((p.load() - 25.0).abs() < 1e-2, "Expected ~25.0, got {}", p.load());
    }

    #[test]
    fn test_n1_ease_first_tick_uses_add_time_not_prev_tick() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(100.0));
        let pid = ee.registry.register("ch.1".into(), p.clone(), super::super::registry::ParamCategory::Channel);

        // Add Ease 15ms AFTER previous tick (t0)
        ee.add_effect_at(
            pid,
            EffectFn::Ease {
                from_val: Some(0.0),
                to_val: 100.0,
                duration: EffectDuration::seconds(1.0),
                easing: Easing::Linear,
            },
            MathOp::Replace,
            0.0,
            Origin::Cue("q1".into()),
            0.0,
            false,
            t0 + Duration::from_millis(15),
        );

        // Next tick happens 5ms after Ease was added (at t0 + 20ms) -> progress should be 5ms/1000ms = 0.5
        ee.tick_at(t0 + Duration::from_millis(20), 0.04, 120.0);
        assert!((p.load() - 0.5).abs() < 1e-3, "Expected 0.5 (5ms), got {}", p.load());
    }
}

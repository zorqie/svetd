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
        Self {
            registry: ParamRegistry::new(),
            slots: Vec::new(),
            param_slots: HashMap::new(),
            history: VecDeque::with_capacity(250),
            max_history_frames: 250, // ~5 seconds at 50fps
            next_effect_id: 0,
            next_fx_name_id: 0,
            effect_owned_params: HashMap::new(),
            last_tick: Instant::now(),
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
        // Validate Follow MathOp restriction
        if matches!(&effect, EffectFn::Follow { .. }) {
            assert!(
                matches!(operation, MathOp::Add | MathOp::Multiply),
                "Follow effect only supports Add or Multiply operations"
            );
        }

        if replace {
            self.clear_effects_for(param_id);
        }

        let effect_id = self.next_effect_id();

        // Determine slot depth: one past the current max for this param
        let slot_depth = self
            .param_slots
            .get(&param_id)
            .and_then(|slots| slots.last().copied())
            .map(|s| s + 1)
            .unwrap_or(0);

        // Capture start value for Fade
        let start_val = self.registry.load(param_id);

        // Initialize random state if needed
        let mut state = EffectState::new(start_beat, start_val);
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
            state,
        };

        // Ensure we have enough slot levels
        while self.slots.len() <= slot_depth {
            self.slots.push(Vec::new());
        }

        self.slots[slot_depth].push(SlotEntry { param_id, instance });

        self.param_slots
            .entry(param_id)
            .or_insert_with(Vec::new)
            .push(slot_depth);

        effect_id
    }

    /// Remove all effects for a specific parameter.
    pub fn clear_effects_for(&mut self, param_id: ParamId) {
        if let Some(depths) = self.param_slots.remove(&param_id) {
            for depth in depths {
                if let Some(slot) = self.slots.get_mut(depth) {
                    slot.retain(|e| e.param_id != param_id);
                }
            }
        }
        // Clear fx on the underlying FloatParam
        if let Some(param) = self.registry.get_param(param_id) {
            param.clear_fx();
        }
    }

    /// Remove all effects with the given origin.
    pub fn remove_origin(&mut self, origin: &Origin) {
        let mut affected_params = HashSet::new();

        for slot in &mut self.slots {
            slot.retain(|entry| {
                if entry.instance.origin == *origin {
                    affected_params.insert(entry.param_id);
                    false
                } else {
                    true
                }
            });
        }

        // Rebuild param_slots for affected params
        for param_id in &affected_params {
            self.rebuild_param_slots(*param_id);
            // If no more effects, clear fx
            if !self.param_slots.contains_key(param_id) {
                if let Some(param) = self.registry.get_param(*param_id) {
                    param.clear_fx();
                }
            }
        }

        // GC effect-owned params
        self.gc_effect_params(origin);
    }

    /// Remove all effects except programmer and blind.
    pub fn clear_live(&mut self) {
        let mut affected_params = HashSet::new();

        for slot in &mut self.slots {
            slot.retain(|entry| {
                let keep = match &entry.instance.origin {
                    Origin::Cue(id) => id == "programmer" || id == "blind",
                    _ => false,
                };
                if !keep {
                    affected_params.insert(entry.param_id);
                }
                keep
            });
        }

        for param_id in &affected_params {
            self.rebuild_param_slots(*param_id);
            if !self.param_slots.contains_key(param_id) {
                if let Some(param) = self.registry.get_param(*param_id) {
                    param.clear_fx();
                }
            }
        }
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

    /// Remove effect-owned params whose owning effect's origin has been removed.
    fn gc_effect_params(&mut self, origin: &Origin) {
        // For now, we don't track origin→effect_id mapping for owned params.
        // This will be implemented when modulated sub-effects are wired up.
        // The simple case (all literals) needs no GC.
        let _ = origin;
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
            EffectFn::Fade { duration, .. } => match duration {
                EffectDuration::Seconds(ParamRef::Param(id))
                | EffectDuration::Beats(ParamRef::Param(id)) => out.push(*id),
                _ => {}
            },
            EffectFn::Static { .. } => {}
        }
    }

    /// Main tick — slot-major evaluation.
    pub fn tick(&mut self, current_beat: f32, tempo_bpm: f32) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let ctx = TickContext {
            dt,
            beat_delta: dt * tempo_bpm / 60.0,
            tempo_bpm,
            now,
            current_beat,
        };

        // Slot-major evaluation: evaluate ALL effects at slot 0, then slot 1, etc.
        // This ensures that parameters evaluated in earlier slots are available
        // for later slots (e.g. Follow, modulated params).
        //
        // We iterate by index to avoid borrow conflicts between slots (mut)
        // and registry/history (shared read).
        for slot_idx in 0..self.slots.len() {
            for entry_idx in 0..self.slots[slot_idx].len() {
                let param_id = self.slots[slot_idx][entry_idx].param_id;
                let input = self.registry.load(param_id);

                let output = self.slots[slot_idx][entry_idx].instance.evaluate(
                    input,
                    &ctx,
                    &self.registry,
                    &self.history,
                );

                let final_val = self.slots[slot_idx][entry_idx]
                    .instance
                    .operation
                    .apply(input, output);

                // Write to the underlying FloatParam
                if let Some(param) = self.registry.get_param(param_id) {
                    param.set_fx(
                        final_val,
                        self.slots[slot_idx][entry_idx].instance.operation.to_u8(),
                    );
                }
            }
        }

        // Retire completed effects (Fade → promote to base, remove from slot)
        self.retire_completed();

        // Push history snapshot for Follow effects
        self.push_history();
    }

    /// Retire completed effects (e.g. Fade that reached its target).
    fn retire_completed(&mut self) {
        let mut retired_params = HashSet::new();

        for slot in &mut self.slots {
            slot.retain(|entry| {
                if entry.instance.state.completed {
                    // Promote final value to base
                    if let EffectFn::Fade { to_val, .. } = &entry.instance.effect {
                        if let Some(param) = self.registry.get_param(entry.param_id) {
                            param.store(*to_val);
                            param.clear_fx();
                        }
                    }
                    retired_params.insert(entry.param_id);
                    false
                } else {
                    true
                }
            });
        }

        // Rebuild param_slots for retired params
        for param_id in retired_params {
            self.rebuild_param_slots(param_id);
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

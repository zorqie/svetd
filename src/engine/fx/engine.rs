use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use super::instance::{
    eval_wave_sample, peek_raw_cycle_for_duration, EffectFn, EffectInstance, EffectState,
    TickContext,
};
use super::registry::ParamRegistry;
use super::types::*;
use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};
use crate::engine::workspace::Origin;

/// Per-parameter pipeline entry in a slot.
struct SlotEntry {
    param_id: ParamId,
    instance: EffectInstance,
}

/// Unique identifier for a runtime `EffectGroup` linking sibling effect instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectGroupId(pub u32);

/// Tracks all `EffectInstance`s spawned by one effect command in user target order.
#[derive(Debug, Clone)]
pub struct EffectGroup {
    pub id: EffectGroupId,
    pub origin: Origin,
    pub target_order: Vec<ParamId>,
    pub effect_ids: Vec<EffectId>,
    pub paused: bool,
}

/// Outcome of applying a live `FxControl` against active `EffectGroup`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FxControlResult {
    Applied(usize),
    PartialMatch,
    NoMatch,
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

    /// Runtime effect groups linking sibling instances spawned by one command.
    effect_groups: HashMap<EffectGroupId, EffectGroup>,

    /// Counter for generating unique EffectGroupIds.
    next_group_id: u32,

    /// Seed state for random wave direction selection.
    wave_rng_state: u64,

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
            effect_groups: HashMap::new(),
            next_group_id: 0,
            wave_rng_state: 0x9E37_79B9_7F4A_7C15,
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
            EffectFn::Wave { direction, .. } => {
                state.resolved_direction = match direction {
                    WaveDirection::Backward => WaveDirection::Backward,
                    WaveDirection::Bounce => WaveDirection::Bounce,
                    WaveDirection::Random => {
                        self.wave_rng_state ^= self.wave_rng_state << 13;
                        self.wave_rng_state ^= self.wave_rng_state >> 7;
                        self.wave_rng_state ^= self.wave_rng_state << 17;
                        if self.wave_rng_state & 1 == 0 {
                            WaveDirection::Forward
                        } else {
                            WaveDirection::Backward
                        }
                    }
                    WaveDirection::Forward | WaveDirection::Alternate => WaveDirection::Forward,
                };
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

    /// Register a runtime `EffectGroup` linking sibling effect instances spawned together.
    pub fn register_effect_group(
        &mut self,
        origin: Origin,
        target_order: Vec<ParamId>,
        effect_ids: Vec<EffectId>,
    ) -> EffectGroupId {
        let id = EffectGroupId(self.next_group_id);
        self.next_group_id += 1;
        self.effect_groups.insert(
            id,
            EffectGroup {
                id,
                origin,
                target_order,
                effect_ids,
                paused: false,
            },
        );
        id
    }

    /// Remove `EffectGroup` entries whose member instances have all been removed/retired.
    fn prune_dead_groups(&mut self) {
        if self.effect_groups.is_empty() {
            return;
        }
        let live_eids: HashSet<EffectId> = self
            .slots
            .iter()
            .flat_map(|s| s.iter().map(|e| e.instance.id))
            .collect();
        self.effect_groups
            .retain(|_, g| g.effect_ids.iter().any(|eid| live_eids.contains(eid)));
    }

    fn reanchor_wave_bias(&self, inst: &mut EffectInstance, current_beat: f32) {
        let EffectFn::Wave {
            time,
            offset,
            loops,
            ..
        } = &inst.effect
        else {
            return;
        };
        if loops.filter(|&n| n > 0).is_some() {
            return;
        }
        let (period_idx, raw_t) =
            peek_raw_cycle_for_duration(time, *offset, &inst.state, current_beat, &self.registry);
        let base_pt = match inst.state.resolved_direction {
            WaveDirection::Backward => 1.0 - raw_t,
            WaveDirection::Bounce => {
                if period_idx.rem_euclid(2) == 0 {
                    raw_t
                } else {
                    1.0 - raw_t
                }
            }
            _ => raw_t,
        };
        inst.state.wave_phase_bias = (inst.state.wave_last_pt - base_pt).rem_euclid(1.0);
    }

    fn refresh_wave_last_val(&self, inst: &mut EffectInstance, param_id: ParamId) {
        let EffectFn::Wave {
            shape,
            height,
            width,
            ..
        } = &inst.effect
        else {
            return;
        };
        let category = self
            .registry
            .get_entry(param_id)
            .map(|e| &e.category)
            .unwrap_or(&super::registry::ParamCategory::Fixture);
        let h_pct = height.resolve(&self.registry);
        let w = (width.resolve(&self.registry) / 100.0).max(1e-4);
        let scaled_height = match (inst.operation, category) {
            (MathOp::Multiply, _) => h_pct / 100.0,
            (_, super::registry::ParamCategory::Effect) => h_pct,
            _ => (h_pct / 100.0) * WAVE_PARAM_FULL_SCALE,
        };
        let u_k = (inst.state.wave_last_pt - inst.phase_offset).rem_euclid(1.0);
        inst.state.wave_last_val = scaled_height * eval_wave_sample(*shape, u_k, w);
    }

    /// Apply a live `FxControl` to all active `EffectGroup`s whose target set exactly matches `target_pids`.
    /// Rejects partial-subset overlaps with `FxControlResult::PartialMatch`.
    pub fn apply_fx_control(
        &mut self,
        target_pids: &[ParamId],
        control: &FxControl,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> FxControlResult {
        if target_pids.is_empty() {
            return FxControlResult::NoMatch;
        }
        let target_set: HashSet<ParamId> = target_pids.iter().copied().collect();

        self.prune_dead_groups();

        let mut matching_ids = Vec::new();
        let mut saw_partial = false;
        for (gid, grp) in &self.effect_groups {
            let grp_set: HashSet<ParamId> = grp.target_order.iter().copied().collect();
            if grp_set == target_set {
                matching_ids.push(*gid);
            } else if !grp_set.is_disjoint(&target_set) {
                saw_partial = true;
            }
        }

        if matching_ids.is_empty() {
            return if saw_partial {
                FxControlResult::PartialMatch
            } else {
                FxControlResult::NoMatch
            };
        }

        let mut affected_params = HashSet::new();

        for gid in &matching_ids {
            let Some(group) = self.effect_groups.get(gid).cloned() else {
                continue;
            };
            let member_set: HashSet<EffectId> = group.effect_ids.iter().copied().collect();

            match control {
                FxControl::Pause => {
                    if let Some(g) = self.effect_groups.get_mut(gid) {
                        g.paused = true;
                    }
                    for slot in &mut self.slots {
                        for e in slot {
                            if member_set.contains(&e.instance.id) {
                                e.instance.state.paused = true;
                            }
                        }
                    }
                }
                FxControl::Resume => {
                    if let Some(g) = self.effect_groups.get_mut(gid) {
                        g.paused = false;
                    }
                    let mut biases: Vec<(EffectId, f32)> = Vec::new();
                    for slot in &self.slots {
                        for e in slot {
                            if member_set.contains(&e.instance.id) {
                                let mut tmp = e.instance.clone();
                                self.reanchor_wave_bias(&mut tmp, current_beat);
                                biases.push((e.instance.id, tmp.state.wave_phase_bias));
                            }
                        }
                    }
                    let bias_map: HashMap<EffectId, f32> = biases.into_iter().collect();
                    for slot in &mut self.slots {
                        for e in slot {
                            if let Some(&b) = bias_map.get(&e.instance.id) {
                                e.instance.state.paused = false;
                                e.instance.state.last_eval_time = Some(now);
                                e.instance.state.wave_phase_bias = b;
                            }
                        }
                    }
                }
                FxControl::Reverse | FxControl::SetDirection(_) => {
                    let resolved_override = match control {
                        FxControl::SetDirection(WaveDirection::Random) => {
                            self.wave_rng_state ^= self.wave_rng_state << 13;
                            self.wave_rng_state ^= self.wave_rng_state >> 7;
                            self.wave_rng_state ^= self.wave_rng_state << 17;
                            Some(if self.wave_rng_state & 1 == 0 {
                                WaveDirection::Forward
                            } else {
                                WaveDirection::Backward
                            })
                        }
                        FxControl::SetDirection(d) => Some(*d),
                        _ => None,
                    };

                    let mut updates: Vec<(EffectId, WaveDirection, f32)> = Vec::new();
                    for slot in &self.slots {
                        for e in slot {
                            if member_set.contains(&e.instance.id) {
                                let mut tmp = e.instance.clone();
                                let new_dir = match (control, resolved_override) {
                                    (FxControl::Reverse, _) => match tmp.state.resolved_direction {
                                        WaveDirection::Forward => WaveDirection::Backward,
                                        WaveDirection::Backward => WaveDirection::Forward,
                                        other => other,
                                    },
                                    (FxControl::SetDirection(WaveDirection::Alternate), _) => {
                                        match tmp.state.resolved_direction {
                                            WaveDirection::Forward => WaveDirection::Backward,
                                            WaveDirection::Backward => WaveDirection::Forward,
                                            other => other,
                                        }
                                    }
                                    (_, Some(d)) => d,
                                    _ => tmp.state.resolved_direction,
                                };
                                tmp.state.resolved_direction = new_dir;
                                self.reanchor_wave_bias(&mut tmp, current_beat);
                                updates.push((e.instance.id, new_dir, tmp.state.wave_phase_bias));
                            }
                        }
                    }
                    let upd_map: HashMap<EffectId, (WaveDirection, f32)> =
                        updates.into_iter().map(|(id, d, b)| (id, (d, b))).collect();
                    for slot in &mut self.slots {
                        for e in slot {
                            if let Some(&(new_dir, bias)) = upd_map.get(&e.instance.id) {
                                e.instance.state.resolved_direction = new_dir;
                                e.instance.state.wave_phase_bias = bias;
                                if let EffectFn::Wave { direction, .. } = &mut e.instance.effect {
                                    *direction = match control {
                                        FxControl::SetDirection(d) => *d,
                                        _ => new_dir,
                                    };
                                }
                                affected_params.insert(e.param_id);
                            }
                        }
                    }
                }
                FxControl::Mutate(patches) => {
                    let mut scaled_fx_params: HashSet<ParamId> = HashSet::new();
                    let mut layout_changed = false;
                    let mut reanchor_needed = false;
                    let mut op_changed = false;
                    let mut new_layout_params: Option<(usize, usize, bool, PhaseSpread)> = None;

                    for slot in &mut self.slots {
                        for e in slot {
                            if !member_set.contains(&e.instance.id) {
                                continue;
                            }
                            let EffectFn::Wave {
                                shape,
                                height,
                                time,
                                width,
                                phase,
                                split,
                                mirror,
                                group_by,
                                direction,
                                offset,
                                loops,
                            } = &mut e.instance.effect
                            else {
                                continue;
                            };
                            for patch in patches {
                                match patch {
                                    FxParamPatch::Shape(s) => *shape = *s,
                                    FxParamPatch::Height(FxPatchValue::Absolute(v)) => {
                                        match *height {
                                            ParamRef::Param(pid) => {
                                                if let Some(p) = self.registry.get_param(pid) {
                                                    p.store_without_timestamp(*v);
                                                }
                                            }
                                            _ => *height = ParamRef::Literal(*v),
                                        }
                                    }
                                    FxParamPatch::Height(FxPatchValue::Multiply(m)) => {
                                        match height {
                                            ParamRef::Literal(v) => *v *= *m,
                                            ParamRef::Param(pid) => {
                                                if scaled_fx_params.insert(*pid) {
                                                    if let Some(p) = self.registry.get_param(*pid) {
                                                        let cur = p.load_base();
                                                        p.store_without_timestamp(cur * *m);
                                                    }
                                                }
                                            }
                                            ParamRef::SubEffect(_) => {}
                                        }
                                    }
                                    FxParamPatch::Time(FxPatchValue::Absolute(d)) => {
                                        *time = d.clone();
                                        reanchor_needed = true;
                                    }
                                    FxParamPatch::Time(FxPatchValue::Multiply(m)) => {
                                        match time {
                                            EffectDuration::Seconds(ParamRef::Literal(v))
                                            | EffectDuration::Beats(ParamRef::Literal(v)) => {
                                                *v = (*v * *m).max(1e-4);
                                            }
                                            EffectDuration::Seconds(ParamRef::Param(pid))
                                            | EffectDuration::Beats(ParamRef::Param(pid)) => {
                                                if scaled_fx_params.insert(*pid) {
                                                    if let Some(p) = self.registry.get_param(*pid) {
                                                        let cur = p.load_base();
                                                        p.store_without_timestamp(
                                                            (cur * *m).max(1e-4),
                                                        );
                                                    }
                                                }
                                            }
                                            _ => {}
                                        }
                                        reanchor_needed = true;
                                    }
                                    FxParamPatch::Width(FxPatchValue::Absolute(v)) => {
                                        match *width {
                                            ParamRef::Param(pid) => {
                                                if let Some(p) = self.registry.get_param(pid) {
                                                    p.store_without_timestamp(*v);
                                                }
                                            }
                                            _ => *width = ParamRef::Literal(*v),
                                        }
                                    }
                                    FxParamPatch::Width(FxPatchValue::Multiply(m)) => {
                                        match width {
                                            ParamRef::Literal(v) => *v *= *m,
                                            ParamRef::Param(pid) => {
                                                if scaled_fx_params.insert(*pid) {
                                                    if let Some(p) = self.registry.get_param(*pid) {
                                                        let cur = p.load_base();
                                                        p.store_without_timestamp(cur * *m);
                                                    }
                                                }
                                            }
                                            ParamRef::SubEffect(_) => {}
                                        }
                                    }
                                    FxParamPatch::Phase(FxPatchValue::Absolute(p)) => {
                                        *phase = *p;
                                        layout_changed = true;
                                    }
                                    FxParamPatch::Phase(FxPatchValue::Multiply(m)) => {
                                        if let PhaseSpread::Percent(p) = phase {
                                            *p *= *m;
                                            layout_changed = true;
                                        }
                                    }
                                    FxParamPatch::Op(op) => {
                                        e.instance.operation = *op;
                                        op_changed = true;
                                    }
                                    FxParamPatch::Split(n) => {
                                        *split = (*n).max(1);
                                        layout_changed = true;
                                    }
                                    FxParamPatch::Mirror(b) => {
                                        *mirror = *b;
                                        layout_changed = true;
                                    }
                                    FxParamPatch::GroupBy(n) => {
                                        *group_by = (*n).max(1);
                                        layout_changed = true;
                                    }
                                    FxParamPatch::Direction(dir) => {
                                        *direction = *dir;
                                        e.instance.state.resolved_direction = match *dir {
                                            WaveDirection::Backward => WaveDirection::Backward,
                                            WaveDirection::Bounce => WaveDirection::Bounce,
                                            WaveDirection::Alternate => {
                                                match e.instance.state.resolved_direction {
                                                    WaveDirection::Forward => {
                                                        WaveDirection::Backward
                                                    }
                                                    WaveDirection::Backward => {
                                                        WaveDirection::Forward
                                                    }
                                                    other => other,
                                                }
                                            }
                                            _ => WaveDirection::Forward,
                                        };
                                        reanchor_needed = true;
                                    }
                                    FxParamPatch::Offset(off) => {
                                        *offset = *off;
                                        reanchor_needed = true;
                                    }
                                    FxParamPatch::Loops(l) => *loops = *l,
                                }
                            }
                            if new_layout_params.is_none() {
                                new_layout_params = Some((*group_by, *split, *mirror, *phase));
                            }
                            affected_params.insert(e.param_id);
                        }
                    }

                    if layout_changed {
                        if let Some((gb, sp, mir, ph)) = new_layout_params {
                            self.wave_rng_state ^= self.wave_rng_state << 13;
                            self.wave_rng_state ^= self.wave_rng_state >> 7;
                            self.wave_rng_state ^= self.wave_rng_state << 17;
                            let offs = compute_wave_offsets(
                                group.effect_ids.len(),
                                gb,
                                sp,
                                mir,
                                ph,
                                self.wave_rng_state,
                            );
                            let min_off = offs.iter().copied().fold(f32::INFINITY, f32::min);
                            let max_off = offs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                            let min_off = if min_off.is_finite() { min_off } else { 0.0 };
                            let max_off = if max_off.is_finite() { max_off } else { 0.0 };
                            let off_map: HashMap<EffectId, f32> =
                                group.effect_ids.iter().copied().zip(offs).collect();
                            for slot in &mut self.slots {
                                for e in slot {
                                    if let Some(&off) = off_map.get(&e.instance.id) {
                                        e.instance.phase_offset = off;
                                        e.instance.state.wave_min_offset = min_off;
                                        e.instance.state.wave_max_offset = max_off;
                                    }
                                }
                            }
                        }
                    }

                    if reanchor_needed {
                        let mut biases: Vec<(EffectId, f32)> = Vec::new();
                        for slot in &self.slots {
                            for e in slot {
                                if member_set.contains(&e.instance.id) {
                                    let mut tmp = e.instance.clone();
                                    self.reanchor_wave_bias(&mut tmp, current_beat);
                                    biases.push((e.instance.id, tmp.state.wave_phase_bias));
                                }
                            }
                        }
                        let bias_map: HashMap<EffectId, f32> = biases.into_iter().collect();
                        for slot in &mut self.slots {
                            for e in slot {
                                if let Some(&b) = bias_map.get(&e.instance.id) {
                                    e.instance.state.wave_phase_bias = b;
                                }
                            }
                        }
                    }

                    let mut refreshed: Vec<(EffectId, f32)> = Vec::new();
                    for slot in &self.slots {
                        for e in slot {
                            if member_set.contains(&e.instance.id) {
                                let mut tmp = e.instance.clone();
                                self.refresh_wave_last_val(&mut tmp, e.param_id);
                                refreshed.push((e.instance.id, tmp.state.wave_last_val));
                            }
                        }
                    }
                    let ref_map: HashMap<EffectId, f32> = refreshed.into_iter().collect();
                    for slot in &mut self.slots {
                        for e in slot {
                            if let Some(&val) = ref_map.get(&e.instance.id) {
                                e.instance.state.wave_last_val = val;
                            }
                        }
                    }

                    if op_changed {
                        for &pid in &group.target_order {
                            self.update_suppression(pid, None, bpm);
                        }
                    }
                }
            }
        }

        for pid in affected_params {
            self.recompute_param_fx(pid, bpm);
        }

        FxControlResult::Applied(matching_ids.len())
    }

    /// Stamp group-resolved direction and offset bounds onto a bound `Wave` instance.
    pub fn set_wave_state(
        &mut self,
        eid: EffectId,
        resolved_dir: WaveDirection,
        min_offset: f32,
        max_offset: f32,
    ) {
        for slot in &mut self.slots {
            if let Some(entry) = slot.iter_mut().find(|e| e.instance.id == eid) {
                entry.instance.state.resolved_direction = resolved_dir;
                entry.instance.state.wave_min_offset = min_offset;
                entry.instance.state.wave_max_offset = max_offset;
                return;
            }
        }
    }

    /// Returns true if any non-Ease, non-master effect for `origin` is still bound on `pids`.
    pub fn has_non_master_effects_for(&self, origin: &Origin, pids: &[ParamId]) -> bool {
        self.slots.iter().any(|slot| {
            slot.iter().any(|e| {
                &e.instance.origin == origin
                    && !matches!(e.instance.effect, EffectFn::Ease { .. })
                    && !e.instance.is_origin_master()
                    && pids.contains(&e.param_id)
            })
        })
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
        let mut has_fx = false;
        for &slot_idx in depths {
            if let Some(slot) = self.slots.get(slot_idx) {
                for entry in slot {
                    if entry.param_id == param_id && !entry.instance.suppressed {
                        let out =
                            entry
                                .instance
                                .peek_value(&self.registry, &self.history, tempo_bpm);
                        val = entry.instance.operation.apply(val, out);
                        has_fx = true;
                    }
                }
            }
        }
        if let Some(param) = self.registry.get_param(param_id) {
            if has_fx {
                param.set_fx(val);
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
        self.prune_dead_groups();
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
                    let new_suppressed =
                        controlling_origin.map(|o| o.root()) != Some(&e.instance.origin);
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
        self.prune_dead_groups();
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
            EffectFn::Wave {
                height,
                width,
                time,
                ..
            } => {
                if let ParamRef::Param(id) = height {
                    out.push(*id);
                }
                if let ParamRef::Param(id) = width {
                    out.push(*id);
                }
                match time {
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

                let category = self
                    .registry
                    .get_entry(param_id)
                    .map(|e| &e.category)
                    .unwrap_or(&super::registry::ParamCategory::Fixture);
                let output = self.slots[slot_idx][entry_idx].instance.evaluate(
                    input,
                    &ctx,
                    &self.registry,
                    &self.history,
                    category,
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
                    param.set_fx(final_val);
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

    #[test]
    fn test_b044_mathop_short_serialization_and_aliases() {
        assert_eq!(serde_json::to_string(&MathOp::Add).unwrap(), "\"Add\"");
        assert_eq!(serde_json::to_string(&MathOp::Subtract).unwrap(), "\"Sub\"");
        assert_eq!(serde_json::to_string(&MathOp::Multiply).unwrap(), "\"Mul\"");
        assert_eq!(serde_json::to_string(&MathOp::Replace).unwrap(), "\"Abs\"");

        assert_eq!(serde_json::from_str::<MathOp>("\"Add\"").unwrap(), MathOp::Add);
        assert_eq!(serde_json::from_str::<MathOp>("\"Sub\"").unwrap(), MathOp::Subtract);
        assert_eq!(serde_json::from_str::<MathOp>("\"Subtract\"").unwrap(), MathOp::Subtract);
        assert_eq!(serde_json::from_str::<MathOp>("\"Mul\"").unwrap(), MathOp::Multiply);
        assert_eq!(serde_json::from_str::<MathOp>("\"Multiply\"").unwrap(), MathOp::Multiply);
        assert_eq!(serde_json::from_str::<MathOp>("\"Abs\"").unwrap(), MathOp::Replace);
        assert_eq!(serde_json::from_str::<MathOp>("\"Replace\"").unwrap(), MathOp::Replace);
        assert_eq!(serde_json::from_str::<MathOp>("\"Absolute\"").unwrap(), MathOp::Replace);
    }

    #[test]
    fn test_b044_random_global_beat_sync_and_offset() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p1 = Arc::new(FloatParam::new(0.0));
        let p2 = Arc::new(FloatParam::new(0.0));
        let p3 = Arc::new(FloatParam::new(0.0));
        let id1 = ee.registry.register("F1.Dimmer".into(), p1.clone(), super::super::registry::ParamCategory::Fixture);
        let id2 = ee.registry.register("F2.Dimmer".into(), p2.clone(), super::super::registry::ParamCategory::Fixture);
        let id3 = ee.registry.register("F3.Dimmer".into(), p3.clone(), super::super::registry::ParamCategory::Fixture);

        let make_rnd = |offset: f32| EffectFn::Random {
            min: ParamRef::Literal(10.0),
            max: ParamRef::Literal(200.0),
            duration: EffectDuration::beats(2.0),
            easing: Easing::Step,
            zero_return: false,
            beat_offset: offset,
        };

        let last_period_of = |ee: &EffectEngine, pid: ParamId| -> i64 {
            ee.slots
                .iter()
                .flat_map(|s| s.iter())
                .find(|e| e.param_id == pid)
                .unwrap()
                .instance
                .state
                .random_state
                .as_ref()
                .unwrap()
                .last_period
        };

        // Start p1 at beat 40.0, p3 (offset +0.5b) at beat 40.0 -> at 40.1 p1=20, p3=19
        ee.add_effect_at(id1, make_rnd(0.0), MathOp::Replace, 0.0, Origin::Cue("q1".into()), 40.0, false, t0);
        ee.add_effect_at(id3, make_rnd(0.5), MathOp::Replace, 0.0, Origin::Cue("q3".into()), 40.0, false, t0);
        ee.tick_at(t0 + Duration::from_millis(10), 40.1, 120.0);
        assert_eq!(last_period_of(&ee, id1), 20);
        assert_eq!(last_period_of(&ee, id3), 19);

        // Start p2 staggered at beat 40.75 -> at 40.8 p1=20, p2=20, and p3 crossed its 40.5 boundary -> 20
        ee.add_effect_at(id2, make_rnd(0.0), MathOp::Replace, 0.0, Origin::Cue("q2".into()), 40.75, false, t0 + Duration::from_millis(375));
        ee.tick_at(t0 + Duration::from_millis(400), 40.8, 120.0);
        assert_eq!(last_period_of(&ee, id1), 20);
        assert_eq!(last_period_of(&ee, id2), 20);
        assert_eq!(last_period_of(&ee, id3), 20);

        // At beat 42.1: BOTH staggered p1 and p2 advance to period 21 together; p3 (+0.5b offset) is STILL in period 20!
        ee.tick_at(t0 + Duration::from_millis(1050), 42.1, 120.0);
        assert_eq!(last_period_of(&ee, id1), 21);
        assert_eq!(last_period_of(&ee, id2), 21);
        assert_eq!(last_period_of(&ee, id3), 20);

        // At beat 42.6: p3 advances to period 21 (delayed by +0.5b)
        ee.tick_at(t0 + Duration::from_millis(1300), 42.6, 120.0);
        assert_eq!(last_period_of(&ee, id3), 21);
    }

    #[test]
    fn test_b044_random_bpm_change_no_period_jump() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(0.0));
        let pid = ee.registry.register("F1.Dimmer".into(), p.clone(), super::super::registry::ParamCategory::Fixture);

        // 1. Static beat duration across dramatic BPM swings (120 -> 60 -> 180)
        ee.add_effect_at(
            pid,
            EffectFn::Random {
                min: ParamRef::Literal(0.0),
                max: ParamRef::Literal(255.0),
                duration: EffectDuration::beats(2.0),
                easing: Easing::Linear,
                zero_return: false,
                beat_offset: 0.0,
            },
            MathOp::Replace,
            0.0,
            Origin::Cue("q1".into()),
            40.0,
            false,
            t0,
        );

        let get_period = |ee: &EffectEngine, target: ParamId| -> i64 {
            ee.slots
                .iter()
                .flat_map(|s| s.iter())
                .find(|e| e.param_id == target)
                .unwrap()
                .instance
                .state
                .random_state
                .as_ref()
                .unwrap()
                .last_period
        };

        ee.tick_at(t0 + Duration::from_millis(250), 40.5, 120.0);
        assert_eq!(get_period(&ee, pid), 20);

        // Tempo drops to 60 BPM while beat continues smoothly to 41.0 -> MUST stay period 20
        ee.tick_at(t0 + Duration::from_millis(750), 41.0, 60.0);
        assert_eq!(get_period(&ee, pid), 20);

        // Tempo jumps to 180 BPM while beat continues to 41.5 -> MUST stay period 20
        ee.tick_at(t0 + Duration::from_millis(917), 41.5, 180.0);
        assert_eq!(get_period(&ee, pid), 20);

        // Crossing 42.0 advances to period 21
        ee.tick_at(t0 + Duration::from_millis(1100), 42.05, 180.0);
        assert_eq!(get_period(&ee, pid), 21);

        // 2. Dynamic modulated beat duration integrates via beat_delta without jumping when duration changes
        let dur_p = Arc::new(FloatParam::new(2.0));
        let dur_pid = ee.registry.register("_fx.dur".into(), dur_p.clone(), super::super::registry::ParamCategory::Effect);
        let p_dyn = Arc::new(FloatParam::new(0.0));
        let dyn_pid = ee.registry.register("F2.Dimmer".into(), p_dyn.clone(), super::super::registry::ParamCategory::Fixture);

        ee.add_effect_at(
            dyn_pid,
            EffectFn::Random {
                min: ParamRef::Literal(0.0),
                max: ParamRef::Literal(255.0),
                duration: EffectDuration::Beats(ParamRef::Param(dur_pid)),
                easing: Easing::Linear,
                zero_return: false,
                beat_offset: 0.0,
            },
            MathOp::Replace,
            0.0,
            Origin::Cue("q2".into()),
            40.0,
            false,
            t0 + Duration::from_millis(1100),
        );

        // Initialize at start_beat=40.0, current_beat=42.05 with dur=2.0 -> 21.025 -> period 21
        ee.tick_at(t0 + Duration::from_millis(1100), 42.05, 120.0);
        let p_before = get_period(&ee, dyn_pid);
        assert_eq!(p_before, 21);
        // Changing duration (4.0b -> 1.0b) with tiny dt integrates smoothly without jumping period
        dur_p.store_without_timestamp(4.0);
        ee.tick_at(t0 + Duration::from_millis(1110), 42.07, 120.0);
        assert_eq!(get_period(&ee, dyn_pid), p_before);
        dur_p.store_without_timestamp(1.0);
        ee.tick_at(t0 + Duration::from_millis(1120), 42.09, 120.0);
        assert_eq!(get_period(&ee, dyn_pid), p_before);
    }

    #[test]
    fn test_b045_wave_shapes_width_and_negative_height() {
        // Verify all 6 shapes at key phase points
        assert!((WaveShape::Sine.eval(0.0) - 0.0).abs() < 1e-5);
        assert!((WaveShape::Sine.eval(0.25) - 1.0).abs() < 1e-5);
        assert!((WaveShape::Sine.eval(0.75) + 1.0).abs() < 1e-5);

        assert!((WaveShape::Bell.eval(0.0) - 0.0).abs() < 1e-5);
        assert!((WaveShape::Bell.eval(0.5) - 1.0).abs() < 1e-5);

        assert!((WaveShape::Triangle.eval(0.0) - 0.0).abs() < 1e-5);
        assert!((WaveShape::Triangle.eval(0.5) - 1.0).abs() < 1e-5);
        assert!((WaveShape::Triangle.eval(0.75) - 0.5).abs() < 1e-5);

        assert!((WaveShape::RampUp.eval(0.25) - 0.25).abs() < 1e-5);
        assert!((WaveShape::RampDown.eval(0.25) - 0.75).abs() < 1e-5);
        assert!((WaveShape::Square.eval(0.25) - 1.0).abs() < 1e-5);
        assert!((WaveShape::Square.eval(0.75) - 0.0).abs() < 1e-5);

        // Bell with width=200% -> smooth S-curve 0 -> 1 over [0, 1)
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p_scurve = Arc::new(FloatParam::new(0.0));
        let p_narrow = Arc::new(FloatParam::new(0.0));
        let p_neg = Arc::new(FloatParam::new(255.0));
        let p_mul = Arc::new(FloatParam::new(200.0));
        let p_fx = Arc::new(FloatParam::new(0.0));

        let id_s = ee.registry.register("F1.Dimmer".into(), p_scurve.clone(), super::super::registry::ParamCategory::Fixture);
        let id_n = ee.registry.register("F2.Dimmer".into(), p_narrow.clone(), super::super::registry::ParamCategory::Fixture);
        let id_neg = ee.registry.register("F3.Dimmer".into(), p_neg.clone(), super::super::registry::ParamCategory::Fixture);
        let id_mul = ee.registry.register("F4.Dimmer".into(), p_mul.clone(), super::super::registry::ParamCategory::Fixture);
        let id_fx = ee.registry.register("_fx.sub".into(), p_fx.clone(), super::super::registry::ParamCategory::Effect);

        let wave = |shape: WaveShape, h: f32, w: f32| EffectFn::Wave {
            shape,
            height: ParamRef::Literal(h),
            time: EffectDuration::seconds(1.0),
            width: ParamRef::Literal(w),
            phase: PhaseSpread::Percent(0.0),
            split: 1,
            mirror: false,
            group_by: 1,
            direction: WaveDirection::Forward,
            offset: 0.0,
            loops: None,
        };

        ee.add_effect_at(id_s, wave(WaveShape::Bell, 100.0, 200.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 0.0, false, t0);
        ee.add_effect_at(id_n, wave(WaveShape::Bell, 100.0, 25.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 0.0, false, t0);
        ee.add_effect_at(id_neg, wave(WaveShape::Bell, -100.0, 100.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 0.0, false, t0);
        ee.add_effect_at(id_mul, wave(WaveShape::Square, 83.0, 100.0), MathOp::Multiply, 0.0, Origin::Cue("q1".into()), 0.0, false, t0);
        ee.add_effect_at(id_fx, wave(WaveShape::Square, 42.0, 100.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 0.0, false, t0);

        ee.tick_at(t0 + Duration::from_millis(125), 0.25, 120.0);
        assert!((p_narrow.load() - 255.0).abs() < 1e-2, "width=25% Bell peak at t=0.125");
        assert!((p_mul.load() - 166.0).abs() < 1e-2, "op=Mul h=83% on 200 -> 166");
        assert!((p_fx.load() - 42.0).abs() < 1e-2, "Effect category uses height directly");

        ee.tick_at(t0 + Duration::from_millis(500), 1.0, 120.0);
        assert!((p_scurve.load() - 127.5).abs() < 1.0, "width=200% Bell midpoint = 50% (127.5)");
        assert!((p_narrow.load() - 0.0).abs() < 1e-2, "width=25% rests at 0.0");
        assert!((p_neg.load() - 0.0).abs() < 1e-2, "negative height -100% pulls 255 down to 0");

        ee.tick_at(t0 + Duration::from_millis(990), 1.98, 120.0);
        assert!(p_scurve.load() > 250.0, "width=200% Bell approaches 255 at end of period, got {}", p_scurve.load());
    }

    #[test]
    fn test_b045_wave_spatial_layout_group_split_mirror_and_negative_phase() {
        let offs = compute_wave_offsets(16, 2, 1, false, PhaseSpread::Percent(100.0), 1);
        assert_eq!(offs.len(), 16);
        assert!((offs[0] - 0.0).abs() < 1e-5);
        assert!((offs[1] - 0.0).abs() < 1e-5);
        assert!((offs[2] - 0.125).abs() < 1e-5);
        assert!((offs[14] - 0.875).abs() < 1e-5);

        let split = compute_wave_offsets(16, 2, 2, false, PhaseSpread::Percent(100.0), 1);
        assert_eq!(split, vec![0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75]);

        let mirror = compute_wave_offsets(16, 2, 2, true, PhaseSpread::Percent(100.0), 1);
        assert_eq!(mirror, vec![0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 0.75, 0.75, 0.5, 0.5, 0.25, 0.25, 0.0, 0.0]);

        // mirror ignored when split == 1
        let no_mirror = compute_wave_offsets(8, 1, 1, true, PhaseSpread::Percent(100.0), 1);
        let plain = compute_wave_offsets(8, 1, 1, false, PhaseSpread::Percent(100.0), 1);
        assert_eq!(no_mirror, plain);

        // negative phase flips spatial offset sign
        let neg = compute_wave_offsets(4, 1, 1, false, PhaseSpread::Percent(-100.0), 1);
        assert_eq!(neg, vec![0.0, -0.25, -0.5, -0.75]);

        // Random phase groups pairs identically
        let rnd = compute_wave_offsets(6, 2, 1, false, PhaseSpread::Random, 42);
        assert!((rnd[0] - rnd[1]).abs() < 1e-6);
        assert!((rnd[2] - rnd[3]).abs() < 1e-6);
        assert!((rnd[4] - rnd[5]).abs() < 1e-6);
    }

    #[test]
    fn test_b045_wave_directions_beat_sync_and_offset() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let pf = Arc::new(FloatParam::new(0.0));
        let pb = Arc::new(FloatParam::new(0.0));
        let pbo = Arc::new(FloatParam::new(0.0));
        let po = Arc::new(FloatParam::new(0.0));

        let idf = ee.registry.register("F1.Dimmer".into(), pf.clone(), super::super::registry::ParamCategory::Fixture);
        let idb = ee.registry.register("F2.Dimmer".into(), pb.clone(), super::super::registry::ParamCategory::Fixture);
        let idbo = ee.registry.register("F3.Dimmer".into(), pbo.clone(), super::super::registry::ParamCategory::Fixture);
        let ido = ee.registry.register("F4.Dimmer".into(), po.clone(), super::super::registry::ParamCategory::Fixture);

        let w = |dir: WaveDirection, offset: f32| EffectFn::Wave {
            shape: WaveShape::RampUp,
            height: ParamRef::Literal(100.0),
            time: EffectDuration::beats(1.0),
            width: ParamRef::Literal(100.0),
            phase: PhaseSpread::Percent(0.0),
            split: 1,
            mirror: false,
            group_by: 1,
            direction: dir,
            offset,
            loops: None,
        };

        ee.add_effect_at(idf, w(WaveDirection::Forward, 0.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 40.0, false, t0);
        ee.add_effect_at(idb, w(WaveDirection::Backward, 0.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 40.0, false, t0);
        ee.add_effect_at(idbo, w(WaveDirection::Bounce, 0.0), MathOp::Add, 0.0, Origin::Cue("q1".into()), 40.0, false, t0);
        ee.add_effect_at(ido, w(WaveDirection::Forward, 0.5), MathOp::Add, 0.0, Origin::Cue("q1".into()), 40.0, false, t0);

        // Even period (40.2): Forward=0.2, Backward=0.8, Bounce=0.2, Offset(+0.5b delayed)=0.7
        ee.tick_at(t0 + Duration::from_millis(100), 40.2, 120.0);
        assert!((pf.load() - 0.2 * 255.0).abs() < 1e-1);
        assert!((pb.load() - 0.8 * 255.0).abs() < 1e-1);
        assert!((pbo.load() - 0.2 * 255.0).abs() < 1e-1);
        assert!((po.load() - 0.7 * 255.0).abs() < 1e-1);

        // Odd period (41.2): Bounce reverses to 0.8
        ee.tick_at(t0 + Duration::from_millis(600), 41.2, 120.0);
        assert!((pbo.load() - 0.8 * 255.0).abs() < 1e-1);
    }

    #[test]
    fn test_b045_wave_finite_once_loop_n_and_bounce_once_retirement() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);

        // 4 staggered fixtures with `once` (span = 0.75, finishes at 1.75s)
        let offs = compute_wave_offsets(4, 1, 1, false, PhaseSpread::Percent(100.0), 1);
        let mut params = Vec::new();
        for i in 0..4 {
            let p = Arc::new(FloatParam::new(0.0));
            let id = ee.registry.register(format!("F{}.Dimmer", i + 1), p.clone(), super::super::registry::ParamCategory::Fixture);
            let eid = ee.add_effect_at(
                id,
                EffectFn::Wave {
                    shape: WaveShape::Bell,
                    height: ParamRef::Literal(100.0),
                    time: EffectDuration::seconds(1.0),
                    width: ParamRef::Literal(100.0),
                    phase: PhaseSpread::Percent(100.0),
                    split: 1,
                    mirror: false,
                    group_by: 1,
                    direction: WaveDirection::Forward,
                    offset: 0.0,
                    loops: Some(1),
                },
                MathOp::Add,
                offs[i],
                Origin::Cue("q1".into()),
                40.0,
                false,
                t0,
            );
            ee.set_wave_state(eid, WaveDirection::Forward, 0.0, 0.75);
            params.push(p);
        }

        // At t=0.5s: F0 is at peak (255), F2 (offset 0.5) just starting (0)
        ee.tick_at(t0 + Duration::from_millis(500), 41.0, 120.0);
        assert!((params[0].load() - 255.0).abs() < 1e-1);
        assert!((params[2].load() - 0.0).abs() < 1e-1);

        // At t=1.25s: F0 is done & resting at 0, F3 (offset 0.75) is at peak (255), still active
        ee.tick_at(t0 + Duration::from_millis(1250), 42.5, 120.0);
        assert!((params[0].load() - 0.0).abs() < 1e-1);
        assert!((params[3].load() - 255.0).abs() < 1e-1);
        assert!(ee.has_active_effects());

        // At t=1.8s: all retired
        ee.tick_at(t0 + Duration::from_millis(1800), 43.6, 120.0);
        assert!(!ee.has_active_effects());

        // bounce + once on 2 fixtures (span=0.5, half=1.5, round_trip=3.0s)
        let pb0 = Arc::new(FloatParam::new(0.0));
        let idb0 = ee.registry.register("F10.Dimmer".into(), pb0.clone(), super::super::registry::ParamCategory::Fixture);
        let eid = ee.add_effect_at(
            idb0,
            EffectFn::Wave {
                shape: WaveShape::Bell,
                height: ParamRef::Literal(100.0),
                time: EffectDuration::seconds(1.0),
                width: ParamRef::Literal(100.0),
                phase: PhaseSpread::Percent(100.0),
                split: 1,
                mirror: false,
                group_by: 1,
                direction: WaveDirection::Bounce,
                offset: 0.0,
                loops: Some(1),
            },
            MathOp::Add,
            0.0,
            Origin::Cue("q2".into()),
            43.6,
            false,
            t0 + Duration::from_millis(1800),
        );
        ee.set_wave_state(eid, WaveDirection::Bounce, 0.0, 0.5);

        // Still active during return pass (t_local = 2.5s -> local = 0.5 -> peak 255!)
        ee.tick_at(t0 + Duration::from_millis(4300), 48.6, 120.0);
        assert!((pb0.load() - 255.0).abs() < 1e-1, "Bounce+once return pass peak");
        assert!(ee.has_active_effects());

        // Finishes after round-trip (t_local = 3.1s)
        ee.tick_at(t0 + Duration::from_millis(4900), 49.8, 120.0);
        assert!(!ee.has_active_effects());

        // loop=2 on 1 fixture retires after 2.0s
        let pl = Arc::new(FloatParam::new(0.0));
        let idl = ee.registry.register("F11.Dimmer".into(), pl.clone(), super::super::registry::ParamCategory::Fixture);
        ee.add_effect_at(
            idl,
            EffectFn::Wave {
                shape: WaveShape::Bell,
                height: ParamRef::Literal(100.0),
                time: EffectDuration::seconds(1.0),
                width: ParamRef::Literal(100.0),
                phase: PhaseSpread::Percent(0.0),
                split: 1,
                mirror: false,
                group_by: 1,
                direction: WaveDirection::Forward,
                offset: 0.0,
                loops: Some(2),
            },
            MathOp::Add,
            0.0,
            Origin::Cue("q3".into()),
            49.8,
            false,
            t0 + Duration::from_millis(4900),
        );
        ee.tick_at(t0 + Duration::from_millis(6400), 52.8, 120.0);
        assert!((pl.load() - 255.0).abs() < 1e-1, "loop=2 second cycle peak");
        assert!(ee.has_active_effects());
        ee.tick_at(t0 + Duration::from_millis(7000), 54.0, 120.0);
        assert!(!ee.has_active_effects());
    }

    #[test]
    fn test_b046_effect_group_pause_resume_and_jump_free_reverse() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let p = Arc::new(FloatParam::new(0.0));
        let pid = ee.registry.register("F1.Dimmer".into(), p.clone(), super::super::registry::ParamCategory::Fixture);

        let eid = ee.add_effect_at(
            pid,
            EffectFn::Wave {
                shape: WaveShape::RampUp,
                height: ParamRef::Literal(100.0),
                time: EffectDuration::beats(2.0),
                width: ParamRef::Literal(100.0),
                phase: PhaseSpread::Percent(0.0),
                split: 1,
                mirror: false,
                group_by: 1,
                direction: WaveDirection::Forward,
                offset: 0.0,
                loops: None,
            },
            MathOp::Add,
            0.0,
            Origin::Cue("q1".into()),
            40.0,
            false,
            t0,
        );
        ee.register_effect_group(Origin::Cue("q1".into()), vec![pid], vec![eid]);

        // At beat 40.6 (0.3 of 2b cycle) -> RampUp = 0.3 * 255 = 76.5
        ee.tick_at(t0 + Duration::from_millis(300), 40.6, 120.0);
        let at_pause = p.load();
        assert!((at_pause - 76.5).abs() < 1.0, "Expected ~76.5, got {}", at_pause);

        // Pause freezes output while beat advances
        assert_eq!(
            ee.apply_fx_control(&[pid], &FxControl::Pause, t0 + Duration::from_millis(300), 40.6, 120.0),
            FxControlResult::Applied(1)
        );
        ee.tick_at(t0 + Duration::from_millis(1300), 42.6, 120.0);
        assert!((p.load() - at_pause).abs() < 1e-3, "Paused value must stay frozen");

        // Resume picks up from exact frozen value (zero jump!)
        assert_eq!(
            ee.apply_fx_control(&[pid], &FxControl::Resume, t0 + Duration::from_millis(1300), 42.6, 120.0),
            FxControlResult::Applied(1)
        );
        ee.tick_at(t0 + Duration::from_millis(1300), 42.6, 120.0);
        assert!((p.load() - at_pause).abs() < 1.0, "Resume must not jump, got {}", p.load());
        ee.tick_at(t0 + Duration::from_millis(1400), 42.8, 120.0);
        assert!(p.load() > at_pause + 15.0, "After resume Forward keeps rising");

        // Reverse flips Forward -> Backward with zero jump and then decreases
        let before_rev = p.load();
        assert_eq!(
            ee.apply_fx_control(&[pid], &FxControl::Reverse, t0 + Duration::from_millis(1400), 42.8, 120.0),
            FxControlResult::Applied(1)
        );
        ee.tick_at(t0 + Duration::from_millis(1400), 42.8, 120.0);
        assert!((p.load() - before_rev).abs() < 1.0, "Reverse must not jump: {} vs {}", before_rev, p.load());
        ee.tick_at(t0 + Duration::from_millis(1500), 43.0, 120.0);
        assert!(p.load() < before_rev - 15.0, "After reverse Backward must decrease: {} -> {}", before_rev, p.load());
    }

    #[test]
    fn test_b046_live_mutate_multipliers_and_layout_recompute() {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let (h_pid, _) = ee.alloc_fx_param("height", 100.0);

        let mut pids = Vec::new();
        let mut eids = Vec::new();
        let mut params = Vec::new();
        for i in 0..4 {
            let p = Arc::new(FloatParam::new(0.0));
            let id = ee.registry.register(format!("F{}.Dimmer", i + 1), p.clone(), super::super::registry::ParamCategory::Fixture);
            let eid = ee.add_effect_at(
                id,
                EffectFn::Wave {
                    shape: WaveShape::Square,
                    height: ParamRef::Param(h_pid),
                    time: EffectDuration::beats(2.0),
                    width: ParamRef::Literal(100.0),
                    phase: PhaseSpread::Percent(100.0),
                    split: 1,
                    mirror: false,
                    group_by: 1,
                    direction: WaveDirection::Forward,
                    offset: 0.0,
                    loops: None,
                },
                MathOp::Add,
                i as f32 * 0.25,
                Origin::Cue("q1".into()),
                40.0,
                false,
                t0,
            );
            pids.push(id);
            eids.push(eid);
            params.push(p);
        }
        ee.register_effect_group(Origin::Cue("q1".into()), pids.clone(), eids.clone());
        ee.tick_at(t0 + Duration::from_millis(100), 40.2, 120.0);
        assert!((params[0].load() - 255.0).abs() < 1e-1);

        // Partial subset must return PartialMatch and NOT mutate
        assert_eq!(
            ee.apply_fx_control(
                &pids[0..2],
                &FxControl::Mutate(vec![FxParamPatch::Height(FxPatchValue::Multiply(0.5))]),
                t0 + Duration::from_millis(100),
                40.2,
                120.0,
            ),
            FxControlResult::PartialMatch
        );
        assert!((ee.registry.load(h_pid) - 100.0).abs() < 1e-3);

        // Full group h=0.5x scales shared `_fx.height` ONCE (100 -> 50, NOT 100 -> 6.25!)
        assert_eq!(
            ee.apply_fx_control(
                &pids,
                &FxControl::Mutate(vec![
                    FxParamPatch::Height(FxPatchValue::Multiply(0.5)),
                    FxParamPatch::Time(FxPatchValue::Multiply(2.0)),
                    FxParamPatch::Split(2),
                    FxParamPatch::Mirror(true),
                    FxParamPatch::GroupBy(1),
                ]),
                t0 + Duration::from_millis(100),
                40.2,
                120.0,
            ),
            FxControlResult::Applied(1)
        );
        assert!((ee.registry.load(h_pid) - 50.0).abs() < 1e-3, "Shared height param scaled once to 50");
        assert!((params[0].load() - 127.5).abs() < 1.0, "Immediate refresh shows 50% amplitude");

        // Verify mirrored split=2 offsets across 4 fixtures: [0.0, 0.5, 0.5, 0.0]
        let offs: Vec<f32> = eids
            .iter()
            .map(|eid| {
                ee.slots
                    .iter()
                    .flat_map(|s| s.iter())
                    .find(|e| e.instance.id == *eid)
                    .unwrap()
                    .instance
                    .phase_offset
            })
            .collect();
        assert_eq!(offs, vec![0.0, 0.5, 0.5, 0.0]);

        // h=-1x flips polarity
        ee.apply_fx_control(
            &pids,
            &FxControl::Mutate(vec![FxParamPatch::Height(FxPatchValue::Multiply(-1.0))]),
            t0 + Duration::from_millis(100),
            40.2,
            120.0,
        );
        assert!((ee.registry.load(h_pid) + 50.0).abs() < 1e-3);
    }
}

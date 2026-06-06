use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

use crate::engine::command::Duration;
use crate::param::FloatParam;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FxParam {
    Static(f32),
    Modulated { base: f32, generator_id: Uuid },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedEffect {
    pub root: GeneratorNode,
    pub inner_generators: Vec<GeneratorNode>,
    pub operation: MathOp,
    pub width: f32,
}

impl FxParam {
    pub fn get_base(&self) -> f32 {
        match self {
            FxParam::Static(v) => *v,
            FxParam::Modulated { base, .. } => *base,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FxDuration {
    Time(FxParam),
    Tempo(FxParam),
}

impl FxDuration {
    pub fn from_duration(duration: Duration) -> Self {
        match duration {
            Duration::Time(t) => FxDuration::Time(FxParam::Static(t)),
            Duration::Tempo(b) => FxDuration::Tempo(FxParam::Static(b)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Easing {
    Linear,
    Sine,
    Step,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RandomState {
    pub prev_val: f32,
    pub next_val: f32,
    pub last_period: u64,
    pub rng_state: u64,
}

impl RandomState {
    pub fn new(start_val: f32, min_val: f32, max_val: f32) -> Self {
        let mut rng_state = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        if rng_state == 0 {
            rng_state = 1;
        }
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        let frac = (rng_state as u32 as f32) / (std::u32::MAX as f32);
        let next_val = min_val + frac * (max_val - min_val);

        Self {
            prev_val: start_val,
            next_val,
            last_period: 0,
            rng_state,
        }
    }

    pub fn gen_next(&mut self, min_val: f32, max_val: f32) {
        self.rng_state ^= self.rng_state << 13;
        self.rng_state ^= self.rng_state >> 7;
        self.rng_state ^= self.rng_state << 17;
        let frac = (self.rng_state as u32 as f32) / (std::u32::MAX as f32);
        self.next_val = min_val + frac * (max_val - min_val);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GeneratorType {
    Cycle {
        min_val: FxParam,
        max_val: FxParam,
        duration: FxDuration,
        easing: Easing,
    },
    Random {
        min_val: FxParam,
        max_val: FxParam,
        duration: FxDuration,
        easing: Easing,
        is_rnd0: bool,
    },
    Follow {
        target_fixture: String,
        target_param: String,
        delay: FxDuration,
    },
    Manual {
        input_source: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratorNode {
    pub id: Uuid,
    pub gen_type: GeneratorType,
    pub phase_offset: f32,
    // Internal state
    pub current_phase: f32,
    pub current_val: f32,
    pub random_state: Option<RandomState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MathOp {
    Add,
    Subtract,
    Multiply,
    Replace,
}

impl MathOp {
    pub fn to_u8(&self) -> u8 {
        match self {
            MathOp::Add => 1,
            MathOp::Subtract => 2,
            MathOp::Multiply => 3,
            MathOp::Replace => 4,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectBinding {
    pub generator_id: Uuid,
    pub operation: MathOp,
    pub depth: f32,
    pub origin: crate::engine::workspace::Origin,
}

#[derive(Debug, Clone)]
pub struct ParameterState {
    pub base_value: f32,
    pub bindings: Vec<EffectBinding>,
    pub target_param: Arc<FloatParam>, // Link to actual output param
}

pub struct FxGraph {
    generators: HashMap<Uuid, GeneratorNode>,
    // Mapping from a generic string ID (e.g. "f1.dimmer") to ParameterState
    parameters: HashMap<String, ParameterState>,
    // History buffer: stores older values for Follow/Delay.
    // In a real scenario, this would store the entire state vector per frame.
    history: VecDeque<HashMap<String, f32>>,
    max_history_frames: usize,
    last_tick: Instant,
}

impl FxGraph {
    pub fn new() -> Self {
        Self {
            generators: HashMap::new(),
            parameters: HashMap::new(),
            history: VecDeque::with_capacity(200), // ~5 seconds at 40fps
            max_history_frames: 200,
            last_tick: Instant::now(),
        }
    }

    pub fn add_generator(&mut self, node: GeneratorNode) {
        self.generators.insert(node.id, node);
    }

    pub fn bind_parameter(
        &mut self,
        param_id: String,
        param: Arc<FloatParam>,
        binding: EffectBinding,
    ) {
        let state = self
            .parameters
            .entry(param_id)
            .or_insert_with(|| ParameterState {
                base_value: param.load_base(),
                bindings: Vec::new(),
                target_param: param,
            });
        state.bindings.push(binding);
    }

    pub fn remove_origin(&mut self, origin: &crate::engine::workspace::Origin) {
        for state in self.parameters.values_mut() {
            state.bindings.retain(|b| b.origin != *origin);
            if state.bindings.is_empty() {
                state.target_param.clear_fx();
            }
        }
        self.cleanup_orphaned_generators();
    }

    pub fn clear_live(&mut self) {
        for state in self.parameters.values_mut() {
            state.bindings.retain(|b| match &b.origin {
                crate::engine::workspace::Origin::Cue(id) => id == "programmer" || id == "blind",
                _ => false,
            });
            if state.bindings.is_empty() {
                state.target_param.clear_fx();
            }
        }
        self.cleanup_orphaned_generators();
    }

    pub fn clear_effects_for(&mut self, param_id: &str) {
        if let Some(state) = self.parameters.get_mut(param_id) {
            state.bindings.clear();
            state.target_param.clear_fx();
        }
        self.cleanup_orphaned_generators();
    }

    fn cleanup_orphaned_generators(&mut self) {
        let mut active_gens = std::collections::HashSet::new();
        for state in self.parameters.values() {
            for b in &state.bindings {
                active_gens.insert(b.generator_id);
            }
        }
        
        // Very basic reachability - we should recursively check if an inner generator
        // is used by an active generator, but for now we just keep them all if any are active, 
        // or clear all if none are active. 
        // Proper way: build a set of reachable generators.
        let mut reachable = active_gens.clone();
        
        loop {
            let mut added_any = false;
            for (id, node) in &self.generators {
                if reachable.contains(id) {
                    // Check if this generator uses other generators in its params
                    let mut check_param = |p: &FxParam| {
                        if let FxParam::Modulated { generator_id, .. } = p {
                            if !reachable.contains(generator_id) {
                                reachable.insert(*generator_id);
                                added_any = true;
                            }
                        }
                    };
                    
                    match &node.gen_type {
                        GeneratorType::Cycle { min_val, max_val, duration, .. } => {
                            check_param(min_val); check_param(max_val);
                            match duration {
                                FxDuration::Time(p) => check_param(p),
                                FxDuration::Tempo(p) => check_param(p),
                            }
                        }
                        GeneratorType::Random { min_val, max_val, duration, .. } => {
                            check_param(min_val); check_param(max_val);
                            match duration {
                                FxDuration::Time(p) => check_param(p),
                                FxDuration::Tempo(p) => check_param(p),
                            }
                        }
                        GeneratorType::Follow { delay, .. } => {
                            match delay {
                                FxDuration::Time(p) => check_param(p),
                                FxDuration::Tempo(p) => check_param(p),
                            }
                        }
                        GeneratorType::Manual { .. } => {}
                    }
                }
            }
            if !added_any { break; }
        }

        self.generators.retain(|id, _| reachable.contains(id));
    }

    /// Evaluates the entire graph. This can be called at an arbitrary internal tick rate.
    pub fn tick(&mut self, current_beat: f32, current_tempo_bpm: f32) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        // Phase 1: Evaluate Generators
        let mut gen_outputs = HashMap::new();
        // (Note: To properly support nested modulation, we'd topologically sort generators.
        // For simplicity, we just evaluate in one pass here, relying on base values or previous frame for modulated params).

        for (id, node) in self.generators.iter_mut() {
            // Helper to resolve an FxParam using previously calculated outputs (for nested modulation)
            let resolve_param = |p: &FxParam| -> f32 {
                match p {
                    FxParam::Static(v) => *v,
                    FxParam::Modulated { base, generator_id } => {
                        *base + gen_outputs.get(generator_id).copied().unwrap_or(0.0)
                    }
                }
            };

            let resolve_duration = |d: &FxDuration| -> f32 {
                match d {
                    // Convert both to a normalized "seconds" value for cycle speed
                    FxDuration::Time(p) => resolve_param(p),
                    FxDuration::Tempo(p) => {
                        let beats = resolve_param(p);
                        if current_tempo_bpm > 0.0 {
                            beats * (60.0 / current_tempo_bpm)
                        } else {
                            beats
                        }
                    }
                }
            };

            match &node.gen_type {
                GeneratorType::Cycle {
                    min_val,
                    max_val,
                    duration,
                    easing,
                } => {
                    let secs = resolve_duration(&duration);
                    let min = resolve_param(&min_val);
                    let max = resolve_param(&max_val);

                    if secs > 0.0 {
                        node.current_phase = (node.current_phase + dt / secs) % 1.0;
                    }

                    let effective_phase = (node.current_phase + node.phase_offset) % 1.0;

                    let phase = match easing {
                        Easing::Linear => {
                            if effective_phase < 0.5 {
                                effective_phase * 2.0
                            } else {
                                1.0 - (effective_phase - 0.5) * 2.0
                            }
                        }
                        Easing::Sine => {
                            (std::f32::consts::PI * 2.0 * effective_phase
                                - std::f32::consts::PI / 2.0)
                                .sin()
                                * 0.5
                                + 0.5
                        }
                        Easing::Step => {
                            if effective_phase < 0.5 {
                                0.0
                            } else {
                                1.0
                            }
                        }
                    };

                    node.current_val = min + (max - min) * phase;
                }
                GeneratorType::Random {
                    min_val,
                    max_val,
                    duration,
                    easing,
                    is_rnd0,
                } => {
                    let secs = resolve_duration(&duration);
                    let min = resolve_param(&min_val);
                    let max = resolve_param(&max_val);

                    if secs > 0.0 {
                        node.current_phase += dt; // Accumulate time directly
                    }

                    let effective_time = node.current_phase + node.phase_offset * secs;

                    let period_idx = if secs > 0.0 {
                        (effective_time / secs).floor() as u64
                    } else {
                        0
                    };
                    let progress = if secs > 0.0 {
                        (effective_time / secs) % 1.0
                    } else {
                        0.0
                    };

                    if node.random_state.is_none() {
                        let mut state = RandomState::new(0.0, min, max);
                        if *is_rnd0 {
                            state.prev_val = state.next_val;
                            state.next_val = 0.0;
                        }
                        node.random_state = Some(state);
                    }

                    if let Some(state) = &mut node.random_state {
                        if period_idx > state.last_period {
                            state.last_period = period_idx;
                            if *is_rnd0 {
                                state.gen_next(min, max);
                                state.prev_val = state.next_val;
                                state.next_val = 0.0;
                            } else {
                                state.prev_val = state.next_val;
                                state.gen_next(min, max);
                            }
                        }

                        let phase = match easing {
                            Easing::Linear => progress,
                            Easing::Sine => {
                                (std::f32::consts::PI * progress - std::f32::consts::PI / 2.0).sin()
                                    * 0.5
                                    + 0.5
                            }
                            Easing::Step => {
                                if progress < 0.5 {
                                    0.0
                                } else {
                                    1.0
                                }
                            }
                        };

                        node.current_val =
                            state.prev_val + (state.next_val - state.prev_val) * phase;
                    }
                }
                GeneratorType::Follow {
                    target_fixture,
                    target_param,
                    delay,
                } => {
                    let secs = resolve_duration(&delay);
                    let frames_back = (secs * 40.0) as usize; // assuming ~40fps history pushes

                    let key = format!("{}.{}", target_fixture, target_param);

                    if let Some(hist) = self.history.iter().nth(frames_back) {
                        node.current_val = hist.get(&key).copied().unwrap_or(0.0);
                    } else if let Some(oldest) = self.history.back() {
                        node.current_val = oldest.get(&key).copied().unwrap_or(0.0);
                    } else {
                        node.current_val = 0.0;
                    }
                }
                GeneratorType::Manual { input_source } => {
                    // Fetch latest OSC / MIDI value from a global state or channel
                    // For now, stub to 0.0
                    node.current_val = 0.0;
                }
            }
            gen_outputs.insert(*id, node.current_val);
        }

        // Phase 2: Calculate Parameters
        let mut frame_output = HashMap::new();

        for (param_id, state) in self.parameters.iter_mut() {
            state.base_value = state.target_param.load_base(); // Base can be changed by programmer concurrently

            let mut final_fx_val = 0.0;
            let mut active_op = MathOp::Add; // Default

            for binding in &state.bindings {
                if let Some(gen_val) = gen_outputs.get(&binding.generator_id) {
                    // Here we'd apply phase_offset_normalized based on generator type
                    // (e.g., asking the Cycle generator for value at `current_phase + offset`).
                    // For this simple example, we just add the phase_offset.

                    // let's just do a naive sum for now
                    final_fx_val += gen_val * binding.depth;
                    active_op = binding.operation.clone();
                }
            }

            // Phase 3: Push to Fixture FloatParam
            if !state.bindings.is_empty() {
                state.target_param.set_fx(final_fx_val, active_op.to_u8());
            }

            frame_output.insert(param_id.clone(), final_fx_val + state.base_value);
        }

        // Phase 4: Push History
        self.history.push_front(frame_output);
        if self.history.len() > self.max_history_frames {
            self.history.pop_back();
        }
    }
}

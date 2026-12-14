use std::time::Instant;

use crate::engine::workspace::Origin;
use super::types::*;

use serde::{Deserialize, Serialize};

/// The effect function — what this effect does each tick.
/// Extensible: add new variants for custom functions (e.g. Raindrop).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EffectFn {
    /// Constant value. Typically used as a base or after transition completion.
    Static { value: f32 },

    /// Interpolate from `from_val` to `to_val` over `duration` using `easing`.
    /// If `from_val` is None, uses the current value at start time (captured in EffectState).
    /// On completion, retires itself and leaves the underlying parameter's base_val intact.
    #[serde(alias = "Fade")]
    Ease {
        from_val: Option<f32>,
        to_val: f32,
        duration: EffectDuration,
        #[serde(default)]
        easing: Easing,
    },

    /// Oscillate between min and max with the given easing and period.
    Cycle {
        min: ParamRef,
        max: ParamRef,
        duration: EffectDuration,
        easing: Easing,
    },

    /// Random values between min and max, changing each period.
    /// If `zero_return` is true, returns to 0 between random values (Random0).
    Random {
        min: ParamRef,
        max: ParamRef,
        duration: EffectDuration,
        easing: Easing,
        zero_return: bool,
    },

    /// Mirror another parameter with a time delay.
    /// Only supports MathOp::Add and MathOp::Multiply.
    Follow {
        source: ParamId,
        delay: EffectDuration,
        offset: f32,
        scale: Option<f32>,
    },
}

/// Runtime state for an active effect instance (not serialized).
#[derive(Debug, Clone)]
pub struct EffectState {
    pub start_time: Instant,
    pub last_eval_time: Option<Instant>,
    pub start_beat: f32,
    pub current_phase: f32,
    /// The value captured at bind time (used for Fade with from_val=None).
    pub start_val: f32,
    pub random_state: Option<RandomState>,
    /// Set to true when the effect has completed (e.g. Fade reached target).
    pub completed: bool,
}

impl EffectState {
    pub fn new(start_beat: f32, start_val: f32) -> Self {
        Self::new_at(Instant::now(), start_beat, start_val)
    }

    pub fn new_at(now: Instant, start_beat: f32, start_val: f32) -> Self {
        Self {
            start_time: now,
            last_eval_time: None,
            start_beat,
            current_phase: 0.0,
            start_val,
            random_state: None,
            completed: false,
        }
    }
}

/// One effect instance bound to a parameter at a specific slot depth.
#[derive(Debug, Clone)]
pub struct EffectInstance {
    pub id: EffectId,
    pub effect: EffectFn,
    pub operation: MathOp,
    pub phase_offset: f32,
    pub origin: Origin,
    pub priority: u8,
    pub seq: u64,
    pub suppressed: bool,
    pub state: EffectState,
}

/// Context passed to each tick — sampled once and shared across all evaluations.
pub struct TickContext {
    pub dt: f32,
    pub beat_delta: f32,
    pub tempo_bpm: f32,
    pub now: Instant,
    pub current_beat: f32,
}

impl EffectInstance {
    pub fn is_origin_master(&self) -> bool {
        matches!(
            self.origin,
            Origin::Playback(_) | Origin::CueList(_) | Origin::Executor(_)
        ) && matches!(self.effect, EffectFn::Follow { .. })
            && self.operation == MathOp::Multiply
    }

    fn eval_follow(
        source: ParamId,
        delay: &EffectDuration,
        offset: f32,
        scale: Option<f32>,
        registry: &super::registry::ParamRegistry,
        history: &std::collections::VecDeque<Vec<f32>>,
        tempo_bpm: f32,
    ) -> f32 {
        let secs = delay.resolve_secs(registry, tempo_bpm);
        let frames_back = (secs * 50.0) as usize; // assuming ~50fps history

        let mut source_val = if frames_back == 0 {
            registry.load_computed(source)
        } else if let Some(hist) = history.get(frames_back) {
            hist.get(source.0 as usize).copied().unwrap_or(0.0)
        } else if let Some(oldest) = history.back() {
            oldest.get(source.0 as usize).copied().unwrap_or(0.0)
        } else {
            registry.load_computed(source)
        };

        if let Some(s) = scale {
            source_val *= s;
        }

        source_val + offset
    }

    /// Read-only evaluation at the instance's current state (does not mutate phase or RNG).
    pub fn peek_value(
        &self,
        registry: &super::registry::ParamRegistry,
        history: &std::collections::VecDeque<Vec<f32>>,
        tempo_bpm: f32,
    ) -> f32 {
        match &self.effect {
            EffectFn::Static { value } => *value,
            EffectFn::Ease {
                from_val,
                to_val,
                easing,
                ..
            } => {
                let from = from_val.unwrap_or(self.state.start_val);
                let eased = easing.apply_one_way(self.state.current_phase);
                from + (to_val - from) * eased
            }
            EffectFn::Cycle {
                min, max, easing, ..
            } => {
                let min_val = min.resolve(registry);
                let max_val = max.resolve(registry);
                let effective_phase = (self.state.current_phase + self.phase_offset) % 1.0;
                let eased = easing.apply(effective_phase);
                min_val + (max_val - min_val) * eased
            }
            EffectFn::Random { .. } => self
                .state
                .random_state
                .as_ref()
                .map(|rs| rs.prev_val)
                .unwrap_or(0.0),
            EffectFn::Follow {
                source,
                delay,
                offset,
                scale,
            } => Self::eval_follow(*source, delay, *offset, *scale, registry, history, tempo_bpm),
        }
    }

    /// Evaluate this effect for one tick. Returns the raw effect output value.
    /// `input` is the output of the previous slot (or base value for slot 0).
    pub fn evaluate(
        &mut self,
        _input: f32,
        ctx: &TickContext,
        registry: &super::registry::ParamRegistry,
        history: &std::collections::VecDeque<Vec<f32>>,
    ) -> f32 {
        match &self.effect {
            EffectFn::Static { value } => *value,

            EffectFn::Ease {
                from_val,
                to_val,
                duration,
                easing,
            } => {
                let from = from_val.unwrap_or(self.state.start_val);
                let secs = duration.resolve_secs(registry, ctx.tempo_bpm);

                // N1: On the first evaluation of an Ease, use elapsed time since `start_time`
                // rather than the engine's tick-to-tick `dt` (so it never starts up to 1 tick early).
                let eff_dt = match self.state.last_eval_time {
                    None => ctx
                        .now
                        .checked_duration_since(self.state.start_time)
                        .unwrap_or_default()
                        .as_secs_f32(),
                    Some(_) => ctx.dt,
                };
                self.state.last_eval_time = Some(ctx.now);

                if secs > 0.0 {
                    self.state.current_phase = (self.state.current_phase + eff_dt / secs).min(1.0);
                } else {
                    self.state.current_phase = 1.0;
                }

                if self.state.current_phase >= 1.0 {
                    self.state.completed = true;
                }

                let eased = easing.apply_one_way(self.state.current_phase);
                from + (to_val - from) * eased
            }

            EffectFn::Cycle { min, max, duration, easing } => {
                let secs = duration.resolve_secs(registry, ctx.tempo_bpm);
                let min_val = min.resolve(registry);
                let max_val = max.resolve(registry);

                if secs > 0.0 {
                    self.state.current_phase = (self.state.current_phase + ctx.dt / secs) % 1.0;
                }

                let effective_phase = (self.state.current_phase + self.phase_offset) % 1.0;
                let eased = easing.apply(effective_phase);
                min_val + (max_val - min_val) * eased
            }

            EffectFn::Random { min, max, duration, easing, zero_return } => {
                let secs = duration.resolve_secs(registry, ctx.tempo_bpm);
                let min_val = min.resolve(registry);
                let max_val = max.resolve(registry);

                if secs > 0.0 {
                    self.state.current_phase += ctx.dt;
                }

                let effective_time = self.state.current_phase + self.phase_offset * secs;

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

                // Initialize random state if needed
                if self.state.random_state.is_none() {
                    let mut rs = RandomState::new(0.0, min_val, max_val);
                    if *zero_return {
                        rs.prev_val = rs.next_val;
                        rs.next_val = 0.0;
                    }
                    self.state.random_state = Some(rs);
                }

                if let Some(rs) = &mut self.state.random_state {
                    if period_idx > rs.last_period {
                        rs.last_period = period_idx;
                        if *zero_return {
                            rs.gen_next(min_val, max_val);
                            rs.prev_val = rs.next_val;
                            rs.next_val = 0.0;
                        } else {
                            rs.prev_val = rs.next_val;
                            rs.gen_next(min_val, max_val);
                        }
                    }

                    let eased = match easing {
                        Easing::Linear => progress,
                        Easing::Sine => {
                            (std::f32::consts::PI * progress - std::f32::consts::FRAC_PI_2)
                                .sin() * 0.5 + 0.5
                        }
                        Easing::Step => if progress < 0.5 { 0.0 } else { 1.0 },
                    };

                    rs.prev_val + (rs.next_val - rs.prev_val) * eased
                } else {
                    0.0
                }
            }

            EffectFn::Follow { source, delay, offset, scale } => {
                Self::eval_follow(*source, delay, *offset, *scale, registry, history, ctx.tempo_bpm)
            }
        }
    }
}

use std::time::Instant;

use crate::engine::workspace::Origin;
use super::types::*;

use serde::{Deserialize, Serialize};

fn default_wave_width_ref() -> ParamRef {
    ParamRef::Literal(100.0)
}

fn default_one_usize() -> usize {
    1
}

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

    /// Amplitude-based wave effect (`G28`). `height` is always in `%` (negative allowed).
    Wave {
        #[serde(default)]
        shape: WaveShape,
        height: ParamRef,
        time: EffectDuration,
        #[serde(default = "default_wave_width_ref")]
        width: ParamRef,
        #[serde(default)]
        phase: PhaseSpread,
        #[serde(default = "default_one_usize")]
        split: usize,
        #[serde(default)]
        mirror: bool,
        #[serde(default = "default_one_usize")]
        group_by: usize,
        #[serde(default)]
        direction: WaveDirection,
        #[serde(default)]
        offset: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loops: Option<u32>,
    },

    /// Random values between min and max, changing each period.
    /// If `zero_return` is true, returns to 0 between random values (Random0).
    Random {
        min: ParamRef,
        max: ParamRef,
        duration: EffectDuration,
        easing: Easing,
        zero_return: bool,
        #[serde(default)]
        beat_offset: f32,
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
    /// Resolved concrete direction (`Forward` / `Backward` / `Bounce`) for `Wave`.
    pub resolved_direction: WaveDirection,
    /// Minimum spatial phase offset across the owning `Wave` group (for finite `loops`).
    pub wave_min_offset: f32,
    /// Maximum spatial phase offset across the owning `Wave` group (for finite `loops`).
    pub wave_max_offset: f32,
    /// Last computed raw sample for `Wave`/`Random` (returned while paused or on snapshot recompute).
    pub wave_last_val: f32,
    /// When true, periodic effect advancement is frozen (output holds `wave_last_val`).
    pub paused: bool,
    /// Phase bias applied to looping `Wave` `p_t` for jump-free reverse, resume, and live speed edits.
    pub wave_phase_bias: f32,
    /// Last computed looping `Wave` `p_t` (in `[0, 1)`).
    pub wave_last_pt: f32,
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
            resolved_direction: WaveDirection::Forward,
            wave_min_offset: 0.0,
            wave_max_offset: 0.0,
            wave_last_val: 0.0,
            paused: false,
            wave_phase_bias: 0.0,
            wave_last_pt: 0.0,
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

/// Advance a periodic effect's cycle position, returning `(period_idx, progress)` where
/// `progress ∈ [0.0, 1.0)`.
///
/// - Static beat durations lock directly to the global Link beat grid (`current_beat - beat_offset`).
/// - Dynamic beat durations start on the global beat grid and integrate `beat_delta / b(t)` so
///   duration modulation never causes phase jumps.
/// - Second durations integrate wall-clock `dt / s(t)` in cycles so dynamic changes never jump `period_idx`.
pub(crate) fn advance_periodic_cycle(
    duration: &EffectDuration,
    beat_offset: f32,
    phase_offset: f32,
    state: &mut EffectState,
    ctx: &TickContext,
    registry: &super::registry::ParamRegistry,
) -> (i64, f32) {
    match duration {
        EffectDuration::Beats(ParamRef::Literal(b)) => {
            if *b <= 0.0 {
                state.last_eval_time = Some(ctx.now);
                return (0, 0.0);
            }
            let cycle_pos = (ctx.current_beat - beat_offset) / *b - phase_offset;
            state.last_eval_time = Some(ctx.now);
            (cycle_pos.floor() as i64, cycle_pos.rem_euclid(1.0))
        }
        EffectDuration::Beats(p) => {
            let b = p.resolve(registry);
            if state.last_eval_time.is_none() {
                state.current_phase = if b > 0.0 {
                    (state.start_beat - beat_offset) / b
                        + (ctx.current_beat - state.start_beat).max(0.0) / b
                } else {
                    0.0
                };
            } else if b > 0.0 {
                state.current_phase += ctx.beat_delta / b;
            }
            state.last_eval_time = Some(ctx.now);
            let cycle_pos = state.current_phase - phase_offset;
            (cycle_pos.floor() as i64, cycle_pos.rem_euclid(1.0))
        }
        EffectDuration::Seconds(p) => {
            let secs = p.resolve(registry);
            let eff_dt = match state.last_eval_time {
                None => ctx
                    .now
                    .checked_duration_since(state.start_time)
                    .unwrap_or_default()
                    .as_secs_f32(),
                Some(_) => ctx.dt,
            };
            state.last_eval_time = Some(ctx.now);
            if secs > 0.0 {
                state.current_phase += eff_dt / secs;
            }
            let cycle_pos = state.current_phase - phase_offset;
            (cycle_pos.floor() as i64, cycle_pos.rem_euclid(1.0))
        }
    }
}

/// Compute raw un-biased cycle `(period_idx, raw_t)` for re-anchoring a looping `Wave`
/// without advancing `EffectState`.
pub(crate) fn peek_raw_cycle_for_duration(
    duration: &EffectDuration,
    beat_offset: f32,
    state: &EffectState,
    current_beat: f32,
    registry: &super::registry::ParamRegistry,
) -> (i64, f32) {
    match duration {
        EffectDuration::Beats(ParamRef::Literal(b)) => {
            if *b <= 0.0 {
                return (0, 0.0);
            }
            let cycle_pos = (current_beat - beat_offset) / *b;
            (cycle_pos.floor() as i64, cycle_pos.rem_euclid(1.0))
        }
        EffectDuration::Beats(_) | EffectDuration::Seconds(_) => {
            let _ = registry;
            let cycle_pos = state.current_phase;
            (cycle_pos.floor() as i64, cycle_pos.rem_euclid(1.0))
        }
    }
}

pub(crate) fn eval_wave_sample(shape: WaveShape, local_phase: f32, width_ratio: f32) -> f32 {
    if local_phase >= 0.0 && local_phase < width_ratio {
        shape.eval(local_phase / width_ratio)
    } else {
        0.0
    }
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
            EffectFn::Wave { .. } => self.state.wave_last_val,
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
        param_category: &super::registry::ParamCategory,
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

            EffectFn::Wave {
                shape,
                height,
                time,
                width,
                offset,
                loops,
                ..
            } => {
                if self.state.paused {
                    return self.state.wave_last_val;
                }
                let h_pct = height.resolve(registry);
                let w_pct = width.resolve(registry);
                let w = (w_pct / 100.0).max(1e-4);

                let scaled_height = match (self.operation, param_category) {
                    (MathOp::Multiply, _) => h_pct / 100.0,
                    (_, super::registry::ParamCategory::Effect) => h_pct,
                    _ => (h_pct / 100.0) * WAVE_PARAM_FULL_SCALE,
                };

                let finite_loops = loops.filter(|&n| n > 0);
                let raw = if let Some(n) = finite_loops {
                    // Finite waves start at local elapsed = 0.0 on trigger (not global beat grid).
                    match time {
                        EffectDuration::Beats(p) => {
                            let b = p.resolve(registry);
                            if self.state.last_eval_time.is_none() {
                                if b > 0.0 {
                                    self.state.current_phase +=
                                        (ctx.current_beat - self.state.start_beat).max(0.0) / b;
                                }
                            } else if b > 0.0 {
                                self.state.current_phase += ctx.beat_delta / b;
                            }
                        }
                        EffectDuration::Seconds(p) => {
                            let secs = p.resolve(registry);
                            let eff_dt = match self.state.last_eval_time {
                                None => ctx
                                    .now
                                    .checked_duration_since(self.state.start_time)
                                    .unwrap_or_default()
                                    .as_secs_f32(),
                                Some(_) => ctx.dt,
                            };
                            if secs > 0.0 {
                                self.state.current_phase += eff_dt / secs;
                            }
                        }
                    }
                    self.state.last_eval_time = Some(ctx.now);

                    let elapsed = self.state.current_phase;
                    let min_off = self.state.wave_min_offset;
                    let max_off = self.state.wave_max_offset;
                    let span = (max_off - min_off).max(0.0);

                    let (sample, total_group) = match self.state.resolved_direction {
                        WaveDirection::Backward => {
                            let start_delay = max_off - self.phase_offset;
                            let total = (n as f32) + span;
                            let local = elapsed - start_delay;
                            let s = if local >= 0.0 && local < (n as f32) {
                                eval_wave_sample(*shape, 1.0 - local.rem_euclid(1.0), w)
                            } else {
                                0.0
                            };
                            (s, total)
                        }
                        WaveDirection::Bounce => {
                            // 1 loop = 1 full round-trip (forward pass + backward pass).
                            let half = 1.0 + span;
                            let round_trip = 2.0 * half;
                            let total = (n as f32) * round_trip;
                            let s = if elapsed >= 0.0 && elapsed < total {
                                let in_rt = elapsed.rem_euclid(round_trip);
                                let local = if in_rt < half {
                                    in_rt - (self.phase_offset - min_off)
                                } else {
                                    (round_trip - in_rt) - (self.phase_offset - min_off)
                                };
                                if local >= 0.0 && local < 1.0 {
                                    eval_wave_sample(*shape, local, w)
                                } else {
                                    0.0
                                }
                            } else {
                                0.0
                            };
                            (s, total)
                        }
                        _ => {
                            let start_delay = self.phase_offset - min_off;
                            let total = (n as f32) + span;
                            let local = elapsed - start_delay;
                            let s = if local >= 0.0 && local < (n as f32) {
                                eval_wave_sample(*shape, local.rem_euclid(1.0), w)
                            } else {
                                0.0
                            };
                            (s, total)
                        }
                    };

                    if elapsed >= total_group {
                        self.state.completed = true;
                    }
                    sample
                } else {
                    let (period_idx, raw_t) = advance_periodic_cycle(
                        time,
                        *offset,
                        0.0,
                        &mut self.state,
                        ctx,
                        registry,
                    );
                    let base_pt = match self.state.resolved_direction {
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
                    let p_t = (base_pt + self.state.wave_phase_bias).rem_euclid(1.0);
                    self.state.wave_last_pt = p_t;
                    let u_k = (p_t - self.phase_offset).rem_euclid(1.0);
                    eval_wave_sample(*shape, u_k, w)
                };

                let val = scaled_height * raw;
                self.state.wave_last_val = val;
                val
            }

            EffectFn::Random {
                min,
                max,
                duration,
                easing,
                zero_return,
                beat_offset,
            } => {
                if self.state.paused {
                    return self.state.wave_last_val;
                }
                let min_val = min.resolve(registry);
                let max_val = max.resolve(registry);
                let (period_idx, progress) = advance_periodic_cycle(
                    duration,
                    *beat_offset,
                    self.phase_offset,
                    &mut self.state,
                    ctx,
                    registry,
                );

                // Initialize random state if needed
                if self.state.random_state.is_none() {
                    let mut rs = RandomState::new(0.0, min_val, max_val);
                    rs.last_period = period_idx;
                    if *zero_return {
                        rs.prev_val = rs.next_val;
                        rs.next_val = 0.0;
                    }
                    self.state.random_state = Some(rs);
                }

                if let Some(rs) = &mut self.state.random_state {
                    if period_idx != rs.last_period {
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

                    let val = rs.prev_val + (rs.next_val - rs.prev_val) * eased;
                    self.state.wave_last_val = val;
                    val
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

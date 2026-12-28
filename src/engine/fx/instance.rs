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

    /// Amplitude-based wave effect (`G28`). `height` is always in `%` (negative allowed).
    Wave {
        #[serde(default)]
        shape: WaveShape,
        height: ParamRef,
        #[serde(flatten)]
        periodic: PeriodicParams,
    },

    /// Random values in `[0, height]` (in `%`, negative allowed), changing each period.
    /// If `zero_return` is true (`rnd0`), jumps to random `v1` and eases to `0`.
    Random {
        height: ParamRef,
        #[serde(default)]
        easing: Easing,
        zero_return: bool,
        #[serde(flatten)]
        periodic: PeriodicParams,
    },

    /// Multi-preset ring chase (`C2`): cycles through `presets` (N >= 2) using `easing`
    /// and `periodic.width` per segment, crossfading over the underlying value via `mix` (`%`).
    PresetChase {
        presets: Vec<String>,
        #[serde(default = "default_preset_chase_mix")]
        mix: ParamRef,
        #[serde(default)]
        easing: Easing,
        #[serde(flatten)]
        periodic: PeriodicParams,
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

fn default_preset_chase_mix() -> ParamRef {
    ParamRef::Literal(100.0)
}

impl EffectFn {
    pub fn periodic(&self) -> Option<&PeriodicParams> {
        match self {
            EffectFn::Wave { periodic, .. }
            | EffectFn::Random { periodic, .. }
            | EffectFn::PresetChase { periodic, .. } => Some(periodic),
            _ => None,
        }
    }

    pub fn periodic_mut(&mut self) -> Option<&mut PeriodicParams> {
        match self {
            EffectFn::Wave { periodic, .. }
            | EffectFn::Random { periodic, .. }
            | EffectFn::PresetChase { periodic, .. } => Some(periodic),
            _ => None,
        }
    }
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
    /// Deterministic group seed for `EffectFn::Random` (`hash_rand`).
    pub random_seed: u64,
    /// Resolved concrete direction (`Forward` / `Backward` / `Bounce`) for periodic effects.
    pub resolved_direction: WaveDirection,
    /// Minimum spatial phase offset across the owning periodic group (for finite `loops`).
    pub wave_min_offset: f32,
    /// Maximum spatial phase offset across the owning periodic group (for finite `loops`).
    pub wave_max_offset: f32,
    /// Last computed raw sample for `Wave`/`Random` (returned while paused or on snapshot recompute).
    pub wave_last_val: f32,
    /// When true, periodic effect advancement is frozen (output holds `wave_last_val`).
    pub paused: bool,
    /// Phase bias applied to looping periodic `p_t` for jump-free reverse, resume, and live speed edits.
    pub wave_phase_bias: f64,
    /// Period index bias applied to looping `Random` so period indices never jump on re-anchor.
    pub random_period_bias: i64,
    /// Last computed looping periodic `base_period`.
    pub wave_last_period: i64,
    /// Last computed looping periodic `p_t` (in `[0, 1)`).
    pub wave_last_pt: f32,
    /// Resolved preset parameter targets (0..255 scale) for `EffectFn::PresetChase`.
    pub chase_values: Vec<f32>,
    /// Whether this `PresetChase` parameter eases smoothly (`true`) or snaps (`false`).
    pub chase_easeable: bool,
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
            random_seed: 1,
            resolved_direction: WaveDirection::Forward,
            wave_min_offset: 0.0,
            wave_max_offset: 0.0,
            wave_last_val: 0.0,
            paused: false,
            wave_phase_bias: 0.0,
            random_period_bias: 0,
            wave_last_period: 0,
            wave_last_pt: 0.0,
            chase_values: Vec::new(),
            chase_easeable: true,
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
    pub phase_offsets: Vec<f32>,
    pub rng_slots: Vec<usize>,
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

pub(crate) fn scale_periodic_height(
    h_pct: f32,
    op: MathOp,
    param_category: &super::registry::ParamCategory,
) -> f32 {
    match (op, param_category) {
        (MathOp::Multiply, _) => h_pct / 100.0,
        (_, super::registry::ParamCategory::Effect) => h_pct,
        _ => (h_pct / 100.0) * WAVE_PARAM_FULL_SCALE,
    }
}

pub(crate) fn eval_random_sample(
    seed: u64,
    slot: usize,
    period_idx: i64,
    u_k: f32,
    width_ratio: f32,
    easing: Easing,
    zero_return: bool,
) -> f32 {
    let p = (u_k / width_ratio).clamp(0.0, 1.0);
    let eased = easing.apply_periodic(p);
    if zero_return {
        let v1 = hash_rand(seed, slot, period_idx);
        v1 * (1.0 - eased)
    } else {
        let v1 = hash_rand(seed, slot, period_idx - 1);
        let v2 = hash_rand(seed, slot, period_idx);
        v1 + (v2 - v1) * eased
    }
}

pub(crate) fn eval_preset_chase_sample(
    values: &[f32],
    u_k: f32,
    width_ratio: f32,
    easing: Easing,
    easeable: bool,
) -> f32 {
    let n = values.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 {
        return values[0];
    }
    let scaled = u_k.rem_euclid(1.0) * (n as f32);
    let seg = (scaled.floor() as usize) % n;
    let next_seg = (seg + 1) % n;
    let seg_u = scaled.fract();
    let p = (seg_u / width_ratio).clamp(0.0, 1.0);
    let eased = easing.apply_periodic(p);
    let v0 = values[seg];
    let v1 = values[next_seg];
    if easeable {
        v0 + (v1 - v0) * eased
    } else if eased >= 0.5 {
        v1
    } else {
        v0
    }
}

pub(crate) fn blend_preset_chase(
    input: f32,
    chase_val: f32,
    mix_pct: f32,
    op: MathOp,
    easeable: bool,
) -> f32 {
    let mix = (mix_pct / 100.0).clamp(0.0, 1.0);
    match op {
        MathOp::Replace => {
            if easeable {
                input + (chase_val - input) * mix
            } else if mix >= 0.5 {
                chase_val
            } else {
                input
            }
        }
        MathOp::Add | MathOp::Subtract => chase_val * mix,
        MathOp::Multiply => 1.0 + ((chase_val / WAVE_PARAM_FULL_SCALE) - 1.0) * mix,
    }
}

pub(crate) fn resolve_looping_periodic_phase(
    raw_period: i64,
    raw_t: f32,
    dir: WaveDirection,
    phase_bias: f64,
    period_bias: i64,
) -> (i64, f32, bool) {
    let (cont_p, moving_backward) = match dir {
        WaveDirection::Backward => {
            let raw_cycle = (raw_period as f64) + (raw_t as f64);
            (-raw_cycle + phase_bias + (period_bias as f64), true)
        }
        WaveDirection::Bounce => {
            let even = raw_period.rem_euclid(2) == 0;
            let base_pt = if even { raw_t as f64 } else { 1.0 - (raw_t as f64) };
            let pair_base = raw_period.div_euclid(2).wrapping_mul(2);
            (
                (pair_base as f64) + base_pt + phase_bias + (period_bias as f64),
                !even,
            )
        }
        _ => {
            let raw_cycle = (raw_period as f64) + (raw_t as f64);
            (raw_cycle + phase_bias + (period_bias as f64), false)
        }
    };
    let base_period = cont_p.floor() as i64;
    let p_t = cont_p.rem_euclid(1.0) as f32;
    (base_period, p_t, moving_backward)
}

/// Select the winning element `(index, u_k)` for a periodic effect at `p_t`.
/// When a parameter belongs to multiple overlapping elements (e.g. `f1` in `f1,g1,f2,g2`),
/// the most-recently-triggered element (smallest elapsed phase since entry) wins.
pub(crate) fn select_active_element(
    p_t: f32,
    moving_backward: bool,
    phase_offsets: &[f32],
) -> (usize, f32) {
    if phase_offsets.len() <= 1 {
        let off = phase_offsets.first().copied().unwrap_or(0.0);
        return (0, (p_t - off).rem_euclid(1.0));
    }
    let mut best_idx = 0usize;
    let mut best_u = 0.0_f32;
    let mut best_elapsed = f32::INFINITY;
    for (i, &off) in phase_offsets.iter().enumerate() {
        let u = (p_t - off).rem_euclid(1.0);
        let elapsed = if moving_backward {
            (1.0 - u).rem_euclid(1.0)
        } else {
            u
        };
        if elapsed < best_elapsed {
            best_elapsed = elapsed;
            best_idx = i;
            best_u = u;
        }
    }
    (best_idx, best_u)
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
        input: f32,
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
            EffectFn::Wave { .. } | EffectFn::Random { .. } => self.state.wave_last_val,
            EffectFn::PresetChase { mix, .. } => blend_preset_chase(
                input,
                self.state.wave_last_val,
                mix.resolve(registry),
                self.operation,
                self.state.chase_easeable,
            ),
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
        input: f32,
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
                periodic,
            } => {
                if self.state.paused {
                    return self.state.wave_last_val;
                }
                let h_pct = height.resolve(registry);
                let w_pct = periodic.width.resolve(registry);
                let w = (w_pct / 100.0).max(1e-4);

                let scaled_height = scale_periodic_height(h_pct, self.operation, param_category);

                let finite_loops = periodic.loops.filter(|&n| n > 0);
                let raw = if let Some(n) = finite_loops {
                    // Finite waves start at local elapsed = 0.0 on trigger (not global beat grid).
                    match &periodic.time {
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
                    let single_off = [self.phase_offsets.first().copied().unwrap_or(0.0)];
                    let offsets = if self.phase_offsets.is_empty() {
                        &single_off[..]
                    } else {
                        &self.phase_offsets[..]
                    };

                    let (sample, total_group) = match self.state.resolved_direction {
                        WaveDirection::Backward => {
                            let total = (n as f32) + span;
                            let mut best_local: Option<f32> = None;
                            for &off in offsets {
                                let local = elapsed - (max_off - off);
                                if local >= 0.0 && local < (n as f32) {
                                    if best_local.is_none_or(|b| local < b) {
                                        best_local = Some(local);
                                    }
                                }
                            }
                            let s = match best_local {
                                Some(local) => {
                                    eval_wave_sample(*shape, 1.0 - local.rem_euclid(1.0), w)
                                }
                                None => 0.0,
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
                                let mut best: Option<(f32, f32)> = None;
                                for &off in offsets {
                                    let local = if in_rt < half {
                                        in_rt - (off - min_off)
                                    } else {
                                        (round_trip - in_rt) - (off - min_off)
                                    };
                                    if local >= 0.0 && local < 1.0 {
                                        let key = if in_rt < half { local } else { 1.0 - local };
                                        if best.is_none_or(|(bk, _)| key < bk) {
                                            best = Some((key, local));
                                        }
                                    }
                                }
                                match best {
                                    Some((_, local)) => eval_wave_sample(*shape, local, w),
                                    None => 0.0,
                                }
                            } else {
                                0.0
                            };
                            (s, total)
                        }
                        _ => {
                            let total = (n as f32) + span;
                            let mut best_local: Option<f32> = None;
                            for &off in offsets {
                                let local = elapsed - (off - min_off);
                                if local >= 0.0 && local < (n as f32) {
                                    if best_local.is_none_or(|b| local < b) {
                                        best_local = Some(local);
                                    }
                                }
                            }
                            let s = match best_local {
                                Some(local) => eval_wave_sample(*shape, local.rem_euclid(1.0), w),
                                None => 0.0,
                            };
                            (s, total)
                        }
                    };

                    if elapsed >= total_group {
                        self.state.completed = true;
                    }
                    sample
                } else {
                    let (raw_period, raw_t) = advance_periodic_cycle(
                        &periodic.time,
                        periodic.offset,
                        0.0,
                        &mut self.state,
                        ctx,
                        registry,
                    );
                    let (base_period, p_t, moving_backward) = resolve_looping_periodic_phase(
                        raw_period,
                        raw_t,
                        self.state.resolved_direction,
                        self.state.wave_phase_bias,
                        self.state.random_period_bias,
                    );
                    self.state.wave_last_period = base_period;
                    self.state.wave_last_pt = p_t;
                    let (_, u_k) =
                        select_active_element(p_t, moving_backward, &self.phase_offsets);
                    eval_wave_sample(*shape, u_k, w)
                };

                let val = scaled_height * raw;
                self.state.wave_last_val = val;
                val
            }

            EffectFn::Random {
                height,
                easing,
                zero_return,
                periodic,
            } => {
                if self.state.paused {
                    return self.state.wave_last_val;
                }
                let h_pct = height.resolve(registry);
                let w_pct = periodic.width.resolve(registry);
                let w = (w_pct / 100.0).max(1e-4);
                let scaled_height = scale_periodic_height(h_pct, self.operation, param_category);

                let finite_loops = periodic.loops.filter(|&n| n > 0);
                let raw = if let Some(n) = finite_loops {
                    match &periodic.time {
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
                    let single_off = [self.phase_offsets.first().copied().unwrap_or(0.0)];
                    let offsets = if self.phase_offsets.is_empty() {
                        &single_off[..]
                    } else {
                        &self.phase_offsets[..]
                    };

                    let (winner, total_group) = match self.state.resolved_direction {
                        WaveDirection::Backward => {
                            let total = (n as f32) + span;
                            let mut best: Option<(usize, f32)> = None;
                            for (i, &off) in offsets.iter().enumerate() {
                                let local = elapsed - (max_off - off);
                                if local >= 0.0 && local < (n as f32) {
                                    if best.is_none_or(|(_, b)| local < b) {
                                        best = Some((i, local));
                                    }
                                }
                            }
                            let w_res = best.map(|(i, local)| {
                                let elem_period = (n as i64 - 1) - (local.floor() as i64);
                                (i, elem_period, 1.0 - local.rem_euclid(1.0))
                            });
                            (w_res, total)
                        }
                        WaveDirection::Bounce => {
                            let half = 1.0 + span;
                            let round_trip = 2.0 * half;
                            let total = (n as f32) * round_trip;
                            let w_res = if elapsed >= 0.0 && elapsed < total {
                                let rt_idx = (elapsed / round_trip).floor() as i64;
                                let in_rt = elapsed.rem_euclid(round_trip);
                                let mut best: Option<(f32, usize, f32)> = None;
                                for (i, &off) in offsets.iter().enumerate() {
                                    let local = if in_rt < half {
                                        in_rt - (off - min_off)
                                    } else {
                                        (round_trip - in_rt) - (off - min_off)
                                    };
                                    if local >= 0.0 && local < 1.0 {
                                        let key = if in_rt < half { local } else { 1.0 - local };
                                        if best.is_none_or(|(bk, _, _)| key < bk) {
                                            best = Some((key, i, local));
                                        }
                                    }
                                }
                                best.map(|(_, i, local)| (i, rt_idx, local))
                            } else {
                                None
                            };
                            (w_res, total)
                        }
                        _ => {
                            let total = (n as f32) + span;
                            let mut best: Option<(usize, f32)> = None;
                            for (i, &off) in offsets.iter().enumerate() {
                                let local = elapsed - (off - min_off);
                                if local >= 0.0 && local < (n as f32) {
                                    if best.is_none_or(|(_, b)| local < b) {
                                        best = Some((i, local));
                                    }
                                }
                            }
                            let w_res = best.map(|(i, local)| {
                                (i, local.floor() as i64, local.rem_euclid(1.0))
                            });
                            (w_res, total)
                        }
                    };

                    if elapsed >= total_group {
                        self.state.completed = true;
                    }
                    match winner {
                        Some((best_idx, elem_period, u_k)) => {
                            let slot = self.rng_slots.get(best_idx).copied().unwrap_or(0);
                            eval_random_sample(
                                self.state.random_seed,
                                slot,
                                elem_period,
                                u_k,
                                w,
                                *easing,
                                *zero_return,
                            )
                        }
                        None => 0.0,
                    }
                } else {
                    let (raw_period, raw_t) = advance_periodic_cycle(
                        &periodic.time,
                        periodic.offset,
                        0.0,
                        &mut self.state,
                        ctx,
                        registry,
                    );
                    let (base_period, p_t, moving_backward) = resolve_looping_periodic_phase(
                        raw_period,
                        raw_t,
                        self.state.resolved_direction,
                        self.state.wave_phase_bias,
                        self.state.random_period_bias,
                    );
                    self.state.wave_last_period = base_period;
                    self.state.wave_last_pt = p_t;
                    let (best_idx, u_k) =
                        select_active_element(p_t, moving_backward, &self.phase_offsets);
                    let off = self.phase_offsets.get(best_idx).copied().unwrap_or(0.0);
                    let slot = self.rng_slots.get(best_idx).copied().unwrap_or(0);
                    let elem_period = base_period + ((p_t as f64) - (off as f64)).floor() as i64;
                    eval_random_sample(
                        self.state.random_seed,
                        slot,
                        elem_period,
                        u_k,
                        w,
                        *easing,
                        *zero_return,
                    )
                };

                let val = scaled_height * raw;
                self.state.wave_last_val = val;
                val
            }

            EffectFn::PresetChase {
                mix,
                easing,
                periodic,
                ..
            } => {
                let mix_pct = mix.resolve(registry);
                if self.state.paused {
                    return blend_preset_chase(
                        input,
                        self.state.wave_last_val,
                        mix_pct,
                        self.operation,
                        self.state.chase_easeable,
                    );
                }
                let w = (periodic.width.resolve(registry) / 100.0).max(1e-4);
                let finite_loops = periodic.loops.filter(|&n| n > 0);
                let active_u = if let Some(n) = finite_loops {
                    match &periodic.time {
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
                    let single_off = [self.phase_offsets.first().copied().unwrap_or(0.0)];
                    let offsets = if self.phase_offsets.is_empty() {
                        &single_off[..]
                    } else {
                        &self.phase_offsets[..]
                    };

                    let (u_opt, total_group) = match self.state.resolved_direction {
                        WaveDirection::Backward => {
                            let total = (n as f32) + span;
                            let mut best_local: Option<f32> = None;
                            for &off in offsets {
                                let local = elapsed - (max_off - off);
                                if local >= 0.0 && local < (n as f32) {
                                    if best_local.is_none_or(|b| local < b) {
                                        best_local = Some(local);
                                    }
                                }
                            }
                            (best_local.map(|l| 1.0 - l.rem_euclid(1.0)), total)
                        }
                        WaveDirection::Bounce => {
                            let half = 1.0 + span;
                            let round_trip = 2.0 * half;
                            let total = (n as f32) * round_trip;
                            let u_res = if elapsed >= 0.0 && elapsed < total {
                                let in_rt = elapsed.rem_euclid(round_trip);
                                let mut best: Option<(f32, f32)> = None;
                                for &off in offsets {
                                    let local = if in_rt < half {
                                        in_rt - (off - min_off)
                                    } else {
                                        (round_trip - in_rt) - (off - min_off)
                                    };
                                    if local >= 0.0 && local < 1.0 {
                                        let key = if in_rt < half { local } else { 1.0 - local };
                                        if best.is_none_or(|(bk, _)| key < bk) {
                                            best = Some((key, local));
                                        }
                                    }
                                }
                                best.map(|(_, l)| l)
                            } else {
                                None
                            };
                            (u_res, total)
                        }
                        _ => {
                            let total = (n as f32) + span;
                            let mut best_local: Option<f32> = None;
                            for &off in offsets {
                                let local = elapsed - (off - min_off);
                                if local >= 0.0 && local < (n as f32) {
                                    if best_local.is_none_or(|b| local < b) {
                                        best_local = Some(local);
                                    }
                                }
                            }
                            (best_local.map(|l| l.rem_euclid(1.0)), total)
                        }
                    };

                    if elapsed >= total_group {
                        self.state.completed = true;
                    }
                    u_opt
                } else {
                    let (raw_period, raw_t) = advance_periodic_cycle(
                        &periodic.time,
                        periodic.offset,
                        0.0,
                        &mut self.state,
                        ctx,
                        registry,
                    );
                    let (base_period, p_t, moving_backward) = resolve_looping_periodic_phase(
                        raw_period,
                        raw_t,
                        self.state.resolved_direction,
                        self.state.wave_phase_bias,
                        self.state.random_period_bias,
                    );
                    self.state.wave_last_period = base_period;
                    self.state.wave_last_pt = p_t;
                    let (_, u_k) =
                        select_active_element(p_t, moving_backward, &self.phase_offsets);
                    Some(u_k)
                };

                match active_u {
                    Some(u_k) => {
                        let chase_val = eval_preset_chase_sample(
                            &self.state.chase_values,
                            u_k,
                            w,
                            *easing,
                            self.state.chase_easeable,
                        );
                        self.state.wave_last_val = chase_val;
                        blend_preset_chase(
                            input,
                            chase_val,
                            mix_pct,
                            self.operation,
                            self.state.chase_easeable,
                        )
                    }
                    None => match self.operation {
                        MathOp::Replace => input,
                        MathOp::Multiply => 1.0,
                        _ => 0.0,
                    },
                }
            }

            EffectFn::Follow { source, delay, offset, scale } => {
                Self::eval_follow(*source, delay, *offset, *scale, registry, history, ctx.tempo_bpm)
            }
        }
    }
}

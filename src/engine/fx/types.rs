use serde::{Deserialize, Serialize};

/// How an effect slot combines with the previous slot's output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy)]
pub enum MathOp {
    Add,
    Subtract,
    Multiply,
    #[serde(alias = "Absolute")]
    Replace,
}

impl MathOp {
    /// Apply this operation: combines `input` (previous slot output) with `effect_output`.
    pub fn apply(&self, input: f32, effect_output: f32) -> f32 {
        match self {
            MathOp::Add => input + effect_output,
            MathOp::Subtract => input - effect_output,
            MathOp::Multiply => input * effect_output,
            MathOp::Replace => effect_output,
        }
    }

    pub fn to_u8(&self) -> u8 {
        match self {
            MathOp::Add => 1,
            MathOp::Subtract => 2,
            MathOp::Multiply => 3,
            MathOp::Replace => 4,
        }
    }
}

/// Easing function for oscillating effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy)]
pub enum Easing {
    Linear,
    Sine,
    Step,
}

impl Easing {
    /// Map a raw phase [0..1) to an eased value [0..1].
    pub fn apply(&self, phase: f32) -> f32 {
        match self {
            Easing::Linear => {
                // Triangle wave: 0→1→0 over one cycle
                if phase < 0.5 {
                    phase * 2.0
                } else {
                    1.0 - (phase - 0.5) * 2.0
                }
            }
            Easing::Sine => {
                (std::f32::consts::PI * 2.0 * phase - std::f32::consts::FRAC_PI_2)
                    .sin()
                    * 0.5
                    + 0.5
            }
            Easing::Step => {
                if phase < 0.5 { 0.0 } else { 1.0 }
            }
        }
    }
}

/// Deterministic xorshift64-based random state for Random/Random0 effects.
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

/// A value reference — either a literal or a reference to another parameter.
/// ParamRef::Param creates a named entry in ParamRegistry ONLY when an effect
/// parameter is modulated by another effect. Literals create no registry entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamRef {
    Literal(f32),
    Param(ParamId),
    /// Parse-time placeholder: index into EffectSpec.sub_effects.
    /// Resolved to Param(ParamId) at bind time by the engine.
    SubEffect(usize),
}

impl ParamRef {
    /// Resolve this reference to a concrete f32 value.
    pub fn resolve(&self, registry: &super::registry::ParamRegistry) -> f32 {
        match self {
            ParamRef::Literal(v) => *v,
            ParamRef::Param(id) => registry.load(*id),
            ParamRef::SubEffect(idx) => {
                panic!("Unresolved SubEffect({}) reached runtime — must be resolved at bind time", idx)
            }
        }
    }
}

/// Duration expressed in seconds or beats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EffectDuration {
    Seconds(ParamRef),
    Beats(ParamRef),
}

impl EffectDuration {
    /// Resolve to seconds given current tempo.
    pub fn resolve_secs(&self, registry: &super::registry::ParamRegistry, tempo_bpm: f32) -> f32 {
        match self {
            EffectDuration::Seconds(p) => p.resolve(registry),
            EffectDuration::Beats(p) => {
                let beats = p.resolve(registry);
                if tempo_bpm > 0.0 {
                    beats * (60.0 / tempo_bpm)
                } else {
                    beats // fallback: treat beats as seconds
                }
            }
        }
    }
}

/// Unique identifier for a parameter in the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ParamId(pub u32);

/// Unique identifier for an effect instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EffectId(pub u32);

/// A complete effect specification emitted by the parser.
/// Carries everything needed to bind the effect to the engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectSpec {
    pub effect: super::instance::EffectFn,
    pub op: MathOp,
    /// Inner effects that produce shared parameters.
    /// Referenced via ParamRef::SubEffect(idx) in the root effect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_effects: Vec<SubEffectSpec>,
    #[serde(default = "default_width")]
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubEffectSpec {
    pub effect: super::instance::EffectFn,
    pub op: MathOp,
}

fn default_width() -> f32 {
    100.0
}

//! Conversion functions from legacy effect types (effects.rs, fx_graph.rs)
//! to the unified EffectFn/ParamRef types.
//!
//! These exist to bridge the parser (which still emits old types) during migration.
//! Eventually the parser should emit EffectFn directly.

use crate::engine::effects::Effect;
use crate::engine::fx_graph::{
    GeneratorType, ParsedEffect, FxParam, FxDuration,
    Easing as FxEasing, MathOp as FxMathOp,
};
use crate::engine::command::Duration;
use super::types::*;
use super::instance::EffectFn;
use super::registry::{ParamCategory, ParamRegistry};

/// Convert a legacy `Effect` (from effects.rs) to a unified `EffectFn` + `MathOp`.
pub fn convert_effect(effect: &Effect) -> (EffectFn, MathOp) {
    match effect {
        Effect::Fade { target_val, duration } => {
            let dur = convert_duration(duration);
            (
                EffectFn::Fade {
                    from_val: None, // will use start_val captured at bind time
                    to_val: *target_val,
                    duration: dur,
                },
                MathOp::Replace,
            )
        }
        Effect::Cycle { min_val, max_val, duration, easing, method } => {
            (
                EffectFn::Cycle {
                    min: ParamRef::Literal(*min_val),
                    max: ParamRef::Literal(*max_val),
                    duration: convert_duration(duration),
                    easing: convert_easing(easing),
                },
                convert_math_method(method),
            )
        }
        Effect::Random { min_val, max_val, duration, easing, method } => {
            (
                EffectFn::Random {
                    min: ParamRef::Literal(*min_val),
                    max: ParamRef::Literal(*max_val),
                    duration: convert_duration(duration),
                    easing: convert_easing(easing),
                    zero_return: false,
                },
                convert_math_method(method),
            )
        }
        Effect::Random0 { min_val, max_val, duration, easing, method } => {
            (
                EffectFn::Random {
                    min: ParamRef::Literal(*min_val),
                    max: ParamRef::Literal(*max_val),
                    duration: convert_duration(duration),
                    easing: convert_easing(easing),
                    zero_return: true,
                },
                convert_math_method(method),
            )
        }
    }
}

/// Convert a legacy `ParsedEffect` (from fx_graph.rs) to unified effect(s).
///
/// Returns:
/// - `root_effect`: The main EffectFn to bind per-fixture
/// - `root_op`: The MathOp for the root effect
/// - `sub_effects`: Vec of (param_name, EffectFn, MathOp) for inner generators
///   that need to be registered as shared params and bound before the root.
/// - `width`: The spread width percentage
pub fn convert_parsed_effect(
    effect: &ParsedEffect,
    registry: &mut ParamRegistry,
) -> ConvertedEffect {
    let mut sub_effects = Vec::new();
    let mut param_id_map = std::collections::HashMap::new();

    // First, register inner generators as shared params and create their effects
    for inner_gen in &effect.inner_generators {
        let param_name = format!("_fx_gen_{}", inner_gen.id);
        let inner_param = std::sync::Arc::new(crate::param::FloatParam::new(0.0));
        let param_id = registry.register(param_name.clone(), inner_param, ParamCategory::Effect);
        param_id_map.insert(inner_gen.id, param_id);

        let (inner_effect, inner_op) = convert_generator_type(&inner_gen.gen_type, &param_id_map, registry);
        sub_effects.push((param_id, inner_effect, inner_op));
    }

    // Convert the root generator
    let (root_effect, _) = convert_generator_type(&effect.root.gen_type, &param_id_map, registry);
    let root_op = convert_fx_math_op(&effect.operation);

    ConvertedEffect {
        root_effect,
        root_op,
        sub_effects,
        width: effect.width,
    }
}

pub struct ConvertedEffect {
    pub root_effect: EffectFn,
    pub root_op: MathOp,
    /// (ParamId of shared param, EffectFn to run on it, MathOp)
    pub sub_effects: Vec<(ParamId, EffectFn, MathOp)>,
    pub width: f32,
}

fn convert_generator_type(
    gen_type: &GeneratorType,
    param_id_map: &std::collections::HashMap<uuid::Uuid, ParamId>,
    registry: &ParamRegistry,
) -> (EffectFn, MathOp) {
    match gen_type {
        GeneratorType::Cycle { min_val, max_val, duration, easing } => {
            (
                EffectFn::Cycle {
                    min: convert_fx_param(min_val, param_id_map),
                    max: convert_fx_param(max_val, param_id_map),
                    duration: convert_fx_duration(duration, param_id_map),
                    easing: convert_fx_easing(easing),
                },
                MathOp::Replace,
            )
        }
        GeneratorType::Random { min_val, max_val, duration, easing, is_rnd0 } => {
            (
                EffectFn::Random {
                    min: convert_fx_param(min_val, param_id_map),
                    max: convert_fx_param(max_val, param_id_map),
                    duration: convert_fx_duration(duration, param_id_map),
                    easing: convert_fx_easing(easing),
                    zero_return: *is_rnd0,
                },
                MathOp::Replace,
            )
        }
        GeneratorType::Follow { target_fixture, target_param, delay } => {
            let name = format!("{}.{}", target_fixture, target_param);
            let source_id = registry.lookup(&name).unwrap_or(ParamId(0));
            (
                EffectFn::Follow {
                    source: source_id,
                    delay: convert_fx_duration(delay, param_id_map),
                    offset: 0.0,
                    scale: None,
                },
                MathOp::Add,
            )
        }
        GeneratorType::Manual { .. } => {
            // Manual/external input — stub as static 0
            (EffectFn::Static { value: 0.0 }, MathOp::Replace)
        }
    }
}

fn convert_fx_param(
    param: &FxParam,
    param_id_map: &std::collections::HashMap<uuid::Uuid, ParamId>,
) -> ParamRef {
    match param {
        FxParam::Static(v) => ParamRef::Literal(*v),
        FxParam::Modulated { base, generator_id } => {
            if let Some(id) = param_id_map.get(generator_id) {
                ParamRef::Param(*id)
            } else {
                ParamRef::Literal(*base)
            }
        }
    }
}

fn convert_fx_duration(
    dur: &FxDuration,
    param_id_map: &std::collections::HashMap<uuid::Uuid, ParamId>,
) -> EffectDuration {
    match dur {
        FxDuration::Time(p) => EffectDuration::Seconds(convert_fx_param(p, param_id_map)),
        FxDuration::Tempo(p) => EffectDuration::Beats(convert_fx_param(p, param_id_map)),
    }
}

fn convert_duration(dur: &Duration) -> EffectDuration {
    match dur {
        Duration::Time(s) => EffectDuration::Seconds(ParamRef::Literal(*s)),
        Duration::Tempo(b) => EffectDuration::Beats(ParamRef::Literal(*b)),
    }
}

fn convert_easing(easing: &crate::engine::effects::Easing) -> Easing {
    match easing {
        crate::engine::effects::Easing::Linear => Easing::Linear,
        crate::engine::effects::Easing::Sine => Easing::Sine,
        crate::engine::effects::Easing::Step => Easing::Step,
    }
}

fn convert_fx_easing(easing: &FxEasing) -> Easing {
    match easing {
        FxEasing::Linear => Easing::Linear,
        FxEasing::Sine => Easing::Sine,
        FxEasing::Step => Easing::Step,
    }
}

fn convert_math_method(method: &crate::engine::effects::MathMethod) -> MathOp {
    match method {
        crate::engine::effects::MathMethod::Absolute => MathOp::Replace,
        crate::engine::effects::MathMethod::Add => MathOp::Add,
        crate::engine::effects::MathMethod::Subtract => MathOp::Subtract,
        crate::engine::effects::MathMethod::Multiply => MathOp::Multiply,
    }
}

fn convert_fx_math_op(op: &FxMathOp) -> MathOp {
    match op {
        FxMathOp::Add => MathOp::Add,
        FxMathOp::Subtract => MathOp::Subtract,
        FxMathOp::Multiply => MathOp::Multiply,
        FxMathOp::Replace => MathOp::Replace,
    }
}

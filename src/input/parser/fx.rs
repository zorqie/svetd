use std::collections::HashMap;

use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};
use crate::engine::fx::{
    Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, PhaseSpread, SubEffectSpec,
    WaveDirection, WaveShape,
};
use crate::settings::TimeUnit;

use super::timing::normalize_duration_token;

pub(super) enum ParsedFx {
    Spec(EffectSpec),
    Control(FxControl),
}

pub(super) fn starts_with_fx_open(s: &str) -> bool {
    s.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("fx("))
}

pub(super) fn is_fx_call(s: &str) -> bool {
    starts_with_fx_open(s) && s.ends_with(')')
}

fn is_fx_wave_keyword(s: &str) -> bool {
    matches!(s.trim().to_lowercase().as_str(), "linear" | "sine" | "step")
}

fn is_fx_method_keyword(s: &str) -> bool {
    parse_math_op(s).is_some()
}

fn parse_math_op(s: &str) -> Option<MathOp> {
    match s.trim().to_lowercase().as_str() {
        "abs" | "absolute" | "replace" => Some(MathOp::Replace),
        "add" => Some(MathOp::Add),
        "sub" | "subtract" => Some(MathOp::Subtract),
        "mul" | "multiply" => Some(MathOp::Multiply),
        _ => None,
    }
}

fn parse_wave_shape(s: &str) -> Option<WaveShape> {
    match s.trim().to_lowercase().as_str() {
        "sine" => Some(WaveShape::Sine),
        "bell" => Some(WaveShape::Bell),
        "triangle" | "tri" => Some(WaveShape::Triangle),
        "ramp_up" | "linear" => Some(WaveShape::RampUp),
        "ramp_down" => Some(WaveShape::RampDown),
        "square" | "step" => Some(WaveShape::Square),
        _ => None,
    }
}

fn parse_wave_direction(s: &str) -> Option<WaveDirection> {
    match s.trim().to_lowercase().as_str() {
        "forward" => Some(WaveDirection::Forward),
        "backward" => Some(WaveDirection::Backward),
        "bounce" => Some(WaveDirection::Bounce),
        "random" => Some(WaveDirection::Random),
        "alternate" => Some(WaveDirection::Alternate),
        _ => None,
    }
}

fn parse_beat_offset(s: &str) -> Option<f32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let (sign, rest) = if let Some(r) = t.strip_prefix('-') {
        (-1.0f32, r.trim())
    } else if let Some(r) = t.strip_prefix('+') {
        (1.0f32, r.trim())
    } else {
        (1.0f32, t)
    };
    let dur = EffectDuration::parse_str_with_default(rest, TimeUnit::Beats)?;
    match dur {
        EffectDuration::Beats(ParamRef::Literal(b)) => Some(sign * b),
        _ => None,
    }
}

fn parse_loops(s: &str) -> Option<Option<u32>> {
    let t = s.trim().to_lowercase();
    if t == "0" || t == "inf" || t == "infinite" {
        Some(None)
    } else if let Ok(n) = t.parse::<u32>() {
        Some(Some(n))
    } else {
        None
    }
}

fn parse_multiplier(s: &str) -> Option<f32> {
    let t = s.trim();
    let num = t.strip_suffix('x').or_else(|| t.strip_suffix('X'))?;
    num.trim().parse::<f32>().ok()
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_phase_spread(s: &str) -> Option<PhaseSpread> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("random") {
        return Some(PhaseSpread::Random);
    }
    t.replace('%', "").trim().parse::<f32>().ok().map(PhaseSpread::Percent)
}

fn is_explicit_duration_token(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !starts_with_fx_open(t)
        && !t.contains('/')
        && (t.ends_with(['s', 'S', 'b', 'B']) || t.contains(':'))
}

fn normalize_fx_param_token(val: &str, default_unit: TimeUnit) -> String {
    let val = val.trim();
    if is_fx_call(val) {
        normalize_fx_call(val, default_unit)
    } else if let Some((num, dur)) = val.split_once('/') {
        format!(
            "{}/{}",
            num.trim(),
            normalize_duration_token(dur, default_unit)
        )
    } else {
        val.to_string()
    }
}

pub(super) fn normalize_fx_call(input: &str, default_unit: TimeUnit) -> String {
    let trimmed = input.trim();
    if !is_fx_call(trimmed) {
        return trimmed.to_string();
    }
    let inner = &trimmed[3..trimmed.len() - 1];
    let args = split_fx_args(inner);
    if args.is_empty() {
        return trimmed.to_string();
    }
    let first_lower = args[0].to_lowercase();
    let is_wave = first_lower == "wave" || parse_wave_shape(&first_lower).is_some();
    let is_legacy = matches!(first_lower.as_str(), "rnd" | "rnd0");

    let mut out_args = Vec::with_capacity(args.len());
    let start_idx = if is_wave || is_legacy {
        out_args.push(args[0].clone());
        1
    } else {
        0
    };

    let mut pos_num_count = 0usize;
    let mut seen_wave_or_method = false;
    let mut seen_dur = false;
    for arg in args.iter().skip(start_idx) {
        if arg.contains('=') && !starts_with_fx_open(arg) {
            let parts: Vec<&str> = arg.splitn(2, '=').collect();
            let k = parts[0].trim();
            let v = parts[1].trim();
            let kl = k.to_lowercase();
            if matches!(kl.as_str(), "t" | "time" | "duration" | "speed" | "rate") {
                if parse_multiplier(v).is_some() {
                    out_args.push(arg.clone());
                } else {
                    out_args.push(format!("{}={}", k, normalize_duration_token(v, default_unit)));
                }
            } else if matches!(kl.as_str(), "h" | "height" | "w" | "width" | "min" | "max") {
                if parse_multiplier(v).is_some() {
                    out_args.push(arg.clone());
                } else {
                    out_args.push(format!("{}={}", k, normalize_fx_param_token(v, default_unit)));
                }
            } else if is_fx_call(v) {
                out_args.push(format!("{}={}", k, normalize_fx_call(v, default_unit)));
            } else {
                out_args.push(arg.clone());
            }
        } else if is_wave {
            if parse_wave_shape(arg).is_some()
                || parse_wave_direction(arg).is_some()
                || parse_math_op(arg).is_some()
                || matches!(arg.to_lowercase().as_str(), "mirror" | "once" | "loop")
            {
                out_args.push(arg.clone());
            } else if is_explicit_duration_token(arg) && !seen_dur {
                seen_dur = true;
                out_args.push(normalize_duration_token(arg, default_unit));
            } else if pos_num_count >= 1 && !arg.contains('/') && !starts_with_fx_open(arg) && !seen_dur {
                seen_dur = true;
                out_args.push(normalize_duration_token(arg, default_unit));
            } else {
                pos_num_count += 1;
                out_args.push(normalize_fx_param_token(arg, default_unit));
            }
        } else if is_legacy {
            if is_fx_wave_keyword(arg) || is_fx_method_keyword(arg) {
                seen_wave_or_method = true;
                out_args.push(arg.clone());
            } else if is_explicit_duration_token(arg) && !seen_dur {
                seen_dur = true;
                out_args.push(normalize_duration_token(arg, default_unit));
            } else if !arg.contains('/')
                && !starts_with_fx_open(arg)
                && !seen_dur
                && (seen_wave_or_method || pos_num_count >= 2)
            {
                seen_dur = true;
                out_args.push(normalize_duration_token(arg, default_unit));
            } else {
                pos_num_count += 1;
                out_args.push(normalize_fx_param_token(arg, default_unit));
            }
        } else {
            out_args.push(arg.clone());
        }
    }
    format!("fx({})", out_args.join(","))
}

fn split_fx_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut depth = 0;

    for c in input.chars() {
        match c {
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth == 0 => {
                args.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        args.push(current.trim().to_string());
    }
    args
}

fn parse_param_ref(
    val: &str,
    default_unit: TimeUnit,
    subs: &mut Vec<SubEffectSpec>,
) -> Option<ParamRef> {
    let val = val.trim();
    if starts_with_fx_open(val) {
        let nested = parse_fx_spec(val, default_unit)?;
        subs.extend(nested.sub_effects);
        subs.push(SubEffectSpec {
            effect: nested.effect,
            op: nested.op,
        });
        return Some(ParamRef::SubEffect(subs.len() - 1));
    }
    if let Some((target_str, dur_str)) = val.split_once('/') {
        if dur_str.contains('/') {
            return None;
        }
        let target = target_str
            .trim()
            .replace('%', "")
            .parse::<f32>()
            .ok()?;
        let dur = EffectDuration::parse_str_with_default(dur_str, default_unit)?;
        if dur.is_zero() {
            return Some(ParamRef::Literal(target));
        }
        subs.push(SubEffectSpec {
            effect: EffectFn::Ease {
                from_val: Some(0.0),
                to_val: target,
                duration: dur,
                easing: Easing::Linear,
            },
            op: MathOp::Replace,
        });
        return Some(ParamRef::SubEffect(subs.len() - 1));
    }
    val.replace('%', "").trim().parse::<f32>().ok().map(ParamRef::Literal)
}

fn parse_duration_param(
    val: &str,
    default_unit: TimeUnit,
    subs: &mut Vec<SubEffectSpec>,
) -> Option<EffectDuration> {
    let val = val.trim();
    if starts_with_fx_open(val) {
        let nested = parse_fx_spec(val, default_unit)?;
        subs.extend(nested.sub_effects);
        subs.push(SubEffectSpec {
            effect: nested.effect,
            op: nested.op,
        });
        return Some(EffectDuration::Seconds(ParamRef::SubEffect(
            subs.len() - 1,
        )));
    }
    EffectDuration::parse_str_with_default(val, default_unit)
}

pub(super) fn parse_fx_spec(input: &str, default_unit: TimeUnit) -> Option<EffectSpec> {
    match parse_fx_expr(input, default_unit)? {
        ParsedFx::Spec(spec) => Some(spec),
        ParsedFx::Control(_) => None,
    }
}

pub(super) fn parse_fx_expr(input: &str, default_unit: TimeUnit) -> Option<ParsedFx> {
    let input = input.trim();
    if !is_fx_call(input) {
        return None;
    }
    let inner = &input[3..input.len() - 1];
    let args = split_fx_args(inner);
    if args.is_empty() {
        return None;
    }

    let first_lower = args[0].to_lowercase();

    // Branch 1: Wave (explicit `wave` keyword or shape-first positional shorthand)
    if first_lower == "wave" || parse_wave_shape(&first_lower).is_some() {
        return parse_wave_spec(&args, default_unit).map(ParsedFx::Spec);
    }

    // Branch 2: Random (rnd / rnd0)
    if matches!(first_lower.as_str(), "rnd" | "rnd0") {
        return parse_legacy_spec(&args, &first_lower, default_unit).map(ParsedFx::Spec);
    }

    // Branch 3: Live FxControl
    parse_fx_control(&args, default_unit).map(ParsedFx::Control)
}

fn parse_wave_spec(args: &[String], default_unit: TimeUnit) -> Option<EffectSpec> {
    let first_lower = args[0].to_lowercase();
    let mut shape = if first_lower == "wave" {
        None
    } else {
        parse_wave_shape(&first_lower)
    };
    let mut sub_effects: Vec<SubEffectSpec> = Vec::new();
    let mut height: Option<ParamRef> = None;
    let mut time: Option<EffectDuration> = None;
    let mut width: ParamRef = ParamRef::Literal(100.0);
    let mut phase: PhaseSpread = PhaseSpread::Percent(100.0);
    let mut op: MathOp = MathOp::Add;
    let mut split: usize = 1;
    let mut mirror: bool = false;
    let mut group_by: usize = 1;
    let mut direction: WaveDirection = WaveDirection::Forward;
    let mut offset: f32 = 0.0;
    let mut loops: Option<u32> = None;
    let mut ease_param: Option<String> = None;

    for arg in args.iter().skip(1) {
        if arg.contains('=') && !starts_with_fx_open(arg) {
            let (k, v) = arg.split_once('=')?;
            let k = k.trim().to_lowercase();
            let v = v.trim();
            match k.as_str() {
                "shape" => shape = Some(parse_wave_shape(v)?),
                "h" | "height" => height = Some(parse_param_ref(v, default_unit, &mut sub_effects)?),
                "t" | "time" | "duration" | "speed" | "rate" => {
                    time = Some(parse_duration_param(v, default_unit, &mut sub_effects)?);
                }
                "w" | "width" => width = parse_param_ref(v, default_unit, &mut sub_effects)?,
                "ph" | "phase" | "spread" | "phase_spread" => phase = parse_phase_spread(v)?,
                "op" | "method" => op = parse_math_op(v)?,
                "into" | "split" => {
                    let n = v.parse::<usize>().ok()?;
                    if n == 0 {
                        return None;
                    }
                    split = n;
                }
                "mirror" => mirror = parse_bool(v)?,
                "by" | "groupby" | "group_by" | "group" => {
                    let n = v.parse::<usize>().ok()?;
                    if n == 0 {
                        return None;
                    }
                    group_by = n;
                }
                "dir" | "direction" => direction = parse_wave_direction(v)?,
                "offset" => offset = parse_beat_offset(v)?,
                "loop" | "loops" => loops = parse_loops(v)?,
                "ease_param" | "ease" => {
                    ease_param = Some(match v.to_lowercase().as_str() {
                        "h" | "height" => "height".to_string(),
                        "w" | "width" => "width".to_string(),
                        "t" | "time" | "duration" | "speed" | "rate" => "time".to_string(),
                        _ => return None,
                    });
                }
                _ => return None,
            }
        } else {
            let lower = arg.trim().to_lowercase();
            if lower == "mirror" {
                mirror = true;
            } else if lower == "once" {
                loops = Some(1);
            } else if lower == "loop" {
                loops = None;
            } else if shape.is_none() && parse_wave_shape(&lower).is_some() {
                shape = parse_wave_shape(&lower);
            } else if let Some(d) = parse_wave_direction(&lower) {
                direction = d;
            } else if let Some(m) = parse_math_op(&lower) {
                op = m;
            } else if is_explicit_duration_token(arg) && time.is_none() {
                time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else if height.is_none() {
                height = Some(parse_param_ref(arg, default_unit, &mut sub_effects)?);
            } else if time.is_none() && !arg.contains('/') && !starts_with_fx_open(arg) {
                time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else {
                return None;
            }
        }
    }

    Some(EffectSpec {
        effect: EffectFn::Wave {
            shape: shape.unwrap_or(WaveShape::Sine),
            height: height.unwrap_or(ParamRef::Literal(100.0)),
            time: time.unwrap_or_else(|| EffectDuration::beats(1.0)),
            width,
            phase,
            split,
            mirror,
            group_by,
            direction,
            offset,
            loops,
        },
        op,
        sub_effects,
        width: 100.0,
        ease_param,
    })
}

fn parse_fx_control(args: &[String], default_unit: TimeUnit) -> Option<FxControl> {
    if args.len() == 1 && !args[0].contains('=') {
        let lower = args[0].trim().to_lowercase();
        match lower.as_str() {
            "pause" => return Some(FxControl::Pause),
            "resume" | "unpause" => return Some(FxControl::Resume),
            "reverse" => return Some(FxControl::Reverse),
            _ => {
                if let Some(dir) = parse_wave_direction(&lower) {
                    return Some(FxControl::SetDirection(dir));
                }
            }
        }
    }

    let mut patches = Vec::with_capacity(args.len());
    for arg in args {
        if arg.contains('=') {
            let (k, v) = arg.split_once('=')?;
            let k = k.trim().to_lowercase();
            let v = v.trim();
            match k.as_str() {
                "shape" => patches.push(FxParamPatch::Shape(parse_wave_shape(v)?)),
                "h" | "height" => {
                    let pv = if let Some(m) = parse_multiplier(v) {
                        FxPatchValue::Multiply(m)
                    } else {
                        FxPatchValue::Absolute(v.replace('%', "").trim().parse::<f32>().ok()?)
                    };
                    patches.push(FxParamPatch::Height(pv));
                }
                "t" | "time" | "duration" | "speed" | "rate" => {
                    let pv = if let Some(m) = parse_multiplier(v) {
                        FxPatchValue::Multiply(m)
                    } else {
                        FxPatchValue::Absolute(EffectDuration::parse_str_with_default(
                            v,
                            default_unit,
                        )?)
                    };
                    patches.push(FxParamPatch::Time(pv));
                }
                "w" | "width" => {
                    let pv = if let Some(m) = parse_multiplier(v) {
                        FxPatchValue::Multiply(m)
                    } else {
                        FxPatchValue::Absolute(v.replace('%', "").trim().parse::<f32>().ok()?)
                    };
                    patches.push(FxParamPatch::Width(pv));
                }
                "ph" | "phase" | "spread" | "phase_spread" => {
                    let pv = if let Some(m) = parse_multiplier(v) {
                        FxPatchValue::Multiply(m)
                    } else {
                        FxPatchValue::Absolute(parse_phase_spread(v)?)
                    };
                    patches.push(FxParamPatch::Phase(pv));
                }
                "op" | "method" => patches.push(FxParamPatch::Op(parse_math_op(v)?)),
                "into" | "split" => {
                    let n = v.parse::<usize>().ok()?;
                    if n == 0 {
                        return None;
                    }
                    patches.push(FxParamPatch::Split(n));
                }
                "mirror" => patches.push(FxParamPatch::Mirror(parse_bool(v)?)),
                "by" | "groupby" | "group_by" | "group" => {
                    let n = v.parse::<usize>().ok()?;
                    if n == 0 {
                        return None;
                    }
                    patches.push(FxParamPatch::GroupBy(n));
                }
                "dir" | "direction" => {
                    patches.push(FxParamPatch::Direction(parse_wave_direction(v)?))
                }
                "offset" => patches.push(FxParamPatch::Offset(parse_beat_offset(v)?)),
                "loop" | "loops" => patches.push(FxParamPatch::Loops(parse_loops(v)?)),
                _ => return None,
            }
        } else {
            let lower = arg.trim().to_lowercase();
            match lower.as_str() {
                "once" => patches.push(FxParamPatch::Loops(Some(1))),
                "loop" => patches.push(FxParamPatch::Loops(None)),
                "mirror" => patches.push(FxParamPatch::Mirror(true)),
                _ => {
                    if let Some(dir) = parse_wave_direction(&lower) {
                        patches.push(FxParamPatch::Direction(dir));
                    } else if let Some(op) = parse_math_op(&lower) {
                        patches.push(FxParamPatch::Op(op));
                    } else {
                        return None;
                    }
                }
            }
        }
    }

    if patches.is_empty() {
        None
    } else {
        Some(FxControl::Mutate(patches))
    }
}

fn parse_legacy_spec(
    args: &[String],
    effect_name: &str,
    default_unit: TimeUnit,
) -> Option<EffectSpec> {
    let mut sub_effects: Vec<SubEffectSpec> = Vec::new();
    let mut named_args = HashMap::new();
    let mut numeric_pos: Vec<String> = Vec::new();
    let mut pos_dur: Option<String> = None;
    let mut pos_wave: Option<String> = None;
    let mut pos_method: Option<String> = None;

    for arg in args.iter().skip(1) {
        if arg.contains('=') && !starts_with_fx_open(arg) {
            let parts: Vec<&str> = arg.splitn(2, '=').collect();
            named_args.insert(parts[0].trim().to_lowercase(), parts[1].trim().to_string());
        } else if is_fx_wave_keyword(arg) {
            if pos_wave.is_none() {
                pos_wave = Some(arg.clone());
            }
        } else if is_fx_method_keyword(arg) {
            if pos_method.is_none() {
                pos_method = Some(arg.clone());
            }
        } else if is_explicit_duration_token(arg) && pos_dur.is_none() {
            pos_dur = Some(arg.clone());
        } else if !arg.contains('/')
            && !starts_with_fx_open(arg)
            && pos_dur.is_none()
            && (pos_wave.is_some() || pos_method.is_some() || numeric_pos.len() >= 2)
        {
            pos_dur = Some(arg.clone());
        } else {
            numeric_pos.push(arg.clone());
        }
    }

    let (pos_min, pos_max) = match numeric_pos.len() {
        0 => (None, None),
        1 => {
            if named_args.contains_key("max") && !named_args.contains_key("min") {
                (Some(numeric_pos.remove(0)), None)
            } else {
                (None, Some(numeric_pos.remove(0)))
            }
        }
        _ => (
            Some(numeric_pos[0].clone()),
            Some(numeric_pos[1].clone()),
        ),
    };

    let min_str = named_args
        .get("min")
        .cloned()
        .or(pos_min)
        .unwrap_or_else(|| "0".to_string());
    let max_str = named_args
        .get("max")
        .cloned()
        .or(pos_max)
        .unwrap_or_else(|| "100".to_string());
    let dur_str = named_args
        .get("duration")
        .or(named_args.get("speed"))
        .or(named_args.get("rate"))
        .cloned()
        .or(pos_dur)
        .unwrap_or_else(|| "1b".to_string());

    let min_val = parse_param_ref(&min_str, default_unit, &mut sub_effects)?;
    let max_val = parse_param_ref(&max_str, default_unit, &mut sub_effects)?;
    let duration = parse_duration_param(&dur_str, default_unit, &mut sub_effects)?;

    let wave_str = named_args
        .get("wave")
        .or(named_args.get("easing"))
        .cloned()
        .or(pos_wave)
        .unwrap_or_else(|| "linear".to_string());
    let easing = match wave_str.to_lowercase().as_str() {
        "sine" => Easing::Sine,
        "step" => Easing::Step,
        _ => Easing::Linear,
    };

    let method_str = named_args
        .get("method")
        .or(named_args.get("op"))
        .cloned()
        .or(pos_method)
        .unwrap_or_else(|| "absolute".to_string());
    let operation = parse_math_op(&method_str).unwrap_or(MathOp::Replace);

    let width_str = named_args
        .get("width")
        .or(named_args.get("w"))
        .cloned()
        .unwrap_or_else(|| "100".to_string());
    let width = width_str.replace('%', "").parse::<f32>().unwrap_or(100.0);

    let beat_offset = match named_args.get("offset") {
        Some(v) => parse_beat_offset(v)?,
        None => 0.0,
    };

    let ease_param = match named_args.get("ease_param").or(named_args.get("ease")) {
        Some(v) => match v.trim().to_lowercase().as_str() {
            "max" => Some("max".to_string()),
            "min" => Some("min".to_string()),
            "duration" | "speed" | "rate" => Some("duration".to_string()),
            _ => return None,
        },
        None => None,
    };

    let effect = EffectFn::Random {
        min: min_val,
        max: max_val,
        duration,
        easing,
        zero_return: effect_name == "rnd0",
        beat_offset,
    };

    Some(EffectSpec {
        effect,
        op: operation,
        sub_effects,
        width,
        ease_param,
    })
}

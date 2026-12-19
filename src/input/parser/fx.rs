use std::collections::HashMap;

use crate::engine::fx::{
    Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, SubEffectSpec,
};
use crate::settings::TimeUnit;

use super::timing::normalize_duration_token;

fn is_fx_wave_keyword(s: &str) -> bool {
    matches!(s.trim().to_lowercase().as_str(), "linear" | "sine" | "step")
}

fn is_fx_method_keyword(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "absolute" | "replace" | "add" | "sub" | "subtract" | "mul" | "multiply"
    )
}

fn is_explicit_duration_token(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !t.starts_with("fx(")
        && !t.contains('/')
        && (t.ends_with(['s', 'S', 'b', 'B']) || t.contains(':'))
}

fn normalize_fx_param_token(val: &str, default_unit: TimeUnit) -> String {
    let val = val.trim();
    if val.starts_with("fx(") && val.ends_with(')') {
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
    if !trimmed.starts_with("fx(") || !trimmed.ends_with(')') {
        return trimmed.to_string();
    }
    let inner = &trimmed[3..trimmed.len() - 1];
    let args = split_fx_args(inner);
    if args.is_empty() {
        return trimmed.to_string();
    }
    let mut out_args = Vec::with_capacity(args.len());
    out_args.push(args[0].clone());
    let mut pos_num_count = 0usize;
    let mut seen_wave_or_method = false;
    let mut seen_dur = false;
    for arg in args.iter().skip(1) {
        if arg.contains('=') && !arg.starts_with("fx(") {
            let parts: Vec<&str> = arg.splitn(2, '=').collect();
            let k = parts[0].trim();
            let v = parts[1].trim();
            let kl = k.to_lowercase();
            if kl == "duration" || kl == "speed" || kl == "rate" {
                out_args.push(format!("{}={}", k, normalize_duration_token(v, default_unit)));
            } else if kl == "min" || kl == "max" {
                out_args.push(format!("{}={}", k, normalize_fx_param_token(v, default_unit)));
            } else if v.starts_with("fx(") && v.ends_with(')') {
                out_args.push(format!("{}={}", k, normalize_fx_call(v, default_unit)));
            } else {
                out_args.push(arg.clone());
            }
        } else if is_fx_wave_keyword(arg) || is_fx_method_keyword(arg) {
            seen_wave_or_method = true;
            out_args.push(arg.clone());
        } else if is_explicit_duration_token(arg) && !seen_dur {
            seen_dur = true;
            out_args.push(normalize_duration_token(arg, default_unit));
        } else if !arg.contains('/')
            && !arg.starts_with("fx(")
            && !seen_dur
            && (seen_wave_or_method || pos_num_count >= 2)
        {
            seen_dur = true;
            out_args.push(normalize_duration_token(arg, default_unit));
        } else {
            pos_num_count += 1;
            out_args.push(normalize_fx_param_token(arg, default_unit));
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

pub(super) fn parse_fx_spec(input: &str, default_unit: TimeUnit) -> Option<EffectSpec> {
    let input = input.trim();
    if !input.starts_with("fx(") || !input.ends_with(')') {
        return None;
    }
    let inner = &input[3..input.len() - 1];
    let args = split_fx_args(inner);
    if args.is_empty() {
        return None;
    }

    let effect_name = args[0].to_lowercase();

    let mut sub_effects: Vec<SubEffectSpec> = Vec::new();

    let parse_param =
        |val: &str, default: f32, subs: &mut Vec<SubEffectSpec>| -> Option<ParamRef> {
            let val = val.trim();
            if val.starts_with("fx(") {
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
            Some(ParamRef::Literal(
                val.replace('%', "").parse::<f32>().unwrap_or(default),
            ))
        };

    let parse_duration_param =
        |val: &str, subs: &mut Vec<SubEffectSpec>| -> Option<EffectDuration> {
            let val = val.trim();
            if val.starts_with("fx(") {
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
            Some(
                EffectDuration::parse_str_with_default(val, default_unit)
                    .unwrap_or_else(|| EffectDuration::beats(1.0)),
            )
        };

    let mut named_args = HashMap::new();
    let mut numeric_pos: Vec<String> = Vec::new();
    let mut pos_dur: Option<String> = None;
    let mut pos_wave: Option<String> = None;
    let mut pos_method: Option<String> = None;

    for arg in args.iter().skip(1) {
        if arg.contains('=') && !arg.starts_with("fx(") {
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
            && !arg.starts_with("fx(")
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

    let min_val = parse_param(&min_str, 0.0, &mut sub_effects)?;
    let max_val = parse_param(&max_str, 100.0, &mut sub_effects)?;
    let duration = parse_duration_param(&dur_str, &mut sub_effects)?;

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
    let operation = match method_str.to_lowercase().as_str() {
        "add" => MathOp::Add,
        "sub" | "subtract" => MathOp::Subtract,
        "mul" | "multiply" => MathOp::Multiply,
        _ => MathOp::Replace,
    };

    let width_str = named_args
        .get("width")
        .or(named_args.get("w"))
        .cloned()
        .unwrap_or_else(|| "100".to_string());
    let width = width_str.replace('%', "").parse::<f32>().unwrap_or(100.0);

    let ease_param = match named_args.get("ease_param").or(named_args.get("ease")) {
        Some(v) => match v.trim().to_lowercase().as_str() {
            "max" => Some("max".to_string()),
            "min" => Some("min".to_string()),
            "duration" | "speed" | "rate" => Some("duration".to_string()),
            _ => return None,
        },
        None => None,
    };

    let effect = if effect_name == "rnd" {
        EffectFn::Random {
            min: min_val,
            max: max_val,
            duration,
            easing,
            zero_return: false,
        }
    } else if effect_name == "rnd0" {
        EffectFn::Random {
            min: min_val,
            max: max_val,
            duration,
            easing,
            zero_return: true,
        }
    } else {
        EffectFn::Cycle {
            min: min_val,
            max: max_val,
            duration,
            easing,
        }
    };

    Some(EffectSpec {
        effect,
        op: operation,
        sub_effects,
        width,
        ease_param,
    })
}

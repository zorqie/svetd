use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};
use crate::engine::fx::{
    parse_named_duration_ref, parse_named_param_ref, Easing, EffectDuration, EffectFn, EffectSpec,
    MathOp, ParamRef, PeriodicParams, PhaseSpread, SubEffectSpec, WaveDirection, WaveShape,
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

fn parse_periodic_easing(s: &str) -> Option<Easing> {
    match s.trim().to_lowercase().as_str() {
        "linear" => Some(Easing::Linear),
        "sine" => Some(Easing::Sine),
        "step" => Some(Easing::Step),
        _ => None,
    }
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

fn is_explicit_duration_token(s: &str, default_unit: TimeUnit) -> bool {
    let t = s.trim();
    if t.is_empty() || starts_with_fx_open(t) || t.contains('/') {
        return false;
    }
    if (t.ends_with(['s', 'S', 'b', 'B']) || t.contains(':'))
        && EffectDuration::parse_str_with_default(t, default_unit).is_some()
    {
        return true;
    }
    (t.ends_with(":b") || t.ends_with(":B") || t.ends_with(":s") || t.ends_with(":S"))
        && parse_named_duration_ref(t, default_unit).is_some()
}

fn normalize_fx_duration_token(val: &str, default_unit: TimeUnit) -> String {
    let t = val.trim();
    if let Some(dur) = parse_named_duration_ref(t, default_unit) {
        if t.ends_with(":b") || t.ends_with(":B") || t.ends_with(":s") || t.ends_with(":S") {
            return t.to_string();
        }
        return match dur {
            EffectDuration::Beats(_) => format!("{}:b", t),
            EffectDuration::Seconds(_) => format!("{}:s", t),
        };
    }
    normalize_duration_token(t, default_unit)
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
    let Some(args) = split_fx_args(inner) else {
        return trimmed.to_string();
    };
    if args.is_empty() {
        return trimmed.to_string();
    }
    let first_lower = args[0].to_lowercase();
    let is_chase = first_lower == "chase";
    let is_periodic = first_lower == "wave"
        || parse_wave_shape(&first_lower).is_some()
        || matches!(first_lower.as_str(), "rnd" | "rnd0");

    let mut out_args = Vec::with_capacity(args.len());
    let start_idx = if is_periodic || is_chase {
        out_args.push(args[0].clone());
        1
    } else {
        0
    };

    let mut pos_num_count = 0usize;
    let mut preset_count = 0usize;
    let mut seen_dur = false;
    for arg in args.iter().skip(start_idx) {
        if !is_quoted_token(arg) && arg.contains('=') && !starts_with_fx_open(arg) {
            let parts: Vec<&str> = arg.splitn(2, '=').collect();
            let k = parts[0].trim();
            let v = parts[1].trim();
            let kl = k.to_lowercase();
            if matches!(kl.as_str(), "t" | "time" | "duration" | "speed" | "rate") {
                if parse_multiplier(v).is_some() {
                    out_args.push(arg.clone());
                } else {
                    out_args.push(format!("{}={}", k, normalize_fx_duration_token(v, default_unit)));
                }
            } else if matches!(kl.as_str(), "h" | "height" | "w" | "width" | "m" | "mix") {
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
        } else if is_chase {
            if is_quoted_token(arg) {
                preset_count += 1;
                out_args.push(arg.clone());
            } else if parse_periodic_easing(arg).is_some()
                || parse_wave_direction(arg).is_some()
                || parse_math_op(arg).is_some()
                || matches!(arg.to_lowercase().as_str(), "mirror" | "once" | "loop")
            {
                out_args.push(arg.clone());
            } else if is_explicit_duration_token(arg, default_unit) && !seen_dur {
                seen_dur = true;
                out_args.push(normalize_fx_duration_token(arg, default_unit));
            } else if preset_count >= 2
                && !seen_dur
                && !arg.contains('/')
                && !starts_with_fx_open(arg)
                && (EffectDuration::parse_str_with_default(arg, default_unit).is_some()
                    || parse_named_duration_ref(arg, default_unit).is_some())
            {
                seen_dur = true;
                out_args.push(normalize_fx_duration_token(arg, default_unit));
            } else {
                preset_count += 1;
                out_args.push(arg.clone());
            }
        } else if is_periodic {
            if parse_wave_shape(arg).is_some()
                || parse_wave_direction(arg).is_some()
                || parse_math_op(arg).is_some()
                || matches!(arg.to_lowercase().as_str(), "mirror" | "once" | "loop")
            {
                out_args.push(arg.clone());
            } else if is_explicit_duration_token(arg, default_unit) && !seen_dur {
                seen_dur = true;
                out_args.push(normalize_fx_duration_token(arg, default_unit));
            } else if pos_num_count >= 1
                && !arg.contains('/')
                && !starts_with_fx_open(arg)
                && !seen_dur
            {
                seen_dur = true;
                out_args.push(normalize_fx_duration_token(arg, default_unit));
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

fn is_quoted_token(s: &str) -> bool {
    let t = s.trim();
    t.starts_with('\'') || t.starts_with('"')
}

fn unquote_fx_preset_name(token: &str) -> Option<(String, bool)> {
    let t = token.trim();
    if let Some(q) = t.chars().next().filter(|c| *c == '\'' || *c == '"') {
        if t.len() < 2 || !t.ends_with(q) {
            return None;
        }
        let inner = &t[q.len_utf8()..t.len() - q.len_utf8()];
        let mut out = String::with_capacity(inner.len());
        let mut escaped = false;
        for ch in inner.chars() {
            if escaped {
                match ch {
                    '\\' => out.push('\\'),
                    c if c == q => out.push(q),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                return None;
            } else {
                out.push(ch);
            }
        }
        if escaped || out.is_empty() {
            return None;
        }
        Some((out, true))
    } else {
        if t.is_empty()
            || starts_with_fx_open(t)
            || t.chars()
                .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '=' | '(' | ')' | ',' | '/'))
        {
            return None;
        }
        Some((t.to_string(), false))
    }
}

fn split_fx_args(input: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;

    for c in input.chars() {
        if let Some(q) = in_quote {
            current.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                in_quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                in_quote = Some(c);
                current.push(c);
            }
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                if depth == 0 {
                    return None;
                }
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
    if in_quote.is_some() || depth != 0 {
        return None;
    }
    if !current.trim().is_empty() {
        args.push(current.trim().to_string());
    }
    Some(args)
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
    if let Some(named) = parse_named_param_ref(val) {
        return Some(ParamRef::Named(named));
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
    if let Some(dur) = parse_named_duration_ref(val, default_unit) {
        return Some(dur);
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
    let args = split_fx_args(inner)?;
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
        return parse_random_spec(&args, default_unit).map(ParsedFx::Spec);
    }

    // Branch 3: PresetChase (chase)
    if first_lower == "chase" {
        return parse_chase_spec(&args, default_unit).map(ParsedFx::Spec);
    }

    // Branch 4: Live FxControl
    parse_fx_control(&args, default_unit).map(ParsedFx::Control)
}

struct PeriodicArgBuilder {
    time: Option<EffectDuration>,
    width: ParamRef,
    phase: PhaseSpread,
    op: MathOp,
    split: usize,
    mirror: bool,
    group_by: usize,
    direction: WaveDirection,
    offset: f32,
    loops: Option<u32>,
}

impl PeriodicArgBuilder {
    fn new(default_op: MathOp) -> Self {
        Self {
            time: None,
            width: ParamRef::Literal(100.0),
            phase: PhaseSpread::Percent(100.0),
            op: default_op,
            split: 1,
            mirror: false,
            group_by: 1,
            direction: WaveDirection::Forward,
            offset: 0.0,
            loops: None,
        }
    }

    fn try_named(
        &mut self,
        k: &str,
        v: &str,
        default_unit: TimeUnit,
        subs: &mut Vec<SubEffectSpec>,
    ) -> Option<bool> {
        match k {
            "t" | "time" | "duration" | "speed" | "rate" => {
                self.time = Some(parse_duration_param(v, default_unit, subs)?);
            }
            "w" | "width" => self.width = parse_param_ref(v, default_unit, subs)?,
            "ph" | "phase" | "spread" | "phase_spread" => self.phase = parse_phase_spread(v)?,
            "op" | "method" => self.op = parse_math_op(v)?,
            "into" | "split" => {
                let n = v.parse::<usize>().ok()?;
                if n == 0 {
                    return None;
                }
                self.split = n;
            }
            "mirror" => self.mirror = parse_bool(v)?,
            "by" | "groupby" | "group_by" | "group" => {
                let n = v.parse::<usize>().ok()?;
                if n == 0 {
                    return None;
                }
                self.group_by = n;
            }
            "dir" | "direction" => self.direction = parse_wave_direction(v)?,
            "offset" => self.offset = parse_beat_offset(v)?,
            "loop" | "loops" => self.loops = parse_loops(v)?,
            _ => return Some(false),
        }
        Some(true)
    }

    fn try_flag(&mut self, lower: &str) -> bool {
        if lower == "mirror" {
            self.mirror = true;
            true
        } else if lower == "once" {
            self.loops = Some(1);
            true
        } else if lower == "loop" {
            self.loops = None;
            true
        } else if let Some(d) = parse_wave_direction(lower) {
            self.direction = d;
            true
        } else if let Some(m) = parse_math_op(lower) {
            self.op = m;
            true
        } else {
            false
        }
    }

    fn finish(self) -> (PeriodicParams, MathOp) {
        (
            PeriodicParams {
                time: self.time.unwrap_or_else(|| EffectDuration::beats(1.0)),
                width: self.width,
                phase: self.phase,
                split: self.split,
                mirror: self.mirror,
                group_by: self.group_by,
                direction: self.direction,
                offset: self.offset,
                loops: self.loops,
            },
            self.op,
        )
    }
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
    let mut acc = PeriodicArgBuilder::new(MathOp::Add);
    let mut ease_param: Option<String> = None;

    for arg in args.iter().skip(1) {
        if arg.contains('=') && !starts_with_fx_open(arg) {
            let (k, v) = arg.split_once('=')?;
            let k = k.trim().to_lowercase();
            let v = v.trim();
            if acc.try_named(&k, v, default_unit, &mut sub_effects)? {
                continue;
            }
            match k.as_str() {
                "shape" => shape = Some(parse_wave_shape(v)?),
                "h" | "height" => {
                    height = Some(parse_param_ref(v, default_unit, &mut sub_effects)?)
                }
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
            if acc.try_flag(&lower) {
                continue;
            } else if shape.is_none() && parse_wave_shape(&lower).is_some() {
                shape = parse_wave_shape(&lower);
            } else if is_explicit_duration_token(arg, default_unit) && acc.time.is_none() {
                acc.time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else if height.is_none() {
                height = Some(parse_param_ref(arg, default_unit, &mut sub_effects)?);
            } else if acc.time.is_none() && !arg.contains('/') && !starts_with_fx_open(arg) {
                acc.time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else {
                return None;
            }
        }
    }

    let (periodic, op) = acc.finish();
    Some(EffectSpec {
        effect: EffectFn::Wave {
            shape: shape.unwrap_or(WaveShape::Sine),
            height: height.unwrap_or(ParamRef::Literal(100.0)),
            periodic,
        },
        op,
        sub_effects,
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
                "easing" => {
                    let s = match parse_periodic_easing(v)? {
                        Easing::Linear => WaveShape::RampUp,
                        Easing::Sine => WaveShape::Sine,
                        Easing::Step => WaveShape::Square,
                    };
                    patches.push(FxParamPatch::Shape(s));
                }
                "h" | "height" => {
                    let pv = if let Some(m) = parse_multiplier(v) {
                        FxPatchValue::Multiply(m)
                    } else {
                        FxPatchValue::Absolute(v.replace('%', "").trim().parse::<f32>().ok()?)
                    };
                    patches.push(FxParamPatch::Height(pv));
                }
                "m" | "mix" => {
                    let pv = if let Some(m) = parse_multiplier(v) {
                        FxPatchValue::Multiply(m)
                    } else {
                        FxPatchValue::Absolute(v.replace('%', "").trim().parse::<f32>().ok()?)
                    };
                    patches.push(FxParamPatch::Mix(pv));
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

fn parse_random_spec(args: &[String], default_unit: TimeUnit) -> Option<EffectSpec> {
    let zero_return = args[0].eq_ignore_ascii_case("rnd0");
    let mut sub_effects: Vec<SubEffectSpec> = Vec::new();
    let mut height: Option<ParamRef> = None;
    let mut easing = Easing::Linear;
    let mut acc = PeriodicArgBuilder::new(MathOp::Add);
    let mut ease_param: Option<String> = None;

    for arg in args.iter().skip(1) {
        if arg.contains('=') && !starts_with_fx_open(arg) {
            let (k, v) = arg.split_once('=')?;
            let k = k.trim().to_lowercase();
            let v = v.trim();
            if acc.try_named(&k, v, default_unit, &mut sub_effects)? {
                continue;
            }
            match k.as_str() {
                "h" | "height" => {
                    height = Some(parse_param_ref(v, default_unit, &mut sub_effects)?)
                }
                "easing" | "shape" => easing = parse_periodic_easing(v)?,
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
            if acc.try_flag(&lower) {
                continue;
            } else if let Some(e) = parse_periodic_easing(&lower) {
                easing = e;
            } else if is_explicit_duration_token(arg, default_unit) && acc.time.is_none() {
                acc.time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else if height.is_none() {
                height = Some(parse_param_ref(arg, default_unit, &mut sub_effects)?);
            } else if acc.time.is_none() && !arg.contains('/') && !starts_with_fx_open(arg) {
                acc.time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else {
                return None;
            }
        }
    }

    let (periodic, op) = acc.finish();
    Some(EffectSpec {
        effect: EffectFn::Random {
            height: height.unwrap_or(ParamRef::Literal(100.0)),
            easing,
            zero_return,
            periodic,
        },
        op,
        sub_effects,
        ease_param,
    })
}

fn parse_chase_spec(args: &[String], default_unit: TimeUnit) -> Option<EffectSpec> {
    let mut sub_effects: Vec<SubEffectSpec> = Vec::new();
    let mut presets: Vec<String> = Vec::new();
    let mut mix: ParamRef = ParamRef::Literal(100.0);
    let mut easing = Easing::Linear;
    let mut acc = PeriodicArgBuilder::new(MathOp::Replace);
    let mut ease_param: Option<String> = None;

    for arg in args.iter().skip(1) {
        if is_quoted_token(arg) {
            let (name, _) = unquote_fx_preset_name(arg)?;
            presets.push(name);
        } else if arg.contains('=') && !starts_with_fx_open(arg) {
            let (k, v) = arg.split_once('=')?;
            let k = k.trim().to_lowercase();
            let v = v.trim();
            if acc.try_named(&k, v, default_unit, &mut sub_effects)? {
                continue;
            }
            match k.as_str() {
                "m" | "mix" => mix = parse_param_ref(v, default_unit, &mut sub_effects)?,
                "easing" | "shape" => easing = parse_periodic_easing(v)?,
                "ease_param" | "ease" => {
                    ease_param = Some(match v.to_lowercase().as_str() {
                        "m" | "mix" => "mix".to_string(),
                        "w" | "width" => "width".to_string(),
                        "t" | "time" | "duration" | "speed" | "rate" => "time".to_string(),
                        _ => return None,
                    });
                }
                _ => return None,
            }
        } else {
            let lower = arg.trim().to_lowercase();
            if acc.try_flag(&lower) {
                continue;
            } else if let Some(e) = parse_periodic_easing(&lower) {
                easing = e;
            } else if is_explicit_duration_token(arg, default_unit) && acc.time.is_none() {
                acc.time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else if presets.len() >= 2
                && acc.time.is_none()
                && !arg.contains('/')
                && !starts_with_fx_open(arg)
                && (EffectDuration::parse_str_with_default(arg, default_unit).is_some()
                    || parse_named_duration_ref(arg, default_unit).is_some())
            {
                acc.time = Some(parse_duration_param(arg, default_unit, &mut sub_effects)?);
            } else {
                let (name, _) = unquote_fx_preset_name(arg)?;
                presets.push(name);
            }
        }
    }

    if presets.len() < 2 {
        return None;
    }

    let (periodic, op) = acc.finish();
    Some(EffectSpec {
        effect: EffectFn::PresetChase {
            presets,
            mix,
            easing,
            periodic,
        },
        op,
        sub_effects,
        ease_param,
    })
}

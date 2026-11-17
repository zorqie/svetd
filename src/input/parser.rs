use crate::engine::command::{Command, Duration, SystemCommand, Value};
use crate::engine::fx::{
    Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, SubEffectSpec,
};
use crate::engine::target::{ChannelList, Target};
use crate::store::cue_store::{Cue, CueStore};
use crate::store::group_store::GroupStore;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

#[derive(Default)]
pub struct ParserState {
    pub last_target: Option<Target>,
    pub saved_effects: HashMap<String, EffectSpec>,
    pub cue_store: Option<Arc<RwLock<CueStore>>>,
    pub group_store: Option<Arc<RwLock<GroupStore>>>,
}

pub static PARSER_STATE: LazyLock<Mutex<ParserState>> =
    LazyLock::new(|| Mutex::new(ParserState::default()));

pub fn parse_command_line(
    line: &str,
) -> Result<Option<Vec<SystemCommand>>, String> {
    let mut state = PARSER_STATE.lock().unwrap();
    let cue_store = state.cue_store.clone();
    let group_store = state.group_store.clone();
    let mut resolver = move |prefix: &str, name: &str| -> String {
        match prefix {
            "g" => group_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| format!("{}{}", prefix, name)),
            "q" => cue_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| format!("{}{}", prefix, name)),
            _ => format!("{}{}", prefix, name),
        }
    };
    let line = line.trim();
    let lower_line = line.to_lowercase();

    if lower_line == "swap" {
        return Ok(Some(vec![SystemCommand::SwapWorkspaces]));
    } else if lower_line == "clear" {
        return Ok(Some(vec![SystemCommand::ClearWorkspace {
            workspace: "pgm".to_string(),
        }]));
    } else if lower_line == "clear live" {
        return Ok(Some(vec![SystemCommand::ClearWorkspace {
            workspace: "live".to_string(),
        }]));
    } else if lower_line == "clear blind" {
        return Ok(Some(vec![SystemCommand::ClearWorkspace {
            workspace: "blind".to_string(),
        }]));
    } else if lower_line == "clear all" {
        return Ok(Some(vec![SystemCommand::ClearWorkspace {
            workspace: "all".to_string(),
        }]));
    } else if lower_line.starts_with("save ") {
        let remainder = line[5..].trim();
        if remainder.to_lowercase().starts_with("q") && remainder.contains("=") {
            let parts: Vec<&str> = remainder.splitn(2, '=').collect();
            let q_id = parts[0].trim().to_lowercase();
            let q_name = parts[1].trim().to_string();
            return Ok(Some(vec![SystemCommand::SaveProgrammer {
                name: q_name,
                id: Some(q_id),
            }]));
        } else {
            return Ok(Some(vec![SystemCommand::SaveProgrammer {
                name: remainder.to_string(),
                id: None,
            }]));
        }
    }

    if lower_line.starts_with("go ") {
        let arg = line[3..].trim().to_string();
        let cmd = if arg.to_lowercase().starts_with("q") {
            SystemCommand::AddCue {
                workspace: "live".to_string(),
                cue: crate::engine::command::CueOrId::Id(arg),
                playback: None,
            }
        } else {
            SystemCommand::StartCueList { list: arg, playback: None }
        };
        return Ok(Some(vec![cmd]));
    }

    if lower_line.starts_with("stop ") {
        let arg = line[5..].trim().to_string();
        let cmd = if arg.to_lowercase().starts_with("q") {
            SystemCommand::RemoveCue {
                workspace: "live".to_string(),
                cue: arg,
            }
        } else if arg.to_lowercase() == "blind" {
            SystemCommand::RemoveCue {
                workspace: "live".to_string(),
                cue: "blind".to_string(),
            }
        } else {
            SystemCommand::StopCueList { list: arg, playback: None }
        };
        return Ok(Some(vec![cmd]));
    }
    
    if lower_line == "top blind" {
        return Ok(Some(vec![SystemCommand::RemoveCue {
            workspace: "live".to_string(),
            cue: "blind".to_string(),
        }]));
    }

    if lower_line.starts_with("add q") {
        let is_blind = lower_line.ends_with('?');
        let cue_name = lower_line[4..].trim_end_matches('?').trim().to_string();
        let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
        return Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Id(cue_name),
            playback: None,
        }]));
    }

    if lower_line.starts_with("sub q") {
        let is_blind = lower_line.ends_with('?');
        let cue_name = lower_line[4..].trim_end_matches('?').trim().to_string();
        let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
        return Ok(Some(vec![SystemCommand::RemoveCue {
            workspace,
            cue: cue_name,
        }]));
    }

    if line.is_empty() || line.eq_ignore_ascii_case("go") {
        if line.eq_ignore_ascii_case("go") {
            return Ok(Some(vec![SystemCommand::AddCue {
                workspace: "live".to_string(),
                cue: crate::engine::command::CueOrId::Id("blind".to_string()),
                playback: None,
            }]));
        } else {
            // Empty string without "go" does nothing now that pending_commands is gone
            return Ok(None);
        }
    }

    let is_delayed = line.ends_with('?');
    let line_to_parse = if is_delayed {
        &line[..line.len() - 1]
    } else {
        line
    };

    if let Some(cmds) = parse_command(line_to_parse, &mut state, &mut resolver) {
        let workspace = if is_delayed { "blind" } else { "pgm" }.to_string();
        let mut cue = Cue::new("CLI", cmds);
        cue.raw_commands = vec![line.to_string()];
        
        Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Cue(cue),
            playback: None,
        }]))
    } else {
        Err("Unrecognized command format.".to_string())
    }
}

pub fn parse_command(
    line: &str,
    state: &mut ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Option<Vec<Command>> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }

    let parts: Vec<&str> = line.splitn(2, '@').collect();
    let target_str = parts[0].trim();

    let target = if target_str.is_empty() {
        state.last_target.clone()?
    } else {
        let t = parse_target(target_str, resolver, state.last_target.as_ref())?;
        match &t {
            Target::WithParameters(inner, _) => {
                state.last_target = Some((**inner).clone());
            }
            _ => {
                state.last_target = Some(t.clone());
            }
        }
        t
    };

    if parts.len() < 2 {
        return Some(vec![]);
    }

    let action_str = parts[1].trim();
    if action_str.is_empty() {
        return Some(vec![]);
    }

    let command = if action_str.starts_with("fx(") && action_str.ends_with(')') {
        if let Some(spec) = parse_fx_spec(action_str) {
            Command::StartEffect { target, spec }
        } else {
            return None;
        }
    } else if let Some(saved_spec) = state.saved_effects.get(action_str) {
        Command::StartEffect {
            target,
            spec: saved_spec.clone(),
        }
    } else if action_str.contains('/') {
        let parts: Vec<&str> = action_str.splitn(2, '/').collect();
        let val_str = parts[0].trim();
        let dur_str = parts[1].trim();

        let target_val = if val_str.eq_ignore_ascii_case("full") {
            255.0
        } else {
            let num = val_str.replace("%", "").parse::<f32>().unwrap_or(0.0);
            if val_str.contains("%") {
                num * 2.55
            } else {
                num
            }
        };
        let duration = parse_duration(dur_str).unwrap_or(Duration::Time(0.0));

        Command::StartEffect {
            target,
            spec: EffectSpec {
                effect: EffectFn::Fade {
                    from_val: None,
                    to_val: target_val,
                    duration: convert_duration(&duration),
                },
                op: MathOp::Replace,
                sub_effects: vec![],
                width: 100.0,
            },
        }
    } else {
        let mut val_str = if action_str.ends_with('!') {
            &action_str[..action_str.len() - 1]
        } else {
            action_str
        };

        let mut multiplier = 1.0;
        if val_str.ends_with('%') {
            val_str = &val_str[..val_str.len() - 1];
            multiplier = 2.55;
        }

        if val_str.eq_ignore_ascii_case("full") {
            Command::SetLevel {
                target,
                value: Value::Numeric(255.0),
            }
        } else if let Ok(num) = val_str.parse::<f32>() {
            Command::SetLevel {
                target,
                value: Value::Numeric(num * multiplier),
            }
        } else {
            let lower = val_str.to_lowercase();
            if ["red", "green", "blue", "purple", "white"].contains(&lower.as_str()) {
                Command::SetColor {
                    target,
                    color: Value::Semantic(lower),
                }
            } else if ["center", "up", "down"].contains(&lower.as_str()) {
                Command::SetPosition {
                    target,
                    pos: Value::Semantic(lower),
                }
            } else {
                Command::SetLevel {
                    target,
                    value: Value::Semantic(lower),
                }
            }
        }
    };

    Some(vec![command])
}

fn parse_target(
    target_str: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    last_target: Option<&Target>,
) -> Option<Target> {
    let mut base_target_str = target_str;
    let mut param_names = Vec::new();

    while let Some(idx) = base_target_str.rfind('.') {
        if idx > 0 && base_target_str.as_bytes()[idx - 1] != b'.' {
            let p = &base_target_str[idx + 1..];
            if !p.is_empty() {
                let mut chars = p.chars();
                if let Some(first) = chars.next() {
                    let capitalized = format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase());
                    param_names.insert(0, capitalized);
                }
            }
            base_target_str = &base_target_str[..idx];
        } else if idx == 0 {
            let p = &base_target_str[1..];
            if !p.is_empty() {
                let mut chars = p.chars();
                if let Some(first) = chars.next() {
                    let capitalized = format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase());
                    param_names.insert(0, capitalized);
                }
            }
            base_target_str = "";
            break;
        } else {
            break;
        }
    }

    let mut channels = Vec::new();
    let mut fixtures = Vec::new();
    let mut groups = Vec::new();

    if !base_target_str.is_empty() {
        for part in base_target_str.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }

        let lower = part.to_lowercase();
        if lower.starts_with('g') {
            let id_str = &part[1..];
            let resolved = if id_str
                .chars()
                .next()
                .map_or(false, |c| c.is_ascii_alphabetic() || c == '_')
            {
                resolver("g", id_str)
            } else {
                format!("g{}", id_str)
            };
            groups.push(resolved);
        } else if lower.starts_with('f') {
            let f_part = &lower[1..];
            if f_part.contains("..") {
                let range: Vec<&str> = f_part.split("..").collect();
                if range.len() == 2 {
                    if let (Ok(start), Ok(end)) = (range[0].parse::<u16>(), range[1].parse::<u16>())
                    {
                        for i in start..=end {
                            fixtures.push(format!("F{}", i));
                        }
                    }
                }
            } else if let Ok(num) = f_part.parse::<u16>() {
                fixtures.push(format!("F{}", num));
            } else {
                let resolved = if f_part
                    .chars()
                    .next()
                    .map_or(false, |c| c.is_ascii_alphabetic() || c == '_')
                {
                    resolver("f", f_part)
                } else {
                    format!("F{}", f_part)
                };
                fixtures.push(resolved);
            }
        } else if lower.chars().next().map_or(false, |c| c.is_ascii_digit()) {
            if lower.contains("..") {
                let range_and_step: Vec<&str> = lower.split('*').collect();
                let range: Vec<&str> = range_and_step[0].split("..").collect();
                let step = if range_and_step.len() == 2 {
                    range_and_step[1].parse::<usize>().unwrap_or(1)
                } else {
                    1
                };

                if range.len() == 2 {
                    if let (Ok(start), Ok(end)) = (range[0].parse::<u16>(), range[1].parse::<u16>())
                    {
                        for ch in (start..=end).step_by(step) {
                            channels.push(ch);
                        }
                    }
                }
            } else if let Ok(ch) = lower.parse::<u16>() {
                channels.push(ch);
            }
        }
        }
    }

    let mut targets = Vec::new();
    if !channels.is_empty() {
        channels.sort_unstable();
        channels.dedup();
        targets.push(Target::Channels(ChannelList(channels)));
    }
    if !fixtures.is_empty() {
        targets.push(Target::Fixtures(fixtures));
    }
    if !groups.is_empty() {
        targets.push(Target::Groups(groups));
    }

    let base_target = if base_target_str.is_empty() {
        last_target.cloned()
    } else {
        match targets.len() {
            0 => None,
            1 => Some(targets.into_iter().next().unwrap()),
            _ => Some(Target::Mixed(targets)),
        }
    };

    if let Some(base) = base_target {
        if !param_names.is_empty() {
            Some(Target::WithParameters(Box::new(base), param_names))
        } else {
            Some(base)
        }
    } else {
        None
    }
}

fn parse_duration(s: &str) -> Option<Duration> {
    if s.ends_with('b') {
        let num_str = &s[..s.len() - 1];
        if num_str.contains('/') {
            let parts: Vec<&str> = num_str.splitn(2, '/').collect();
            if let (Ok(num), Ok(den)) = (parts[0].parse::<f32>(), parts[1].parse::<f32>()) {
                if den != 0.0 {
                    return Some(Duration::Tempo(num / den));
                }
            }
        } else if let Ok(val) = num_str.parse::<f32>() {
            return Some(Duration::Tempo(val));
        }
    } else if s.ends_with('s') {
        let num_str = &s[..s.len() - 1];
        if let Ok(val) = num_str.parse::<f32>() {
            return Some(Duration::Time(val));
        }
    } else if let Ok(val) = s.parse::<f32>() {
        return Some(Duration::Time(val));
    }
    None
}

fn split_fx_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut depth = 0;
    
    for c in input.chars() {
        match c {
            '(' => { depth += 1; current.push(c); },
            ')' => { depth -= 1; current.push(c); },
            ',' if depth == 0 => {
                args.push(current.trim().to_string());
                current.clear();
            },
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        args.push(current.trim().to_string());
    }
    args
}

fn parse_fx_spec(input: &str) -> Option<EffectSpec> {
    let input = input.trim();
    if !input.starts_with("fx(") || !input.ends_with(')') {
        return None;
    }
    let inner = &input[3..input.len() - 1];
    let args = split_fx_args(inner);
    if args.is_empty() { return None; }

    let effect_name = args[0].to_lowercase();

    let mut sub_effects: Vec<SubEffectSpec> = Vec::new();

    // Parse a value param, detecting nested fx() and linking via SubEffect index
    let parse_param = |val: &str, default: f32, subs: &mut Vec<SubEffectSpec>| -> ParamRef {
        if val.starts_with("fx(") {
            if let Some(nested) = parse_fx_spec(val) {
                // Flatten: add nested sub_effects first, then the root as a new sub_effect
                let offset = subs.len();
                subs.extend(nested.sub_effects);
                subs.push(SubEffectSpec {
                    effect: nested.effect,
                    op: nested.op,
                });
                return ParamRef::SubEffect(offset + subs.len() - 1 - offset);
            }
        }
        ParamRef::Literal(val.replace("%", "").parse::<f32>().unwrap_or(default))
    };

    let parse_duration_param = |val: &str, subs: &mut Vec<SubEffectSpec>| -> EffectDuration {
        if val.starts_with("fx(") {
            if let Some(nested) = parse_fx_spec(val) {
                let offset = subs.len();
                subs.extend(nested.sub_effects);
                subs.push(SubEffectSpec {
                    effect: nested.effect,
                    op: nested.op,
                });
                return EffectDuration::Seconds(ParamRef::SubEffect(offset + subs.len() - 1 - offset));
            }
        }
        convert_duration(&parse_duration(val).unwrap_or(Duration::Tempo(1.0)))
    };

    // Dictionary for named parameters and positional tracking
    let mut named_args = HashMap::new();
    let mut positional = Vec::new();

    for arg in args.iter().skip(1) {
        if arg.contains('=') && !arg.starts_with("fx(") {
            let parts: Vec<&str> = arg.splitn(2, '=').collect();
            named_args.insert(parts[0].trim().to_lowercase(), parts[1].trim().to_string());
        } else {
            positional.push(arg.clone());
        }
    }

    let min_str = named_args.get("min").cloned().unwrap_or_else(|| positional.get(0).cloned().unwrap_or("0".to_string()));
    let max_str = named_args.get("max").cloned().unwrap_or_else(|| positional.get(1).cloned().unwrap_or("100".to_string()));
    let dur_str = named_args.get("duration").or(named_args.get("speed")).or(named_args.get("rate")).cloned().unwrap_or_else(|| positional.get(2).cloned().unwrap_or("1b".to_string()));

    let min_val = parse_param(&min_str, 0.0, &mut sub_effects);
    let max_val = parse_param(&max_str, 100.0, &mut sub_effects);
    let duration = parse_duration_param(&dur_str, &mut sub_effects);

    let wave_str = named_args.get("wave").or(named_args.get("easing")).cloned().unwrap_or_else(|| positional.get(3).cloned().unwrap_or("linear".to_string()));
    let easing = match wave_str.to_lowercase().as_str() {
        "sine" => Easing::Sine,
        "step" => Easing::Step,
        _ => Easing::Linear,
    };

    let method_str = named_args.get("method").or(named_args.get("op")).cloned().unwrap_or_else(|| positional.get(4).cloned().unwrap_or("absolute".to_string()));
    let operation = match method_str.to_lowercase().as_str() {
        "add" => MathOp::Add,
        "sub" | "subtract" => MathOp::Subtract,
        "mul" | "multiply" => MathOp::Multiply,
        _ => MathOp::Replace,
    };

    let width_str = named_args.get("width").or(named_args.get("w")).cloned().unwrap_or("100".to_string());
    let width = width_str.replace("%", "").parse::<f32>().unwrap_or(100.0);

    let effect = if effect_name == "rnd" {
        EffectFn::Random { min: min_val, max: max_val, duration, easing, zero_return: false }
    } else if effect_name == "rnd0" {
        EffectFn::Random { min: min_val, max: max_val, duration, easing, zero_return: true }
    } else {
        EffectFn::Cycle { min: min_val, max: max_val, duration, easing }
    };

    Some(EffectSpec {
        effect,
        op: operation,
        sub_effects,
        width,
    })
}

fn convert_duration(dur: &Duration) -> EffectDuration {
    match dur {
        Duration::Time(s) => EffectDuration::Seconds(ParamRef::Literal(*s)),
        Duration::Tempo(b) => EffectDuration::Beats(ParamRef::Literal(*b)),
    }
}

use crate::engine::command::{Command, Cue, Duration, SystemCommand, Value};
use crate::engine::effects::Effect;
use crate::engine::fx_graph::{FxDuration, FxParam, GeneratorNode, GeneratorType, MathOp, ParsedEffect, Easing};
use crate::engine::target::{ChannelList, Target};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

#[derive(Default)]
pub struct ParserState {
    pub last_target: Option<Target>,
    pub saved_effects: HashMap<String, Effect>,
}

pub static PARSER_STATE: LazyLock<Mutex<ParserState>> =
    LazyLock::new(|| Mutex::new(ParserState::default()));

pub fn parse_command_line(
    line: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Result<Option<Vec<SystemCommand>>, String> {
    let mut state = PARSER_STATE.lock().unwrap();
    let line = line.trim();
    let lower_line = line.to_lowercase();

    if lower_line == "swap" {
        return Ok(Some(vec![SystemCommand::SwapWorkspaces]));
    } else if lower_line == "clear" {
        return Ok(Some(vec![SystemCommand::ClearWorkspace {
            workspace: "programmer".to_string(),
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
        let resolved = if arg.to_lowercase().starts_with("q") {
            arg.clone()
        } else {
            let res = resolver("q", &arg);
            if res == format!("q{}", arg) {
                arg.clone()
            } else {
                res
            }
        };

        let cmd = if resolved.to_lowercase().starts_with("q") {
            SystemCommand::AddCue {
                workspace: "live".to_string(),
                cue: crate::engine::command::CueOrId::Id(resolved),
            }
        } else {
            SystemCommand::StartCueList { list: arg }
        };
        return Ok(Some(vec![cmd]));
    }

    if lower_line.starts_with("stop ") {
        let arg = line[5..].trim().to_string();
        let resolved = if arg.to_lowercase().starts_with("q") {
            arg.clone()
        } else {
            let res = resolver("q", &arg);
            if res == format!("q{}", arg) {
                arg.clone()
            } else {
                res
            }
        };

        let cmd = if resolved.to_lowercase().starts_with("q") {
            SystemCommand::RemoveCue {
                workspace: "live".to_string(),
                cue: resolved,
            }
        } else if resolved.to_lowercase() == "blind" {
            SystemCommand::RemoveCue {
                workspace: "live".to_string(),
                cue: "blind".to_string(),
            }
        } else {
            SystemCommand::StopCueList { list: arg }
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
        let workspace = if is_blind { "blind" } else { "programmer" }.to_string();
        let resolved = if cue_name.to_lowercase().starts_with('q') {
            let rest = &cue_name[1..];
            let res = resolver("q", rest);
            if res == format!("q{}", rest) {
                cue_name
            } else {
                res
            }
        } else {
            let res = resolver("q", &cue_name);
            if res == format!("q{}", cue_name) {
                format!("q{}", cue_name)
            } else {
                res
            }
        };
        return Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Id(resolved),
        }]));
    }

    if lower_line.starts_with("sub q") {
        let is_blind = lower_line.ends_with('?');
        let cue_name = lower_line[4..].trim_end_matches('?').trim().to_string();
        let workspace = if is_blind { "blind" } else { "programmer" }.to_string();
        let resolved = if cue_name.to_lowercase().starts_with('q') {
            let rest = &cue_name[1..];
            let res = resolver("q", rest);
            if res == format!("q{}", rest) {
                cue_name
            } else {
                res
            }
        } else {
            let res = resolver("q", &cue_name);
            if res == format!("q{}", cue_name) {
                format!("q{}", cue_name)
            } else {
                res
            }
        };
        return Ok(Some(vec![SystemCommand::RemoveCue {
            workspace,
            cue: resolved,
        }]));
    }

    if line.is_empty() || line.eq_ignore_ascii_case("go") {
        if line.eq_ignore_ascii_case("go") {
            return Ok(Some(vec![SystemCommand::AddCue {
                workspace: "live".to_string(),
                cue: crate::engine::command::CueOrId::Id("blind".to_string()),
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

    if let Some(cmds) = parse_command(line_to_parse, &mut state, resolver) {
        let workspace = if is_delayed { "blind" } else { "programmer" }.to_string();
        let mut cue = Cue::new("CLI", cmds);
        cue.raw_commands = vec![line.to_string()];
        
        Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Cue(cue),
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

    let lower_line = line.to_lowercase();
    if lower_line.starts_with("add q") {
        let cue_name = lower_line[4..].trim().to_string();
        let resolved = if cue_name.to_lowercase().starts_with('q') {
            let rest = cue_name[1..].trim();
            let res = resolver("q", rest);
            if res == format!("q{}", rest) {
                cue_name
            } else {
                res
            }
        } else {
            let res = resolver("q", &cue_name);
            if res == format!("q{}", cue_name) {
                format!("q{}", cue_name)
            } else {
                res
            }
        };
        return Some(vec![Command::IncludeCue { cue: resolved }]);
    }

    if lower_line.starts_with("sub q") {
        let cue_name = lower_line[4..].trim().to_string();
        let resolved = if cue_name.to_lowercase().starts_with('q') {
            let rest = cue_name[1..].trim();
            let res = resolver("q", rest);
            if res == format!("q{}", rest) {
                cue_name
            } else {
                res
            }
        } else {
            let res = resolver("q", &cue_name);
            if res == format!("q{}", cue_name) {
                format!("q{}", cue_name)
            } else {
                res
            }
        };
        return Some(vec![Command::ExcludeCue { cue: resolved }]);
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
        if let Some(parsed_fx) = parse_fx_node(action_str) {
            Command::StartFx { target, fx: parsed_fx }
        } else {
            // fallback if it fails?
            return None;
        }
    } else if let Some(saved_effect) = state.saved_effects.get(action_str) {
        Command::StartEffect {
            target,
            effect: saved_effect.clone(),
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
            effect: Effect::Fade {
                target_val,
                duration,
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

fn parse_fx_node(input: &str) -> Option<ParsedEffect> {
    let input = input.trim();
    if !input.starts_with("fx(") || !input.ends_with(')') {
        return None;
    }
    let inner = &input[3..input.len() - 1];
    let args = split_fx_args(inner);
    if args.is_empty() { return None; }

    let effect_name = args[0].to_lowercase();
    
    let mut inner_gens = Vec::new();
    
    // Helper to parse an FxParam, detecting nested fx()
    let parse_param = |val: &str, default: f32, inner_gens: &mut Vec<GeneratorNode>| -> FxParam {
        if val.starts_with("fx(") {
            if let Some(nested) = parse_fx_node(val) {
                inner_gens.push(nested.root);
                inner_gens.extend(nested.inner_generators);
                return FxParam::Modulated { base: 0.0, generator_id: inner_gens.last().unwrap().id };
            }
        }
        FxParam::Static(val.replace("%", "").parse::<f32>().unwrap_or(default))
    };

    let parse_duration_param = |val: &str, inner_gens: &mut Vec<GeneratorNode>| -> FxDuration {
        if val.starts_with("fx(") {
            if let Some(nested) = parse_fx_node(val) {
                inner_gens.push(nested.root);
                inner_gens.extend(nested.inner_generators);
                return FxDuration::Time(FxParam::Modulated { base: 0.0, generator_id: inner_gens.last().unwrap().id });
            }
        }
        FxDuration::from_duration(parse_duration(val).unwrap_or(Duration::Tempo(1.0)))
    };

    // Dictionary for named parameters and positional tracking
    let mut named_args = HashMap::new();
    let mut positional = Vec::new();
    
    for arg in args.iter().skip(1) {
        if arg.contains('=') && !arg.starts_with("fx(") { // Basic named arg check
            let parts: Vec<&str> = arg.splitn(2, '=').collect();
            named_args.insert(parts[0].trim().to_lowercase(), parts[1].trim().to_string());
        } else {
            positional.push(arg.clone());
        }
    }

    let min_str = named_args.get("min").cloned().unwrap_or_else(|| positional.get(0).cloned().unwrap_or("0".to_string()));
    let max_str = named_args.get("max").cloned().unwrap_or_else(|| positional.get(1).cloned().unwrap_or("100".to_string()));
    let dur_str = named_args.get("duration").or(named_args.get("speed")).or(named_args.get("rate")).cloned().unwrap_or_else(|| positional.get(2).cloned().unwrap_or("1b".to_string()));
    
    let min_val = parse_param(&min_str, 0.0, &mut inner_gens);
    let max_val = parse_param(&max_str, 100.0, &mut inner_gens);
    let duration = parse_duration_param(&dur_str, &mut inner_gens);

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
        _ => MathOp::Replace, // Used to be Absolute
    };

    let width_str = named_args.get("width").or(named_args.get("w")).cloned().unwrap_or("100".to_string());
    let width = width_str.replace("%", "").parse::<f32>().unwrap_or(100.0);

    let gen_type = if effect_name == "rnd" {
        GeneratorType::Random { min_val, max_val, duration, easing, is_rnd0: false }
    } else if effect_name == "rnd0" {
        GeneratorType::Random { min_val, max_val, duration, easing, is_rnd0: true }
    } else {
        GeneratorType::Cycle { min_val, max_val, duration, easing }
    };

    let root = GeneratorNode {
        id: uuid::Uuid::new_v4(),
        gen_type,
        phase_offset: 0.0,
        current_phase: 0.0,
        current_val: 0.0,
        random_state: None,
    };

    Some(ParsedEffect {
        root,
        inner_generators: inner_gens,
        operation,
        width,
    })
}

use crate::engine::command::{
    AtValue, ChannelValue, Command, Hold, SystemCommand, TimedCommand, TimingSpec,
};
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

/// Split `s` by `/` only at parenthesis depth 0 (so `fx(cycle,0,255,1/2b)` is not split inside `fx(...)`).
fn split_top_level_slashes(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Parse activation / command timing slots (1, 2, or 4 slots after the initial value/identifier).
/// `slots` are the segments *after* the first `/` (so `slots.len()` is the slash count: 0, 1, 2, or 4).
pub fn parse_activation_timing_slots(slots: &[&str]) -> Result<TimingSpec, String> {
    let parse_opt_dur = |s: &str| -> Result<Option<EffectDuration>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            EffectDuration::parse_str(s).map(Some).ok_or_else(|| format!("Invalid duration: {}", s))
        }
    };

    let parse_opt_hold = |s: &str| -> Result<Option<Hold>, String> {
        let s = s.trim();
        if s.is_empty() {
            // D1: Empty hold slot means UntilRelease (represented as None in TimingSpec so it resolves to UntilRelease)
            Ok(None)
        } else {
            let dur = EffectDuration::parse_str(s)
                .ok_or_else(|| format!("Invalid hold duration: {}", s))?;
            Ok(Some(Hold::For(dur)))
        }
    };

    match slots.len() {
        0 => Ok(TimingSpec::default()),
        1 => Ok(TimingSpec {
            delay: None,
            ease_in: parse_opt_dur(slots[0])?,
            hold: None,
            ease_out: None,
        }),
        2 => Ok(TimingSpec {
            delay: parse_opt_dur(slots[0])?,
            ease_in: parse_opt_dur(slots[1])?,
            hold: None,
            ease_out: None,
        }),
        4 => Ok(TimingSpec {
            delay: parse_opt_dur(slots[0])?,
            ease_in: parse_opt_dur(slots[1])?,
            hold: parse_opt_hold(slots[2])?,
            ease_out: parse_opt_dur(slots[3])?,
        }),
        _ => Err("Invalid number of timing slots (expected 1, 2, or 4)".to_string()),
    }
}

/// Parse stop / clear timing slots (`stop q1/out` or `stop q1/hold/out`).
pub fn parse_release_timing_slots(slots: &[&str]) -> Result<TimingSpec, String> {
    let parse_opt_dur = |s: &str| -> Result<Option<EffectDuration>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            EffectDuration::parse_str(s).map(Some).ok_or_else(|| format!("Invalid duration: {}", s))
        }
    };

    let parse_opt_hold = |s: &str| -> Result<Option<Hold>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            let dur = EffectDuration::parse_str(s)
                .ok_or_else(|| format!("Invalid hold duration: {}", s))?;
            Ok(Some(Hold::For(dur)))
        }
    };

    match slots.len() {
        0 => Ok(TimingSpec::default()),
        1 => Ok(TimingSpec {
            delay: None,
            ease_in: None,
            hold: None,
            ease_out: parse_opt_dur(slots[0])?,
        }),
        2 => Ok(TimingSpec {
            delay: None,
            ease_in: None,
            hold: parse_opt_hold(slots[0])?,
            ease_out: parse_opt_dur(slots[1])?,
        }),
        _ => Err("Invalid number of release timing slots (expected 1 or 2)".to_string()),
    }
}

pub fn parse_command_line(line: &str) -> Result<Option<Vec<SystemCommand>>, String> {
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
    if line.is_empty() {
        return Ok(None);
    }
    let lower_line = line.to_lowercase();

    if lower_line == "swap" {
        return Ok(Some(vec![SystemCommand::SwapWorkspaces]));
    }

    if lower_line == "clear"
        || lower_line.starts_with("clear ")
        || lower_line.starts_with("clear/")
    {
        let rest = line[5..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let ws_part = slash_parts[0].trim().to_lowercase();
        let workspace = match ws_part.as_str() {
            "" | "pgm" => "pgm".to_string(),
            "live" => "live".to_string(),
            "blind" => "blind".to_string(),
            "all" => "all".to_string(),
            _ => return Err(format!("Unknown workspace for clear: {}", ws_part)),
        };
        let timing = parse_release_timing_slots(&slash_parts[1..])?;
        return Ok(Some(vec![SystemCommand::ClearWorkspace { workspace, timing }]));
    }

    if lower_line.starts_with("save ") {
        let remainder = line[5..].trim();
        if remainder.to_lowercase().starts_with('q') && remainder.contains('=') {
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

    if lower_line == "go" || lower_line.starts_with("go/") {
        let rest = line[2..].trim();
        let slash_parts = split_top_level_slashes(rest);
        if !slash_parts[0].trim().is_empty() {
            return Err("Unexpected token after go".to_string());
        }
        let timing = parse_activation_timing_slots(&slash_parts[1..])?;
        return Ok(Some(vec![SystemCommand::AddCue {
            workspace: "live".to_string(),
            cue: crate::engine::command::CueOrId::Id("blind".to_string()),
            playback: None,
            timing,
        }]));
    }

    if lower_line.starts_with("go ") {
        let rest = line[3..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let arg = slash_parts[0].trim().to_string();
        let timing = parse_activation_timing_slots(&slash_parts[1..])?;
        let cmd = if arg.to_lowercase().starts_with('q') {
            let resolved_id = resolver("q", &arg[1..]);
            SystemCommand::AddCue {
                workspace: "live".to_string(),
                cue: crate::engine::command::CueOrId::Id(resolved_id),
                playback: None,
                timing,
            }
        } else {
            SystemCommand::StartCueList {
                list: arg,
                playback: None,
                timing,
            }
        };
        return Ok(Some(vec![cmd]));
    }

    if lower_line.starts_with("next ") {
        let rest = line[5..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let list = slash_parts[0].trim().to_string();
        let timing = parse_activation_timing_slots(&slash_parts[1..])?;
        return Ok(Some(vec![SystemCommand::NextCueList { list, timing }]));
    }

    if lower_line.starts_with("prev ") {
        let rest = line[5..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let list = slash_parts[0].trim().to_string();
        let timing = parse_activation_timing_slots(&slash_parts[1..])?;
        return Ok(Some(vec![SystemCommand::PrevCueList { list, timing }]));
    }

    if lower_line.starts_with("stop ") {
        let rest = line[5..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let arg = slash_parts[0].trim().to_string();
        let timing = parse_release_timing_slots(&slash_parts[1..])?;
        let cmd = if arg.to_lowercase().starts_with('q') {
            let resolved_id = resolver("q", &arg[1..]);
            SystemCommand::RemoveCue {
                workspace: "live".to_string(),
                cue: resolved_id,
                timing,
            }
        } else if arg.eq_ignore_ascii_case("blind") {
            SystemCommand::RemoveCue {
                workspace: "live".to_string(),
                cue: "blind".to_string(),
                timing,
            }
        } else {
            SystemCommand::StopCueList {
                list: arg,
                playback: None,
                timing,
            }
        };
        return Ok(Some(vec![cmd]));
    }

    if lower_line == "top blind" {
        return Ok(Some(vec![SystemCommand::RemoveCue {
            workspace: "live".to_string(),
            cue: "blind".to_string(),
            timing: TimingSpec::default(),
        }]));
    }

    if lower_line.starts_with("add q") {
        let is_blind = lower_line.ends_with('?');
        let rest = line[4..].trim_end_matches('?').trim();
        let slash_parts = split_top_level_slashes(rest);
        let cue_arg = slash_parts[0].trim();
        let cue_id = resolver("q", &cue_arg[1..]);
        let timing = parse_activation_timing_slots(&slash_parts[1..])?;
        let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
        return Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Id(cue_id),
            playback: None,
            timing,
        }]));
    }

    if lower_line.starts_with("sub q") {
        let is_blind = lower_line.ends_with('?');
        let rest = line[4..].trim_end_matches('?').trim();
        let slash_parts = split_top_level_slashes(rest);
        let cue_arg = slash_parts[0].trim();
        let cue_id = resolver("q", &cue_arg[1..]);
        let timing = parse_release_timing_slots(&slash_parts[1..])?;
        let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
        return Ok(Some(vec![SystemCommand::RemoveCue {
            workspace,
            cue: cue_id,
            timing,
        }]));
    }

    let is_delayed = line.ends_with('?');
    let line_to_parse = if is_delayed {
        &line[..line.len() - 1]
    } else {
        line
    };

    if let Some(cmds) = parse_command(line_to_parse, &mut state, &mut resolver)? {
        let workspace = if is_delayed { "blind" } else { "pgm" }.to_string();
        let mut cue = Cue::new("CLI", cmds);
        cue.commands = vec![line.to_string()];

        Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Cue(cue),
            playback: None,
            timing: TimingSpec::default(),
        }]))
    } else {
        Err("Unrecognized command format.".to_string())
    }
}

pub fn parse_command(
    line: &str,
    state: &mut ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Result<Option<Vec<TimedCommand>>, String> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }

    let lower_line = line.to_lowercase();
    if lower_line.starts_with("add q") {
        let rest = line[4..].trim_end_matches('?').trim();
        let slash_parts = split_top_level_slashes(rest);
        let cue_arg = slash_parts[0].trim();
        let cue_id = resolver("q", &cue_arg[1..]);
        let timing = parse_activation_timing_slots(&slash_parts[1..])?;
        return Ok(Some(vec![TimedCommand::new(
            Command::IncludeCue { cue: cue_id },
            timing,
        )]));
    }
    if lower_line.starts_with("sub q") {
        let cue_arg = line[4..].trim_end_matches('?').trim();
        let cue_id = resolver("q", &cue_arg[1..]);
        return Ok(Some(vec![TimedCommand::untimed(Command::ExcludeCue {
            cue: cue_id,
        })]));
    }

    let parts: Vec<&str> = line.splitn(2, '@').collect();
    let target_str = parts[0].trim();

    let target = if target_str.is_empty() {
        state
            .last_target
            .clone()
            .ok_or_else(|| "No previous target".to_string())?
    } else {
        let t = parse_target(target_str, resolver, state.last_target.as_ref())
            .ok_or_else(|| format!("Invalid target: {}", target_str))?;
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
        return Ok(Some(vec![]));
    }

    let action_str = parts[1].trim();
    if action_str.is_empty() {
        return Ok(Some(vec![]));
    }

    let slash_parts = split_top_level_slashes(action_str);
    let val_raw = slash_parts[0].trim();
    let timing_slots = &slash_parts[1..];

    enum ParsedVal {
        Level(f32),
        Preset(String),
        Effect(EffectSpec),
    }

    let (parsed_val, timing) = if val_raw.starts_with("fx(") && val_raw.ends_with(')') {
        // D7: Timing slots on @fx(...) are a parse error in Phase 1
        if !timing_slots.is_empty() {
            return Err("Effect envelopes (@fx(...)/...) are not supported in Phase 1".to_string());
        }
        let spec = parse_fx_spec(val_raw).ok_or_else(|| "Invalid fx() specification".to_string())?;
        (ParsedVal::Effect(spec), TimingSpec::default())
    } else if let Some(saved_spec) = state.saved_effects.get(val_raw) {
        if !timing_slots.is_empty() {
            return Err("Effect envelopes are not supported in Phase 1".to_string());
        }
        (ParsedVal::Effect(saved_spec.clone()), TimingSpec::default())
    } else {
        let timing = parse_activation_timing_slots(timing_slots)?;

        let mut val_str = if val_raw.ends_with('!') {
            &val_raw[..val_raw.len() - 1]
        } else {
            val_raw
        };

        let mut multiplier = 1.0;
        if val_str.ends_with('%') {
            val_str = &val_str[..val_str.len() - 1];
            multiplier = 2.55;
        }

        let pv = if val_str.eq_ignore_ascii_case("full") {
            ParsedVal::Level(255.0)
        } else if let Ok(num) = val_str.parse::<f32>() {
            ParsedVal::Level(num * multiplier)
        } else {
            ParsedVal::Preset(val_str.to_string())
        };
        (pv, timing)
    };

    let (ch_opt, at_opt) = split_target(&target)?;
    let mut out = Vec::new();

    if let Some(channels) = ch_opt {
        let ch_val = match &parsed_val {
            ParsedVal::Level(n) => ChannelValue::Level(*n),
            ParsedVal::Effect(spec) => ChannelValue::Effect(spec.clone()),
            ParsedVal::Preset(name) => {
                return Err(format!("Presets ('{}') cannot be applied to raw channels", name));
            }
        };
        out.push(TimedCommand::new(
            Command::Channel {
                channels,
                value: ch_val,
            },
            timing.clone(),
        ));
    }

    if let Some(at_target) = at_opt {
        let at_val = match parsed_val {
            ParsedVal::Level(n) => AtValue::Level(n),
            ParsedVal::Preset(name) => AtValue::Preset(name),
            ParsedVal::Effect(spec) => AtValue::Effect(spec),
        };
        out.push(TimedCommand::new(
            Command::At {
                target: at_target,
                value: at_val,
            },
            timing,
        ));
    }

    Ok(Some(out))
}

fn collect_target_parts(
    target: &Target,
    channels: &mut Vec<u16>,
    fixtures_and_groups: &mut Vec<Target>,
) -> Result<(), String> {
    match target {
        Target::Channels(chs) => {
            channels.extend(&chs.0);
            Ok(())
        }
        Target::Fixtures(_) | Target::Groups(_) | Target::Parameters(_) => {
            fixtures_and_groups.push(target.clone());
            Ok(())
        }
        Target::Mixed(items) => {
            for item in items {
                collect_target_parts(item, channels, fixtures_and_groups)?;
            }
            Ok(())
        }
        Target::WithParameters(inner, params) => {
            let mut inner_channels = Vec::new();
            let mut inner_at = Vec::new();
            collect_target_parts(inner, &mut inner_channels, &mut inner_at)?;
            if !inner_channels.is_empty() {
                return Err("Raw channels do not have parameters".to_string());
            }
            if !inner_at.is_empty() {
                let at_target = if inner_at.len() == 1 {
                    inner_at.into_iter().next().unwrap()
                } else {
                    Target::Mixed(inner_at)
                };
                fixtures_and_groups.push(Target::WithParameters(
                    Box::new(at_target),
                    params.clone(),
                ));
            }
            Ok(())
        }
    }
}

fn split_target(target: &Target) -> Result<(Option<ChannelList>, Option<Target>), String> {
    let mut channels = Vec::new();
    let mut at_targets = Vec::new();
    collect_target_parts(target, &mut channels, &mut at_targets)?;

    let ch_opt = if channels.is_empty() {
        None
    } else {
        channels.sort_unstable();
        channels.dedup();
        Some(ChannelList(channels))
    };

    let at_opt = match at_targets.len() {
        0 => None,
        1 => Some(at_targets.into_iter().next().unwrap()),
        _ => Some(Target::Mixed(at_targets)),
    };

    Ok((ch_opt, at_opt))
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
                    let capitalized =
                        format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase());
                    param_names.insert(0, capitalized);
                }
            }
            base_target_str = &base_target_str[..idx];
        } else if idx == 0 {
            let p = &base_target_str[1..];
            if !p.is_empty() {
                let mut chars = p.chars();
                if let Some(first) = chars.next() {
                    let capitalized =
                        format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase());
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
                        if let (Ok(start), Ok(end)) =
                            (range[0].parse::<u16>(), range[1].parse::<u16>())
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
                        if let (Ok(start), Ok(end)) =
                            (range[0].parse::<u16>(), range[1].parse::<u16>())
                        {
                            for ch in (start..=end).step_by(step) {
                                channels.push(ch);
                            }
                        }
                    }
                } else if let Ok(ch) = lower.parse::<u16>() {
                    channels.push(ch);
                }
            } else {
                return None;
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

fn parse_fx_spec(input: &str) -> Option<EffectSpec> {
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

    let parse_param = |val: &str, default: f32, subs: &mut Vec<SubEffectSpec>| -> ParamRef {
        if val.starts_with("fx(") {
            if let Some(nested) = parse_fx_spec(val) {
                let offset = subs.len();
                subs.extend(nested.sub_effects);
                subs.push(SubEffectSpec {
                    effect: nested.effect,
                    op: nested.op,
                });
                return ParamRef::SubEffect(offset + subs.len() - 1 - offset);
            }
        }
        ParamRef::Literal(val.replace('%', "").parse::<f32>().unwrap_or(default))
    };

    let parse_duration_param =
        |val: &str, subs: &mut Vec<SubEffectSpec>| -> EffectDuration {
            if val.starts_with("fx(") {
                if let Some(nested) = parse_fx_spec(val) {
                    let offset = subs.len();
                    subs.extend(nested.sub_effects);
                    subs.push(SubEffectSpec {
                        effect: nested.effect,
                        op: nested.op,
                    });
                    return EffectDuration::Seconds(ParamRef::SubEffect(
                        offset + subs.len() - 1 - offset,
                    ));
                }
            }
            EffectDuration::parse_str(val).unwrap_or_else(|| EffectDuration::beats(1.0))
        };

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

    let min_str = named_args
        .get("min")
        .cloned()
        .unwrap_or_else(|| positional.first().cloned().unwrap_or_else(|| "0".to_string()));
    let max_str = named_args
        .get("max")
        .cloned()
        .unwrap_or_else(|| positional.get(1).cloned().unwrap_or_else(|| "100".to_string()));
    let dur_str = named_args
        .get("duration")
        .or(named_args.get("speed"))
        .or(named_args.get("rate"))
        .cloned()
        .unwrap_or_else(|| positional.get(2).cloned().unwrap_or_else(|| "1b".to_string()));

    let min_val = parse_param(&min_str, 0.0, &mut sub_effects);
    let max_val = parse_param(&max_str, 100.0, &mut sub_effects);
    let duration = parse_duration_param(&dur_str, &mut sub_effects);

    let wave_str = named_args
        .get("wave")
        .or(named_args.get("easing"))
        .cloned()
        .unwrap_or_else(|| positional.get(3).cloned().unwrap_or_else(|| "linear".to_string()));
    let easing = match wave_str.to_lowercase().as_str() {
        "sine" => Easing::Sine,
        "step" => Easing::Step,
        _ => Easing::Linear,
    };

    let method_str = named_args
        .get("method")
        .or(named_args.get("op"))
        .cloned()
        .unwrap_or_else(|| positional.get(4).cloned().unwrap_or_else(|| "absolute".to_string()));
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_one(s: &str) -> Result<TimedCommand, String> {
        let mut state = ParserState::default();
        let mut resolver = |p: &str, n: &str| format!("{}{}", p, n);
        let cmds = parse_command(s, &mut state, &mut resolver)?
            .ok_or_else(|| "None".to_string())?;
        cmds.into_iter().next().ok_or_else(|| "Empty".to_string())
    }

    #[test]
    fn test_parser_timing_slots() {
        // 1@100 -> all None
        let tc = parse_one("1@100").unwrap();
        assert_eq!(tc.timing, TimingSpec::default());

        // 1@100/2s -> in=2s
        let tc = parse_one("1@100/2s").unwrap();
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
        assert_eq!(tc.timing.delay, None);
        assert_eq!(tc.timing.hold, None);
        assert_eq!(tc.timing.ease_out, None);

        // 1@100/1s/2s -> delay=1s, in=2s
        let tc = parse_one("1@100/1s/2s").unwrap();
        assert_eq!(tc.timing.delay, Some(EffectDuration::seconds(1.0)));
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));

        // 1@100//2s//5s -> delay=None, in=2s, hold=None (until release), out=5s
        let tc = parse_one("1@100//2s//5s").unwrap();
        assert_eq!(tc.timing.delay, None);
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
        assert_eq!(tc.timing.hold, None);
        assert_eq!(tc.timing.ease_out, Some(EffectDuration::seconds(5.0)));

        // 1@100///1s/4s -> hold=For(1s), out=4s
        let tc = parse_one("1@100///1s/4s").unwrap();
        assert_eq!(tc.timing.delay, None);
        assert_eq!(tc.timing.ease_in, None);
        assert_eq!(tc.timing.hold, Some(Hold::For(EffectDuration::seconds(1.0))));
        assert_eq!(tc.timing.ease_out, Some(EffectDuration::seconds(4.0)));

        // 1@100/0 -> explicit Some(0), distinct from None
        let tc = parse_one("1@100/0").unwrap();
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(0.0)));

        // 3 slots and 5 slots -> error
        assert!(parse_one("1@100/1s/2s/3s").is_err());
        assert!(parse_one("1@100/1/1/1/1/1").is_err());
    }

    fn parse_many(s: &str, state: &mut ParserState) -> Result<Vec<TimedCommand>, String> {
        let mut resolver = |p: &str, n: &str| format!("{}{}", p, n);
        parse_command(s, state, &mut resolver)?
            .ok_or_else(|| "None".to_string())
    }

    #[test]
    fn test_parser_semantic_and_fx_with_slashes() {
        // f1@red/2s -> At{Preset("red")} + in=2s
        let tc = parse_one("f1@red/2s").unwrap();
        assert!(matches!(
            tc.cmd,
            Command::At {
                value: AtValue::Preset(ref c),
                ..
            } if c == "red"
        ));
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));

        // f1@fx(cycle,0,255,1/2b) -> parses 0.5b inside fx()
        let tc = parse_one("f1@fx(cycle,0,255,1/2b)").unwrap();
        if let Command::At {
            value: AtValue::Effect(spec),
            ..
        } = tc.cmd
        {
            if let EffectFn::Cycle { duration, .. } = spec.effect {
                assert_eq!(duration, EffectDuration::beats(0.5));
            } else {
                panic!("Expected Cycle");
            }
        } else {
            panic!("Expected At::Effect");
        }

        // D7: f1@fx(cycle,0,255,1b)/2s -> error in Phase 1
        assert!(parse_one("f1@fx(cycle,0,255,1b)/2s").is_err());
    }

    #[test]
    fn test_cp1_to_cp14_command_model() {
        // CP1: f1@50
        let cmds = parse_many("f1@50", &mut ParserState::default()).unwrap();
        assert_eq!(
            cmds,
            vec![TimedCommand::untimed(Command::At {
                target: Target::Fixtures(vec!["F1".into()]),
                value: AtValue::Level(50.0),
            })]
        );

        // CP2: f1@full; f1@50%
        let full = parse_one("f1@full").unwrap();
        assert!(matches!(
            full.cmd,
            Command::At {
                value: AtValue::Level(v),
                ..
            } if (v - 255.0).abs() < 1e-4
        ));
        let pct = parse_one("f1@50%").unwrap();
        assert!(matches!(
            pct.cmd,
            Command::At {
                value: AtValue::Level(v),
                ..
            } if (v - 127.5).abs() < 1e-4
        ));

        // CP3: f1,f2@Red preserves case
        let tc = parse_one("f1,f2@Red").unwrap();
        assert_eq!(
            tc.cmd,
            Command::At {
                target: Target::Fixtures(vec!["F1".into(), "F2".into()]),
                value: AtValue::Preset("Red".into()),
            }
        );

        // CP4: f1@orange -> Preset("orange")
        let tc = parse_one("f1@orange").unwrap();
        assert_eq!(
            tc.cmd,
            Command::At {
                target: Target::Fixtures(vec!["F1".into()]),
                value: AtValue::Preset("orange".into()),
            }
        );

        // CP5: gTop,f2@Blue -> one At with Mixed(Fixtures, Groups)
        let cmds = parse_many("gTop,f2@Blue", &mut ParserState::default()).unwrap();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            &cmds[0].cmd,
            Command::At {
                target: Target::Mixed(_),
                value: AtValue::Preset(name),
            } if name == "Blue"
        ));

        // CP6: 1..3@100
        let tc = parse_one("1..3@100").unwrap();
        assert_eq!(
            tc.cmd,
            Command::Channel {
                channels: ChannelList(vec![1, 2, 3]),
                value: ChannelValue::Level(100.0),
            }
        );

        // CP7: 1,f2@50/2s -> Channel + At, both with in=2s
        let cmds = parse_many("1,f2@50/2s", &mut ParserState::default()).unwrap();
        assert_eq!(cmds.len(), 2);
        assert_eq!(
            cmds[0].cmd,
            Command::Channel {
                channels: ChannelList(vec![1]),
                value: ChannelValue::Level(50.0),
            }
        );
        assert_eq!(
            cmds[1].cmd,
            Command::At {
                target: Target::Fixtures(vec!["F2".into()]),
                value: AtValue::Level(50.0),
            }
        );
        assert_eq!(cmds[0].timing.ease_in, Some(EffectDuration::seconds(2.0)));
        assert_eq!(cmds[1].timing.ease_in, Some(EffectDuration::seconds(2.0)));

        // CP8: 1@Red; 1,f2@Red -> Err
        assert!(parse_many("1@Red", &mut ParserState::default()).is_err());
        assert!(parse_many("1,f2@Red", &mut ParserState::default()).is_err());

        // CP9: fx on fixture vs channel
        assert!(matches!(
            parse_one("f1@fx(cycle,0,255,1s)").unwrap().cmd,
            Command::At {
                value: AtValue::Effect(_),
                ..
            }
        ));
        assert!(matches!(
            parse_one("1@fx(cycle,0,255,1s)").unwrap().cmd,
            Command::Channel {
                value: ChannelValue::Effect(_),
                ..
            }
        ));

        // CP10: saved_effects wins over presets
        let spec = match parse_one("1@fx(cycle,0,255,1s)").unwrap().cmd {
            Command::Channel {
                value: ChannelValue::Effect(s),
                ..
            } => s,
            _ => unreachable!(),
        };
        let mut state = ParserState::default();
        state.saved_effects.insert("Red".into(), spec);
        let cmds = parse_many("f1@Red", &mut state).unwrap();
        assert!(matches!(
            cmds[0].cmd,
            Command::At {
                value: AtValue::Effect(_),
                ..
            }
        ));

        // CP11: f1.green@100
        let tc = parse_one("f1.green@100").unwrap();
        assert_eq!(
            tc.cmd,
            Command::At {
                target: Target::WithParameters(
                    Box::new(Target::Fixtures(vec!["F1".into()])),
                    vec!["Green".into()],
                ),
                value: AtValue::Level(100.0),
            }
        );

        // CP12: 1.green@100 -> Err
        assert!(parse_one("1.green@100").is_err());

        // CP13: D7 on fx for fixture and channel -> Err
        assert!(parse_one("f1@fx(cycle,0,255,1s)/2s").is_err());
        assert!(parse_one("1@fx(cycle,0,255,1s)/2s").is_err());

        // CP14: 1,f2 then @50 -> reused & split
        let mut st14 = ParserState::default();
        assert_eq!(parse_many("1,f2", &mut st14).unwrap().len(), 0);
        let cmds14 = parse_many("@50", &mut st14).unwrap();
        assert_eq!(cmds14.len(), 2);
        assert!(matches!(cmds14[0].cmd, Command::Channel { .. }));
        assert!(matches!(cmds14[1].cmd, Command::At { .. }));
    }

    #[test]
    fn test_system_commands_with_timings() {
        let cmds = parse_command_line("go q1/5s").unwrap().unwrap();
        assert!(matches!(
            &cmds[0],
            SystemCommand::AddCue {
                timing,
                ..
            } if timing.ease_in == Some(EffectDuration::seconds(5.0))
        ));

        let cmds = parse_command_line("stop q1/3s").unwrap().unwrap();
        assert!(matches!(
            &cmds[0],
            SystemCommand::RemoveCue {
                cue,
                timing,
                ..
            } if cue == "q1" && timing.ease_out == Some(EffectDuration::seconds(3.0))
        ));

        let cmds = parse_command_line("stop q1/1s/3s").unwrap().unwrap();
        assert!(matches!(
            &cmds[0],
            SystemCommand::RemoveCue {
                timing,
                ..
            } if timing.hold == Some(Hold::For(EffectDuration::seconds(1.0)))
                && timing.ease_out == Some(EffectDuration::seconds(3.0))
        ));

        let cmds = parse_command_line("clear/2s").unwrap().unwrap();
        assert!(matches!(
            &cmds[0],
            SystemCommand::ClearWorkspace {
                workspace,
                timing,
            } if workspace == "pgm" && timing.ease_out == Some(EffectDuration::seconds(2.0))
        ));

        let cmds = parse_command_line("next s1").unwrap().unwrap();
        assert!(matches!(&cmds[0], SystemCommand::NextCueList { list, .. } if list == "s1"));

        let cmds = parse_command_line("prev s1").unwrap().unwrap();
        assert!(matches!(&cmds[0], SystemCommand::PrevCueList { list, .. } if list == "s1"));
    }
}

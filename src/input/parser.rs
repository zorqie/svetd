use crate::engine::command::{
    AtValue, ChannelValue, Command, Hold, SystemCommand, TimedCommand, TimingSpec,
};
use crate::engine::fx::{
    Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, SubEffectSpec,
};
use crate::engine::fixture::Fixture;
use crate::engine::target::{ChannelList, Target};
use crate::store::cue_store::{Cue, CueStore};
use crate::store::group_store::GroupStore;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

#[derive(Debug, Clone, Default)]
pub struct FixtureCellMeta {
    pub cell_keys: Vec<String>,
    pub cell_groups: Vec<String>,
}

fn split_prefix_num(s: &str) -> Option<(&str, u16)> {
    let digit_start = s
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|i| i + 1)
        .unwrap_or(0);
    if digit_start == 0 || digit_start >= s.len() {
        return None;
    }
    let num = s[digit_start..].parse::<u16>().ok()?;
    Some((&s[..digit_start], num))
}

impl FixtureCellMeta {
    pub fn find_cell(&self, key: &str) -> Option<&str> {
        self.cell_keys
            .iter()
            .find(|k| k.eq_ignore_ascii_case(key))
            .map(String::as_str)
    }

    pub fn find_group(&self, name: &str) -> Option<&str> {
        self.cell_groups
            .iter()
            .find(|g| g.eq_ignore_ascii_case(name))
            .map(String::as_str)
    }

    pub fn expand_cell_range(&self, start_raw: &str, end_raw: &str) -> Option<Vec<String>> {
        let (prefix, start_num) = split_prefix_num(start_raw)?;
        let end_num = if !end_raw.is_empty() && end_raw.bytes().all(|b| b.is_ascii_digit()) {
            end_raw.parse::<u16>().ok()?
        } else {
            let (end_prefix, num) = split_prefix_num(end_raw)?;
            if !end_prefix.eq_ignore_ascii_case(prefix) {
                return None;
            }
            num
        };
        if start_num > end_num {
            return None;
        }
        let mut keys = Vec::with_capacity((end_num - start_num + 1) as usize);
        for n in start_num..=end_num {
            let candidate = format!("{}{}", prefix, n);
            let canonical = self.find_cell(&candidate)?;
            keys.push(canonical.to_string());
        }
        Some(keys)
    }
}

#[derive(Default)]
pub struct ParserState {
    pub last_target: Option<Target>,
    pub saved_effects: HashMap<String, EffectSpec>,
    pub cue_store: Option<Arc<RwLock<CueStore>>>,
    pub group_store: Option<Arc<RwLock<GroupStore>>>,
    pub default_time_unit: crate::settings::TimeUnit,
    pub fixture_cells: HashMap<String, FixtureCellMeta>,
}

impl ParserState {
    pub fn set_fixture_cells(&mut self, fixtures: &HashMap<String, Arc<Fixture>>) {
        self.fixture_cells.clear();
        for (id, fix) in fixtures {
            if !fix.cell_order.is_empty() || !fix.cell_groups.is_empty() {
                self.fixture_cells.insert(
                    id.clone(),
                    FixtureCellMeta {
                        cell_keys: fix.cell_order.clone(),
                        cell_groups: fix.cell_groups.keys().cloned().collect(),
                    },
                );
            }
        }
    }
}

pub static PARSER_STATE: LazyLock<Mutex<ParserState>> =
    LazyLock::new(|| Mutex::new(ParserState::default()));

/// Split `s` by `/` only at parenthesis depth 0 (so inline `fx(cycle, 100/2s, ...)` stays intact).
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

/// Parse activation / command timing slots (1, 2, or 4 slots after the initial value/identifier),
/// using `default_unit` for unitless durations.
/// `slots` are the segments *after* the first `/` (so `slots.len()` is the slash count: 0, 1, 2, or 4).
pub fn parse_activation_timing_slots_with_unit(
    slots: &[&str],
    default_unit: crate::settings::TimeUnit,
) -> Result<TimingSpec, String> {
    let parse_opt_dur = |s: &str| -> Result<Option<EffectDuration>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            EffectDuration::parse_str_with_default(s, default_unit)
                .map(Some)
                .ok_or_else(|| format!("Invalid duration: {}", s))
        }
    };

    let parse_opt_hold = |s: &str| -> Result<Option<Hold>, String> {
        let s = s.trim();
        if s.is_empty() {
            // D1: Empty hold slot means UntilRelease (represented as None in TimingSpec so it resolves to UntilRelease)
            Ok(None)
        } else {
            let dur = EffectDuration::parse_str_with_default(s, default_unit)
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

/// Parse stop / clear timing slots (`stop q1/out` or `stop q1/hold/out`),
/// using `default_unit` for unitless durations.
pub fn parse_release_timing_slots_with_unit(
    slots: &[&str],
    default_unit: crate::settings::TimeUnit,
) -> Result<TimingSpec, String> {
    let parse_opt_dur = |s: &str| -> Result<Option<EffectDuration>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            EffectDuration::parse_str_with_default(s, default_unit)
                .map(Some)
                .ok_or_else(|| format!("Invalid duration: {}", s))
        }
    };

    let parse_opt_hold = |s: &str| -> Result<Option<Hold>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            let dur = EffectDuration::parse_str_with_default(s, default_unit)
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
    parse_command_line_with_state(line, &mut state)
}

pub(crate) fn parse_command_line_with_state(
    line: &str,
    state: &mut ParserState,
) -> Result<Option<Vec<SystemCommand>>, String> {
    let cue_store = state.cue_store.clone();
    let group_store = state.group_store.clone();
    let default_unit = state.default_time_unit;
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
        let timing = parse_release_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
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
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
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
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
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
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
        return Ok(Some(vec![SystemCommand::NextCueList { list, timing }]));
    }

    if lower_line.starts_with("prev ") {
        let rest = line[5..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let list = slash_parts[0].trim().to_string();
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
        return Ok(Some(vec![SystemCommand::PrevCueList { list, timing }]));
    }

    if lower_line.starts_with("pause ") {
        let rest = line[6..].trim();
        let slash_parts = split_top_level_slashes(rest);
        if slash_parts.len() > 1 {
            return Err("pause does not accept timing slots".to_string());
        }
        let list = slash_parts[0].trim().to_string();
        if list.is_empty() {
            return Err("Missing cue list name for pause".to_string());
        }
        return Ok(Some(vec![SystemCommand::PauseCueList { list }]));
    }

    if lower_line.starts_with("stop ") {
        let rest = line[5..].trim();
        let slash_parts = split_top_level_slashes(rest);
        let arg = slash_parts[0].trim().to_string();
        let timing = parse_release_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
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

    if lower_line.starts_with("add q") {
        let is_blind = lower_line.ends_with('?');
        let rest = line[4..].trim_end_matches('?').trim();
        let slash_parts = split_top_level_slashes(rest);
        let cue_arg = slash_parts[0].trim();
        let cue_id = resolver("q", &cue_arg[1..]);
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
        let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
        return Ok(Some(vec![SystemCommand::AddCue {
            workspace,
            cue: crate::engine::command::CueOrId::Id(cue_id),
            playback: None,
            timing,
        }]));
    }

    if lower_line.starts_with("sub ") {
        let is_blind = lower_line.ends_with('?');
        let rest = line[4..].trim_end_matches('?').trim();
        let slash_parts = split_top_level_slashes(rest);
        let arg = slash_parts[0].trim();
        if arg.is_empty() {
            return Err("Missing cue or target for sub".to_string());
        }
        let timing = parse_release_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
        let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
        if arg.to_lowercase().starts_with('q') {
            let cue_id = resolver("q", &arg[1..]);
            return Ok(Some(vec![SystemCommand::RemoveCue {
                workspace,
                cue: cue_id,
                timing,
            }]));
        }
        let target = parse_target(
            arg,
            &mut resolver,
            state.last_target.as_ref(),
            &state.fixture_cells,
        )
            .ok_or_else(|| format!("Invalid target for sub: {}", arg))?;
        return Ok(Some(vec![SystemCommand::RemoveTarget {
            workspace,
            target,
            timing,
        }]));
    }

    let is_delayed = line.ends_with('?');
    let line_to_parse = if is_delayed {
        &line[..line.len() - 1]
    } else {
        line
    };

    if let Some(cmds) = parse_command(line_to_parse, state, &mut resolver)? {
        if cmds.is_empty() {
            return Ok(None);
        }
        let workspace = if is_delayed { "blind" } else { "pgm" }.to_string();
        let normalized_raw = normalize_raw_command_line(
            line_to_parse,
            &cmds,
            default_unit,
            state.last_target.as_ref(),
        );
        let mut cue = Cue::new("CLI", cmds);
        cue.commands = vec![normalized_raw];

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

fn normalize_duration_token(val: &str, default_unit: crate::settings::TimeUnit) -> String {
    let val = val.trim();
    if val.starts_with("fx(") && val.ends_with(')') {
        return normalize_fx_call(val, default_unit);
    }
    if val.ends_with(['s', 'S', 'b', 'B']) {
        return val.to_string();
    }
    if EffectDuration::parse_str_with_default(val, default_unit).is_some() {
        let suffix = match default_unit {
            crate::settings::TimeUnit::Seconds => 's',
            crate::settings::TimeUnit::Beats => 'b',
        };
        return format!("{}{}", val, suffix);
    }
    val.to_string()
}

fn normalize_fx_param_token(val: &str, default_unit: crate::settings::TimeUnit) -> String {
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

fn normalize_fx_call(input: &str, default_unit: crate::settings::TimeUnit) -> String {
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
        } else if !arg.contains('/') && !arg.starts_with("fx(") && !seen_dur && (seen_wave_or_method || pos_num_count >= 2) {
            seen_dur = true;
            out_args.push(normalize_duration_token(arg, default_unit));
        } else {
            pos_num_count += 1;
            out_args.push(normalize_fx_param_token(arg, default_unit));
        }
    }
    format!("fx({})", out_args.join(","))
}

fn normalize_raw_command_line(
    line_to_parse: &str,
    cmds: &[TimedCommand],
    default_unit: crate::settings::TimeUnit,
    last_target: Option<&Target>,
) -> String {
    let trimmed = line_to_parse.trim();
    let Some((target_part, action_part)) = trimmed.split_once('@') else {
        return trimmed.to_string();
    };
    let tp = target_part.trim();
    let norm_target = if tp.is_empty() {
        last_target.map(Target::format_web).unwrap_or_default()
    } else if tp.starts_with('.') {
        format!(
            "{}{}",
            last_target.map(Target::format_web).unwrap_or_default(),
            tp
        )
    } else {
        tp.to_string()
    };
    let slash_parts = split_top_level_slashes(action_part.trim());
    let raw_val = slash_parts[0].trim();
    let norm_val = if raw_val.starts_with("fx(") && raw_val.ends_with(')') {
        normalize_fx_call(raw_val, default_unit)
    } else {
        raw_val.to_string()
    };
    let suffix = if slash_parts.len() > 1 {
        cmds.first()
            .map(|tc| tc.timing.format_cli_suffix())
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!("{}@{}{}", norm_target, norm_val, suffix)
}

pub fn parse_command(
    line: &str,
    state: &mut ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Result<Option<Vec<TimedCommand>>, String> {
    let line = line.trim().trim_end_matches('?').trim();
    if line.is_empty() {
        return Ok(None);
    }
    let default_unit = state.default_time_unit;

    let lower_line = line.to_lowercase();
    if lower_line.starts_with("add q") {
        let rest = line[4..].trim_end_matches('?').trim();
        let slash_parts = split_top_level_slashes(rest);
        let cue_arg = slash_parts[0].trim();
        let cue_id = resolver("q", &cue_arg[1..]);
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
        return Ok(Some(vec![TimedCommand::new(
            Command::IncludeCue { cue: cue_id },
            timing,
        )]));
    }

    let parts: Vec<&str> = line.splitn(2, '@').collect();
    let target_str = parts[0].trim();

    let target = if target_str.is_empty() {
        state
            .last_target
            .clone()
            .ok_or_else(|| "No previous target".to_string())?
    } else {
        let t = parse_target(
            target_str,
            resolver,
            state.last_target.as_ref(),
            &state.fixture_cells,
        )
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
        let timing = parse_activation_timing_slots_with_unit(timing_slots, default_unit)?;
        let spec = parse_fx_spec(val_raw, default_unit)
            .ok_or_else(|| "Invalid fx() specification".to_string())?;
        (ParsedVal::Effect(spec), timing)
    } else if let Some(saved_spec) = state.saved_effects.get(val_raw) {
        let timing = parse_activation_timing_slots_with_unit(timing_slots, default_unit)?;
        (ParsedVal::Effect(saved_spec.clone()), timing)
    } else {
        let timing = parse_activation_timing_slots_with_unit(timing_slots, default_unit)?;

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

fn split_single_dots(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut segs = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'.' {
            let prev_dot = i > 0 && bytes[i - 1] == b'.';
            let next_dot = i + 1 < bytes.len() && bytes[i + 1] == b'.';
            if !prev_dot && !next_dot {
                segs.push(&s[start..i]);
                start = i + 1;
            }
        }
        i += 1;
    }
    segs.push(&s[start..]);
    segs
}

fn capitalize_param(p: &str) -> Option<String> {
    let mut chars = p.chars();
    let first = chars.next()?;
    Some(format!(
        "{}{}",
        first.to_uppercase(),
        chars.as_str().to_lowercase()
    ))
}

fn find_fixture_cells<'a>(
    fixture_cells: &'a HashMap<String, FixtureCellMeta>,
    fix_id: &str,
) -> Option<&'a FixtureCellMeta> {
    fixture_cells.get(fix_id).or_else(|| {
        fixture_cells
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(fix_id))
            .map(|(_, v)| v)
    })
}

fn parse_target(
    target_str: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    last_target: Option<&Target>,
    fixture_cells: &HashMap<String, FixtureCellMeta>,
) -> Option<Target> {
    let mut param_names = Vec::new();
    let mut channels = Vec::new();
    let mut fixtures = Vec::new();
    let mut groups = Vec::new();

    if target_str.starts_with('.') {
        for p in target_str[1..].split('.') {
            if let Some(cap) = capitalize_param(p) {
                param_names.push(cap);
            }
        }
    } else if !target_str.is_empty() {
        for part in target_str.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }

            let segs = split_single_dots(part);
            let head = segs[0].trim();
            let lower = head.to_lowercase();
            let mut param_segs: &[&str] = &segs[1..];

            if lower.starts_with('g') {
                let id_str = &head[1..];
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
                } else {
                    let fix_id = if let Ok(num) = f_part.parse::<u16>() {
                        format!("F{}", num)
                    } else if f_part
                        .chars()
                        .next()
                        .map_or(false, |c| c.is_ascii_alphabetic() || c == '_')
                    {
                        resolver("f", f_part)
                    } else {
                        format!("F{}", f_part)
                    };

                    if segs.len() >= 2 {
                        if let Some(meta) = find_fixture_cells(fixture_cells, &fix_id) {
                            let second = segs[1].trim();
                            if second.contains("..") {
                                let parts: Vec<&str> = second.split("..").collect();
                                if parts.len() != 2 {
                                    return None;
                                }
                                let keys = meta.expand_cell_range(parts[0], parts[1])?;
                                for ck in keys {
                                    fixtures.push(format!("{}.{}", fix_id, ck));
                                }
                                param_segs = &segs[2..];
                            } else if let Some(ck) = meta.find_cell(second) {
                                fixtures.push(format!("{}.{}", fix_id, ck));
                                param_segs = &segs[2..];
                            } else if let Some(cg) = meta.find_group(second) {
                                fixtures.push(format!("{}.{}", fix_id, cg));
                                param_segs = &segs[2..];
                            } else {
                                fixtures.push(fix_id);
                            }
                        } else {
                            fixtures.push(fix_id);
                        }
                    } else {
                        fixtures.push(fix_id);
                    }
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

            for seg in param_segs {
                if seg.contains("..") {
                    return None;
                }
                if let Some(cap) = capitalize_param(seg.trim()) {
                    param_names.push(cap);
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

    let base_target = if target_str.starts_with('.') {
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

fn parse_fx_spec(input: &str, default_unit: crate::settings::TimeUnit) -> Option<EffectSpec> {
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

        // f1@fx(cycle,0,255,1:2b) -> parses 0.5b inside fx()
        let tc = parse_one("f1@fx(cycle,0,255,1:2b)").unwrap();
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

        // P2-5: f1@fx(cycle,0,255,1b)/2s -> At{Effect} with ease_in = 2s
        let tc = parse_one("f1@fx(cycle,0,255,1b)/2s").unwrap();
        assert!(matches!(tc.cmd, Command::At { value: AtValue::Effect(_), .. }));
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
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

        // CP13: timing slots on fx for fixture and channel
        let tc_fx_f = parse_one("f1@fx(cycle,0,255,1s)/2s").unwrap();
        assert!(matches!(tc_fx_f.cmd, Command::At { value: AtValue::Effect(_), .. }));
        assert_eq!(tc_fx_f.timing.ease_in, Some(EffectDuration::seconds(2.0)));
        let tc_fx_c = parse_one("1@fx(cycle,0,255,1s)/2s").unwrap();
        assert!(matches!(tc_fx_c.cmd, Command::Channel { value: ChannelValue::Effect(_), .. }));
        assert_eq!(tc_fx_c.timing.ease_in, Some(EffectDuration::seconds(2.0)));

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

        let cmds = parse_command_line("pause s3").unwrap().unwrap();
        assert!(matches!(&cmds[0], SystemCommand::PauseCueList { list } if list == "s3"));
        assert!(parse_command_line("pause s3/2s").is_err());

        // B030: `sub q11` is rejected inside persisted cue commands
        let mut st_b030 = ParserState::default();
        let mut id_resolver = |p: &str, n: &str| format!("{}{}", p, n);
        assert!(parse_command("sub q11", &mut st_b030, &mut id_resolver).is_err());

        // B031: `sub <target>[/[hold]/out][?]`
        assert!(matches!(
            &parse_command_line("sub f5").unwrap().unwrap()[0],
            SystemCommand::RemoveTarget { workspace, target, timing }
                if workspace == "pgm"
                && *target == Target::Fixtures(vec!["F5".into()])
                && timing.is_empty()
        ));
        assert!(matches!(
            &parse_command_line("sub f1..4/2s").unwrap().unwrap()[0],
            SystemCommand::RemoveTarget { workspace, target, timing }
                if workspace == "pgm"
                && *target == Target::Fixtures(vec!["F1".into(), "F2".into(), "F3".into(), "F4".into()])
                && timing.ease_out == Some(EffectDuration::seconds(2.0))
        ));
        assert!(matches!(
            &parse_command_line("sub f3.red/1s/2s").unwrap().unwrap()[0],
            SystemCommand::RemoveTarget { workspace, target, timing }
                if workspace == "pgm"
                && *target == Target::WithParameters(
                    Box::new(Target::Fixtures(vec!["F3".into()])),
                    vec!["Red".into()]
                )
                && timing.hold == Some(Hold::For(EffectDuration::seconds(1.0)))
                && timing.ease_out == Some(EffectDuration::seconds(2.0))
        ));
        assert!(matches!(
            &parse_command_line("sub g1").unwrap().unwrap()[0],
            SystemCommand::RemoveTarget { workspace, target, .. }
                if workspace == "pgm" && *target == Target::Groups(vec!["g1".into()])
        ));
        assert!(matches!(
            &parse_command_line("sub 1..4").unwrap().unwrap()[0],
            SystemCommand::RemoveTarget { workspace, target, .. }
                if workspace == "pgm" && *target == Target::Channels(ChannelList(vec![1, 2, 3, 4]))
        ));
        assert!(matches!(
            &parse_command_line("sub f5?").unwrap().unwrap()[0],
            SystemCommand::RemoveTarget { workspace, target, .. }
                if workspace == "blind" && *target == Target::Fixtures(vec!["F5".into()])
        ));
        assert!(parse_command_line("sub bogus").is_err());
        assert!(parse_command_line("sub ").is_err());
    }

    #[test]
    fn test_p2_1_ratio_beat_notation() {
        use crate::settings::TimeUnit;

        assert_eq!(EffectDuration::parse_str("1:2b"), Some(EffectDuration::beats(0.5)));
        assert_eq!(EffectDuration::parse_str("1:4b"), Some(EffectDuration::beats(0.25)));
        assert_eq!(EffectDuration::parse_str("1:16b"), Some(EffectDuration::beats(0.0625)));
        assert_eq!(EffectDuration::parse_str("3:4b"), Some(EffectDuration::beats(0.75)));
        assert_eq!(EffectDuration::parse_str("1/2b"), None);
        assert_eq!(EffectDuration::parse_str("1:0b"), None);
        assert_eq!(
            EffectDuration::parse_str_with_default("1:4", TimeUnit::Beats),
            Some(EffectDuration::beats(0.25))
        );
        // Ratios without `b` do not apply to Seconds default
        assert_eq!(EffectDuration::parse_str_with_default("1:4", TimeUnit::Seconds), None);

        let tc = parse_one("f1@fx(cycle,0,255,1:4b)").unwrap();
        match tc.cmd {
            Command::At {
                value: AtValue::Effect(spec),
                ..
            } => match spec.effect {
                EffectFn::Cycle { duration, .. } => {
                    assert_eq!(duration, EffectDuration::beats(0.25));
                }
                _ => panic!("Expected Cycle"),
            },
            _ => panic!("Expected At::Effect"),
        }
    }

    #[test]
    fn test_p2_1_default_time_unit_and_raw_normalization() {
        use crate::engine::command::CueOrId;
        use crate::settings::TimeUnit;

        // 1. Default Seconds: unitless slots normalize with `s` in stored cue commands
        let mut st_sec = ParserState::default();
        st_sec.default_time_unit = TimeUnit::Seconds;
        let cmds = parse_command_line_with_state("f1@full/2/3/4/5", &mut st_sec)
            .unwrap()
            .unwrap();
        let stored_sec = match &cmds[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => {
                assert_eq!(cue.commands, vec!["f1@full/2s/3s/4s/5s".to_string()]);
                assert_eq!(cue.parsed_commands[0].timing.delay, Some(EffectDuration::seconds(2.0)));
                assert_eq!(cue.parsed_commands[0].timing.ease_in, Some(EffectDuration::seconds(3.0)));
                assert_eq!(cue.parsed_commands[0].timing.hold, Some(Hold::For(EffectDuration::seconds(4.0))));
                assert_eq!(cue.parsed_commands[0].timing.ease_out, Some(EffectDuration::seconds(5.0)));
                cue.commands[0].clone()
            }
            _ => panic!("Expected AddCue"),
        };

        let cmds_partial = parse_command_line_with_state("f1@full//2//4", &mut st_sec)
            .unwrap()
            .unwrap();
        match &cmds_partial[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => assert_eq!(cue.commands, vec!["f1@full//2s//4s".to_string()]),
            _ => panic!("Expected AddCue"),
        }

        let cmds_fx_sec = parse_command_line_with_state("f1@fx(cycle,0,255,2)", &mut st_sec)
            .unwrap()
            .unwrap();
        match &cmds_fx_sec[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => assert_eq!(cue.commands, vec!["f1@fx(cycle,0,255,2s)".to_string()]),
            _ => panic!("Expected AddCue"),
        }

        // 2. Default Beats: unitless slots & fx duration & go/stop default to Beats and normalize with `b`
        let mut st_beats = ParserState::default();
        st_beats.default_time_unit = TimeUnit::Beats;
        let cmds_b = parse_command_line_with_state("f1@full/2/3/4/5", &mut st_beats)
            .unwrap()
            .unwrap();
        match &cmds_b[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => {
                assert_eq!(cue.commands, vec!["f1@full/2b/3b/4b/5b".to_string()]);
                assert_eq!(cue.parsed_commands[0].timing.delay, Some(EffectDuration::beats(2.0)));
                assert_eq!(cue.parsed_commands[0].timing.ease_in, Some(EffectDuration::beats(3.0)));
                assert_eq!(cue.parsed_commands[0].timing.hold, Some(Hold::For(EffectDuration::beats(4.0))));
                assert_eq!(cue.parsed_commands[0].timing.ease_out, Some(EffectDuration::beats(5.0)));
            }
            _ => panic!("Expected AddCue"),
        }

        let cmds_ratio = parse_command_line_with_state("f1@full/1:4", &mut st_beats)
            .unwrap()
            .unwrap();
        match &cmds_ratio[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => {
                assert_eq!(cue.commands, vec!["f1@full/0.25b".to_string()]);
                assert_eq!(cue.parsed_commands[0].timing.ease_in, Some(EffectDuration::beats(0.25)));
            }
            _ => panic!("Expected AddCue"),
        }

        let cmds_go = parse_command_line_with_state("go q1/2", &mut st_beats)
            .unwrap()
            .unwrap();
        assert!(matches!(
            &cmds_go[0],
            SystemCommand::AddCue { timing, .. } if timing.ease_in == Some(EffectDuration::beats(2.0))
        ));

        let cmds_stop = parse_command_line_with_state("stop q1/3", &mut st_beats)
            .unwrap()
            .unwrap();
        assert!(matches!(
            &cmds_stop[0],
            SystemCommand::RemoveCue { timing, .. } if timing.ease_out == Some(EffectDuration::beats(3.0))
        ));

        // 3. Changing default_time_unit to Beats does not alter previously normalized `s` command
        let re_parsed = parse_many(&stored_sec, &mut st_beats).unwrap();
        assert_eq!(re_parsed[0].timing.delay, Some(EffectDuration::seconds(2.0)));
        assert_eq!(re_parsed[0].timing.ease_in, Some(EffectDuration::seconds(3.0)));
        assert_eq!(re_parsed[0].timing.hold, Some(Hold::For(EffectDuration::seconds(4.0))));
        assert_eq!(re_parsed[0].timing.ease_out, Some(EffectDuration::seconds(5.0)));
    }

    #[test]
    fn test_p2_5_fx_envelope_and_inline_param_timing() {
        use crate::engine::command::CueOrId;
        use crate::settings::TimeUnit;

        // 1. Full envelope slots on @fx(...)
        let tc = parse_one("f1@fx(cycle,0,255,1s)/1s/2s/3s/4s").unwrap();
        assert_eq!(tc.timing.delay, Some(EffectDuration::seconds(1.0)));
        assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
        assert_eq!(tc.timing.hold, Some(Hold::For(EffectDuration::seconds(3.0))));
        assert_eq!(tc.timing.ease_out, Some(EffectDuration::seconds(4.0)));

        // 2. Inline param timing: f1@fx(cycle, 100/2s, sine, 1:2b)
        let tc2 = parse_one("f1@fx(cycle, 100/2s, sine, 1:2b)").unwrap();
        match tc2.cmd {
            Command::At {
                value: AtValue::Effect(spec),
                ..
            } => {
                assert_eq!(spec.sub_effects.len(), 1);
                assert_eq!(
                    spec.sub_effects[0].effect,
                    EffectFn::Ease {
                        from_val: Some(0.0),
                        to_val: 100.0,
                        duration: EffectDuration::seconds(2.0),
                        easing: Easing::Linear,
                    }
                );
                assert_eq!(
                    spec.effect,
                    EffectFn::Cycle {
                        min: ParamRef::Literal(0.0),
                        max: ParamRef::SubEffect(0),
                        duration: EffectDuration::beats(0.5),
                        easing: Easing::Sine,
                    }
                );
            }
            _ => panic!("Expected At::Effect"),
        }

        // 3. Two numeric params with inline max timing: f1@fx(cycle, 0, 200/2s, 1:2b)
        let tc3 = parse_one("f1@fx(cycle, 0, 200/2s, 1:2b)").unwrap();
        match tc3.cmd {
            Command::At {
                value: AtValue::Effect(spec),
                ..
            } => {
                assert_eq!(spec.sub_effects.len(), 1);
                assert!(matches!(
                    spec.effect,
                    EffectFn::Cycle {
                        min: ParamRef::Literal(m),
                        max: ParamRef::SubEffect(0),
                        ..
                    } if (m - 0.0).abs() < 1e-4
                ));
                assert!(matches!(
                    spec.sub_effects[0].effect,
                    EffectFn::Ease { to_val, .. } if (to_val - 200.0).abs() < 1e-4
                ));
            }
            _ => panic!("Expected At::Effect"),
        }

        // 4. ease_param=min + validation errors
        let tc4 = parse_one("f1@fx(cycle, 100, 255, 1s, ease_param=min)/2s").unwrap();
        match tc4.cmd {
            Command::At {
                value: AtValue::Effect(spec),
                ..
            } => assert_eq!(spec.ease_param, Some("min".to_string())),
            _ => panic!("Expected At::Effect"),
        }
        assert!(parse_one("f1@fx(cycle, 100, 255, 1s, ease_param=bogus)").is_err());
        assert!(parse_one("f1@fx(cycle, 0, 100/abc, 1s)").is_err());

        // 5. Normalization of bare unitless inline param & fx duration + envelope slots
        let mut st_sec = ParserState::default();
        st_sec.default_time_unit = TimeUnit::Seconds;
        let cmds_s = parse_command_line_with_state("f1@fx(cycle,0,100/2,1:2b)/3", &mut st_sec)
            .unwrap()
            .unwrap();
        match &cmds_s[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => assert_eq!(cue.commands, vec!["f1@fx(cycle,0,100/2s,1:2b)/3s".to_string()]),
            _ => panic!("Expected AddCue"),
        }

        let mut st_beats = ParserState::default();
        st_beats.default_time_unit = TimeUnit::Beats;
        let cmds_b = parse_command_line_with_state("f1@fx(cycle,100/2,sine,2)", &mut st_beats)
            .unwrap()
            .unwrap();
        match &cmds_b[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => assert_eq!(cue.commands, vec!["f1@fx(cycle,100/2b,sine,2b)".to_string()]),
            _ => panic!("Expected AddCue"),
        }
    }

    #[test]
    fn test_post_phase2_cli_and_cue_parsing_parity() {
        use crate::engine::command::CueOrId;
        use crate::settings::TimeUnit;
        use crate::store::cue_list_store::CueListStore;
        use crate::store::cue_store::CueStore;
        use crate::store::effect_store::EffectStore;
        use crate::store::executor_store::ExecutorStore;
        use crate::store::preset_store::PresetStore;

        // 1. CLI <-> Cue reload parity across Phase 2 additions (normalized raw reloads identically even after unit flip)
        let cases = [
            ("f1@Locate", TimeUnit::Seconds, "f1@Locate"),
            ("f1@full/1:4b", TimeUnit::Seconds, "f1@full/0.25b"),
            ("f1@fx(cycle, 100/2s, sine, 1:2b)", TimeUnit::Seconds, "f1@fx(cycle,100/2s,sine,1:2b)"),
            ("f1@fx(cycle, 100, 255, 1s, ease_param=min)/2s", TimeUnit::Seconds, "f1@fx(cycle,100,255,1s,ease_param=min)/2s"),
            ("1..3@fx(cycle, 0, 200/2, 1:4)/3", TimeUnit::Beats, "1..3@fx(cycle,0,200/2b,1:4b)/3b"),
            ("f1@50/2?", TimeUnit::Seconds, "f1@50/2s"),
        ];

        for (raw_cli, unit, expected_norm) in cases {
            let mut st = ParserState::default();
            st.default_time_unit = unit;
            let cmds = parse_command_line_with_state(raw_cli, &mut st)
                .unwrap()
                .unwrap();
            let cli_cue = match &cmds[0] {
                SystemCommand::AddCue {
                    workspace,
                    cue: CueOrId::Cue(c),
                    ..
                } => {
                    if raw_cli.ends_with('?') {
                        assert_eq!(workspace, "blind");
                    } else {
                        assert_eq!(workspace, "pgm");
                    }
                    c.clone()
                }
                _ => panic!("Expected AddCue(Cue) for {}", raw_cli),
            };
            assert_eq!(cli_cue.commands, vec![expected_norm.to_string()]);

            // Reload via Cue::parse_raw_commands_with_id under an opposite default_time_unit -> identical AST!
            let mut reloaded = Cue::new("reloaded", vec![]);
            reloaded.commands = cli_cue.commands.clone();
            reloaded.parse_raw_commands_with_id("reloaded");
            assert_eq!(reloaded.parsed_commands, cli_cue.parsed_commands, "Parity failed for {}", raw_cli);

            // Also re-parse directly under opposite unit via parse_command
            let mut st_flip = ParserState::default();
            st_flip.default_time_unit = if unit == TimeUnit::Seconds {
                TimeUnit::Beats
            } else {
                TimeUnit::Seconds
            };
            let direct_flip = parse_many(&cli_cue.commands[0], &mut st_flip).unwrap();
            assert_eq!(direct_flip, cli_cue.parsed_commands);
        }

        // 2. Bare target selection sets last_target without pushing an empty Cue into Programmer,
        //    and omitted/dot follow-up targets normalize into self-contained stored commands.
        let mut st_sel = ParserState::default();
        assert!(parse_command_line_with_state("f1", &mut st_sel).unwrap().is_none());
        let follow = parse_command_line_with_state("@50", &mut st_sel)
            .unwrap()
            .unwrap();
        let follow_cue = match &follow[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.clone(),
            _ => panic!("Expected AddCue"),
        };
        assert_eq!(follow_cue.commands, vec!["F1@50".to_string()]);
        assert!(matches!(
            &follow_cue.parsed_commands[0].cmd,
            Command::At { target: Target::Fixtures(f), value: AtValue::Level(v) }
                if f == &vec!["F1".to_string()] && (*v - 50.0).abs() < 1e-4
        ));
        let mut reloaded_follow = Cue::new("reloaded_follow", vec![]);
        reloaded_follow.commands = follow_cue.commands.clone();
        reloaded_follow.parse_raw_commands_with_id("reloaded_follow");
        assert_eq!(reloaded_follow.parsed_commands, follow_cue.parsed_commands);

        let dot_follow = parse_command_line_with_state(".blue@100/2", &mut st_sel)
            .unwrap()
            .unwrap();
        let dot_cue = match &dot_follow[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.clone(),
            _ => panic!("Expected AddCue"),
        };
        assert_eq!(dot_cue.commands, vec!["F1.blue@100/2s".to_string()]);
        let mut reloaded_dot = Cue::new("reloaded_dot", vec![]);
        reloaded_dot.commands = dot_cue.commands.clone();
        reloaded_dot.parse_raw_commands_with_id("reloaded_dot");
        assert_eq!(reloaded_dot.parsed_commands, dot_cue.parsed_commands);

        assert!(parse_command_line_with_state("1,f2", &mut st_sel).unwrap().is_none());
        let mixed_follow = parse_command_line_with_state("@50", &mut st_sel)
            .unwrap()
            .unwrap();
        let mixed_cue = match &mixed_follow[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.clone(),
            _ => panic!("Expected AddCue"),
        };
        assert_eq!(mixed_cue.commands, vec!["1,F2@50".to_string()]);
        let mut reloaded_mixed = Cue::new("reloaded_mixed", vec![]);
        reloaded_mixed.commands = mixed_cue.commands.clone();
        reloaded_mixed.parse_raw_commands_with_id("reloaded_mixed");
        assert_eq!(reloaded_mixed.parsed_commands, mixed_cue.parsed_commands);

        // 3. New Phase 2 system commands & removed "top blind"
        assert!(matches!(
            &parse_command_line("pause s3").unwrap().unwrap()[0],
            SystemCommand::PauseCueList { list } if list == "s3"
        ));
        assert!(matches!(
            &parse_command_line("next s3/1:2b").unwrap().unwrap()[0],
            SystemCommand::NextCueList { list, timing }
                if list == "s3" && timing.ease_in == Some(EffectDuration::beats(0.5))
        ));
        assert!(matches!(
            &parse_command_line("prev s3/1s/2s/3s/4s").unwrap().unwrap()[0],
            SystemCommand::PrevCueList { list, timing }
                if list == "s3" && timing.ease_out == Some(EffectDuration::seconds(4.0))
        ));
        assert!(matches!(
            &parse_command_line("stop blind/2s").unwrap().unwrap()[0],
            SystemCommand::RemoveCue { cue, timing, .. }
                if cue == "blind" && timing.ease_out == Some(EffectDuration::seconds(2.0))
        ));
        assert!(parse_command_line("top blind").is_err());

        // 4. All default config/*.json files load cleanly
        let _effects = EffectStore::load_from_file("config/effects.json");
        let cues = CueStore::load_from_file("config/cues.json");
        assert!(!cues.cues.is_empty());
        let cue_lists = CueListStore::load_from_file("config/cue_lists.json").unwrap();
        assert!(!cue_lists.lists.is_empty());
        let presets = PresetStore::load_from_file("config/presets.json");
        assert!(presets.get("Locate").is_some());
        let execs = ExecutorStore::load_from_file("config/executors.json");
        assert!(execs.executors.contains_key("x1"));
    }

    #[test]
    fn test_b036_cell_cell_range_and_cell_group_parsing() {
        use crate::engine::profile::OflProfile;

        let profile = Arc::new(OflProfile::load("profiles/3in1_pixel_bar.json").unwrap());
        let f4 = Arc::new(Fixture::new("F4", 1, profile, 0));
        let fixtures = HashMap::from([("F4".to_string(), f4)]);

        let mut st = ParserState::default();
        st.set_fixture_cells(&fixtures);

        let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
            let cmds = parse_command_line_with_state(line, state).unwrap().unwrap();
            match &cmds[0] {
                SystemCommand::AddCue {
                    cue: crate::engine::command::CueOrId::Cue(c),
                    ..
                } => c.parsed_commands[0].cmd.clone(),
                _ => panic!("Expected AddCue for {}", line),
            }
        };

        // Single cell preset
        assert_eq!(
            extract_cmd("f4.p3@green", &mut st),
            Command::At {
                target: Target::Fixtures(vec!["F4.P3".into()]),
                value: AtValue::Preset("green".into()),
            }
        );

        // Cell range expansion + format_cli round trip
        let expected_p1_16: Vec<String> = (1..=16).map(|i| format!("F4.P{}", i)).collect();
        let p_range = extract_cmd("f4.p1..16@red", &mut st);
        assert_eq!(
            p_range,
            Command::At {
                target: Target::Fixtures(expected_p1_16.clone()),
                value: AtValue::Preset("red".into()),
            }
        );
        assert_eq!(TimedCommand::untimed(p_range).format_cli(), "F4.P1..16@red");

        // Cell group stays unexpanded (for sequential chase spread in processor)
        match extract_cmd("f4.rgb@fx(cycle,0,255,1s)", &mut st) {
            Command::At {
                target,
                value: AtValue::Effect(_),
            } => assert_eq!(target, Target::Fixtures(vec!["F4.RGB".into()])),
            other => panic!("Unexpected: {:?}", other),
        }

        // Single cell + explicit param
        assert_eq!(
            extract_cmd("f4.p3.red@100", &mut st),
            Command::At {
                target: Target::WithParameters(
                    Box::new(Target::Fixtures(vec!["F4.P3".into()])),
                    vec!["Red".into()],
                ),
                value: AtValue::Level(100.0),
            }
        );

        // Cell range + explicit param + format_cli round trip
        let range_red = extract_cmd("f4.p1..16.red@100", &mut st);
        assert_eq!(
            range_red,
            Command::At {
                target: Target::WithParameters(
                    Box::new(Target::Fixtures(expected_p1_16)),
                    vec!["Red".into()],
                ),
                value: AtValue::Level(100.0),
            }
        );
        assert_eq!(
            TimedCommand::untimed(range_red).format_cli(),
            "F4.P1..16.Red@100"
        );

        // Non-cell params on parent keep working unchanged
        assert_eq!(
            extract_cmd("f4.red@100", &mut st),
            Command::At {
                target: Target::WithParameters(
                    Box::new(Target::Fixtures(vec!["F4".into()])),
                    vec!["Red".into()],
                ),
                value: AtValue::Level(100.0),
            }
        );
        assert_eq!(
            extract_cmd("f4.red.green@100", &mut st),
            Command::At {
                target: Target::WithParameters(
                    Box::new(Target::Fixtures(vec!["F4".into()])),
                    vec!["Red".into(), "Green".into()],
                ),
                value: AtValue::Level(100.0),
            }
        );

        // Beams cell group and Beam_1..12 range
        assert_eq!(
            extract_cmd("f4.beams@Warm_White", &mut st),
            Command::At {
                target: Target::Fixtures(vec!["F4.Beams".into()]),
                value: AtValue::Preset("Warm_White".into()),
            }
        );
        let expected_beams: Vec<String> = (1..=12).map(|i| format!("F4.Beam_{}", i)).collect();
        let beam_cmd = extract_cmd("f4.beam_1..12@100", &mut st);
        assert_eq!(
            beam_cmd,
            Command::At {
                target: Target::Fixtures(expected_beams),
                value: AtValue::Level(100.0),
            }
        );
        assert_eq!(
            TimedCommand::untimed(beam_cmd).format_cli(),
            "F4.Beam_1..12@100"
        );

        // Invalid cell range fails to parse
        assert!(parse_command_line_with_state("f4.p1..99@red", &mut st).is_err());

        // `sub f4.p3` resolves target to F4.P3
        let sub_cmds = parse_command_line_with_state("sub f4.p3", &mut st)
            .unwrap()
            .unwrap();
        assert!(matches!(
            &sub_cmds[0],
            SystemCommand::RemoveTarget {
                target: Target::Fixtures(fxs),
                ..
            } if fxs == &vec!["F4.P3".to_string()]
        ));
    }
}

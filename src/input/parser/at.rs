use crate::engine::command::{
    AtValue, ChannelValue, Command, CueOrId, FxControl, SystemCommand, TimedCommand, TimingSpec,
};
use crate::engine::fx::EffectSpec;
use crate::engine::target::Target;
use crate::settings::TimeUnit;
use crate::store::cue_store::Cue;

use super::ParserState;
use super::fx::{is_fx_call, normalize_fx_call, parse_fx_expr, ParsedFx};
use super::target::{parse_target, split_target};
use super::timing::{parse_activation_timing_slots_with_unit, split_top_level_slashes};

pub(super) fn parse_cli_at_or_select(
    line: &str,
    state: &mut ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<Option<Vec<SystemCommand>>, String> {
    let is_delayed = line.ends_with('?');
    let line_to_parse = if is_delayed {
        &line[..line.len() - 1]
    } else {
        line
    };

    if let Some(cmds) = parse_command_inner(line_to_parse, state, resolver, true)? {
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
            cue: CueOrId::Cue(cue),
            playback: None,
            timing: TimingSpec::default(),
        }]))
    } else {
        Err("Unrecognized command format.".to_string())
    }
}

fn normalize_raw_command_line(
    line_to_parse: &str,
    cmds: &[TimedCommand],
    default_unit: TimeUnit,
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
    let norm_val = if is_fx_call(raw_val) {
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
    parse_command_inner(line, state, resolver, false)
}

fn parse_command_inner(
    line: &str,
    state: &mut ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    strict: bool,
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
        let strict_fixtures = if strict {
            state.fixtures.as_deref()
        } else {
            None
        };
        let strict_groups = if strict {
            state.group_store.as_ref()
        } else {
            None
        };
        let t = parse_target(
            target_str,
            resolver,
            state.last_target.as_ref(),
            &state.fixture_cells,
            strict_fixtures,
            strict_groups,
        )?;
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
        FxControl(FxControl),
    }

    let (parsed_val, timing) = if is_fx_call(val_raw) {
        let timing = parse_activation_timing_slots_with_unit(timing_slots, default_unit)?;
        match parse_fx_expr(val_raw, default_unit)
            .ok_or_else(|| "Invalid fx() specification".to_string())?
        {
            ParsedFx::Spec(spec) => (ParsedVal::Effect(spec), timing),
            ParsedFx::Control(ctrl) => (ParsedVal::FxControl(ctrl), timing),
        }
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

    if let ParsedVal::FxControl(control) = parsed_val {
        return Ok(Some(vec![TimedCommand::new(
            Command::FxControl { target, control },
            timing,
        )]));
    }

    let (ch_opt, at_opt) = split_target(&target)?;
    let mut out = Vec::new();

    if let Some(channels) = ch_opt {
        let ch_val = match &parsed_val {
            ParsedVal::Level(n) => ChannelValue::Level(*n),
            ParsedVal::Effect(spec) => ChannelValue::Effect(spec.clone()),
            ParsedVal::Preset(name) => {
                return Err(format!("Presets ('{}') cannot be applied to raw channels", name));
            }
            ParsedVal::FxControl(_) => unreachable!(),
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
            ParsedVal::FxControl(_) => unreachable!(),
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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::engine::command::{AtValue, ChannelValue, Command, Hold};
use crate::engine::fixture::Fixture;
use crate::engine::fx::{EffectDuration, EffectSpec};
use crate::engine::target::Target;
use crate::input::parser::{
    ParserState, parse_command, parse_command_line_with_state, parse_target_with_state,
};
use crate::param::executor::ExecutorType;
use crate::settings::TimeUnit;
use crate::store::cue_list_store::{CueListStep, CueListStepConfig};
use crate::store::id::{is_valid_cue_id, is_valid_int_id, validate_entity_name};
use crate::store::playback_store::PlayCommand;
use crate::store::preset_store::PresetKind;
use crate::store::show::{Show, StoreKind};

fn parse_bool(s: &str, field: &str) -> Result<bool, String> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        _ => Err(format!(
            "Invalid boolean for '{}': '{}' (expected true/false, 1/0, on/off, or yes/no)",
            field, s
        )),
    }
}

fn parse_opt_bool(s: &str, field: &str) -> Result<Option<bool>, String> {
    if s.is_empty() {
        Ok(None)
    } else {
        parse_bool(s, field).map(Some)
    }
}

fn parse_u8(s: &str, field: &str) -> Result<u8, String> {
    s.parse::<u8>()
        .map_err(|_| format!("Invalid {} '{}': expected integer 0..=255", field, s))
}

fn parse_finite_f32(s: &str, field: &str) -> Result<f32, String> {
    let v = s
        .parse::<f32>()
        .map_err(|_| format!("Invalid number for '{}': '{}'", field, s))?;
    if !v.is_finite() {
        return Err(format!("Value for '{}' must be finite", field));
    }
    Ok(v)
}

fn parse_opt_duration(
    s: &str,
    default_unit: TimeUnit,
    field: &str,
) -> Result<Option<EffectDuration>, String> {
    if s.is_empty() {
        Ok(None)
    } else {
        EffectDuration::parse_str_with_default(s, default_unit)
            .map(Some)
            .ok_or_else(|| format!("Invalid duration for '{}': '{}'", field, s))
    }
}

fn parse_opt_quantize(s: &str) -> Result<Option<crate::settings::QuantizeGrid>, String> {
    if s.is_empty() {
        Ok(None)
    } else {
        crate::settings::QuantizeGrid::parse_str(s)
            .map(Some)
            .ok_or_else(|| {
                format!(
                    "Invalid quantize grid '{}' (expected off, 1:2b, 1b, 2b, 4b, ...)",
                    s
                )
            })
    }
}

fn parse_1based_index(s: &str, len: usize, label: &str) -> Result<usize, String> {
    let idx = s
        .parse::<usize>()
        .map_err(|_| format!("Invalid {} index '{}' (expected 1-based integer)", label, s))?;
    if len == 0 {
        return Err(format!("{} list is empty", label));
    }
    if idx == 0 || idx > len {
        return Err(format!(
            "{} index {} out of range (expected 1..={})",
            label, idx, len
        ));
    }
    Ok(idx - 1)
}

fn parse_play_command_opt(s: &str, field: &str) -> Result<Option<PlayCommand>, String> {
    if s.is_empty() {
        return Ok(None);
    }
    match s.to_ascii_lowercase().as_str() {
        "go" => Ok(Some(PlayCommand::Go)),
        "stop" => Ok(Some(PlayCommand::Stop)),
        "pause" => Ok(Some(PlayCommand::Pause)),
        "next" => Ok(Some(PlayCommand::Next)),
        "prev" => Ok(Some(PlayCommand::Prev)),
        _ => Err(format!(
            "Invalid {} '{}': expected Go, Stop, Pause, Next, or Prev",
            field, s
        )),
    }
}

fn parse_executor_type(s: &str) -> Result<ExecutorType, String> {
    match s.to_ascii_lowercase().as_str() {
        "button" => Ok(ExecutorType::Button),
        "toggle" => Ok(ExecutorType::Toggle),
        _ => Err(format!(
            "Invalid executor type '{}': expected Button or Toggle",
            s
        )),
    }
}

fn parse_preset_kind_opt(s: &str) -> Result<Option<PresetKind>, String> {
    if s.is_empty() {
        return Ok(None);
    }
    match s.to_ascii_lowercase().as_str() {
        "intensity" => Ok(Some(PresetKind::Intensity)),
        "color" => Ok(Some(PresetKind::Color)),
        "position" => Ok(Some(PresetKind::Position)),
        "beam" => Ok(Some(PresetKind::Beam)),
        "other" => Ok(Some(PresetKind::Other)),
        _ => Err(format!(
            "Invalid preset kind '{}': expected Intensity, Color, Position, Beam, or Other",
            s
        )),
    }
}

fn parse_effect_spec(raw: &str, default_time_unit: TimeUnit) -> Result<EffectSpec, String> {
    if raw.is_empty() {
        return Err("Effect expression cannot be empty".to_string());
    }
    let mut state = ParserState::default();
    state.default_time_unit = default_time_unit;
    let dummy_cmd = format!("1@{}", raw);
    let mut dummy_resolver = |p: &str, n: &str| format!("{}{}", p, n);
    let Some(cmds) = parse_command(&dummy_cmd, &mut state, &mut dummy_resolver)? else {
        return Err(format!("Invalid effect expression '{}'", raw));
    };
    for timed in cmds {
        match timed.cmd {
            Command::At {
                value: AtValue::Effect(spec),
                ..
            }
            | Command::Channel {
                value: ChannelValue::Effect(spec),
                ..
            } => return Ok(spec),
            _ => {}
        }
    }
    Err(format!(
        "Value '{}' is not a valid effect expression",
        raw
    ))
}

fn validate_exec_cmd_opt(s: &str, parse_ctx: &ParserState) -> Result<Option<String>, String> {
    if s.is_empty() {
        return Ok(None);
    }
    if s.starts_with('/') {
        return Err("Path commands ('/...') are not allowed in executor commands".to_string());
    }
    let mut local_state = ParserState {
        cue_store: parse_ctx.cue_store.clone(),
        group_store: parse_ctx.group_store.clone(),
        cuelist_store: parse_ctx.cuelist_store.clone(),
        effect_store: parse_ctx.effect_store.clone(),
        saved_effects: parse_ctx.saved_effects.clone(),
        default_time_unit: parse_ctx.default_time_unit,
        fixture_cells: parse_ctx.fixture_cells.clone(),
        fixtures: parse_ctx.fixtures.clone(),
        universe_count: parse_ctx.universe_count,
        ..Default::default()
    };
    match parse_command_line_with_state(s, &mut local_state)? {
        Some(cmds) if !cmds.is_empty() => Ok(Some(s.to_string())),
        _ => Err(format!("Invalid executor command '{}'", s)),
    }
}

fn flatten_group_target(
    target: &Target,
    show: &Show,
    fixtures: &HashMap<String, Arc<Fixture>>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) -> Result<(), String> {
    match target {
        Target::Fixtures(fxs) => {
            for tok in fxs {
                if seen.insert(tok.to_lowercase()) {
                    out.push(tok.clone());
                }
            }
            Ok(())
        }
        Target::Groups(sels) => {
            let group_store = show.groups.read().unwrap();
            for sel in sels {
                for tok in crate::engine::processor::resolve_group_selector_tokens(
                    sel,
                    Some(&group_store),
                    fixtures,
                ) {
                    if seen.insert(tok.to_lowercase()) {
                        out.push(tok);
                    }
                }
            }
            Ok(())
        }
        Target::Mixed(items) => {
            for item in items {
                flatten_group_target(item, show, fixtures, seen, out)?;
            }
            Ok(())
        }
        Target::Channels(_) => Err("Raw DMX channels cannot be stored in a group".to_string()),
        Target::Parameters(_) | Target::WithParameters(_, _) => {
            Err("Parameter filters cannot be stored in a group".to_string())
        }
    }
}

pub(crate) fn apply_store_property(
    show: &Show,
    fixtures: &HashMap<String, Arc<Fixture>>,
    parse_ctx: &ParserState,
    store: StoreKind,
    id: &str,
    path: &[String],
    value: &str,
) -> Result<(), String> {
    let default_unit = parse_ctx.default_time_unit;
    match store {
        StoreKind::Cues => apply_cue(show, parse_ctx, id, path, value, default_unit),
        StoreKind::CueLists => apply_cuelist(show, id, path, value, default_unit),
        StoreKind::Groups => apply_group(show, fixtures, parse_ctx, id, path, value),
        StoreKind::Playbacks => apply_playback(show, id, path, value),
        StoreKind::Executors => apply_executor(show, parse_ctx, id, path, value, default_unit),
        StoreKind::Effects => apply_effect(show, id, path, value, default_unit),
        StoreKind::Presets => apply_preset(show, id, path, value),
        StoreKind::Globals => apply_global(show, id, path, value),
        StoreKind::Patch | StoreKind::Layouts | StoreKind::Bindings => Err(format!(
            "Store '{}' is read-only via path commands in v1",
            store.filename()
        )),
    }
}

fn apply_cue(
    show: &Show,
    parse_ctx: &ParserState,
    id: &str,
    path: &[String],
    value: &str,
    default_unit: TimeUnit,
) -> Result<(), String> {
    match path.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [field] => {
            let f = field.to_ascii_lowercase();
            match f.as_str() {
                "name" => {
                    validate_entity_name(value)?;
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.name = value.to_string();
                }
                "priority" => {
                    let v = parse_u8(value, "priority")?;
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.priority = v;
                }
                "in" | "ease_in" => {
                    let v = parse_opt_duration(value, default_unit, "in")?;
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.ease_in = v;
                }
                "hold" => {
                    let v = parse_opt_duration(value, default_unit, "hold")?.map(Hold::For);
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.hold = v;
                }
                "out" | "ease_out" => {
                    let v = parse_opt_duration(value, default_unit, "out")?;
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.ease_out = v;
                }
                "override_times" => {
                    let v = parse_bool(value, "override_times")?;
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.override_times = v;
                }
                "quantize" => {
                    let v = parse_opt_quantize(value)?;
                    let mut store = show.cues.write().unwrap();
                    let cue = store
                        .cues
                        .get_mut(id)
                        .ok_or_else(|| format!("Cue '{}' not found", id))?;
                    cue.quantize = v;
                }
                _ => return Err(format!("Unknown cue field '{}'", field)),
            }
            Ok(())
        }
        [section, idx_str] if section.eq_ignore_ascii_case("commands") => {
            if value.is_empty() {
                return Err("Cue command cannot be empty".to_string());
            }
            // Validate leniently (rejects leading `/` path commands inside cue commands)
            let mut local_state = ParserState {
                saved_effects: parse_ctx.saved_effects.clone(),
                effect_store: parse_ctx.effect_store.clone(),
                default_time_unit: default_unit,
                fixture_cells: parse_ctx.fixture_cells.clone(),
                universe_count: parse_ctx.universe_count,
                ..Default::default()
            };
            let mut dummy_resolver = |p: &str, n: &str| {
                if p == "g" && n.eq_ignore_ascii_case("all") {
                    "gAll".to_string()
                } else {
                    n.to_string()
                }
            };
            let parsed = parse_command(value, &mut local_state, &mut dummy_resolver)?;
            if parsed.as_ref().is_none_or(Vec::is_empty) {
                return Err(format!("Invalid cue command '{}'", value));
            }
            let mut store = show.cues.write().unwrap();
            let cue = store
                .cues
                .get_mut(id)
                .ok_or_else(|| format!("Cue '{}' not found", id))?;
            let idx = parse_1based_index(idx_str, cue.commands.len(), "Cue command")?;
            cue.commands[idx] = value.to_string();
            Ok(())
        }
        _ => Err(format!(
            "Invalid cue path '/q/{}/{}'",
            id,
            path.join("/")
        )),
    }
}

fn apply_cuelist(
    show: &Show,
    id: &str,
    path: &[String],
    value: &str,
    default_unit: TimeUnit,
) -> Result<(), String> {
    match path.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [field] => {
            let f = field.to_ascii_lowercase();
            match f.as_str() {
                "name" => {
                    validate_entity_name(value)?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.name = value.to_string();
                }
                "priority" => {
                    let v = parse_u8(value, "priority")?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.priority = v;
                }
                "release_on_advance" => {
                    let v = parse_bool(value, "release_on_advance")?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.release_on_advance = v;
                }
                "loop" => {
                    let v = parse_bool(value, "loop")?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.loop_list = v;
                }
                "in" | "ease_in" => {
                    let v = parse_opt_duration(value, default_unit, "in")?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.ease_in = v;
                }
                "out" | "ease_out" => {
                    let v = parse_opt_duration(value, default_unit, "out")?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.ease_out = v;
                }
                "override_times" => {
                    let v = parse_bool(value, "override_times")?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.override_times = v;
                }
                "quantize" => {
                    let v = parse_opt_quantize(value)?;
                    let mut store = show.cuelists.write().unwrap();
                    let list = store
                        .lists
                        .get_mut(id)
                        .ok_or_else(|| format!("CueList '{}' not found", id))?;
                    list.quantize = v;
                }
                _ => return Err(format!("Unknown cuelist field '{}'", field)),
            }
            Ok(())
        }
        [section, idx_str, field]
            if section.eq_ignore_ascii_case("cues") || section.eq_ignore_ascii_case("steps") =>
        {
            let f = field.to_ascii_lowercase();
            // Validate value before locking
            enum StepEdit {
                Cue(String),
                In(Option<EffectDuration>),
                Length(Option<EffectDuration>),
                Out(Option<EffectDuration>),
                OverrideTimes(Option<bool>),
            }
            let edit = match f.as_str() {
                "cue" => {
                    if !is_valid_cue_id(value) {
                        return Err(format!("Invalid cue id '{}'", value));
                    }
                    StepEdit::Cue(value.to_string())
                }
                "in" | "ease_in" => StepEdit::In(parse_opt_duration(value, default_unit, "in")?),
                "length" | "hold" => {
                    StepEdit::Length(parse_opt_duration(value, default_unit, "length")?)
                }
                "out" | "ease_out" => {
                    StepEdit::Out(parse_opt_duration(value, default_unit, "out")?)
                }
                "override_times" => {
                    StepEdit::OverrideTimes(parse_opt_bool(value, "override_times")?)
                }
                _ => return Err(format!("Unknown cuelist step field '{}'", field)),
            };

            let mut store = show.cuelists.write().unwrap();
            let list = store
                .lists
                .get_mut(id)
                .ok_or_else(|| format!("CueList '{}' not found", id))?;
            let idx = parse_1based_index(idx_str, list.cues.len(), "CueList step")?;
            let entry = &mut list.cues[idx];
            match edit {
                StepEdit::Cue(new_cue) => match entry {
                    CueListStepConfig::Simple(c) => *c = new_cue,
                    CueListStepConfig::Detailed(d) => d.cue = new_cue,
                },
                other => {
                    if let CueListStepConfig::Simple(cue_id) = entry {
                        *entry = CueListStepConfig::Detailed(CueListStep {
                            ease_in: None,
                            length: None,
                            ease_out: None,
                            override_times: None,
                            cue: cue_id.clone(),
                        });
                    }
                    if let CueListStepConfig::Detailed(d) = entry {
                        match other {
                            StepEdit::In(v) => d.ease_in = v,
                            StepEdit::Length(v) => d.length = v,
                            StepEdit::Out(v) => d.ease_out = v,
                            StepEdit::OverrideTimes(v) => d.override_times = v,
                            StepEdit::Cue(_) => unreachable!(),
                        }
                    }
                }
            }
            Ok(())
        }
        _ => Err(format!(
            "Invalid cuelist path '/s/{}/{}'",
            id,
            path.join("/")
        )),
    }
}

fn apply_group(
    show: &Show,
    fixtures: &HashMap<String, Arc<Fixture>>,
    parse_ctx: &ParserState,
    id: &str,
    path: &[String],
    value: &str,
) -> Result<(), String> {
    match path.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [field] if field.eq_ignore_ascii_case("name") => {
            validate_entity_name(value)?;
            let mut store = show.groups.write().unwrap();
            let group = store
                .groups
                .get_mut(id)
                .ok_or_else(|| format!("Group '{}' not found", id))?;
            group.name = value.to_string();
            Ok(())
        }
        [field] if field.eq_ignore_ascii_case("fixtures") => {
            // Validate target & flatten BEFORE acquiring write lock on `show.groups`
            let target = parse_target_with_state(value, parse_ctx)?;
            let mut seen = HashSet::new();
            let mut flat = Vec::new();
            flatten_group_target(&target, show, fixtures, &mut seen, &mut flat)?;
            if flat.is_empty() {
                return Err("Group fixtures expression resolved to no fixtures".to_string());
            }
            let mut store = show.groups.write().unwrap();
            let group = store
                .groups
                .get_mut(id)
                .ok_or_else(|| format!("Group '{}' not found", id))?;
            group.fixtures = flat;
            Ok(())
        }
        [field] => Err(format!("Unknown group field '{}'", field)),
        _ => Err(format!(
            "Invalid group path '/g/{}/{}'",
            id,
            path.join("/")
        )),
    }
}

fn apply_playback(
    show: &Show,
    id: &str,
    path: &[String],
    value: &str,
) -> Result<(), String> {
    let [field] = path.iter().map(String::as_str).collect::<Vec<_>>()[..] else {
        return Err(format!(
            "Invalid playback path '/pb/{}/{}'",
            id,
            path.join("/")
        ));
    };
    let f = field.to_ascii_lowercase();
    match f.as_str() {
        "name" => {
            validate_entity_name(value)?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.name = value.to_string();
        }
        "cue_list" | "cuelist" => {
            let v = if value.is_empty() {
                None
            } else {
                if !is_valid_int_id(value) {
                    return Err(format!("Invalid cuelist id '{}'", value));
                }
                Some(value.to_string())
            };
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.cue_list = v;
        }
        "priority" => {
            let v = parse_u8(value, "priority")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.priority = v;
        }
        "min" => {
            let v = parse_finite_f32(value, "min")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.min = v;
        }
        "max" => {
            let v = parse_finite_f32(value, "max")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.max = v;
        }
        "at_min" => {
            let v = parse_play_command_opt(value, "at_min")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.at_min = v;
        }
        "above_min" => {
            let v = parse_play_command_opt(value, "above_min")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.above_min = v;
        }
        "at_max" => {
            let v = parse_play_command_opt(value, "at_max")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.at_max = v;
        }
        "below_max" => {
            let v = parse_play_command_opt(value, "below_max")?;
            let mut store = show.playbacks.write().unwrap();
            let pb = store
                .playbacks
                .get_mut(id)
                .ok_or_else(|| format!("Playback '{}' not found", id))?;
            pb.below_max = v;
        }
        _ => return Err(format!("Unknown playback field '{}'", field)),
    }
    Ok(())
}

fn apply_executor(
    show: &Show,
    parse_ctx: &ParserState,
    id: &str,
    path: &[String],
    value: &str,
    default_unit: TimeUnit,
) -> Result<(), String> {
    let id = if crate::store::executor_store::is_system_executor_id(id) {
        crate::store::executor_store::DBO_EXECUTOR_ID
    } else {
        id
    };
    let [field] = path.iter().map(String::as_str).collect::<Vec<_>>()[..] else {
        return Err(format!(
            "Invalid executor path '/x/{}/{}'",
            id,
            path.join("/")
        ));
    };
    let f = field.to_ascii_lowercase();
    match f.as_str() {
        "name" => {
            validate_entity_name(value)?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.name = value.to_string();
        }
        "type" | "exec_type" => {
            let v = parse_executor_type(value)?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.exec_type = v;
        }
        "on_cmd" => {
            let v = validate_exec_cmd_opt(value, parse_ctx)?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.on_cmd = v;
        }
        "off_cmd" => {
            let v = validate_exec_cmd_opt(value, parse_ctx)?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.off_cmd = v;
        }
        "in" | "ease_in" => {
            let v = parse_opt_duration(value, default_unit, "in")?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.ease_in = v;
        }
        "out" | "ease_out" => {
            let v = parse_opt_duration(value, default_unit, "out")?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.ease_out = v;
        }
        "priority" => {
            let v = parse_u8(value, "priority")?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.priority = v;
        }
        "quantize" => {
            let v = parse_opt_quantize(value)?;
            let mut store = show.executors.write().unwrap();
            let exec = store
                .executors
                .get_mut(id)
                .ok_or_else(|| format!("Executor '{}' not found", id))?;
            exec.quantize = v;
        }
        _ => return Err(format!("Unknown executor field '{}'", field)),
    }
    Ok(())
}

fn apply_effect(
    show: &Show,
    id: &str,
    path: &[String],
    value: &str,
    default_unit: TimeUnit,
) -> Result<(), String> {
    let [field] = path.iter().map(String::as_str).collect::<Vec<_>>()[..] else {
        return Err(format!(
            "Invalid effect path '/fx/{}/{}'",
            id,
            path.join("/")
        ));
    };
    let f = field.to_ascii_lowercase();
    match f.as_str() {
        "name" => {
            validate_entity_name(value)?;
            let mut store = show.effects.write().unwrap();
            let fx = store
                .effects
                .get_mut(id)
                .ok_or_else(|| format!("Effect '{}' not found", id))?;
            fx.name = value.to_string();
        }
        "raw" => {
            let spec = parse_effect_spec(value, default_unit)?;
            let mut store = show.effects.write().unwrap();
            let fx = store
                .effects
                .get_mut(id)
                .ok_or_else(|| format!("Effect '{}' not found", id))?;
            fx.raw = value.to_string();
            fx.spec = Some(spec);
        }
        _ => return Err(format!("Unknown effect field '{}'", field)),
    }
    Ok(())
}

fn apply_preset(show: &Show, id: &str, path: &[String], value: &str) -> Result<(), String> {
    match path.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [field] if field.eq_ignore_ascii_case("kind") => {
            let kind = parse_preset_kind_opt(value)?;
            let mut store = show.presets.write().unwrap();
            let preset = store
                .get_mut(id)
                .ok_or_else(|| format!("Preset '{}' not found", id))?;
            preset.kind = kind;
            Ok(())
        }
        [section, param] if section.eq_ignore_ascii_case("params") => {
            if param.is_empty() {
                return Err("Preset parameter name cannot be empty".to_string());
            }
            let mut store = show.presets.write().unwrap();
            let preset = store
                .get_mut(id)
                .ok_or_else(|| format!("Preset '{}' not found", id))?;
            let existing_key = preset
                .params
                .keys()
                .find(|k| k.eq_ignore_ascii_case(param))
                .cloned();
            if value.is_empty() {
                let Some(key) = existing_key else {
                    return Err(format!("Preset '{}' has no parameter '{}'", id, param));
                };
                if preset.params.len() <= 1 {
                    return Err(format!(
                        "Cannot remove last parameter '{}' from preset '{}'",
                        key, id
                    ));
                }
                preset.params.remove(&key);
            } else {
                let v = parse_finite_f32(value, param)?;
                let key = existing_key.unwrap_or_else(|| (*param).to_string());
                preset.params.insert(key, v);
            }
            Ok(())
        }
        _ => Err(format!(
            "Invalid preset path '/p/{}/{}'",
            id,
            path.join("/")
        )),
    }
}

fn apply_global(show: &Show, id: &str, path: &[String], value: &str) -> Result<(), String> {
    crate::store::global_store::validate_user_global_name(id)?;
    let [field] = path.iter().map(String::as_str).collect::<Vec<_>>()[..] else {
        return Err(format!(
            "Invalid global path '/globals/{}/{}'",
            id,
            path.join("/")
        ));
    };
    let mut store = show.globals.write().unwrap();
    match field.to_ascii_lowercase().as_str() {
        "default" => {
            let v = parse_finite_f32(value, "default")?;
            if let Some(existing_key) = store.resolve_name(id).map(str::to_string) {
                let cfg = store.globals.get_mut(&existing_key).unwrap();
                if let Some(lo) = cfg.min {
                    if v < lo {
                        return Err(format!(
                            "Global '{}' default ({}) is below min ({})",
                            existing_key, v, lo
                        ));
                    }
                }
                if let Some(hi) = cfg.max {
                    if v > hi {
                        return Err(format!(
                            "Global '{}' default ({}) is above max ({})",
                            existing_key, v, hi
                        ));
                    }
                }
                cfg.default = v;
            } else {
                store.globals.insert(
                    id.to_string(),
                    crate::store::global_store::GlobalParamConfig {
                        default: v,
                        min: None,
                        max: None,
                    },
                );
            }
            Ok(())
        }
        "min" => {
            let existing_key = store
                .resolve_name(id)
                .map(str::to_string)
                .ok_or_else(|| format!("Global '{}' not found", id))?;
            let new_min = if value.is_empty() {
                None
            } else {
                Some(parse_finite_f32(value, "min")?)
            };
            let cfg = store.globals.get_mut(&existing_key).unwrap();
            if let (Some(lo), Some(hi)) = (new_min, cfg.max) {
                if lo > hi {
                    return Err(format!(
                        "Global '{}' min ({}) cannot exceed max ({})",
                        existing_key, lo, hi
                    ));
                }
            }
            cfg.min = new_min;
            cfg.default = cfg.clamp(cfg.default);
            Ok(())
        }
        "max" => {
            let existing_key = store
                .resolve_name(id)
                .map(str::to_string)
                .ok_or_else(|| format!("Global '{}' not found", id))?;
            let new_max = if value.is_empty() {
                None
            } else {
                Some(parse_finite_f32(value, "max")?)
            };
            let cfg = store.globals.get_mut(&existing_key).unwrap();
            if let (Some(lo), Some(hi)) = (cfg.min, new_max) {
                if lo > hi {
                    return Err(format!(
                        "Global '{}' max ({}) cannot be less than min ({})",
                        existing_key, hi, lo
                    ));
                }
            }
            cfg.max = new_max;
            cfg.default = cfg.clamp(cfg.default);
            Ok(())
        }
        _ => Err(format!("Unknown global field '{}'", field)),
    }
}

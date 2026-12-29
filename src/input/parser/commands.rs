use crate::engine::command::{CueOrId, MidiCommand, OscCommand, OutputCommand, SystemCommand};
use crate::settings::TimeUnit;
use crate::store::show::{LoadTarget, StoreKind};

use super::target::parse_target;
use super::timing::{
    parse_activation_timing_slots_with_unit, parse_release_timing_slots_with_unit,
    split_top_level_slashes,
};
use super::{ParserState, split_once_top_level, unquote_sigil_arg};

fn parse_sigil_arg<'a>(token: &'a str, expected_sigil: char) -> Result<Option<&'a str>, String> {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return Ok(None);
    };
    if first.eq_ignore_ascii_case(&expected_sigil) {
        let (inner, _quoted) = unquote_sigil_arg(chars.as_str())?;
        Ok(Some(inner))
    } else {
        Ok(None)
    }
}

pub(super) fn parse_swap() -> SystemCommand {
    SystemCommand::SwapWorkspaces
}

pub(super) fn parse_clear(rest: &str, default_unit: TimeUnit) -> Result<SystemCommand, String> {
    let rest = rest.trim();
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
    Ok(SystemCommand::ClearWorkspace { workspace, timing })
}

pub(super) fn parse_save(rest: &str) -> Result<SystemCommand, String> {
    let remainder = rest.trim();
    if remainder.is_empty() {
        return Err("Usage: save [q[id]=|g[id]=]<name>".to_string());
    }
    if let Some((lhs, rhs)) = split_once_top_level(remainder, '=') {
        let lhs_trim = lhs.trim();
        let name = rhs.trim();
        if let Some(first) = lhs_trim.chars().next() {
            if first.eq_ignore_ascii_case(&'q') {
                let raw_id = &lhs_trim[first.len_utf8()..];
                crate::store::id::validate_entity_name(name)?;
                if raw_id.is_empty() {
                    return Ok(SystemCommand::SaveProgrammer {
                        name: name.to_string(),
                        id: None,
                    });
                }
                let (q_id, quoted) = unquote_sigil_arg(raw_id)?;
                if quoted || !crate::store::id::is_valid_cue_id(q_id) {
                    return Err(format!("Invalid cue id for save: {}", lhs_trim));
                }
                return Ok(SystemCommand::SaveProgrammer {
                    name: name.to_string(),
                    id: Some(q_id.to_string()),
                });
            } else if first.eq_ignore_ascii_case(&'g') {
                let raw_id = &lhs_trim[first.len_utf8()..];
                crate::store::id::validate_entity_name(name)?;
                if raw_id.is_empty() {
                    return Ok(SystemCommand::SaveGroup {
                        name: name.to_string(),
                        id: None,
                    });
                }
                let (g_id, quoted) = unquote_sigil_arg(raw_id)?;
                if quoted || !crate::store::id::is_valid_int_id(g_id) {
                    return Err(format!("Invalid group id for save: {}", lhs_trim));
                }
                return Ok(SystemCommand::SaveGroup {
                    name: name.to_string(),
                    id: Some(g_id.to_string()),
                });
            }
        }
    }
    Ok(SystemCommand::SaveProgrammer {
        name: remainder.to_string(),
        id: None,
    })
}

pub(super) fn parse_load(rest: &str) -> Result<SystemCommand, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err("Usage: load <show|store> [file]".to_string());
    }

    let (target_str, path_rest) = match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
        None => (trimmed, ""),
    };

    let target = if target_str.eq_ignore_ascii_case("show") {
        LoadTarget::Show
    } else if let Some(kind) = StoreKind::from_cli_name(target_str) {
        LoadTarget::Store(kind)
    } else {
        return Err(format!("Unknown load target: {}", target_str));
    };

    let path = if path_rest.is_empty() {
        None
    } else if path_rest.starts_with('"') || path_rest.starts_with('\'') {
        let quote = path_rest.chars().next().unwrap();
        let inner = &path_rest[quote.len_utf8()..];
        let Some(end_idx) = inner.find(quote) else {
            return Err("Unclosed quote in load path".to_string());
        };
        let p = &inner[..end_idx];
        if p.is_empty() {
            return Err("Load path cannot be empty".to_string());
        }
        if !inner[end_idx + quote.len_utf8()..].trim().is_empty() {
            return Err("Unexpected trailing arguments after load path".to_string());
        }
        Some(p.to_string())
    } else if path_rest.contains(char::is_whitespace) {
        return Err("Unexpected trailing arguments after load path".to_string());
    } else {
        Some(path_rest.to_string())
    };

    Ok(SystemCommand::LoadStore { target, path })
}

pub(super) fn parse_go(
    rest: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<SystemCommand, String> {
    let trimmed = rest.trim();
    if rest.is_empty() || rest.starts_with('/') {
        let slash_parts = split_top_level_slashes(trimmed);
        if !slash_parts[0].trim().is_empty() {
            return Err("Unexpected token after go".to_string());
        }
        let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
        return Ok(SystemCommand::AddCue {
            workspace: "live".to_string(),
            cue: CueOrId::Id("blind".to_string()),
            playback: None,
            timing,
        });
    }

    let slash_parts = split_top_level_slashes(trimmed);
    let arg = slash_parts[0].trim();
    let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
    let cmd = if let Some(q_arg) = parse_sigil_arg(arg, 'q')? {
        let resolved_id = resolver("q", q_arg);
        SystemCommand::AddCue {
            workspace: "live".to_string(),
            cue: CueOrId::Id(resolved_id),
            playback: None,
            timing,
        }
    } else if let Some(s_arg) = parse_sigil_arg(arg, 's')? {
        let resolved_id = resolver("s", s_arg);
        SystemCommand::StartCueList {
            list: resolved_id,
            playback: None,
            timing,
        }
    } else {
        return Err(format!(
            "Invalid target for go (expected q<id|name> or s<id|name>): {}",
            arg
        ));
    };
    Ok(cmd)
}

pub(super) fn parse_next(
    rest: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<SystemCommand, String> {
    let slash_parts = split_top_level_slashes(rest.trim());
    let arg = slash_parts[0].trim();
    let Some(s_arg) = parse_sigil_arg(arg, 's')? else {
        return Err(format!(
            "Invalid target for next (expected s<id|name>): {}",
            arg
        ));
    };
    let list = resolver("s", s_arg);
    let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
    Ok(SystemCommand::NextCueList { list, timing })
}

pub(super) fn parse_prev(
    rest: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<SystemCommand, String> {
    let slash_parts = split_top_level_slashes(rest.trim());
    let arg = slash_parts[0].trim();
    let Some(s_arg) = parse_sigil_arg(arg, 's')? else {
        return Err(format!(
            "Invalid target for prev (expected s<id|name>): {}",
            arg
        ));
    };
    let list = resolver("s", s_arg);
    let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
    Ok(SystemCommand::PrevCueList { list, timing })
}

pub(super) fn parse_pause(
    rest: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
) -> Result<SystemCommand, String> {
    let slash_parts = split_top_level_slashes(rest.trim());
    if slash_parts.len() > 1 {
        return Err("pause does not accept timing slots".to_string());
    }
    let arg = slash_parts[0].trim();
    if arg.is_empty() {
        return Err("Missing cue list name for pause".to_string());
    }
    let Some(s_arg) = parse_sigil_arg(arg, 's')? else {
        return Err(format!(
            "Invalid target for pause (expected s<id|name>): {}",
            arg
        ));
    };
    let list = resolver("s", s_arg);
    Ok(SystemCommand::PauseCueList { list })
}

pub(super) fn parse_stop(
    rest: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<SystemCommand, String> {
    let slash_parts = split_top_level_slashes(rest.trim());
    let arg = slash_parts[0].trim();
    let timing = parse_release_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
    let cmd = if arg.eq_ignore_ascii_case("blind") {
        SystemCommand::RemoveCue {
            workspace: "live".to_string(),
            cue: "blind".to_string(),
            timing,
        }
    } else if let Some(q_arg) = parse_sigil_arg(arg, 'q')? {
        let resolved_id = resolver("q", q_arg);
        SystemCommand::RemoveCue {
            workspace: "live".to_string(),
            cue: resolved_id,
            timing,
        }
    } else if let Some(s_arg) = parse_sigil_arg(arg, 's')? {
        let resolved_id = resolver("s", s_arg);
        SystemCommand::StopCueList {
            list: resolved_id,
            playback: None,
            timing,
        }
    } else {
        return Err(format!(
            "Invalid target for stop (expected blind, q<id|name>, or s<id|name>): {}",
            arg
        ));
    };
    Ok(cmd)
}

pub(super) fn parse_add(
    rest: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<SystemCommand, String> {
    let is_blind = rest.ends_with('?');
    let trimmed = rest.trim_end_matches('?').trim();
    let slash_parts = split_top_level_slashes(trimmed);
    let cue_arg = slash_parts[0].trim();
    let Some(q_arg) = parse_sigil_arg(cue_arg, 'q')? else {
        return Err(format!(
            "Invalid target for add (expected q<id|name>): {}",
            cue_arg
        ));
    };
    let cue_id = resolver("q", q_arg);
    let timing = parse_activation_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
    let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
    Ok(SystemCommand::AddCue {
        workspace,
        cue: CueOrId::Id(cue_id),
        playback: None,
        timing,
    })
}

pub(super) fn parse_sub(
    rest: &str,
    state: &ParserState,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    default_unit: TimeUnit,
) -> Result<SystemCommand, String> {
    let is_blind = rest.ends_with('?');
    let trimmed = rest.trim_end_matches('?').trim();
    let slash_parts = split_top_level_slashes(trimmed);
    let arg = slash_parts[0].trim();
    if arg.is_empty() {
        return Err("Missing cue or target for sub".to_string());
    }
    let timing = parse_release_timing_slots_with_unit(&slash_parts[1..], default_unit)?;
    let workspace = if is_blind { "blind" } else { "pgm" }.to_string();
    if let Some(q_arg) = parse_sigil_arg(arg, 'q')? {
        let cue_id = resolver("q", q_arg);
        return Ok(SystemCommand::RemoveCue {
            workspace,
            cue: cue_id,
            timing,
        });
    }
    let target = parse_target(
        arg,
        resolver,
        state.last_target.as_ref(),
        &state.fixture_cells,
        state.fixtures.as_deref(),
        state.group_store.as_ref(),
        state.universe_count.max(1),
    )?;
    Ok(SystemCommand::RemoveTarget {
        workspace,
        target,
        timing,
    })
}

pub(super) fn parse_midi(rest: &str) -> Result<SystemCommand, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let Some(sub) = tokens.first() else {
        return Err(
            "Usage: midi <list|status|connect <id>|disconnect <id>|surface <id> <surface>>"
                .to_string(),
        );
    };
    let cmd = match sub.to_ascii_lowercase().as_str() {
        "list" => {
            if tokens.len() != 1 {
                return Err("Usage: midi list".to_string());
            }
            MidiCommand::List
        }
        "status" => {
            if tokens.len() != 1 {
                return Err("Usage: midi status".to_string());
            }
            MidiCommand::Status
        }
        "connect" => {
            if tokens.len() != 2 {
                return Err("Usage: midi connect <id>".to_string());
            }
            MidiCommand::Connect {
                id: tokens[1].to_string(),
            }
        }
        "disconnect" => {
            if tokens.len() != 2 {
                return Err("Usage: midi disconnect <id>".to_string());
            }
            MidiCommand::Disconnect {
                id: tokens[1].to_string(),
            }
        }
        "surface" => {
            if tokens.len() != 3 {
                return Err("Usage: midi surface <id> <surface>".to_string());
            }
            MidiCommand::SetSurface {
                id: tokens[1].to_string(),
                surface: tokens[2].to_string(),
            }
        }
        other => {
            return Err(format!(
                "Unknown midi subcommand '{}'. Usage: midi <list|status|connect <id>|disconnect <id>|surface <id> <surface>>",
                other
            ));
        }
    };
    Ok(SystemCommand::Midi(cmd))
}

pub(super) fn parse_output(rest: &str) -> Result<SystemCommand, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let Some(sub) = tokens.first() else {
        return Err(
            "Usage: output <status|reload|enable <id>|disable <id>|restart <id>>".to_string(),
        );
    };
    let cmd = match sub.to_ascii_lowercase().as_str() {
        "status" => {
            if tokens.len() != 1 {
                return Err("Usage: output status".to_string());
            }
            OutputCommand::Status
        }
        "reload" => {
            if tokens.len() != 1 {
                return Err("Usage: output reload".to_string());
            }
            OutputCommand::Reload
        }
        "enable" => {
            if tokens.len() != 2 {
                return Err("Usage: output enable <id>".to_string());
            }
            OutputCommand::Enable {
                id: tokens[1].to_string(),
            }
        }
        "disable" => {
            if tokens.len() != 2 {
                return Err("Usage: output disable <id>".to_string());
            }
            OutputCommand::Disable {
                id: tokens[1].to_string(),
            }
        }
        "restart" => {
            if tokens.len() != 2 {
                return Err("Usage: output restart <id>".to_string());
            }
            OutputCommand::Restart {
                id: tokens[1].to_string(),
            }
        }
        other => {
            return Err(format!(
                "Unknown output subcommand '{}'. Usage: output <status|reload|enable <id>|disable <id>|restart <id>>",
                other
            ));
        }
    };
    Ok(SystemCommand::Output(cmd))
}

pub(super) fn parse_osc(rest: &str) -> Result<SystemCommand, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let Some(sub) = tokens.first() else {
        return Err("Usage: osc <status|reload>".to_string());
    };
    let cmd = match sub.to_ascii_lowercase().as_str() {
        "status" => {
            if tokens.len() != 1 {
                return Err("Usage: osc status".to_string());
            }
            OscCommand::Status
        }
        "reload" => {
            if tokens.len() != 1 {
                return Err("Usage: osc reload".to_string());
            }
            OscCommand::Reload
        }
        other => {
            return Err(format!(
                "Unknown osc subcommand '{}'. Usage: osc <status|reload>",
                other
            ));
        }
    };
    Ok(SystemCommand::Osc(cmd))
}

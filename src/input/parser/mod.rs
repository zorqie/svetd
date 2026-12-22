mod at;
mod commands;
mod fx;
mod target;
mod timing;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use crate::engine::command::SystemCommand;
use crate::engine::fixture::Fixture;
use crate::engine::fx::EffectSpec;
use crate::engine::target::Target;
use crate::store::cue_store::CueStore;
use crate::store::group_store::GroupStore;

pub use at::parse_command;
pub use target::FixtureCellMeta;

#[derive(Default)]
pub struct ParserState {
    pub last_target: Option<Target>,
    pub saved_effects: HashMap<String, EffectSpec>,
    pub cue_store: Option<Arc<RwLock<CueStore>>>,
    pub group_store: Option<Arc<RwLock<GroupStore>>>,
    pub default_time_unit: crate::settings::TimeUnit,
    pub fixture_cells: HashMap<String, FixtureCellMeta>,
    pub fixtures: Option<Arc<HashMap<String, Arc<Fixture>>>>,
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

pub type SharedParserState = Arc<Mutex<ParserState>>;

pub fn parse_command_line(
    line: &str,
    state: &SharedParserState,
) -> Result<Option<Vec<SystemCommand>>, String> {
    let mut guard = state.lock().unwrap();
    parse_command_line_with_state(line, &mut guard)
}

/// Split a trimmed command line into its leading verb and the remainder (preserving the delimiter).
fn split_verb(line: &str) -> (&str, &str) {
    match line.find(|c: char| c.is_whitespace() || c == '/') {
        Some(idx) => (&line[..idx], &line[idx..]),
        None => (line, ""),
    }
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

    let (verb, rest) = split_verb(line);
    let verb_lower = verb.to_ascii_lowercase();

    match verb_lower.as_str() {
        "swap" if rest.is_empty() => Ok(Some(vec![commands::parse_swap()])),
        "clear" if rest.is_empty() || rest.starts_with([' ', '/']) => {
            Ok(Some(vec![commands::parse_clear(rest, default_unit)?]))
        }
        "save" if rest.starts_with(' ') => Ok(Some(vec![commands::parse_save(rest)])),
        "load" if rest.is_empty() || rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_load(rest)?]))
        }
        "midi" if rest.is_empty() || rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_midi(rest)?]))
        }
        "go" if rest.is_empty() || rest.starts_with([' ', '/']) => {
            Ok(Some(vec![commands::parse_go(rest, &mut resolver, default_unit)?]))
        }
        "next" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_next(rest, default_unit)?]))
        }
        "prev" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_prev(rest, default_unit)?]))
        }
        "pause" if rest.starts_with(' ') => Ok(Some(vec![commands::parse_pause(rest)?])),
        "stop" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_stop(rest, &mut resolver, default_unit)?]))
        }
        "add" if rest.starts_with(' ') && rest[1..].to_ascii_lowercase().starts_with('q') => {
            Ok(Some(vec![commands::parse_add(rest, &mut resolver, default_unit)?]))
        }
        "sub" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_sub(rest, state, &mut resolver, default_unit)?]))
        }
        _ => at::parse_cli_at_or_select(line, state, &mut resolver, default_unit),
    }
}

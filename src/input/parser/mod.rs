mod at;
mod commands;
mod fx;
mod path;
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
use crate::store::cue_list_store::CueListStore;
use crate::store::cue_store::CueStore;
use crate::store::effect_store::EffectStore;
use crate::store::group_store::GroupStore;

pub use at::parse_command;
pub use target::FixtureCellMeta;

pub struct ParserState {
    pub last_target: Option<Target>,
    pub saved_effects: HashMap<String, EffectSpec>,
    pub cue_store: Option<Arc<RwLock<CueStore>>>,
    pub group_store: Option<Arc<RwLock<GroupStore>>>,
    pub cuelist_store: Option<Arc<RwLock<CueListStore>>>,
    pub effect_store: Option<Arc<RwLock<EffectStore>>>,
    pub default_time_unit: crate::settings::TimeUnit,
    pub fixture_cells: HashMap<String, FixtureCellMeta>,
    pub fixtures: Option<Arc<HashMap<String, Arc<Fixture>>>>,
    pub universe_count: u16,
}

impl Default for ParserState {
    fn default() -> Self {
        Self {
            last_target: None,
            saved_effects: HashMap::new(),
            cue_store: None,
            group_store: None,
            cuelist_store: None,
            effect_store: None,
            default_time_unit: crate::settings::TimeUnit::default(),
            fixture_cells: HashMap::new(),
            fixtures: None,
            universe_count: crate::engine::bus::DEFAULT_UNIVERSE_COUNT as u16,
        }
    }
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

pub(super) fn split_top_level_char(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quote: Option<char> = None;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => in_quote = Some(ch),
            c if c == sep => {
                parts.push(&s[start..idx]);
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

pub(super) fn split_once_top_level(s: &str, sep: char) -> Option<(&str, &str)> {
    let mut in_quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => in_quote = Some(ch),
            c if c == sep => return Some((&s[..idx], &s[idx + c.len_utf8()..])),
            _ => {}
        }
    }
    None
}

/// Strip matching surrounding quotes (`'...'` or `"..."`) from the argument right after a sigil,
/// or validate an unquoted sigil argument (no whitespace, stray quotes, or CLI delimiters).
/// Returns `(arg, was_quoted)`.
pub(super) fn unquote_sigil_arg(raw: &str) -> Result<(&str, bool), String> {
    if raw.is_empty() {
        return Err("Missing identifier after sigil".to_string());
    }
    if let Some(q) = raw.chars().next().filter(|c| *c == '\'' || *c == '"') {
        let rest = &raw[q.len_utf8()..];
        let Some(end_idx) = rest.find(q) else {
            return Err("Unclosed quote in identifier".to_string());
        };
        if end_idx + q.len_utf8() != rest.len() {
            return Err(format!("Unexpected trailing characters after quote: {}", raw));
        }
        let inner = &rest[..end_idx];
        if inner.is_empty() {
            return Err("Quoted identifier cannot be empty".to_string());
        }
        return Ok((inner, true));
    }
    if raw.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | '@' | ',' | '-' | '+' | '/' | '*' | '?' | '='
            )
    }) {
        return Err(format!(
            "Invalid unquoted identifier '{}' (use quotes for spaces or special characters)",
            raw
        ));
    }
    Ok((raw, false))
}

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

pub(crate) fn parse_target_with_state(expr: &str, state: &ParserState) -> Result<Target, String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err("Target expression cannot be empty".to_string());
    }
    let fixtures = state.fixtures.clone();
    let group_store = state.group_store.clone();
    let mut resolver = move |prefix: &str, name: &str| -> String {
        match prefix {
            "f" => fixtures
                .as_ref()
                .and_then(|fxs| {
                    if fxs.contains_key(name) {
                        return Some(name.to_string());
                    }
                    fxs.iter()
                        .find(|(_, fix)| crate::store::id::matches_entity_name(&fix.name, name))
                        .map(|(id, _)| id.clone())
                })
                .unwrap_or_else(|| name.to_string()),
            "g" => group_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| {
                    if name.eq_ignore_ascii_case("all") {
                        "gAll".to_string()
                    } else {
                        name.to_string()
                    }
                }),
            _ => name.to_string(),
        }
    };
    target::parse_target(
        trimmed,
        &mut resolver,
        None,
        &state.fixture_cells,
        state.fixtures.as_deref(),
        state.group_store.as_ref(),
        state.universe_count.max(1),
    )
}

pub(crate) fn parse_command_line_with_state(
    line: &str,
    state: &mut ParserState,
) -> Result<Option<Vec<SystemCommand>>, String> {
    let fixtures = state.fixtures.clone();
    let cue_store = state.cue_store.clone();
    let group_store = state.group_store.clone();
    let cuelist_store = state.cuelist_store.clone();
    let effect_store = state.effect_store.clone();
    let default_unit = state.default_time_unit;
    let mut resolver = move |prefix: &str, name: &str| -> String {
        match prefix {
            "f" => fixtures
                .as_ref()
                .and_then(|fxs| {
                    if fxs.contains_key(name) {
                        return Some(name.to_string());
                    }
                    fxs.iter()
                        .find(|(_, fix)| crate::store::id::matches_entity_name(&fix.name, name))
                        .map(|(id, _)| id.clone())
                })
                .unwrap_or_else(|| name.to_string()),
            "g" => group_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| {
                    if name.eq_ignore_ascii_case("all") {
                        "gAll".to_string()
                    } else {
                        name.to_string()
                    }
                }),
            "q" => cue_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| name.to_string()),
            "s" => cuelist_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| name.to_string()),
            "fx" => effect_store
                .as_ref()
                .and_then(|store_arc| store_arc.read().ok())
                .and_then(|store| store.resolve_id_by_name(name))
                .unwrap_or_else(|| name.to_string()),
            _ => name.to_string(),
        }
    };

    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    if line.starts_with('/') {
        return Ok(Some(vec![path::parse_path_command(line, default_unit)?]));
    }

    let (verb, rest) = split_verb(line);
    let verb_lower = verb.to_ascii_lowercase();

    match verb_lower.as_str() {
        "swap" if rest.is_empty() => Ok(Some(vec![commands::parse_swap()])),
        "clear" if rest.is_empty() || rest.starts_with([' ', '/']) => {
            Ok(Some(vec![commands::parse_clear(rest, default_unit)?]))
        }
        "save" if rest.starts_with(' ') => Ok(Some(vec![commands::parse_save(rest)?])),
        "load" if rest.is_empty() || rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_load(rest)?]))
        }
        "midi" if rest.is_empty() || rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_midi(rest)?]))
        }
        "output" if rest.is_empty() || rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_output(rest)?]))
        }
        "osc" if rest.is_empty() || rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_osc(rest)?]))
        }
        "go" if rest.is_empty() || rest.starts_with([' ', '/']) => {
            Ok(Some(vec![commands::parse_go(rest, &mut resolver, default_unit)?]))
        }
        "next" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_next(rest, &mut resolver, default_unit)?]))
        }
        "prev" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_prev(rest, &mut resolver, default_unit)?]))
        }
        "pause" if rest.starts_with(' ') => {
            Ok(Some(vec![commands::parse_pause(rest, &mut resolver)?]))
        }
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

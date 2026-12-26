use crate::engine::command::{AtValue, ChannelValue, Command};
use crate::engine::fx::EffectSpec;
use crate::input::parser::{ParserState, parse_command};
use crate::settings::TimeUnit;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Serialize, Deserialize)]
pub struct SavedEffect {
    pub name: String,
    pub raw: String,
    /// Interpreted from `raw` on load. Never serialized to disk.
    #[serde(default, skip_serializing)]
    pub spec: Option<EffectSpec>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct EffectStore {
    pub effects: HashMap<String, SavedEffect>,
}

impl EffectStore {
    pub fn from_json_str(contents: &str, default_time_unit: TimeUnit) -> Result<Self, String> {
        let mut store = serde_json::from_str::<EffectStore>(contents)
            .map_err(|e| format!("Failed to parse effects JSON: {}", e))?;
        // Always re-interpret from raw strings
        for (_id, effect) in store.effects.iter_mut() {
            if !effect.raw.is_empty() {
                let mut state = ParserState::default();
                state.default_time_unit = default_time_unit;
                let dummy_cmd = format!("1@{}", effect.raw);
                let mut dummy_resolver = |p: &str, n: &str| format!("{}{}", p, n);

                // TODO use parse_effect_spec instead of full parse_command
                // TODO allow referencing effects by id or name, similar to cues and groups
                if let Ok(Some(cmds)) = parse_command(&dummy_cmd, &mut state, &mut dummy_resolver) {
                    for timed in cmds {
                        match timed.cmd {
                            Command::At {
                                value: AtValue::Effect(spec),
                                ..
                            }
                            | Command::Channel {
                                value: ChannelValue::Effect(spec),
                                ..
                            } => {
                                effect.spec = Some(spec);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(store)
    }

    #[allow(dead_code)] // wired in B041/B042
    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize effects store: {}", e))
    }

    pub fn load_from_file(path: &str, default_time_unit: TimeUnit) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(store) = Self::from_json_str(&contents, default_time_unit) {
                return store;
            }
        }
        Self::default()
    }

    pub fn parsed_specs(&self) -> HashMap<String, EffectSpec> {
        let mut specs = HashMap::new();
        for (id, fx) in &self.effects {
            if let Some(spec) = &fx.spec {
                specs.insert(id.clone(), spec.clone());
            }
        }
        specs
    }

    pub fn resolve_id_by_name(&self, query: &str) -> Option<String> {
        if self.effects.contains_key(query) {
            return Some(query.to_string());
        }
        for (id, fx) in &self.effects {
            if crate::store::id::matches_entity_name(&fx.name, query) {
                return Some(id.clone());
            }
        }
        None
    }
}

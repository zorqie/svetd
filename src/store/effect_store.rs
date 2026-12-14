use crate::engine::command::{AtValue, ChannelValue, Command};
use crate::engine::fx::EffectSpec;
use crate::input::parser::{PARSER_STATE, ParserState, parse_command};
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
    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(mut store) = serde_json::from_str::<EffectStore>(&contents) {
                let default_time_unit = PARSER_STATE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .default_time_unit;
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

                let mut parser_state = PARSER_STATE.lock().unwrap();
                for (id, fx) in &store.effects {
                    if let Some(spec) = &fx.spec {
                        parser_state
                            .saved_effects
                            .insert(id.clone(), spec.clone());
                    }
                }

                return store;
            }
        }
        Self::default()
    }
}

use crate::engine::command::Command;
use crate::input::parser::{ParserState, parse_command};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub name: String,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_commands: Vec<String>,
    /// Interpreted at load time from raw_commands. Never serialized.
    #[serde(default, skip_serializing)]
    pub commands: Vec<Command>,
}

impl Cue {
    pub fn new(name: &str, commands: Vec<Command>) -> Self {
        Self {
            name: name.to_string(),
            priority: 50,
            raw_commands: Vec::new(),
            commands,
        }
    }
}

fn default_priority() -> u8 {
    50
}


#[derive(Debug, Serialize, Deserialize)]
pub struct CueStore {
    pub cues: HashMap<String, Cue>,
}

impl CueStore {
    pub fn new() -> Self {
        Self {
            cues: HashMap::new(),
        }
    }

    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(mut store) = serde_json::from_str::<CueStore>(&contents) {
                // Always re-interpret raw_commands into commands at load time.
                // The commands field is never serialized, so it's always empty here.
                for cue in store.cues.values_mut() {
                    if !cue.raw_commands.is_empty() {
                        cue.commands.clear(); // Drop any deserialized legacy commands
                        let mut state = ParserState::default();
                        for raw in &cue.raw_commands {
                            let mut dummy_resolver = |p: &str, n: &str| format!("{}{}", p, n);
                            if let Some(cmds) = parse_command(raw, &mut state, &mut dummy_resolver)
                            {
                                cue.commands.extend(cmds);
                            }
                        }
                    }
                }
                // Re-save to strip legacy serialized 'commands' field from disk
                store.save_to_file(path);
                return store;
            } else {
                log::warn!("Could not parse cues file");
            }
        }

        Self::new()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn resolve_id_by_name(&self, name: &str) -> Option<String> {
        for (id, q) in &self.cues {
            if q.name.eq_ignore_ascii_case(name) || q.name.replace(" ", "_").eq_ignore_ascii_case(name) {
                return Some(id.clone());
            }
        }
        None
    }
}

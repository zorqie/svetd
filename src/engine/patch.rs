use std::collections::HashMap;
use std::fs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PatchStore {
    pub fixtures: HashMap<String, PatchEntry>,
}

fn default_universe() -> u16 {
    1
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PatchEntry {
    pub name: String,
    #[serde(default = "default_universe")]
    pub universe: u16,
    pub address: u16,
    pub profile: String,
    pub mode: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_grand_master: bool,
}

impl PatchStore {
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str(contents).map_err(|e| format!("Failed to parse patch JSON: {}", e))
    }

    #[allow(dead_code)] // wired in B041/B042
    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize patch store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Option<Self> {
        let contents = fs::read_to_string(path).ok()?;
        Self::from_json_str(&contents).ok()
    }

    #[allow(dead_code)] // wired in B064/B065
    pub fn resolve_id_by_name(&self, query: &str) -> Option<String> {
        if self.fixtures.contains_key(query) {
            return Some(query.to_string());
        }
        for (id, entry) in &self.fixtures {
            if crate::store::id::matches_entity_name(&entry.name, query) {
                return Some(id.clone());
            }
        }
        None
    }
}

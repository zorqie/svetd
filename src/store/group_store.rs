use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Group {
    pub name: String,
    pub heads: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct GroupStore {
    pub groups: HashMap<String, Group>,
}

impl GroupStore {
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str(contents).map_err(|e| format!("Failed to parse groups JSON: {}", e))
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize groups store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Option<Self> {
        let contents = fs::read_to_string(path).ok()?;
        Self::from_json_str(&contents).ok()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }

    pub fn resolve_id_by_name(&self, name: &str) -> Option<String> {
        for (id, g) in &self.groups {
            if g.name.eq_ignore_ascii_case(name) || g.name.replace(" ", "_").eq_ignore_ascii_case(name) {
                return Some(id.clone());
            }
        }
        None
    }
}

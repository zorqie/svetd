use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Layout {
    pub heads: Vec<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct LayoutStore {
    pub layouts: HashMap<String, Layout>,
}

impl LayoutStore {
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        let layouts: HashMap<String, Layout> = serde_json::from_str(contents)
            .map_err(|e| format!("Failed to parse layouts JSON: {}", e))?;
        Ok(Self { layouts })
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(&self.layouts)
            .map_err(|e| format!("Failed to serialize layouts store: {}", e))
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

    pub fn get_default_layout(&self) -> Option<&Layout> {
        if let Some(l) = self.layouts.get("plan1") {
            return Some(l);
        }
        self.layouts.values().next()
    }
}

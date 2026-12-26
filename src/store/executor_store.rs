use crate::param::executor::Executor;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecutorStore {
    #[serde(default)]
    pub executors: HashMap<String, Executor>,
}

impl ExecutorStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse_exec_target(target: &str) -> Option<(usize, usize, usize)> {
        let rest = target.strip_prefix("Exec ")?;
        let mut parts = rest.split('.');
        let page = parts.next()?.parse::<usize>().ok()?;
        let row = parts.next()?.parse::<usize>().ok()?;
        let col = parts.next()?.parse::<usize>().ok()?;
        if parts.next().is_some() || page == 0 || row == 0 || col == 0 {
            return None;
        }
        Some((page, row, col))
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<ExecutorStore>(contents)
            .map_err(|e| format!("Failed to parse executors JSON: {}", e))
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize executors store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(store) = Self::from_json_str(&contents) {
                return store;
            } else {
                log::warn!("Could not parse executors file: {}", path);
            }
        }
        Self::new()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }

    #[allow(dead_code)] // wired in B064/B065
    pub fn resolve_id_by_name(&self, query: &str) -> Option<String> {
        if self.executors.contains_key(query) {
            return Some(query.to_string());
        }
        for (id, exec) in &self.executors {
            if crate::store::id::matches_entity_name(&exec.name, query) {
                return Some(id.clone());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_default_executors() {
        let store = ExecutorStore::load_from_file("config/show/executors.json");
        assert!(!store.executors.is_empty());

        let x1 = store.executors.get("1").unwrap();
        assert!(!x1.name.is_empty());
        assert!(x1.on_cmd.is_some());

        let x2 = store.executors.get("2").unwrap();
        assert!(!x2.name.is_empty());
        assert!(x2.on_cmd.is_some());

        assert_eq!(ExecutorStore::parse_exec_target("Exec 1.1.1"), Some((1, 1, 1)));
        assert_eq!(ExecutorStore::parse_exec_target("Exec 0.0.0"), None);
        assert_eq!(ExecutorStore::parse_exec_target("PB1"), None);

        // Legacy fade_in/fade_out deserialize aliases + ease_in/ease_out serialization
        let legacy: Executor = serde_json::from_str(
            r#"{"name":"Legacy","exec_type":"Toggle","on_cmd":"go q1","off_cmd":null,"fade_in":"1s","fade_out":"2s","priority":60}"#,
        )
        .unwrap();
        assert_eq!(legacy.ease_in, Some(crate::engine::fx::EffectDuration::seconds(1.0)));
        assert_eq!(legacy.ease_out, Some(crate::engine::fx::EffectDuration::seconds(2.0)));
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert_eq!(serialized["ease_in"], "1s");
        assert_eq!(serialized["ease_out"], "2s");
        assert!(serialized.get("fade_in").is_none());
        assert!(serialized.get("fade_out").is_none());
    }
}

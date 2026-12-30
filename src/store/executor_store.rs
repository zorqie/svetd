use crate::param::executor::{Executor, ExecutorType};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

pub const DBO_EXECUTOR_ID: &str = "dbo";

pub fn is_system_executor_id(id: &str) -> bool {
    id.eq_ignore_ascii_case(DBO_EXECUTOR_ID)
}

pub fn default_dbo_executor() -> Executor {
    Executor {
        name: "DBO".to_string(),
        exec_type: ExecutorType::Toggle,
        on_cmd: Some("gAll@0".to_string()),
        off_cmd: None,
        ease_in: None,
        ease_out: None,
        priority: 255,
        quantize: None,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecutorStore {
    #[serde(default)]
    pub executors: HashMap<String, Executor>,
}

impl ExecutorStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensure reserved system executors exist under their canonical IDs.
    pub fn ensure_system_executors(&mut self) {
        let non_canon_dbo: Vec<String> = self
            .executors
            .keys()
            .filter(|k| is_system_executor_id(k) && k.as_str() != DBO_EXECUTOR_ID)
            .cloned()
            .collect();
        for key in non_canon_dbo {
            if let Some(exec) = self.executors.remove(&key) {
                self.executors
                    .entry(DBO_EXECUTOR_ID.to_string())
                    .or_insert(exec);
            }
        }
        self.executors
            .entry(DBO_EXECUTOR_ID.to_string())
            .or_insert_with(default_dbo_executor);
    }

    #[allow(dead_code)] // deletion guard for future CLI/API executor delete
    pub fn remove_executor(&mut self, id: &str) -> Result<Option<Executor>, String> {
        if is_system_executor_id(id) {
            return Err("System executor 'dbo' cannot be deleted".to_string());
        }
        Ok(self.executors.remove(id))
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        let mut store = serde_json::from_str::<ExecutorStore>(contents)
            .map_err(|e| format!("Failed to parse executors JSON: {}", e))?;
        store.ensure_system_executors();
        Ok(store)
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
        let mut store = Self::new();
        store.ensure_system_executors();
        store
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

        // Auto-seeded "dbo" system executor
        let dbo = store.executors.get("dbo").expect("dbo must be auto-seeded");
        assert_eq!(dbo.name, "DBO");
        assert_eq!(dbo.exec_type, ExecutorType::Toggle);
        assert_eq!(dbo.on_cmd.as_deref(), Some("gAll@0"));
        assert_eq!(dbo.priority, 255);

        // Non-deletable guard (case-insensitive)
        let mut store_del = store.clone();
        assert!(store_del.remove_executor("dbo").is_err());
        assert!(store_del.remove_executor("DBO").is_err());
        assert!(store_del.remove_executor("2").unwrap().is_some());

        // User overrides on "dbo" in JSON are preserved (and casing normalized)
        let custom = ExecutorStore::from_json_str(
            r#"{"executors":{"DBO":{"name":"HouseSafe","exec_type":"Toggle","on_cmd":"gAll-gHouse@0","off_cmd":null,"ease_in":"1s","ease_out":"1s","priority":250}}}"#,
        )
        .unwrap();
        assert!(!custom.executors.contains_key("DBO"));
        let custom_dbo = custom.executors.get("dbo").unwrap();
        assert_eq!(custom_dbo.name, "HouseSafe");
        assert_eq!(custom_dbo.on_cmd.as_deref(), Some("gAll-gHouse@0"));
        assert_eq!(custom_dbo.priority, 250);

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

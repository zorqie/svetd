use std::collections::BTreeMap;
use std::fs;
use serde::{Deserialize, Serialize};

pub const RESERVED_GLOBAL_NAMES: &[&str] = &[
    "tempo", "master", "tap", "quantize", "pb", "playbacks", "x", "exec", "executors", "live",
    "global", "globals",
];

pub fn is_reserved_global_name(name: &str) -> bool {
    RESERVED_GLOBAL_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(name))
}

pub fn validate_user_global_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Global parameter name cannot be empty".to_string());
    }
    let mut chars = trimmed.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphabetic() {
        return Err(format!(
            "Global name '{}' must start with an ASCII letter",
            name
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!(
            "Global name '{}' may only contain ASCII letters, digits, and '_'",
            name
        ));
    }
    if is_reserved_global_name(trimmed) {
        return Err(format!("Global name '{}' is reserved", name));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlobalParamConfig {
    pub default: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
}

impl GlobalParamConfig {
    pub fn clamp(&self, v: f32) -> f32 {
        let mut out = v;
        if let Some(lo) = self.min {
            out = out.max(lo);
        }
        if let Some(hi) = self.max {
            out = out.min(hi);
        }
        out
    }

    pub fn validate(&self, name: &str) -> Result<(), String> {
        if !self.default.is_finite() {
            return Err(format!("Global '{}' default must be finite", name));
        }
        if let Some(lo) = self.min {
            if !lo.is_finite() {
                return Err(format!("Global '{}' min must be finite", name));
            }
        }
        if let Some(hi) = self.max {
            if !hi.is_finite() {
                return Err(format!("Global '{}' max must be finite", name));
            }
        }
        if let (Some(lo), Some(hi)) = (self.min, self.max) {
            if lo > hi {
                return Err(format!(
                    "Global '{}' has min ({}) > max ({})",
                    name, lo, hi
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GlobalStore {
    #[serde(default)]
    pub globals: BTreeMap<String, GlobalParamConfig>,
}

impl GlobalStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        let raw: GlobalStore = serde_json::from_str(contents)
            .map_err(|e| format!("Failed to parse globals JSON: {}", e))?;
        let mut validated = BTreeMap::new();
        for (name, mut cfg) in raw.globals {
            if let Err(err) = validate_user_global_name(&name) {
                log::warn!("Skipping global '{}': {}", name, err);
                continue;
            }
            cfg.validate(&name)?;
            cfg.default = cfg.clamp(cfg.default);
            validated.insert(name, cfg);
        }
        Ok(Self { globals: validated })
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize globals store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Self {
        let contents = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::new(),
            Err(e) => {
                log::warn!("Could not read globals file '{}': {}", path, e);
                return Self::new();
            }
        };
        match Self::from_json_str(&contents) {
            Ok(store) => store,
            Err(e) => {
                log::warn!("Could not parse globals file '{}': {}", path, e);
                Self::new()
            }
        }
    }

    #[allow(dead_code)]
    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }

    pub fn resolve_name(&self, query: &str) -> Option<&str> {
        if let Some((k, _)) = self.globals.get_key_value(query) {
            return Some(k.as_str());
        }
        self.globals
            .keys()
            .find(|k| k.eq_ignore_ascii_case(query))
            .map(String::as_str)
    }

    pub fn get(&self, query: &str) -> Option<(&str, &GlobalParamConfig)> {
        let key = self.resolve_name(query)?;
        self.globals.get_key_value(key).map(|(k, v)| (k.as_str(), v))
    }

    #[allow(dead_code)]
    pub fn get_mut(&mut self, query: &str) -> Option<(String, &mut GlobalParamConfig)> {
        let key = self.resolve_name(query)?.to_string();
        let val = self.globals.get_mut(&key)?;
        Some((key, val))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b094_global_store_roundtrip_validation_and_clamp() {
        // Missing file silently returns empty store
        let missing = std::env::temp_dir().join(format!("svetd_missing_globals_{}.json", uuid::Uuid::new_v4()));
        let empty = GlobalStore::load_from_file(&missing.to_string_lossy());
        assert!(empty.globals.is_empty());

        // Valid JSON roundtrip, skipping invalid/reserved names, clamping default into [min, max]
        let raw = r#"{
            "globals": {
                "fx_size": { "default": 150.0, "min": 0.0, "max": 100.0 },
                "fx_width": { "default": 50.0 },
                "tempo": { "default": 120.0 },
                "master": { "default": 1.0 },
                "1bad": { "default": 1.0 },
                "bad-name": { "default": 1.0 }
            }
        }"#;
        let store = GlobalStore::from_json_str(raw).unwrap();
        assert_eq!(store.globals.len(), 2);
        assert_eq!(store.globals["fx_size"].default, 100.0);
        assert_eq!(store.globals["fx_size"].clamp(-5.0), 0.0);
        assert_eq!(store.globals["fx_size"].clamp(42.0), 42.0);
        assert_eq!(store.globals["fx_size"].clamp(200.0), 100.0);
        assert_eq!(store.resolve_name("FX_SIZE"), Some("fx_size"));
        assert_eq!(store.get("fx_width").unwrap().0, "fx_width");
        assert!(store.get("tempo").is_none());

        let json = store.to_json_string().unwrap();
        let reparsed = GlobalStore::from_json_str(&json).unwrap();
        assert_eq!(reparsed, store);

        // min > max is rejected
        let bad_bounds = r#"{ "globals": { "fx_size": { "default": 50.0, "min": 100.0, "max": 10.0 } } }"#;
        assert!(GlobalStore::from_json_str(bad_bounds).is_err());
    }
}

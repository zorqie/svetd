use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

fn default_param_max() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LevelBinding {
    Playback {
        id: String,
    },
    Param {
        target: String,
        #[serde(default)]
        min: f32,
        #[serde(default = "default_param_max")]
        max: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackButtonAction {
    Flash,
    Go,
    Stop,
    Pause,
    Next,
    Prev,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ButtonBinding {
    Executor {
        id: String,
    },
    Playback {
        id: String,
        action: PlaybackButtonAction,
    },
    Command {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_press: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_release: Option<String>,
    },
    GlobalTap,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BindingStore {
    #[serde(default)]
    pub levels: HashMap<String, LevelBinding>,
    #[serde(default)]
    pub buttons: HashMap<String, ButtonBinding>,
}

impl BindingStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<BindingStore>(contents)
            .map_err(|e| format!("Failed to parse bindings JSON: {}", e))
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize bindings store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Self {
        if !Path::new(path).exists() {
            return Self::default();
        }
        match fs::read_to_string(path) {
            Ok(contents) => match Self::from_json_str(&contents) {
                Ok(store) => store,
                Err(e) => {
                    log::warn!("Invalid bindings file '{}': {}", path, e);
                    Self::default()
                }
            },
            Err(e) => {
                log::warn!("Failed to read bindings file '{}': {}", path, e);
                Self::default()
            }
        }
    }

    pub fn active_control_ids(&self) -> (HashSet<String>, HashSet<String>) {
        (
            self.levels.keys().cloned().collect(),
            self.buttons.keys().cloned().collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b052_binding_store_roundtrip_and_active_ids() {
        let mut store = BindingStore::new();
        store
            .levels
            .insert("ch1.lvl.1".into(), LevelBinding::Playback { id: "PB1".into() });
        store.levels.insert(
            "ch1.lvl.3".into(),
            LevelBinding::Param {
                target: "global.tempo".into(),
                min: 60.0,
                max: 180.0,
            },
        );
        store
            .buttons
            .insert("ch1.btn.1".into(), ButtonBinding::Executor { id: "x1".into() });
        store.buttons.insert(
            "ch1.btn.2".into(),
            ButtonBinding::Playback {
                id: "PB1".into(),
                action: PlaybackButtonAction::Next,
            },
        );
        store.buttons.insert(
            "ch1.btn.3".into(),
            ButtonBinding::Command {
                on_press: Some("next s3".into()),
                on_release: Some("stop q88".into()),
            },
        );
        store
            .buttons
            .insert("ch1.btn.4".into(), ButtonBinding::GlobalTap);

        let json = store.to_json_string().unwrap();
        assert!(json.contains("\"global_tap\""));
        let reloaded = BindingStore::from_json_str(&json).unwrap();
        assert_eq!(reloaded, store);

        let (levels, buttons) = reloaded.active_control_ids();
        assert_eq!(
            levels,
            ["ch1.lvl.1", "ch1.lvl.3"]
                .into_iter()
                .map(String::from)
                .collect::<HashSet<_>>()
        );
        assert_eq!(
            buttons,
            ["ch1.btn.1", "ch1.btn.2", "ch1.btn.3", "ch1.btn.4"]
                .into_iter()
                .map(String::from)
                .collect::<HashSet<_>>()
        );
    }

    #[test]
    fn test_b052_load_config_bindings_and_missing_file() {
        let raw = fs::read_to_string("config/show/bindings.json")
            .expect("config/show/bindings.json should be readable");
        let loaded = BindingStore::from_json_str(&raw)
            .expect("config/show/bindings.json should parse cleanly");
        assert!(!loaded.levels.is_empty());
        assert!(!loaded.buttons.is_empty());

        let missing = std::env::temp_dir()
            .join(format!("svetd_missing_bindings_{}.json", uuid::Uuid::new_v4()));
        let empty = BindingStore::load_from_file(missing.to_str().unwrap());
        assert!(empty.levels.is_empty());
        assert!(empty.buttons.is_empty());
    }
}

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PlayCommand {
    Go,
    Stop,
    Pause,
    Next,
    Prev,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackConfig {
    pub name: String,                  // e.g., "PB1"
    
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cue_list: Option<String>,      // Target CueList ID
    
    #[serde(default = "default_priority")]
    pub priority: u8,                // Priority level (0-255)
    
    #[serde(default = "default_min")]
    pub min: f32,                      // Mapped output minimum value (e.g. 90.0 for BPM)
    
    #[serde(default = "default_max")]
    pub max: f32,                      // Mapped output maximum value (e.g. 180.0 for BPM)
    
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_min: Option<PlayCommand>,   // e.g. Stop when fader hits 0
    
    #[serde(skip_serializing_if = "Option::is_none")]
    pub above_min: Option<PlayCommand>,// e.g. Go when fader rises above 0

    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_max: Option<PlayCommand>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub below_max: Option<PlayCommand>,
}

fn default_priority() -> u8 { 50 }
fn default_min() -> f32 { 0.0 }
fn default_max() -> f32 { 255.0 }

#[derive(Debug, Serialize, Deserialize)]
pub struct PlaybackStore {
    pub playbacks: HashMap<String, PlaybackConfig>,
}

impl PlaybackStore {
    pub fn new() -> Self {
        Self {
            playbacks: HashMap::new(),
        }
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<PlaybackStore>(contents)
            .map_err(|e| format!("Failed to parse playbacks JSON: {}", e))
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize playbacks store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(store) = Self::from_json_str(&contents) {
                return store;
            } else {
                log::warn!("Could not parse playbacks file: {}", path);
            }
        }
        Self::new()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }
}

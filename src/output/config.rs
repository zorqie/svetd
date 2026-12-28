use std::collections::HashSet;
use std::fs;
use std::path::Path;

use log::info;
use serde::{Deserialize, Serialize};

pub const DEFAULT_ARTNET_PORT: u16 = 6454;
pub const DEFAULT_ARTNET_FPS: u16 = 40;

fn default_universe_count() -> usize {
    crate::engine::bus::DEFAULT_UNIVERSE_COUNT
}

fn default_true() -> bool {
    true
}

fn default_bind() -> String {
    "0.0.0.0".to_string()
}

fn default_artnet_port() -> u16 {
    DEFAULT_ARTNET_PORT
}

fn default_artnet_fps() -> u16 {
    DEFAULT_ARTNET_FPS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputsConfig {
    #[serde(default = "default_universe_count")]
    pub universe_count: usize,
    #[serde(default)]
    pub outputs: Vec<OutputDeviceConfig>,
}

impl Default for OutputsConfig {
    fn default() -> Self {
        Self {
            universe_count: default_universe_count(),
            outputs: Vec::new(),
        }
    }
}

impl OutputsConfig {
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        let cfg: Self = serde_json::from_str(contents)
            .map_err(|e| format!("Failed to parse outputs config JSON: {}", e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.universe_count == 0 {
            return Err("outputs.universe_count must be at least 1".to_string());
        }
        let mut seen_ids = HashSet::new();
        for dev in &self.outputs {
            let id = dev.id().trim();
            if id.is_empty() {
                return Err("Output device id cannot be empty".to_string());
            }
            if !seen_ids.insert(id.to_ascii_lowercase()) {
                return Err(format!("Duplicate output device id '{}'", id));
            }
        }
        Ok(())
    }

    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if !path.exists() {
            info!(
                "Outputs config '{}' not found; starting with {} universes and no outputs",
                path.display(),
                default_universe_count()
            );
            return Ok(Self::default());
        }
        let contents = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read outputs config '{}': {}", path.display(), e))?;
        Self::from_json_str(&contents)
    }
}

/// Tagged output device configuration.
/// Future variants: `Sacn` (`G53`, E1.31) and `DmxSerial` (`G54`, Raspberry Pi direct DMX).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutputDeviceConfig {
    #[serde(rename = "artnet")]
    ArtNet(ArtNetConfig),
}

impl OutputDeviceConfig {
    pub fn id(&self) -> &str {
        match self {
            OutputDeviceConfig::ArtNet(cfg) => &cfg.id,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            OutputDeviceConfig::ArtNet(_) => "artnet",
        }
    }

    pub fn enabled(&self) -> bool {
        match self {
            OutputDeviceConfig::ArtNet(cfg) => cfg.enabled,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        match self {
            OutputDeviceConfig::ArtNet(cfg) => cfg.enabled = enabled,
        }
    }

    pub fn target_summary(&self) -> String {
        match self {
            OutputDeviceConfig::ArtNet(cfg) => cfg.target.clone(),
        }
    }

    pub fn route_summaries(&self) -> Vec<String> {
        match self {
            OutputDeviceConfig::ArtNet(cfg) => cfg
                .routes
                .iter()
                .map(|r| format!("u{}->{}", r.universe, r.port_address))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtNetConfig {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_artnet_port")]
    pub port: u16,
    pub target: String,
    #[serde(default = "default_artnet_fps")]
    pub fps: u16,
    #[serde(default)]
    pub routes: Vec<ArtNetRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtNetRoute {
    /// 1-based logical universe (`1..=universe_count`).
    pub universe: u16,
    /// 0-based Art-Net port address (`0..=32767`).
    pub port_address: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputStatus {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub enabled: bool,
    pub active: bool,
    pub target: String,
    pub routes: Vec<String>,
    pub last_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b085_outputs_config_parse_validation_and_missing_file() {
        let cfg = OutputsConfig::load_from_file("config/outputs.json").unwrap();
        assert_eq!(cfg.universe_count, 4);
        assert_eq!(cfg.outputs.len(), 1);
        assert_eq!(cfg.outputs[0].id(), "main_artnet");
        assert_eq!(cfg.outputs[0].kind(), "artnet");
        assert!(cfg.outputs[0].enabled());
        assert_eq!(
            cfg.outputs[0].route_summaries(),
            vec!["u1->0", "u2->1", "u3->2", "u4->3"]
        );

        let missing = std::env::temp_dir().join(format!(
            "svetd_b085_missing_outputs_{}.json",
            uuid::Uuid::new_v4()
        ));
        let default_cfg = OutputsConfig::load_from_file(&missing).unwrap();
        assert_eq!(default_cfg.universe_count, 4);
        assert!(default_cfg.outputs.is_empty());

        assert!(OutputsConfig::from_json_str(r#"{ "universe_count": 0, "outputs": [] }"#).is_err());
        assert!(OutputsConfig::from_json_str(
            r#"{ "outputs": [ { "id": "  ", "type": "artnet", "target": "127.0.0.1" } ] }"#
        )
        .is_err());
        assert!(OutputsConfig::from_json_str(
            r#"{ "outputs": [
                { "id": "a", "type": "artnet", "target": "127.0.0.1" },
                { "id": "A", "type": "artnet", "target": "127.0.0.2" }
            ] }"#
        )
        .is_err());
    }
}

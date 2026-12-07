use serde::Deserialize;
use config::{Config, ConfigError, Environment, File};
use crate::engine::fx::Easing;

#[derive(Debug, Deserialize, Clone)]
pub struct Settings {
    pub web: WebSettings,
    pub osc: OscSettings,
    pub store: StoreSettings,
    #[serde(default)]
    pub default: DefaultSettings,
    pub artnet: ArtnetSettings,
    pub midi: MidiSettings,
}

#[derive(Debug, Deserialize, Clone)]
pub struct WebSettings {
    pub bind_address: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct OscSettings {
    pub bind_address: String,
    pub port: u16,
}

#[derive(Debug, Deserialize, Clone)]
pub struct MidiSettings {
    pub device_name: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StoreSettings {
    pub patch: String,
    pub profiles_dir: String,
    pub cues: String,
    pub presets: String,
    pub groups: String,
    pub layout: String,
    pub effects: String,
    pub cue_lists: String,
    pub playbacks: String,
    pub executors: String,
}

/// Default time unit used for commands that don't specify either `s` or `b`, e.g. `f1@100/2`.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeUnit {
    #[default]
    Seconds,
    Beats,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct DefaultSettings {
    #[serde(default)]
    pub easing: Easing,
    /// Used for commands that don't specify either `s` or `b`, e.g. `f1@100/2`.
    #[serde(default)]
    pub time_unit: TimeUnit,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ArtnetSettings {
    pub target_ip: String,
    pub universe: u16,
}

impl Settings {
    pub fn new() -> Result<Self, ConfigError> {
        let s = Config::builder()
            // Start off by merging in the "default" configuration file if it exists
            .add_source(File::with_name("config/default").required(false))
            // Add in a local configuration file
            .add_source(File::with_name("config/local").required(false))
            // Add in settings from the environment (with a prefix of SVETD)
            // Eg.. `SVETD_WEB__BIND_ADDRESS=0.0.0.0:80` would set the `web.bind_address` key
            .add_source(Environment::with_prefix("SVETD").separator("__"))
            // Programmatically fallback to default settings if neither files nor env are present
            .set_default("web.bind_address", "0.0.0.0:8080")?
            .set_default("osc.bind_address", "127.0.0.1")?
            .set_default("osc.port", 8001)?
            .set_default("store.patch", "config/patch.json")?
            .set_default("store.profiles_dir", "profiles")?
            .set_default("store.cues", "config/cues.json")?
            .set_default("store.presets", "config/presets.json")?
            .set_default("store.groups", "config/groups.json")?
            .set_default("store.layout", "config/layout.json")?
            .set_default("store.effects", "config/effects.json")?
            .set_default("store.cue_lists", "config/cue_lists.json")?
            .set_default("store.playbacks", "config/playbacks.json")?
            .set_default("store.executors", "config/executors.json")?
            .set_default("default.easing", "Linear")?
            .set_default("default.time_unit", "seconds")?
            .set_default("artnet.target_ip", "2.0.0.1")?
            .set_default("artnet.universe", 0)?
            .set_default("midi.device_name", "MC-707")?
            .build()?;

        s.try_deserialize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_load() {
        let settings = Settings::new().expect("default settings should deserialize");
        assert_eq!(settings.store.patch, "config/patch.json");
        assert_eq!(settings.store.profiles_dir, "profiles");
        assert_eq!(settings.store.cue_lists, "config/cue_lists.json");
        assert_eq!(settings.default.easing, Easing::Linear);
        assert_eq!(settings.default.time_unit, TimeUnit::Seconds);
    }

    #[test]
    fn default_time_unit_parses_variants_and_rejects_invalid() {
        let build_with = |unit: &str| -> Result<Settings, ConfigError> {
            Config::builder()
                .set_default("web.bind_address", "0.0.0.0:8080")?
                .set_default("osc.bind_address", "127.0.0.1")?
                .set_default("osc.port", 8001)?
                .set_default("store.patch", "config/patch.json")?
                .set_default("store.profiles_dir", "profiles")?
                .set_default("store.cues", "config/cues.json")?
                .set_default("store.presets", "config/presets.json")?
                .set_default("store.groups", "config/groups.json")?
                .set_default("store.layout", "config/layout.json")?
                .set_default("store.effects", "config/effects.json")?
                .set_default("store.cue_lists", "config/cue_lists.json")?
                .set_default("store.playbacks", "config/playbacks.json")?
                .set_default("store.executors", "config/executors.json")?
                .set_default("default.easing", "Linear")?
                .set_default("default.time_unit", unit)?
                .set_default("artnet.target_ip", "2.0.0.1")?
                .set_default("artnet.universe", 0)?
                .set_default("midi.device_name", "MC-707")?
                .build()?
                .try_deserialize()
        };

        assert_eq!(
            build_with("seconds").unwrap().default.time_unit,
            TimeUnit::Seconds
        );
        assert_eq!(
            build_with("beats").unwrap().default.time_unit,
            TimeUnit::Beats
        );
        assert!(build_with("minutes").is_err());
    }
}

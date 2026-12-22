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
    pub config: String,
    pub surfaces_dir: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StoreSettings {
    pub patch: String,
    pub profiles_dir: String,
    pub cues: String,
    pub presets: String,
    pub groups: String,
    pub layouts: String,
    pub effects: String,
    pub cuelists: String,
    pub playbacks: String,
    pub executors: String,
    pub bindings: String,
}

/// Default time unit used for commands that don't specify either `s` or `b`, e.g. `f1@100/2`.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeUnit {
    #[default]
    Seconds,
    Beats,
}

fn default_255() -> u8 {
    255
}

#[derive(Debug, Deserialize, Clone)]
pub struct DefaultSettings {
    #[serde(default)]
    pub easing: Easing,
    /// Used for commands that don't specify either `s` or `b`, e.g. `f1@100/2`.
    #[serde(default)]
    pub time_unit: TimeUnit,
    #[serde(default = "default_255")]
    pub programmer_priority: u8,
    #[serde(default = "default_255")]
    pub blind_priority: u8,
}

impl Default for DefaultSettings {
    fn default() -> Self {
        Self {
            easing: Easing::default(),
            time_unit: TimeUnit::default(),
            programmer_priority: 255,
            blind_priority: 255,
        }
    }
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
            .set_default("store.patch", "config/show/patch.json")?
            .set_default("store.profiles_dir", "config/profiles")?
            .set_default("store.cues", "config/show/cues.json")?
            .set_default("store.presets", "config/show/presets.json")?
            .set_default("store.groups", "config/show/groups.json")?
            .set_default("store.layouts", "config/show/layouts.json")?
            .set_default("store.effects", "config/show/effects.json")?
            .set_default("store.cuelists", "config/show/cuelists.json")?
            .set_default("store.playbacks", "config/show/playbacks.json")?
            .set_default("store.executors", "config/show/executors.json")?
            .set_default("store.bindings", "config/show/bindings.json")?
            .set_default("default.easing", "Linear")?
            .set_default("default.time_unit", "seconds")?
            .set_default("default.programmer_priority", 255)?
            .set_default("default.blind_priority", 255)?
            .set_default("artnet.target_ip", "2.0.0.1")?
            .set_default("artnet.universe", 0)?
            .set_default("midi.config", "config/midi.json")?
            .set_default("midi.surfaces_dir", "config/surfaces")?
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
        assert_eq!(settings.store.patch, "config/show/patch.json");
        assert_eq!(settings.store.profiles_dir, "config/profiles");
        assert_eq!(settings.store.layouts, "config/show/layouts.json");
        assert_eq!(settings.store.cuelists, "config/show/cuelists.json");
        assert_eq!(settings.store.bindings, "config/show/bindings.json");
        assert_eq!(settings.default.easing, Easing::Linear);
        assert_eq!(settings.default.time_unit, TimeUnit::Seconds);
        assert_eq!(settings.default.programmer_priority, 255);
        assert_eq!(settings.default.blind_priority, 255);
        assert_eq!(settings.midi.config, "config/midi.json");
        assert_eq!(settings.midi.surfaces_dir, "config/surfaces");
        assert_eq!(DefaultSettings::default().programmer_priority, 255);
        assert_eq!(DefaultSettings::default().blind_priority, 255);
    }

    #[test]
    fn default_priorities_override_and_fallback() {
        let base = Config::builder()
            .set_default("web.bind_address", "0.0.0.0:8080")
            .unwrap()
            .set_default("osc.bind_address", "127.0.0.1")
            .unwrap()
            .set_default("osc.port", 8001)
            .unwrap()
            .set_default("store.patch", "config/show/patch.json")
            .unwrap()
            .set_default("store.profiles_dir", "config/profiles")
            .unwrap()
            .set_default("store.cues", "config/show/cues.json")
            .unwrap()
            .set_default("store.presets", "config/show/presets.json")
            .unwrap()
            .set_default("store.groups", "config/show/groups.json")
            .unwrap()
            .set_default("store.layouts", "config/show/layouts.json")
            .unwrap()
            .set_default("store.effects", "config/show/effects.json")
            .unwrap()
            .set_default("store.cuelists", "config/show/cuelists.json")
            .unwrap()
            .set_default("store.playbacks", "config/show/playbacks.json")
            .unwrap()
            .set_default("store.executors", "config/show/executors.json")
            .unwrap()
            .set_default("store.bindings", "config/show/bindings.json")
            .unwrap()
            .set_default("artnet.target_ip", "2.0.0.1")
            .unwrap()
            .set_default("artnet.universe", 0)
            .unwrap()
            .set_default("midi.config", "config/midi.json")
            .unwrap()
            .set_default("midi.surfaces_dir", "config/surfaces")
            .unwrap();

        let fallback: Settings = base.clone().build().unwrap().try_deserialize().unwrap();
        assert_eq!(fallback.default.programmer_priority, 255);
        assert_eq!(fallback.default.blind_priority, 255);

        let custom: Settings = base
            .set_default("default.programmer_priority", 60)
            .unwrap()
            .set_default("default.blind_priority", 70)
            .unwrap()
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        assert_eq!(custom.default.programmer_priority, 60);
        assert_eq!(custom.default.blind_priority, 70);
    }

    #[test]
    fn default_time_unit_parses_variants_and_rejects_invalid() {
        let build_with = |unit: &str| -> Result<Settings, ConfigError> {
            Config::builder()
                .set_default("web.bind_address", "0.0.0.0:8080")?
                .set_default("osc.bind_address", "127.0.0.1")?
                .set_default("osc.port", 8001)?
                .set_default("store.patch", "config/show/patch.json")?
                .set_default("store.profiles_dir", "config/profiles")?
                .set_default("store.cues", "config/show/cues.json")?
                .set_default("store.presets", "config/show/presets.json")?
                .set_default("store.groups", "config/show/groups.json")?
                .set_default("store.layouts", "config/show/layouts.json")?
                .set_default("store.effects", "config/show/effects.json")?
                .set_default("store.cuelists", "config/show/cuelists.json")?
                .set_default("store.playbacks", "config/show/playbacks.json")?
                .set_default("store.executors", "config/show/executors.json")?
            .set_default("store.bindings", "config/show/bindings.json")?
                .set_default("default.easing", "Linear")?
                .set_default("default.time_unit", unit)?
                .set_default("artnet.target_ip", "2.0.0.1")?
                .set_default("artnet.universe", 0)?
                .set_default("midi.config", "config/midi.json")?
            .set_default("midi.surfaces_dir", "config/surfaces")?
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

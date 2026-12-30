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
    pub outputs: OutputSettings,
    pub midi: MidiSettings,
}

#[derive(Debug, Deserialize, Clone)]
pub struct WebSettings {
    pub bind_address: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct OscSettings {
    pub config: String,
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
    pub globals: String,
}

/// Default time unit used for commands that don't specify either `s` or `b`, e.g. `f1@100/2`.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeUnit {
    #[default]
    Seconds,
    Beats,
}

/// Global beat quantization grid for live cue/cuelist/executor triggers (`G23`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum QuantizeGrid {
    #[default]
    Off,
    Beats(f32),
}

impl QuantizeGrid {
    pub fn parse_str(s: &str) -> Option<Self> {
        let t = s.trim().to_ascii_lowercase();
        match t.as_str() {
            "off" | "none" | "false" | "0" | "0b" => return Some(Self::Off),
            "true" => return Some(Self::Beats(1.0)),
            _ => {}
        }
        // Reject explicit seconds suffixes; quantization grids are strictly beat-based.
        if t.ends_with('s') {
            return None;
        }
        match crate::engine::fx::EffectDuration::parse_str_with_default(&t, TimeUnit::Beats)? {
            crate::engine::fx::EffectDuration::Beats(crate::engine::fx::ParamRef::Literal(b))
                if b.is_finite() && b >= 0.0 =>
            {
                if b == 0.0 {
                    Some(Self::Off)
                } else {
                    Some(Self::Beats(b))
                }
            }
            _ => None,
        }
    }

    pub fn from_beats_f32(v: f32) -> Option<Self> {
        if !v.is_finite() || v < 0.0 {
            None
        } else if v == 0.0 {
            Some(Self::Off)
        } else {
            Some(Self::Beats(v))
        }
    }

    pub fn to_beats_f32(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Beats(b) => b,
        }
    }

    pub fn as_cli_string(self) -> String {
        match self {
            Self::Off => "off".to_string(),
            Self::Beats(b) if (b - 0.5).abs() < 1e-5 => "1:2b".to_string(),
            Self::Beats(b) if (b - 0.25).abs() < 1e-5 => "1:4b".to_string(),
            Self::Beats(b) if b.fract().abs() < 1e-5 => format!("{}b", b.round() as i64),
            Self::Beats(b) => format!("{}b", b),
        }
    }
}

impl serde::Serialize for QuantizeGrid {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.as_cli_string())
    }
}

impl<'de> Deserialize<'de> for QuantizeGrid {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Bool(bool),
            Num(f32),
            Str(String),
        }

        match Helper::deserialize(deserializer)? {
            Helper::Bool(false) => Ok(Self::Off),
            Helper::Bool(true) => Ok(Self::Beats(1.0)),
            Helper::Num(n) => Self::from_beats_f32(n)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid quantize grid: {}", n))),
            Helper::Str(s) => Self::parse_str(&s)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid quantize grid: {}", s))),
        }
    }
}

fn default_200() -> u8 {
    200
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
    #[serde(default = "default_200")]
    pub gm_priority: u8,
    #[serde(default)]
    pub quantize: QuantizeGrid,
}

impl Default for DefaultSettings {
    fn default() -> Self {
        Self {
            easing: Easing::default(),
            time_unit: TimeUnit::default(),
            programmer_priority: 255,
            blind_priority: 255,
            gm_priority: 200,
            quantize: QuantizeGrid::Off,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct OutputSettings {
    pub config: String,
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
            .set_default("web.bind_address", "0.0.0.0:7838")?
            .set_default("osc.config", "config/osc.json")?
            .set_default("store.patch", "config/show/patch.json")?
            .set_default("store.profiles_dir", "config/profiles")?
            .set_default("store.cues", "config/show/cues.json")?
            .set_default("store.presets", "config/show/presets.json")?
            .set_default("store.groups", "config/show/groups.json")?
            .set_default("store.layouts", "config/show/layouts")?
            .set_default("store.effects", "config/show/effects.json")?
            .set_default("store.cuelists", "config/show/cuelists.json")?
            .set_default("store.playbacks", "config/show/playbacks.json")?
            .set_default("store.executors", "config/show/executors.json")?
            .set_default("store.bindings", "config/show/bindings.json")?
            .set_default("store.globals", "config/show/globals.json")?
            .set_default("default.easing", "Linear")?
            .set_default("default.time_unit", "seconds")?
            .set_default("default.programmer_priority", 255)?
            .set_default("default.blind_priority", 255)?
            .set_default("default.gm_priority", 200)?
            .set_default("default.quantize", "off")?
            .set_default("outputs.config", "config/outputs.json")?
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
        assert_eq!(settings.osc.config, "config/osc.json");
        assert_eq!(settings.store.patch, "config/show/patch.json");
        assert_eq!(settings.store.profiles_dir, "config/profiles");
        assert_eq!(settings.store.layouts, "config/show/layouts");
        assert_eq!(settings.store.cuelists, "config/show/cuelists.json");
        assert_eq!(settings.store.bindings, "config/show/bindings.json");
        assert_eq!(settings.store.globals, "config/show/globals.json");
        assert_eq!(settings.default.easing, Easing::Linear);
        assert_eq!(settings.default.time_unit, TimeUnit::Seconds);
        assert_eq!(settings.default.programmer_priority, 255);
        assert_eq!(settings.default.blind_priority, 255);
        assert_eq!(settings.default.gm_priority, 200);
        assert_eq!(settings.default.quantize, QuantizeGrid::Off);
        assert_eq!(settings.outputs.config, "config/outputs.json");
        assert_eq!(settings.midi.config, "config/midi.json");
        assert_eq!(settings.midi.surfaces_dir, "config/surfaces");
        assert_eq!(DefaultSettings::default().programmer_priority, 255);
        assert_eq!(DefaultSettings::default().blind_priority, 255);
        assert_eq!(DefaultSettings::default().gm_priority, 200);
    }

    #[test]
    fn default_priorities_override_and_fallback() {
        let base = Config::builder()
            .set_default("web.bind_address", "0.0.0.0:8080")
            .unwrap()
            .set_default("osc.config", "config/osc.json")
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
            .set_default("store.layouts", "config/show/layouts")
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
            .set_default("store.globals", "config/show/globals.json")
            .unwrap()
            .set_default("outputs.config", "config/outputs.json")
            .unwrap()
            .set_default("midi.config", "config/midi.json")
            .unwrap()
            .set_default("midi.surfaces_dir", "config/surfaces")
            .unwrap();

        let fallback: Settings = base.clone().build().unwrap().try_deserialize().unwrap();
        assert_eq!(fallback.default.programmer_priority, 255);
        assert_eq!(fallback.default.blind_priority, 255);
        assert_eq!(fallback.default.gm_priority, 200);

        let custom: Settings = base
            .set_default("default.programmer_priority", 60)
            .unwrap()
            .set_default("default.blind_priority", 70)
            .unwrap()
            .set_default("default.gm_priority", 255)
            .unwrap()
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        assert_eq!(custom.default.programmer_priority, 60);
        assert_eq!(custom.default.blind_priority, 70);
        assert_eq!(custom.default.gm_priority, 255);
    }

    #[test]
    fn default_time_unit_parses_variants_and_rejects_invalid() {
        let build_with = |unit: &str| -> Result<Settings, ConfigError> {
            Config::builder()
                .set_default("web.bind_address", "0.0.0.0:8080")?
                .set_default("osc.config", "config/osc.json")?
                .set_default("store.patch", "config/show/patch.json")?
                .set_default("store.profiles_dir", "config/profiles")?
                .set_default("store.cues", "config/show/cues.json")?
                .set_default("store.presets", "config/show/presets.json")?
                .set_default("store.groups", "config/show/groups.json")?
                .set_default("store.layouts", "config/show/layouts")?
                .set_default("store.effects", "config/show/effects.json")?
                .set_default("store.cuelists", "config/show/cuelists.json")?
                .set_default("store.playbacks", "config/show/playbacks.json")?
                .set_default("store.executors", "config/show/executors.json")?
            .set_default("store.bindings", "config/show/bindings.json")?
                .set_default("store.globals", "config/show/globals.json")?
                .set_default("default.easing", "Linear")?
                .set_default("default.time_unit", unit)?
                .set_default("outputs.config", "config/outputs.json")?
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

    #[test]
    fn quantize_grid_parsing_serde_and_override() {
        for (input, expected) in [
            ("off", QuantizeGrid::Off),
            ("0", QuantizeGrid::Off),
            ("0b", QuantizeGrid::Off),
            ("false", QuantizeGrid::Off),
            ("1:2b", QuantizeGrid::Beats(0.5)),
            ("1b", QuantizeGrid::Beats(1.0)),
            ("true", QuantizeGrid::Beats(1.0)),
            ("2b", QuantizeGrid::Beats(2.0)),
            ("4b", QuantizeGrid::Beats(4.0)),
        ] {
            assert_eq!(
                QuantizeGrid::parse_str(input),
                Some(expected),
                "parse_str({})",
                input
            );
        }
        for bad in ["2s", "-1", "-1b", "bogus", ""] {
            assert_eq!(QuantizeGrid::parse_str(bad), None, "expected None for {}", bad);
        }

        assert_eq!(serde_json::from_str::<QuantizeGrid>("false").unwrap(), QuantizeGrid::Off);
        assert_eq!(serde_json::from_str::<QuantizeGrid>("true").unwrap(), QuantizeGrid::Beats(1.0));
        assert_eq!(serde_json::from_str::<QuantizeGrid>("0").unwrap(), QuantizeGrid::Off);
        assert_eq!(serde_json::from_str::<QuantizeGrid>("4").unwrap(), QuantizeGrid::Beats(4.0));
        assert_eq!(
            serde_json::to_string(&QuantizeGrid::Beats(0.5)).unwrap(),
            "\"1:2b\""
        );
        assert_eq!(serde_json::to_string(&QuantizeGrid::Off).unwrap(), "\"off\"");

        let custom: Settings = Config::builder()
            .set_default("web.bind_address", "0.0.0.0:8080")
            .unwrap()
            .set_default("osc.config", "config/osc.json")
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
            .set_default("store.layouts", "config/show/layouts")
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
            .set_default("store.globals", "config/show/globals.json")
            .unwrap()
            .set_default("default.quantize", "2b")
            .unwrap()
            .set_default("outputs.config", "config/outputs.json")
            .unwrap()
            .set_default("midi.config", "config/midi.json")
            .unwrap()
            .set_default("midi.surfaces_dir", "config/surfaces")
            .unwrap()
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        assert_eq!(custom.default.quantize, QuantizeGrid::Beats(2.0));
    }
}

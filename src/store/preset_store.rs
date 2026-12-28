use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::HashMap;
use std::fs;

const COLOR_PARAM_ORDER: &[&str] = &[
    "Red",
    "Green",
    "Blue",
    "White",
    "Amber",
    "UV",
    "Warm_White",
    "Cold_White",
    "Cyan",
    "Lime",
    "Mint",
];

fn color_param_rank(name: &str) -> usize {
    COLOR_PARAM_ORDER
        .iter()
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or(usize::MAX)
}

struct OrderedParams<'a>(Vec<(&'a str, f32)>);

impl<'a> Serialize for OrderedParams<'a> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|&(k, v)| (k, v)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresetKind {
    Intensity,
    Color,
    Position,
    Beam,
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Preset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PresetKind>,
    pub params: HashMap<String, f32>,
}

impl Serialize for Preset {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut entries: Vec<(&str, f32)> =
            self.params.iter().map(|(k, &v)| (k.as_str(), v)).collect();
        if self.kind == Some(PresetKind::Color) {
            entries.sort_by(|(ka, _), (kb, _)| {
                color_param_rank(ka)
                    .cmp(&color_param_rank(kb))
                    .then_with(|| ka.to_lowercase().cmp(&kb.to_lowercase()))
                    .then_with(|| ka.cmp(kb))
            });
        } else {
            entries.sort_by(|(ka, _), (kb, _)| {
                ka.to_lowercase()
                    .cmp(&kb.to_lowercase())
                    .then_with(|| ka.cmp(kb))
            });
        }

        let field_count = if self.kind.is_some() { 2 } else { 1 };
        let mut st = serializer.serialize_struct("Preset", field_count)?;
        if let Some(ref kind) = self.kind {
            st.serialize_field("kind", kind)?;
        }
        st.serialize_field("params", &OrderedParams(entries))?;
        st.end()
    }
}

impl Preset {
    pub fn typed(kind: PresetKind, params: HashMap<String, f32>) -> Self {
        Self {
            kind: Some(kind),
            params,
        }
    }

    pub fn untyped(params: HashMap<String, f32>) -> Self {
        Self { kind: None, params }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PresetStore {
    presets: HashMap<String, Preset>,
    index: HashMap<String, String>,
}

impl Serialize for PresetStore {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.presets.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresetStore {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = HashMap::<String, Preset>::deserialize(deserializer)?;
        let mut store = Self::new();
        for (name, preset) in raw {
            let lower = name.to_lowercase();
            if let Some(existing) = store.index.get(&lower) {
                log::error!(
                    "Duplicate preset name differing only in case: '{}' and '{}'; keeping '{}'",
                    existing,
                    name,
                    existing
                );
                continue;
            }
            store.index.insert(lower, name.clone());
            store.presets.insert(name, preset);
        }
        Ok(store)
    }
}

impl PresetStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, name: impl Into<String>, preset: Preset) {
        let name = name.into();
        let lower = name.to_lowercase();
        if let Some(old_name) = self.index.insert(lower, name.clone()) {
            if old_name != name {
                self.presets.remove(&old_name);
            }
        }
        self.presets.insert(name, preset);
    }

    pub fn remove(&mut self, name: &str) -> Option<Preset> {
        let canonical = self.index.remove(&name.to_lowercase())?;
        self.presets.remove(&canonical)
    }

    pub fn get(&self, name: &str) -> Option<&Preset> {
        let canonical = self.index.get(&name.to_lowercase())?;
        self.presets.get(canonical)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Preset> {
        let canonical = self.index.get(&name.to_lowercase())?.clone();
        self.presets.get_mut(&canonical)
    }

    pub fn len(&self) -> usize {
        self.presets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.presets.is_empty()
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<PresetStore>(contents)
            .map_err(|e| format!("Failed to parse presets JSON: {}", e))
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize presets store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Self {
        match fs::read_to_string(path) {
            Ok(contents) => match Self::from_json_str(&contents) {
                Ok(store) => return store,
                Err(e) => {
                    log::error!("Could not parse presets file {}: {}", path, e);
                    return Self::new();
                }
            },
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                log::error!("Could not read presets file {}: {}", path, e);
                return Self::new();
            }
            Err(_) => {}
        }

        let mut store = Self::new();
        store.insert(
            "Red",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 100.0),
                    ("Green".to_string(), 0.0),
                    ("Blue".to_string(), 0.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        store.insert(
            "Green",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 0.0),
                    ("Green".to_string(), 100.0),
                    ("Blue".to_string(), 0.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        store.insert(
            "Blue",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 0.0),
                    ("Green".to_string(), 0.0),
                    ("Blue".to_string(), 100.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        store.insert(
            "Purple",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 50.0),
                    ("Green".to_string(), 0.0),
                    ("Blue".to_string(), 50.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        store.insert(
            "White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 100.0),
                    ("Green".to_string(), 100.0),
                    ("Blue".to_string(), 100.0),
                    ("White".to_string(), 100.0),
                ]),
            ),
        );

        store.insert(
            "Center",
            Preset::typed(
                PresetKind::Position,
                HashMap::from([("Pan".to_string(), 50.0), ("Tilt".to_string(), 50.0)]),
            ),
        );
        store.insert(
            "Up",
            Preset::typed(
                PresetKind::Position,
                HashMap::from([("Tilt".to_string(), 100.0)]),
            ),
        );
        store.insert(
            "Down",
            Preset::typed(
                PresetKind::Position,
                HashMap::from([("Tilt".to_string(), 0.0)]),
            ),
        );

        store.insert(
            "Wide",
            Preset::typed(
                PresetKind::Beam,
                HashMap::from([("Zoom".to_string(), 100.0)]),
            ),
        );
        store.insert(
            "Locate",
            Preset::untyped(HashMap::from([
                ("Dimmer".to_string(), 100.0),
                ("Red".to_string(), 100.0),
                ("Green".to_string(), 100.0),
                ("Blue".to_string(), 100.0),
                ("White".to_string(), 100.0),
            ])),
        );

        store.save_to_file(path);
        store
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "svetd_preset_test_{}_{}_{}.json",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn sample_store() -> PresetStore {
        let json = r#"{
            "Blue": { "kind": "Color", "params": { "Red": 0.0, "Green": 0.0, "Blue": 100.0 } },
            "Test": { "params": { "Dimmer": 100.0, "Iris": 50.0 } }
        }"#;
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn test_ps1_load_typed_and_untyped_presets() {
        let store = sample_store();
        let blue = store.get("Blue").unwrap();
        assert_eq!(blue.kind, Some(PresetKind::Color));
        assert_eq!(blue.params.get("Blue"), Some(&100.0));
        assert_eq!(blue.params.get("Red"), Some(&0.0));

        let test = store.get("Test").unwrap();
        assert_eq!(test.kind, None);
        assert_eq!(test.params.get("Dimmer"), Some(&100.0));
        assert_eq!(test.params.get("Iris"), Some(&50.0));
    }

    #[test]
    fn test_ps2_case_insensitive_lookup() {
        let store = sample_store();
        let expected = store.get("Blue").unwrap();
        assert_eq!(store.get("blue"), Some(expected));
        assert_eq!(store.get("BLUE"), Some(expected));
        assert_eq!(store.get("nope"), None);
    }

    #[test]
    fn test_ps3_case_collision_logs_and_keeps_one() {
        let json = r#"{
            "Red": { "kind": "Color", "params": { "Red": 100.0 } },
            "red": { "kind": "Color", "params": { "Red": 50.0 } }
        }"#;
        let store: PresetStore = serde_json::from_str(json).unwrap();
        assert_eq!(store.len(), 1);
        assert!(store.get("red").is_some());
    }

    #[test]
    fn test_ps4_invalid_json_or_old_format_does_not_overwrite_file() {
        let path = temp_path("ps4");
        let original = b"{ \"color\": { \"Red\": { \"Red\": 100.0 } } }";
        fs::write(&path, original).unwrap();

        let store = PresetStore::load_from_file(path.to_str().unwrap());
        assert!(store.is_empty());
        assert_eq!(fs::read(&path).unwrap(), original);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn test_ps5_missing_file_writes_defaults() {
        let path = temp_path("ps5");
        let _ = fs::remove_file(&path);

        let store = PresetStore::load_from_file(path.to_str().unwrap());
        assert!(store.get("Red").is_some());
        assert!(path.exists());

        let reloaded = PresetStore::load_from_file(path.to_str().unwrap());
        assert_eq!(reloaded, store);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn test_ps6_load_config_presets_json() {
        let raw = fs::read_to_string("config/show/presets.json")
            .expect("config/show/presets.json should be readable");
        let store = PresetStore::from_json_str(&raw)
            .expect("config/show/presets.json should parse cleanly");
        assert!(!store.is_empty());
        assert_eq!(store.get("Red").unwrap().kind, Some(PresetKind::Color));
        let locate = store.get("Locate").expect("Locate preset should exist");
        for param in ["Dimmer", "Red", "Green", "Blue", "White"] {
            assert!(
                locate.params.contains_key(param),
                "Locate preset missing '{}'",
                param
            );
        }
        for (name, preset) in store.presets.iter() {
            assert!(
                !preset.params.is_empty(),
                "preset '{}' must have at least one parameter",
                name
            );
        }
    }

    #[test]
    fn test_ps7_save_and_reload_round_trip() {
        let path = temp_path("ps7");
        let mut store = PresetStore::new();
        store.insert(
            "MyBlue",
            Preset::typed(PresetKind::Color, HashMap::from([("Blue".to_string(), 100.0)])),
        );
        store.insert(
            "TestMix",
            Preset::untyped(HashMap::from([("Dimmer".to_string(), 100.0)])),
        );
        store.save_to_file(path.to_str().unwrap());

        let raw = fs::read_to_string(&path).unwrap();
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(val.get("MyBlue").is_some());
        assert!(val["TestMix"].get("kind").is_none());

        let reloaded = PresetStore::load_from_file(path.to_str().unwrap());
        assert_eq!(reloaded, store);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn test_ps8_color_preset_param_serialization_order() {
        let mut params = HashMap::new();
        for (idx, name) in [
            "Violet",
            "Mint",
            "Lime",
            "Cyan",
            "Cold_White",
            "Warm_White",
            "UV",
            "Amber",
            "White",
            "Blue",
            "Green",
            "Red",
            "Indigo",
        ]
        .iter()
        .enumerate()
        {
            params.insert((*name).to_string(), idx as f32);
        }
        let color_preset = Preset::typed(PresetKind::Color, params);

        let json = serde_json::to_string(&color_preset).unwrap();
        let expected_order = [
            "Red",
            "Green",
            "Blue",
            "White",
            "Amber",
            "UV",
            "Warm_White",
            "Cold_White",
            "Cyan",
            "Lime",
            "Mint",
            "Indigo",
            "Violet",
        ];
        let mut last_pos = 0usize;
        for name in expected_order {
            let needle = format!("\"{}\":", name);
            let pos = json.find(&needle).unwrap_or_else(|| panic!("missing {}", name));
            assert!(
                pos >= last_pos,
                "Expected '{}' after previous key in {}",
                name,
                json
            );
            last_pos = pos;
        }

        // Case-insensitive match + store round-trip
        let ci_preset = Preset::typed(
            PresetKind::Color,
            HashMap::from([
                ("warm_white".to_string(), 10.0),
                ("uv".to_string(), 20.0),
                ("Red".to_string(), 30.0),
            ]),
        );
        let pos_preset = Preset::typed(
            PresetKind::Position,
            HashMap::from([("Tilt".to_string(), 50.0), ("Pan".to_string(), 50.0)]),
        );
        let untyped = Preset::untyped(HashMap::from([
            ("Dimmer".to_string(), 100.0),
            ("Alpha".to_string(), 25.0),
        ]));

        let path = temp_path("ps8");
        let mut store = PresetStore::new();
        store.insert("CustomColor", ci_preset);
        store.insert("Center", pos_preset);
        store.insert("Mix", untyped);
        store.save_to_file(path.to_str().unwrap());

        let saved = fs::read_to_string(&path).unwrap();
        let _ = fs::remove_file(&path);

        let p_red = saved.find("\"Red\":").unwrap();
        let p_uv = saved.find("\"uv\":").unwrap();
        let p_ww = saved.find("\"warm_white\":").unwrap();
        assert!(p_red < p_uv && p_uv < p_ww);

        let p_pan = saved.find("\"Pan\":").unwrap();
        let p_tilt = saved.find("\"Tilt\":").unwrap();
        assert!(p_pan < p_tilt);

        let v: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(v["Mix"].get("kind").is_none());
    }
}

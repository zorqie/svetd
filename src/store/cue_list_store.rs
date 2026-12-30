use crate::engine::command::TimingSpec;
use crate::engine::fx::EffectDuration;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct CueListStep {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "in", alias = "ease_in", alias = "fade_in")]
    pub ease_in: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "hold")]
    pub length: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "out", alias = "ease_out", alias = "fade_out")]
    pub ease_out: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_times: Option<bool>,
    pub cue: String,
}

impl CueListStep {
    pub fn timing_spec(&self) -> TimingSpec {
        TimingSpec {
            delay: None,
            ease_in: self.ease_in.clone(),
            hold: None, // Step `length` controls step auto-advance, not per-command hold
            ease_out: self.ease_out.clone(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum CueListStepConfig {
    Simple(String),
    Detailed(CueListStep),
}

impl CueListStepConfig {
    pub fn cue_id(&self) -> &str {
        match self {
            CueListStepConfig::Simple(c) => c,
            CueListStepConfig::Detailed(d) => &d.cue,
        }
    }

    pub fn length(&self) -> Option<EffectDuration> {
        match self {
            CueListStepConfig::Simple(_) => None, // D3: simple steps wait for `next`
            CueListStepConfig::Detailed(d) => d.length.clone(),
        }
    }

    pub fn timing_spec(&self) -> TimingSpec {
        match self {
            CueListStepConfig::Simple(_) => TimingSpec::default(),
            CueListStepConfig::Detailed(d) => d.timing_spec(),
        }
    }

    pub fn override_times(&self, list_override: bool) -> bool {
        match self {
            CueListStepConfig::Simple(_) => list_override,
            CueListStepConfig::Detailed(d) => d.override_times.unwrap_or(list_override),
        }
    }
}

fn default_true() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn default_priority() -> u8 {
    50
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CueList {
    pub name: String,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_true")]
    pub release_on_advance: bool,
    #[serde(default = "default_true", rename = "loop")]
    pub loop_list: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "in", alias = "ease_in", alias = "fade_in")]
    pub ease_in: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "out", alias = "ease_out", alias = "fade_out")]
    pub ease_out: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub override_times: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantize: Option<crate::settings::QuantizeGrid>,
    pub cues: Vec<CueListStepConfig>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct CueListStore {
    pub lists: HashMap<String, CueList>,
}

impl CueListStore {
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<Self>(contents)
            .map_err(|e| format!("Failed to parse cuelists JSON: {}", e))
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize cuelists store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Option<Self> {
        let contents = fs::read_to_string(path).ok()?;
        Self::from_json_str(&contents).ok()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }

    pub fn resolve_id_by_name(&self, query: &str) -> Option<String> {
        if self.lists.contains_key(query) {
            return Some(query.to_string());
        }
        for (id, list) in &self.lists {
            if crate::store::id::matches_entity_name(&list.name, query) {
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
    fn cue_list_override_times_serde_roundtrip() {
        let store = CueListStore::load_from_file("config/show/cuelists.json")
            .expect("config/show/cuelists.json should deserialize");
        assert!(!store.lists["1"].override_times);
        assert!(store.lists["2"].override_times);
        assert_eq!(store.lists["1"].priority, 50);

        let with_prio: CueList = serde_json::from_str(
            r#"{"name":"High","priority":80,"in":"2s","out":"3s","cues":["1"]}"#,
        )
        .unwrap();
        assert_eq!(with_prio.priority, 80);
        assert_eq!(with_prio.ease_in, Some(EffectDuration::seconds(2.0)));
        assert_eq!(with_prio.ease_out, Some(EffectDuration::seconds(3.0)));

        // Step inherits CueList.override_times when None, overrides when Some(false)
        assert!(store.lists["2"].cues[0].override_times(store.lists["2"].override_times));
        let explicit_false: CueListStepConfig =
            serde_json::from_str(r#"{"cue":"1","override_times":false}"#).unwrap();
        assert!(!explicit_false.override_times(true));

        let s1_json = serde_json::to_string(&store.lists["1"]).unwrap();
        assert!(!s1_json.contains("override_times"));

        let s2_json = serde_json::to_string(&store.lists["2"]).unwrap();
        assert!(s2_json.contains("\"override_times\":true"));
    }
}

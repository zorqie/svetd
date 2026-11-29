use crate::engine::command::TimingSpec;
use crate::engine::fx::EffectDuration;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct CueListStep {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "in", alias = "ease_in", alias = "fade_in")]
    pub ease_in: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "out", alias = "ease_out", alias = "fade_out")]
    pub ease_out: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub override_times: bool,
    pub cue: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl CueListStep {
    pub fn timing_spec(&self) -> TimingSpec {
        TimingSpec {
            delay: None,
            ease_in: self.ease_in.clone(),
            hold: None, // Step `hold` controls step auto-advance, not per-command hold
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

    pub fn hold_duration(&self) -> Option<EffectDuration> {
        match self {
            CueListStepConfig::Simple(_) => None, // D3: simple steps wait for `next`
            CueListStepConfig::Detailed(d) => d.hold.clone(),
        }
    }

    pub fn timing_spec(&self) -> TimingSpec {
        match self {
            CueListStepConfig::Simple(_) => TimingSpec::default(),
            CueListStepConfig::Detailed(d) => d.timing_spec(),
        }
    }

    pub fn override_times(&self) -> bool {
        match self {
            CueListStepConfig::Simple(_) => false,
            CueListStepConfig::Detailed(d) => d.override_times,
        }
    }

    pub fn ease_out(&self) -> Option<EffectDuration> {
        match self {
            CueListStepConfig::Simple(_) => None,
            CueListStepConfig::Detailed(d) => d.ease_out.clone(),
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CueList {
    pub name: String,
    #[serde(default = "default_true")]
    pub release_on_advance: bool,
    #[serde(default = "default_true", rename = "loop")]
    pub loop_list: bool,
    pub cues: Vec<CueListStepConfig>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct CueListStore {
    pub lists: HashMap<String, CueList>,
}

impl CueListStore {
    pub fn load_from_file(path: &str) -> Option<Self> {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(store) = serde_json::from_str::<Self>(&contents) {
                return Some(store);
            }
        }
        None
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}

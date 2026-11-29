use crate::engine::command::{Command, Hold, TimedCommand, TimingSpec};
use crate::engine::fx::EffectDuration;
use crate::input::parser::{ParserState, parse_command};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

fn deserialize_hold<'de, D>(deserializer: D) -> Result<Option<Hold>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<EffectDuration>::deserialize(deserializer)?;
    Ok(opt.map(Hold::For))
}

fn serialize_hold<S>(hold: &Option<Hold>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match hold {
        Some(Hold::For(d)) => d.serialize(serializer),
        _ => serializer.serialize_none(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub name: String,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "in", alias = "ease_in", alias = "fade_in")]
    pub ease_in: Option<EffectDuration>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_hold",
        serialize_with = "serialize_hold"
    )]
    pub hold: Option<Hold>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "out", alias = "ease_out", alias = "fade_out")]
    pub ease_out: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub override_times: bool,
    #[serde(default, alias = "raw_commands", skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// Interpreted at load time from `commands`. Never serialized.
    #[serde(default, skip_serializing)]
    pub parsed_commands: Vec<TimedCommand>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Cue {
    pub fn new(name: &str, parsed_commands: Vec<TimedCommand>) -> Self {
        Self {
            name: name.to_string(),
            priority: 50,
            ease_in: None,
            hold: None,
            ease_out: None,
            override_times: false,
            commands: Vec::new(),
            parsed_commands,
        }
    }

    pub fn new_untimed(name: &str, cmds: Vec<Command>) -> Self {
        Self::new(
            name,
            cmds.into_iter().map(TimedCommand::untimed).collect(),
        )
    }

    pub fn timing_spec(&self) -> TimingSpec {
        TimingSpec {
            delay: None,
            ease_in: self.ease_in.clone(),
            hold: self.hold.clone(),
            ease_out: self.ease_out.clone(),
        }
    }

    /// Re-parse `self.commands` into `self.parsed_commands`.
    pub fn parse_raw_commands(&mut self) {
        if !self.commands.is_empty() {
            self.parsed_commands.clear();
            let mut state = ParserState::default();
            for raw in &self.commands {
                let mut dummy_resolver = |p: &str, n: &str| format!("{}{}", p, n);
                if let Ok(Some(cmds)) = parse_command(raw, &mut state, &mut dummy_resolver) {
                    self.parsed_commands.extend(cmds);
                }
            }
        }
    }
}

fn default_priority() -> u8 {
    50
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CueStore {
    pub cues: HashMap<String, Cue>,
}

impl CueStore {
    pub fn new() -> Self {
        Self {
            cues: HashMap::new(),
        }
    }

    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(mut store) = serde_json::from_str::<CueStore>(&contents) {
                for cue in store.cues.values_mut() {
                    cue.parse_raw_commands();
                }
                // Re-save to normalize legacy `raw_commands` field into `commands`
                store.save_to_file(path);
                return store;
            } else {
                log::warn!("Could not parse cues file");
            }
        }

        Self::new()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn resolve_id_by_name(&self, name: &str) -> Option<String> {
        if self.cues.contains_key(name) {
            return Some(name.to_string());
        }
        let lower = name.to_lowercase();
        if self.cues.contains_key(&lower) {
            return Some(lower);
        }
        for (id, q) in &self.cues {
            if q.name.eq_ignore_ascii_case(name)
                || q.name.replace(' ', "_").eq_ignore_ascii_case(name)
            {
                return Some(id.clone());
            }
        }
        None
    }
}

use super::{effects::Effect, target::Target};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Duration {
    Time(f32),  // in seconds
    Tempo(f32), // in beats
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Numeric(f32),
    Semantic(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    SetLevel { target: Target, value: Value, },
    SetColor { target: Target, color: Value, },
    SetPosition { target: Target, pos: Value, },
    SetStrobe { target: Target, strobe: Value, },
    SetTempo { bpm: f32, },
    StartEffect { target: Target, effect: Effect, },
    StartFx { target: Target, fx: crate::engine::fx_graph::ParsedEffect, },
    StopEffect { target: Target, },
    IncludeCue { cue: String, },
    ExcludeCue { cue: String, },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CueOrId {
    Id(String),
    Cue(Cue),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SystemCommand {
    StartCueList { list: String, playback: Option<String> },
    StopCueList { list: String, playback: Option<String> },
    AddCue { workspace: String, cue: CueOrId, playback: Option<String> },
    RemoveCue { workspace: String, cue: String },
    ClearWorkspace { workspace: String },
    SaveProgrammer { name: String, id: Option<String> },
    SwapWorkspaces,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub name: String,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_commands: Vec<String>,
    /// Interpreted at load time from raw_commands. Never serialized.
    #[serde(default, skip_serializing)]
    pub commands: Vec<Command>,
}

impl Cue {
    pub fn new(name: &str, commands: Vec<Command>) -> Self {
        Self {
            name: name.to_string(),
            priority: 50,
            raw_commands: Vec::new(),
            commands,
        }
    }
}

fn default_priority() -> u8 {
    50
}

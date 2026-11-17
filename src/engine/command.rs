use crate::store::cue_store::Cue;

use super::target::Target;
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
    StartEffect { target: Target, spec: crate::engine::fx::EffectSpec, },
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
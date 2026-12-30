pub mod osc;
pub mod parser;
pub mod cli;
pub mod display;
pub mod web;
pub mod midi;

#[derive(Debug, Clone, PartialEq)]
pub enum InputTriggerSource {
    Osc,
    Midi,
    WebSocket(Option<String>),
    Cli,
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlaybackSyncAction {
    Level,
    Flash,
    Go,
    Stop,
    Pause,
    Next,
    Prev,
}

impl PlaybackSyncAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlaybackSyncAction::Level => "Level",
            PlaybackSyncAction::Flash => "Flash",
            PlaybackSyncAction::Go => "Go",
            PlaybackSyncAction::Stop => "Stop",
            PlaybackSyncAction::Pause => "Pause",
            PlaybackSyncAction::Next => "Next",
            PlaybackSyncAction::Prev => "Prev",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("level") {
            Some(Self::Level)
        } else if s.eq_ignore_ascii_case("flash") {
            Some(Self::Flash)
        } else if s.eq_ignore_ascii_case("go") {
            Some(Self::Go)
        } else if s.eq_ignore_ascii_case("stop") {
            Some(Self::Stop)
        } else if s.eq_ignore_ascii_case("pause") {
            Some(Self::Pause)
        } else if s.eq_ignore_ascii_case("next") {
            Some(Self::Next)
        } else if s.eq_ignore_ascii_case("prev") {
            Some(Self::Prev)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SyncTarget {
    Playback {
        id: String,
        action: PlaybackSyncAction,
    },
    Executor {
        id: String,
    },
    GlobalParam {
        name: String,
    },
}

impl SyncTarget {
    pub fn to_path(&self) -> String {
        match self {
            SyncTarget::Playback { id, action } => {
                let num = id
                    .strip_prefix("PB")
                    .or_else(|| id.strip_prefix("pb"))
                    .unwrap_or(id.as_str());
                format!("/PB/{}/{}", num, action.as_str())
            }
            SyncTarget::Executor { id } => format!("/Exec/{}", id),
            SyncTarget::GlobalParam { name } => format!("/Global/{}", name),
        }
    }

    pub fn from_path(path: &str) -> Option<Self> {
        let rest = path.strip_prefix('/')?;
        let parts: Vec<&str> = rest.split('/').collect();
        match parts.as_slice() {
            [head, n, act] if head.eq_ignore_ascii_case("PB") && !n.is_empty() => {
                let action = PlaybackSyncAction::parse(act)?;
                Some(SyncTarget::Playback {
                    id: n.to_string(),
                    action,
                })
            }
            [head, id] if head.eq_ignore_ascii_case("Exec") && !id.is_empty() => {
                Some(SyncTarget::Executor { id: id.to_string() })
            }
            [head, name] if head.eq_ignore_ascii_case("Global") && !name.is_empty() => {
                Some(SyncTarget::GlobalParam {
                    name: name.to_string(),
                })
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputCommand {
    SetLevel {
        target: String,
        value: f32, // Normalized 0.0..=1.0
        source: InputTriggerSource,
    },
    SetButton {
        target: String,
        pressed: bool,
        source: InputTriggerSource,
    },
    Direct {
        target: SyncTarget,
        value: f32,
        source: InputTriggerSource,
    },
    Grid {
        grid: crate::store::layout_store::LayoutCategory,
        page: usize,
        row: usize,
        col: usize,
        value: f32,
        source: InputTriggerSource,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncEvent {
    pub target: SyncTarget,
    pub value: f32,
    pub source: InputTriggerSource,
}

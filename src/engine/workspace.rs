use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use log::debug;

use crate::param::FloatParam;

use serde::{Serialize, Deserialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    Playback(u16),
    Executor(u16),
    CueList(String),
    Cue(String),
}

#[derive(Debug, Clone)]
pub struct SourceEntry {
    pub priority: u8,
    pub value: f32,
    pub timestamp: Instant,
}

pub struct ParameterState {
    param: Arc<FloatParam>,
    active_sources: HashMap<Origin, SourceEntry>,
}

impl ParameterState {
    pub fn new(param: Arc<FloatParam>) -> Self {
        Self {
            param,
            active_sources: HashMap::new(),
        }
    }

    pub fn set_source(&mut self, origin: Origin, priority: u8, value: f32) {
        self.active_sources.insert(
            origin,
            SourceEntry {
                priority,
                value,
                timestamp: Instant::now(),
            },
        );
        self.recalculate();
    }

    pub fn remove_source(&mut self, origin: &Origin) {
        if self.active_sources.remove(origin).is_some() {
            self.recalculate();
        }
    }

    pub fn clear(&mut self) {
        self.active_sources.clear();
        self.recalculate();
    }

    pub fn clear_live(&mut self) {
        self.active_sources.retain(|origin, _| match origin {
            Origin::Cue(id) => id == "programmer" || id == "blind",
            _ => false,
        });
        self.recalculate();
    }

    fn recalculate(&mut self) {
        // Find the winner: Highest priority first, then latest timestamp (LTP) for ties.
        let winner = self.active_sources.values().max_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then(a.timestamp.cmp(&b.timestamp))
        });

        if let Some(w) = winner {
            self.param.store(w.value);
        } else {
            // Fallback value when no sources are active.
            // Ideally, this should be the fixture's default value (e.g., Pan=50%, Dimmer=0%),
            // but for now, we drop to 0.0.
            self.param.store(0.0);
        }
    }
}

pub struct LiveWorkspace {
    param_states: HashMap<usize, ParameterState>,
}

impl LiveWorkspace {
    pub fn new() -> Self {
        Self {
            param_states: HashMap::new(),
        }
    }

    pub fn set_value(&mut self, param: &Arc<FloatParam>, origin: Origin, priority: u8, value: f32) {
        let key = Arc::as_ptr(param) as usize;
        let state = self
            .param_states
            .entry(key)
            .or_insert_with(|| ParameterState::new(param.clone()));
        state.set_source(origin, priority, value);
    }

    pub fn remove_origin(&mut self, origin: &Origin) {
        for state in self.param_states.values_mut() {
            state.remove_source(origin);
        }
    }

    pub fn clear_all(&mut self) {
        for state in self.param_states.values_mut() {
            state.clear();
        }
    }

    pub fn clear_live(&mut self) {
        for state in self.param_states.values_mut() {
            state.clear_live();
        }
    }
}

pub struct ProgrammerWorkspace {
    pub commands: Vec<crate::engine::command::Command>,
    pub raw_commands: Vec<String>,
}

impl ProgrammerWorkspace {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
            raw_commands: Vec::new(),
        }
    }

    pub fn remove_origin(&mut self, origin: &str) {
        let origin_string = origin.to_string();
        self.commands.retain(|c| {
            if let crate::engine::command::Command::IncludeCue { cue } = c {
                cue != &origin_string
            } else {
                true
            }
        });
    }

    pub fn clear(&mut self) {
        self.commands.clear();
        self.raw_commands.clear();
    }
}

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::param::FloatParam;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    Playback(u16),
    Executor(u16),
    CueList(String),
    Cue(String),
    Programmer, // The flattened output of the Programmer workspace into Live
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

    pub fn set_value(
        &mut self,
        param: &Arc<FloatParam>,
        origin: Origin,
        priority: u8,
        value: f32,
    ) {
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
}

pub struct ProgrammerWorkspace {
    // origin_tag (e.g. "CLI", "q_parent") -> Map of param pointer to value
    staged_values: HashMap<String, HashMap<usize, (Arc<FloatParam>, f32)>>,
    pub commands: Vec<crate::engine::command::Command>,
    pub raw_commands: Vec<String>,
}

impl ProgrammerWorkspace {
    pub fn new() -> Self {
        Self {
            staged_values: HashMap::new(),
            commands: Vec::new(),
            raw_commands: Vec::new(),
        }
    }

    pub fn add_values(
        &mut self,
        origin: &str,
        values: Vec<(Arc<FloatParam>, f32)>,
        live: &mut LiveWorkspace,
    ) {
        let origin_map = self
            .staged_values
            .entry(origin.to_string())
            .or_insert_with(HashMap::new);

        for (param, value) in values {
            let key = Arc::as_ptr(&param) as usize;
            origin_map.insert(key, (param, value));
        }

        self.flush_to_live(live);
    }

    pub fn remove_origin(&mut self, origin: &str, live: &mut LiveWorkspace) {
        if origin == "CLI" {
            // Cannot 'sub CLI', must use clear.
            return;
        }

        if self.staged_values.remove(origin).is_some() {
            self.flush_to_live(live);
        }
    }

    pub fn clear(&mut self, live: &mut LiveWorkspace) {
        self.staged_values.clear();
        self.commands.clear();
        self.raw_commands.clear();
        live.remove_origin(&Origin::Programmer);
    }

    fn flush_to_live(&self, live: &mut LiveWorkspace) {
        live.remove_origin(&Origin::Programmer);
        // Flatten the programmer to Live.
        // CLI wins over anything else.
        let mut flattened: HashMap<usize, (Arc<FloatParam>, f32)> = HashMap::new();

        // 1. Apply all included cues (LTP if conflicts, though we could just iterate arbitrarily since they shouldn't conflict heavily, or we track time).
        for (origin, map) in &self.staged_values {
            if origin == "CLI" {
                continue;
            }
            for (key, val) in map {
                flattened.insert(*key, val.clone());
            }
        }

        // 2. Apply CLI (Overrides included cues)
        if let Some(cli_map) = self.staged_values.get("CLI") {
            for (key, val) in cli_map {
                flattened.insert(*key, val.clone());
            }
        }

        // 3. Push to Live
        for (_, (param, value)) in flattened {
            live.set_value(&param, Origin::Programmer, 255, value);
        }
    }
}

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::engine::fx::ParamId;
use crate::engine::playback::{PlaybackManager, SequencePhase};
use crate::engine::workspace::{LiveWorkspace, Origin, SrcState};
use crate::input::display::CommandRow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LifecycleState {
    Inactive,
    Activating,
    Active,
    Releasing,
}

impl LifecycleState {
    fn rank(self) -> u8 {
        match self {
            LifecycleState::Inactive => 0,
            LifecycleState::Releasing => 1,
            LifecycleState::Active => 2,
            LifecycleState::Activating => 3,
        }
    }

    pub fn merge(self, other: Self) -> Self {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum EngineEvent {
    CueState {
        id: String,
        state: LifecycleState,
    },
    CueListState {
        id: String,
        state: LifecycleState,
        step: Option<usize>,
    },
    StepState {
        list: String,
        index: usize,
        cue: String,
        state: LifecycleState,
    },
    ProgrammerChanged {
        commands: Vec<String>,
        rows: Vec<CommandRow>,
    },
    ShowReloaded,
    Warn(String),
    Info(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProgrammerSnapshot {
    pub commands: Vec<String>,
    pub rows: Vec<CommandRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepSnapshot {
    pub cue: String,
    pub state: LifecycleState,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CueListSnapshot {
    pub state: LifecycleState,
    pub step: Option<usize>,
    pub steps: BTreeMap<usize, StepSnapshot>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EngineSnapshot {
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub cues: BTreeMap<String, LifecycleState>,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub cuelists: BTreeMap<String, CueListSnapshot>,
    pub pgm: ProgrammerSnapshot,
    pub quantize: crate::settings::QuantizeGrid,
}

#[derive(Debug, Clone)]
struct TrackedStep {
    cue_id: String,
    state: LifecycleState,
    params: HashSet<ParamId>,
}

#[derive(Debug, Clone)]
struct TrackedCueList {
    origin: Origin,
    state: LifecycleState,
    step: Option<usize>,
    steps: BTreeMap<usize, TrackedStep>,
}

#[derive(Debug, Default)]
pub struct LifecycleTracker {
    cue_states: BTreeMap<String, LifecycleState>,
    list_states: BTreeMap<String, TrackedCueList>,
    pgm: ProgrammerSnapshot,
    quantize: crate::settings::QuantizeGrid,
}

impl LifecycleTracker {
    pub fn set_quantize(&mut self, grid: crate::settings::QuantizeGrid) {
        self.quantize = grid;
    }
    pub fn on_step_triggered(
        &mut self,
        list_id: &str,
        step_index: usize,
        cue_id: &str,
        origin: Origin,
        new_params: &HashSet<ParamId>,
    ) {
        let entry = self
            .list_states
            .entry(list_id.to_string())
            .or_insert_with(|| TrackedCueList {
                origin: origin.clone(),
                state: LifecycleState::Inactive,
                step: None,
                steps: BTreeMap::new(),
            });
        entry.origin = origin;

        for (&idx, step) in &mut entry.steps {
            if idx != step_index {
                step.params.retain(|p| !new_params.contains(p));
            }
        }

        let prev_state = entry
            .steps
            .get(&step_index)
            .map(|s| s.state)
            .unwrap_or(LifecycleState::Inactive);
        entry.steps.insert(
            step_index,
            TrackedStep {
                cue_id: cue_id.to_string(),
                state: prev_state,
                params: new_params.clone(),
            },
        );
    }

    pub fn reconcile(
        &mut self,
        live_workspace: &LiveWorkspace,
        timed_effects: &[(Origin, Vec<ParamId>, LifecycleState)],
        playback_manager: &PlaybackManager,
    ) -> (Vec<EngineEvent>, bool) {
        let mut origin_states: HashMap<Origin, LifecycleState> = HashMap::new();
        let mut origin_param_states: HashMap<(Origin, ParamId), LifecycleState> = HashMap::new();

        for (&pid, ps) in &live_workspace.param_states {
            if ps.active_sources.len() <= 1 && ps.active_sources.contains_key(&Origin::Default) {
                continue;
            }
            for (orig, entry) in &ps.active_sources {
                if *orig == Origin::Default {
                    continue;
                }
                let ls = match entry.state {
                    SrcState::Activating => LifecycleState::Activating,
                    SrcState::Active => LifecycleState::Active,
                    SrcState::Releasing => LifecycleState::Releasing,
                };
                let root = orig.root();
                origin_states
                    .entry(root.clone())
                    .and_modify(|s| *s = s.merge(ls))
                    .or_insert(ls);
                origin_param_states
                    .entry((root.clone(), pid))
                    .and_modify(|s| *s = s.merge(ls))
                    .or_insert(ls);
            }
        }

        for (orig, pids, phase_state) in timed_effects {
            if *phase_state == LifecycleState::Inactive {
                continue;
            }
            let root = orig.root();
            origin_states
                .entry(root.clone())
                .and_modify(|s| *s = s.merge(*phase_state))
                .or_insert(*phase_state);
            for &pid in pids {
                origin_param_states
                    .entry((root.clone(), pid))
                    .and_modify(|s| *s = s.merge(*phase_state))
                    .or_insert(*phase_state);
            }
        }

        let mut events = Vec::new();

        // 1. Standalone Cues (excluding synthetic "pgm" and "blind" workspaces)
        let mut cue_ids: BTreeSet<String> = self.cue_states.keys().cloned().collect();
        for orig in origin_states.keys() {
            if let Origin::Cue(id) = orig {
                if id != "pgm" && id != "blind" {
                    cue_ids.insert(id.clone());
                }
            }
        }

        for id in cue_ids {
            let new_state = origin_states
                .get(&Origin::Cue(id.clone()))
                .copied()
                .unwrap_or(LifecycleState::Inactive);
            let old_state = self
                .cue_states
                .get(&id)
                .copied()
                .unwrap_or(LifecycleState::Inactive);
            if new_state != old_state {
                events.push(EngineEvent::CueState {
                    id: id.clone(),
                    state: new_state,
                });
                if new_state == LifecycleState::Inactive {
                    self.cue_states.remove(&id);
                } else {
                    self.cue_states.insert(id, new_state);
                }
            }
        }

        // 2. CueLists & Steps
        let list_ids: Vec<String> = self.list_states.keys().cloned().collect();
        let mut prune_lists = Vec::new();

        for list_id in list_ids {
            let list = self.list_states.get_mut(&list_id).unwrap();
            let active_entry = playback_manager.active_lists.get(&list_id);
            let is_running = active_entry.is_some();
            let active_step_idx = active_entry.map(|a| a.step_index);

            let mut step_updates: Vec<(usize, String, LifecycleState, bool)> =
                Vec::with_capacity(list.steps.len());

            for (&idx, step) in &list.steps {
                let mut agg = LifecycleState::Inactive;
                for &pid in &step.params {
                    if let Some(&st) = origin_param_states.get(&(list.origin.clone(), pid)) {
                        agg = agg.merge(st);
                    }
                }
                let new_step_state =
                    if step.params.is_empty() && is_running && active_step_idx == Some(idx) {
                        LifecycleState::Active
                    } else {
                        agg
                    };
                let changed = new_step_state != step.state;
                step_updates.push((idx, step.cue_id.clone(), new_step_state, changed));
            }

            let current_step_state = active_step_idx
                .and_then(|idx| {
                    step_updates
                        .iter()
                        .find(|(i, _, _, _)| *i == idx)
                        .map(|(_, _, st, _)| *st)
                })
                .unwrap_or(LifecycleState::Inactive);

            let (new_list_state, new_list_step) = if let Some(active) = active_entry {
                match active.seq_phase {
                    SequencePhase::Releasing => (LifecycleState::Releasing, None),
                    SequencePhase::Activating => {
                        let st = if list.state == LifecycleState::Active {
                            LifecycleState::Active
                        } else {
                            LifecycleState::Activating
                        };
                        (st, active_step_idx)
                    }
                    SequencePhase::Active => {
                        let st = if list.state != LifecycleState::Active
                            && current_step_state == LifecycleState::Activating
                        {
                            LifecycleState::Activating
                        } else {
                            LifecycleState::Active
                        };
                        (st, active_step_idx)
                    }
                }
            } else {
                let origin_state = origin_states
                    .get(&list.origin)
                    .copied()
                    .unwrap_or(LifecycleState::Inactive);
                let st = if origin_state != LifecycleState::Inactive {
                    LifecycleState::Releasing
                } else {
                    LifecycleState::Inactive
                };
                (st, None)
            };

            if is_running
                && active_entry.map(|a| a.seq_phase) == Some(SequencePhase::Releasing)
            {
                for (_, _, st, changed) in &mut step_updates {
                    if *st == LifecycleState::Active || *st == LifecycleState::Activating {
                        let prev_st = *st;
                        *st = LifecycleState::Releasing;
                        *changed = prev_st != LifecycleState::Releasing
                            || list
                                .steps
                                .iter()
                                .any(|(_, s)| s.state != LifecycleState::Releasing);
                    }
                }
            }

            if (new_list_state, new_list_step) != (list.state, list.step) {
                events.push(EngineEvent::CueListState {
                    id: list_id.clone(),
                    state: new_list_state,
                    step: new_list_step,
                });
                list.state = new_list_state;
                list.step = new_list_step;
            }

            for (idx, cue_id, new_step_state, changed) in step_updates {
                if changed {
                    events.push(EngineEvent::StepState {
                        list: list_id.clone(),
                        index: idx,
                        cue: cue_id,
                        state: new_step_state,
                    });
                }
                if new_step_state == LifecycleState::Inactive {
                    list.steps.remove(&idx);
                } else if let Some(s) = list.steps.get_mut(&idx) {
                    s.state = new_step_state;
                }
            }

            if !is_running
                && new_list_state == LifecycleState::Inactive
                && list.steps.is_empty()
            {
                prune_lists.push(list_id);
            }
        }

        for list_id in prune_lists {
            self.list_states.remove(&list_id);
        }

        let changed = !events.is_empty();
        (events, changed)
    }

    pub fn update_programmer(
        &mut self,
        commands: Vec<String>,
        rows: Vec<CommandRow>,
    ) -> Option<EngineEvent> {
        let next = ProgrammerSnapshot { commands, rows };
        if next != self.pgm {
            self.pgm = next.clone();
            Some(EngineEvent::ProgrammerChanged {
                commands: next.commands,
                rows: next.rows,
            })
        } else {
            None
        }
    }

    pub fn reset(&mut self) {
        self.cue_states.clear();
        self.list_states.clear();
        self.pgm = ProgrammerSnapshot::default();
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let mut cuelists = BTreeMap::new();
        for (id, list) in &self.list_states {
            let mut steps = BTreeMap::new();
            for (&idx, s) in &list.steps {
                steps.insert(
                    idx,
                    StepSnapshot {
                        cue: s.cue_id.clone(),
                        state: s.state,
                    },
                );
            }
            cuelists.insert(
                id.clone(),
                CueListSnapshot {
                    state: list.state,
                    step: list.step,
                    steps,
                },
            );
        }
        EngineSnapshot {
            cues: self.cue_states.clone(),
            cuelists,
            pgm: self.pgm.clone(),
            quantize: self.quantize,
        }
    }
}

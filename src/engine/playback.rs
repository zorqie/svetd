use crate::engine::command::{SystemCommand, TimingSpec};
use crate::engine::fx::{EffectDuration, ParamId, ParamRef};
use crate::engine::workspace::Origin;
use crate::store::cue_list_store::CueListStore;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ActiveCueList {
    pub list_name: String,
    pub step_index: usize,
    pub start_time: Instant,
    pub start_beat: f32,
    pub hold_duration: Option<EffectDuration>,
    pub playback_name: Option<String>,
    pub step_params: HashSet<ParamId>,
    pub step_ease_out: Option<EffectDuration>,
}

impl ActiveCueList {
    pub fn origin(&self) -> Origin {
        match &self.playback_name {
            Some(pb) => Origin::Playback(pb.clone()),
            None => Origin::CueList(self.list_name.clone()),
        }
    }
}

/// Action returned by `PlaybackManager` for `CommandProcessor` to execute synchronously.
#[derive(Debug, Clone)]
pub struct StepTrigger {
    pub list_name: String,
    pub step_index: usize,
    pub cue_id: String,
    pub origin: Origin,
    pub step_timing: TimingSpec,
    pub step_override_times: bool,
    pub prev_step_params: HashSet<ParamId>,
    pub prev_step_ease_out: Option<EffectDuration>,
    pub release_on_advance: bool,
}

pub struct PlaybackManager {
    pub active_lists: HashMap<String, ActiveCueList>,
    cue_list_store: Arc<RwLock<CueListStore>>,
}

impl PlaybackManager {
    pub fn new(cue_list_store: Arc<RwLock<CueListStore>>) -> Self {
        Self {
            active_lists: HashMap::new(),
            cue_list_store,
        }
    }

    pub fn is_running(&self, list_name: &str) -> bool {
        self.active_lists.contains_key(list_name)
    }

    /// Start `list_name` at step 0, or if already running (and `playback_name` is None), advance to next step (D4).
    pub fn start_or_advance(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        playback_name: Option<String>,
        cli_timing: &TimingSpec,
    ) -> Option<StepTrigger> {
        if self.active_lists.contains_key(list_name) && playback_name.is_none() {
            return self.next_step(list_name, now, current_beat, cli_timing);
        }
        self.trigger_step(list_name, 0, now, current_beat, playback_name, cli_timing)
    }

    pub fn next_step(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        cli_timing: &TimingSpec,
    ) -> Option<StepTrigger> {
        let active = self.active_lists.get(list_name)?.clone();
        let (len, loop_list) = {
            let store = self.cue_list_store.read().unwrap();
            let list = store.lists.get(list_name)?;
            (list.cues.len(), list.loop_list)
        };
        if len == 0 {
            return None;
        }
        let next_idx = if active.step_index + 1 >= len {
            if loop_list {
                0
            } else {
                return None;
            }
        } else {
            active.step_index + 1
        };
        self.trigger_step(
            list_name,
            next_idx,
            now,
            current_beat,
            active.playback_name,
            cli_timing,
        )
    }

    pub fn prev_step(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        cli_timing: &TimingSpec,
    ) -> Option<StepTrigger> {
        let active = self.active_lists.get(list_name)?.clone();
        let (len, loop_list) = {
            let store = self.cue_list_store.read().unwrap();
            let list = store.lists.get(list_name)?;
            (list.cues.len(), list.loop_list)
        };
        if len == 0 {
            return None;
        }
        let prev_idx = if active.step_index == 0 {
            if loop_list {
                len - 1
            } else {
                return None;
            }
        } else {
            active.step_index - 1
        };
        self.trigger_step(
            list_name,
            prev_idx,
            now,
            current_beat,
            active.playback_name,
            cli_timing,
        )
    }

    /// Stop `list_name` (or `"all"`) and return the origins that should be released.
    pub fn stop_list(&mut self, list_name: &str, playback_override: Option<String>) -> Vec<Origin> {
        if list_name == "all" {
            let origins = self.active_lists.values().map(|a| a.origin()).collect();
            self.active_lists.clear();
            origins
        } else if let Some(active) = self.active_lists.remove(list_name) {
            vec![active.origin()]
        } else {
            match playback_override {
                Some(pb) => vec![Origin::Playback(pb)],
                None => vec![Origin::CueList(list_name.to_string())],
            }
        }
    }

    pub fn record_step_params(&mut self, list_name: &str, params: HashSet<ParamId>) {
        if let Some(active) = self.active_lists.get_mut(list_name) {
            active.step_params = params;
        }
    }

    fn trigger_step(
        &mut self,
        list_name: &str,
        step_index: usize,
        now: Instant,
        current_beat: f32,
        playback_name: Option<String>,
        cli_timing: &TimingSpec,
    ) -> Option<StepTrigger> {
        let store = self.cue_list_store.read().unwrap();
        let list = store.lists.get(list_name)?;
        if step_index >= list.cues.len() {
            return None;
        }

        let step = &list.cues[step_index];
        let cue_id = step.cue_id().to_string();
        let mut step_timing = step.timing_spec().overridden(cli_timing);
        let hold_duration = match &cli_timing.hold {
            Some(crate::engine::command::Hold::For(d)) => Some(d.clone()),
            _ => step.hold_duration(),
        };
        // Step hold is for advancing the list, not per-command self-release
        step_timing.hold = None;

        let step_override_times = step.override_times();
        let release_on_advance = list.release_on_advance;
        let new_step_ease_out = step_timing.ease_out.clone();
        drop(store);

        let (prev_step_params, prev_step_ease_out, eff_playback) =
            if let Some(prev) = self.active_lists.get(list_name) {
                (
                    prev.step_params.clone(),
                    prev.step_ease_out.clone(),
                    playback_name.or_else(|| prev.playback_name.clone()),
                )
            } else {
                (HashSet::new(), None, playback_name)
            };

        let origin = match &eff_playback {
            Some(pb) => Origin::Playback(pb.clone()),
            None => Origin::CueList(list_name.to_string()),
        };

        self.active_lists.insert(
            list_name.to_string(),
            ActiveCueList {
                list_name: list_name.to_string(),
                step_index,
                start_time: now,
                start_beat: current_beat,
                hold_duration,
                playback_name: eff_playback,
                step_params: HashSet::new(),
                step_ease_out: new_step_ease_out,
            },
        );

        Some(StepTrigger {
            list_name: list_name.to_string(),
            step_index,
            cue_id,
            origin,
            step_timing,
            step_override_times,
            prev_step_params,
            prev_step_ease_out,
            release_on_advance,
        })
    }

    /// Check if any active cue lists have completed their step `hold_duration` at `(now, current_beat, bpm)`.
    pub fn collect_due_advances(
        &self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Vec<SystemCommand> {
        let mut cmds = Vec::new();
        for (name, active) in &self.active_lists {
            if let Some(dur) = &active.hold_duration {
                let is_done = match dur {
                    EffectDuration::Seconds(ParamRef::Literal(secs)) => {
                        now.checked_duration_since(active.start_time)
                            .unwrap_or_default()
                            .as_secs_f32()
                            >= *secs
                    }
                    EffectDuration::Beats(ParamRef::Literal(beats)) => {
                        let beat_elapsed = current_beat - active.start_beat;
                        if beat_elapsed >= *beats {
                            true
                        } else if bpm > 0.0 {
                            let secs = *beats * (60.0 / bpm);
                            now.checked_duration_since(active.start_time)
                                .unwrap_or_default()
                                .as_secs_f32()
                                >= secs
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if is_done {
                    cmds.push(SystemCommand::NextCueList {
                        list: name.clone(),
                        timing: TimingSpec::default(),
                    });
                }
            }
        }
        cmds
    }

    /// Earliest wall-clock deadline for any active step hold.
    pub fn next_deadline(&self, bpm: f32) -> Option<Instant> {
        self.active_lists
            .values()
            .filter_map(|active| {
                let dur = active.hold_duration.as_ref()?;
                let secs = match dur {
                    EffectDuration::Seconds(ParamRef::Literal(s)) => *s,
                    EffectDuration::Beats(ParamRef::Literal(b)) => {
                        if bpm > 0.0 {
                            *b * (60.0 / bpm)
                        } else {
                            *b
                        }
                    }
                    _ => return None,
                };
                Some(active.start_time + Duration::from_secs_f32(secs.max(0.0)))
            })
            .min()
    }
}

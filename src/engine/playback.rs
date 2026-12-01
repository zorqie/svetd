use crate::engine::command::TimingSpec;
use crate::engine::fx::{EffectDuration, ParamId, ParamRef};
use crate::engine::workspace::{Deadline, Origin};
use crate::store::cue_list_store::CueListStore;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
struct PendingStepTrigger {
    list_name: String,
    step_index: usize,
    playback_name: Option<String>,
    timing: TimingSpec,
    fire_at: Deadline,
}

#[derive(Debug, Clone)]
pub struct ActiveCueList {
    pub list_name: String,
    pub step_index: usize,
    pub start_time: Instant,
    pub start_beat: f32,
    pub length: Option<EffectDuration>,
    pub playback_name: Option<String>,
    pub step_params: HashSet<ParamId>,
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
    pub release_on_advance: bool,
}

pub struct PlaybackManager {
    pub active_lists: HashMap<String, ActiveCueList>,
    pending_triggers: Vec<PendingStepTrigger>,
    cue_list_store: Arc<RwLock<CueListStore>>,
}

impl PlaybackManager {
    pub fn new(cue_list_store: Arc<RwLock<CueListStore>>) -> Self {
        Self {
            active_lists: HashMap::new(),
            pending_triggers: Vec::new(),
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

    /// A13: Advance an auto-advancing step anchored to its exact scheduled time/beat (zero drift).
    pub fn advance_scheduled(
        &mut self,
        list_name: &str,
        sched_time: Instant,
        sched_beat: f32,
    ) -> Option<StepTrigger> {
        self.next_step(list_name, sched_time, sched_beat, &TimingSpec::default())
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
            self.pending_triggers.clear();
            let origins = self.active_lists.values().map(|a| a.origin()).collect();
            self.active_lists.clear();
            origins
        } else {
            self.pending_triggers.retain(|p| p.list_name != list_name);
            if let Some(active) = self.active_lists.remove(list_name) {
                vec![active.origin()]
            } else {
                match playback_override {
                    Some(pb) => vec![Origin::Playback(pb)],
                    None => vec![Origin::CueList(list_name.to_string())],
                }
            }
        }
    }

    pub fn record_step_params(&mut self, list_name: &str, params: HashSet<ParamId>) {
        if let Some(active) = self.active_lists.get_mut(list_name) {
            active.step_params = params;
        }
    }

    /// Pop and activate any delayed cue-list step triggers whose `delay` deadline has arrived.
    pub fn pop_due_pending(
        &mut self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Vec<(Instant, f32, StepTrigger)> {
        let mut due = Vec::new();
        let mut remaining = Vec::with_capacity(self.pending_triggers.len());
        for p in self.pending_triggers.drain(..) {
            if p.fire_at.is_due(now, current_beat) {
                due.push(p);
            } else {
                remaining.push(p);
            }
        }
        self.pending_triggers = remaining;
        if due.is_empty() {
            return Vec::new();
        }
        due.sort_by(|a, b| {
            a.fire_at
                .secs_from_now(now, current_beat, bpm)
                .total_cmp(&b.fire_at.secs_from_now(now, current_beat, bpm))
        });

        let mut out = Vec::with_capacity(due.len());
        for p in due {
            let (sched_time, sched_beat) = p.fire_at.to_instant_and_beat(now, current_beat, bpm);
            if let Some(trig) = self.trigger_step(
                &p.list_name,
                p.step_index,
                sched_time,
                sched_beat,
                p.playback_name,
                &p.timing,
            ) {
                out.push((sched_time, sched_beat, trig));
            }
        }
        out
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
        if let Some(ref d) = cli_timing.delay {
            if let Some(fire_at) = Deadline::from_duration(d, now, current_beat) {
                let mut delayed_timing = cli_timing.clone();
                delayed_timing.delay = None;
                self.pending_triggers.push(PendingStepTrigger {
                    list_name: list_name.to_string(),
                    step_index,
                    playback_name,
                    timing: delayed_timing,
                    fire_at,
                });
                return None;
            }
        }

        let store = self.cue_list_store.read().unwrap();
        let list = store.lists.get(list_name)?;
        if step_index >= list.cues.len() {
            return None;
        }

        let step = &list.cues[step_index];
        let cue_id = step.cue_id().to_string();
        let mut step_timing = step.timing_spec().overridden(cli_timing);
        let length = match &cli_timing.hold {
            Some(crate::engine::command::Hold::For(d)) => Some(d.clone()),
            _ => step.length(),
        };
        // Step length controls advancing the list, not per-command hold
        step_timing.hold = None;

        let step_override_times = step.override_times();
        let release_on_advance = list.release_on_advance;
        drop(store);

        let (prev_step_params, eff_playback) =
            if let Some(prev) = self.active_lists.get(list_name) {
                (
                    prev.step_params.clone(),
                    playback_name.or_else(|| prev.playback_name.clone()),
                )
            } else {
                (HashSet::new(), playback_name)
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
                length,
                playback_name: eff_playback,
                step_params: HashSet::new(),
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
            release_on_advance,
        })
    }

    /// A13: Collect active cue lists whose `length` is due at `(now, current_beat, bpm)`,
    /// returning `(list_name, scheduled_time, scheduled_beat)` for drift-free chaining.
    pub fn collect_due_advances(
        &self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Vec<(String, Instant, f32)> {
        let mut due = Vec::new();
        for (name, active) in &self.active_lists {
            if let Some(dur) = &active.length {
                match dur {
                    EffectDuration::Seconds(ParamRef::Literal(secs)) if *secs > 0.0 => {
                        let sched_time = active.start_time + Duration::from_secs_f32(*secs);
                        if now >= sched_time {
                            let overshoot = now.duration_since(sched_time).as_secs_f32();
                            let sched_beat = (current_beat - overshoot * (bpm / 60.0))
                                .max(active.start_beat);
                            due.push((name.clone(), sched_time, sched_beat));
                        }
                    }
                    EffectDuration::Beats(ParamRef::Literal(beats)) if *beats > 0.0 => {
                        let sched_beat = active.start_beat + *beats;
                        // Beat lengths advance on beat position only (never seconds fallback)
                        if current_beat >= sched_beat - 1e-5 {
                            let overshoot_beats = (current_beat - sched_beat).max(0.0);
                            let overshoot_secs = if bpm > 0.0 {
                                overshoot_beats * (60.0 / bpm)
                            } else {
                                0.0
                            };
                            let sched_time = now
                                .checked_sub(Duration::from_secs_f32(overshoot_secs))
                                .unwrap_or(now);
                            due.push((name.clone(), sched_time, sched_beat));
                        }
                    }
                    _ => {}
                }
            }
        }
        due
    }

    /// Earliest wall-clock wake-up deadline for any active step length, plus whether any beat step is pending.
    pub fn next_deadline(
        &self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> (Option<Instant>, bool) {
        let mut earliest: Option<Instant> = None;
        let mut has_beat = false;
        for active in self.active_lists.values() {
            let Some(dur) = &active.length else {
                continue;
            };
            let inst = match dur {
                EffectDuration::Seconds(ParamRef::Literal(s)) if *s > 0.0 => {
                    Some(active.start_time + Duration::from_secs_f32(*s))
                }
                EffectDuration::Beats(ParamRef::Literal(b)) if *b > 0.0 => {
                    has_beat = true;
                    if bpm > 0.0 {
                        let rem = ((active.start_beat + *b) - current_beat).max(0.0);
                        Some(now + Duration::from_secs_f32(rem * 60.0 / bpm))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(dl) = inst {
                earliest = Some(match earliest {
                    Some(e) => e.min(dl),
                    None => dl,
                });
            }
        }
        for p in &self.pending_triggers {
            has_beat |= p.fire_at.is_beat();
            if let Some(dl) = p.fire_at.wake_instant(now, current_beat, bpm) {
                earliest = Some(match earliest {
                    Some(e) => e.min(dl),
                    None => dl,
                });
            }
        }
        (earliest, has_beat)
    }
}

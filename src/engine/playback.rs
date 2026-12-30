use crate::engine::command::{Hold, TimingSpec};
use crate::engine::fx::{EffectDuration, ParamId, ParamRef};
use crate::engine::workspace::{Deadline, Origin};
use crate::store::cue_list_store::CueListStore;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequencePhase {
    Activating,
    Active,
    Releasing,
}

#[derive(Debug, Clone)]
struct PendingStepTrigger {
    list_name: String,
    step_index: usize,
    playback_name: Option<String>,
    origin_override: Option<Origin>,
    timing: TimingSpec,
    fire_at: Deadline,
    is_sequence_start: bool,
}

#[derive(Debug, Clone)]
pub struct ActiveCueList {
    pub list_name: String,
    pub step_index: usize,
    pub start_time: Instant,
    pub start_beat: f32,
    pub length: Option<EffectDuration>,
    pub playback_name: Option<String>,
    pub origin_override: Option<Origin>,
    pub step_params: HashSet<ParamId>,
    pub paused: bool,
    pub seq_phase: SequencePhase,
    pub seq_deadline: Option<Deadline>,
    pub seq_hold: Hold,
    pub seq_out: EffectDuration,
    pub stop_hold_deadline: Option<(Deadline, Option<EffectDuration>)>,
}

impl ActiveCueList {
    pub fn origin(&self) -> Origin {
        if let Some(ref orig) = self.origin_override {
            return orig.clone();
        }
        match &self.playback_name {
            Some(pb) => Origin::Playback(pb.clone()),
            None => Origin::CueList(self.list_name.clone()),
        }
    }
}

/// Step activation payload returned for `CommandProcessor`.
#[derive(Debug, Clone)]
pub struct StepTrigger {
    pub list_name: String,
    pub step_index: usize,
    pub cue_id: String,
    pub origin: Origin,
    pub list_priority: u8,
    pub step_timing: TimingSpec,
    pub step_override_times: bool,
    pub prev_step_params: HashSet<ParamId>,
    pub release_on_advance: bool,
}

/// Action returned by `PlaybackManager` for `CommandProcessor` to execute synchronously.
#[derive(Debug, Clone)]
pub enum SequenceAction {
    StartSequence {
        list_name: String,
        ease_in: EffectDuration,
        step_trigger: StepTrigger,
    },
    AdvanceStep(StepTrigger),
    BeginSequenceRelease {
        list_name: String,
        ease_out: EffectDuration,
    },
    FinishSequence {
        origin: Origin,
        release_timing: TimingSpec,
    },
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

    pub fn is_empty(&self) -> bool {
        self.active_lists.is_empty() && self.pending_triggers.is_empty()
    }

    pub fn clear(&mut self) {
        self.active_lists.clear();
        self.pending_triggers.clear();
    }

    pub fn is_running(&self, list_name: &str) -> bool {
        self.active_lists.contains_key(list_name)
    }

    /// Start `list_name` at step 0 (Level F sequence timing), unpause if paused (restarting
    /// current step's full `length`), or advance to next step if already running cleanly (D4 / Level E).
    pub fn start_or_advance(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        playback_name: Option<String>,
        cli_timing: &TimingSpec,
    ) -> Option<SequenceAction> {
        if let Some(active) = self.active_lists.get_mut(list_name) {
            if active.seq_phase != SequencePhase::Releasing {
                if active.paused {
                    active.paused = false;
                    active.start_time = now;
                    active.start_beat = current_beat;
                    return None;
                }
                return self.next_step(list_name, now, current_beat, cli_timing);
            }
        }
        self.start_sequence(list_name, now, current_beat, playback_name, cli_timing)
    }

    pub fn start_for_executor(
        &mut self,
        list_name: &str,
        exec_id: &str,
        now: Instant,
        current_beat: f32,
        cli_timing: &TimingSpec,
    ) -> Option<SequenceAction> {
        self.start_sequence_with_origin(
            list_name,
            now,
            current_beat,
            None,
            Some(Origin::Executor(exec_id.to_string())),
            cli_timing,
        )
    }

    pub fn lists_for_origin(&self, origin: &Origin) -> Vec<String> {
        self.active_lists
            .iter()
            .filter(|(_, a)| &a.origin() == origin)
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn stop_lists_for_origin(&mut self, origin: &Origin) {
        self.pending_triggers
            .retain(|p| p.origin_override.as_ref() != Some(origin));
        self.active_lists.retain(|_, a| &a.origin() != origin);
    }

    fn start_sequence(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        playback_name: Option<String>,
        cli_timing: &TimingSpec,
    ) -> Option<SequenceAction> {
        self.start_sequence_with_origin(list_name, now, current_beat, playback_name, None, cli_timing)
    }

    fn start_sequence_with_origin(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        playback_name: Option<String>,
        origin_override: Option<Origin>,
        cli_timing: &TimingSpec,
    ) -> Option<SequenceAction> {
        if let Some(ref d) = cli_timing.delay {
            if let Some(fire_at) = Deadline::from_duration(d, now, current_beat) {
                let mut delayed_timing = cli_timing.clone();
                delayed_timing.delay = None;
                self.pending_triggers.push(PendingStepTrigger {
                    list_name: list_name.to_string(),
                    step_index: 0,
                    playback_name,
                    origin_override,
                    timing: delayed_timing,
                    fire_at,
                    is_sequence_start: true,
                });
                return None;
            }
        }

        let (list_in, list_out) = {
            let store = self.cue_list_store.read().unwrap();
            let list = store.lists.get(list_name)?;
            if list.cues.is_empty() {
                return None;
            }
            (list.ease_in.clone(), list.ease_out.clone())
        };

        let seq_in = cli_timing
            .ease_in
            .clone()
            .or(list_in)
            .unwrap_or_else(EffectDuration::zero);
        let seq_hold = cli_timing.hold.clone().unwrap_or(Hold::UntilRelease);
        let seq_out = cli_timing
            .ease_out
            .clone()
            .or(list_out)
            .unwrap_or_else(EffectDuration::zero);

        let (seq_phase, seq_deadline) = if !seq_in.is_zero() {
            (
                SequencePhase::Activating,
                Deadline::from_duration(&seq_in, now, current_beat),
            )
        } else {
            match &seq_hold {
                Hold::UntilRelease => (SequencePhase::Active, None),
                Hold::For(h) if !h.is_zero() => (
                    SequencePhase::Active,
                    Deadline::from_duration(h, now, current_beat),
                ),
                Hold::For(_) => {
                    if !seq_out.is_zero() {
                        (
                            SequencePhase::Releasing,
                            Deadline::from_duration(&seq_out, now, current_beat),
                        )
                    } else {
                        return None;
                    }
                }
            }
        };

        // Step 0 uses its OWN stored timing (Level F `hold` never overrides step `length`).
        let SequenceAction::AdvanceStep(step_trigger) = self.trigger_step(
            list_name,
            0,
            now,
            current_beat,
            playback_name,
            origin_override,
            &TimingSpec::default(),
            true,
        )?
        else {
            return None;
        };

        if let Some(active) = self.active_lists.get_mut(list_name) {
            active.paused = false;
            active.seq_phase = seq_phase;
            active.seq_deadline = seq_deadline;
            active.seq_hold = seq_hold;
            active.seq_out = seq_out;
            active.stop_hold_deadline = None;
        }

        Some(SequenceAction::StartSequence {
            list_name: list_name.to_string(),
            ease_in: seq_in,
            step_trigger,
        })
    }

    pub fn pause_list(&mut self, list_name: &str) {
        if let Some(active) = self.active_lists.get_mut(list_name) {
            active.paused = true;
        }
    }

    pub fn next_step(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        cli_timing: &TimingSpec,
    ) -> Option<SequenceAction> {
        let active = self.active_lists.get(list_name)?.clone();
        let (len, loop_list) = {
            let store = self.cue_list_store.read().unwrap();
            let list = store.lists.get(list_name)?;
            (list.cues.len(), list.loop_list)
        };
        if len == 0 {
            return None;
        }
        if active.step_index + 1 >= len && !loop_list {
            let removed = self.active_lists.remove(list_name)?;
            return Some(SequenceAction::FinishSequence {
                origin: removed.origin(),
                release_timing: TimingSpec::default(),
            });
        }
        let next_idx = if active.step_index + 1 >= len {
            0
        } else {
            active.step_index + 1
        };
        self.trigger_step(
            list_name,
            next_idx,
            now,
            current_beat,
            active.playback_name,
            active.origin_override,
            cli_timing,
            false,
        )
    }

    /// A13: Advance an auto-advancing step anchored to its exact scheduled time/beat (zero drift).
    pub fn advance_scheduled(
        &mut self,
        list_name: &str,
        sched_time: Instant,
        sched_beat: f32,
    ) -> Option<SequenceAction> {
        self.next_step(list_name, sched_time, sched_beat, &TimingSpec::default())
    }

    pub fn prev_step(
        &mut self,
        list_name: &str,
        now: Instant,
        current_beat: f32,
        cli_timing: &TimingSpec,
    ) -> Option<SequenceAction> {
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
            active.origin_override,
            cli_timing,
            false,
        )
    }

    /// Stop `list_name` (or `"all"`) respecting `CueList.ease_out` / CLI release timing.
    pub fn stop_list_action(
        &mut self,
        list_name: &str,
        playback_override: Option<String>,
        timing: &TimingSpec,
        now: Instant,
        current_beat: f32,
    ) -> Vec<SequenceAction> {
        if list_name == "all" {
            self.pending_triggers.clear();
            let active_all: Vec<ActiveCueList> = self.active_lists.drain().map(|(_, a)| a).collect();
            return active_all
                .into_iter()
                .map(|a| SequenceAction::FinishSequence {
                    origin: a.origin(),
                    release_timing: timing.clone(),
                })
                .collect();
        }

        self.pending_triggers.retain(|p| p.list_name != list_name);

        let Some(active) = self.active_lists.get_mut(list_name) else {
            let origin = match playback_override {
                Some(pb) => Origin::Playback(pb),
                None => Origin::CueList(list_name.to_string()),
            };
            return vec![SequenceAction::FinishSequence {
                origin,
                release_timing: timing.clone(),
            }];
        };

        if let Some(Hold::For(h)) = &timing.hold {
            if !h.is_zero() {
                if let Some(dl) = Deadline::from_duration(h, now, current_beat) {
                    let eff_out = timing.ease_out.clone().or_else(|| {
                        if !active.seq_out.is_zero() {
                            Some(active.seq_out.clone())
                        } else {
                            None
                        }
                    });
                    active.stop_hold_deadline = Some((dl, eff_out));
                    return Vec::new();
                }
            }
        }

        let origin = active.origin();
        let seq_out = if let Some(ref d) = timing.ease_out {
            Some(d.clone())
        } else if !active.seq_out.is_zero() && active.seq_phase != SequencePhase::Releasing {
            Some(active.seq_out.clone())
        } else {
            None
        };

        match seq_out {
            Some(d) if d.is_zero() => {
                self.active_lists.remove(list_name);
                vec![SequenceAction::FinishSequence {
                    origin,
                    release_timing: timing.clone(),
                }]
            }
            Some(d) => {
                active.stop_hold_deadline = None;
                active.seq_phase = SequencePhase::Releasing;
                active.seq_deadline = Deadline::from_duration(&d, now, current_beat);
                vec![SequenceAction::BeginSequenceRelease {
                    list_name: list_name.to_string(),
                    ease_out: d,
                }]
            }
            None => {
                self.active_lists.remove(list_name);
                vec![SequenceAction::FinishSequence {
                    origin,
                    release_timing: timing.clone(),
                }]
            }
        }
    }

    pub fn record_step_params(&mut self, list_name: &str, params: HashSet<ParamId>) {
        if let Some(active) = self.active_lists.get_mut(list_name) {
            active.step_params = params;
        }
    }

    /// Pop and activate any delayed cue-list sequence or step triggers whose `delay` has arrived.
    pub fn pop_due_pending(
        &mut self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Vec<(Instant, f32, SequenceAction)> {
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
            let act = if p.is_sequence_start {
                self.start_sequence_with_origin(
                    &p.list_name,
                    sched_time,
                    sched_beat,
                    p.playback_name,
                    p.origin_override,
                    &p.timing,
                )
            } else {
                self.trigger_step(
                    &p.list_name,
                    p.step_index,
                    sched_time,
                    sched_beat,
                    p.playback_name,
                    p.origin_override,
                    &p.timing,
                    false,
                )
            };
            if let Some(a) = act {
                out.push((sched_time, sched_beat, a));
            }
        }
        out
    }

    /// Advance due sequence-level envelopes (`Activating -> Active -> Releasing -> Finish`) and `stop s/hold/out`.
    pub fn advance_sequences(
        &mut self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Vec<(Instant, f32, SequenceAction)> {
        let mut out = Vec::new();

        loop {
            enum DueSeqKind {
                StopHold,
                SeqPhase,
            }
            let mut best: Option<(String, Deadline, DueSeqKind)> = None;
            for (name, active) in &self.active_lists {
                if let Some((dl, _)) = active.stop_hold_deadline {
                    if dl.is_due(now, current_beat) {
                        let better = best.as_ref().map_or(true, |(_, bdl, _)| {
                            dl.secs_from_now(now, current_beat, bpm)
                                < bdl.secs_from_now(now, current_beat, bpm)
                        });
                        if better {
                            best = Some((name.clone(), dl, DueSeqKind::StopHold));
                        }
                    }
                }
                if let Some(dl) = active.seq_deadline {
                    if dl.is_due(now, current_beat) {
                        let better = best.as_ref().map_or(true, |(_, bdl, _)| {
                            dl.secs_from_now(now, current_beat, bpm)
                                < bdl.secs_from_now(now, current_beat, bpm)
                        });
                        if better {
                            best = Some((name.clone(), dl, DueSeqKind::SeqPhase));
                        }
                    }
                }
            }

            let Some((list_name, dl, kind)) = best else {
                break;
            };
            let (ev_now, ev_beat) = dl.to_instant_and_beat(now, current_beat, bpm);

            match kind {
                DueSeqKind::StopHold => {
                    let Some(active) = self.active_lists.get_mut(&list_name) else {
                        continue;
                    };
                    let (_, out_opt) = active.stop_hold_deadline.take().unwrap();
                    let origin = active.origin();
                    match out_opt {
                        Some(d) if !d.is_zero() => {
                            active.seq_phase = SequencePhase::Releasing;
                            active.seq_deadline = Deadline::from_duration(&d, ev_now, ev_beat);
                            out.push((
                                ev_now,
                                ev_beat,
                                SequenceAction::BeginSequenceRelease {
                                    list_name,
                                    ease_out: d,
                                },
                            ));
                        }
                        Some(zero) => {
                            self.active_lists.remove(&list_name);
                            out.push((
                                ev_now,
                                ev_beat,
                                SequenceAction::FinishSequence {
                                    origin,
                                    release_timing: TimingSpec {
                                        ease_out: Some(zero),
                                        ..Default::default()
                                    },
                                },
                            ));
                        }
                        None => {
                            self.active_lists.remove(&list_name);
                            out.push((
                                ev_now,
                                ev_beat,
                                SequenceAction::FinishSequence {
                                    origin,
                                    release_timing: TimingSpec::default(),
                                },
                            ));
                        }
                    }
                }
                DueSeqKind::SeqPhase => {
                    let Some(active) = self.active_lists.get_mut(&list_name) else {
                        continue;
                    };
                    match active.seq_phase {
                        SequencePhase::Activating => {
                            active.seq_deadline = None;
                            match active.seq_hold.clone() {
                                Hold::UntilRelease => {
                                    active.seq_phase = SequencePhase::Active;
                                }
                                Hold::For(h) if !h.is_zero() => {
                                    active.seq_phase = SequencePhase::Active;
                                    active.seq_deadline =
                                        Deadline::from_duration(&h, ev_now, ev_beat);
                                }
                                Hold::For(_) => {
                                    let seq_out = active.seq_out.clone();
                                    let origin = active.origin();
                                    if !seq_out.is_zero() {
                                        active.seq_phase = SequencePhase::Releasing;
                                        active.seq_deadline =
                                            Deadline::from_duration(&seq_out, ev_now, ev_beat);
                                        out.push((
                                            ev_now,
                                            ev_beat,
                                            SequenceAction::BeginSequenceRelease {
                                                list_name,
                                                ease_out: seq_out,
                                            },
                                        ));
                                    } else {
                                        self.active_lists.remove(&list_name);
                                        out.push((
                                            ev_now,
                                            ev_beat,
                                            SequenceAction::FinishSequence {
                                                origin,
                                                release_timing: TimingSpec {
                                                    ease_out: Some(EffectDuration::zero()),
                                                    ..Default::default()
                                                },
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                        SequencePhase::Active => {
                            let seq_out = active.seq_out.clone();
                            let origin = active.origin();
                            if !seq_out.is_zero() {
                                active.seq_phase = SequencePhase::Releasing;
                                active.seq_deadline =
                                    Deadline::from_duration(&seq_out, ev_now, ev_beat);
                                out.push((
                                    ev_now,
                                    ev_beat,
                                    SequenceAction::BeginSequenceRelease {
                                        list_name,
                                        ease_out: seq_out,
                                    },
                                ));
                            } else {
                                self.active_lists.remove(&list_name);
                                out.push((
                                    ev_now,
                                    ev_beat,
                                    SequenceAction::FinishSequence {
                                        origin,
                                        release_timing: TimingSpec {
                                            ease_out: Some(EffectDuration::zero()),
                                            ..Default::default()
                                        },
                                    },
                                ));
                            }
                        }
                        SequencePhase::Releasing => {
                            let removed = self.active_lists.remove(&list_name).unwrap();
                            out.push((
                                ev_now,
                                ev_beat,
                                SequenceAction::FinishSequence {
                                    origin: removed.origin(),
                                    release_timing: TimingSpec {
                                        ease_out: Some(EffectDuration::zero()),
                                        ..Default::default()
                                    },
                                },
                            ));
                        }
                    }
                }
            }
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger_step(
        &mut self,
        list_name: &str,
        step_index: usize,
        now: Instant,
        current_beat: f32,
        playback_name: Option<String>,
        origin_override: Option<Origin>,
        cli_timing: &TimingSpec,
        reset_seq_fields: bool,
    ) -> Option<SequenceAction> {
        if let Some(ref d) = cli_timing.delay {
            if let Some(fire_at) = Deadline::from_duration(d, now, current_beat) {
                let mut delayed_timing = cli_timing.clone();
                delayed_timing.delay = None;
                self.pending_triggers.push(PendingStepTrigger {
                    list_name: list_name.to_string(),
                    step_index,
                    playback_name,
                    origin_override,
                    timing: delayed_timing,
                    fire_at,
                    is_sequence_start: false,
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
            Some(Hold::For(d)) => Some(d.clone()),
            _ => step.length(),
        };
        // Step length controls advancing the list, not per-command hold
        step_timing.hold = None;

        let list_priority = list.priority;
        let step_override_times = step.override_times(list.override_times);
        let release_on_advance = list.release_on_advance;
        drop(store);

        let (
            prev_step_params,
            eff_playback,
            eff_override,
            paused,
            seq_phase,
            seq_deadline,
            seq_hold,
            seq_out,
            stop_hold_deadline,
        ) = if !reset_seq_fields {
            if let Some(prev) = self.active_lists.get(list_name) {
                (
                    prev.step_params.clone(),
                    playback_name.or_else(|| prev.playback_name.clone()),
                    origin_override.or_else(|| prev.origin_override.clone()),
                    prev.paused,
                    prev.seq_phase,
                    prev.seq_deadline,
                    prev.seq_hold.clone(),
                    prev.seq_out.clone(),
                    prev.stop_hold_deadline.clone(),
                )
            } else {
                (
                    HashSet::new(),
                    playback_name,
                    origin_override,
                    false,
                    SequencePhase::Active,
                    None,
                    Hold::UntilRelease,
                    EffectDuration::zero(),
                    None,
                )
            }
        } else {
            (
                HashSet::new(),
                playback_name,
                origin_override,
                false,
                SequencePhase::Active,
                None,
                Hold::UntilRelease,
                EffectDuration::zero(),
                None,
            )
        };

        let origin = if let Some(ref orig) = eff_override {
            orig.clone()
        } else {
            match &eff_playback {
                Some(pb) => Origin::Playback(pb.clone()),
                None => Origin::CueList(list_name.to_string()),
            }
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
                origin_override: eff_override,
                step_params: HashSet::new(),
                paused,
                seq_phase,
                seq_deadline,
                seq_hold,
                seq_out,
                stop_hold_deadline,
            },
        );

        Some(SequenceAction::AdvanceStep(StepTrigger {
            list_name: list_name.to_string(),
            step_index,
            cue_id,
            origin,
            list_priority,
            step_timing,
            step_override_times,
            prev_step_params,
            release_on_advance,
        }))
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
            if active.paused || active.seq_phase == SequencePhase::Releasing {
                continue;
            }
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

    /// Earliest wall-clock wake-up deadline for any active step length or sequence phase deadline,
    /// plus whether any beat deadline is pending.
    pub fn next_deadline(
        &self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> (Option<Instant>, bool) {
        let mut earliest: Option<Instant> = None;
        let mut has_beat = false;
        for active in self.active_lists.values() {
            if let Some(dl) = active.seq_deadline {
                has_beat |= dl.is_beat();
                if let Some(inst) = dl.wake_instant(now, current_beat, bpm) {
                    earliest = Some(match earliest {
                        Some(e) => e.min(inst),
                        None => inst,
                    });
                }
            }
            if let Some((dl, _)) = active.stop_hold_deadline {
                has_beat |= dl.is_beat();
                if let Some(inst) = dl.wake_instant(now, current_beat, bpm) {
                    earliest = Some(match earliest {
                        Some(e) => e.min(inst),
                        None => inst,
                    });
                }
            }
            if active.paused || active.seq_phase == SequencePhase::Releasing {
                continue;
            }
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

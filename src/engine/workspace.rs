use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::engine::command::{Envelope, Hold, TimedCommand, TimingSpec};
use crate::engine::fx::{Easing, EffectDuration, ParamId, ParamRegistry};
use crate::param::FloatParam;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    Default,
    Playback(String),
    Executor(String),
    CueList(String),
    Cue(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrcState {
    Delayed,
    Activating,
    Active,
    Releasing,
}

#[derive(Debug, Clone)]
pub struct SourceEntry {
    pub priority: u8,
    pub value: f32,
    pub seq: u64,
    pub state: SrcState,
    pub env: Envelope,
    pub deadline: Option<Instant>,
}

/// Visual transition emitted by `LiveWorkspace` when the winning value on a parameter changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub pid: ParamId,
    pub from: f32,
    pub to: f32,
    pub duration: EffectDuration,
    pub easing: Easing,
    pub owner: Origin,
}

pub struct ParameterState {
    pub param: Arc<FloatParam>,
    pub pid: ParamId,
    pub easeable: bool,
    pub active_sources: HashMap<Origin, SourceEntry>,
}

impl ParameterState {
    pub fn new(
        param: Arc<FloatParam>,
        pid: ParamId,
        easeable: bool,
        default_val: f32,
    ) -> Self {
        let mut active_sources = HashMap::new();
        active_sources.insert(
            Origin::Default,
            SourceEntry {
                priority: 0,
                value: default_val,
                seq: 0,
                state: SrcState::Active,
                env: Envelope::default(),
                deadline: None,
            },
        );
        param.store(default_val);
        Self {
            param,
            pid,
            easeable,
            active_sources,
        }
    }

    /// Find the winning source among `Activating` and `Active` entries:
    /// highest priority wins, then highest `seq` (LTP) for ties.
    pub fn current_winner(&self) -> (&Origin, &SourceEntry) {
        self.active_sources
            .iter()
            .filter(|(_, s)| matches!(s.state, SrcState::Activating | SrcState::Active))
            .max_by(|(_, a), (_, b)| a.priority.cmp(&b.priority).then(a.seq.cmp(&b.seq)))
            .expect("Origin::Default is always present and Active")
    }

    fn effective_easing(&self, requested: Easing) -> Easing {
        if self.easeable {
            requested
        } else {
            Easing::Step
        }
    }

    fn duration_to_std(dur: &EffectDuration, registry: &ParamRegistry, bpm: f32) -> Duration {
        let secs = dur.resolve_secs(registry, bpm).max(0.0);
        Duration::from_secs_f32(secs)
    }

    pub fn activate(
        &mut self,
        origin: Origin,
        priority: u8,
        value: f32,
        env: Envelope,
        seq: u64,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Option<Transition> {
        let prev_winner_val = self.current_winner().1.value;
        let from_val = self.param.load();

        let delay_dur = Self::duration_to_std(&env.delay, registry, bpm);
        let in_dur = Self::duration_to_std(&env.ease_in, registry, bpm);

        let (state, deadline) = if !delay_dur.is_zero() {
            (SrcState::Delayed, Some(now + delay_dur))
        } else if !in_dur.is_zero() {
            (SrcState::Activating, Some(now + in_dur))
        } else {
            let hold_deadline = match &env.hold {
                Hold::UntilRelease => None,
                Hold::For(h) => Some(now + Self::duration_to_std(h, registry, bpm)),
            };
            (SrcState::Active, hold_deadline)
        };

        self.active_sources.insert(
            origin.clone(),
            SourceEntry {
                priority,
                value,
                seq,
                state,
                env: env.clone(),
                deadline,
            },
        );

        // If any other source was Releasing and the new winner has priority >= its priority,
        // discard that Releasing source (Case A).
        let (win_origin, win_entry) = self.current_winner();
        let win_origin = win_origin.clone();
        let win_prio = win_entry.priority;
        let win_val = win_entry.value;

        self.active_sources.retain(|orig, src| {
            if src.state == SrcState::Releasing && orig != &origin && win_prio >= src.priority {
                false
            } else {
                true
            }
        });

        if state == SrcState::Delayed {
            return None;
        }

        // Did `origin` become the winner?
        if win_origin == origin {
            if !self.easeable && !in_dur.is_zero() {
                // Non-easeable param snaps to target immediately on start of Activating
                self.param.store(win_val);
                return Some(Transition {
                    pid: self.pid,
                    from: win_val,
                    to: win_val,
                    duration: EffectDuration::zero(),
                    easing: Easing::Step,
                    owner: origin,
                });
            }

            self.param.store(win_val);
            let dur = if in_dur.is_zero() {
                EffectDuration::zero()
            } else {
                env.ease_in
            };
            Some(Transition {
                pid: self.pid,
                from: from_val,
                to: win_val,
                duration: dur,
                easing: self.effective_easing(env.easing),
                owner: origin,
            })
        } else if (win_val - prev_winner_val).abs() > f32::EPSILON {
            self.param.store(win_val);
            None
        } else {
            None
        }
    }

    pub fn release(
        &mut self,
        origin: &Origin,
        release_override: &TimingSpec,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Option<Transition> {
        if origin == &Origin::Default {
            return None;
        }
        if !self.active_sources.contains_key(origin) {
            return None;
        }

        // If `release_override.hold` is Some(Hold::For(d)), delay the release by setting
        // the source to Active with deadline = now + d (and applying any ease_out override).
        if let Some(Hold::For(ref hold_dur)) = release_override.hold {
            let hold_std = Self::duration_to_std(hold_dur, registry, bpm);
            if !hold_std.is_zero() {
                if let Some(src) = self.active_sources.get_mut(origin) {
                    if let Some(ref out_ov) = release_override.ease_out {
                        src.env.ease_out = out_ov.clone();
                    }
                    src.state = SrcState::Active;
                    src.deadline = Some(now + hold_std);
                }
                return None;
            }
        }

        self.begin_release(origin, release_override.ease_out.clone(), now, registry, bpm)
    }

    fn begin_release(
        &mut self,
        origin: &Origin,
        out_override: Option<EffectDuration>,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Option<Transition> {
        let was_winner = self.current_winner().0 == origin;
        let from_val = self.param.load();

        let src = self.active_sources.get(origin)?.clone();

        // If it was still Delayed and never even activated, just remove it
        if src.state == SrcState::Delayed {
            self.active_sources.remove(origin);
            return None;
        }

        let out_eff = out_override.unwrap_or_else(|| src.env.ease_out.clone());
        let out_std = Self::duration_to_std(&out_eff, registry, bpm);

        // Remove or mark Releasing so we can inspect the remaining winner
        self.active_sources.remove(origin);
        let (_, next_winner) = self.current_winner();
        let next_prio = next_winner.priority;
        let next_val = next_winner.value;

        // Case A: another active source has priority >= ours (or we weren't the winner) -> silent release
        if !was_winner || next_prio >= src.priority || out_std.is_zero() {
            self.param.store(next_val);
            return if was_winner {
                Some(Transition {
                    pid: self.pid,
                    from: next_val,
                    to: next_val,
                    duration: EffectDuration::zero(),
                    easing: Easing::Step,
                    owner: origin.clone(),
                })
            } else {
                None
            };
        }

        if !self.easeable {
            // Non-easeable parameter with ease_out > 0:
            // Snap out of the value (wait or snap immediately per Step easing).
            // "If we have f1@red/2s/3s/4s/5s it should snap to red after 2s, hold for ease_in + hold, snap out of red after"
            self.param.store(next_val);
            return Some(Transition {
                pid: self.pid,
                from: next_val,
                to: next_val,
                duration: EffectDuration::zero(),
                easing: Easing::Step,
                owner: origin.clone(),
            });
        }

        // Case B / C: ease out from current output toward `next_val` over `out_eff`
        self.param.store(next_val);
        self.active_sources.insert(
            origin.clone(),
            SourceEntry {
                priority: src.priority,
                value: src.value,
                seq: src.seq,
                state: SrcState::Releasing,
                env: Envelope {
                    ease_out: out_eff.clone(),
                    ..src.env
                },
                deadline: Some(now + out_std),
            },
        );

        Some(Transition {
            pid: self.pid,
            from: from_val,
            to: next_val,
            duration: out_eff,
            easing: self.effective_easing(src.env.easing),
            owner: origin.clone(),
        })
    }

    pub fn advance(
        &mut self,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Vec<Transition> {
        let mut transitions = Vec::new();

        // Loop until no deadline on this parameter is <= now (handles 0s chained state transitions)
        loop {
            let due_origin = self
                .active_sources
                .iter()
                .find_map(|(orig, src)| match src.deadline {
                    Some(dl) if dl <= now => Some((orig.clone(), src.state, dl)),
                    _ => None,
                });

            let Some((orig, state, dl)) = due_origin else {
                break;
            };

            match state {
                SrcState::Delayed => {
                    let from_val = self.param.load();
                    let src = self.active_sources.get(&orig).unwrap().clone();
                    let in_dur = Self::duration_to_std(&src.env.ease_in, registry, bpm);

                    let (new_state, new_dl) = if !in_dur.is_zero() {
                        (SrcState::Activating, Some(dl + in_dur))
                    } else {
                        let hold_dl = match &src.env.hold {
                            Hold::UntilRelease => None,
                            Hold::For(h) => Some(dl + Self::duration_to_std(h, registry, bpm)),
                        };
                        (SrcState::Active, hold_dl)
                    };

                    if let Some(entry) = self.active_sources.get_mut(&orig) {
                        entry.state = new_state;
                        entry.deadline = new_dl;
                    }

                    let (win_orig, win_entry) = self.current_winner();
                    let win_orig = win_orig.clone();
                    let win_val = win_entry.value;

                    if win_orig == orig {
                        self.param.store(win_val);
                        let dur = if in_dur.is_zero() || !self.easeable {
                            EffectDuration::zero()
                        } else {
                            src.env.ease_in.clone()
                        };
                        transitions.push(Transition {
                            pid: self.pid,
                            from: from_val,
                            to: win_val,
                            duration: dur,
                            easing: self.effective_easing(src.env.easing),
                            owner: orig,
                        });
                    }
                }
                SrcState::Activating => {
                    let src = self.active_sources.get(&orig).unwrap().clone();
                    let hold_dl = match &src.env.hold {
                        Hold::UntilRelease => None,
                        Hold::For(h) => Some(dl + Self::duration_to_std(h, registry, bpm)),
                    };
                    if let Some(entry) = self.active_sources.get_mut(&orig) {
                        entry.state = SrcState::Active;
                        entry.deadline = hold_dl;
                    }
                }
                SrcState::Active => {
                    // Hold expired -> transition to Releasing
                    if let Some(tr) = self.begin_release(&orig, None, dl, registry, bpm) {
                        transitions.push(tr);
                    }
                }
                SrcState::Releasing => {
                    self.active_sources.remove(&orig);
                }
            }
        }

        transitions
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.active_sources
            .values()
            .filter_map(|s| s.deadline)
            .min()
    }
}

pub struct LiveWorkspace {
    pub param_states: HashMap<ParamId, ParameterState>,
    next_seq: u64,
}

impl LiveWorkspace {
    pub fn new() -> Self {
        Self {
            param_states: HashMap::new(),
            next_seq: 1,
        }
    }

    /// Seed a parameter in `LiveWorkspace` with its `Origin::Default` value and easeability.
    pub fn register_param(
        &mut self,
        pid: ParamId,
        param: Arc<FloatParam>,
        easeable: bool,
        default_val: f32,
    ) {
        self.param_states
            .insert(pid, ParameterState::new(param, pid, easeable, default_val));
    }

    pub fn activate(
        &mut self,
        pid: ParamId,
        param: &Arc<FloatParam>,
        origin: Origin,
        priority: u8,
        value: f32,
        env: Envelope,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Option<Transition> {
        let seq = self.next_seq;
        self.next_seq += 1;
        let state = self
            .param_states
            .entry(pid)
            .or_insert_with(|| ParameterState::new(param.clone(), pid, true, 0.0));
        state.activate(origin, priority, value, env, seq, now, registry, bpm)
    }

    /// Release `origin` across either a specific set of `ParamId`s (`Some(pids)`) or all parameters (`None`).
    pub fn release_origin(
        &mut self,
        origin: &Origin,
        only_params: Option<&HashSet<ParamId>>,
        release_override: &TimingSpec,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Vec<Transition> {
        let mut transitions = Vec::new();
        for (pid, state) in &mut self.param_states {
            if let Some(filter) = only_params {
                if !filter.contains(pid) {
                    continue;
                }
            }
            if let Some(tr) = state.release(origin, release_override, now, registry, bpm) {
                transitions.push(tr);
            }
        }
        transitions
    }

    /// Release all live origins (everything except `Default`, `Cue("pgm")`, `Cue("blind")`).
    pub fn release_live(
        &mut self,
        release_override: &TimingSpec,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Vec<Transition> {
        let mut origins = HashSet::new();
        for state in self.param_states.values() {
            for orig in state.active_sources.keys() {
                let keep = match orig {
                    Origin::Default => true,
                    Origin::Cue(id) => id == "pgm" || id == "blind",
                    _ => false,
                };
                if !keep {
                    origins.insert(orig.clone());
                }
            }
        }
        let mut transitions = Vec::new();
        for orig in origins {
            transitions.extend(self.release_origin(&orig, None, release_override, now, registry, bpm));
        }
        transitions
    }

    /// Release everything except `Origin::Default`.
    pub fn release_all(
        &mut self,
        release_override: &TimingSpec,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Vec<Transition> {
        let mut origins = HashSet::new();
        for state in self.param_states.values() {
            for orig in state.active_sources.keys() {
                if orig != &Origin::Default {
                    origins.insert(orig.clone());
                }
            }
        }
        let mut transitions = Vec::new();
        for orig in origins {
            transitions.extend(self.release_origin(&orig, None, release_override, now, registry, bpm));
        }
        transitions
    }

    /// Advance all due deadlines across all parameters at `now`.
    pub fn advance(
        &mut self,
        now: Instant,
        registry: &ParamRegistry,
        bpm: f32,
    ) -> Vec<Transition> {
        let mut transitions = Vec::new();
        for state in self.param_states.values_mut() {
            transitions.extend(state.advance(now, registry, bpm));
        }
        transitions
    }

    /// Earliest upcoming deadline across all parameters.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.param_states
            .values()
            .filter_map(|s| s.next_deadline())
            .min()
    }
}

pub struct ProgrammerWorkspace {
    pub commands: Vec<TimedCommand>,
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
        self.commands.retain(|tc| {
            if let crate::engine::command::Command::IncludeCue { cue } = &tc.cmd {
                !cue.eq_ignore_ascii_case(&origin_string)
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

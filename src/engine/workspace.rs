use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::engine::command::{Envelope, Hold, TimedCommand, TimingSpec};
use crate::engine::fx::{Easing, EffectDuration, ParamId, ParamRef};
use crate::param::FloatParam;
use crate::store::cue_store::CueStore;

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
    Activating,
    Active,
    Releasing,
}

/// Deadline in either wall-clock time (`Seconds`) or musical beat position (`Beats`).
/// N2: Beat deadlines follow the live global tempo instead of being frozen in seconds at schedule time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Deadline {
    AtTime(Instant),
    AtBeat(f32),
}

impl Deadline {
    pub fn from_duration(
        dur: &EffectDuration,
        now: Instant,
        current_beat: f32,
    ) -> Option<Deadline> {
        match dur {
            EffectDuration::Seconds(ParamRef::Literal(s)) if *s > 0.0 => {
                Some(Deadline::AtTime(now + Duration::from_secs_f32(*s)))
            }
            EffectDuration::Beats(ParamRef::Literal(b)) if *b > 0.0 => {
                Some(Deadline::AtBeat(current_beat + *b))
            }
            _ => None,
        }
    }

    /// Chain a subsequent phase duration from a preceding scheduled deadline so there is zero drift
    /// across phase transitions (`Delayed -> Activating -> Active -> Releasing`).
    pub fn advance_from(
        prev: Option<Deadline>,
        dur: &EffectDuration,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Option<Deadline> {
        let Some(prev_dl) = prev else {
            return Self::from_duration(dur, now, current_beat);
        };
        match (prev_dl, dur) {
            (Deadline::AtTime(t), EffectDuration::Seconds(ParamRef::Literal(s))) if *s > 0.0 => {
                Some(Deadline::AtTime(t + Duration::from_secs_f32(*s)))
            }
            (Deadline::AtBeat(b), EffectDuration::Beats(ParamRef::Literal(db))) if *db > 0.0 => {
                Some(Deadline::AtBeat(b + *db))
            }
            (Deadline::AtBeat(b), EffectDuration::Seconds(ParamRef::Literal(s))) if *s > 0.0 => {
                let overshoot_beats = (current_beat - b).max(0.0);
                let overshoot_secs = if bpm > 0.0 {
                    overshoot_beats * (60.0 / bpm)
                } else {
                    0.0
                };
                let ref_now = now
                    .checked_sub(Duration::from_secs_f32(overshoot_secs))
                    .unwrap_or(now);
                Some(Deadline::AtTime(ref_now + Duration::from_secs_f32(*s)))
            }
            (Deadline::AtTime(t), EffectDuration::Beats(ParamRef::Literal(db))) if *db > 0.0 => {
                let overshoot_secs = now
                    .checked_duration_since(t)
                    .unwrap_or_default()
                    .as_secs_f32();
                let ref_beat = current_beat - overshoot_secs * (bpm / 60.0);
                Some(Deadline::AtBeat(ref_beat + *db))
            }
            _ => None,
        }
    }

    pub fn is_due(&self, now: Instant, current_beat: f32) -> bool {
        match self {
            Deadline::AtTime(t) => now >= *t,
            Deadline::AtBeat(b) => current_beat >= *b - 1e-5,
        }
    }

    pub fn is_beat(&self) -> bool {
        matches!(self, Deadline::AtBeat(_))
    }

    /// Signed seconds relative to `(now, current_beat)` for deterministic ordering across past & future deadlines.
    pub fn secs_from_now(&self, now: Instant, current_beat: f32, bpm: f32) -> f64 {
        match self {
            Deadline::AtTime(t) => {
                if *t >= now {
                    t.duration_since(now).as_secs_f64()
                } else {
                    -now.duration_since(*t).as_secs_f64()
                }
            }
            Deadline::AtBeat(b) => {
                if bpm > 0.0 {
                    ((*b - current_beat) as f64) * 60.0 / (bpm as f64)
                } else if *b <= current_beat + 1e-5 {
                    0.0
                } else {
                    1e9
                }
            }
        }
    }

    /// Convert to `(event_now, event_beat)` for timestamping a transition at the deadline's exact time.
    pub fn to_instant_and_beat(&self, now: Instant, current_beat: f32, bpm: f32) -> (Instant, f32) {
        match self {
            Deadline::AtTime(t) => {
                let event_t = (*t).min(now);
                let dt = now
                    .checked_duration_since(event_t)
                    .unwrap_or_default()
                    .as_secs_f32();
                let event_beat = current_beat - dt * (bpm / 60.0);
                (event_t, event_beat)
            }
            Deadline::AtBeat(b) => {
                let overshoot_beats = (current_beat - *b).max(0.0);
                let overshoot_secs = if bpm > 0.0 {
                    overshoot_beats * (60.0 / bpm)
                } else {
                    0.0
                };
                let event_t = now
                    .checked_sub(Duration::from_secs_f32(overshoot_secs))
                    .unwrap_or(now);
                (event_t, *b)
            }
        }
    }

    pub fn wake_instant(&self, now: Instant, current_beat: f32, bpm: f32) -> Option<Instant> {
        match self {
            Deadline::AtTime(t) => Some(*t),
            Deadline::AtBeat(b) => {
                if bpm > 0.0 {
                    let rem = (*b - current_beat).max(0.0);
                    Some(now + Duration::from_secs_f32(rem * 60.0 / bpm))
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct SourceEntry {
    pub priority: u8,
    pub value: f32,
    pub seq: u64,
    pub state: SrcState,
    pub env: Envelope,
    pub deadline: Option<Deadline>,
}

/// N5: A delayed activation waiting for its `fire_at` deadline. Treated as Inactive until fired.
#[derive(Debug, Clone)]
pub struct ScheduledEntry {
    pub origin: Origin,
    pub priority: u8,
    pub value: f32,
    pub env: Envelope,
    pub fire_at: Deadline,
    pub schedule_seq: u64,
}

/// Visual transition emitted by `LiveWorkspace` when the winning value on a parameter changes.
/// A7 / A9: `from` is NOT stored here; `CommandProcessor` captures slot-0 `from` under the EffectEngine lock.
#[derive(Debug, Clone)]
pub struct Transition {
    pub pid: ParamId,
    pub param: Arc<FloatParam>,
    pub to: f32,
    pub duration: EffectDuration,
    pub easing: Easing,
    pub owner: Origin,
    pub is_release: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceUpdate {
    pub transitions: Vec<Transition>,
    pub removed_sources: Vec<(ParamId, Origin)>,
}

impl WorkspaceUpdate {
    pub fn extend(&mut self, other: WorkspaceUpdate) {
        self.transitions.extend(other.transitions);
        self.removed_sources.extend(other.removed_sources);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelScheduled {
    None,
    MatchingOrigins,
    All,
}

#[derive(Clone, Copy)]
enum DueKind {
    Scheduled(usize),
    Live(SrcState),
}

pub struct ParameterState {
    pub param: Arc<FloatParam>,
    pub pid: ParamId,
    pub easeable: bool,
    pub active_sources: HashMap<Origin, SourceEntry>,
    pub scheduled: Vec<ScheduledEntry>,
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
        // A1 / B026: Seed defaults with merge key 0 (`Origin::Default`) so untouched channels and fixtures stay at 0.
        param.store_without_timestamp(default_val);
        param.clear_timestamp();
        Self {
            param,
            pid,
            easeable,
            active_sources,
            scheduled: Vec::new(),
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

    pub fn activate(
        &mut self,
        origin: Origin,
        priority: u8,
        value: f32,
        env: Envelope,
        seq: u64,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        if let Some(fire_at) = Deadline::from_duration(&env.delay, now, current_beat) {
            // N5: Keep as Inactive scheduled entry; do not touch live `active_sources`.
            self.scheduled.push(ScheduledEntry {
                origin,
                priority,
                value,
                env,
                fire_at,
                schedule_seq: seq,
            });
            return WorkspaceUpdate::default();
        }

        self.activate_now(
            origin,
            priority,
            value,
            env,
            seq,
            None,
            now,
            current_beat,
            bpm,
        )
    }

    fn activate_now(
        &mut self,
        origin: Origin,
        priority: u8,
        value: f32,
        env: Envelope,
        seq: u64,
        ref_dl: Option<Deadline>,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let mut update = WorkspaceUpdate::default();
        let prev_win_orig = self.current_winner().0.clone();

        let (state, deadline) = if !env.ease_in.is_zero() {
            (
                SrcState::Activating,
                Deadline::advance_from(ref_dl, &env.ease_in, now, current_beat, bpm),
            )
        } else {
            let hold_deadline = match &env.hold {
                Hold::UntilRelease => None,
                Hold::For(h) => {
                    if h.is_zero() {
                        Some(ref_dl.unwrap_or(Deadline::AtTime(now)))
                    } else {
                        Deadline::advance_from(ref_dl, h, now, current_beat, bpm)
                    }
                }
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

        // Find new winner after insertion
        let (win_origin, win_entry) = self.current_winner();
        let win_origin = win_origin.clone();
        let win_prio = win_entry.priority;
        let win_val = win_entry.value;

        // Discard any other `Releasing` source whose priority is <= the new winner's priority (Case A)
        let mut dropped = Vec::new();
        self.active_sources.retain(|orig, src| {
            if src.state == SrcState::Releasing && orig != &origin && win_prio >= src.priority {
                dropped.push(orig.clone());
                false
            } else {
                true
            }
        });
        for orig in dropped {
            update.removed_sources.push((self.pid, orig));
        }

        // Emit transition if `origin` is the winner (or if we replaced a previous winner of another origin).
        // O1(b): Always schedule the Transition when `win_origin == origin`, even if target equals current output.
        if win_origin == origin {
            let (dur, easing) = if !self.easeable || env.ease_in.is_zero() {
                (EffectDuration::zero(), Easing::Step)
            } else {
                (env.ease_in, env.easing)
            };
            update.transitions.push(Transition {
                pid: self.pid,
                param: self.param.clone(),
                to: win_val,
                duration: dur,
                easing,
                owner: origin,
                is_release: false,
            });
        } else if prev_win_orig == origin {
            // Rare case: `origin` used to be winning, and a re-activation lowered its priority below someone else.
            update.transitions.push(Transition {
                pid: self.pid,
                param: self.param.clone(),
                to: win_val,
                duration: EffectDuration::zero(),
                easing: Easing::Step,
                owner: win_origin,
                is_release: false,
            });
        }

        update
    }

    pub fn release_origins(
        &mut self,
        origins: &HashSet<Origin>,
        cancel_scheduled: CancelScheduled,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        _bpm: f32,
    ) -> WorkspaceUpdate {
        let mut update = WorkspaceUpdate::default();

        match cancel_scheduled {
            CancelScheduled::None => {}
            CancelScheduled::MatchingOrigins => {
                self.scheduled.retain(|s| !origins.contains(&s.origin));
            }
            CancelScheduled::All => {
                self.scheduled.clear();
            }
        }

        let matching: Vec<Origin> = self
            .active_sources
            .keys()
            .filter(|o| *o != &Origin::Default && origins.contains(*o))
            .cloned()
            .collect();

        if matching.is_empty() {
            return update;
        }

        // If `release_override.hold` is `Some(Hold::For(d))` (> 0), delay the release of active/activating entries.
        if let Some(Hold::For(ref hold_dur)) = release_override.hold {
            if !hold_dur.is_zero() {
                let dl = Deadline::from_duration(hold_dur, now, current_beat);
                for orig in &matching {
                    if let Some(src) = self.active_sources.get_mut(orig) {
                        if matches!(src.state, SrcState::Activating | SrcState::Active) {
                            if let Some(ref out_ov) = release_override.ease_out {
                                src.env.ease_out = out_ov.clone();
                            }
                            src.state = SrcState::Active;
                            src.deadline = dl;
                        }
                    }
                }
                return update;
            }
        }

        let max_removed_releasing_prio = matching
            .iter()
            .filter_map(|o| self.active_sources.get(o))
            .filter(|s| s.state == SrcState::Releasing)
            .map(|s| s.priority)
            .max();

        // A8: Snapshot pre-batch winner BEFORE removing anything.
        let (pre_win_orig, pre_win) = {
            let (o, s) = self.current_winner();
            (o.clone(), s.clone())
        };
        let pre_win_released = origins.contains(&pre_win_orig);

        for orig in &matching {
            self.active_sources.remove(orig);
            if !pre_win_released || orig != &pre_win_orig {
                update.removed_sources.push((self.pid, orig.clone()));
            }
        }

        if !pre_win_released {
            if let Some(removed_prio) = max_removed_releasing_prio {
                let immediate = release_override
                    .ease_out
                    .as_ref()
                    .map_or(true, |d| d.is_zero());
                if immediate
                    && !self
                        .active_sources
                        .values()
                        .any(|s| s.state == SrcState::Releasing && s.priority >= removed_prio)
                {
                    let (win_orig, post_win) = self.current_winner();
                    update.transitions.push(Transition {
                        pid: self.pid,
                        param: self.param.clone(),
                        to: post_win.value,
                        duration: EffectDuration::zero(),
                        easing: Easing::Step,
                        owner: win_orig.clone(),
                        is_release: true,
                    });
                }
            }
            return update;
        }

        let (_, post_win) = self.current_winner();
        let post_prio = post_win.priority;
        let post_val = post_win.value;

        let out_eff = release_override
            .ease_out
            .clone()
            .unwrap_or_else(|| pre_win.env.ease_out.clone());

        // K2 (same or higher priority remaining snaps silently) or immediate release (`out == 0`)
        if post_prio >= pre_win.priority || out_eff.is_zero() {
            update.removed_sources.push((self.pid, pre_win_orig.clone()));
            update.transitions.push(Transition {
                pid: self.pid,
                param: self.param.clone(),
                to: post_val,
                duration: EffectDuration::zero(),
                easing: Easing::Step,
                owner: pre_win_orig,
                is_release: true,
            });
        } else {
            let dl = Deadline::from_duration(&out_eff, now, current_beat);
            self.active_sources.insert(
                pre_win_orig.clone(),
                SourceEntry {
                    priority: pre_win.priority,
                    value: pre_win.value,
                    seq: pre_win.seq,
                    state: SrcState::Releasing,
                    env: Envelope {
                        ease_out: out_eff.clone(),
                        ..pre_win.env
                    },
                    deadline: dl,
                },
            );
            // Revised K1: Easeable params ease out immediately; non-easeable params hold their value
            // throughout `Releasing` and snap at the END of `Releasing` (step_due_candidate).
            if self.easeable {
                update.transitions.push(Transition {
                    pid: self.pid,
                    param: self.param.clone(),
                    to: post_val,
                    duration: out_eff,
                    easing: pre_win.env.easing,
                    owner: pre_win_orig,
                    is_release: true,
                });
            }
        }

        update
    }

    /// Find the earliest due deadline on this parameter (across both `scheduled` and `active_sources`).
    fn next_due_candidate(
        &self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Option<(Deadline, f64, u64, Origin, DueKind)> {
        let mut best: Option<(Deadline, f64, u64, Origin, DueKind)> = None;

        let mut consider = |dl: Deadline, seq: u64, orig: Origin, kind: DueKind| {
            if !dl.is_due(now, current_beat) {
                return;
            }
            let key = dl.secs_from_now(now, current_beat, bpm);
            let is_better = match &best {
                None => true,
                Some((_, best_key, best_seq, _, _)) => {
                    match key.total_cmp(best_key) {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Equal => seq < *best_seq,
                        std::cmp::Ordering::Greater => false,
                    }
                }
            };
            if is_better {
                best = Some((dl, key, seq, orig, kind));
            }
        };

        for (idx, s) in self.scheduled.iter().enumerate() {
            consider(s.fire_at, s.schedule_seq, s.origin.clone(), DueKind::Scheduled(idx));
        }

        for (orig, src) in &self.active_sources {
            if let Some(dl) = src.deadline {
                consider(dl, src.seq, orig.clone(), DueKind::Live(src.state));
            }
        }

        best
    }

    fn step_due_candidate(
        &mut self,
        dl: Deadline,
        orig: Origin,
        kind: DueKind,
        now: Instant,
        current_beat: f32,
        bpm: f32,
        next_seq: &mut u64,
    ) -> WorkspaceUpdate {
        match kind {
            DueKind::Scheduled(idx) => {
                let entry = self.scheduled.remove(idx);
                let seq = *next_seq;
                *next_seq += 1;
                // N4: LTP `seq` is assigned at delayed fire time, not schedule time.
                self.activate_now(
                    entry.origin,
                    entry.priority,
                    entry.value,
                    entry.env,
                    seq,
                    Some(dl),
                    now,
                    current_beat,
                    bpm,
                )
            }
            DueKind::Live(SrcState::Activating) => {
                if let Some(entry) = self.active_sources.get_mut(&orig) {
                    let hold_dl = match &entry.env.hold {
                        Hold::UntilRelease => None,
                        Hold::For(h) => {
                            if h.is_zero() {
                                Some(dl)
                            } else {
                                Deadline::advance_from(Some(dl), h, now, current_beat, bpm)
                            }
                        }
                    };
                    entry.state = SrcState::Active;
                    entry.deadline = hold_dl;
                }
                WorkspaceUpdate::default()
            }
            DueKind::Live(SrcState::Active) => {
                // Command hold expired -> release ONLY the live entry (do not cancel future scheduled activations of same origin)
                let (ev_now, ev_beat) = dl.to_instant_and_beat(now, current_beat, bpm);
                let mut set = HashSet::new();
                set.insert(orig);
                self.release_origins(
                    &set,
                    CancelScheduled::None,
                    &TimingSpec::default(),
                    ev_now,
                    ev_beat,
                    bpm,
                )
            }
            DueKind::Live(SrcState::Releasing) => {
                let removed_prio = self
                    .active_sources
                    .remove(&orig)
                    .map(|s| s.priority)
                    .unwrap_or(0);
                let mut update = WorkspaceUpdate {
                    transitions: Vec::new(),
                    removed_sources: vec![(self.pid, orig.clone())],
                };
                if !self.easeable
                    && !self
                        .active_sources
                        .values()
                        .any(|s| s.state == SrcState::Releasing && s.priority >= removed_prio)
                {
                    let win_val = self.current_winner().1.value;
                    update.transitions.push(Transition {
                        pid: self.pid,
                        param: self.param.clone(),
                        to: win_val,
                        duration: EffectDuration::zero(),
                        easing: Easing::Step,
                        owner: orig,
                        is_release: true,
                    });
                }
                update
            }
        }
    }

    pub fn next_deadline(&self, now: Instant, current_beat: f32, bpm: f32) -> (Option<Instant>, bool) {
        let mut earliest: Option<Instant> = None;
        let mut has_beat = false;

        for dl in self
            .scheduled
            .iter()
            .map(|s| s.fire_at)
            .chain(self.active_sources.values().filter_map(|s| s.deadline))
        {
            if dl.is_beat() {
                has_beat = true;
            }
            if let Some(inst) = dl.wake_instant(now, current_beat, bpm) {
                earliest = Some(match earliest {
                    Some(e) => e.min(inst),
                    None => inst,
                });
            }
        }

        (earliest, has_beat)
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

    pub fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    pub fn winner_origin(&self, pid: ParamId) -> Option<&Origin> {
        self.param_states
            .get(&pid)
            .map(|s| s.current_winner().0)
    }

    /// Return the highest `(priority, seq)` non-Default static source on `pid`
    /// across `Activating`, `Active`, and `Releasing` states (if any).
    pub fn controlling_static(&self, pid: ParamId) -> Option<(&Origin, u8, u64)> {
        let state = self.param_states.get(&pid)?;
        state
            .active_sources
            .iter()
            .filter(|(orig, _)| **orig != Origin::Default)
            .max_by(|(_, a), (_, b)| a.priority.cmp(&b.priority).then(a.seq.cmp(&b.seq)))
            .map(|(orig, entry)| (orig, entry.priority, entry.seq))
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
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let seq = self.alloc_seq();
        let state = self
            .param_states
            .entry(pid)
            .or_insert_with(|| ParameterState::new(param.clone(), pid, true, 0.0));
        state.activate(origin, priority, value, env, seq, now, current_beat, bpm)
    }

    pub fn cancel_scheduled_for_origin(&mut self, origin: &Origin) {
        for state in self.param_states.values_mut() {
            state.scheduled.retain(|s| &s.origin != origin);
        }
    }

    /// Release a set of `origins` atomically across either a specific set of `ParamId`s (`Some(pids)`)
    /// or all parameters (`None`).
    pub fn release_origins(
        &mut self,
        origins: &HashSet<Origin>,
        only_params: Option<&HashSet<ParamId>>,
        cancel_scheduled: CancelScheduled,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let mut total = WorkspaceUpdate::default();
        for (pid, state) in &mut self.param_states {
            if let Some(filter) = only_params {
                if !filter.contains(pid) {
                    continue;
                }
            }
            total.extend(state.release_origins(
                origins,
                cancel_scheduled,
                release_override,
                now,
                current_beat,
                bpm,
            ));
        }
        total
    }

    /// Release `origin` across either a specific set of `ParamId`s (`Some(pids)`) or all parameters (`None`).
    pub fn release_origin(
        &mut self,
        origin: &Origin,
        only_params: Option<&HashSet<ParamId>>,
        cancel_scheduled: CancelScheduled,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let mut origins = HashSet::new();
        origins.insert(origin.clone());
        self.release_origins(
            &origins,
            only_params,
            cancel_scheduled,
            release_override,
            now,
            current_beat,
            bpm,
        )
    }

    /// Release all live origins (everything except `Default`, `Cue("pgm")`, `Cue("blind")`),
    /// and cancel all scheduled entries of every origin (N5).
    pub fn release_live(
        &mut self,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let mut total = WorkspaceUpdate::default();
        for state in self.param_states.values_mut() {
            let live_origins: HashSet<Origin> = state
                .active_sources
                .keys()
                .filter(|orig| match orig {
                    Origin::Default => false,
                    Origin::Cue(id) => id != "pgm" && id != "blind",
                    _ => true,
                })
                .cloned()
                .collect();
            total.extend(state.release_origins(
                &live_origins,
                CancelScheduled::All,
                release_override,
                now,
                current_beat,
                bpm,
            ));
        }
        total
    }

    /// Release everything except `Origin::Default`, cancelling all scheduled entries of every origin.
    pub fn release_all(
        &mut self,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let mut total = WorkspaceUpdate::default();
        for state in self.param_states.values_mut() {
            let all_origins: HashSet<Origin> = state
                .active_sources
                .keys()
                .filter(|orig| *orig != &Origin::Default)
                .cloned()
                .collect();
            total.extend(state.release_origins(
                &all_origins,
                CancelScheduled::All,
                release_override,
                now,
                current_beat,
                bpm,
            ));
        }
        total
    }

    /// Pop and advance the single earliest due deadline across all parameters so A12 ordering
    /// and sequential slot-0 transition capture hold when multiple deadlines pass in one call.
    pub fn advance_next_due(
        &mut self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Option<(Instant, f32, WorkspaceUpdate)> {
        let mut best_pid: Option<ParamId> = None;
        let mut best_dl: Option<(Deadline, f64, u64, Origin, DueKind)> = None;

        for (&pid, state) in &self.param_states {
            if let Some(cand) = state.next_due_candidate(now, current_beat, bpm) {
                let is_better = match &best_dl {
                    None => true,
                    Some((_, best_key, best_seq, _, _)) => match cand.1.total_cmp(best_key) {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Equal => cand.2 < *best_seq,
                        std::cmp::Ordering::Greater => false,
                    },
                };
                if is_better {
                    best_pid = Some(pid);
                    best_dl = Some(cand);
                }
            }
        }

        let pid = best_pid?;
        let (dl, _, _, orig, kind) = best_dl?;
        let (ev_now, ev_beat) = dl.to_instant_and_beat(now, current_beat, bpm);
        let state = self.param_states.get_mut(&pid)?;
        let update = state.step_due_candidate(
            dl,
            orig,
            kind,
            now,
            current_beat,
            bpm,
            &mut self.next_seq,
        );
        Some((ev_now, ev_beat, update))
    }

    /// Earliest upcoming deadline across all parameters, plus whether any beat deadline is pending.
    pub fn next_deadline(&self, now: Instant, current_beat: f32, bpm: f32) -> (Option<Instant>, bool) {
        let mut earliest: Option<Instant> = None;
        let mut has_beat = false;
        for state in self.param_states.values() {
            let (dl, beat) = state.next_deadline(now, current_beat, bpm);
            has_beat |= beat;
            if let Some(inst) = dl {
                earliest = Some(match earliest {
                    Some(e) => e.min(inst),
                    None => inst,
                });
            }
        }
        (earliest, has_beat)
    }
}

pub struct ProgrammerWorkspace {
    pub commands: Vec<TimedCommand>,
    pub raw_commands: Vec<String>,
    pub cue_params: HashMap<String, HashSet<ParamId>>,
}

impl ProgrammerWorkspace {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
            raw_commands: Vec::new(),
            cue_params: HashMap::new(),
        }
    }

    /// A10 / Z1: Remove `IncludeCue { cue }` from `commands` and its matching `add <cue>[/...]`
    /// entry from `raw_commands`.
    pub fn remove_origin(&mut self, resolved_id: &str, cue_store: &CueStore) {
        self.commands.retain(|tc| {
            if let crate::engine::command::Command::IncludeCue { cue } = &tc.cmd {
                let target_id = cue_store
                    .resolve_id_by_name(cue)
                    .unwrap_or_else(|| cue.clone());
                !target_id.eq_ignore_ascii_case(resolved_id)
            } else {
                true
            }
        });

        self.raw_commands.retain(|raw| {
            let trimmed = raw.trim().trim_end_matches('?').trim();
            let lower = trimmed.to_lowercase();
            if lower.starts_with("add q") || lower.starts_with("add ") {
                let rest = trimmed[4..].trim();
                let arg = rest.split('/').next().unwrap_or("").trim();
                let stripped = arg.strip_prefix('q').or_else(|| arg.strip_prefix('Q')).unwrap_or(arg);
                let target_id = cue_store
                    .resolve_id_by_name(arg)
                    .or_else(|| cue_store.resolve_id_by_name(stripped))
                    .unwrap_or_else(|| arg.to_string());
                !target_id.eq_ignore_ascii_case(resolved_id)
            } else {
                true
            }
        });
    }

    pub fn clear(&mut self) {
        self.commands.clear();
        self.raw_commands.clear();
        self.cue_params.clear();
    }
}

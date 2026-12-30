use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::engine::command::{AtValue, ChannelValue, Command, Envelope, Hold, TimedCommand, TimingSpec};
use crate::engine::fx::{Easing, EffectDuration, ParamId, ParamRef};
use crate::engine::target::{ChannelList, GroupExclusion, GroupSelector, Target};
use crate::param::FloatParam;
use crate::store::cue_store::CueStore;
use crate::store::preset_store::PresetStore;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    Default,
    Playback(String),
    Executor(String),
    CueList(String),
    Cue(String),
    Child {
        parent: Box<Origin>,
        cue: String,
    },
}

impl Origin {
    pub fn child(parent: &Origin, cue: impl Into<String>) -> Origin {
        Origin::Child {
            parent: Box::new(parent.clone()),
            cue: cue.into(),
        }
    }

    pub fn root(&self) -> &Origin {
        match self {
            Origin::Child { parent, .. } => parent.root(),
            other => other,
        }
    }

    pub fn is_or_child_of(&self, target: &Origin) -> bool {
        if self == target {
            return true;
        }
        match self {
            Origin::Child { parent, .. } => parent.is_or_child_of(target),
            _ => false,
        }
    }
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
        bpm: f32,
    ) -> WorkspaceUpdate {
        self.release_origins_inner(
            origins,
            true,
            cancel_scheduled,
            release_override,
            now,
            current_beat,
            bpm,
        )
    }

    pub fn release_exact_origin(
        &mut self,
        origin: &Origin,
        cancel_scheduled: CancelScheduled,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> WorkspaceUpdate {
        let mut origins = HashSet::new();
        origins.insert(origin.clone());
        self.release_origins_inner(
            &origins,
            false,
            cancel_scheduled,
            release_override,
            now,
            current_beat,
            bpm,
        )
    }

    fn release_origins_inner(
        &mut self,
        origins: &HashSet<Origin>,
        include_children: bool,
        cancel_scheduled: CancelScheduled,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        _bpm: f32,
    ) -> WorkspaceUpdate {
        let mut update = WorkspaceUpdate::default();
        let matches = |o: &Origin| {
            if include_children {
                origins.iter().any(|root| o.is_or_child_of(root))
            } else {
                origins.contains(o)
            }
        };

        match cancel_scheduled {
            CancelScheduled::None => {}
            CancelScheduled::MatchingOrigins => {
                self.scheduled.retain(|s| !matches(&s.origin));
            }
            CancelScheduled::All => {
                self.scheduled.clear();
            }
        }

        let matching: Vec<Origin> = self
            .active_sources
            .keys()
            .filter(|o| *o != &Origin::Default && matches(o))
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
        let pre_win_released = pre_win_orig != Origin::Default && matches(&pre_win_orig);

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

    pub fn is_empty(&self) -> bool {
        self.param_states.values().all(|ps| {
            ps.scheduled.is_empty() && ps.active_sources.keys().all(|o| *o == Origin::Default)
        })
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
            state.scheduled.retain(|s| !s.origin.is_or_child_of(origin));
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

    /// Release exact `origin` (without matching `Origin::Child` descendants) across either
    /// a specific set of `ParamId`s (`Some(pids)`) or all parameters (`None`).
    pub fn release_exact_origin(
        &mut self,
        origin: &Origin,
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
            total.extend(state.release_exact_origin(
                origin,
                cancel_scheduled,
                release_override,
                now,
                current_beat,
                bpm,
            ));
        }
        total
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
                .filter(|orig| match orig.root() {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    Level,
    Preset,
    Effect,
}

#[derive(Clone, PartialEq, Eq)]
enum ParamSet {
    Known(BTreeSet<String>),
    UnknownPreset(String),
}

#[derive(Clone)]
enum TargetElem {
    Fixture(String),
    Group(GroupSelector),
    Parameter(String),
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum TargetKey {
    Fixture(String),
    Group(GroupSelector),
    Parameter(String),
}

impl TargetElem {
    fn key(&self) -> TargetKey {
        match self {
            TargetElem::Fixture(s) => TargetKey::Fixture(s.to_lowercase()),
            TargetElem::Group(g) => TargetKey::Group(g.normalized_key()),
            TargetElem::Parameter(s) => TargetKey::Parameter(s.to_lowercase()),
        }
    }
}

fn collect_target_elems(target: &Target, out: &mut Vec<TargetElem>) {
    match target {
        Target::Fixtures(fxs) => out.extend(fxs.iter().cloned().map(TargetElem::Fixture)),
        Target::Groups(gs) => out.extend(gs.iter().cloned().map(TargetElem::Group)),
        Target::Parameters(ps) => out.extend(ps.iter().cloned().map(TargetElem::Parameter)),
        Target::Mixed(items) => {
            for item in items {
                collect_target_elems(item, out);
            }
        }
        Target::WithParameters(inner, _) => collect_target_elems(inner, out),
        Target::Channels(_) => {}
    }
}

fn extract_target_parts(target: &Target) -> (Vec<TargetElem>, Option<Vec<String>>) {
    let mut elems = Vec::new();
    match target {
        Target::WithParameters(inner, ps) => {
            collect_target_elems(inner, &mut elems);
            (elems, Some(ps.clone()))
        }
        _ => {
            collect_target_elems(target, &mut elems);
            (elems, None)
        }
    }
}

fn build_target(elems: Vec<TargetElem>, params: Option<Vec<String>>) -> Option<Target> {
    if elems.is_empty() {
        return None;
    }
    let mut buckets: Vec<Target> = Vec::new();
    for elem in elems {
        match elem {
            TargetElem::Fixture(s) => {
                if let Some(Target::Fixtures(fxs)) = buckets.last_mut() {
                    fxs.push(s);
                } else {
                    buckets.push(Target::Fixtures(vec![s]));
                }
            }
            TargetElem::Group(s) => {
                if let Some(Target::Groups(gs)) = buckets.last_mut() {
                    gs.push(s);
                } else {
                    buckets.push(Target::Groups(vec![s]));
                }
            }
            TargetElem::Parameter(s) => {
                if let Some(Target::Parameters(ps)) = buckets.last_mut() {
                    ps.push(s);
                } else {
                    buckets.push(Target::Parameters(vec![s]));
                }
            }
        }
    }
    let base = match buckets.len() {
        0 => return None,
        1 => buckets.into_iter().next().unwrap(),
        _ => Target::Mixed(buckets),
    };
    Some(match params {
        Some(ps) if !ps.is_empty() => Target::WithParameters(Box::new(base), ps),
        _ => base,
    })
}

fn value_kind_of_at(value: &AtValue) -> ValueKind {
    match value {
        AtValue::Level(_) => ValueKind::Level,
        AtValue::Preset(_) => ValueKind::Preset,
        AtValue::Effect(_) => ValueKind::Effect,
    }
}

fn effect_preserves_static_base(spec: &crate::engine::fx::EffectSpec) -> bool {
    if spec.op != crate::engine::fx::MathOp::Replace {
        return true;
    }
    if let crate::engine::fx::EffectFn::PresetChase { mix, .. } = &spec.effect {
        return !matches!(mix, crate::engine::fx::ParamRef::Literal(v) if *v >= 100.0);
    }
    false
}

fn param_set_of_at(target: &Target, value: &AtValue, presets: &PresetStore) -> ParamSet {
    if let Target::WithParameters(_, ps) = target {
        return ParamSet::Known(ps.iter().map(|s| s.to_lowercase()).collect());
    }
    match value {
        AtValue::Level(_) => ParamSet::Known(BTreeSet::from(["dimmer".to_string()])),
        AtValue::Effect(spec) => {
            if let crate::engine::fx::EffectFn::PresetChase { presets: names, .. } = &spec.effect {
                let mut common: Option<BTreeSet<String>> = None;
                let mut all_found = !names.is_empty();
                for name in names {
                    if let Some(preset) = presets.get(name) {
                        if !preset.params.is_empty() {
                            let keys: BTreeSet<String> =
                                preset.params.keys().map(|k| k.to_lowercase()).collect();
                            common = Some(match common {
                                Some(acc) => acc.intersection(&keys).cloned().collect(),
                                None => keys,
                            });
                            continue;
                        }
                    }
                    all_found = false;
                    break;
                }
                if all_found {
                    if let Some(keys) = common.filter(|k| !k.is_empty()) {
                        return ParamSet::Known(keys);
                    }
                }
                return ParamSet::UnknownPreset(format!(
                    "chase:{}",
                    names
                        .iter()
                        .map(|n| n.to_lowercase())
                        .collect::<Vec<_>>()
                        .join(",")
                ));
            }
            ParamSet::Known(BTreeSet::from(["dimmer".to_string()]))
        }
        AtValue::Preset(name) => {
            if let Some(preset) = presets.get(name) {
                if !preset.params.is_empty() {
                    return ParamSet::Known(
                        preset.params.keys().map(|k| k.to_lowercase()).collect(),
                    );
                }
            }
            ParamSet::UnknownPreset(name.to_lowercase())
        }
    }
}

fn is_param_subset(a: &ParamSet, b: &ParamSet) -> bool {
    match (a, b) {
        (ParamSet::Known(sa), ParamSet::Known(sb)) => sa.is_subset(sb),
        (ParamSet::UnknownPreset(pa), ParamSet::UnknownPreset(pb)) => pa == pb,
        _ => false,
    }
}

fn can_inherit_timing(kind_a: ValueKind, p_a: &ParamSet, kind_b: ValueKind, p_b: &ParamSet) -> bool {
    match (kind_a, kind_b) {
        (ValueKind::Level, ValueKind::Level) => true,
        (ValueKind::Effect, ValueKind::Effect) => true,
        (ValueKind::Preset, ValueKind::Preset) => p_a == p_b,
        _ => false,
    }
}

fn merge_inherited_timing(slot: Option<TimingSpec>, older: &TimingSpec) -> TimingSpec {
    match slot {
        Some(prev) => prev.overridden(older),
        None => older.clone(),
    }
}

fn collect_target_channels(target: &Target, out: &mut HashSet<u16>) {
    match target {
        Target::Channels(chs) => out.extend(&chs.0),
        Target::Mixed(items) => {
            for item in items {
                collect_target_channels(item, out);
            }
        }
        Target::Fixtures(_) | Target::Groups(_) | Target::Parameters(_) | Target::WithParameters(_, _) => {}
    }
}

pub struct ProgrammerWorkspace {
    pub commands: Vec<TimedCommand>,
    pub raw_commands: Vec<String>,
    pub cue_params: HashMap<String, HashSet<ParamId>>,
}

enum GroupSubOutcome {
    Unchanged,
    Removed,
    Updated(GroupSelector, Vec<TargetElem>),
}

fn subtract_from_group_selector(
    sel: &GroupSelector,
    sub_elems_vec: &[TargetElem],
    sub_elems: &HashSet<TargetKey>,
    group_store: &crate::store::group_store::GroupStore,
    fixtures: &HashMap<String, Arc<crate::engine::fixture::Fixture>>,
) -> GroupSubOutcome {
    // 1. Direct removal: exact GroupSelector match, or whole base group (`sub g1` removes `g1-f3`/`g1*2`)
    if sub_elems.contains(&TargetKey::Group(sel.normalized_key())) {
        return GroupSubOutcome::Removed;
    }
    for sub in sub_elems_vec {
        if let TargetElem::Group(sub_g) = sub {
            if sub_g.step.is_none()
                && sub_g.exclude.is_empty()
                && sub_g.id.eq_ignore_ascii_case(&sel.id)
            {
                return GroupSubOutcome::Removed;
            }
        }
    }

    // 2. Compute currently resolved tokens of `sel`
    let resolved_before =
        crate::engine::processor::resolve_group_selector_tokens(sel, Some(group_store), fixtures);
    if resolved_before.is_empty() {
        return GroupSubOutcome::Unchanged;
    }
    let mut resolved_lower = HashSet::new();
    let mut resolved_parents = HashSet::new();
    for tok in &resolved_before {
        let lower = tok.to_lowercase();
        if let Some((parent, _)) = lower.split_once('.') {
            resolved_parents.insert(parent.to_string());
        }
        resolved_lower.insert(lower);
    }

    // 3. Collect applicable exclusions
    let mut next = sel.clone();
    let mut existing_ex: HashSet<GroupExclusion> = next
        .exclude
        .iter()
        .map(|ex| match ex {
            GroupExclusion::Fixture(f) => GroupExclusion::Fixture(f.to_lowercase()),
            GroupExclusion::Group(g) => GroupExclusion::Group(g.to_lowercase()),
        })
        .collect();
    let mut matched_sub_elems = Vec::new();
    let mut modified = false;

    for sub in sub_elems_vec {
        match sub {
            TargetElem::Fixture(fx) => {
                let fx_lower = fx.to_lowercase();
                if resolved_lower.contains(&fx_lower) || resolved_parents.contains(&fx_lower) {
                    let norm = GroupExclusion::Fixture(fx_lower);
                    if existing_ex.insert(norm) {
                        next.exclude.push(GroupExclusion::Fixture(fx.clone()));
                        modified = true;
                    }
                    matched_sub_elems.push(TargetElem::Fixture(fx.clone()));
                }
            }
            TargetElem::Group(sub_g) => {
                let sub_tokens = crate::engine::processor::resolve_group_selector_tokens(
                    sub_g,
                    Some(group_store),
                    fixtures,
                );
                let overlapping: Vec<String> = sub_tokens
                    .into_iter()
                    .filter(|tok| {
                        let tl = tok.to_lowercase();
                        resolved_lower.contains(&tl) || resolved_parents.contains(&tl)
                    })
                    .collect();
                if !overlapping.is_empty() {
                    if sub_g.step.is_none() && sub_g.exclude.is_empty() {
                        let norm = GroupExclusion::Group(sub_g.id.to_lowercase());
                        if existing_ex.insert(norm) {
                            next.exclude.push(GroupExclusion::Group(sub_g.id.clone()));
                            modified = true;
                        }
                        matched_sub_elems.push(TargetElem::Group(sub_g.clone()));
                    } else {
                        for tok in overlapping {
                            let norm = GroupExclusion::Fixture(tok.to_lowercase());
                            if existing_ex.insert(norm) {
                                next.exclude.push(GroupExclusion::Fixture(tok.clone()));
                                modified = true;
                            }
                            matched_sub_elems.push(TargetElem::Fixture(tok));
                        }
                    }
                }
            }
            TargetElem::Parameter(_) => {}
        }
    }

    if !modified {
        return GroupSubOutcome::Unchanged;
    }

    // 4. Drop emptied group command rather than leaving a ghost no-op
    let resolved_after =
        crate::engine::processor::resolve_group_selector_tokens(&next, Some(group_store), fixtures);
    if resolved_after.is_empty() {
        GroupSubOutcome::Removed
    } else {
        GroupSubOutcome::Updated(next, matched_sub_elems)
    }
}

impl ProgrammerWorkspace {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
            raw_commands: Vec::new(),
            cue_params: HashMap::new(),
        }
    }

    pub fn rebuild_raw_commands(&mut self) {
        self.raw_commands = self.commands.iter().map(TimedCommand::format_cli).collect();
    }

    pub fn apply_command(&mut self, incoming: TimedCommand, presets: &PresetStore) {
        let mut new_commands = Vec::with_capacity(self.commands.len() + 1);
        let timing_b = incoming.timing.clone();

        match &incoming.cmd {
            Command::Channel {
                channels: chs_b,
                value: val_b,
            } => {
                let kind_b = match val_b {
                    ChannelValue::Level(_) => ValueKind::Level,
                    ChannelValue::Effect(_) => ValueKind::Effect,
                };
                let b_set: HashSet<u16> = chs_b.0.iter().copied().collect();
                let mut inherited: HashMap<u16, TimingSpec> = HashMap::new();

                for tc_a in self.commands.drain(..) {
                    if let Command::Channel {
                        channels: ref chs_a,
                        value: ref val_a,
                    } = tc_a.cmd
                    {
                        if chs_a.0.iter().any(|ch| b_set.contains(ch)) {
                            if matches!(
                                (val_a, val_b),
                                (ChannelValue::Level(_), ChannelValue::Effect(spec_b))
                                    if effect_preserves_static_base(spec_b)
                            ) {
                                new_commands.push(tc_a);
                                continue;
                            }
                            let kind_a = match val_a {
                                ChannelValue::Level(_) => ValueKind::Level,
                                ChannelValue::Effect(_) => ValueKind::Effect,
                            };
                            let mut remaining = Vec::with_capacity(chs_a.0.len());
                            for &ch in &chs_a.0 {
                                if b_set.contains(&ch) {
                                    if kind_a == kind_b {
                                        let merged =
                                            merge_inherited_timing(inherited.remove(&ch), &tc_a.timing);
                                        inherited.insert(ch, merged);
                                    } else {
                                        inherited.remove(&ch);
                                    }
                                } else {
                                    remaining.push(ch);
                                }
                            }
                            if !remaining.is_empty() {
                                new_commands.push(TimedCommand::new(
                                    Command::Channel {
                                        channels: ChannelList(remaining),
                                        value: val_a.clone(),
                                    },
                                    tc_a.timing,
                                ));
                            }
                        } else {
                            new_commands.push(tc_a);
                        }
                    } else {
                        new_commands.push(tc_a);
                    }
                }

                let mut seen_ch = HashSet::new();
                let mut buckets: Vec<(TimingSpec, Vec<u16>)> = Vec::new();
                for &ch in &chs_b.0 {
                    if !seen_ch.insert(ch) {
                        continue;
                    }
                    let eff = inherited
                        .get(&ch)
                        .map(|inh| inh.overridden(&timing_b))
                        .unwrap_or_else(|| timing_b.clone());
                    if let Some((_, list)) = buckets.iter_mut().find(|(t, _)| *t == eff) {
                        list.push(ch);
                    } else {
                        buckets.push((eff, vec![ch]));
                    }
                }

                for (eff, chs) in buckets {
                    new_commands.push(TimedCommand::new(
                        Command::Channel {
                            channels: ChannelList(chs),
                            value: val_b.clone(),
                        },
                        eff,
                    ));
                }
            }
            Command::At {
                target: target_b,
                value: val_b,
            } => {
                let (raw_elems_b, params_b) = extract_target_parts(target_b);
                let mut seen_b = HashSet::new();
                let mut elems_b = Vec::with_capacity(raw_elems_b.len());
                for elem in raw_elems_b {
                    if seen_b.insert(elem.key()) {
                        elems_b.push(elem);
                    }
                }
                let kind_b = value_kind_of_at(val_b);
                let pset_b = param_set_of_at(target_b, val_b, presets);
                let mut inherited: HashMap<TargetKey, TimingSpec> = HashMap::new();

                for tc_a in self.commands.drain(..) {
                    if let Command::At {
                        target: ref target_a,
                        value: ref val_a,
                    } = tc_a.cmd
                    {
                        let (elems_a, params_a) = extract_target_parts(target_a);
                        if !elems_a.iter().any(|e| seen_b.contains(&e.key())) {
                            new_commands.push(tc_a);
                            continue;
                        }

                        if matches!(
                            (val_a, val_b),
                            (AtValue::Level(_) | AtValue::Preset(_), AtValue::Effect(spec_b))
                                if effect_preserves_static_base(spec_b)
                        ) {
                            new_commands.push(tc_a);
                            continue;
                        }

                        let kind_a = value_kind_of_at(val_a);
                        let pset_a = param_set_of_at(target_a, val_a, presets);

                        if is_param_subset(&pset_a, &pset_b) {
                            let mut remaining = Vec::with_capacity(elems_a.len());
                            let inherit_allowed =
                                can_inherit_timing(kind_a, &pset_a, kind_b, &pset_b);
                            for elem in elems_a {
                                let key = elem.key();
                                if seen_b.contains(&key) {
                                    if inherit_allowed {
                                        let merged =
                                            merge_inherited_timing(inherited.remove(&key), &tc_a.timing);
                                        inherited.insert(key, merged);
                                    } else {
                                        inherited.remove(&key);
                                    }
                                } else {
                                    remaining.push(elem);
                                }
                            }
                            if let Some(rem_target) = build_target(remaining, params_a) {
                                new_commands.push(TimedCommand::new(
                                    Command::At {
                                        target: rem_target,
                                        value: val_a.clone(),
                                    },
                                    tc_a.timing,
                                ));
                            }
                        } else if let (Some(ps_a), ParamSet::Known(kb)) =
                            (params_a.as_ref().filter(|p| p.len() > 1), &pset_b)
                        {
                            let remaining_ps: Vec<String> = ps_a
                                .iter()
                                .filter(|p| !kb.contains(&p.to_lowercase()))
                                .cloned()
                                .collect();
                            if !remaining_ps.is_empty() && remaining_ps.len() < ps_a.len() {
                                let mut non_overlap = Vec::new();
                                let mut overlap = Vec::new();
                                for elem in elems_a {
                                    let key = elem.key();
                                    if seen_b.contains(&key) {
                                        if kind_a == kind_b && kind_a != ValueKind::Preset {
                                            let merged = merge_inherited_timing(
                                                inherited.remove(&key),
                                                &tc_a.timing,
                                            );
                                            inherited.insert(key, merged);
                                        } else {
                                            inherited.remove(&key);
                                        }
                                        overlap.push(elem);
                                    } else {
                                        non_overlap.push(elem);
                                    }
                                }
                                if let Some(t) = build_target(non_overlap, Some(ps_a.clone())) {
                                    new_commands.push(TimedCommand::new(
                                        Command::At {
                                            target: t,
                                            value: val_a.clone(),
                                        },
                                        tc_a.timing.clone(),
                                    ));
                                }
                                if let Some(t) = build_target(overlap, Some(remaining_ps)) {
                                    new_commands.push(TimedCommand::new(
                                        Command::At {
                                            target: t,
                                            value: val_a.clone(),
                                        },
                                        tc_a.timing,
                                    ));
                                }
                            } else {
                                new_commands.push(tc_a);
                            }
                        } else {
                            new_commands.push(tc_a);
                        }
                    } else {
                        new_commands.push(tc_a);
                    }
                }

                let mut buckets: Vec<(TimingSpec, Vec<TargetElem>)> = Vec::new();
                for elem in elems_b {
                    let eff = inherited
                        .get(&elem.key())
                        .map(|inh| inh.overridden(&timing_b))
                        .unwrap_or_else(|| timing_b.clone());
                    if let Some((_, list)) = buckets.iter_mut().find(|(t, _)| *t == eff) {
                        list.push(elem);
                    } else {
                        buckets.push((eff, vec![elem]));
                    }
                }

                for (eff, elems) in buckets {
                    if let Some(target) = build_target(elems, params_b.clone()) {
                        new_commands.push(TimedCommand::new(
                            Command::At {
                                target,
                                value: val_b.clone(),
                            },
                            eff,
                        ));
                    }
                }
            }
            Command::FxControl {
                target: target_b,
                control,
            } => {
                let (elems_b, params_b) = extract_target_parts(target_b);
                let keys_b: Vec<TargetKey> = elems_b.iter().map(TargetElem::key).collect();
                let mut chs_b = HashSet::new();
                collect_target_channels(target_b, &mut chs_b);
                let mut cmds: Vec<TimedCommand> = self.commands.drain(..).collect();
                let mut folded = false;

                for tc_a in cmds.iter_mut().rev() {
                    match &mut tc_a.cmd {
                        Command::At {
                            target: target_a,
                            value: AtValue::Effect(spec),
                        } if !keys_b.is_empty() => {
                            let (elems_a, params_a) = extract_target_parts(target_a);
                            let keys_a: Vec<TargetKey> =
                                elems_a.iter().map(TargetElem::key).collect();
                            if keys_a == keys_b && params_a == params_b {
                                if crate::engine::command::apply_fx_control_to_spec(spec, control) {
                                    folded = true;
                                    break;
                                }
                            }
                        }
                        Command::Channel {
                            channels: chs_a,
                            value: ChannelValue::Effect(spec),
                        } if !chs_b.is_empty() && params_b.is_none() => {
                            let set_a: HashSet<u16> = chs_a.0.iter().copied().collect();
                            if set_a == chs_b {
                                if crate::engine::command::apply_fx_control_to_spec(spec, control) {
                                    folded = true;
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !folded {
                    cmds.push(incoming);
                }
                new_commands = cmds;
            }
            _ => {
                new_commands.extend(self.commands.drain(..).filter(|x| x != &incoming));
                new_commands.push(incoming);
            }
        }

        self.commands = new_commands;
        self.rebuild_raw_commands();
    }

    /// B031 / B068 (`G31`): Remove explicitly referenced targets (or specific dot-params)
    /// from `commands`, appending symbolic exclusions onto matching group selectors instead
    /// of expanding groups into static fixture lists. Returns `true` if any entry changed.
    pub fn remove_target(
        &mut self,
        target: &Target,
        presets: &PresetStore,
        group_store: &crate::store::group_store::GroupStore,
        fixtures: &HashMap<String, Arc<crate::engine::fixture::Fixture>>,
    ) -> bool {
        let mut sub_channels = HashSet::new();
        collect_target_channels(target, &mut sub_channels);
        let (sub_elems_vec, sub_params_opt) = extract_target_parts(target);
        let sub_elems: HashSet<TargetKey> = sub_elems_vec.iter().map(TargetElem::key).collect();
        let sub_params: Option<BTreeSet<String>> =
            sub_params_opt.map(|ps| ps.into_iter().map(|s| s.to_lowercase()).collect());

        let mut changed = false;
        let mut new_commands = Vec::with_capacity(self.commands.len());

        for tc_a in self.commands.drain(..) {
            match tc_a.cmd {
                Command::Channel {
                    channels: chs_a,
                    value: val_a,
                } if !sub_channels.is_empty() && sub_params.is_none() => {
                    let remaining: Vec<u16> = chs_a
                        .0
                        .iter()
                        .copied()
                        .filter(|ch| !sub_channels.contains(ch))
                        .collect();
                    if remaining.len() < chs_a.0.len() {
                        changed = true;
                        if !remaining.is_empty() {
                            new_commands.push(TimedCommand::new(
                                Command::Channel {
                                    channels: ChannelList(remaining),
                                    value: val_a,
                                },
                                tc_a.timing,
                            ));
                        }
                    } else {
                        new_commands.push(TimedCommand::new(
                            Command::Channel {
                                channels: chs_a,
                                value: val_a,
                            },
                            tc_a.timing,
                        ));
                    }
                }
                Command::At {
                    target: target_a,
                    value: val_a,
                } if !sub_elems.is_empty() => {
                    let (elems_a, params_a) = extract_target_parts(&target_a);
                    let has_any_match = elems_a.iter().any(|e| match e {
                        TargetElem::Group(sel) => !matches!(
                            subtract_from_group_selector(
                                sel,
                                &sub_elems_vec,
                                &sub_elems,
                                group_store,
                                fixtures,
                            ),
                            GroupSubOutcome::Unchanged
                        ),
                        _ => sub_elems.contains(&e.key()),
                    });
                    if !has_any_match {
                        new_commands.push(TimedCommand::new(
                            Command::At {
                                target: target_a,
                                value: val_a,
                            },
                            tc_a.timing,
                        ));
                        continue;
                    }

                    match &sub_params {
                        None => {
                            let mut remaining = Vec::with_capacity(elems_a.len());
                            for elem in elems_a {
                                match elem {
                                    TargetElem::Group(sel) => match subtract_from_group_selector(
                                        &sel,
                                        &sub_elems_vec,
                                        &sub_elems,
                                        group_store,
                                        fixtures,
                                    ) {
                                        GroupSubOutcome::Unchanged => {
                                            remaining.push(TargetElem::Group(sel));
                                        }
                                        GroupSubOutcome::Removed => {
                                            changed = true;
                                        }
                                        GroupSubOutcome::Updated(next, _) => {
                                            changed = true;
                                            remaining.push(TargetElem::Group(next));
                                        }
                                    },
                                    other => {
                                        if sub_elems.contains(&other.key()) {
                                            changed = true;
                                        } else {
                                            remaining.push(other);
                                        }
                                    }
                                }
                            }
                            if let Some(rem_target) = build_target(remaining, params_a) {
                                new_commands.push(TimedCommand::new(
                                    Command::At {
                                        target: rem_target,
                                        value: val_a,
                                    },
                                    tc_a.timing,
                                ));
                            }
                        }
                        Some(ps_sub) => {
                            let pset_a = param_set_of_at(&target_a, &val_a, presets);
                            if is_param_subset(&pset_a, &ParamSet::Known(ps_sub.clone())) {
                                let mut remaining = Vec::with_capacity(elems_a.len());
                                for elem in elems_a {
                                    match elem {
                                        TargetElem::Group(sel) => {
                                            match subtract_from_group_selector(
                                                &sel,
                                                &sub_elems_vec,
                                                &sub_elems,
                                                group_store,
                                                fixtures,
                                            ) {
                                                GroupSubOutcome::Unchanged => {
                                                    remaining.push(TargetElem::Group(sel));
                                                }
                                                GroupSubOutcome::Removed => {
                                                    changed = true;
                                                }
                                                GroupSubOutcome::Updated(next, _) => {
                                                    changed = true;
                                                    remaining.push(TargetElem::Group(next));
                                                }
                                            }
                                        }
                                        other => {
                                            if sub_elems.contains(&other.key()) {
                                                changed = true;
                                            } else {
                                                remaining.push(other);
                                            }
                                        }
                                    }
                                }
                                if let Some(rem_target) = build_target(remaining, params_a) {
                                    new_commands.push(TimedCommand::new(
                                        Command::At {
                                            target: rem_target,
                                            value: val_a,
                                        },
                                        tc_a.timing,
                                    ));
                                }
                            } else if let Some(ps_a) = params_a.filter(|p| p.len() > 1) {
                                let remaining_ps: Vec<String> = ps_a
                                    .iter()
                                    .filter(|p| !ps_sub.contains(&p.to_lowercase()))
                                    .cloned()
                                    .collect();
                                if !remaining_ps.is_empty() && remaining_ps.len() < ps_a.len() {
                                    let mut non_overlap = Vec::new();
                                    let mut overlap = Vec::new();
                                    for elem in elems_a {
                                        match elem {
                                            TargetElem::Group(sel) => {
                                                match subtract_from_group_selector(
                                                    &sel,
                                                    &sub_elems_vec,
                                                    &sub_elems,
                                                    group_store,
                                                    fixtures,
                                                ) {
                                                    GroupSubOutcome::Unchanged => {
                                                        non_overlap.push(TargetElem::Group(sel));
                                                    }
                                                    GroupSubOutcome::Removed => {
                                                        changed = true;
                                                        overlap.push(TargetElem::Group(sel));
                                                    }
                                                    GroupSubOutcome::Updated(next, matched) => {
                                                        changed = true;
                                                        non_overlap.push(TargetElem::Group(next));
                                                        overlap.extend(matched);
                                                    }
                                                }
                                            }
                                            other => {
                                                if sub_elems.contains(&other.key()) {
                                                    changed = true;
                                                    overlap.push(other);
                                                } else {
                                                    non_overlap.push(other);
                                                }
                                            }
                                        }
                                    }
                                    if let Some(t) = build_target(non_overlap, Some(ps_a)) {
                                        new_commands.push(TimedCommand::new(
                                            Command::At {
                                                target: t,
                                                value: val_a.clone(),
                                            },
                                            tc_a.timing.clone(),
                                        ));
                                    }
                                    if let Some(t) = build_target(overlap, Some(remaining_ps)) {
                                        new_commands.push(TimedCommand::new(
                                            Command::At {
                                                target: t,
                                                value: val_a,
                                            },
                                            tc_a.timing,
                                        ));
                                    }
                                } else {
                                    new_commands.push(TimedCommand::new(
                                        Command::At {
                                            target: target_a,
                                            value: val_a,
                                        },
                                        tc_a.timing,
                                    ));
                                }
                            } else {
                                new_commands.push(TimedCommand::new(
                                    Command::At {
                                        target: target_a,
                                        value: val_a,
                                    },
                                    tc_a.timing,
                                ));
                            }
                        }
                    }
                }
                other => {
                    new_commands.push(TimedCommand::new(other, tc_a.timing));
                }
            }
        }

        self.commands = new_commands;
        if changed {
            self.rebuild_raw_commands();
        }
        changed
    }

    /// A10 / Z1: Remove `IncludeCue { cue }` from `commands` and rebuild `raw_commands`.
    pub fn remove_origin(&mut self, resolved_id: &str, cue_store: &CueStore) {
        self.commands.retain(|tc| {
            if let Command::IncludeCue { cue } = &tc.cmd {
                let target_id = cue_store
                    .resolve_id_by_name(cue)
                    .unwrap_or_else(|| cue.clone());
                !target_id.eq_ignore_ascii_case(resolved_id)
            } else {
                true
            }
        });
        self.rebuild_raw_commands();
    }

    pub fn clear(&mut self) {
        self.commands.clear();
        self.raw_commands.clear();
        self.cue_params.clear();
    }
}

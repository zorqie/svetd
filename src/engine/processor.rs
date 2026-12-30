use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use crate::engine::command::{
    AtValue, ChannelValue, Command, CueOrId, Envelope, Hold, SystemCommand, TimedCommand,
    TimingSpec,
};
use crate::engine::events::{EngineEvent, EngineSnapshot, LifecycleState, LifecycleTracker};
use crate::engine::fixture::Fixture;
use crate::engine::fx::{
    Easing, EffectDuration, EffectEngine, EffectFn, MathOp, ParamCategory, ParamId, ParamRef,
};
use crate::engine::playback::{PlaybackManager, SequenceAction, StepTrigger};
use crate::engine::target::{ChannelList, Target};
use crate::engine::workspace::{
    CancelScheduled, Deadline, LiveWorkspace, Origin, ProgrammerWorkspace, Transition,
    WorkspaceUpdate,
};
use crate::param::executor::ExecutorType;
use crate::param::FloatParam;
use crate::store::cue_store::Cue;
use crate::store::show::Show;
use crate::timing::Timer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimedEffectPhase {
    Delayed,
    Activating,
    Active,
    Releasing,
}

#[derive(Debug, Clone)]
struct TimedEffectEntry {
    origin: Origin,
    priority: u8,
    params: Vec<(ParamId, Arc<FloatParam>)>,
    elements: Vec<Vec<(ParamId, Arc<FloatParam>)>>,
    chase_data: HashMap<ParamId, (Vec<f32>, bool)>,
    target_keys: HashSet<String>,
    spec: crate::engine::fx::EffectSpec,
    env: Envelope,
    phase: TimedEffectPhase,
    deadline: Option<Deadline>,
    seq: u64,
    envelope_param: Option<ParamId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecutorPhase {
    Active,
    Releasing,
}

#[derive(Debug, Clone)]
struct ActiveExecutor {
    phase: ExecutorPhase,
    release_deadline: Option<Deadline>,
}

pub const QUANTIZE_GRACE_BEATS: f32 = 0.04;

/// Compute the wait duration to snap `current_beat` onto `grid`.
/// Returns `None` if `grid` is `Off` or `current_beat` is within `QUANTIZE_GRACE_BEATS`
/// after a grid boundary (late-tap grace window).
pub fn compute_quantize_delay(
    current_beat: f32,
    grid: crate::settings::QuantizeGrid,
) -> Option<EffectDuration> {
    let step = match grid {
        crate::settings::QuantizeGrid::Off => return None,
        crate::settings::QuantizeGrid::Beats(s) if s > 0.0 && s.is_finite() => s,
        crate::settings::QuantizeGrid::Beats(_) => return None,
    };
    let phase = current_beat.rem_euclid(step);
    if phase <= QUANTIZE_GRACE_BEATS {
        None
    } else {
        Some(EffectDuration::beats(step - phase))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum QuantizeEntityKey {
    Cue(String),
    CueList(String),
    Executor(String),
}

#[derive(Debug, Clone)]
struct PendingQuantizedTrigger {
    key: QuantizeEntityKey,
    fire_at: Deadline,
    cmd: SystemCommand,
}

pub struct CommandProcessor {
    pub live_workspace: LiveWorkspace,
    pub programmer: ProgrammerWorkspace,
    pub blind: ProgrammerWorkspace,
    pub playback_manager: PlaybackManager,
    pub fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    shared_fixtures: crate::engine::SharedFixtures,
    profiles_dir: String,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
    pub ptr_to_param_id: Arc<HashMap<usize, ParamId>>,
    timed_effects: Vec<TimedEffectEntry>,
    active_executors: HashMap<String, ActiveExecutor>,
    pub quantize: crate::settings::QuantizeGrid,
    pending_quantized: Vec<PendingQuantizedTrigger>,
    midi_manager: Option<crate::input::midi::SharedMidiManager>,
    output_manager: Option<crate::output::manager::SharedOutputManager>,
    osc_manager: Option<crate::input::osc::SharedOscManager>,
    input_tx: Option<tokio::sync::mpsc::UnboundedSender<crate::input::InputCommand>>,
    sync_tx: Option<tokio::sync::broadcast::Sender<crate::input::SyncEvent>>,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub show: Arc<Show>,
    #[allow(dead_code)] // unused until G7 (generic param command, e.g. global.tempo)
    pub timing: Option<Arc<RwLock<Timer>>>,
    pub default_easing: Easing,
    pub programmer_priority: u8,
    pub blind_priority: u8,
    pub playbacks: crate::param::playback::SharedPlaybacks,
    pub parser_state: crate::input::parser::SharedParserState,
    lifecycle: LifecycleTracker,
    event_tx: Option<tokio::sync::broadcast::Sender<EngineEvent>>,
    state_snapshot: Arc<RwLock<EngineSnapshot>>,
    alternate_wave_toggle: HashMap<(Origin, Vec<ParamId>), bool>,
    wave_rng_state: u64,
}

/// Phase 1/2 easeability rules:
/// Raw DMX channels, Dimmer/Intensity (physical or virtual), Pan/Tilt (including fine),
/// and Single Color channels (Red, Green, Blue, White, Amber, UV) ease smoothly.
/// All other fixture parameters snap (use `Easing::Step`) while preserving delay/in/hold/out state durations.
pub fn is_fixture_param_easeable(fix: &Fixture, param_name: &str) -> bool {
    let lower = param_name.to_lowercase();
    if lower == "dimmer"
        || lower == "intensity"
        || lower.starts_with("pan")
        || lower.starts_with("tilt")
        || matches!(
            lower.as_str(),
            "red" | "green" | "blue" | "white" | "amber" | "uv"
        )
    {
        return true;
    }
    if let Some(ch_def) = fix.profile.available_channels.get(param_name) {
        if ch_def.is_easeable_type() {
            return true;
        }
    }
    if fix.profile.is_template_param_easeable(param_name) {
        return true;
    }
    false
}

fn sorted_fixture_ids(fixtures: &HashMap<String, Arc<Fixture>>) -> Vec<String> {
    let mut ids: Vec<String> = fixtures.keys().cloned().collect();
    ids.sort_by(|a, b| crate::store::id::cmp_numeric_id(a, b));
    ids
}

fn resolve_group_base(
    g_name: &str,
    group_store: Option<&crate::store::group_store::GroupStore>,
    fixtures: &HashMap<String, Arc<Fixture>>,
) -> Vec<String> {
    if let Some(store) = group_store {
        for (id, group) in &store.groups {
            let is_match = id.eq_ignore_ascii_case(g_name)
                || crate::store::id::matches_entity_name(&group.name, g_name)
                || (g_name.get(..1).is_some_and(|p| p.eq_ignore_ascii_case("g"))
                    && (id.eq_ignore_ascii_case(&g_name[1..])
                        || crate::store::id::matches_entity_name(&group.name, &g_name[1..])));
            if is_match {
                return group.fixtures.clone();
            }
        }
    }
    if g_name.eq_ignore_ascii_case("gAll") || g_name.eq_ignore_ascii_case("all") {
        sorted_fixture_ids(fixtures)
    } else {
        Vec::new()
    }
}

/// Dynamically resolve a `GroupSelector` to fixture/cell tokens: base group -> step/offset -> exclusions.
pub(crate) fn resolve_group_selector_tokens(
    sel: &crate::engine::target::GroupSelector,
    group_store: Option<&crate::store::group_store::GroupStore>,
    fixtures: &HashMap<String, Arc<Fixture>>,
) -> Vec<String> {
    use crate::engine::target::GroupExclusion;

    let mut selected = resolve_group_base(&sel.id, group_store, fixtures);
    if let Some(step) = sel.step {
        selected = selected
            .into_iter()
            .skip(sel.offset)
            .step_by(step.max(1))
            .collect();
    }
    if sel.exclude.is_empty() {
        return selected;
    }

    let mut excluded: HashSet<String> = HashSet::new();
    for ex in &sel.exclude {
        match ex {
            GroupExclusion::Fixture(tok) => {
                excluded.insert(tok.to_lowercase());
                if let Some((fix_id, sub)) = tok.split_once('.') {
                    if let Some(fix) = fixtures
                        .get(fix_id)
                        .or_else(|| {
                            fixtures
                                .iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case(fix_id))
                                .map(|(_, v)| v)
                        })
                    {
                        if let Some((_, group_cells)) = fix
                            .cell_groups
                            .iter()
                            .find(|(g, _)| g.eq_ignore_ascii_case(sub))
                        {
                            for ck in group_cells {
                                excluded.insert(format!("{}.{}", fix_id, ck).to_lowercase());
                            }
                        }
                    }
                }
            }
            GroupExclusion::Group(g_id) => {
                for tok in resolve_group_base(g_id, group_store, fixtures) {
                    excluded.insert(tok.to_lowercase());
                }
            }
        }
    }

    selected.retain(|tok| {
        let lower = tok.to_lowercase();
        if excluded.contains(&lower) {
            return false;
        }
        if let Some((parent, _)) = lower.split_once('.') {
            if excluded.contains(parent) {
                return false;
            }
        }
        true
    });
    selected
}

struct ResolvedFixtureTarget {
    fixture: Arc<Fixture>,
    cells: Option<Vec<String>>,
    param_filter: Option<Vec<String>>,
}

impl ResolvedFixtureTarget {
    fn resolve_at(
        &self,
        value: &AtValue,
        presets: &crate::store::preset_store::PresetStore,
    ) -> Vec<(Arc<FloatParam>, f32)> {
        if let Some(ref cell_keys) = self.cells {
            let mut resolved = Vec::new();
            for ck in cell_keys {
                if let Some(cell) = self.fixture.cells.get(ck) {
                    resolved.extend(cell.resolve_at(
                        value,
                        self.param_filter.as_deref(),
                        &self.fixture.presets,
                        presets,
                        true,
                    ));
                }
            }
            resolved
        } else {
            self.fixture
                .resolve_at(value, self.param_filter.as_deref(), presets)
        }
    }
}

impl CommandProcessor {
    fn seed_live_workspace(
        fixtures: &HashMap<String, Arc<Fixture>>,
        raw_channels: &[Arc<FloatParam>],
        ptr_to_param_id: &HashMap<usize, ParamId>,
    ) -> LiveWorkspace {
        let mut live_workspace = LiveWorkspace::new();

        // Seed all fixture parameters in LiveWorkspace with Origin::Default (priority 0)
        for fix in fixtures.values() {
            for (param_name, param) in &fix.parameters {
                let p_addr = Arc::as_ptr(param) as usize;
                if let Some(&pid) = ptr_to_param_id.get(&p_addr) {
                    let easeable = is_fixture_param_easeable(fix, param_name);
                    let default_val = param.load_base();
                    live_workspace.register_param(pid, param.clone(), easeable, default_val);
                }
            }
            for cell_key in &fix.cell_order {
                if let Some(cell) = fix.cells.get(cell_key) {
                    for (param_name, param) in &cell.parameters {
                        let p_addr = Arc::as_ptr(param) as usize;
                        if let Some(&pid) = ptr_to_param_id.get(&p_addr) {
                            let easeable = is_fixture_param_easeable(fix, param_name);
                            let default_val = param.load_base();
                            live_workspace.register_param(
                                pid,
                                param.clone(),
                                easeable,
                                default_val,
                            );
                        }
                    }
                }
            }
        }

        // Seed all raw DMX channels (easeable = true, default = 0.0)
        for rc in raw_channels.iter() {
            let p_addr = Arc::as_ptr(rc) as usize;
            if let Some(&pid) = ptr_to_param_id.get(&p_addr) {
                live_workspace.register_param(pid, rc.clone(), true, 0.0);
            }
        }

        live_workspace
    }

    pub fn new(
        shared_fixtures: crate::engine::SharedFixtures,
        raw_channels: Arc<Vec<Arc<FloatParam>>>,
        ptr_to_param_id: Arc<HashMap<usize, ParamId>>,
        effect_engine: Arc<RwLock<EffectEngine>>,
        show: Arc<Show>,
        timing: Option<Arc<RwLock<Timer>>>,
        default_easing: Easing,
        programmer_priority: u8,
        blind_priority: u8,
        playbacks: crate::param::playback::SharedPlaybacks,
        parser_state: crate::input::parser::SharedParserState,
        profiles_dir: String,
    ) -> Self {
        let fixtures = shared_fixtures.read().unwrap().clone();
        let live_workspace = Self::seed_live_workspace(&fixtures, &raw_channels, &ptr_to_param_id);

        let playback_manager = PlaybackManager::new(show.cuelists.clone());

        Self {
            live_workspace,
            programmer: ProgrammerWorkspace::new(),
            blind: ProgrammerWorkspace::new(),
            playback_manager,
            fixtures,
            shared_fixtures,
            profiles_dir,
            raw_channels,
            ptr_to_param_id,
            timed_effects: Vec::new(),
            active_executors: HashMap::new(),
            quantize: crate::settings::QuantizeGrid::Off,
            pending_quantized: Vec::new(),
            midi_manager: None,
            output_manager: None,
            osc_manager: None,
            input_tx: None,
            sync_tx: None,
            effect_engine,
            show,
            timing,
            default_easing,
            programmer_priority,
            blind_priority,
            playbacks,
            parser_state,
            lifecycle: LifecycleTracker::default(),
            event_tx: None,
            state_snapshot: Arc::new(RwLock::new(EngineSnapshot::default())),
            alternate_wave_toggle: HashMap::new(),
            wave_rng_state: 0xD1B5_4A32_D192_ED03,
        }
    }

    pub fn attach_event_bus(
        &mut self,
        tx: tokio::sync::broadcast::Sender<EngineEvent>,
        snapshot: Arc<RwLock<EngineSnapshot>>,
    ) {
        *snapshot.write().unwrap() = self.lifecycle.snapshot();
        self.event_tx = Some(tx);
        self.state_snapshot = snapshot;
    }

    pub fn attach_midi_manager(&mut self, mgr: crate::input::midi::SharedMidiManager) {
        self.midi_manager = Some(mgr);
    }

    pub fn attach_output_manager(&mut self, mgr: crate::output::manager::SharedOutputManager) {
        self.output_manager = Some(mgr);
    }

    pub fn attach_osc_manager(&mut self, mgr: crate::input::osc::SharedOscManager) {
        self.osc_manager = Some(mgr);
    }

    pub fn attach_input_tx(
        &mut self,
        tx: tokio::sync::mpsc::UnboundedSender<crate::input::InputCommand>,
    ) {
        self.input_tx = Some(tx);
    }

    pub fn attach_sync_tx(
        &mut self,
        tx: tokio::sync::broadcast::Sender<crate::input::SyncEvent>,
    ) {
        self.sync_tx = Some(tx);
    }

    pub fn set_quantize(&mut self, grid: crate::settings::QuantizeGrid) {
        self.quantize = grid;
        self.lifecycle.set_quantize(grid);
        *self.state_snapshot.write().unwrap() = self.lifecycle.snapshot();
    }

    pub fn is_live_empty(&self) -> bool {
        self.live_workspace.is_empty()
            && self.playback_manager.is_empty()
            && self.timed_effects.is_empty()
            && self.active_executors.is_empty()
            && self.pending_quantized.is_empty()
    }

    pub fn reload(
        &mut self,
        target: crate::store::show::LoadTarget,
        path: Option<&std::path::Path>,
    ) -> Result<(), String> {
        use crate::store::show::{LoadTarget, LoadedStore, ShowData};

        if !self.is_live_empty() {
            let msg = "Unable to load: output is active (run 'clear all' first)".to_string();
            log::warn!("{}", msg);
            return Err(msg);
        }

        let (default_time_unit, parse_ctx) = {
            let st = self.parser_state.lock().unwrap();
            let ctx = crate::input::parser::ParserState {
                saved_effects: st.saved_effects.clone(),
                default_time_unit: st.default_time_unit,
                fixture_cells: st.fixture_cells.clone(),
                universe_count: st.universe_count,
                ..Default::default()
            };
            (st.default_time_unit, ctx)
        };

        match target {
            LoadTarget::Show => {
                let data = match ShowData::load_show(path, self.show.paths(), default_time_unit) {
                    Ok(d) => d,
                    Err(e) => {
                        log::warn!("Load show failed: {}", e);
                        return Err(e);
                    }
                };
                *self.show.patch.write().unwrap() = data.patch;
                *self.show.effects.write().unwrap() = data.effects;
                *self.show.cues.write().unwrap() = data.cues;
                *self.show.cuelists.write().unwrap() = data.cuelists;
                *self.show.presets.write().unwrap() = data.presets;
                *self.show.groups.write().unwrap() = data.groups;
                *self.show.layouts.write().unwrap() = data.layouts;
                *self.show.playbacks.write().unwrap() = data.playbacks;
                *self.show.executors.write().unwrap() = data.executors;
                *self.show.bindings.write().unwrap() = data.bindings;
                *self.show.globals.write().unwrap() = data.globals;
            }
            LoadTarget::Store(kind) => {
                let loaded =
                    match LoadedStore::load_store(kind, path, self.show.paths(), &parse_ctx) {
                        Ok(s) => s,
                        Err(e) => {
                            log::warn!("Load {:?} failed: {}", kind, e);
                            return Err(e);
                        }
                    };
                match loaded {
                    LoadedStore::Patch(s) => *self.show.patch.write().unwrap() = s,
                    LoadedStore::Effects(s) => *self.show.effects.write().unwrap() = s,
                    LoadedStore::Cues(s) => *self.show.cues.write().unwrap() = s,
                    LoadedStore::CueLists(s) => *self.show.cuelists.write().unwrap() = s,
                    LoadedStore::Presets(s) => *self.show.presets.write().unwrap() = s,
                    LoadedStore::Groups(s) => *self.show.groups.write().unwrap() = s,
                    LoadedStore::Layouts(s) => *self.show.layouts.write().unwrap() = s,
                    LoadedStore::Playbacks(s) => *self.show.playbacks.write().unwrap() = s,
                    LoadedStore::Executors(s) => *self.show.executors.write().unwrap() = s,
                    LoadedStore::Bindings(s) => *self.show.bindings.write().unwrap() = s,
                    LoadedStore::Globals(s) => *self.show.globals.write().unwrap() = s,
                }
            }
        }

        self.rehydrate_runtime();
        Ok(())
    }

    pub fn set_store_property(
        &mut self,
        store: crate::store::show::StoreKind,
        id: &str,
        path: &[String],
        value: &str,
    ) -> Result<(), String> {
        if !self.is_live_empty() {
            let msg =
                "Unable to edit store: output is active (run 'clear all' first)".to_string();
            log::warn!("{}", msg);
            return Err(msg);
        }

        let parse_ctx = {
            let st = self.parser_state.lock().unwrap();
            crate::input::parser::ParserState {
                saved_effects: st.saved_effects.clone(),
                cue_store: st.cue_store.clone(),
                group_store: st.group_store.clone(),
                cuelist_store: st.cuelist_store.clone(),
                effect_store: st.effect_store.clone(),
                default_time_unit: st.default_time_unit,
                fixture_cells: st.fixture_cells.clone(),
                fixtures: st.fixtures.clone(),
                universe_count: st.universe_count,
                ..Default::default()
            }
        };

        crate::engine::store_mut::apply_store_property(
            &self.show,
            &self.fixtures,
            &parse_ctx,
            store,
            id,
            path,
            value,
        )?;
        self.show.save_store(store)?;
        self.rehydrate_runtime();
        Ok(())
    }

    fn rehydrate_runtime(&mut self) {
        self.programmer.clear();
        self.blind.clear();
        self.playback_manager.clear();
        self.timed_effects.clear();
        self.active_executors.clear();
        self.pending_quantized.clear();

        for rc in self.raw_channels.iter() {
            rc.store_without_timestamp(0.0);
            rc.clear_timestamp();
            rc.clear_fx();
        }

        let new_fixtures = {
            let patch = self.show.patch.read().unwrap();
            Arc::new(crate::engine::hydrate_fixtures(
                &patch,
                &self.profiles_dir,
                (self.raw_channels.len() / 512).max(1),
            ))
        };
        self.fixtures = new_fixtures.clone();
        *self.shared_fixtures.write().unwrap() = new_fixtures.clone();

        let new_playbacks = {
            let pb_store = self.show.playbacks.read().unwrap();
            crate::param::playback::hydrate_playbacks(&pb_store)
        };
        let initial_tempo = self
            .timing
            .as_ref()
            .map(|t| t.read().unwrap().beats_per_minute())
            .unwrap_or(120.0);
        let (new_ee, new_ptrs) = {
            let globals_lock = self.show.globals.read().unwrap();
            crate::engine::build_effect_engine_and_ptrs(
                &new_fixtures,
                &self.raw_channels,
                &new_playbacks,
                &globals_lock,
                initial_tempo,
            )
        };
        *self.playbacks.write().unwrap() = new_playbacks;
        *self.effect_engine.write().unwrap() = new_ee;
        self.ptr_to_param_id = Arc::new(new_ptrs);

        self.live_workspace =
            Self::seed_live_workspace(&self.fixtures, &self.raw_channels, &self.ptr_to_param_id);

        let saved_effects = self.show.effects.read().unwrap().parsed_specs();
        {
            let mut st = self.parser_state.lock().unwrap();
            st.last_target = None;
            st.saved_effects = saved_effects;
            st.cue_store = Some(self.show.cues.clone());
            st.group_store = Some(self.show.groups.clone());
            st.cuelist_store = Some(self.show.cuelists.clone());
            st.effect_store = Some(self.show.effects.clone());
            st.set_fixture_cells(&self.fixtures);
            st.fixtures = Some(self.fixtures.clone());
            self.show.cues.write().unwrap().reparse_all(&st);
        }

        let (active_levels, active_buttons) = self.show.bindings.read().unwrap().active_control_ids();
        if let Some(ref mgr) = self.midi_manager {
            mgr.lock()
                .unwrap()
                .update_active_mask(active_levels, active_buttons);
        }

        let had_pgm = !self.lifecycle.snapshot().pgm.commands.is_empty();
        self.lifecycle.reset();
        let mut events = Vec::new();
        if had_pgm {
            events.push(EngineEvent::ProgrammerChanged {
                commands: Vec::new(),
                rows: Vec::new(),
            });
        }
        events.push(EngineEvent::ShowReloaded);
        self.emit_events(events);
    }

    #[cfg(test)]
    pub fn state_snapshot(&self) -> Arc<RwLock<EngineSnapshot>> {
        self.state_snapshot.clone()
    }

    fn emit_events(&self, events: Vec<EngineEvent>) {
        if events.is_empty() {
            return;
        }
        *self.state_snapshot.write().unwrap() = self.lifecycle.snapshot();
        if let Some(ref tx) = self.event_tx {
            for ev in events {
                let _ = tx.send(ev);
            }
        }
    }

    fn emit_warn(&self, msg: impl Into<String>) {
        if let Some(ref tx) = self.event_tx {
            let _ = tx.send(EngineEvent::Warn(msg.into()));
        }
    }

    fn emit_info(&self, msg: impl Into<String>) {
        if let Some(ref tx) = self.event_tx {
            let _ = tx.send(EngineEvent::Info(msg.into()));
        }
    }

    fn reconcile_lifecycle(&mut self) {
        let te_view: Vec<(Origin, Vec<ParamId>, LifecycleState)> = self
            .timed_effects
            .iter()
            .map(|te| {
                let ls = match te.phase {
                    TimedEffectPhase::Delayed => LifecycleState::Inactive,
                    TimedEffectPhase::Activating => LifecycleState::Activating,
                    TimedEffectPhase::Active => LifecycleState::Active,
                    TimedEffectPhase::Releasing => LifecycleState::Releasing,
                };
                let pids = te.params.iter().map(|(pid, _)| *pid).collect();
                (te.origin.clone(), pids, ls)
            })
            .collect();
        let (events, _) =
            self.lifecycle
                .reconcile(&self.live_workspace, &te_view, &self.playback_manager);
        self.emit_events(events);
    }

    fn sync_programmer(&mut self) {
        let rows = {
            let presets = self.show.presets.read().unwrap();
            crate::input::display::command_rows(&self.programmer.commands, &presets)
        };
        if let Some(ev) = self
            .lifecycle
            .update_programmer(self.programmer.raw_commands.clone(), rows)
        {
            self.emit_events(vec![ev]);
        }
    }

    pub fn next_deadline(&self, now: Instant, current_beat: f32, bpm: f32) -> (Option<Instant>, bool) {
        let (w_dl, w_beat) = self.live_workspace.next_deadline(now, current_beat, bpm);
        let (p_dl, p_beat) = self.playback_manager.next_deadline(now, current_beat, bpm);
        let mut earliest = match (w_dl, p_dl) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let mut has_beat = w_beat || p_beat;

        for te in &self.timed_effects {
            if let Some(dl) = te.deadline {
                has_beat |= dl.is_beat();
                if let Some(inst) = dl.wake_instant(now, current_beat, bpm) {
                    earliest = Some(match earliest {
                        Some(e) => e.min(inst),
                        None => inst,
                    });
                }
            }
        }

        for ae in self.active_executors.values() {
            if let Some(dl) = ae.release_deadline {
                has_beat |= dl.is_beat();
                if let Some(inst) = dl.wake_instant(now, current_beat, bpm) {
                    earliest = Some(match earliest {
                        Some(e) => e.min(inst),
                        None => inst,
                    });
                }
            }
        }

        for pq in &self.pending_quantized {
            has_beat |= pq.fire_at.is_beat();
            if let Some(inst) = pq.fire_at.wake_instant(now, current_beat, bpm) {
                earliest = Some(match earliest {
                    Some(e) => e.min(inst),
                    None => inst,
                });
            }
        }

        (earliest, has_beat)
    }

    /// Compute the sleep duration for the command thread, tightening beat deadline wake-ups
    /// from 20 ms to 5 ms when within 25 ms of a beat boundary.
    pub fn next_wake_duration(
        &self,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Option<std::time::Duration> {
        let (dl_opt, has_beat) = self.next_deadline(now, current_beat, bpm);
        match (dl_opt, has_beat) {
            (Some(dl), true) => {
                let rem = dl.saturating_duration_since(now);
                let cap = if rem <= std::time::Duration::from_millis(25) {
                    std::time::Duration::from_millis(5)
                } else {
                    std::time::Duration::from_millis(20)
                };
                Some(rem.min(cap))
            }
            (Some(dl), false) => Some(dl.saturating_duration_since(now)),
            (None, true) => Some(std::time::Duration::from_millis(20)),
            (None, false) => None,
        }
    }

    fn advance_quantized(&mut self, now: Instant, current_beat: f32, bpm: f32) {
        if self.pending_quantized.is_empty() {
            return;
        }
        let mut due = Vec::new();
        let mut remaining = Vec::with_capacity(self.pending_quantized.len());
        for pq in self.pending_quantized.drain(..) {
            if pq.fire_at.is_due(now, current_beat) {
                due.push(pq);
            } else {
                remaining.push(pq);
            }
        }
        self.pending_quantized = remaining;
        if due.is_empty() {
            return;
        }
        due.sort_by(|a, b| {
            a.fire_at
                .secs_from_now(now, current_beat, bpm)
                .total_cmp(&b.fire_at.secs_from_now(now, current_beat, bpm))
        });
        for pq in due {
            let (ev_now, ev_beat) = pq.fire_at.to_instant_and_beat(now, current_beat, bpm);
            self.handle_one(pq.cmd, ev_now, ev_beat, bpm, false);
            self.reconcile_lifecycle();
        }
    }

    /// Advance all due deadlines in `LiveWorkspace`, `TimedEffectEntry`, and `PlaybackManager` at `(now, current_beat, bpm)`.
    pub fn advance(&mut self, now: Instant, current_beat: f32, bpm: f32) {
        self.advance_quantized(now, current_beat, bpm);
        while let Some((ev_now, ev_beat, update)) =
            self.live_workspace.advance_next_due(now, current_beat, bpm)
        {
            {
                let list_masters = self.active_origin_masters();
                let mut ee = self.effect_engine.write().unwrap();
                Self::apply_workspace_updates_with_ee(
                    &self.live_workspace,
                    &self.fixtures,
                    &list_masters,
                    &mut self.timed_effects,
                    &mut ee,
                    update,
                    ev_now,
                    ev_beat,
                    bpm,
                );
            }
            self.reconcile_lifecycle();
        }
        self.advance_timed_effects(now, current_beat, bpm);
        self.advance_executors(now, current_beat, bpm);

        let mut triggered_any = false;
        for _ in 0..64 {
            let due_seq = self
                .playback_manager
                .advance_sequences(now, current_beat, bpm);
            let due_pending = self
                .playback_manager
                .pop_due_pending(now, current_beat, bpm);
            let due_adv = self
                .playback_manager
                .collect_due_advances(now, current_beat, bpm);
            if due_seq.is_empty() && due_pending.is_empty() && due_adv.is_empty() {
                break;
            }
            for (ev_now, ev_beat, action) in due_seq {
                triggered_any = true;
                self.execute_sequence_action(action, ev_now, ev_beat, bpm);
            }
            for (sched_time, sched_beat, action) in due_pending {
                triggered_any = true;
                self.execute_sequence_action(action, sched_time, sched_beat, bpm);
            }
            for (list_name, sched_time, sched_beat) in due_adv {
                if let Some(action) =
                    self.playback_manager
                        .advance_scheduled(&list_name, sched_time, sched_beat)
                {
                    triggered_any = true;
                    self.execute_sequence_action(action, sched_time, sched_beat, bpm);
                }
            }
        }
        if triggered_any {
            while let Some((ev_now, ev_beat, update)) =
                self.live_workspace.advance_next_due(now, current_beat, bpm)
            {
                {
                    let list_masters = self.active_origin_masters();
                    let mut ee = self.effect_engine.write().unwrap();
                    Self::apply_workspace_updates_with_ee(
                        &self.live_workspace,
                        &self.fixtures,
                        &list_masters,
                        &mut self.timed_effects,
                        &mut ee,
                        update,
                        ev_now,
                        ev_beat,
                        bpm,
                    );
                }
                self.reconcile_lifecycle();
            }
            self.advance_timed_effects(now, current_beat, bpm);
            self.advance_executors(now, current_beat, bpm);
            self.reconcile_lifecycle();
        }
    }

    fn try_queue_quantized(
        &mut self,
        cmd: &SystemCommand,
        now: Instant,
        current_beat: f32,
    ) -> Option<bool> {
        let (key, grid) = match cmd {
            SystemCommand::AddCue {
                workspace,
                cue: CueOrId::Id(id),
                ..
            } if workspace == "live" => {
                let resolved = self.resolve_cue_id(id);
                let g = self
                    .show
                    .cues
                    .read()
                    .unwrap()
                    .cues
                    .get(&resolved)
                    .and_then(|c| c.quantize)
                    .unwrap_or(self.quantize);
                (QuantizeEntityKey::Cue(resolved), g)
            }
            SystemCommand::RemoveCue { workspace, cue, .. } if workspace == "live" => {
                let resolved = self.resolve_cue_id(cue);
                let g = self
                    .show
                    .cues
                    .read()
                    .unwrap()
                    .cues
                    .get(&resolved)
                    .and_then(|c| c.quantize)
                    .unwrap_or(self.quantize);
                (QuantizeEntityKey::Cue(resolved), g)
            }
            SystemCommand::StartCueList { list, .. }
            | SystemCommand::NextCueList { list, .. }
            | SystemCommand::PrevCueList { list, .. } => {
                let g = self
                    .show
                    .cuelists
                    .read()
                    .unwrap()
                    .lists
                    .get(list)
                    .and_then(|l| l.quantize)
                    .unwrap_or(self.quantize);
                (QuantizeEntityKey::CueList(list.clone()), g)
            }
            SystemCommand::StopCueList { list, .. } if list != "all" => {
                let g = self
                    .show
                    .cuelists
                    .read()
                    .unwrap()
                    .lists
                    .get(list)
                    .and_then(|l| l.quantize)
                    .unwrap_or(self.quantize);
                (QuantizeEntityKey::CueList(list.clone()), g)
            }
            SystemCommand::TriggerExecutor { id, pressed } => {
                if crate::store::executor_store::is_system_executor_id(id) {
                    return None;
                }
                let exec_opt = self
                    .show
                    .executors
                    .read()
                    .unwrap()
                    .executors
                    .get(id)
                    .cloned();
                let Some(exec) = exec_opt else {
                    return None;
                };
                if exec.exec_type == ExecutorType::Toggle && !*pressed {
                    // Toggle button-up does nothing; don't queue or clobber a pending press.
                    return Some(true);
                }
                let g = exec.quantize.unwrap_or(self.quantize);
                (QuantizeEntityKey::Executor(id.clone()), g)
            }
            _ => return None,
        };

        let delay_dur = compute_quantize_delay(current_beat, grid)?;
        let fire_at = Deadline::from_duration(&delay_dur, now, current_beat)?;
        self.pending_quantized.retain(|p| p.key != key);
        self.pending_quantized.push(PendingQuantizedTrigger {
            key,
            fire_at,
            cmd: cmd.clone(),
        });
        Some(false)
    }

    pub fn handle(
        &mut self,
        sys_cmds: Vec<SystemCommand>,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        for sys_cmd in sys_cmds {
            self.handle_one(sys_cmd, now, current_beat, bpm, true);
        }
    }

    fn handle_one(
        &mut self,
        sys_cmd: SystemCommand,
        now: Instant,
        current_beat: f32,
        bpm: f32,
        allow_quantize: bool,
    ) {
        if let SystemCommand::Immediate(inner) = sys_cmd {
            self.handle_one(*inner, now, current_beat, bpm, false);
            return;
        }
        if let SystemCommand::SetQuantize(grid) = sys_cmd {
            self.set_quantize(grid);
            return;
        }
        if allow_quantize && self.try_queue_quantized(&sys_cmd, now, current_beat).is_some() {
            return;
        }
        for sys_cmd in std::iter::once(sys_cmd) {
            let pgm_touched = match &sys_cmd {
                SystemCommand::SwapWorkspaces => true,
                SystemCommand::ClearWorkspace { workspace, .. } => {
                    workspace == "pgm" || workspace == "all"
                }
                SystemCommand::RemoveCue { workspace, .. }
                | SystemCommand::RemoveTarget { workspace, .. }
                | SystemCommand::AddCue { workspace, .. } => workspace == "pgm",
                _ => false,
            };
            match sys_cmd {
                SystemCommand::StartCueList {
                    list,
                    playback,
                    timing,
                } => {
                    if let Some(action) = self.playback_manager.start_or_advance(
                        &list,
                        now,
                        current_beat,
                        playback,
                        &timing,
                    ) {
                        self.execute_sequence_action(action, now, current_beat, bpm);
                    }
                }
                SystemCommand::NextCueList { list, timing } => {
                    if let Some(action) =
                        self.playback_manager
                            .next_step(&list, now, current_beat, &timing)
                    {
                        self.execute_sequence_action(action, now, current_beat, bpm);
                    }
                }
                SystemCommand::PrevCueList { list, timing } => {
                    if let Some(action) =
                        self.playback_manager
                            .prev_step(&list, now, current_beat, &timing)
                    {
                        self.execute_sequence_action(action, now, current_beat, bpm);
                    }
                }
                SystemCommand::PauseCueList { list } => {
                    self.playback_manager.pause_list(&list);
                }
                SystemCommand::StopCueList {
                    list,
                    playback,
                    timing,
                } => {
                    let actions = self.playback_manager.stop_list_action(
                        &list,
                        playback,
                        &timing,
                        now,
                        current_beat,
                    );
                    for action in actions {
                        self.execute_sequence_action(action, now, current_beat, bpm);
                    }
                }
                SystemCommand::ClearWorkspace { workspace, timing } => {
                    let mut update = WorkspaceUpdate::default();
                    match workspace.as_str() {
                        "pgm" => {
                            self.programmer.clear();
                            let pgm_orig = Origin::Cue("pgm".to_string());
                            self.release_timed_effects_for_origins(
                                |o| o.is_or_child_of(&pgm_orig),
                                None,
                                CancelScheduled::MatchingOrigins,
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            );
                            update.extend(self.live_workspace.release_origin(
                                &pgm_orig,
                                None,
                                CancelScheduled::MatchingOrigins,
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            ));
                        }
                        "blind" => {
                            self.blind.clear();
                            let blind_orig = Origin::Cue("blind".to_string());
                            self.release_timed_effects_for_origins(
                                |o| o.is_or_child_of(&blind_orig),
                                None,
                                CancelScheduled::MatchingOrigins,
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            );
                            update.extend(self.live_workspace.release_origin(
                                &blind_orig,
                                None,
                                CancelScheduled::MatchingOrigins,
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            ));
                        }
                        "live" => {
                            self.freeze_all_origin_masters(bpm);
                            self.active_executors.clear();
                            self.pending_quantized.clear();
                            let _ = self.playback_manager.stop_list_action(
                                "all",
                                None,
                                &timing,
                                now,
                                current_beat,
                            );
                            self.release_timed_effects_for_origins(
                                |o| match o.root() {
                                    Origin::Default => false,
                                    Origin::Cue(id) => id != "pgm" && id != "blind",
                                    _ => true,
                                },
                                None,
                                CancelScheduled::All,
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            );
                            update.extend(self.live_workspace.release_live(
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            ));
                        }
                        "all" => {
                            self.programmer.clear();
                            self.blind.clear();
                            self.freeze_all_origin_masters(bpm);
                            self.active_executors.clear();
                            self.pending_quantized.clear();
                            let _ = self.playback_manager.stop_list_action(
                                "all",
                                None,
                                &timing,
                                now,
                                current_beat,
                            );
                            self.release_timed_effects_for_origins(
                                |o| *o != Origin::Default,
                                None,
                                CancelScheduled::All,
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            );
                            update.extend(self.live_workspace.release_all(
                                &timing,
                                now,
                                current_beat,
                                bpm,
                            ));
                        }
                        _ => {}
                    }
                    self.apply_workspace_updates(update, now, current_beat, bpm);
                }
                SystemCommand::SaveProgrammer { name, id } => {
                    let mut store = self.show.cues.write().unwrap();
                    let new_id = if let Some(i) = id {
                        if store.cues.contains_key(&i) {
                            drop(store);
                            let msg = format!("Cue ID {} already exists, cannot overwrite.", i);
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                            continue;
                        }
                        i
                    } else {
                        store.next_id()
                    };

                    let mut new_cue = Cue::new(&name, self.programmer.commands.clone());
                    new_cue.commands = self.programmer.raw_commands.clone();
                    store.cues.insert(new_id.clone(), new_cue);
                    drop(store);
                    self.show.save_cues();
                    log::info!("Saved as {} [{}]", new_id, name);
                    self.emit_info(format!("Saved cue {} ({})", new_id, name));
                }
                SystemCommand::SaveGroup { name, id } => {
                    let name = name.trim().to_string();
                    if let Err(msg) = crate::store::id::validate_entity_name(&name) {
                        log::warn!("{}", msg);
                        self.emit_warn(msg);
                        continue;
                    }
                    if let Some(ref i) = id {
                        if !crate::store::id::is_valid_int_id(i) {
                            let msg = format!("Invalid group id for save: g{}", i);
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                            continue;
                        }
                    }

                    let fixtures = self.collect_programmer_group_fixtures();
                    if fixtures.is_empty() {
                        let msg =
                            "No active fixtures in Programmer to save as group.".to_string();
                        log::warn!("{}", msg);
                        self.emit_warn(msg);
                        continue;
                    }

                    let mut store = self.show.groups.write().unwrap();
                    let new_id = if let Some(i) = id {
                        if store.groups.contains_key(&i) {
                            drop(store);
                            let msg = format!("Group ID {} already exists, cannot overwrite.", i);
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                            continue;
                        }
                        i
                    } else {
                        store.next_id()
                    };

                    store.groups.insert(
                        new_id.clone(),
                        crate::store::group_store::Group {
                            name: name.clone(),
                            fixtures,
                        },
                    );
                    drop(store);

                    if let Err(e) = self.show.save_groups() {
                        log::warn!("{}", e);
                        self.emit_warn(e);
                    }
                    log::info!("Saved group {} [{}]", new_id, name);
                    self.emit_info(format!("Saved group {} ({})", new_id, name));
                }
                SystemCommand::SwapWorkspaces => {
                    std::mem::swap(&mut self.programmer, &mut self.blind);
                    let pgm_orig = Origin::Cue("pgm".to_string());
                    self.release_timed_effects_for_origins(
                        |o| o.is_or_child_of(&pgm_orig),
                        None,
                        CancelScheduled::MatchingOrigins,
                        &TimingSpec::default(),
                        now,
                        current_beat,
                        bpm,
                    );
                    let mut update = self.live_workspace.release_origin(
                        &pgm_orig,
                        None,
                        CancelScheduled::MatchingOrigins,
                        &TimingSpec::default(),
                        now,
                        current_beat,
                        bpm,
                    );
                    let flat = self.flatten_commands(
                        &pgm_orig,
                        &self.programmer.commands.clone(),
                        &TimingSpec::default(),
                        false,
                    );
                    let _ = self.activate_flat_commands_into(
                        self.programmer_priority,
                        &flat,
                        &mut update,
                        now,
                        current_beat,
                        bpm,
                    );
                    self.apply_workspace_updates(update, now, current_beat, bpm);
                }
                SystemCommand::RemoveCue {
                    workspace,
                    cue: cue_id,
                    timing,
                } => {
                    let resolved_id = self.resolve_cue_id(&cue_id);
                    if workspace == "pgm" {
                        {
                            let store = self.show.cues.read().unwrap();
                            self.programmer.remove_origin(&resolved_id, &store);
                        }
                        {
                            let store = self.show.cues.read().unwrap();
                            self.programmer.remove_origin(&resolved_id, &store);
                        }
                        let pgm_orig = Origin::Cue("pgm".to_string());
                        let pgm_child = Origin::child(&pgm_orig, &resolved_id);
                        self.programmer.cue_params.remove(&resolved_id);
                        self.release_timed_effects_for_origins(
                            |o| o.is_or_child_of(&pgm_child),
                            None,
                            CancelScheduled::MatchingOrigins,
                            &timing,
                            now,
                            current_beat,
                            bpm,
                        );
                        let update = self.live_workspace.release_origin(
                            &pgm_child,
                            None,
                            CancelScheduled::MatchingOrigins,
                            &timing,
                            now,
                            current_beat,
                            bpm,
                        );
                        self.apply_workspace_updates(update, now, current_beat, bpm);
                    } else if workspace == "blind" {
                        {
                            let store = self.show.cues.read().unwrap();
                            self.blind.remove_origin(&resolved_id, &store);
                        }
                        self.blind.cue_params.remove(&resolved_id);
                    } else {
                        let origin = Origin::Cue(resolved_id);
                        self.release_timed_effects_for_origins(
                            |o| o.is_or_child_of(&origin),
                            None,
                            CancelScheduled::MatchingOrigins,
                            &timing,
                            now,
                            current_beat,
                            bpm,
                        );
                        let update = self.live_workspace.release_origin(
                            &origin,
                            None,
                            CancelScheduled::MatchingOrigins,
                            &timing,
                            now,
                            current_beat,
                            bpm,
                        );
                        self.apply_workspace_updates(update, now, current_beat, bpm);
                    }
                }
                SystemCommand::RemoveTarget {
                    workspace,
                    target,
                    timing,
                } => {
                    if workspace == "pgm" {
                        let pgm_orig = Origin::Cue("pgm".to_string());
                        let flat_before: Vec<_> = self
                            .flatten_commands(
                                &pgm_orig,
                                &self.programmer.commands,
                                &TimingSpec::default(),
                                false,
                            )
                            .into_iter()
                            .filter(|(o, _, _)| o == &pgm_orig)
                            .collect();
                        let (before_vals, before_fx) = self.collect_covered_state(&flat_before);
                        let before_pids: HashSet<ParamId> = before_vals
                            .keys()
                            .copied()
                            .chain(before_fx.iter().copied())
                            .collect();

                        let changed = {
                            let presets = self.show.presets.read().unwrap();
                            let groups = self.show.groups.read().unwrap();
                            self.programmer
                                .remove_target(&target, &presets, &groups, &self.fixtures)
                        };

                        if changed && !before_pids.is_empty() {
                            let flat_after: Vec<_> = self
                                .flatten_commands(
                                    &pgm_orig,
                                    &self.programmer.commands,
                                    &TimingSpec::default(),
                                    false,
                                )
                                .into_iter()
                                .filter(|(o, _, _)| o == &pgm_orig)
                                .collect();
                            let (after_vals, after_fx) = self.collect_covered_state(&flat_after);

                            let to_release: HashSet<ParamId> = before_pids
                                .iter()
                                .copied()
                                .filter(|pid| {
                                    !after_vals.contains_key(pid) && !after_fx.contains(pid)
                                })
                                .collect();
                            let fx_to_release: HashSet<ParamId> = before_fx
                                .iter()
                                .copied()
                                .filter(|pid| !after_fx.contains(pid))
                                .collect();

                            let mut update = WorkspaceUpdate::default();
                            if !fx_to_release.is_empty() {
                                self.release_timed_effects_for_origins(
                                    |o| o == &pgm_orig,
                                    Some(&fx_to_release),
                                    CancelScheduled::None,
                                    &timing,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                            }
                            if !to_release.is_empty() {
                                update.extend(self.live_workspace.release_exact_origin(
                                    &pgm_orig,
                                    Some(&to_release),
                                    CancelScheduled::None,
                                    &timing,
                                    now,
                                    current_beat,
                                    bpm,
                                ));
                            }

                            for pid in before_pids {
                                if let Some((param, val, env)) = after_vals.get(&pid) {
                                    let val_changed = before_vals
                                        .get(&pid)
                                        .map(|(_, prev_v, _)| (*prev_v - *val).abs() > 1e-4)
                                        .unwrap_or(true);
                                    if before_fx.contains(&pid) || val_changed {
                                        update.extend(self.live_workspace.activate(
                                            pid,
                                            param,
                                            pgm_orig.clone(),
                                            self.programmer_priority,
                                            *val,
                                            env.clone(),
                                            now,
                                            current_beat,
                                            bpm,
                                        ));
                                    }
                                }
                            }

                            self.apply_workspace_updates(update, now, current_beat, bpm);
                        }
                    } else if workspace == "blind" {
                        let presets = self.show.presets.read().unwrap();
                        let groups = self.show.groups.read().unwrap();
                        self.blind
                            .remove_target(&target, &presets, &groups, &self.fixtures);
                    }
                }
                SystemCommand::AddCue {
                    workspace,
                    cue: cue_or_id,
                    playback,
                    timing: cli_timing,
                } => {
                    match cue_or_id {
                        CueOrId::Id(id) if id == "blind" && workspace == "live" => {
                            let cmds = self.blind.commands.clone();
                            self.blind.clear();
                            let blind_orig = Origin::Cue("blind".to_string());
                            let flat = self.flatten_commands(&blind_orig, &cmds, &cli_timing, false);
                            let (update, _) = self.activate_flat_commands(
                                self.blind_priority,
                                &flat,
                                now,
                                current_beat,
                                bpm,
                            );
                            self.apply_workspace_updates(update, now, current_beat, bpm);
                        }
                        CueOrId::Id(id) => {
                            let resolved_id = self.resolve_cue_id(&id);
                            let cue_opt = self
                                .show
                                .cues
                                .read()
                                .unwrap()
                                .cues
                                .get(&resolved_id)
                                .cloned();
                            if let Some(cue) = cue_opt {
                                if workspace == "pgm" {
                                    let inc_cmd = TimedCommand::new(
                                        Command::IncludeCue {
                                            cue: resolved_id.clone(),
                                        },
                                        cli_timing.clone(),
                                    );
                                    {
                                        let store = self.show.cues.read().unwrap();
                                        self.programmer.remove_origin(&resolved_id, &store);
                                    }
                                    self.programmer.commands.push(inc_cmd);
                                    self.programmer.rebuild_raw_commands();

                                    let effective_cue_timing =
                                        cue.timing_spec().overridden(&cli_timing);
                                    let pgm_orig = Origin::Cue("pgm".to_string());
                                    let child_orig = Origin::child(&pgm_orig, &resolved_id);
                                    let flat = self.flatten_commands(
                                        &child_orig,
                                        &cue.parsed_commands,
                                        &effective_cue_timing,
                                        cue.override_times,
                                    );
                                    let (update, touched) = self.activate_flat_commands(
                                        self.programmer_priority,
                                        &flat,
                                        now,
                                        current_beat,
                                        bpm,
                                    );
                                    self.programmer.cue_params.insert(resolved_id, touched);
                                    self.apply_workspace_updates(update, now, current_beat, bpm);
                                } else if workspace == "blind" {
                                    let inc_cmd = TimedCommand::new(
                                        Command::IncludeCue {
                                            cue: resolved_id.clone(),
                                        },
                                        cli_timing.clone(),
                                    );
                                    {
                                        let store = self.show.cues.read().unwrap();
                                        self.blind.remove_origin(&resolved_id, &store);
                                    }
                                    let covered = self.collect_covered_params(&[inc_cmd.clone()]);
                                    self.blind.commands.push(inc_cmd);
                                    self.blind.rebuild_raw_commands();
                                    self.blind.cue_params.insert(resolved_id, covered);
                                } else {
                                    // Live activation: use Cue ID as Origin so `stop qN` always matches (#4)
                                    let origin = match &playback {
                                        Some(pb) => Origin::Playback(pb.clone()),
                                        None => Origin::Cue(resolved_id),
                                    };
                                    // D2: CLI timing overrides persisted cue timing for this run, then respects `cue.override_times`
                                    let effective_cue_timing =
                                        cue.timing_spec().overridden(&cli_timing);
                                    let flat = self.flatten_commands(
                                        &origin,
                                        &cue.parsed_commands,
                                        &effective_cue_timing,
                                        cue.override_times,
                                    );
                                    let eff_priority = cue.priority.max(
                                        playback
                                            .as_deref()
                                            .map(|pb| self.playback_priority(pb))
                                            .unwrap_or(0),
                                    );
                                    let (update, _) = self.activate_flat_commands(
                                        eff_priority,
                                        &flat,
                                        now,
                                        current_beat,
                                        bpm,
                                    );
                                    self.apply_workspace_updates(update, now, current_beat, bpm);
                                }
                            }
                        }
                        CueOrId::Cue(cue) => {
                            if workspace == "pgm" {
                                {
                                    let presets = self.show.presets.read().unwrap();
                                    for cmd in &cue.parsed_commands {
                                        self.programmer.apply_command(cmd.clone(), &presets);
                                    }
                                }
                                let pgm_orig = Origin::Cue("pgm".to_string());
                                let effective_timing = cue.timing_spec().overridden(&cli_timing);
                                let flat = self.flatten_commands(
                                    &pgm_orig,
                                    &cue.parsed_commands,
                                    &effective_timing,
                                    cue.override_times,
                                );
                                let (update, _) = self.activate_flat_commands(
                                    self.programmer_priority,
                                    &flat,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                                self.apply_workspace_updates(update, now, current_beat, bpm);
                            } else if workspace == "blind" {
                                let presets = self.show.presets.read().unwrap();
                                for cmd in &cue.parsed_commands {
                                    self.blind.apply_command(cmd.clone(), &presets);
                                }
                            } else {
                                let origin = match &playback {
                                    Some(pb) => Origin::Playback(pb.clone()),
                                    None => Origin::Cue(cue.name.clone()),
                                };
                                let effective_timing = cue.timing_spec().overridden(&cli_timing);
                                let flat = self.flatten_commands(
                                    &origin,
                                    &cue.parsed_commands,
                                    &effective_timing,
                                    cue.override_times,
                                );
                                let eff_priority = cue.priority.max(
                                    playback
                                        .as_deref()
                                        .map(|pb| self.playback_priority(pb))
                                        .unwrap_or(0),
                                );
                                let (update, _) = self.activate_flat_commands(
                                    eff_priority,
                                    &flat,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                                self.apply_workspace_updates(update, now, current_beat, bpm);
                            }
                        }
                    }
                }
                SystemCommand::TriggerExecutor { id, pressed } => {
                    let id = if crate::store::executor_store::is_system_executor_id(&id) {
                        crate::store::executor_store::DBO_EXECUTOR_ID.to_string()
                    } else {
                        id
                    };
                    let exec_opt = self
                        .show
                        .executors
                        .read()
                        .unwrap()
                        .executors
                        .get(&id)
                        .cloned();
                    let Some(exec) = exec_opt else {
                        continue;
                    };

                    enum ExecAction {
                        Activate,
                        Deactivate,
                        None,
                    }

                    let cur_phase = self.active_executors.get(&id).map(|a| a.phase);
                    let action = match exec.exec_type {
                        ExecutorType::Button => {
                            if pressed {
                                ExecAction::Activate
                            } else if cur_phase == Some(ExecutorPhase::Active) {
                                ExecAction::Deactivate
                            } else {
                                ExecAction::None
                            }
                        }
                        ExecutorType::Toggle => {
                            if !pressed {
                                ExecAction::None
                            } else if cur_phase == Some(ExecutorPhase::Active) {
                                ExecAction::Deactivate
                            } else {
                                ExecAction::Activate
                            }
                        }
                    };

                    match action {
                        ExecAction::Activate => {
                            let already_active = cur_phase == Some(ExecutorPhase::Active);
                            self.active_executors.insert(
                                id.clone(),
                                ActiveExecutor {
                                    phase: ExecutorPhase::Active,
                                    release_deadline: None,
                                },
                            );
                            if !already_active {
                                if let Some(ref on_cmd) = exec.on_cmd {
                                    let exec_timing = TimingSpec {
                                        ease_in: exec.ease_in.clone(),
                                        ..Default::default()
                                    };
                                    self.execute_executor_cmd(
                                        &id,
                                        exec.priority,
                                        on_cmd,
                                        &exec_timing,
                                        now,
                                        current_beat,
                                        bpm,
                                    );
                                }
                            }
                        }
                        ExecAction::Deactivate => {
                            if let Some(ref off_cmd) = exec.off_cmd {
                                self.active_executors.remove(&id);
                                let exec_timing = TimingSpec {
                                    ease_in: exec.ease_out.clone(),
                                    ease_out: exec.ease_out.clone(),
                                    ..Default::default()
                                };
                                self.execute_executor_cmd(
                                    &id,
                                    exec.priority,
                                    off_cmd,
                                    &exec_timing,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                            } else {
                                let ease_out =
                                    exec.ease_out.clone().unwrap_or_else(EffectDuration::zero);
                                if ease_out.is_zero() {
                                    self.finish_executor_release(&id, now, current_beat, bpm);
                                } else {
                                    let origin = Origin::Executor(id.clone());
                                    let release_timing = TimingSpec {
                                        ease_out: Some(ease_out.clone()),
                                        ..Default::default()
                                    };
                                    let owned_lists = self.playback_manager.lists_for_origin(&origin);
                                    if !owned_lists.is_empty() {
                                        for list_name in owned_lists {
                                            let actions = self.playback_manager.stop_list_action(
                                                &list_name,
                                                None,
                                                &release_timing,
                                                now,
                                                current_beat,
                                            );
                                            for action in actions {
                                                self.execute_sequence_action(
                                                    action,
                                                    now,
                                                    current_beat,
                                                    bpm,
                                                );
                                            }
                                        }
                                    } else {
                                        self.release_timed_effects_for_origins(
                                            |o| o.is_or_child_of(&origin),
                                            None,
                                            CancelScheduled::MatchingOrigins,
                                            &release_timing,
                                            now,
                                            current_beat,
                                            bpm,
                                        );
                                        let update = self.live_workspace.release_origin(
                                            &origin,
                                            None,
                                            CancelScheduled::MatchingOrigins,
                                            &release_timing,
                                            now,
                                            current_beat,
                                            bpm,
                                        );
                                        self.apply_workspace_updates(
                                            update,
                                            now,
                                            current_beat,
                                            bpm,
                                        );
                                    }
                                    let dl =
                                        Deadline::from_duration(&ease_out, now, current_beat);
                                    if let Some(ae) = self.active_executors.get_mut(&id) {
                                        ae.phase = ExecutorPhase::Releasing;
                                        ae.release_deadline = dl;
                                    }
                                }
                            }
                        }
                        ExecAction::None => {}
                    }
                }
                SystemCommand::LoadStore { target, path } => {
                    let path_ref = path.as_deref().map(std::path::Path::new);
                    match self.reload(target, path_ref) {
                        Ok(()) => {
                            let what = match target {
                                crate::store::show::LoadTarget::Show => "show".to_string(),
                                crate::store::show::LoadTarget::Store(k) => {
                                    k.filename().trim_end_matches(".json").to_string()
                                }
                            };
                            let msg = match path {
                                Some(p) => format!("Loaded {} from {}", what, p),
                                None => format!("Loaded {}", what),
                            };
                            self.emit_info(msg);
                        }
                        Err(e) => {
                            log::warn!("LoadStore failed: {}", e);
                            self.emit_warn(e);
                        }
                    }
                }
                SystemCommand::Midi(midi_cmd) => {
                    use crate::engine::command::MidiCommand;
                    use crate::input::midi::MidiManager;

                    match midi_cmd {
                        MidiCommand::List => match MidiManager::list_input_ports() {
                            Ok(ports) => {
                                let msg = if ports.is_empty() {
                                    "No MIDI input ports found".to_string()
                                } else {
                                    format!("MIDI input ports: {}", ports.join(", "))
                                };
                                log::info!("{}", msg);
                                self.emit_info(msg);
                            }
                            Err(e) => {
                                log::warn!("{}", e);
                                self.emit_warn(e);
                            }
                        },
                        MidiCommand::Status => match self.midi_manager {
                            Some(ref mgr_arc) => {
                                let statuses = mgr_arc.lock().unwrap().status();
                                let msg = if statuses.is_empty() {
                                    "No MIDI devices configured".to_string()
                                } else {
                                    statuses
                                        .iter()
                                        .map(|s| {
                                            let state = match &s.connected_port {
                                                Some(p) => format!("connected ({})", p),
                                                None => "disconnected".to_string(),
                                            };
                                            match &s.last_error {
                                                Some(err) => format!(
                                                    "{} [surface={}] {} (err: {})",
                                                    s.id, s.surface, state, err
                                                ),
                                                None => format!(
                                                    "{} [surface={}] {}",
                                                    s.id, s.surface, state
                                                ),
                                            }
                                        })
                                        .collect::<Vec<_>>()
                                        .join("; ")
                                };
                                log::info!("MIDI status: {}", msg);
                                self.emit_info(format!("MIDI status: {}", msg));
                            }
                            None => {
                                let msg = "MIDI manager not initialized".to_string();
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                            }
                        },
                        MidiCommand::Connect { id } => match self.midi_manager {
                            Some(ref mgr_arc) => {
                                let mut mgr = mgr_arc.lock().unwrap();
                                if id.eq_ignore_ascii_case("all") {
                                    let ids = mgr.enabled_device_ids();
                                    let mut ok = Vec::new();
                                    let mut errs = Vec::new();
                                    for dev_id in ids {
                                        match mgr.connect_device(&dev_id) {
                                            Ok(port) => ok.push(format!("{} -> {}", dev_id, port)),
                                            Err(e) => errs.push(format!("{}: {}", dev_id, e)),
                                        }
                                    }
                                    if !ok.is_empty() {
                                        let msg = format!("MIDI connected: {}", ok.join(", "));
                                        log::info!("{}", msg);
                                        self.emit_info(msg);
                                    }
                                    if !errs.is_empty() {
                                        let msg = format!("MIDI connect errors: {}", errs.join("; "));
                                        log::warn!("{}", msg);
                                        self.emit_warn(msg);
                                    } else if ok.is_empty() {
                                        let msg = "No enabled MIDI devices to connect".to_string();
                                        log::info!("{}", msg);
                                        self.emit_info(msg);
                                    }
                                } else {
                                    match mgr.connect_device(&id) {
                                        Ok(port) => {
                                            let msg = format!("MIDI connected '{}' -> '{}'", id, port);
                                            log::info!("{}", msg);
                                            self.emit_info(msg);
                                        }
                                        Err(e) => {
                                            log::warn!("{}", e);
                                            self.emit_warn(e);
                                        }
                                    }
                                }
                            }
                            None => {
                                let msg = "MIDI manager not initialized".to_string();
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                            }
                        },
                        MidiCommand::Disconnect { id } => match self.midi_manager {
                            Some(ref mgr_arc) => {
                                let mut mgr = mgr_arc.lock().unwrap();
                                if id.eq_ignore_ascii_case("all") {
                                    let ids = mgr.device_ids();
                                    for dev_id in &ids {
                                        let _ = mgr.disconnect_device(dev_id);
                                    }
                                    let msg = format!("MIDI disconnected {} device(s)", ids.len());
                                    log::info!("{}", msg);
                                    self.emit_info(msg);
                                } else {
                                    match mgr.disconnect_device(&id) {
                                        Ok(()) => {
                                            let msg = format!("MIDI disconnected '{}'", id);
                                            log::info!("{}", msg);
                                            self.emit_info(msg);
                                        }
                                        Err(e) => {
                                            log::warn!("{}", e);
                                            self.emit_warn(e);
                                        }
                                    }
                                }
                            }
                            None => {
                                let msg = "MIDI manager not initialized".to_string();
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                            }
                        },
                        MidiCommand::SetSurface { id, surface } => match self.midi_manager {
                            Some(ref mgr_arc) => {
                                match mgr_arc.lock().unwrap().set_surface(&id, &surface) {
                                    Ok(()) => {
                                        let msg = format!(
                                            "MIDI device '{}' surface set to '{}'",
                                            id, surface
                                        );
                                        log::info!("{}", msg);
                                        self.emit_info(msg);
                                    }
                                    Err(e) => {
                                        log::warn!("{}", e);
                                        self.emit_warn(e);
                                    }
                                }
                            }
                            None => {
                                let msg = "MIDI manager not initialized".to_string();
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                            }
                        },
                    }
                }
                SystemCommand::Output(out_cmd) => {
                    use crate::engine::command::OutputCommand;

                    let Some(mgr_arc) = self.output_manager.clone() else {
                        let msg = "Output manager not initialized".to_string();
                        log::warn!("{}", msg);
                        self.emit_warn(msg);
                        continue;
                    };

                    match out_cmd {
                        OutputCommand::Status => {
                            let statuses = mgr_arc.lock().unwrap().status();
                            let msg = if statuses.is_empty() {
                                "No outputs configured".to_string()
                            } else {
                                statuses
                                    .iter()
                                    .map(|s| {
                                        let state = if s.active {
                                            "active"
                                        } else if !s.enabled {
                                            "disabled"
                                        } else {
                                            "inactive"
                                        };
                                        let routes = s.routes.join(", ");
                                        match &s.last_error {
                                            Some(err) => format!(
                                                "{} [{} -> {}, {}] {} (err: {})",
                                                s.id, s.kind, s.target, routes, state, err
                                            ),
                                            None => format!(
                                                "{} [{} -> {}, {}] {}",
                                                s.id, s.kind, s.target, routes, state
                                            ),
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            };
                            log::info!("Output status: {}", msg);
                            self.emit_info(format!("Output status: {}", msg));
                        }
                        OutputCommand::Enable { id } => {
                            let res = {
                                let mut mgr = mgr_arc.lock().unwrap();
                                mgr.set_enabled(&id, true).map(|()| {
                                    mgr.status()
                                        .into_iter()
                                        .find(|s| s.id.eq_ignore_ascii_case(&id))
                                        .and_then(|s| s.last_error)
                                })
                            };
                            match res {
                                Ok(Some(err)) => {
                                    let msg = format!("Enabled output '{}' with error: {}", id, err);
                                    log::warn!("{}", msg);
                                    self.emit_warn(msg);
                                    self.emit_events(vec![EngineEvent::ShowReloaded]);
                                }
                                Ok(None) => {
                                    let msg = format!("Enabled output '{}'", id);
                                    log::info!("{}", msg);
                                    self.emit_info(msg);
                                    self.emit_events(vec![EngineEvent::ShowReloaded]);
                                }
                                Err(e) => {
                                    log::warn!("{}", e);
                                    self.emit_warn(e);
                                }
                            }
                        }
                        OutputCommand::Disable { id } => {
                            let res = mgr_arc.lock().unwrap().set_enabled(&id, false);
                            match res {
                                Ok(()) => {
                                    let msg = format!("Disabled output '{}'", id);
                                    log::info!("{}", msg);
                                    self.emit_info(msg);
                                    self.emit_events(vec![EngineEvent::ShowReloaded]);
                                }
                                Err(e) => {
                                    log::warn!("{}", e);
                                    self.emit_warn(e);
                                }
                            }
                        }
                        OutputCommand::Restart { id } => {
                            let res = {
                                let mut mgr = mgr_arc.lock().unwrap();
                                mgr.restart(&id).map(|()| {
                                    mgr.status()
                                        .into_iter()
                                        .find(|s| s.id.eq_ignore_ascii_case(&id))
                                        .and_then(|s| s.last_error)
                                })
                            };
                            match res {
                                Ok(Some(err)) => {
                                    let msg = format!("Restarted output '{}' with error: {}", id, err);
                                    log::warn!("{}", msg);
                                    self.emit_warn(msg);
                                    self.emit_events(vec![EngineEvent::ShowReloaded]);
                                }
                                Ok(None) => {
                                    let msg = format!("Restarted output '{}'", id);
                                    log::info!("{}", msg);
                                    self.emit_info(msg);
                                    self.emit_events(vec![EngineEvent::ShowReloaded]);
                                }
                                Err(e) => {
                                    log::warn!("{}", e);
                                    self.emit_warn(e);
                                }
                            }
                        }
                        OutputCommand::Reload => {
                            let res = mgr_arc.lock().unwrap().reload();
                            match res {
                                Ok((count, changed_u)) => {
                                    let msg = format!("Reloaded outputs config ({} output(s))", count);
                                    log::info!("{}", msg);
                                    self.emit_info(msg);
                                    if let Some(new_u) = changed_u {
                                        let w = format!(
                                            "outputs.json universe_count changed to {}; restart svetd to resize engine universes",
                                            new_u
                                        );
                                        log::warn!("{}", w);
                                        self.emit_warn(w);
                                    }
                                    self.emit_events(vec![EngineEvent::ShowReloaded]);
                                }
                                Err(e) => {
                                    log::warn!("{}", e);
                                    self.emit_warn(e);
                                }
                            }
                        }
                    }
                }
                SystemCommand::Osc(osc_cmd) => {
                    use crate::engine::command::OscCommand;

                    let Some(mgr_arc) = self.osc_manager.clone() else {
                        let msg = "OSC manager not initialized".to_string();
                        log::warn!("{}", msg);
                        self.emit_warn(msg);
                        continue;
                    };

                    match osc_cmd {
                        OscCommand::Status => {
                            let st = mgr_arc.lock().unwrap().status();
                            let state = if st.active {
                                "active"
                            } else if !st.enabled {
                                "disabled"
                            } else {
                                "inactive"
                            };
                            let addr = st
                                .bound_addr
                                .unwrap_or_else(|| format!("{}:{}", st.bind, st.port));
                            let mappings = if st.mappings.is_empty() {
                                "none".to_string()
                            } else {
                                st.mappings
                                    .iter()
                                    .map(|m| {
                                        if m.enabled {
                                            format!("{} ({} rules)", m.id, m.rule_count)
                                        } else {
                                            format!("{} (disabled, {} rules)", m.id, m.rule_count)
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            let msg = match st.last_error {
                                Some(err) => format!(
                                    "OSC status: {} on {} [mappings: {}] (err: {})",
                                    state, addr, mappings, err
                                ),
                                None => format!(
                                    "OSC status: {} on {} [mappings: {}]",
                                    state, addr, mappings
                                ),
                            };
                            log::info!("{}", msg);
                            self.emit_info(msg);
                        }
                        OscCommand::Reload => {
                            let res = mgr_arc.lock().unwrap().reload();
                            match res {
                                Ok(st) => {
                                    if let Some(err) = st.last_error {
                                        let msg = format!("Reloaded OSC config with error: {}", err);
                                        log::warn!("{}", msg);
                                        self.emit_warn(msg);
                                    } else {
                                        let enabled_count =
                                            st.mappings.iter().filter(|m| m.enabled).count();
                                        let msg = if st.active {
                                            let addr = st
                                                .bound_addr
                                                .unwrap_or_else(|| format!("{}:{}", st.bind, st.port));
                                            format!(
                                                "Reloaded OSC config: active on {} ({} enabled mapping(s))",
                                                addr, enabled_count
                                            )
                                        } else {
                                            format!(
                                                "Reloaded OSC config: disabled ({} enabled mapping(s))",
                                                enabled_count
                                            )
                                        };
                                        log::info!("{}", msg);
                                        self.emit_info(msg);
                                    }
                                }
                                Err(e) => {
                                    let msg = format!("Failed to reload OSC config: {}", e);
                                    log::warn!("{}", msg);
                                    self.emit_warn(msg);
                                }
                            }
                        }
                    }
                }
                SystemCommand::SetTransient {
                    target,
                    value,
                    ease,
                } => {
                    if let crate::input::SyncTarget::GlobalParam { ref name } = target {
                        if name.eq_ignore_ascii_case("quantize") {
                            if ease.as_ref().is_some_and(|d| !d.is_zero()) {
                                let msg = "Quantize cannot be eased".to_string();
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                                continue;
                            }
                            let Some(grid) = crate::settings::QuantizeGrid::from_beats_f32(value)
                            else {
                                let msg = format!("Invalid quantize value '{}'", value);
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                                continue;
                            };
                            self.set_quantize(grid);
                            if let Some(ref stx) = self.sync_tx {
                                let _ = stx.send(crate::input::SyncEvent {
                                    target: crate::input::SyncTarget::GlobalParam {
                                        name: "quantize".to_string(),
                                    },
                                    value: grid.to_beats_f32(),
                                    source: crate::input::InputTriggerSource::Cli,
                                });
                            }
                            continue;
                        }
                        let Some((canonical, min, max)) =
                            crate::engine::resolve_global_param_meta(&self.show, name)
                        else {
                            let msg = format!("Unknown global parameter '{}'", name);
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                            continue;
                        };
                        let clamped = crate::engine::clamp_opt(value, min, max);
                        if let Some(dur) = ease {
                            if !dur.is_zero() {
                                if canonical == "tempo" {
                                    let msg = "Tempo cannot be eased; set directly (e.g. //tempo=128)"
                                        .to_string();
                                    log::warn!("{}", msg);
                                    self.emit_warn(msg);
                                    continue;
                                }
                                let key = format!("global.{}", canonical);
                                let found = {
                                    let mut ee = self.effect_engine.write().unwrap();
                                    if let Some(pid) = ee.registry.lookup(&key) {
                                        let start = ee.current_slot0_val(pid);
                                        ee.clear_eases_for(pid);
                                        ee.add_effect_at(
                                            pid,
                                            EffectFn::Ease {
                                                from_val: Some(start),
                                                to_val: clamped,
                                                duration: dur,
                                                easing: self.default_easing,
                                            },
                                            MathOp::Replace,
                                            0.0,
                                            Origin::Cue("__global__".to_string()),
                                            current_beat,
                                            false,
                                            now,
                                        );
                                        ee.recompute_param_fx(pid, bpm);
                                        if let Some(p) = ee.registry.get_param(pid) {
                                            p.store(clamped);
                                        }
                                        ee.recompute_followers_of(pid, bpm);
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if found {
                                    if let Some(ref stx) = self.sync_tx {
                                        let _ = stx.send(crate::input::SyncEvent {
                                            target: crate::input::SyncTarget::GlobalParam {
                                                name: canonical,
                                            },
                                            value: clamped,
                                            source: crate::input::InputTriggerSource::Cli,
                                        });
                                    }
                                } else {
                                    let msg =
                                        format!("Global parameter '{}' is not registered", key);
                                    log::warn!("{}", msg);
                                    self.emit_warn(msg);
                                }
                                continue;
                            }
                        }
                        if let Some(ref tx) = self.input_tx {
                            let _ = tx.send(crate::input::InputCommand::Direct {
                                target: crate::input::SyncTarget::GlobalParam { name: canonical },
                                value: clamped,
                                source: crate::input::InputTriggerSource::Cli,
                            });
                        } else {
                            let msg = "Input bus is not connected".to_string();
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                        }
                        continue;
                    }
                    if let Some(ref tx) = self.input_tx {
                        let _ = tx.send(crate::input::InputCommand::Direct {
                            target,
                            value,
                            source: crate::input::InputTriggerSource::Cli,
                        });
                    } else {
                        let msg = "Input bus is not connected".to_string();
                        log::warn!("{}", msg);
                        self.emit_warn(msg);
                    }
                }
                SystemCommand::SetStoreProperty {
                    store,
                    id,
                    path,
                    value,
                } => match self.set_store_property(store, &id, &path, &value) {
                    Ok(()) => {
                        let store_name = store.filename().trim_end_matches(".json");
                        self.emit_info(format!("Updated /{}/{}/{}", store_name, id, path.join("/")));
                    }
                    Err(e) => {
                        log::warn!("{}", e);
                        self.emit_warn(e);
                    }
                },
                SystemCommand::SetQuantize(_) | SystemCommand::Immediate(_) => unreachable!(),
            }
            self.reconcile_lifecycle();
            if pgm_touched {
                self.sync_programmer();
            }
        }
    }

    fn ensure_list_master(&self, list_name: &str) -> (ParamId, Arc<FloatParam>) {
        let key = format!("cl.{}.master", list_name);
        let mut ee = self.effect_engine.write().unwrap();
        if let Some(pid) = ee.registry.lookup(&key) {
            let param = ee.registry.get_param(pid).unwrap().clone();
            return (pid, param);
        }
        let param = Arc::new(FloatParam::new(1.0));
        let pid = ee
            .registry
            .register(key, param.clone(), ParamCategory::Global);
        (pid, param)
    }

    fn active_origin_masters(&self) -> HashMap<Origin, Vec<ParamId>> {
        let mut map: HashMap<Origin, Vec<ParamId>> = HashMap::new();
        let ee = self.effect_engine.read().unwrap();
        for (list_name, active) in &self.playback_manager.active_lists {
            let key = format!("cl.{}.master", list_name);
            if let Some(pid) = ee.registry.lookup(&key) {
                map.entry(active.origin()).or_default().push(pid);
            }
        }
        map
    }

    fn set_list_master_ease(
        &self,
        list_name: &str,
        from: Option<f32>,
        to: f32,
        duration: &EffectDuration,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        let (pid, param) = self.ensure_list_master(list_name);
        let mut ee = self.effect_engine.write().unwrap();
        if duration.is_zero() {
            ee.clear_eases_for(pid);
            param.store_without_timestamp(to);
            ee.recompute_param_fx(pid, bpm);
        } else {
            let start = from.unwrap_or_else(|| ee.current_slot0_val(pid));
            ee.add_effect_at(
                pid,
                EffectFn::Ease {
                    from_val: Some(start),
                    to_val: to,
                    duration: duration.clone(),
                    easing: self.default_easing,
                },
                MathOp::Replace,
                0.0,
                Origin::CueList(list_name.to_string()),
                current_beat,
                false,
                now,
            );
            ee.recompute_param_fx(pid, bpm);
            param.store_without_timestamp(to);
        }
        ee.recompute_followers_of(pid, bpm);
    }

    fn freeze_all_origin_masters(&self, bpm: f32) {
        let keys: Vec<String> = self
            .playback_manager
            .active_lists
            .keys()
            .map(|name| format!("cl.{}.master", name))
            .collect();
        let mut ee = self.effect_engine.write().unwrap();
        for key in keys {
            if let Some(pid) = ee.registry.lookup(&key) {
                let cur = ee.current_slot0_val(pid);
                ee.clear_eases_for(pid);
                if let Some(p) = ee.registry.get_param(pid).cloned() {
                    p.store_without_timestamp(cur);
                }
                ee.recompute_param_fx(pid, bpm);
                ee.recompute_followers_of(pid, bpm);
            }
        }
    }

    fn parse_executor_cmd(&self, cmd_str: &str) -> Vec<SystemCommand> {
        let (saved_effects, default_time_unit, fixture_cells, fixtures, universe_count) = {
            let st = self.parser_state.lock().unwrap();
            (
                st.saved_effects.clone(),
                st.default_time_unit,
                st.fixture_cells.clone(),
                st.fixtures.clone(),
                st.universe_count,
            )
        };
        let mut local_state = crate::input::parser::ParserState {
            cue_store: Some(self.show.cues.clone()),
            group_store: Some(self.show.groups.clone()),
            cuelist_store: Some(self.show.cuelists.clone()),
            effect_store: Some(self.show.effects.clone()),
            saved_effects,
            default_time_unit,
            fixture_cells,
            fixtures,
            universe_count,
            ..Default::default()
        };
        match crate::input::parser::parse_command_line_with_state(cmd_str, &mut local_state) {
            Ok(Some(cmds)) => cmds,
            Ok(None) => Vec::new(),
            Err(e) => {
                log::warn!("Executor command parse error '{}': {}", cmd_str, e);
                Vec::new()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_executor_cmd(
        &mut self,
        exec_id: &str,
        exec_priority: u8,
        cmd_str: &str,
        exec_timing: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        let parsed = self.parse_executor_cmd(cmd_str);
        let origin = Origin::Executor(exec_id.to_string());
        for sys_cmd in parsed {
            match sys_cmd {
                SystemCommand::AddCue {
                    cue: CueOrId::Id(cue_id),
                    timing: cli_timing,
                    ..
                } => {
                    let resolved_id = self.resolve_cue_id(&cue_id);
                    let cue_opt = self
                        .show
                        .cues
                        .read()
                        .unwrap()
                        .cues
                        .get(&resolved_id)
                        .cloned();
                    if let Some(cue) = cue_opt {
                        let merged_cli = cli_timing.fallback(exec_timing);
                        let effective_cue_timing = cue.timing_spec().overridden(&merged_cli);
                        let flat = self.flatten_commands(
                            &origin,
                            &cue.parsed_commands,
                            &effective_cue_timing,
                            cue.override_times,
                        );
                        let eff_priority = cue.priority.max(exec_priority);
                        let (update, _) = self.activate_flat_commands(
                            eff_priority,
                            &flat,
                            now,
                            current_beat,
                            bpm,
                        );
                        self.apply_workspace_updates(update, now, current_beat, bpm);
                    }
                }
                SystemCommand::RemoveTarget {
                    workspace,
                    target,
                    timing,
                } => {
                    if workspace == "pgm" {
                        let pgm_orig = Origin::Cue("pgm".to_string());
                        let flat_before: Vec<_> = self
                            .flatten_commands(
                                &pgm_orig,
                                &self.programmer.commands,
                                &TimingSpec::default(),
                                false,
                            )
                            .into_iter()
                            .filter(|(o, _, _)| o == &pgm_orig)
                            .collect();
                        let (before_vals, before_fx) = self.collect_covered_state(&flat_before);
                        let before_pids: HashSet<ParamId> = before_vals
                            .keys()
                            .copied()
                            .chain(before_fx.iter().copied())
                            .collect();

                        let changed = {
                            let presets = self.show.presets.read().unwrap();
                            let groups = self.show.groups.read().unwrap();
                            self.programmer
                                .remove_target(&target, &presets, &groups, &self.fixtures)
                        };

                        if changed && !before_pids.is_empty() {
                            let flat_after: Vec<_> = self
                                .flatten_commands(
                                    &pgm_orig,
                                    &self.programmer.commands,
                                    &TimingSpec::default(),
                                    false,
                                )
                                .into_iter()
                                .filter(|(o, _, _)| o == &pgm_orig)
                                .collect();
                            let (after_vals, after_fx) = self.collect_covered_state(&flat_after);

                            let to_release: HashSet<ParamId> = before_pids
                                .iter()
                                .copied()
                                .filter(|pid| {
                                    !after_vals.contains_key(pid) && !after_fx.contains(pid)
                                })
                                .collect();
                            let fx_to_release: HashSet<ParamId> = before_fx
                                .iter()
                                .copied()
                                .filter(|pid| !after_fx.contains(pid))
                                .collect();

                            let mut update = WorkspaceUpdate::default();
                            if !fx_to_release.is_empty() {
                                self.release_timed_effects_for_origins(
                                    |o| o == &pgm_orig,
                                    Some(&fx_to_release),
                                    CancelScheduled::None,
                                    &timing,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                            }
                            if !to_release.is_empty() {
                                update.extend(self.live_workspace.release_exact_origin(
                                    &pgm_orig,
                                    Some(&to_release),
                                    CancelScheduled::None,
                                    &timing,
                                    now,
                                    current_beat,
                                    bpm,
                                ));
                            }

                            for pid in before_pids {
                                if let Some((param, val, env)) = after_vals.get(&pid) {
                                    let val_changed = before_vals
                                        .get(&pid)
                                        .map(|(_, prev_v, _)| (*prev_v - *val).abs() > 1e-4)
                                        .unwrap_or(true);
                                    if before_fx.contains(&pid) || val_changed {
                                        update.extend(self.live_workspace.activate(
                                            pid,
                                            param,
                                            pgm_orig.clone(),
                                            self.programmer_priority,
                                            *val,
                                            env.clone(),
                                            now,
                                            current_beat,
                                            bpm,
                                        ));
                                    }
                                }
                            }

                            self.apply_workspace_updates(update, now, current_beat, bpm);
                        }
                    } else if workspace == "blind" {
                        let presets = self.show.presets.read().unwrap();
                        let groups = self.show.groups.read().unwrap();
                        self.blind
                            .remove_target(&target, &presets, &groups, &self.fixtures);
                    }
                }
                SystemCommand::AddCue {
                    cue: CueOrId::Cue(cue),
                    timing: cli_timing,
                    ..
                } => {
                    let effective_timing = cue
                        .timing_spec()
                        .overridden(&cli_timing)
                        .fallback(exec_timing);
                    let flat = self.flatten_commands(
                        &origin,
                        &cue.parsed_commands,
                        &effective_timing,
                        cue.override_times,
                    );
                    let (update, _) = self.activate_flat_commands(
                        exec_priority,
                        &flat,
                        now,
                        current_beat,
                        bpm,
                    );
                    self.apply_workspace_updates(update, now, current_beat, bpm);
                }
                SystemCommand::StartCueList { list, timing, .. } => {
                    let eff_timing = timing.fallback(exec_timing);
                    if let Some(action) = self.playback_manager.start_for_executor(
                        &list,
                        exec_id,
                        now,
                        current_beat,
                        &eff_timing,
                    ) {
                        self.execute_sequence_action(action, now, current_beat, bpm);
                    }
                }
                SystemCommand::RemoveCue {
                    workspace,
                    cue,
                    timing,
                } => {
                    let eff_timing = timing.fallback(&TimingSpec {
                        ease_out: exec_timing.ease_out.clone(),
                        ..Default::default()
                    });
                    self.handle(
                        vec![SystemCommand::RemoveCue {
                            workspace,
                            cue,
                            timing: eff_timing,
                        }],
                        now,
                        current_beat,
                        bpm,
                    );
                }
                SystemCommand::StopCueList {
                    list,
                    playback,
                    timing,
                } => {
                    let eff_timing = timing.fallback(&TimingSpec {
                        ease_out: exec_timing.ease_out.clone(),
                        ..Default::default()
                    });
                    self.handle(
                        vec![SystemCommand::StopCueList {
                            list,
                            playback,
                            timing: eff_timing,
                        }],
                        now,
                        current_beat,
                        bpm,
                    );
                }
                other => {
                    self.handle(vec![other], now, current_beat, bpm);
                }
            }
        }
    }

    fn finish_executor_release(
        &mut self,
        exec_id: &str,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        self.active_executors.remove(exec_id);
        let origin = Origin::Executor(exec_id.to_string());
        self.playback_manager.stop_lists_for_origin(&origin);
        self.release_timed_effects_for_origins(
            |o| o.is_or_child_of(&origin),
            None,
            CancelScheduled::MatchingOrigins,
            &TimingSpec::default(),
            now,
            current_beat,
            bpm,
        );
        let update = self.live_workspace.release_origin(
            &origin,
            None,
            CancelScheduled::MatchingOrigins,
            &TimingSpec::default(),
            now,
            current_beat,
            bpm,
        );
        self.apply_workspace_updates(update, now, current_beat, bpm);
        self.effect_engine
            .write()
            .unwrap()
            .remove_all_origin_masters_for_origin(&origin, bpm);
    }

    fn advance_executors(&mut self, now: Instant, current_beat: f32, bpm: f32) {
        let mut due: Vec<(String, Deadline)> = Vec::new();
        for (id, ae) in &self.active_executors {
            if ae.phase == ExecutorPhase::Releasing {
                if let Some(dl) = ae.release_deadline {
                    if dl.is_due(now, current_beat) {
                        due.push((id.clone(), dl));
                    }
                }
            }
        }
        due.sort_by(|(_, a), (_, b)| {
            a.secs_from_now(now, current_beat, bpm)
                .total_cmp(&b.secs_from_now(now, current_beat, bpm))
        });
        for (id, dl) in due {
            let (ev_now, ev_beat) = dl.to_instant_and_beat(now, current_beat, bpm);
            self.finish_executor_release(&id, ev_now, ev_beat, bpm);
            self.reconcile_lifecycle();
        }
    }

    fn execute_sequence_action(
        &mut self,
        action: SequenceAction,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        match action {
            SequenceAction::StartSequence {
                list_name,
                ease_in,
                step_trigger,
            } => {
                let from = if ease_in.is_zero() { Some(1.0) } else { Some(0.0) };
                self.set_list_master_ease(&list_name, from, 1.0, &ease_in, now, current_beat, bpm);
                self.execute_step_trigger(step_trigger, now, current_beat, bpm);
            }
            SequenceAction::AdvanceStep(step_trigger) => {
                self.execute_step_trigger(step_trigger, now, current_beat, bpm);
            }
            SequenceAction::BeginSequenceRelease {
                list_name,
                ease_out,
            } => {
                self.set_list_master_ease(
                    &list_name,
                    None,
                    0.0,
                    &ease_out,
                    now,
                    current_beat,
                    bpm,
                );
            }
            SequenceAction::FinishSequence {
                origin,
                release_timing,
            } => {
                self.release_timed_effects_for_origins(
                    |o| o.is_or_child_of(&origin),
                    None,
                    CancelScheduled::MatchingOrigins,
                    &release_timing,
                    now,
                    current_beat,
                    bpm,
                );
                let update = self.live_workspace.release_origin(
                    &origin,
                    None,
                    CancelScheduled::MatchingOrigins,
                    &release_timing,
                    now,
                    current_beat,
                    bpm,
                );
                self.apply_workspace_updates(update, now, current_beat, bpm);
                // Clean any remaining origin master links if all sources & effects for this origin are gone
                let has_live_ws = self
                    .live_workspace
                    .param_states
                    .values()
                    .any(|ps| ps.active_sources.keys().any(|o| o.is_or_child_of(&origin)));
                let has_live_te = self
                    .timed_effects
                    .iter()
                    .any(|te| te.origin.is_or_child_of(&origin) && te.phase != TimedEffectPhase::Delayed);
                if !has_live_ws && !has_live_te {
                    self.effect_engine
                        .write()
                        .unwrap()
                        .remove_all_origin_masters_for_origin(&origin, bpm);
                }
            }
        }
    }

    fn execute_step_trigger(
        &mut self,
        step_trig: StepTrigger,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        let resolved_id = self.resolve_cue_id(&step_trig.cue_id);
        let cue_opt = self
            .show
            .cues
            .read()
            .unwrap()
            .cues
            .get(&resolved_id)
            .cloned();
        let Some(cue) = cue_opt else {
            return;
        };

        // N5: If releasing on advance, cancel scheduled activations from previous steps of this list
        if step_trig.release_on_advance {
            self.live_workspace
                .cancel_scheduled_for_origin(&step_trig.origin);
            self.timed_effects.retain(|te| {
                !(te.origin.is_or_child_of(&step_trig.origin)
                    && te.phase == TimedEffectPhase::Delayed)
            });
        }

        // A6 (R2 two-layer timing):
        // Layer 1: Cue overrides commands per `cue.override_times`.
        // Layer 2: Step overrides the result per `step_trig.step_override_times`.
        let cue_flat = self.flatten_commands(
            &step_trig.origin,
            &cue.parsed_commands,
            &cue.timing_spec(),
            cue.override_times,
        );
        let step_flat: Vec<(Origin, Command, TimingSpec)> = cue_flat
            .into_iter()
            .map(|(o, c, t)| {
                (
                    o,
                    c,
                    t.apply_outer(&step_trig.step_timing, step_trig.step_override_times),
                )
            })
            .collect();
        let activated_origins: HashSet<Origin> =
            step_flat.iter().map(|(o, _, _)| o.clone()).collect();

        let owner_prio = match &step_trig.origin {
            Origin::Playback(pb) => self.playback_priority(pb),
            Origin::Executor(exec_id) => self.executor_priority(exec_id),
            _ => 0,
        };
        let eff_priority = cue.priority.max(step_trig.list_priority).max(owner_prio);

        let (mut update, new_params) = self.activate_flat_commands(
            eff_priority,
            &step_flat,
            now,
            current_beat,
            bpm,
        );

        // If `release_on_advance` is enabled:
        // - Release stale child origins on `new_params` that this step no longer activates
        //   (so step 0's `s1.q1` effect doesn't leak into step 1's `s1.q2`).
        // - Release any parameters from the previous step that were NOT touched by the new step.
        if step_trig.release_on_advance {
            let stale_child_origins: HashSet<Origin> = self
                .live_workspace
                .param_states
                .iter()
                .filter(|(pid, _)| new_params.contains(pid))
                .flat_map(|(_, ps)| ps.active_sources.keys())
                .chain(
                    self.timed_effects
                        .iter()
                        .filter(|te| te.params.iter().any(|(pid, _)| new_params.contains(pid)))
                        .map(|te| &te.origin),
                )
                .filter(|o| o.is_or_child_of(&step_trig.origin) && !activated_origins.contains(*o))
                .cloned()
                .collect();
            if !stale_child_origins.is_empty() {
                self.release_timed_effects_for_origins(
                    |o| stale_child_origins.contains(o),
                    Some(&new_params),
                    CancelScheduled::MatchingOrigins,
                    &TimingSpec::default(),
                    now,
                    current_beat,
                    bpm,
                );
                update.extend(self.live_workspace.release_origins(
                    &stale_child_origins,
                    Some(&new_params),
                    CancelScheduled::MatchingOrigins,
                    &TimingSpec::default(),
                    now,
                    current_beat,
                    bpm,
                ));
            }
        }
        if step_trig.release_on_advance && !step_trig.prev_step_params.is_empty() {
            let untouched: HashSet<ParamId> = step_trig
                .prev_step_params
                .difference(&new_params)
                .copied()
                .collect();
            if !untouched.is_empty() {
                self.release_timed_effects_for_origins(
                    |o| o.is_or_child_of(&step_trig.origin),
                    Some(&untouched),
                    CancelScheduled::None,
                    &TimingSpec::default(),
                    now,
                    current_beat,
                    bpm,
                );
                update.extend(self.live_workspace.release_origin(
                    &step_trig.origin,
                    Some(&untouched),
                    CancelScheduled::None,
                    &TimingSpec::default(),
                    now,
                    current_beat,
                    bpm,
                ));
            }
        }

        self.lifecycle.on_step_triggered(
            &step_trig.list_name,
            step_trig.step_index,
            &resolved_id,
            step_trig.origin.clone(),
            &new_params,
        );
        let tracked_params = if step_trig.release_on_advance {
            new_params
        } else {
            step_trig
                .prev_step_params
                .union(&new_params)
                .copied()
                .collect()
        };
        self.playback_manager
            .record_step_params(&step_trig.list_name, tracked_params);

        self.apply_workspace_updates(update, now, current_beat, bpm);
        self.reconcile_lifecycle();
    }

    fn executor_priority(&self, exec_id: &str) -> u8 {
        let key = if crate::store::executor_store::is_system_executor_id(exec_id) {
            crate::store::executor_store::DBO_EXECUTOR_ID
        } else {
            exec_id
        };
        self.show
            .executors
            .read()
            .unwrap()
            .executors
            .get(key)
            .map(|e| e.priority)
            .unwrap_or(0)
    }

    fn playback_priority(&self, playback_name: &str) -> u8 {
        if let Some(cfg) = self
            .show
            .playbacks
            .read()
            .unwrap()
            .playbacks
            .get(playback_name)
        {
            return cfg.priority;
        }
        self.playbacks
            .read()
            .unwrap()
            .get(playback_name)
            .map(|pb| pb.priority)
            .unwrap_or(0)
    }

    fn collect_target_group_fixtures(
        &self,
        target: &Target,
        group_store: &crate::store::group_store::GroupStore,
        seen: &mut HashSet<String>,
        out: &mut Vec<String>,
    ) {
        match target {
            Target::Fixtures(fxs) => {
                for tok in fxs {
                    if seen.insert(tok.to_lowercase()) {
                        out.push(tok.clone());
                    }
                }
            }
            Target::Groups(sels) => {
                for sel in sels {
                    for tok in
                        resolve_group_selector_tokens(sel, Some(group_store), &self.fixtures)
                    {
                        if seen.insert(tok.to_lowercase()) {
                            out.push(tok);
                        }
                    }
                }
            }
            Target::WithParameters(inner, _) => {
                self.collect_target_group_fixtures(inner, group_store, seen, out);
            }
            Target::Mixed(items) => {
                for item in items {
                    self.collect_target_group_fixtures(item, group_store, seen, out);
                }
            }
            Target::Channels(_) | Target::Parameters(_) => {}
        }
    }

    fn collect_group_fixtures_from_commands(
        &self,
        commands: &[TimedCommand],
        cues_store: &crate::store::cue_store::CueStore,
        group_store: &crate::store::group_store::GroupStore,
        visited_cues: &mut HashSet<String>,
        seen: &mut HashSet<String>,
        out: &mut Vec<String>,
    ) {
        for tc in commands {
            match &tc.cmd {
                Command::At { target, .. } | Command::FxControl { target, .. } => {
                    self.collect_target_group_fixtures(target, group_store, seen, out);
                }
                Command::IncludeCue { cue } => {
                    let resolved_id = cues_store
                        .resolve_id_by_name(cue)
                        .unwrap_or_else(|| cue.clone());
                    if visited_cues.insert(resolved_id.clone()) {
                        if let Some(nested) = cues_store.cues.get(&resolved_id) {
                            self.collect_group_fixtures_from_commands(
                                &nested.parsed_commands,
                                cues_store,
                                group_store,
                                visited_cues,
                                seen,
                                out,
                            );
                        }
                    }
                }
                Command::Channel { .. } | Command::StopEffect { .. } => {}
            }
        }
    }

    fn collect_programmer_group_fixtures(&self) -> Vec<String> {
        let cues_store = self.show.cues.read().unwrap();
        let group_store = self.show.groups.read().unwrap();
        let mut visited_cues = HashSet::new();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        self.collect_group_fixtures_from_commands(
            &self.programmer.commands,
            &cues_store,
            &group_store,
            &mut visited_cues,
            &mut seen,
            &mut out,
        );
        out
    }

    fn resolve_cue_id(&self, name_or_id: &str) -> String {
        self.show.cues
            .read()
            .unwrap()
            .resolve_id_by_name(name_or_id)
            .unwrap_or_else(|| name_or_id.to_string())
    }

    /// Flatten `IncludeCue` into scoped child origins (`Origin::Child`) and resolve timings
    /// from innermost command to outermost cue.
    fn flatten_commands(
        &self,
        root_origin: &Origin,
        commands: &[TimedCommand],
        outer_timing: &TimingSpec,
        outer_override: bool,
    ) -> Vec<(Origin, Command, TimingSpec)> {
        let mut flat = Vec::new();
        self.flatten_inner(root_origin, commands, outer_timing, outer_override, &mut flat);
        flat
    }

    fn flatten_inner(
        &self,
        cur_origin: &Origin,
        commands: &[TimedCommand],
        layer_timing: &TimingSpec,
        layer_override: bool,
        out: &mut Vec<(Origin, Command, TimingSpec)>,
    ) {
        for tc in commands {
            match &tc.cmd {
                Command::IncludeCue { cue: cue_id } => {
                    let resolved_id = self.resolve_cue_id(cue_id);
                    let cue_opt = self
                        .show
                        .cues
                        .read()
                        .unwrap()
                        .cues
                        .get(&resolved_id)
                        .cloned();
                    if let Some(nested) = cue_opt {
                        let child_origin = Origin::child(cur_origin, &resolved_id);
                        // First collect nested cue with its own timing & override flag,
                        // then apply the outer layer's timing according to `layer_override`.
                        let mut nested_out = Vec::new();
                        let nested_timing = nested.timing_spec().apply_outer(&tc.timing, true);
                        self.flatten_inner(
                            &child_origin,
                            &nested.parsed_commands,
                            &nested_timing,
                            nested.override_times,
                            &mut nested_out,
                        );
                        for (o, c, t) in nested_out {
                            let merged_t = t.apply_outer(layer_timing, layer_override);
                            out.push((o, c, merged_t));
                        }
                    }
                }
                other => {
                    let eff_timing = tc.timing.apply_outer(layer_timing, layer_override);
                    out.push((cur_origin.clone(), other.clone(), eff_timing));
                }
            }
        }
    }

    fn collect_covered_params(&self, commands: &[TimedCommand]) -> HashSet<ParamId> {
        let flat = self.flatten_commands(&Origin::Default, commands, &TimingSpec::default(), false);
        let (covered_values, covered_fx) = self.collect_covered_state(&flat);
        covered_values
            .into_keys()
            .chain(covered_fx.into_iter())
            .collect()
    }

    /// Return the latest resolved `(param, value, Envelope)` per ParamId for static value commands,
    /// plus any ParamIds targeted by `At{Effect}` / `Channel{Effect}`.
    fn collect_covered_state(
        &self,
        flat: &[(Origin, Command, TimingSpec)],
    ) -> (
        HashMap<ParamId, (Arc<FloatParam>, f32, Envelope)>,
        HashSet<ParamId>,
    ) {
        let presets = self.show.presets.read().unwrap();
        let mut covered_values = HashMap::new();
        let mut covered_fx = HashSet::new();

        for (_, cmd, timing_spec) in flat {
            let env = timing_spec.resolve(self.default_easing);
            match cmd {
                Command::At { target, value } => match value {
                    AtValue::Level(_) | AtValue::Preset(_) => {
                        let (targeted_fixtures, _) = self.resolve_fixture_targets(target);
                        for rt in &targeted_fixtures {
                            for (p, v) in rt.resolve_at(value, &presets) {
                                if let Some(&pid) =
                                    self.ptr_to_param_id.get(&(Arc::as_ptr(&p) as usize))
                                {
                                    covered_values.insert(pid, (p, v, env.clone()));
                                }
                            }
                        }
                    }
                    AtValue::Effect(_) => {
                        let (_, effect_params) = self.resolve_fixture_targets(target);
                        for p in &effect_params {
                            if let Some(&pid) =
                                self.ptr_to_param_id.get(&(Arc::as_ptr(p) as usize))
                            {
                                covered_fx.insert(pid);
                            }
                        }
                    }
                },
                Command::Channel { channels, value } => {
                    let ch_params = self.resolve_channel_params(channels);
                    match value {
                        ChannelValue::Level(level) => {
                            for p in ch_params {
                                if let Some(&pid) =
                                    self.ptr_to_param_id.get(&(Arc::as_ptr(&p) as usize))
                                {
                                    covered_values.insert(pid, (p, *level, env.clone()));
                                }
                            }
                        }
                        ChannelValue::Effect(_) => {
                            for p in &ch_params {
                                if let Some(&pid) =
                                    self.ptr_to_param_id.get(&(Arc::as_ptr(p) as usize))
                                {
                                    covered_fx.insert(pid);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        (covered_values, covered_fx)
    }

    fn resolve_channel_params(&self, chs: &ChannelList) -> Vec<Arc<FloatParam>> {
        let mut params = Vec::new();
        for ch in &chs.0 {
            if *ch > 0 && (*ch as usize) <= self.raw_channels.len() {
                let addr = (*ch - 1) as usize;
                params.push(self.raw_channels[addr].clone());
            }
        }
        params
    }

    fn resolve_fixture_targets(
        &self,
        target: &Target,
    ) -> (Vec<ResolvedFixtureTarget>, Vec<Arc<FloatParam>>) {
        let mut fixtures = Vec::new();
        let mut effect_params = Vec::new();
        self.resolve_fixture_target_inner(target, None, &mut fixtures, &mut effect_params);
        (fixtures, effect_params)
    }

    fn find_fixture_entry_by_id(&self, id: &str) -> Option<(&str, &Arc<Fixture>)> {
        self.fixtures
            .get_key_value(id)
            .map(|(k, v)| (k.as_str(), v))
            .or_else(|| {
                self.fixtures
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(id))
                    .map(|(k, v)| (k.as_str(), v))
            })
    }

    fn find_fixture_by_id(&self, id: &str) -> Option<&Arc<Fixture>> {
        self.find_fixture_entry_by_id(id).map(|(_, v)| v)
    }

    fn target_has_param_filter(t: &Target) -> bool {
        match t {
            Target::WithParameters(_, _) | Target::Parameters(_) => true,
            Target::Mixed(items) => items.iter().any(Self::target_has_param_filter),
            _ => false,
        }
    }

    fn resolve_fx_bare_target_scope(
        &self,
        target: &Target,
    ) -> (HashSet<String>, HashSet<ParamId>) {
        fn insert_param_id(
            ptr_map: &HashMap<usize, ParamId>,
            p: &Arc<FloatParam>,
            out: &mut HashSet<ParamId>,
        ) {
            if let Some(&pid) = ptr_map.get(&(Arc::as_ptr(p) as usize)) {
                out.insert(pid);
            }
        }

        fn push_token(
            proc: &CommandProcessor,
            token: &str,
            keys: &mut HashSet<String>,
            all_pids: &mut HashSet<ParamId>,
        ) {
            if let Some((canon_id, fix)) = proc.find_fixture_entry_by_id(token) {
                keys.insert(format!("f:{}", canon_id));
                for p in fix.parameters.values() {
                    insert_param_id(&proc.ptr_to_param_id, p, all_pids);
                }
                for cell in fix.cells.values() {
                    for p in cell.parameters.values() {
                        insert_param_id(&proc.ptr_to_param_id, p, all_pids);
                    }
                }
                return;
            }
            if let Some((fix_id, sub_key)) = token.split_once('.') {
                if let Some((canon_id, fix)) = proc.find_fixture_entry_by_id(fix_id) {
                    let cell_keys: Vec<String> = if let Some(ck) = fix
                        .cell_order
                        .iter()
                        .find(|k| k.eq_ignore_ascii_case(sub_key))
                    {
                        vec![ck.clone()]
                    } else if let Some((_, group_cells)) = fix
                        .cell_groups
                        .iter()
                        .find(|(g, _)| g.eq_ignore_ascii_case(sub_key))
                    {
                        group_cells.clone()
                    } else {
                        return;
                    };
                    for ck in &cell_keys {
                        keys.insert(format!("c:{}:{}", canon_id, ck));
                        if let Some(cell) = fix.cells.get(ck) {
                            for p in cell.parameters.values() {
                                insert_param_id(&proc.ptr_to_param_id, p, all_pids);
                            }
                        }
                    }
                }
            }
        }

        fn collect(
            proc: &CommandProcessor,
            t: &Target,
            keys: &mut HashSet<String>,
            all_pids: &mut HashSet<ParamId>,
        ) {
            match t {
                Target::Channels(chs) => {
                    for &ch in &chs.0 {
                        keys.insert(format!("ch:{}", ch));
                    }
                    for p in proc.resolve_channel_params(chs) {
                        insert_param_id(&proc.ptr_to_param_id, &p, all_pids);
                    }
                }
                Target::Fixtures(fxs) => {
                    for fx in fxs {
                        push_token(proc, fx, keys, all_pids);
                    }
                }
                Target::Groups(groups) => {
                    let store = proc.show.groups.read().unwrap();
                    for sel in groups {
                        for tok in resolve_group_selector_tokens(sel, Some(&store), &proc.fixtures) {
                            push_token(proc, &tok, keys, all_pids);
                        }
                    }
                }
                Target::Mixed(items) => {
                    for item in items {
                        collect(proc, item, keys, all_pids);
                    }
                }
                Target::WithParameters(_, _) | Target::Parameters(_) => {}
            }
        }

        let mut keys = HashSet::new();
        let mut all_pids = HashSet::new();
        collect(self, target, &mut keys, &mut all_pids);
        (keys, all_pids)
    }

    fn resolve_fixture_target_inner(
        &self,
        t: &Target,
        param_filter: Option<&[String]>,
        fixtures: &mut Vec<ResolvedFixtureTarget>,
        effect_params: &mut Vec<Arc<FloatParam>>,
    ) {
        let mut push_fixture_token = |token: &str| {
            if let Some(fix) = self.fixtures.get(token) {
                let fix = fix.clone();
                if let Some(p_names) = param_filter {
                    for p_name in p_names {
                        if let Some(p) = fix.find_param(p_name) {
                            effect_params.push(p.clone());
                        }
                        for cell_key in &fix.cell_order {
                            if let Some(cell) = fix.cells.get(cell_key) {
                                if let Some(p) = cell.find_param(p_name) {
                                    effect_params.push(p.clone());
                                }
                            }
                        }
                    }
                } else if let Some(p) = fix.parameters.get("Dimmer") {
                    effect_params.push(p.clone());
                } else {
                    for cell_key in &fix.cell_order {
                        if let Some(cell) = fix.cells.get(cell_key) {
                            if let Some(p) = cell.parameters.get("Dimmer") {
                                effect_params.push(p.clone());
                            }
                        }
                    }
                }
                fixtures.push(ResolvedFixtureTarget {
                    fixture: fix,
                    cells: None,
                    param_filter: param_filter.map(|p| p.to_vec()),
                });
                return;
            }
            if let Some((fix_id, sub_key)) = token.split_once('.') {
                if let Some(fix) = self.find_fixture_by_id(fix_id) {
                    let cell_keys: Vec<String> = if let Some(ck) = fix
                        .cell_order
                        .iter()
                        .find(|k| k.eq_ignore_ascii_case(sub_key))
                    {
                        vec![ck.clone()]
                    } else if let Some((_, group_cells)) = fix
                        .cell_groups
                        .iter()
                        .find(|(g, _)| g.eq_ignore_ascii_case(sub_key))
                    {
                        group_cells.clone()
                    } else {
                        return;
                    };

                    for ck in &cell_keys {
                        if let Some(cell) = fix.cells.get(ck) {
                            if let Some(p_names) = param_filter {
                                for p_name in p_names {
                                    if let Some(p) = cell.find_param(p_name) {
                                        effect_params.push(p.clone());
                                    }
                                }
                            } else if let Some(p) = cell.parameters.get("Dimmer") {
                                effect_params.push(p.clone());
                            } else if cell.parameters.len() == 1 {
                                if let Some(p) = cell.parameters.values().next() {
                                    effect_params.push(p.clone());
                                }
                            }
                        }
                    }

                    fixtures.push(ResolvedFixtureTarget {
                        fixture: fix.clone(),
                        cells: Some(cell_keys),
                        param_filter: param_filter.map(|p| p.to_vec()),
                    });
                }
            }
        };

        match t {
            Target::Fixtures(fxs) => {
                for f in fxs {
                    push_fixture_token(f);
                }
            }
            Target::Groups(groups) => {
                let store = self.show.groups.read().unwrap();
                for sel in groups {
                    for fx_name in resolve_group_selector_tokens(sel, Some(&store), &self.fixtures) {
                        push_fixture_token(&fx_name);
                    }
                }
            }
            Target::Mixed(mixed) => {
                for inner in mixed {
                    self.resolve_fixture_target_inner(inner, param_filter, fixtures, effect_params);
                }
            }
            Target::WithParameters(inner, p_names) => {
                self.resolve_fixture_target_inner(
                    inner,
                    Some(p_names.as_slice()),
                    fixtures,
                    effect_params,
                );
            }
            _ => {}
        }
    }

    fn resolve_stop_effect_params(&self, target: &Target) -> Vec<Arc<FloatParam>> {
        fn collect_channels(t: &Target, out: &mut Vec<u16>) {
            match t {
                Target::Channels(chs) => out.extend(&chs.0),
                Target::Mixed(items) => {
                    for item in items {
                        collect_channels(item, out);
                    }
                }
                Target::WithParameters(inner, _) => collect_channels(inner, out),
                _ => {}
            }
        }

        let mut ch_nums = Vec::new();
        collect_channels(target, &mut ch_nums);
        let mut params = self.resolve_channel_params(&ChannelList(ch_nums));
        let (_, fx_params) = self.resolve_fixture_targets(target);
        params.extend(fx_params);
        params
    }

    fn is_dimmer_param_in(
        fixtures: &HashMap<String, Arc<Fixture>>,
        p: &Arc<FloatParam>,
    ) -> bool {
        fixtures.values().any(|fix| {
            fix.parameters
                .get("Dimmer")
                .map_or(false, |dim_p| Arc::ptr_eq(dim_p, p))
                || fix.cells.values().any(|cell| {
                    cell.parameters
                        .get("Dimmer")
                        .map_or(false, |dim_p| Arc::ptr_eq(dim_p, p))
                })
        })
    }

    fn activate_flat_commands(
        &mut self,
        priority: u8,
        flat: &[(Origin, Command, TimingSpec)],
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> (WorkspaceUpdate, HashSet<ParamId>) {
        let mut update = WorkspaceUpdate::default();
        let touched = self.activate_flat_commands_into(
            priority,
            flat,
            &mut update,
            now,
            current_beat,
            bpm,
        );
        (update, touched)
    }

    fn resolve_fixture_token_params(
        &self,
        token: &str,
        param_filter: Option<&[String]>,
    ) -> Vec<Arc<FloatParam>> {
        let mut out = Vec::new();
        if let Some(fix) = self.fixtures.get(token) {
            if let Some(p_names) = param_filter {
                for p_name in p_names {
                    if let Some(p) = fix.find_param(p_name) {
                        out.push(p.clone());
                    }
                    for cell_key in &fix.cell_order {
                        if let Some(cell) = fix.cells.get(cell_key) {
                            if let Some(p) = cell.find_param(p_name) {
                                out.push(p.clone());
                            }
                        }
                    }
                }
            } else if let Some(p) = fix.parameters.get("Dimmer") {
                out.push(p.clone());
            } else {
                for cell_key in &fix.cell_order {
                    if let Some(cell) = fix.cells.get(cell_key) {
                        if let Some(p) = cell.parameters.get("Dimmer") {
                            out.push(p.clone());
                        }
                    }
                }
            }
            return out;
        }
        if let Some((fix_id, sub_key)) = token.split_once('.') {
            if let Some(fix) = self.find_fixture_by_id(fix_id) {
                let cell_keys: Vec<String> = if let Some(ck) = fix
                    .cell_order
                    .iter()
                    .find(|k| k.eq_ignore_ascii_case(sub_key))
                {
                    vec![ck.clone()]
                } else if let Some((_, group_cells)) = fix
                    .cell_groups
                    .iter()
                    .find(|(g, _)| g.eq_ignore_ascii_case(sub_key))
                {
                    group_cells.clone()
                } else {
                    return out;
                };
                for ck in &cell_keys {
                    if let Some(cell) = fix.cells.get(ck) {
                        if let Some(p_names) = param_filter {
                            for p_name in p_names {
                                if let Some(p) = cell.find_param(p_name) {
                                    out.push(p.clone());
                                }
                            }
                        } else if let Some(p) = cell.parameters.get("Dimmer") {
                            out.push(p.clone());
                        } else if cell.parameters.len() == 1 {
                            if let Some(p) = cell.parameters.values().next() {
                                out.push(p.clone());
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Resolve a single fixture or cell/cell-group token into per-cell element buckets
    /// (preserving cell-level chasing for single targets like `f301.RGB` or `f301.Beams`).
    fn resolve_fixture_token_cell_elements(
        &self,
        token: &str,
        param_filter: Option<&[String]>,
    ) -> Vec<Vec<Arc<FloatParam>>> {
        self.resolve_fixture_token_params(token, param_filter)
            .into_iter()
            .map(|p| vec![p])
            .collect()
    }

    fn params_to_pid_bucket(
        &self,
        params: Vec<Arc<FloatParam>>,
    ) -> Vec<(ParamId, Arc<FloatParam>)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for p in params {
            let p_addr = Arc::as_ptr(&p) as usize;
            if let Some(&pid) = self.ptr_to_param_id.get(&p_addr) {
                if seen.insert(pid) {
                    out.push((pid, p));
                }
            }
        }
        out
    }

    /// Resolve effect target elements honoring Smart Rule E1:
    /// - Single group (`gTop`, `gAll`, `g1*2-f3`) spreads across its resolved fixtures.
    /// - Single fixture/cell-group (`f301.RGB`, `f301.Beams`) spreads across its cells.
    /// - Multi-element targets (`g1..4`, `g1,g2`, `f1,g1,f2,g2`) treat each token/group as 1 element
    ///   in exact left-to-right order, preserving overlaps across distinct elements and empty group buckets.
    fn resolve_effect_elements(
        &self,
        target: &Target,
    ) -> Vec<Vec<(ParamId, Arc<FloatParam>)>> {
        let (base, param_filter) = match target {
            Target::WithParameters(inner, ps) => (inner.as_ref(), Some(ps.as_slice())),
            other => (other, None),
        };

        let mut elements: Vec<Vec<(ParamId, Arc<FloatParam>)>> = Vec::new();
        match base {
            Target::Groups(gs) if gs.len() == 1 => {
                let store = self.show.groups.read().unwrap();
                let tokens =
                    resolve_group_selector_tokens(&gs[0], Some(&store), &self.fixtures);
                drop(store);
                if tokens.len() == 1 {
                    for b in self.resolve_fixture_token_cell_elements(&tokens[0], param_filter) {
                        elements.push(self.params_to_pid_bucket(b));
                    }
                } else {
                    for tok in tokens {
                        let b = self.resolve_fixture_token_params(&tok, param_filter);
                        if !b.is_empty() {
                            elements.push(self.params_to_pid_bucket(b));
                        }
                    }
                }
            }
            Target::Fixtures(fxs) if fxs.len() == 1 => {
                for b in self.resolve_fixture_token_cell_elements(&fxs[0], param_filter) {
                    elements.push(self.params_to_pid_bucket(b));
                }
            }
            other => {
                let store = self.show.groups.read().unwrap();
                self.collect_multi_effect_elements(
                    other,
                    param_filter,
                    &store,
                    &mut elements,
                );
            }
        }
        elements
    }

    fn collect_multi_effect_elements(
        &self,
        t: &Target,
        param_filter: Option<&[String]>,
        group_store: &crate::store::group_store::GroupStore,
        out: &mut Vec<Vec<(ParamId, Arc<FloatParam>)>>,
    ) {
        match t {
            Target::Fixtures(fxs) => {
                for tok in fxs {
                    let b = self.resolve_fixture_token_params(tok, param_filter);
                    if !b.is_empty() {
                        out.push(self.params_to_pid_bucket(b));
                    }
                }
            }
            Target::Groups(gs) => {
                for sel in gs {
                    let mut group_params = Vec::new();
                    for tok in
                        resolve_group_selector_tokens(sel, Some(group_store), &self.fixtures)
                    {
                        group_params.extend(self.resolve_fixture_token_params(&tok, param_filter));
                    }
                    // Keep empty group buckets so `g1, g2(empty), g3, g4` keeps its 4-element spread grid.
                    out.push(self.params_to_pid_bucket(group_params));
                }
            }
            Target::Mixed(items) => {
                for inner in items {
                    self.collect_multi_effect_elements(inner, param_filter, group_store, out);
                }
            }
            Target::WithParameters(inner, ps) => {
                self.collect_multi_effect_elements(inner, Some(ps.as_slice()), group_store, out);
            }
            _ => {}
        }
    }

    fn resolve_scope_chase_params(
        &self,
        fix: &Fixture,
        parameters: &HashMap<String, Arc<FloatParam>>,
        param_order: &[String],
        preset_names: &[String],
        param_filter: Option<&[String]>,
        global_presets: &crate::store::preset_store::PresetStore,
        missing_presets: &mut Vec<String>,
        mismatched_params: &mut Vec<String>,
        chase_data: &mut HashMap<ParamId, (Vec<f32>, bool)>,
    ) -> Vec<(ParamId, Arc<FloatParam>)> {
        let mut resolved_presets = Vec::with_capacity(preset_names.len());
        let mut any_missing = false;
        for name in preset_names {
            if let Some(p) = fix.presets.get(name).or_else(|| global_presets.get(name)) {
                resolved_presets.push(p);
            } else {
                any_missing = true;
                if !missing_presets.iter().any(|m| m.eq_ignore_ascii_case(name)) {
                    missing_presets.push(name.clone());
                }
            }
        }
        if any_missing {
            return Vec::new();
        }

        let mut out = Vec::new();
        for param_name in param_order {
            if let Some(filter) = param_filter {
                if !filter.iter().any(|f| f.eq_ignore_ascii_case(param_name)) {
                    continue;
                }
            }
            let Some(param) = parameters.get(param_name) else {
                continue;
            };
            let mut vals = Vec::with_capacity(resolved_presets.len());
            let mut present_count = 0usize;
            for preset in &resolved_presets {
                if let Some((_, v_pct)) = preset
                    .params
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(param_name))
                {
                    vals.push(v_pct * 2.55);
                    present_count += 1;
                }
            }
            if present_count == resolved_presets.len() {
                if let Some(&pid) = self.ptr_to_param_id.get(&(Arc::as_ptr(param) as usize)) {
                    chase_data.insert(pid, (vals, is_fixture_param_easeable(fix, param_name)));
                    out.push((pid, param.clone()));
                }
            } else if present_count > 0
                && !mismatched_params
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(param_name))
            {
                mismatched_params.push(param_name.clone());
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_fixture_token_chase_elements(
        &self,
        token: &str,
        preset_names: &[String],
        param_filter: Option<&[String]>,
        global_presets: &crate::store::preset_store::PresetStore,
        split_cells: bool,
        saw_fixture: &mut bool,
        missing_presets: &mut Vec<String>,
        mismatched_params: &mut Vec<String>,
        chase_data: &mut HashMap<ParamId, (Vec<f32>, bool)>,
    ) -> Vec<Vec<(ParamId, Arc<FloatParam>)>> {
        let mut elements = Vec::new();
        if let Some(fix) = self.fixtures.get(token) {
            *saw_fixture = true;
            let parent = self.resolve_scope_chase_params(
                fix,
                &fix.parameters,
                &fix.param_order,
                preset_names,
                param_filter,
                global_presets,
                missing_presets,
                mismatched_params,
                chase_data,
            );
            let mut combined = parent;
            if split_cells && !fix.cell_order.is_empty() {
                if !combined.is_empty() {
                    elements.push(std::mem::take(&mut combined));
                }
                for ck in &fix.cell_order {
                    if let Some(cell) = fix.cells.get(ck) {
                        let b = self.resolve_scope_chase_params(
                            fix,
                            &cell.parameters,
                            &cell.param_order,
                            preset_names,
                            param_filter,
                            global_presets,
                            missing_presets,
                            mismatched_params,
                            chase_data,
                        );
                        if !b.is_empty() {
                            elements.push(b);
                        }
                    }
                }
            } else {
                for ck in &fix.cell_order {
                    if let Some(cell) = fix.cells.get(ck) {
                        combined.extend(self.resolve_scope_chase_params(
                            fix,
                            &cell.parameters,
                            &cell.param_order,
                            preset_names,
                            param_filter,
                            global_presets,
                            missing_presets,
                            mismatched_params,
                            chase_data,
                        ));
                    }
                }
                if !combined.is_empty() {
                    elements.push(combined);
                }
            }
            return elements;
        }
        if let Some((fix_id, sub_key)) = token.split_once('.') {
            if let Some(fix) = self.find_fixture_by_id(fix_id) {
                let cell_keys: Vec<String> = if let Some(ck) = fix
                    .cell_order
                    .iter()
                    .find(|k| k.eq_ignore_ascii_case(sub_key))
                {
                    vec![ck.clone()]
                } else if let Some((_, group_cells)) = fix
                    .cell_groups
                    .iter()
                    .find(|(g, _)| g.eq_ignore_ascii_case(sub_key))
                {
                    group_cells.clone()
                } else {
                    return elements;
                };
                *saw_fixture = true;
                if split_cells {
                    for ck in &cell_keys {
                        if let Some(cell) = fix.cells.get(ck) {
                            let b = self.resolve_scope_chase_params(
                                fix,
                                &cell.parameters,
                                &cell.param_order,
                                preset_names,
                                param_filter,
                                global_presets,
                                missing_presets,
                                mismatched_params,
                                chase_data,
                            );
                            if !b.is_empty() {
                                elements.push(b);
                            }
                        }
                    }
                } else {
                    let mut combined = Vec::new();
                    for ck in &cell_keys {
                        if let Some(cell) = fix.cells.get(ck) {
                            combined.extend(self.resolve_scope_chase_params(
                                fix,
                                &cell.parameters,
                                &cell.param_order,
                                preset_names,
                                param_filter,
                                global_presets,
                                missing_presets,
                                mismatched_params,
                                chase_data,
                            ));
                        }
                    }
                    if !combined.is_empty() {
                        elements.push(combined);
                    }
                }
            }
        }
        elements
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_multi_preset_chase_elements(
        &self,
        t: &Target,
        param_filter: Option<&[String]>,
        preset_names: &[String],
        group_store: &crate::store::group_store::GroupStore,
        global_presets: &crate::store::preset_store::PresetStore,
        saw_channel: &mut bool,
        saw_fixture: &mut bool,
        missing_presets: &mut Vec<String>,
        mismatched_params: &mut Vec<String>,
        chase_data: &mut HashMap<ParamId, (Vec<f32>, bool)>,
        out: &mut Vec<Vec<(ParamId, Arc<FloatParam>)>>,
    ) {
        match t {
            Target::Channels(chs) => {
                if !chs.0.is_empty() {
                    *saw_channel = true;
                }
            }
            Target::Fixtures(fxs) => {
                for tok in fxs {
                    let els = self.resolve_fixture_token_chase_elements(
                        tok,
                        preset_names,
                        param_filter,
                        global_presets,
                        false,
                        saw_fixture,
                        missing_presets,
                        mismatched_params,
                        chase_data,
                    );
                    for el in els {
                        if !el.is_empty() {
                            out.push(el);
                        }
                    }
                }
            }
            Target::Groups(gs) => {
                for sel in gs {
                    let mut group_params = Vec::new();
                    let mut seen = HashSet::new();
                    for tok in
                        resolve_group_selector_tokens(sel, Some(group_store), &self.fixtures)
                    {
                        for el in self.resolve_fixture_token_chase_elements(
                            &tok,
                            preset_names,
                            param_filter,
                            global_presets,
                            false,
                            saw_fixture,
                            missing_presets,
                            mismatched_params,
                            chase_data,
                        ) {
                            for (pid, p) in el {
                                if seen.insert(pid) {
                                    group_params.push((pid, p));
                                }
                            }
                        }
                    }
                    // Preserve empty group bucket so multi-group spread stays aligned.
                    out.push(group_params);
                }
            }
            Target::Mixed(items) => {
                for inner in items {
                    self.collect_multi_preset_chase_elements(
                        inner,
                        param_filter,
                        preset_names,
                        group_store,
                        global_presets,
                        saw_channel,
                        saw_fixture,
                        missing_presets,
                        mismatched_params,
                        chase_data,
                        out,
                    );
                }
            }
            Target::WithParameters(inner, ps) => {
                self.collect_multi_preset_chase_elements(
                    inner,
                    Some(ps.as_slice()),
                    preset_names,
                    group_store,
                    global_presets,
                    saw_channel,
                    saw_fixture,
                    missing_presets,
                    mismatched_params,
                    chase_data,
                    out,
                );
            }
            Target::Parameters(_) => {}
        }
    }

    fn resolve_preset_chase_elements(
        &mut self,
        target: &Target,
        preset_names: &[String],
    ) -> (
        Vec<Vec<(ParamId, Arc<FloatParam>)>>,
        HashMap<ParamId, (Vec<f32>, bool)>,
    ) {
        if preset_names.len() < 2 {
            let msg = "PresetChase requires at least 2 presets".to_string();
            log::warn!("{}", msg);
            self.emit_warn(msg);
            return (Vec::new(), HashMap::new());
        }

        let (base, param_filter) = match target {
            Target::WithParameters(inner, ps) => (inner.as_ref(), Some(ps.as_slice())),
            other => (other, None),
        };

        let mut elements: Vec<Vec<(ParamId, Arc<FloatParam>)>> = Vec::new();
        let mut chase_data: HashMap<ParamId, (Vec<f32>, bool)> = HashMap::new();
        let mut saw_channel = false;
        let mut saw_fixture = false;
        let mut missing_presets = Vec::new();
        let mut mismatched_params = Vec::new();

        {
            let global_presets = self.show.presets.read().unwrap();
            match base {
                Target::Channels(chs) => {
                    if !chs.0.is_empty() {
                        saw_channel = true;
                    }
                }
                Target::Groups(gs) if gs.len() == 1 => {
                    let group_store = self.show.groups.read().unwrap();
                    let tokens =
                        resolve_group_selector_tokens(&gs[0], Some(&group_store), &self.fixtures);
                    drop(group_store);
                    let split_cells = tokens.len() == 1;
                    for tok in tokens {
                        elements.extend(self.resolve_fixture_token_chase_elements(
                            &tok,
                            preset_names,
                            param_filter,
                            &global_presets,
                            split_cells,
                            &mut saw_fixture,
                            &mut missing_presets,
                            &mut mismatched_params,
                            &mut chase_data,
                        ));
                    }
                }
                Target::Fixtures(fxs) if fxs.len() == 1 => {
                    elements.extend(self.resolve_fixture_token_chase_elements(
                        &fxs[0],
                        preset_names,
                        param_filter,
                        &global_presets,
                        true,
                        &mut saw_fixture,
                        &mut missing_presets,
                        &mut mismatched_params,
                        &mut chase_data,
                    ));
                }
                other => {
                    let group_store = self.show.groups.read().unwrap();
                    self.collect_multi_preset_chase_elements(
                        other,
                        param_filter,
                        preset_names,
                        &group_store,
                        &global_presets,
                        &mut saw_channel,
                        &mut saw_fixture,
                        &mut missing_presets,
                        &mut mismatched_params,
                        &mut chase_data,
                        &mut elements,
                    );
                }
            }
        }

        if saw_channel {
            let msg = "PresetChase cannot be applied to raw DMX channels".to_string();
            log::warn!("{}", msg);
            self.emit_warn(msg);
        }
        for name in &missing_presets {
            let msg = format!("PresetChase: unknown preset '{}'", name);
            log::warn!("{}", msg);
            self.emit_warn(msg);
        }
        if !mismatched_params.is_empty() {
            let msg = format!(
                "PresetChase: skipping mismatched parameter(s) [{}] not present in all presets",
                mismatched_params.join(", ")
            );
            log::warn!("{}", msg);
            self.emit_warn(msg);
        }
        if saw_fixture && chase_data.is_empty() && missing_presets.is_empty() {
            let msg = format!(
                "PresetChase: no common parameters across presets [{}]",
                preset_names.join(", ")
            );
            log::warn!("{}", msg);
            self.emit_warn(msg);
        }

        (elements, chase_data)
    }

    #[allow(clippy::too_many_arguments)]
    fn activate_effect_elements(
        &mut self,
        origin: &Origin,
        priority: u8,
        elements: Vec<Vec<(ParamId, Arc<FloatParam>)>>,
        chase_data: HashMap<ParamId, (Vec<f32>, bool)>,
        target_keys: HashSet<String>,
        spec: &crate::engine::fx::EffectSpec,
        env: Envelope,
        touched_params: &mut HashSet<ParamId>,
        update: &mut WorkspaceUpdate,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        let mut seen = HashSet::new();
        let mut fx_params = Vec::new();
        for el in &elements {
            for (pid, param) in el {
                if seen.insert(*pid) {
                    touched_params.insert(*pid);
                    fx_params.push((*pid, param.clone()));
                }
            }
        }
        if fx_params.is_empty() {
            return;
        }

        let seq = self.live_workspace.alloc_seq();

        if let Some(fire_at) = Deadline::from_duration(&env.delay, now, current_beat) {
            // Delay > 0: keep as scheduled `Delayed` entry; do NOT bind or touch yet.
            self.timed_effects.push(TimedEffectEntry {
                origin: origin.clone(),
                priority,
                params: fx_params,
                elements,
                chase_data,
                target_keys,
                spec: spec.clone(),
                env,
                phase: TimedEffectPhase::Delayed,
                deadline: Some(fire_at),
                seq,
                envelope_param: None,
            });
        } else {
            // Flush prior value transitions BEFORE binding new effects
            // so same-cue `At(Level)` + `At(Effect)` does not wipe its own effect.
            let pending = std::mem::take(update);
            self.apply_workspace_updates(pending, now, current_beat, bpm);

            let (phase, deadline) = if !env.ease_in.is_zero() {
                (
                    TimedEffectPhase::Activating,
                    Deadline::from_duration(&env.ease_in, now, current_beat),
                )
            } else {
                match &env.hold {
                    Hold::UntilRelease => (TimedEffectPhase::Active, None),
                    Hold::For(h) if !h.is_zero() => (
                        TimedEffectPhase::Active,
                        Deadline::from_duration(h, now, current_beat),
                    ),
                    Hold::For(_) => {
                        if !env.ease_out.is_zero() {
                            (
                                TimedEffectPhase::Releasing,
                                Deadline::from_duration(&env.ease_out, now, current_beat),
                            )
                        } else {
                            // Zero hold and zero ease_out: remove any prior non-master effect of origin
                            let mut ee = self.effect_engine.write().unwrap();
                            for &(pid, _) in &fx_params {
                                ee.clear_non_master_effects_for_origin(pid, origin, bpm);
                                ee.update_suppression(
                                    pid,
                                    self.live_workspace.controlling_static(pid),
                                    bpm,
                                );
                            }
                            Self::strip_live_timed_effect_params(
                                &mut self.timed_effects,
                                origin,
                                &fx_params,
                            );
                            return;
                        }
                    }
                }
            };

            Self::strip_live_timed_effect_params(&mut self.timed_effects, origin, &fx_params);
            let envelope_param = self.bind_effect_now(
                origin,
                priority,
                seq,
                &fx_params,
                &elements,
                &chase_data,
                &target_keys,
                spec,
                &env,
                now,
                current_beat,
                bpm,
            );
            if phase == TimedEffectPhase::Releasing {
                if let Some(env_pid) = envelope_param {
                    self.start_effect_release_ease(
                        env_pid,
                        origin,
                        &fx_params,
                        &env.ease_out,
                        env.easing,
                        now,
                        current_beat,
                        bpm,
                    );
                }
            }
            self.timed_effects.push(TimedEffectEntry {
                origin: origin.clone(),
                priority,
                params: fx_params,
                elements,
                chase_data,
                target_keys,
                spec: spec.clone(),
                env,
                phase,
                deadline,
                seq,
                envelope_param,
            });
        }
    }

    fn activate_flat_commands_into(
        &mut self,
        priority: u8,
        flat: &[(Origin, Command, TimingSpec)],
        update: &mut WorkspaceUpdate,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> HashSet<ParamId> {
        let preset_store = self.show.presets.clone();
        let mut warned_missing = HashSet::new();
        let mut touched_params = HashSet::new();

        for (origin, cmd, timing_spec) in flat {
            let env = timing_spec.resolve(self.default_easing);

            match cmd {
                Command::At { target, value } => match value {
                    AtValue::Level(_) | AtValue::Preset(_) => {
                        let (targeted_fixtures, _) = self.resolve_fixture_targets(target);
                        let param_values = {
                            let presets = preset_store.read().unwrap();
                            if let AtValue::Preset(name) = value {
                                let found = presets.get(name).is_some()
                                    || targeted_fixtures
                                        .iter()
                                        .any(|rt| rt.fixture.presets.get(name).is_some());
                                if !found && warned_missing.insert(name.to_lowercase()) {
                                    log::warn!("Unknown preset '{}' in command", name);
                                }
                            }
                            let mut vals = Vec::new();
                            for rt in &targeted_fixtures {
                                vals.extend(rt.resolve_at(value, &presets));
                            }
                            vals
                        };

                        for (p, val) in param_values {
                            let p_addr = Arc::as_ptr(&p) as usize;
                            if let Some(&pid) = self.ptr_to_param_id.get(&p_addr) {
                                touched_params.insert(pid);
                                update.extend(self.live_workspace.activate(
                                    pid,
                                    &p,
                                    origin.clone(),
                                    priority,
                                    val,
                                    env.clone(),
                                    now,
                                    current_beat,
                                    bpm,
                                ));
                            }
                        }
                    }
                    AtValue::Effect(spec) => {
                        let (elements, chase_data) = match &spec.effect {
                            EffectFn::PresetChase { presets, .. } => {
                                self.resolve_preset_chase_elements(target, presets)
                            }
                            _ => (self.resolve_effect_elements(target), HashMap::new()),
                        };
                        let target_keys = if Self::target_has_param_filter(target) {
                            HashSet::new()
                        } else {
                            self.resolve_fx_bare_target_scope(target).0
                        };
                        self.activate_effect_elements(
                            origin,
                            priority,
                            elements,
                            chase_data,
                            target_keys,
                            spec,
                            env,
                            &mut touched_params,
                            update,
                            now,
                            current_beat,
                            bpm,
                        );
                    }
                },
                Command::Channel { channels, value } => {
                    let ch_params = self.resolve_channel_params(channels);
                    match value {
                        ChannelValue::Level(level) => {
                            for p in ch_params {
                                let p_addr = Arc::as_ptr(&p) as usize;
                                if let Some(&pid) = self.ptr_to_param_id.get(&p_addr) {
                                    touched_params.insert(pid);
                                    update.extend(self.live_workspace.activate(
                                        pid,
                                        &p,
                                        origin.clone(),
                                        priority,
                                        *level,
                                        env.clone(),
                                        now,
                                        current_beat,
                                        bpm,
                                    ));
                                }
                            }
                        }
                        ChannelValue::Effect(spec) => {
                            if matches!(spec.effect, EffectFn::PresetChase { .. }) {
                                let msg =
                                    "PresetChase cannot be applied to raw DMX channels".to_string();
                                log::warn!("{}", msg);
                                self.emit_warn(msg);
                                continue;
                            }
                            let elements: Vec<Vec<(ParamId, Arc<FloatParam>)>> = ch_params
                                .into_iter()
                                .filter_map(|p| {
                                    let pid = *self.ptr_to_param_id.get(&(Arc::as_ptr(&p) as usize))?;
                                    Some(vec![(pid, p)])
                                })
                                .collect();
                            let target_keys: HashSet<String> =
                                channels.0.iter().map(|c| format!("ch:{}", c)).collect();
                            self.activate_effect_elements(
                                origin,
                                priority,
                                elements,
                                HashMap::new(),
                                target_keys,
                                spec,
                                env,
                                &mut touched_params,
                                update,
                                now,
                                current_beat,
                                bpm,
                            );
                        }
                    }
                }
                Command::FxControl { target, control } => {
                    let pending = std::mem::take(update);
                    self.apply_workspace_updates(pending, now, current_beat, bpm);
                    let params = self.resolve_stop_effect_params(target);
                    let mut seen = HashSet::new();
                    let mut target_pids = Vec::new();
                    for p in &params {
                        if let Some(&pid) = self.ptr_to_param_id.get(&(Arc::as_ptr(p) as usize)) {
                            if seen.insert(pid) {
                                target_pids.push(pid);
                            }
                        }
                    }
                    let bare_scope = if Self::target_has_param_filter(target) {
                        None
                    } else {
                        Some(self.resolve_fx_bare_target_scope(target))
                    };
                    let res = self.effect_engine.write().unwrap().apply_fx_control_with_scope(
                        &target_pids,
                        bare_scope.as_ref().map(|(k, p)| (k, p)),
                        control,
                        now,
                        current_beat,
                        bpm,
                    );
                    match res {
                        crate::engine::fx::engine::FxControlResult::Applied(_) => {}
                        crate::engine::fx::engine::FxControlResult::PartialMatch => {
                            let msg = format!(
                                "Refusing partial fx control on '{}': target must match the full running effect group",
                                target.format_cli()
                            );
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                        }
                        crate::engine::fx::engine::FxControlResult::NoMatch => {
                            let msg = format!(
                                "No matching running effect group for '{}'",
                                target.format_cli()
                            );
                            log::warn!("{}", msg);
                            self.emit_warn(msg);
                        }
                    }
                }
                Command::StopEffect { target } => {
                    let pending = std::mem::take(update);
                    self.apply_workspace_updates(pending, now, current_beat, bpm);
                    let params = self.resolve_stop_effect_params(target);
                    let target_pids: HashSet<ParamId> = params
                        .iter()
                        .filter_map(|p| self.ptr_to_param_id.get(&(Arc::as_ptr(p) as usize)).copied())
                        .collect();
                    let filter = if target_pids.is_empty() {
                        None
                    } else {
                        Some(&target_pids)
                    };
                    self.release_timed_effects_for_origins(
                        |o| o.is_or_child_of(origin),
                        filter,
                        CancelScheduled::MatchingOrigins,
                        &TimingSpec::default(),
                        now,
                        current_beat,
                        bpm,
                    );
                }
                _ => {}
            }
        }

        touched_params
    }

    fn strip_live_timed_effect_params(
        timed_effects: &mut Vec<TimedEffectEntry>,
        origin: &Origin,
        params: &[(ParamId, Arc<FloatParam>)],
    ) {
        let pid_set: HashSet<ParamId> = params.iter().map(|(pid, _)| *pid).collect();
        timed_effects.retain_mut(|te| {
            if &te.origin == origin && te.phase != TimedEffectPhase::Delayed {
                te.params.retain(|(pid, _)| !pid_set.contains(pid));
                !te.params.is_empty()
            } else {
                true
            }
        });
    }

    fn promote_effect_ease_param(
        root_effect: &mut EffectFn,
        prop: &str,
        ee: &mut EffectEngine,
        owned_params: &mut Vec<ParamId>,
    ) -> Option<(ParamId, f32, bool)> {
        let param_ref = match (root_effect, prop) {
            (EffectFn::Wave { height, .. } | EffectFn::Random { height, .. }, "height") => height,
            (EffectFn::PresetChase { mix, .. }, "mix" | "height") => mix,
            (
                EffectFn::Wave { periodic, .. }
                | EffectFn::Random { periodic, .. }
                | EffectFn::PresetChase { periodic, .. },
                "width",
            ) => &mut periodic.width,
            (
                EffectFn::Wave { periodic, .. }
                | EffectFn::Random { periodic, .. }
                | EffectFn::PresetChase { periodic, .. },
                "time" | "duration",
            ) => match &mut periodic.time {
                EffectDuration::Seconds(p) | EffectDuration::Beats(p) => p,
            },
            _ => return None,
        };
        match *param_ref {
            ParamRef::Literal(target_val) => {
                let (pid, _) = ee.alloc_fx_param(prop, target_val);
                *param_ref = ParamRef::Param(pid);
                owned_params.push(pid);
                Some((pid, target_val, false))
            }
            ParamRef::Param(existing_pid) => {
                // Only reuse effect-owned sub-effect parameters for cue ease_in/ease_out;
                // never mutate or zero out shared global.* or pb.* parameters.
                let is_owned = ee
                    .registry
                    .get_entry(existing_pid)
                    .is_some_and(|e| e.category == ParamCategory::Effect);
                if is_owned {
                    let target_val = ee.registry.load(existing_pid);
                    Some((existing_pid, target_val, true))
                } else {
                    None
                }
            }
            ParamRef::SubEffect(_) | ParamRef::Named(_) => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_effect_release_ease(
        &self,
        env_pid: ParamId,
        origin: &Origin,
        params: &[(ParamId, Arc<FloatParam>)],
        duration: &EffectDuration,
        easing: Easing,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        if duration.is_zero() {
            return;
        }
        let mut ee = self.effect_engine.write().unwrap();
        let from = ee.registry.load_computed(env_pid);
        ee.clear_all_effects_for(env_pid);
        if let Some(p) = ee.registry.get_param(env_pid) {
            p.store_without_timestamp(0.0);
        }
        ee.add_effect_at(
            env_pid,
            EffectFn::Ease {
                from_val: Some(from),
                to_val: 0.0,
                duration: duration.clone(),
                easing,
            },
            MathOp::Replace,
            0.0,
            origin.clone(),
            current_beat,
            false,
            now,
        );
        ee.recompute_param_fx(env_pid, bpm);
        for &(pid, _) in params {
            ee.recompute_param_fx(pid, bpm);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_effect_now(
        &mut self,
        origin: &Origin,
        priority: u8,
        seq: u64,
        fx_params: &[(ParamId, Arc<FloatParam>)],
        elements: &[Vec<(ParamId, Arc<FloatParam>)>],
        chase_data: &HashMap<ParamId, (Vec<f32>, bool)>,
        target_keys: &HashSet<String>,
        spec: &crate::engine::fx::EffectSpec,
        env: &Envelope,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> Option<ParamId> {
        let list_masters = self.active_origin_masters();
        let mut ee = self.effect_engine.write().unwrap();

        let mut warnings: Vec<String> = Vec::new();
        let mut owned_params = Vec::new();
        let mut sub_param_ids = Vec::new();
        for sub in &spec.sub_effects {
            let mut sub_eff = sub.effect.clone();
            resolve_effect_param_refs(
                &mut sub_eff,
                &sub_param_ids,
                &self.show,
                &ee.registry,
                &mut warnings,
            );
            let init_base = match &sub_eff {
                EffectFn::Ease { to_val, .. } => *to_val,
                _ => 0.0,
            };
            let (sub_pid, _) = ee.alloc_fx_param("sub", init_base);
            ee.add_effect_at(
                sub_pid,
                sub_eff,
                sub.op,
                0.0,
                origin.clone(),
                current_beat,
                true,
                now,
            );
            ee.recompute_param_fx(sub_pid, bpm);
            owned_params.push(sub_pid);
            sub_param_ids.push(sub_pid);
        }

        let mut root_effect = spec.effect.clone();
        resolve_effect_param_refs(
            &mut root_effect,
            &sub_param_ids,
            &self.show,
            &ee.registry,
            &mut warnings,
        );

        let envelope_param = if let Some(prop) = spec.effective_ease_param() {
            if let Some((env_pid, target_val, was_existing_sub)) =
                Self::promote_effect_ease_param(&mut root_effect, prop, &mut ee, &mut owned_params)
            {
                if !was_existing_sub && !env.ease_in.is_zero() {
                    ee.add_effect_at(
                        env_pid,
                        EffectFn::Ease {
                            from_val: Some(0.0),
                            to_val: target_val,
                            duration: env.ease_in.clone(),
                            easing: env.easing,
                        },
                        MathOp::Replace,
                        0.0,
                        origin.clone(),
                        current_beat,
                        false,
                        now,
                    );
                    ee.recompute_param_fx(env_pid, bpm);
                }
                Some(env_pid)
            } else {
                None
            }
        } else {
            None
        };

        let elem_count = elements.len();
        let periodic_setup = root_effect.periodic().map(|periodic| {
            self.wave_rng_state = self
                .wave_rng_state
                .wrapping_add(seq)
                .wrapping_add(1);
            let mut rng = self.wave_rng_state;
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            self.wave_rng_state = rng;
            let offsets = crate::engine::fx::compute_wave_offsets(
                elem_count,
                periodic.group_by,
                periodic.split,
                periodic.mirror,
                periodic.phase,
                rng,
            );
            let min_off = offsets.iter().copied().fold(f32::INFINITY, f32::min);
            let max_off = offsets.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let min_off = if min_off.is_finite() { min_off } else { 0.0 };
            let max_off = if max_off.is_finite() { max_off } else { 0.0 };

            let resolved_dir = match periodic.direction {
                crate::engine::fx::WaveDirection::Random => {
                    if rng & 1 == 0 {
                        crate::engine::fx::WaveDirection::Forward
                    } else {
                        crate::engine::fx::WaveDirection::Backward
                    }
                }
                crate::engine::fx::WaveDirection::Alternate => {
                    let pids: Vec<ParamId> = fx_params.iter().map(|(pid, _)| *pid).collect();
                    let key = (origin.clone(), pids);
                    let entry = self.alternate_wave_toggle.entry(key).or_insert(false);
                    let dir = if *entry {
                        crate::engine::fx::WaveDirection::Backward
                    } else {
                        crate::engine::fx::WaveDirection::Forward
                    };
                    *entry = !*entry;
                    dir
                }
                other => other,
            };
            (
                offsets,
                resolved_dir,
                min_off,
                max_off,
                periodic.group_by.max(1),
                rng,
            )
        });

        // Aggregate (phase_offsets, rng_slots) across all elements containing each unique ParamId.
        let mut pid_layout: HashMap<ParamId, (Vec<f32>, Vec<usize>)> = HashMap::new();
        let gb_safe = periodic_setup.as_ref().map(|s| s.4).unwrap_or(1);
        for (elem_idx, el) in elements.iter().enumerate() {
            let off = periodic_setup
                .as_ref()
                .map(|(offs, _, _, _, _, _)| offs[elem_idx])
                .unwrap_or(0.0);
            let slot_idx = elem_idx / gb_safe;
            for &(pid, _) in el {
                let entry = pid_layout.entry(pid).or_default();
                entry.0.push(off);
                entry.1.push(slot_idx);
            }
        }

        let element_pid_buckets: Vec<Vec<ParamId>> = elements
            .iter()
            .map(|el| el.iter().map(|(pid, _)| *pid).collect())
            .collect();
        let mut group_eids = Vec::with_capacity(fx_params.len());

        for (pid, param) in fx_params {
            ee.clear_non_master_effects_for_origin(*pid, origin, bpm);
            let (p_offsets, p_slots) = pid_layout
                .remove(pid)
                .unwrap_or_else(|| (vec![0.0], vec![0]));
            let primary_off = p_offsets.first().copied().unwrap_or(0.0);
            let eid = ee.add_effect_with_priority(
                *pid,
                root_effect.clone(),
                spec.op,
                primary_off,
                origin.clone(),
                priority,
                seq,
                current_beat,
                false,
                now,
            );
            if let Some((_, resolved_dir, min_off, max_off, _, group_seed)) = &periodic_setup {
                ee.set_element_layout(eid, p_offsets, p_slots, *resolved_dir, *min_off, *max_off);
                if matches!(&root_effect, EffectFn::Random { .. }) {
                    ee.set_random_seed(eid, (*group_seed).max(1));
                }
            } else {
                ee.set_element_layout(
                    eid,
                    p_offsets,
                    p_slots,
                    crate::engine::fx::WaveDirection::Forward,
                    0.0,
                    0.0,
                );
            }
            if let Some((vals, easeable)) = chase_data.get(pid) {
                ee.set_chase_values(eid, vals.clone(), *easeable);
            }
            ee.register_owned_params(eid, owned_params.clone());
            group_eids.push(eid);
            Self::attach_origin_masters_for_param(
                &self.fixtures,
                &list_masters,
                &mut *ee,
                origin,
                *pid,
                param,
                now,
                current_beat,
            );
            ee.update_suppression(*pid, self.live_workspace.controlling_static(*pid), bpm);
        }

        if !group_eids.is_empty() {
            ee.register_effect_group_with_scope(
                origin.clone(),
                element_pid_buckets,
                group_eids,
                target_keys.clone(),
            );
        }

        drop(ee);
        for msg in warnings {
            log::warn!("{}", msg);
            self.emit_warn(msg);
        }

        envelope_param
    }

    fn advance_timed_effects(&mut self, now: Instant, current_beat: f32, bpm: f32) {
        loop {
            let mut best_idx: Option<usize> = None;
            let mut best_key: Option<(f64, u64)> = None;
            for (idx, te) in self.timed_effects.iter().enumerate() {
                if let Some(dl) = te.deadline {
                    if dl.is_due(now, current_beat) {
                        let k = dl.secs_from_now(now, current_beat, bpm);
                        let better = match best_key {
                            None => true,
                            Some((bk, bs)) => match k.total_cmp(&bk) {
                                std::cmp::Ordering::Less => true,
                                std::cmp::Ordering::Equal => te.seq < bs,
                                std::cmp::Ordering::Greater => false,
                            },
                        };
                        if better {
                            best_idx = Some(idx);
                            best_key = Some((k, te.seq));
                        }
                    }
                }
            }

            let Some(idx) = best_idx else {
                break;
            };

            let mut entry = self.timed_effects.remove(idx);
            let dl = entry.deadline.expect("due timed_effect has deadline");
            let (ev_now, ev_beat) = dl.to_instant_and_beat(now, current_beat, bpm);

            match entry.phase {
                TimedEffectPhase::Delayed => {
                    entry.seq = self.live_workspace.alloc_seq();
                    Self::strip_live_timed_effect_params(
                        &mut self.timed_effects,
                        &entry.origin,
                        &entry.params,
                    );
                    entry.envelope_param = self.bind_effect_now(
                        &entry.origin,
                        entry.priority,
                        entry.seq,
                        &entry.params,
                        &entry.elements,
                        &entry.chase_data,
                        &entry.target_keys,
                        &entry.spec,
                        &entry.env,
                        ev_now,
                        ev_beat,
                        bpm,
                    );

                    if !entry.env.ease_in.is_zero() {
                        entry.phase = TimedEffectPhase::Activating;
                        entry.deadline = Deadline::advance_from(
                            Some(dl),
                            &entry.env.ease_in,
                            now,
                            current_beat,
                            bpm,
                        );
                        self.timed_effects.push(entry);
                    } else {
                        match &entry.env.hold {
                            Hold::UntilRelease => {
                                entry.phase = TimedEffectPhase::Active;
                                entry.deadline = None;
                                self.timed_effects.push(entry);
                            }
                            Hold::For(h) if !h.is_zero() => {
                                entry.phase = TimedEffectPhase::Active;
                                entry.deadline =
                                    Deadline::advance_from(Some(dl), h, now, current_beat, bpm);
                                self.timed_effects.push(entry);
                            }
                            Hold::For(_) => {
                                if !entry.env.ease_out.is_zero() {
                                    if let Some(env_pid) = entry.envelope_param {
                                        self.start_effect_release_ease(
                                            env_pid,
                                            &entry.origin,
                                            &entry.params,
                                            &entry.env.ease_out,
                                            entry.env.easing,
                                            ev_now,
                                            ev_beat,
                                            bpm,
                                        );
                                    }
                                    entry.phase = TimedEffectPhase::Releasing;
                                    entry.deadline = Deadline::advance_from(
                                        Some(dl),
                                        &entry.env.ease_out,
                                        now,
                                        current_beat,
                                        bpm,
                                    );
                                    self.timed_effects.push(entry);
                                } else {
                                    self.unbind_timed_effect(&entry.origin, &entry.params, bpm);
                                }
                            }
                        }
                    }
                }
                TimedEffectPhase::Activating => {
                    match &entry.env.hold {
                        Hold::UntilRelease => {
                            entry.phase = TimedEffectPhase::Active;
                            entry.deadline = None;
                            self.timed_effects.push(entry);
                        }
                        Hold::For(h) => {
                            entry.phase = TimedEffectPhase::Active;
                            entry.deadline = if h.is_zero() {
                                Some(dl)
                            } else {
                                Deadline::advance_from(Some(dl), h, now, current_beat, bpm)
                            };
                            self.timed_effects.push(entry);
                        }
                    }
                }
                TimedEffectPhase::Active => {
                    if !entry.env.ease_out.is_zero() {
                        if let Some(env_pid) = entry.envelope_param {
                            self.start_effect_release_ease(
                                env_pid,
                                &entry.origin,
                                &entry.params,
                                &entry.env.ease_out,
                                entry.env.easing,
                                ev_now,
                                ev_beat,
                                bpm,
                            );
                        }
                        entry.phase = TimedEffectPhase::Releasing;
                        entry.deadline = Deadline::advance_from(
                            Some(dl),
                            &entry.env.ease_out,
                            now,
                            current_beat,
                            bpm,
                        );
                        self.timed_effects.push(entry);
                    } else {
                        self.unbind_timed_effect(&entry.origin, &entry.params, bpm);
                    }
                }
                TimedEffectPhase::Releasing => {
                    self.unbind_timed_effect(&entry.origin, &entry.params, bpm);
                }
            }
            self.reconcile_lifecycle();
        }

        // Prune timed effect entries whose finite Wave instances have retired in EffectEngine.
        let pruned_any = {
            let ee = self.effect_engine.read().unwrap();
            let before = self.timed_effects.len();
            self.timed_effects.retain(|te| {
                if te.phase == TimedEffectPhase::Delayed {
                    return true;
                }
                let pids: Vec<ParamId> = te.params.iter().map(|(pid, _)| *pid).collect();
                ee.has_non_master_effects_for(&te.origin, &pids)
            });
            self.timed_effects.len() != before
        };
        if pruned_any {
            self.reconcile_lifecycle();
        }
    }

    fn unbind_timed_effect(
        &self,
        origin: &Origin,
        params: &[(ParamId, Arc<FloatParam>)],
        bpm: f32,
    ) {
        {
            let mut ee = self.effect_engine.write().unwrap();
            let root = origin.root();
            for &(pid, _) in params {
                ee.clear_non_master_effects_for_origin(pid, origin, bpm);
                let has_static = self
                    .live_workspace
                    .param_states
                    .get(&pid)
                    .map_or(false, |ps| ps.active_sources.keys().any(|o| o.root() == root));
                let has_other_te = self.timed_effects.iter().any(|te| {
                    te.origin.root() == root
                        && te.phase != TimedEffectPhase::Delayed
                        && te.params.iter().any(|(p, _)| *p == pid)
                });
                if !has_static && !has_other_te {
                    ee.remove_origin_masters(pid, root, bpm);
                }
                ee.update_suppression(pid, self.live_workspace.controlling_static(pid), bpm);
            }
            let still_has_live = self
                .timed_effects
                .iter()
                .any(|te| &te.origin == origin && te.phase != TimedEffectPhase::Delayed);
            if !still_has_live {
                ee.remove_origin(origin);
            }
        }
    }

    fn release_timed_effects_for_origins<F>(
        &mut self,
        match_origin: F,
        only_params: Option<&HashSet<ParamId>>,
        cancel_scheduled: CancelScheduled,
        release_override: &TimingSpec,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) where
        F: Fn(&Origin) -> bool,
    {
        match cancel_scheduled {
            CancelScheduled::None => {}
            CancelScheduled::MatchingOrigins => {
                self.timed_effects.retain_mut(|te| {
                    if te.phase == TimedEffectPhase::Delayed && match_origin(&te.origin) {
                        if let Some(filter) = only_params {
                            te.params.retain(|(pid, _)| !filter.contains(pid));
                            !te.params.is_empty()
                        } else {
                            false
                        }
                    } else {
                        true
                    }
                });
            }
            CancelScheduled::All => {
                self.timed_effects
                    .retain(|te| te.phase != TimedEffectPhase::Delayed);
            }
        }

        let hold_override = match &release_override.hold {
            Some(Hold::For(d)) if !d.is_zero() => Some(d.clone()),
            _ => None,
        };

        let existing = std::mem::take(&mut self.timed_effects);
        let mut kept = Vec::with_capacity(existing.len());
        let mut to_unbind: Vec<(Origin, Vec<(ParamId, Arc<FloatParam>)>)> = Vec::new();
        let mut to_ease_out: Vec<(
            ParamId,
            Origin,
            Vec<(ParamId, Arc<FloatParam>)>,
            EffectDuration,
            Easing,
        )> = Vec::new();
        let mut checked_origins: HashSet<Origin> = HashSet::new();

        for mut entry in existing {
            if entry.phase == TimedEffectPhase::Delayed || !match_origin(&entry.origin) {
                kept.push(entry);
                continue;
            }
            checked_origins.insert(entry.origin.clone());

            let (affected, unaffected): (Vec<_>, Vec<_>) = entry
                .params
                .into_iter()
                .partition(|(pid, _)| only_params.map_or(true, |f| f.contains(pid)));

            if affected.is_empty() {
                entry.params = unaffected;
                kept.push(entry);
                continue;
            }

            let affected_env_pid = if unaffected.is_empty() {
                entry.envelope_param
            } else {
                None
            };

            if let Some(ref hold_dur) = hold_override {
                let dl = Deadline::from_duration(hold_dur, now, current_beat);
                if matches!(
                    entry.phase,
                    TimedEffectPhase::Activating | TimedEffectPhase::Active
                ) {
                    let mut new_env = entry.env.clone();
                    if let Some(ref out_ov) = release_override.ease_out {
                        new_env.ease_out = out_ov.clone();
                    }
                    kept.push(TimedEffectEntry {
                        origin: entry.origin.clone(),
                        priority: entry.priority,
                        elements: entry
                            .elements
                            .iter()
                            .map(|el| {
                                el.iter()
                                    .filter(|(pid, _)| affected.iter().any(|(ap, _)| ap == pid))
                                    .cloned()
                                    .collect()
                            })
                            .collect(),
                        chase_data: entry.chase_data.clone(),
                        target_keys: entry.target_keys.clone(),
                        params: affected,
                        spec: entry.spec.clone(),
                        env: new_env,
                        phase: TimedEffectPhase::Active,
                        deadline: dl,
                        seq: entry.seq,
                        envelope_param: affected_env_pid,
                    });
                } else {
                    kept.push(TimedEffectEntry {
                        origin: entry.origin.clone(),
                        priority: entry.priority,
                        elements: entry
                            .elements
                            .iter()
                            .map(|el| {
                                el.iter()
                                    .filter(|(pid, _)| affected.iter().any(|(ap, _)| ap == pid))
                                    .cloned()
                                    .collect()
                            })
                            .collect(),
                        chase_data: entry.chase_data.clone(),
                        target_keys: entry.target_keys.clone(),
                        params: affected,
                        spec: entry.spec.clone(),
                        env: entry.env.clone(),
                        phase: entry.phase,
                        deadline: entry.deadline,
                        seq: entry.seq,
                        envelope_param: affected_env_pid,
                    });
                }
                if !unaffected.is_empty() {
                    entry.params = unaffected;
                    kept.push(entry);
                }
                continue;
            }

            let out_eff = release_override
                .ease_out
                .clone()
                .unwrap_or_else(|| entry.env.ease_out.clone());
            let immediate = release_override
                .ease_out
                .as_ref()
                .map_or(true, |d| d.is_zero());

            if entry.phase == TimedEffectPhase::Releasing {
                if immediate {
                    to_unbind.push((entry.origin.clone(), affected));
                } else {
                    if let Some(env_pid) = affected_env_pid {
                        to_ease_out.push((
                            env_pid,
                            entry.origin.clone(),
                            affected.clone(),
                            out_eff.clone(),
                            entry.env.easing,
                        ));
                    }
                    let dl = Deadline::from_duration(&out_eff, now, current_beat);
                    let mut new_env = entry.env.clone();
                    new_env.ease_out = out_eff;
                    kept.push(TimedEffectEntry {
                        origin: entry.origin.clone(),
                        priority: entry.priority,
                        elements: entry
                            .elements
                            .iter()
                            .map(|el| {
                                el.iter()
                                    .filter(|(pid, _)| affected.iter().any(|(ap, _)| ap == pid))
                                    .cloned()
                                    .collect()
                            })
                            .collect(),
                        chase_data: entry.chase_data.clone(),
                        target_keys: entry.target_keys.clone(),
                        params: affected,
                        spec: entry.spec.clone(),
                        env: new_env,
                        phase: TimedEffectPhase::Releasing,
                        deadline: dl,
                        seq: entry.seq,
                        envelope_param: affected_env_pid,
                    });
                }
            } else if out_eff.is_zero() {
                to_unbind.push((entry.origin.clone(), affected));
            } else {
                if let Some(env_pid) = affected_env_pid {
                    to_ease_out.push((
                        env_pid,
                        entry.origin.clone(),
                        affected.clone(),
                        out_eff.clone(),
                        entry.env.easing,
                    ));
                }
                let dl = Deadline::from_duration(&out_eff, now, current_beat);
                let mut new_env = entry.env.clone();
                new_env.ease_out = out_eff;
                kept.push(TimedEffectEntry {
                    origin: entry.origin.clone(),
                    priority: entry.priority,
                    elements: entry
                        .elements
                        .iter()
                        .map(|el| {
                            el.iter()
                                .filter(|(pid, _)| affected.iter().any(|(ap, _)| ap == pid))
                                .cloned()
                                .collect()
                        })
                        .collect(),
                    chase_data: entry.chase_data.clone(),
                    target_keys: entry.target_keys.clone(),
                    params: affected,
                    spec: entry.spec.clone(),
                    env: new_env,
                    phase: TimedEffectPhase::Releasing,
                    deadline: dl,
                    seq: entry.seq,
                    envelope_param: affected_env_pid,
                });
            }

            if !unaffected.is_empty() {
                entry.params = unaffected;
                kept.push(entry);
            }
        }

        self.timed_effects = kept;

        for (env_pid, orig, params, out_dur, easing) in to_ease_out {
            self.start_effect_release_ease(
                env_pid,
                &orig,
                &params,
                &out_dur,
                easing,
                now,
                current_beat,
                bpm,
            );
        }

        for (orig, params) in to_unbind {
            self.unbind_timed_effect(&orig, &params, bpm);
        }

        // Clean any remaining sub-effects for matched origins that no longer have live entries
        for orig in checked_origins {
            let still_has_live = self
                .timed_effects
                .iter()
                .any(|te| te.origin == orig && te.phase != TimedEffectPhase::Delayed);
            if !still_has_live {
                self.effect_engine.write().unwrap().remove_origin(&orig);
            }
        }
    }

    fn apply_workspace_updates(
        &mut self,
        update: WorkspaceUpdate,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        if update.transitions.is_empty() && update.removed_sources.is_empty() {
            return;
        }
        let list_masters = self.active_origin_masters();
        let mut ee = self.effect_engine.write().unwrap();
        Self::apply_workspace_updates_with_ee(
            &self.live_workspace,
            &self.fixtures,
            &list_masters,
            &mut self.timed_effects,
            &mut ee,
            update,
            now,
            current_beat,
            bpm,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn attach_origin_masters_for_param(
        fixtures: &HashMap<String, Arc<Fixture>>,
        list_masters: &HashMap<Origin, Vec<ParamId>>,
        ee: &mut EffectEngine,
        origin: &Origin,
        pid: ParamId,
        param: &Arc<FloatParam>,
        now: Instant,
        current_beat: f32,
    ) {
        let is_dimmer = Self::is_dimmer_param_in(fixtures, param);
        let is_channel = ee
            .registry
            .get_entry(pid)
            .map_or(false, |e| e.category == ParamCategory::Channel);

        let root = origin.root();

        if let Origin::Playback(pb_name) = root {
            if is_dimmer {
                let pb_key = format!("pb.{}", pb_name);
                if let Some(pb_pid) = ee.registry.lookup(&pb_key) {
                    if !ee.has_origin_master(pid, root, pb_pid) {
                        ee.add_effect_at(
                            pid,
                            EffectFn::Follow {
                                source: pb_pid,
                                delay: EffectDuration::zero(),
                                offset: 0.0,
                                scale: Some(1.0 / 100.0),
                            },
                            MathOp::Multiply,
                            0.0,
                            root.clone(),
                            current_beat,
                            false,
                            now,
                        );
                    }
                }
            }
        }

        if let Some(master_pids) = list_masters.get(root) {
            if is_dimmer || is_channel {
                for &master_pid in master_pids {
                    if !ee.has_origin_master(pid, root, master_pid) {
                        ee.add_effect_at(
                            pid,
                            EffectFn::Follow {
                                source: master_pid,
                                delay: EffectDuration::zero(),
                                offset: 0.0,
                                scale: None,
                            },
                            MathOp::Multiply,
                            0.0,
                            root.clone(),
                            current_beat,
                            false,
                            now,
                        );
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_workspace_updates_with_ee(
        live_workspace: &LiveWorkspace,
        fixtures: &HashMap<String, Arc<Fixture>>,
        list_masters: &HashMap<Origin, Vec<ParamId>>,
        timed_effects: &mut Vec<TimedEffectEntry>,
        ee: &mut EffectEngine,
        update: WorkspaceUpdate,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        let mut affected_pids: HashSet<ParamId> = HashSet::new();

        // Apply base stores & Ease transitions BEFORE removing origin master Follow
        // so immediate stops never expose unscaled old base.
        if !update.transitions.is_empty() {
            // Deduplicate transitions by `pid` (keeping latest target/curve while remembering any activation)
            let mut dedup: Vec<(Transition, bool)> = Vec::new();
            for tr in update.transitions {
                affected_pids.insert(tr.pid);
                if !tr.is_release {
                    // Static activation clears same-origin non-master effects on that param
                    ee.clear_non_master_effects_for_origin(tr.pid, &tr.owner, bpm);
                    timed_effects.retain_mut(|te| {
                        if te.phase != TimedEffectPhase::Delayed && te.origin == tr.owner {
                            te.params.retain(|(pid, _)| *pid != tr.pid);
                            !te.params.is_empty()
                        } else {
                            true
                        }
                    });
                }
                let act = !tr.is_release;
                if let Some((existing, any_act)) = dedup.iter_mut().find(|(e, _)| e.pid == tr.pid) {
                    *existing = tr;
                    *any_act |= act;
                } else {
                    dedup.push((tr, act));
                }
            }

            for (tr, any_act) in dedup {
                if any_act {
                    Self::attach_origin_masters_for_param(
                        fixtures,
                        list_masters,
                        ee,
                        &tr.owner,
                        tr.pid,
                        &tr.param,
                        now,
                        current_beat,
                    );
                }

                // Merge key (`last_updated`) is managed uniformly via `ee.update_suppression` below.
                if tr.duration.is_zero() || tr.easing == Easing::Step {
                    tr.param.store_without_timestamp(tr.to);
                    ee.clear_eases_for(tr.pid);
                    ee.recompute_param_fx(tr.pid, bpm);
                } else {
                    // A7 + A9: Capture slot-0 start value, install Ease + recompute modulators,
                    // then store new base — all while holding `ee` write lock so no 1-frame flash can occur!
                    let from = ee.current_slot0_val(tr.pid);
                    ee.add_effect_at(
                        tr.pid,
                        EffectFn::Ease {
                            from_val: Some(from),
                            to_val: tr.to,
                            duration: tr.duration,
                            easing: tr.easing,
                        },
                        MathOp::Replace,
                        0.0,
                        tr.owner,
                        current_beat,
                        false,
                        now,
                    );
                    ee.recompute_param_fx(tr.pid, bpm);
                    tr.param.store_without_timestamp(tr.to);
                }
            }
        }

        // A3: Remove origin master Follow only when LiveWorkspace and timed_effects have removed that source
        for (pid, origin) in update.removed_sources {
            affected_pids.insert(pid);
            let root = origin.root();
            let has_live_ws = live_workspace
                .param_states
                .get(&pid)
                .map_or(false, |ps| ps.active_sources.keys().any(|o| o.root() == root));
            let has_live_te = timed_effects.iter().any(|te| {
                te.origin.root() == root
                    && te.phase != TimedEffectPhase::Delayed
                    && te.params.iter().any(|(p, _)| *p == pid)
            });
            if !has_live_ws && !has_live_te {
                ee.remove_origin_masters(pid, root, bpm);
            }
        }

        // B025 + B026: Update suppression flags and unified `(priority, seq)` merge keys across all affected params
        for pid in affected_pids {
            ee.update_suppression(pid, live_workspace.controlling_static(pid), bpm);
        }
    }
}

fn resolve_named_param_id(
    name: &str,
    show: &Show,
    registry: &crate::engine::fx::ParamRegistry,
) -> Option<ParamId> {
    if let Some(pid) = registry.lookup(name) {
        return Some(pid);
    }
    if name.len() > 7 && name[..7].eq_ignore_ascii_case("global.") {
        let (canonical, _, _) = crate::engine::resolve_global_param_meta(show, &name[7..])?;
        return registry.lookup(&format!("global.{}", canonical));
    }
    if name.len() > 3 && name[..3].eq_ignore_ascii_case("pb.") {
        return registry.lookup(&name.to_ascii_lowercase());
    }
    None
}

fn resolve_effect_param_refs(
    effect: &mut EffectFn,
    sub_param_ids: &[ParamId],
    show: &Show,
    registry: &crate::engine::fx::ParamRegistry,
    warnings: &mut Vec<String>,
) {
    match effect {
        EffectFn::Wave {
            height: amp,
            periodic,
            ..
        }
        | EffectFn::Random {
            height: amp,
            periodic,
            ..
        }
        | EffectFn::PresetChase {
            mix: amp, periodic, ..
        } => {
            resolve_param_ref_full(amp, sub_param_ids, show, registry, warnings);
            resolve_param_ref_full(&mut periodic.width, sub_param_ids, show, registry, warnings);
            resolve_duration_ref_full(&mut periodic.time, sub_param_ids, show, registry, warnings);
        }
        EffectFn::Follow { delay, .. } => {
            resolve_duration_ref_full(delay, sub_param_ids, show, registry, warnings);
        }
        EffectFn::Ease { duration, .. } => {
            resolve_duration_ref_full(duration, sub_param_ids, show, registry, warnings);
        }
        EffectFn::Static { .. } => {}
    }
}

fn resolve_param_ref_full(
    param: &mut ParamRef,
    sub_param_ids: &[ParamId],
    show: &Show,
    registry: &crate::engine::fx::ParamRegistry,
    warnings: &mut Vec<String>,
) {
    match param {
        ParamRef::SubEffect(idx) => {
            *param = ParamRef::Param(sub_param_ids[*idx]);
        }
        ParamRef::Named(name) => {
            if let Some(pid) = resolve_named_param_id(name, show, registry) {
                *param = ParamRef::Param(pid);
            } else {
                let msg = format!(
                    "Unknown effect variable '{}' (falling back to 0)",
                    ParamRef::format_named_cli(name)
                );
                if !warnings.contains(&msg) {
                    warnings.push(msg);
                }
                *param = ParamRef::Literal(0.0);
            }
        }
        ParamRef::Literal(_) | ParamRef::Param(_) => {}
    }
}

fn resolve_duration_ref_full(
    dur: &mut EffectDuration,
    sub_param_ids: &[ParamId],
    show: &Show,
    registry: &crate::engine::fx::ParamRegistry,
    warnings: &mut Vec<String>,
) {
    match dur {
        EffectDuration::Seconds(p) | EffectDuration::Beats(p) => {
            resolve_param_ref_full(p, sub_param_ids, show, registry, warnings);
        }
    }
}

#[cfg(test)]
#[path = "processor_tests.rs"]
mod tests;

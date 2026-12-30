pub mod bus;
pub mod command;
pub mod events;
pub mod fixture;
pub mod fx;
pub mod patch;
pub mod playback;
pub mod processor;
pub mod profile;
mod store_mut;
pub mod target;
pub mod workspace;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock},
    thread,
    time::{Duration, Instant},
};

use crate::engine::fixture::Fixture;
use crate::engine::fx::EffectEngine;
use crate::engine::processor::CommandProcessor;
use crate::engine::{command::SystemCommand, profile::OflProfile};
use crate::store::show::Show;
use crate::{
    output::config::OutputsConfig,
    output::manager::{OutputManager, SharedOutputManager},
    param::FloatParam,
    timing::Timer,
};

pub fn render_frame(
    fixtures: &HashMap<String, Arc<Fixture>>,
    raw_channels: &[Arc<FloatParam>],
    gm_scale: f32,
    gm_priority: u8,
    out: &mut [[u8; 512]],
) {
    let num_universes = out.len();
    let mut fixture_data = vec![[0u8; 512]; num_universes];
    let mut fixture_times = vec![[0u64; 512]; num_universes];

    for f in fixtures.values() {
        if f.universe >= 1 && (f.universe as usize) <= num_universes {
            let u_idx = (f.universe - 1) as usize;
            f.render(
                &mut fixture_data[u_idx],
                &mut fixture_times[u_idx],
                gm_scale,
                gm_priority,
            );
        }
    }

    for u_idx in 0..num_universes {
        let base = u_idx * 512;
        for i in 0..512 {
            let raw_idx = base + i;
            if raw_idx < raw_channels.len()
                && raw_channels[raw_idx].last_updated() > fixture_times[u_idx][i]
            {
                out[u_idx][i] = raw_channels[raw_idx].load() as u8;
            } else {
                out[u_idx][i] = fixture_data[u_idx][i];
            }
        }
    }
}

pub(crate) struct InputRouterContext {
    pub show: Arc<Show>,
    pub playbacks: crate::param::playback::SharedPlaybacks,
    pub timing: Option<Arc<RwLock<Timer>>>,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub parser_state: crate::input::parser::SharedParserState,
    pub sys_tx: tokio::sync::mpsc::UnboundedSender<Vec<SystemCommand>>,
    pub sync_tx: tokio::sync::broadcast::Sender<crate::input::SyncEvent>,
}

fn route_playback(
    pb_name: &str,
    play_cmd: crate::param::playback::PlayCommand,
    cue_list: &Option<String>,
) -> Vec<SystemCommand> {
    if let Some(list_name) = cue_list {
        match play_cmd {
            crate::param::playback::PlayCommand::Go => vec![SystemCommand::StartCueList {
                list: list_name.clone(),
                playback: Some(pb_name.to_string()),
                timing: crate::engine::command::TimingSpec::default(),
            }],
            crate::param::playback::PlayCommand::Stop => vec![SystemCommand::StopCueList {
                list: list_name.clone(),
                playback: Some(pb_name.to_string()),
                timing: crate::engine::command::TimingSpec::default(),
            }],
            crate::param::playback::PlayCommand::Pause => vec![SystemCommand::PauseCueList {
                list: list_name.clone(),
            }],
            _ => vec![],
        }
    } else {
        vec![]
    }
}

fn parse_button_command(
    cmd_str: &str,
    parser_state: &crate::input::parser::SharedParserState,
) -> Vec<SystemCommand> {
    let mut local_state = {
        let st = parser_state.lock().unwrap();
        crate::input::parser::ParserState {
            cue_store: st.cue_store.clone(),
            group_store: st.group_store.clone(),
            cuelist_store: st.cuelist_store.clone(),
            effect_store: st.effect_store.clone(),
            saved_effects: st.saved_effects.clone(),
            default_time_unit: st.default_time_unit,
            fixture_cells: st.fixture_cells.clone(),
            fixtures: st.fixtures.clone(),
            universe_count: st.universe_count,
            ..Default::default()
        }
    };
    match crate::input::parser::parse_command_line_with_state(cmd_str, &mut local_state) {
        Ok(Some(cmds)) => cmds,
        Ok(None) => Vec::new(),
        Err(e) => {
            log::warn!("Button binding command parse error '{}': {}", cmd_str, e);
            Vec::new()
        }
    }
}

fn apply_playback_level(
    pb_id: &str,
    value: f32,
    source: crate::input::InputTriggerSource,
    ctx: &InputRouterContext,
) {
    let exists = {
        let playbacks = ctx.playbacks.read().unwrap();
        if let Some(pb) = playbacks.get(pb_id) {
            let scaled_level = value * 100.0;
            if let Some(play_cmd) = pb.set_level(scaled_level) {
                let sys_cmds = route_playback(pb_id, play_cmd, &pb.cue_list);
                if !sys_cmds.is_empty() {
                    let _ = ctx.sys_tx.send(sys_cmds);
                }
            }
            true
        } else {
            false
        }
    };
    if exists {
        let _ = ctx.sync_tx.send(crate::input::SyncEvent {
            target: crate::input::SyncTarget::Playback {
                id: pb_id.to_string(),
                action: crate::input::PlaybackSyncAction::Level,
            },
            value,
            source,
        });
    }
}

fn apply_playback_button(
    pb_id: &str,
    action: crate::store::binding_store::PlaybackButtonAction,
    pressed: bool,
    source: crate::input::InputTriggerSource,
    ctx: &InputRouterContext,
) {
    use crate::input::PlaybackSyncAction;
    use crate::store::binding_store::PlaybackButtonAction;

    let cue_list = {
        let playbacks = ctx.playbacks.read().unwrap();
        let Some(pb) = playbacks.get(pb_id) else {
            return;
        };
        if action == PlaybackButtonAction::Flash {
            if let Some(play_cmd) = pb.handle_flash(pressed) {
                let sys_cmds: Vec<SystemCommand> = route_playback(pb_id, play_cmd, &pb.cue_list)
                    .into_iter()
                    .map(|c| SystemCommand::Immediate(Box::new(c)))
                    .collect();
                if !sys_cmds.is_empty() {
                    let _ = ctx.sys_tx.send(sys_cmds);
                }
            }
            None
        } else if pressed {
            pb.cue_list.clone()
        } else {
            None
        }
    };

    if let Some(list) = cue_list {
        let sys_cmd = match action {
            PlaybackButtonAction::Go => SystemCommand::StartCueList {
                list,
                playback: Some(pb_id.to_string()),
                timing: crate::engine::command::TimingSpec::default(),
            },
            PlaybackButtonAction::Stop => SystemCommand::StopCueList {
                list,
                playback: Some(pb_id.to_string()),
                timing: crate::engine::command::TimingSpec::default(),
            },
            PlaybackButtonAction::Pause => SystemCommand::PauseCueList { list },
            PlaybackButtonAction::Next => SystemCommand::NextCueList {
                list,
                timing: crate::engine::command::TimingSpec::default(),
            },
            PlaybackButtonAction::Prev => SystemCommand::PrevCueList {
                list,
                timing: crate::engine::command::TimingSpec::default(),
            },
            PlaybackButtonAction::Flash => unreachable!(),
        };
        let _ = ctx.sys_tx.send(vec![sys_cmd]);
    }

    let sync_action = match action {
        PlaybackButtonAction::Flash => PlaybackSyncAction::Flash,
        PlaybackButtonAction::Go => PlaybackSyncAction::Go,
        PlaybackButtonAction::Stop => PlaybackSyncAction::Stop,
        PlaybackButtonAction::Pause => PlaybackSyncAction::Pause,
        PlaybackButtonAction::Next => PlaybackSyncAction::Next,
        PlaybackButtonAction::Prev => PlaybackSyncAction::Prev,
    };
    let _ = ctx.sync_tx.send(crate::input::SyncEvent {
        target: crate::input::SyncTarget::Playback {
            id: pb_id.to_string(),
            action: sync_action,
        },
        value: if pressed { 1.0 } else { 0.0 },
        source,
    });
}

fn apply_executor(
    exec_id: &str,
    pressed: bool,
    source: crate::input::InputTriggerSource,
    ctx: &InputRouterContext,
) {
    let exists = ctx
        .show
        .executors
        .read()
        .unwrap()
        .executors
        .contains_key(exec_id);
    if !exists {
        log::warn!("Executor binding references unknown executor '{}'", exec_id);
        return;
    }
    let _ = ctx.sys_tx.send(vec![SystemCommand::TriggerExecutor {
        id: exec_id.to_string(),
        pressed,
    }]);
    let _ = ctx.sync_tx.send(crate::input::SyncEvent {
        target: crate::input::SyncTarget::Executor {
            id: exec_id.to_string(),
        },
        value: if pressed { 1.0 } else { 0.0 },
        source,
    });
}

pub(crate) fn resolve_global_param_meta(
    show: &Show,
    name: &str,
) -> Option<(String, Option<f32>, Option<f32>)> {
    if name.eq_ignore_ascii_case("tempo") {
        return Some(("tempo".to_string(), Some(20.0), Some(300.0)));
    }
    if name.eq_ignore_ascii_case("master") {
        return Some(("master".to_string(), Some(0.0), Some(1.0)));
    }
    let globals = show.globals.read().unwrap();
    globals
        .get(name)
        .map(|(canon, cfg)| (canon.to_string(), cfg.min, cfg.max))
}

pub(crate) fn clamp_opt(v: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let mut out = v;
    if let Some(lo) = min {
        out = out.max(lo);
    }
    if let Some(hi) = max {
        out = out.min(hi);
    }
    out
}

fn apply_param(
    param_target: &str,
    value: f32,
    source: crate::input::InputTriggerSource,
    ctx: &InputRouterContext,
) {
    let global_name = if param_target.len() > 7 && param_target[..7].eq_ignore_ascii_case("global.")
    {
        Some(&param_target[7..])
    } else {
        None
    };

    if let Some(raw_name) = global_name {
        let Some((canonical, min, max)) = resolve_global_param_meta(&ctx.show, raw_name) else {
            log::warn!("Unknown global parameter '{}'", raw_name);
            return;
        };
        let clamped = clamp_opt(value, min, max);
        let bpm = ctx
            .timing
            .as_ref()
            .map(|t| t.read().unwrap().beats_per_minute())
            .unwrap_or(120.0);

        if canonical == "tempo" {
            if let Some(ref timing) = ctx.timing {
                timing.write().unwrap().set_tempo(clamped);
            }
            let mut ee = ctx.effect_engine.write().unwrap();
            if let Some(pid) = ee.registry.lookup("global.tempo") {
                ee.clear_eases_for(pid);
                if let Some(p) = ee.registry.get_param(pid) {
                    p.store(clamped);
                }
                ee.recompute_param_fx(pid, clamped);
                ee.recompute_followers_of(pid, clamped);
            }
            let _ = ctx.sync_tx.send(crate::input::SyncEvent {
                target: crate::input::SyncTarget::GlobalParam { name: canonical },
                value: clamped,
                source,
            });
            return;
        }

        let key = format!("global.{}", canonical);
        let applied = {
            let mut ee = ctx.effect_engine.write().unwrap();
            if let Some(pid) = ee.registry.lookup(&key) {
                ee.clear_eases_for(pid);
                if let Some(entry) = ee.registry.get_entry(pid) {
                    entry.param.store(clamped);
                }
                ee.recompute_param_fx(pid, bpm);
                ee.recompute_followers_of(pid, bpm);
                true
            } else {
                log::warn!("Global parameter '{}' is not registered", key);
                false
            }
        };
        if applied {
            let _ = ctx.sync_tx.send(crate::input::SyncEvent {
                target: crate::input::SyncTarget::GlobalParam { name: canonical },
                value: clamped,
                source,
            });
        }
        return;
    }

    let applied = {
        let ee = ctx.effect_engine.read().unwrap();
        if let Some(pid) = ee.registry.lookup(param_target) {
            if let Some(entry) = ee.registry.get_entry(pid) {
                match entry.category {
                    crate::engine::fx::ParamCategory::Input
                    | crate::engine::fx::ParamCategory::Global => {
                        entry.param.store(value);
                        true
                    }
                    crate::engine::fx::ParamCategory::Fixture
                    | crate::engine::fx::ParamCategory::Channel => {
                        log::warn!(
                            "Param binding '{}' targets a fixture/channel param (deferred to G46)",
                            param_target
                        );
                        false
                    }
                    crate::engine::fx::ParamCategory::Effect => {
                        log::warn!(
                            "Param binding '{}' cannot write Effect param directly",
                            param_target
                        );
                        false
                    }
                }
            } else {
                false
            }
        } else {
            log::warn!("Param binding references unknown param '{}'", param_target);
            false
        }
    };

    let _ = applied;
}

fn apply_global_tap(ctx: &InputRouterContext) {
    let Some(ref timing) = ctx.timing else {
        return;
    };
    let Some(new_bpm) = timing.write().unwrap().record_tap() else {
        return;
    };
    {
        let mut ee = ctx.effect_engine.write().unwrap();
        if let Some(pid) = ee.registry.lookup("global.tempo") {
            ee.clear_eases_for(pid);
            if let Some(p) = ee.registry.get_param(pid) {
                p.store(new_bpm);
            }
            ee.recompute_param_fx(pid, new_bpm);
            ee.recompute_followers_of(pid, new_bpm);
        }
    }
    let _ = ctx.sync_tx.send(crate::input::SyncEvent {
        target: crate::input::SyncTarget::GlobalParam {
            name: "tempo".to_string(),
        },
        value: new_bpm,
        source: crate::input::InputTriggerSource::Link,
    });
}

pub(crate) fn route_input_command(cmd: crate::input::InputCommand, ctx: &InputRouterContext) {
    use crate::input::{PlaybackSyncAction, SyncTarget};
    use crate::store::binding_store::{ButtonBinding, LevelBinding, PlaybackButtonAction};

    match cmd {
        crate::input::InputCommand::SetLevel {
            target,
            value,
            source,
        } => {
            let binding = ctx.show.bindings.read().unwrap().levels.get(&target).cloned();
            match binding {
                Some(LevelBinding::Playback { id }) => {
                    apply_playback_level(&id, value, source, ctx);
                }
                Some(LevelBinding::Param {
                    target: param_target,
                    min,
                    max,
                }) => {
                    let scaled = min + (max - min) * value.clamp(0.0, 1.0);
                    apply_param(&param_target, scaled, source, ctx);
                }
                None => {}
            }
        }
        crate::input::InputCommand::SetButton {
            target,
            pressed,
            source,
        } => {
            let binding = ctx.show.bindings.read().unwrap().buttons.get(&target).cloned();
            match binding {
                Some(ButtonBinding::Executor { id }) => {
                    apply_executor(&id, pressed, source, ctx);
                }
                Some(ButtonBinding::Playback { id, action }) => {
                    apply_playback_button(&id, action, pressed, source, ctx);
                }
                Some(ButtonBinding::Command {
                    on_press,
                    on_release,
                }) => {
                    let cmd_opt = if pressed { on_press } else { on_release };
                    if let Some(cmd_str) = cmd_opt {
                        if !cmd_str.trim().is_empty() {
                            let cmds = parse_button_command(&cmd_str, &ctx.parser_state);
                            if !cmds.is_empty() {
                                let _ = ctx.sys_tx.send(cmds);
                            }
                        }
                    }
                }
                Some(ButtonBinding::GlobalTap) => {
                    if pressed {
                        apply_global_tap(ctx);
                    }
                }
                None => {}
            }
        }
        crate::input::InputCommand::Direct {
            target,
            value,
            source,
        } => match target {
            SyncTarget::Playback {
                id,
                action: PlaybackSyncAction::Level,
            } => {
                apply_playback_level(&id, value, source, ctx);
            }
            SyncTarget::Playback { id, action } => {
                let btn_action = match action {
                    PlaybackSyncAction::Flash => PlaybackButtonAction::Flash,
                    PlaybackSyncAction::Go => PlaybackButtonAction::Go,
                    PlaybackSyncAction::Stop => PlaybackButtonAction::Stop,
                    PlaybackSyncAction::Pause => PlaybackButtonAction::Pause,
                    PlaybackSyncAction::Next => PlaybackButtonAction::Next,
                    PlaybackSyncAction::Prev => PlaybackButtonAction::Prev,
                    PlaybackSyncAction::Level => unreachable!(),
                };
                apply_playback_button(&id, btn_action, value >= 0.5, source, ctx);
            }
            SyncTarget::Executor { id } => {
                apply_executor(&id, value >= 0.5, source, ctx);
            }
            SyncTarget::GlobalParam { name } => {
                if name.eq_ignore_ascii_case("tap") {
                    if value >= 0.5 {
                        apply_global_tap(ctx);
                    }
                } else if name.eq_ignore_ascii_case("quantize") {
                    if let Some(grid) = crate::settings::QuantizeGrid::from_beats_f32(value) {
                        let _ = ctx.sys_tx.send(vec![SystemCommand::SetQuantize(grid)]);
                        let _ = ctx.sync_tx.send(crate::input::SyncEvent {
                            target: SyncTarget::GlobalParam {
                                name: "quantize".to_string(),
                            },
                            value: grid.to_beats_f32(),
                            source,
                        });
                    } else {
                        log::warn!("Invalid quantize value '{}'", value);
                    }
                } else {
                    apply_param(&format!("global.{}", name), value, source, ctx);
                }
            }
        },
        crate::input::InputCommand::Grid {
            grid,
            page,
            row,
            col,
            value,
            source,
        } => {
            use crate::store::layout_store::LayoutCategory;
            let item_opt = ctx
                .show
                .layouts
                .read()
                .unwrap()
                .resolve_grid_item(grid, page, row, col)
                .cloned();
            let Some(item) = item_opt else {
                return;
            };
            let effective_kind = item.kind.unwrap_or(grid);
            match effective_kind {
                LayoutCategory::Executors => {
                    apply_executor(&item.id, value >= 0.5, source, ctx);
                }
                other => {
                    log::debug!(
                        "Grid input for {:?} ({}.{}.{} -> id '{}') is not yet routed",
                        other,
                        page,
                        row,
                        col,
                        item.id
                    );
                }
            }
        }
    }
}

pub type SharedFixtures = Arc<RwLock<Arc<HashMap<String, Arc<Fixture>>>>>;

pub struct Engine {
    pub timing: Arc<RwLock<Timer>>,
    // pub params: Params,
    pub fixtures: SharedFixtures,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub show: Arc<Show>,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
    pub universe_count: usize,
    pub outputs_config: OutputsConfig,
    pub osc_config: crate::input::osc::OscConfig,
    /// Maps Arc<FloatParam> pointer address → ParamId for bridging legacy code.
    pub ptr_to_param_id: Arc<HashMap<usize, crate::engine::fx::ParamId>>,
    pub settings: crate::settings::Settings,
    pub playbacks: crate::param::playback::SharedPlaybacks,
    pub parser_state: crate::input::parser::SharedParserState,
}

pub(crate) fn hydrate_fixtures(
    patch_store: &crate::engine::patch::PatchStore,
    profiles_dir: &str,
    universe_count: usize,
) -> HashMap<String, Arc<Fixture>> {
    let mut fixtures: HashMap<String, Arc<Fixture>> = HashMap::new();
    let mut profiles: HashMap<String, Option<Arc<OflProfile>>> = HashMap::new();

    for (id, entry) in &patch_store.fixtures {
        let profile_path = format!("{}/{}.json", profiles_dir, entry.profile);

        let profile_opt = profiles
            .entry(entry.profile.clone())
            .or_insert_with(|| OflProfile::load(&profile_path).map(Arc::new))
            .clone();

        let Some(profile) = profile_opt else {
            log::warn!(
                "Skipping fixture '{}' ({}): failed to load profile '{}'",
                id,
                entry.name,
                profile_path
            );
            continue;
        };

        let mut fixture = Fixture::new_in_universe(
            &entry.name,
            entry.universe,
            entry.address,
            profile,
            entry.mode,
        );
        fixture.ignore_grand_master = entry.ignore_grand_master;

        if entry.universe == 0 || (entry.universe as usize) > universe_count {
            log::warn!(
                "Fixture '{}' ({}) patched to out-of-range universe {} (configured: 1..={})",
                id,
                entry.name,
                entry.universe,
                universe_count
            );
        }
        let footprint = fixture.mode_channels.len();
        if entry.address == 0 || (footprint > 0 && (entry.address as usize - 1 + footprint) > 512) {
            log::warn!(
                "Fixture '{}' ({}) at universe {} address {} ({}ch) exceeds 512-channel boundary",
                id,
                entry.name,
                entry.universe,
                entry.address,
                footprint
            );
        }

        fixtures.insert(id.clone(), Arc::new(fixture));
    }

    fixtures
}

pub(crate) fn build_effect_engine_and_ptrs(
    fixtures: &HashMap<String, Arc<Fixture>>,
    raw_channels: &[Arc<FloatParam>],
    playbacks: &HashMap<String, Arc<crate::param::playback::Playback>>,
    globals: &crate::store::global_store::GlobalStore,
    initial_tempo: f32,
) -> (EffectEngine, HashMap<usize, crate::engine::fx::ParamId>) {
    let mut effect_engine = EffectEngine::new();
    let mut ptr_to_param_id = HashMap::new();

    for (fix_id, fix) in fixtures.iter() {
        for (param_name, param) in &fix.parameters {
            let name = format!("{}.{}", fix_id, param_name);
            let pid = effect_engine.registry.register(
                name,
                param.clone(),
                crate::engine::fx::ParamCategory::Fixture,
            );
            ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
        }
        for cell_key in &fix.cell_order {
            if let Some(cell) = fix.cells.get(cell_key) {
                for (param_name, param) in &cell.parameters {
                    let name = format!("{}.{}.{}", fix_id, cell_key, param_name);
                    let pid = effect_engine.registry.register(
                        name,
                        param.clone(),
                        crate::engine::fx::ParamCategory::Fixture,
                    );
                    ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
                }
            }
        }
    }

    // Register raw channels
    for (i, rc) in raw_channels.iter().enumerate() {
        let name = format!("ch.{}", i + 1);
        let pid = effect_engine.registry.register(
            name,
            rc.clone(),
            crate::engine::fx::ParamCategory::Channel,
        );
        ptr_to_param_id.insert(Arc::as_ptr(rc) as usize, pid);
    }

    // Register Playbacks faders and values in ParamRegistry
    for (pb_name, pb) in playbacks.iter() {
        let fader_pid = effect_engine.registry.register(
            format!("pb.{}", pb_name),
            pb.fader_param.clone(),
            crate::engine::fx::ParamCategory::Input,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&pb.fader_param) as usize, fader_pid);

        let value_pid = effect_engine.registry.register(
            format!("pb.{}.value", pb_name),
            pb.value_param.clone(),
            crate::engine::fx::ParamCategory::Input,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&pb.value_param) as usize, value_pid);
    }

    // Register built-in global parameters
    let tempo_param = Arc::new(FloatParam::new_with_time(initial_tempo.clamp(20.0, 300.0), 0));
    let tempo_pid = effect_engine.registry.register(
        "global.tempo".to_string(),
        tempo_param.clone(),
        crate::engine::fx::ParamCategory::Global,
    );
    ptr_to_param_id.insert(Arc::as_ptr(&tempo_param) as usize, tempo_pid);

    let master_param = Arc::new(FloatParam::new_with_time(1.0, 0));
    let master_pid = effect_engine.registry.register(
        "global.master".to_string(),
        master_param.clone(),
        crate::engine::fx::ParamCategory::Global,
    );
    ptr_to_param_id.insert(Arc::as_ptr(&master_param) as usize, master_pid);

    // Register user-defined global parameters from GlobalStore
    for (name, cfg) in &globals.globals {
        if crate::store::global_store::is_reserved_global_name(name) {
            log::warn!("Skipping reserved global '{}' during registration", name);
            continue;
        }
        let param = Arc::new(FloatParam::new_with_time(cfg.clamp(cfg.default), 0));
        let pid = effect_engine.registry.register(
            format!("global.{}", name),
            param.clone(),
            crate::engine::fx::ParamCategory::Global,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&param) as usize, pid);
    }

    (effect_engine, ptr_to_param_id)
}

fn is_shutdown(rx: &tokio::sync::watch::Receiver<bool>) -> bool {
    *rx.borrow() || rx.has_changed().is_err()
}

async fn wait_for_shutdown(rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

pub struct EngineHandle {
    shutdown_tx: Arc<tokio::sync::watch::Sender<bool>>,
    midi_manager: crate::input::midi::SharedMidiManager,
    output_manager: SharedOutputManager,
    osc_manager: crate::input::osc::SharedOscManager,
    timing: Arc<RwLock<Timer>>,
    threads: Vec<(&'static str, thread::JoinHandle<()>)>,
    shut_down: bool,
}

impl EngineHandle {
    pub fn shutdown_receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        log::info!("Shutting down svetd...");
        let _ = self.shutdown_tx.send(true);

        if let Ok(mut mgr) = self.midi_manager.lock() {
            mgr.disconnect_all();
        }

        if let Ok(mut out_mgr) = self.output_manager.lock() {
            out_mgr.stop_all();
        }

        if let Ok(mut osc_mgr) = self.osc_manager.lock() {
            osc_mgr.stop();
        }

        for (name, handle) in self.threads.drain(..) {
            if let Err(e) = handle.join() {
                log::warn!("Worker thread '{}' panicked during shutdown: {:?}", name, e);
            }
        }

        if let Ok(mut t) = self.timing.write() {
            t.shutdown();
        }
        log::info!("Shutdown complete.");
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Engine {
    pub fn new(settings: crate::settings::Settings) -> Self {
        let outputs_config = match OutputsConfig::load_from_file(&settings.outputs.config) {
            Ok(c) => c,
            Err(e) => {
                log::warn!(
                    "Failed to load outputs config '{}': {}; starting with default {} universes and no outputs",
                    settings.outputs.config,
                    e,
                    crate::engine::bus::DEFAULT_UNIVERSE_COUNT
                );
                OutputsConfig::default()
            }
        };
        let osc_config = match crate::input::osc::OscConfig::load_from_file(&settings.osc.config) {
            Ok(c) => c,
            Err(e) => {
                log::warn!(
                    "Failed to load OSC config '{}': {}; starting with OSC disabled",
                    settings.osc.config,
                    e
                );
                crate::input::osc::OscConfig::default()
            }
        };
        let universe_count = outputs_config.universe_count;
        let show = Arc::new(Show::load_from_settings(
            &settings.store,
            settings.default.time_unit,
        ));

        let fixtures = {
            let patch_store = show.patch.read().unwrap();
            Arc::new(hydrate_fixtures(
                &patch_store,
                &settings.store.profiles_dir,
                universe_count,
            ))
        };

        let parser_state = {
            let mut state = crate::input::parser::ParserState {
                saved_effects: show.effects.read().unwrap().parsed_specs(),
                cue_store: Some(show.cues.clone()),
                group_store: Some(show.groups.clone()),
                cuelist_store: Some(show.cuelists.clone()),
                effect_store: Some(show.effects.clone()),
                default_time_unit: settings.default.time_unit,
                fixtures: Some(fixtures.clone()),
                universe_count: universe_count as u16,
                ..Default::default()
            };
            state.set_fixture_cells(&fixtures);
            show.cues.write().unwrap().reparse_all(&state);
            Arc::new(Mutex::new(state))
        };

        let total_channels = universe_count * 512;
        let mut raw_channels = Vec::with_capacity(total_channels);
        for _ in 0..total_channels {
            raw_channels.push(Arc::new(crate::param::FloatParam::new_with_time(0.0, 0)));
        }

        // Hydrate playbacks configuration
        let playbacks = {
            let playback_store_data = show.playbacks.read().unwrap();
            Arc::new(RwLock::new(crate::param::playback::hydrate_playbacks(
                &playback_store_data,
            )))
        };

        // Build the unified EffectEngine and register all fixture params, raw channels, and playbacks
        let (effect_engine, ptr_to_param_id) = {
            let playbacks_lock = playbacks.read().unwrap();
            let globals_lock = show.globals.read().unwrap();
            build_effect_engine_and_ptrs(
                &fixtures,
                &raw_channels,
                &playbacks_lock,
                &globals_lock,
                120.0,
            )
        };

        Self {
            timing: Arc::new(RwLock::new(Timer::default())),
            // params: Params::new(), 
            fixtures: Arc::new(RwLock::new(fixtures)),
            effect_engine: Arc::new(RwLock::new(effect_engine)),
            show,
            raw_channels: Arc::new(raw_channels),
            universe_count,
            outputs_config,
            osc_config,
            ptr_to_param_id: Arc::new(ptr_to_param_id),
            settings,
            playbacks,
            parser_state,
        }
    }

    #[must_use]
    pub fn start(&self) -> EngineHandle {
        let (bus, mut receivers) = crate::engine::bus::EngineBus::new_with_universes(self.universe_count);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let shutdown_tx = Arc::new(shutdown_tx);
        let mut threads: Vec<(&'static str, thread::JoinHandle<()>)> = Vec::new();

        let output_manager = Arc::new(Mutex::new(OutputManager::new(
            self.settings.outputs.config.clone(),
            self.outputs_config.clone(),
        )));
        output_manager
            .lock()
            .unwrap()
            .start_all(Arc::clone(&bus.dmx));

        let data_clone = Arc::clone(&bus.dmx);
        let fixtures = self.fixtures.clone();
        let effect_engine_render = self.effect_engine.clone();
        let timing = self.timing.clone();
        let raw_channels = self.raw_channels.clone();
        let universe_count = self.universe_count;
        let gm_priority = self.settings.default.gm_priority;
        let sync_tx_render = bus.sync.clone();
        let shutdown_render = shutdown_rx.clone();

        // Render thread (~50 Hz)
        threads.push((
            "render",
            thread::spawn(move || {
                for _ in 0..20 {
                    if is_shutdown(&shutdown_render) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                const RENDER_FRAME_PERIOD: Duration = Duration::from_millis(20);
                const RENDER_MAX_LAG: Duration = Duration::from_millis(100);
                let mut local_buf = vec![[0u8; 512]; universe_count];
                let mut link_session = crate::timing::SessionState::default();
                let mut next_frame = Instant::now();
                loop {
                    if is_shutdown(&shutdown_render) {
                        break;
                    }
                    let (beat_progression, tempo, external_bpm) = {
                        let mut t = timing.write().unwrap();
                        let ext = t.tick(&mut link_session);
                        (t.beat_progression(), t.beats_per_minute(), ext)
                    };

                    {
                        let current_fixtures = fixtures.read().unwrap().clone();
                        let mut ee = effect_engine_render.write().unwrap();
                        if let Some(ext_bpm) = external_bpm {
                            let clamped = ext_bpm
                                .clamp(crate::timing::MIN_BPM, crate::timing::MAX_BPM);
                            if let Some(pid) = ee.registry.lookup("global.tempo") {
                                ee.clear_eases_for(pid);
                                if let Some(p) = ee.registry.get_param(pid) {
                                    p.store(clamped);
                                }
                                ee.recompute_param_fx(pid, clamped);
                                ee.recompute_followers_of(pid, clamped);
                            }
                            let _ = sync_tx_render.send(crate::input::SyncEvent {
                                target: crate::input::SyncTarget::GlobalParam {
                                    name: "tempo".to_string(),
                                },
                                value: clamped,
                                source: crate::input::InputTriggerSource::Link,
                            });
                        }
                        ee.tick(beat_progression, tempo);
                        let gm_scale = ee
                            .registry
                            .lookup("global.master")
                            .map(|pid| ee.registry.load_computed(pid).clamp(0.0, 1.0))
                            .unwrap_or(1.0);
                        render_frame(
                            &current_fixtures,
                            &raw_channels,
                            gm_scale,
                            gm_priority,
                            &mut local_buf,
                        );
                    }
                    {
                        let mut writable_data = data_clone.write().unwrap();
                        writable_data.copy_from_slice(&local_buf);
                    }

                    let now = Instant::now();
                    next_frame += RENDER_FRAME_PERIOD;
                    if let Some(lag) = now.checked_duration_since(next_frame) {
                        if lag > RENDER_MAX_LAG {
                            next_frame = now + RENDER_FRAME_PERIOD;
                        }
                    } else {
                        thread::sleep(next_frame - now);
                    }
                }
            }),
        ));

        let midi_manager = Arc::new(Mutex::new(crate::input::midi::MidiManager::new(
            self.settings.midi.clone(),
            bus.inputs.clone(),
        )));
        {
            let (active_levels, active_buttons) =
                self.show.bindings.read().unwrap().active_control_ids();
            let mut mgr = midi_manager.lock().unwrap();
            mgr.update_active_mask(active_levels, active_buttons);
            mgr.connect_boot_devices();
        }

        crate::input::cli::start_cli_thread(
            bus.commands.clone(),
            self.parser_state.clone(),
            Arc::clone(&shutdown_tx),
        );
        threads.push((
            "web",
            crate::input::web::start_web_server(
                self.settings.web.clone(),
                self.show.clone(),
                self.fixtures.clone(),
                bus.clone(),
                self.parser_state.clone(),
                midi_manager.clone(),
                output_manager.clone(),
                shutdown_rx.clone(),
            ),
        ));

        let osc_manager = Arc::new(Mutex::new(crate::input::osc::OscManager::new(
            self.settings.osc.config.clone(),
            self.osc_config.clone(),
            bus.inputs.clone(),
        )));
        osc_manager.lock().unwrap().start();
        let _midi_manager_router = midi_manager.clone();
        let router_ctx = InputRouterContext {
            show: self.show.clone(),
            playbacks: self.playbacks.clone(),
            timing: Some(self.timing.clone()),
            effect_engine: self.effect_engine.clone(),
            parser_state: self.parser_state.clone(),
            sys_tx: bus.commands.clone(),
            sync_tx: bus.sync.clone(),
        };
        let mut shutdown_router = shutdown_rx.clone();

        threads.push((
            "input_router",
            thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let _keep_midi_alive = &_midi_manager_router;
                    loop {
                        let maybe_cmd = tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut shutdown_router) => break,
                            cmd = receivers.inputs.recv() => cmd,
                        };
                        match maybe_cmd {
                            Some(cmd) => route_input_command(cmd, &router_ctx),
                            None => break,
                        }
                    }
                });
            }),
        ));

        let mut processor = CommandProcessor::new(
            self.fixtures.clone(),
            self.raw_channels.clone(),
            self.ptr_to_param_id.clone(),
            self.effect_engine.clone(),
            self.show.clone(),
            Some(self.timing.clone()),
            self.settings.default.easing,
            self.settings.default.programmer_priority,
            self.settings.default.blind_priority,
            self.playbacks.clone(),
            self.parser_state.clone(),
            self.settings.store.profiles_dir.clone(),
        );
        processor.set_quantize(self.settings.default.quantize);
        processor.attach_event_bus(bus.events.clone(), bus.state.clone());
        processor.attach_midi_manager(midi_manager.clone());
        processor.attach_output_manager(output_manager.clone());
        processor.attach_osc_manager(osc_manager.clone());
        processor.attach_input_tx(bus.inputs.clone());
        processor.attach_sync_tx(bus.sync.clone());

        let timing_exec = self.timing.clone();
        let mut shutdown_cmd = shutdown_rx.clone();

        // Command & Deadline Thread
        threads.push((
            "command",
            thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    loop {
                        if is_shutdown(&shutdown_cmd) {
                            break;
                        }
                        let (beat, bpm) = {
                            let t = timing_exec.read().unwrap();
                            (t.beat_progression(), t.beats_per_minute())
                        };
                        let now = Instant::now();
                        processor.advance(now, beat, bpm);

                        let wait_dur = processor.next_wake_duration(now, beat, bpm);

                        enum RecvOutcome {
                            Cmds(Vec<SystemCommand>),
                            Timeout,
                            Closed,
                        }

                        let outcome = match wait_dur {
                            Some(d) => {
                                tokio::select! {
                                    biased;
                                    _ = wait_for_shutdown(&mut shutdown_cmd) => RecvOutcome::Closed,
                                    res = tokio::time::timeout(d, receivers.commands.recv()) => match res {
                                        Ok(Some(cmds)) => RecvOutcome::Cmds(cmds),
                                        Ok(None) => RecvOutcome::Closed,
                                        Err(_) => RecvOutcome::Timeout,
                                    },
                                }
                            }
                            None => {
                                tokio::select! {
                                    biased;
                                    _ = wait_for_shutdown(&mut shutdown_cmd) => RecvOutcome::Closed,
                                    res = receivers.commands.recv() => match res {
                                        Some(cmds) => RecvOutcome::Cmds(cmds),
                                        None => RecvOutcome::Closed,
                                    },
                                }
                            }
                        };

                        match outcome {
                            RecvOutcome::Cmds(sys_cmds) => {
                                let (beat, bpm) = {
                                    let t = timing_exec.read().unwrap();
                                    (t.beat_progression(), t.beats_per_minute())
                                };
                                let now = Instant::now();
                                processor.advance(now, beat, bpm);
                                processor.handle(sys_cmds, now, beat, bpm);
                            }
                            RecvOutcome::Timeout => {
                                let (beat, bpm) = {
                                    let t = timing_exec.read().unwrap();
                                    (t.beat_progression(), t.beats_per_minute())
                                };
                                processor.advance(Instant::now(), beat, bpm);
                            }
                            RecvOutcome::Closed => break,
                        }
                    }
                });
            }),
        ));

        EngineHandle {
            shutdown_tx,
            midi_manager,
            output_manager,
            osc_manager,
            timing: self.timing.clone(),
            threads,
            shut_down: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::patch::{PatchEntry, PatchStore};
    use std::fs;

    #[test]
    fn test_hydrate_fixtures_skips_missing_and_corrupt_profiles() {
        let dir = std::env::temp_dir().join(format!("svetd_hydrate_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        fs::copy("config/profiles/generic_rgb.json", dir.join("generic_rgb.json")).unwrap();
        fs::write(dir.join("corrupt.json"), "{ invalid json").unwrap();

        let mut patch = PatchStore::default();
        patch.fixtures.insert(
            "F1".into(),
            PatchEntry {
                name: "Valid RGB".into(),
                universe: 1,
                address: 1,
                profile: "generic_rgb".into(),
                mode: 0,
                ignore_grand_master: false,
            },
        );
        patch.fixtures.insert(
            "F2".into(),
            PatchEntry {
                name: "Corrupt Fixture".into(),
                universe: 1,
                address: 10,
                profile: "corrupt".into(),
                mode: 0,
                ignore_grand_master: false,
            },
        );
        patch.fixtures.insert(
            "F3".into(),
            PatchEntry {
                name: "Missing Fixture".into(),
                universe: 1,
                address: 20,
                profile: "does_not_exist".into(),
                mode: 0,
                ignore_grand_master: false,
            },
        );

        let dir_str = dir.to_string_lossy().into_owned();
        let fixtures = hydrate_fixtures(&patch, &dir_str, 4);

        let _ = fs::remove_dir_all(&dir);

        assert_eq!(fixtures.len(), 1);
        assert!(fixtures.contains_key("F1"));
        assert!(!fixtures.contains_key("F2"));
        assert!(!fixtures.contains_key("F3"));
    }

    #[test]
    fn test_b053_tier2_routing_levels_buttons_and_passthrough() {
        use crate::engine::target::Target;
        use crate::input::{
            InputCommand, InputTriggerSource, PlaybackSyncAction, SyncEvent, SyncTarget,
        };
        use crate::param::playback::Playback;
        use crate::param::executor::{Executor, ExecutorType};
        use crate::store::binding_store::{ButtonBinding, LevelBinding, PlaybackButtonAction};

        let show = Arc::new(Show::default());
        {
            let mut b = show.bindings.write().unwrap();
            b.levels.insert("ch1.lvl.1".into(), LevelBinding::Playback { id: "1".into() });
            b.levels.insert(
                "ch1.lvl.3".into(),
                LevelBinding::Param {
                    target: "global.tempo".into(),
                    min: 60.0,
                    max: 180.0,
                },
            );
            b.levels.insert(
                "ch1.lvl.4".into(),
                LevelBinding::Param {
                    target: "input.custom".into(),
                    min: 0.0,
                    max: 100.0,
                },
            );
            b.levels.insert(
                "ch1.lvl.5".into(),
                LevelBinding::Param {
                    target: "1.Red".into(),
                    min: 0.0,
                    max: 255.0,
                },
            );
            b.buttons.insert("ch1.btn.1".into(), ButtonBinding::Executor { id: "1".into() });
            b.buttons.insert(
                "ch1.btn.3".into(),
                ButtonBinding::Playback {
                    id: "1".into(),
                    action: PlaybackButtonAction::Flash,
                },
            );
            b.buttons.insert(
                "ch1.btn.4".into(),
                ButtonBinding::Playback {
                    id: "1".into(),
                    action: PlaybackButtonAction::Next,
                },
            );
            b.buttons.insert(
                "ch1.btn.5".into(),
                ButtonBinding::Command {
                    on_press: Some("next s1".into()),
                    on_release: Some("pause s1".into()),
                },
            );
        }
        {
            let mut ex = show.executors.write().unwrap();
            ex.executors.insert(
                "1".into(),
                Executor {
                    name: "X1".into(),
                    exec_type: ExecutorType::Button,
                    on_cmd: Some("go q1".into()),
                    off_cmd: None,
                    ease_in: None,
                    ease_out: None,
                    priority: 50,
                    quantize: None,
                },
            );
            show.layouts.write().unwrap().executors.push(
                crate::store::layout_store::LayoutPage {
                    name: "Page 1".into(),
                    rows: 1,
                    cols: 1,
                    items: vec![crate::store::layout_store::LayoutItem {
                        id: "1".into(),
                        row: 1,
                        col: 1,
                        color: None,
                        label: None,
                        row_span: 1,
                        col_span: 1,
                        kind: None,
                    }],
                },
            );
        }

        let pb1 = Arc::new(Playback::new(
            "PB1".into(),
            Some("1".into()),
            0.0,
            255.0,
            50,
            Some(crate::param::playback::PlayCommand::Stop),
            Some(crate::param::playback::PlayCommand::Go),
            None,
            None,
        ));
        let pb2 = Arc::new(Playback::new(
            "PB2".into(),
            Some("2".into()),
            0.0,
            255.0,
            50,
            Some(crate::param::playback::PlayCommand::Stop),
            Some(crate::param::playback::PlayCommand::Go),
            None,
            None,
        ));
        let mut pb_map = HashMap::new();
        pb_map.insert("1".into(), pb1.clone());
        pb_map.insert("2".into(), pb2.clone());
        let playbacks = Arc::new(RwLock::new(pb_map));

        let mut ee = EffectEngine::new();
        let custom_param = Arc::new(FloatParam::new(0.0));
        ee.registry.register(
            "input.custom".into(),
            custom_param.clone(),
            crate::engine::fx::ParamCategory::Input,
        );
        let fixture_param = Arc::new(FloatParam::new(10.0));
        ee.registry.register(
            "1.Red".into(),
            fixture_param.clone(),
            crate::engine::fx::ParamCategory::Fixture,
        );
        let effect_engine = Arc::new(RwLock::new(ee));

        let timing = Arc::new(RwLock::new(Timer::default()));
        let parser_state = Arc::new(Mutex::new(crate::input::parser::ParserState {
            last_target: Some(Target::Fixtures(vec!["1".into()])),
            ..Default::default()
        }));

        let (sys_tx, mut sys_rx) = tokio::sync::mpsc::unbounded_channel();
        let (sync_tx, mut sync_rx) = tokio::sync::broadcast::channel(64);
        let ctx = InputRouterContext {
            show,
            playbacks,
            timing: Some(timing.clone()),
            effect_engine,
            parser_state: parser_state.clone(),
            sys_tx,
            sync_tx,
        };

        // 1. ch1.lvl.1 -> PB1 Go/Stop + SyncEvent(/PB/1/Level, Midi)
        route_input_command(
            InputCommand::SetLevel {
                target: "ch1.lvl.1".into(),
                value: 0.5,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!((pb1.fader_param.load_base() - 50.0).abs() < 1e-2);
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::StartCueList { ref list, ref playback, .. }
                if list == "1" && playback.as_deref() == Some("1")
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Level,
                },
                value: 0.5,
                source: InputTriggerSource::Midi,
            }
        );
        route_input_command(
            InputCommand::SetLevel {
                target: "ch1.lvl.1".into(),
                value: 0.0,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::StopCueList { ref list, .. } if list == "1"
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Level,
                },
                value: 0.0,
                source: InputTriggerSource::Midi,
            }
        );

        // 2. ch1.lvl.3 -> global.tempo (60..180, emits scaled domain value); ch1.lvl.4 -> Input FloatParam (no sync); ch1.lvl.5 -> Fixture deferred (no sync)
        route_input_command(
            InputCommand::SetLevel {
                target: "ch1.lvl.3".into(),
                value: 0.5,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!((timing.read().unwrap().beats_per_minute() - 120.0).abs() < 1e-3);
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::GlobalParam {
                    name: "tempo".into(),
                },
                value: 120.0,
                source: InputTriggerSource::Midi,
            }
        );
        route_input_command(
            InputCommand::SetLevel {
                target: "ch1.lvl.3".into(),
                value: 1.0,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!((timing.read().unwrap().beats_per_minute() - 180.0).abs() < 1e-3);
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::GlobalParam {
                    name: "tempo".into(),
                },
                value: 180.0,
                source: InputTriggerSource::Midi,
            }
        );
        route_input_command(
            InputCommand::SetLevel {
                target: "ch1.lvl.4".into(),
                value: 0.75,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!((custom_param.load_base() - 75.0).abs() < 1e-3);
        assert!(sync_rx.try_recv().is_err(), "non-global param must not emit SyncEvent");
        route_input_command(
            InputCommand::SetLevel {
                target: "ch1.lvl.5".into(),
                value: 1.0,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!((fixture_param.load_base() - 10.0).abs() < 1e-3, "Fixture param must stay untouched until G46");
        assert!(sync_rx.try_recv().is_err(), "Fixture param must not emit SyncEvent");

        // 3. ch1.btn.1 -> Executor 1
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.1".into(),
                pressed: true,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::TriggerExecutor { ref id, pressed: true } if id == "1"
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Executor { id: "1".into() },
                value: 1.0,
                source: InputTriggerSource::Midi,
            }
        );

        // 4. ch1.btn.3 -> PB 1 Flash; ch1.btn.4 -> PB 1 Next (command press only; sync press & release)
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.3".into(),
                pressed: true,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!((pb1.fader_param.load_base() - 100.0).abs() < 1e-2);
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::Immediate(ref inner)
                if matches!(inner.as_ref(), SystemCommand::StartCueList { list, .. } if list == "1")
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Flash,
                },
                value: 1.0,
                source: InputTriggerSource::Midi,
            }
        );
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.4".into(),
                pressed: true,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::NextCueList { ref list, .. } if list == "1"
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Next,
                },
                value: 1.0,
                source: InputTriggerSource::Midi,
            }
        );
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.4".into(),
                pressed: false,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(sys_rx.try_recv().is_err());
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Next,
                },
                value: 0.0,
                source: InputTriggerSource::Midi,
            }
        );

        // 5. ch1.btn.5 -> Command (on_press / on_release), no SyncEvent, does not mutate CLI last_target
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.5".into(),
                pressed: true,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::NextCueList { ref list, .. } if list == "1"
        ));
        assert!(sync_rx.try_recv().is_err(), "Command binding must not emit SyncEvent");
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.5".into(),
                pressed: false,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::PauseCueList { ref list } if list == "1"
        ));
        assert!(sync_rx.try_recv().is_err(), "Command binding must not emit SyncEvent");
        assert_eq!(
            parser_state.lock().unwrap().last_target,
            Some(Target::Fixtures(vec!["1".into()]))
        );

        // 6. OSC Direct (/PB/2/Level) & Grid (Executors 1.1.1 -> "1") emit canonical SyncEvents
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::Playback {
                    id: "2".into(),
                    action: PlaybackSyncAction::Level,
                },
                value: 1.0,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        assert!((pb2.fader_param.load_base() - 100.0).abs() < 1e-2);
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::StartCueList { ref list, ref playback, .. }
                if list == "2" && playback.as_deref() == Some("2")
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "2".into(),
                    action: PlaybackSyncAction::Level,
                },
                value: 1.0,
                source: InputTriggerSource::Osc,
            }
        );
        route_input_command(
            InputCommand::Grid {
                grid: crate::store::layout_store::LayoutCategory::Executors,
                page: 1,
                row: 1,
                col: 1,
                value: 1.0,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::TriggerExecutor { ref id, pressed: true } if id == "1"
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Executor { id: "1".into() },
                value: 1.0,
                source: InputTriggerSource::Osc,
            }
        );

        // Unmapped grid cell, unsupported grid category, and removed legacy fallbacks are ignored
        route_input_command(
            InputCommand::Grid {
                grid: crate::store::layout_store::LayoutCategory::Executors,
                page: 1,
                row: 9,
                col: 9,
                value: 1.0,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        route_input_command(
            InputCommand::Grid {
                grid: crate::store::layout_store::LayoutCategory::Playbacks,
                page: 1,
                row: 1,
                col: 1,
                value: 1.0,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        route_input_command(
            InputCommand::SetLevel {
                target: "PB2".into(),
                value: 0.5,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        route_input_command(
            InputCommand::SetButton {
                target: "Exec 1.1.1".into(),
                pressed: true,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        assert!(sys_rx.try_recv().is_err(), "Unmapped grid & legacy fallbacks must not dispatch");
        assert!(sync_rx.try_recv().is_err(), "Unmapped grid & legacy fallbacks must not emit SyncEvent");

        // 7. Direct WebSocket inputs preserve sender socket ID
        let ws_src = InputTriggerSource::WebSocket(Some("sid-1".into()));
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::from_path("/PB/1/Next").unwrap(),
                value: 1.0,
                source: ws_src.clone(),
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::NextCueList { ref list, .. } if list == "1"
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Next,
                },
                value: 1.0,
                source: ws_src.clone(),
            }
        );
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::from_path("/Exec/1").unwrap(),
                value: 0.0,
                source: ws_src.clone(),
            },
            &ctx,
        );
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::TriggerExecutor { ref id, pressed: false } if id == "1"
        ));
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::Executor { id: "1".into() },
                value: 0.0,
                source: ws_src.clone(),
            }
        );
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::from_path("/Global/tempo").unwrap(),
                value: 135.0,
                source: ws_src.clone(),
            },
            &ctx,
        );
        assert!((timing.read().unwrap().beats_per_minute() - 135.0).abs() < 1e-3);
        assert_eq!(
            sync_rx.try_recv().unwrap(),
            SyncEvent {
                target: SyncTarget::GlobalParam {
                    name: "tempo".into(),
                },
                value: 135.0,
                source: ws_src,
            }
        );

        // 8. Unmapped / unknown targets emit no SyncEvent
        route_input_command(
            InputCommand::SetLevel {
                target: "unmapped.lvl".into(),
                value: 0.5,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        route_input_command(
            InputCommand::SetButton {
                target: "unmapped.btn".into(),
                pressed: true,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::Playback {
                    id: "PB99".into(),
                    action: PlaybackSyncAction::Next,
                },
                value: 1.0,
                source: InputTriggerSource::WebSocket(Some("sid-1".into())),
            },
            &ctx,
        );
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::Executor { id: "x99".into() },
                value: 1.0,
                source: InputTriggerSource::WebSocket(Some("sid-1".into())),
            },
            &ctx,
        );
        assert!(sys_rx.try_recv().is_err());
        assert!(sync_rx.try_recv().is_err());
    }

    #[test]
    fn test_b082_engine_handle_shutdown_joins_workers_and_is_idempotent() {
        let (bus, _receivers) = crate::engine::bus::EngineBus::new();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let shutdown_tx = Arc::new(shutdown_tx);

        let missing_cfg = std::env::temp_dir()
            .join(format!("svetd_b082_midi_{}.json", uuid::Uuid::new_v4()))
            .to_string_lossy()
            .to_string();
        let midi_manager = Arc::new(Mutex::new(crate::input::midi::MidiManager::new(
            crate::settings::MidiSettings {
                config: missing_cfg,
                surfaces_dir: "config/surfaces".into(),
            },
            bus.inputs.clone(),
        )));
        let timing = Arc::new(RwLock::new(Timer::default()));
        let show = Arc::new(Show::default());
        let fixtures = Arc::new(RwLock::new(Arc::new(HashMap::new())));
        let parser_state = Arc::new(Mutex::new(crate::input::parser::ParserState::default()));

        let osc_manager = Arc::new(Mutex::new(crate::input::osc::OscManager::new(
            "config/osc.json".into(),
            crate::input::osc::OscConfig {
                enabled: true,
                bind: "127.0.0.1".into(),
                port: 0,
                mappings: Vec::new(),
            },
            bus.inputs.clone(),
        )));
        osc_manager.lock().unwrap().start();
        let output_manager = Arc::new(Mutex::new(OutputManager::new(
            "config/outputs.json".into(),
            OutputsConfig::default(),
        )));
        let web_handle = crate::input::web::start_web_server(
            crate::settings::WebSettings {
                bind_address: "127.0.0.1:0".into(),
            },
            show,
            fixtures,
            bus,
            parser_state,
            midi_manager.clone(),
            output_manager.clone(),
            shutdown_rx.clone(),
        );
        let mut worker_rx = shutdown_rx.clone();
        let worker_handle = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            rt.block_on(wait_for_shutdown(&mut worker_rx));
        });

        let mut handle = EngineHandle {
            shutdown_tx,
            midi_manager,
            output_manager,
            osc_manager,
            timing,
            threads: vec![
                ("web", web_handle),
                ("worker", worker_handle),
            ],
            shut_down: false,
        };

        let rx_check = handle.shutdown_receiver();
        assert!(!*rx_check.borrow());

        let t0 = Instant::now();
        handle.shutdown();
        let elapsed = t0.elapsed();
        assert!(*rx_check.borrow());
        assert!(
            elapsed < Duration::from_secs(3),
            "EngineHandle::shutdown took too long: {:?}",
            elapsed
        );

        // Idempotent second call (plus Drop on exit)
        handle.shutdown();
    }

    #[test]
    fn test_b083_multi_universe_patch_render_and_raw_channels() {
        let json = r#"{
            "fixtures": {
                "1": { "name": "U1", "address": 1, "profile": "generic_rgb", "mode": 0 },
                "2": { "name": "U2", "universe": 2, "address": 1, "profile": "generic_rgb", "mode": 0 },
                "3": { "name": "U3", "universe": 3, "address": 10, "profile": "generic_rgb", "mode": 0 },
                "4": { "name": "U4", "universe": 4, "address": 5, "profile": "generic_rgb", "mode": 0 },
                "5": { "name": "OOB", "universe": 5, "address": 1, "profile": "generic_rgb", "mode": 0 },
                "6": { "name": "Overflow", "universe": 1, "address": 511, "profile": "generic_rgb", "mode": 0 }
            }
        }"#;
        let patch = PatchStore::from_json_str(json).unwrap();
        assert_eq!(patch.fixtures["1"].universe, 1);
        assert_eq!(patch.fixtures["2"].universe, 2);
        assert_eq!(patch.fixtures["3"].universe, 3);
        assert_eq!(patch.fixtures["4"].universe, 4);
        assert_eq!(patch.fixtures["5"].universe, 5);
        assert_eq!(patch.fixtures["6"].universe, 1);

        let fixtures = hydrate_fixtures(&patch, "config/profiles", 4);
        assert_eq!(fixtures.len(), 6);
        assert_eq!(fixtures["1"].universe, 1);
        assert_eq!(fixtures["2"].universe, 2);

        for (id, r, g) in [
            ("1", 11.0, 0.0),
            ("2", 22.0, 0.0),
            ("3", 33.0, 0.0),
            ("4", 44.0, 0.0),
            ("5", 55.0, 0.0),
            ("6", 66.0, 77.0),
        ] {
            let fix = &fixtures[id];
            fix.parameters["Dimmer"].store(255.0);
            fix.parameters["Red"].store(r);
            fix.parameters["Green"].store(g);
        }

        let raw_channels: Vec<Arc<FloatParam>> = (0..(4 * 512))
            .map(|_| Arc::new(FloatParam::new_with_time(0.0, 0)))
            .collect();

        let mut out = [[0u8; 512]; 4];
        render_frame(&fixtures, &raw_channels, 1.0, 200, &mut out);

        assert_eq!(out[0][0], 11);
        assert_eq!(out[1][0], 22);
        assert_eq!(out[2][9], 33);
        assert_eq!(out[3][4], 44);
        // Zero bleed across universes
        assert_eq!(out[0][9], 0);
        assert_eq!(out[1][9], 0);
        assert_eq!(out[2][0], 0);
        assert_eq!(out[3][0], 0);
        // Fixture 6 writes R@511, G@512 in universe 1 without bleeding B into universe 2
        assert_eq!(out[0][510], 66);
        assert_eq!(out[0][511], 77);
        assert_eq!(out[1][0], 22);

        // Raw channel in universe 3, ch 217 -> flat 1-based 1241 (index 1240)
        raw_channels[1240].store(188.0);
        render_frame(&fixtures, &raw_channels, 1.0, 200, &mut out);
        assert_eq!(out[2][216], 188);
        assert_eq!(out[0][216], 0);
        assert_eq!(out[1][216], 0);
        assert_eq!(out[3][216], 0);
    }

    #[test]
    fn test_b098_global_tap_via_direct_and_midi_binding() {
        use crate::input::{InputCommand, InputTriggerSource, SyncTarget};
        use crate::store::binding_store::ButtonBinding;

        let show = Arc::new(Show::default());
        show.bindings
            .write()
            .unwrap()
            .buttons
            .insert("ch1.btn.tap".into(), ButtonBinding::GlobalTap);
        let playbacks = Arc::new(RwLock::new(HashMap::new()));
        let mut ee = EffectEngine::new();
        let tempo_param = Arc::new(FloatParam::new_with_time(120.0, 0));
        let tempo_pid = ee.registry.register(
            "global.tempo".into(),
            tempo_param.clone(),
            crate::engine::fx::ParamCategory::Global,
        );
        let effect_engine = Arc::new(RwLock::new(ee));
        let timing = Arc::new(RwLock::new(Timer::default()));
        let parser_state = Arc::new(Mutex::new(crate::input::parser::ParserState::default()));
        let (sys_tx, _sys_rx) = tokio::sync::mpsc::unbounded_channel();
        let (sync_tx, mut sync_rx) = tokio::sync::broadcast::channel(32);
        let ctx = InputRouterContext {
            show,
            playbacks,
            timing: Some(timing.clone()),
            effect_engine: effect_engine.clone(),
            parser_state,
            sys_tx,
            sync_tx,
        };

        // Release (<0.5) ignored
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::GlobalParam { name: "tap".into() },
                value: 0.0,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        // First 3 presses do not commit tempo yet
        for i in 0..3 {
            if i > 0 {
                thread::sleep(Duration::from_millis(250));
            }
            route_input_command(
                InputCommand::Direct {
                    target: SyncTarget::GlobalParam { name: "tap".into() },
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                },
                &ctx,
            );
            assert!(sync_rx.try_recv().is_err(), "tap {} must not commit yet", i + 1);
        }

        // 4th press commits (~240 BPM for 250ms intervals) and emits /Global/tempo with Link source
        thread::sleep(Duration::from_millis(250));
        route_input_command(
            InputCommand::Direct {
                target: SyncTarget::GlobalParam { name: "tap".into() },
                value: 1.0,
                source: InputTriggerSource::WebSocket(Some("sid-1".into())),
            },
            &ctx,
        );
        let ev1 = sync_rx.try_recv().expect("4th tap must emit /Global/tempo");
        assert_eq!(ev1.target, SyncTarget::GlobalParam { name: "tempo".into() });
        assert_eq!(ev1.source, InputTriggerSource::Link);
        assert!(
            (180.0..=280.0).contains(&ev1.value),
            "Expected ~240 BPM, got {}",
            ev1.value
        );
        assert!(
            (effect_engine.read().unwrap().registry.load_computed(tempo_pid) - ev1.value).abs()
                < 1e-2
        );

        // MIDI button release ignored
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.tap".into(),
                pressed: false,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        assert!(sync_rx.try_recv().is_err());

        // MIDI button press (5th tap) refines & emits /Global/tempo
        thread::sleep(Duration::from_millis(250));
        route_input_command(
            InputCommand::SetButton {
                target: "ch1.btn.tap".into(),
                pressed: true,
                source: InputTriggerSource::Midi,
            },
            &ctx,
        );
        let ev2 = sync_rx.try_recv().expect("5th tap via MIDI must emit /Global/tempo");
        assert_eq!(ev2.target, SyncTarget::GlobalParam { name: "tempo".into() });
        assert_eq!(ev2.source, InputTriggerSource::Link);
        assert!(
            (effect_engine.read().unwrap().registry.load_computed(tempo_pid) - ev2.value).abs()
                < 1e-2
        );

        timing.write().unwrap().shutdown();
    }
}

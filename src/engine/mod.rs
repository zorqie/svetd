pub mod bus;
pub mod command;
pub mod events;
pub mod fixture;
pub mod fx;
pub mod patch;
pub mod playback;
pub mod processor;
pub mod profile;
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
    output::artnet::ArtNetSender,
    param::FloatParam,
    timing::Timer,
};

pub fn render_frame(
    fixtures: &HashMap<String, Arc<Fixture>>,
    raw_channels: &[Arc<FloatParam>],
    out: &mut [u8],
) {
    let mut fixture_data = [0u8; 512];
    let mut fixture_times = [0u64; 512];

    for f in fixtures.values() {
        f.render(&mut fixture_data, &mut fixture_times);
    }

    for i in 0..512.min(out.len()).min(raw_channels.len()) {
        let raw_time = raw_channels[i].last_updated();
        if raw_time > fixture_times[i] {
            out[i] = raw_channels[i].load() as u8;
        } else {
            out[i] = fixture_data[i];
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
            let scaled_level = value * 255.0;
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
                let sys_cmds = route_playback(pb_id, play_cmd, &pb.cue_list);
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

    if param_target.eq_ignore_ascii_case("global.tempo") {
        if let Some(ref timing) = ctx.timing {
            timing.write().unwrap().change_beats_per_minute = value;
        }
        let _ = ctx.sync_tx.send(crate::input::SyncEvent {
            target: crate::input::SyncTarget::GlobalParam {
                name: "tempo".to_string(),
            },
            value,
            source,
        });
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

    if applied {
        if let Some(name) = global_name {
            let _ = ctx.sync_tx.send(crate::input::SyncEvent {
                target: crate::input::SyncTarget::GlobalParam {
                    name: name.to_string(),
                },
                value,
                source,
            });
        }
    }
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
                None => {
                    if target.starts_with("PB") {
                        let pb_id = target.strip_prefix("PB").unwrap_or(&target);
                        apply_playback_level(pb_id, value, source, ctx);
                    }
                }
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
                None => {
                    if target.starts_with("PB") {
                        let pb_id = target.strip_prefix("PB").unwrap_or(&target);
                        apply_playback_button(pb_id, PlaybackButtonAction::Flash, pressed, source, ctx);
                    } else if let Some((page, row, col)) =
                        crate::store::executor_store::ExecutorStore::parse_exec_target(&target)
                    {
                        let exec_id = ctx
                            .show
                            .layouts
                            .read()
                            .unwrap()
                            .resolve_executor_grid_id(page, row, col);
                        if let Some(id) = exec_id {
                            apply_executor(&id, pressed, source, ctx);
                        }
                    }
                }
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
                apply_param(&format!("global.{}", name), value, source, ctx);
            }
        },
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
    /// Maps Arc<FloatParam> pointer address → ParamId for bridging legacy code.
    pub ptr_to_param_id: Arc<HashMap<usize, crate::engine::fx::ParamId>>,
    pub settings: crate::settings::Settings,
    pub playbacks: crate::param::playback::SharedPlaybacks,
    pub parser_state: crate::input::parser::SharedParserState,
}

pub(crate) fn hydrate_fixtures(
    patch_store: &crate::engine::patch::PatchStore,
    profiles_dir: &str,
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

        fixtures.insert(
            id.clone(),
            Arc::new(Fixture::new(
                &entry.name,
                entry.address,
                profile,
                entry.mode,
            )),
        );
    }

    fixtures
}

pub(crate) fn build_effect_engine_and_ptrs(
    fixtures: &HashMap<String, Arc<Fixture>>,
    raw_channels: &[Arc<FloatParam>],
    playbacks: &HashMap<String, Arc<crate::param::playback::Playback>>,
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

    (effect_engine, ptr_to_param_id)
}

impl Engine {
    pub fn new(settings: crate::settings::Settings) -> Self {
        let show = Arc::new(Show::load_from_settings(
            &settings.store,
            settings.default.time_unit,
        ));

        let fixtures = {
            let patch_store = show.patch.read().unwrap();
            Arc::new(hydrate_fixtures(&patch_store, &settings.store.profiles_dir))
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
                ..Default::default()
            };
            state.set_fixture_cells(&fixtures);
            show.cues.write().unwrap().reparse_all(&state);
            Arc::new(Mutex::new(state))
        };

        let mut raw_channels = Vec::with_capacity(512);
        for _ in 0..512 {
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
            build_effect_engine_and_ptrs(&fixtures, &raw_channels, &playbacks_lock)
        };

        Self {
            timing: Arc::new(RwLock::new(Timer::default())),
            // params: Params::new(), 
            fixtures: Arc::new(RwLock::new(fixtures)),
            effect_engine: Arc::new(RwLock::new(effect_engine)),
            show,
            raw_channels: Arc::new(raw_channels),
            ptr_to_param_id: Arc::new(ptr_to_param_id),
            settings,
            playbacks,
            parser_state,
        }
    }

    pub fn start(&self) {
        let (bus, mut receivers) = crate::engine::bus::EngineBus::new();

        let a = ArtNetSender::new(
            &self.settings.artnet.target_ip,
            self.settings.artnet.universe.into(),
        );
        a.start(Arc::clone(&bus.dmx));

        let data_clone = Arc::clone(&bus.dmx);
        let fixtures = self.fixtures.clone();
        let effect_engine_render = self.effect_engine.clone();
        let timing = self.timing.clone();
        let raw_channels = self.raw_channels.clone();

        // Render thread (~50 Hz)
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            loop {
                let (beat_progression, tempo) = {
                    let mut t = timing.write().unwrap();
                    t.tick();
                    (t.beat_progression(), t.beats_per_minute())
                };

                let mut local_buf = [0u8; 512];
                {
                    let current_fixtures = fixtures.read().unwrap().clone();
                    let mut ee = effect_engine_render.write().unwrap();
                    ee.tick(beat_progression, tempo);
                    render_frame(&current_fixtures, &raw_channels, &mut local_buf);
                }
                {
                    let mut writable_data = data_clone.write().unwrap();
                    writable_data.copy_from_slice(&local_buf);
                }
                thread::sleep(Duration::from_millis(20));
            }
        });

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

        crate::input::cli::start_cli_thread(bus.commands.clone(), self.parser_state.clone());
        crate::input::web::start_web_server(
            self.settings.web.clone(),
            self.show.clone(),
            self.fixtures.clone(),
            bus.clone(),
            self.parser_state.clone(),
            midi_manager.clone(),
        );

        crate::input::osc::start_osc_thread(self.settings.osc.clone(), bus.clone());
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

        thread::spawn(move || {
            while let Some(cmd) = receivers.inputs.blocking_recv() {
                let _keep_midi_alive = &_midi_manager_router;
                route_input_command(cmd, &router_ctx);
            }
        });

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
        processor.attach_event_bus(bus.events.clone(), bus.state.clone());
        processor.attach_midi_manager(midi_manager.clone());

        let timing_exec = self.timing.clone();

        // Command & Deadline Thread
        thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            rt.block_on(async move {
                loop {
                    let (beat, bpm) = {
                        let t = timing_exec.read().unwrap();
                        (t.beat_progression(), t.beats_per_minute())
                    };
                    let now = Instant::now();
                    processor.advance(now, beat, bpm);

                    let (dl_opt, has_beat) = processor.next_deadline(now, beat, bpm);
                    let wait_dur = match (dl_opt, has_beat) {
                        (Some(dl), true) => Some(
                            dl.saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(20)),
                        ),
                        (Some(dl), false) => Some(dl.saturating_duration_since(Instant::now())),
                        (None, true) => Some(Duration::from_millis(20)),
                        (None, false) => None,
                    };

                    enum RecvOutcome {
                        Cmds(Vec<SystemCommand>),
                        Timeout,
                        Closed,
                    }

                    let outcome = match wait_dur {
                        Some(d) => match tokio::time::timeout(d, receivers.commands.recv()).await {
                            Ok(Some(cmds)) => RecvOutcome::Cmds(cmds),
                            Ok(None) => RecvOutcome::Closed,
                            Err(_) => RecvOutcome::Timeout,
                        },
                        None => match receivers.commands.recv().await {
                            Some(cmds) => RecvOutcome::Cmds(cmds),
                            None => RecvOutcome::Closed,
                        },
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
        });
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
                address: 1,
                profile: "generic_rgb".into(),
                mode: 0,
            },
        );
        patch.fixtures.insert(
            "F2".into(),
            PatchEntry {
                name: "Corrupt Fixture".into(),
                address: 10,
                profile: "corrupt".into(),
                mode: 0,
            },
        );
        patch.fixtures.insert(
            "F3".into(),
            PatchEntry {
                name: "Missing Fixture".into(),
                address: 20,
                profile: "does_not_exist".into(),
                mode: 0,
            },
        );

        let dir_str = dir.to_string_lossy().into_owned();
        let fixtures = hydrate_fixtures(&patch, &dir_str);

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
        assert!((pb1.fader_param.load_base() - 127.5).abs() < 1e-2);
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
        assert!((timing.read().unwrap().change_beats_per_minute - 120.0).abs() < 1e-3);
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
        assert!((timing.read().unwrap().change_beats_per_minute - 180.0).abs() < 1e-3);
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
        assert!((pb1.fader_param.load_base() - 255.0).abs() < 1e-2);
        assert!(matches!(
            sys_rx.try_recv().unwrap()[0],
            SystemCommand::StartCueList { ref list, .. } if list == "1"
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

        // 6. Direct OSC passthrough (PB2 -> "2", Exec 1.1.1 -> "1") emits canonical SyncEvents
        route_input_command(
            InputCommand::SetLevel {
                target: "PB2".into(),
                value: 1.0,
                source: InputTriggerSource::Osc,
            },
            &ctx,
        );
        assert!((pb2.fader_param.load_base() - 255.0).abs() < 1e-2);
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
            InputCommand::SetButton {
                target: "Exec 1.1.1".into(),
                pressed: true,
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
        assert!((timing.read().unwrap().change_beats_per_minute - 135.0).abs() < 1e-3);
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
}

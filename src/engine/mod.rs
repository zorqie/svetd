pub mod command;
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
    sync::{Arc, RwLock},
    thread,
    time::{Duration, Instant},
};

use crate::engine::fixture::Fixture;
use crate::engine::fx::EffectEngine;
use crate::engine::processor::CommandProcessor;
use crate::engine::{command::SystemCommand, profile::OflProfile};
use crate::store::cue_store::CueStore;
use crate::{
    output::artnet::ArtNetSender,
    param::{FloatParam, Params},
    timing::Timer,
};

pub struct Engine {
    pub timing: Arc<RwLock<Timer>>,
    pub params: Params,
    pub fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub cue_store: Arc<RwLock<CueStore>>,
    pub cue_list_store: Arc<RwLock<crate::store::cue_list_store::CueListStore>>,
    pub preset_store: Arc<RwLock<crate::store::preset_store::PresetStore>>,
    pub group_store: Arc<RwLock<crate::store::group_store::GroupStore>>,
    pub layout_store: Arc<RwLock<crate::store::layout_store::LayoutStore>>,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
    /// Maps Arc<FloatParam> pointer address → ParamId for bridging legacy code.
    pub ptr_to_param_id: Arc<HashMap<usize, crate::engine::fx::ParamId>>,
    pub playback_store: Arc<RwLock<crate::store::playback_store::PlaybackStore>>,
    pub executor_store: Arc<RwLock<crate::store::executor_store::ExecutorStore>>,
    pub settings: crate::settings::Settings,
}

impl Engine {
    pub fn new(settings: crate::settings::Settings) -> Self {
        let mut fixtures: HashMap<String, Arc<Fixture>> = HashMap::new();
        let mut profiles: HashMap<String, Arc<OflProfile>> = HashMap::new();

        if let Some(patch_store) =
            crate::engine::patch::PatchStore::load_from_file(&settings.engine.patch_file)
        {
            for (id, entry) in patch_store.fixtures {
                let profile_path =
                    format!("{}/{}.json", settings.engine.profiles_dir, entry.profile);

                let profile = profiles
                    .entry(entry.profile.clone())
                    .or_insert_with(|| {
                        Arc::new(
                            OflProfile::load(&profile_path)
                                .expect(&format!("Failed to load profile: {}", profile_path)),
                        )
                    })
                    .clone();

                fixtures.insert(
                    id,
                    Arc::new(Fixture::new(
                        &entry.name,
                        entry.address,
                        profile,
                        entry.mode,
                    )),
                );
            }
        } else {
            log::warn!("Could not load {}", settings.engine.patch_file);
        }

        let mut raw_channels = Vec::with_capacity(512);
        for _ in 0..512 {
            raw_channels.push(Arc::new(crate::param::FloatParam::new_with_time(0.0, 0)));
        }

        // Load and hydrate playbacks configuration
        let playback_store_data = crate::store::playback_store::PlaybackStore::load_from_file(
            &settings.engine.playbacks_file,
        );
        {
            let mut playbacks_lock = crate::param::playback::PLAYBACKS.write().unwrap();
            for (name, config) in &playback_store_data.playbacks {
                playbacks_lock.insert(
                    name.clone(),
                    Arc::new(crate::param::playback::Playback::new(
                        name.clone(),
                        config.cue_list.clone(),
                        config.min,
                        config.max,
                        config.priority,
                        config.at_min.clone(),
                        config.above_min.clone(),
                        config.at_max.clone(),
                        config.below_max.clone(),
                    )),
                );
            }
        }

        // Build the unified EffectEngine and register all fixture params
        let mut effect_engine = EffectEngine::new();
        let mut ptr_to_param_id = HashMap::new();

        for (fix_id, fix) in &fixtures {
            for (param_name, param) in &fix.parameters {
                let name = format!("{}.{}", fix_id, param_name);
                let pid = effect_engine.registry.register(
                    name,
                    param.clone(),
                    crate::engine::fx::ParamCategory::Fixture,
                );
                ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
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
        {
            let playbacks_lock = crate::param::playback::PLAYBACKS.read().unwrap();
            for (pb_name, pb) in playbacks_lock.iter() {
                let fader_pid = effect_engine.registry.register(
                    pb_name.clone(),
                    pb.fader_param.clone(),
                    crate::engine::fx::ParamCategory::Input,
                );
                ptr_to_param_id.insert(Arc::as_ptr(&pb.fader_param) as usize, fader_pid);

                let value_pid = effect_engine.registry.register(
                    format!("{}.value", pb_name),
                    pb.value_param.clone(),
                    crate::engine::fx::ParamCategory::Input,
                );
                ptr_to_param_id.insert(Arc::as_ptr(&pb.value_param) as usize, value_pid);
            }
        }

        Self {
            timing: Arc::new(RwLock::new(Timer::default())),
            params: Params::new(),
            fixtures: Arc::new(fixtures),
            effect_engine: Arc::new(RwLock::new(effect_engine)),
            cue_store: {
                let _ = crate::store::effect_store::EffectStore::load_from_file(
                    &settings.engine.effects_file,
                );
                Arc::new(RwLock::new(CueStore::load_from_file(
                    &settings.engine.cues_file,
                )))
            },
            cue_list_store: Arc::new(RwLock::new(
                crate::store::cue_list_store::CueListStore::load_from_file(
                    &settings.engine.cue_lists_file,
                )
                .unwrap_or_default(),
            )),
            preset_store: Arc::new(RwLock::new(
                crate::store::preset_store::PresetStore::load_from_file(
                    &settings.engine.presets_file,
                ),
            )),
            group_store: Arc::new(RwLock::new(
                crate::store::group_store::GroupStore::load_from_file(&settings.engine.groups_file)
                    .unwrap_or_default(),
            )),
            layout_store: Arc::new(RwLock::new(
                crate::store::layout_store::LayoutStore::load_from_file(
                    &settings.engine.layout_file,
                )
                .unwrap_or_default(),
            )),
            raw_channels: Arc::new(raw_channels),
            ptr_to_param_id: Arc::new(ptr_to_param_id),
            playback_store: Arc::new(RwLock::new(playback_store_data)),
            executor_store: Arc::new(RwLock::new(
                crate::store::executor_store::ExecutorStore::load_from_file(
                    &settings.engine.executors_file,
                ),
            )),
            settings,
        }
    }

    pub fn start(&self) {
        {
            let mut state = crate::input::parser::PARSER_STATE.lock().unwrap();
            state.cue_store = Some(self.cue_store.clone());
            state.group_store = Some(self.group_store.clone());
        }
        let data = Arc::new(RwLock::new(vec![0u8; 512]));

        let data_clone = Arc::clone(&data);
        let a = ArtNetSender::new(
            &self.settings.artnet.target_ip,
            self.settings.artnet.universe.into(),
        );
        a.start(data_clone);

        let data_clone = Arc::clone(&data);
        let fixtures = self.fixtures.clone();
        let effect_engine_render = self.effect_engine.clone();
        let timing = self.timing.clone();
        let raw_channels = self.raw_channels.clone();

        let (sys_tx, sys_rx) = crossbeam_channel::unbounded::<Vec<SystemCommand>>();

        let mut channel_to_fixture_param = std::collections::HashMap::new();
        for fix in self.fixtures.values() {
            if let Some(mode) = fix.profile.modes.get(fix.mode_index) {
                for (i, ch_name) in mode.channels.iter().enumerate() {
                    let addr = (fix.address - 1 + i as u16) as usize;
                    if let Some(p) = fix.parameters.get(ch_name) {
                        channel_to_fixture_param.insert(addr, p.clone());
                    }
                }
            }
        }
        let channel_to_fixture_param = Arc::new(channel_to_fixture_param);

        // Render thread (~50 Hz)
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            loop {
                let (beat_progression, tempo) = {
                    let mut t = timing.write().unwrap();
                    t.tick();
                    (t.beat_progression(), t.beats_per_minute())
                };

                effect_engine_render
                    .write()
                    .unwrap()
                    .tick(beat_progression, tempo);

                {
                    let mut writable_data = data_clone.write().unwrap();
                    let mut fixture_data = [0u8; 512];
                    let mut fixture_times = [0u64; 512];

                    for f in fixtures.values() {
                        f.render(&mut fixture_data, &mut fixture_times);
                    }

                    for i in 0..512 {
                        let raw_time = raw_channels[i].last_updated();
                        if raw_time > fixture_times[i] {
                            writable_data[i] = raw_channels[i].load() as u8;
                        } else {
                            writable_data[i] = fixture_data[i];
                        }
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
        });

        let (input_tx, input_rx) = crossbeam_channel::unbounded::<crate::input::InputCommand>();
        let (sync_tx, sync_rx) = crossbeam_channel::unbounded::<crate::input::SyncEvent>();

        crate::input::cli::start_cli_thread(sys_tx.clone());
        crate::input::web::start_web_server(
            self.settings.web.clone(),
            self.fixtures.clone(),
            self.cue_store.clone(),
            self.group_store.clone(),
            self.layout_store.clone(),
            self.executor_store.clone(),
            sys_tx.clone(),
            Arc::clone(&data),
            input_tx.clone(),
            sync_rx,
        );

        crate::input::osc::start_osc_thread(self.settings.osc.clone(), input_tx.clone());
        crate::input::midi::start_midi_thread(self.settings.midi.clone(), input_tx.clone());
        let sys_tx_input = sys_tx.clone();
        let sync_tx_input = sync_tx.clone();

        thread::spawn(move || {
            let route_playback =
                |pb_name: &str,
                 play_cmd: crate::param::playback::PlayCommand,
                 cue_list: &Option<String>|
                 -> Vec<SystemCommand> {
                    if let Some(list_name) = cue_list {
                        match play_cmd {
                            crate::param::playback::PlayCommand::Go => {
                                vec![SystemCommand::StartCueList {
                                    list: list_name.clone(),
                                    playback: Some(pb_name.to_string()),
                                    timing: crate::engine::command::TimingSpec::default(),
                                }]
                            }
                            crate::param::playback::PlayCommand::Stop => {
                                vec![SystemCommand::StopCueList {
                                    list: list_name.clone(),
                                    playback: Some(pb_name.to_string()),
                                    timing: crate::engine::command::TimingSpec::default(),
                                }]
                            }
                            _ => vec![],
                        }
                    } else {
                        vec![]
                    }
                };

            loop {
                if let Ok(cmd) = input_rx.recv() {
                    match cmd {
                        crate::input::InputCommand::SetLevel {
                            target,
                            value,
                            source: _,
                        } => {
                            if target.starts_with("PB") {
                                let playbacks = crate::param::playback::PLAYBACKS.read().unwrap();
                                if let Some(pb) = playbacks.get(&target) {
                                    let scaled_level = value * 255.0;
                                    if let Some(play_cmd) = pb.set_level(scaled_level) {
                                        let sys_cmds =
                                            route_playback(&target, play_cmd, &pb.cue_list);
                                        if !sys_cmds.is_empty() {
                                            let _ = sys_tx_input.send(sys_cmds);
                                        }
                                    }
                                }
                            }
                            let _ = sync_tx_input.send(crate::input::SyncEvent::Level {
                                target: target.clone(),
                                value,
                            });
                        }
                        crate::input::InputCommand::SetButton {
                            target,
                            pressed,
                            source: _,
                        } => {
                            if target.starts_with("PB") {
                                let playbacks = crate::param::playback::PLAYBACKS.read().unwrap();
                                if let Some(pb) = playbacks.get(&target) {
                                    if let Some(play_cmd) = pb.handle_flash(pressed) {
                                        let sys_cmds =
                                            route_playback(&target, play_cmd, &pb.cue_list);
                                        if !sys_cmds.is_empty() {
                                            let _ = sys_tx_input.send(sys_cmds);
                                        }
                                    }
                                }
                            }
                            let _ = sync_tx_input.send(crate::input::SyncEvent::Button {
                                target: target.clone(),
                                pressed,
                            });
                        }
                    }
                }
            }
        });

        let mut processor = CommandProcessor::new(
            self.fixtures.clone(),
            self.raw_channels.clone(),
            self.ptr_to_param_id.clone(),
            channel_to_fixture_param,
            self.effect_engine.clone(),
            self.cue_store.clone(),
            self.cue_list_store.clone(),
            self.preset_store.clone(),
            self.group_store.clone(),
            self.settings.engine.cues_file.clone(),
            self.settings.engine.default_easing,
        );

        let timing_exec = self.timing.clone();

        // Command & Deadline Thread
        thread::spawn(move || {
            loop {
                let (beat, bpm) = {
                    let t = timing_exec.read().unwrap();
                    (t.beat_progression(), t.beats_per_minute())
                };
                let now = Instant::now();
                processor.advance(now, beat, bpm);

                let recv_res = if let Some(dl) = processor.next_deadline(bpm) {
                    let timeout = dl.saturating_duration_since(Instant::now());
                    sys_rx.recv_timeout(timeout).map(Some)
                } else {
                    sys_rx
                        .recv()
                        .map(Some)
                        .map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected)
                };

                match recv_res {
                    Ok(Some(sys_cmds)) => {
                        let (beat, bpm) = {
                            let t = timing_exec.read().unwrap();
                            (t.beat_progression(), t.beats_per_minute())
                        };
                        let now = Instant::now();
                        processor.advance(now, beat, bpm);
                        processor.handle(sys_cmds, now, beat, bpm);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        let (beat, bpm) = {
                            let t = timing_exec.read().unwrap();
                            (t.beat_progression(), t.beats_per_minute())
                        };
                        processor.advance(Instant::now(), beat, bpm);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) | Ok(None) => break,
                }
            }
        });
    }
}

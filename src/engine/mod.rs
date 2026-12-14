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
    sync::{Arc, RwLock},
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

pub struct Engine {
    pub timing: Arc<RwLock<Timer>>,
    // pub params: Params,
    pub fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub show: Arc<Show>,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
    /// Maps Arc<FloatParam> pointer address → ParamId for bridging legacy code.
    pub ptr_to_param_id: Arc<HashMap<usize, crate::engine::fx::ParamId>>,
    pub settings: crate::settings::Settings,
}

impl Engine {
    pub fn new(settings: crate::settings::Settings) -> Self {
        {
            let mut state = crate::input::parser::PARSER_STATE.lock().unwrap();
            state.default_time_unit = settings.default.time_unit;
        }
        let show = Arc::new(Show::load_from_settings(&settings.store));

        let mut fixtures: HashMap<String, Arc<Fixture>> = HashMap::new();
        let mut profiles: HashMap<String, Arc<OflProfile>> = HashMap::new();

        {
            let patch_store = show.patch.read().unwrap();
            for (id, entry) in &patch_store.fixtures {
                let profile_path =
                    format!("{}/{}.json", settings.store.profiles_dir, entry.profile);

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
                    id.clone(),
                    Arc::new(Fixture::new(
                        &entry.name,
                        entry.address,
                        profile,
                        entry.mode,
                    )),
                );
            }
        }

        let mut raw_channels = Vec::with_capacity(512);
        for _ in 0..512 {
            raw_channels.push(Arc::new(crate::param::FloatParam::new_with_time(0.0, 0)));
        }

        // Hydrate playbacks configuration
        {
            let playback_store_data = show.playbacks.read().unwrap();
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
            // params: Params::new(), 
            fixtures: Arc::new(fixtures),
            effect_engine: Arc::new(RwLock::new(effect_engine)),
            show,
            raw_channels: Arc::new(raw_channels),
            ptr_to_param_id: Arc::new(ptr_to_param_id),
            settings,
        }
    }

    pub fn start(&self) {
        {
            let mut state = crate::input::parser::PARSER_STATE.lock().unwrap();
            state.cue_store = Some(self.show.cues.clone());
            state.group_store = Some(self.show.groups.clone());
        }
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
                    let mut ee = effect_engine_render.write().unwrap();
                    ee.tick(beat_progression, tempo);
                    render_frame(&fixtures, &raw_channels, &mut local_buf);
                }
                {
                    let mut writable_data = data_clone.write().unwrap();
                    writable_data.copy_from_slice(&local_buf);
                }
                thread::sleep(Duration::from_millis(20));
            }
        });

        crate::input::cli::start_cli_thread(bus.commands.clone());
        crate::input::web::start_web_server(
            self.settings.web.clone(),
            self.show.clone(),
            self.fixtures.clone(),
            bus.clone(),
        );

        crate::input::osc::start_osc_thread(self.settings.osc.clone(), bus.clone());
        crate::input::midi::start_midi_thread(self.settings.midi.clone(), bus.clone());
        let sys_tx_input = bus.commands.clone();
        let sync_tx_input = bus.sync.clone();
        let show_input = self.show.clone();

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
                            crate::param::playback::PlayCommand::Pause => {
                                vec![SystemCommand::PauseCueList {
                                    list: list_name.clone(),
                                }]
                            }
                            _ => vec![],
                        }
                    } else {
                        vec![]
                    }
                };

            while let Some(cmd) = receivers.inputs.blocking_recv() {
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
                        } else if let Some((page, row, col)) =
                            crate::store::executor_store::ExecutorStore::parse_exec_target(&target)
                        {
                            let exec_id = show_input
                                .executors
                                .read()
                                .unwrap()
                                .resolve_grid_id(page, row, col);
                            if let Some(id) = exec_id {
                                let _ = sys_tx_input.send(vec![SystemCommand::TriggerExecutor {
                                    id,
                                    pressed,
                                }]);
                            }
                        }
                        let _ = sync_tx_input.send(crate::input::SyncEvent::Button {
                            target: target.clone(),
                            pressed,
                        });
                    }
                }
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
        );
        processor.attach_event_bus(bus.events.clone(), bus.state.clone());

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

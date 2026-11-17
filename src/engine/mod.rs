pub mod command;
pub mod fixture;
pub mod fx;
pub mod patch;
pub mod playback;
pub mod profile;
pub mod target;
pub mod workspace;

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    thread,
    time::Duration,
};

use log::debug;

use crate::{engine::fixture::Fixture, store::cue_store::Cue};
use crate::engine::{command::SystemCommand, profile::OflProfile};
use crate::engine::{
    command::{Command, Value},
    fx::{EffectEngine, MathOp},
    target::Target,
    workspace::Origin,
};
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
            // Load EffectStore first so parser state gets populated
            // with interpreted effects for CueStore to use.
            // We don't necessarily need to store it in Engine since it's in ParserState.
            // But we keep it in the Engine if needed later.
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
                )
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

        let playback_manager = Arc::new(RwLock::new(playback::PlaybackManager::new(
            self.cue_list_store.clone(),
            self.cue_store.clone(),
            sys_tx.clone(),
        )));

        let playback_manager_exec = playback_manager.clone();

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
        let channel_to_fixture_param_exec = channel_to_fixture_param.clone();

        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            loop {
                let (beat_progression, tempo) = {
                    let mut t = timing.write().unwrap();
                    t.tick();
                    (t.beat_progression(), t.beats_per_minute())
                };

                playback_manager_exec
                    .write()
                    .unwrap()
                    .tick(beat_progression);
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

        crate::input::cli::start_cli_thread(
            sys_tx.clone(),
        );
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
            let route_playback = |pb_name: &str, play_cmd: crate::param::playback::PlayCommand, cue_list: &Option<String>| -> Vec<SystemCommand> {
                if let Some(list_name) = cue_list {
                    match play_cmd {
                        crate::param::playback::PlayCommand::Go => vec![SystemCommand::StartCueList {
                            list: list_name.clone(),
                            playback: Some(pb_name.to_string()),
                        }],
                        crate::param::playback::PlayCommand::Stop => vec![SystemCommand::StopCueList {
                            list: list_name.clone(),
                            playback: Some(pb_name.to_string()),
                        }],
                        _ => vec![],
                    }
                } else {
                    vec![]
                }
            };

            loop {
                if let Ok(cmd) = input_rx.recv() {
                    match cmd {
                        crate::input::InputCommand::SetLevel { target, value, source: _ } => {
                            if target.starts_with("PB") {
                                let playbacks = crate::param::playback::PLAYBACKS.read().unwrap();
                                if let Some(pb) = playbacks.get(&target) {
                                    // Scale normalized input value (0.0..=1.0) to physical fader range (0.0..=255.0)
                                    let scaled_level = value * 255.0;
                                    if let Some(play_cmd) = pb.set_level(scaled_level) {
                                        let sys_cmds = route_playback(&target, play_cmd, &pb.cue_list);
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
                        crate::input::InputCommand::SetButton { target, pressed, source: _ } => {
                            if target.starts_with("PB") {
                                let playbacks = crate::param::playback::PLAYBACKS.read().unwrap();
                                if let Some(pb) = playbacks.get(&target) {
                                    if let Some(play_cmd) = pb.handle_flash(pressed) {
                                        let sys_cmds = route_playback(&target, play_cmd, &pb.cue_list);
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

        let fixtures_exec = self.fixtures.clone();
        let effect_engine_exec = self.effect_engine.clone();
        let ptr_to_param_id_exec = self.ptr_to_param_id.clone();
        let timing_exec = self.timing.clone();
        let raw_channels_exec = self.raw_channels.clone();
        let preset_store_exec = self.preset_store.clone();
        let group_store_exec = self.group_store.clone();
        let playback_manager_cmd = playback_manager.clone();
        let timing_exec2 = self.timing.clone();
        let cue_store_exec = self.cue_store.clone();
        let cues_file = self.settings.engine.cues_file.clone();

        let mut live_workspace = crate::engine::workspace::LiveWorkspace::new();
        let mut programmer = crate::engine::workspace::ProgrammerWorkspace::new();
        let mut blind = crate::engine::workspace::ProgrammerWorkspace::new();

        thread::spawn(move || {
            loop {
                if let Ok(sys_cmds) = sys_rx.recv() {
                    let mut resolution_queue: Vec<(Origin, Vec<Command>, u8, String)> = Vec::new();

                    for sys_cmd in sys_cmds {
                        match sys_cmd {
                            SystemCommand::StartCueList { list, playback } => {
                                let beat = timing_exec2.read().unwrap().beat_progression();
                                playback_manager_cmd
                                    .write()
                                    .unwrap()
                                    .start_list(&list, beat, playback);
                            }
                            SystemCommand::StopCueList { list, playback } => {
                                playback_manager_cmd.write().unwrap().stop_list(&list);
                                let origin = match playback {
                                    Some(pb) => Origin::Playback(pb),
                                    None => Origin::CueList(list),
                                };
                                live_workspace.remove_origin(&origin);
                                effect_engine_exec.write().unwrap().remove_origin(&origin);
                            }
                            SystemCommand::ClearWorkspace { workspace } => {
                                if workspace == "pgm" || workspace == "all" {
                                    programmer.clear();
                                    live_workspace
                                        .remove_origin(&Origin::Cue("pgm".to_string()));
                                    effect_engine_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&Origin::Cue("pgm".to_string()));
                                }
                                if workspace == "blind" || workspace == "all" {
                                    blind.clear();
                                    live_workspace.remove_origin(&Origin::Cue("blind".to_string()));
                                    effect_engine_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&Origin::Cue("blind".to_string()));
                                }
                                if workspace == "live" || workspace == "all" {
                                    if workspace == "live" {
                                        live_workspace.clear_live();
                                    } else {
                                        live_workspace.clear_all();
                                    }
                                    effect_engine_exec.write().unwrap().clear_live();
                                    playback_manager_cmd.write().unwrap().stop_list("all");
                                }
                            }
                            SystemCommand::SaveProgrammer { name, id } => {
                                let mut store = cue_store_exec.write().unwrap();
                                let new_id = if let Some(i) = id {
                                    if store.cues.contains_key(&i) {
                                        log::warn!(
                                            "Cue ID {} already exists, cannot overwrite.",
                                            i
                                        );
                                        continue;
                                    }
                                    i.clone()
                                } else {
                                    let mut max = 0;
                                    for key in store.cues.keys() {
                                        if key.starts_with("q") {
                                            if let Ok(num) = key[1..].parse::<u32>() {
                                                if num > max {
                                                    max = num;
                                                }
                                            }
                                        }
                                    }
                                    format!("q{}", max + 1)
                                };

                                let mut new_cue = Cue::new(
                                    &name,
                                    programmer.commands.clone(),
                                );
                                new_cue.raw_commands = programmer.raw_commands.clone();
                                store.cues.insert(new_id.clone(), new_cue);
                                store.save_to_file(&cues_file);
                                log::info!("Saved as {} [{}]", new_id, name);
                            }
                            SystemCommand::SwapWorkspaces => {
                                std::mem::swap(&mut programmer, &mut blind);

                                live_workspace
                                    .remove_origin(&Origin::Cue("pgm".to_string()));
                                effect_engine_exec
                                    .write()
                                    .unwrap()
                                    .remove_origin(&Origin::Cue("pgm".to_string()));
                                resolution_queue.push((
                                    Origin::Cue("pgm".to_string()),
                                    programmer.commands.clone(),
                                    255,
                                    "live".to_string(),
                                ));
                            }
                            SystemCommand::RemoveCue {
                                workspace,
                                cue: cue_id,
                            } => {
                                if workspace == "pgm" {
                                    programmer.remove_origin(&cue_id);
                                    live_workspace
                                        .remove_origin(&Origin::Cue("pgm".to_string()));
                                    effect_engine_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&Origin::Cue("pgm".to_string()));
                                    resolution_queue.push((
                                        Origin::Cue("pgm".to_string()),
                                        programmer.commands.clone(),
                                        255,
                                        "live".to_string(),
                                    ));
                                } else if workspace == "blind" {
                                    blind.remove_origin(&cue_id);
                                } else {
                                    live_workspace.remove_origin(&Origin::Cue(cue_id.clone()));
                                    effect_engine_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&Origin::Cue(cue_id.clone()));
                                }
                            }
                            SystemCommand::AddCue {
                                workspace,
                                cue: cue_or_id,
                                playback,
                            } => {
                                let cue_opt = match cue_or_id {
                                    crate::engine::command::CueOrId::Id(id) => {
                                        if id == "blind" && workspace == "live" {
                                            let cmds = blind.commands.clone();
                                            blind.clear();
                                            live_workspace
                                                .remove_origin(&Origin::Cue("blind".to_string()));
                                            effect_engine_exec
                                                .write()
                                                .unwrap()
                                                .remove_origin(&Origin::Cue("blind".to_string()));
                                            resolution_queue.push((
                                                Origin::Cue("blind".to_string()),
                                                cmds,
                                                255,
                                                "live".to_string(),
                                            ));
                                            None
                                        } else {
                                            cue_store_exec.read().unwrap().cues.get(&id).cloned()
                                        }
                                    }
                                    crate::engine::command::CueOrId::Cue(c) => Some(c),
                                };

                                if let Some(cue) = cue_opt {
                                    if workspace == "pgm" {
                                        for cmd in cue.commands.clone() {
                                            if let Some(pos) =
                                                programmer.commands.iter().position(|x| x == &cmd)
                                            {
                                                programmer.commands.remove(pos);
                                            }
                                            programmer.commands.push(cmd);
                                        }
                                        for raw in cue.raw_commands.clone() {
                                            if let Some(pos) = programmer
                                                .raw_commands
                                                .iter()
                                                .position(|x| x == &raw)
                                            {
                                                programmer.raw_commands.remove(pos);
                                            }
                                            programmer.raw_commands.push(raw);
                                        }
                                        live_workspace
                                            .remove_origin(&Origin::Cue("pgm".to_string()));
                                        effect_engine_exec
                                            .write()
                                            .unwrap()
                                            .remove_origin(&Origin::Cue("pgm".to_string()));
                                        resolution_queue.push((
                                            Origin::Cue("pgm".to_string()),
                                            programmer.commands.clone(),
                                            255,
                                            "live".to_string(),
                                        ));
                                    } else if workspace == "blind" {
                                        for cmd in cue.commands.clone() {
                                            if let Some(pos) =
                                                blind.commands.iter().position(|x| x == &cmd)
                                            {
                                                blind.commands.remove(pos);
                                            }
                                            blind.commands.push(cmd);
                                        }
                                        for raw in cue.raw_commands.clone() {
                                            if let Some(pos) =
                                                blind.raw_commands.iter().position(|x| x == &raw)
                                            {
                                                blind.raw_commands.remove(pos);
                                            }
                                            blind.raw_commands.push(raw);
                                        }
                                        // Blind commands are deferred until flushed to live (which merges them into Programmer)
                                    } else {
                                        // live
                                        let origin = match &playback {
                                            Some(pb) => Origin::Playback(pb.clone()),
                                            None => Origin::Cue(cue.name.clone()),
                                        };
                                        resolution_queue.push((
                                            origin,
                                            cue.commands.clone(),
                                            cue.priority,
                                            workspace.clone(),
                                        ));
                                    }
                                }
                            }
                        }
                    }

                    while let Some((origin, commands, priority, workspace)) =
                        resolution_queue.pop()
                    {
                        let mut cue_resolved_params = Vec::new();
                        let presets = preset_store_exec.read().unwrap();

                        for cmd in commands {
                            if let Command::IncludeCue { cue: cue_id } = &cmd {
                                if let Some(c) = cue_store_exec.read().unwrap().cues.get(cue_id) {
                                    let nested_origin = match &origin {
                                        Origin::Playback(pb) => Origin::Playback(pb.clone()),
                                        _ => Origin::Cue(cue_id.clone()),
                                    };
                                    resolution_queue.push((
                                        nested_origin,
                                        c.commands.clone(),
                                        c.priority,
                                        workspace.clone(),
                                    ));
                                }
                                continue;
                            }

                            if let Command::ExcludeCue { cue: cue_id } = &cmd {
                                let origin_to_remove = match &origin {
                                    Origin::Playback(pb) => Origin::Playback(pb.clone()),
                                    _ => Origin::Cue(cue_id.clone()),
                                };
                                live_workspace.remove_origin(&origin_to_remove);
                                effect_engine_exec
                                    .write()
                                    .unwrap()
                                    .remove_origin(&origin_to_remove);
                                continue;
                            }

                            let targets = match &cmd {
                                Command::SetLevel { target, .. } => target,
                                Command::SetColor { target, .. } => target,
                                Command::SetPosition { target, .. } => target,
                                Command::SetStrobe { target, .. } => target,
                                Command::StartEffect { target, .. } => target,
                                Command::StopEffect { target } => target,
                                _ => continue,
                            };

                            let mut params = Vec::new();
                            let mut targeted_fixtures = Vec::new();
                            let mut raw_params_to_set = Vec::new();

                            fn resolve_target(
                                t: &Target,
                                params: &mut Vec<Arc<crate::param::FloatParam>>,
                                targeted_fixtures: &mut Vec<Arc<crate::engine::fixture::Fixture>>,
                                raw_params_to_set: &mut Vec<Arc<crate::param::FloatParam>>,
                                fixtures_exec: &Arc<
                                    std::collections::HashMap<
                                        String,
                                        Arc<crate::engine::fixture::Fixture>,
                                    >,
                                >,
                                raw_channels_exec: &Arc<Vec<Arc<crate::param::FloatParam>>>,
                                group_store_exec: &Arc<
                                    RwLock<crate::store::group_store::GroupStore>,
                                >,
                                channel_to_fixture_param_exec: &Arc<
                                    std::collections::HashMap<usize, Arc<crate::param::FloatParam>>,
                                >,
                            ) {
                                match t {
                                    Target::Channels(chs) => {
                                        for ch in &chs.0 {
                                            if *ch > 0 && *ch <= 512 {
                                                let addr = (*ch - 1) as usize;
                                                if let Some(p) =
                                                    channel_to_fixture_param_exec.get(&addr)
                                                {
                                                    raw_params_to_set.push(p.clone());
                                                    params.push(p.clone());
                                                } else {
                                                     let p = raw_channels_exec[addr].clone();
                                                     raw_params_to_set.push(p.clone());
                                                     params.push(p.clone());
                                                }
                                            }
                                        }
                                    }
                                    Target::Fixtures(fxs) => {
                                        for f in fxs {
                                            if let Some(fix) = fixtures_exec.get(f) {
                                                targeted_fixtures.push(fix.clone());
                                                if let Some(p) = fix.parameters.get("Dimmer") {
                                                    params.push(p.clone());
                                                }
                                            }
                                        }
                                    }
                                    Target::Groups(groups) => {
                                        let store = group_store_exec.read().unwrap();
                                        for g_name in groups {
                                            let mut found_heads = Vec::new();
                                            for (id, group) in &store.groups {
                                                let is_match = id.eq_ignore_ascii_case(g_name)
                                                    || group.name.eq_ignore_ascii_case(g_name)
                                                    || (g_name.to_lowercase().starts_with('g')
                                                        && (id.eq_ignore_ascii_case(&g_name[1..])
                                                            || group.name.eq_ignore_ascii_case(&g_name[1..])));
                                                if is_match {
                                                    found_heads.extend(group.heads.clone());
                                                    break;
                                                }
                                            }
                                            for fx_name in found_heads {
                                                if let Some(fix) = fixtures_exec.get(&fx_name) {
                                                    targeted_fixtures.push(fix.clone());
                                                    if let Some(p) = fix.parameters.get("Dimmer") {
                                                        params.push(p.clone());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    Target::Mixed(mixed) => {
                                        for inner in mixed {
                                            resolve_target(
                                                inner,
                                                params,
                                                targeted_fixtures,
                                                raw_params_to_set,
                                                fixtures_exec,
                                                raw_channels_exec,
                                                group_store_exec,
                                                channel_to_fixture_param_exec,
                                            );
                                        }
                                    }
                                    Target::WithParameters(inner, p_names) => {
                                        let mut temp_fixtures = Vec::new();
                                        let mut temp_raw_params = Vec::new();
                                        let mut temp_params = Vec::new();
                                        resolve_target(
                                            inner,
                                            &mut temp_params,
                                            &mut temp_fixtures,
                                            &mut temp_raw_params,
                                            fixtures_exec,
                                            raw_channels_exec,
                                            group_store_exec,
                                            channel_to_fixture_param_exec,
                                        );

                                        for fix in temp_fixtures {
                                            for p_name in p_names {
                                                if let Some(p) = fix.parameters.get(p_name) {
                                                    raw_params_to_set.push(p.clone());
                                                    params.push(p.clone());
                                                }
                                            }
                                        }
                                        for p in temp_raw_params {
                                            raw_params_to_set.push(p.clone());
                                            params.push(p.clone());
                                        }
                                    }
                                    _ => {}
                                }
                             }

                            resolve_target(
                                targets,
                                &mut params,
                                &mut targeted_fixtures,
                                &mut raw_params_to_set,
                                &fixtures_exec,
                                &raw_channels_exec,
                                &group_store_exec,
                                &channel_to_fixture_param_exec,
                            );

                            match cmd {
                                Command::SetLevel { ref value, .. } => {
                                    let level = match value {
                                        Value::Numeric(n) => *n,
                                        Value::Semantic(_) => 255.0,
                                    };
                                    let mut ee = effect_engine_exec.write().unwrap();

                                    let is_dimmer = |p: &Arc<FloatParam>| -> bool {
                                        fixtures_exec.values().any(|fix| {
                                            if let Some(dim_p) = fix.parameters.get("Dimmer") {
                                                Arc::ptr_eq(dim_p, p)
                                            } else {
                                                false
                                            }
                                        })
                                    };

                                    for fix in &targeted_fixtures {
                                        let handled = fix.handle_command(&cmd, &presets);
                                        for (p, _) in &handled {
                                            let p_addr = Arc::as_ptr(p) as usize;
                                            if let Some(&pid) = ptr_to_param_id_exec.get(&p_addr) {
                                                ee.clear_effects_for(pid);

                                                if is_dimmer(p) {
                                                    if let Origin::Playback(ref pb_name) = origin {
                                                        if let Some(source_pid) = ee.registry.lookup(pb_name) {
                                                             ee.add_effect(
                                                                 pid,
                                                                 crate::engine::fx::instance::EffectFn::Follow {
                                                                     source: source_pid,
                                                                     delay: crate::engine::fx::types::EffectDuration::Seconds(
                                                                         crate::engine::fx::types::ParamRef::Literal(0.0)
                                                                     ),
                                                                     offset: 0.0,
                                                                     scale: Some(1.0 / 255.0),
                                                                 },
                                                                 MathOp::Multiply,
                                                                 0.0,
                                                                 origin.clone(),
                                                                 0.0,
                                                                 true,
                                                             );
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        cue_resolved_params.extend(handled);
                                    }
                                    for p in &raw_params_to_set {
                                        let p_addr = Arc::as_ptr(p) as usize;
                                        if let Some(&pid) = ptr_to_param_id_exec.get(&p_addr) {
                                            ee.clear_effects_for(pid);

                                            if is_dimmer(p) {
                                                if let Origin::Playback(ref pb_name) = origin {
                                                     if let Some(source_pid) = ee.registry.lookup(pb_name) {
                                                         ee.add_effect(
                                                             pid,
                                                             crate::engine::fx::instance::EffectFn::Follow {
                                                                 source: source_pid,
                                                                 delay: crate::engine::fx::types::EffectDuration::Seconds(
                                                                     crate::engine::fx::types::ParamRef::Literal(0.0)
                                                                 ),
                                                                 offset: 0.0,
                                                                 scale: Some(1.0 / 255.0),
                                                             },
                                                             MathOp::Multiply,
                                                             0.0,
                                                             origin.clone(),
                                                             0.0,
                                                             true,
                                                         );
                                                     }
                                                }
                                            }
                                        }
                                        cue_resolved_params.push((p.clone(), level));
                                    }
                                }
                                Command::SetColor { .. } => {
                                    let mut ee = effect_engine_exec.write().unwrap();
                                    for fix in &targeted_fixtures {
                                        let handled = fix.handle_command(&cmd, &presets);
                                        for (p, _) in &handled {
                                            let p_addr = Arc::as_ptr(p) as usize;
                                            if let Some(&pid) = ptr_to_param_id_exec.get(&p_addr) {
                                                ee.clear_effects_for(pid);
                                            }
                                        }
                                        cue_resolved_params.extend(handled);
                                    }
                                }
                                Command::SetPosition { .. } => {
                                    let mut ee = effect_engine_exec.write().unwrap();
                                    for fix in &targeted_fixtures {
                                        let handled = fix.handle_command(&cmd, &presets);
                                        for (p, _) in &handled {
                                            let p_addr = Arc::as_ptr(p) as usize;
                                            if let Some(&pid) = ptr_to_param_id_exec.get(&p_addr) {
                                                ee.clear_effects_for(pid);
                                            }
                                        }
                                        cue_resolved_params.extend(handled);
                                    }
                                }
                                Command::SetStrobe { .. } => {
                                    for fix in &targeted_fixtures {
                                        cue_resolved_params
                                            .extend(fix.handle_command(&cmd, &presets));
                                    }
                                }
                                Command::StartEffect { spec, .. } => {
                                    let start_beat = timing_exec.read().unwrap().beat_progression();
                                    let effect_origin = origin.clone();
                                    let mut ee = effect_engine_exec.write().unwrap();

                                    // Resolve sub-effects: register shared params, bind effects,
                                    // and collect ParamIds for SubEffect placeholder resolution
                                    let mut sub_param_ids = Vec::new();
                                    for sub in &spec.sub_effects {
                                        let param_name = format!("_fx_sub_{}", sub_param_ids.len());
                                        let sub_param = std::sync::Arc::new(crate::param::FloatParam::new(0.0));
                                        let sub_pid = ee.registry.register(
                                            param_name,
                                            sub_param,
                                            crate::engine::fx::ParamCategory::Effect,
                                        );
                                        ee.add_effect(
                                            sub_pid,
                                            sub.effect.clone(),
                                            sub.op,
                                            0.0,
                                            effect_origin.clone(),
                                            start_beat,
                                            true,
                                        );
                                        sub_param_ids.push(sub_pid);
                                    }

                                    // Resolve SubEffect placeholders in the root effect
                                    let mut root_effect = spec.effect.clone();
                                    resolve_sub_effects(&mut root_effect, &sub_param_ids);

                                    // Compute phase spread from width
                                    let offset_step = if spec.width == 0.0 || spec.width == 100.0 && params.len() <= 1 {
                                        0.0
                                    } else {
                                        let elements_per_cycle =
                                            (spec.width / 100.0) * params.len() as f32;
                                        if elements_per_cycle > 0.0 {
                                             1.0 / elements_per_cycle
                                        } else {
                                             0.0
                                        }
                                    };

                                    for (i, param) in params.iter().enumerate() {
                                        let p_addr = Arc::as_ptr(param) as usize;
                                        if let Some(&pid) = ptr_to_param_id_exec.get(&p_addr) {
                                            let mut effect_fn = root_effect.clone();

                                            // For Fade: capture pending base value as from_val
                                            if let crate::engine::fx::EffectFn::Fade {
                                                ref mut from_val,
                                                ..
                                            } = effect_fn
                                            {
                                                if from_val.is_none() {
                                                    let pending_val = cue_resolved_params
                                                        .iter()
                                                        .rev()
                                                        .find_map(|(p, v)| {
                                                            if Arc::ptr_eq(p, param) {
                                                                Some(*v)
                                                            } else {
                                                                None
                                                            }
                                                        });
                                                    if let Some(v) = pending_val {
                                                        *from_val = Some(v);
                                                    }
                                                }
                                            }

                                            let phase_offset = offset_step * i as f32;
                                            ee.add_effect(
                                                pid,
                                                effect_fn.clone(),
                                                spec.op,
                                                phase_offset,
                                                effect_origin.clone(),
                                                start_beat,
                                                true,
                                            );

                                            // Track fade target for LTP resolution
                                            if let crate::engine::fx::EffectFn::Fade {
                                                to_val,
                                                ..
                                            } = &effect_fn
                                            {
                                                cue_resolved_params
                                                    .push((param.clone(), *to_val));
                                            }
                                        }
                                    }
                                }
                                Command::StopEffect { .. } => {
                                    let effect_origin = origin.clone();
                                    effect_engine_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&effect_origin);
                                }
                                _ => {}
                            }
                        }

                        if !cue_resolved_params.is_empty() {
                            let origin_enum = origin.clone();
                            for (param, value) in cue_resolved_params {
                                live_workspace.set_value(
                                    &param,
                                    origin_enum.clone(),
                                    priority,
                                    value,
                                );
                            }
                        }
                    } // End while let Some(..)
                } // End if let Ok(cue)
            } // End loop
        }); // End thread::spawn
    }
}

/// Replace `ParamRef::SubEffect(idx)` placeholders in an EffectFn with
/// resolved `ParamRef::Param(ParamId)` references.
fn resolve_sub_effects(effect: &mut fx::EffectFn, sub_param_ids: &[fx::ParamId]) {
    match effect {
        fx::EffectFn::Cycle { min, max, duration, .. } => {
            resolve_param_ref(min, sub_param_ids);
            resolve_param_ref(max, sub_param_ids);
            resolve_duration_ref(duration, sub_param_ids);
        }
        fx::EffectFn::Random { min, max, duration, .. } => {
            resolve_param_ref(min, sub_param_ids);
            resolve_param_ref(max, sub_param_ids);
            resolve_duration_ref(duration, sub_param_ids);
        }
        fx::EffectFn::Follow { delay, .. } => {
            resolve_duration_ref(delay, sub_param_ids);
        }
        fx::EffectFn::Fade { duration, .. } => {
            resolve_duration_ref(duration, sub_param_ids);
        }
        fx::EffectFn::Static { .. } => {}
    }
}

fn resolve_param_ref(param: &mut fx::ParamRef, sub_param_ids: &[fx::ParamId]) {
    if let fx::ParamRef::SubEffect(idx) = param {
        *param = fx::ParamRef::Param(sub_param_ids[*idx]);
    }
}

fn resolve_duration_ref(dur: &mut fx::EffectDuration, sub_param_ids: &[fx::ParamId]) {
    match dur {
        fx::EffectDuration::Seconds(p) | fx::EffectDuration::Beats(p) => {
            resolve_param_ref(p, sub_param_ids);
        }
    }
}

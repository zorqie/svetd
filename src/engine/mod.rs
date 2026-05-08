pub mod command;
pub mod effects;
pub mod fixture;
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

use crate::engine::{command::Cue, fixture::Fixture};
use crate::engine::{command::SystemCommand, profile::OflProfile};
use crate::engine::{
    command::{Command, Value},
    effects::EffectManager,
    target::Target,
    workspace::Origin,
};
use crate::store::cue_store::CueStore;
use crate::{
    input,
    output::artnet::ArtNetSender,
    param::{FloatParam, Params},
    timing::Timer,
};

pub struct Engine {
    pub timing: Arc<RwLock<Timer>>,
    pub params: Params,
    pub fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    pub effect_manager: Arc<RwLock<EffectManager>>,
    pub cue_store: Arc<RwLock<CueStore>>,
    pub cue_list_store: Arc<RwLock<crate::store::cue_list_store::CueListStore>>,
    pub preset_store: Arc<RwLock<crate::store::preset_store::PresetStore>>,
    pub group_store: Arc<RwLock<crate::store::group_store::GroupStore>>,
    pub layout_store: Arc<RwLock<crate::store::layout_store::LayoutStore>>,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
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

        Self {
            timing: Arc::new(RwLock::new(Timer::default())),
            params: Params::new(),
            fixtures: Arc::new(fixtures),
            effect_manager: Arc::new(RwLock::new(EffectManager::new())),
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
            settings,
        }
    }

    pub fn start(&self) {
        let data = Arc::new(RwLock::new(vec![0u8; 512]));

        let data_clone = Arc::clone(&data);
        let a = ArtNetSender::new(
            &self.settings.artnet.target_ip,
            self.settings.artnet.universe.into(),
        );
        a.start(data_clone);

        let data_clone = Arc::clone(&data);
        let fixtures = self.fixtures.clone();
        let effect_manager = self.effect_manager.clone();
        let timing = self.timing.clone();
        let raw_channels = self.raw_channels.clone();

        let (cue_tx, cue_rx) = crossbeam_channel::unbounded::<Cue>();

        let playback_manager = Arc::new(RwLock::new(playback::PlaybackManager::new(
            self.cue_list_store.clone(),
            self.cue_store.clone(),
            cue_tx.clone(),
        )));

        let playback_manager_exec = playback_manager.clone();

        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            loop {
                let beat_progression = {
                    let mut t = timing.write().unwrap();
                    t.tick();
                    t.beat_progression()
                };

                playback_manager_exec
                    .write()
                    .unwrap()
                    .tick(beat_progression);
                effect_manager.write().unwrap().tick(beat_progression);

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
        crate::input::cli::start_cli_thread(
            cue_tx.clone(),
            self.group_store.clone(),
            self.cue_store.clone(),
        );
        crate::input::web::start_web_server(
            self.settings.web.clone(),
            self.fixtures.clone(),
            self.cue_store.clone(),
            self.group_store.clone(),
            self.layout_store.clone(),
            cue_tx.clone(),
            Arc::clone(&data),
        );

        let osc_rx = input::osc::start_osc_thread(self.settings.osc.clone());

        thread::spawn(move || {
            loop {
                if let Ok(Some(_cmd)) = osc_rx.recv() {
                    // TODO: Route OSC commands to Playbacks and Executors.
                    // The engine loop should only receive explicit Cues and system commands,
                    // not raw OSC mappings.
                }
            }
        });

        let fixtures_exec = self.fixtures.clone();
        let effect_manager_exec = self.effect_manager.clone();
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

        thread::spawn(move || {
            loop {
                if let Ok(cue) = cue_rx.recv() {
                    debug!("Got cue: {:?}", cue);

                    let is_cli = cue.name == "CLI";
                    let origin_name = if is_cli {
                        "CLI".to_string()
                    } else {
                        cue.name.clone()
                    };

                    if is_cli {
                        programmer.commands.extend(cue.commands.clone());
                        programmer.raw_commands.extend(cue.raw_commands.clone());

                        for sys in &cue.system_commands {
                            if let SystemCommand::AddCue { cue: cue_id } = sys {
                                programmer.commands.push(Command::IncludeCue {
                                    cue: cue_id.clone(),
                                });
                                programmer.raw_commands.push(format!("add {}", cue_id));
                            }
                        }
                    }

                    let mut resolution_queue = vec![(
                        origin_name,
                        cue.commands.clone(),
                        cue.system_commands.clone(),
                        cue.priority,
                        is_cli,
                    )];
                    let mut depth = 0;

                    while let Some((origin, commands, sys_commands, priority, is_prog)) =
                        resolution_queue.pop()
                    {
                        if depth > 10 {
                            log::error!("Cue nesting too deep (infinite loop?), stopping.");
                            break;
                        }
                        depth += 1;

                        for sys_cmd in sys_commands {
                            match &sys_cmd {
                                SystemCommand::StartCueList { list } => {
                                    let beat = timing_exec2.read().unwrap().beat_progression();
                                    playback_manager_cmd.write().unwrap().start_list(list, beat);
                                }
                                SystemCommand::StopCueList { list } => {
                                    playback_manager_cmd.write().unwrap().stop_list(list);
                                }
                                SystemCommand::StartCue { cue: cue_id } => {
                                    if let Some(c) = cue_store_exec.read().unwrap().cues.get(cue_id)
                                    {
                                        resolution_queue.push((
                                            cue_id.clone(),
                                            c.commands.clone(),
                                            c.system_commands.clone(),
                                            c.priority,
                                            false,
                                        ));
                                    }
                                }
                                SystemCommand::StopCue { cue: cue_id } => {
                                    live_workspace.remove_origin(&Origin::Cue(cue_id.clone()));
                                    effect_manager_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&Origin::Cue(cue_id.clone()), false);
                                }
                                SystemCommand::AddCue { cue: cue_id } => {
                                    if let Some(c) = cue_store_exec.read().unwrap().cues.get(cue_id)
                                    {
                                        resolution_queue.push((
                                            cue_id.clone(),
                                            c.commands.clone(),
                                            c.system_commands.clone(),
                                            c.priority,
                                            true,
                                        ));
                                    }
                                }
                                SystemCommand::SubCue { cue: cue_id } => {
                                    programmer.remove_origin(cue_id, &mut live_workspace);
                                    effect_manager_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&Origin::Cue(cue_id.clone()), true);
                                }
                                SystemCommand::ClearWorkspace { workspace } => {
                                    if workspace == "programmer" || workspace == "all" {
                                        programmer.clear(&mut live_workspace);
                                        effect_manager_exec.write().unwrap().clear_programmer();
                                    }
                                    if workspace == "live" || workspace == "all" {
                                        live_workspace.clear_all();
                                        effect_manager_exec.write().unwrap().clear_live();
                                    }
                                }
                                SystemCommand::SaveProgrammer { name, id } => {
                                    let mut store = cue_store_exec.write().unwrap();
                                    let new_id = if let Some(i) = id {
                                        if store.cues.contains_key(i) {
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

                                    let mut new_cue = Cue::new(name, programmer.commands.clone());
                                    new_cue.raw_commands = programmer.raw_commands.clone();
                                    store.cues.insert(new_id.clone(), new_cue);
                                    store.save_to_file(&cues_file);
                                    log::info!("Saved as {} [{}]", new_id, name);
                                }
                            }
                        }

                        let mut cue_resolved_params = Vec::new();
                        let presets = preset_store_exec.read().unwrap();

                        for cmd in commands {
                            if let Command::IncludeCue { cue: cue_id } = &cmd {
                                if let Some(c) = cue_store_exec.read().unwrap().cues.get(cue_id) {
                                    resolution_queue.push((
                                        cue_id.clone(),
                                        c.commands.clone(),
                                        c.system_commands.clone(),
                                        c.priority,
                                        is_prog,
                                    ));
                                }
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
                            ) {
                                match t {
                                    Target::Channels(chs) => {
                                        for ch in &chs.0 {
                                            if *ch > 0 && *ch <= 512 {
                                                let p =
                                                    raw_channels_exec[(*ch - 1) as usize].clone();
                                                raw_params_to_set.push(p.clone());
                                                params.push(p);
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
                                                if id.eq_ignore_ascii_case(g_name)
                                                    || group.name.eq_ignore_ascii_case(g_name)
                                                {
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
                                            );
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
                            );

                            match cmd {
                                Command::SetLevel { ref value, .. } => {
                                    let level = match value {
                                        Value::Numeric(n) => *n,
                                        Value::Semantic(_) => 255.0,
                                    };
                                    let mut em = effect_manager_exec.write().unwrap();
                                    for fix in &targeted_fixtures {
                                        if let Some(p) = fix.parameters.get("Dimmer") {
                                            em.clear_effects_for(p);
                                        }
                                        cue_resolved_params
                                            .extend(fix.handle_command(&cmd, &presets));
                                    }
                                    for p in &raw_params_to_set {
                                        em.clear_effects_for(p);
                                        cue_resolved_params.push((p.clone(), level));
                                    }
                                }
                                Command::SetColor { .. } => {
                                    let mut em = effect_manager_exec.write().unwrap();
                                    for fix in &targeted_fixtures {
                                        if let Some(p) = fix.parameters.get("Red") {
                                            em.clear_effects_for(p);
                                        }
                                        if let Some(p) = fix.parameters.get("Green") {
                                            em.clear_effects_for(p);
                                        }
                                        if let Some(p) = fix.parameters.get("Blue") {
                                            em.clear_effects_for(p);
                                        }
                                        if let Some(p) = fix.parameters.get("White") {
                                            em.clear_effects_for(p);
                                        }
                                        cue_resolved_params
                                            .extend(fix.handle_command(&cmd, &presets));
                                    }
                                }
                                Command::SetPosition { .. } => {
                                    let mut em = effect_manager_exec.write().unwrap();
                                    for fix in &targeted_fixtures {
                                        if let Some(p) = fix.parameters.get("Pan") {
                                            em.clear_effects_for(p);
                                        }
                                        if let Some(p) = fix.parameters.get("Tilt") {
                                            em.clear_effects_for(p);
                                        }
                                        cue_resolved_params
                                            .extend(fix.handle_command(&cmd, &presets));
                                    }
                                }
                                Command::SetStrobe { .. } => {
                                    for fix in &targeted_fixtures {
                                        cue_resolved_params
                                            .extend(fix.handle_command(&cmd, &presets));
                                    }
                                }
                                Command::StartEffect { effect, .. } => {
                                    let start_beat = timing_exec.read().unwrap().beat_progression();
                                    let effect_origin = Origin::Cue(origin.clone());
                                    for param in &params {
                                        effect_manager_exec.write().unwrap().add_effect(
                                            param.clone(),
                                            effect.clone(),
                                            start_beat,
                                            effect_origin.clone(),
                                            is_prog,
                                        );
                                        if let crate::engine::effects::Effect::Fade {
                                            target_val,
                                            ..
                                        } = effect
                                        {
                                            cue_resolved_params.push((param.clone(), target_val));
                                        }
                                    }
                                }
                                Command::StopEffect { .. } => {
                                    let effect_origin = Origin::Cue(origin.clone());
                                    effect_manager_exec
                                        .write()
                                        .unwrap()
                                        .remove_origin(&effect_origin, is_prog);
                                }
                                _ => {}
                            }
                        }

                        if !cue_resolved_params.is_empty() {
                            if is_prog {
                                programmer.add_values(
                                    &origin,
                                    cue_resolved_params,
                                    &mut live_workspace,
                                );
                            } else {
                                let origin_enum = Origin::Cue(origin.clone());
                                for (param, value) in cue_resolved_params {
                                    live_workspace.set_value(
                                        &param,
                                        origin_enum.clone(),
                                        priority,
                                        value,
                                    );
                                }
                            }
                        }
                    } // End while let Some(..)
                } // End if let Ok(cue)
            } // End loop
        }); // End thread::spawn
    }
}

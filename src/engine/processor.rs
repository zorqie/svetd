use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use crate::engine::command::{Command, CueOrId, SystemCommand, TimedCommand, TimingSpec, Value};
use crate::engine::fixture::Fixture;
use crate::engine::fx::{
    Easing, EffectDuration, EffectEngine, EffectFn, MathOp, ParamId, ParamRef,
};
use crate::engine::playback::{PlaybackManager, StepTrigger};
use crate::engine::target::Target;
use crate::engine::workspace::{LiveWorkspace, Origin, ProgrammerWorkspace, Transition};
use crate::param::FloatParam;
use crate::store::cue_list_store::CueListStore;
use crate::store::cue_store::{Cue, CueStore};
use crate::store::group_store::GroupStore;
use crate::store::preset_store::PresetStore;

pub struct CommandProcessor {
    pub live_workspace: LiveWorkspace,
    pub programmer: ProgrammerWorkspace,
    pub blind: ProgrammerWorkspace,
    pub playback_manager: PlaybackManager,
    pub fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    pub raw_channels: Arc<Vec<Arc<FloatParam>>>,
    pub ptr_to_param_id: Arc<HashMap<usize, ParamId>>,
    pub channel_to_fixture_param: Arc<HashMap<usize, Arc<FloatParam>>>,
    pub effect_engine: Arc<RwLock<EffectEngine>>,
    pub cue_store: Arc<RwLock<CueStore>>,
    pub cue_list_store: Arc<RwLock<CueListStore>>,
    pub preset_store: Arc<RwLock<PresetStore>>,
    pub group_store: Arc<RwLock<GroupStore>>,
    pub cues_file: String,
    pub default_easing: Easing,
    /// Tracks which ParamIds each included cue contributed to the programmer (for `sub qN`).
    pgm_cue_params: HashMap<String, HashSet<ParamId>>,
}

/// Phase 1 easeability rules:
/// Only raw DMX channels, Dimmer/Intensity (physical or virtual), and Pan/Tilt (including fine) ease smoothly.
/// All other fixture parameters snap (use `Easing::Step`) while preserving delay/in/hold/out state durations.
pub fn is_fixture_param_easeable(fix: &Fixture, param_name: &str) -> bool {
    let lower = param_name.to_lowercase();
    if lower == "dimmer"
        || lower == "intensity"
        || lower.starts_with("pan")
        || lower.starts_with("tilt")
    {
        return true;
    }
    if let Some(ch_def) = fix.profile.available_channels.get(param_name) {
        let ct = ch_def.channel_type.to_lowercase();
        if ct == "intensity" || ct == "pan" || ct == "tilt" {
            return true;
        }
    }
    false
}

impl CommandProcessor {
    pub fn new(
        fixtures: Arc<HashMap<String, Arc<Fixture>>>,
        raw_channels: Arc<Vec<Arc<FloatParam>>>,
        ptr_to_param_id: Arc<HashMap<usize, ParamId>>,
        channel_to_fixture_param: Arc<HashMap<usize, Arc<FloatParam>>>,
        effect_engine: Arc<RwLock<EffectEngine>>,
        cue_store: Arc<RwLock<CueStore>>,
        cue_list_store: Arc<RwLock<CueListStore>>,
        preset_store: Arc<RwLock<PresetStore>>,
        group_store: Arc<RwLock<GroupStore>>,
        cues_file: String,
        default_easing: Easing,
    ) -> Self {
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
        }

        // Seed all raw DMX channels (easeable = true, default = 0.0)
        for rc in raw_channels.iter() {
            let p_addr = Arc::as_ptr(rc) as usize;
            if let Some(&pid) = ptr_to_param_id.get(&p_addr) {
                live_workspace.register_param(pid, rc.clone(), true, 0.0);
            }
        }

        let playback_manager = PlaybackManager::new(cue_list_store.clone());

        Self {
            live_workspace,
            programmer: ProgrammerWorkspace::new(),
            blind: ProgrammerWorkspace::new(),
            playback_manager,
            fixtures,
            raw_channels,
            ptr_to_param_id,
            channel_to_fixture_param,
            effect_engine,
            cue_store,
            cue_list_store,
            preset_store,
            group_store,
            cues_file,
            default_easing,
            pgm_cue_params: HashMap::new(),
        }
    }

    pub fn next_deadline(&self, bpm: f32) -> Option<Instant> {
        match (
            self.live_workspace.next_deadline(),
            self.playback_manager.next_deadline(bpm),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Advance all due deadlines in `LiveWorkspace` and `PlaybackManager` at `(now, current_beat, bpm)`.
    pub fn advance(&mut self, now: Instant, current_beat: f32, bpm: f32) {
        let transitions = {
            let ee = self.effect_engine.read().unwrap();
            self.live_workspace.advance(now, &ee.registry, bpm)
        };
        self.apply_transitions(transitions, now, current_beat);

        let due_list_cmds = self
            .playback_manager
            .collect_due_advances(now, current_beat, bpm);
        if !due_list_cmds.is_empty() {
            self.handle(due_list_cmds, now, current_beat, bpm);
        }
    }

    pub fn handle(
        &mut self,
        sys_cmds: Vec<SystemCommand>,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) {
        for sys_cmd in sys_cmds {
            match sys_cmd {
                SystemCommand::StartCueList {
                    list,
                    playback,
                    timing,
                } => {
                    if let Some(step_trig) = self.playback_manager.start_or_advance(
                        &list,
                        now,
                        current_beat,
                        playback,
                        &timing,
                    ) {
                        self.execute_step_trigger(step_trig, now, current_beat, bpm);
                    }
                }
                SystemCommand::NextCueList { list, timing } => {
                    if let Some(step_trig) =
                        self.playback_manager
                            .next_step(&list, now, current_beat, &timing)
                    {
                        self.execute_step_trigger(step_trig, now, current_beat, bpm);
                    }
                }
                SystemCommand::PrevCueList { list, timing } => {
                    if let Some(step_trig) =
                        self.playback_manager
                            .prev_step(&list, now, current_beat, &timing)
                    {
                        self.execute_step_trigger(step_trig, now, current_beat, bpm);
                    }
                }
                SystemCommand::StopCueList {
                    list,
                    playback,
                    timing,
                } => {
                    let origins = self.playback_manager.stop_list(&list, playback);
                    let mut transitions = Vec::new();
                    {
                        let mut ee = self.effect_engine.write().unwrap();
                        for origin in &origins {
                            ee.remove_origin(origin);
                            transitions.extend(self.live_workspace.release_origin(
                                origin,
                                None,
                                &timing,
                                now,
                                &ee.registry,
                                bpm,
                            ));
                        }
                    }
                    self.apply_transitions(transitions, now, current_beat);
                }
                SystemCommand::ClearWorkspace { workspace, timing } => {
                    let mut transitions = Vec::new();
                    if workspace == "pgm" || workspace == "all" {
                        self.programmer.clear();
                        self.pgm_cue_params.clear();
                        let mut ee = self.effect_engine.write().unwrap();
                        let pgm_orig = Origin::Cue("pgm".to_string());
                        ee.remove_origin(&pgm_orig);
                        transitions.extend(self.live_workspace.release_origin(
                            &pgm_orig,
                            None,
                            &timing,
                            now,
                            &ee.registry,
                            bpm,
                        ));
                    }
                    if workspace == "blind" || workspace == "all" {
                        self.blind.clear();
                        let mut ee = self.effect_engine.write().unwrap();
                        let blind_orig = Origin::Cue("blind".to_string());
                        ee.remove_origin(&blind_orig);
                        transitions.extend(self.live_workspace.release_origin(
                            &blind_orig,
                            None,
                            &timing,
                            now,
                            &ee.registry,
                            bpm,
                        ));
                    }
                    if workspace == "live" || workspace == "all" {
                        self.playback_manager.stop_list("all", None);
                        let mut ee = self.effect_engine.write().unwrap();
                        ee.clear_live();
                        if workspace == "live" {
                            transitions.extend(self.live_workspace.release_live(
                                &timing,
                                now,
                                &ee.registry,
                                bpm,
                            ));
                        } else {
                            transitions.extend(self.live_workspace.release_all(
                                &timing,
                                now,
                                &ee.registry,
                                bpm,
                            ));
                        }
                    }
                    self.apply_transitions(transitions, now, current_beat);
                }
                SystemCommand::SaveProgrammer { name, id } => {
                    let mut store = self.cue_store.write().unwrap();
                    let new_id = if let Some(i) = id {
                        if store.cues.contains_key(&i) {
                            log::warn!("Cue ID {} already exists, cannot overwrite.", i);
                            continue;
                        }
                        i
                    } else {
                        let mut max = 0;
                        for key in store.cues.keys() {
                            if let Some(rest) = key.strip_prefix('q') {
                                if let Ok(num) = rest.parse::<u32>() {
                                    if num > max {
                                        max = num;
                                    }
                                }
                            }
                        }
                        format!("q{}", max + 1)
                    };

                    let mut new_cue = Cue::new(&name, self.programmer.commands.clone());
                    new_cue.commands = self.programmer.raw_commands.clone();
                    store.cues.insert(new_id.clone(), new_cue);
                    store.save_to_file(&self.cues_file);
                    log::info!("Saved as {} [{}]", new_id, name);
                }
                SystemCommand::SwapWorkspaces => {
                    std::mem::swap(&mut self.programmer, &mut self.blind);
                    let pgm_orig = Origin::Cue("pgm".to_string());
                    let mut transitions = {
                        let mut ee = self.effect_engine.write().unwrap();
                        ee.remove_origin(&pgm_orig);
                        self.live_workspace.release_origin(
                            &pgm_orig,
                            None,
                            &TimingSpec::default(),
                            now,
                            &ee.registry,
                            bpm,
                        )
                    };
                    let (act_tr, _) = self.activate_commands(
                        &pgm_orig,
                        255,
                        &self.programmer.commands.clone(),
                        &TimingSpec::default(),
                        false,
                        now,
                        current_beat,
                        bpm,
                    );
                    transitions.extend(act_tr);
                    self.apply_transitions(transitions, now, current_beat);
                }
                SystemCommand::RemoveCue {
                    workspace,
                    cue: cue_id,
                    timing,
                } => {
                    let resolved_id = self.resolve_cue_id(&cue_id);
                    if workspace == "pgm" {
                        self.programmer.remove_origin(&resolved_id);
                        let pgm_orig = Origin::Cue("pgm".to_string());
                        let removed_params = self.pgm_cue_params.remove(&resolved_id);
                        // Recompute which params are still provided by remaining programmer commands
                        let still_covered = self.collect_covered_params(&self.programmer.commands);
                        let to_release: HashSet<ParamId> = removed_params
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|pid| !still_covered.contains(pid))
                            .collect();
                        if !to_release.is_empty() {
                            let transitions = {
                                let ee = self.effect_engine.read().unwrap();
                                self.live_workspace.release_origin(
                                    &pgm_orig,
                                    Some(&to_release),
                                    &timing,
                                    now,
                                    &ee.registry,
                                    bpm,
                                )
                            };
                            self.apply_transitions(transitions, now, current_beat);
                        }
                    } else if workspace == "blind" {
                        self.blind.remove_origin(&resolved_id);
                    } else {
                        let origin = Origin::Cue(resolved_id);
                        let transitions = {
                            let mut ee = self.effect_engine.write().unwrap();
                            ee.remove_origin(&origin);
                            self.live_workspace.release_origin(
                                &origin,
                                None,
                                &timing,
                                now,
                                &ee.registry,
                                bpm,
                            )
                        };
                        self.apply_transitions(transitions, now, current_beat);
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
                            let (transitions, _) = self.activate_commands(
                                &blind_orig,
                                255,
                                &cmds,
                                &cli_timing,
                                false,
                                now,
                                current_beat,
                                bpm,
                            );
                            self.apply_transitions(transitions, now, current_beat);
                        }
                        CueOrId::Id(id) => {
                            let resolved_id = self.resolve_cue_id(&id);
                            let cue_opt = self
                                .cue_store
                                .read()
                                .unwrap()
                                .cues
                                .get(&resolved_id)
                                .cloned();
                            if let Some(cue) = cue_opt {
                                if workspace == "pgm" {
                                    // Record `IncludeCue` in programmer and incrementally activate ONLY `cue`'s commands
                                    let inc_cmd = TimedCommand::untimed(Command::IncludeCue {
                                        cue: resolved_id.clone(),
                                    });
                                    self.programmer.commands.retain(|x| x != &inc_cmd);
                                    self.programmer.commands.push(inc_cmd);
                                    let raw_str = format!("add {}", resolved_id);
                                    self.programmer.raw_commands.retain(|x| x != &raw_str);
                                    self.programmer.raw_commands.push(raw_str);

                                    let effective_cue_timing =
                                        cue.timing_spec().overridden(&cli_timing);
                                    let pgm_orig = Origin::Cue("pgm".to_string());
                                    let (transitions, touched) = self.activate_commands(
                                        &pgm_orig,
                                        255,
                                        &cue.parsed_commands,
                                        &effective_cue_timing,
                                        cue.override_times,
                                        now,
                                        current_beat,
                                        bpm,
                                    );
                                    self.pgm_cue_params.insert(resolved_id, touched);
                                    self.apply_transitions(transitions, now, current_beat);
                                } else if workspace == "blind" {
                                    let inc_cmd = TimedCommand::untimed(Command::IncludeCue {
                                        cue: resolved_id.clone(),
                                    });
                                    self.blind.commands.retain(|x| x != &inc_cmd);
                                    self.blind.commands.push(inc_cmd);
                                } else {
                                    // Live activation: use Cue ID as Origin so `stop qN` always matches (#4)
                                    let origin = match &playback {
                                        Some(pb) => Origin::Playback(pb.clone()),
                                        None => Origin::Cue(resolved_id),
                                    };
                                    // D2: CLI timing overrides persisted cue timing for this run, then respects `cue.override_times`
                                    let effective_cue_timing =
                                        cue.timing_spec().overridden(&cli_timing);
                                    let (transitions, _) = self.activate_commands(
                                        &origin,
                                        cue.priority,
                                        &cue.parsed_commands,
                                        &effective_cue_timing,
                                        cue.override_times,
                                        now,
                                        current_beat,
                                        bpm,
                                    );
                                    self.apply_transitions(transitions, now, current_beat);
                                }
                            }
                        }
                        CueOrId::Cue(cue) => {
                            if workspace == "pgm" {
                                // Incremental Programmer activation: only activate the newly entered commands!
                                for cmd in &cue.parsed_commands {
                                    self.programmer.commands.retain(|x| x != cmd);
                                    self.programmer.commands.push(cmd.clone());
                                }
                                for raw in &cue.commands {
                                    self.programmer.raw_commands.retain(|x| x != raw);
                                    self.programmer.raw_commands.push(raw.clone());
                                }
                                let pgm_orig = Origin::Cue("pgm".to_string());
                                let effective_timing = cue.timing_spec().overridden(&cli_timing);
                                let (transitions, _) = self.activate_commands(
                                    &pgm_orig,
                                    255,
                                    &cue.parsed_commands,
                                    &effective_timing,
                                    cue.override_times,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                                self.apply_transitions(transitions, now, current_beat);
                            } else if workspace == "blind" {
                                for cmd in &cue.parsed_commands {
                                    self.blind.commands.retain(|x| x != cmd);
                                    self.blind.commands.push(cmd.clone());
                                }
                                for raw in &cue.commands {
                                    self.blind.raw_commands.retain(|x| x != raw);
                                    self.blind.raw_commands.push(raw.clone());
                                }
                            } else {
                                let origin = match &playback {
                                    Some(pb) => Origin::Playback(pb.clone()),
                                    None => Origin::Cue(cue.name.clone()),
                                };
                                let effective_timing = cue.timing_spec().overridden(&cli_timing);
                                let (transitions, _) = self.activate_commands(
                                    &origin,
                                    cue.priority,
                                    &cue.parsed_commands,
                                    &effective_timing,
                                    cue.override_times,
                                    now,
                                    current_beat,
                                    bpm,
                                );
                                self.apply_transitions(transitions, now, current_beat);
                            }
                        }
                    }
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
            .cue_store
            .read()
            .unwrap()
            .cues
            .get(&resolved_id)
            .cloned();
        let Some(cue) = cue_opt else {
            return;
        };

        // Combine Cue timing with Step timing according to `step_override_times`:
        let combined_timing = cue
            .timing_spec()
            .apply_outer(&step_trig.step_timing, step_trig.step_override_times);
        let combined_override = cue.override_times || step_trig.step_override_times;

        let (mut transitions, new_params) = self.activate_commands(
            &step_trig.origin,
            cue.priority,
            &cue.parsed_commands,
            &combined_timing,
            combined_override,
            now,
            current_beat,
            bpm,
        );

        // If `release_on_advance` is enabled, release any parameters from the previous step
        // that were NOT touched by the new step, using the previous step's `out` (or cue's `out`).
        if step_trig.release_on_advance && !step_trig.prev_step_params.is_empty() {
            let untouched: HashSet<ParamId> = step_trig
                .prev_step_params
                .difference(&new_params)
                .copied()
                .collect();
            if !untouched.is_empty() {
                let rel_spec = TimingSpec {
                    delay: None,
                    ease_in: None,
                    hold: None,
                    ease_out: step_trig.prev_step_ease_out.clone(),
                };
                let ee = self.effect_engine.read().unwrap();
                transitions.extend(self.live_workspace.release_origin(
                    &step_trig.origin,
                    Some(&untouched),
                    &rel_spec,
                    now,
                    &ee.registry,
                    bpm,
                ));
            }
        }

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

        self.apply_transitions(transitions, now, current_beat);
    }

    fn resolve_cue_id(&self, name_or_id: &str) -> String {
        self.cue_store
            .read()
            .unwrap()
            .resolve_id_by_name(name_or_id)
            .unwrap_or_else(|| name_or_id.to_string())
    }

    /// Flatten `IncludeCue` / `ExcludeCue` and resolve timings from innermost command to outermost cue.
    fn flatten_commands(
        &self,
        commands: &[TimedCommand],
        outer_timing: &TimingSpec,
        outer_override: bool,
    ) -> Vec<(Command, TimingSpec)> {
        let mut flat: Vec<(Command, TimingSpec, Option<String>)> = Vec::new();
        self.flatten_inner(commands, outer_timing, outer_override, None, &mut flat);
        flat.into_iter().map(|(c, t, _)| (c, t)).collect()
    }

    fn flatten_inner(
        &self,
        commands: &[TimedCommand],
        layer_timing: &TimingSpec,
        layer_override: bool,
        source_cue_id: Option<String>,
        out: &mut Vec<(Command, TimingSpec, Option<String>)>,
    ) {
        for tc in commands {
            match &tc.cmd {
                Command::IncludeCue { cue: cue_id } => {
                    let resolved_id = self.resolve_cue_id(cue_id);
                    let cue_opt = self
                        .cue_store
                        .read()
                        .unwrap()
                        .cues
                        .get(&resolved_id)
                        .cloned();
                    if let Some(nested) = cue_opt {
                        // First collect nested cue with its own timing & override flag,
                        // then apply the outer layer's timing according to `layer_override`.
                        let mut nested_out = Vec::new();
                        let nested_timing = nested.timing_spec().apply_outer(&tc.timing, true);
                        self.flatten_inner(
                            &nested.parsed_commands,
                            &nested_timing,
                            nested.override_times,
                            Some(resolved_id),
                            &mut nested_out,
                        );
                        for (c, t, tag) in nested_out {
                            let merged_t = t.apply_outer(layer_timing, layer_override);
                            out.push((c, merged_t, tag));
                        }
                    }
                }
                Command::ExcludeCue { cue: cue_id } => {
                    let resolved_id = self.resolve_cue_id(cue_id);
                    out.retain(|(_, _, tag)| tag.as_deref() != Some(resolved_id.as_str()));
                }
                other => {
                    let eff_timing = tc.timing.apply_outer(layer_timing, layer_override);
                    out.push((other.clone(), eff_timing, source_cue_id.clone()));
                }
            }
        }
    }

    fn collect_covered_params(&self, commands: &[TimedCommand]) -> HashSet<ParamId> {
        let flat = self.flatten_commands(commands, &TimingSpec::default(), false);
        let presets = self.preset_store.read().unwrap();
        let mut covered = HashSet::new();
        for (cmd, _) in flat {
            let (params, targeted_fixtures, raw_params_to_set) = self.resolve_cmd_targets(&cmd);
            match cmd {
                Command::SetLevel { .. }
                | Command::SetColor { .. }
                | Command::SetPosition { .. }
                | Command::SetStrobe { .. } => {
                    for fix in &targeted_fixtures {
                        for (p, _) in fix.handle_command(&cmd, &presets) {
                            if let Some(&pid) = self.ptr_to_param_id.get(&(Arc::as_ptr(&p) as usize))
                            {
                                covered.insert(pid);
                            }
                        }
                    }
                    for p in &raw_params_to_set {
                        if let Some(&pid) = self.ptr_to_param_id.get(&(Arc::as_ptr(p) as usize)) {
                            covered.insert(pid);
                        }
                    }
                }
                Command::StartEffect { .. } => {
                    for p in &params {
                        if let Some(&pid) = self.ptr_to_param_id.get(&(Arc::as_ptr(p) as usize)) {
                            covered.insert(pid);
                        }
                    }
                }
                _ => {}
            }
        }
        covered
    }

    fn resolve_cmd_targets(
        &self,
        cmd: &Command,
    ) -> (
        Vec<Arc<FloatParam>>,
        Vec<Arc<Fixture>>,
        Vec<Arc<FloatParam>>,
    ) {
        let mut params = Vec::new();
        let mut targeted_fixtures = Vec::new();
        let mut raw_params_to_set = Vec::new();

        let target = match cmd {
            Command::SetLevel { target, .. }
            | Command::SetColor { target, .. }
            | Command::SetPosition { target, .. }
            | Command::SetStrobe { target, .. }
            | Command::StartEffect { target, .. }
            | Command::StopEffect { target } => target,
            _ => return (params, targeted_fixtures, raw_params_to_set),
        };

        self.resolve_target_inner(
            target,
            &mut params,
            &mut targeted_fixtures,
            &mut raw_params_to_set,
        );
        (params, targeted_fixtures, raw_params_to_set)
    }

    fn resolve_target_inner(
        &self,
        t: &Target,
        params: &mut Vec<Arc<FloatParam>>,
        targeted_fixtures: &mut Vec<Arc<Fixture>>,
        raw_params_to_set: &mut Vec<Arc<FloatParam>>,
    ) {
        match t {
            Target::Channels(chs) => {
                for ch in &chs.0 {
                    if *ch > 0 && *ch <= 512 {
                        let addr = (*ch - 1) as usize;
                        if let Some(p) = self.channel_to_fixture_param.get(&addr) {
                            raw_params_to_set.push(p.clone());
                            params.push(p.clone());
                        } else {
                            let p = self.raw_channels[addr].clone();
                            raw_params_to_set.push(p.clone());
                            params.push(p.clone());
                        }
                    }
                }
            }
            Target::Fixtures(fxs) => {
                for f in fxs {
                    if let Some(fix) = self.fixtures.get(f) {
                        targeted_fixtures.push(fix.clone());
                        if let Some(p) = fix.parameters.get("Dimmer") {
                            params.push(p.clone());
                        }
                    }
                }
            }
            Target::Groups(groups) => {
                let store = self.group_store.read().unwrap();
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
                        if let Some(fix) = self.fixtures.get(&fx_name) {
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
                    self.resolve_target_inner(
                        inner,
                        params,
                        targeted_fixtures,
                        raw_params_to_set,
                    );
                }
            }
            Target::WithParameters(inner, p_names) => {
                let mut temp_fixtures = Vec::new();
                let mut temp_raw_params = Vec::new();
                let mut temp_params = Vec::new();
                self.resolve_target_inner(
                    inner,
                    &mut temp_params,
                    &mut temp_fixtures,
                    &mut temp_raw_params,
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

    fn is_dimmer_param(&self, p: &Arc<FloatParam>) -> bool {
        self.fixtures.values().any(|fix| {
            fix.parameters
                .get("Dimmer")
                .map_or(false, |dim_p| Arc::ptr_eq(dim_p, p))
        })
    }

    fn activate_commands(
        &mut self,
        origin: &Origin,
        priority: u8,
        commands: &[TimedCommand],
        outer_timing: &TimingSpec,
        outer_override: bool,
        now: Instant,
        current_beat: f32,
        bpm: f32,
    ) -> (Vec<Transition>, HashSet<ParamId>) {
        let flat = self.flatten_commands(commands, outer_timing, outer_override);
        let presets = self.preset_store.read().unwrap().clone();

        let mut transitions = Vec::new();
        let mut touched_params = HashSet::new();

        for (cmd, timing_spec) in flat {
            let env = timing_spec.resolve(self.default_easing);
            let (params, targeted_fixtures, raw_params_to_set) = self.resolve_cmd_targets(&cmd);

            match cmd {
                Command::SetLevel { ref value, .. } => {
                    let level = match value {
                        Value::Numeric(n) => *n,
                        Value::Semantic(_) => 255.0,
                    };
                    let mut param_values: Vec<(Arc<FloatParam>, f32)> = Vec::new();
                    for fix in &targeted_fixtures {
                        param_values.extend(fix.handle_command(&cmd, &presets));
                    }
                    for p in &raw_params_to_set {
                        param_values.push((p.clone(), level));
                    }

                    let mut ee = self.effect_engine.write().unwrap();
                    for (p, val) in param_values {
                        let p_addr = Arc::as_ptr(&p) as usize;
                        if let Some(&pid) = self.ptr_to_param_id.get(&p_addr) {
                            ee.clear_effects_for_origin(pid, origin);

                            if self.is_dimmer_param(&p) {
                                if let Origin::Playback(pb_name) = origin {
                                    if let Some(source_pid) = ee.registry.lookup(pb_name) {
                                        ee.add_effect_at(
                                            pid,
                                            EffectFn::Follow {
                                                source: source_pid,
                                                delay: EffectDuration::zero(),
                                                offset: 0.0,
                                                scale: Some(1.0 / 255.0),
                                            },
                                            MathOp::Multiply,
                                            0.0,
                                            origin.clone(),
                                            current_beat,
                                            false,
                                            now,
                                        );
                                    }
                                }
                            }

                            touched_params.insert(pid);
                            if let Some(tr) = self.live_workspace.activate(
                                pid,
                                &p,
                                origin.clone(),
                                priority,
                                val,
                                env.clone(),
                                now,
                                &ee.registry,
                                bpm,
                            ) {
                                transitions.push(tr);
                            }
                        }
                    }
                }
                Command::SetColor { .. } | Command::SetPosition { .. } | Command::SetStrobe { .. } => {
                    let mut param_values: Vec<(Arc<FloatParam>, f32)> = Vec::new();
                    for fix in &targeted_fixtures {
                        param_values.extend(fix.handle_command(&cmd, &presets));
                    }

                    let mut ee = self.effect_engine.write().unwrap();
                    for (p, val) in param_values {
                        let p_addr = Arc::as_ptr(&p) as usize;
                        if let Some(&pid) = self.ptr_to_param_id.get(&p_addr) {
                            ee.clear_effects_for_origin(pid, origin);
                            touched_params.insert(pid);
                            if let Some(tr) = self.live_workspace.activate(
                                pid,
                                &p,
                                origin.clone(),
                                priority,
                                val,
                                env.clone(),
                                now,
                                &ee.registry,
                                bpm,
                            ) {
                                transitions.push(tr);
                            }
                        }
                    }
                }
                Command::StartEffect { spec, .. } => {
                    let mut ee = self.effect_engine.write().unwrap();

                    let mut sub_param_ids = Vec::new();
                    for sub in &spec.sub_effects {
                        let param_name = format!("_fx_sub_{}", sub_param_ids.len());
                        let sub_param = Arc::new(FloatParam::new(0.0));
                        let sub_pid = ee.registry.register(
                            param_name,
                            sub_param,
                            crate::engine::fx::ParamCategory::Effect,
                        );
                        ee.add_effect_at(
                            sub_pid,
                            sub.effect.clone(),
                            sub.op,
                            0.0,
                            origin.clone(),
                            current_beat,
                            true,
                            now,
                        );
                        sub_param_ids.push(sub_pid);
                    }

                    let mut root_effect = spec.effect.clone();
                    resolve_sub_effects(&mut root_effect, &sub_param_ids);

                    let offset_step = if spec.width == 0.0 || (spec.width == 100.0 && params.len() <= 1) {
                        0.0
                    } else {
                        let elements_per_cycle = (spec.width / 100.0) * params.len() as f32;
                        if elements_per_cycle > 0.0 {
                            1.0 / elements_per_cycle
                        } else {
                            0.0
                        }
                    };

                    for (i, param) in params.iter().enumerate() {
                        let p_addr = Arc::as_ptr(param) as usize;
                        if let Some(&pid) = self.ptr_to_param_id.get(&p_addr) {
                            touched_params.insert(pid);
                            let phase_offset = offset_step * i as f32;
                            ee.add_effect_at(
                                pid,
                                root_effect.clone(),
                                spec.op,
                                phase_offset,
                                origin.clone(),
                                current_beat,
                                true,
                                now,
                            );
                        }
                    }
                }
                Command::StopEffect { .. } => {
                    self.effect_engine.write().unwrap().remove_origin(origin);
                }
                _ => {}
            }
        }

        // Deduplicate transitions by `pid` (keeping the latest transition emitted for each parameter)
        let mut dedup: Vec<Transition> = Vec::new();
        for tr in transitions {
            if let Some(existing) = dedup.iter_mut().find(|e| e.pid == tr.pid) {
                let first_from = existing.from;
                *existing = tr;
                existing.from = first_from;
            } else {
                dedup.push(tr);
            }
        }

        (dedup, touched_params)
    }

    fn apply_transitions(&mut self, transitions: Vec<Transition>, now: Instant, current_beat: f32) {
        if transitions.is_empty() {
            return;
        }
        let mut ee = self.effect_engine.write().unwrap();
        for tr in transitions {
            if tr.duration.is_zero() || tr.easing == Easing::Step {
                ee.clear_eases_for(tr.pid);
            } else {
                ee.add_effect_at(
                    tr.pid,
                    EffectFn::Ease {
                        from_val: Some(tr.from),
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
            }
        }
    }
}

pub fn resolve_sub_effects(effect: &mut EffectFn, sub_param_ids: &[ParamId]) {
    match effect {
        EffectFn::Cycle {
            min, max, duration, ..
        }
        | EffectFn::Random {
            min, max, duration, ..
        } => {
            resolve_param_ref(min, sub_param_ids);
            resolve_param_ref(max, sub_param_ids);
            resolve_duration_ref(duration, sub_param_ids);
        }
        EffectFn::Follow { delay, .. } => {
            resolve_duration_ref(delay, sub_param_ids);
        }
        EffectFn::Ease { duration, .. } => {
            resolve_duration_ref(duration, sub_param_ids);
        }
        EffectFn::Static { .. } => {}
    }
}

fn resolve_param_ref(param: &mut ParamRef, sub_param_ids: &[ParamId]) {
    if let ParamRef::SubEffect(idx) = param {
        *param = ParamRef::Param(sub_param_ids[*idx]);
    }
}

fn resolve_duration_ref(dur: &mut EffectDuration, sub_param_ids: &[ParamId]) {
    match dur {
        EffectDuration::Seconds(p) | EffectDuration::Beats(p) => {
            resolve_param_ref(p, sub_param_ids);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fx::ParamCategory;
    use crate::engine::profile::{OflChannel, OflMode, OflProfile};
    use crate::input::parser::parse_command_line;
    use crate::store::cue_list_store::{CueList, CueListStep, CueListStepConfig};
    use std::time::Duration;

    struct TestRig {
        proc: CommandProcessor,
        t0: Instant,
        now: Instant,
        beat: f32,
        bpm: f32,
    }

    impl TestRig {
        fn new() -> Self {
            let t0 = Instant::now();
            let mut ee = EffectEngine::new_at(t0);
            let mut ptr_to_param_id = HashMap::new();
            let mut fixtures = HashMap::new();

            // Create a virtual-dimmer RGB fixture F1 at address 1..=3
            let mut avail = HashMap::new();
            avail.insert(
                "Red".to_string(),
                OflChannel {
                    channel_type: "Single Color".to_string(),
                    color: Some("Red".to_string()),
                },
            );
            avail.insert(
                "Green".to_string(),
                OflChannel {
                    channel_type: "Single Color".to_string(),
                    color: Some("Green".to_string()),
                },
            );
            avail.insert(
                "Blue".to_string(),
                OflChannel {
                    channel_type: "Single Color".to_string(),
                    color: Some("Blue".to_string()),
                },
            );
            let profile = Arc::new(OflProfile {
                name: "TestRGB".to_string(),
                available_channels: avail,
                modes: vec![OflMode {
                    name: "3ch".to_string(),
                    channels: vec!["Red".to_string(), "Green".to_string(), "Blue".to_string()],
                }],
            });

            let f1 = Arc::new(Fixture::new("F1", 101, profile, 0));
            for (p_name, param) in &f1.parameters {
                let pid = ee.registry.register(
                    format!("F1.{}", p_name),
                    param.clone(),
                    ParamCategory::Fixture,
                );
                ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
            }
            fixtures.insert("F1".to_string(), f1);

            let mut raw_channels = Vec::with_capacity(512);
            for i in 0..512 {
                let rc = Arc::new(FloatParam::new_with_time(0.0, 0));
                let pid = ee.registry.register(
                    format!("ch.{}", i + 1),
                    rc.clone(),
                    ParamCategory::Channel,
                );
                ptr_to_param_id.insert(Arc::as_ptr(&rc) as usize, pid);
                raw_channels.push(rc);
            }

            // Register PB1 for playback fader tests
            let pb1_param = Arc::new(FloatParam::new(255.0));
            let pb1_pid = ee
                .registry
                .register("PB1".to_string(), pb1_param.clone(), ParamCategory::Input);
            ptr_to_param_id.insert(Arc::as_ptr(&pb1_param) as usize, pb1_pid);

            let fixtures = Arc::new(fixtures);
            let raw_channels = Arc::new(raw_channels);
            let ptr_to_param_id = Arc::new(ptr_to_param_id);
            let channel_to_fixture_param = Arc::new(HashMap::new());
            let effect_engine = Arc::new(RwLock::new(ee));
            let cue_store = Arc::new(RwLock::new(CueStore::new()));
            let cue_list_store = Arc::new(RwLock::new(CueListStore::default()));
            let preset_store = Arc::new(RwLock::new(PresetStore::new()));
            let group_store = Arc::new(RwLock::new(GroupStore::default()));

            let proc = CommandProcessor::new(
                fixtures,
                raw_channels,
                ptr_to_param_id,
                channel_to_fixture_param,
                effect_engine,
                cue_store,
                cue_list_store,
                preset_store,
                group_store,
                String::new(),
                Easing::Linear,
            );

            Self {
                proc,
                t0,
                now: t0,
                beat: 0.0,
                bpm: 120.0,
            }
        }

        fn exec(&mut self, line: &str) {
            {
                let mut state = crate::input::parser::PARSER_STATE.lock().unwrap();
                state.cue_store = Some(self.proc.cue_store.clone());
                state.group_store = Some(self.proc.group_store.clone());
            }
            let cmds = parse_command_line(line)
                .unwrap_or_else(|e| panic!("Parse error for `{}`: {}", line, e))
                .unwrap_or_default();
            self.proc.handle(cmds, self.now, self.beat, self.bpm);
        }

        /// Step simulation forward to `secs_from_t0` in 50ms increments so both `EffectEngine` and `CommandProcessor` advance smoothly.
        fn step_to(&mut self, secs_from_t0: f32) {
            let target = self.t0 + Duration::from_secs_f32(secs_from_t0);
            while self.now < target {
                let next = (self.now + Duration::from_millis(50)).min(target);
                let dt = next.duration_since(self.now).as_secs_f32();
                self.now = next;
                self.beat += dt * (self.bpm / 60.0);
                // Tick EffectEngine up to `self.now` first so existing eases are at `self.now`
                self.proc
                    .effect_engine
                    .write()
                    .unwrap()
                    .tick_at(self.now, self.beat, self.bpm);
                // Then advance any deadlines due at `self.now`
                self.proc.advance(self.now, self.beat, self.bpm);
            }
        }

        fn ch(&self, ch_1_based: usize) -> f32 {
            self.proc.raw_channels[ch_1_based - 1].load()
        }

        fn ch_base(&self, ch_1_based: usize) -> f32 {
            self.proc.raw_channels[ch_1_based - 1].load_base()
        }

        fn f1_param(&self, name: &str) -> f32 {
            self.proc.fixtures["F1"].parameters[name].load()
        }

        fn add_cue(&mut self, id: &str, mut cue: Cue) {
            cue.parse_raw_commands();
            self.proc
                .cue_store
                .write()
                .unwrap()
                .cues
                .insert(id.to_string(), cue);
        }
    }

    #[test]
    fn test_l1_to_l4_basic_envelopes() {
        // L1: 1@100/2s -> base=100 at t=0; out 0 -> 50 (t=1) -> 100 (t=2)
        let mut rig = TestRig::new();
        rig.exec("1@100/2s");
        assert!((rig.ch_base(1) - 100.0).abs() < 1e-2);
        rig.step_to(1.0);
        assert!((rig.ch(1) - 50.0).abs() < 1.0, "L1 t=1 got {}", rig.ch(1));
        rig.step_to(2.0);
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);

        // L2: 1@100//2s//4s, clear at t=5 -> t=5:100, t=7:50, t=9:0
        let mut rig = TestRig::new();
        rig.exec("1@100//2s//4s");
        rig.step_to(5.0);
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        rig.exec("clear");
        rig.step_to(7.0);
        assert!((rig.ch(1) - 50.0).abs() < 1.0, "L2 t=7 got {}", rig.ch(1));
        rig.step_to(9.0);
        assert!((rig.ch(1) - 0.0).abs() < 1e-2);

        // L3: 1@100///1s/4s -> t=0:100, t=1:100, t=3:50, t=5:0
        let mut rig = TestRig::new();
        rig.exec("1@100///1s/4s");
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        rig.step_to(1.0);
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        rig.step_to(3.0);
        assert!((rig.ch(1) - 50.0).abs() < 1.0, "L3 t=3 got {}", rig.ch(1));
        rig.step_to(5.0);
        assert!((rig.ch(1) - 0.0).abs() < 1e-2);

        // L4: 1@100/1s/2s -> delay 1s, ease in 2s -> t=0.5:0, t=2:50, t=3:100
        let mut rig = TestRig::new();
        rig.exec("1@100/1s/2s");
        rig.step_to(0.5);
        assert!((rig.ch(1) - 0.0).abs() < 1e-2);
        rig.step_to(2.0);
        assert!((rig.ch(1) - 50.0).abs() < 1.0, "L4 t=2 got {}", rig.ch(1));
        rig.step_to(3.0);
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    }

    #[test]
    fn test_l5_to_l10_priority_and_interruption() {
        // L5: low cue (prio 40) 1@50; high cue (60) 1@100//2s//2s; release high at t=3 -> eases to 50
        let mut rig = TestRig::new();
        let mut q_low = Cue::new("low", vec![]);
        q_low.priority = 40;
        q_low.commands = vec!["1@50".into()];
        rig.add_cue("qlow", q_low);

        let mut q_high = Cue::new("high", vec![]);
        q_high.priority = 60;
        q_high.commands = vec!["1@100//2s//2s".into()];
        rig.add_cue("qhigh", q_high);

        rig.exec("go qlow");
        assert!((rig.ch(1) - 50.0).abs() < 1e-2);
        rig.exec("go qhigh");
        rig.step_to(2.0);
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        rig.step_to(3.0);
        rig.exec("stop qhigh");
        rig.step_to(4.0);
        assert!((rig.ch(1) - 75.0).abs() < 1.0, "L5 t=4 got {}", rig.ch(1));
        rig.step_to(5.0);
        assert!((rig.ch(1) - 50.0).abs() < 1e-2);

        // L6: q1 1@100//0//4s; q2 same prio 1@20/2s at t=1; release q1 at t=2 -> silent release
        let mut rig = TestRig::new();
        let mut q1 = Cue::new("q1", vec![]);
        q1.commands = vec!["1@100//0//4s".into()];
        rig.add_cue("q1", q1);
        let mut q2 = Cue::new("q2", vec![]);
        q2.commands = vec!["1@20/2s".into()];
        rig.add_cue("q2", q2);

        rig.exec("go q1");
        rig.step_to(1.0);
        rig.exec("go q2");
        rig.step_to(2.0);
        // Halfway through q2's 2s ease from 100 -> 20 is 60
        assert!((rig.ch(1) - 60.0).abs() < 1.5, "L6 t=2 got {}", rig.ch(1));
        rig.exec("stop q1"); // silent, should not disturb q2's ease
        rig.step_to(3.0);
        assert!((rig.ch(1) - 20.0).abs() < 1e-2);

        // L7: q1 1@100; q2 same prio 1@20 at t=1; stop q2 at t=2 -> snaps back to q1 (100)
        let mut rig = TestRig::new();
        let mut q1 = Cue::new("q1", vec![]);
        q1.commands = vec!["1@100".into()];
        rig.add_cue("q1", q1);
        let mut q2 = Cue::new("q2", vec![]);
        q2.commands = vec!["1@20".into()];
        rig.add_cue("q2", q2);
        rig.exec("go q1");
        rig.step_to(1.0);
        rig.exec("go q2");
        assert!((rig.ch(1) - 20.0).abs() < 1e-2);
        rig.step_to(2.0);
        rig.exec("stop q2");
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);

        // L8: high (60) 1@100 active; low (40) 1@50///2s/0 -> low self-releases in background at t=2
        let mut rig = TestRig::new();
        let mut q_high = Cue::new("high", vec![]);
        q_high.priority = 60;
        q_high.commands = vec!["1@100".into()];
        rig.add_cue("qhigh", q_high);
        let mut q_low = Cue::new("low", vec![]);
        q_low.priority = 40;
        q_low.commands = vec!["1@50///2s/0".into()];
        rig.add_cue("qlow", q_low);

        rig.exec("go qhigh");
        rig.exec("go qlow");
        rig.step_to(3.0);
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        rig.exec("stop qhigh");
        assert!((rig.ch(1) - 0.0).abs() < 1e-2, "qlow should have expired at t=2s");

        // L9: Early release mid-ease-in: 1@100//4s//2s, clear at t=2 (output=50) -> 50 to 0 over 2s
        let mut rig = TestRig::new();
        rig.exec("1@100//4s//2s");
        rig.step_to(2.0);
        assert!((rig.ch(1) - 50.0).abs() < 1.0);
        rig.exec("clear");
        rig.step_to(3.0);
        assert!((rig.ch(1) - 25.0).abs() < 1.0, "L9 t=3 got {}", rig.ch(1));
        rig.step_to(4.0);
        assert!((rig.ch(1) - 0.0).abs() < 1e-2);

        // L10: Re-activation mid-release: 1@100//0//4s, clear at t=0, 1@80/1s at t=2 (out=50) -> 50 to 80 over 1s
        let mut rig = TestRig::new();
        rig.exec("1@100//0//4s");
        rig.exec("clear");
        rig.step_to(2.0);
        assert!((rig.ch(1) - 50.0).abs() < 1.0);
        rig.exec("1@80/1s");
        rig.step_to(2.5);
        assert!((rig.ch(1) - 65.0).abs() < 1.5, "L10 t=2.5 got {}", rig.ch(1));
        rig.step_to(3.0);
        assert!((rig.ch(1) - 80.0).abs() < 1e-2);
    }

    #[test]
    fn test_l11_to_l14_non_easeable_defaults_and_incremental_pgm() {
        // L11: f1@red/2s/3s/4s/5s -> Green & Blue default to 255 on virtual-dimmer fixture.
        // Delay 2s -> stays 255 until t=2s. At t=2s snaps to Red (Green=0, Blue=0).
        // Holds through ease_in (3s) + hold (4s) = until t=9s. At t=9s snaps back to default (255).
        let mut rig = TestRig::new();
        assert!((rig.f1_param("Green") - 255.0).abs() < 1e-2);
        rig.exec("f1@red/2s/3s/4s/5s");
        rig.step_to(1.5);
        assert!((rig.f1_param("Green") - 255.0).abs() < 1e-2, "Should still be delayed at t=1.5s");
        rig.step_to(2.1);
        assert!((rig.f1_param("Green") - 0.0).abs() < 1e-2, "Should snap to Red at t=2s");
        rig.step_to(8.5);
        assert!((rig.f1_param("Green") - 0.0).abs() < 1e-2, "Should hold through in(3s)+hold(4s)");
        rig.step_to(9.1);
        assert!((rig.f1_param("Green") - 255.0).abs() < 1e-2, "Should snap out at t=9s");

        // L12: clear all restores defaults (including virtual-dimmer Red=255)
        let mut rig = TestRig::new();
        rig.exec("f1@blue");
        assert!((rig.f1_param("Red") - 0.0).abs() < 1e-2);
        rig.exec("clear all");
        assert!((rig.f1_param("Red") - 255.0).abs() < 1e-2);

        // L13: incremental programmer: 1@100///5s/2s at t=0, then 2@50 at t=2 -> ch 1 still starts releasing at t=5
        let mut rig = TestRig::new();
        rig.exec("1@100///5s/2s");
        rig.step_to(2.0);
        rig.exec("2@50");
        rig.step_to(6.0); // 1s into ch 1's 2s ease-out
        assert!((rig.ch(1) - 50.0).abs() < 1.5, "L13 ch1 at t=6s got {}", rig.ch(1));
        assert!((rig.ch(2) - 50.0).abs() < 1e-2);
    }

    #[test]
    fn test_c1_to_c5_cue_timing_precedence_and_d2() {
        let mut rig = TestRig::new();
        // qA {in: 3s, override_times: false} with `1@100`, `2@100/1s`, `3@100/0`
        let mut qa = Cue::new("qA", vec![]);
        qa.ease_in = Some(EffectDuration::seconds(3.0));
        qa.override_times = false;
        qa.commands = vec!["1@100".into(), "2@100/1s".into(), "3@100/0".into()];
        rig.add_cue("qa", qa);

        // C1: go qa -> ch1 eases over 3s, ch2 over 1s, ch3 snaps (0s)
        rig.exec("go qa");
        assert!((rig.ch(3) - 100.0).abs() < 1e-2, "ch3 has explicit /0 so it snaps");
        rig.step_to(0.5);
        assert!((rig.ch(2) - 50.0).abs() < 1.5, "ch2 eases over 1s");
        rig.step_to(1.5);
        assert!((rig.ch(1) - 50.0).abs() < 1.5, "ch1 eases over 3s");

        // C3a & C3c (D2): go qa/5s with override_times=false ->
        // CLI `/5s` overrides qa's persisted 3s for this execution, respecting `override_times=false`:
        // ch1 (unspecified) eases over 5s; ch2 (1s) eases over 1s; ch3 (/0) snaps!
        let mut rig = TestRig::new();
        let mut qa = Cue::new("qA", vec![]);
        qa.ease_in = Some(EffectDuration::seconds(3.0));
        qa.override_times = false;
        qa.commands = vec!["1@100".into(), "2@100/1s".into(), "3@100/0".into()];
        rig.add_cue("qa", qa);

        rig.exec("go qa/5s");
        assert!((rig.ch(3) - 100.0).abs() < 1e-2, "1@100/0 is not overridden when override_times=false");
        rig.step_to(0.5);
        assert!((rig.ch(2) - 50.0).abs() < 1.5, "2@100/1s keeps 1s when override_times=false");
        rig.step_to(2.5);
        assert!((rig.ch(1) - 50.0).abs() < 1.5, "1@100 uses 5s from go qa/5s");

        // C2 & C3b: when override_times=true, go qa/5s overrides ALL commands to 5s
        let mut rig = TestRig::new();
        let mut qa = Cue::new("qA", vec![]);
        qa.ease_in = Some(EffectDuration::seconds(3.0));
        qa.override_times = true;
        qa.commands = vec!["1@100".into(), "2@100/1s".into()];
        rig.add_cue("qa", qa);

        rig.exec("go qa/5s");
        rig.step_to(2.5);
        assert!((rig.ch(1) - 50.0).abs() < 1.5);
        assert!((rig.ch(2) - 50.0).abs() < 1.5);
    }

    #[test]
    fn test_s1_to_s8_cue_lists() {
        let mut rig = TestRig::new();
        let mut qx = Cue::new("qX", vec![]);
        qx.commands = vec!["1@100".into(), "2@100".into()];
        rig.add_cue("qx", qx);

        let mut qy = Cue::new("qY", vec![]);
        qy.commands = vec!["1@50".into()];
        rig.add_cue("qy", qy);

        // S1: release_on_advance = true, step 1 out=2s, step 2 in=1s
        rig.proc.cue_list_store.write().unwrap().lists.insert(
            "s1".to_string(),
            CueList {
                name: "S1".to_string(),
                release_on_advance: true,
                loop_list: true,
                cues: vec![
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: None,
                        hold: None,
                        ease_out: Some(EffectDuration::seconds(2.0)),
                        override_times: false,
                        cue: "qx".to_string(),
                    }),
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: Some(EffectDuration::seconds(1.0)),
                        hold: None,
                        ease_out: Some(EffectDuration::seconds(2.0)),
                        override_times: false,
                        cue: "qy".to_string(),
                    }),
                ],
            },
        );

        rig.exec("go s1");
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        assert!((rig.ch(2) - 100.0).abs() < 1e-2);

        // S8 (D4): `go s1` while running acts as `next s1`
        rig.exec("go s1");
        rig.step_to(0.5);
        // ch 1 crossfades 100 -> 50 over 1s (at t=0.5 -> 75)
        assert!((rig.ch(1) - 75.0).abs() < 1.5, "S1 ch1 at t=0.5 got {}", rig.ch(1));
        // ch 2 eases out 100 -> 0 over 2s (at t=0.5 -> 75)
        assert!((rig.ch(2) - 75.0).abs() < 1.5, "S1 ch2 at t=0.5 got {}", rig.ch(2));
        rig.step_to(1.0);
        assert!((rig.ch(1) - 50.0).abs() < 1e-2);
        assert!((rig.ch(2) - 50.0).abs() < 1.5);
        rig.step_to(2.0);
        assert!((rig.ch(2) - 0.0).abs() < 1e-2);

        // S3: stop s1/2s eases remaining active channels to 0 over 2s
        rig.exec("stop s1/2s");
        rig.step_to(3.0);
        assert!((rig.ch(1) - 25.0).abs() < 1.5);
        rig.step_to(4.0);
        assert!((rig.ch(1) - 0.0).abs() < 1e-2);

        // S2: release_on_advance = false (tracking mode) -> ch 2 stays at 100 when advancing to step 2
        rig.proc
            .cue_list_store
            .write()
            .unwrap()
            .lists
            .get_mut("s1")
            .unwrap()
            .release_on_advance = false;
        rig.exec("go s1");
        rig.exec("next s1");
        rig.step_to(6.0);
        assert!((rig.ch(1) - 50.0).abs() < 1e-2);
        assert!((rig.ch(2) - 100.0).abs() < 1e-2, "Tracking mode should keep ch 2 at 100");
        rig.exec("stop s1");

        // S7: prev s1 from step 2 reactivates step 1 and releases step 2's untouched params
        rig.proc
            .cue_list_store
            .write()
            .unwrap()
            .lists
            .get_mut("s1")
            .unwrap()
            .release_on_advance = true;
        rig.exec("go s1");
        rig.exec("next s1");
        rig.step_to(8.0);
        assert!((rig.ch(1) - 50.0).abs() < 1e-2);
        assert!((rig.ch(2) - 0.0).abs() < 1e-2);
        rig.exec("prev s1");
        assert!((rig.ch(1) - 100.0).abs() < 1e-2);
        assert!((rig.ch(2) - 100.0).abs() < 1e-2);
        rig.exec("stop s1");
    }

    #[test]
    fn test_s4_s6_s9_beat_hold_loop_and_playback_fader_master() {
        let mut rig = TestRig::new();
        let mut q1 = Cue::new("q1", vec![]);
        q1.commands = vec!["f1@200/2s".into()];
        rig.add_cue("q1", q1);

        let mut q2 = Cue::new("q2", vec![]);
        q2.commands = vec!["f1@100".into()];
        rig.add_cue("q2", q2);

        // S4 & S6: step 1 has hold: 4b (at 120 BPM = 2s), loop_list: false
        rig.proc.cue_list_store.write().unwrap().lists.insert(
            "s_auto".to_string(),
            CueList {
                name: "Auto".to_string(),
                release_on_advance: true,
                loop_list: false,
                cues: vec![
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: None,
                        hold: Some(EffectDuration::beats(4.0)),
                        ease_out: None,
                        override_times: false,
                        cue: "q1".to_string(),
                    }),
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: None,
                        hold: None,
                        ease_out: None,
                        override_times: false,
                        cue: "q2".to_string(),
                    }),
                ],
            },
        );

        // S9: Set PB1 fader to 50% (127.5) and start `s_auto` under Origin::Playback("PB1")
        let pb1_pid = rig.proc.effect_engine.read().unwrap().registry.lookup("PB1").unwrap();
        rig.proc
            .effect_engine
            .read()
            .unwrap()
            .registry
            .get_param(pb1_pid)
            .unwrap()
            .store(127.5);

        rig.proc.handle(
            vec![SystemCommand::StartCueList {
                list: "s_auto".to_string(),
                playback: Some("PB1".to_string()),
                timing: TimingSpec::default(),
            }],
            rig.now,
            rig.beat,
            rig.bpm,
        );

        // At t=1.0s, F1.Dimmer is halfway through 0 -> 200 (100), scaled by PB1 (0.5) => ~50.0
        rig.step_to(1.0);
        assert!(
            (rig.f1_param("Dimmer") - 50.0).abs() < 2.0,
            "S9 eased dimmer scaled by PB1 at t=1s should be ~50, got {}",
            rig.f1_param("Dimmer")
        );

        // At t=2.0s (4 beats at 120 BPM), step 1 hold expires and auto-advances to step 2 (f1@100 * 0.5 = 50)
        rig.step_to(2.05);
        assert_eq!(rig.proc.playback_manager.active_lists["s_auto"].step_index, 1);
        assert!((rig.f1_param("Dimmer") - 50.0).abs() < 1.0);

        // S6: `next s_auto` on the last step when `loop_list == false` stays on step 1
        rig.exec("next s_auto");
        assert_eq!(rig.proc.playback_manager.active_lists["s_auto"].step_index, 1);
    }

    #[test]
    fn test_c4_to_c6_nested_cue_precedence_and_legacy_json() {
        let mut rig = TestRig::new();
        // qA {in: 3s, override_times: false} has `1@100` and `2@100/1s`
        let mut qa = Cue::new("qA", vec![]);
        qa.ease_in = Some(EffectDuration::seconds(3.0));
        qa.override_times = false;
        qa.commands = vec!["1@100".into(), "2@100/1s".into()];
        rig.add_cue("qa", qa);

        // C4: qOuter {in: 2s, override_times: false} contains `add qa` and `3@100`
        let mut qouter = Cue::new("qOuter", vec![]);
        qouter.ease_in = Some(EffectDuration::seconds(2.0));
        qouter.override_times = false;
        qouter.commands = vec!["add qa".into(), "3@100".into()];
        rig.add_cue("qouter", qouter);

        rig.exec("go qouter");
        rig.step_to(0.5);
        // ch 2 has 1s (at t=0.5 -> 50)
        assert!((rig.ch(2) - 50.0).abs() < 1.5);
        rig.step_to(1.0);
        // ch 3 uses qOuter's 2s (at t=1.0 -> 50)
        assert!((rig.ch(3) - 50.0).abs() < 1.5);
        rig.step_to(1.5);
        // ch 1 uses nearer layer qA's 3s (at t=1.5 -> 50)
        assert!((rig.ch(1) - 50.0).abs() < 1.5);

        // C6: Cue JSON with `raw_commands` deserializes into `commands`
        let legacy_json = r#"{
            "name": "Legacy",
            "priority": 50,
            "raw_commands": ["1@100/2s"]
        }"#;
        let mut parsed: Cue = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.commands, vec!["1@100/2s".to_string()]);
        parsed.parse_raw_commands();
        assert_eq!(parsed.parsed_commands.len(), 1);
    }
}

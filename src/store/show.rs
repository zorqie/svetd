use std::sync::{Arc, RwLock};

use crate::engine::patch::PatchStore;
use crate::settings::StoreSettings;
use crate::store::cue_list_store::CueListStore;
use crate::store::cue_store::CueStore;
use crate::store::effect_store::EffectStore;
use crate::store::executor_store::ExecutorStore;
use crate::store::group_store::GroupStore;
use crate::store::layout_store::LayoutStore;
use crate::store::playback_store::PlaybackStore;
use crate::store::preset_store::PresetStore;

pub struct Show {
    pub patch: Arc<RwLock<PatchStore>>,
    pub effects: Arc<RwLock<EffectStore>>,
    pub cues: Arc<RwLock<CueStore>>,
    pub cue_lists: Arc<RwLock<CueListStore>>,
    pub presets: Arc<RwLock<PresetStore>>,
    pub groups: Arc<RwLock<GroupStore>>,
    pub layout: Arc<RwLock<LayoutStore>>,
    pub playbacks: Arc<RwLock<PlaybackStore>>,
    pub executors: Arc<RwLock<ExecutorStore>>,
    paths: Option<StoreSettings>,
}

impl Default for Show {
    fn default() -> Self {
        Self {
            patch: Arc::new(RwLock::new(PatchStore::default())),
            effects: Arc::new(RwLock::new(EffectStore::default())),
            cues: Arc::new(RwLock::new(CueStore::new())),
            cue_lists: Arc::new(RwLock::new(CueListStore::default())),
            presets: Arc::new(RwLock::new(PresetStore::new())),
            groups: Arc::new(RwLock::new(GroupStore::default())),
            layout: Arc::new(RwLock::new(LayoutStore::default())),
            playbacks: Arc::new(RwLock::new(PlaybackStore::new())),
            executors: Arc::new(RwLock::new(ExecutorStore::new())),
            paths: None,
        }
    }
}

impl Show {
    pub fn load_from_settings(store: &StoreSettings) -> Self {
        let patch = PatchStore::load_from_file(&store.patch).unwrap_or_else(|| {
            log::warn!("Could not load {}", store.patch);
            PatchStore::default()
        });

        // EffectStore must load before CueStore so cue parsing sees saved effects in PARSER_STATE.
        let effects = EffectStore::load_from_file(&store.effects);
        let cues = CueStore::load_from_file(&store.cues);
        let cue_lists = CueListStore::load_from_file(&store.cue_lists).unwrap_or_default();
        let presets = PresetStore::load_from_file(&store.presets);
        let groups = GroupStore::load_from_file(&store.groups).unwrap_or_default();
        let layout = LayoutStore::load_from_file(&store.layout).unwrap_or_default();
        let playbacks = PlaybackStore::load_from_file(&store.playbacks);
        let executors = ExecutorStore::load_from_file(&store.executors);

        Self {
            patch: Arc::new(RwLock::new(patch)),
            effects: Arc::new(RwLock::new(effects)),
            cues: Arc::new(RwLock::new(cues)),
            cue_lists: Arc::new(RwLock::new(cue_lists)),
            presets: Arc::new(RwLock::new(presets)),
            groups: Arc::new(RwLock::new(groups)),
            layout: Arc::new(RwLock::new(layout)),
            playbacks: Arc::new(RwLock::new(playbacks)),
            executors: Arc::new(RwLock::new(executors)),
            paths: Some(store.clone()),
        }
    }

    pub fn save_cues(&self) {
        if let Some(ref paths) = self.paths {
            self.cues.read().unwrap().save_to_file(&paths.cues);
        }
    }
}

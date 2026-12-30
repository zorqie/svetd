use std::{collections::HashMap, sync::{Arc, RwLock}};
use crate::param::FloatParam;
pub use crate::store::playback_store::PlayCommand;
use crate::store::playback_store::PlaybackStore;

pub type SharedPlaybacks = Arc<RwLock<HashMap<String, Arc<Playback>>>>;

pub fn default_playbacks() -> HashMap<String, Arc<Playback>> {
    let mut m = HashMap::new();
    for p in 1..30 {
        let id = p.to_string();
        let name = format!("PB{p}");
        m.insert(
            id,
            Arc::new(Playback::new(
                name,
                None,
                0.0,
                255.0,
                50,
                Some(PlayCommand::Stop),
                Some(PlayCommand::Go),
                None,
                None,
            )),
        );
    }
    m
}

pub fn hydrate_playbacks(store: &PlaybackStore) -> HashMap<String, Arc<Playback>> {
    let mut map = default_playbacks();
    for (id, config) in &store.playbacks {
        map.insert(
            id.clone(),
            Arc::new(Playback::new(
                config.name.clone(),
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
    map
}

#[derive(Debug)]
pub struct Playback {
    pub name: String,
    pub cue_list: Option<String>,
    pub min: f32,
    pub max: f32,
    pub priority: u8,
    pub fader_param: Arc<FloatParam>,   // Physical fader level (0..100)
    pub value_param: Arc<FloatParam>,   // Mapped output value (min..max)

    pub at_min: Option<PlayCommand>, // what to do when level goes down to zero, usually Stop
    pub above_min: Option<PlayCommand>, // what to do when level goes up above zero, usually Go
    pub at_max: Option<PlayCommand>, // what to do when level goes up to max, usually nothing
    pub below_max: Option<PlayCommand>, // what to do when level goes down below max, usually nothing

    // Tracks the last physical level to detect boundary crossings (0 to >0, >0 to 0)
    last_fader_level: std::sync::atomic::AtomicU32,
    // Flash backup level
    flash_backup: std::sync::atomic::AtomicU32,
}

impl Playback {
    pub fn new(
        name: String,
        cue_list: Option<String>,
        min: f32,
        max: f32,
        priority: u8,
        at_min: Option<PlayCommand>,
        above_min: Option<PlayCommand>,
        at_max: Option<PlayCommand>,
        below_max: Option<PlayCommand>,
    ) -> Self {
        let fader_param = Arc::new(FloatParam::new(0.0));
        let value_param = Arc::new(FloatParam::new(min));
        Self {
            name,
            cue_list,
            min,
            max,
            priority,
            fader_param,
            value_param,
            at_min,
            above_min,
            at_max,
            below_max,
            last_fader_level: std::sync::atomic::AtomicU32::new(0),
            flash_backup: std::sync::atomic::AtomicU32::new(0),
        }
    }

    pub fn set_level(&self, level: f32) -> Option<PlayCommand> {
        self.fader_param.store(level);
        let mapped = self.min + (self.max - self.min) * (level / 100.0);
        self.value_param.store(mapped);

        // Check for boundary crossings to trigger actions (Go/Stop)
        let last_level_bits = self.last_fader_level.swap(level.to_bits(), std::sync::atomic::Ordering::SeqCst);
        let last_level = f32::from_bits(last_level_bits);

        if last_level == 0.0 && level > 0.0 {
            self.above_min.clone()
        } else if last_level > 0.0 && level == 0.0 {
            self.at_min.clone()
        } else {
            None
        }
    }

    pub fn level(&self) -> f32 {
        self.fader_param.load()
    }

    pub fn value(&self) -> f32 {
        self.value_param.load()
    }

    pub fn handle_flash(&self, on: bool) -> Option<PlayCommand> {
        if on {
            let current = self.level();
            self.flash_backup.store(current.to_bits(), std::sync::atomic::Ordering::SeqCst);
            self.set_level(100.0)
        } else {
            let backup_bits = self.flash_backup.load(std::sync::atomic::Ordering::SeqCst);
            let backup = f32::from_bits(backup_bits);
            self.set_level(backup)
        }
    }
}
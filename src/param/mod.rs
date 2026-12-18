#![allow(unused)]
pub mod playback;
pub mod executor;


use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering},
    },
};


pub struct Params {
    map: HashMap<String, Arc<FloatParam>>,
}

impl Params {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
    pub fn create_param(&mut self, name: &str) -> Arc<FloatParam> {
        let param = Arc::new(FloatParam::new(0.));
        self.map.insert(name.to_string(), param.clone());
        param
    }
    pub fn insert(&mut self, name: String, param: FloatParam) {
        self.map.insert(name, Arc::new(param));
    }
    pub fn get(&self, name: String) -> Option<Arc<FloatParam>> {
        self.map.get(&name).cloned()
    }
}

pub static PARAM_MAP: LazyLock<Mutex<Params>> = LazyLock::new(|| Mutex::new(Params::new()));


static NEXT_UPDATE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug)]
pub struct FloatParam {
    base_val: AtomicU32,
    fx_val: AtomicU32,
    has_fx: AtomicBool,
    last_updated: std::sync::atomic::AtomicU64,
}

impl FloatParam {
    pub fn new(value: f32) -> Self {
        Self::new_with_time(value, Self::next_seq())
    }

    pub fn new_with_time(value: f32, time: u64) -> Self {
        let as_u32 = value.to_bits();
        Self {
            base_val: AtomicU32::new(as_u32),
            fx_val: AtomicU32::new(0),
            has_fx: AtomicBool::new(false),
            last_updated: std::sync::atomic::AtomicU64::new(time),
        }
    }

    fn next_seq() -> u64 {
        NEXT_UPDATE_SEQ.fetch_add(1, Ordering::SeqCst)
    }

    pub fn store(&self, value: f32) {
        let as_u32 = value.to_bits();
        self.base_val.store(as_u32, Ordering::SeqCst);
        self.last_updated
            .store(Self::next_seq(), Ordering::SeqCst);
    }

    pub fn store_without_timestamp(&self, value: f32) {
        self.base_val.store(value.to_bits(), Ordering::SeqCst);
    }

    pub fn touch(&self) {
        self.last_updated
            .store(Self::next_seq(), Ordering::SeqCst);
    }

    pub fn pack_priority_seq(priority: u8, seq: u64) -> u64 {
        ((priority as u64) << 48) | (seq & 0x0000_FFFF_FFFF_FFFF)
    }

    pub fn set_timestamp(&self, value: u64) {
        self.last_updated.store(value, Ordering::SeqCst);
    }

    pub fn clear_timestamp(&self) {
        self.last_updated.store(0, Ordering::SeqCst);
    }

    pub fn set_fx(&self, fx_value: f32) {
        self.fx_val.store(fx_value.to_bits(), Ordering::SeqCst);
        self.has_fx.store(true, Ordering::SeqCst);
    }

    pub fn clear_fx(&self) {
        self.has_fx.store(false, Ordering::SeqCst);
    }

    pub fn load_base(&self) -> f32 {
        f32::from_bits(self.base_val.load(Ordering::SeqCst))
    }

    pub fn load(&self) -> f32 {
        if !self.has_fx.load(Ordering::SeqCst) {
            return self.load_base();
        }
        f32::from_bits(self.fx_val.load(Ordering::SeqCst))
    }

    pub fn last_updated(&self) -> u64 {
        self.last_updated.load(Ordering::SeqCst)
    }

    pub fn load_u8(&self) -> u8 {
        self.load() as u8
    }
}

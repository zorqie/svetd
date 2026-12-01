#![allow(unused)]
pub mod playback;
pub mod executor;


use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicIsize, AtomicU8, AtomicU32, Ordering},
    },
};

// pub struct Param(Arc<AtomicIsize>);

// impl Param {
//     pub fn new() -> Self {
//         Self(Arc::new(AtomicIsize::new(0)))
//     }
//     pub fn value(&self) -> isize {
//         self.0.load(Ordering::SeqCst)
//     }
// }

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

// pub static PARAMS: LazyLock<HashMap<String, Arc<FloatParam>>> = LazyLock::new(|| {
//     let mut m = HashMap::new();
//     for p in 1..30 {
//         m.insert(format!("PB{p}"), Arc::new(FloatParam::new(0.)));
//     }
//     m
// });

static NEXT_UPDATE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug)]
pub struct FloatParam {
    base_val: AtomicU32,
    fx_val: AtomicU32,
    fx_method: AtomicU8, // 0=None, 1=Add, 2=Subtract, 3=Multiply, 4=Absolute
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
            fx_method: AtomicU8::new(0),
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

    pub fn clear_timestamp(&self) {
        self.last_updated.store(0, Ordering::SeqCst);
    }

    pub fn set_fx(&self, fx_value: f32, method: u8) {
        self.fx_val.store(fx_value.to_bits(), Ordering::SeqCst);
        self.fx_method.store(method, Ordering::SeqCst);
    }

    pub fn clear_fx(&self) {
        self.fx_method.store(0, Ordering::SeqCst);
    }

    pub fn load_base(&self) -> f32 {
        f32::from_bits(self.base_val.load(Ordering::SeqCst))
    }

    pub fn load(&self) -> f32 {
        let base = self.load_base();
        let method = self.fx_method.load(Ordering::SeqCst);
        if method == 0 {
            return base;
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

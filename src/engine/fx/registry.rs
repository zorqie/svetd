use std::collections::HashMap;
use std::sync::Arc;

use crate::param::FloatParam;
use super::types::ParamId;

/// Category of a parameter — used for debugging and introspection.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamCategory {
    Channel,
    Fixture,
    Effect,
    Global,
    Input,
}

/// A single parameter entry in the registry.
#[derive(Debug, Clone)]
pub struct ParamEntry {
    pub name: String,
    pub param: Arc<FloatParam>,
    pub category: ParamCategory,
}

/// Central registry for all parameters.
/// Provides O(1) access by ParamId (u32 index) at tick time,
/// and string-based lookup for CLI/deserialization.
pub struct ParamRegistry {
    params: Vec<ParamEntry>,
    name_to_id: HashMap<String, ParamId>,
    next_id: u32,
}

impl ParamRegistry {
    pub fn new() -> Self {
        Self {
            params: Vec::new(),
            name_to_id: HashMap::new(),
            next_id: 0,
        }
    }

    /// Register a parameter. Returns its ParamId for fast tick-time access.
    /// If a parameter with this name already exists, returns the existing id.
    pub fn register(&mut self, name: String, param: Arc<FloatParam>, category: ParamCategory) -> ParamId {
        if let Some(existing) = self.name_to_id.get(&name) {
            return *existing;
        }
        let id = ParamId(self.next_id);
        self.next_id += 1;
        self.params.push(ParamEntry {
            name: name.clone(),
            param,
            category,
        });
        self.name_to_id.insert(name, id);
        id
    }

    /// Register a parameter by Arc<FloatParam> pointer address (for compatibility
    /// during migration — eventually all params should have proper names).
    pub fn register_by_ptr(&mut self, param: &Arc<FloatParam>, name: String, category: ParamCategory) -> ParamId {
        self.register(name, param.clone(), category)
    }

    /// Look up a ParamId by name (used at parse time).
    pub fn lookup(&self, name: &str) -> Option<ParamId> {
        self.name_to_id.get(name).copied()
    }

    /// Get the name of a parameter (used for serialization/debugging).
    pub fn name(&self, id: ParamId) -> Option<&str> {
        self.params.get(id.0 as usize).map(|e| e.name.as_str())
    }

    /// Load the current base value of a parameter. O(1).
    pub fn load(&self, id: ParamId) -> f32 {
        self.params[id.0 as usize].param.load_base()
    }

    /// Load the current computed value (base + fx) of a parameter. O(1).
    pub fn load_computed(&self, id: ParamId) -> f32 {
        self.params[id.0 as usize].param.load()
    }

    /// Get the underlying FloatParam Arc.
    pub fn get_param(&self, id: ParamId) -> Option<&Arc<FloatParam>> {
        self.params.get(id.0 as usize).map(|e| &e.param)
    }

    /// Get entry by id.
    pub fn get_entry(&self, id: ParamId) -> Option<&ParamEntry> {
        self.params.get(id.0 as usize)
    }

    /// Remove a parameter by id. Note: this invalidates the id for future use.
    /// The slot is not reused (ids are stable for the lifetime of the engine).
    /// Returns true if the param existed.
    pub fn remove(&mut self, id: ParamId) -> bool {
        if let Some(entry) = self.params.get(id.0 as usize) {
            let name = entry.name.clone();
            self.name_to_id.remove(&name);
            // We don't actually remove from the Vec to keep indices stable.
            // Mark as removed by clearing the name.
            self.params[id.0 as usize].name = String::new();
            true
        } else {
            false
        }
    }

    /// Total number of registered parameters (including removed ones).
    pub fn len(&self) -> usize {
        self.params.len()
    }
}

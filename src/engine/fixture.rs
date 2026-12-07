use crate::engine::command::AtValue;
use crate::engine::profile::OflProfile;
use crate::param::FloatParam;
use std::collections::HashMap;
use std::sync::Arc;

pub struct Fixture {
    pub name: String,
    pub address: u16,
    pub universe: u16,
    pub profile: Arc<OflProfile>,
    pub mode_index: usize,
    pub has_physical_dimmer: bool,
    pub parameters: HashMap<String, Arc<FloatParam>>,
    pub presets: crate::store::preset_store::PresetStore,
}

impl Fixture {
    pub fn new(name: &str, address: u16, profile: Arc<OflProfile>, mode_index: usize) -> Self {
        let mut parameters = HashMap::new();
        let mut has_physical_dimmer = false;

        if let Some(mode) = profile.modes.get(mode_index) {
            for ch_name in &mode.channels {
                let mut default_val = 0.0;
                if let Some(ch_def) = profile.available_channels.get(ch_name) {
                    if ch_def.channel_type == "Single Color" {
                        default_val = 255.0;
                    }
                }
                parameters.insert(
                    ch_name.clone(),
                    Arc::new(FloatParam::new_with_time(default_val, 0)),
                );
            }

            has_physical_dimmer = mode.channels.iter().any(|c| {
                profile
                    .available_channels
                    .get(c)
                    .map_or(false, |ch| ch.channel_type == "Intensity")
            });

            let has_color = mode.channels.iter().any(|c| {
                profile
                    .available_channels
                    .get(c)
                    .map_or(false, |ch| ch.channel_type == "Single Color")
            });

            if !has_physical_dimmer && has_color {
                parameters.insert(
                    "Dimmer".to_string(),
                    Arc::new(FloatParam::new_with_time(0.0, 0)),
                );
            }
        }

        Self {
            name: name.to_string(),
            address,
            universe: 1,
            profile,
            mode_index,
            has_physical_dimmer,
            parameters,
            presets: crate::store::preset_store::PresetStore::new(),
        }
    }

    pub fn resolve_at(
        &self,
        value: &AtValue,
        params: Option<&[String]>,
        global_presets: &crate::store::preset_store::PresetStore,
    ) -> Vec<(Arc<FloatParam>, f32)> {
        let mut resolved = Vec::new();
        match value {
            AtValue::Level(n) => match params {
                Some(p_names) => {
                    for p_name in p_names {
                        if let Some(p) = self.parameters.get(p_name) {
                            resolved.push((p.clone(), *n));
                        }
                    }
                }
                None => {
                    if let Some(p) = self.parameters.get("Dimmer") {
                        resolved.push((p.clone(), *n));
                    }
                }
            },
            AtValue::Preset(name) => {
                if let Some(preset) = self
                    .presets
                    .get(name)
                    .or_else(|| global_presets.get(name))
                {
                    for (ch_name, val_pct) in &preset.params {
                        if let Some(filter) = params {
                            if !filter.iter().any(|f| f.eq_ignore_ascii_case(ch_name)) {
                                continue;
                            }
                        }
                        if let Some(p) = self.parameters.get(ch_name) {
                            resolved.push((p.clone(), val_pct * 2.55));
                        }
                    }
                }
            }
            AtValue::Effect(_) => {}
        }
        resolved
    }

    pub fn render(&self, dmx_buffer: &mut [u8], times_buffer: &mut [u64]) {
        if let Some(mode) = self.profile.modes.get(self.mode_index) {
            let dimmer_param = self.parameters.get("Dimmer");
            let dimmer_val = if self.has_physical_dimmer {
                1.0
            } else {
                dimmer_param.map(|p| p.load() / 255.0).unwrap_or(1.0)
            };
            let dimmer_time = dimmer_param.map(|p| p.last_updated()).unwrap_or(0);

            for (i, ch_name) in mode.channels.iter().enumerate() {
                let offset = i as u16;
                let addr = (self.address - 1 + offset) as usize;
                
                if addr < dmx_buffer.len() {
                    let param = self.parameters.get(ch_name);
                    let mut val = param.map(|p| p.load()).unwrap_or(0.0);
                    let mut time = param.map(|p| p.last_updated()).unwrap_or(0);
                    
                    if let Some(ch_def) = self.profile.available_channels.get(ch_name) {
                        if !self.has_physical_dimmer && ch_def.channel_type == "Single Color" {
                            val *= dimmer_val;
                            time = time.max(dimmer_time);
                        }
                    }
                    
                    dmx_buffer[addr] = val as u8;
                    times_buffer[addr] = time;
                }
            }
        }
    }
}

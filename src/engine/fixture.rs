use crate::engine::command::{Command, Value};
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
    pub parameters: HashMap<String, Arc<FloatParam>>,
    pub presets: crate::store::preset_store::PresetStore,
}

impl Fixture {
    pub fn new(name: &str, address: u16, profile: Arc<OflProfile>, mode_index: usize) -> Self {
        let mut parameters = HashMap::new();

        if let Some(mode) = profile.modes.get(mode_index) {
            for ch_name in &mode.channels {
                let mut default_val = 0.0;
                if let Some(ch_def) = profile.available_channels.get(ch_name) {
                    if ch_def.channel_type == "Single Color" {
                        default_val = 255.0;
                    }
                }
                parameters.insert(ch_name.clone(), Arc::new(FloatParam::new(default_val)));
            }

            let has_dimmer = mode.channels.iter().any(|c| {
                if let Some(ch) = profile.available_channels.get(c) {
                    ch.channel_type == "Intensity"
                } else {
                    false
                }
            });

            let has_color = mode.channels.iter().any(|c| {
                if let Some(ch) = profile.available_channels.get(c) {
                    ch.channel_type == "Single Color"
                } else {
                    false
                }
            });

            if !has_dimmer && has_color {
                parameters.insert("Dimmer".to_string(), Arc::new(FloatParam::new(0.0)));
            }
        }

        Self {
            name: name.to_string(),
            address,
            universe: 1,
            profile,
            mode_index,
            parameters,
            presets: crate::store::preset_store::PresetStore::new(),
        }
    }

    pub fn handle_command(&self, cmd: &Command, global_presets: &crate::store::preset_store::PresetStore) -> Vec<(Arc<FloatParam>, f32)> {
        let mut resolved = Vec::new();
        match cmd {
            Command::SetLevel { value, .. } => {
                match value {
                    Value::Numeric(n) => {
                        if let Some(p) = self.parameters.get("Dimmer") {
                            resolved.push((p.clone(), *n));
                        }
                    }
                    Value::Semantic(s) => {
                        let mut applied = false;
                        let mut preset_values = None;
                        
                        for (p_name, values) in &self.presets.intensity {
                            if p_name.eq_ignore_ascii_case(s) {
                                preset_values = Some(values);
                                break;
                            }
                        }
                        if preset_values.is_none() {
                            for (p_name, values) in &global_presets.intensity {
                                if p_name.eq_ignore_ascii_case(s) {
                                    preset_values = Some(values);
                                    break;
                                }
                            }
                        }
                        if preset_values.is_none() {
                            for (p_name, values) in &global_presets.beam {
                                if p_name.eq_ignore_ascii_case(s) {
                                    preset_values = Some(values);
                                    break;
                                }
                            }
                        }
                        if preset_values.is_none() {
                            for (p_name, values) in &global_presets.other {
                                if p_name.eq_ignore_ascii_case(s) {
                                    preset_values = Some(values);
                                    break;
                                }
                            }
                        }

                        if let Some(values) = preset_values {
                            for (ch_name, val_pct) in values {
                                if let Some(p) = self.parameters.get(ch_name) {
                                    resolved.push((p.clone(), val_pct * 2.55));
                                }
                            }
                            applied = true;
                        }

                        if !applied && s.eq_ignore_ascii_case("full") {
                            if let Some(p) = self.parameters.get("Dimmer") {
                                resolved.push((p.clone(), 255.0));
                            }
                        }
                    }
                }
            }
            Command::SetColor { color, .. } => {
                if let Value::Semantic(c) = color {
                    let mut preset_values = None;
                    for (p_name, values) in &self.presets.color {
                        if p_name.eq_ignore_ascii_case(c) {
                            preset_values = Some(values);
                            break;
                        }
                    }
                    if preset_values.is_none() {
                        for (p_name, values) in &global_presets.color {
                            if p_name.eq_ignore_ascii_case(c) {
                                preset_values = Some(values);
                                break;
                            }
                        }
                    }

                    if let Some(values) = preset_values {
                        for (ch_name, val_pct) in values {
                            if let Some(p) = self.parameters.get(ch_name) {
                                resolved.push((p.clone(), val_pct * 2.55));
                            }
                        }
                    } else {
                        // fallback
                        let (r, g, b) = match c.to_lowercase().as_str() {
                            "red" => (255.0, 0.0, 0.0),
                            "green" => (0.0, 255.0, 0.0),
                            "blue" => (0.0, 0.0, 255.0),
                            "purple" => (128.0, 0.0, 128.0),
                            "white" => (255.0, 255.0, 255.0),
                            _ => (0.0, 0.0, 0.0),
                        };
                        if let Some(p) = self.parameters.get("Red") { resolved.push((p.clone(), r)); }
                        if let Some(p) = self.parameters.get("Green") { resolved.push((p.clone(), g)); }
                        if let Some(p) = self.parameters.get("Blue") { resolved.push((p.clone(), b)); }
                        if let Some(p) = self.parameters.get("White") {
                            if c.to_lowercase() == "white" { resolved.push((p.clone(), 255.0)); } else { resolved.push((p.clone(), 0.0)); }
                        }
                    }
                }
            }
            Command::SetPosition { pos, .. } => {
                if let Value::Semantic(p_str) = pos {
                    let mut preset_values = None;
                    for (p_name, values) in &self.presets.position {
                        if p_name.eq_ignore_ascii_case(p_str) {
                            preset_values = Some(values);
                            break;
                        }
                    }
                    if preset_values.is_none() {
                        for (p_name, values) in &global_presets.position {
                            if p_name.eq_ignore_ascii_case(p_str) {
                                preset_values = Some(values);
                                break;
                            }
                        }
                    }

                    if let Some(values) = preset_values {
                        for (ch_name, val_pct) in values {
                            if let Some(p) = self.parameters.get(ch_name) {
                                resolved.push((p.clone(), val_pct * 2.55));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        resolved
    }

    pub fn render(&self, dmx_buffer: &mut [u8], times_buffer: &mut [u64]) {
        if let Some(mode) = self.profile.modes.get(self.mode_index) {
            let has_physical_dimmer = mode.channels.iter().any(|c| {
                if let Some(ch) = self.profile.available_channels.get(c) {
                    ch.channel_type == "Intensity"
                } else {
                    false
                }
            });
            
            let dimmer_param = self.parameters.get("Dimmer");
            let dimmer_val = if has_physical_dimmer {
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
                        if !has_physical_dimmer && ch_def.channel_type == "Single Color" {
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

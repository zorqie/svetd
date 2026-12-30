use crate::engine::command::AtValue;
use crate::engine::profile::OflProfile;
use crate::param::FloatParam;
use crate::store::preset_store::PresetStore;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub struct CompiledChannel {
    pub offset: u16,
    pub fine_offset: Option<u16>,
    pub param: Arc<FloatParam>,
    pub dimmer: Option<Arc<FloatParam>>,
    pub is_dimmer: bool,
}

pub struct Cell {
    #[allow(dead_code)]
    pub key: String,
    pub parameters: HashMap<String, Arc<FloatParam>>,
    pub param_order: Vec<String>,
    pub has_physical_dimmer: bool,
}

impl Cell {
    pub fn find_param(&self, name: &str) -> Option<&Arc<FloatParam>> {
        self.parameters.get(name).or_else(|| {
            self.parameters
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    }

    pub fn resolve_at(
        &self,
        value: &AtValue,
        params: Option<&[String]>,
        fixture_presets: &PresetStore,
        global_presets: &PresetStore,
        allow_single_param_level: bool,
    ) -> Vec<(Arc<FloatParam>, f32)> {
        let mut resolved = Vec::new();
        match value {
            AtValue::Level(n) => match params {
                Some(p_names) => {
                    for p_name in p_names {
                        if let Some(p) = self.find_param(p_name) {
                            resolved.push((p.clone(), *n));
                        }
                    }
                }
                None => {
                    if let Some(p) = self.parameters.get("Dimmer") {
                        resolved.push((p.clone(), *n));
                    } else if allow_single_param_level && self.parameters.len() == 1 {
                        if let Some(p) = self.parameters.values().next() {
                            resolved.push((p.clone(), *n));
                        }
                    }
                }
            },
            AtValue::Preset(name) => {
                if let Some(preset) = fixture_presets.get(name).or_else(|| global_presets.get(name))
                {
                    for (ch_name, val_pct) in &preset.params {
                        if let Some(filter) = params {
                            if !filter.iter().any(|f| f.eq_ignore_ascii_case(ch_name)) {
                                continue;
                            }
                        }
                        if let Some(p) = self.find_param(ch_name) {
                            resolved.push((p.clone(), val_pct * 2.55));
                        }
                    }
                }
            }
            AtValue::Effect(_) => {}
        }
        resolved
    }
}

pub struct Fixture {
    pub name: String,
    pub address: u16,
    pub universe: u16,
    pub profile: Arc<OflProfile>,
    pub has_physical_dimmer: bool,
    pub ignore_grand_master: bool,
    pub parameters: HashMap<String, Arc<FloatParam>>,
    pub param_order: Vec<String>,
    pub cells: HashMap<String, Cell>,
    pub cell_order: Vec<String>,
    pub cell_channel_order: Vec<String>,
    pub cell_groups: HashMap<String, Vec<String>>,
    pub compiled_channels: Vec<CompiledChannel>,
    pub mode_channels: Vec<Option<String>>,
    pub presets: PresetStore,
}

impl Fixture {
    pub fn new(name: &str, address: u16, profile: Arc<OflProfile>, mode_index: usize) -> Self {
        Self::new_in_universe(name, 1, address, profile, mode_index)
    }

    pub fn new_in_universe(
        name: &str,
        universe: u16,
        address: u16,
        profile: Arc<OflProfile>,
        mode_index: usize,
    ) -> Self {
        let mut parameters = HashMap::new();
        let mut param_order = Vec::new();
        let mut cells: HashMap<String, Cell> = HashMap::new();
        let mut cell_order = Vec::new();
        let mut cell_channel_order = Vec::new();
        let mut cell_groups = HashMap::new();
        let mut compiled_channels = Vec::new();
        let mut mode_channels = Vec::new();
        let mut has_physical_dimmer = false;

        if let Some(expanded) = profile.expand_mode(mode_index) {
            mode_channels = expanded
                .slots
                .iter()
                .map(|s| s.as_ref().map(|slot| slot.display_name.clone()))
                .collect();
            cell_order = expanded.cell_order;
            cell_groups = expanded.cell_groups;

            let mut parent_has_color = false;
            let mut cells_with_color = HashSet::new();

            for slot in expanded.slots.iter().flatten() {
                if slot.is_fine {
                    continue;
                }
                let default_val = slot
                    .channel
                    .default_value
                    .as_ref()
                    .map_or(0.0, |d| d.to_dmx_f32());

                if let Some(ref ck) = slot.cell_key {
                    let cell = cells.entry(ck.clone()).or_insert_with(|| {
                        cell_channel_order.push(ck.clone());
                        Cell {
                            key: ck.clone(),
                            parameters: HashMap::new(),
                            param_order: Vec::new(),
                            has_physical_dimmer: false,
                        }
                    });
                    if !cell.parameters.contains_key(&slot.param_name) {
                        cell.param_order.push(slot.param_name.clone());
                        cell.parameters.insert(
                            slot.param_name.clone(),
                            Arc::new(FloatParam::new_with_time(default_val, 0)),
                        );
                    }
                    cell.has_physical_dimmer |= slot.channel.is_intensity();
                    if slot.channel.is_color() {
                        cells_with_color.insert(ck.clone());
                    }
                } else {
                    if !parameters.contains_key(&slot.param_name) {
                        param_order.push(slot.param_name.clone());
                        parameters.insert(
                            slot.param_name.clone(),
                            Arc::new(FloatParam::new_with_time(default_val, 0)),
                        );
                    }
                    has_physical_dimmer |= slot.channel.is_intensity();
                    parent_has_color |= slot.channel.is_color();
                }
            }

            let any_undimmed_color_cell = cells_with_color
                .iter()
                .any(|ck| !cells[ck].has_physical_dimmer);
            let virtual_dimmer = if !has_physical_dimmer
                && (parent_has_color || any_undimmed_color_cell)
            {
                if !parameters.contains_key("Dimmer") {
                    param_order.push("Dimmer".to_string());
                    parameters.insert(
                        "Dimmer".to_string(),
                        Arc::new(FloatParam::new_with_time(0.0, 0)),
                    );
                }
                Some(parameters["Dimmer"].clone())
            } else {
                None
            };

            for slot in expanded.slots.iter().flatten() {
                if slot.is_fine {
                    continue;
                }
                if let Some(ref ck) = slot.cell_key {
                    let cell = &cells[ck];
                    let param = cell.parameters[&slot.param_name].clone();
                    let dimmer =
                        if !has_physical_dimmer && !cell.has_physical_dimmer && slot.channel.is_color() {
                            virtual_dimmer.clone()
                        } else {
                            None
                        };
                    compiled_channels.push(CompiledChannel {
                        offset: slot.offset,
                        fine_offset: slot.fine_offset,
                        param,
                        dimmer,
                        is_dimmer: slot.channel.is_intensity(),
                    });
                } else {
                    let param = parameters[&slot.param_name].clone();
                    let dimmer = if !has_physical_dimmer && slot.channel.is_color() {
                        virtual_dimmer.clone()
                    } else {
                        None
                    };
                    compiled_channels.push(CompiledChannel {
                        offset: slot.offset,
                        fine_offset: slot.fine_offset,
                        param,
                        dimmer,
                        is_dimmer: slot.channel.is_intensity(),
                    });
                }
            }
        }

        Self {
            name: name.to_string(),
            address,
            universe,
            profile,
            has_physical_dimmer,
            ignore_grand_master: false,
            parameters,
            param_order,
            cells,
            cell_order,
            cell_channel_order,
            cell_groups,
            compiled_channels,
            mode_channels,
            presets: PresetStore::new(),
        }
    }

    pub fn find_param(&self, name: &str) -> Option<&Arc<FloatParam>> {
        self.parameters.get(name).or_else(|| {
            self.parameters
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    }

    pub fn resolve_at(
        &self,
        value: &AtValue,
        params: Option<&[String]>,
        global_presets: &PresetStore,
    ) -> Vec<(Arc<FloatParam>, f32)> {
        let mut resolved = Vec::new();
        match value {
            AtValue::Level(n) => match params {
                Some(p_names) => {
                    for p_name in p_names {
                        if let Some(p) = self.find_param(p_name) {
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
                        if let Some(p) = self.find_param(ch_name) {
                            resolved.push((p.clone(), val_pct * 2.55));
                        }
                    }
                }
            }
            AtValue::Effect(_) => {}
        }

        for ck in &self.cell_order {
            if let Some(cell) = self.cells.get(ck) {
                resolved.extend(cell.resolve_at(value, params, &self.presets, global_presets, false));
            }
        }
        resolved
    }

    pub fn render(
        &self,
        dmx_buffer: &mut [u8],
        times_buffer: &mut [u64],
        gm_scale: f32,
        gm_priority: u8,
    ) {
        if self.address == 0 {
            return;
        }
        let gm = gm_scale.clamp(0.0, 1.0);
        let base_addr = (self.address - 1) as usize;
        for ch in &self.compiled_channels {
            let mut val = ch.param.load();
            let mut time = ch.param.last_updated();
            if let Some(ref dim) = ch.dimmer {
                let dim_factor = dim.load() / 255.0;
                let dim_prio = (dim.last_updated() >> 48) as u8;
                if !self.ignore_grand_master && dim_prio <= gm_priority {
                    val *= dim_factor * gm;
                } else {
                    val *= dim_factor;
                }
                time = time.max(dim.last_updated());
            } else if ch.is_dimmer && !self.ignore_grand_master {
                let prio = (time >> 48) as u8;
                if prio <= gm_priority {
                    val *= gm;
                }
            }
            let norm = (val / 255.0).clamp(0.0, 1.0);
            if let Some(f_off) = ch.fine_offset {
                let u16_val = (norm * 65535.0).round() as u16;
                let msb_addr = base_addr + ch.offset as usize;
                let lsb_addr = base_addr + f_off as usize;
                if msb_addr < dmx_buffer.len() {
                    dmx_buffer[msb_addr] = (u16_val >> 8) as u8;
                    times_buffer[msb_addr] = time;
                }
                if lsb_addr < dmx_buffer.len() {
                    dmx_buffer[lsb_addr] = (u16_val & 0xFF) as u8;
                    times_buffer[lsb_addr] = time;
                }
            } else {
                let addr = base_addr + ch.offset as usize;
                if addr < dmx_buffer.len() {
                    dmx_buffer[addr] = (norm * 255.0).round() as u8;
                    times_buffer[addr] = time;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::command::{Envelope, TimingSpec};
    use crate::engine::fx::ParamId;
    use crate::engine::workspace::{CancelScheduled, LiveWorkspace, Origin};
    use std::time::Instant;

    #[test]
    fn test_b034_16bit_render_rounding_and_null_slot() {
        let json = r#"{
            "name": "Test 16bit + Null",
            "availableChannels": {
                "Pan": {
                    "fineChannelAliases": ["Pan fine"],
                    "capability": { "type": "Pan" }
                },
                "Red": {
                    "capability": { "type": "ColorIntensity", "color": "Red" }
                }
            },
            "modes": [
                {
                    "name": "4ch",
                    "channels": ["Pan", null, "Pan fine", "Red"]
                }
            ]
        }"#;
        let profile = Arc::new(serde_json::from_str::<OflProfile>(json).unwrap());
        let fix = Fixture::new("M1", 1, profile, 0);

        assert_eq!(
            fix.mode_channels,
            vec![
                Some("Pan".to_string()),
                None,
                Some("Pan fine".to_string()),
                Some("Red".to_string()),
            ]
        );
        // 3 compiled channels: Pan (offset 0, fine_offset Some(2)), Red (offset 3), virtual Dimmer (not a channel)
        assert_eq!(fix.compiled_channels.len(), 2);

        let mut dmx = [0u8; 8];
        let mut times = [0u64; 8];
        dmx[1] = 0x5A;
        times[1] = 999;

        let pan = fix.parameters.get("Pan").unwrap().clone();
        let red = fix.parameters.get("Red").unwrap().clone();
        let dimmer = fix.parameters.get("Dimmer").unwrap().clone();

        // 16-bit Pan sweep across key fractions; null slot at index 1 stays untouched.
        for (val, expected_msb, expected_lsb) in [
            (0.0_f32, 0u8, 0u8),
            (127.5, 128, 0),
            (128.0, 128, 128),
            (128.5, 129, 1),
            (255.0, 255, 255),
        ] {
            pan.store(val);
            fix.render(&mut dmx, &mut times, 1.0, 200);
            assert_eq!(dmx[0], expected_msb, "Pan MSB for {}", val);
            assert_eq!(dmx[2], expected_lsb, "Pan LSB for {}", val);
            assert_eq!(dmx[1], 0x5A, "null slot DMX must remain untouched");
            assert_eq!(times[1], 999, "null slot timestamp must remain untouched");
        }

        // 8-bit .round() + virtual dimmer scaling & timestamp propagation
        dimmer.store(255.0);
        red.store(127.5);
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(dmx[3], 128);

        red.store(127.4);
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(dmx[3], 127);

        red.store(255.0);
        let red_ts = red.last_updated();
        dimmer.store(127.5);
        let dim_ts = dimmer.last_updated();
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(dmx[3], 128);
        assert_eq!(times[3], red_ts.max(dim_ts));
    }

    #[test]
    fn test_b034_stage_wash_default_value_and_live_origin_default() {
        let profile = Arc::new(
            OflProfile::load("config/profiles/stage_wash_7x12w.json")
                .expect("stage_wash_7x12w.json should load"),
        );
        let fix = Fixture::new("W1", 1, profile, 1);

        assert_eq!(fix.mode_channels.len(), 15);
        assert_eq!(fix.compiled_channels.len(), 13);

        let pan = fix.parameters.get("Pan").unwrap().clone();
        let tilt = fix.parameters.get("Tilt").unwrap().clone();
        assert_eq!(pan.load_base(), 127.5);
        assert_eq!(tilt.load_base(), 127.5);

        let mut dmx = [0u8; 32];
        let mut times = [0u64; 32];
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(&dmx[0..4], &[128, 0, 128, 0]);

        // Seed Pan in LiveWorkspace using param.load_base() (matching CommandProcessor::new)
        let mut live = LiveWorkspace::new();
        let pan_pid = ParamId(1);
        live.register_param(pan_pid, pan.clone(), true, pan.load_base());

        let now = Instant::now();
        let up = live.activate(
            pan_pid,
            &pan,
            Origin::Cue("q1".into()),
            50,
            255.0,
            Envelope::default(),
            now,
            0.0,
            120.0,
        );
        assert_eq!(up.transitions.len(), 1);
        assert_eq!(up.transitions[0].to, 255.0);
        pan.store(up.transitions[0].to);
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(&dmx[0..2], &[255, 255]);

        let rel = live.release_origin(
            &Origin::Cue("q1".into()),
            None,
            CancelScheduled::MatchingOrigins,
            &TimingSpec::default(),
            now,
            0.0,
            120.0,
        );
        assert_eq!(rel.transitions.len(), 1);
        assert_eq!(rel.transitions[0].to, 127.5);
        pan.store(rel.transitions[0].to);
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(&dmx[0..2], &[128, 0]);
    }

    #[test]
    fn test_b035_3in1_pixel_bar_cells_and_isolation() {
        use crate::store::preset_store::{Preset, PresetKind};

        let profile = Arc::new(
            OflProfile::load("config/profiles/3in1_pixel_bar.json")
                .expect("3in1_pixel_bar.json should load"),
        );
        let fix = Fixture::new("B1", 1, profile, 0);

        assert!(fix.has_physical_dimmer);
        assert_eq!(fix.cells.len(), 41);
        assert_eq!(fix.cell_order.len(), 41);
        assert_eq!(fix.compiled_channels.len(), 75);
        assert_eq!(fix.mode_channels.len(), 75);
        assert_eq!(fix.cell_groups["Beams"].len(), 12);
        assert_eq!(fix.cell_groups["RGB"].len(), 16);
        assert_eq!(fix.cell_groups["White"].len(), 13);

        let mut presets = PresetStore::new();
        presets.insert(
            "Red",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".into(), 100.0),
                    ("Green".into(), 0.0),
                    ("Blue".into(), 0.0),
                    ("White".into(), 0.0),
                ]),
            ),
        );
        presets.insert(
            "White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".into(), 100.0),
                    ("Green".into(), 100.0),
                    ("Blue".into(), 100.0),
                    ("White".into(), 100.0),
                ]),
            ),
        );
        presets.insert(
            "Warm_White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([("Warm_White".into(), 100.0)]),
            ),
        );

        // Level(255.0) without filter targets ONLY parent Dimmer.
        let full_res = fix.resolve_at(&AtValue::Level(255.0), None, &presets);
        assert_eq!(full_res.len(), 1);
        assert!(Arc::ptr_eq(&full_res[0].0, &fix.parameters["Dimmer"]));

        // Warm_White targets ONLY Beam_1..12.Warm_White.
        let ww_res = fix.resolve_at(&AtValue::Preset("Warm_White".into()), None, &presets);
        assert_eq!(ww_res.len(), 12);
        for (i, (p, v)) in ww_res.iter().enumerate() {
            let beam = &fix.cells[&format!("Beam_{}", i + 1)];
            assert!(Arc::ptr_eq(p, &beam.parameters["Warm_White"]));
            assert_eq!(*v, 255.0);
        }

        // Red targets P1..16 (R,G,B) + W1..13 (White=0), touching 0 Beam cells.
        let red_res = fix.resolve_at(&AtValue::Preset("Red".into()), None, &presets);
        assert_eq!(red_res.len(), 16 * 3 + 13);
        let beam1_ww = &fix.cells["Beam_1"].parameters["Warm_White"];
        assert!(red_res.iter().all(|(p, _)| !Arc::ptr_eq(p, beam1_ww)));

        // White targets P1..16 (R,G,B=255) + W1..13 (White=255), touching 0 Beam cells.
        let white_res = fix.resolve_at(&AtValue::Preset("White".into()), None, &presets);
        assert_eq!(white_res.len(), 16 * 3 + 13);
        assert!(white_res.iter().all(|(_, v)| (*v - 255.0).abs() < 1e-4));
        assert!(white_res.iter().all(|(p, _)| !Arc::ptr_eq(p, beam1_ww)));

        // Render offsets & no virtual double-dimming when parent has_physical_dimmer == true.
        fix.parameters["Dimmer"].store(0.0);
        beam1_ww.store(200.0);
        fix.cells["W1"].parameters["White"].store(111.0);
        fix.cells["P1"].parameters["Red"].store(222.0);
        fix.cells["P16"].parameters["Blue"].store(155.0);

        let mut dmx = [0u8; 80];
        let mut times = [0u64; 80];
        fix.render(&mut dmx, &mut times, 1.0, 200);
        assert_eq!(dmx[0], 0);
        assert_eq!(dmx[2], 200);
        assert_eq!(dmx[14], 111);
        assert_eq!(dmx[27], 222);
        assert_eq!(dmx[74], 155);
    }

    #[test]
    fn test_b096_grand_master_16bit_matrix_and_ignore() {
        // 1. 16-bit physical dimmer + 16-bit Pan + Red: GM scales ONLY Dimmer
        let json_16 = r#"{
            "name": "Test 16bit Dimmer",
            "availableChannels": {
                "Dimmer": {
                    "fineChannelAliases": ["Dimmer fine"],
                    "capability": { "type": "Intensity" }
                },
                "Pan": {
                    "fineChannelAliases": ["Pan fine"],
                    "capability": { "type": "Pan" }
                },
                "Red": {
                    "capability": { "type": "ColorIntensity", "color": "Red" }
                }
            },
            "modes": [
                {
                    "name": "5ch",
                    "channels": ["Dimmer", "Dimmer fine", "Pan", "Pan fine", "Red"]
                }
            ]
        }"#;
        let profile_16 = Arc::new(serde_json::from_str::<OflProfile>(json_16).unwrap());
        let mut fix_16 = Fixture::new("D16", 1, profile_16, 0);
        fix_16.parameters["Dimmer"].store(255.0);
        fix_16.parameters["Pan"].store(200.0);
        fix_16.parameters["Red"].store(220.0);
        let mut dmx = [0u8; 16];
        let mut times = [0u64; 16];
        fix_16.render(&mut dmx, &mut times, 0.5, 200);
        assert_eq!(dmx[0], 128);
        assert_eq!(dmx[1], 0);
        // Pan (200/255 * 65535 = 51400 = 200, 200) and Red (220) untouched
        assert_eq!(dmx[2], 200);
        assert_eq!(dmx[3], 200);
        assert_eq!(dmx[4], 220);

        // ignore_grand_master = true bypasses GM completely even at 0.0
        fix_16.ignore_grand_master = true;
        fix_16.render(&mut dmx, &mut times, 0.0, 200);
        assert_eq!(dmx[0], 255);
        assert_eq!(dmx[1], 255);

        // 2. Virtual-dimmer 2-pixel RGB matrix: both pixels scale with GM unless ignored
        let json_mat = r#"{
            "name": "Test RGB Matrix",
            "availableChannels": {},
            "matrix": {
                "pixelKeys": [[["P1", "P2"]]],
                "pixelGroups": { "RGB": "all" }
            },
            "templateChannels": {
                "$pixelKey Red": { "capability": { "type": "ColorIntensity", "color": "Red" } },
                "$pixelKey Green": { "capability": { "type": "ColorIntensity", "color": "Green" } },
                "$pixelKey Blue": { "capability": { "type": "ColorIntensity", "color": "Blue" } }
            },
            "modes": [
                {
                    "name": "6ch",
                    "channels": ["P1 Red", "P1 Green", "P1 Blue", "P2 Red", "P2 Green", "P2 Blue"]
                }
            ]
        }"#;
        let profile_mat = Arc::new(serde_json::from_str::<OflProfile>(json_mat).unwrap());
        let mut fix_mat = Fixture::new("MAT", 1, profile_mat, 0);
        fix_mat.parameters["Dimmer"].store(255.0);
        fix_mat.cells["P1"].parameters["Red"].store(200.0);
        fix_mat.cells["P2"].parameters["Blue"].store(160.0);
        let mut mdmx = [0u8; 16];
        let mut mtimes = [0u64; 16];
        fix_mat.render(&mut mdmx, &mut mtimes, 0.5, 200);
        assert_eq!(mdmx[0], 100);
        assert_eq!(mdmx[5], 80);

        fix_mat.ignore_grand_master = true;
        fix_mat.render(&mut mdmx, &mut mtimes, 0.0, 200);
        assert_eq!(mdmx[0], 200);
        assert_eq!(mdmx[5], 160);

        // 3. 3in1_pixel_bar (physical master Dimmer + cell RGB + Strobe)
        let bar_profile =
            Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
        let bar = Fixture::new("B1", 1, bar_profile, 0);
        bar.parameters["Dimmer"].store(200.0);
        bar.parameters["Strobe"].store(150.0);
        bar.cells["P1"].parameters["Red"].store(222.0);
        bar.cells["Beam_1"].parameters["Warm_White"].store(180.0);
        let mut bdmx = [0u8; 80];
        let mut btimes = [0u64; 80];
        bar.render(&mut bdmx, &mut btimes, 0.5, 200);
        assert_eq!(bdmx[0], 100); // master Dimmer scaled
        assert_eq!(bdmx[1], 150); // Strobe untouched
        assert_eq!(bdmx[2], 180); // Beam 1 untouched
        assert_eq!(bdmx[27], 222); // P1 Red untouched
    }
}

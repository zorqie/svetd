use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::input::{InputCommand, InputTriggerSource};
use super::MidiEvent;

fn default_start() -> u32 {
    1
}

fn default_max_raw() -> u8 {
    127
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SingleOrRange {
    Single(u8),
    Range([u8; 2]),
}

impl SingleOrRange {
    pub fn expand(&self, min_allowed: u8, max_allowed: u8, label: &str) -> Result<Vec<u8>, String> {
        let (lo, hi) = match *self {
            SingleOrRange::Single(v) => (v, v),
            SingleOrRange::Range([a, b]) => (a, b),
        };
        if lo > hi {
            return Err(format!("Invalid {} range [{}..={}]: start > end", label, lo, hi));
        }
        if lo < min_allowed || hi > max_allowed {
            return Err(format!(
                "{} value out of bounds [{}..={}]: allowed range is {}..={}",
                label, lo, hi, min_allowed, max_allowed
            ));
        }
        Ok((lo..=hi).collect())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceMapping {
    pub name: String,
    #[serde(default)]
    pub rules: Vec<SurfaceRule>,
}

impl SurfaceMapping {
    #[allow(dead_code)] // wired into MidiManager in B051
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<SurfaceMapping>(contents)
            .map_err(|e| format!("Failed to parse surface mapping JSON: {}", e))
    }

    #[allow(dead_code)] // wired into MidiManager in B051
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let contents = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read surface mapping '{}': {}", path.display(), e))?;
        Self::from_json_str(&contents)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SurfaceRule {
    Cc {
        #[serde(default)]
        channel: Option<SingleOrRange>,
        cc: SingleOrRange,
        #[serde(default)]
        target: Option<String>,
        #[serde(default = "default_start")]
        start: u32,
        #[serde(default)]
        invert: bool,
        #[serde(default)]
        min_raw: u8,
        #[serde(default = "default_max_raw")]
        max_raw: u8,
        #[serde(default)]
        ignore: bool,
    },
    Note {
        #[serde(default)]
        channel: Option<SingleOrRange>,
        note: SingleOrRange,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        velocity_target: Option<String>,
        #[serde(default = "default_start")]
        start: u32,
        #[serde(default)]
        invert_velocity: bool,
        #[serde(default)]
        ignore: bool,
    },
    PitchBend {
        #[serde(default)]
        channel: Option<SingleOrRange>,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        invert: bool,
        #[serde(default)]
        ignore: bool,
    },
}

#[derive(Debug, Clone)]
struct CompiledCc {
    target: String,
    invert: bool,
    min_raw: u8,
    max_raw: u8,
    active: bool,
}

#[derive(Debug, Clone)]
struct CompiledNote {
    target: Option<String>,
    button_active: bool,
    velocity_target: Option<String>,
    velocity_active: bool,
    invert_velocity: bool,
}

#[derive(Debug, Clone)]
struct CompiledPitchBend {
    target: String,
    invert: bool,
    active: bool,
}

#[derive(Debug, Clone)]
pub struct CompiledSurface {
    #[allow(dead_code)] // exposed via status/UI in B051/B054
    pub name: String,
    cc: Box<[[Option<CompiledCc>; 128]; 16]>,
    note: Box<[[Option<CompiledNote>; 128]; 16]>,
    pitch_bend: [Option<CompiledPitchBend>; 16],
}

impl Default for CompiledSurface {
    fn default() -> Self {
        Self {
            name: String::new(),
            cc: Box::new(std::array::from_fn(|_| std::array::from_fn(|_| None))),
            note: Box::new(std::array::from_fn(|_| std::array::from_fn(|_| None))),
            pitch_bend: std::array::from_fn(|_| None),
        }
    }
}

fn expand_channels(channel: &Option<SingleOrRange>) -> Result<Vec<u8>, String> {
    match channel {
        Some(sel) => sel.expand(1, 16, "channel"),
        None => Ok((1..=16).collect()),
    }
}

fn expand_template(template: &str, ch: u8, n: u32) -> String {
    template
        .replace("{ch}", &ch.to_string())
        .replace("{n}", &n.to_string())
}

fn normalize_range(raw: u8, min_raw: u8, max_raw: u8, invert: bool) -> f32 {
    let clamped = raw.clamp(min_raw, max_raw);
    let span = (max_raw - min_raw) as f32;
    let norm = (clamped - min_raw) as f32 / span;
    if invert { 1.0 - norm } else { norm }
}

impl CompiledSurface {
    #[allow(dead_code)] // wired into MidiManager in B051
    pub fn compile(mapping: &SurfaceMapping) -> Result<Self, String> {
        let mut compiled = Self {
            name: mapping.name.clone(),
            ..Self::default()
        };

        for rule in &mapping.rules {
            match rule {
                SurfaceRule::Cc {
                    channel,
                    cc,
                    target,
                    start,
                    invert,
                    min_raw,
                    max_raw,
                    ignore,
                } => {
                    let channels = expand_channels(channel)?;
                    let ccs = cc.expand(0, 127, "cc")?;
                    if *ignore {
                        for ch in channels {
                            let ch_idx = (ch - 1) as usize;
                            for c in &ccs {
                                compiled.cc[ch_idx][*c as usize] = None;
                            }
                        }
                        continue;
                    }
                    let tmpl = target
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "CC rule missing target (or set ignore: true)".to_string())?;
                    if *min_raw >= *max_raw {
                        return Err(format!(
                            "Invalid CC min_raw/max_raw ({}..={}): min_raw must be < max_raw",
                            min_raw, max_raw
                        ));
                    }
                    for ch in channels {
                        let ch_idx = (ch - 1) as usize;
                        for (offset, c) in ccs.iter().enumerate() {
                            let n = start.saturating_add(offset as u32);
                            compiled.cc[ch_idx][*c as usize] = Some(CompiledCc {
                                target: expand_template(tmpl, ch, n),
                                invert: *invert,
                                min_raw: *min_raw,
                                max_raw: *max_raw,
                                active: true,
                            });
                        }
                    }
                }
                SurfaceRule::Note {
                    channel,
                    note,
                    target,
                    velocity_target,
                    start,
                    invert_velocity,
                    ignore,
                } => {
                    let channels = expand_channels(channel)?;
                    let notes = note.expand(0, 127, "note")?;
                    if *ignore {
                        for ch in channels {
                            let ch_idx = (ch - 1) as usize;
                            for n_num in &notes {
                                compiled.note[ch_idx][*n_num as usize] = None;
                            }
                        }
                        continue;
                    }
                    let btn_tmpl = target.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    let vel_tmpl = velocity_target
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if btn_tmpl.is_none() && vel_tmpl.is_none() {
                        return Err(
                            "Note rule missing target/velocity_target (or set ignore: true)"
                                .to_string(),
                        );
                    }
                    for ch in channels {
                        let ch_idx = (ch - 1) as usize;
                        for (offset, n_num) in notes.iter().enumerate() {
                            let n = start.saturating_add(offset as u32);
                            compiled.note[ch_idx][*n_num as usize] = Some(CompiledNote {
                                target: btn_tmpl.map(|t| expand_template(t, ch, n)),
                                button_active: btn_tmpl.is_some(),
                                velocity_target: vel_tmpl.map(|t| expand_template(t, ch, n)),
                                velocity_active: vel_tmpl.is_some(),
                                invert_velocity: *invert_velocity,
                            });
                        }
                    }
                }
                SurfaceRule::PitchBend {
                    channel,
                    target,
                    invert,
                    ignore,
                } => {
                    let channels = expand_channels(channel)?;
                    if *ignore {
                        for ch in channels {
                            compiled.pitch_bend[(ch - 1) as usize] = None;
                        }
                        continue;
                    }
                    let tmpl = target
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            "PitchBend rule missing target (or set ignore: true)".to_string()
                        })?;
                    for ch in channels {
                        compiled.pitch_bend[(ch - 1) as usize] = Some(CompiledPitchBend {
                            target: expand_template(tmpl, ch, 1),
                            invert: *invert,
                            active: true,
                        });
                    }
                }
            }
        }

        Ok(compiled)
    }

    pub fn apply_active_mask(
        &mut self,
        active_levels: &HashSet<String>,
        active_buttons: &HashSet<String>,
    ) {
        for ch in 0..16 {
            for cc in 0..128 {
                if let Some(entry) = &mut self.cc[ch][cc] {
                    entry.active = active_levels.contains(&entry.target);
                }
            }
            for n in 0..128 {
                if let Some(entry) = &mut self.note[ch][n] {
                    entry.button_active = entry
                        .target
                        .as_ref()
                        .is_some_and(|t| active_buttons.contains(t));
                    entry.velocity_active = entry
                        .velocity_target
                        .as_ref()
                        .is_some_and(|t| active_levels.contains(t));
                }
            }
            if let Some(entry) = &mut self.pitch_bend[ch] {
                entry.active = active_levels.contains(&entry.target);
            }
        }
    }

    pub fn map_event_into(
        &self,
        event: &MidiEvent,
        monitor: bool,
        out: &mut Vec<InputCommand>,
    ) {
        match *event {
            MidiEvent::ControlChange {
                channel,
                control,
                value,
            } => {
                if !(1..=16).contains(&channel) || control > 127 {
                    return;
                }
                if let Some(entry) = &self.cc[(channel - 1) as usize][control as usize] {
                    if !monitor && !entry.active {
                        return;
                    }
                    let norm = normalize_range(value, entry.min_raw, entry.max_raw, entry.invert);
                    out.push(InputCommand::SetLevel {
                        target: entry.target.clone(),
                        value: norm,
                        source: InputTriggerSource::Midi,
                    });
                }
            }
            MidiEvent::NoteOn {
                channel,
                note,
                velocity,
            } => {
                if !(1..=16).contains(&channel) || note > 127 {
                    return;
                }
                if let Some(entry) = &self.note[(channel - 1) as usize][note as usize] {
                    if let Some(ref target) = entry.target {
                        if monitor || entry.button_active {
                            out.push(InputCommand::SetButton {
                                target: target.clone(),
                                pressed: true,
                                source: InputTriggerSource::Midi,
                            });
                        }
                    }
                    if let Some(ref vel_target) = entry.velocity_target {
                        if monitor || entry.velocity_active {
                            let norm = normalize_range(velocity, 0, 127, entry.invert_velocity);
                            out.push(InputCommand::SetLevel {
                                target: vel_target.clone(),
                                value: norm,
                                source: InputTriggerSource::Midi,
                            });
                        }
                    }
                }
            }
            MidiEvent::NoteOff { channel, note } => {
                if !(1..=16).contains(&channel) || note > 127 {
                    return;
                }
                if let Some(entry) = &self.note[(channel - 1) as usize][note as usize] {
                    if let Some(ref target) = entry.target {
                        if monitor || entry.button_active {
                            out.push(InputCommand::SetButton {
                                target: target.clone(),
                                pressed: false,
                                source: InputTriggerSource::Midi,
                            });
                        }
                    }
                }
            }
            MidiEvent::PitchBend { channel, value } => {
                if !(1..=16).contains(&channel) {
                    return;
                }
                if let Some(entry) = &self.pitch_bend[(channel - 1) as usize] {
                    if !monitor && !entry.active {
                        return;
                    }
                    let clamped = value.min(16383) as f32 / 16383.0;
                    let norm = if entry.invert { 1.0 - clamped } else { clamped };
                    out.push(InputCommand::SetLevel {
                        target: entry.target.clone(),
                        value: norm,
                        source: InputTriggerSource::Midi,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::midi::parse_midi_message;

    fn map_one(surface: &CompiledSurface, event: &MidiEvent, monitor: bool) -> Vec<InputCommand> {
        let mut out = Vec::new();
        surface.map_event_into(event, monitor, &mut out);
        out
    }

    #[test]
    fn test_b050_range_templates_override_and_ignore() {
        let json = r#"{
            "name": "MC-707",
            "rules": [
                { "type": "cc", "channel": [1, 8], "cc": [80, 83], "target": "ch{ch}.lvl.{n}", "start": 1 },
                { "type": "cc", "channel": 1, "cc": 81, "target": "knob.master" },
                { "type": "cc", "channel": 2, "cc": 82, "ignore": true },
                { "type": "note", "channel": [1, 8], "note": [60, 72], "target": "ch{ch}.btn.{n}", "velocity_target": "ch{ch}.vel.{n}", "start": 1 }
            ]
        }"#;
        let mapping = SurfaceMapping::from_json_str(json).unwrap();
        let compiled = CompiledSurface::compile(&mapping).unwrap();

        // Channel 1, CC 80 -> ch1.lvl.1
        assert_eq!(
            map_one(
                &compiled,
                &MidiEvent::ControlChange { channel: 1, control: 80, value: 127 },
                false
            ),
            vec![InputCommand::SetLevel {
                target: "ch1.lvl.1".into(),
                value: 1.0,
                source: InputTriggerSource::Midi,
            }]
        );
        // Channel 8, CC 83 -> ch8.lvl.4
        assert_eq!(
            map_one(
                &compiled,
                &MidiEvent::ControlChange { channel: 8, control: 83, value: 0 },
                false
            ),
            vec![InputCommand::SetLevel {
                target: "ch8.lvl.4".into(),
                value: 0.0,
                source: InputTriggerSource::Midi,
            }]
        );
        // Override: ch 1, CC 81 -> knob.master
        assert_eq!(
            map_one(
                &compiled,
                &MidiEvent::ControlChange { channel: 1, control: 81, value: 127 },
                false
            ),
            vec![InputCommand::SetLevel {
                target: "knob.master".into(),
                value: 1.0,
                source: InputTriggerSource::Midi,
            }]
        );
        // Hole punched by ignore: ch 2, CC 82 -> empty
        assert!(map_one(
            &compiled,
            &MidiEvent::ControlChange { channel: 2, control: 82, value: 64 },
            true
        )
        .is_empty());

        // NoteOn emits both SetButton(true) and velocity SetLevel
        let on_cmds = map_one(
            &compiled,
            &MidiEvent::NoteOn { channel: 3, note: 60, velocity: 127 },
            false,
        );
        assert_eq!(
            on_cmds,
            vec![
                InputCommand::SetButton {
                    target: "ch3.btn.1".into(),
                    pressed: true,
                    source: InputTriggerSource::Midi,
                },
                InputCommand::SetLevel {
                    target: "ch3.vel.1".into(),
                    value: 1.0,
                    source: InputTriggerSource::Midi,
                },
            ]
        );
        // NoteOn velocity 0 parses as NoteOff and emits SetButton(false) only
        let off_ev = parse_midi_message(&[0x92, 72, 0]).unwrap();
        assert_eq!(off_ev, MidiEvent::NoteOff { channel: 3, note: 72 });
        assert_eq!(
            map_one(&compiled, &off_ev, false),
            vec![InputCommand::SetButton {
                target: "ch3.btn.13".into(),
                pressed: false,
                source: InputTriggerSource::Midi,
            }]
        );
    }

    #[test]
    fn test_b050_invert_clamp_and_pitch_bend() {
        let json = r#"{
            "name": "Scaling",
            "rules": [
                { "type": "cc", "channel": 1, "cc": 10, "target": "lvl.clamp", "min_raw": 27, "max_raw": 100, "invert": true },
                { "type": "pitch_bend", "channel": 1, "target": "pitch.1", "invert": false },
                { "type": "pitch_bend", "channel": 2, "target": "pitch.2", "invert": true }
            ]
        }"#;
        let compiled = CompiledSurface::compile(&SurfaceMapping::from_json_str(json).unwrap()).unwrap();

        // Below min_raw (27) clamps to 0.0 -> inverted = 1.0
        let lo = map_one(&compiled, &MidiEvent::ControlChange { channel: 1, control: 10, value: 0 }, false);
        assert!(matches!(&lo[0], InputCommand::SetLevel { value, .. } if (*value - 1.0).abs() < 1e-5));
        // Above max_raw (100) clamps to 1.0 -> inverted = 0.0
        let hi = map_one(&compiled, &MidiEvent::ControlChange { channel: 1, control: 10, value: 127 }, false);
        assert!(matches!(&hi[0], InputCommand::SetLevel { value, .. } if value.abs() < 1e-5));

        // 14-bit pitch bend: 0, 8192, 16383
        let pb0 = map_one(&compiled, &MidiEvent::PitchBend { channel: 1, value: 0 }, false);
        assert!(matches!(&pb0[0], InputCommand::SetLevel { target, value, .. } if target == "pitch.1" && value.abs() < 1e-5));
        let pb_mid = map_one(&compiled, &MidiEvent::PitchBend { channel: 1, value: 8192 }, false);
        assert!(matches!(&pb_mid[0], InputCommand::SetLevel { value, .. } if (*value - 8192.0 / 16383.0).abs() < 1e-4));
        let pb_hi = map_one(&compiled, &MidiEvent::PitchBend { channel: 1, value: 16383 }, false);
        assert!(matches!(&pb_hi[0], InputCommand::SetLevel { value, .. } if (*value - 1.0).abs() < 1e-5));
        let pb_inv = map_one(&compiled, &MidiEvent::PitchBend { channel: 2, value: 0 }, false);
        assert!(matches!(&pb_inv[0], InputCommand::SetLevel { target, value, .. } if target == "pitch.2" && (*value - 1.0).abs() < 1e-5));
    }

    #[test]
    fn test_b050_active_mask_and_monitor_bypass() {
        let json = r#"{
            "name": "Mask",
            "rules": [
                { "type": "cc", "channel": 1, "cc": [1, 2], "target": "lvl.{n}" },
                { "type": "note", "channel": 1, "note": 60, "target": "btn.1", "velocity_target": "vel.1" }
            ]
        }"#;
        let mut compiled = CompiledSurface::compile(&SurfaceMapping::from_json_str(json).unwrap()).unwrap();
        let levels: HashSet<String> = ["lvl.1".to_string()].into_iter().collect();
        let buttons: HashSet<String> = ["btn.1".to_string()].into_iter().collect();
        compiled.apply_active_mask(&levels, &buttons);

        assert_eq!(
            map_one(&compiled, &MidiEvent::ControlChange { channel: 1, control: 1, value: 64 }, false).len(),
            1
        );
        assert!(map_one(&compiled, &MidiEvent::ControlChange { channel: 1, control: 2, value: 64 }, false).is_empty());
        assert_eq!(
            map_one(&compiled, &MidiEvent::ControlChange { channel: 1, control: 2, value: 64 }, true).len(),
            1
        );

        // NoteOn emits button only (vel.1 inactive) when monitor=false, both when monitor=true
        let ev = MidiEvent::NoteOn { channel: 1, note: 60, velocity: 100 };
        assert_eq!(map_one(&compiled, &ev, false).len(), 1);
        assert_eq!(map_one(&compiled, &ev, true).len(), 2);
    }

    #[test]
    fn test_b050_validation_errors() {
        let bad_cases = [
            // channel out of bounds
            r#"{"name":"bad","rules":[{"type":"cc","channel":0,"cc":1,"target":"lvl.1"}]}"#,
            r#"{"name":"bad","rules":[{"type":"cc","channel":17,"cc":1,"target":"lvl.1"}]}"#,
            // reversed range
            r#"{"name":"bad","rules":[{"type":"cc","channel":1,"cc":[10,5],"target":"lvl.{n}"}]}"#,
            // cc out of bounds
            r#"{"name":"bad","rules":[{"type":"cc","channel":1,"cc":128,"target":"lvl.1"}]}"#,
            // min_raw >= max_raw
            r#"{"name":"bad","rules":[{"type":"cc","channel":1,"cc":1,"target":"lvl.1","min_raw":100,"max_raw":100}]}"#,
            // missing target without ignore
            r#"{"name":"bad","rules":[{"type":"cc","channel":1,"cc":1}]}"#,
            r#"{"name":"bad","rules":[{"type":"note","channel":1,"note":60}]}"#,
            r#"{"name":"bad","rules":[{"type":"pitch_bend","channel":1}]}"#,
        ];
        for case in bad_cases {
            let mapping = SurfaceMapping::from_json_str(case).expect("json should deserialize");
            assert!(CompiledSurface::compile(&mapping).is_err(), "expected error for: {}", case);
        }
    }

    #[test]
    fn test_b050_stress_10k_events() {
        let json = r#"{
            "name": "Stress",
            "rules": [
                { "type": "cc", "channel": [1, 8], "cc": [80, 83], "target": "ch{ch}.lvl.{n}" }
            ]
        }"#;
        let compiled = CompiledSurface::compile(&SurfaceMapping::from_json_str(json).unwrap()).unwrap();
        let mut out = Vec::with_capacity(1);
        let mut mapped = 0usize;
        for i in 0..10_000u32 {
            let ev = MidiEvent::ControlChange {
                channel: ((i % 8) + 1) as u8,
                control: (80 + (i % 4)) as u8,
                value: (i % 128) as u8,
            };
            out.clear();
            compiled.map_event_into(&ev, false, &mut out);
            mapped += out.len();
        }
        assert_eq!(mapped, 10_000);
    }

    #[test]
    fn test_b050_parse_midi_message_drops_unhandled() {
        assert_eq!(parse_midi_message(&[]), None);
        assert_eq!(parse_midi_message(&[0xF8]), None);
        assert_eq!(parse_midi_message(&[0xFE]), None);
        assert_eq!(parse_midi_message(&[0xC0, 5]), None); // ProgramChange deferred
        assert_eq!(
            parse_midi_message(&[0xE0, 0x00, 0x40]),
            Some(MidiEvent::PitchBend { channel: 1, value: 8192 })
        );
    }
}

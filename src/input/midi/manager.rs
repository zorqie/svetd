use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use log::{debug, info, warn};
use midir::{MidiInput, MidiInputConnection};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::input::InputCommand;
use crate::settings::MidiSettings;
use super::parse_midi_message;
use super::surface::{CompiledSurface, SurfaceMapping};

pub type SharedMidiManager = Arc<Mutex<MidiManager>>;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiConfig {
    #[serde(default)]
    pub devices: Vec<MidiDeviceConfig>,
}

impl MidiConfig {
    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        serde_json::from_str::<MidiConfig>(contents)
            .map_err(|e| format!("Failed to parse MIDI config JSON: {}", e))
    }

    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if !path.exists() {
            info!(
                "MIDI config '{}' not found; starting with no configured MIDI devices",
                path.display()
            );
            return Ok(Self::default());
        }
        let contents = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read MIDI config '{}': {}", path.display(), e))?;
        Self::from_json_str(&contents)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiDeviceConfig {
    pub id: String,
    #[serde(rename = "match")]
    pub match_pattern: String,
    #[serde(default)]
    pub index: usize,
    pub surface: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub connect_on_boot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MidiDeviceStatus {
    pub id: String,
    #[serde(rename = "match")]
    pub match_pattern: String,
    pub index: usize,
    pub surface: String,
    pub enabled: bool,
    pub connected_port: Option<String>,
    pub last_error: Option<String>,
}

struct ManagedDevice {
    config: MidiDeviceConfig,
    surface_handle: Arc<RwLock<Arc<CompiledSurface>>>,
    connection: Option<MidiInputConnection<()>>,
    connected_port: Option<String>,
    last_error: Option<String>,
}

pub(crate) fn select_matching_port_index(
    port_names: &[String],
    pattern: &str,
    index: usize,
) -> Option<usize> {
    port_names
        .iter()
        .enumerate()
        .filter(|(_, name)| name.contains(pattern))
        .nth(index)
        .map(|(idx, _)| idx)
}

fn surface_file_path(surfaces_dir: &str, surface_name: &str) -> PathBuf {
    let trimmed = surface_name.trim();
    if trimmed.ends_with(".json") {
        Path::new(surfaces_dir).join(trimmed)
    } else {
        Path::new(surfaces_dir).join(format!("{}.json", trimmed))
    }
}

fn load_and_compile_surface(
    surfaces_dir: &str,
    surface_name: &str,
    active_mask: Option<&(HashSet<String>, HashSet<String>)>,
) -> Result<CompiledSurface, String> {
    let path = surface_file_path(surfaces_dir, surface_name);
    let mapping = SurfaceMapping::load_from_file(&path)?;
    let mut compiled = CompiledSurface::compile(&mapping)?;
    if let Some((levels, buttons)) = active_mask {
        compiled.apply_active_mask(levels, buttons);
    }
    Ok(compiled)
}

pub struct MidiManager {
    settings: MidiSettings,
    input_tx: UnboundedSender<InputCommand>,
    devices: Vec<ManagedDevice>,
    active_mask: Option<(HashSet<String>, HashSet<String>)>,
    monitor_mode: Arc<AtomicBool>,
}

impl MidiManager {
    pub fn new(settings: MidiSettings, input_tx: UnboundedSender<InputCommand>) -> Self {
        let config = match MidiConfig::load_from_file(&settings.config) {
            Ok(c) => c,
            Err(e) => {
                warn!("{}; starting with no configured MIDI devices", e);
                MidiConfig::default()
            }
        };

        let mut devices = Vec::with_capacity(config.devices.len());
        for dev_cfg in config.devices {
            let (compiled, last_error) =
                match load_and_compile_surface(&settings.surfaces_dir, &dev_cfg.surface, None) {
                    Ok(c) => (c, None),
                    Err(e) => {
                        warn!(
                            "MIDI device '{}': failed to load surface '{}': {}",
                            dev_cfg.id, dev_cfg.surface, e
                        );
                        (CompiledSurface::default(), Some(e))
                    }
                };
            devices.push(ManagedDevice {
                config: dev_cfg,
                surface_handle: Arc::new(RwLock::new(Arc::new(compiled))),
                connection: None,
                connected_port: None,
                last_error,
            });
        }

        Self {
            settings,
            input_tx,
            devices,
            active_mask: None,
            monitor_mode: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn connect_boot_devices(&mut self) {
        let boot_ids: Vec<String> = self
            .devices
            .iter()
            .filter(|d| d.config.enabled && d.config.connect_on_boot)
            .map(|d| d.config.id.clone())
            .collect();

        for id in boot_ids {
            if let Err(e) = self.connect_device(&id) {
                warn!("MIDI boot connect failed for '{}': {}", id, e);
            }
        }
    }

    pub fn list_input_ports() -> Result<Vec<String>, String> {
        let midi_in = MidiInput::new("SvetD MIDI Scan")
            .map_err(|e| format!("Failed to initialize MIDI input: {}", e))?;
        let names = midi_in
            .ports()
            .iter()
            .filter_map(|p| midi_in.port_name(p).ok())
            .collect();
        Ok(names)
    }

    pub fn connect_device(&mut self, id: &str) -> Result<String, String> {
        let dev = self
            .devices
            .iter_mut()
            .find(|d| d.config.id == id)
            .ok_or_else(|| format!("Unknown MIDI device '{}'", id))?;

        // Drop any previous connection before reconnecting
        dev.connection = None;
        dev.connected_port = None;

        let midi_in = match MidiInput::new(&format!("SvetD MIDI ({})", dev.config.id)) {
            Ok(m) => m,
            Err(e) => {
                let msg = format!("Failed to initialize MIDI input: {}", e);
                dev.last_error = Some(msg.clone());
                return Err(msg);
            }
        };

        let ports = midi_in.ports();
        let port_names: Vec<String> = ports
            .iter()
            .map(|p| midi_in.port_name(p).unwrap_or_default())
            .collect();

        let Some(port_idx) =
            select_matching_port_index(&port_names, &dev.config.match_pattern, dev.config.index)
        else {
            let msg = format!(
                "MIDI port matching '{}' (index {}) not found. Available: {:?}",
                dev.config.match_pattern, dev.config.index, port_names
            );
            dev.last_error = Some(msg.clone());
            return Err(msg);
        };

        let port = ports[port_idx].clone();
        let port_name = port_names[port_idx].clone();
        let surface_handle = dev.surface_handle.clone();
        let monitor_mode = self.monitor_mode.clone();
        let input_tx = self.input_tx.clone();
        let conn_name = format!("svetd-midi-{}", dev.config.id);
        let mut cmds: Vec<InputCommand> = Vec::with_capacity(2);

        let conn = match midi_in.connect(
            &port,
            &conn_name,
            move |_timestamp, message, _| {
                if let Some(event) = parse_midi_message(message) {
                    // debug!("MIDI Event parsed: {:?}", event);
                    let surface = surface_handle.read().unwrap().clone();
                    let monitor = monitor_mode.load(Ordering::Acquire);
                    cmds.clear();
                    surface.map_event_into(&event, monitor, &mut cmds);
                    for input_cmd in cmds.drain(..) {
                        debug!("MIDI Mapping to: {:?}", input_cmd);
                        let _ = input_tx.send(input_cmd);
                    }
                }
            },
            (),
        ) {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Failed to connect to MIDI port '{}': {}", port_name, e);
                dev.last_error = Some(msg.clone());
                return Err(msg);
            }
        };

        info!("Connected MIDI device '{}' to port '{}'", dev.config.id, port_name);
        dev.connection = Some(conn);
        dev.connected_port = Some(port_name.clone());
        dev.last_error = None;
        Ok(port_name)
    }

    pub fn disconnect_device(&mut self, id: &str) -> Result<(), String> {
        let dev = self
            .devices
            .iter_mut()
            .find(|d| d.config.id == id)
            .ok_or_else(|| format!("Unknown MIDI device '{}'", id))?;
        dev.connection = None;
        dev.connected_port = None;
        info!("Disconnected MIDI device '{}'", dev.config.id);
        Ok(())
    }

    pub fn disconnect_all(&mut self) {
        for dev in &mut self.devices {
            if dev.connection.take().is_some() {
                info!("Disconnected MIDI device '{}'", dev.config.id);
            }
            dev.connected_port = None;
        }
    }

    pub fn set_surface(&mut self, id: &str, surface_name: &str) -> Result<(), String> {
        let compiled = load_and_compile_surface(
            &self.settings.surfaces_dir,
            surface_name,
            self.active_mask.as_ref(),
        )?;
        let dev = self
            .devices
            .iter_mut()
            .find(|d| d.config.id == id)
            .ok_or_else(|| format!("Unknown MIDI device '{}'", id))?;
        *dev.surface_handle.write().unwrap() = Arc::new(compiled);
        dev.config.surface = surface_name.to_string();
        dev.last_error = None;
        info!(
            "MIDI device '{}' switched to surface '{}'",
            dev.config.id, surface_name
        );
        Ok(())
    }

    pub fn update_active_mask(
        &mut self,
        levels: HashSet<String>,
        buttons: HashSet<String>,
    ) {
        for dev in &self.devices {
            let mut updated = (**dev.surface_handle.read().unwrap()).clone();
            updated.apply_active_mask(&levels, &buttons);
            *dev.surface_handle.write().unwrap() = Arc::new(updated);
        }
        self.active_mask = Some((levels, buttons));
    }

    #[cfg(test)]
    pub(crate) fn map_for_test(
        &self,
        device_id: &str,
        event: &super::MidiEvent,
    ) -> Vec<InputCommand> {
        let mut out = Vec::new();
        if let Some(dev) = self.devices.iter().find(|d| d.config.id == device_id) {
            let surf = dev.surface_handle.read().unwrap().clone();
            surf.map_event_into(event, false, &mut out);
        }
        out
    }

    #[allow(dead_code)] // reserved for MIDI monitor / learn
    pub fn set_monitor_mode(&self, enabled: bool) {
        self.monitor_mode.store(enabled, Ordering::Release);
    }

    pub fn device_ids(&self) -> Vec<String> {
        self.devices.iter().map(|d| d.config.id.clone()).collect()
    }

    pub fn enabled_device_ids(&self) -> Vec<String> {
        self.devices
            .iter()
            .filter(|d| d.config.enabled)
            .map(|d| d.config.id.clone())
            .collect()
    }

    pub fn status(&self) -> Vec<MidiDeviceStatus> {
        self.devices
            .iter()
            .map(|d| MidiDeviceStatus {
                id: d.config.id.clone(),
                match_pattern: d.config.match_pattern.clone(),
                index: d.config.index,
                surface: d.config.surface.clone(),
                enabled: d.config.enabled,
                connected_port: d.connected_port.clone(),
                last_error: d.last_error.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::midi::MidiEvent;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn test_b051_midi_config_roundtrip_and_missing_file() {
        let json = r#"{
            "devices": [
                { "id": "mc707", "match": "MC-707", "index": 1, "surface": "mc707", "enabled": true, "connect_on_boot": false }
            ]
        }"#;
        let cfg = MidiConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.devices.len(), 1);
        assert_eq!(cfg.devices[0].id, "mc707");
        assert_eq!(cfg.devices[0].match_pattern, "MC-707");
        assert_eq!(cfg.devices[0].index, 1);
        assert!(cfg.devices[0].enabled);
        assert!(!cfg.devices[0].connect_on_boot);

        // Missing file returns empty config cleanly
        let missing = std::env::temp_dir().join(format!("svetd_missing_midi_{}.json", uuid::Uuid::new_v4()));
        let loaded = MidiConfig::load_from_file(&missing).unwrap();
        assert!(loaded.devices.is_empty());
    }

    #[test]
    fn test_b051_select_matching_port_index_windows_and_linux() {
        let ports = vec![
            "Microsoft GS Wavetable Synth 0".to_string(),
            "MC-707".to_string(),
            "2- MC-707".to_string(),
            "MC-707:MC-707 MIDI 1 20:0".to_string(),
        ];
        assert_eq!(select_matching_port_index(&ports, "MC-707", 0), Some(1));
        assert_eq!(select_matching_port_index(&ports, "MC-707", 1), Some(2));
        assert_eq!(select_matching_port_index(&ports, "MC-707", 2), Some(3));
        assert_eq!(select_matching_port_index(&ports, "MC-707", 3), None);
        assert_eq!(select_matching_port_index(&ports, "Launchpad", 0), None);
    }

    #[test]
    fn test_b051_manager_loads_mc707_mask_and_hotswap_surface() {
        let (tx, _rx) = unbounded_channel();
        let settings = MidiSettings {
            config: "config/midi.json".into(),
            surfaces_dir: "config/surfaces".into(),
        };
        let mut mgr = MidiManager::new(settings, tx);
        let status = mgr.status();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].id, "mc707");
        assert_eq!(status[0].surface, "mc707");
        assert!(status[0].last_error.is_none(), "unexpected error: {:?}", status[0].last_error);

        // Verify starter MC-707 per-channel rules compiled
        let mut out = Vec::new();
        {
            let surf = mgr.devices[0].surface_handle.read().unwrap().clone();
            surf.map_event_into(
                &MidiEvent::ControlChange { channel: 8, control: 83, value: 127 },
                false,
                &mut out,
            );
            assert_eq!(out.len(), 1);
            assert!(matches!(&out[0], InputCommand::SetLevel { target, .. } if target == "ch8.lvl.4"));
            out.clear();
            surf.map_event_into(
                &MidiEvent::NoteOn { channel: 1, note: 60, velocity: 100 },
                false,
                &mut out,
            );
            assert_eq!(out.len(), 2);
        }

        // Apply active mask: only ch1.lvl.1 active
        let levels: HashSet<String> = ["ch1.lvl.1".to_string()].into_iter().collect();
        let buttons: HashSet<String> = HashSet::new();
        mgr.update_active_mask(levels, buttons);
        {
            let surf = mgr.devices[0].surface_handle.read().unwrap().clone();
            out.clear();
            surf.map_event_into(
                &MidiEvent::ControlChange { channel: 8, control: 83, value: 127 },
                false,
                &mut out,
            );
            assert!(out.is_empty());
            surf.map_event_into(
                &MidiEvent::ControlChange { channel: 1, control: 80, value: 127 },
                false,
                &mut out,
            );
            assert_eq!(out.len(), 1);
        }

        // Hot-swap surface from temp dir and verify active mask is preserved
        let tmp_dir = std::env::temp_dir().join(format!("svetd_b051_surf_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let alt_path = tmp_dir.join("alt.json");
        fs::write(
            &alt_path,
            r#"{"name":"Alt","rules":[
                {"type":"cc","channel":1,"cc":1,"target":"ch1.lvl.1"},
                {"type":"cc","channel":1,"cc":2,"target":"ch1.lvl.2"}
            ]}"#,
        )
        .unwrap();
        mgr.settings.surfaces_dir = tmp_dir.to_string_lossy().to_string();
        mgr.set_surface("mc707", "alt").unwrap();
        assert_eq!(mgr.status()[0].surface, "alt");
        {
            let surf = mgr.devices[0].surface_handle.read().unwrap().clone();
            out.clear();
            surf.map_event_into(
                &MidiEvent::ControlChange { channel: 1, control: 1, value: 127 },
                false,
                &mut out,
            );
            assert_eq!(out.len(), 1);
            out.clear();
            surf.map_event_into(
                &MidiEvent::ControlChange { channel: 1, control: 2, value: 127 },
                false,
                &mut out,
            );
            assert!(out.is_empty(), "active mask must be preserved across set_surface");
        }
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}

use std::sync::{Arc, Mutex};
use std::thread;

use log::warn;

use crate::engine::bus::SharedDmx;
use super::artnet::spawn_artnet_output;
use super::config::{OutputDeviceConfig, OutputStatus, OutputsConfig};
use super::OutputRuntimeState;

pub type SharedOutputManager = Arc<Mutex<OutputManager>>;

struct ManagedOutput {
    config: OutputDeviceConfig,
    state: Arc<OutputRuntimeState>,
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ManagedOutput {
    fn from_config(config: OutputDeviceConfig) -> Self {
        Self {
            config,
            state: Arc::new(OutputRuntimeState::default()),
            shutdown_tx: None,
            handle: None,
        }
    }

    fn start(&mut self, dmx: SharedDmx) {
        self.stop();
        if !self.config.enabled() {
            return;
        }
        let (tx, rx) = tokio::sync::watch::channel(false);
        let handle = match &self.config {
            OutputDeviceConfig::ArtNet(cfg) => {
                spawn_artnet_output(cfg.clone(), dmx, rx, Arc::clone(&self.state))
            }
        };
        if let Some(h) = handle {
            self.shutdown_tx = Some(tx);
            self.handle = Some(h);
        }
    }

    fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(h) = self.handle.take() {
            if let Err(e) = h.join() {
                warn!(
                    "Output worker '{}' panicked during shutdown: {:?}",
                    self.config.id(),
                    e
                );
            }
        }
        self.state.set_active(false);
    }

    fn status(&self) -> OutputStatus {
        OutputStatus {
            id: self.config.id().to_string(),
            kind: self.config.kind().to_string(),
            enabled: self.config.enabled(),
            active: self.state.is_active(),
            target: self.config.target_summary(),
            routes: self.config.route_summaries(),
            last_error: self.state.last_error(),
        }
    }
}

pub struct OutputManager {
    config_path: String,
    universe_count: usize,
    dmx: Option<SharedDmx>,
    outputs: Vec<ManagedOutput>,
}

impl OutputManager {
    pub fn new(config_path: String, config: OutputsConfig) -> Self {
        let outputs = config
            .outputs
            .into_iter()
            .map(ManagedOutput::from_config)
            .collect();
        Self {
            config_path,
            universe_count: config.universe_count,
            dmx: None,
            outputs,
        }
    }

    pub fn start_all(&mut self, dmx: SharedDmx) {
        self.stop_all();
        self.dmx = Some(dmx.clone());
        for out in &mut self.outputs {
            if out.config.enabled() {
                out.start(dmx.clone());
            }
        }
    }

    pub fn stop_all(&mut self) {
        for out in &mut self.outputs {
            out.stop();
        }
    }

    pub fn status(&self) -> Vec<OutputStatus> {
        self.outputs.iter().map(ManagedOutput::status).collect()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        let out = self
            .outputs
            .iter_mut()
            .find(|o| o.config.id().eq_ignore_ascii_case(id))
            .ok_or_else(|| format!("Unknown output '{}'", id))?;
        out.config.set_enabled(enabled);
        if enabled {
            if let Some(dmx) = self.dmx.clone() {
                out.start(dmx);
            }
        } else {
            out.stop();
            out.state.clear_error();
        }
        Ok(())
    }

    pub fn restart(&mut self, id: &str) -> Result<(), String> {
        let out = self
            .outputs
            .iter_mut()
            .find(|o| o.config.id().eq_ignore_ascii_case(id))
            .ok_or_else(|| format!("Unknown output '{}'", id))?;
        if !out.config.enabled() {
            return Err(format!("Output '{}' is disabled", out.config.id()));
        }
        out.stop();
        if let Some(dmx) = self.dmx.clone() {
            out.start(dmx);
        }
        Ok(())
    }

    pub fn reload(&mut self) -> Result<(usize, Option<usize>), String> {
        let cfg = OutputsConfig::load_from_file(&self.config_path)?;
        let changed_universes = if cfg.universe_count != self.universe_count {
            Some(cfg.universe_count)
        } else {
            None
        };
        self.stop_all();
        self.outputs = cfg
            .outputs
            .into_iter()
            .map(ManagedOutput::from_config)
            .collect();
        let count = self.outputs.len();
        if let Some(dmx) = self.dmx.clone() {
            for out in &mut self.outputs {
                if out.config.enabled() {
                    out.start(dmx.clone());
                }
            }
        }
        Ok((count, changed_universes))
    }
}

impl Drop for OutputManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::config::{ArtNetConfig, ArtNetRoute};
    use artnet_protocol::ArtCommand;
    use std::net::UdpSocket;
    use std::sync::RwLock;
    use std::time::{Duration, Instant};

    #[test]
    fn test_b085_artnet_invalid_bind_does_not_panic_and_records_error() {
        let dmx: SharedDmx = Arc::new(RwLock::new(vec![[0u8; 512]; 4]));
        let cfg = OutputsConfig {
            universe_count: 4,
            outputs: vec![OutputDeviceConfig::ArtNet(ArtNetConfig {
                id: "bad_bind".into(),
                enabled: true,
                bind: "192.0.2.1".into(),
                port: 0,
                target: "127.0.0.1".into(),
                fps: 40,
                routes: vec![ArtNetRoute {
                    universe: 1,
                    port_address: 0,
                }],
            })],
        };
        let mut mgr = OutputManager::new("config/outputs.json".into(), cfg);
        mgr.start_all(dmx);

        let st = mgr.status();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].id, "bad_bind");
        assert!(st[0].enabled);
        assert!(!st[0].active);
        assert!(st[0].last_error.is_some());
    }

    #[test]
    fn test_b085_artnet_multi_universe_loopback_packets_and_shutdown() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let rx_addr = rx.local_addr().unwrap();

        let dmx: SharedDmx = Arc::new(RwLock::new(vec![[0u8; 512]; 4]));
        {
            let mut guard = dmx.write().unwrap();
            guard[0][0] = 111; // universe 1, ch 1
            guard[2][216] = 222; // universe 3, ch 217
        }

        let cfg = OutputsConfig {
            universe_count: 4,
            outputs: vec![OutputDeviceConfig::ArtNet(ArtNetConfig {
                id: "test_artnet".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port: 0,
                target: rx_addr.to_string(),
                fps: 40,
                routes: vec![
                    ArtNetRoute {
                        universe: 1,
                        port_address: 0,
                    },
                    ArtNetRoute {
                        universe: 3,
                        port_address: 2,
                    },
                ],
            })],
        };

        let mut mgr = OutputManager::new("config/outputs.json".into(), cfg);
        mgr.start_all(dmx);

        let st = mgr.status();
        assert!(st[0].active);
        assert!(st[0].last_error.is_none());

        let mut seen_p0: Vec<(u8, u8)> = Vec::new();
        let mut seen_p2: Vec<(u8, u8)> = Vec::new();
        let mut buf = [0u8; 1024];
        let deadline = Instant::now() + Duration::from_secs(2);
        while (seen_p0.len() < 2 || seen_p2.len() < 2) && Instant::now() < deadline {
            if let Ok((n, _)) = rx.recv_from(&mut buf) {
                if let Ok(ArtCommand::Output(out)) = ArtCommand::from_buffer(&buf[..n]) {
                    let pa: u16 = out.port_address.into();
                    let bytes = out.data.as_ref();
                    if pa == 0 {
                        seen_p0.push((out.sequence, bytes[0]));
                    } else if pa == 2 {
                        seen_p2.push((out.sequence, bytes[216]));
                    }
                }
            }
        }

        assert!(seen_p0.len() >= 2, "expected >=2 packets for port 0, got {:?}", seen_p0);
        assert!(seen_p2.len() >= 2, "expected >=2 packets for port 2, got {:?}", seen_p2);
        assert!(seen_p0.iter().all(|&(seq, v)| seq >= 1 && v == 111));
        assert!(seen_p2.iter().all(|&(seq, v)| seq >= 1 && v == 222));
        assert_ne!(seen_p0[0].0, seen_p0[1].0, "sequence should advance on port 0");
        assert_ne!(seen_p2[0].0, seen_p2[1].0, "sequence should advance on port 2");

        // Disable / re-enable toggle
        mgr.set_enabled("test_artnet", false).unwrap();
        assert!(!mgr.status()[0].active);
        assert!(!mgr.status()[0].enabled);

        mgr.set_enabled("test_artnet", true).unwrap();
        assert!(mgr.status()[0].active);
        assert!(mgr.status()[0].enabled);

        // Graceful stop finishes quickly
        let t0 = Instant::now();
        mgr.stop_all();
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert!(!mgr.status()[0].active);
    }
}

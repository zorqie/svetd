use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use log::{error, info, warn};
use tokio::sync::{mpsc, watch};

use crate::input::InputCommand;

use super::config::OscConfig;
use super::mapper::OscMapper;

pub type SharedOscManager = Arc<Mutex<OscManager>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OscMappingStatus {
    pub id: String,
    pub enabled: bool,
    pub rule_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OscStatus {
    pub enabled: bool,
    pub active: bool,
    pub bind: String,
    pub port: u16,
    pub bound_addr: Option<String>,
    pub mappings: Vec<OscMappingStatus>,
    pub last_error: Option<String>,
}

struct OscRuntimeState {
    active: AtomicBool,
    bound_addr: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
}

impl Default for OscRuntimeState {
    fn default() -> Self {
        Self {
            active: AtomicBool::new(false),
            bound_addr: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }
}

impl OscRuntimeState {
    fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn set_bound_addr(&self, addr: Option<String>) {
        if let Ok(mut guard) = self.bound_addr.lock() {
            *guard = addr;
        }
    }

    fn bound_addr(&self) -> Option<String> {
        self.bound_addr.lock().ok().and_then(|g| g.clone())
    }

    fn set_error(&self, err: Option<String>) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = err;
        }
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }
}

pub struct OscManager {
    config_path: String,
    config: OscConfig,
    input_tx: mpsc::UnboundedSender<InputCommand>,
    state: Arc<OscRuntimeState>,
    shutdown_tx: Option<watch::Sender<bool>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl OscManager {
    pub fn new(
        config_path: String,
        config: OscConfig,
        input_tx: mpsc::UnboundedSender<InputCommand>,
    ) -> Self {
        Self {
            config_path,
            config,
            input_tx,
            state: Arc::new(OscRuntimeState::default()),
            shutdown_tx: None,
            handle: None,
        }
    }

    pub fn start(&mut self) {
        self.stop();
        self.state.set_bound_addr(None);
        self.state.set_error(None);

        if !self.config.enabled {
            info!("OSC input is disabled");
            return;
        }

        let socket = match UdpSocket::bind((self.config.bind.as_str(), self.config.port)) {
            Ok(sock) => sock,
            Err(e) => {
                let msg = format!(
                    "Failed to bind OSC socket on {}:{}: {}",
                    self.config.bind, self.config.port, e
                );
                error!("{}", msg);
                self.state.set_error(Some(msg));
                return;
            }
        };

        if let Err(e) = socket.set_read_timeout(Some(Duration::from_millis(200))) {
            warn!("Failed to set OSC socket read timeout: {}", e);
        }

        let bound_str = socket.local_addr().ok().map(|a| a.to_string());
        info!(
            "Starting OSC listener on {}",
            bound_str.as_deref().unwrap_or("<unknown>")
        );
        self.state.set_bound_addr(bound_str);
        self.state.set_active(true);

        let mapper = OscMapper::from_config(&self.config);
        let input_tx = self.input_tx.clone();
        let state = Arc::clone(&self.state);
        let (tx, rx) = watch::channel(false);

        let handle = thread::spawn(move || {
            let mut buf = [0u8; rosc::decoder::MTU];
            loop {
                if *rx.borrow() || rx.has_changed().is_err() {
                    break;
                }
                match socket.recv_from(&mut buf) {
                    Ok((size, _addr)) => {
                        if let Ok((_, packet)) = rosc::decoder::decode_udp(&buf[..size]) {
                            for cmd in mapper.map_packet(&packet) {
                                let _ = input_tx.send(cmd);
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        continue;
                    }
                    Err(e) => {
                        let msg = format!("Error receiving from OSC socket: {}", e);
                        error!("{}", msg);
                        state.set_error(Some(msg));
                        break;
                    }
                }
            }
            state.set_active(false);
            state.set_bound_addr(None);
        });

        self.shutdown_tx = Some(tx);
        self.handle = Some(handle);
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(h) = self.handle.take() {
            if let Err(e) = h.join() {
                warn!("OSC listener thread panicked during shutdown: {:?}", e);
            }
        }
        self.state.set_active(false);
        self.state.set_bound_addr(None);
    }

    pub fn reload(&mut self) -> Result<OscStatus, String> {
        let cfg = OscConfig::load_from_file(&self.config_path)?;
        self.config = cfg;
        self.start();
        Ok(self.status())
    }

    pub fn status(&self) -> OscStatus {
        let mappings = self
            .config
            .mappings
            .iter()
            .map(|m| OscMappingStatus {
                id: m.id.clone(),
                enabled: m.enabled,
                rule_count: m.rules.len(),
            })
            .collect();
        OscStatus {
            enabled: self.config.enabled,
            active: self.state.is_active(),
            bind: self.config.bind.clone(),
            port: self.config.port,
            bound_addr: self.state.bound_addr(),
            mappings,
            last_error: self.state.last_error(),
        }
    }
}

impl Drop for OscManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputTriggerSource, PlaybackSyncAction, SyncTarget};
    use crate::store::layout_store::LayoutCategory;
    use rosc::{OscMessage, OscPacket, OscType};
    use std::time::Instant;

    fn encode_msg(addr: &str, args: Vec<OscType>) -> Vec<u8> {
        rosc::encoder::encode(&OscPacket::Message(OscMessage {
            addr: addr.to_string(),
            args,
        }))
        .unwrap()
    }

    #[test]
    fn test_b091_osc_manager_loopback_packets_reload_and_shutdown() {
        let mut cfg = OscConfig::load_from_file("config/osc.json").unwrap();
        cfg.bind = "127.0.0.1".into();
        cfg.port = 0;

        let tmp_cfg = std::env::temp_dir().join(format!(
            "svetd_b091_osc_{}.json",
            uuid::Uuid::new_v4()
        ));
        let tmp_path = tmp_cfg.to_string_lossy().to_string();
        std::fs::write(&tmp_cfg, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut mgr = OscManager::new(tmp_path, cfg, tx);
        mgr.start();

        let st = mgr.status();
        assert!(st.enabled && st.active && st.last_error.is_none());
        let addr = st.bound_addr.expect("listener must record bound address");

        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        for (osc_addr, args) in [
            ("/LS/Level/PB/1", vec![OscType::Float(255.0)]),
            ("/LS/Go/PB/1", vec![OscType::Float(1.0)]),
            ("/LS/Executor/1/2/1", vec![OscType::Float(1.0)]),
            ("/SV/PB/1/Next", vec![OscType::Float(1.0)]),
            ("/SV/Exec/2", vec![OscType::Float(1.0)]),
            ("/SV/Global/tempo", vec![OscType::Float(128.0)]),
        ] {
            sender.send_to(&encode_msg(osc_addr, args), &addr).unwrap();
        }

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while received.len() < 6 && Instant::now() < deadline {
            match rx.try_recv() {
                Ok(cmd) => received.push(cmd),
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
        assert_eq!(
            received,
            vec![
                InputCommand::Direct {
                    target: SyncTarget::Playback {
                        id: "1".into(),
                        action: PlaybackSyncAction::Level,
                    },
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                },
                InputCommand::Direct {
                    target: SyncTarget::Playback {
                        id: "1".into(),
                        action: PlaybackSyncAction::Go,
                    },
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                },
                InputCommand::Grid {
                    grid: LayoutCategory::Executors,
                    page: 1,
                    row: 1,
                    col: 2,
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                },
                InputCommand::Direct {
                    target: SyncTarget::Playback {
                        id: "1".into(),
                        action: PlaybackSyncAction::Next,
                    },
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                },
                InputCommand::Direct {
                    target: SyncTarget::Executor { id: "2".into() },
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                },
                InputCommand::Direct {
                    target: SyncTarget::GlobalParam {
                        name: "tempo".into(),
                    },
                    value: 128.0,
                    source: InputTriggerSource::Osc,
                },
            ]
        );

        // Invalid reload keeps current listener running
        std::fs::write(&tmp_cfg, "{ invalid json").unwrap();
        assert!(mgr.reload().is_err());
        assert!(mgr.status().active);

        // Reloading with enabled=false stops listener cleanly
        std::fs::write(&tmp_cfg, r#"{"enabled":false,"mappings":[]}"#).unwrap();
        let st_off = mgr.reload().expect("valid disabled reload");
        assert!(!st_off.enabled && !st_off.active && st_off.bound_addr.is_none());

        // Shutdown is fast and idempotent
        let t0 = Instant::now();
        mgr.stop();
        mgr.stop();
        assert!(t0.elapsed() < Duration::from_secs(2));

        let _ = std::fs::remove_file(&tmp_cfg);
    }

    #[test]
    fn test_b091_osc_manager_invalid_bind_and_disabled_start() {
        let (tx, _rx) = mpsc::unbounded_channel();

        // Disabled config does not bind or error
        let mut disabled = OscManager::new("missing.json".into(), OscConfig::default(), tx.clone());
        disabled.start();
        let st = disabled.status();
        assert!(!st.enabled && !st.active && st.last_error.is_none());

        // Invalid bind address does not panic and records error
        let bad_cfg = OscConfig {
            enabled: true,
            bind: "256.256.256.256".into(),
            port: 8001,
            mappings: Vec::new(),
        };
        let mut bad = OscManager::new("missing.json".into(), bad_cfg, tx);
        bad.start();
        let st = bad.status();
        assert!(st.enabled && !st.active && st.last_error.is_some());
    }
}

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use artnet_protocol::{ArtCommand, Output, PaddedData, PortAddress};
use log::{debug, error, info, warn};

use crate::engine::bus::SharedDmx;
use super::config::{ArtNetConfig, DEFAULT_ARTNET_PORT};
use super::OutputRuntimeState;

const ERROR_LOG_INTERVAL: Duration = Duration::from_secs(5);
const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(50);

struct ResolvedRoute {
    universe: u16,
    port_address: PortAddress,
}

fn resolve_target_addr(target: &str) -> String {
    if target.parse::<SocketAddr>().is_ok() {
        target.to_string()
    } else {
        format!("{}:{}", target, DEFAULT_ARTNET_PORT)
    }
}

fn sleep_interruptible(dur: Duration, shutdown: &tokio::sync::watch::Receiver<bool>) -> bool {
    let deadline = Instant::now() + dur;
    loop {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(SHUTDOWN_POLL_SLICE));
    }
}

pub fn spawn_artnet_output(
    cfg: ArtNetConfig,
    dmx: SharedDmx,
    shutdown: tokio::sync::watch::Receiver<bool>,
    state: Arc<OutputRuntimeState>,
) -> Option<thread::JoinHandle<()>> {
    let mut valid_routes = Vec::with_capacity(cfg.routes.len());
    for route in &cfg.routes {
        if route.universe == 0 {
            warn!(
                "Art-Net output '{}': skipping invalid universe 0 (universes are 1-based)",
                cfg.id
            );
            continue;
        }
        match PortAddress::try_from(route.port_address) {
            Ok(port_address) => valid_routes.push(ResolvedRoute {
                universe: route.universe,
                port_address,
            }),
            Err(_) => {
                warn!(
                    "Art-Net output '{}': skipping invalid port_address {} for universe {}",
                    cfg.id, route.port_address, route.universe
                );
            }
        }
    }

    let bind_addr = format!("{}:{}", cfg.bind, cfg.port);
    let socket = match UdpSocket::bind(&bind_addr) {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("Failed to bind Art-Net socket on '{}': {}", bind_addr, e);
            error!("Art-Net output '{}': {}", cfg.id, msg);
            state.set_error(msg);
            state.set_active(false);
            return None;
        }
    };

    if let Err(e) = socket.set_broadcast(true) {
        debug!("Art-Net output '{}': could not enable broadcast: {}", cfg.id, e);
    }
    if let Err(e) = socket.set_nonblocking(true) {
        debug!("Art-Net output '{}': could not enable non-blocking mode: {}", cfg.id, e);
    }

    let target_addr = resolve_target_addr(&cfg.target);
    let fps = cfg.fps.clamp(1, 44);
    let frame_interval = Duration::from_secs_f64(1.0 / (fps as f64));
    let id = cfg.id.clone();

    state.set_active(true);
    state.clear_error();
    info!(
        "Started Art-Net output '{}' ({} -> {}, {} fps, {} routes)",
        id,
        socket
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| bind_addr.clone()),
        target_addr,
        fps,
        valid_routes.len()
    );

    Some(thread::spawn(move || {
        let mut snapshots = vec![[0u8; 512]; valid_routes.len()];
        let mut sequences = vec![1u8; valid_routes.len()];
        let mut consecutive_errors: u64 = 0;
        let mut last_warn_at: Option<Instant> = None;

        loop {
            if *shutdown.borrow() || shutdown.has_changed().is_err() {
                break;
            }

            // Snapshot routed universes and release the lock before encoding, sending, logging, or sleeping.
            {
                let readable = dmx.read().unwrap();
                for (idx, route) in valid_routes.iter().enumerate() {
                    let u_idx = (route.universe - 1) as usize;
                    snapshots[idx] = readable.get(u_idx).copied().unwrap_or([0u8; 512]);
                }
            }

            for (idx, route) in valid_routes.iter().enumerate() {
                let output = Output {
                    sequence: sequences[idx],
                    port_address: route.port_address,
                    data: PaddedData::from(snapshots[idx].to_vec()),
                    ..Default::default()
                };
                sequences[idx] = if sequences[idx] == 255 {
                    1
                } else {
                    sequences[idx] + 1
                };

                let pkt = match ArtCommand::Output(output).write_to_buffer() {
                    Ok(buf) => buf,
                    Err(e) => {
                        warn!(
                            "Art-Net output '{}': failed to encode universe {}: {:?}",
                            id, route.universe, e
                        );
                        continue;
                    }
                };

                match socket.send_to(&pkt, &target_addr) {
                    Ok(_) => {
                        if consecutive_errors > 0 {
                            info!(
                                "Art-Net output '{}': recovered after {} consecutive send error(s)",
                                id, consecutive_errors
                            );
                            consecutive_errors = 0;
                            last_warn_at = None;
                            state.clear_error();
                        }
                    }
                    Err(err) => {
                        consecutive_errors += 1;
                        let should_log = last_warn_at
                            .map(|t| t.elapsed() >= ERROR_LOG_INTERVAL)
                            .unwrap_or(true);
                        if should_log {
                            let msg = format!(
                                "Send error to '{}' (consecutive: {}): {}",
                                target_addr, consecutive_errors, err
                            );
                            warn!("Art-Net output '{}': {}", id, msg);
                            state.set_error(msg);
                            last_warn_at = Some(Instant::now());
                        }
                    }
                }
            }

            if !sleep_interruptible(frame_interval, &shutdown) {
                break;
            }
        }

        state.set_active(false);
        info!("Stopped Art-Net output '{}'", id);
    }))
}

use std::net::UdpSocket;
use std::thread;
use std::time::Duration;

use log::{debug, error, warn};
use rosc::{OscPacket, OscType};
use crate::engine::bus::EngineBus;
use crate::input::{InputCommand, InputTriggerSource};

pub fn start_osc_thread(
    settings: crate::settings::OscSettings,
    bus: EngineBus,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> thread::JoinHandle<()> {
    let osc_socket = UdpSocket::bind((settings.bind_address.as_str(), settings.port))
        .expect("Could not bind on OSC port");
    if let Err(e) = osc_socket.set_read_timeout(Some(Duration::from_millis(200))) {
        warn!("Failed to set OSC socket read timeout: {}", e);
    }
    debug!("Starting OSC listener: {:?}", osc_socket.local_addr());

    let mut buf = [0u8; rosc::decoder::MTU];

    thread::spawn(move || {
        loop {
            if *shutdown.borrow() || shutdown.has_changed().is_err() {
                break;
            }
            match osc_socket.recv_from(&mut buf) {
                Ok((size, _addr)) => {
                    if let Ok((_, packet)) = rosc::decoder::decode_udp(&buf[..size]) {
                        handle_packet(packet, &bus.inputs);
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(e) => {
                    error!("Error receiving from OSC socket: {}", e);
                    break;
                }
            }
        }
    })
}

fn handle_packet(packet: OscPacket, input_tx: &tokio::sync::mpsc::UnboundedSender<InputCommand>) {
    match packet {
        OscPacket::Message(msg) => {
            let addr: Vec<&str> = msg.addr.split("/").collect();
            debug!("Got OSC: {:?}", msg);
            if addr.len() > 1 && addr[1] == "LS" {
                match (addr.len(), addr[2]) {
                    (3, "DBO") => {
                        let OscType::Float(on) = msg.args[0] else { return; };
                        let _ = input_tx.send(InputCommand::SetButton {
                            target: addr[2].to_string(),
                            pressed: on == 1.0,
                            source: InputTriggerSource::Osc,
                        });
                    }
                    (4, "Level") => {
                        let level = match msg.args[0] {
                            OscType::Float(f) => f,
                            _ => 0.0,
                        };
                        let _ = input_tx.send(InputCommand::SetLevel {
                            target: addr[3].to_string(),
                            value: level / 255.0,
                            source: InputTriggerSource::Osc,
                        });
                    }
                    (5, "Level") => {
                        let OscType::Float(level) = msg.args[0] else { return; };
                        let _ = input_tx.send(InputCommand::SetLevel {
                            target: format!("{}{}", addr[3], addr[4]),
                            value: level / 255.0, // LS sends 0..255.0 but we use 0..1.0 internallly
                            source: InputTriggerSource::Osc,
                        });
                    }
                    (5, button) => {
                        let OscType::Float(on) = msg.args[0] else { return; };
                        debug!("{}--flash-----{}{}", button, addr[3], addr[4]);
                        let _ = input_tx.send(InputCommand::SetButton {
                            target: format!("{}{}", addr[3], addr[4]),
                            pressed: on == 1.0,
                            source: InputTriggerSource::Osc,
                        });
                    }
                    (6, "Executor") => {
                        let OscType::Float(on) = msg.args[0] else { return; };
                        // debug!("Exec: {:?}={:?}", addr, on);
                        let _ = input_tx.send(InputCommand::SetButton {
                            target: format!("Exec {}.{}.{}", addr[3], addr[5], addr[4]), // note: LS sends page/col/row but we expect page/row/col
                            pressed: on == 1.0,
                            source: InputTriggerSource::Osc,
                        });
                    }
                    _ => {
                        debug!("Unhandled OSC address pattern: {:?}", addr);
                    }
                }
            }
        }
        OscPacket::Bundle(bundle) => {
            for packet in bundle.content {
                handle_packet(packet, input_tx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn test_b082_osc_thread_shuts_down_cleanly() {
        let (bus, _receivers) = EngineBus::new();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let settings = crate::settings::OscSettings {
            bind_address: "127.0.0.1".into(),
            port: 0,
        };

        let handle = start_osc_thread(settings, bus, shutdown_rx);
        std::thread::sleep(Duration::from_millis(20));

        let t0 = Instant::now();
        shutdown_tx.send(true).unwrap();
        handle.join().expect("OSC thread should exit cleanly");
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "OSC thread shutdown took too long: {:?}",
            t0.elapsed()
        );
    }
}

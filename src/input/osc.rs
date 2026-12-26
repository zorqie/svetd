use std::net::UdpSocket;
use std::sync::Arc;
use std::thread;

use log::{debug, error};
use rosc::{OscPacket, OscType};
use crate::engine::bus::EngineBus;
use crate::input::{InputCommand, InputTriggerSource};

pub fn start_osc_thread(
    settings: crate::settings::OscSettings,
    bus: EngineBus,
) {
    let osc_socket = Arc::new(
        UdpSocket::bind((settings.bind_address.as_str(), settings.port))
            .expect("Could not bind on OSC port"),
    );
    debug!("Starting OSC listener: {:?}", osc_socket.local_addr());

    let mut buf = [0u8; rosc::decoder::MTU];

    thread::spawn(move || {
        loop {
            match osc_socket.recv_from(&mut buf) {
                Ok((size, _addr)) => {
                    if let Ok((_, packet)) = rosc::decoder::decode_udp(&buf[..size]) {
                        handle_packet(packet, &bus.inputs);
                    }
                }
                Err(e) => {
                    error!("Error receiving from OSC socket: {}", e);
                    break;
                }
            }
        }
    });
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

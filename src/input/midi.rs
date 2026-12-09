use std::thread;
use midir::MidiInput;
use log::{info, debug, warn, error};
use crate::engine::bus::EngineBus;
use crate::input::{InputCommand, InputTriggerSource};

#[derive(Debug, Clone)]
pub enum MidiEvent {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8, velocity: u8 },
    ControlChange { channel: u8, control: u8, value: u8 },
    PitchBend { channel: u8, value: u16 },
    Other { status: u8, data1: u8, data2: u8 },
}

pub fn start_midi_thread(
    settings: crate::settings::MidiSettings,
    bus: EngineBus,
) {
    thread::spawn(move || {
        let midi_in = match MidiInput::new("SvetD MIDI Input") {
            Ok(m) => m,
            Err(e) => {
                error!("Failed to initialize MIDI input: {}", e);
                return;
            }
        };

        let ports = midi_in.ports();
        let mut target_port = None;
        let mut available_names = Vec::new();

        for port in &ports {
            if let Ok(name) = midi_in.port_name(port) {
                available_names.push(name.clone());
                if name.contains(&settings.device_name) {
                    target_port = Some(port.clone());
                    break;
                }
            }
        }

        let port = match target_port {
            Some(p) => p,
            None => {
                warn!(
                    "MIDI device matching '{}' not found. Available devices: {:?}",
                    settings.device_name, available_names
                );
                return;
            }
        };

        let port_name = midi_in.port_name(&port).unwrap_or_default();
        info!("Connecting to MIDI port: {}", port_name);

        let input_tx = bus.inputs;
        let _conn = match midi_in.connect(
            &port,
            "svetd-midi-read-conn",
            move |_timestamp, message, _| {
                if let Some(event) = parse_midi_message(message) {
                    debug!("MIDI Event parsed: {:?}", event);
                    if let Some(input_cmd) = map_midi_event_to_command(&event) {
                        debug!("MIDI Mapping to: {:?}", input_cmd);
                        let _ = input_tx.send(input_cmd);
                    }
                }
            },
            (),
        ) {
            Ok(conn) => conn,
            Err(e) => {
                error!("Failed to connect to MIDI port: {}", e);
                return;
            }
        };

        // Keep the thread alive while the connection is active
        loop {
            thread::sleep(std::time::Duration::from_millis(1000));
        }
    });
}

fn parse_midi_message(message: &[u8]) -> Option<MidiEvent> {
    if message.is_empty() {
        return None;
    }

    let status = message[0];
    // Ignore real-time timing clock (0xF8) and active sensing (0xFE) to prevent log spam
    if status == 0xF8 || status == 0xFE {
        return None;
    }
    let event_type = status & 0xF0;
    let channel = (status & 0x0F) + 1;

    match event_type {
        0x90 => {
            if message.len() >= 3 {
                let note = message[1];
                let velocity = message[2];
                if velocity == 0 {
                    Some(MidiEvent::NoteOff { channel, note, velocity })
                } else {
                    Some(MidiEvent::NoteOn { channel, note, velocity })
                }
            } else {
                None
            }
        }
        0x80 => {
            if message.len() >= 3 {
                let note = message[1];
                let velocity = message[2];
                Some(MidiEvent::NoteOff { channel, note, velocity })
            } else {
                None
            }
        }
        0xB0 => {
            if message.len() >= 3 {
                let control = message[1];
                let value = message[2];
                Some(MidiEvent::ControlChange { channel, control, value })
            } else {
                None
            }
        }
        0xE0 => {
            if message.len() >= 3 {
                let lsb = message[1] as u16;
                let msb = message[2] as u16;
                let value = (msb << 7) | lsb;
                Some(MidiEvent::PitchBend { channel, value })
            } else {
                None
            }
        }
        _ => {
            let data1 = if message.len() >= 2 { message[1] } else { 0 };
            let data2 = if message.len() >= 3 { message[2] } else { 0 };
            Some(MidiEvent::Other { status, data1, data2 })
        }
    }
}

fn map_midi_event_to_command(event: &MidiEvent) -> Option<InputCommand> {
    match event {
        // Fallback default rule 1: CC 1..=30 on Channel 1 map to PB1..=PB30 levels
        MidiEvent::ControlChange { channel: 1, control, value } if *control >= 1 && *control <= 30 => {
            Some(InputCommand::SetLevel {
                target: format!("PB{}", control),
                value: *value as f32 / 127.0,
                source: InputTriggerSource::Midi,
            })
        }
        // Fallback default rule 2: Note numbers 60..=89 on Channel 1 map to PB1..=PB30 Flash buttons
        MidiEvent::NoteOn { channel: 1, note, velocity: _ } if *note >= 60 && *note <= 89 => {
            let pb_num = note - 60 + 1;
            Some(InputCommand::SetButton {
                target: format!("PB{}", pb_num),
                pressed: true,
                source: InputTriggerSource::Midi,
            })
        }
        MidiEvent::NoteOff { channel: 1, note, velocity: _ } if *note >= 60 && *note <= 89 => {
            let pb_num = note - 60 + 1;
            Some(InputCommand::SetButton {
                target: format!("PB{}", pb_num),
                pressed: false,
                source: InputTriggerSource::Midi,
            })
        }
        _ => None,
    }
}

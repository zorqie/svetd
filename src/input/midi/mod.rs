pub mod manager;
pub mod surface;

#[allow(unused_imports)]
pub use manager::{MidiConfig, MidiDeviceStatus, MidiManager, SharedMidiManager};
#[allow(unused_imports)]
pub use surface::{CompiledSurface, SurfaceMapping};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiEvent {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8 },
    ControlChange { channel: u8, control: u8, value: u8 },
    PitchBend { channel: u8, value: u16 },
}

pub(crate) fn parse_midi_message(message: &[u8]) -> Option<MidiEvent> {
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
                    Some(MidiEvent::NoteOff { channel, note })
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
                Some(MidiEvent::NoteOff { channel, note })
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
        _ => None,
    }
}

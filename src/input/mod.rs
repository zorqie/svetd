pub mod osc;
pub mod parser;
pub mod cli;
pub mod display;
pub mod web;
pub mod midi;

#[derive(Debug, Clone, PartialEq)]
pub enum InputTriggerSource {
    Osc,
    Midi,
    WebSocket,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputCommand {
    SetLevel {
        target: String,
        value: f32, // Normalized 0.0..=1.0
        source: InputTriggerSource,
    },
    SetButton {
        target: String,
        pressed: bool,
        source: InputTriggerSource,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SyncEvent {
    Level {
        target: String,
        value: f32, // Normalized 0.0..=1.0
    },
    Button {
        target: String,
        pressed: bool,
    },
}

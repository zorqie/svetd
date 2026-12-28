use std::sync::{Arc, RwLock};

use tokio::sync::{broadcast, mpsc};

use crate::engine::command::SystemCommand;
use crate::engine::events::{EngineEvent, EngineSnapshot};
use crate::input::{InputCommand, SyncEvent};

pub const DEFAULT_UNIVERSE_COUNT: usize = 4;
pub type SharedDmx = Arc<RwLock<Vec<[u8; 512]>>>;

#[derive(Clone)]
pub struct EngineBus {
    pub commands: mpsc::UnboundedSender<Vec<SystemCommand>>,
    pub inputs: mpsc::UnboundedSender<InputCommand>,
    pub sync: broadcast::Sender<SyncEvent>,
    pub events: broadcast::Sender<EngineEvent>,
    pub state: Arc<RwLock<EngineSnapshot>>,
    pub dmx: SharedDmx,
}

pub struct BusReceivers {
    pub commands: mpsc::UnboundedReceiver<Vec<SystemCommand>>,
    pub inputs: mpsc::UnboundedReceiver<InputCommand>,
}

impl EngineBus {
    #[cfg(test)]
    pub fn new() -> (Self, BusReceivers) {
        Self::new_with_universes(DEFAULT_UNIVERSE_COUNT)
    }

    pub fn new_with_universes(universe_count: usize) -> (Self, BusReceivers) {
        let universe_count = universe_count.max(1);
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let (inputs_tx, inputs_rx) = mpsc::unbounded_channel();
        let (sync_tx, _) = broadcast::channel(256);
        let (events_tx, _) = broadcast::channel(256);

        let bus = Self {
            commands: commands_tx,
            inputs: inputs_tx,
            sync: sync_tx,
            events: events_tx,
            state: Arc::new(RwLock::new(EngineSnapshot::default())),
            dmx: Arc::new(RwLock::new(vec![[0u8; 512]; universe_count])),
        };
        let receivers = BusReceivers {
            commands: commands_rx,
            inputs: inputs_rx,
        };
        (bus, receivers)
    }
}

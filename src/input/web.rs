use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use log::debug;
use serde::Deserialize;
use serde_json::json;
use socketioxide::{SocketIo, extract::SocketRef};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tokio::sync::Notify;
use tower_http::cors::CorsLayer;


use crate::engine::bus::EngineBus;
use crate::engine::events::EngineEvent;
use crate::engine::SharedFixtures;
use crate::store::show::Show;

#[derive(Deserialize)]
struct ConsoleReqForm {
    command: String,
}

#[derive(Deserialize)]
struct ConsoleReq {
    form: ConsoleReqForm,
}

#[derive(Deserialize, Debug)]
struct SocketInputPayload {
    path: String,
    value: Option<f32>,
}

fn parse_socket_input(
    path: &str,
    value: f32,
    sender_sid: Option<String>,
) -> Option<crate::input::InputCommand> {
    let target = crate::input::SyncTarget::from_path(path)?;
    debug!("Path: {path}, value: {value}");
    Some(crate::input::InputCommand::Direct {
        target,
        value,
        source: crate::input::InputTriggerSource::WebSocket(sender_sid),
    })
}

const SYNC_ROOM: &str = "sync";

fn parse_dmx_room(room: &str) -> Option<u16> {
    room.trim().strip_prefix("dmx:")?.parse::<u16>().ok()
}

struct SubscriptionGate {
    count: AtomicUsize,
    wake: Notify,
}

impl SubscriptionGate {
    fn new() -> Self {
        Self {
            count: AtomicUsize::new(0),
            wake: Notify::new(),
        }
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    fn increment(&self) -> usize {
        let prev = self.count.fetch_add(1, Ordering::AcqRel);
        if prev == 0 {
            self.wake.notify_one();
        }
        prev + 1
    }

    fn decrement(&self) -> usize {
        let prev = self
            .count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| Some(c.saturating_sub(1)))
            .unwrap_or(0);
        prev.saturating_sub(1)
    }

    async fn wait_for_subscribers(&self) {
        loop {
            let notified = self.wake.notified();
            if self.count.load(Ordering::Acquire) > 0 {
                return;
            }
            notified.await;
        }
    }
}

struct DmxSubscriptionGates {
    total: SubscriptionGate,
    per_universe: Vec<AtomicUsize>,
}

impl DmxSubscriptionGates {
    fn new(universe_count: usize) -> Self {
        let n = universe_count.max(1);
        Self {
            total: SubscriptionGate::new(),
            per_universe: (0..n).map(|_| AtomicUsize::new(0)).collect(),
        }
    }

    fn is_valid_universe(&self, u: u16) -> bool {
        u >= 1 && (u as usize) <= self.per_universe.len()
    }

    fn total_count(&self) -> usize {
        self.total.count()
    }

    fn universe_subscribers(&self, u: u16) -> usize {
        if !self.is_valid_universe(u) {
            return 0;
        }
        self.per_universe[(u - 1) as usize].load(Ordering::Acquire)
    }

    fn increment_universe(&self, u: u16) {
        if self.is_valid_universe(u) {
            self.per_universe[(u - 1) as usize].fetch_add(1, Ordering::AcqRel);
            self.total.increment();
        }
    }

    fn decrement_universe(&self, u: u16) {
        if self.is_valid_universe(u) {
            let _ = self.per_universe[(u - 1) as usize].fetch_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |c| Some(c.saturating_sub(1)),
            );
            self.total.decrement();
        }
    }

    async fn wait_for_subscribers(&self) {
        self.total.wait_for_subscribers().await;
    }
}

#[derive(Default)]
struct SocketSubscriptions {
    rooms: Mutex<HashSet<String>>,
}

impl SocketSubscriptions {
    fn subscribe(
        &self,
        room: &str,
        dmx_gates: &DmxSubscriptionGates,
        sync_gate: &SubscriptionGate,
    ) -> Option<String> {
        if let Some(u) = parse_dmx_room(room) {
            if !dmx_gates.is_valid_universe(u) {
                return None;
            }
            let canonical = format!("dmx:{}", u);
            let inserted = self.rooms.lock().unwrap().insert(canonical.clone());
            if inserted {
                dmx_gates.increment_universe(u);
            }
            Some(canonical)
        } else if room.trim().eq_ignore_ascii_case(SYNC_ROOM) {
            let inserted = self.rooms.lock().unwrap().insert(SYNC_ROOM.to_string());
            if inserted {
                let _ = sync_gate.increment();
            }
            Some(SYNC_ROOM.to_string())
        } else {
            None
        }
    }

    fn unsubscribe(
        &self,
        room: &str,
        dmx_gates: &DmxSubscriptionGates,
        sync_gate: &SubscriptionGate,
    ) -> Option<String> {
        if let Some(u) = parse_dmx_room(room) {
            if !dmx_gates.is_valid_universe(u) {
                return None;
            }
            let canonical = format!("dmx:{}", u);
            if self.rooms.lock().unwrap().remove(&canonical) {
                dmx_gates.decrement_universe(u);
                Some(canonical)
            } else {
                None
            }
        } else if room.trim().eq_ignore_ascii_case(SYNC_ROOM)
            && self.rooms.lock().unwrap().remove(SYNC_ROOM)
        {
            let _ = sync_gate.decrement();
            Some(SYNC_ROOM.to_string())
        } else {
            None
        }
    }

    fn clear_on_disconnect(
        &self,
        dmx_gates: &DmxSubscriptionGates,
        sync_gate: &SubscriptionGate,
    ) {
        let mut guard = self.rooms.lock().unwrap();
        for room in guard.drain() {
            if let Some(u) = parse_dmx_room(&room) {
                dmx_gates.decrement_universe(u);
            } else if room == SYNC_ROOM {
                let _ = sync_gate.decrement();
            }
        }
    }
}

async fn wait_for_shutdown(rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

pub fn start_web_server(
    settings: crate::settings::WebSettings,
    show: Arc<Show>,
    fixtures: SharedFixtures,
    bus: EngineBus,
    parser_state: crate::input::parser::SharedParserState,
    midi_manager: crate::input::midi::SharedMidiManager,
    output_manager: crate::output::manager::SharedOutputManager,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return;
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let (layer, io) = SocketIo::new_layer();

            let universe_count = bus.dmx.read().unwrap().len().max(1);
            let show_ns = show.clone();
            let fixtures_ns = fixtures.clone();
            let bus_ns = bus.clone();
            let midi_ns = midi_manager.clone();
            let outputs_ns = output_manager.clone();
            let dmx_gates = Arc::new(DmxSubscriptionGates::new(universe_count));
            let dmx_gates_ns = dmx_gates.clone();
            let sync_gate = Arc::new(SubscriptionGate::new());
            let sync_gate_ns = sync_gate.clone();

            io.ns("/", async move |socket: SocketRef| {
                let init_msg = {
                    let current_fixtures = fixtures_ns.read().unwrap().clone();
                    let current_state = bus_ns.state.read().unwrap().clone();
                    let current_midi = midi_ns.lock().unwrap().status();
                    let current_outputs = outputs_ns.lock().unwrap().status();
                    crate::input::display::init_payload(
                        &show_ns,
                        &current_fixtures,
                        current_state,
                        current_midi,
                        current_outputs,
                        universe_count,
                    )
                };

                let _ = socket.emit("init", &init_msg);

                let subs = Arc::new(SocketSubscriptions::default());

                let subs_sub = subs.clone();
                let dmx_gates_sub = dmx_gates_ns.clone();
                let sync_gate_sub = sync_gate_ns.clone();
                let dmx_sub = bus_ns.dmx.clone();
                socket.on(
                    "subscribe",
                    async move |socket: SocketRef, socketioxide::extract::Data(room): socketioxide::extract::Data<String>| {
                        if let Some(canonical_room) =
                            subs_sub.subscribe(&room, &dmx_gates_sub, &sync_gate_sub)
                        {
                            socket.join(canonical_room.clone());
                            if let Some(u) = parse_dmx_room(&canonical_room) {
                                let snapshot = {
                                    let guard = dmx_sub.read().unwrap();
                                    Bytes::copy_from_slice(
                                        guard
                                            .get((u - 1) as usize)
                                            .map(|frame| frame.as_slice())
                                            .unwrap_or(&[]),
                                    )
                                };
                                let _ = socket.emit("dmx", &snapshot);
                            }
                        } else {
                            log::warn!("Ignoring unknown subscribe room '{}'", room);
                        }
                    },
                );

                let subs_unsub = subs.clone();
                let dmx_gates_unsub = dmx_gates_ns.clone();
                let sync_gate_unsub = sync_gate_ns.clone();
                socket.on(
                    "unsubscribe",
                    async move |socket: SocketRef, socketioxide::extract::Data(room): socketioxide::extract::Data<String>| {
                        if let Some(canonical_room) =
                            subs_unsub.unsubscribe(&room, &dmx_gates_unsub, &sync_gate_unsub)
                        {
                            socket.leave(canonical_room);
                        }
                    },
                );

                let subs_disc = subs.clone();
                let dmx_gates_disc = dmx_gates_ns.clone();
                let sync_gate_disc = sync_gate_ns.clone();
                socket.on_disconnect(async move |_socket: SocketRef| {
                    subs_disc.clear_on_disconnect(&dmx_gates_disc, &sync_gate_disc);
                });

                // Setup raw WebSocket input triggers
                let input_tx_inner = bus_ns.inputs.clone();
                socket.on("input", async move |socket: SocketRef, socketioxide::extract::Data(payload): socketioxide::extract::Data<SocketInputPayload>| {
                    if let Some(cmd) = parse_socket_input(
                        &payload.path,
                        payload.value.unwrap_or(0.0),
                        Some(socket.id.to_string()),
                    ) {
                        let _ = input_tx_inner.send(cmd);
                    }
                });
            });

            // Broadcast lifecycle ("live"), programmer ("pgm"), and reload ("init") events
            let io_events = io.clone();
            let show_events = show.clone();
            let fixtures_events = fixtures.clone();
            let state_events = bus.state.clone();
            let midi_events = midi_manager.clone();
            let outputs_events = output_manager.clone();
            let mut event_rx = bus.events.subscribe();
            let mut shutdown_events = shutdown.clone();
            let events_task = tokio::spawn(async move {
                loop {
                    let event_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_events) => break,
                        res = event_rx.recv() => res,
                    };
                    match event_res {
                        Ok(event) => match event {
                            EngineEvent::CueState { id, state } => {
                                let _ = io_events
                                    .emit("live", &json!({ "kind": "cue", "id": id, "state": state }))
                                    .await;
                            }
                            EngineEvent::CueListState { id, state, step } => {
                                let _ = io_events
                                    .emit("live", &json!({ "kind": "cuelist", "id": id, "state": state, "step": step }))
                                    .await;
                            }
                            EngineEvent::StepState { list, index, cue, state } => {
                                let _ = io_events
                                    .emit("live", &json!({ "kind": "step", "list": list, "index": index, "cue": cue, "state": state }))
                                    .await;
                            }
                            EngineEvent::ProgrammerChanged { commands, rows } => {
                                let _ = io_events
                                    .emit("pgm", &json!({ "commands": commands, "rows": rows }))
                                    .await;
                            }
                            EngineEvent::ShowReloaded => {
                                let init_msg = {
                                    let current_fixtures = fixtures_events.read().unwrap().clone();
                                    let current_state = state_events.read().unwrap().clone();
                                    let current_midi = midi_events.lock().unwrap().status();
                                    let current_outputs = outputs_events.lock().unwrap().status();
                                    crate::input::display::init_payload(
                                        &show_events,
                                        &current_fixtures,
                                        current_state,
                                        current_midi,
                                        current_outputs,
                                        universe_count,
                                    )
                                };
                                let _ = io_events.emit("init", &init_msg).await;
                            }
                            EngineEvent::Warn(msg) => {
                                let _ = io_events.emit("warn", &msg).await;
                            }
                            EngineEvent::Info(msg) => {
                                let _ = io_events.emit("info", &msg).await;
                            }
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            log::warn!("Web event stream lagged by {} events", n);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            // Broadcast subscribed DMX universes at ~30 Hz as binary frames to "dmx:<u1>", only when changed
            let io_dmx = io.clone();
            let dmx_data_broadcast = bus.dmx.clone();
            let dmx_gates_broadcast = dmx_gates.clone();
            let mut shutdown_dmx = shutdown.clone();
            let dmx_task = tokio::spawn(async move {
                let mut last_sent: Vec<Option<Bytes>> = vec![None; universe_count];
                'dmx: loop {
                    if dmx_gates_broadcast.total_count() == 0 {
                        for slot in &mut last_sent {
                            *slot = None;
                        }
                        tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut shutdown_dmx) => break 'dmx,
                            _ = dmx_gates_broadcast.wait_for_subscribers() => {}
                        }
                    }

                    let mut interval = tokio::time::interval(Duration::from_millis(33));
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_dmx) => break 'dmx,
                        _ = interval.tick() => {}
                    }

                    while dmx_gates_broadcast.total_count() > 0 {
                        tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut shutdown_dmx) => break 'dmx,
                            _ = interval.tick() => {}
                        }
                        if dmx_gates_broadcast.total_count() == 0 {
                            break;
                        }
                        let to_emit: Vec<(u16, Bytes)> = {
                            let guard = dmx_data_broadcast.read().unwrap();
                            let mut batch = Vec::new();
                            for u_idx in 0..universe_count {
                                let u = (u_idx + 1) as u16;
                                if dmx_gates_broadcast.universe_subscribers(u) == 0 {
                                    last_sent[u_idx] = None;
                                    continue;
                                }
                                let Some(frame) = guard.get(u_idx) else {
                                    continue;
                                };
                                let unchanged = last_sent[u_idx]
                                    .as_ref()
                                    .is_some_and(|prev| prev.as_ref() == frame.as_slice());
                                if unchanged {
                                    continue;
                                }
                                let snapshot = Bytes::copy_from_slice(frame.as_slice());
                                last_sent[u_idx] = Some(snapshot.clone());
                                batch.push((u, snapshot));
                            }
                            batch
                        };
                        for (u, snapshot) in to_emit {
                            let _ = io_dmx
                                .within(format!("dmx:{}", u))
                                .emit("dmx", &snapshot)
                                .await;
                        }
                    }
                }
            });

            // Broadcast SyncEvents from engine to subscribed "sync" room clients
            let io_sync = io.clone();
            let sync_gate_broadcast = sync_gate.clone();
            let mut sync_rx = bus.sync.subscribe();
            let mut shutdown_sync = shutdown.clone();
            let sync_task = tokio::spawn(async move {
                loop {
                    let sync_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_sync) => break,
                        res = sync_rx.recv() => res,
                    };
                    match sync_res {
                        Ok(event) => {
                            if sync_gate_broadcast.count() == 0 {
                                continue;
                            }
                            let payload = json!({
                                "path": event.target.to_path(),
                                "value": event.value,
                            });
                            match &event.source {
                                crate::input::InputTriggerSource::WebSocket(Some(sender_sid)) => {
                                    let _ = io_sync
                                        .within(SYNC_ROOM)
                                        .except(sender_sid.clone())
                                        .emit("sync", &payload)
                                        .await;
                                }
                                _ => {
                                    let _ = io_sync
                                        .within(SYNC_ROOM)
                                        .emit("sync", &payload)
                                        .await;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            if sync_gate_broadcast.count() > 0 {
                                log::warn!("Web sync stream lagged by {} events", n);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            let cmd_tx = bus.commands.clone();
            let parser_state_console = parser_state.clone();
            let events_console = bus.events.clone();
            let app = Router::new()
                .route(
                    "/console",
                    post(move |Json(payload): Json<ConsoleReq>| {
                        let cmd = payload.form.command;

                        match crate::input::parser::parse_command_line(&cmd, &parser_state_console) {
                            Ok(Some(cmds)) => {
                                let _ = cmd_tx.send(cmds);
                            }
                            Ok(None) => {}
                            Err(e) => {
                                log::warn!("Console command error '{}': {}", cmd, e);
                                let _ = events_console.send(EngineEvent::Warn(format!("'{}': {}", cmd, e)));
                            }
                        }
                        async { "OK" }
                    }),
                )
                .layer(layer)
                .layer(CorsLayer::permissive());

            if let Ok(listener) = tokio::net::TcpListener::bind(&settings.bind_address).await {
                log::info!("Web server listening on {}", settings.bind_address);
                let mut shutdown_srv = shutdown.clone();
                let mut shutdown_wait = shutdown.clone();
                let mut serve_handle = tokio::spawn(async move {
                    let _ = axum::serve(listener, app)
                        .with_graceful_shutdown(async move {
                            wait_for_shutdown(&mut shutdown_srv).await;
                        })
                        .await;
                });

                tokio::select! {
                    _ = &mut serve_handle => {}
                    _ = wait_for_shutdown(&mut shutdown_wait) => {
                        io.close().await;
                        if tokio::time::timeout(Duration::from_secs(2), &mut serve_handle)
                            .await
                            .is_err()
                        {
                            serve_handle.abort();
                        }
                    }
                }
            } else {
                log::error!("Failed to bind web server to {}", settings.bind_address);
            }

            // Give background tasks a brief window to finish cleanly, then abort if still running
            let bg_join = async {
                let _ = events_task.await;
                let _ = dmx_task.await;
                let _ = sync_task.await;
            };
            let _ = tokio::time::timeout(Duration::from_millis(500), bg_join).await;
        });
        rt.shutdown_timeout(Duration::from_secs(1));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::InputCommand;

    #[test]
    fn test_socket_input_and_sync_roundtrip() {
        use crate::input::{InputTriggerSource, PlaybackSyncAction, SyncTarget};

        for (path, val, expected_target) in [
            (
                "/PB/1/Level",
                0.5,
                SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Level,
                },
            ),
            (
                "/PB/2/Flash",
                1.0,
                SyncTarget::Playback {
                    id: "2".into(),
                    action: PlaybackSyncAction::Flash,
                },
            ),
            (
                "/PB/1/Next",
                1.0,
                SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Next,
                },
            ),
            (
                "/PB/1/Go",
                1.0,
                SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Go,
                },
            ),
            (
                "/PB/1/Stop",
                1.0,
                SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Stop,
                },
            ),
            (
                "/PB/1/Pause",
                1.0,
                SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Pause,
                },
            ),
            (
                "/PB/1/Prev",
                1.0,
                SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Prev,
                },
            ),
            (
                "/Exec/1",
                1.0,
                SyncTarget::Executor { id: "1".into() },
            ),
            (
                "/Global/tempo",
                128.0,
                SyncTarget::GlobalParam {
                    name: "tempo".into(),
                },
            ),
        ] {
            let cmd = parse_socket_input(path, val, Some("sid-42".into()))
                .unwrap_or_else(|| panic!("expected {} to parse", path));
            match cmd {
                InputCommand::Direct {
                    target,
                    value,
                    source,
                } => {
                    assert_eq!(target, expected_target);
                    assert!((value - val).abs() < 1e-5);
                    assert_eq!(source, InputTriggerSource::WebSocket(Some("sid-42".into())));
                    assert_eq!(target.to_path(), path);
                }
                other => panic!("unexpected cmd: {:?}", other),
            }
        }

        // Legacy paths and paths without leading `/` are rejected
        for legacy in [
            "PB/Level/1",
            "PB/Flash/2",
            "Exec/1/1/1",
            "DBO",
            "/DBO",
            "PB/1/Level",
            "Exec/x1",
            "Global/tempo",
            "/PB//Level",
            "/PB/1/Unknown",
            "/Exec/",
            "/Global/",
            "/Global/tempo/extra",
        ] {
            assert!(
                parse_socket_input(legacy, 1.0, None).is_none(),
                "expected legacy/invalid path '{}' to be rejected",
                legacy
            );
        }
    }

    #[test]
    fn test_dmx_room_parsing_and_subscription_gate() {
        assert_eq!(parse_dmx_room("dmx:0"), Some(0));
        assert_eq!(parse_dmx_room(" dmx:0 "), Some(0));
        assert_eq!(parse_dmx_room("dmx:1"), Some(1));
        assert_eq!(parse_dmx_room("dmx:"), None);
        assert_eq!(parse_dmx_room("other"), None);

        let dmx_gates = DmxSubscriptionGates::new(4);
        let sync_gate = SubscriptionGate::new();
        assert_eq!(dmx_gates.total_count(), 0);
        assert_eq!(sync_gate.count(), 0);

        let s1 = SocketSubscriptions::default();
        let s2 = SocketSubscriptions::default();

        // Valid 1-based universes (1..=4); 0 and >4 rejected
        assert_eq!(s1.subscribe("dmx:0", &dmx_gates, &sync_gate), None);
        assert_eq!(s1.subscribe("dmx:5", &dmx_gates, &sync_gate), None);
        assert_eq!(s1.subscribe("foo", &dmx_gates, &sync_gate), None);
        assert_eq!(dmx_gates.total_count(), 0);

        // Subscribing twice on the same socket only increments once
        assert_eq!(
            s1.subscribe("dmx:1", &dmx_gates, &sync_gate),
            Some("dmx:1".to_string())
        );
        assert_eq!(dmx_gates.total_count(), 1);
        assert_eq!(dmx_gates.universe_subscribers(1), 1);
        assert_eq!(
            s1.subscribe(" dmx:1 ", &dmx_gates, &sync_gate),
            Some("dmx:1".to_string())
        );
        assert_eq!(dmx_gates.total_count(), 1);
        assert_eq!(dmx_gates.universe_subscribers(1), 1);

        // Second universe tracked independently
        assert_eq!(
            s1.subscribe("dmx:3", &dmx_gates, &sync_gate),
            Some("dmx:3".to_string())
        );
        assert_eq!(dmx_gates.total_count(), 2);
        assert_eq!(dmx_gates.universe_subscribers(3), 1);

        // "sync" room (case-insensitive / trimmed) tracks independently from DMX gates
        assert_eq!(
            s1.subscribe(" SYNC ", &dmx_gates, &sync_gate),
            Some("sync".to_string())
        );
        assert_eq!(sync_gate.count(), 1);
        assert_eq!(
            s1.subscribe("sync", &dmx_gates, &sync_gate),
            Some("sync".to_string())
        );
        assert_eq!(sync_gate.count(), 1);

        // Second socket subscribes to dmx:1 and sync
        assert_eq!(
            s2.subscribe("dmx:1", &dmx_gates, &sync_gate),
            Some("dmx:1".to_string())
        );
        assert_eq!(
            s2.subscribe("sync", &dmx_gates, &sync_gate),
            Some("sync".to_string())
        );
        assert_eq!(dmx_gates.universe_subscribers(1), 2);
        assert_eq!(dmx_gates.universe_subscribers(3), 1);
        assert_eq!(dmx_gates.total_count(), 3);
        assert_eq!(sync_gate.count(), 2);

        // Unsubscribing s1 decrements only its rooms; duplicate unsubscribe is a no-op
        assert_eq!(
            s1.unsubscribe("dmx:1", &dmx_gates, &sync_gate),
            Some("dmx:1".to_string())
        );
        assert_eq!(dmx_gates.universe_subscribers(1), 1);
        assert_eq!(s1.unsubscribe("dmx:1", &dmx_gates, &sync_gate), None);
        assert_eq!(
            s1.unsubscribe("dmx:3", &dmx_gates, &sync_gate),
            Some("dmx:3".to_string())
        );
        assert_eq!(dmx_gates.universe_subscribers(3), 0);
        assert_eq!(
            s1.unsubscribe("sync", &dmx_gates, &sync_gate),
            Some("sync".to_string())
        );
        assert_eq!(sync_gate.count(), 1);
        assert_eq!(s1.unsubscribe("sync", &dmx_gates, &sync_gate), None);

        // Disconnecting s2 drains both rooms and decrements gates to 0
        s2.clear_on_disconnect(&dmx_gates, &sync_gate);
        assert_eq!(dmx_gates.total_count(), 0);
        assert_eq!(dmx_gates.universe_subscribers(1), 0);
        assert_eq!(sync_gate.count(), 0);
        // Repeated disconnect cleanup never underflows
        s2.clear_on_disconnect(&dmx_gates, &sync_gate);
        assert_eq!(dmx_gates.total_count(), 0);
        assert_eq!(sync_gate.count(), 0);

        // Async wake on 0 -> 1 transition
        let gates_arc = Arc::new(DmxSubscriptionGates::new(4));
        let gates_wait = gates_arc.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async move {
            let waiter = tokio::spawn(async move {
                gates_wait.wait_for_subscribers().await;
            });
            tokio::task::yield_now().await;
            gates_arc.increment_universe(2);
            assert_eq!(gates_arc.total_count(), 1);
            assert_eq!(gates_arc.universe_subscribers(2), 1);
            tokio::time::timeout(Duration::from_millis(200), waiter)
                .await
                .expect("wait_for_subscribers should wake promptly on 0 -> 1")
                .unwrap();
            gates_arc.decrement_universe(2);
            assert_eq!(gates_arc.total_count(), 0);
        });
    }

    #[test]
    fn test_b082_web_server_shuts_down_cleanly() {
        let (bus, _receivers) = EngineBus::new();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let show = Arc::new(Show::default());
        let fixtures: SharedFixtures = Arc::new(std::sync::RwLock::new(Arc::new(
            std::collections::HashMap::new(),
        )));
        let parser_state = Arc::new(Mutex::new(crate::input::parser::ParserState::default()));
        let missing_cfg = std::env::temp_dir()
            .join(format!("svetd_b082_web_midi_{}.json", uuid::Uuid::new_v4()))
            .to_string_lossy()
            .to_string();
        let midi_manager = Arc::new(Mutex::new(crate::input::midi::MidiManager::new(
            crate::settings::MidiSettings {
                config: missing_cfg,
                surfaces_dir: "config/surfaces".into(),
            },
            bus.inputs.clone(),
        )));
        let settings = crate::settings::WebSettings {
            bind_address: "127.0.0.1:0".into(),
        };

        let output_manager = Arc::new(Mutex::new(crate::output::manager::OutputManager::new(
            "config/outputs.json".into(),
            crate::output::config::OutputsConfig::default(),
        )));
        let handle = start_web_server(
            settings,
            show,
            fixtures,
            bus,
            parser_state,
            midi_manager,
            output_manager,
            shutdown_rx,
        );
        std::thread::sleep(Duration::from_millis(50));

        let t0 = std::time::Instant::now();
        shutdown_tx.send(true).unwrap();
        handle.join().expect("Web server thread should exit cleanly");
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "Web server shutdown took too long: {:?}",
            t0.elapsed()
        );
    }
}

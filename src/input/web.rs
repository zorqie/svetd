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

const DMX_ROOM_U0: &str = "dmx:0";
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

#[derive(Default)]
struct SocketSubscriptions {
    rooms: Mutex<HashSet<String>>,
}

impl SocketSubscriptions {
    fn subscribe(
        &self,
        room: &str,
        dmx_gate: &SubscriptionGate,
        sync_gate: &SubscriptionGate,
    ) -> Option<&'static str> {
        if parse_dmx_room(room) == Some(0) {
            let inserted = self
                .rooms
                .lock()
                .unwrap()
                .insert(DMX_ROOM_U0.to_string());
            if inserted {
                let _ = dmx_gate.increment();
            }
            Some(DMX_ROOM_U0)
        } else if room.trim().eq_ignore_ascii_case(SYNC_ROOM) {
            let inserted = self.rooms.lock().unwrap().insert(SYNC_ROOM.to_string());
            if inserted {
                let _ = sync_gate.increment();
            }
            Some(SYNC_ROOM)
        } else {
            None
        }
    }

    fn unsubscribe(
        &self,
        room: &str,
        dmx_gate: &SubscriptionGate,
        sync_gate: &SubscriptionGate,
    ) -> Option<&'static str> {
        if parse_dmx_room(room) == Some(0) && self.rooms.lock().unwrap().remove(DMX_ROOM_U0) {
            let _ = dmx_gate.decrement();
            Some(DMX_ROOM_U0)
        } else if room.trim().eq_ignore_ascii_case(SYNC_ROOM)
            && self.rooms.lock().unwrap().remove(SYNC_ROOM)
        {
            let _ = sync_gate.decrement();
            Some(SYNC_ROOM)
        } else {
            None
        }
    }

    fn clear_on_disconnect(&self, dmx_gate: &SubscriptionGate, sync_gate: &SubscriptionGate) {
        let mut guard = self.rooms.lock().unwrap();
        if guard.remove(DMX_ROOM_U0) {
            let _ = dmx_gate.decrement();
        }
        if guard.remove(SYNC_ROOM) {
            let _ = sync_gate.decrement();
        }
        guard.clear();
    }
}

pub fn start_web_server(
    settings: crate::settings::WebSettings,
    show: Arc<Show>,
    fixtures: SharedFixtures,
    bus: EngineBus,
    parser_state: crate::input::parser::SharedParserState,
    midi_manager: crate::input::midi::SharedMidiManager,
) {
    thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let (layer, io) = SocketIo::new_layer();

            let show_ns = show.clone();
            let fixtures_ns = fixtures.clone();
            let bus_ns = bus.clone();
            let midi_ns = midi_manager.clone();
            let dmx_gate = Arc::new(SubscriptionGate::new());
            let dmx_gate_ns = dmx_gate.clone();
            let sync_gate = Arc::new(SubscriptionGate::new());
            let sync_gate_ns = sync_gate.clone();

            io.ns("/", async move |socket: SocketRef| {
                let init_msg = {
                    let current_fixtures = fixtures_ns.read().unwrap().clone();
                    let current_state = bus_ns.state.read().unwrap().clone();
                    let current_midi = midi_ns.lock().unwrap().status();
                    crate::input::display::init_payload(
                        &show_ns,
                        &current_fixtures,
                        current_state,
                        current_midi,
                    )
                };

                let _ = socket.emit("init", &init_msg);

                let subs = Arc::new(SocketSubscriptions::default());

                let subs_sub = subs.clone();
                let dmx_gate_sub = dmx_gate_ns.clone();
                let sync_gate_sub = sync_gate_ns.clone();
                let dmx_sub = bus_ns.dmx.clone();
                socket.on(
                    "subscribe",
                    async move |socket: SocketRef, socketioxide::extract::Data(room): socketioxide::extract::Data<String>| {
                        if let Some(canonical_room) =
                            subs_sub.subscribe(&room, &dmx_gate_sub, &sync_gate_sub)
                        {
                            socket.join(canonical_room);
                            if canonical_room == DMX_ROOM_U0 {
                                let snapshot = Bytes::copy_from_slice(&dmx_sub.read().unwrap());
                                let _ = socket.emit("dmx", &snapshot);
                            }
                        } else {
                            log::warn!("Ignoring unknown subscribe room '{}'", room);
                        }
                    },
                );

                let subs_unsub = subs.clone();
                let dmx_gate_unsub = dmx_gate_ns.clone();
                let sync_gate_unsub = sync_gate_ns.clone();
                socket.on(
                    "unsubscribe",
                    async move |socket: SocketRef, socketioxide::extract::Data(room): socketioxide::extract::Data<String>| {
                        if let Some(canonical_room) =
                            subs_unsub.unsubscribe(&room, &dmx_gate_unsub, &sync_gate_unsub)
                        {
                            socket.leave(canonical_room);
                        }
                    },
                );

                let subs_disc = subs.clone();
                let dmx_gate_disc = dmx_gate_ns.clone();
                let sync_gate_disc = sync_gate_ns.clone();
                socket.on_disconnect(async move |_socket: SocketRef| {
                    subs_disc.clear_on_disconnect(&dmx_gate_disc, &sync_gate_disc);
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
            let mut event_rx = bus.events.subscribe();
            tokio::spawn(async move {
                loop {
                    match event_rx.recv().await {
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
                                    crate::input::display::init_payload(
                                        &show_events,
                                        &current_fixtures,
                                        current_state,
                                        current_midi,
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

            // Broadcast DMX universe at ~30 Hz as a binary frame to "dmx:0", only when subscribed and changed
            let io_dmx = io.clone();
            let dmx_data_broadcast = bus.dmx.clone();
            let dmx_gate_broadcast = dmx_gate.clone();
            tokio::spawn(async move {
                let mut last_sent = Bytes::new();
                loop {
                    if dmx_gate_broadcast.count() == 0 {
                        last_sent = Bytes::new();
                        dmx_gate_broadcast.wait_for_subscribers().await;
                    }

                    let mut interval = tokio::time::interval(Duration::from_millis(33));
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    interval.tick().await;

                    while dmx_gate_broadcast.count() > 0 {
                        interval.tick().await;
                        if dmx_gate_broadcast.count() == 0 {
                            break;
                        }
                        let snapshot = {
                            let guard = dmx_data_broadcast.read().unwrap();
                            if !last_sent.is_empty() && guard.as_slice() == last_sent.as_ref() {
                                continue;
                            }
                            Bytes::copy_from_slice(&guard)
                        };
                        let _ = io_dmx.within(DMX_ROOM_U0).emit("dmx", &snapshot).await;
                        last_sent = snapshot;
                    }
                }
            });

            // Broadcast SyncEvents from engine to subscribed "sync" room clients
            let io_sync = io.clone();
            let sync_gate_broadcast = sync_gate.clone();
            let mut sync_rx = bus.sync.subscribe();
            tokio::spawn(async move {
                loop {
                    match sync_rx.recv().await {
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
                let _ = axum::serve(listener, app).await;
            } else {
                log::error!("Failed to bind web server to {}", settings.bind_address);
            }
        });
    });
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

        let dmx_gate = SubscriptionGate::new();
        let sync_gate = SubscriptionGate::new();
        assert_eq!(dmx_gate.count(), 0);
        assert_eq!(sync_gate.count(), 0);

        let s1 = SocketSubscriptions::default();
        let s2 = SocketSubscriptions::default();

        // Subscribing twice on the same socket only increments once
        assert_eq!(s1.subscribe("dmx:0", &dmx_gate, &sync_gate), Some("dmx:0"));
        assert_eq!(dmx_gate.count(), 1);
        assert_eq!(sync_gate.count(), 0);
        assert_eq!(s1.subscribe("dmx:0", &dmx_gate, &sync_gate), Some("dmx:0"));
        assert_eq!(dmx_gate.count(), 1);

        // "sync" room (case-insensitive / trimmed) tracks independently from "dmx:0"
        assert_eq!(s1.subscribe(" SYNC ", &dmx_gate, &sync_gate), Some("sync"));
        assert_eq!(sync_gate.count(), 1);
        assert_eq!(s1.subscribe("sync", &dmx_gate, &sync_gate), Some("sync"));
        assert_eq!(sync_gate.count(), 1);
        assert_eq!(dmx_gate.count(), 1);

        // Unknown / unimplemented rooms are ignored
        assert_eq!(s1.subscribe("dmx:1", &dmx_gate, &sync_gate), None);
        assert_eq!(s1.subscribe("foo", &dmx_gate, &sync_gate), None);
        assert_eq!(dmx_gate.count(), 1);
        assert_eq!(sync_gate.count(), 1);

        // Second socket increments both gates to 2
        assert_eq!(s2.subscribe("dmx:0", &dmx_gate, &sync_gate), Some("dmx:0"));
        assert_eq!(s2.subscribe("sync", &dmx_gate, &sync_gate), Some("sync"));
        assert_eq!(dmx_gate.count(), 2);
        assert_eq!(sync_gate.count(), 2);

        // Unsubscribing s1 decrements to 1; duplicate unsubscribe is a no-op
        assert_eq!(s1.unsubscribe("dmx:0", &dmx_gate, &sync_gate), Some("dmx:0"));
        assert_eq!(dmx_gate.count(), 1);
        assert_eq!(s1.unsubscribe("dmx:0", &dmx_gate, &sync_gate), None);
        assert_eq!(dmx_gate.count(), 1);
        assert_eq!(s1.unsubscribe("sync", &dmx_gate, &sync_gate), Some("sync"));
        assert_eq!(sync_gate.count(), 1);
        assert_eq!(s1.unsubscribe("sync", &dmx_gate, &sync_gate), None);
        assert_eq!(sync_gate.count(), 1);

        // Disconnecting s2 drains both rooms and decrements both gates to 0
        s2.clear_on_disconnect(&dmx_gate, &sync_gate);
        assert_eq!(dmx_gate.count(), 0);
        assert_eq!(sync_gate.count(), 0);
        // Repeated disconnect cleanup never underflows
        s2.clear_on_disconnect(&dmx_gate, &sync_gate);
        assert_eq!(dmx_gate.count(), 0);
        assert_eq!(sync_gate.count(), 0);

        // Async wake on 0 -> 1 transition
        let gate_arc = Arc::new(SubscriptionGate::new());
        let gate_wait = gate_arc.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async move {
            let waiter = tokio::spawn(async move {
                gate_wait.wait_for_subscribers().await;
            });
            tokio::task::yield_now().await;
            assert_eq!(gate_arc.increment(), 1);
            tokio::time::timeout(Duration::from_millis(200), waiter)
                .await
                .expect("wait_for_subscribers should wake promptly on 0 -> 1")
                .unwrap();
            assert_eq!(gate_arc.decrement(), 0);
        });
    }
}

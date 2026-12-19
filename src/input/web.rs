use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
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

fn sync_button_path(target: &str) -> String {
    if target.starts_with("PB") {
        format!("PB/Flash/{}", &target[2..])
    } else if let Some(rest) = target.strip_prefix("Exec ") {
        format!("Exec/{}", rest.replace('.', "/"))
    } else {
        target.to_string()
    }
}

fn parse_socket_input(path: &str, value: f32) -> Option<crate::input::InputCommand> {
    // log::debug!("parse_socket_input: {} = {}", path, value);
    let parts: Vec<&str> = path.split('/').collect();
    if parts.is_empty() {
        return None;
    }
    
    match (parts.len(), parts[0]) {
        (1, "DBO") => Some(crate::input::InputCommand::SetButton {
            target: "DBO".to_string(),
            pressed: value == 1.0,
            source: crate::input::InputTriggerSource::WebSocket,
        }),
        (2, "Level") => Some(crate::input::InputCommand::SetLevel {
            target: parts[1].to_string(),
            value,
            source: crate::input::InputTriggerSource::WebSocket,
        }),
        (3, "PB") if parts[1] == "Level" => Some(crate::input::InputCommand::SetLevel {
            target: format!("PB{}", parts[2]),
            value,
            source: crate::input::InputTriggerSource::WebSocket,
        }),
        (3, "PB") if parts[1] == "Flash" => Some(crate::input::InputCommand::SetButton {
            target: format!("PB{}", parts[2]),
            pressed: value == 1.0,
            source: crate::input::InputTriggerSource::WebSocket,
        }),
        (4, "Exec") => Some(crate::input::InputCommand::SetButton {
            target: format!("Exec {}.{}.{}", parts[1], parts[2], parts[3]),
            pressed: value == 1.0,
            source: crate::input::InputTriggerSource::WebSocket,
        }),
        _ => None,
    }
}

const DMX_ROOM_U0: &str = "dmx:0";

fn parse_dmx_room(room: &str) -> Option<u16> {
    room.trim().strip_prefix("dmx:")?.parse::<u16>().ok()
}

struct DmxSubscriptionGate {
    count: AtomicUsize,
    wake: Notify,
}

impl DmxSubscriptionGate {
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
    fn subscribe(&self, room: &str, gate: &DmxSubscriptionGate) -> Option<&'static str> {
        if parse_dmx_room(room) == Some(0) {
            let inserted = self
                .rooms
                .lock()
                .unwrap()
                .insert(DMX_ROOM_U0.to_string());
            if inserted {
                let _ = gate.increment();
            }
            Some(DMX_ROOM_U0)
        } else {
            None
        }
    }

    fn unsubscribe(&self, room: &str, gate: &DmxSubscriptionGate) -> Option<&'static str> {
        if parse_dmx_room(room) == Some(0) && self.rooms.lock().unwrap().remove(DMX_ROOM_U0) {
            let _ = gate.decrement();
            Some(DMX_ROOM_U0)
        } else {
            None
        }
    }

    fn clear_on_disconnect(&self, gate: &DmxSubscriptionGate) {
        let mut guard = self.rooms.lock().unwrap();
        if guard.remove(DMX_ROOM_U0) {
            let _ = gate.decrement();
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
) {
    thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let (layer, io) = SocketIo::new_layer();

            let show_ns = show.clone();
            let fixtures_ns = fixtures.clone();
            let bus_ns = bus.clone();
            let dmx_gate = Arc::new(DmxSubscriptionGate::new());
            let dmx_gate_ns = dmx_gate.clone();

            io.ns("/", async move |socket: SocketRef| {
                let init_msg = {
                    let current_fixtures = fixtures_ns.read().unwrap().clone();
                    let current_state = bus_ns.state.read().unwrap().clone();
                    crate::input::display::init_payload(&show_ns, &current_fixtures, current_state)
                };

                let _ = socket.emit("init", &init_msg);

                let subs = Arc::new(SocketSubscriptions::default());

                let subs_sub = subs.clone();
                let gate_sub = dmx_gate_ns.clone();
                let dmx_sub = bus_ns.dmx.clone();
                socket.on(
                    "subscribe",
                    async move |socket: SocketRef, socketioxide::extract::Data(room): socketioxide::extract::Data<String>| {
                        if let Some(canonical_room) = subs_sub.subscribe(&room, &gate_sub) {
                            socket.join(canonical_room);
                            let snapshot = Bytes::copy_from_slice(&dmx_sub.read().unwrap());
                            let _ = socket.emit("dmx", &snapshot);
                        } else {
                            log::warn!("Ignoring unknown subscribe room '{}'", room);
                        }
                    },
                );

                let subs_unsub = subs.clone();
                let gate_unsub = dmx_gate_ns.clone();
                socket.on(
                    "unsubscribe",
                    async move |socket: SocketRef, socketioxide::extract::Data(room): socketioxide::extract::Data<String>| {
                        if let Some(canonical_room) = subs_unsub.unsubscribe(&room, &gate_unsub) {
                            socket.leave(canonical_room);
                        }
                    },
                );

                let subs_disc = subs.clone();
                let gate_disc = dmx_gate_ns.clone();
                socket.on_disconnect(async move |_socket: SocketRef| {
                    subs_disc.clear_on_disconnect(&gate_disc);
                });

                // Setup raw WebSocket input triggers
                let input_tx_inner = bus_ns.inputs.clone();
                socket.on("input", async move |socketioxide::extract::Data(payload): socketioxide::extract::Data<SocketInputPayload>| {
                    if let Some(cmd) = parse_socket_input(&payload.path, payload.value.unwrap_or(0.0)) {
                        let _ = input_tx_inner.send(cmd);
                    }
                });
            });

            // Broadcast lifecycle ("live"), programmer ("pgm"), and reload ("init") events
            let io_events = io.clone();
            let show_events = show.clone();
            let fixtures_events = fixtures.clone();
            let state_events = bus.state.clone();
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
                                    crate::input::display::init_payload(
                                        &show_events,
                                        &current_fixtures,
                                        current_state,
                                    )
                                };
                                let _ = io_events.emit("init", &init_msg).await;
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

            // Broadcast SyncEvents from engine to all sockets
            let io_sync = io.clone();
            let mut sync_rx = bus.sync.subscribe();
            tokio::spawn(async move {
                loop {
                    match sync_rx.recv().await {
                        Ok(event) => match event {
                            crate::input::SyncEvent::Level { target, value } => {
                                let path = if target.starts_with("PB") {
                                    format!("PB/Level/{}", &target[2..])
                                } else {
                                    format!("Level/{}", target)
                                };
                                let _ = io_sync.emit("sync", &json!({ "path": path, "value": value })).await;
                            }
                            crate::input::SyncEvent::Button { target, pressed } => {
                                let path = sync_button_path(&target);
                                let _ = io_sync.emit("sync", &json!({ "path": path, "value": if pressed { 1.0 } else { 0.0 } })).await;
                            }
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            log::warn!("Web sync stream lagged by {} events", n);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            let cmd_tx = bus.commands.clone();
            let parser_state_console = parser_state.clone();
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
        let exec_cmd = parse_socket_input("Exec/1/1/1", 1.0).unwrap();
        assert!(matches!(
            &exec_cmd,
            InputCommand::SetButton { target, pressed: true, .. } if target == "Exec 1.1.1"
        ));
        assert_eq!(sync_button_path("Exec 1.1.1"), "Exec/1/1/1");

        let pb_flash = parse_socket_input("PB/Flash/2", 1.0).unwrap();
        assert!(matches!(
            &pb_flash,
            InputCommand::SetButton { target, pressed: true, .. } if target == "PB2"
        ));
        assert_eq!(sync_button_path("PB2"), "PB/Flash/2");

        let pb_lvl = parse_socket_input("PB/Level/3", 0.5).unwrap();
        assert!(matches!(
            &pb_lvl,
            InputCommand::SetLevel { target, value, .. } if target == "PB3" && (*value - 0.5).abs() < 1e-5
        ));

        let dbo = parse_socket_input("DBO", 1.0).unwrap();
        assert!(matches!(
            &dbo,
            InputCommand::SetButton { target, pressed: true, .. } if target == "DBO"
        ));
        assert_eq!(sync_button_path("DBO"), "DBO");
    }

    #[test]
    fn test_dmx_room_parsing_and_subscription_gate() {
        assert_eq!(parse_dmx_room("dmx:0"), Some(0));
        assert_eq!(parse_dmx_room(" dmx:0 "), Some(0));
        assert_eq!(parse_dmx_room("dmx:1"), Some(1));
        assert_eq!(parse_dmx_room("dmx:"), None);
        assert_eq!(parse_dmx_room("other"), None);

        let gate = DmxSubscriptionGate::new();
        assert_eq!(gate.count(), 0);

        let s1 = SocketSubscriptions::default();
        let s2 = SocketSubscriptions::default();

        // Subscribing twice on the same socket only increments once
        assert_eq!(s1.subscribe("dmx:0", &gate), Some("dmx:0"));
        assert_eq!(gate.count(), 1);
        assert_eq!(s1.subscribe("dmx:0", &gate), Some("dmx:0"));
        assert_eq!(gate.count(), 1);

        // Unknown / unimplemented rooms are ignored
        assert_eq!(s1.subscribe("dmx:1", &gate), None);
        assert_eq!(s1.subscribe("foo", &gate), None);
        assert_eq!(gate.count(), 1);

        // Second socket increments count to 2
        assert_eq!(s2.subscribe("dmx:0", &gate), Some("dmx:0"));
        assert_eq!(gate.count(), 2);

        // Unsubscribing s1 decrements to 1; duplicate unsubscribe is a no-op
        assert_eq!(s1.unsubscribe("dmx:0", &gate), Some("dmx:0"));
        assert_eq!(gate.count(), 1);
        assert_eq!(s1.unsubscribe("dmx:0", &gate), None);
        assert_eq!(gate.count(), 1);

        // Disconnecting s2 drains room and decrements to 0
        s2.clear_on_disconnect(&gate);
        assert_eq!(gate.count(), 0);
        // Repeated disconnect cleanup never underflows
        s2.clear_on_disconnect(&gate);
        assert_eq!(gate.count(), 0);

        // Async wake on 0 -> 1 transition
        let gate_arc = Arc::new(DmxSubscriptionGate::new());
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

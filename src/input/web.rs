use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::json;
use socketioxide::{SocketIo, extract::SocketRef};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;
use tower_http::cors::CorsLayer;


use crate::store::cue_store::CueStore;
use crate::store::group_store::GroupStore;
use crate::store::layout_store::LayoutStore;
use crate::store::preset_store::PresetStore;
use crate::engine::fixture::Fixture;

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

fn parse_socket_input(path: &str, value: f32) -> Option<crate::input::InputCommand> {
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

pub fn start_web_server(
    settings: crate::settings::WebSettings,
    fixtures: Arc<HashMap<String, Arc<Fixture>>>,
    cue_store: Arc<RwLock<CueStore>>,
    group_store: Arc<RwLock<GroupStore>>,
    layout_store: Arc<RwLock<LayoutStore>>,
    executor_store: Arc<RwLock<crate::store::executor_store::ExecutorStore>>,
    preset_store: Arc<RwLock<PresetStore>>,
    sys_tx: crossbeam_channel::Sender<Vec<crate::engine::command::SystemCommand>>,
    dmx_data: Arc<RwLock<Vec<u8>>>,
    input_tx: crossbeam_channel::Sender<crate::input::InputCommand>,
    sync_rx: crossbeam_channel::Receiver<crate::input::SyncEvent>,
) {
    thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let (layer, io) = SocketIo::new_layer();

            let fixtures_clone = fixtures.clone();
            let dmx_data_clone = dmx_data.clone();
            let cue_store_clone = cue_store.clone();
            let group_store_clone = group_store.clone();
            let layout_store_clone = layout_store.clone();
            let executor_store_clone = executor_store.clone();
            let preset_store_clone = preset_store.clone();
            let input_tx_clone = input_tx.clone();

            io.ns("/", async move |socket: SocketRef| {
                let mut heads = Vec::new();
                let mut cues = Vec::new();
                let mut profiles_map = HashMap::new();

                let mut ordered_ids = Vec::new();
                {
                    let layout_lock = layout_store_clone.read().unwrap();
                    if let Some(layout) = layout_lock.get_default_layout() {
                        for row in &layout.heads {
                            for id in row {
                                if !id.is_empty() && !ordered_ids.contains(id) {
                                    ordered_ids.push(id.clone());
                                }
                            }
                        }
                    }
                }

                let mut unlisted: Vec<String> = fixtures_clone.keys()
                    .filter(|id| !ordered_ids.contains(id))
                    .cloned()
                    .collect();
                unlisted.sort();
                ordered_ids.extend(unlisted);

                for id in &ordered_ids {
                    if let Some(fix) = fixtures_clone.get(id) {
                        heads.push(json!({
                            "id": id,
                            "name": fix.name,
                            "address": fix.address,
                            "type": fix.profile.name
                        }));

                        if !profiles_map.contains_key(&fix.profile.name) {
                            let mut channels = Vec::new();
                            if let Some(mode) = fix.profile.modes.get(fix.mode_index) {
                                channels = mode.channels.clone();
                            }
                            profiles_map.insert(
                                fix.profile.name.clone(),
                                json!({
                                    "channels": channels
                                }),
                            );
                        }
                    }
                }

                {
                    let presets = preset_store_clone.read().unwrap();
                    for (id, cue) in cue_store_clone.read().unwrap().cues.iter() {
                        cues.push(json!({
                            "id": id,
                            "name": cue.name,
                            "priority": cue.priority,
                            "commands": cue.commands,
                            "hold": cue.hold,
                            "ease_in": cue.ease_in,
                            "ease_out": cue.ease_out,
                            "override_times": cue.override_times,
                            "rows": crate::input::display::command_rows(&cue.parsed_commands, &presets)
                        }));
                    }
                }

                let init_msg = json!({
                    "setup": {
                        "heads": heads,
                        "groups": group_store_clone.read().unwrap().groups.iter().map(|(id, g)| {
                            json!({"id": id, "name": g.name, "heads": g.heads})
                        }).collect::<Vec<_>>(),
                        "cues": cues,
                        "executors": executor_store_clone.read().unwrap().executors,
                        "executor_pages": executor_store_clone.read().unwrap().pages
                    },
                    "profiles": profiles_map
                });

                let _ = socket.emit("init", &init_msg);

                let snapshot = Bytes::copy_from_slice(&dmx_data_clone.read().unwrap());
                let _ = socket.emit("update", &snapshot);

                // Setup raw WebSocket input triggers
                let input_tx_inner = input_tx_clone.clone();
                socket.on("input", async move |socketioxide::extract::Data(payload): socketioxide::extract::Data<SocketInputPayload>| {
                    if let Some(cmd) = parse_socket_input(&payload.path, payload.value.unwrap_or(0.0)) {
                        let _ = input_tx_inner.send(cmd);
                    }
                });
            });

            // Broadcast DMX universe at ~30 Hz as a binary frame, only when changed
            let io_dmx = io.clone();
            let dmx_data_broadcast = dmx_data.clone();
            tokio::spawn(async move {
                let mut last_sent = Bytes::new();
                let mut interval = tokio::time::interval(Duration::from_millis(33));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    interval.tick().await;
                    let snapshot = {
                        let guard = dmx_data_broadcast.read().unwrap();
                        if !last_sent.is_empty() && guard.as_slice() == last_sent.as_ref() {
                            continue;
                        }
                        Bytes::copy_from_slice(&guard)
                    };
                    let _ = io_dmx.emit("update", &snapshot).await;
                    last_sent = snapshot;
                }
            });

            // Spawn task to read SyncEvents from engine and broadcast to all sockets
            let io_clone = io.clone();
            let sync_rx_clone = sync_rx.clone();
            tokio::task::spawn_blocking(move || {
                while let Ok(event) = sync_rx_clone.recv() {
                    let io_inner = io_clone.clone();
                    tokio::spawn(async move {
                        match event {
                            crate::input::SyncEvent::Level { target, value } => {
                                let path = if target.starts_with("PB") {
                                    format!("PB/Level/{}", &target[2..])
                                } else {
                                    format!("Level/{}", target)
                                };
                                let _ = io_inner.emit("sync", &json!({ "path": path, "value": value })).await;
                            }
                            crate::input::SyncEvent::Button { target, pressed } => {
                                let path = if target.starts_with("PB") {
                                    format!("PB/Flash/{}", &target[2..])
                                } else {
                                    target.clone()
                                };
                                let _ = io_inner.emit("sync", &json!({ "path": path, "value": if pressed { 1.0 } else { 0.0 } })).await;
                            }
                        }
                    });
                }
            });

            let app = Router::new()
                .route(
                    "/console",
                    post(move |Json(payload): Json<ConsoleReq>| {
                        let cmd = payload.form.command;

                        if let Ok(Some(cmds)) = crate::input::parser::parse_command_line(&cmd) {
                            let _ = sys_tx.send(cmds);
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

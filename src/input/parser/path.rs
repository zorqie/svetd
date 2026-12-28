use crate::engine::command::SystemCommand;
use crate::input::{PlaybackSyncAction, SyncTarget};
use crate::store::show::StoreKind;

fn parse_finite_f32(s: &str) -> Result<f32, String> {
    let v = s
        .parse::<f32>()
        .map_err(|_| format!("Invalid number '{}'", s))?;
    if !v.is_finite() {
        return Err(format!("Number '{}' must be finite", s));
    }
    Ok(v)
}

fn parse_level_01(s: &str) -> Result<f32, String> {
    if let Some(pct_str) = s.strip_suffix('%') {
        let pct = pct_str
            .trim()
            .parse::<f32>()
            .map_err(|_| format!("Invalid level '{}' (expected 0.0..=1.0 or 0%..100%)", s))?;
        if pct.is_finite() && (0.0..=100.0).contains(&pct) {
            return Ok(pct / 100.0);
        }
        return Err(format!(
            "Invalid level '{}' (expected 0.0..=1.0 or 0%..100%)",
            s
        ));
    }
    let v = s
        .parse::<f32>()
        .map_err(|_| format!("Invalid level '{}' (expected 0.0..=1.0 or 0%..100%)", s))?;
    if v.is_finite() && (0.0..=1.0).contains(&v) {
        return Ok(v);
    }
    Err(format!(
        "Invalid level '{}' (expected 0.0..=1.0 or 0%..100%)",
        s
    ))
}

fn parse_button_value(s: &str) -> Result<f32, String> {
    match s.to_ascii_lowercase().as_str() {
        "1" | "true" | "on" => Ok(1.0),
        "0" | "false" | "off" => Ok(0.0),
        _ => Err(format!(
            "Invalid button value '{}' (expected 0/1, true/false, or on/off)",
            s
        )),
    }
}

fn parse_playback_action(s: &str) -> Option<PlaybackSyncAction> {
    match s.to_ascii_lowercase().as_str() {
        "level" => Some(PlaybackSyncAction::Level),
        "flash" => Some(PlaybackSyncAction::Flash),
        "go" => Some(PlaybackSyncAction::Go),
        "stop" => Some(PlaybackSyncAction::Stop),
        "pause" => Some(PlaybackSyncAction::Pause),
        "next" => Some(PlaybackSyncAction::Next),
        "prev" => Some(PlaybackSyncAction::Prev),
        _ => None,
    }
}

fn store_prop(store: StoreKind, segs: &[&str], value_raw: &str, usage: &str) -> Result<SystemCommand, String> {
    if segs.len() < 3 {
        return Err(usage.to_string());
    }
    Ok(SystemCommand::SetStoreProperty {
        store,
        id: segs[1].to_string(),
        path: segs[2..].iter().map(|s| (*s).to_string()).collect(),
        value: value_raw.to_string(),
    })
}

pub(super) fn parse_path_command(line: &str) -> Result<SystemCommand, String> {
    let Some((lhs, rhs)) = line.split_once('=') else {
        return Err("Path command requires '=value' (e.g. /q/1/priority=80)".to_string());
    };

    let lhs_trim = lhs.trim();
    let Some(rest) = lhs_trim.strip_prefix('/') else {
        return Err(format!("Invalid path '{}'", lhs_trim));
    };
    let segs: Vec<&str> = rest.split('/').map(str::trim).collect();
    if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(format!("Invalid path '{}'", lhs_trim));
    }

    let value_raw = rhs.trim();

    match segs[0].to_ascii_lowercase().as_str() {
        "global" => {
            if segs.len() != 2 {
                return Err("Usage: /global/<name>=<value>".to_string());
            }
            let value = parse_finite_f32(value_raw)?;
            Ok(SystemCommand::SetTransient {
                target: SyncTarget::GlobalParam {
                    name: segs[1].to_string(),
                },
                value,
            })
        }
        "pb" | "playbacks" => {
            if segs.len() < 3 {
                return Err("Usage: /pb/<id>/<field>=<value>".to_string());
            }
            if segs.len() == 3 {
                if let Some(action) = parse_playback_action(segs[2]) {
                    let value = if action == PlaybackSyncAction::Level {
                        parse_level_01(value_raw)?
                    } else {
                        parse_button_value(value_raw)?
                    };
                    return Ok(SystemCommand::SetTransient {
                        target: SyncTarget::Playback {
                            id: segs[1].to_string(),
                            action,
                        },
                        value,
                    });
                }
            }
            store_prop(
                StoreKind::Playbacks,
                &segs,
                value_raw,
                "Usage: /pb/<id>/<field>=<value>",
            )
        }
        "x" | "exec" | "executors" => {
            if segs.len() == 2 {
                let value = parse_button_value(value_raw)?;
                Ok(SystemCommand::SetTransient {
                    target: SyncTarget::Executor {
                        id: segs[1].to_string(),
                    },
                    value,
                })
            } else if segs.len() >= 3 {
                store_prop(
                    StoreKind::Executors,
                    &segs,
                    value_raw,
                    "Usage: /x/<id>=<0|1> or /x/<id>/<field>=<value>",
                )
            } else {
                Err("Usage: /x/<id>=<0|1> or /x/<id>/<field>=<value>".to_string())
            }
        }
        "q" | "cues" => store_prop(
            StoreKind::Cues,
            &segs,
            value_raw,
            "Usage: /q/<id>/<field>=<value>",
        ),
        "s" | "cuelists" => store_prop(
            StoreKind::CueLists,
            &segs,
            value_raw,
            "Usage: /s/<id>/<field>=<value>",
        ),
        "g" | "groups" => store_prop(
            StoreKind::Groups,
            &segs,
            value_raw,
            "Usage: /g/<id>/<field>=<value>",
        ),
        "fx" | "effects" => store_prop(
            StoreKind::Effects,
            &segs,
            value_raw,
            "Usage: /fx/<id>/<field>=<value>",
        ),
        "p" | "presets" => store_prop(
            StoreKind::Presets,
            &segs,
            value_raw,
            "Usage: /p/<name>/<field>=<value>",
        ),
        "f" | "patch" | "layouts" | "bindings" => Err(format!(
            "Store '/{}' is read-only via path commands in v1",
            segs[0]
        )),
        _ => Err(format!("Unknown path root '/{}'", segs[0])),
    }
}

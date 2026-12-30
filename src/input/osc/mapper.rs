use std::collections::{HashMap, HashSet};

use log::debug;
use rosc::{OscMessage, OscPacket, OscType};

use crate::input::{InputCommand, InputTriggerSource, SyncTarget};

use super::config::{OscConfig, OscRule, OscRuleAction};

enum PatternSegment {
    Literal(String),
    Capture(String),
}

struct CompiledRule {
    segments: Vec<PatternSegment>,
    rule: OscRule,
}

impl CompiledRule {
    fn compile(rule: OscRule) -> Option<Self> {
        let rest = rule.pattern.strip_prefix('/')?;
        let mut segments = Vec::new();
        for seg in rest.split('/') {
            if let Some(var) = seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                segments.push(PatternSegment::Capture(var.to_string()));
            } else {
                segments.push(PatternSegment::Literal(seg.to_string()));
            }
        }
        Some(Self { segments, rule })
    }

    fn match_addr<'a>(&self, addr: &'a str) -> Option<HashMap<&str, &'a str>> {
        let rest = addr.strip_prefix('/')?;
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() != self.segments.len() {
            return None;
        }
        let mut captures = HashMap::new();
        for (seg, part) in self.segments.iter().zip(parts.iter()) {
            match seg {
                PatternSegment::Literal(lit) => {
                    if !lit.eq_ignore_ascii_case(part) {
                        return None;
                    }
                }
                PatternSegment::Capture(name) => {
                    captures.insert(name.as_str(), *part);
                }
            }
        }
        Some(captures)
    }
}

pub struct OscMapper {
    rules: Vec<CompiledRule>,
}

impl OscMapper {
    pub fn from_config(cfg: &OscConfig) -> Self {
        let mut rules = Vec::new();
        for mapping in &cfg.mappings {
            if !mapping.enabled {
                continue;
            }
            for rule in &mapping.rules {
                if let Some(compiled) = CompiledRule::compile(rule.clone()) {
                    rules.push(compiled);
                }
            }
        }
        Self { rules }
    }

    pub fn map_packet(&self, packet: &OscPacket) -> Vec<InputCommand> {
        let mut out = Vec::new();
        self.map_packet_into(packet, &mut out);
        out
    }

    fn map_packet_into(&self, packet: &OscPacket, out: &mut Vec<InputCommand>) {
        match packet {
            OscPacket::Message(msg) => self.map_message_into(msg, out),
            OscPacket::Bundle(bundle) => {
                for item in &bundle.content {
                    self.map_packet_into(item, out);
                }
            }
        }
    }

    fn map_message_into(&self, msg: &OscMessage, out: &mut Vec<InputCommand>) {
        let mut matched_args: HashSet<usize> = HashSet::new();

        for compiled in &self.rules {
            let arg_idx = compiled.rule.arg;
            if matched_args.contains(&arg_idx) {
                continue;
            }
            let Some(captures) = compiled.match_addr(&msg.addr) else {
                continue;
            };
            let Some(raw) = extract_osc_f32(&msg.args, arg_idx) else {
                debug!(
                    "OSC '{}' arg {} missing or non-numeric: {:?}",
                    msg.addr, arg_idx, msg.args
                );
                continue;
            };
            let scaled = scale_value(raw, compiled.rule.in_range, compiled.rule.out_range);
            if let Some(cmd) = build_command(&compiled.rule, &captures, scaled, &msg.addr) {
                matched_args.insert(arg_idx);
                out.push(cmd);
            }
        }
    }
}

fn interpolate(template: &str, captures: &HashMap<&str, &str>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let key = &after_open[..close];
        if let Some(val) = captures.get(key) {
            out.push_str(val);
        } else {
            out.push('{');
            out.push_str(key);
            out.push('}');
        }
        rest = &after_open[close + 1..];
    }
    out.push_str(rest);
    out
}

fn extract_osc_f32(args: &[OscType], idx: usize) -> Option<f32> {
    match args.get(idx)? {
        OscType::Float(f) if f.is_finite() => Some(*f),
        OscType::Double(d) if d.is_finite() => {
            let f = *d as f32;
            f.is_finite().then_some(f)
        }
        OscType::Int(i) => Some(*i as f32),
        OscType::Long(l) => Some(*l as f32),
        OscType::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn scale_value(raw: f32, in_range: Option<[f32; 2]>, out_range: Option<[f32; 2]>) -> f32 {
    match (in_range, out_range) {
        (None, None) => raw,
        (Some([in_lo, in_hi]), out_opt) => {
            let [out_lo, out_hi] = out_opt.unwrap_or([0.0, 1.0]);
            let t = ((raw - in_lo) / (in_hi - in_lo)).clamp(0.0, 1.0);
            out_lo + t * (out_hi - out_lo)
        }
        (None, Some([out_lo, out_hi])) => {
            let t = raw.clamp(0.0, 1.0);
            out_lo + t * (out_hi - out_lo)
        }
    }
}

fn build_command(
    rule: &OscRule,
    captures: &HashMap<&str, &str>,
    scaled: f32,
    addr: &str,
) -> Option<InputCommand> {
    match &rule.action {
        OscRuleAction::Direct { target } => {
            let path = interpolate(target, captures);
            let Some(sync_target) = SyncTarget::from_path(&path) else {
                debug!("Ignoring unmapped OSC direct target '{}' from '{}'", path, addr);
                return None;
            };
            Some(InputCommand::Direct {
                target: sync_target,
                value: scaled,
                source: InputTriggerSource::Osc,
            })
        }
        OscRuleAction::Grid {
            grid,
            page,
            row,
            col,
        } => {
            let p_str = interpolate(page, captures);
            let r_str = interpolate(row, captures);
            let c_str = interpolate(col, captures);
            let p = p_str.trim().parse::<usize>().ok().filter(|&n| n >= 1)?;
            let r = r_str.trim().parse::<usize>().ok().filter(|&n| n >= 1)?;
            let c = c_str.trim().parse::<usize>().ok().filter(|&n| n >= 1)?;
            Some(InputCommand::Grid {
                grid: *grid,
                page: p,
                row: r,
                col: c,
                value: scaled,
                source: InputTriggerSource::Osc,
            })
        }
        OscRuleAction::Level { target } => Some(InputCommand::SetLevel {
            target: interpolate(target, captures),
            value: scaled.clamp(0.0, 1.0),
            source: InputTriggerSource::Osc,
        }),
        OscRuleAction::Button { target } => Some(InputCommand::SetButton {
            target: interpolate(target, captures),
            pressed: scaled >= rule.threshold,
            source: InputTriggerSource::Osc,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::PlaybackSyncAction;
    use crate::store::layout_store::LayoutCategory;
    use rosc::{OscBundle, OscTime};

    fn msg(addr: &str, args: Vec<OscType>) -> OscPacket {
        OscPacket::Message(OscMessage {
            addr: addr.to_string(),
            args,
        })
    }

    fn default_mapper() -> OscMapper {
        let cfg = OscConfig::load_from_file("config/osc.json").unwrap();
        OscMapper::from_config(&cfg)
    }

    #[test]
    fn test_b089_lightshark_mappings_and_precedence() {
        let mapper = default_mapper();

        // Level scaling 0..255 -> 0..1 and literal rule wins over {action} wildcard
        let out = mapper.map_packet(&msg("/LS/Level/PB/3", vec![OscType::Float(127.5)]));
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0],
            InputCommand::Direct {
                target: SyncTarget::Playback {
                    id: "3".into(),
                    action: PlaybackSyncAction::Level,
                },
                value: 0.5,
                source: InputTriggerSource::Osc,
            }
        );

        // Playback button actions map accurately; Select ignored cleanly
        for (seg, expected) in [
            ("Go", PlaybackSyncAction::Go),
            ("Pause", PlaybackSyncAction::Pause),
            ("Next", PlaybackSyncAction::Next),
            ("Prev", PlaybackSyncAction::Prev),
            ("Stop", PlaybackSyncAction::Stop),
            ("Flash", PlaybackSyncAction::Flash),
        ] {
            let out = mapper.map_packet(&msg(&format!("/LS/{}/PB/2", seg), vec![OscType::Float(1.0)]));
            assert_eq!(
                out,
                vec![InputCommand::Direct {
                    target: SyncTarget::Playback {
                        id: "2".into(),
                        action: expected,
                    },
                    value: 1.0,
                    source: InputTriggerSource::Osc,
                }],
                "Failed for /LS/{}/PB/2",
                seg
            );
        }
        assert!(mapper.map_packet(&msg("/LS/Select/PB/2", vec![OscType::Float(1.0)])).is_empty());

        // Executor col/row swap: /LS/Executor/{page}/{col}/{row} -> Grid { page, row, col }
        let out = mapper.map_packet(&msg("/LS/Executor/1/2/3", vec![OscType::Float(1.0)]));
        assert_eq!(
            out,
            vec![InputCommand::Grid {
                grid: LayoutCategory::Executors,
                page: 1,
                row: 3,
                col: 2,
                value: 1.0,
                source: InputTriggerSource::Osc,
            }]
        );

        // DBO and GrandMaster Tier-1 controls
        assert_eq!(
            mapper.map_packet(&msg("/LS/DBO", vec![OscType::Float(1.0)])),
            vec![InputCommand::Direct {
                target: SyncTarget::Executor { id: "dbo".into() },
                value: 1.0,
                source: InputTriggerSource::Osc,
            }]
        );
        assert_eq!(
            mapper.map_packet(&msg("/LS/Level/GrandMaster", vec![OscType::Float(255.0)])),
            vec![InputCommand::Direct {
                target: SyncTarget::GlobalParam {
                    name: "master".into(),
                },
                value: 1.0,
                source: InputTriggerSource::Osc,
            }]
        );
    }

    #[test]
    fn test_b089_svet_native_coercion_bundles_and_multi_arg() {
        let mapper = default_mapper();

        assert_eq!(
            mapper.map_packet(&msg("/SV/PB/1/Level", vec![OscType::Double(0.75)])),
            vec![InputCommand::Direct {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Level,
                },
                value: 0.75,
                source: InputTriggerSource::Osc,
            }]
        );
        assert_eq!(
            mapper.map_packet(&msg("/SV/PB/1/Next", vec![OscType::Bool(true)])),
            vec![InputCommand::Direct {
                target: SyncTarget::Playback {
                    id: "1".into(),
                    action: PlaybackSyncAction::Next,
                },
                value: 1.0,
                source: InputTriggerSource::Osc,
            }]
        );
        assert_eq!(
            mapper.map_packet(&msg("/SV/Exec/4", vec![OscType::Int(1)])),
            vec![InputCommand::Direct {
                target: SyncTarget::Executor { id: "4".into() },
                value: 1.0,
                source: InputTriggerSource::Osc,
            }]
        );
        // Raw passthrough for /SV/Global/tempo
        assert_eq!(
            mapper.map_packet(&msg("/SV/Global/tempo", vec![OscType::Long(128)])),
            vec![InputCommand::Direct {
                target: SyncTarget::GlobalParam {
                    name: "tempo".into(),
                },
                value: 128.0,
                source: InputTriggerSource::Osc,
            }]
        );

        // Empty args & non-finite floats never panic
        assert!(mapper.map_packet(&msg("/LS/DBO", vec![])).is_empty());
        assert!(mapper.map_packet(&msg("/SV/Global/tempo", vec![OscType::Float(f32::NAN)])).is_empty());
        assert!(mapper.map_packet(&msg("/SV/Global/tempo", vec![OscType::Float(f32::INFINITY)])).is_empty());

        // Recursive bundles
        let bundle = OscPacket::Bundle(OscBundle {
            timetag: OscTime {
                seconds: 0,
                fractional: 1,
            },
            content: vec![
                msg("/SV/Exec/1", vec![OscType::Float(1.0)]),
                msg("/LS/DBO", vec![OscType::Float(0.0)]),
            ],
        });
        assert_eq!(mapper.map_packet(&bundle).len(), 2);

        // Disabled mapping skipped; multi-arg rules on same path both emit
        let custom = OscConfig::from_json_str(
            r#"{
                "mappings": [
                    {
                        "id": "disabled_map",
                        "enabled": false,
                        "rules": [
                            { "pattern": "/XY/1", "kind": "level", "target": "nope" }
                        ]
                    },
                    {
                        "id": "xy_map",
                        "enabled": true,
                        "rules": [
                            { "pattern": "/XY/1", "arg": 0, "kind": "level", "target": "xy.x" },
                            { "pattern": "/XY/1", "arg": 1, "kind": "level", "target": "xy.y" }
                        ]
                    }
                ]
            }"#,
        )
        .unwrap();
        let xy_mapper = OscMapper::from_config(&custom);
        assert_eq!(
            xy_mapper.map_packet(&msg("/XY/1", vec![OscType::Float(0.25), OscType::Float(0.8)])),
            vec![
                InputCommand::SetLevel {
                    target: "xy.x".into(),
                    value: 0.25,
                    source: InputTriggerSource::Osc,
                },
                InputCommand::SetLevel {
                    target: "xy.y".into(),
                    value: 0.8,
                    source: InputTriggerSource::Osc,
                },
            ]
        );
    }
}

use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::command::{format_duration, AtValue, ChannelValue, Command, Hold, TimedCommand};
use crate::engine::fx::EffectSpec;
use crate::engine::target::Target;
use crate::store::preset_store::{PresetKind, PresetStore};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandRow {
    pub target: String,
    pub kind: Option<PresetKind>,
    pub missing: bool,
    pub value: Option<Value>,
    pub delay: Option<String>,
    #[serde(rename = "in")]
    pub ease_in: Option<String>,
    pub hold: Option<String>,
    pub out: Option<String>,
    pub effect: Option<String>,
    pub effect_params: Option<Value>,
    pub op: &'static str,
}

fn format_number_json(n: f32) -> Value {
    if n.fract().abs() < 1e-5 {
        json!(n.round() as i64)
    } else {
        json!(n)
    }
}

fn effect_fields(spec: &EffectSpec) -> (Option<String>, Option<Value>) {
    let effect_name = serde_json::to_value(&spec.effect)
        .ok()
        .and_then(|v| v.as_object().and_then(|m| m.keys().next().cloned()))
        .map(|k| k.to_lowercase());
    let effect_params = serde_json::to_value(spec).ok();
    (effect_name, effect_params)
}

pub fn command_rows(commands: &[TimedCommand], presets: &PresetStore) -> Vec<CommandRow> {
    commands
        .iter()
        .map(|tc| {
            let delay = tc.timing.delay.as_ref().map(format_duration);
            let ease_in = tc.timing.ease_in.as_ref().map(format_duration);
            let hold = match &tc.timing.hold {
                Some(Hold::For(d)) => Some(format_duration(d)),
                _ => None,
            };
            let out = tc.timing.ease_out.as_ref().map(format_duration);

            let mut row = CommandRow {
                target: String::new(),
                kind: None,
                missing: false,
                value: None,
                delay,
                ease_in,
                hold,
                out,
                effect: None,
                effect_params: None,
                op: "at",
            };

            match &tc.cmd {
                Command::At { target, value } => {
                    row.op = "at";
                    row.target = target.format_web();
                    match value {
                        AtValue::Level(n) => {
                            if !matches!(target, Target::WithParameters(_, _)) {
                                row.kind = Some(PresetKind::Intensity);
                            }
                            row.value = Some(format_number_json(*n));
                        }
                        AtValue::Preset(name) => {
                            if let Some(preset) = presets.get(name) {
                                row.kind = preset.kind;
                            } else {
                                row.missing = true;
                            }
                            row.value = Some(json!(name));
                        }
                        AtValue::Effect(spec) => {
                            let (fx_name, fx_params) = effect_fields(spec);
                            row.effect = fx_name;
                            row.effect_params = fx_params;
                        }
                    }
                }
                Command::Channel { channels, value } => {
                    row.op = "channel";
                    row.target = channels.format_cli();
                    match value {
                        ChannelValue::Level(n) => {
                            row.value = Some(format_number_json(*n));
                        }
                        ChannelValue::Effect(spec) => {
                            let (fx_name, fx_params) = effect_fields(spec);
                            row.effect = fx_name;
                            row.effect_params = fx_params;
                        }
                    }
                }
                Command::StopEffect { target } => {
                    row.op = "stop_effect";
                    row.target = target.format_cli();
                }
                Command::IncludeCue { cue } => {
                    row.op = "include";
                    row.target = cue.clone();
                }
                Command::ExcludeCue { cue } => {
                    row.op = "exclude";
                    row.target = cue.clone();
                }
            }

            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::parser::{parse_command, ParserState};
    use crate::store::preset_store::Preset;
    use std::collections::HashMap;

    fn parse_with(s: &str) -> Vec<TimedCommand> {
        let mut state = ParserState::default();
        let mut resolver = |p: &str, n: &str| format!("{}{}", p, n);
        parse_command(s, &mut state, &mut resolver).unwrap().unwrap()
    }

    fn seeded_presets() -> PresetStore {
        let mut store = PresetStore::new();
        store.insert(
            "Red",
            Preset::typed(PresetKind::Color, HashMap::from([("Red".into(), 100.0)])),
        );
        store
    }

    #[test]
    fn test_w1_to_w5_command_rows() {
        let presets = seeded_presets();

        // W1: f1,f2@Red//2s//2s with Red kind Color (delay="", in=2s, hold="", out=2s)
        let r1 = command_rows(&parse_with("f1,f2@Red//2s//2s"), &presets);
        assert_eq!(r1.len(), 1);
        let j1 = serde_json::to_value(&r1[0]).unwrap();
        assert_eq!(j1["target"], "F1, F2");
        assert_eq!(j1["kind"], "Color");
        assert_eq!(j1["missing"], false);
        assert_eq!(j1["value"], "Red");
        assert_eq!(j1["in"], "2s");
        assert_eq!(j1["out"], "2s");
        assert_eq!(j1["delay"], Value::Null);
        assert_eq!(j1["hold"], Value::Null);
        assert_eq!(j1["effect"], Value::Null);
        assert_eq!(j1["op"], "at");

        // W2: f3@50
        let r2 = command_rows(&parse_with("f3@50"), &presets);
        let j2 = serde_json::to_value(&r2[0]).unwrap();
        assert_eq!(j2["kind"], "Intensity");
        assert_eq!(j2["value"], 50);

        // W3: f1.green@100
        let r3 = command_rows(&parse_with("f1.green@100"), &presets);
        let j3 = serde_json::to_value(&r3[0]).unwrap();
        assert_eq!(j3["target"], "F1.Green");
        assert_eq!(j3["kind"], Value::Null);

        // W4: f1@Purpel (missing)
        let r4 = command_rows(&parse_with("f1@Purpel"), &presets);
        let j4 = serde_json::to_value(&r4[0]).unwrap();
        assert_eq!(j4["kind"], Value::Null);
        assert_eq!(j4["missing"], true);
        assert_eq!(j4["value"], "Purpel");

        // W5: 1..3@fx(cycle,0,255,1s)
        let r5 = command_rows(&parse_with("1..3@fx(cycle,0,255,1s)"), &presets);
        let j5 = serde_json::to_value(&r5[0]).unwrap();
        assert_eq!(j5["target"], "1..3");
        assert_eq!(j5["op"], "channel");
        assert_eq!(j5["value"], Value::Null);
        assert_eq!(j5["effect"], "cycle");
        assert!(j5["effect_params"].is_object());
    }
}

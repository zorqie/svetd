use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::command::{format_duration, AtValue, ChannelValue, Command, Hold, TimedCommand};
use crate::engine::events::EngineSnapshot;
use crate::engine::fixture::Fixture;
use crate::engine::fx::{EffectDuration, EffectSpec};
use crate::engine::target::Target;
use crate::param::executor::{Executor, ExecutorPage};
use crate::store::cue_list_store::{CueList, CueListStepConfig, CueListStore};
use crate::store::cue_store::{Cue, CueStore};
use crate::store::group_store::GroupStore;
use crate::store::layout_store::LayoutStore;
use crate::store::preset_store::{PresetKind, PresetStore};
use crate::store::show::Show;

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

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeadView {
    pub id: String,
    pub name: String,
    pub address: u16,
    #[serde(rename = "type")]
    pub profile_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileView {
    pub channels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub heads: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CueView {
    pub id: String,
    pub name: String,
    pub priority: u8,
    pub commands: Vec<String>,
    pub hold: Option<EffectDuration>,
    pub ease_in: Option<EffectDuration>,
    pub ease_out: Option<EffectDuration>,
    pub override_times: bool,
    pub rows: Vec<CommandRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CueListStepView {
    pub cue: String,
    pub ease_in: Option<EffectDuration>,
    pub length: Option<EffectDuration>,
    pub ease_out: Option<EffectDuration>,
    pub override_times: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CueListView {
    pub id: String,
    pub name: String,
    pub release_on_advance: bool,
    #[serde(rename = "loop")]
    pub loop_list: bool,
    pub override_times: bool,
    pub steps: Vec<CueListStepView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupView {
    pub heads: Vec<HeadView>,
    pub groups: Vec<GroupView>,
    pub cues: Vec<CueView>,
    pub cue_lists: Vec<CueListView>,
    pub executors: HashMap<String, Executor>,
    pub executor_pages: Vec<ExecutorPage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InitPayload {
    pub setup: SetupView,
    pub profiles: BTreeMap<String, ProfileView>,
    pub state: EngineSnapshot,
}

pub fn heads_and_profiles(
    fixtures: &HashMap<String, Arc<Fixture>>,
    layout_store: &LayoutStore,
) -> (Vec<HeadView>, BTreeMap<String, ProfileView>) {
    let mut ordered_ids = Vec::new();
    if let Some(layout) = layout_store.get_default_layout() {
        for row in &layout.heads {
            for id in row {
                if !id.is_empty() && !ordered_ids.contains(id) {
                    ordered_ids.push(id.clone());
                }
            }
        }
    }

    let mut unlisted: Vec<String> = fixtures
        .keys()
        .filter(|id| !ordered_ids.contains(id))
        .cloned()
        .collect();
    unlisted.sort();
    ordered_ids.extend(unlisted);

    let mut heads = Vec::new();
    let mut profiles = BTreeMap::new();
    for id in ordered_ids {
        if let Some(fix) = fixtures.get(&id) {
            heads.push(HeadView {
                id,
                name: fix.name.clone(),
                address: fix.address,
                profile_type: fix.profile.name.clone(),
            });

            if !profiles.contains_key(&fix.profile.name) {
                let channels = fix
                    .profile
                    .modes
                    .get(fix.mode_index)
                    .map(|m| m.channels.clone())
                    .unwrap_or_default();
                profiles.insert(fix.profile.name.clone(), ProfileView { channels });
            }
        }
    }

    (heads, profiles)
}

pub fn group_views(group_store: &GroupStore) -> Vec<GroupView> {
    let mut ids: Vec<&String> = group_store.groups.keys().collect();
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let g = &group_store.groups[id];
            GroupView {
                id: id.clone(),
                name: g.name.clone(),
                heads: g.heads.clone(),
            }
        })
        .collect()
}

pub fn cue_view(id: &str, cue: &Cue, presets: &PresetStore) -> CueView {
    let hold = match &cue.hold {
        Some(Hold::For(d)) => Some(d.clone()),
        _ => None,
    };
    CueView {
        id: id.to_string(),
        name: cue.name.clone(),
        priority: cue.priority,
        commands: cue.commands.clone(),
        hold,
        ease_in: cue.ease_in.clone(),
        ease_out: cue.ease_out.clone(),
        override_times: cue.override_times,
        rows: command_rows(&cue.parsed_commands, presets),
    }
}

pub fn cue_views(cue_store: &CueStore, presets: &PresetStore) -> Vec<CueView> {
    let mut ids: Vec<&String> = cue_store.cues.keys().collect();
    ids.sort();
    ids.into_iter()
        .map(|id| cue_view(id, &cue_store.cues[id], presets))
        .collect()
}

pub fn cue_list_view(id: &str, list: &CueList) -> CueListView {
    let steps = list
        .cues
        .iter()
        .map(|step| match step {
            CueListStepConfig::Simple(cue) => CueListStepView {
                cue: cue.clone(),
                ease_in: None,
                length: None,
                ease_out: None,
                override_times: false,
            },
            CueListStepConfig::Detailed(s) => CueListStepView {
                cue: s.cue.clone(),
                ease_in: s.ease_in.clone(),
                length: s.length.clone(),
                ease_out: s.ease_out.clone(),
                override_times: s.override_times,
            },
        })
        .collect();
    CueListView {
        id: id.to_string(),
        name: list.name.clone(),
        release_on_advance: list.release_on_advance,
        loop_list: list.loop_list,
        override_times: list.override_times,
        steps,
    }
}

pub fn cue_list_views(cue_list_store: &CueListStore) -> Vec<CueListView> {
    let mut ids: Vec<&String> = cue_list_store.lists.keys().collect();
    ids.sort();
    ids.into_iter()
        .map(|id| cue_list_view(id, &cue_list_store.lists[id]))
        .collect()
}

pub fn init_payload(
    show: &Show,
    fixtures: &HashMap<String, Arc<Fixture>>,
    state: EngineSnapshot,
) -> InitPayload {
    let layout = show.layout.read().unwrap();
    let groups = show.groups.read().unwrap();
    let cues = show.cues.read().unwrap();
    let cue_lists = show.cue_lists.read().unwrap();
    let presets = show.presets.read().unwrap();
    let executors = show.executors.read().unwrap();

    let (heads, profiles) = heads_and_profiles(fixtures, &layout);
    InitPayload {
        setup: SetupView {
            heads,
            groups: group_views(&groups),
            cues: cue_views(&cues, &presets),
            cue_lists: cue_list_views(&cue_lists),
            executors: executors.executors.clone(),
            executor_pages: executors.pages.clone(),
        },
        profiles,
        state,
    }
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

    #[test]
    fn test_heads_and_profiles_layout_order_and_dedup() {
        use crate::engine::profile::{OflChannel, OflMode, OflProfile};
        use crate::store::layout_store::Layout;

        let profile_a = Arc::new(OflProfile {
            name: "RGBW".into(),
            available_channels: HashMap::from([
                (
                    "Red".into(),
                    OflChannel {
                        channel_type: "Colour".into(),
                        color: Some("Red".into()),
                    },
                ),
                (
                    "Green".into(),
                    OflChannel {
                        channel_type: "Colour".into(),
                        color: Some("Green".into()),
                    },
                ),
            ]),
            modes: vec![OflMode {
                name: "2ch".into(),
                channels: vec!["Red".into(), "Green".into()],
            }],
        });
        let profile_b = Arc::new(OflProfile {
            name: "Dimmer".into(),
            available_channels: HashMap::from([(
                "Dimmer".into(),
                OflChannel {
                    channel_type: "Intensity".into(),
                    color: None,
                },
            )]),
            modes: vec![OflMode {
                name: "1ch".into(),
                channels: vec!["Dimmer".into()],
            }],
        });

        let fixtures = HashMap::from([
            ("F1".into(), Arc::new(Fixture::new("F1", 1, profile_a.clone(), 0))),
            ("F2".into(), Arc::new(Fixture::new("F2", 10, profile_a, 0))),
            ("F3".into(), Arc::new(Fixture::new("F3", 20, profile_b, 0))),
            ("F4".into(), Arc::new(Fixture::new("F4", 30, Arc::new(OflProfile {
                name: "Empty".into(),
                available_channels: HashMap::new(),
                modes: vec![],
            }), 0))),
        ]);
        let mut layout_store = LayoutStore::default();
        layout_store.layouts.insert(
            "plan1".into(),
            Layout {
                heads: vec![vec!["F3".into(), "".into(), "F1".into(), "F3".into()]],
            },
        );

        let (heads, profiles) = heads_and_profiles(&fixtures, &layout_store);
        let ids: Vec<&str> = heads.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["F3", "F1", "F2", "F4"]);
        assert_eq!(profiles.len(), 3);
        assert_eq!(profiles["RGBW"].channels, vec!["Red", "Green"]);
        assert_eq!(profiles["Dimmer"].channels, vec!["Dimmer"]);
        assert!(profiles["Empty"].channels.is_empty());

        let head0 = serde_json::to_value(&heads[0]).unwrap();
        assert_eq!(head0["type"], "Dimmer");
        assert_eq!(head0["address"], 20);
    }

    #[test]
    fn test_cue_and_group_views_sorted_and_hold_normalized() {
        use crate::store::group_store::Group;

        let presets = seeded_presets();

        let mut group_store = GroupStore::default();
        group_store.groups.insert(
            "g2".into(),
            Group {
                name: "Wash".into(),
                heads: vec!["F2".into()],
            },
        );
        group_store.groups.insert(
            "g1".into(),
            Group {
                name: "Spot".into(),
                heads: vec!["F1".into()],
            },
        );
        let groups = group_views(&group_store);
        assert_eq!(
            groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            vec!["g1", "g2"]
        );

        let mut cue_store = CueStore::new();
        let mut q88 = Cue::new("Blinder", parse_with("f1@Red"));
        q88.hold = Some(Hold::For(EffectDuration::seconds(0.1)));
        q88.ease_out = Some(EffectDuration::seconds(0.2));
        q88.commands = vec!["f1@Red".into()];
        let mut q2 = Cue::new("HoldUntilRelease", vec![]);
        q2.hold = Some(Hold::UntilRelease);
        cue_store.cues.insert("q88".into(), q88);
        cue_store.cues.insert("q2".into(), q2);

        let views = cue_views(&cue_store, &presets);
        assert_eq!(
            views.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["q2", "q88"]
        );
        let j2 = serde_json::to_value(&views[0]).unwrap();
        assert_eq!(j2["hold"], Value::Null);
        let j88 = serde_json::to_value(&views[1]).unwrap();
        assert_eq!(j88["hold"], "0.1s");
        assert_eq!(j88["out"], Value::Null); // ensure CueView uses ease_out, not out
        assert_eq!(j88["ease_out"], "0.2s");
        assert_eq!(j88["rows"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_cue_list_views_sorted_and_steps_normalized() {
        use crate::store::cue_list_store::CueListStep;

        let mut store = CueListStore::default();
        store.lists.insert(
            "s2".into(),
            CueList {
                name: "Second".into(),
                release_on_advance: true,
                loop_list: false,
                override_times: true,
                cues: vec![CueListStepConfig::Simple("q3".into())],
            },
        );
        store.lists.insert(
            "s1".into(),
            CueList {
                name: "First".into(),
                release_on_advance: false,
                loop_list: true,
                override_times: false,
                cues: vec![CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(1.0)),
                    length: Some(EffectDuration::beats(4.0)),
                    ease_out: None,
                    override_times: true,
                    cue: "q1".into(),
                })],
            },
        );

        let views = cue_list_views(&store);
        assert_eq!(
            views.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
            vec!["s1", "s2"]
        );

        let j1 = serde_json::to_value(&views[0]).unwrap();
        assert_eq!(j1["loop"], true);
        assert_eq!(j1["override_times"], false);
        assert_eq!(j1["steps"][0]["cue"], "q1");
        assert_eq!(j1["steps"][0]["ease_in"], "1s");
        assert_eq!(j1["steps"][0]["length"], "4b");
        assert_eq!(j1["steps"][0]["ease_out"], Value::Null);
        assert_eq!(j1["steps"][0]["override_times"], true);

        let j2 = serde_json::to_value(&views[1]).unwrap();
        assert_eq!(j2["loop"], false);
        assert_eq!(j2["override_times"], true);
        assert_eq!(j2["steps"][0]["cue"], "q3");
        assert_eq!(j2["steps"][0]["ease_in"], Value::Null);
        assert_eq!(j2["steps"][0]["length"], Value::Null);
        assert_eq!(j2["steps"][0]["ease_out"], Value::Null);
        assert_eq!(j2["steps"][0]["override_times"], false);
    }
}

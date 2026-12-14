use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::command::{format_duration, AtValue, ChannelValue, Command, Hold, TimedCommand};
use crate::engine::events::EngineSnapshot;
use crate::engine::fixture::Fixture;
use crate::engine::fx::{
    Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamId, ParamRef, SubEffectSpec,
};
use crate::engine::target::Target;
use crate::param::executor::{Executor, ExecutorPage};
use crate::store::cue_list_store::{CueList, CueListStepConfig, CueListStore};
use crate::store::cue_store::{Cue, CueStore};
use crate::store::group_store::GroupStore;
use crate::store::layout_store::LayoutStore;
use crate::store::preset_store::{PresetKind, PresetStore};
use crate::store::show::Show;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ParamRefView {
    Literal(Value),
    Param { param: ParamId },
    SubEffect { sub_effect: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum EffectFnView {
    Static {
        value: Value,
    },
    Ease {
        from_val: Option<Value>,
        to_val: Value,
        duration: EffectDuration,
        easing: Easing,
    },
    Cycle {
        min: ParamRefView,
        max: ParamRefView,
        duration: EffectDuration,
        easing: Easing,
    },
    Random {
        min: ParamRefView,
        max: ParamRefView,
        duration: EffectDuration,
        easing: Easing,
        zero_return: bool,
    },
    Follow {
        source: ParamId,
        delay: EffectDuration,
        offset: Value,
        scale: Option<Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubEffectSpecView {
    #[serde(flatten)]
    pub effect: EffectFnView,
    pub op: MathOp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectSpecView {
    pub id: Option<String>,
    pub name: Option<String>,
    #[serde(flatten)]
    pub effect: EffectFnView,
    pub op: MathOp,
    pub width: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ease_param: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sub_effects: Vec<SubEffectSpecView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandRow {
    pub target: String,
    pub kind: Option<PresetKind>,
    pub missing: bool,
    pub value: Option<Value>,
    pub delay: Option<String>,
    pub ease_in: Option<String>,
    pub hold: Option<String>,
    pub ease_out: Option<String>,
    pub effect_spec: Option<EffectSpecView>,
    pub op: &'static str,
}

fn format_number_json(n: f32) -> Value {
    if n.fract().abs() < 1e-5 {
        json!(n.round() as i64)
    } else {
        json!(n)
    }
}

fn param_ref_view(r: &ParamRef) -> ParamRefView {
    match r {
        ParamRef::Literal(v) => ParamRefView::Literal(format_number_json(*v)),
        ParamRef::Param(id) => ParamRefView::Param { param: *id },
        ParamRef::SubEffect(idx) => ParamRefView::SubEffect { sub_effect: *idx },
    }
}

fn effect_fn_view(fx: &EffectFn) -> EffectFnView {
    match fx {
        EffectFn::Static { value } => EffectFnView::Static {
            value: format_number_json(*value),
        },
        EffectFn::Ease {
            from_val,
            to_val,
            duration,
            easing,
        } => EffectFnView::Ease {
            from_val: from_val.map(format_number_json),
            to_val: format_number_json(*to_val),
            duration: duration.clone(),
            easing: *easing,
        },
        EffectFn::Cycle {
            min,
            max,
            duration,
            easing,
        } => EffectFnView::Cycle {
            min: param_ref_view(min),
            max: param_ref_view(max),
            duration: duration.clone(),
            easing: *easing,
        },
        EffectFn::Random {
            min,
            max,
            duration,
            easing,
            zero_return,
        } => EffectFnView::Random {
            min: param_ref_view(min),
            max: param_ref_view(max),
            duration: duration.clone(),
            easing: *easing,
            zero_return: *zero_return,
        },
        EffectFn::Follow {
            source,
            delay,
            offset,
            scale,
        } => EffectFnView::Follow {
            source: *source,
            delay: delay.clone(),
            offset: format_number_json(*offset),
            scale: scale.map(format_number_json),
        },
    }
}

fn sub_effect_spec_view(sub: &SubEffectSpec) -> SubEffectSpecView {
    SubEffectSpecView {
        effect: effect_fn_view(&sub.effect),
        op: sub.op,
    }
}

pub fn effect_spec_view(
    spec: &EffectSpec,
    id: Option<String>,
    name: Option<String>,
) -> EffectSpecView {
    EffectSpecView {
        id,
        name,
        effect: effect_fn_view(&spec.effect),
        op: spec.op,
        width: format_number_json(spec.width),
        ease_param: spec.ease_param.clone(),
        sub_effects: spec.sub_effects.iter().map(sub_effect_spec_view).collect(),
    }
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
            let ease_out = tc.timing.ease_out.as_ref().map(format_duration);

            let mut row = CommandRow {
                target: String::new(),
                kind: None,
                missing: false,
                value: None,
                delay,
                ease_in,
                hold,
                ease_out,
                effect_spec: None,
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
                            row.effect_spec = Some(effect_spec_view(spec, None, None));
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
                            row.effect_spec = Some(effect_spec_view(spec, None, None));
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
    pub override_times: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CueListView {
    pub id: String,
    pub name: String,
    pub priority: u8,
    pub release_on_advance: bool,
    #[serde(rename = "loop")]
    pub loop_list: bool,
    pub ease_in: Option<EffectDuration>,
    pub ease_out: Option<EffectDuration>,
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
                override_times: None,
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
        priority: list.priority,
        release_on_advance: list.release_on_advance,
        loop_list: list.loop_list,
        ease_in: list.ease_in.clone(),
        ease_out: list.ease_out.clone(),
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

        // W1: f1,f2@Red//2s//2s with Red kind Color (delay="", ease_in=2s, hold="", ease_out=2s)
        let r1 = command_rows(&parse_with("f1,f2@Red//2s//2s"), &presets);
        assert_eq!(r1.len(), 1);
        let j1 = serde_json::to_value(&r1[0]).unwrap();
        assert_eq!(j1["target"], "F1,F2");
        assert_eq!(j1["kind"], "Color");
        assert_eq!(j1["missing"], false);
        assert_eq!(j1["value"], "Red");
        assert_eq!(j1["ease_in"], "2s");
        assert_eq!(j1["ease_out"], "2s");
        assert_eq!(j1["delay"], Value::Null);
        assert_eq!(j1["hold"], Value::Null);
        assert_eq!(j1["effect_spec"], Value::Null);
        assert_eq!(j1.get("effect"), None);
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
        let fx = &j5["effect_spec"];
        assert_eq!(fx["id"], Value::Null);
        assert_eq!(fx["name"], Value::Null);
        assert_eq!(fx["kind"], "cycle");
        assert_eq!(fx["min"], 0);
        assert_eq!(fx["max"], 255);
        assert_eq!(fx["duration"], "1s");
        assert_eq!(fx["easing"], "Linear");
        assert_eq!(fx["op"], "Replace");
        assert_eq!(fx["width"], 100);
        assert_eq!(fx.get("sub_effects"), None);
    }

    #[test]
    fn test_effect_spec_view_with_id_name_and_sub_effects() {
        let spec = EffectSpec {
            effect: EffectFn::Random {
                min: ParamRef::Literal(0.0),
                max: ParamRef::SubEffect(0),
                duration: EffectDuration::beats(2.0),
                easing: Easing::Sine,
                zero_return: true,
            },
            op: MathOp::Add,
            sub_effects: vec![SubEffectSpec {
                effect: EffectFn::Cycle {
                    min: ParamRef::Literal(50.0),
                    max: ParamRef::Literal(255.0),
                    duration: EffectDuration::seconds(4.0),
                    easing: Easing::Linear,
                },
                op: MathOp::Replace,
            }],
            width: 50.0,
            ease_param: None,
        };

        let view = effect_spec_view(&spec, Some("fx1".into()), Some("Sparkle".into()));
        let j = serde_json::to_value(&view).unwrap();
        assert_eq!(j["id"], "fx1");
        assert_eq!(j["name"], "Sparkle");
        assert_eq!(j["kind"], "random");
        assert_eq!(j["min"], 0);
        assert_eq!(j["max"], json!({ "sub_effect": 0 }));
        assert_eq!(j["duration"], "2b");
        assert_eq!(j["easing"], "Sine");
        assert_eq!(j["zero_return"], true);
        assert_eq!(j["op"], "Add");
        assert_eq!(j["width"], 50);
        assert_eq!(j["sub_effects"][0]["kind"], "cycle");
        assert_eq!(j["sub_effects"][0]["min"], 50);
        assert_eq!(j["sub_effects"][0]["max"], 255);
        assert_eq!(j["sub_effects"][0]["op"], "Replace");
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
                priority: 80,
                release_on_advance: true,
                loop_list: false,
                ease_in: Some(EffectDuration::seconds(2.0)),
                ease_out: Some(EffectDuration::seconds(3.0)),
                override_times: true,
                cues: vec![CueListStepConfig::Simple("q3".into())],
            },
        );
        store.lists.insert(
            "s1".into(),
            CueList {
                name: "First".into(),
                priority: 50,
                release_on_advance: false,
                loop_list: true,
                ease_in: None,
                ease_out: None,
                override_times: false,
                cues: vec![CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(1.0)),
                    length: Some(EffectDuration::beats(4.0)),
                    ease_out: None,
                    override_times: Some(true),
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
        assert_eq!(j1["priority"], 50);
        assert_eq!(j1["loop"], true);
        assert_eq!(j1["ease_in"], Value::Null);
        assert_eq!(j1["ease_out"], Value::Null);
        assert_eq!(j1["override_times"], false);
        assert_eq!(j1["steps"][0]["cue"], "q1");
        assert_eq!(j1["steps"][0]["ease_in"], "1s");
        assert_eq!(j1["steps"][0]["length"], "4b");
        assert_eq!(j1["steps"][0]["ease_out"], Value::Null);
        assert_eq!(j1["steps"][0]["override_times"], true);

        let j2 = serde_json::to_value(&views[1]).unwrap();
        assert_eq!(j2["priority"], 80);
        assert_eq!(j2["loop"], false);
        assert_eq!(j2["ease_in"], "2s");
        assert_eq!(j2["ease_out"], "3s");
        assert_eq!(j2["override_times"], true);
        assert_eq!(j2["steps"][0]["cue"], "q3");
        assert_eq!(j2["steps"][0]["ease_in"], Value::Null);
        assert_eq!(j2["steps"][0]["length"], Value::Null);
        assert_eq!(j2["steps"][0]["ease_out"], Value::Null);
        assert_eq!(j2["steps"][0]["override_times"], Value::Null);
    }

    #[test]
    fn test_post_phase2_display_and_init_payload() {
        use crate::param::executor::{Executor, ExecutorType};
        use crate::store::cue_list_store::CueListStep;
        use crate::store::preset_store::Preset;

        // 1. Untyped Locate + inline sub_effect + ease_param + envelope CommandRow views
        let mut presets = seeded_presets();
        presets.insert(
            "Locate",
            Preset::untyped(HashMap::from([("Dimmer".into(), 100.0), ("Red".into(), 100.0)])),
        );

        let r_locate = command_rows(&parse_with("f1@Locate"), &presets);
        let jl = serde_json::to_value(&r_locate[0]).unwrap();
        assert_eq!(jl["kind"], Value::Null);
        assert_eq!(jl["missing"], false);
        assert_eq!(jl["value"], "Locate");

        let r_inline = command_rows(&parse_with("f1@fx(cycle, 100/2s, sine, 1:2b)/3s"), &presets);
        let ji = serde_json::to_value(&r_inline[0]).unwrap();
        assert_eq!(ji["ease_in"], "3s");
        assert_eq!(ji["effect_spec"]["kind"], "cycle");
        assert_eq!(ji["effect_spec"]["max"], json!({ "sub_effect": 0 }));
        assert_eq!(ji["effect_spec"]["duration"], "0.5b");
        assert_eq!(ji["effect_spec"]["sub_effects"][0]["kind"], "ease");
        assert_eq!(ji["effect_spec"]["sub_effects"][0]["to_val"], 100);
        assert_eq!(ji["effect_spec"]["sub_effects"][0]["duration"], "2s");

        let r_ep = command_rows(&parse_with("f1@fx(cycle, 100, 255, 1s, ease_param=min)/2s"), &presets);
        let jep = serde_json::to_value(&r_ep[0]).unwrap();
        assert_eq!(jep["ease_in"], "2s");
        assert_eq!(jep["effect_spec"]["ease_param"], "min");

        // 2. init_payload check for CueList + Executor ease_in/ease_out (no fade_in/fade_out)
        let show = Show::default();
        show.cues.write().unwrap().cues.insert(
            "q1".into(),
            Cue::new("First", parse_with("f1@Locate")),
        );
        show.cue_lists.write().unwrap().lists.insert(
            "s1".into(),
            CueList {
                name: "Seq1".into(),
                priority: 75,
                release_on_advance: true,
                loop_list: false,
                ease_in: Some(EffectDuration::seconds(1.5)),
                ease_out: Some(EffectDuration::seconds(2.5)),
                override_times: true,
                cues: vec![CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::beats(4.0)),
                    ease_out: None,
                    override_times: Some(false),
                    cue: "q1".into(),
                })],
            },
        );
        show.executors.write().unwrap().executors.insert(
            "x1".into(),
            Executor {
                name: "Exec 1".into(),
                exec_type: ExecutorType::Button,
                on_cmd: Some("go q1".into()),
                off_cmd: None,
                ease_in: Some(EffectDuration::seconds(1.0)),
                ease_out: Some(EffectDuration::seconds(2.0)),
                priority: 80,
            },
        );

        let payload = init_payload(&show, &HashMap::new(), EngineSnapshot::default());
        let j = serde_json::to_value(&payload).unwrap();
        assert_eq!(j["setup"]["cue_lists"][0]["priority"], 75);
        assert_eq!(j["setup"]["cue_lists"][0]["ease_in"], "1.5s");
        assert_eq!(j["setup"]["cue_lists"][0]["ease_out"], "2.5s");
        assert_eq!(j["setup"]["cue_lists"][0]["override_times"], true);
        assert_eq!(j["setup"]["cue_lists"][0]["steps"][0]["override_times"], false);
        assert_eq!(j["setup"]["executors"]["x1"]["ease_in"], "1s");
        assert_eq!(j["setup"]["executors"]["x1"]["ease_out"], "2s");
        assert_eq!(j["setup"]["executors"]["x1"]["priority"], 80);
        assert!(j["setup"]["executors"]["x1"].get("fade_in").is_none());
        assert!(j["setup"]["executors"]["x1"].get("fade_out").is_none());
        assert!(j.get("state").is_some());
    }
}

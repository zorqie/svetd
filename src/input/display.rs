use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::command::{format_duration, AtValue, ChannelValue, Command, Hold, TimedCommand};
use crate::engine::events::EngineSnapshot;
use crate::engine::fixture::Fixture;
use crate::engine::fx::{
    format_f32, Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamId, ParamRef,
    PhaseSpread, SubEffectSpec, WaveDirection, WaveShape,
};
use crate::engine::target::Target;
use crate::param::executor::Executor;
use crate::store::cue_list_store::{CueList, CueListStepConfig, CueListStore};
use crate::store::cue_store::{Cue, CueStore};
use crate::store::effect_store::EffectStore;
use crate::store::group_store::GroupStore;
use crate::store::layout_store::{LayoutCategory, LayoutPage, LayoutStore};
use crate::store::playback_store::PlaybackConfig;
use crate::store::preset_store::{PresetKind, PresetStore};
use crate::store::show::Show;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ParamRefView {
    Literal(Value),
    Named(String),
    Param { param: ParamId },
    SubEffect { sub_effect: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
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
    Wave {
        shape: WaveShape,
        height: ParamRefView,
        time: EffectDuration,
        width: ParamRefView,
        phase: String,
        split: usize,
        mirror: bool,
        group_by: usize,
        direction: WaveDirection,
        #[serde(skip_serializing_if = "Option::is_none")]
        offset: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        loops: Option<u32>,
    },
    Random {
        height: ParamRefView,
        easing: Easing,
        zero_return: bool,
        time: EffectDuration,
        width: ParamRefView,
        phase: String,
        split: usize,
        mirror: bool,
        group_by: usize,
        direction: WaveDirection,
        #[serde(skip_serializing_if = "Option::is_none")]
        offset: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        loops: Option<u32>,
    },
    PresetChase {
        presets: Vec<String>,
        mix: ParamRefView,
        easing: Easing,
        time: EffectDuration,
        width: ParamRefView,
        phase: String,
        split: usize,
        mirror: bool,
        group_by: usize,
        direction: WaveDirection,
        #[serde(skip_serializing_if = "Option::is_none")]
        offset: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        loops: Option<u32>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ease_param: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sub_effects: Vec<SubEffectSpecView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandRow {
    pub target: String,
    pub tgt: String,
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

fn format_phase_spread(phase: PhaseSpread) -> String {
    match phase {
        PhaseSpread::Percent(v) => format!("{}%", format_f32(v)),
        PhaseSpread::Random => "random".to_string(),
    }
}

fn param_ref_view(r: &ParamRef) -> ParamRefView {
    match r {
        ParamRef::Literal(v) => ParamRefView::Literal(format_number_json(*v)),
        ParamRef::Named(name) => ParamRefView::Named(ParamRef::format_named_cli(name)),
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
        EffectFn::Wave {
            shape,
            height,
            periodic,
        } => EffectFnView::Wave {
            shape: *shape,
            height: param_ref_view(height),
            time: periodic.time.clone(),
            width: param_ref_view(&periodic.width),
            phase: format_phase_spread(periodic.phase),
            split: periodic.split,
            mirror: periodic.mirror,
            group_by: periodic.group_by,
            direction: periodic.direction,
            offset: (periodic.offset.abs() >= 1e-5).then(|| format_number_json(periodic.offset)),
            loops: periodic.loops,
        },
        EffectFn::Random {
            height,
            easing,
            zero_return,
            periodic,
        } => EffectFnView::Random {
            height: param_ref_view(height),
            easing: *easing,
            zero_return: *zero_return,
            time: periodic.time.clone(),
            width: param_ref_view(&periodic.width),
            phase: format_phase_spread(periodic.phase),
            split: periodic.split,
            mirror: periodic.mirror,
            group_by: periodic.group_by,
            direction: periodic.direction,
            offset: (periodic.offset.abs() >= 1e-5).then(|| format_number_json(periodic.offset)),
            loops: periodic.loops,
        },
        EffectFn::PresetChase {
            presets,
            mix,
            easing,
            periodic,
        } => EffectFnView::PresetChase {
            presets: presets.clone(),
            mix: param_ref_view(mix),
            easing: *easing,
            time: periodic.time.clone(),
            width: param_ref_view(&periodic.width),
            phase: format_phase_spread(periodic.phase),
            split: periodic.split,
            mirror: periodic.mirror,
            group_by: periodic.group_by,
            direction: periodic.direction,
            offset: (periodic.offset.abs() >= 1e-5).then(|| format_number_json(periodic.offset)),
            loops: periodic.loops,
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
                tgt: String::new(),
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
                    row.tgt = target.format_cli();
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
                    let ch = channels.format_cli();
                    row.target = ch.clone();
                    row.tgt = ch;
                    match value {
                        ChannelValue::Level(n) => {
                            row.value = Some(format_number_json(*n));
                        }
                        ChannelValue::Effect(spec) => {
                            row.effect_spec = Some(effect_spec_view(spec, None, None));
                        }
                    }
                }
                Command::FxControl { target, control } => {
                    row.op = "fx_control";
                    row.target = target.format_web();
                    row.tgt = target.format_cli();
                    row.value = Some(json!(control.format_cli()));
                }
                Command::StopEffect { target } => {
                    row.op = "stop_effect";
                    let t = target.format_cli();
                    row.target = t.clone();
                    row.tgt = t;
                }
                Command::IncludeCue { cue } => {
                    row.op = "include";
                    row.target = cue.clone();
                    row.tgt = format!("q{}", cue);
                }
            }

            row
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FixtureView {
    pub id: String,
    pub name: String,
    pub universe: u16,
    pub address: u16,
    #[serde(rename = "type")]
    pub profile_type: String,
    pub ignore_grand_master: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectView {
    pub id: String,
    pub name: String,
    pub raw: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<EffectSpecView>,
}

fn is_one(v: &usize) -> bool {
    *v == 1
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutCellView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "is_one")]
    pub row_span: usize,
    #[serde(skip_serializing_if = "is_one")]
    pub col_span: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<LayoutCategory>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutPageView {
    pub name: String,
    pub rows: usize,
    pub cols: usize,
    pub grid: Vec<Vec<Option<LayoutCellView>>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutsView {
    pub fixtures: Vec<LayoutPageView>,
    pub groups: Vec<LayoutPageView>,
    pub cues: Vec<LayoutPageView>,
    pub cuelists: Vec<LayoutPageView>,
    pub presets: Vec<LayoutPageView>,
    pub effects: Vec<LayoutPageView>,
    pub executors: Vec<LayoutPageView>,
    pub playbacks: Vec<LayoutPageView>,
}

fn serialize_ordered_cell_map<S>(
    entries: &[(String, Vec<String>)],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_map(entries.iter().map(|(k, v)| (k, v)))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileView {
    pub channels: Vec<String>,
    pub params: Vec<String>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "serialize_ordered_cell_map"
    )]
    pub cells: Vec<(String, Vec<String>)>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub fixtures: Vec<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantize: Option<crate::settings::QuantizeGrid>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantize: Option<crate::settings::QuantizeGrid>,
    pub steps: Vec<CueListStepView>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExecutorView {
    #[serde(flatten)]
    pub executor: Executor,
    #[serde(skip_serializing_if = "is_false")]
    pub system: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupView {
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub fixtures: BTreeMap<String, FixtureView>,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub groups: BTreeMap<String, GroupView>,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub cues: BTreeMap<String, CueView>,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub cuelists: BTreeMap<String, CueListView>,
    pub presets: PresetStore,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub effects: BTreeMap<String, EffectView>,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub playbacks: BTreeMap<String, PlaybackConfig>,
    #[serde(serialize_with = "crate::store::id::serialize_numeric_sorted_map")]
    pub executors: BTreeMap<String, ExecutorView>,
    pub globals: BTreeMap<String, crate::store::global_store::GlobalParamConfig>,
    pub universes: Vec<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InitPayload {
    pub setup: SetupView,
    pub profiles: BTreeMap<String, ProfileView>,
    pub layouts: LayoutsView,
    pub state: EngineSnapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi: Vec<crate::input::midi::MidiDeviceStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<crate::output::config::OutputStatus>,
}

pub fn fixtures_and_profiles(
    fixtures: &HashMap<String, Arc<Fixture>>,
) -> (BTreeMap<String, FixtureView>, BTreeMap<String, ProfileView>) {
    let mut fixture_views = BTreeMap::new();
    let mut profiles = BTreeMap::new();
    let mut ids: Vec<&String> = fixtures.keys().collect();
    ids.sort_by(|a, b| crate::store::id::cmp_numeric_id(a, b));
    for id in ids {
        let fix = &fixtures[id];
        fixture_views.insert(
            id.clone(),
            FixtureView {
                id: id.clone(),
                name: fix.name.clone(),
                universe: fix.universe,
                address: fix.address,
                profile_type: fix.profile.name.clone(),
                ignore_grand_master: fix.ignore_grand_master,
            },
        );

        if !profiles.contains_key(&fix.profile.name) {
            let channels = fix
                .mode_channels
                .iter()
                .map(|c| c.clone().unwrap_or_default())
                .collect();
            let params = fix.param_order.clone();
            let cells = fix
                .cell_channel_order
                .iter()
                .filter_map(|ck| {
                    fix.cells
                        .get(ck)
                        .map(|cell| (ck.clone(), cell.param_order.clone()))
                })
                .collect();
            let groups = fix
                .cell_groups
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            profiles.insert(
                fix.profile.name.clone(),
                ProfileView {
                    channels,
                    params,
                    cells,
                    groups,
                },
            );
        }
    }

    (fixture_views, profiles)
}

pub fn effect_views(effect_store: &EffectStore) -> BTreeMap<String, EffectView> {
    effect_store
        .effects
        .iter()
        .map(|(id, fx)| {
            (
                id.clone(),
                EffectView {
                    id: id.clone(),
                    name: fx.name.clone(),
                    raw: fx.raw.clone(),
                    spec: fx
                        .spec
                        .as_ref()
                        .map(|s| effect_spec_view(s, Some(id.clone()), Some(fx.name.clone()))),
                },
            )
        })
        .collect()
}

pub fn hydrate_page(page: &LayoutPage) -> LayoutPageView {
    let mut grid = vec![vec![None; page.cols]; page.rows];
    for item in &page.items {
        if item.row == 0 || item.col == 0 || item.row > page.rows || item.col > page.cols {
            log::warn!(
                "Skipping out-of-bounds layout item '{}' at ({}, {}) on page '{}' ({}x{})",
                item.id,
                item.row,
                item.col,
                page.name,
                page.rows,
                page.cols
            );
            continue;
        }
        grid[item.row - 1][item.col - 1] = Some(LayoutCellView {
            id: item.id.clone(),
            color: item.color.clone(),
            label: item.label.clone(),
            row_span: item.row_span,
            col_span: item.col_span,
            kind: item.kind,
        });
    }
    LayoutPageView {
        name: page.name.clone(),
        rows: page.rows,
        cols: page.cols,
        grid,
    }
}

pub fn layouts_view(store: &LayoutStore) -> LayoutsView {
    LayoutsView {
        fixtures: store.fixtures.iter().map(hydrate_page).collect(),
        groups: store.groups.iter().map(hydrate_page).collect(),
        cues: store.cues.iter().map(hydrate_page).collect(),
        cuelists: store.cuelists.iter().map(hydrate_page).collect(),
        presets: store.presets.iter().map(hydrate_page).collect(),
        effects: store.effects.iter().map(hydrate_page).collect(),
        executors: store.executors.iter().map(hydrate_page).collect(),
        playbacks: store.playbacks.iter().map(hydrate_page).collect(),
    }
}

pub fn group_views(group_store: &GroupStore) -> BTreeMap<String, GroupView> {
    group_store
        .groups
        .iter()
        .map(|(id, g)| {
            (
                id.clone(),
                GroupView {
                    id: id.clone(),
                    name: g.name.clone(),
                    fixtures: g.fixtures.clone(),
                },
            )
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
        quantize: cue.quantize,
        rows: command_rows(&cue.parsed_commands, presets),
    }
}

pub fn cue_views(cue_store: &CueStore, presets: &PresetStore) -> BTreeMap<String, CueView> {
    cue_store
        .cues
        .iter()
        .map(|(id, cue)| (id.clone(), cue_view(id, cue, presets)))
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
        quantize: list.quantize,
        steps,
    }
}

pub fn cue_list_views(cue_list_store: &CueListStore) -> BTreeMap<String, CueListView> {
    cue_list_store
        .lists
        .iter()
        .map(|(id, list)| (id.clone(), cue_list_view(id, list)))
        .collect()
}

pub fn init_payload(
    show: &Show,
    fixtures: &HashMap<String, Arc<Fixture>>,
    state: EngineSnapshot,
    midi: Vec<crate::input::midi::MidiDeviceStatus>,
    outputs: Vec<crate::output::config::OutputStatus>,
    universe_count: usize,
) -> InitPayload {
    let layouts = show.layouts.read().unwrap();
    let groups = show.groups.read().unwrap();
    let cues = show.cues.read().unwrap();
    let cuelists = show.cuelists.read().unwrap();
    let presets = show.presets.read().unwrap();
    let effects = show.effects.read().unwrap();
    let playbacks = show.playbacks.read().unwrap();
    let executors = show.executors.read().unwrap();
    let globals = show.globals.read().unwrap();

    let (fixture_views, profiles) = fixtures_and_profiles(fixtures);
    InitPayload {
        setup: SetupView {
            fixtures: fixture_views,
            groups: group_views(&groups),
            cues: cue_views(&cues, &presets),
            cuelists: cue_list_views(&cuelists),
            presets: presets.clone(),
            effects: effect_views(&effects),
            playbacks: playbacks
                .playbacks
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            executors: executors
                .executors
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        ExecutorView {
                            executor: v.clone(),
                            system: crate::store::executor_store::is_system_executor_id(k),
                        },
                    )
                })
                .collect(),
            globals: globals.globals.clone(),
            universes: (1..=(universe_count.max(1) as u16)).collect(),
        },
        profiles,
        layouts: layouts_view(&layouts),
        state,
        midi,
        outputs,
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
        let mut resolver = |_p: &str, n: &str| n.to_string();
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
        assert_eq!(j1["target"], "f1,f2");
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
        assert_eq!(j3["target"], "f1.Green");
        assert_eq!(j3["kind"], Value::Null);

        // W4: f1@Purpel (missing)
        let r4 = command_rows(&parse_with("f1@Purpel"), &presets);
        let j4 = serde_json::to_value(&r4[0]).unwrap();
        assert_eq!(j4["kind"], Value::Null);
        assert_eq!(j4["missing"], true);
        assert_eq!(j4["value"], "Purpel");

        // W5: 1..3@fx(tri,h=100%,t=1s,op=abs)
        let r5 = command_rows(&parse_with("1..3@fx(tri,h=100%,t=1s,op=abs)"), &presets);
        let j5 = serde_json::to_value(&r5[0]).unwrap();
        assert_eq!(j5["target"], "1..3");
        assert_eq!(j5["tgt"], "1..3");
        assert_eq!(j5["op"], "channel");
        assert_eq!(j5["value"], Value::Null);
        let fx = &j5["effect_spec"];
        assert_eq!(fx["id"], Value::Null);
        assert_eq!(fx["name"], Value::Null);
        assert_eq!(fx["kind"], "wave");
        assert_eq!(fx["shape"], "triangle");
        assert_eq!(fx["height"], 100);
        assert_eq!(fx["time"], "1s");
        assert_eq!(fx["op"], "Abs");
        assert_eq!(fx.get("width"), Some(&json!(100)));
        assert_eq!(fx.get("sub_effects"), None);
    }

    #[test]
    fn test_effect_spec_view_with_id_name_and_sub_effects() {
        let spec = EffectSpec {
            effect: EffectFn::Random {
                height: ParamRef::SubEffect(0),
                easing: Easing::Sine,
                zero_return: true,
                periodic: crate::engine::fx::PeriodicParams {
                    time: EffectDuration::beats(2.0),
                    width: ParamRef::Literal(50.0),
                    phase: PhaseSpread::Percent(100.0),
                    split: 1,
                    mirror: false,
                    group_by: 1,
                    direction: WaveDirection::Forward,
                    offset: 0.0,
                    loops: None,
                },
            },
            op: MathOp::Add,
            sub_effects: vec![SubEffectSpec {
                effect: EffectFn::Wave {
                    shape: WaveShape::Triangle,
                    height: ParamRef::Literal(100.0),
                    periodic: crate::engine::fx::PeriodicParams {
                        time: EffectDuration::seconds(4.0),
                        width: ParamRef::Literal(100.0),
                        phase: PhaseSpread::Percent(100.0),
                        split: 1,
                        mirror: false,
                        group_by: 1,
                        direction: WaveDirection::Forward,
                        offset: 0.0,
                        loops: None,
                    },
                },
                op: MathOp::Replace,
            }],
            ease_param: None,
        };

        let view = effect_spec_view(&spec, Some("fx1".into()), Some("Sparkle".into()));
        let j = serde_json::to_value(&view).unwrap();
        assert_eq!(j["id"], "fx1");
        assert_eq!(j["name"], "Sparkle");
        assert_eq!(j["kind"], "random");
        assert_eq!(j["height"], json!({ "sub_effect": 0 }));
        assert_eq!(j["time"], "2b");
        assert_eq!(j["easing"], "Sine");
        assert_eq!(j["zero_return"], true);
        assert_eq!(j["op"], "Add");
        assert_eq!(j["width"], 50);
        assert_eq!(j["sub_effects"][0]["kind"], "wave");
        assert_eq!(j["sub_effects"][0]["shape"], "triangle");
        assert_eq!(j["sub_effects"][0]["height"], 100);
        assert_eq!(j["sub_effects"][0]["time"], "4s");
        assert_eq!(j["sub_effects"][0]["op"], "Abs");
    }

    #[test]
    fn test_fixtures_and_profiles_map_and_dedup() {
        use crate::engine::profile::{OflChannel, OflMode, OflProfile};

        let profile_a = Arc::new(OflProfile {
            name: "RGBW".into(),
            available_channels: HashMap::from([
                (
                    "Red".into(),
                    OflChannel::single("ColorIntensity", Some("Red".into())),
                ),
                (
                    "Green".into(),
                    OflChannel::single("ColorIntensity", Some("Green".into())),
                ),
            ]),
            modes: vec![OflMode::from_names("2ch", vec!["Red".into(), "Green".into()])],
            ..Default::default()
        });
        let profile_b = Arc::new(OflProfile {
            name: "Dimmer".into(),
            available_channels: HashMap::from([(
                "Dimmer".into(),
                OflChannel::single("Intensity", None),
            )]),
            modes: vec![OflMode::from_names("1ch", vec!["Dimmer".into()])],
            ..Default::default()
        });

        let fixtures = HashMap::from([
            ("F1".into(), Arc::new(Fixture::new("F1", 1, profile_a.clone(), 0))),
            ("F2".into(), Arc::new(Fixture::new("F2", 10, profile_a, 0))),
            ("F3".into(), Arc::new(Fixture::new("F3", 20, profile_b.clone(), 0))),
            ("F4".into(), Arc::new(Fixture::new("F4", 30, Arc::new(OflProfile {
                name: "Empty".into(),
                ..Default::default()
            }), 0))),
        ]);

        let (fixture_views, profiles) = fixtures_and_profiles(&fixtures);
        let ids: Vec<&str> = fixture_views.keys().map(|s| s.as_str()).collect();
        assert_eq!(ids, vec!["F1", "F2", "F3", "F4"]);
        assert_eq!(profiles.len(), 3);
        assert_eq!(profiles["RGBW"].channels, vec!["Red", "Green"]);
        assert_eq!(profiles["Dimmer"].channels, vec!["Dimmer"]);
        assert!(profiles["Empty"].channels.is_empty());

        let f3 = serde_json::to_value(&fixture_views["F3"]).unwrap();
        assert_eq!(f3["type"], "Dimmer");
        assert_eq!(f3["id"], "F3");
        assert_eq!(f3["address"], 20);
        assert_eq!(f3["ignore_grand_master"], false);

        let mut f_ign = Fixture::new("Ignored", 40, profile_b, 0);
        f_ign.ignore_grand_master = true;
        let (ign_views, _) = fixtures_and_profiles(&HashMap::from([("F5".into(), Arc::new(f_ign))]));
        let f5 = serde_json::to_value(&ign_views["F5"]).unwrap();
        assert_eq!(f5["ignore_grand_master"], true);
    }

    #[test]
    fn test_b034_profile_view_uses_expanded_mode_channels() {
        use crate::engine::profile::OflProfile;

        let stage = Arc::new(OflProfile::load("config/profiles/stage_wash_7x12w.json").unwrap());
        let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
        let fixtures = HashMap::from([
            ("W1".into(), Arc::new(Fixture::new("W1", 1, stage, 1))),
            ("B1".into(), Arc::new(Fixture::new("B1", 20, bar, 0))),
        ]);
        let (_, profiles) = fixtures_and_profiles(&fixtures);

        assert_eq!(profiles["Stage Wash 12W x 7"].channels.len(), 15);
        assert_eq!(profiles["Stage Wash 12W x 7"].channels[1], "Pan fine");

        let bar_ch = &profiles["3in1 RGB Pixel Light Bar"].channels;
        assert_eq!(bar_ch.len(), 75);
        assert_eq!(bar_ch[0], "Dimmer");
        assert_eq!(bar_ch[2], "Beam 1");
        assert_eq!(bar_ch[14], "W1 White");
        assert_eq!(bar_ch[27], "P1 Red");
        assert_eq!(bar_ch[74], "P16 Blue");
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
                fixtures: vec!["F2".into()],
            },
        );
        group_store.groups.insert(
            "g1".into(),
            Group {
                name: "Spot".into(),
                fixtures: vec!["F1".into()],
            },
        );
        let groups = group_views(&group_store);
        assert_eq!(
            groups.keys().map(|s| s.as_str()).collect::<Vec<_>>(),
            vec!["g1", "g2"]
        );
        let jg1 = serde_json::to_value(&groups["g1"]).unwrap();
        assert_eq!(jg1["fixtures"], json!(["F1"]));
        assert!(jg1.get("heads").is_none());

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
            views.keys().map(|s| s.as_str()).collect::<Vec<_>>(),
            vec!["q2", "q88"]
        );
        let j2 = serde_json::to_value(&views["q2"]).unwrap();
        assert_eq!(j2["hold"], Value::Null);
        let j88 = serde_json::to_value(&views["q88"]).unwrap();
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
                quantize: None,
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
                quantize: None,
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
            views.keys().map(|s| s.as_str()).collect::<Vec<_>>(),
            vec!["s1", "s2"]
        );

        let j1 = serde_json::to_value(&views["s1"]).unwrap();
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

        let j2 = serde_json::to_value(&views["s2"]).unwrap();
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

        let r_inline = command_rows(&parse_with("f1@fx(bell, 100%/2s, 1:2b)/3s"), &presets);
        let ji = serde_json::to_value(&r_inline[0]).unwrap();
        assert_eq!(ji["ease_in"], "3s");
        assert_eq!(ji["effect_spec"]["kind"], "wave");
        assert_eq!(ji["effect_spec"]["height"], json!({ "sub_effect": 0 }));
        assert_eq!(ji["effect_spec"]["time"], "0.5b");
        assert_eq!(ji["effect_spec"]["sub_effects"][0]["kind"], "ease");
        assert_eq!(ji["effect_spec"]["sub_effects"][0]["to_val"], 100);
        assert_eq!(ji["effect_spec"]["sub_effects"][0]["duration"], "2s");

        let r_ep = command_rows(&parse_with("f1@fx(rnd, 100%, 1s, ease_param=width)/2s"), &presets);
        let jep = serde_json::to_value(&r_ep[0]).unwrap();
        assert_eq!(jep["ease_in"], "2s");
        assert_eq!(jep["effect_spec"]["ease_param"], "width");

        // 2. init_payload check for CueList + Executor ease_in/ease_out (no fade_in/fade_out)
        let show = Show::default();
        show.cues.write().unwrap().cues.insert(
            "q1".into(),
            Cue::new("First", parse_with("f1@Locate")),
        );
        show.presets.write().unwrap().insert(
            "Red",
            Preset::typed(PresetKind::Color, HashMap::from([("Red".into(), 100.0)])),
        );
        show.cuelists.write().unwrap().lists.insert(
            "s1".into(),
            CueList {
                name: "Seq1".into(),
                priority: 75,
                release_on_advance: true,
                loop_list: false,
                ease_in: Some(EffectDuration::seconds(1.5)),
                ease_out: Some(EffectDuration::seconds(2.5)),
                override_times: true,
                quantize: None,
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
                quantize: None,
            },
        );
        show.playbacks.write().unwrap().playbacks.insert(
            "PB1".into(),
            PlaybackConfig {
                name: "PB1".into(),
                cue_list: Some("s1".into()),
                priority: 50,
                min: 0.0,
                max: 255.0,
                at_min: Some(crate::store::playback_store::PlayCommand::Stop),
                above_min: Some(crate::store::playback_store::PlayCommand::Go),
                at_max: None,
                below_max: None,
            },
        );

        let midi_status = vec![crate::input::midi::MidiDeviceStatus {
            id: "mc707".into(),
            match_pattern: "MC-707".into(),
            index: 0,
            surface: "mc707".into(),
            enabled: true,
            connected_port: Some("MC-707".into()),
            last_error: None,
        }];
        let output_status = vec![crate::output::config::OutputStatus {
            id: "main_artnet".into(),
            kind: "artnet".into(),
            enabled: true,
            active: true,
            target: "2.0.0.1".into(),
            routes: vec!["u1->0".into(), "u2->1".into()],
            last_error: None,
        }];
        let rgb_profile =
            Arc::new(crate::engine::profile::OflProfile::load("config/profiles/generic_rgb.json").unwrap());
        let mut fixtures = HashMap::new();
        fixtures.insert(
            "1".into(),
            Arc::new(Fixture::new_in_universe("U2 Par", 2, 10, rgb_profile, 0)),
        );
        let payload = init_payload(
            &show,
            &fixtures,
            EngineSnapshot::default(),
            midi_status,
            output_status,
            4,
        );
        let j = serde_json::to_value(&payload).unwrap();
        assert_eq!(j["midi"][0]["id"], "mc707");
        assert_eq!(j["midi"][0]["connected_port"], "MC-707");
        assert_eq!(j["outputs"][0]["id"], "main_artnet");
        assert_eq!(j["outputs"][0]["type"], "artnet");
        assert_eq!(j["outputs"][0]["active"], true);
        assert_eq!(j["outputs"][0]["routes"], json!(["u1->0", "u2->1"]));
        assert_eq!(j["setup"]["fixtures"]["1"]["universe"], 2);
        assert_eq!(j["setup"]["fixtures"]["1"]["address"], 10);
        assert_eq!(j["setup"]["cuelists"]["s1"]["priority"], 75);
        assert_eq!(j["setup"]["cuelists"]["s1"]["ease_in"], "1.5s");
        assert_eq!(j["setup"]["cuelists"]["s1"]["ease_out"], "2.5s");
        assert_eq!(j["setup"]["cuelists"]["s1"]["override_times"], true);
        assert_eq!(j["setup"]["cuelists"]["s1"]["steps"][0]["override_times"], false);
        assert_eq!(j["setup"]["universes"], json!([1, 2, 3, 4]));
        assert_eq!(j["setup"]["presets"]["Red"]["kind"], "Color");
        assert_eq!(j["setup"]["presets"]["Red"]["params"]["Red"], 100.0);
        assert!(j["setup"]["playbacks"].is_object());
        assert_eq!(j["setup"]["playbacks"]["PB1"]["cue_list"], "s1");
        assert_eq!(j["setup"]["playbacks"]["PB1"]["above_min"], "Go");
        assert_eq!(j["setup"]["playbacks"]["PB1"]["at_min"], "Stop");
        assert_eq!(j["setup"]["executors"]["x1"]["ease_in"], "1s");
        assert_eq!(j["setup"]["executors"]["x1"]["ease_out"], "2s");
        assert_eq!(j["setup"]["executors"]["x1"]["priority"], 80);
        assert!(j["setup"]["executors"]["x1"].get("fade_in").is_none());
        assert!(j["setup"]["executors"]["x1"].get("fade_out").is_none());
        assert!(j["setup"]["executors"]["x1"].get("system").is_none());
        show.executors.write().unwrap().ensure_system_executors();
        let payload_dbo = init_payload(&show, &fixtures, EngineSnapshot::default(), Vec::new(), Vec::new(), 4);
        let j_dbo = serde_json::to_value(&payload_dbo).unwrap();
        assert_eq!(j_dbo["setup"]["executors"]["dbo"]["system"], true);
        assert!(j_dbo["setup"]["executors"]["x1"].get("system").is_none());
        assert!(j.get("state").is_some());
    }

    #[test]
    fn test_b032_cue_view_include_row_timings() {
        use crate::store::cue_store::{Cue, CueStore};

        let presets = seeded_presets();
        let mut store = CueStore::new();
        let mut q10 = Cue::new("WithIncludes", vec![]);
        q10.commands = vec!["add q1/1s/2s/3s/4s".into(), "add q2/2b".into()];
        q10.parse_raw_commands_with_id("10", &ParserState::default());
        store.cues.insert("10".into(), q10);

        let views = cue_views(&store, &presets);
        assert_eq!(views.len(), 1);
        let j = serde_json::to_value(&views["10"]).unwrap();
        assert_eq!(j["rows"].as_array().unwrap().len(), 2);

        let r0 = &j["rows"][0];
        assert_eq!(r0["op"], "include");
        assert_eq!(r0["target"], "1");
        assert_eq!(r0["tgt"], "q1");
        assert_eq!(r0["delay"], "1s");
        assert_eq!(r0["ease_in"], "2s");
        assert_eq!(r0["hold"], "3s");
        assert_eq!(r0["ease_out"], "4s");
        assert_eq!(r0["value"], Value::Null);
        assert_eq!(r0["kind"], Value::Null);
        assert_eq!(r0["effect_spec"], Value::Null);

        let r1 = &j["rows"][1];
        assert_eq!(r1["op"], "include");
        assert_eq!(r1["target"], "2");
        assert_eq!(r1["tgt"], "q2");
        assert_eq!(r1["delay"], Value::Null);
        assert_eq!(r1["ease_in"], "2b");
        assert_eq!(r1["hold"], Value::Null);
        assert_eq!(r1["ease_out"], Value::Null);
    }

    #[test]
    fn test_command_row_tgt_compact_formatting() {
        let presets = seeded_presets();

        let r_range = command_rows(&parse_with("f1..5@Red"), &presets);
        let j_range = serde_json::to_value(&r_range[0]).unwrap();
        assert_eq!(j_range["target"], "f1,f2,f3,f4,f5");
        assert_eq!(j_range["tgt"], "f1..5");

        let r_dot = command_rows(&parse_with("f1..4.red@100"), &presets);
        let j_dot = serde_json::to_value(&r_dot[0]).unwrap();
        assert_eq!(j_dot["target"], "f1,f2,f3,f4.Red");
        assert_eq!(j_dot["tgt"], "f1..4.Red");
    }

    #[test]
    fn test_b037_e2e_display_init_and_cell_command_rows() {
        use crate::engine::profile::OflProfile;
        use crate::store::cue_store::Cue;

        let sw = Arc::new(OflProfile::load("config/profiles/stage_wash_7x12w.json").unwrap());
        let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
        let fixtures = HashMap::from([
            ("1".into(), Arc::new(Fixture::new("Wash 1", 1, sw, 1))),
            ("2".into(), Arc::new(Fixture::new("Bar 1", 21, bar, 0))),
        ]);

        let show = Show::default();
        *show.presets.write().unwrap() = PresetStore::load_from_file("config/show/presets.json");

        let mut st = ParserState::default();
        st.set_fixture_cells(&fixtures);
        let mut resolver = |_p: &str, n: &str| n.to_string();
        let raw_cmds = [
            "f2.p1..16@red",
            "f2.rgb.red@fx(tri,h=100%,t=1s,op=abs)",
            "f2.p3.red@100",
        ];
        let mut parsed = Vec::new();
        for raw in raw_cmds {
            parsed.extend(parse_command(raw, &mut st, &mut resolver).unwrap().unwrap());
        }
        let mut q1 = Cue::new("BarTest", parsed);
        q1.commands = raw_cmds.iter().map(|s| s.to_string()).collect();
        show.cues.write().unwrap().cues.insert("1".into(), q1);

        let payload = init_payload(&show, &fixtures, EngineSnapshot::default(), Vec::new(), Vec::new(), 4);
        let j = serde_json::to_value(&payload).unwrap();

        let sw_ch = j["profiles"]["Stage Wash 12W x 7"]["channels"]
            .as_array()
            .unwrap();
        assert_eq!(sw_ch.len(), 15);
        assert_eq!(sw_ch[0], "Pan");
        assert_eq!(sw_ch[1], "Pan fine");
        assert_eq!(sw_ch[4], "Pan/Tilt Speed");

        let bar_ch = j["profiles"]["3in1 RGB Pixel Light Bar"]["channels"]
            .as_array()
            .unwrap();
        assert_eq!(bar_ch.len(), 75);
        assert_eq!(bar_ch[0], "Dimmer");
        assert_eq!(bar_ch[2], "Beam 1");
        assert_eq!(bar_ch[14], "W1 White");
        assert_eq!(bar_ch[27], "P1 Red");
        assert_eq!(bar_ch[74], "P16 Blue");

        let rows = j["setup"]["cues"]["1"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["tgt"], "f2.P1..16");
        assert_eq!(rows[0]["kind"], "Color");
        assert_eq!(rows[0]["value"], "red");
        assert_eq!(rows[1]["tgt"], "f2.RGB.Red");
        assert_eq!(rows[1]["effect_spec"]["kind"], "wave");
        assert_eq!(rows[2]["tgt"], "f2.P3.Red");
        assert_eq!(rows[2]["value"], 100);
    }

    #[test]
    fn test_profile_view_params_cells_and_groups() {
        use crate::engine::profile::OflProfile;

        let sw = Arc::new(OflProfile::load("config/profiles/stage_wash_7x12w.json").unwrap());
        let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
        let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());

        let fixtures = HashMap::from([
            ("F1".into(), Arc::new(Fixture::new("F1", 1, sw, 1))),
            ("F2".into(), Arc::new(Fixture::new("F2", 21, bar, 0))),
            ("F3".into(), Arc::new(Fixture::new("F3", 100, rgb, 0))),
        ]);

        let (_, profiles) = fixtures_and_profiles(&fixtures);
        let j = serde_json::to_value(&profiles).unwrap();

        // Non-matrix moving head: channel order, fine channels hidden, cells & groups omitted
        let sw_obj = j["Stage Wash 12W x 7"].as_object().unwrap();
        assert_eq!(
            sw_obj["params"],
            serde_json::json!([
                "Pan",
                "Tilt",
                "Pan_Tilt_Speed",
                "Zoom",
                "Dimmer",
                "Shutter",
                "Red",
                "Green",
                "Blue",
                "White",
                "Macros",
                "Macro_Speed",
                "Control"
            ])
        );
        assert!(!sw_obj.contains_key("cells"));
        assert!(!sw_obj.contains_key("groups"));

        // Non-matrix virtual-dimmer fixture: physical channels in order + virtual Dimmer
        let rgb_obj = j["Generic RGB Par"].as_object().unwrap();
        assert_eq!(
            rgb_obj["params"],
            serde_json::json!(["Red", "Green", "Blue", "Dimmer"])
        );
        assert!(!rgb_obj.contains_key("cells"));
        assert!(!rgb_obj.contains_key("groups"));

        // Matrix bar: parent params + normalized cells map (in channel order) + groups
        let bar_view = &profiles["3in1 RGB Pixel Light Bar"];
        let bar_json_str = serde_json::to_string(bar_view).unwrap();
        let bar_obj = j["3in1 RGB Pixel Light Bar"].as_object().unwrap();
        assert_eq!(bar_obj["params"], serde_json::json!(["Dimmer", "Strobe"]));

        let cells = bar_obj["cells"].as_object().unwrap();
        assert_eq!(cells.len(), 41);
        assert_eq!(cells["Beam_1"], serde_json::json!(["Warm_White"]));
        assert_eq!(cells["W1"], serde_json::json!(["White"]));
        assert_eq!(cells["P1"], serde_json::json!(["Red", "Green", "Blue"]));

        let pos_b1 = bar_json_str.find("\"Beam_1\"").unwrap();
        let pos_b12 = bar_json_str.find("\"Beam_12\"").unwrap();
        let pos_w1 = bar_json_str.find("\"W1\"").unwrap();
        let pos_w13 = bar_json_str.find("\"W13\"").unwrap();
        let pos_p1 = bar_json_str.find("\"P1\"").unwrap();
        assert!(pos_b1 < pos_b12 && pos_b12 < pos_w1 && pos_w1 < pos_w13 && pos_w13 < pos_p1);

        let groups = bar_obj["groups"].as_object().unwrap();
        assert_eq!(groups["Beams"].as_array().unwrap().len(), 12);
        assert_eq!(groups["Master"].as_array().unwrap().len(), 41);
        assert_eq!(groups["RGB"].as_array().unwrap().len(), 16);
        assert_eq!(groups["White"].as_array().unwrap().len(), 13);
        assert_eq!(groups["Beams"][0], "Beam_1");
        assert_eq!(groups["Beams"][11], "Beam_12");
        assert_eq!(groups["RGB"][0], "P1");
        assert_eq!(groups["RGB"][15], "P16");
    }

    #[test]
    fn test_b048_wave_fx_control_and_short_mathop_views() {
        use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};

        let wave_spec = EffectSpec {
            effect: EffectFn::Wave {
                shape: WaveShape::Bell,
                height: ParamRef::Literal(-50.0),
                periodic: crate::engine::fx::PeriodicParams {
                    time: EffectDuration::beats(0.25),
                    width: ParamRef::Literal(200.0),
                    phase: PhaseSpread::Percent(-100.0),
                    split: 2,
                    mirror: true,
                    group_by: 2,
                    direction: WaveDirection::Bounce,
                    offset: 0.5,
                    loops: Some(1),
                },
            },
            op: MathOp::Multiply,
            sub_effects: vec![],
            ease_param: None,
        };

        let view = effect_spec_view(&wave_spec, None, None);
        let j = serde_json::to_value(&view).unwrap();
        assert_eq!(j["kind"], "wave");
        assert_eq!(j["shape"], "bell");
        assert_eq!(j["height"], -50);
        assert_eq!(j["time"], "0.25b");
        assert_eq!(j["width"], 200, "Wave.width must not collide with EffectSpecView.width");
        assert_eq!(j["phase"], "-100%");
        assert_eq!(j["split"], 2);
        assert_eq!(j["mirror"], true);
        assert_eq!(j["group_by"], 2);
        assert_eq!(j["direction"], "bounce");
        assert_eq!(j["offset"], 0.5);
        assert_eq!(j["loops"], 1);
        assert_eq!(j["op"], "Mul");

        let presets = PresetStore::default();
        let cmds = vec![
            TimedCommand::untimed(Command::FxControl {
                target: Target::Fixtures(vec!["1".into(), "2".into()]),
                control: FxControl::Mutate(vec![
                    FxParamPatch::Time(FxPatchValue::Multiply(2.0)),
                    FxParamPatch::Height(FxPatchValue::Multiply(0.5)),
                ]),
            }),
            TimedCommand::untimed(Command::FxControl {
                target: Target::Fixtures(vec!["1".into()]),
                control: FxControl::Pause,
            }),
        ];
        let rows = command_rows(&cmds, &presets);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].op, "fx_control");
        assert_eq!(rows[0].tgt, "f1,f2");
        assert_eq!(rows[0].value, Some(json!("fx(t=2x,h=0.5x)")));
        assert_eq!(rows[1].op, "fx_control");
        assert_eq!(rows[1].tgt, "f1");
        assert_eq!(rows[1].value, Some(json!("fx(pause)")));

        assert_eq!(serde_json::to_value(MathOp::Add).unwrap(), "Add");
        assert_eq!(serde_json::to_value(MathOp::Subtract).unwrap(), "Sub");
        assert_eq!(serde_json::to_value(MathOp::Multiply).unwrap(), "Mul");
        assert_eq!(serde_json::to_value(MathOp::Replace).unwrap(), "Abs");
    }

    #[test]
    fn test_b060_init_layouts_dense_hydration_and_setup_effects() {
        use crate::settings::TimeUnit;
        use crate::store::layout_store::LayoutItem;

        let show = Show::default();
        *show.effects.write().unwrap() = EffectStore::from_json_str(
            r#"{"effects":{"fx3":{"name":"Wave","raw":"fx(bell,h=80%,t=8b,op=abs)"}}}"#,
            TimeUnit::Seconds,
        )
        .unwrap();
        show.layouts.write().unwrap().executors.push(LayoutPage {
            name: "Page 1".into(),
            rows: 2,
            cols: 3,
            items: vec![
                LayoutItem {
                    id: "x1".into(),
                    row: 1,
                    col: 1,
                    color: Some("#ff4400".into()),
                    label: Some("Strobe".into()),
                    row_span: 1,
                    col_span: 1,
                    kind: None,
                },
                LayoutItem {
                    id: "PB1".into(),
                    row: 1,
                    col: 3,
                    color: None,
                    label: None,
                    row_span: 2,
                    col_span: 1,
                    kind: Some(LayoutCategory::Playbacks),
                },
            ],
        });

        let payload = init_payload(&show, &HashMap::new(), EngineSnapshot::default(), Vec::new(), Vec::new(), 4);
        let j = serde_json::to_value(&payload).unwrap();

        // All 8 setup collections are objects
        for key in [
            "fixtures",
            "groups",
            "cues",
            "cuelists",
            "presets",
            "effects",
            "playbacks",
            "executors",
        ] {
            assert!(
                j["setup"][key].is_object(),
                "expected setup.{} to be an object",
                key
            );
        }
        assert!(j["setup"].get("heads").is_none());
        assert!(j["setup"].get("executor_pages").is_none());
        assert_eq!(j["setup"]["effects"]["fx3"]["name"], "Wave");
        assert_eq!(j["setup"]["effects"]["fx3"]["spec"]["kind"], "wave");

        // All 8 layout categories present at top level; empty ones are []
        for key in [
            "fixtures",
            "groups",
            "cues",
            "cuelists",
            "presets",
            "effects",
            "playbacks",
        ] {
            assert_eq!(j["layouts"][key], json!([]));
        }

        let exec_page = &j["layouts"]["executors"][0];
        assert_eq!(exec_page["name"], "Page 1");
        assert_eq!(exec_page["rows"], 2);
        assert_eq!(exec_page["cols"], 3);

        let grid = exec_page["grid"].as_array().unwrap();
        assert_eq!(grid.len(), 2);
        assert_eq!(grid[0].as_array().unwrap().len(), 3);

        let c00 = &grid[0][0];
        assert_eq!(c00["id"], "x1");
        assert_eq!(c00["color"], "#ff4400");
        assert_eq!(c00["label"], "Strobe");
        assert!(c00.get("row_span").is_none());
        assert!(c00.get("col_span").is_none());
        assert!(c00.get("kind").is_none());

        assert_eq!(grid[0][1], Value::Null);

        let c02 = &grid[0][2];
        assert_eq!(c02["id"], "PB1");
        assert_eq!(c02["row_span"], 2);
        assert!(c02.get("col_span").is_none());
        assert_eq!(c02["kind"], "playbacks");

        assert_eq!(grid[1][0], Value::Null);
        assert_eq!(grid[1][1], Value::Null);
        assert_eq!(grid[1][2], Value::Null);
    }

    #[test]
    fn test_b065_init_payload_numeric_key_ordering() {
        use crate::engine::events::{CueListSnapshot, LifecycleState};
        use crate::engine::profile::OflProfile;
        use crate::param::executor::{Executor, ExecutorType};
        use crate::store::effect_store::SavedEffect;
        use crate::store::group_store::Group;

        let assert_key_order = |raw_json: &str, section: &str, expected_keys: &[&str]| {
            let marker = format!("\"{}\":{{", section);
            let start = raw_json
                .find(&marker)
                .unwrap_or_else(|| panic!("section '{}' not found in {}", section, raw_json))
                + marker.len();
            let rest = &raw_json[start..];
            let mut prev_pos: Option<usize> = None;
            for key in expected_keys {
                let needle = format!("\"{}\":", key);
                let pos = rest
                    .find(&needle)
                    .unwrap_or_else(|| panic!("key '{}' not found in section '{}'", key, section));
                if let Some(prev) = prev_pos {
                    assert!(
                        pos > prev,
                        "expected key '{}' after previous key in section '{}' ({})",
                        key,
                        section,
                        &rest[..rest.len().min(200)]
                    );
                }
                prev_pos = Some(pos);
            }
        };

        let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
        let fixtures = HashMap::from([
            ("10".into(), Arc::new(Fixture::new("Ten", 1, rgb.clone(), 0))),
            ("2".into(), Arc::new(Fixture::new("Two", 4, rgb.clone(), 0))),
            ("1".into(), Arc::new(Fixture::new("One", 7, rgb, 0))),
        ]);

        let show = Show::default();
        for id in ["10", "2", "1"] {
            show.groups.write().unwrap().groups.insert(
                id.into(),
                Group {
                    name: format!("G{}", id),
                    fixtures: vec!["1".into()],
                },
            );
            show.cuelists.write().unwrap().lists.insert(
                id.into(),
                CueList {
                    name: format!("L{}", id),
                    priority: 50,
                    release_on_advance: true,
                    loop_list: true,
                    ease_in: None,
                    ease_out: None,
                    override_times: false,
                    quantize: None,
                    cues: vec![],
                },
            );
            show.effects.write().unwrap().effects.insert(
                id.into(),
                SavedEffect {
                    name: format!("FX{}", id),
                    raw: String::new(),
                    spec: None,
                },
            );
            show.playbacks.write().unwrap().playbacks.insert(
                id.into(),
                PlaybackConfig {
                    name: format!("PB{}", id),
                    cue_list: None,
                    priority: 50,
                    min: 0.0,
                    max: 255.0,
                    at_min: None,
                    above_min: None,
                    at_max: None,
                    below_max: None,
                },
            );
            show.executors.write().unwrap().executors.insert(
                id.into(),
                Executor {
                    name: format!("X{}", id),
                    exec_type: ExecutorType::Button,
                    on_cmd: None,
                    off_cmd: None,
                    ease_in: None,
                    ease_out: None,
                    priority: 50,
                    quantize: None,
                },
            );
        }
        for id in ["10.10", "10.2", "10.1", "10", "2", "1"] {
            show.cues
                .write()
                .unwrap()
                .cues
                .insert(id.into(), Cue::new(id, vec![]));
        }

        let mut state = EngineSnapshot::default();
        for id in ["10.10", "10.2", "10.1", "10", "2", "1"] {
            state.cues.insert(id.into(), LifecycleState::Active);
        }
        for id in ["10", "2", "1"] {
            state.cuelists.insert(
                id.into(),
                CueListSnapshot {
                    state: LifecycleState::Active,
                    step: Some(0),
                    steps: BTreeMap::new(),
                },
            );
        }

        let payload = init_payload(&show, &fixtures, state, Vec::new(), Vec::new(), 4);
        let raw = serde_json::to_string(&payload).unwrap();

        assert_key_order(&raw, "fixtures", &["1", "2", "10"]);
        assert_key_order(&raw, "groups", &["1", "2", "10"]);
        assert_key_order(&raw, "cues", &["1", "2", "10", "10.1", "10.2", "10.10"]);
        assert_key_order(&raw, "cuelists", &["1", "2", "10"]);
        assert_key_order(&raw, "effects", &["1", "2", "10"]);
        assert_key_order(&raw, "playbacks", &["1", "2", "10"]);
        assert_key_order(&raw, "executors", &["1", "2", "10"]);

        let state_start = raw.find("\"state\":{").unwrap();
        let state_json = &raw[state_start..];
        assert_key_order(state_json, "cues", &["1", "2", "10", "10.1", "10.2", "10.10"]);
        assert_key_order(state_json, "cuelists", &["1", "2", "10"]);
    }

    #[test]
    fn test_b077_random_effect_spec_view_roundtrip() {
        let presets = PresetStore::default();
        let cmds = parse_with(
            "f1..4@fx(rnd0,h=-75%,t=2b,w=40%,ph=50%,op=sub,into=2,mirror,by=2,bounce,offset=1:4b,once,sine,ease_param=width)",
        );
        let rows = command_rows(&cmds, &presets);
        let j = serde_json::to_value(&rows[0]).unwrap();
        let fx = &j["effect_spec"];
        assert_eq!(fx["kind"], "random");
        assert_eq!(fx["height"], -75);
        assert_eq!(fx["easing"], "Sine");
        assert_eq!(fx["zero_return"], true);
        assert_eq!(fx["time"], "2b");
        assert_eq!(fx["width"], 40);
        assert_eq!(fx["phase"], "50%");
        assert_eq!(fx["split"], 2);
        assert_eq!(fx["mirror"], true);
        assert_eq!(fx["group_by"], 2);
        assert_eq!(fx["direction"], "bounce");
        assert_eq!(fx["offset"], 0.25);
        assert_eq!(fx["loops"], 1);
        assert_eq!(fx["op"], "Sub");
        assert_eq!(fx["ease_param"], "width");
    }

    #[test]
    fn test_b079_preset_chase_effect_spec_view() {
        let presets = PresetStore::default();
        let cmds = parse_with(
            "f1..4@fx(chase,'Warm White','Cool, White',t=4b,mix=75%,w=40%,ph=50%,op=add,into=2,mirror,by=2,bounce,offset=1:4b,once,sine,ease_param=width)",
        );
        let rows = command_rows(&cmds, &presets);
        let j = serde_json::to_value(&rows[0]).unwrap();
        let fx = &j["effect_spec"];
        assert_eq!(fx["kind"], "preset_chase");
        assert_eq!(fx["presets"], json!(["Warm White", "Cool, White"]));
        assert_eq!(fx["mix"], 75);
        assert_eq!(fx["easing"], "Sine");
        assert_eq!(fx["time"], "4b");
        assert_eq!(fx["width"], 40);
        assert_eq!(fx["phase"], "50%");
        assert_eq!(fx["split"], 2);
        assert_eq!(fx["mirror"], true);
        assert_eq!(fx["group_by"], 2);
        assert_eq!(fx["direction"], "bounce");
        assert_eq!(fx["offset"], 0.25);
        assert_eq!(fx["loops"], 1);
        assert_eq!(fx["op"], "Add");
        assert_eq!(fx["ease_param"], "width");

        let rnd_cmds = parse_with("f1..4@fx(chase,Red,Green,ph=random)");
        let rnd_rows = command_rows(&rnd_cmds, &presets);
        let rnd_j = serde_json::to_value(&rnd_rows[0]).unwrap();
        assert_eq!(rnd_j["effect_spec"]["phase"], "random");
    }

    #[test]
    fn test_b095_named_param_ref_view_and_duration_serde() {
        let presets = PresetStore::default();
        let cmds = parse_with("f1@fx(sine,h=$fx_size,w=pb.1,t=$fx_time:b)");
        let rows = command_rows(&cmds, &presets);
        let j = serde_json::to_value(&rows[0]).unwrap();
        let fx = &j["effect_spec"];
        assert_eq!(fx["kind"], "wave");
        assert_eq!(fx["height"], "$fx_size");
        assert_eq!(fx["width"], "pb.1");
        assert_eq!(fx["time"], "$fx_time:b");

        let d_beats: EffectDuration = serde_json::from_str("\"$fx_time:b\"").unwrap();
        assert_eq!(
            d_beats,
            EffectDuration::Beats(ParamRef::Named("global.fx_time".into()))
        );
        assert_eq!(serde_json::to_string(&d_beats).unwrap(), "\"$fx_time:b\"");

        let d_pb: EffectDuration = serde_json::from_str("\"pb.3.value:s\"").unwrap();
        assert_eq!(
            d_pb,
            EffectDuration::Seconds(ParamRef::Named("pb.3.value".into()))
        );
        assert_eq!(serde_json::to_string(&d_pb).unwrap(), "\"pb.3.value:s\"");
    }
}

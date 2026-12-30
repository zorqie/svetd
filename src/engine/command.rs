use crate::engine::fx::{
    format_f32, Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, PhaseSpread,
    WaveDirection, WaveShape,
};
use crate::store::cue_store::Cue;

use super::target::Target;
use serde::{Deserialize, Serialize};

/// Hold duration for a command or cue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Hold {
    UntilRelease,
    For(EffectDuration),
}

/// Optional timing specification parsed from CLI or persisted on Cues / CueListSteps.
/// `None` means "unspecified" (eligible to be filled by outer layers);
/// `Some(EffectDuration::zero())` means an explicit `0` (will NOT be filled by fallback).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TimingSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "in", alias = "ease_in", alias = "fade_in")]
    pub ease_in: Option<EffectDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "out", alias = "ease_out", alias = "fade_out")]
    pub ease_out: Option<EffectDuration>,
}

/// Format a literal `EffectDuration` as a compact CLI string (e.g. `"2s"`, `"0.5b"`).
pub fn format_duration(d: &EffectDuration) -> String {
    use crate::engine::fx::ParamRef;
    let (val, unit) = match d {
        EffectDuration::Seconds(ParamRef::Literal(v)) => (*v, "s"),
        EffectDuration::Beats(ParamRef::Literal(v)) => (*v, "b"),
        EffectDuration::Seconds(ParamRef::Named(n)) => {
            return format!("{}:s", ParamRef::format_named_cli(n));
        }
        EffectDuration::Beats(ParamRef::Named(n)) => {
            return format!("{}:b", ParamRef::format_named_cli(n));
        }
        _ => return "0s".to_string(),
    };
    if val.fract().abs() < 1e-5 {
        format!("{}{}", val.round() as i64, unit)
    } else {
        format!("{}{}", val, unit)
    }
}

impl TimingSpec {
    pub fn is_empty(&self) -> bool {
        self.delay.is_none()
            && self.ease_in.is_none()
            && self.hold.is_none()
            && self.ease_out.is_none()
    }

    /// Fill `None` fields in `self` from `outer` (used when `override_times == false`).
    pub fn fallback(&self, outer: &TimingSpec) -> TimingSpec {
        TimingSpec {
            delay: self.delay.clone().or_else(|| outer.delay.clone()),
            ease_in: self.ease_in.clone().or_else(|| outer.ease_in.clone()),
            hold: self.hold.clone().or_else(|| outer.hold.clone()),
            ease_out: self.ease_out.clone().or_else(|| outer.ease_out.clone()),
        }
    }

    /// Override `self` with any `Some` fields in `outer` (used when `override_times == true`
    /// or when replacing a cue/step's persisted timing with a transient CLI timing).
    pub fn overridden(&self, outer: &TimingSpec) -> TimingSpec {
        TimingSpec {
            delay: outer.delay.clone().or_else(|| self.delay.clone()),
            ease_in: outer.ease_in.clone().or_else(|| self.ease_in.clone()),
            hold: outer.hold.clone().or_else(|| self.hold.clone()),
            ease_out: outer.ease_out.clone().or_else(|| self.ease_out.clone()),
        }
    }

    /// Apply `outer` onto `self` according to `override_all`.
    pub fn apply_outer(&self, outer: &TimingSpec, override_all: bool) -> TimingSpec {
        if override_all {
            self.overridden(outer)
        } else {
            self.fallback(outer)
        }
    }

    /// Format as CLI slash suffix (e.g. `""`, `"/5s"`, `"/1s/2s"`, `"/2s/5s//2s"`).
    pub fn format_cli_suffix(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        if self.delay.is_none() && self.hold.is_none() && self.ease_out.is_none() {
            if let Some(ref in_d) = self.ease_in {
                return format!("/{}", format_duration(in_d));
            }
        }
        if self.hold.is_none() && self.ease_out.is_none() {
            let d = self.delay.as_ref().map(format_duration).unwrap_or_default();
            let i = self.ease_in.as_ref().map(format_duration).unwrap_or_default();
            return format!("/{}/{}", d, i);
        }
        let d = self.delay.as_ref().map(format_duration).unwrap_or_default();
        let i = self.ease_in.as_ref().map(format_duration).unwrap_or_default();
        let h = match &self.hold {
            Some(Hold::For(dur)) => format_duration(dur),
            _ => String::new(),
        };
        let o = self.ease_out.as_ref().map(format_duration).unwrap_or_default();
        format!("/{}/{}/{}/{}", d, i, h, o)
    }

    /// Resolve any remaining `None`s to concrete defaults (`0s` for delay/in/out, `UntilRelease` for hold).
    pub fn resolve(&self, default_easing: Easing) -> Envelope {
        Envelope {
            delay: self.delay.clone().unwrap_or_else(EffectDuration::zero),
            ease_in: self.ease_in.clone().unwrap_or_else(EffectDuration::zero),
            hold: self.hold.clone().unwrap_or(Hold::UntilRelease),
            ease_out: self.ease_out.clone().unwrap_or_else(EffectDuration::zero),
            easing: default_easing,
        }
    }
}

/// Fully resolved envelope for a parameter activation in `LiveWorkspace`.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    pub delay: EffectDuration,
    pub ease_in: EffectDuration,
    pub hold: Hold,
    pub ease_out: EffectDuration,
    pub easing: Easing,
}

impl Default for Envelope {
    fn default() -> Self {
        Self {
            delay: EffectDuration::zero(),
            ease_in: EffectDuration::zero(),
            hold: Hold::UntilRelease,
            ease_out: EffectDuration::zero(),
            easing: Easing::Linear,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AtValue {
    Level(f32),
    Preset(String),
    Effect(crate::engine::fx::EffectSpec),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ChannelValue {
    Level(f32),
    Effect(crate::engine::fx::EffectSpec),
}

/// Value for a live `FxParamPatch`: either an absolute replacement or a relative multiplier (`Nx`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FxPatchValue<T> {
    Absolute(T),
    Multiply(f32),
}

/// A single parameter mutation inside `FxControl::Mutate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FxParamPatch {
    Shape(WaveShape),
    Height(FxPatchValue<f32>),
    Mix(FxPatchValue<f32>),
    Time(FxPatchValue<EffectDuration>),
    Width(FxPatchValue<f32>),
    Phase(FxPatchValue<PhaseSpread>),
    Op(MathOp),
    Split(usize),
    Mirror(bool),
    GroupBy(usize),
    Direction(WaveDirection),
    Offset(f32),
    Loops(Option<u32>),
}

/// Live control command applied to matching active `EffectGroup`(s) (`G6` / `G28`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FxControl {
    Pause,
    Resume,
    Reverse,
    SetDirection(WaveDirection),
    Mutate(Vec<FxParamPatch>),
}

impl FxControl {
    pub fn format_cli(&self) -> String {
        match self {
            FxControl::Pause => "fx(pause)".to_string(),
            FxControl::Resume => "fx(resume)".to_string(),
            FxControl::Reverse => "fx(reverse)".to_string(),
            FxControl::SetDirection(dir) => format!("fx({})", dir.cli_name()),
            FxControl::Mutate(patches) => {
                let mut parts = Vec::with_capacity(patches.len());
                for p in patches {
                    match p {
                        FxParamPatch::Shape(s) => parts.push(s.cli_name().to_string()),
                        FxParamPatch::Height(FxPatchValue::Absolute(v)) => {
                            parts.push(format!("h={}%", format_f32(*v)));
                        }
                        FxParamPatch::Height(FxPatchValue::Multiply(m)) => {
                            parts.push(format!("h={}x", format_f32(*m)));
                        }
                        FxParamPatch::Mix(FxPatchValue::Absolute(v)) => {
                            parts.push(format!("mix={}%", format_f32(*v)));
                        }
                        FxParamPatch::Mix(FxPatchValue::Multiply(m)) => {
                            parts.push(format!("mix={}x", format_f32(*m)));
                        }
                        FxParamPatch::Time(FxPatchValue::Absolute(d)) => {
                            parts.push(format!("t={}", format_duration(d)));
                        }
                        FxParamPatch::Time(FxPatchValue::Multiply(m)) => {
                            parts.push(format!("t={}x", format_f32(*m)));
                        }
                        FxParamPatch::Width(FxPatchValue::Absolute(v)) => {
                            parts.push(format!("w={}%", format_f32(*v)));
                        }
                        FxParamPatch::Width(FxPatchValue::Multiply(m)) => {
                            parts.push(format!("w={}x", format_f32(*m)));
                        }
                        FxParamPatch::Phase(FxPatchValue::Absolute(PhaseSpread::Percent(v))) => {
                            parts.push(format!("ph={}%", format_f32(*v)));
                        }
                        FxParamPatch::Phase(FxPatchValue::Absolute(PhaseSpread::Random)) => {
                            parts.push("ph=random".to_string());
                        }
                        FxParamPatch::Phase(FxPatchValue::Multiply(m)) => {
                            parts.push(format!("ph={}x", format_f32(*m)));
                        }
                        FxParamPatch::Op(op) => {
                            let s = match op {
                                MathOp::Replace => "abs",
                                MathOp::Add => "add",
                                MathOp::Subtract => "sub",
                                MathOp::Multiply => "mul",
                            };
                            parts.push(format!("op={}", s));
                        }
                        FxParamPatch::Split(n) => parts.push(format!("into={}", n)),
                        FxParamPatch::Mirror(true) => parts.push("mirror".to_string()),
                        FxParamPatch::Mirror(false) => parts.push("mirror=false".to_string()),
                        FxParamPatch::GroupBy(n) => parts.push(format!("by={}", n)),
                        FxParamPatch::Direction(dir) => parts.push(dir.cli_name().to_string()),
                        FxParamPatch::Offset(off) => {
                            parts.push(format!("offset={}b", format_f32(*off)));
                        }
                        FxParamPatch::Loops(None) => parts.push("loop=0".to_string()),
                        FxParamPatch::Loops(Some(1)) => parts.push("once".to_string()),
                        FxParamPatch::Loops(Some(n)) => parts.push(format!("loop={}", n)),
                    }
                }
                format!("fx({})", parts.join(","))
            }
        }
    }
}

/// Fold an `FxControl` directly into a stored `Wave`, `Random`, or `PresetChase` `EffectSpec`
/// (used by Programmer folding). Returns `false` for `Pause`/`Resume` or non-periodic specs.
pub fn apply_fx_control_to_spec(spec: &mut EffectSpec, control: &FxControl) -> bool {
    let (mut shape_opt, mut easing_opt, amp, is_chase, periodic) = match &mut spec.effect {
        EffectFn::Wave {
            shape,
            height,
            periodic,
        } => (Some(shape), None, height, false, periodic),
        EffectFn::Random {
            height,
            easing,
            periodic,
            ..
        } => (None, Some(easing), height, false, periodic),
        EffectFn::PresetChase {
            mix,
            easing,
            periodic,
            ..
        } => (None, Some(easing), mix, true, periodic),
        _ => return false,
    };

    match control {
        FxControl::Pause | FxControl::Resume => false,
        FxControl::Reverse => {
            periodic.direction = match periodic.direction {
                WaveDirection::Forward => WaveDirection::Backward,
                WaveDirection::Backward => WaveDirection::Forward,
                other => other,
            };
            true
        }
        FxControl::SetDirection(dir) => {
            periodic.direction = *dir;
            true
        }
        FxControl::Mutate(patches) => {
            for patch in patches {
                match patch {
                    FxParamPatch::Shape(s) => {
                        if let Some(shape) = shape_opt.as_mut() {
                            **shape = *s;
                        } else if let Some(easing) = easing_opt.as_mut() {
                            **easing = match s {
                                WaveShape::Sine | WaveShape::Bell => Easing::Sine,
                                WaveShape::Square => Easing::Step,
                                WaveShape::RampUp | WaveShape::RampDown | WaveShape::Triangle => {
                                    Easing::Linear
                                }
                            };
                        }
                    }
                    FxParamPatch::Height(FxPatchValue::Absolute(v)) => {
                        *amp = ParamRef::Literal(*v);
                    }
                    FxParamPatch::Height(FxPatchValue::Multiply(m)) => {
                        if let ParamRef::Literal(v) = amp {
                            *v *= *m;
                        } else if let ParamRef::SubEffect(idx) = *amp {
                            if let Some(sub) = spec.sub_effects.get_mut(idx) {
                                if let EffectFn::Ease { to_val, .. } = &mut sub.effect {
                                    *to_val *= *m;
                                }
                            }
                        }
                    }
                    FxParamPatch::Mix(FxPatchValue::Absolute(v)) if is_chase => {
                        *amp = ParamRef::Literal(*v);
                    }
                    FxParamPatch::Mix(FxPatchValue::Multiply(m)) if is_chase => {
                        if let ParamRef::Literal(v) = amp {
                            *v *= *m;
                        } else if let ParamRef::SubEffect(idx) = *amp {
                            if let Some(sub) = spec.sub_effects.get_mut(idx) {
                                if let EffectFn::Ease { to_val, .. } = &mut sub.effect {
                                    *to_val *= *m;
                                }
                            }
                        }
                    }
                    FxParamPatch::Mix(_) => {}
                    FxParamPatch::Time(FxPatchValue::Absolute(d)) => {
                        periodic.time = d.clone();
                    }
                    FxParamPatch::Time(FxPatchValue::Multiply(m)) => match &mut periodic.time {
                        EffectDuration::Seconds(ParamRef::Literal(v))
                        | EffectDuration::Beats(ParamRef::Literal(v)) => {
                            *v = (*v * *m).max(1e-4);
                        }
                        _ => {}
                    },
                    FxParamPatch::Width(FxPatchValue::Absolute(v)) => {
                        periodic.width = ParamRef::Literal(*v);
                    }
                    FxParamPatch::Width(FxPatchValue::Multiply(m)) => {
                        if let ParamRef::Literal(v) = &mut periodic.width {
                            *v *= *m;
                        } else if let ParamRef::SubEffect(idx) = periodic.width {
                            if let Some(sub) = spec.sub_effects.get_mut(idx) {
                                if let EffectFn::Ease { to_val, .. } = &mut sub.effect {
                                    *to_val *= *m;
                                }
                            }
                        }
                    }
                    FxParamPatch::Phase(FxPatchValue::Absolute(p)) => periodic.phase = *p,
                    FxParamPatch::Phase(FxPatchValue::Multiply(m)) => {
                        if let PhaseSpread::Percent(p) = &mut periodic.phase {
                            *p *= *m;
                        }
                    }
                    FxParamPatch::Op(op) => spec.op = *op,
                    FxParamPatch::Split(n) => periodic.split = (*n).max(1),
                    FxParamPatch::Mirror(b) => periodic.mirror = *b,
                    FxParamPatch::GroupBy(n) => periodic.group_by = (*n).max(1),
                    FxParamPatch::Direction(dir) => periodic.direction = *dir,
                    FxParamPatch::Offset(off) => periodic.offset = *off,
                    FxParamPatch::Loops(l) => periodic.loops = *l,
                }
            }
            true
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    At {
        target: Target,
        value: AtValue,
    },
    Channel {
        channels: crate::engine::target::ChannelList,
        value: ChannelValue,
    },
    FxControl {
        target: Target,
        control: FxControl,
    },
    StopEffect { target: Target },
    IncludeCue { cue: String },
}

impl Command {
    pub fn format_cli(&self) -> String {
        match self {
            Command::At { target, value } => match value {
                AtValue::Level(n) => {
                    format!(
                        "{}@{}",
                        target.format_cli(),
                        crate::engine::fx::types::format_f32(*n)
                    )
                }
                AtValue::Preset(name) => format!("{}@{}", target.format_cli(), name),
                AtValue::Effect(spec) => {
                    format!("{}@{}", target.format_cli(), spec.format_cli())
                }
            },
            Command::Channel { channels, value } => match value {
                ChannelValue::Level(n) => {
                    format!(
                        "{}@{}",
                        channels.format_cli(),
                        crate::engine::fx::types::format_f32(*n)
                    )
                }
                ChannelValue::Effect(spec) => {
                    format!("{}@{}", channels.format_cli(), spec.format_cli())
                }
            },
            Command::IncludeCue { cue } => format!("add q{}", cue),
            Command::FxControl { target, control } => {
                format!("{}@{}", target.format_cli(), control.format_cli())
            }
            Command::StopEffect { target } => format!("{}@fx(stop)", target.format_cli()),
        }
    }
}

/// A `Command` paired with its parsed `TimingSpec`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedCommand {
    pub cmd: Command,
    #[serde(default)]
    pub timing: TimingSpec,
}

impl TimedCommand {
    pub fn new(cmd: Command, timing: TimingSpec) -> Self {
        Self { cmd, timing }
    }

    pub fn untimed(cmd: Command) -> Self {
        Self {
            cmd,
            timing: TimingSpec::default(),
        }
    }

    pub fn format_cli(&self) -> String {
        format!("{}{}", self.cmd.format_cli(), self.timing.format_cli_suffix())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CueOrId {
    Id(String),
    Cue(Cue),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MidiCommand {
    List,
    Status,
    Connect { id: String },
    Disconnect { id: String },
    SetSurface { id: String, surface: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputCommand {
    Status,
    Reload,
    Enable { id: String },
    Disable { id: String },
    Restart { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OscCommand {
    Status,
    Reload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SystemCommand {
    StartCueList {
        list: String,
        playback: Option<String>,
        #[serde(default)]
        timing: TimingSpec,
    },
    NextCueList {
        list: String,
        #[serde(default)]
        timing: TimingSpec,
    },
    PrevCueList {
        list: String,
        #[serde(default)]
        timing: TimingSpec,
    },
    PauseCueList {
        list: String,
    },
    StopCueList {
        list: String,
        playback: Option<String>,
        #[serde(default)]
        timing: TimingSpec,
    },
    AddCue {
        workspace: String,
        cue: CueOrId,
        playback: Option<String>,
        #[serde(default)]
        timing: TimingSpec,
    },
    RemoveCue {
        workspace: String,
        cue: String,
        #[serde(default)]
        timing: TimingSpec,
    },
    RemoveTarget {
        workspace: String,
        target: Target,
        #[serde(default)]
        timing: TimingSpec,
    },
    ClearWorkspace {
        workspace: String,
        #[serde(default)]
        timing: TimingSpec,
    },
    SaveProgrammer {
        name: String,
        id: Option<String>,
    },
    SaveGroup {
        name: String,
        id: Option<String>,
    },
    SwapWorkspaces,
    TriggerExecutor {
        id: String,
        pressed: bool,
    },
    LoadStore {
        target: crate::store::show::LoadTarget,
        path: Option<String>,
    },
    Midi(MidiCommand),
    Output(OutputCommand),
    Osc(OscCommand),
    SetTransient {
        target: crate::input::SyncTarget,
        value: f32,
        #[serde(default)]
        ease: Option<crate::engine::fx::EffectDuration>,
    },
    SetStoreProperty {
        store: crate::store::show::StoreKind,
        id: String,
        path: Vec<String>,
        value: String,
    },
    SetQuantize(crate::settings::QuantizeGrid),
    /// Execute the wrapped command immediately, bypassing global/entity quantization (e.g. PB Flash).
    Immediate(Box<SystemCommand>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::parser::{parse_command, ParserState};

    fn parse_with_identity(input: &str) -> Vec<TimedCommand> {
        let mut state = ParserState::default();
        let mut resolver = |_p: &str, n: &str| n.to_string();
        parse_command(input, &mut state, &mut resolver)
            .unwrap_or_else(|e| panic!("parse_command failed for `{}`: {}", input, e))
            .unwrap_or_else(|| panic!("parse_command returned None for `{}`", input))
    }

    fn assert_round_trip(input: &str, expected_cli: &str) {
        let cmds = parse_with_identity(input);
        assert_eq!(cmds.len(), 1, "expected 1 command for `{}`", input);
        let formatted = cmds[0].format_cli();
        assert_eq!(formatted, expected_cli, "formatted CLI for `{}`", input);
        let reparsed = parse_with_identity(&formatted);
        assert_eq!(
            reparsed, cmds,
            "round-trip mismatch for `{}` -> `{}`",
            input, formatted
        );
    }

    #[test]
    fn test_b028_format_cli_round_trip() {
        // Levels
        assert_round_trip("f1@50", "f1@50");
        assert_round_trip("f1@full", "f1@255");
        assert_round_trip("f1@50%", "f1@127.5");

        // Compact fixture ranges & splits
        assert_round_trip("f1..32@red", "f1..32@red");
        assert_round_trip("g1..4@red", "g1..4@red");
        assert_round_trip("f1,g1,f2,g2@50", "f1,g1,f2,g2@50");
        assert_round_trip("g1-f2,f4@255", "g1-f2,f4@255");
        assert_round_trip("f1..13,f15..100@50/3s", "f1..13,f15..100@50/3s");
        assert_round_trip("f1,f2@Red", "f1,f2@Red");

        // Dot parameters & mixed targets (parser orders Fixtures before Groups)
        assert_round_trip("f1..32.red@fx(tri,h=100%,t=1s,op=abs)", "f1..32.Red@fx(triangle,h=100%,t=1s,op=abs)");
        assert_round_trip("f1.red.green@100", "f1.Red.Green@100");
        assert_round_trip("g1,f5,f6,f7@Red", "g1,f5..7@Red");

        // Raw channels
        assert_round_trip("1,10,19@255", "1,10,19@255");
        assert_round_trip("1..4@fx(rnd,100%,1b)", "1..4@fx(rnd,h=100%,t=1b)");
        assert_round_trip("1u371@50", "371@50");
        assert_round_trip("3u217@88", "3u217@88");
        assert_round_trip("3u1..16@100", "3u1..16@100");
        assert_round_trip("3u1..3u16@100", "3u1..16@100");
        assert_round_trip("1u510..2u2@50", "510..512,2u1..2@50");
        assert_round_trip("3u1..5*2@255", "3u1,3u3,3u5@255");

        // Timing slot shapes
        assert_round_trip("1@100/2s", "1@100/2s");
        assert_round_trip("1@100/1s/2s", "1@100/1s/2s");
        assert_round_trip("1@100/1s/", "1@100/1s/");
        assert_round_trip("1@100//2s//5s", "1@100//2s//5s");
        assert_round_trip("1@100///1s/4s", "1@100///1s/4s");
        assert_round_trip("1@100/1s/2s/3s/4s", "1@100/1s/2s/3s/4s");
        assert_round_trip("1@100/0", "1@100/0s");

        // Effects: wave, rnd, rnd0, sine, step, add, sub, mul, abs, width, layout, ease_param, inline, nested
        assert_round_trip("f1@fx(tri,h=100%,t=1s,op=abs)", "f1@fx(triangle,h=100%,t=1s,op=abs)");
        assert_round_trip("f1@fx(rnd,80%,2b)", "f1@fx(rnd,h=80%,t=2b)");
        assert_round_trip("f1@fx(rnd0,100%,0.5b)", "f1@fx(rnd0,h=100%,t=0.5b)");
        assert_round_trip("f1@fx(rnd,100%,1s,sine)", "f1@fx(rnd,h=100%,t=1s,sine)");
        assert_round_trip("f1@fx(rnd,100%,1s,step)", "f1@fx(rnd,h=100%,t=1s,step)");
        assert_round_trip("f1@fx(rnd,100%,1s,add)", "f1@fx(rnd,h=100%,t=1s)");
        assert_round_trip("f1@fx(rnd,100%,1s,sub)", "f1@fx(rnd,h=100%,t=1s,op=sub)");
        assert_round_trip("f1@fx(rnd,100%,1s,mul)", "f1@fx(rnd,h=100%,t=1s,op=mul)");
        assert_round_trip("f1@fx(rnd,100%,1s,abs)", "f1@fx(rnd,h=100%,t=1s,op=abs)");
        assert_round_trip("f1@fx(rnd,100%,1s,w=50%)", "f1@fx(rnd,h=100%,t=1s,w=50%)");
        assert_round_trip(
            "f1@fx(rnd,100%,2b,w=50%,ph=50%,into=2,mirror,by=2,bounce,offset=0.5b,once)",
            "f1@fx(rnd,h=100%,t=2b,w=50%,ph=50%,into=2,mirror,by=2,bounce,offset=0.5b,once)",
        );
        assert_round_trip("f1@fx(rnd,100%,1s,loop=3)", "f1@fx(rnd,h=100%,t=1s,loop=3)");
        assert_round_trip("f1@fx(rnd,100%,1s,ease_param=width)", "f1@fx(rnd,h=100%,t=1s,ease_param=width)");
        assert_round_trip("f1@fx(rnd, 100%/2s, sine, 1:2b)", "f1@fx(rnd,h=100%/2s,t=0.5b,sine)");
        assert_round_trip("f1@fx(bell, 100%/2s, 1:2b)", "f1@fx(bell,h=100%/2s,t=0.5b)");
        assert_round_trip(
            "f1@fx(rnd,h=fx(rnd,50%,4s),t=2b)",
            "f1@fx(rnd,h=fx(rnd,h=50%,t=4s),t=2b)",
        );
        assert_round_trip(
            "f1@fx(rnd,100%,t=fx(rnd,4,8s))",
            "f1@fx(rnd,h=100%,t=fx(rnd,h=4%,t=8s))",
        );
        assert_round_trip(
            "f1@fx(bell,h=100%,t=1s)/1s/2s/3s/4s",
            "f1@fx(bell,h=100%,t=1s)/1s/2s/3s/4s",
        );

        // PresetChase + quoted preset names + mix FxControl
        assert_round_trip(
            "f1@fx(chase,Red,Green,4b)",
            "f1@fx(chase,Red,Green,t=4b)",
        );
        assert_round_trip(
            "f1..4.pan@fx(chase,Left,Right,4b)",
            "f1..4.Pan@fx(chase,Left,Right,t=4b)",
        );
        assert_round_trip(
            "f1@fx(chase,Red,Green,Blue,t=3b,sine)",
            "f1@fx(chase,Red,Green,Blue,t=3b,sine)",
        );
        assert_round_trip(
            "f1@fx(chase,'Warm White','Cool, (White)','Pan = Right','Joe\\'s / Red','Sine','Once','4b',mix=100%/2s,t=4b,w=50%,ph=50%,op=add,into=2,mirror,by=2,bounce,offset=0.5b,once,step,ease_param=width)",
            "f1@fx(chase,'Warm White','Cool, (White)','Pan = Right','Joe\\'s / Red','Sine','Once','4b',mix=100%/2s,t=4b,w=50%,ph=50%,op=add,into=2,mirror,by=2,bounce,offset=0.5b,once,step,ease_param=width)",
        );
        assert_round_trip("f1..4@fx(mix=50%)", "f1..4@fx(mix=50%)");
        assert_round_trip("f1..4@fx(m=0.5x)", "f1..4@fx(mix=0.5x)");

        // IncludeCue
        assert_round_trip("add q1", "add q1");
        assert_round_trip("add q1/2s", "add q1/2s");
        assert_round_trip("add q1/1s/2s/3s/4s", "add q1/1s/2s/3s/4s");

        // Stepped ranges & GroupSelector step+offset
        assert_round_trip("g1*2@red", "g1*2@red");
        assert_round_trip("g1*2+1@blue", "g1*2+1@blue");
        assert_round_trip("gAll*3.red@100", "gAll*3.Red@100");
        assert_round_trip("f1..10*2@50", "f1,f3,f5,f7,f9@50");
        assert_round_trip("f1..10*2+1@50", "f2,f4,f6,f8,f10@50");

        // Group exclusions
        assert_round_trip("g1-f2-f4@full", "g1-f2-f4@255");
        assert_round_trip("g1-f2..4@full", "g1-f2..4@255");
        assert_round_trip("g1*2-f3@red", "g1*2-f3@red");
        assert_round_trip("g1*2+1-f2..4-g2@blue", "g1*2+1-f2..4-g2@blue");
        assert_round_trip("gAll-f13..15-f201@50", "gAll-f13..15-f201@50");
        assert_round_trip("g1-f2.red@100", "g1-f2.Red@100");
    }
}

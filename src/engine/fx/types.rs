use serde::{Deserialize, Serialize};

/// How an effect slot combines with the previous slot's output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy)]
pub enum MathOp {
    Add,
    #[serde(rename = "Sub", alias = "Subtract")]
    Subtract,
    #[serde(rename = "Mul", alias = "Multiply")]
    Multiply,
    #[serde(rename = "Abs", alias = "Replace", alias = "Absolute")]
    Replace,
}

impl MathOp {
    /// Apply this operation: combines `input` (previous slot output) with `effect_output`.
    pub fn apply(&self, input: f32, effect_output: f32) -> f32 {
        match self {
            MathOp::Add => input + effect_output,
            MathOp::Subtract => input - effect_output,
            MathOp::Multiply => input * effect_output,
            MathOp::Replace => effect_output,
        }
    }
}

/// Reference full-scale factor used to convert `%` Wave height into parameter units
/// on `Fixture`/`Channel` parameters. Ready to flip to `100.0` in OFL Phase 2.
pub const WAVE_PARAM_FULL_SCALE: f32 = 255.0;

/// Waveform shape for `EffectFn::Wave`. Each function evaluates `u ∈ [0, 1)`
/// and returns a sample in `[-1.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WaveShape {
    #[default]
    Sine,
    Bell,
    #[serde(alias = "tri")]
    Triangle,
    #[serde(alias = "linear")]
    RampUp,
    RampDown,
    #[serde(alias = "step")]
    Square,
}

impl WaveShape {
    pub fn eval(&self, u: f32) -> f32 {
        match self {
            WaveShape::Sine => (std::f32::consts::TAU * u).sin(),
            WaveShape::Bell => (1.0 - (std::f32::consts::TAU * u).cos()) * 0.5,
            WaveShape::Triangle => {
                if u < 0.5 {
                    u * 2.0
                } else {
                    2.0 - u * 2.0
                }
            }
            WaveShape::RampUp => u,
            WaveShape::RampDown => 1.0 - u,
            WaveShape::Square => {
                if u < 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    pub fn cli_name(&self) -> &'static str {
        match self {
            WaveShape::Sine => "sine",
            WaveShape::Bell => "bell",
            WaveShape::Triangle => "triangle",
            WaveShape::RampUp => "ramp_up",
            WaveShape::RampDown => "ramp_down",
            WaveShape::Square => "square",
        }
    }
}

/// Phase spread across targets within a section of a `Wave`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseSpread {
    Percent(f32),
    Random,
}

impl Default for PhaseSpread {
    fn default() -> Self {
        PhaseSpread::Percent(100.0)
    }
}

/// Shared periodic scheduling, phase spread, layout, and looping parameters
/// embedded in `Wave`, `Random`, and (in B078) `PresetChase`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeriodicParams {
    pub time: EffectDuration,
    #[serde(default = "default_wave_width_ref")]
    pub width: ParamRef,
    #[serde(default)]
    pub phase: PhaseSpread,
    #[serde(default = "default_one_usize")]
    pub split: usize,
    #[serde(default)]
    pub mirror: bool,
    #[serde(default = "default_one_usize")]
    pub group_by: usize,
    #[serde(default)]
    pub direction: WaveDirection,
    #[serde(default)]
    pub offset: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loops: Option<u32>,
}

fn default_wave_width_ref() -> ParamRef {
    ParamRef::Literal(100.0)
}

fn default_one_usize() -> usize {
    1
}

impl Default for PeriodicParams {
    fn default() -> Self {
        Self {
            time: EffectDuration::beats(1.0),
            width: ParamRef::Literal(100.0),
            phase: PhaseSpread::Percent(100.0),
            split: 1,
            mirror: false,
            group_by: 1,
            direction: WaveDirection::Forward,
            offset: 0.0,
            loops: None,
        }
    }
}

/// Time progression direction of a `Wave`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WaveDirection {
    #[default]
    Forward,
    Backward,
    Bounce,
    Random,
    Alternate,
}

impl WaveDirection {
    pub fn cli_name(&self) -> &'static str {
        match self {
            WaveDirection::Forward => "forward",
            WaveDirection::Backward => "backward",
            WaveDirection::Bounce => "bounce",
            WaveDirection::Random => "random",
            WaveDirection::Alternate => "alternate",
        }
    }
}

/// Compute per-target spatial phase offsets for a `Wave` given `count` ordered targets.
///
/// Grouping (`group_by`) runs first into blocks, then `split` partitions blocks into sections.
/// `mirror` flips alternate sections when `split >= 2` (ignored when `split == 1`).
/// For `PhaseSpread::Random`, grouped targets share the same random offset.
pub fn compute_wave_offsets(
    count: usize,
    group_by: usize,
    split: usize,
    mirror: bool,
    phase: PhaseSpread,
    seed: u64,
) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    let g = group_by.max(1);
    let s = split.max(1);
    let num_blocks = (count + g - 1) / g;
    let m = ((num_blocks + s - 1) / s).max(1);

    match phase {
        PhaseSpread::Percent(p) => {
            if m <= 1 || p.abs() < 1e-6 {
                return vec![0.0; count];
            }
            let step = (p / 100.0) / (m as f32);
            (0..count)
                .map(|i| {
                    let block_idx = i / g;
                    let section_idx = block_idx / m;
                    let local_in_sec = block_idx % m;
                    let slot_idx = if mirror && s >= 2 && section_idx % 2 == 1 {
                        m - 1 - local_in_sec
                    } else {
                        local_in_sec
                    };
                    (slot_idx as f32) * step
                })
                .collect()
        }
        PhaseSpread::Random => {
            let mut rng = seed.max(1);
            let block_offsets: Vec<f32> = (0..num_blocks)
                .map(|_| {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    (rng as u32 as f32) / (u32::MAX as f32)
                })
                .collect();
            (0..count).map(|i| block_offsets[i / g]).collect()
        }
    }
}

/// Easing function for oscillating effects and one-shot transitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Default)]
pub enum Easing {
    #[default]
    Linear,
    Sine,
    Step,
}

impl Easing {
    /// Map a one-way progress [0..=1] to an eased progress [0..=1].
    /// Note: For `Step`, snaps immediately to 1.0 on start ("change state on start").
    pub fn apply_one_way(&self, progress: f32) -> f32 {
        let p = progress.clamp(0.0, 1.0);
        match self {
            Easing::Linear => p,
            Easing::Sine => {
                (std::f32::consts::PI * p - std::f32::consts::FRAC_PI_2).sin() * 0.5 + 0.5
            }
            Easing::Step => 1.0,
        }
    }

    /// Map a periodic progress `[0..=1]` to an eased progress `[0..=1]`.
    /// For `Step`, snaps at `0.5` so `rnd` and `rnd0` behave identically when `width = 100%`.
    pub fn apply_periodic(&self, progress: f32) -> f32 {
        let p = progress.clamp(0.0, 1.0);
        match self {
            Easing::Linear => p,
            Easing::Sine => (1.0 - (std::f32::consts::PI * p).cos()) * 0.5,
            Easing::Step => {
                if p < 0.5 {
                    0.0
                } else {
                    1.0
                }
            }
        }
    }
}

/// Pure deterministic SplitMix64 hash returning a sample in `[0.0, 1.0]`.
pub fn hash_rand(seed: u64, slot: usize, period_idx: i64) -> f32 {
    let mut x = seed
        ^ (slot as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (period_idx as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    ((x >> 40) as f32) / ((1u32 << 24) as f32 - 1.0)
}

/// A value reference — either a literal or a reference to another parameter.
/// ParamRef::Param creates a named entry in ParamRegistry ONLY when an effect
/// parameter is modulated by another effect. Literals create no registry entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamRef {
    Literal(f32),
    Param(ParamId),
    /// Parse-time / persisted reference to a named runtime parameter
    /// (e.g. `"global.fx_size"`, `"pb.1"`, `"pb.3.value"`).
    /// Resolved to Param(ParamId) at bind time by the engine.
    Named(String),
    /// Parse-time placeholder: index into EffectSpec.sub_effects.
    /// Resolved to Param(ParamId) at bind time by the engine.
    SubEffect(usize),
}

impl ParamRef {
    /// Format a canonical named parameter ref for CLI / display output.
    /// `"global.<name>"` renders as `"$<name>"`; other names render as-is.
    pub fn format_named_cli(name: &str) -> String {
        if let Some(rest) = name.strip_prefix("global.") {
            format!("${}", rest)
        } else {
            name.to_string()
        }
    }

    /// Resolve this reference to a concrete f32 value.
    pub fn resolve(&self, registry: &super::registry::ParamRegistry) -> f32 {
        match self {
            ParamRef::Literal(v) => *v,
            ParamRef::Param(id) => registry.load_computed(*id),
            ParamRef::Named(name) => {
                panic!(
                    "Unresolved Named('{}') reached runtime — must be resolved at bind time",
                    name
                )
            }
            ParamRef::SubEffect(idx) => {
                panic!(
                    "Unresolved SubEffect({}) reached runtime — must be resolved at bind time",
                    idx
                )
            }
        }
    }
}

fn is_valid_named_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse a named runtime parameter reference (`$name`, `global.<name>`, `pb.<id>`, `pb.<id>.value`)
/// into its canonical registry key (`"global.<name>"`, `"pb.<id>"`, or `"pb.<id>.value"`).
pub fn parse_named_param_ref(val: &str) -> Option<String> {
    let t = val.trim();
    if let Some(name) = t.strip_prefix('$') {
        return is_valid_named_ident(name).then(|| format!("global.{}", name));
    }
    if t.len() > 7 && t[..7].eq_ignore_ascii_case("global.") {
        let name = &t[7..];
        return is_valid_named_ident(name).then(|| format!("global.{}", name));
    }
    if t.len() > 3 && t[..3].eq_ignore_ascii_case("pb.") {
        let rest = &t[3..];
        if rest.len() > 6 && rest[rest.len() - 6..].eq_ignore_ascii_case(".value") {
            let id = &rest[..rest.len() - 6];
            return (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
                .then(|| format!("pb.{}.value", id));
        }
        return (!rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
            .then(|| format!("pb.{}", rest));
    }
    None
}

/// Parse a named duration reference (`$name`, `$name:b`, `$name:s`, `global.name:b`, `pb.3.value:s`),
/// applying `default_unit` when `:b`/`:s` is omitted.
pub fn parse_named_duration_ref(
    val: &str,
    default_unit: crate::settings::TimeUnit,
) -> Option<EffectDuration> {
    let t = val.trim();
    let (base, unit) = if let Some(b) = t.strip_suffix(":b").or_else(|| t.strip_suffix(":B")) {
        (b, crate::settings::TimeUnit::Beats)
    } else if let Some(b) = t.strip_suffix(":s").or_else(|| t.strip_suffix(":S")) {
        (b, crate::settings::TimeUnit::Seconds)
    } else {
        (t, default_unit)
    };
    let canon = parse_named_param_ref(base)?;
    Some(match unit {
        crate::settings::TimeUnit::Beats => EffectDuration::Beats(ParamRef::Named(canon)),
        crate::settings::TimeUnit::Seconds => EffectDuration::Seconds(ParamRef::Named(canon)),
    })
}

/// Duration expressed in seconds or beats.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectDuration {
    Seconds(ParamRef),
    Beats(ParamRef),
}

impl EffectDuration {
    pub fn seconds(secs: f32) -> Self {
        EffectDuration::Seconds(ParamRef::Literal(secs))
    }

    pub fn beats(beats: f32) -> Self {
        EffectDuration::Beats(ParamRef::Literal(beats))
    }

    pub fn zero() -> Self {
        EffectDuration::Seconds(ParamRef::Literal(0.0))
    }

    /// Returns true if this duration is a literal <= 0.0.
    pub fn is_zero(&self) -> bool {
        match self {
            EffectDuration::Seconds(ParamRef::Literal(v))
            | EffectDuration::Beats(ParamRef::Literal(v)) => *v <= 0.0,
            _ => false,
        }
    }

    /// Resolve to seconds given current tempo.
    pub fn resolve_secs(&self, registry: &super::registry::ParamRegistry, tempo_bpm: f32) -> f32 {
        match self {
            EffectDuration::Seconds(p) => p.resolve(registry),
            EffectDuration::Beats(p) => {
                let beats = p.resolve(registry);
                if tempo_bpm > 0.0 {
                    beats * (60.0 / tempo_bpm)
                } else {
                    beats // fallback: treat beats as seconds
                }
            }
        }
    }

    /// Parse a simple literal duration string like `"2s"`, `"4b"`, `"1:2b"`, `"0"`, `"1.5"`,
    /// using `TimeUnit::Seconds` when the unit is omitted.
    pub fn parse_str(s: &str) -> Option<Self> {
        Self::parse_str_with_default(s, crate::settings::TimeUnit::Seconds)
    }

    /// Parse a duration string like `"2s"`, `"4b"`, `"1:2b"`, or unitless `"2"` / `"1:4"`,
    /// applying `default_unit` when `s`/`b` is omitted.
    pub fn parse_str_with_default(
        s: &str,
        default_unit: crate::settings::TimeUnit,
    ) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }

        let parse_ratio_or_float = |num_str: &str| -> Option<f32> {
            let num_str = num_str.trim();
            if num_str.contains(':') {
                let parts: Vec<&str> = num_str.splitn(2, ':').collect();
                if let (Ok(num), Ok(den)) = (parts[0].trim().parse::<f32>(), parts[1].trim().parse::<f32>()) {
                    if num.is_finite() && den.is_finite() && num >= 0.0 && den > 0.0 {
                        return Some(num / den);
                    }
                }
                None
            } else if let Ok(val) = num_str.parse::<f32>() {
                if val.is_finite() && val >= 0.0 {
                    Some(val)
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(num_str) = s.strip_suffix('b').or_else(|| s.strip_suffix('B')) {
            parse_ratio_or_float(num_str).map(EffectDuration::beats)
        } else if let Some(num_str) = s.strip_suffix('s').or_else(|| s.strip_suffix('S')) {
            let val = num_str.trim().parse::<f32>().ok()?;
            if val.is_finite() && val >= 0.0 {
                Some(EffectDuration::seconds(val))
            } else {
                None
            }
        } else {
            match default_unit {
                crate::settings::TimeUnit::Beats => parse_ratio_or_float(s).map(EffectDuration::beats),
                crate::settings::TimeUnit::Seconds => {
                    let val = s.parse::<f32>().ok()?;
                    if val.is_finite() && val >= 0.0 {
                        Some(EffectDuration::seconds(val))
                    } else {
                        None
                    }
                }
            }
        }
    }
}

impl Serialize for EffectDuration {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            EffectDuration::Seconds(ParamRef::Literal(s)) => {
                serializer.serialize_str(&format!("{}s", s))
            }
            EffectDuration::Beats(ParamRef::Literal(b)) => {
                serializer.serialize_str(&format!("{}b", b))
            }
            EffectDuration::Seconds(ParamRef::Named(n)) => {
                serializer.serialize_str(&format!("{}:s", ParamRef::format_named_cli(n)))
            }
            EffectDuration::Beats(ParamRef::Named(n)) => {
                serializer.serialize_str(&format!("{}:b", ParamRef::format_named_cli(n)))
            }
            _ => {
                #[derive(Serialize)]
                enum Raw<'a> {
                    Seconds(&'a ParamRef),
                    Beats(&'a ParamRef),
                }
                match self {
                    EffectDuration::Seconds(p) => Raw::Seconds(p).serialize(serializer),
                    EffectDuration::Beats(p) => Raw::Beats(p).serialize(serializer),
                }
            }
        }
    }
}

impl<'de> Deserialize<'de> for EffectDuration {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Str(String),
            Num(f32),
            FullSeconds {
                #[serde(rename = "Seconds")]
                seconds: ParamRef,
            },
            FullBeats {
                #[serde(rename = "Beats")]
                beats: ParamRef,
            },
        }

        match Helper::deserialize(deserializer)? {
            Helper::Str(s) => EffectDuration::parse_str(&s)
                .or_else(|| {
                    if s.ends_with(":b")
                        || s.ends_with(":B")
                        || s.ends_with(":s")
                        || s.ends_with(":S")
                    {
                        parse_named_duration_ref(&s, crate::settings::TimeUnit::Seconds)
                    } else {
                        None
                    }
                })
                .ok_or_else(|| serde::de::Error::custom(format!("invalid duration: {}", s))),
            Helper::Num(n) => Ok(EffectDuration::seconds(n)),
            Helper::FullSeconds { seconds } => Ok(EffectDuration::Seconds(seconds)),
            Helper::FullBeats { beats } => Ok(EffectDuration::Beats(beats)),
        }
    }
}

/// Unique identifier for a parameter in the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ParamId(pub u32);

/// Unique identifier for an effect instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EffectId(pub u32);

/// A complete effect specification emitted by the parser.
/// Carries everything needed to bind the effect to the engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectSpec {
    pub effect: super::instance::EffectFn,
    pub op: MathOp,
    /// Inner effects that produce shared parameters.
    /// Referenced via ParamRef::SubEffect(idx) in the root effect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_effects: Vec<SubEffectSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease_param: Option<String>,
}

impl EffectSpec {
    pub fn default_ease_param(&self) -> Option<&'static str> {
        match &self.effect {
            super::instance::EffectFn::Wave { .. }
            | super::instance::EffectFn::Random { .. } => Some("height"),
            super::instance::EffectFn::PresetChase { .. } => Some("mix"),
            _ => None,
        }
    }

    pub fn effective_ease_param(&self) -> Option<&str> {
        self.ease_param
            .as_deref()
            .or_else(|| self.default_ease_param())
    }

    pub fn format_cli(&self) -> String {
        format_effect_fn(
            &self.effect,
            self.op,
            self.ease_param.as_deref(),
            &self.sub_effects,
        )
    }
}

pub(crate) fn format_f32(val: f32) -> String {
    let v = if val.abs() < 1e-5 { 0.0 } else { val };
    if v.fract().abs() < 1e-5 {
        format!("{}", v.round() as i64)
    } else {
        format!("{}", v)
    }
}

fn format_fx_duration(d: &EffectDuration, subs: &[SubEffectSpec]) -> String {
    match d {
        EffectDuration::Seconds(ParamRef::Literal(v)) => format!("{}s", format_f32(*v)),
        EffectDuration::Beats(ParamRef::Literal(v)) => format!("{}b", format_f32(*v)),
        EffectDuration::Seconds(ParamRef::SubEffect(idx))
        | EffectDuration::Beats(ParamRef::SubEffect(idx)) => {
            if let Some(sub) = subs.get(*idx) {
                format_effect_fn(&sub.effect, sub.op, None, subs)
            } else {
                "0s".to_string()
            }
        }
        EffectDuration::Seconds(ParamRef::Named(n)) => {
            format!("{}:s", ParamRef::format_named_cli(n))
        }
        EffectDuration::Beats(ParamRef::Named(n)) => {
            format!("{}:b", ParamRef::format_named_cli(n))
        }
        EffectDuration::Seconds(ParamRef::Param(id))
        | EffectDuration::Beats(ParamRef::Param(id)) => format!("p{}", id.0),
    }
}

fn format_param_ref_pct(p: &ParamRef, subs: &[SubEffectSpec]) -> String {
    match p {
        ParamRef::Literal(v) => format!("{}%", format_f32(*v)),
        ParamRef::SubEffect(idx) => {
            if let Some(sub) = subs.get(*idx) {
                if let SubEffectSpec {
                    effect:
                        super::instance::EffectFn::Ease {
                            from_val: Some(f),
                            to_val,
                            duration,
                            easing: Easing::Linear,
                        },
                    op: MathOp::Replace,
                } = sub
                {
                    if f.abs() < 1e-5 {
                        return format!(
                            "{}%/{}",
                            format_f32(*to_val),
                            format_fx_duration(duration, subs)
                        );
                    }
                }
                format_effect_fn(&sub.effect, sub.op, None, subs)
            } else {
                "0%".to_string()
            }
        }
        ParamRef::Named(n) => ParamRef::format_named_cli(n),
        ParamRef::Param(id) => format!("p{}", id.0),
    }
}

fn format_chase_preset_arg(name: &str) -> String {
    let lower = name.to_lowercase();
    let is_keyword = matches!(
        lower.as_str(),
        "linear"
            | "sine"
            | "step"
            | "mirror"
            | "once"
            | "loop"
            | "forward"
            | "backward"
            | "bounce"
            | "random"
            | "alternate"
            | "abs"
            | "absolute"
            | "replace"
            | "add"
            | "sub"
            | "subtract"
            | "mul"
            | "multiply"
    );
    let needs_quote = name.is_empty()
        || is_keyword
        || name.starts_with(|c: char| c.is_ascii_digit())
        || name.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("fx("))
        || name.chars().any(|c| {
            c.is_whitespace() || matches!(c, ',' | '(' | ')' | '=' | '/' | '\\' | '\'' | '"')
        });
    if needs_quote {
        let escaped = name.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{}'", escaped)
    } else {
        name.to_string()
    }
}

fn append_periodic_args(
    args: &mut Vec<String>,
    periodic: &PeriodicParams,
    op: MathOp,
    default_op: MathOp,
    subs: &[SubEffectSpec],
) {
    let t_str = format_fx_duration(&periodic.time, subs);
    args.push(format!("t={}", t_str));
    if !matches!(&periodic.width, ParamRef::Literal(w) if (*w - 100.0).abs() < 1e-5) {
        args.push(format!("w={}", format_param_ref_pct(&periodic.width, subs)));
    }
    match &periodic.phase {
        PhaseSpread::Percent(p) if (*p - 100.0).abs() < 1e-5 => {}
        PhaseSpread::Percent(p) => args.push(format!("ph={}%", format_f32(*p))),
        PhaseSpread::Random => args.push("ph=random".to_string()),
    }
    if op != default_op {
        match op {
            MathOp::Add => args.push("op=add".to_string()),
            MathOp::Replace => args.push("op=abs".to_string()),
            MathOp::Subtract => args.push("op=sub".to_string()),
            MathOp::Multiply => args.push("op=mul".to_string()),
        }
    }
    if periodic.split > 1 {
        args.push(format!("into={}", periodic.split));
    }
    if periodic.mirror && periodic.split >= 2 {
        args.push("mirror".to_string());
    }
    if periodic.group_by > 1 {
        args.push(format!("by={}", periodic.group_by));
    }
    if periodic.direction != WaveDirection::Forward {
        args.push(periodic.direction.cli_name().to_string());
    }
    if periodic.offset.abs() >= 1e-5 {
        args.push(format!("offset={}b", format_f32(periodic.offset)));
    }
    match periodic.loops {
        None => {}
        Some(1) => args.push("once".to_string()),
        Some(n) => args.push(format!("loop={}", n)),
    }
}

fn format_effect_fn(
    effect: &super::instance::EffectFn,
    op: MathOp,
    ease_param: Option<&str>,
    subs: &[SubEffectSpec],
) -> String {
    use super::instance::EffectFn;

    match effect {
        EffectFn::Static { value } => format_f32(*value),
        EffectFn::Ease {
            from_val,
            to_val,
            duration,
            ..
        } => {
            format!(
                "fx(ease,{},{},{})",
                from_val
                    .map(format_f32)
                    .unwrap_or_else(|| "current".to_string()),
                format_f32(*to_val),
                format_fx_duration(duration, subs)
            )
        }
        EffectFn::Wave {
            shape,
            height,
            periodic,
        } => {
            let mut args = Vec::with_capacity(12);
            args.push(shape.cli_name().to_string());
            args.push(format!("h={}", format_param_ref_pct(height, subs)));
            append_periodic_args(&mut args, periodic, op, MathOp::Add, subs);
            if let Some(ep) = ease_param {
                if ep != "height" {
                    args.push(format!("ease_param={}", ep));
                }
            }
            format!("fx({})", args.join(","))
        }
        EffectFn::Random {
            height,
            easing,
            zero_return,
            periodic,
        } => {
            let mut args = Vec::with_capacity(12);
            args.push(if *zero_return { "rnd0" } else { "rnd" }.to_string());
            args.push(format!("h={}", format_param_ref_pct(height, subs)));
            append_periodic_args(&mut args, periodic, op, MathOp::Add, subs);
            match easing {
                Easing::Linear => {}
                Easing::Sine => args.push("sine".to_string()),
                Easing::Step => args.push("step".to_string()),
            }
            if let Some(ep) = ease_param {
                if ep != "height" {
                    args.push(format!("ease_param={}", ep));
                }
            }
            format!("fx({})", args.join(","))
        }
        EffectFn::PresetChase {
            presets,
            mix,
            easing,
            periodic,
        } => {
            let mut args = Vec::with_capacity(12 + presets.len());
            args.push("chase".to_string());
            for p in presets {
                args.push(format_chase_preset_arg(p));
            }
            if !matches!(mix, ParamRef::Literal(m) if (*m - 100.0).abs() < 1e-5) {
                args.push(format!("mix={}", format_param_ref_pct(mix, subs)));
            }
            append_periodic_args(&mut args, periodic, op, MathOp::Replace, subs);
            match easing {
                Easing::Linear => {}
                Easing::Sine => args.push("sine".to_string()),
                Easing::Step => args.push("step".to_string()),
            }
            if let Some(ep) = ease_param {
                if ep != "mix" {
                    args.push(format!("ease_param={}", ep));
                }
            }
            format!("fx({})", args.join(","))
        }
        EffectFn::Follow { .. } => "fx(follow)".to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubEffectSpec {
    pub effect: super::instance::EffectFn,
    pub op: MathOp,
}

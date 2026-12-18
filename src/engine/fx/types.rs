use serde::{Deserialize, Serialize};

/// How an effect slot combines with the previous slot's output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy)]
pub enum MathOp {
    Add,
    Subtract,
    Multiply,
    #[serde(alias = "Absolute")]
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

/// Easing function for oscillating effects and one-shot transitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Default)]
pub enum Easing {
    #[default]
    Linear,
    Sine,
    Step,
}

impl Easing {
    /// Map a raw phase [0..1) to an eased value [0..1] for periodic oscillation.
    pub fn apply(&self, phase: f32) -> f32 {
        match self {
            Easing::Linear => {
                // Triangle wave: 0→1→0 over one cycle
                if phase < 0.5 {
                    phase * 2.0
                } else {
                    1.0 - (phase - 0.5) * 2.0
                }
            }
            Easing::Sine => {
                (std::f32::consts::PI * 2.0 * phase - std::f32::consts::FRAC_PI_2)
                    .sin()
                    * 0.5
                    + 0.5
            }
            Easing::Step => {
                if phase < 0.5 { 0.0 } else { 1.0 }
            }
        }
    }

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
}

/// Deterministic xorshift64-based random state for Random/Random0 effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RandomState {
    pub prev_val: f32,
    pub next_val: f32,
    pub last_period: u64,
    pub rng_state: u64,
}

impl RandomState {
    pub fn new(start_val: f32, min_val: f32, max_val: f32) -> Self {
        let mut rng_state = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        if rng_state == 0 {
            rng_state = 1;
        }
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        let frac = (rng_state as u32 as f32) / (std::u32::MAX as f32);
        let next_val = min_val + frac * (max_val - min_val);

        Self {
            prev_val: start_val,
            next_val,
            last_period: 0,
            rng_state,
        }
    }

    pub fn gen_next(&mut self, min_val: f32, max_val: f32) {
        self.rng_state ^= self.rng_state << 13;
        self.rng_state ^= self.rng_state >> 7;
        self.rng_state ^= self.rng_state << 17;
        let frac = (self.rng_state as u32 as f32) / (std::u32::MAX as f32);
        self.next_val = min_val + frac * (max_val - min_val);
    }
}

/// A value reference — either a literal or a reference to another parameter.
/// ParamRef::Param creates a named entry in ParamRegistry ONLY when an effect
/// parameter is modulated by another effect. Literals create no registry entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamRef {
    Literal(f32),
    Param(ParamId),
    /// Parse-time placeholder: index into EffectSpec.sub_effects.
    /// Resolved to Param(ParamId) at bind time by the engine.
    SubEffect(usize),
}

impl ParamRef {
    /// Resolve this reference to a concrete f32 value.
    pub fn resolve(&self, registry: &super::registry::ParamRegistry) -> f32 {
        match self {
            ParamRef::Literal(v) => *v,
            ParamRef::Param(id) => registry.load_computed(*id),
            ParamRef::SubEffect(idx) => {
                panic!("Unresolved SubEffect({}) reached runtime — must be resolved at bind time", idx)
            }
        }
    }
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
                    if num >= 0.0 && den > 0.0 {
                        return Some(num / den);
                    }
                }
                None
            } else if let Ok(val) = num_str.parse::<f32>() {
                if val >= 0.0 {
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
            if val >= 0.0 {
                Some(EffectDuration::seconds(val))
            } else {
                None
            }
        } else {
            match default_unit {
                crate::settings::TimeUnit::Beats => parse_ratio_or_float(s).map(EffectDuration::beats),
                crate::settings::TimeUnit::Seconds => {
                    let val = s.parse::<f32>().ok()?;
                    if val >= 0.0 {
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
    #[serde(default = "default_width")]
    pub width: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease_param: Option<String>,
}

impl EffectSpec {
    pub fn default_ease_param(&self) -> Option<&'static str> {
        match &self.effect {
            super::instance::EffectFn::Cycle { .. }
            | super::instance::EffectFn::Random { .. } => Some("max"),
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
            self.width,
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

fn format_fx_duration(d: &EffectDuration, subs: &[SubEffectSpec]) -> (String, bool) {
    match d {
        EffectDuration::Seconds(ParamRef::Literal(v)) => (format!("{}s", format_f32(*v)), false),
        EffectDuration::Beats(ParamRef::Literal(v)) => (format!("{}b", format_f32(*v)), false),
        EffectDuration::Seconds(ParamRef::SubEffect(idx))
        | EffectDuration::Beats(ParamRef::SubEffect(idx)) => {
            if let Some(sub) = subs.get(*idx) {
                (
                    format_effect_fn(&sub.effect, sub.op, 100.0, None, subs),
                    true,
                )
            } else {
                ("0s".to_string(), false)
            }
        }
        EffectDuration::Seconds(ParamRef::Param(id))
        | EffectDuration::Beats(ParamRef::Param(id)) => (format!("p{}", id.0), false),
    }
}

fn format_param_ref(p: &ParamRef, subs: &[SubEffectSpec]) -> String {
    match p {
        ParamRef::Literal(v) => format_f32(*v),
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
                            "{}/{}",
                            format_f32(*to_val),
                            format_fx_duration(duration, subs).0
                        );
                    }
                }
                format_effect_fn(&sub.effect, sub.op, 100.0, None, subs)
            } else {
                "0".to_string()
            }
        }
        ParamRef::Param(id) => format!("p{}", id.0),
    }
}

fn format_effect_fn(
    effect: &super::instance::EffectFn,
    op: MathOp,
    width: f32,
    ease_param: Option<&str>,
    subs: &[SubEffectSpec],
) -> String {
    use super::instance::EffectFn;

    let (name, min, max, duration, easing) = match effect {
        EffectFn::Cycle {
            min,
            max,
            duration,
            easing,
        } => ("cycle", min, max, duration, *easing),
        EffectFn::Random {
            min,
            max,
            duration,
            easing,
            zero_return,
        } => (
            if *zero_return { "rnd0" } else { "rnd" },
            min,
            max,
            duration,
            *easing,
        ),
        EffectFn::Static { value } => return format_f32(*value),
        EffectFn::Ease {
            from_val,
            to_val,
            duration,
            ..
        } => {
            return format!(
                "fx(ease,{},{},{})",
                from_val
                    .map(format_f32)
                    .unwrap_or_else(|| "current".to_string()),
                format_f32(*to_val),
                format_fx_duration(duration, subs).0
            );
        }
        EffectFn::Follow { .. } => return "fx(follow)".to_string(),
    };

    let mut args = Vec::with_capacity(8);
    args.push(name.to_string());
    args.push(format_param_ref(min, subs));
    args.push(format_param_ref(max, subs));

    let (dur_str, is_sub) = format_fx_duration(duration, subs);
    if is_sub {
        args.push(format!("duration={}", dur_str));
    } else {
        args.push(dur_str);
    }

    match easing {
        Easing::Linear => {}
        Easing::Sine => args.push("sine".to_string()),
        Easing::Step => args.push("step".to_string()),
    }

    match op {
        MathOp::Replace => {}
        MathOp::Add => args.push("add".to_string()),
        MathOp::Subtract => args.push("sub".to_string()),
        MathOp::Multiply => args.push("mul".to_string()),
    }

    if (width - 100.0).abs() >= 1e-5 {
        args.push(format!("width={}", format_f32(width)));
    }

    if let Some(ep) = ease_param {
        args.push(format!("ease_param={}", ep));
    }

    format!("fx({})", args.join(","))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubEffectSpec {
    pub effect: super::instance::EffectFn,
    pub op: MathOp,
}

fn default_width() -> f32 {
    100.0
}

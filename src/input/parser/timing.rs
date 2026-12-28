use crate::engine::command::{Hold, TimingSpec};
use crate::engine::fx::EffectDuration;
use crate::settings::TimeUnit;

use super::fx::{is_fx_call, normalize_fx_call};

/// Split `s` by `/` only at parenthesis depth 0 and outside quotes (so inline `fx(...)` and quoted names stay intact).
pub(super) fn split_top_level_slashes(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => in_quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Parse activation / command timing slots (1, 2, or 4 slots after the initial value/identifier),
/// using `default_unit` for unitless durations.
/// `slots` are the segments *after* the first `/` (so `slots.len()` is the slash count: 0, 1, 2, or 4).
pub(super) fn parse_activation_timing_slots_with_unit(
    slots: &[&str],
    default_unit: TimeUnit,
) -> Result<TimingSpec, String> {
    let parse_opt_dur = |s: &str| -> Result<Option<EffectDuration>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            EffectDuration::parse_str_with_default(s, default_unit)
                .map(Some)
                .ok_or_else(|| format!("Invalid duration: {}", s))
        }
    };

    let parse_opt_hold = |s: &str| -> Result<Option<Hold>, String> {
        let s = s.trim();
        if s.is_empty() {
            // D1: Empty hold slot means UntilRelease (represented as None in TimingSpec so it resolves to UntilRelease)
            Ok(None)
        } else {
            let dur = EffectDuration::parse_str_with_default(s, default_unit)
                .ok_or_else(|| format!("Invalid hold duration: {}", s))?;
            Ok(Some(Hold::For(dur)))
        }
    };

    match slots.len() {
        0 => Ok(TimingSpec::default()),
        1 => Ok(TimingSpec {
            delay: None,
            ease_in: parse_opt_dur(slots[0])?,
            hold: None,
            ease_out: None,
        }),
        2 => Ok(TimingSpec {
            delay: parse_opt_dur(slots[0])?,
            ease_in: parse_opt_dur(slots[1])?,
            hold: None,
            ease_out: None,
        }),
        4 => Ok(TimingSpec {
            delay: parse_opt_dur(slots[0])?,
            ease_in: parse_opt_dur(slots[1])?,
            hold: parse_opt_hold(slots[2])?,
            ease_out: parse_opt_dur(slots[3])?,
        }),
        _ => Err("Invalid number of timing slots (expected 1, 2, or 4)".to_string()),
    }
}

/// Parse stop / clear timing slots (`stop q1/out` or `stop q1/hold/out`),
/// using `default_unit` for unitless durations.
pub(super) fn parse_release_timing_slots_with_unit(
    slots: &[&str],
    default_unit: TimeUnit,
) -> Result<TimingSpec, String> {
    let parse_opt_dur = |s: &str| -> Result<Option<EffectDuration>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            EffectDuration::parse_str_with_default(s, default_unit)
                .map(Some)
                .ok_or_else(|| format!("Invalid duration: {}", s))
        }
    };

    let parse_opt_hold = |s: &str| -> Result<Option<Hold>, String> {
        let s = s.trim();
        if s.is_empty() {
            Ok(None)
        } else {
            let dur = EffectDuration::parse_str_with_default(s, default_unit)
                .ok_or_else(|| format!("Invalid hold duration: {}", s))?;
            Ok(Some(Hold::For(dur)))
        }
    };

    match slots.len() {
        0 => Ok(TimingSpec::default()),
        1 => Ok(TimingSpec {
            delay: None,
            ease_in: None,
            hold: None,
            ease_out: parse_opt_dur(slots[0])?,
        }),
        2 => Ok(TimingSpec {
            delay: None,
            ease_in: None,
            hold: parse_opt_hold(slots[0])?,
            ease_out: parse_opt_dur(slots[1])?,
        }),
        _ => Err("Invalid number of release timing slots (expected 1 or 2)".to_string()),
    }
}

pub(super) fn normalize_duration_token(val: &str, default_unit: TimeUnit) -> String {
    let val = val.trim();
    if is_fx_call(val) {
        return normalize_fx_call(val, default_unit);
    }
    if val.ends_with(['s', 'S', 'b', 'B']) {
        return val.to_string();
    }
    if EffectDuration::parse_str_with_default(val, default_unit).is_some() {
        let suffix = match default_unit {
            TimeUnit::Seconds => 's',
            TimeUnit::Beats => 'b',
        };
        return format!("{}{}", val, suffix);
    }
    val.to_string()
}

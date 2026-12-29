use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;

use serde::{Deserialize, Serialize};

use crate::store::layout_store::LayoutCategory;

fn default_true() -> bool {
    true
}

fn default_bind() -> String {
    "0.0.0.0".to_string()
}

fn default_port() -> u16 {
    8001
}

fn default_threshold() -> f32 {
    0.5
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OscConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub mappings: Vec<OscMapping>,
}

impl Default for OscConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: default_bind(),
            port: default_port(),
            mappings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OscMapping {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub rules: Vec<OscRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OscRule {
    pub pattern: String,
    #[serde(default)]
    pub arg: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_range: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_range: Option<[f32; 2]>,
    #[serde(default = "default_threshold")]
    pub threshold: f32,
    #[serde(flatten)]
    pub action: OscRuleAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OscRuleAction {
    Direct {
        target: String,
    },
    Grid {
        grid: LayoutCategory,
        page: String,
        row: String,
        col: String,
    },
    Level {
        target: String,
    },
    Button {
        target: String,
    },
}

fn is_valid_var_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn validate_pattern(pattern: &str, ctx: &str) -> Result<HashSet<String>, String> {
    let Some(rest) = pattern.strip_prefix('/') else {
        return Err(format!("{} pattern '{}' must start with '/'", ctx, pattern));
    };
    if rest.is_empty() {
        return Err(format!(
            "{} pattern '{}' must have at least one path segment",
            ctx, pattern
        ));
    }

    let mut vars = HashSet::new();
    for seg in rest.split('/') {
        if seg.is_empty() {
            return Err(format!(
                "{} pattern '{}' contains an empty path segment",
                ctx, pattern
            ));
        }
        if seg.contains('{') || seg.contains('}') {
            let inner = seg
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .ok_or_else(|| {
                    format!(
                        "{} pattern '{}' has malformed capture segment '{}' (must be '{{var}}')",
                        ctx, pattern, seg
                    )
                })?;
            if !is_valid_var_name(inner) {
                return Err(format!(
                    "{} pattern '{}' has invalid capture name '{}' in segment '{}'",
                    ctx, pattern, inner, seg
                ));
            }
            if !vars.insert(inner.to_string()) {
                return Err(format!(
                    "{} pattern '{}' has duplicate capture '{{{}}}'",
                    ctx, pattern, inner
                ));
            }
        }
    }
    Ok(vars)
}

fn validate_template(
    template: &str,
    field: &str,
    vars: &HashSet<String>,
    ctx: &str,
) -> Result<bool, String> {
    if template.trim().is_empty() {
        return Err(format!("{} '{}' must not be empty", ctx, field));
    }
    let mut has_placeholder = false;
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let before = &rest[..open];
        if before.contains('}') {
            return Err(format!(
                "{} '{}' template '{}' has unmatched '}}'",
                ctx, field, template
            ));
        }
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            return Err(format!(
                "{} '{}' template '{}' has unmatched '{{'",
                ctx, field, template
            ));
        };
        let name = &after_open[..close];
        if !is_valid_var_name(name) {
            return Err(format!(
                "{} '{}' template '{}' has invalid placeholder '{{{}}}'",
                ctx, field, template, name
            ));
        }
        if !vars.contains(name) {
            return Err(format!(
                "{} '{}' template '{}' references unknown variable '{{{}}}'",
                ctx, field, template, name
            ));
        }
        has_placeholder = true;
        rest = &after_open[close + 1..];
    }
    if rest.contains('}') {
        return Err(format!(
            "{} '{}' template '{}' has unmatched '}}'",
            ctx, field, template
        ));
    }
    Ok(has_placeholder)
}

impl OscConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.enabled && self.bind.trim().is_empty() {
            return Err("OSC config 'bind' must not be empty when enabled".to_string());
        }

        let mut seen_ids = HashSet::new();
        for (m_idx, mapping) in self.mappings.iter().enumerate() {
            let id_trim = mapping.id.trim();
            if id_trim.is_empty() {
                return Err(format!("OSC mapping #{} has an empty id", m_idx + 1));
            }
            if !seen_ids.insert(id_trim.to_ascii_lowercase()) {
                return Err(format!("Duplicate OSC mapping id '{}'", mapping.id));
            }

            for (r_idx, rule) in mapping.rules.iter().enumerate() {
                let ctx = format!("OSC mapping '{}' rule #{}", mapping.id, r_idx + 1);
                let vars = validate_pattern(&rule.pattern, &ctx)?;

                if let Some([lo, hi]) = rule.in_range {
                    if !lo.is_finite() || !hi.is_finite() || (hi - lo).abs() <= f32::EPSILON {
                        return Err(format!(
                            "{} has invalid in_range [{}, {}] (must be finite and min != max)",
                            ctx, lo, hi
                        ));
                    }
                }
                if let Some([lo, hi]) = rule.out_range {
                    if !lo.is_finite() || !hi.is_finite() {
                        return Err(format!(
                            "{} has invalid out_range [{}, {}] (must be finite)",
                            ctx, lo, hi
                        ));
                    }
                }
                if !rule.threshold.is_finite() {
                    return Err(format!(
                        "{} has invalid threshold {} (must be finite)",
                        ctx, rule.threshold
                    ));
                }

                match &rule.action {
                    OscRuleAction::Direct { target }
                    | OscRuleAction::Level { target }
                    | OscRuleAction::Button { target } => {
                        validate_template(target, "target", &vars, &ctx)?;
                    }
                    OscRuleAction::Grid {
                        page, row, col, ..
                    } => {
                        for (field, val) in [("page", page), ("row", row), ("col", col)] {
                            let has_var = validate_template(val, field, &vars, &ctx)?;
                            if !has_var {
                                let parsed = val.trim().parse::<usize>().ok().filter(|&n| n >= 1);
                                if parsed.is_none() {
                                    return Err(format!(
                                        "{} literal '{}' value '{}' must be a 1-based integer >= 1",
                                        ctx, field, val
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        let cfg: Self = serde_json::from_str(contents)
            .map_err(|e| format!("Failed to parse OSC config JSON: {}", e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load_from_file(path: &str) -> Result<Self, String> {
        let contents = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Failed to read OSC config '{}': {}", path, e)),
        };
        Self::from_json_str(&contents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b089_osc_config_load_bundled_and_missing() {
        let cfg = OscConfig::load_from_file("config/osc.json")
            .expect("bundled config/osc.json should load cleanly");
        assert!(cfg.enabled);
        assert_eq!(cfg.bind, "0.0.0.0");
        assert_eq!(cfg.port, 8001);
        assert_eq!(cfg.mappings.len(), 2);
        assert_eq!(cfg.mappings[0].id, "lightshark");
        assert_eq!(cfg.mappings[1].id, "svet");

        let missing = std::env::temp_dir()
            .join(format!("svetd_b089_missing_{}.json", uuid::Uuid::new_v4()))
            .to_string_lossy()
            .to_string();
        let def = OscConfig::load_from_file(&missing).expect("missing file returns disabled default");
        assert!(!def.enabled);
        assert!(def.mappings.is_empty());
    }

    #[test]
    fn test_b089_osc_config_validation_rejects_bad_configs() {
        let cases = [
            // Invalid JSON
            "{ not json",
            // Duplicate mapping ID (case-insensitive)
            r#"{"mappings":[{"id":"ls","rules":[]},{"id":"LS","rules":[]}]}"#,
            // Empty mapping ID
            r#"{"mappings":[{"id":" ","rules":[]}]}"#,
            // Pattern missing leading slash
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"SV/Exec/1","kind":"direct","target":"/Exec/1"}]}]}"#,
            // Empty segment
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"/SV//1","kind":"direct","target":"/Exec/1"}]}]}"#,
            // Malformed capture segment
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"/SV/PB{id}","kind":"direct","target":"/PB/{id}/Go"}]}]}"#,
            // Duplicate capture var
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"/SV/{id}/{id}","kind":"direct","target":"/PB/{id}/Go"}]}]}"#,
            // Unknown template variable
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"/SV/PB/{id}/Go","kind":"direct","target":"/PB/{missing}/Go"}]}]}"#,
            // Zero-width in_range
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"/SV/PB/1/Level","kind":"direct","target":"/PB/1/Level","in_range":[10.0,10.0]}]}]}"#,
            // Literal grid coord 0
            r#"{"mappings":[{"id":"a","rules":[{"pattern":"/SV/Grid","kind":"grid","grid":"executors","page":"0","row":"1","col":"1"}]}]}"#,
            // Empty bind when enabled
            r#"{"enabled":true,"bind":" ","mappings":[]}"#,
        ];

        for bad in cases {
            assert!(
                OscConfig::from_json_str(bad).is_err(),
                "Expected error for config: {}",
                bad
            );
        }
    }
}

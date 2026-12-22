use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::engine::fixture::Fixture;
use crate::engine::target::{ChannelList, Target};
use crate::store::group_store::GroupStore;

#[derive(Debug, Clone, Default)]
pub struct FixtureCellMeta {
    pub cell_keys: Vec<String>,
    pub cell_groups: Vec<String>,
}

fn split_prefix_num(s: &str) -> Option<(&str, u16)> {
    let digit_start = s
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|i| i + 1)
        .unwrap_or(0);
    if digit_start == 0 || digit_start >= s.len() {
        return None;
    }
    let num = s[digit_start..].parse::<u16>().ok()?;
    Some((&s[..digit_start], num))
}

impl FixtureCellMeta {
    pub fn find_cell(&self, key: &str) -> Option<&str> {
        self.cell_keys
            .iter()
            .find(|k| k.eq_ignore_ascii_case(key))
            .map(String::as_str)
    }

    pub fn find_group(&self, name: &str) -> Option<&str> {
        self.cell_groups
            .iter()
            .find(|g| g.eq_ignore_ascii_case(name))
            .map(String::as_str)
    }

    pub fn expand_cell_range(&self, start_raw: &str, end_raw: &str) -> Option<Vec<String>> {
        let (prefix, start_num) = split_prefix_num(start_raw)?;
        let end_num = if !end_raw.is_empty() && end_raw.bytes().all(|b| b.is_ascii_digit()) {
            end_raw.parse::<u16>().ok()?
        } else {
            let (end_prefix, num) = split_prefix_num(end_raw)?;
            if !end_prefix.eq_ignore_ascii_case(prefix) {
                return None;
            }
            num
        };
        if start_num > end_num {
            return None;
        }
        let mut keys = Vec::with_capacity((end_num - start_num + 1) as usize);
        for n in start_num..=end_num {
            let candidate = format!("{}{}", prefix, n);
            let canonical = self.find_cell(&candidate)?;
            keys.push(canonical.to_string());
        }
        Some(keys)
    }
}

fn collect_target_parts(
    target: &Target,
    channels: &mut Vec<u16>,
    fixtures_and_groups: &mut Vec<Target>,
) -> Result<(), String> {
    match target {
        Target::Channels(chs) => {
            channels.extend(&chs.0);
            Ok(())
        }
        Target::Fixtures(_) | Target::Groups(_) | Target::Parameters(_) => {
            fixtures_and_groups.push(target.clone());
            Ok(())
        }
        Target::Mixed(items) => {
            for item in items {
                collect_target_parts(item, channels, fixtures_and_groups)?;
            }
            Ok(())
        }
        Target::WithParameters(inner, params) => {
            let mut inner_channels = Vec::new();
            let mut inner_at = Vec::new();
            collect_target_parts(inner, &mut inner_channels, &mut inner_at)?;
            if !inner_channels.is_empty() {
                return Err("Raw channels do not have parameters".to_string());
            }
            if !inner_at.is_empty() {
                let at_target = if inner_at.len() == 1 {
                    inner_at.into_iter().next().unwrap()
                } else {
                    Target::Mixed(inner_at)
                };
                fixtures_and_groups.push(Target::WithParameters(
                    Box::new(at_target),
                    params.clone(),
                ));
            }
            Ok(())
        }
    }
}

pub(super) fn split_target(target: &Target) -> Result<(Option<ChannelList>, Option<Target>), String> {
    let mut channels = Vec::new();
    let mut at_targets = Vec::new();
    collect_target_parts(target, &mut channels, &mut at_targets)?;

    let ch_opt = if channels.is_empty() {
        None
    } else {
        channels.sort_unstable();
        channels.dedup();
        Some(ChannelList(channels))
    };

    let at_opt = match at_targets.len() {
        0 => None,
        1 => Some(at_targets.into_iter().next().unwrap()),
        _ => Some(Target::Mixed(at_targets)),
    };

    Ok((ch_opt, at_opt))
}

fn split_single_dots(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut segs = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'.' {
            let prev_dot = i > 0 && bytes[i - 1] == b'.';
            let next_dot = i + 1 < bytes.len() && bytes[i + 1] == b'.';
            if !prev_dot && !next_dot {
                segs.push(&s[start..i]);
                start = i + 1;
            }
        }
        i += 1;
    }
    segs.push(&s[start..]);
    segs
}

fn capitalize_param(p: &str) -> Option<String> {
    let mut chars = p.chars();
    let first = chars.next()?;
    Some(format!(
        "{}{}",
        first.to_uppercase(),
        chars.as_str().to_lowercase()
    ))
}

fn find_fixture_cells<'a>(
    fixture_cells: &'a HashMap<String, FixtureCellMeta>,
    fix_id: &str,
) -> Option<&'a FixtureCellMeta> {
    fixture_cells.get(fix_id).or_else(|| {
        fixture_cells
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(fix_id))
            .map(|(_, v)| v)
    })
}

fn find_fixture_key<'a>(
    fixtures: &'a HashMap<String, Arc<Fixture>>,
    candidate: &str,
) -> Option<&'a str> {
    fixtures
        .get_key_value(candidate)
        .map(|(k, _)| k.as_str())
        .or_else(|| {
            fixtures
                .keys()
                .find(|k| k.eq_ignore_ascii_case(candidate))
                .map(String::as_str)
        })
}

fn find_fixture_ref<'a>(
    fixtures: &'a HashMap<String, Arc<Fixture>>,
    candidate: &str,
) -> Option<&'a Arc<Fixture>> {
    fixtures.get(candidate).or_else(|| {
        fixtures
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(candidate))
            .map(|(_, v)| v)
    })
}

fn resolve_strict_group(group_store: &GroupStore, head: &str) -> Option<String> {
    let id_str = &head[1..];
    if let Some((id, _)) = group_store
        .groups
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(head) || id.eq_ignore_ascii_case(id_str))
    {
        return Some(id.clone());
    }
    if let Some(id) = group_store.resolve_id_by_name(id_str) {
        return Some(id);
    }
    if id_str.eq_ignore_ascii_case("all") {
        return Some("gAll".to_string());
    }
    None
}

fn fixture_token_has_param(
    token: &str,
    param_name: &str,
    fixtures: &HashMap<String, Arc<Fixture>>,
) -> bool {
    if let Some(fix) = find_fixture_ref(fixtures, token) {
        return fix.find_param(param_name).is_some()
            || fix.cells.values().any(|c| c.find_param(param_name).is_some());
    }
    if let Some((fix_id, sub)) = token.split_once('.') {
        if let Some(fix) = find_fixture_ref(fixtures, fix_id) {
            if let Some((_, cell)) = fix.cells.iter().find(|(k, _)| k.eq_ignore_ascii_case(sub)) {
                return cell.find_param(param_name).is_some();
            }
            if let Some((_, group_cells)) = fix
                .cell_groups
                .iter()
                .find(|(g, _)| g.eq_ignore_ascii_case(sub))
            {
                return group_cells.iter().any(|ck| {
                    fix.cells
                        .get(ck)
                        .is_some_and(|c| c.find_param(param_name).is_some())
                });
            }
        }
    }
    false
}

fn target_has_channels(t: &Target) -> bool {
    match t {
        Target::Channels(chs) => !chs.0.is_empty(),
        Target::Mixed(items) => items.iter().any(target_has_channels),
        Target::WithParameters(inner, _) => target_has_channels(inner),
        _ => false,
    }
}

fn target_has_param(
    t: &Target,
    param_name: &str,
    fixtures: &HashMap<String, Arc<Fixture>>,
    groups: Option<&Arc<RwLock<GroupStore>>>,
) -> bool {
    match t {
        Target::Fixtures(fxs) => fxs
            .iter()
            .any(|tok| fixture_token_has_param(tok, param_name, fixtures)),
        Target::Groups(gs) => gs.iter().any(|g_name| {
            if let Some(gs_arc) = groups {
                if let Ok(store) = gs_arc.read() {
                    if let Some((_, g)) = store.groups.iter().find(|(id, g)| {
                        id.eq_ignore_ascii_case(g_name)
                            || g.name.eq_ignore_ascii_case(g_name)
                            || (g_name.to_lowercase().starts_with('g')
                                && (id.eq_ignore_ascii_case(&g_name[1..])
                                    || g.name.eq_ignore_ascii_case(&g_name[1..])))
                    }) {
                        return g
                            .heads
                            .iter()
                            .any(|tok| fixture_token_has_param(tok, param_name, fixtures));
                    }
                }
            }
            if g_name.eq_ignore_ascii_case("gAll") || g_name.eq_ignore_ascii_case("all") {
                return fixtures
                    .keys()
                    .any(|tok| fixture_token_has_param(tok, param_name, fixtures));
            }
            false
        }),
        Target::Mixed(items) => items
            .iter()
            .any(|item| target_has_param(item, param_name, fixtures, groups)),
        Target::WithParameters(inner, _) => target_has_param(inner, param_name, fixtures, groups),
        Target::Channels(_) | Target::Parameters(_) => false,
    }
}

pub(super) fn parse_target(
    target_str: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    last_target: Option<&Target>,
    fixture_cells: &HashMap<String, FixtureCellMeta>,
    strict_fixtures: Option<&HashMap<String, Arc<Fixture>>>,
    strict_groups: Option<&Arc<RwLock<GroupStore>>>,
) -> Result<Target, String> {
    let mut param_names = Vec::new();
    let mut channels = Vec::new();
    let mut fixtures = Vec::new();
    let mut groups = Vec::new();

    if target_str.starts_with('.') {
        for p in target_str[1..].split('.') {
            if let Some(cap) = capitalize_param(p) {
                param_names.push(cap);
            }
        }
    } else if !target_str.is_empty() {
        for part in target_str.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }

            let segs = split_single_dots(part);
            let head = segs[0].trim();
            let lower = head.to_lowercase();
            let mut param_segs: &[&str] = &segs[1..];

            if lower.starts_with('g') {
                let id_str = &head[1..];
                if id_str.is_empty() {
                    return Err(format!("Invalid group target: {}", head));
                }
                let resolved = if let Some(gs_arc) = strict_groups {
                    let store = gs_arc
                        .read()
                        .map_err(|_| "Group store lock poisoned".to_string())?;
                    resolve_strict_group(&store, head)
                        .ok_or_else(|| format!("Unknown group: {}", head))?
                } else if id_str
                    .chars()
                    .next()
                    .map_or(false, |c| c.is_ascii_alphabetic() || c == '_')
                {
                    let res = resolver("g", id_str);
                    if res.eq_ignore_ascii_case("gall") {
                        "gAll".to_string()
                    } else {
                        res
                    }
                } else {
                    format!("g{}", id_str)
                };
                groups.push(resolved);
            } else if lower.starts_with('f') {
                let f_part = &lower[1..];
                if f_part.is_empty() {
                    return Err(format!("Invalid fixture target: {}", head));
                }
                if f_part.contains("..") {
                    let range: Vec<&str> = f_part.split("..").collect();
                    if range.len() != 2 {
                        return Err(format!("Invalid fixture range: {}", head));
                    }
                    let start = range[0]
                        .parse::<u16>()
                        .map_err(|_| format!("Invalid fixture range: {}", head))?;
                    let end = range[1]
                        .parse::<u16>()
                        .map_err(|_| format!("Invalid fixture range: {}", head))?;
                    if start > end {
                        return Err(format!("Invalid fixture range: {}", head));
                    }
                    if let Some(fxs) = strict_fixtures {
                        let mut matched = 0usize;
                        for i in start..=end {
                            let candidate = format!("F{}", i);
                            if let Some(canonical) = find_fixture_key(fxs, &candidate) {
                                fixtures.push(canonical.to_string());
                                matched += 1;
                            }
                        }
                        if matched == 0 {
                            return Err(format!("No patched fixtures in range: {}", head));
                        }
                    } else {
                        for i in start..=end {
                            fixtures.push(format!("F{}", i));
                        }
                    }
                } else {
                    let candidate_id = if let Ok(num) = f_part.parse::<u16>() {
                        format!("F{}", num)
                    } else if f_part
                        .chars()
                        .next()
                        .map_or(false, |c| c.is_ascii_alphabetic() || c == '_')
                    {
                        resolver("f", f_part)
                    } else {
                        format!("F{}", f_part)
                    };

                    let fix_id = if let Some(fxs) = strict_fixtures {
                        find_fixture_key(fxs, &candidate_id)
                            .or_else(|| find_fixture_key(fxs, head))
                            .or_else(|| find_fixture_key(fxs, f_part))
                            .map(str::to_string)
                            .ok_or_else(|| format!("Unknown fixture: {}", head))?
                    } else {
                        candidate_id
                    };

                    if segs.len() >= 2 {
                        let meta_from_strict = strict_fixtures
                            .and_then(|fxs| find_fixture_ref(fxs, &fix_id))
                            .filter(|fix| !fix.cell_order.is_empty() || !fix.cell_groups.is_empty())
                            .map(|fix| FixtureCellMeta {
                                cell_keys: fix.cell_order.clone(),
                                cell_groups: fix.cell_groups.keys().cloned().collect(),
                            });
                        let meta_ref = find_fixture_cells(fixture_cells, &fix_id)
                            .or(meta_from_strict.as_ref());

                        if let Some(meta) = meta_ref {
                            let second = segs[1].trim();
                            if second.contains("..") {
                                let parts: Vec<&str> = second.split("..").collect();
                                if parts.len() != 2 {
                                    return Err(format!("Invalid cell range: {}", part));
                                }
                                let keys = meta
                                    .expand_cell_range(parts[0], parts[1])
                                    .ok_or_else(|| format!("Invalid cell range: {}", part))?;
                                for ck in keys {
                                    fixtures.push(format!("{}.{}", fix_id, ck));
                                }
                                param_segs = &segs[2..];
                            } else if let Some(ck) = meta.find_cell(second) {
                                fixtures.push(format!("{}.{}", fix_id, ck));
                                param_segs = &segs[2..];
                            } else if let Some(cg) = meta.find_group(second) {
                                fixtures.push(format!("{}.{}", fix_id, cg));
                                param_segs = &segs[2..];
                            } else {
                                fixtures.push(fix_id);
                            }
                        } else {
                            fixtures.push(fix_id);
                        }
                    } else {
                        fixtures.push(fix_id);
                    }
                }
            } else if lower.chars().next().map_or(false, |c| c.is_ascii_digit()) {
                if lower.contains("..") {
                    let range_and_step: Vec<&str> = lower.split('*').collect();
                    if range_and_step.len() > 2 {
                        return Err(format!("Invalid channel range: {}", head));
                    }
                    let range: Vec<&str> = range_and_step[0].split("..").collect();
                    if range.len() != 2 {
                        return Err(format!("Invalid channel range: {}", head));
                    }
                    let step = if range_and_step.len() == 2 {
                        let s = range_and_step[1]
                            .parse::<usize>()
                            .map_err(|_| format!("Invalid channel range: {}", head))?;
                        if s == 0 {
                            return Err(format!("Invalid channel range: {}", head));
                        }
                        s
                    } else {
                        1
                    };
                    let start = range[0]
                        .parse::<u16>()
                        .map_err(|_| format!("Invalid channel range: {}", head))?;
                    let end = range[1]
                        .parse::<u16>()
                        .map_err(|_| format!("Invalid channel range: {}", head))?;
                    if start == 0 || end > 512 || start > end {
                        return Err(format!("Invalid channel range: {}", head));
                    }
                    for ch in (start..=end).step_by(step) {
                        channels.push(ch);
                    }
                } else {
                    let ch = lower
                        .parse::<u16>()
                        .map_err(|_| format!("Invalid channel: {}", head))?;
                    if ch == 0 || ch > 512 {
                        return Err(format!("Invalid channel: {}", head));
                    }
                    channels.push(ch);
                }
            } else {
                return Err(format!("Invalid target: {}", part));
            }

            for seg in param_segs {
                if seg.contains("..") {
                    return Err(format!("Invalid target segment: {}", seg));
                }
                if let Some(cap) = capitalize_param(seg.trim()) {
                    param_names.push(cap);
                }
            }
        }
    }

    let mut targets = Vec::new();
    if !channels.is_empty() {
        channels.sort_unstable();
        channels.dedup();
        targets.push(Target::Channels(ChannelList(channels)));
    }
    if !fixtures.is_empty() {
        targets.push(Target::Fixtures(fixtures));
    }
    if !groups.is_empty() {
        targets.push(Target::Groups(groups));
    }

    let base_target = if target_str.starts_with('.') {
        last_target
            .cloned()
            .ok_or_else(|| "No previous target".to_string())?
    } else {
        match targets.len() {
            0 => return Err(format!("Invalid target: {}", target_str)),
            1 => targets.into_iter().next().unwrap(),
            _ => Target::Mixed(targets),
        }
    };

    if !param_names.is_empty() {
        if let Some(fxs) = strict_fixtures {
            if target_has_channels(&base_target) {
                return Err("Raw channels do not have parameters".to_string());
            }
            for p_name in &param_names {
                if !target_has_param(&base_target, p_name, fxs, strict_groups) {
                    return Err(format!("Unknown parameter '{}' for target", p_name));
                }
            }
        }
        Ok(Target::WithParameters(Box::new(base_target), param_names))
    } else {
        Ok(base_target)
    }
}

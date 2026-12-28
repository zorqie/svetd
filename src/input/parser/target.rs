use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use crate::engine::fixture::Fixture;
use crate::engine::target::{ChannelList, GroupExclusion, GroupSelector, Target};
use crate::store::group_store::GroupStore;

use super::{split_once_top_level, split_top_level_char, unquote_sigil_arg};

fn parse_step_and_offset(s: &str) -> Result<(usize, usize), String> {
    let (step_str, offset_str) = match s.split_once('+') {
        Some((st, off)) => (st, Some(off)),
        None => (s, None),
    };
    let step = step_str
        .parse::<usize>()
        .map_err(|_| format!("Invalid step value: {}", s))?;
    if step == 0 {
        return Err("Step value must be at least 1".to_string());
    }
    let offset = match offset_str {
        Some(off) => off
            .parse::<usize>()
            .map_err(|_| format!("Invalid step offset: {}", s))?,
        None => 0,
    };
    Ok((step, offset))
}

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

    pub fn expand_cell_range(
        &self,
        start_raw: &str,
        end_raw: &str,
        step: usize,
        offset: usize,
    ) -> Option<Vec<String>> {
        if step == 0 {
            return None;
        }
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
        // Validate upper endpoint exists even if stepping skips over it.
        let end_candidate = format!("{}{}", prefix, end_num);
        self.find_cell(&end_candidate)?;
        let mut keys = Vec::new();
        for n in (start_num..=end_num).skip(offset).step_by(step) {
            let candidate = format!("{}{}", prefix, n);
            let canonical = self.find_cell(&candidate)?;
            keys.push(canonical.to_string());
        }
        if keys.is_empty() {
            return None;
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
    let mut in_quote: Option<u8> = None;
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'.' {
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

fn resolve_strict_group(group_store: &GroupStore, id_str: &str) -> Option<String> {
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
        Target::Groups(gs) => {
            let guard = groups.and_then(|gs_arc| gs_arc.read().ok());
            gs.iter().any(|sel| {
                let selected = crate::engine::processor::resolve_group_selector_tokens(
                    sel,
                    guard.as_deref(),
                    fixtures,
                );
                selected
                    .iter()
                    .any(|tok| fixture_token_has_param(tok, param_name, fixtures))
            })
        }
        Target::Mixed(items) => items
            .iter()
            .any(|item| target_has_param(item, param_name, fixtures, groups)),
        Target::WithParameters(inner, _) => target_has_param(inner, param_name, fixtures, groups),
        Target::Channels(_) | Target::Parameters(_) => false,
    }
}

fn parse_fixture_segs<'a>(
    segs: &[&'a str],
    full_part: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    fixture_cells: &HashMap<String, FixtureCellMeta>,
    strict_fixtures: Option<&HashMap<String, Arc<Fixture>>>,
) -> Result<(Vec<String>, Vec<&'a str>), String> {
    let head = segs[0].trim();
    let raw_arg = &head[1..];
    if raw_arg.is_empty() {
        return Err(format!("Invalid fixture target: {}", head));
    }
    let (raw_id, step_opt) = match split_once_top_level(raw_arg, '*') {
        Some((id_part, step_part)) => (id_part, Some(step_part)),
        None => (raw_arg, None),
    };
    let (f_arg, quoted) = unquote_sigil_arg(raw_id)?;
    let mut out = Vec::new();
    let mut param_segs: Vec<&'a str> = segs[1..].to_vec();

    if !quoted && f_arg.contains("..") {
        let range: Vec<&str> = f_arg.split("..").collect();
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
        let (step, offset) = match step_opt {
            Some(step_expr) => parse_step_and_offset(step_expr)?,
            None => (1, 0),
        };
        let selected: Vec<u16> = (start..=end).skip(offset).step_by(step).collect();
        if selected.is_empty() {
            return Err(format!("Empty fixture range: {}", head));
        }
        if let Some(fxs) = strict_fixtures {
            let mut matched = 0usize;
            for i in selected {
                let candidate = i.to_string();
                if let Some(canonical) = find_fixture_key(fxs, &candidate) {
                    out.push(canonical.to_string());
                    matched += 1;
                }
            }
            if matched == 0 {
                return Err(format!("No patched fixtures in range: {}", head));
            }
        } else {
            for i in selected {
                out.push(i.to_string());
            }
        }
    } else {
        if step_opt.is_some() {
            return Err(format!("Step '*' requires a fixture range: {}", head));
        }
        let candidate_id = if !quoted && f_arg.bytes().all(|b| b.is_ascii_digit()) {
            f_arg
                .parse::<u16>()
                .map(|n| n.to_string())
                .unwrap_or_else(|_| f_arg.to_string())
        } else {
            resolver("f", f_arg)
        };

        let fix_id = if let Some(fxs) = strict_fixtures {
            find_fixture_key(fxs, &candidate_id)
                .or_else(|| find_fixture_key(fxs, f_arg))
                .or_else(|| {
                    fxs.iter()
                        .find(|(_, fix)| crate::store::id::matches_entity_name(&fix.name, f_arg))
                        .map(|(k, _)| k.as_str())
                })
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
            let meta_ref = find_fixture_cells(fixture_cells, &fix_id).or(meta_from_strict.as_ref());

            if let Some(meta) = meta_ref {
                let second = segs[1].trim();
                if second.contains("..") {
                    let (range_part, step_opt) = match second.split_once('*') {
                        Some((r, s)) => (r, Some(s)),
                        None => (second, None),
                    };
                    let parts: Vec<&str> = range_part.split("..").collect();
                    if parts.len() != 2 {
                        return Err(format!("Invalid cell range: {}", full_part));
                    }
                    let (step, offset) = match step_opt {
                        Some(step_expr) => parse_step_and_offset(step_expr)?,
                        None => (1, 0),
                    };
                    let keys = meta
                        .expand_cell_range(parts[0], parts[1], step, offset)
                        .ok_or_else(|| format!("Invalid cell range: {}", full_part))?;
                    for ck in keys {
                        out.push(format!("{}.{}", fix_id, ck));
                    }
                    param_segs = segs[2..].to_vec();
                } else if let Some(ck) = meta.find_cell(second) {
                    out.push(format!("{}.{}", fix_id, ck));
                    param_segs = segs[2..].to_vec();
                } else if let Some(cg) = meta.find_group(second) {
                    out.push(format!("{}.{}", fix_id, cg));
                    param_segs = segs[2..].to_vec();
                } else {
                    out.push(fix_id);
                }
            } else {
                out.push(fix_id);
            }
        } else {
            out.push(fix_id);
        }
    }

    Ok((out, param_segs))
}

fn resolve_group_id_arg(
    raw_g: &str,
    head: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    strict_groups: Option<&Arc<RwLock<GroupStore>>>,
) -> Result<String, String> {
    let (id_str, _quoted) = unquote_sigil_arg(raw_g)?;
    if let Some(gs_arc) = strict_groups {
        let store = gs_arc
            .read()
            .map_err(|_| "Group store lock poisoned".to_string())?;
        resolve_strict_group(&store, id_str).ok_or_else(|| format!("Unknown group: {}", head))
    } else {
        let res = resolver("g", id_str);
        if res.eq_ignore_ascii_case("gall") || res.eq_ignore_ascii_case("all") {
            Ok("gAll".to_string())
        } else {
            Ok(res)
        }
    }
}

fn expand_group_range(
    id_str: &str,
    step_opt: Option<&str>,
    head: &str,
    strict_groups: Option<&Arc<RwLock<GroupStore>>>,
) -> Result<Vec<String>, String> {
    let range: Vec<&str> = id_str.split("..").collect();
    if range.len() != 2 {
        return Err(format!("Invalid group range: {}", head));
    }
    let start = range[0]
        .parse::<u16>()
        .map_err(|_| format!("Invalid group range: {}", head))?;
    let end = range[1]
        .parse::<u16>()
        .map_err(|_| format!("Invalid group range: {}", head))?;
    if start == 0 || start > end {
        return Err(format!("Invalid group range: {}", head));
    }
    let (step, offset) = match step_opt {
        Some(step_expr) => parse_step_and_offset(step_expr)?,
        None => (1, 0),
    };
    let selected: Vec<u16> = (start..=end).skip(offset).step_by(step).collect();
    if selected.is_empty() {
        return Err(format!("Empty group range: {}", head));
    }
    if let Some(gs_arc) = strict_groups {
        let store = gs_arc
            .read()
            .map_err(|_| "Group store lock poisoned".to_string())?;
        let mut out = Vec::new();
        for i in selected {
            let candidate = i.to_string();
            if store.groups.contains_key(&candidate) {
                out.push(candidate);
            }
        }
        if out.is_empty() {
            return Err(format!("No groups in range: {}", head));
        }
        Ok(out)
    } else {
        Ok(selected.into_iter().map(|i| i.to_string()).collect())
    }
}

fn push_channels(targets: &mut Vec<Target>, chs: Vec<u16>) {
    if chs.is_empty() {
        return;
    }
    if let Some(Target::Channels(ChannelList(existing))) = targets.last_mut() {
        existing.extend(chs);
    } else {
        targets.push(Target::Channels(ChannelList(chs)));
    }
}

fn push_fixtures(targets: &mut Vec<Target>, fxs: Vec<String>) {
    if fxs.is_empty() {
        return;
    }
    if let Some(Target::Fixtures(existing)) = targets.last_mut() {
        existing.extend(fxs);
    } else {
        targets.push(Target::Fixtures(fxs));
    }
}

fn push_groups(targets: &mut Vec<Target>, gs: Vec<GroupSelector>) {
    if gs.is_empty() {
        return;
    }
    if let Some(Target::Groups(existing)) = targets.last_mut() {
        existing.extend(gs);
    } else {
        targets.push(Target::Groups(gs));
    }
}

pub(super) fn parse_target(
    target_str: &str,
    resolver: &mut dyn FnMut(&str, &str) -> String,
    last_target: Option<&Target>,
    fixture_cells: &HashMap<String, FixtureCellMeta>,
    strict_fixtures: Option<&HashMap<String, Arc<Fixture>>>,
    strict_groups: Option<&Arc<RwLock<GroupStore>>>,
    universe_count: u16,
) -> Result<Target, String> {
    let mut param_names = Vec::new();
    let mut targets: Vec<Target> = Vec::new();

    if target_str.starts_with('.') {
        for p in target_str[1..].split('.') {
            if let Some(cap) = capitalize_param(p) {
                param_names.push(cap);
            }
        }
    } else if !target_str.is_empty() {
        for part in split_top_level_char(target_str, ',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }

            let part_first_lower = part.chars().next().map(|c| c.to_ascii_lowercase());
            let mut param_segs: Vec<&str> = Vec::new();

            if part_first_lower == Some('g') {
                // Split on top-level '-' before '.' so quoted names and cell exclusions keep intact
                let terms = split_top_level_char(part, '-');
                let base_segs = split_single_dots(terms[0].trim());
                if terms.len() > 1 && base_segs.len() > 1 {
                    return Err(format!(
                        "Parameters must appear at the end of a group expression: {}",
                        part
                    ));
                }
                let base_head = base_segs[0].trim();
                let raw_arg = &base_head[1..];
                if raw_arg.is_empty() {
                    return Err(format!("Invalid group target: {}", base_head));
                }
                let (raw_id, step_opt) = match split_once_top_level(raw_arg, '*') {
                    Some((id_part, step_part)) => (id_part, Some(step_part)),
                    None => (raw_arg, None),
                };
                let (id_str, quoted) = unquote_sigil_arg(raw_id)?;
                if !quoted && id_str.contains("..") {
                    if terms.len() > 1 {
                        return Err(format!(
                            "Exclusions '-' are not supported on group ranges: {}",
                            part
                        ));
                    }
                    let expanded = expand_group_range(id_str, step_opt, base_head, strict_groups)?;
                    push_groups(
                        &mut targets,
                        expanded.into_iter().map(GroupSelector::simple).collect(),
                    );
                    param_segs.extend_from_slice(&base_segs[1..]);
                } else {
                    let resolved = resolve_group_id_arg(raw_id, base_head, resolver, strict_groups)?;
                    let mut selector = if let Some(step_expr) = step_opt {
                        let (step, offset) = parse_step_and_offset(step_expr)?;
                        GroupSelector::with_step(resolved, step, offset)
                    } else {
                        GroupSelector::simple(resolved)
                    };

                    if terms.len() == 1 {
                        param_segs.extend_from_slice(&base_segs[1..]);
                    } else {
                        let mut seen_ex: HashSet<GroupExclusion> = HashSet::new();
                        for (idx, ex_raw) in terms[1..].iter().enumerate() {
                            let is_last = idx + 1 == terms.len() - 1;
                            let ex_raw = ex_raw.trim();
                            if ex_raw.is_empty() {
                                return Err(format!("Empty group exclusion in: {}", part));
                            }
                            let ex_segs = split_single_dots(ex_raw);
                            let ex_head = ex_segs[0].trim();
                            let ex_first = ex_head.chars().next().map(|c| c.to_ascii_lowercase());
                            match ex_first {
                                Some('f') => {
                                    let (ex_fixtures, leftover) = parse_fixture_segs(
                                        &ex_segs,
                                        ex_raw,
                                        resolver,
                                        fixture_cells,
                                        strict_fixtures,
                                    )?;
                                    if !is_last && !leftover.is_empty() {
                                        return Err(format!(
                                            "Parameters must appear at the end of a group expression: {}",
                                            part
                                        ));
                                    }
                                    if is_last {
                                        param_segs.extend(leftover);
                                    }
                                    for fx in ex_fixtures {
                                        let norm = GroupExclusion::Fixture(fx.to_lowercase());
                                        if seen_ex.insert(norm) {
                                            selector.exclude.push(GroupExclusion::Fixture(fx));
                                        }
                                    }
                                }
                                Some('g') => {
                                    if !is_last && ex_segs.len() > 1 {
                                        return Err(format!(
                                            "Parameters must appear at the end of a group expression: {}",
                                            part
                                        ));
                                    }
                                    if is_last {
                                        param_segs.extend_from_slice(&ex_segs[1..]);
                                    }
                                    let raw_g = &ex_head[1..];
                                    if raw_g.is_empty() {
                                        return Err(format!("Invalid group exclusion: {}", ex_head));
                                    }
                                    if split_once_top_level(raw_g, '*').is_some() {
                                        return Err(format!(
                                            "Step '*' is not supported on group exclusions: {}",
                                            ex_head
                                        ));
                                    }
                                    let (ex_id, ex_quoted) = unquote_sigil_arg(raw_g)?;
                                    if !ex_quoted && ex_id.contains("..") {
                                        for gid in expand_group_range(
                                            ex_id,
                                            None,
                                            ex_head,
                                            strict_groups,
                                        )? {
                                            let norm = GroupExclusion::Group(gid.to_lowercase());
                                            if seen_ex.insert(norm) {
                                                selector.exclude.push(GroupExclusion::Group(gid));
                                            }
                                        }
                                    } else {
                                        let resolved_g = resolve_group_id_arg(
                                            raw_g,
                                            ex_head,
                                            resolver,
                                            strict_groups,
                                        )?;
                                        let norm = GroupExclusion::Group(resolved_g.to_lowercase());
                                        if seen_ex.insert(norm) {
                                            selector
                                                .exclude
                                                .push(GroupExclusion::Group(resolved_g));
                                        }
                                    }
                                }
                                _ => {
                                    return Err(format!(
                                        "Invalid group exclusion (expected f<...> or g<...>): {}",
                                        ex_raw
                                    ));
                                }
                            }
                        }
                    }
                    push_groups(&mut targets, vec![selector]);
                }
            } else {
                let segs = split_single_dots(part);
                let head = segs[0].trim();
                let first_lower = head.chars().next().map(|c| c.to_ascii_lowercase());

                if first_lower == Some('f') {
                    let (parsed_fxs, leftover) =
                        parse_fixture_segs(&segs, part, resolver, fixture_cells, strict_fixtures)?;
                    push_fixtures(&mut targets, parsed_fxs);
                    param_segs.extend(leftover);
                } else if first_lower.is_some_and(|c| c.is_ascii_digit()) {
                    param_segs.extend_from_slice(&segs[1..]);
                    let lower = head.to_ascii_lowercase();
                    let max_u = Some(universe_count.max(1));
                    if lower.contains("..") {
                        let (range_part, step_opt) = match lower.split_once('*') {
                            Some((r, s)) => (r, Some(s)),
                            None => (lower.as_str(), None),
                        };
                        let range: Vec<&str> = range_part.split("..").collect();
                        if range.len() != 2 {
                            return Err(format!("Invalid channel range: {}", head));
                        }
                        let (step, offset) = match step_opt {
                            Some(step_expr) => parse_step_and_offset(step_expr)?,
                            None => (1, 0),
                        };
                        let (start, start_u) = crate::engine::target::parse_channel_endpoint(
                            range[0],
                            None,
                            max_u,
                        )
                        .map_err(|_| format!("Invalid channel range: {}", head))?;
                        let (end, _) = crate::engine::target::parse_channel_endpoint(
                            range[1],
                            start_u,
                            max_u,
                        )
                        .map_err(|_| format!("Invalid channel range: {}", head))?;
                        if start > end {
                            return Err(format!("Invalid channel range: {}", head));
                        }
                        let selected: Vec<u16> = (start..=end).skip(offset).step_by(step).collect();
                        if selected.is_empty() {
                            return Err(format!("Empty channel range: {}", head));
                        }
                        push_channels(&mut targets, selected);
                    } else {
                        let (ch, _) = crate::engine::target::parse_channel_endpoint(
                            &lower,
                            None,
                            max_u,
                        )
                        .map_err(|_| format!("Invalid channel: {}", head))?;
                        push_channels(&mut targets, vec![ch]);
                    }
                } else {
                    return Err(format!("Invalid target: {}", part));
                }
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

    for t in &mut targets {
        if let Target::Channels(ChannelList(chs)) = t {
            chs.sort_unstable();
            chs.dedup();
        }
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

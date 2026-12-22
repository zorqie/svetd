use std::collections::{HashMap, HashSet};
use std::fs;
use serde::{Deserialize, Serialize};

/// Normalize an OFL identifier (channel name, pixel key, group name, color)
/// for internal parameter/target usage: trims outer whitespace and replaces
/// ASCII whitespace and `/` with `_`, collapsing consecutive underscores.
pub fn normalize_ofl_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_underscore = false;
    for ch in s.trim().chars() {
        let mapped = if ch.is_ascii_whitespace() || ch == '/' {
            '_'
        } else {
            ch
        };
        if mapped == '_' {
            if !prev_underscore {
                out.push('_');
                prev_underscore = true;
            }
        } else {
            out.push(mapped);
            prev_underscore = false;
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OflProfile {
    pub name: String,
    #[serde(rename = "availableChannels")]
    pub available_channels: HashMap<String, OflChannel>,
    #[serde(default)]
    pub matrix: Option<OflMatrix>,
    #[serde(rename = "templateChannels", default)]
    pub template_channels: HashMap<String, OflChannel>,
    pub modes: Vec<OflMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OflCapability {
    #[serde(rename = "type")]
    pub cap_type: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OflDefaultValue {
    Num(f32),
    Str(String),
}

impl OflDefaultValue {
    pub fn to_dmx_f32(&self) -> f32 {
        match self {
            Self::Num(v) => {
                if v.is_finite() {
                    v.clamp(0.0, 255.0)
                } else {
                    0.0
                }
            }
            Self::Str(s) => {
                let trimmed = s.trim();
                if let Some(pct_str) = trimmed.strip_suffix('%') {
                    if let Ok(pct) = pct_str.trim().parse::<f32>() {
                        return if pct.is_finite() {
                            (pct / 100.0 * 255.0).clamp(0.0, 255.0)
                        } else {
                            0.0
                        };
                    }
                } else if let Ok(v) = trimmed.parse::<f32>() {
                    return if v.is_finite() {
                        v.clamp(0.0, 255.0)
                    } else {
                        0.0
                    };
                }
                0.0
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OflChannel {
    #[serde(default)]
    pub capability: Option<OflCapability>,
    #[serde(default)]
    pub capabilities: Vec<OflCapability>,
    #[serde(rename = "fineChannelAliases", default)]
    pub fine_channel_aliases: Vec<String>,
    #[serde(rename = "defaultValue", default)]
    pub default_value: Option<OflDefaultValue>,
}

impl OflChannel {
    pub fn single(cap_type: impl Into<String>, color: Option<String>) -> Self {
        Self {
            capability: Some(OflCapability {
                cap_type: cap_type.into(),
                color,
            }),
            ..Default::default()
        }
    }

    pub fn channel_type(&self) -> Option<&str> {
        self.capability.as_ref().map(|c| c.cap_type.as_str())
    }

    pub fn is_intensity(&self) -> bool {
        self.channel_type()
            .is_some_and(|t| t.eq_ignore_ascii_case("Intensity"))
    }

    pub fn is_color(&self) -> bool {
        self.channel_type()
            .is_some_and(|t| t.eq_ignore_ascii_case("ColorIntensity"))
    }

    pub fn is_easeable_type(&self) -> bool {
        self.channel_type().is_some_and(|t| {
            t.eq_ignore_ascii_case("Intensity")
                || t.eq_ignore_ascii_case("ColorIntensity")
                || t.eq_ignore_ascii_case("Pan")
                || t.eq_ignore_ascii_case("Tilt")
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OflMatrix {
    #[serde(rename = "pixelKeys", default)]
    pub pixel_keys: Option<Vec<Vec<Vec<Option<String>>>>>,
    #[serde(rename = "pixelCount", default)]
    pub pixel_count: Option<[usize; 3]>,
    #[serde(rename = "pixelGroups", default)]
    pub pixel_groups: HashMap<String, OflPixelGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OflPixelGroup {
    All(String),
    Keys(Vec<String>),
    Constraints(OflPixelGroupConstraints),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OflPixelGroupConstraints {
    #[serde(default)]
    pub name: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OflRepeatFor {
    Strategy(String),
    Keys(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OflChannelOrder {
    #[default]
    PerPixel,
    PerChannel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OflModeChannel {
    Name(String),
    MatrixInsert {
        insert: String,
        #[serde(rename = "repeatFor")]
        repeat_for: OflRepeatFor,
        #[serde(rename = "channelOrder", default)]
        channel_order: OflChannelOrder,
        #[serde(rename = "templateChannels")]
        template_channels: Vec<Option<String>>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OflMode {
    pub name: String,
    pub channels: Vec<Option<OflModeChannel>>,
}

impl OflMode {
    #[allow(dead_code)]
    pub fn from_names(name: impl Into<String>, channels: Vec<String>) -> Self {
        Self {
            name: name.into(),
            channels: channels
                .into_iter()
                .map(|c| Some(OflModeChannel::Name(c)))
                .collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExpandedSlot {
    pub offset: u16,
    pub display_name: String,
    pub cell_key: Option<String>,
    pub param_name: String,
    pub channel: OflChannel,
    pub is_fine: bool,
    pub fine_offset: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct ExpandedMode {
    pub slots: Vec<Option<ExpandedSlot>>,
    pub cell_order: Vec<String>,
    pub cell_groups: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Copy)]
enum PatternAtom {
    Digit,
    Any,
    Literal(char),
}

#[derive(Debug, Clone, Copy)]
enum PatternQuant {
    One,
    ZeroOrMore,
    OneOrMore,
    Optional,
}

fn atom_matches(atom: PatternAtom, ch: char) -> bool {
    match atom {
        PatternAtom::Digit => ch.is_ascii_digit(),
        PatternAtom::Any => true,
        PatternAtom::Literal(c) => ch == c,
    }
}

fn match_tokens(
    tokens: &[(PatternAtom, PatternQuant)],
    ti: usize,
    chars: &[char],
    ci: usize,
    anchored_end: bool,
) -> bool {
    if ti == tokens.len() {
        return !anchored_end || ci == chars.len();
    }
    let (atom, quant) = tokens[ti];
    match quant {
        PatternQuant::One => {
            ci < chars.len()
                && atom_matches(atom, chars[ci])
                && match_tokens(tokens, ti + 1, chars, ci + 1, anchored_end)
        }
        PatternQuant::Optional => {
            (ci < chars.len()
                && atom_matches(atom, chars[ci])
                && match_tokens(tokens, ti + 1, chars, ci + 1, anchored_end))
                || match_tokens(tokens, ti + 1, chars, ci, anchored_end)
        }
        PatternQuant::ZeroOrMore => {
            let mut end = ci;
            while end < chars.len() && atom_matches(atom, chars[end]) {
                end += 1;
            }
            for k in (ci..=end).rev() {
                if match_tokens(tokens, ti + 1, chars, k, anchored_end) {
                    return true;
                }
            }
            false
        }
        PatternQuant::OneOrMore => {
            if ci >= chars.len() || !atom_matches(atom, chars[ci]) {
                return false;
            }
            let mut end = ci + 1;
            while end < chars.len() && atom_matches(atom, chars[end]) {
                end += 1;
            }
            for k in (ci + 1..=end).rev() {
                if match_tokens(tokens, ti + 1, chars, k, anchored_end) {
                    return true;
                }
            }
            false
        }
    }
}

/// Lightweight regex/pattern matcher for OFL `pixelGroups` name constraints
/// (handles `^`, `$`, `\d`, `.`, `*`, `+`, `?`, `\\` escapes, and literals).
fn match_ofl_pattern(pattern: &str, text: &str) -> bool {
    let pchars: Vec<char> = pattern.chars().collect();
    let mut anchored_start = false;
    let mut anchored_end = false;
    let mut i = 0;

    if pchars.first() == Some(&'^') {
        anchored_start = true;
        i = 1;
    }

    let mut tokens = Vec::new();
    while i < pchars.len() {
        if pchars[i] == '$' && i + 1 == pchars.len() {
            anchored_end = true;
            break;
        }
        let atom = if pchars[i] == '\\' && i + 1 < pchars.len() {
            let next = pchars[i + 1];
            i += 2;
            match next {
                'd' => PatternAtom::Digit,
                c => PatternAtom::Literal(c),
            }
        } else {
            let c = pchars[i];
            i += 1;
            match c {
                '.' => PatternAtom::Any,
                other => PatternAtom::Literal(other),
            }
        };
        let quant = match pchars.get(i) {
            Some('*') => {
                i += 1;
                PatternQuant::ZeroOrMore
            }
            Some('+') => {
                i += 1;
                PatternQuant::OneOrMore
            }
            Some('?') => {
                i += 1;
                PatternQuant::Optional
            }
            _ => PatternQuant::One,
        };
        tokens.push((atom, quant));
    }

    let tchars: Vec<char> = text.chars().collect();
    if anchored_start {
        match_tokens(&tokens, 0, &tchars, 0, anchored_end)
    } else {
        (0..=tchars.len()).any(|start| match_tokens(&tokens, 0, &tchars, start, anchored_end))
    }
}

fn derive_template_param_name(tpl_name: &str, ch: &OflChannel) -> String {
    let stripped = tpl_name.replace("$pixelKey", "");
    let trimmed = stripped.trim();
    if !trimmed.is_empty() {
        return normalize_ofl_name(trimmed);
    }
    if let Some(color) = ch.capability.as_ref().and_then(|c| c.color.as_deref()) {
        return normalize_ofl_name(color);
    }
    if ch.is_intensity() {
        return "Dimmer".to_string();
    }
    if let Some(cap_type) = ch.channel_type() {
        return normalize_ofl_name(cap_type);
    }
    "Value".to_string()
}

fn push_unique(vec: &mut Vec<String>, seen: &mut HashSet<String>, key: String) {
    if seen.insert(key.clone()) {
        vec.push(key);
    }
}

impl OflProfile {
    pub fn load(path: &str) -> Option<Self> {
        let contents = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                log::error!("Failed to read profile '{}': {}", path, e);
                return None;
            }
        };
        match serde_json::from_str(&contents) {
            Ok(profile) => Some(profile),
            Err(e) => {
                log::error!("Failed to parse profile '{}': {}", path, e);
                None
            }
        }
    }

    pub fn expand_mode(&self, mode_index: usize) -> Option<ExpandedMode> {
        let mode = self.modes.get(mode_index)?;

        // 1. Extract matrix pixel keys (in Z -> Y -> X order) and pixelGroups.
        let mut raw_pixel_keys: Vec<String> = Vec::new();
        let mut seen_keys: HashSet<String> = HashSet::new();
        let mut raw_pixel_groups: HashMap<String, Vec<String>> = HashMap::new();

        if let Some(matrix) = &self.matrix {
            if let Some(grid) = &matrix.pixel_keys {
                for plane in grid {
                    for row in plane {
                        for cell in row {
                            if let Some(pk) = cell {
                                push_unique(&mut raw_pixel_keys, &mut seen_keys, pk.clone());
                            }
                        }
                    }
                }
            } else if let Some([nx, ny, nz]) = matrix.pixel_count {
                for z in 0..nz {
                    for y in 0..ny {
                        for x in 0..nx {
                            let pk = if ny == 1 && nz == 1 {
                                format!("Pixel {}", x + 1)
                            } else if nz == 1 {
                                format!("Pixel {} {}", x + 1, y + 1)
                            } else {
                                format!("Pixel {} {} {}", x + 1, y + 1, z + 1)
                            };
                            push_unique(&mut raw_pixel_keys, &mut seen_keys, pk);
                        }
                    }
                }
            }

            for (group_name, def) in &matrix.pixel_groups {
                let members = match def {
                    OflPixelGroup::All(_) => raw_pixel_keys.clone(),
                    OflPixelGroup::Keys(ks) => ks.clone(),
                    OflPixelGroup::Constraints(c) => raw_pixel_keys
                        .iter()
                        .filter(|k| {
                            c.name.is_empty() || c.name.iter().any(|pat| match_ofl_pattern(pat, k))
                        })
                        .cloned()
                        .collect(),
                };
                raw_pixel_groups.insert(group_name.clone(), members);
            }
        }

        let cell_order: Vec<String> = raw_pixel_keys
            .iter()
            .map(|k| normalize_ofl_name(k))
            .collect();
        let cell_groups: HashMap<String, Vec<String>> = raw_pixel_groups
            .iter()
            .map(|(g, ks)| {
                (
                    normalize_ofl_name(g),
                    ks.iter().map(|k| normalize_ofl_name(k)).collect(),
                )
            })
            .collect();

        // 2. Pass 1: expand mode channels into sequential DMX slots.
        let mut slots: Vec<Option<ExpandedSlot>> = Vec::new();
        // (fine_offset, cell_key, coarse_param_name, alias_index)
        let mut fine_links: Vec<(u16, Option<String>, String, usize)> = Vec::new();

        for ch_entry in &mode.channels {
            match ch_entry {
                None => {
                    slots.push(None);
                }
                Some(OflModeChannel::Name(ch_name)) => {
                    let offset = slots.len() as u16;
                    if let Some(ch_def) = self.available_channels.get(ch_name) {
                        slots.push(Some(ExpandedSlot {
                            offset,
                            display_name: ch_name.clone(),
                            cell_key: None,
                            param_name: normalize_ofl_name(ch_name),
                            channel: ch_def.clone(),
                            is_fine: false,
                            fine_offset: None,
                        }));
                    } else if let Some((coarse_name, coarse_def, alias_idx)) =
                        self.available_channels.iter().find_map(|(avail_name, ch_def)| {
                            ch_def
                                .fine_channel_aliases
                                .iter()
                                .position(|a| a == ch_name)
                                .map(|idx| (avail_name, ch_def, idx))
                        })
                    {
                        let param_name = normalize_ofl_name(coarse_name);
                        slots.push(Some(ExpandedSlot {
                            offset,
                            display_name: ch_name.clone(),
                            cell_key: None,
                            param_name: param_name.clone(),
                            channel: coarse_def.clone(),
                            is_fine: true,
                            fine_offset: None,
                        }));
                        fine_links.push((offset, None, param_name, alias_idx));
                    } else if let Some((raw_pk, tpl_name, tpl_ch, alias_idx)) =
                        self.match_template_by_name(ch_name, &raw_pixel_keys)
                    {
                        let cell_key = normalize_ofl_name(raw_pk);
                        let param_name = derive_template_param_name(tpl_name, tpl_ch);
                        let is_fine = alias_idx.is_some();
                        slots.push(Some(ExpandedSlot {
                            offset,
                            display_name: ch_name.clone(),
                            cell_key: Some(cell_key.clone()),
                            param_name: param_name.clone(),
                            channel: tpl_ch.clone(),
                            is_fine,
                            fine_offset: None,
                        }));
                        if let Some(idx) = alias_idx {
                            fine_links.push((offset, Some(cell_key), param_name, idx));
                        }
                    } else {
                        log::warn!(
                            "Unknown OFL channel '{}' in profile '{}' mode '{}'",
                            ch_name,
                            self.name,
                            mode.name
                        );
                        slots.push(None);
                    }
                }
                Some(OflModeChannel::MatrixInsert {
                    insert,
                    repeat_for,
                    channel_order,
                    template_channels,
                }) => {
                    if insert != "matrixChannels" {
                        log::warn!(
                            "Unsupported OFL mode insert '{}' in profile '{}' mode '{}'",
                            insert,
                            self.name,
                            mode.name
                        );
                        continue;
                    }

                    let repeat_keys = match repeat_for {
                        OflRepeatFor::Strategy(s) => {
                            if let Some(group_keys) = raw_pixel_groups.get(s) {
                                group_keys.clone()
                            } else {
                                if s != "eachPixelXYZ" {
                                    log::warn!(
                                        "OFL matrix repeatFor strategy '{}' in profile '{}'; defaulting to matrix pixel order",
                                        s,
                                        self.name
                                    );
                                }
                                raw_pixel_keys.clone()
                            }
                        }
                        OflRepeatFor::Keys(items) => {
                            let mut expanded = Vec::new();
                            for item in items {
                                if let Some(group_keys) = raw_pixel_groups.get(item) {
                                    expanded.extend(group_keys.iter().cloned());
                                } else {
                                    expanded.push(item.clone());
                                }
                            }
                            expanded
                        }
                    };

                    let mut emit_pair = |pk: &str, tpl_opt: &Option<String>| {
                        let Some(tpl_name) = tpl_opt else {
                            slots.push(None);
                            return;
                        };
                        let offset = slots.len() as u16;
                        if let Some(tpl_ch) = self.template_channels.get(tpl_name) {
                            let cell_key = normalize_ofl_name(pk);
                            let param_name = derive_template_param_name(tpl_name, tpl_ch);
                            slots.push(Some(ExpandedSlot {
                                offset,
                                display_name: tpl_name.replace("$pixelKey", pk),
                                cell_key: Some(cell_key),
                                param_name,
                                channel: tpl_ch.clone(),
                                is_fine: false,
                                fine_offset: None,
                            }));
                        } else if let Some((base_tpl_name, tpl_ch, alias_idx)) =
                            self.template_channels.iter().find_map(|(k, ch)| {
                                ch.fine_channel_aliases
                                    .iter()
                                    .position(|a| a == tpl_name)
                                    .map(|idx| (k, ch, idx))
                            })
                        {
                            let cell_key = normalize_ofl_name(pk);
                            let param_name = derive_template_param_name(base_tpl_name, tpl_ch);
                            slots.push(Some(ExpandedSlot {
                                offset,
                                display_name: tpl_name.replace("$pixelKey", pk),
                                cell_key: Some(cell_key.clone()),
                                param_name: param_name.clone(),
                                channel: tpl_ch.clone(),
                                is_fine: true,
                                fine_offset: None,
                            }));
                            fine_links.push((offset, Some(cell_key), param_name, alias_idx));
                        } else {
                            log::warn!(
                                "Unknown OFL templateChannel '{}' in profile '{}' mode '{}'",
                                tpl_name,
                                self.name,
                                mode.name
                            );
                            slots.push(None);
                        }
                    };

                    match channel_order {
                        OflChannelOrder::PerPixel => {
                            for pk in &repeat_keys {
                                for tpl_opt in template_channels {
                                    emit_pair(pk, tpl_opt);
                                }
                            }
                        }
                        OflChannelOrder::PerChannel => {
                            for tpl_opt in template_channels {
                                for pk in &repeat_keys {
                                    emit_pair(pk, tpl_opt);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Pass 2: link coarse slots to their 16-bit (alias index 0) fine offsets.
        let mut coarse_offsets: HashMap<(Option<String>, String), u16> = HashMap::new();
        for slot in slots.iter().flatten() {
            if !slot.is_fine {
                coarse_offsets.insert((slot.cell_key.clone(), slot.param_name.clone()), slot.offset);
            }
        }
        for (fine_offset, cell_key, param_name, alias_idx) in fine_links {
            if alias_idx == 0 {
                if let Some(&coarse_offset) = coarse_offsets.get(&(cell_key, param_name)) {
                    if let Some(Some(coarse_slot)) = slots.get_mut(coarse_offset as usize) {
                        coarse_slot.fine_offset = Some(fine_offset);
                    }
                }
            }
        }

        Some(ExpandedMode {
            slots,
            cell_order,
            cell_groups,
        })
    }

    fn match_template_by_name<'a>(
        &'a self,
        ch_name: &str,
        raw_pixel_keys: &'a [String],
    ) -> Option<(&'a str, &'a str, &'a OflChannel, Option<usize>)> {
        // Sort template keys descending by length so specific templates (e.g. "$pixelKey White")
        // win over bare "$pixelKey".
        let mut tpl_entries: Vec<(&String, &OflChannel)> = self.template_channels.iter().collect();
        tpl_entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(b.0)));

        for (tpl_name, tpl_ch) in tpl_entries {
            for pk in raw_pixel_keys {
                if tpl_name.replace("$pixelKey", pk) == ch_name {
                    return Some((pk.as_str(), tpl_name.as_str(), tpl_ch, None));
                }
                for (alias_idx, alias_tpl) in tpl_ch.fine_channel_aliases.iter().enumerate() {
                    if alias_tpl.replace("$pixelKey", pk) == ch_name {
                        return Some((pk.as_str(), tpl_name.as_str(), tpl_ch, Some(alias_idx)));
                    }
                }
            }
        }
        None
    }

    pub fn is_template_param_easeable(&self, param_name: &str) -> bool {
        self.template_channels.iter().any(|(tpl_name, ch)| {
            ch.is_easeable_type()
                && derive_template_param_name(tpl_name, ch).eq_ignore_ascii_case(param_name)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_all_profiles_including_ofl_stage_wash() {
        let stage = OflProfile::load("config/profiles/stage_wash_7x12w.json")
            .expect("stage_wash_7x12w.json should load cleanly");
        assert_eq!(stage.modes.len(), 2);
        assert_eq!(stage.modes[0].channels.len(), 10);
        assert_eq!(stage.modes[1].channels.len(), 15);
        assert!(stage.available_channels["Dimmer"].is_intensity());
        assert!(stage.available_channels["Red"].is_color());
        assert_eq!(stage.available_channels["Shutter"].capabilities.len(), 2);

        for path in [
            "config/profiles/generic_rgb.json",
            "config/profiles/generic_rgbw.json",
            "config/profiles/generic_rgbwauv.json",
            "config/profiles/generic_moving_head.json",
        ] {
            let p = OflProfile::load(path).unwrap_or_else(|| panic!("{} should load", path));
            assert!(p.available_channels["Red"].is_color(), "{} Red should be color", path);
        }

        let mh = OflProfile::load("config/profiles/generic_moving_head.json").unwrap();
        assert!(mh.available_channels["Dimmer"].is_intensity());
    }

    #[test]
    fn test_normalize_ofl_name_and_default_value() {
        assert_eq!(normalize_ofl_name("Warm White"), "Warm_White");
        assert_eq!(normalize_ofl_name("Beam 1"), "Beam_1");
        assert_eq!(normalize_ofl_name("Pan/Tilt Speed"), "Pan_Tilt_Speed");
        assert_eq!(normalize_ofl_name("Pan / Tilt"), "Pan_Tilt");
        assert_eq!(normalize_ofl_name("  Dimmer  "), "Dimmer");
        assert_eq!(normalize_ofl_name("P1"), "P1");

        assert_eq!(OflDefaultValue::Num(0.0).to_dmx_f32(), 0.0);
        assert_eq!(OflDefaultValue::Num(255.0).to_dmx_f32(), 255.0);
        assert_eq!(OflDefaultValue::Num(300.0).to_dmx_f32(), 255.0);
        assert_eq!(OflDefaultValue::Str("50%".into()).to_dmx_f32(), 127.5);
        assert_eq!(OflDefaultValue::Str("100%".into()).to_dmx_f32(), 255.0);
        assert_eq!(OflDefaultValue::Str("128".into()).to_dmx_f32(), 128.0);
    }

    #[test]
    fn test_expand_stage_wash_modes() {
        let stage = OflProfile::load("config/profiles/stage_wash_7x12w.json")
            .expect("stage_wash_7x12w.json should load cleanly");

        // Mode 0: 10-channel (no fine channels in mode; unused fineChannelAliases ignored)
        let m0 = stage.expand_mode(0).expect("mode 0 should expand");
        assert_eq!(m0.slots.len(), 10);
        assert!(m0.cell_order.is_empty());
        assert!(m0.cell_groups.is_empty());
        for slot in &m0.slots {
            let s = slot.as_ref().expect("10ch mode should have no null slots");
            assert!(!s.is_fine);
            assert_eq!(s.fine_offset, None);
        }
        let pan0 = m0.slots[0].as_ref().unwrap();
        let tilt0 = m0.slots[1].as_ref().unwrap();
        assert_eq!(pan0.param_name, "Pan");
        assert_eq!(
            pan0.channel.default_value.as_ref().map(|d| d.to_dmx_f32()),
            Some(127.5)
        );
        assert_eq!(tilt0.param_name, "Tilt");
        assert_eq!(
            tilt0.channel.default_value.as_ref().map(|d| d.to_dmx_f32()),
            Some(127.5)
        );

        // Mode 1: 15-channel (Pan -> Pan fine, Tilt -> Tilt fine, normalized Pan_Tilt_Speed)
        let m1 = stage.expand_mode(1).expect("mode 1 should expand");
        assert_eq!(m1.slots.len(), 15);

        let pan = m1.slots[0].as_ref().unwrap();
        assert_eq!(pan.offset, 0);
        assert_eq!(pan.param_name, "Pan");
        assert!(!pan.is_fine);
        assert_eq!(pan.fine_offset, Some(1));

        let pan_fine = m1.slots[1].as_ref().unwrap();
        assert_eq!(pan_fine.offset, 1);
        assert_eq!(pan_fine.param_name, "Pan");
        assert!(pan_fine.is_fine);
        assert_eq!(pan_fine.fine_offset, None);

        let tilt = m1.slots[2].as_ref().unwrap();
        assert_eq!(tilt.offset, 2);
        assert_eq!(tilt.param_name, "Tilt");
        assert!(!tilt.is_fine);
        assert_eq!(tilt.fine_offset, Some(3));

        let tilt_fine = m1.slots[3].as_ref().unwrap();
        assert_eq!(tilt_fine.offset, 3);
        assert!(tilt_fine.is_fine);

        let pts = m1.slots[4].as_ref().unwrap();
        assert_eq!(pts.display_name, "Pan/Tilt Speed");
        assert_eq!(pts.param_name, "Pan_Tilt_Speed");

        // Dimmer/Red/Green/Blue/White fine aliases are not in 15ch mode -> fine_offset stays None
        for idx in [6, 8, 9, 10, 11] {
            let s = m1.slots[idx].as_ref().unwrap();
            assert!(!s.is_fine);
            assert_eq!(s.fine_offset, None);
        }
    }

    #[test]
    fn test_expand_3in1_pixel_bar() {
        let bar = OflProfile::load("config/profiles/3in1_pixel_bar.json")
            .expect("3in1_pixel_bar.json should load cleanly");
        let exp = bar.expand_mode(0).expect("75-channel mode should expand");

        assert_eq!(exp.slots.len(), 75);
        assert!(exp.slots.iter().all(|s| s.is_some()));

        // Parent channels
        let s0 = exp.slots[0].as_ref().unwrap();
        assert_eq!(s0.offset, 0);
        assert_eq!(s0.cell_key, None);
        assert_eq!(s0.param_name, "Dimmer");
        assert!(s0.channel.is_intensity());

        let s1 = exp.slots[1].as_ref().unwrap();
        assert_eq!(s1.offset, 1);
        assert_eq!(s1.cell_key, None);
        assert_eq!(s1.param_name, "Strobe");

        // Direct template names: Beam 1..12 -> Warm_White
        for i in 0..12 {
            let s = exp.slots[2 + i].as_ref().unwrap();
            assert_eq!(s.offset as usize, 2 + i);
            assert_eq!(s.display_name, format!("Beam {}", i + 1));
            assert_eq!(s.cell_key.as_deref(), Some(format!("Beam_{}", i + 1).as_str()));
            assert_eq!(s.param_name, "Warm_White");
            assert!(s.channel.is_color());
            assert!(!s.is_fine);
        }

        // White LEDs: W1..W13 -> White
        for i in 0..13 {
            let s = exp.slots[14 + i].as_ref().unwrap();
            assert_eq!(s.offset as usize, 14 + i);
            assert_eq!(s.display_name, format!("W{} White", i + 1));
            assert_eq!(s.cell_key.as_deref(), Some(format!("W{}", i + 1).as_str()));
            assert_eq!(s.param_name, "White");
            assert!(s.channel.is_color());
        }

        // RGB pixels: P1..P16 in perPixel order (Red, Green, Blue)
        assert_eq!(exp.slots[27].as_ref().unwrap().cell_key.as_deref(), Some("P1"));
        assert_eq!(exp.slots[27].as_ref().unwrap().param_name, "Red");
        assert_eq!(exp.slots[28].as_ref().unwrap().cell_key.as_deref(), Some("P1"));
        assert_eq!(exp.slots[28].as_ref().unwrap().param_name, "Green");
        assert_eq!(exp.slots[29].as_ref().unwrap().cell_key.as_deref(), Some("P1"));
        assert_eq!(exp.slots[29].as_ref().unwrap().param_name, "Blue");
        assert_eq!(exp.slots[30].as_ref().unwrap().cell_key.as_deref(), Some("P2"));
        assert_eq!(exp.slots[30].as_ref().unwrap().param_name, "Red");
        assert_eq!(exp.slots[74].as_ref().unwrap().cell_key.as_deref(), Some("P16"));
        assert_eq!(exp.slots[74].as_ref().unwrap().param_name, "Blue");

        // Cell order & pixelGroups
        assert_eq!(exp.cell_order.len(), 41);
        assert_eq!(exp.cell_groups["Master"].len(), 41);
        assert_eq!(
            exp.cell_groups["Beams"],
            (1..=12).map(|i| format!("Beam_{}", i)).collect::<Vec<_>>()
        );
        assert_eq!(
            exp.cell_groups["RGB"],
            (1..=16).map(|i| format!("P{}", i)).collect::<Vec<_>>()
        );
        assert_eq!(
            exp.cell_groups["White"],
            (1..=13).map(|i| format!("W{}", i)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_expand_synthetic_null_reversed_fine_per_channel_and_generics() {
        let json = r#"{
            "name": "Synthetic Matrix",
            "matrix": {
                "pixelCount": [3, 1, 1],
                "pixelGroups": {
                    "FirstTwo": ["Pixel 1", "Pixel 2"]
                }
            },
            "availableChannels": {
                "Pan": {
                    "fineChannelAliases": ["Pan fine"],
                    "capability": { "type": "Pan" }
                }
            },
            "templateChannels": {
                "$pixelKey Red": {
                    "capability": { "type": "ColorIntensity", "color": "Red" }
                },
                "$pixelKey Blue": {
                    "capability": { "type": "ColorIntensity", "color": "Blue" }
                }
            },
            "modes": [
                {
                    "name": "TestMode",
                    "channels": [
                        "Pan fine",
                        null,
                        "Pan",
                        {
                            "insert": "matrixChannels",
                            "repeatFor": "eachPixelXYZ",
                            "channelOrder": "perChannel",
                            "templateChannels": ["$pixelKey Red", "$pixelKey Blue"]
                        },
                        {
                            "insert": "matrixChannels",
                            "repeatFor": ["FirstTwo"],
                            "channelOrder": "perPixel",
                            "templateChannels": ["$pixelKey Blue"]
                        }
                    ]
                }
            ]
        }"#;

        let profile: OflProfile = serde_json::from_str(json).expect("synthetic profile should parse");
        let exp = profile.expand_mode(0).expect("mode should expand");

        // 3 header slots (Pan fine, null, Pan) + 6 perChannel (3x Red + 3x Blue) + 2 FirstTwo Blue = 11
        assert_eq!(exp.slots.len(), 11);
        assert!(exp.slots[0].as_ref().unwrap().is_fine);
        assert!(exp.slots[1].is_none());
        let pan = exp.slots[2].as_ref().unwrap();
        assert!(!pan.is_fine);
        assert_eq!(pan.offset, 2);
        assert_eq!(pan.fine_offset, Some(0));

        // perChannel: slots 3,4,5 = Red for Pixel_1..3; 6,7,8 = Blue for Pixel_1..3
        assert_eq!(exp.slots[3].as_ref().unwrap().cell_key.as_deref(), Some("Pixel_1"));
        assert_eq!(exp.slots[3].as_ref().unwrap().param_name, "Red");
        assert_eq!(exp.slots[4].as_ref().unwrap().cell_key.as_deref(), Some("Pixel_2"));
        assert_eq!(exp.slots[4].as_ref().unwrap().param_name, "Red");
        assert_eq!(exp.slots[5].as_ref().unwrap().cell_key.as_deref(), Some("Pixel_3"));
        assert_eq!(exp.slots[5].as_ref().unwrap().param_name, "Red");
        assert_eq!(exp.slots[6].as_ref().unwrap().cell_key.as_deref(), Some("Pixel_1"));
        assert_eq!(exp.slots[6].as_ref().unwrap().param_name, "Blue");

        // FirstTwo group expansion: slots 9,10 = Pixel_1 Blue, Pixel_2 Blue
        assert_eq!(exp.slots[9].as_ref().unwrap().cell_key.as_deref(), Some("Pixel_1"));
        assert_eq!(exp.slots[9].as_ref().unwrap().param_name, "Blue");
        assert_eq!(exp.slots[10].as_ref().unwrap().cell_key.as_deref(), Some("Pixel_2"));
        assert_eq!(exp.slots[10].as_ref().unwrap().param_name, "Blue");

        // Generic profiles parity
        for (path, expected_slots) in [
            ("config/profiles/generic_rgb.json", 3usize),
            ("config/profiles/generic_rgbw.json", 4),
            ("config/profiles/generic_rgbwauv.json", 6),
            ("config/profiles/generic_moving_head.json", 6),
        ] {
            let p = OflProfile::load(path).unwrap();
            let e = p.expand_mode(0).unwrap();
            assert_eq!(e.slots.len(), expected_slots, "{}", path);
            assert!(e.slots.iter().all(|s| s.is_some()), "{}", path);
        }
    }
}

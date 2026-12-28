use serde::{Deserialize, Serialize, Serializer, Deserializer, de};

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelList(pub Vec<u16>);

pub(crate) fn flat_to_universe_channel(ch: u16) -> (u16, u16) {
    let zero = ch.saturating_sub(1);
    (zero / 512 + 1, zero % 512 + 1)
}

/// Parse a single channel endpoint (`371`, `1u371`, `3u217`, or RHS `16` inheriting `default_universe`).
/// Returns `(flat_1_based_channel, explicit_or_inherited_universe)`.
pub(crate) fn parse_channel_endpoint(
    s: &str,
    default_universe: Option<u16>,
    max_universes: Option<u16>,
) -> Result<(u16, Option<u16>), String> {
    let lower = s.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err(format!("Invalid channel: {}", s));
    }
    if let Some((u_str, ch_str)) = lower.split_once('u') {
        if ch_str.contains('u') {
            return Err(format!("Invalid channel: {}", s));
        }
        let u = u_str
            .parse::<u32>()
            .map_err(|_| format!("Invalid channel: {}", s))?;
        let ch = ch_str
            .parse::<u32>()
            .map_err(|_| format!("Invalid channel: {}", s))?;
        if u == 0 || ch == 0 || ch > 512 {
            return Err(format!("Invalid channel: {}", s));
        }
        if let Some(max_u) = max_universes {
            if u > max_u as u32 {
                return Err(format!("Invalid channel: {}", s));
            }
        }
        let flat = (u - 1) * 512 + ch;
        let flat_u16 = u16::try_from(flat).map_err(|_| format!("Invalid channel: {}", s))?;
        Ok((flat_u16, Some(u as u16)))
    } else {
        let n = lower
            .parse::<u32>()
            .map_err(|_| format!("Invalid channel: {}", s))?;
        if let Some(u) = default_universe {
            if n == 0 || n > 512 {
                return Err(format!("Invalid channel: {}", s));
            }
            let flat = (u as u32 - 1) * 512 + n;
            let flat_u16 = u16::try_from(flat).map_err(|_| format!("Invalid channel: {}", s))?;
            Ok((flat_u16, Some(u)))
        } else {
            let max_flat = max_universes
                .map(|u| (u as u32) * 512)
                .unwrap_or(u16::MAX as u32);
            if n == 0 || n > max_flat {
                return Err(format!("Invalid channel: {}", s));
            }
            let flat_u16 = u16::try_from(n).map_err(|_| format!("Invalid channel: {}", s))?;
            Ok((flat_u16, None))
        }
    }
}

fn format_channel_run(start: u16, end: u16) -> String {
    let (u, ch_start) = flat_to_universe_channel(start);
    let (_, ch_end) = flat_to_universe_channel(end);
    if u == 1 {
        if start == end {
            format!("{}", ch_start)
        } else {
            format!("{}..{}", ch_start, ch_end)
        }
    } else if start == end {
        format!("{}u{}", u, ch_start)
    } else {
        format!("{}u{}..{}", u, ch_start, ch_end)
    }
}

impl ChannelList {
    pub fn format_cli(&self) -> String {
        if self.0.is_empty() {
            return String::new();
        }

        let mut sorted = self.0.clone();
        sorted.sort_unstable();
        sorted.dedup();

        let mut parts = Vec::new();
        let mut start = sorted[0];
        let mut end = start;

        for &ch in sorted.iter().skip(1) {
            if ch == end + 1 && flat_to_universe_channel(ch).0 == flat_to_universe_channel(end).0 {
                end = ch;
            } else {
                parts.push(format_channel_run(start, end));
                start = ch;
                end = ch;
            }
        }
        parts.push(format_channel_run(start, end));
        parts.join(",")
    }
}

impl Serialize for ChannelList {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.format_cli())
    }
}

impl<'de> Deserialize<'de> for ChannelList {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let mut channels = Vec::new();
        if s.trim().is_empty() {
            return Ok(ChannelList(channels));
        }

        for part in s.split(',') {
            let part = part.trim();
            if part.contains("..") {
                let range: Vec<&str> = part.split("..").collect();
                if range.len() == 2 {
                    let (start, lhs_u) = parse_channel_endpoint(range[0], None, None)
                        .map_err(de::Error::custom)?;
                    let (end, _) = parse_channel_endpoint(range[1], lhs_u, None)
                        .map_err(de::Error::custom)?;
                    if start > end {
                        return Err(de::Error::custom("Invalid range format"));
                    }
                    for ch in start..=end {
                        channels.push(ch);
                    }
                } else {
                    return Err(de::Error::custom("Invalid range format"));
                }
            } else {
                let (ch, _) = parse_channel_endpoint(part, None, None)
                    .map_err(de::Error::custom)?;
                channels.push(ch);
            }
        }

        channels.sort_unstable();
        channels.dedup();

        Ok(ChannelList(channels))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GroupExclusion {
    Fixture(String),
    Group(String),
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GroupSelector {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub offset: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<GroupExclusion>,
}

impl GroupSelector {
    pub fn simple(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            step: None,
            offset: 0,
            exclude: Vec::new(),
        }
    }

    pub fn with_step(id: impl Into<String>, step: usize, offset: usize) -> Self {
        if step <= 1 && offset == 0 {
            Self::simple(id)
        } else {
            Self {
                id: id.into(),
                step: Some(step.max(1)),
                offset,
                exclude: Vec::new(),
            }
        }
    }

    pub fn format_cli(&self) -> String {
        let mut s = format_group_id(&self.id);
        if let Some(step) = self.step {
            if self.offset > 0 {
                s.push_str(&format!("*{}+{}", step, self.offset));
            } else {
                s.push_str(&format!("*{}", step));
            }
        }
        let mut i = 0;
        while i < self.exclude.len() {
            match &self.exclude[i] {
                GroupExclusion::Group(g) => {
                    s.push_str(&format!("-{}", format_group_id(g)));
                    i += 1;
                }
                GroupExclusion::Fixture(f) => {
                    if let Some((prefix, start)) = parse_compactable_fixture(f) {
                        let mut end = start;
                        let mut j = i + 1;
                        while j < self.exclude.len() {
                            if let GroupExclusion::Fixture(nf) = &self.exclude[j] {
                                if let Some((next_prefix, next)) = parse_compactable_fixture(nf) {
                                    if next_prefix == prefix && next == end + 1 {
                                        end = next;
                                        j += 1;
                                        continue;
                                    }
                                }
                            }
                            break;
                        }
                        if j - i >= 3 {
                            s.push_str(&format!("-f{}{}..{}", prefix, start, end));
                        } else {
                            for ex in &self.exclude[i..j] {
                                if let GroupExclusion::Fixture(fk) = ex {
                                    s.push_str(&format!("-f{}", fk));
                                }
                            }
                        }
                        i = j;
                    } else {
                        s.push_str(&format!("-f{}", f));
                        i += 1;
                    }
                }
            }
        }
        s
    }

    pub fn normalized_key(&self) -> GroupSelector {
        GroupSelector {
            id: self.id.to_lowercase(),
            step: self.step,
            offset: self.offset,
            exclude: self
                .exclude
                .iter()
                .map(|ex| match ex {
                    GroupExclusion::Fixture(f) => GroupExclusion::Fixture(f.to_lowercase()),
                    GroupExclusion::Group(g) => GroupExclusion::Group(g.to_lowercase()),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Target {
    Channels(ChannelList),
    Fixtures(Vec<String>),
    Groups(Vec<GroupSelector>),
    Parameters(Vec<String>),
    Mixed(Vec<Target>),
    WithParameters(Box<Target>, Vec<String>),
}

fn parse_compactable_fixture(s: &str) -> Option<(&str, u16)> {
    if let Some(dot_idx) = s.rfind('.') {
        if dot_idx == 0 {
            return None;
        }
        let cell_part = &s[dot_idx + 1..];
        let digit_rel = cell_part
            .rfind(|c: char| !c.is_ascii_digit())
            .map(|i| i + 1)
            .unwrap_or(0);
        if digit_rel == 0 || digit_rel >= cell_part.len() {
            return None;
        }
        let num_str = &cell_part[digit_rel..];
        if num_str.len() > 1 && num_str.starts_with('0') {
            return None;
        }
        let num = num_str.parse::<u16>().ok()?;
        let abs_split = dot_idx + 1 + digit_rel;
        return Some((&s[..abs_split], num));
    }

    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse::<u16>().ok().map(|n| ("", n))
}

fn format_fixture_id(s: &str) -> String {
    format!("f{}", s)
}

fn format_group_id(g: &str) -> String {
    if g.eq_ignore_ascii_case("gAll") || g.eq_ignore_ascii_case("all") {
        "gAll".to_string()
    } else {
        format!("g{}", g)
    }
}

fn format_fixture_list(fxs: &[String]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < fxs.len() {
        if let Some((prefix, start)) = parse_compactable_fixture(&fxs[i]) {
            let mut end = start;
            let mut j = i + 1;
            while j < fxs.len() {
                if let Some((next_prefix, next)) = parse_compactable_fixture(&fxs[j]) {
                    if next_prefix == prefix && next == end + 1 {
                        end = next;
                        j += 1;
                        continue;
                    }
                }
                break;
            }
            let len = j - i;
            if len >= 3 {
                parts.push(format!("f{}{}..{}", prefix, start, end));
            } else {
                for item in &fxs[i..j] {
                    parts.push(format_fixture_id(item));
                }
            }
            i = j;
        } else {
            parts.push(format_fixture_id(&fxs[i]));
            i += 1;
        }
    }
    parts.join(",")
}

fn parse_compactable_group_id(sel: &GroupSelector) -> Option<u16> {
    if sel.step.is_some() || sel.offset != 0 || !sel.exclude.is_empty() {
        return None;
    }
    if sel.id.is_empty() || !sel.id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if sel.id.len() > 1 && sel.id.starts_with('0') {
        return None;
    }
    sel.id.parse::<u16>().ok().filter(|&n| n > 0)
}

fn format_group_list(gs: &[GroupSelector]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < gs.len() {
        if let Some(start) = parse_compactable_group_id(&gs[i]) {
            let mut end = start;
            let mut j = i + 1;
            while j < gs.len() {
                if let Some(next) = parse_compactable_group_id(&gs[j]) {
                    if next == end + 1 {
                        end = next;
                        j += 1;
                        continue;
                    }
                }
                break;
            }
            if j - i >= 3 {
                parts.push(format!("g{}..{}", start, end));
            } else {
                for sel in &gs[i..j] {
                    parts.push(sel.format_cli());
                }
            }
            i = j;
        } else {
            parts.push(gs[i].format_cli());
            i += 1;
        }
    }
    parts.join(",")
}

impl Target {
    pub fn format_cli(&self) -> String {
        match self {
            Target::Channels(chs) => chs.format_cli(),
            Target::Fixtures(fxs) => format_fixture_list(fxs),
            Target::Groups(gs) => format_group_list(gs),
            Target::Parameters(ps) => ps.join(","),
            Target::Mixed(items) => items
                .iter()
                .map(Target::format_cli)
                .collect::<Vec<_>>()
                .join(","),
            Target::WithParameters(inner, ps) => {
                format!("{}.{}", inner.format_cli(), ps.join("."))
            }
        }
    }

    /// format target for web UI (no spaces)
    pub fn format_web(&self) -> String {
        match self {
            Target::Channels(chs) => chs.format_cli(),
            Target::Fixtures(fxs) => fxs.iter().map(|f| format_fixture_id(f)).collect::<Vec<_>>().join(","),
            Target::Groups(gs) => gs.iter().map(GroupSelector::format_cli).collect::<Vec<_>>().join(","),
            Target::Parameters(ps) => ps.join(","),
            Target::Mixed(items) => items
                .iter()
                .map(Target::format_web)
                .collect::<Vec<_>>()
                .join(","),
            Target::WithParameters(inner, ps) => {
                format!("{}.{}", inner.format_web(), ps.join("."))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_target_format_cli_compacts_fixture_ranges() {
        assert_eq!(
            Target::Fixtures(vec!["1".into()]).format_cli(),
            "f1"
        );
        assert_eq!(
            Target::Fixtures(vec!["1".into(), "2".into()]).format_cli(),
            "f1,f2"
        );
        assert_eq!(
            Target::Fixtures(vec!["1".into(), "2".into(), "3".into()]).format_cli(),
            "f1..3"
        );
        let f32_vec: Vec<String> = (1..=32).map(|i| i.to_string()).collect();
        assert_eq!(Target::Fixtures(f32_vec).format_cli(), "f1..32");

        let mut split_vec: Vec<String> = (1..=13).map(|i| i.to_string()).collect();
        split_vec.extend((15..=100).map(|i| i.to_string()));
        assert_eq!(Target::Fixtures(split_vec).format_cli(), "f1..13,f15..100");

        // Preserve descending order without sorting
        assert_eq!(
            Target::Fixtures(vec!["4".into(), "3".into(), "2".into()]).format_cli(),
            "f4,f3,f2"
        );

        // Mixed numeric + named fixtures
        assert_eq!(
            Target::Fixtures(vec![
                "1".into(),
                "2".into(),
                "3".into(),
                "Spot1".into(),
                "5".into(),
                "6".into(),
                "7".into(),
            ])
            .format_cli(),
            "f1..3,fSpot1,f5..7"
        );

        // Mixed & WithParameters
        let mixed = Target::Mixed(vec![
            Target::Fixtures(vec!["5".into(), "6".into(), "7".into()]),
            Target::Groups(vec![
                GroupSelector::simple("1"),
                GroupSelector::simple("2"),
                GroupSelector::simple("gAll"),
            ]),
        ]);
        assert_eq!(mixed.format_cli(), "f5..7,g1,g2,gAll");

        // GroupSelector step + offset formatting
        assert_eq!(
            Target::Groups(vec![GroupSelector::with_step("1", 2, 0)]).format_cli(),
            "g1*2"
        );
        assert_eq!(
            Target::Groups(vec![GroupSelector::with_step("1", 2, 1)]).format_cli(),
            "g1*2+1"
        );
        assert_eq!(
            Target::Groups(vec![GroupSelector::with_step("gAll", 3, 0)]).format_cli(),
            "gAll*3"
        );
        assert_eq!(
            Target::WithParameters(
                Box::new(Target::Groups(vec![GroupSelector::with_step("1", 2, 1)])),
                vec!["Red".into()],
            )
            .format_cli(),
            "g1*2+1.Red"
        );

        // Group exclusions compaction
        let mut g_single = GroupSelector::simple("1");
        g_single.exclude = vec![GroupExclusion::Fixture("3".into())];
        assert_eq!(Target::Groups(vec![g_single]).format_cli(), "g1-f3");

        let mut g_step_ex = GroupSelector::with_step("1", 2, 0);
        g_step_ex.exclude = vec![GroupExclusion::Fixture("3".into())];
        assert_eq!(Target::Groups(vec![g_step_ex]).format_cli(), "g1*2-f3");

        let mut g_two = GroupSelector::simple("1");
        g_two.exclude = vec![
            GroupExclusion::Fixture("2".into()),
            GroupExclusion::Fixture("4".into()),
        ];
        assert_eq!(Target::Groups(vec![g_two]).format_cli(), "g1-f2-f4");

        let mut g_run = GroupSelector::simple("1");
        g_run.exclude = vec![
            GroupExclusion::Fixture("2".into()),
            GroupExclusion::Fixture("3".into()),
            GroupExclusion::Fixture("4".into()),
        ];
        assert_eq!(Target::Groups(vec![g_run]).format_cli(), "g1-f2..4");

        let mut g_all = GroupSelector::simple("gAll");
        g_all.exclude = vec![
            GroupExclusion::Fixture("13".into()),
            GroupExclusion::Fixture("14".into()),
            GroupExclusion::Fixture("15".into()),
            GroupExclusion::Fixture("201".into()),
        ];
        assert_eq!(Target::Groups(vec![g_all]).format_cli(), "gAll-f13..15-f201");

        let mut g_cells = GroupSelector::simple("1");
        g_cells.exclude = (1..=8)
            .map(|i| GroupExclusion::Fixture(format!("301.P{}", i)))
            .collect();
        assert_eq!(Target::Groups(vec![g_cells]).format_cli(), "g1-f301.P1..8");

        let mut g_mixed_ex = GroupSelector::simple("1");
        g_mixed_ex.exclude = vec![
            GroupExclusion::Fixture("2".into()),
            GroupExclusion::Fixture("3".into()),
            GroupExclusion::Fixture("4".into()),
            GroupExclusion::Group("2".into()),
            GroupExclusion::Fixture("5".into()),
            GroupExclusion::Fixture("6".into()),
            GroupExclusion::Fixture("7".into()),
        ];
        assert_eq!(
            Target::Groups(vec![g_mixed_ex]).format_cli(),
            "g1-f2..4-g2-f5..7"
        );

        let mut g_red = GroupSelector::simple("1");
        g_red.exclude = vec![GroupExclusion::Fixture("2".into())];
        assert_eq!(
            Target::WithParameters(
                Box::new(Target::Groups(vec![g_red])),
                vec!["Red".into()],
            )
            .format_cli(),
            "g1-f2.Red"
        );

        let with_params = Target::WithParameters(
            Box::new(Target::Fixtures(vec!["1".into(), "2".into(), "3".into()])),
            vec!["Red".into(), "Green".into()],
        );
        assert_eq!(with_params.format_cli(), "f1..3.Red.Green");
    }

    #[test]
    fn test_b036_format_cli_compacts_cell_ranges() {
        let p1_16: Vec<String> = (1..=16).map(|i| format!("1.P{}", i)).collect();
        assert_eq!(Target::Fixtures(p1_16).format_cli(), "f1.P1..16");

        assert_eq!(
            Target::Fixtures(vec!["1.P1".into(), "1.P2".into()]).format_cli(),
            "f1.P1,f1.P2"
        );

        let beams: Vec<String> = (1..=12).map(|i| format!("1.Beam_{}", i)).collect();
        assert_eq!(Target::Fixtures(beams).format_cli(), "f1.Beam_1..12");

        let mut split_cells: Vec<String> = vec!["1.P1".into(), "1.P2".into()];
        split_cells.extend((4..=16).map(|i| format!("1.P{}", i)));
        assert_eq!(
            Target::Fixtures(split_cells).format_cli(),
            "f1.P1,f1.P2,f1.P4..16"
        );

        assert_eq!(
            Target::Fixtures(vec![
                "1.P1".into(),
                "1.P2".into(),
                "1.P3".into(),
                "2.P4".into(),
            ])
            .format_cli(),
            "f1.P1..3,f2.P4"
        );

        assert_eq!(
            Target::Fixtures(vec!["1.RGB".into()]).format_cli(),
            "f1.RGB"
        );

        let with_red = Target::WithParameters(
            Box::new(Target::Fixtures(
                (1..=16).map(|i| format!("1.P{}", i)).collect(),
            )),
            vec!["Red".into()],
        );
        assert_eq!(with_red.format_cli(), "f1.P1..16.Red");
    }

    #[test]
    fn test_b084_channel_list_format_and_serde_roundtrip() {
        assert_eq!(ChannelList(vec![1]).format_cli(), "1");
        assert_eq!(ChannelList((1..=16).collect()).format_cli(), "1..16");
        assert_eq!(ChannelList(vec![1, 10, 19]).format_cli(), "1,10,19");
        assert_eq!(ChannelList(vec![371]).format_cli(), "371");

        // Universe 2-4 formatting
        assert_eq!(ChannelList(vec![1241]).format_cli(), "3u217");
        assert_eq!(ChannelList((513..=528).collect()).format_cli(), "2u1..16");
        assert_eq!(ChannelList(vec![2048]).format_cli(), "4u512");

        // Cross-universe boundary split
        assert_eq!(ChannelList((510..=514).collect()).format_cli(), "510..512,2u1..2");

        // Serde round-trip with shorthand & cross-universe tokens
        let deserialized: ChannelList =
            serde_json::from_str(r#""510..512,2u1..2,3u217,3u1..16""#).unwrap();
        let mut expected: Vec<u16> = (510..=514).collect();
        expected.extend(1025..=1040);
        expected.push(1241);
        assert_eq!(deserialized, ChannelList(expected));
        assert_eq!(
            serde_json::to_string(&deserialized).unwrap(),
            r#""510..512,2u1..2,3u1..16,3u217""#
        );

        let cross: ChannelList = serde_json::from_str(r#""1u500..2u10""#).unwrap();
        assert_eq!(cross, ChannelList((500..=522).collect()));
        assert_eq!(cross.format_cli(), "500..512,2u1..10");

        // Invalid range rejected
        assert!(serde_json::from_str::<ChannelList>(r#""3u10..5""#).is_err());
        assert!(serde_json::from_str::<ChannelList>(r#""0u1""#).is_err());
        assert!(serde_json::from_str::<ChannelList>(r#""2u513""#).is_err());
    }
}

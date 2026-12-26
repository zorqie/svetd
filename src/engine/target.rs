use serde::{Deserialize, Serialize, Serializer, Deserializer, de};

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelList(pub Vec<u16>);

impl ChannelList {
    pub fn format_cli(&self) -> String {
        let mut result = String::new();
        if self.0.is_empty() {
            return result;
        }

        let mut sorted = self.0.clone();
        sorted.sort_unstable();

        let mut start = sorted[0];
        let mut end = start;

        for &ch in sorted.iter().skip(1) {
            if ch == end + 1 {
                end = ch;
            } else {
                if start == end {
                    result.push_str(&format!("{},", start));
                } else {
                    result.push_str(&format!("{}..{},", start, end));
                }
                start = ch;
                end = ch;
            }
        }

        if start == end {
            result.push_str(&format!("{}", start));
        } else {
            result.push_str(&format!("{}..{}", start, end));
        }

        result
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
                    let start = range[0].parse::<u16>().map_err(de::Error::custom)?;
                    let end = range[1].parse::<u16>().map_err(de::Error::custom)?;
                    for ch in start..=end {
                        channels.push(ch);
                    }
                } else {
                    return Err(de::Error::custom("Invalid range format"));
                }
            } else {
                let ch = part.parse::<u16>().map_err(de::Error::custom)?;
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

impl Target {
    pub fn format_cli(&self) -> String {
        match self {
            Target::Channels(chs) => chs.format_cli(),
            Target::Fixtures(fxs) => format_fixture_list(fxs),
            Target::Groups(gs) => gs.iter().map(GroupSelector::format_cli).collect::<Vec<_>>().join(","),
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
}

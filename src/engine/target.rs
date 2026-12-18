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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Target {
    Channels(ChannelList),
    Fixtures(Vec<String>),
    Groups(Vec<String>),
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

    let rest = s.strip_prefix('F').or_else(|| s.strip_prefix('f'))?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if rest.len() > 1 && rest.starts_with('0') {
        return None;
    }
    rest.parse::<u16>().ok().map(|n| ("F", n))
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
                parts.push(format!("{}{}..{}", prefix, start, end));
            } else {
                for item in &fxs[i..j] {
                    parts.push(item.clone());
                }
            }
            i = j;
        } else {
            parts.push(fxs[i].clone());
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
            Target::Groups(gs) => gs.join(","),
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
            Target::Fixtures(fxs) => fxs.join(","),
            Target::Groups(gs) => gs.join(","),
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
            Target::Fixtures(vec!["F1".into()]).format_cli(),
            "F1"
        );
        assert_eq!(
            Target::Fixtures(vec!["F1".into(), "F2".into()]).format_cli(),
            "F1,F2"
        );
        assert_eq!(
            Target::Fixtures(vec!["F1".into(), "F2".into(), "F3".into()]).format_cli(),
            "F1..3"
        );
        let f32_vec: Vec<String> = (1..=32).map(|i| format!("F{}", i)).collect();
        assert_eq!(Target::Fixtures(f32_vec).format_cli(), "F1..32");

        let mut split_vec: Vec<String> = (1..=13).map(|i| format!("F{}", i)).collect();
        split_vec.extend((15..=100).map(|i| format!("F{}", i)));
        assert_eq!(Target::Fixtures(split_vec).format_cli(), "F1..13,F15..100");

        // Preserve descending order without sorting
        assert_eq!(
            Target::Fixtures(vec!["F4".into(), "F3".into(), "F2".into()]).format_cli(),
            "F4,F3,F2"
        );

        // Mixed numeric + named fixtures
        assert_eq!(
            Target::Fixtures(vec![
                "F1".into(),
                "F2".into(),
                "F3".into(),
                "Spot1".into(),
                "F5".into(),
                "F6".into(),
                "F7".into(),
            ])
            .format_cli(),
            "F1..3,Spot1,F5..7"
        );

        // Mixed & WithParameters
        let mixed = Target::Mixed(vec![
            Target::Fixtures(vec!["F5".into(), "F6".into(), "F7".into()]),
            Target::Groups(vec!["g1".into(), "g2".into()]),
        ]);
        assert_eq!(mixed.format_cli(), "F5..7,g1,g2");

        let with_params = Target::WithParameters(
            Box::new(Target::Fixtures(vec!["F1".into(), "F2".into(), "F3".into()])),
            vec!["Red".into(), "Green".into()],
        );
        assert_eq!(with_params.format_cli(), "F1..3.Red.Green");
    }

    #[test]
    fn test_b036_format_cli_compacts_cell_ranges() {
        let p1_16: Vec<String> = (1..=16).map(|i| format!("F1.P{}", i)).collect();
        assert_eq!(Target::Fixtures(p1_16).format_cli(), "F1.P1..16");

        assert_eq!(
            Target::Fixtures(vec!["F1.P1".into(), "F1.P2".into()]).format_cli(),
            "F1.P1,F1.P2"
        );

        let beams: Vec<String> = (1..=12).map(|i| format!("F1.Beam_{}", i)).collect();
        assert_eq!(Target::Fixtures(beams).format_cli(), "F1.Beam_1..12");

        let mut split_cells: Vec<String> = vec!["F1.P1".into(), "F1.P2".into()];
        split_cells.extend((4..=16).map(|i| format!("F1.P{}", i)));
        assert_eq!(
            Target::Fixtures(split_cells).format_cli(),
            "F1.P1,F1.P2,F1.P4..16"
        );

        assert_eq!(
            Target::Fixtures(vec![
                "F1.P1".into(),
                "F1.P2".into(),
                "F1.P3".into(),
                "F2.P4".into(),
            ])
            .format_cli(),
            "F1.P1..3,F2.P4"
        );

        assert_eq!(
            Target::Fixtures(vec!["F1.RGB".into()]).format_cli(),
            "F1.RGB"
        );

        let with_red = Target::WithParameters(
            Box::new(Target::Fixtures(
                (1..=16).map(|i| format!("F1.P{}", i)).collect(),
            )),
            vec!["Red".into()],
        );
        assert_eq!(with_red.format_cli(), "F1.P1..16.Red");
    }
}

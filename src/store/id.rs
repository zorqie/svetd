use serde::{Serialize, Serializer};
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// Compare entity IDs by dot-separated numeric segments, falling back to case-insensitive text.
pub fn cmp_numeric_id(a: &str, b: &str) -> Ordering {
    let mut parts_a = a.split('.');
    let mut parts_b = b.split('.');

    loop {
        match (parts_a.next(), parts_b.next()) {
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa
                        .to_ascii_lowercase()
                        .cmp(&sb.to_ascii_lowercase())
                        .then_with(|| sa.cmp(sb)),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => return a.cmp(b),
        }
    }
}

/// Strict positive integer ID without leading zeros (e.g. `"1"`, `"301"`).
pub fn is_valid_int_id(s: &str) -> bool {
    if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s.parse::<u64>().is_ok_and(|n| n > 0)
}

/// Valid cue ID: positive integer (`"1"`) or single-dot decimal of positive integers (`"10.1"`).
pub fn is_valid_cue_id(s: &str) -> bool {
    if let Some((whole, frac)) = s.split_once('.') {
        !frac.contains('.') && is_valid_int_id(whole) && is_valid_int_id(frac)
    } else {
        is_valid_int_id(s)
    }
}

/// Next whole-number numeric ID strictly greater than the highest integer prefix in `keys`.
pub fn next_numeric_id<'a>(keys: impl IntoIterator<Item = &'a str>) -> String {
    let max_id = keys
        .into_iter()
        .filter_map(|k| k.split('.').next()?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    (max_id + 1).to_string()
}

/// Validate a user-editable entity name: non-empty and must not start with an ASCII digit.
#[allow(dead_code)]
pub fn validate_entity_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Entity name cannot be empty".to_string());
    }
    if trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return Err(format!(
            "Entity name '{}' cannot start with a digit",
            trimmed
        ));
    }
    Ok(())
}

/// Case-insensitive name match accepting `_` in CLI queries for spaces in stored names.
pub fn matches_entity_name(stored_name: &str, query: &str) -> bool {
    stored_name.eq_ignore_ascii_case(query)
        || stored_name.replace(' ', "_").eq_ignore_ascii_case(query)
}

/// Serialize a `BTreeMap<String, V>` in `cmp_numeric_id` key order (e.g. `"1", "2", "10", "10.1"`).
pub fn serialize_numeric_sorted_map<V, S>(
    map: &BTreeMap<String, V>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    V: Serialize,
    S: Serializer,
{
    let mut entries: Vec<(&String, &V)> = map.iter().collect();
    entries.sort_by(|(ka, _), (kb, _)| cmp_numeric_id(ka, kb));
    serializer.collect_map(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b062_cmp_numeric_id_ordering() {
        let mut ids = vec![
            "beta", "10.10", "2", "101", "10.1", "All", "11", "1", "10", "10.2",
        ];
        ids.sort_by(|a, b| cmp_numeric_id(a, b));
        assert_eq!(
            ids,
            vec!["1", "2", "10", "10.1", "10.2", "10.10", "11", "101", "All", "beta"]
        );
    }

    #[test]
    fn test_b062_id_and_name_validation() {
        for good in ["1", "2", "301", "99999"] {
            assert!(is_valid_int_id(good), "expected valid int id: {}", good);
            assert!(is_valid_cue_id(good), "expected valid cue id: {}", good);
        }
        for bad_int in ["", "0", "01", "10.1", "F1", "abc", "-1"] {
            assert!(!is_valid_int_id(bad_int), "expected invalid int id: {}", bad_int);
        }

        for good_cue in ["10.1", "10.12", "1.2"] {
            assert!(is_valid_cue_id(good_cue), "expected valid cue id: {}", good_cue);
        }
        for bad_cue in ["", "0", "01", "10.0", "10.01", "10.", ".1", "10.1.2", "q1"] {
            assert!(!is_valid_cue_id(bad_cue), "expected invalid cue id: {}", bad_cue);
        }

        assert_eq!(next_numeric_id([]), "1");
        assert_eq!(next_numeric_id(["1", "2", "5"]), "6");
        assert_eq!(next_numeric_id(["1", "10.5", "3"]), "11");
        assert_eq!(next_numeric_id(["legacy", "other"]), "1");

        assert!(validate_entity_name("Par 1").is_ok());
        assert!(validate_entity_name("Simple red-green").is_ok());
        assert!(validate_entity_name("Left/Right").is_ok());
        assert!(validate_entity_name("").is_err());
        assert!(validate_entity_name("   ").is_err());
        assert!(validate_entity_name("1Par").is_err());
        assert!(validate_entity_name("42").is_err());

        assert!(matches_entity_name("Key Light", "key light"));
        assert!(matches_entity_name("Key Light", "Key_Light"));
        assert!(matches_entity_name("Simple red-green", "SIMPLE_RED-GREEN"));
        assert!(!matches_entity_name("Key Light", "KeyLight"));
    }

    #[test]
    fn test_b062_serialize_numeric_sorted_map() {
        #[derive(Serialize)]
        struct Wrapper {
            #[serde(serialize_with = "serialize_numeric_sorted_map")]
            items: BTreeMap<String, u32>,
        }

        let mut items = BTreeMap::new();
        for (k, v) in [
            ("10", 10),
            ("2", 2),
            ("1", 1),
            ("10.2", 102),
            ("10.1", 101),
            ("10.10", 110),
        ] {
            items.insert(k.to_string(), v);
        }
        let json = serde_json::to_string(&Wrapper { items }).unwrap();
        assert_eq!(
            json,
            r#"{"items":{"1":1,"2":2,"10":10,"10.1":101,"10.2":102,"10.10":110}}"#
        );
    }
}

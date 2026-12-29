use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutCategory {
    Fixtures,
    Groups,
    Cues,
    CueLists,
    Presets,
    Effects,
    Executors,
    Playbacks,
}

impl LayoutCategory {
    pub const ALL: [LayoutCategory; 8] = [
        LayoutCategory::Fixtures,
        LayoutCategory::Groups,
        LayoutCategory::Cues,
        LayoutCategory::CueLists,
        LayoutCategory::Presets,
        LayoutCategory::Effects,
        LayoutCategory::Executors,
        LayoutCategory::Playbacks,
    ];

    pub fn key(self) -> &'static str {
        match self {
            LayoutCategory::Fixtures => "fixtures",
            LayoutCategory::Groups => "groups",
            LayoutCategory::Cues => "cues",
            LayoutCategory::CueLists => "cuelists",
            LayoutCategory::Presets => "presets",
            LayoutCategory::Effects => "effects",
            LayoutCategory::Executors => "executors",
            LayoutCategory::Playbacks => "playbacks",
        }
    }

    pub fn filename(self) -> &'static str {
        match self {
            LayoutCategory::Fixtures => "fixtures.json",
            LayoutCategory::Groups => "groups.json",
            LayoutCategory::Cues => "cues.json",
            LayoutCategory::CueLists => "cuelists.json",
            LayoutCategory::Presets => "presets.json",
            LayoutCategory::Effects => "effects.json",
            LayoutCategory::Executors => "executors.json",
            LayoutCategory::Playbacks => "playbacks.json",
        }
    }

    pub fn from_filename(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        Self::ALL.into_iter().find(|c| c.filename() == lower)
    }
}

fn default_one() -> usize {
    1
}

fn is_one(v: &usize) -> bool {
    *v == 1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutItem {
    pub id: String,
    pub row: usize,
    pub col: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub row_span: usize,
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub col_span: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<LayoutCategory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutPage {
    pub name: String,
    pub rows: usize,
    pub cols: usize,
    #[serde(default)]
    pub items: Vec<LayoutItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryLayout {
    #[serde(default)]
    pub pages: Vec<LayoutPage>,
}

impl CategoryLayout {
    pub fn validate(&self, category: LayoutCategory) -> Result<(), String> {
        let cat_key = category.key();
        for (page_idx, page) in self.pages.iter().enumerate() {
            if page.rows == 0 || page.cols == 0 {
                return Err(format!(
                    "Layout '{}' page {} ('{}') must have rows >= 1 and cols >= 1 (got {}x{})",
                    cat_key,
                    page_idx + 1,
                    page.name,
                    page.rows,
                    page.cols
                ));
            }
            for (item_idx, item) in page.items.iter().enumerate() {
                if item.id.trim().is_empty() {
                    return Err(format!(
                        "Layout '{}' page {} ('{}') item {} has an empty id",
                        cat_key,
                        page_idx + 1,
                        page.name,
                        item_idx
                    ));
                }
                if item.row == 0 || item.col == 0 {
                    return Err(format!(
                        "Layout '{}' page {} ('{}') item '{}' must use 1-based row/col (got ({}, {}))",
                        cat_key,
                        page_idx + 1,
                        page.name,
                        item.id,
                        item.row,
                        item.col
                    ));
                }
                if item.row_span == 0 || item.col_span == 0 {
                    return Err(format!(
                        "Layout '{}' page {} ('{}') item '{}' must have row_span >= 1 and col_span >= 1 (got {}x{})",
                        cat_key,
                        page_idx + 1,
                        page.name,
                        item.id,
                        item.row_span,
                        item.col_span
                    ));
                }
                let end_row = item.row.checked_add(item.row_span - 1);
                let end_col = item.col.checked_add(item.col_span - 1);
                if end_row.map_or(true, |r| r > page.rows)
                    || end_col.map_or(true, |c| c > page.cols)
                {
                    return Err(format!(
                        "Layout '{}' page {} ('{}') item '{}' at ({}, {}) span {}x{} exceeds page bounds {}x{}",
                        cat_key,
                        page_idx + 1,
                        page.name,
                        item.id,
                        item.row,
                        item.col,
                        item.row_span,
                        item.col_span,
                        page.rows,
                        page.cols
                    ));
                }
                // Mixed-layout guard: only executors pages may mix entity kinds (reserved for G47).
                if category != LayoutCategory::Executors {
                    if let Some(k) = item.kind {
                        if k != category {
                            return Err(format!(
                                "Layout '{}' page {} ('{}') item '{}' has disallowed kind '{}' (mixed layouts are only allowed on 'executors')",
                                cat_key,
                                page_idx + 1,
                                page.name,
                                item.id,
                                k.key()
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn from_json_str(category: LayoutCategory, contents: &str) -> Result<Self, String> {
        let layout: CategoryLayout = serde_json::from_str(contents).map_err(|e| {
            format!("Failed to parse '{}' layout JSON: {}", category.filename(), e)
        })?;
        layout.validate(category)?;
        Ok(layout)
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize layout: {}", e))
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct LayoutStore {
    #[serde(default)]
    pub fixtures: Vec<LayoutPage>,
    #[serde(default)]
    pub groups: Vec<LayoutPage>,
    #[serde(default)]
    pub cues: Vec<LayoutPage>,
    #[serde(default)]
    pub cuelists: Vec<LayoutPage>,
    #[serde(default)]
    pub presets: Vec<LayoutPage>,
    #[serde(default)]
    pub effects: Vec<LayoutPage>,
    #[serde(default)]
    pub executors: Vec<LayoutPage>,
    #[serde(default)]
    pub playbacks: Vec<LayoutPage>,
}

impl LayoutStore {
    pub fn pages(&self, category: LayoutCategory) -> &[LayoutPage] {
        match category {
            LayoutCategory::Fixtures => &self.fixtures,
            LayoutCategory::Groups => &self.groups,
            LayoutCategory::Cues => &self.cues,
            LayoutCategory::CueLists => &self.cuelists,
            LayoutCategory::Presets => &self.presets,
            LayoutCategory::Effects => &self.effects,
            LayoutCategory::Executors => &self.executors,
            LayoutCategory::Playbacks => &self.playbacks,
        }
    }

    pub fn pages_mut(&mut self, category: LayoutCategory) -> &mut Vec<LayoutPage> {
        match category {
            LayoutCategory::Fixtures => &mut self.fixtures,
            LayoutCategory::Groups => &mut self.groups,
            LayoutCategory::Cues => &mut self.cues,
            LayoutCategory::CueLists => &mut self.cuelists,
            LayoutCategory::Presets => &mut self.presets,
            LayoutCategory::Effects => &mut self.effects,
            LayoutCategory::Executors => &mut self.executors,
            LayoutCategory::Playbacks => &mut self.playbacks,
        }
    }

    pub fn is_empty(&self) -> bool {
        LayoutCategory::ALL
            .into_iter()
            .all(|cat| self.pages(cat).is_empty())
    }

    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let mut store = Self::default();
        if !dir.exists() {
            return Ok(store);
        }
        for cat in LayoutCategory::ALL {
            let file_path = dir.join(cat.filename());
            let contents = match fs::read_to_string(&file_path) {
                Ok(s) => s,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(format!(
                        "Failed to read layout file '{}': {}",
                        file_path.display(),
                        e
                    ));
                }
            };
            let parsed = CategoryLayout::from_json_str(cat, &contents)?;
            *store.pages_mut(cat) = parsed.pages;
        }
        Ok(store)
    }

    pub fn load_from_dir_lenient(dir: &str) -> Self {
        let path = Path::new(dir);
        let mut store = Self::default();
        if !path.exists() {
            return store;
        }
        for cat in LayoutCategory::ALL {
            let file_path = path.join(cat.filename());
            let contents = match fs::read_to_string(&file_path) {
                Ok(s) => s,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => {
                    log::warn!("Could not read layout file '{}': {}", file_path.display(), e);
                    continue;
                }
            };
            match CategoryLayout::from_json_str(cat, &contents) {
                Ok(parsed) => {
                    *store.pages_mut(cat) = parsed.pages;
                }
                Err(e) => {
                    log::warn!("Skipping invalid layout file '{}': {}", file_path.display(), e);
                }
            }
        }
        store
    }

    /// 1-based lookup: `(category, page = 1, row = 1, col = 1)` -> matching `LayoutItem`.
    pub fn resolve_grid_item(
        &self,
        category: LayoutCategory,
        page: usize,
        row: usize,
        col: usize,
    ) -> Option<&LayoutItem> {
        let page_idx = page.checked_sub(1)?;
        if row == 0 || col == 0 {
            return None;
        }
        let pg = self.pages(category).get(page_idx)?;
        pg.items
            .iter()
            .find(|item| item.row == row && item.col == col)
    }

    /// 1-based lookup: `(page = 1, row = 1, col = 1)` -> matching item ID on `executors` page 0.
    #[cfg(test)]
    pub fn resolve_executor_grid_id(&self, page: usize, row: usize, col: usize) -> Option<String> {
        self.resolve_grid_item(LayoutCategory::Executors, page, row, col)
            .map(|item| item.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b057_load_config_show_layouts_dir() {
        let store = LayoutStore::load_from_dir(Path::new("config/show/layouts"))
            .expect("config/show/layouts should load cleanly");

        assert!(!store.fixtures.is_empty());
        assert!(!store.executors.is_empty());

        for pages in [
            &store.fixtures,
            &store.groups,
            &store.cues,
            &store.cuelists,
            &store.presets,
            &store.effects,
            &store.executors,
            &store.playbacks,
        ] {
            for page in pages {
                assert!(!page.name.trim().is_empty(), "layout page name must not be empty");
                assert!(page.rows >= 1, "layout page '{}' rows must be >= 1", page.name);
                assert!(page.cols >= 1, "layout page '{}' cols must be >= 1", page.name);
            }
        }
    }

    #[test]
    fn test_b057_validation_bounds_spans_and_mixed_guard() {
        // Invalid dimensions, empty id, 0-based coords, out-of-bounds, overflowing span
        for bad in [
            r#"{"pages":[{"name":"P","rows":0,"cols":4,"items":[]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":0,"items":[]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":" ","row":1,"col":1}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":0,"col":1}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":1,"col":0}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":5,"col":1}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":1,"col":5}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":1,"col":1,"row_span":0}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":1,"col":1,"col_span":0}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":4,"col":1,"row_span":2}]}]}"#,
            r#"{"pages":[{"name":"P","rows":4,"cols":4,"items":[{"id":"x1","row":1,"col":3,"col_span":3}]}]}"#,
        ] {
            assert!(
                CategoryLayout::from_json_str(LayoutCategory::Executors, bad).is_err(),
                "expected error for {}",
                bad
            );
        }

        // Mixed-layout guard: foreign kind rejected on non-executor categories
        let foreign_cue = r#"{"pages":[{"name":"G","rows":4,"cols":4,"items":[{"id":"q1","row":1,"col":1,"kind":"cues"}]}]}"#;
        for cat in LayoutCategory::ALL {
            if cat == LayoutCategory::Executors || cat == LayoutCategory::Cues {
                assert!(CategoryLayout::from_json_str(cat, foreign_cue).is_ok());
            } else {
                assert!(
                    CategoryLayout::from_json_str(cat, foreign_cue).is_err(),
                    "expected mixed-layout rejection for category '{}'",
                    cat.key()
                );
            }
        }

        // Same-category kind & omitted kind accepted on Groups
        let same_kind = r#"{"pages":[{"name":"G","rows":4,"cols":4,"items":[{"id":"g1","row":1,"col":1,"kind":"groups"},{"id":"g2","row":1,"col":2}]}]}"#;
        assert!(CategoryLayout::from_json_str(LayoutCategory::Groups, same_kind).is_ok());

        // Cross-category playbacks allowed on Executors
        let exec_mixed = r#"{"pages":[{"name":"E","rows":6,"cols":8,"items":[{"id":"PB1","row":1,"col":1,"row_span":2,"kind":"playbacks"},{"id":"x1","row":1,"col":2,"color":"red","label":"Test"}]}]}"#;
        let parsed = CategoryLayout::from_json_str(LayoutCategory::Executors, exec_mixed).unwrap();
        assert_eq!(parsed.pages[0].items[0].row_span, 2);
        assert_eq!(parsed.pages[0].items[0].col_span, 1);
        assert_eq!(parsed.pages[0].items[1].row_span, 1);
        assert_eq!(parsed.pages[0].items[1].col_span, 1);

        // row_span / col_span skipped when equal to 1, emitted when > 1
        let json_val = serde_json::to_value(&parsed).unwrap();
        let i0 = &json_val["pages"][0]["items"][0];
        let i1 = &json_val["pages"][0]["items"][1];
        assert_eq!(i0["row_span"], 2);
        assert!(i0.get("col_span").is_none());
        assert!(i1.get("row_span").is_none());
        assert!(i1.get("col_span").is_none());
        assert_eq!(i1["color"], "red");
        assert_eq!(i1["label"], "Test");
    }

    #[test]
    fn test_b057_resolve_executor_grid_id() {
        let store = LayoutStore::load_from_dir(Path::new("config/show/layouts")).unwrap();
        assert_eq!(store.resolve_executor_grid_id(1, 1, 1), Some("1".into()));
        assert_eq!(store.resolve_executor_grid_id(1, 1, 2), Some("2".into()));
        assert_eq!(store.resolve_executor_grid_id(1, 2, 1), Some("3".into()));
        assert_eq!(store.resolve_executor_grid_id(1, 2, 2), Some("4".into()));
        assert_eq!(store.resolve_executor_grid_id(1, 3, 3), None);
        assert_eq!(store.resolve_executor_grid_id(0, 1, 1), None);
        assert_eq!(store.resolve_executor_grid_id(1, 0, 1), None);
        assert_eq!(store.resolve_executor_grid_id(2, 1, 1), None);

        assert_eq!(
            store
                .resolve_grid_item(LayoutCategory::Executors, 1, 1, 2)
                .map(|i| i.id.as_str()),
            Some("2")
        );
        assert!(
            store
                .resolve_grid_item(LayoutCategory::Fixtures, 1, 1, 1)
                .is_some()
        );
        assert!(
            store
                .resolve_grid_item(LayoutCategory::Playbacks, 1, 1, 1)
                .is_none()
        );
    }
}

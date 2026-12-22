use crate::param::executor::{Executor, ExecutorPage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;

fn default_8() -> usize {
    8
}

// Internal helper structs used only for serializing/deserializing the file format
#[derive(Deserialize, Serialize)]
struct RawPage {
    #[serde(rename = "cols", default = "default_8")]
    cols: usize,
    #[serde(rename = "rows", default = "default_8")]
    rows: usize,
    grid: Vec<Vec<String>>,
}

#[derive(Deserialize, Serialize)]
struct RawStore {
    executors: HashMap<String, Executor>,
    pages: Vec<RawPage>,
}

#[derive(Debug, Clone)]
pub struct ExecutorStore {
    pub executors: HashMap<String, Executor>,
    pub pages: Vec<ExecutorPage>,
    pub page_ids: Vec<Vec<Vec<String>>>,
}

impl ExecutorStore {
    pub fn new() -> Self {
        Self {
            executors: HashMap::new(),
            pages: Vec::new(),
            page_ids: Vec::new(),
        }
    }

    pub fn parse_exec_target(target: &str) -> Option<(usize, usize, usize)> {
        // log::debug!("parse_exec_target: {}", target);
        let rest = target.strip_prefix("Exec ")?;
        let mut parts = rest.split('.');
        let page = parts.next()?.parse::<usize>().ok()?;
        let row = parts.next()?.parse::<usize>().ok()?;
        let col = parts.next()?.parse::<usize>().ok()?;
        if parts.next().is_some() || page == 0 || row == 0 || col == 0 {
            return None;
        }
        Some((page, row, col))
    }

    /// 1-based lookup: `(page = 1, row = 1, col = 1)` -> `pages[0].grid[0][0]`.
    pub fn resolve_grid_id(&self, page: usize, row: usize, col: usize) -> Option<String> {
        if page == 0 || row == 0 || col == 0 {
            return None;
        }
        let p = page - 1;
        let r = row - 1;
        let c = col - 1;
        if let Some(id) = self
            .page_ids
            .get(p)
            .and_then(|rows| rows.get(r))
            .and_then(|cols| cols.get(c))
        {
            if !id.is_empty() && self.executors.contains_key(id) {
                return Some(id.clone());
            }
        }
        let exec = self
            .pages
            .get(p)
            .and_then(|pg| pg.grid.get(r))
            .and_then(|cols| cols.get(c))?;
        let id = find_executor_id(&self.executors, exec);
        if id.is_empty() {
            None
        } else {
            Some(id)
        }
    }

    pub fn from_json_str(contents: &str) -> Result<Self, String> {
        let raw = serde_json::from_str::<RawStore>(contents)
            .map_err(|e| format!("Failed to parse executors JSON: {}", e))?;
        let mut pages = Vec::new();
        let mut page_ids = Vec::new();
        for lp in &raw.pages {
            let mut grid = Vec::new();
            for row in &lp.grid {
                let mut grid_row = Vec::new();
                for id in row {
                    if let Some(exec) = raw.executors.get(id) {
                        grid_row.push(exec.clone());
                    } else {
                        grid_row.push(Executor {
                            name: String::new(),
                            exec_type: crate::param::executor::ExecutorType::Button,
                            on_cmd: None,
                            off_cmd: None,
                            ease_in: None,
                            ease_out: None,
                            priority: 0,
                        });
                    }
                }
                grid.push(grid_row);
            }
            pages.push(ExecutorPage {
                grid,
                grid_cols: lp.cols,
                grid_rows: lp.rows,
            });
            page_ids.push(lp.grid.clone());
        }
        Ok(Self {
            executors: raw.executors,
            pages,
            page_ids,
        })
    }

    pub fn to_json_string(&self) -> Result<String, String> {
        let mut raw_pages = Vec::new();
        for p in &self.pages {
            let mut raw_grid = Vec::new();
            for row in &p.grid {
                let mut raw_row = Vec::new();
                for exec in row {
                    let id = find_executor_id(&self.executors, exec);
                    raw_row.push(id);
                }
                raw_grid.push(raw_row);
            }
            raw_pages.push(RawPage {
                cols: p.grid_cols,
                rows: p.grid_rows,
                grid: raw_grid,
            });
        }
        let raw = RawStore {
            executors: self.executors.clone(),
            pages: raw_pages,
        };
        serde_json::to_string_pretty(&raw)
            .map_err(|e| format!("Failed to serialize executors store: {}", e))
    }

    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(store) = Self::from_json_str(&contents) {
                return store;
            } else {
                log::warn!("Could not parse executors file: {}", path);
            }
        }
        Self::new()
    }

    pub fn save_to_file(&self, path: &str) {
        if let Ok(json) = self.to_json_string() {
            let _ = fs::write(path, json);
        }
    }
}

// Find matching executor ID by value comparison
fn find_executor_id(executors: &HashMap<String, Executor>, target: &Executor) -> String {
    if target.name.is_empty() && target.on_cmd.is_none() && target.off_cmd.is_none() {
        return String::new();
    }
    for (id, exec) in executors {
        if exec == target {
            return id.clone();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_default_executors() {
        let store = ExecutorStore::load_from_file("config/show/executors.json");
        assert!(!store.executors.is_empty());

        let x1 = store.executors.get("x1").unwrap();
        assert!(!x1.name.is_empty());
        assert!(x1.on_cmd.is_some());

        let x2 = store.executors.get("x2").unwrap();
        assert!(!x2.name.is_empty());
        assert!(x2.on_cmd.is_some());

        assert!(!store.pages.is_empty());
        assert!(store.pages[0].grid_cols > 0);
        assert!(store.pages[0].grid_rows > 0);

        // The grid hydrates matching executor objects in row/column order
        assert!(!store.pages[0].grid.is_empty());
        assert_eq!(store.pages[0].grid[0][0], *x1);
        assert_eq!(store.pages[0].grid[0][1], *x2);

        // 1-based grid resolution & target parsing
        assert_eq!(ExecutorStore::parse_exec_target("Exec 1.1.1"), Some((1, 1, 1)));
        assert_eq!(ExecutorStore::parse_exec_target("Exec 0.0.0"), None);
        assert_eq!(ExecutorStore::parse_exec_target("PB1"), None);
        assert_eq!(store.resolve_grid_id(1, 1, 1), Some("x1".to_string()));
        assert_eq!(store.resolve_grid_id(1, 1, 2), Some("x2".to_string()));
        assert_eq!(store.resolve_grid_id(0, 0, 0), None);

        // Legacy fade_in/fade_out deserialize aliases + ease_in/ease_out serialization
        let legacy: Executor = serde_json::from_str(
            r#"{"name":"Legacy","exec_type":"Toggle","on_cmd":"go q1","off_cmd":null,"fade_in":"1s","fade_out":"2s","priority":60}"#,
        )
        .unwrap();
        assert_eq!(legacy.ease_in, Some(crate::engine::fx::EffectDuration::seconds(1.0)));
        assert_eq!(legacy.ease_out, Some(crate::engine::fx::EffectDuration::seconds(2.0)));
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert_eq!(serialized["ease_in"], "1s");
        assert_eq!(serialized["ease_out"], "2s");
        assert!(serialized.get("fade_in").is_none());
        assert!(serialized.get("fade_out").is_none());
    }
}

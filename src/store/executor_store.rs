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
}

impl ExecutorStore {
    pub fn new() -> Self {
        Self {
            executors: HashMap::new(),
            pages: Vec::new(),
        }
    }

    pub fn load_from_file(path: &str) -> Self {
        if let Ok(contents) = fs::read_to_string(path) {
            if let Ok(raw) = serde_json::from_str::<RawStore>(&contents) {
                let mut pages = Vec::new();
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
                                    fade_in: None,
                                    fade_out: None,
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
                }
                return Self {
                    executors: raw.executors,
                    pages,
                };
            } else {
                log::warn!("Could not parse executors file: {}", path);
            }
        }
        Self::new()
    }

    pub fn save_to_file(&self, path: &str) {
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
        if let Ok(json) = serde_json::to_string_pretty(&raw) {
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
        let store = ExecutorStore::load_from_file("config/executors.json");
        assert_eq!(store.executors.len(), 2);
        
        let x1 = store.executors.get("x1").unwrap();
        assert_eq!(x1.name, "Exec 1");
        assert_eq!(x1.on_cmd, Some("go q1".to_string()));
        
        let x2 = store.executors.get("x2").unwrap();
        assert_eq!(x2.name, "Exec 2");
        assert_eq!(x2.on_cmd, Some("f1..10@full".to_string()));

        assert_eq!(store.pages.len(), 1);
        assert_eq!(store.pages[0].grid_cols, 8);
        assert_eq!(store.pages[0].grid_rows, 8);
        
        // The grid has 1 row containing the two loaded executors
        assert_eq!(store.pages[0].grid.len(), 1);
        assert_eq!(store.pages[0].grid[0][0].name, "Exec 1");
        assert_eq!(store.pages[0].grid[0][1].name, "Exec 2");
    }
}

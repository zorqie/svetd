use serde::{Deserialize, Serialize};
use crate::engine::fx::EffectDuration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ExecutorType {
    // Fader,
    Button,
    Toggle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Executor {
    pub name: String,
    pub exec_type: ExecutorType,
    
    pub on_cmd: Option<String>, // what to do when pressed, whether momentarily (Button) or when activated (Toggle)
    pub off_cmd: Option<String>, // what to do when released. If none, then on_cmd is "undone"

    #[serde(default, alias = "fade_in")]
    pub ease_in: Option<EffectDuration>,
    #[serde(default, alias = "fade_out")]
    pub ease_out: Option<EffectDuration>,

    #[serde(default = "default_priority")]
    pub priority: u8,

}

fn default_priority() -> u8 {
    50
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutorPage {
    pub grid: Vec<Vec<Executor>>,
    pub grid_cols: usize,
    pub grid_rows: usize,  
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutorPages {
    pub pages: Vec<ExecutorPage>,
    pub active_page: usize,
}

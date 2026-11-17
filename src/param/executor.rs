use serde::{Deserialize, Serialize};
use crate::engine::command::Duration;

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

    pub fade_in: Option<Duration>, 
    pub fade_out: Option<Duration>, 

    pub priority: usize,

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

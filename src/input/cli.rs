use std::io::{self, BufRead};
use std::thread;
use crossbeam_channel::Sender;
use crate::engine::command::SystemCommand;
use super::parser::parse_command_line;
use std::sync::{Arc, RwLock};
use crate::store::cue_store::CueStore;
use crate::store::group_store::GroupStore;

pub fn start_cli_thread(
    tx: Sender<Vec<crate::engine::command::SystemCommand>>,
    group_store: Arc<RwLock<GroupStore>>,
    cue_store: Arc<RwLock<CueStore>>
) {
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            if let Ok(line) = line {
                let mut resolver = |prefix: &str, name: &str| -> String {
                    match prefix {
                        "g" => {
                            if let Ok(store) = group_store.read() {
                                for (id, g) in store.groups.iter() {
                                    if g.name.eq_ignore_ascii_case(name) || g.name.replace(" ", "_").eq_ignore_ascii_case(name) {
                                        return id.clone();
                                    }
                                }
                            }
                        }
                        "q" => {
                            if let Ok(store) = cue_store.read() {
                                for (id, q) in store.cues.iter() {
                                    if q.name.eq_ignore_ascii_case(name) || q.name.replace(" ", "_").eq_ignore_ascii_case(name) {
                                        return id.clone();
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    format!("{}{}", prefix, name)
                };

                match parse_command_line(&line, &mut resolver) {
                    Ok(Some(cmds)) => {
                        let _ = tx.send(cmds);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        println!("Unrecognized command format.");
                    }
                }
            }
        }
    });
}

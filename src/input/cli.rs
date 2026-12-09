use std::io::{self, BufRead};
use std::thread;
use tokio::sync::mpsc::UnboundedSender;
use crate::engine::command::SystemCommand;
use super::parser::parse_command_line;

pub fn start_cli_thread(
    tx: UnboundedSender<Vec<SystemCommand>>,
) {
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            if let Ok(line) = line {
                match parse_command_line(&line) {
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

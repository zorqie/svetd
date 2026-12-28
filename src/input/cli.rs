use std::io::{self, BufRead};
use std::sync::Arc;
use std::thread;
use tokio::sync::mpsc::UnboundedSender;
use crate::engine::command::SystemCommand;
use super::parser::{SharedParserState, parse_command_line};

fn run_cli_loop<R: BufRead>(
    reader: R,
    tx: &UnboundedSender<Vec<SystemCommand>>,
    parser_state: &SharedParserState,
    shutdown: &tokio::sync::watch::Sender<bool>,
) {
    for line in reader.lines() {
        if *shutdown.borrow() {
            break;
        }
        if let Ok(line) = line {
            let trimmed = line.trim();
            if trimmed.eq_ignore_ascii_case("quit") || trimmed.eq_ignore_ascii_case("exit") {
                let _ = shutdown.send(true);
                break;
            }
            match parse_command_line(&line, parser_state) {
                Ok(Some(cmds)) => {
                    let _ = tx.send(cmds);
                }
                Ok(None) => {}
                Err(e) => {
                    println!("Error: {}", e);
                }
            }
        }
    }
}

pub fn start_cli_thread(
    tx: UnboundedSender<Vec<SystemCommand>>,
    parser_state: SharedParserState,
    shutdown: Arc<tokio::sync::watch::Sender<bool>>,
) {
    thread::spawn(move || {
        let stdin = io::stdin();
        run_cli_loop(stdin.lock(), &tx, &parser_state, &shutdown);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::parser::ParserState;
    use std::io::Cursor;
    use std::sync::Mutex;

    #[test]
    fn test_b082_cli_quit_exit_eof_and_cue_rejection() {
        let parser_state: SharedParserState = Arc::new(Mutex::new(ParserState::default()));

        // "quit\n" triggers shutdown and emits no commands
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown_tx, _shutdown_rx) = tokio::sync::watch::channel(false);
        run_cli_loop(Cursor::new("quit\n"), &tx, &parser_state, &shutdown_tx);
        assert!(*shutdown_tx.borrow());
        assert!(rx.try_recv().is_err());

        // "  EXIT \n" triggers shutdown (case-insensitive, trimmed) and emits no commands
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown_tx, _shutdown_rx) = tokio::sync::watch::channel(false);
        run_cli_loop(Cursor::new("  EXIT \n"), &tx, &parser_state, &shutdown_tx);
        assert!(*shutdown_tx.borrow());
        assert!(rx.try_recv().is_err());

        // EOF (e.g. headless daemon with /dev/null) exits loop without triggering shutdown
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown_tx, _shutdown_rx) = tokio::sync::watch::channel(false);
        run_cli_loop(Cursor::new(""), &tx, &parser_state, &shutdown_tx);
        assert!(!*shutdown_tx.borrow());
        assert!(rx.try_recv().is_err());

        // "swap\nquit\n" emits SwapWorkspaces and then triggers shutdown
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown_tx, _shutdown_rx) = tokio::sync::watch::channel(false);
        run_cli_loop(Cursor::new("swap\nquit\n"), &tx, &parser_state, &shutdown_tx);
        assert_eq!(rx.try_recv().unwrap(), vec![SystemCommand::SwapWorkspaces]);
        assert!(rx.try_recv().is_err());
        assert!(*shutdown_tx.borrow());

        // Rejected in stored cues (parse_command)
        let mut st = ParserState::default();
        let mut resolver = |_: &str, s: &str| s.to_string();
        assert!(crate::input::parser::parse_command("quit", &mut st, &mut resolver).is_err());
        assert!(crate::input::parser::parse_command("exit", &mut st, &mut resolver).is_err());
    }
}

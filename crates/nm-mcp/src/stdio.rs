//! stdio transport: one JSON-RPC message per line on stdin, answers on stdout. Nothing else may
//! be written to stdout meanwhile (log output goes to stderr).

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::Server;

/// Serves stdin / stdout on a thread that ends when stdin closes (the client went away).
pub fn spawn(server: Arc<Server>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("mcp-stdio".into())
        .spawn(move || serve(|line| server.handle_text(line)))
        .expect("spawn the MCP stdio thread")
}

/// Reads lines from stdin until it closes and writes the answers of `handle` to stdout.
pub fn serve(mut handle: impl FnMut(&str) -> Option<String>) {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(reply) = handle(line) {
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
}

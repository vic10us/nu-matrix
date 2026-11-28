//! `nm-mcp [--port N]`: MCP stdio bridge to a running nu-matrix. For MCP clients that start a
//! server process (stdio) instead of connecting to a URL: each message read on stdin is posted to
//! the app's endpoint `http://127.0.0.1:<port>/mcp` and the answer is written to stdout.
//!
//! The port is `--port`, else `McpPort` in `Documents\nu-matrix\nu-matrix.cfg`, else 6990.

use serde_json::{Value, json};

fn port() -> u16 {
    let args: Vec<String> = std::env::args().collect();
    if let Some(p) = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()) {
        return p;
    }
    std::fs::read_to_string(nm_runtime::paths::app_dir().join("nu-matrix.cfg"))
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("McpPort=").and_then(|v| v.trim().parse().ok())))
        .unwrap_or(nm_mcp::DEFAULT_PORT)
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        eprintln!("nm-mcp [--port N]: MCP stdio bridge to the nu-matrix app (http://127.0.0.1:N/mcp)");
        return;
    }
    let port = port();
    nm_mcp::stdio::serve(|line| match nm_mcp::http::post(port, line) {
        Ok((200, body)) => Some(body.trim().to_string()).filter(|b| !b.is_empty()),
        Ok((202, _)) => None,
        Ok((status, body)) => unreachable(line, &format!("nu-matrix answered HTTP {status}: {}", body.trim())),
        Err(e) => unreachable(
            line,
            &format!("nu-matrix is not reachable on 127.0.0.1:{port} ({e}). Start nu-matrix and turn on \"MCP server\" in its Settings window."),
        ),
    });
}

/// JSON-RPC error answer to a request (notifications get none).
fn unreachable(line: &str, message: &str) -> Option<String> {
    eprintln!("nm-mcp: {message}");
    let v: Value = serde_json::from_str(line).ok()?;
    let id = v.get("id")?.clone();
    v.get("method")?;
    Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": message } }).to_string())
}

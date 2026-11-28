//! MCP resources: read-only snapshots of the engine and the command language reference.

use serde_json::{Value, json};

use crate::{RpcError, Server, tools};

const COMMANDS: &str = include_str!("commands.md");

/// (uri, name, title, description, MIME type)
const LIST: &[(&str, &str, &str, &str, &str)] = &[
    ("nu-matrix://status", "status", "Engine and device status", "Engine state and the slots in use", "application/json"),
    ("nu-matrix://routing", "routing", "Routing grid", "Every routing point with gain, mute, phase and channel names", "application/json"),
    ("nu-matrix://router", "router", "Router canvas", "Nodes and wires of the Router canvas", "application/json"),
    ("nu-matrix://presets", "presets", "Preset patches", "The grid preset patches in use", "application/json"),
    ("nu-matrix://log", "log", "Log", "The last 200 log lines", "text/plain"),
    ("nu-matrix://docs/commands", "commands", "Command language", "Syntax of the nu-matrix command language (run_command)", "text/markdown"),
];

pub fn list() -> Vec<Value> {
    LIST.iter().map(|(uri, name, title, desc, mime)| json!({ "uri": uri, "name": name, "title": title, "description": desc, "mimeType": mime })).collect()
}

pub fn read(server: &Server, params: &Value) -> Result<Value, RpcError> {
    let uri = params.get("uri").and_then(Value::as_str).ok_or((-32602, "Missing uri".to_string()))?;
    let (_, _, _, _, mime) = LIST.iter().find(|r| r.0 == uri).ok_or((-32002, format!("Resource not found: {uri}")))?;
    let text = match uri {
        "nu-matrix://docs/commands" => COMMANDS.to_string(),
        "nu-matrix://log" => {
            let rt = server.lock();
            let n = rt.log.lines.len();
            rt.log.lines[n.saturating_sub(200)..].join("\n")
        }
        _ => {
            let what = uri.trim_start_matches("nu-matrix://");
            let v = tools::snapshot(&mut server.lock(), what).ok_or((-32603, format!("Could not read {uri}")))?;
            serde_json::to_string_pretty(&v).unwrap()
        }
    };
    Ok(json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] }))
}

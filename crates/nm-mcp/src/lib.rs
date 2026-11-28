//! MCP (Model Context Protocol) server: lets AI assistants inspect and control a running
//! nu-matrix engine. JSON-RPC 2.0 messages, served over Streamable HTTP on 127.0.0.1 by the app
//! and `nm-matrix --mcp-port`, or over stdio by `nm-matrix --mcp`. The `nm-mcp` binary bridges
//! stdio clients to the app's HTTP endpoint.
//!
//! Tools change the routing through the command language (logged, undoable) and the Router's
//! runtime methods, exactly as the windows do.

pub mod http;
mod prompts;
mod resources;
pub mod stdio;
mod tools;

use std::sync::{Arc, Mutex, MutexGuard};

use nm_runtime::Runtime;
use serde_json::{Value, json};

/// Default HTTP port (`McpPort` in `nu-matrix.cfg`).
pub const DEFAULT_PORT: u16 = 6990;

/// Protocol revisions this server speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "nu-matrix is a real-time audio routing matrix for Windows. Devices sit in fixed slots \
(ASIO32, ASIO512, … for ASIO drivers; WIN1.IN … WIN8.IN / WIN1.OUT … WIN8.OUT for Windows recording / playback \
devices; VASIO8 … VASIO512 virtual ASIO devices for DAWs; VAIO1-8; VBAN1-8 network streams; CLOCK the internal \
clock). Routing is a matrix of points: one input channel of a slot to one output channel of a slot, with gain \
(dB), mute and phase. Channels are numbered from 1. The Router is a node canvas over the same routing that adds \
applications (per-program capture), helpers (mixer, stereo join, 5.1/7.1 mappers) and plugins; wires between two \
devices are grid points, other wires exist only on the canvas. Start with get_status. Every change is logged and \
can be undone with the undo tool.";

pub struct Server {
    rt: Arc<Mutex<Runtime>>,
    /// Called after every request that may have changed something (the app repaints).
    on_change: Option<Box<dyn Fn() + Send + Sync>>,
}

type RpcError = (i64, String);

impl Server {
    pub fn new(rt: Arc<Mutex<Runtime>>, on_change: Option<Box<dyn Fn() + Send + Sync>>) -> Self {
        Self { rt, on_change }
    }

    fn lock(&self) -> MutexGuard<'_, Runtime> {
        self.rt.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn changed(&self) {
        if let Some(f) = &self.on_change {
            f();
        }
    }

    /// Handles one message body (a message or a batch). Returns the response body, or `None`
    /// when there is nothing to answer (notifications, responses).
    pub fn handle_text(&self, text: &str) -> Option<String> {
        let v: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return Some(error(Value::Null, -32700, &format!("Parse error: {e}")).to_string()),
        };
        match v {
            Value::Array(items) if items.is_empty() => Some(error(Value::Null, -32600, "Invalid request: empty batch").to_string()),
            Value::Array(items) => {
                let out: Vec<Value> = items.iter().filter_map(|m| self.handle(m)).collect();
                (!out.is_empty()).then(|| Value::Array(out).to_string())
            }
            m => self.handle(&m).map(|r| r.to_string()),
        }
    }

    /// Handles one JSON-RPC message.
    pub fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            // A response to a request of ours (we send none) or garbage.
            if msg.get("result").is_some() || msg.get("error").is_some() {
                return None;
            }
            return Some(error(id.unwrap_or(Value::Null), -32600, "Invalid request"));
        };
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        if method.starts_with("notifications/") {
            return None;
        }
        let result = self.dispatch(method, &params);
        let id = id?;
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, m)) => error(id, code, &m),
        })
    }

    fn dispatch(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools::list() })),
            "tools/call" => {
                let r = tools::call(self, params);
                self.changed();
                r
            }
            "resources/list" => Ok(json!({ "resources": resources::list() })),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "resources/read" => resources::read(self, params),
            "prompts/list" => Ok(json!({ "prompts": prompts::list() })),
            "prompts/get" => prompts::get(params),
            _ => Err((-32601, format!("Method not found: {method}"))),
        }
    }
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
    let version = PROTOCOL_VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "listChanged": false, "subscribe": false },
            "prompts": { "listChanged": false },
        },
        "serverInfo": { "name": "nu-matrix", "title": "nu-matrix", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

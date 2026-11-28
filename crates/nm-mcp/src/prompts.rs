//! MCP prompts: ready-made requests a client can offer its user.

use serde_json::{Value, json};

use crate::RpcError;

pub fn list() -> Vec<Value> {
    vec![
        json!({
            "name": "set_up_routing",
            "title": "Set up routing",
            "description": "Plan and build a routing setup in nu-matrix from a description",
            "arguments": [{ "name": "goal", "description": "What should be routed where, e.g. \"my mic to Discord and the stream, game audio to the stream only\"", "required": true }],
        }),
        json!({
            "name": "diagnose",
            "title": "Diagnose audio problems",
            "description": "Check the engine, devices and log for problems and explain how to fix them",
            "arguments": [{ "name": "symptom", "description": "What goes wrong (optional)", "required": false }],
        }),
    ]
}

pub fn get(params: &Value) -> Result<Value, RpcError> {
    let name = params.get("name").and_then(Value::as_str).ok_or((-32602, "Missing prompt name".to_string()))?;
    let arg = |k: &str| params.get("arguments").and_then(|a| a.get(k)).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (description, text) = match name {
        "set_up_routing" => {
            let goal = arg("goal");
            if goal.is_empty() {
                return Err((-32602, "The goal argument is required".into()));
            }
            (
                "Set up routing",
                format!(
                    "Set up this audio routing in nu-matrix: {goal}\n\n\
                     1. Call get_status, list_devices and get_routing to see the devices, their slots and the current routing.\n\
                     2. Propose a plan: which device goes in which slot, which virtual devices (VASIO for ASIO programs) to switch online, \
                     and which channels to route at what gain. Ask me before removing existing routing.\n\
                     3. Apply it with assign_device, set_slot and set_routes (or the router_* tools for applications, mixers and plugins).\n\
                     4. Check get_status for device errors and summarise what was changed. Everything can be undone with the undo tool."
                ),
            )
        }
        "diagnose" => {
            let symptom = arg("symptom");
            (
                "Diagnose audio problems",
                format!(
                    "Diagnose my nu-matrix setup{}.\n\n\
                     Call get_status (engine state, slot errors, auto_restart_paused), get_log with contains \"error\" and the last 100 lines, \
                     and get_routing. Look for devices that fail to open, sample-rate mismatches, drop-outs, missing routing or muted points, \
                     and explain the cause and the fix in plain words. Don't change anything without asking.",
                    if symptom.is_empty() { String::new() } else { format!(": {symptom}") }
                ),
            )
        }
        _ => return Err((-32602, format!("Unknown prompt: {name}"))),
    };
    Ok(json!({ "description": description, "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] }))
}

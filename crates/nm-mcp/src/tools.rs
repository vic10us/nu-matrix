//! MCP tools: definitions (name, schema, annotations) and handlers.

use nm_core::{SLOTS, SlotKind, Topology};
use nm_graph::{End, Graph, Id, Kind, Node, Side, Surround};
use nm_runtime::{Runtime, Source, router};
use serde_json::{Map, Value, json};

use crate::{RpcError, Server};

type R = Result<Value, String>;

/// Tool definition: read-only tools never change anything; destructive ones remove routing.
fn tool(name: &str, title: &str, description: &str, properties: Value, required: &[&str], read_only: bool, destructive: bool) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": {
            "title": title,
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": read_only,
            "openWorldHint": false,
        },
    })
}

const SLOT_DESC: &str = "Slot name, e.g. ASIO32, WIN1.IN, WIN2.OUT, VASIO8, VBAN1";
const CH_DESC: &str = "Channels, numbered from 1: a number, an array of numbers, or a string such as \"1-2\" or \"1,3,5-8\"";

fn channels_schema() -> Value {
    json!({ "description": CH_DESC, "anyOf": [ { "type": "integer", "minimum": 1 }, { "type": "array", "items": { "type": "integer", "minimum": 1 } }, { "type": "string" } ] })
}

fn route_schema(with_values: bool) -> Value {
    let mut p = json!({
        "from": { "type": "string", "description": format!("Source slot (its inputs). {SLOT_DESC}") },
        "from_channels": channels_schema(),
        "to": { "type": "string", "description": format!("Target slot (its outputs). {SLOT_DESC}") },
        "to_channels": channels_schema(),
    });
    if with_values {
        let m = p.as_object_mut().unwrap();
        m.insert("gain_db".into(), json!({ "type": "number", "description": "Gain in dB (-60 … +12), default 0" }));
        m.insert("mute".into(), json!({ "type": "boolean" }));
        m.insert("phase".into(), json!({ "type": "boolean", "description": "Reverse the phase" }));
    }
    json!({ "type": "object", "properties": p, "required": ["from", "from_channels", "to", "to_channels"] })
}

pub fn list() -> Vec<Value> {
    vec![
        tool("get_status", "Engine and device status", "Engine state (running, sample rate, buffer, clock master) and every slot that has a device, is online or reports an error, with its channel counts and status.", json!({}), &[], true, false),
        tool("list_slots", "List all slots", "All 54 slots: kind, maximum channels, direction, assigned device, online / master state.", json!({}), &[], true, false),
        tool(
            "list_devices",
            "List audio devices",
            "Audio devices installed on this PC that can be assigned to slots (ASIO drivers, WDM / WASAPI endpoints, MME devices), and the slot each one is assigned to.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "get_routing",
            "Get the routing grid",
            "The grid's routing points (input channel → output channel, gain, mute, phase) with channel names. Channels routed through Router-only nodes (applications, helpers, plugins) are listed separately.",
            json!({ "slot": { "type": "string", "description": format!("Only points from or to this slot. {SLOT_DESC}") } }),
            &[],
            true,
            false,
        ),
        tool("list_presets", "List preset patches", "The 64 grid preset patches: name, comment, size, gain and how much of each is applied / muted. Empty patches are left out unless all is true.", json!({ "all": { "type": "boolean" } }), &[], true, false),
        tool(
            "get_router",
            "Get the Router canvas",
            "Nodes (devices, applications, helpers, plugins) with their ports and wires on the Router canvas. Ports are identified by id; use them with router_connect.",
            json!({ "all_ports": { "type": "boolean", "description": "Include unwired ports of device nodes (can be hundreds); default false" } }),
            &[],
            true,
            false,
        ),
        tool("list_router_presets", "List Router presets", "Saved Router presets (canvas + routing) and the current preset name.", json!({}), &[], true, false),
        tool(
            "list_plugins",
            "List plugins",
            "VST3 / VST2 / CLAP plugins found by the last plugin scan, for router_add_node.",
            json!({ "query": { "type": "string", "description": "Filter by name, vendor or format" } }),
            &[],
            true,
            false,
        ),
        tool(
            "get_log",
            "Read the log",
            "Recent lines of the nu-matrix log (engine starts, device errors, every routing change).",
            json!({ "lines": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Default 50" }, "contains": { "type": "string", "description": "Only lines containing this text (case-insensitive)" } }),
            &[],
            true,
            false,
        ),
        tool(
            "run_command",
            "Run nu-matrix commands",
            "Runs statements of the nu-matrix command language (as in the Log / CLI window and over VBAN-TEXT), e.g. `Point(ASIO32.IN[1],WIN1.OUT[1]).dBGain = -6;`, `PresetPatch[2].Recall;`, `Slot(VASIO8).Online = 1;`, `Command.Restart;`. A value of `?` queries. Read the nu-matrix://docs/commands resource for the syntax. Returns the reply and the log lines produced.",
            json!({ "script": { "type": "string" } }),
            &["script"],
            false,
            true,
        ),
        tool(
            "set_routes",
            "Create or change routing points",
            "Creates or updates grid points. In each route, from_channels and to_channels pair up in order (same count), or one channel fans out to many / many sum into one. Example: from ASIO32 channels \"1-2\" to WIN1.OUT channels \"1-2\" at -3 dB. All routes form one undo step.",
            json!({ "routes": { "type": "array", "items": route_schema(true), "minItems": 1 } }),
            &["routes"],
            false,
            false,
        ),
        tool(
            "remove_routes",
            "Remove routing points",
            "Removes grid points (same pairing rules as set_routes).",
            json!({ "routes": { "type": "array", "items": route_schema(false), "minItems": 1 } }),
            &["routes"],
            false,
            true,
        ),
        tool(
            "clear_routing",
            "Clear routing",
            "Removes every grid point from or to a slot, or every grid point when no slot is given (undoable).",
            json!({ "slot": { "type": "string", "description": SLOT_DESC } }),
            &[],
            false,
            true,
        ),
        tool(
            "rename_channel",
            "Rename a channel",
            "Names an input or output channel of a slot (shown in the grid and on the canvas). An empty name resets it.",
            json!({ "slot": { "type": "string", "description": SLOT_DESC }, "side": { "type": "string", "enum": ["input", "output"] }, "channel": { "type": "integer", "minimum": 1 }, "name": { "type": "string" } }),
            &["slot", "side", "channel", "name"],
            false,
            false,
        ),
        tool(
            "assign_device",
            "Assign a device to a slot",
            "Puts an audio device in a hardware slot (ASIO slots take ASIO drivers; WINn.IN slots recording devices, WINn.OUT playback devices), or removes it with type none. Names come from list_devices. The device opens immediately or when the engine restarts.",
            json!({ "slot": { "type": "string", "description": SLOT_DESC }, "type": { "type": "string", "enum": ["asio", "wdm", "mme", "ks", "none"] }, "device": { "type": "string" } }),
            &["slot", "type"],
            false,
            true,
        ),
        tool(
            "set_slot",
            "Change a slot",
            "Switches a virtual slot (VASIO, VAIO, VBAN) online or offline, makes a slot the clock master (CLOCK = internal clock), or sets its colour (0 grey, 1 bordeaux, 2 green, 3 deep blue, 4 ochre, 5 violet, 6 red, 7 teal).",
            json!({ "slot": { "type": "string", "description": SLOT_DESC }, "online": { "type": "boolean" }, "master": { "type": "boolean", "const": true }, "color": { "type": "integer", "minimum": 0, "maximum": 7 } }),
            &["slot"],
            false,
            false,
        ),
        tool(
            "preset_action",
            "Use a preset patch",
            "Acts on grid preset patch 1-64: recall (its points replace the matching part of the grid), apply / unapply (add / remove its points), select, mute / unmute, gain (value in dB), rename (value = name), store_all (store the whole current routing in it).",
            json!({
                "preset": { "type": "integer", "minimum": 1, "maximum": 64 },
                "action": { "type": "string", "enum": ["recall", "apply", "unapply", "select", "mute", "unmute", "gain", "rename", "store_all"] },
                "value": { "description": "Gain in dB or the new name" },
            }),
            &["preset", "action"],
            false,
            true,
        ),
        tool("restart_engine", "Restart the audio engine", "Closes and reopens every device (needed after some device and option changes).", json!({}), &[], false, false),
        tool(
            "undo",
            "Undo or redo",
            "Undoes (or redoes) the last change of the routing grid or of the Router canvas.",
            json!({ "target": { "type": "string", "enum": ["grid", "router"], "description": "Default grid" }, "redo": { "type": "boolean" } }),
            &[],
            false,
            false,
        ),
        tool(
            "router_add_node",
            "Add a node to the Router",
            "Adds a node to the Router canvas: a device (slot; virtual slots are switched online), an application (exe, captured whenever it plays audio), a mixer, stereo_join, mapper_5_1, mapper_7_1, plugin_slot, or a plugin (plugin = name or path from list_plugins). Returns the node with its port ids.",
            json!({
                "type": { "type": "string", "enum": ["device", "application", "mixer", "stereo_join", "mapper_5_1", "mapper_7_1", "plugin_slot", "plugin"] },
                "slot": { "type": "string", "description": SLOT_DESC },
                "exe": { "type": "string", "description": "Program file name, e.g. spotify.exe" },
                "plugin": { "type": "string" },
                "format": { "type": "string", "enum": ["vst3", "vst2", "clap"] },
                "inputs": { "type": "integer", "minimum": 2, "maximum": 16, "description": "Mixer inputs (default 2)" },
                "name": { "type": "string" },
                "x": { "type": "number" },
                "y": { "type": "number" },
            }),
            &["type"],
            false,
            false,
        ),
        tool(
            "router_connect",
            "Connect two Router nodes",
            "Wires an output port of one node to an input port of another. Ports are ids or labels (e.g. \"1/2\", \"Out\", \"In 2\"); when omitted the first free port that fits is used. A wire between two devices becomes grid points.",
            json!({
                "from_node": { "type": "integer" }, "from_port": { "type": ["integer", "string"] },
                "to_node": { "type": "integer" }, "to_port": { "type": ["integer", "string"] },
                "gain_db": { "type": "number" },
            }),
            &["from_node", "to_node"],
            false,
            false,
        ),
        tool(
            "router_update_wire",
            "Change a Router wire",
            "Sets a wire's gain (dB), mute, solo or phase reversal.",
            json!({ "wire": { "type": "integer" }, "gain_db": { "type": "number" }, "mute": { "type": "boolean" }, "solo": { "type": "boolean" }, "phase": { "type": "boolean" } }),
            &["wire"],
            false,
            false,
        ),
        tool(
            "router_update_node",
            "Change a Router node",
            "Renames, mutes, solos, bypasses or moves a node; for mixers also sets mode (sum, average, pick, priority), trim (dB), pick (input number) and input count.",
            json!({
                "node": { "type": "integer" }, "name": { "type": "string" }, "mute": { "type": "boolean" }, "solo": { "type": "boolean" }, "bypass": { "type": "boolean" },
                "x": { "type": "number" }, "y": { "type": "number" },
                "mixer_mode": { "type": "string", "enum": ["sum", "average", "pick", "priority"] }, "mixer_trim_db": { "type": "number" },
                "mixer_pick": { "type": "integer", "minimum": 1 }, "mixer_inputs": { "type": "integer", "minimum": 2, "maximum": 16 },
            }),
            &["node"],
            false,
            false,
        ),
        tool(
            "router_delete",
            "Delete from the Router",
            "Deletes a wire, or a node with its wires. Deleting a device node also removes all of its grid routing (undoable).",
            json!({ "node": { "type": "integer" }, "wire": { "type": "integer" } }),
            &[],
            false,
            true,
        ),
        tool(
            "router_preset",
            "Save or load a Router preset",
            "Saves the canvas and the routing as a named Router preset, or loads one (replacing the canvas and the routing; undoable).",
            json!({ "action": { "type": "string", "enum": ["save", "load"] }, "name": { "type": "string" } }),
            &["action", "name"],
            false,
            true,
        ),
        tool("router_mute_all", "Mute all", "Silences (or restores) every Router output, like the Mute all button.", json!({ "on": { "type": "boolean" } }), &["on"], false, false),
    ]
}

pub fn call(server: &Server, params: &Value) -> Result<Value, RpcError> {
    let name = params.get("name").and_then(Value::as_str).ok_or((-32602, "Missing tool name".to_string()))?;
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    if !list().iter().any(|t| t["name"] == name) {
        return Err((-32602, format!("Unknown tool: {name}")));
    }
    // Device enumeration is slow (COM, drivers): outside the runtime lock.
    let devices = (name == "list_devices").then(enumerate);
    let mut rt = server.lock();
    let rt = &mut *rt;
    let r = match name {
        "get_status" => get_status(rt),
        "list_slots" => list_slots(rt),
        "list_devices" => Ok(list_devices(rt, devices.unwrap())),
        "get_routing" => get_routing(rt, &args),
        "list_presets" => Ok(list_presets(rt, bool_arg(&args, "all").unwrap_or(false))),
        "get_router" => Ok(get_router(rt, bool_arg(&args, "all_ports").unwrap_or(false))),
        "list_router_presets" => Ok(json!({ "current": rt.router.graph.preset, "presets": router::list_presets(&rt.dir) })),
        "list_plugins" => Ok(list_plugins(rt, str_arg(&args, "query"))),
        "get_log" => Ok(get_log(rt, &args)),
        "run_command" => str_arg(&args, "script").ok_or_else(|| "script is required".to_string()).and_then(|s| run(rt, s)),
        "set_routes" => set_routes(rt, &args, true),
        "remove_routes" => set_routes(rt, &args, false),
        "clear_routing" => clear_routing(rt, &args),
        "rename_channel" => rename_channel(rt, &args),
        "assign_device" => assign_device(rt, &args),
        "set_slot" => set_slot(rt, &args),
        "preset_action" => preset_action(rt, &args),
        "restart_engine" => run(rt, "Command.Restart;"),
        "undo" => undo(rt, &args),
        "router_add_node" => router_add_node(rt, &args),
        "router_connect" => router_connect(rt, &args),
        "router_update_wire" => router_update_wire(rt, &args),
        "router_update_node" => router_update_node(rt, &args),
        "router_delete" => router_delete(rt, &args),
        "router_preset" => router_preset(rt, &args),
        "router_mute_all" => router_mute_all(rt, &args),
        _ => unreachable!(),
    };
    Ok(match r {
        Ok(v) => {
            let structured = if v.is_object() { v } else { json!({ "result": v }) };
            json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&structured).unwrap() }], "structuredContent": structured, "isError": false })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    })
}

// ---------- arguments ----------

fn str_arg<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}
fn bool_arg(a: &Value, k: &str) -> Option<bool> {
    a.get(k).and_then(Value::as_bool)
}
fn num_arg(a: &Value, k: &str) -> Option<f64> {
    a.get(k).and_then(Value::as_f64)
}
fn id_arg(a: &Value, k: &str) -> Result<Id, String> {
    a.get(k).and_then(Value::as_u64).map(|v| v as Id).ok_or_else(|| format!("{k} is required (a number)"))
}

/// Slot index from its name (case-insensitive; "ASIO32.IN" / "VASIO8.OUT" name the slot too).
fn slot_index(name: &str) -> Result<usize, String> {
    let n = name.trim().to_uppercase();
    Topology::slot_index(&n)
        .or_else(|| n.strip_suffix(".IN").or_else(|| n.strip_suffix(".OUT")).and_then(Topology::slot_index))
        .ok_or_else(|| format!("Unknown slot \"{name}\" (see list_slots)"))
}

fn slot_arg(a: &Value, k: &str) -> Result<usize, String> {
    slot_index(str_arg(a, k).ok_or_else(|| format!("{k} is required (a slot name)"))?)
}

/// Channel list (1-based in, 1-based out) from a number, an array or a "1-2,5" string.
fn channels(v: Option<&Value>) -> Result<Vec<usize>, String> {
    let bad = || "Channels must be a number, an array of numbers or a string like \"1-2\"".to_string();
    let v = v.ok_or_else(|| "Channels are required".to_string())?;
    let out: Vec<usize> = match v {
        Value::Number(n) => vec![n.as_u64().ok_or_else(bad)? as usize],
        Value::Array(a) => a.iter().map(|x| x.as_u64().map(|n| n as usize).ok_or_else(bad)).collect::<Result<_, _>>()?,
        Value::String(s) => {
            let mut v = Vec::new();
            for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                match part.split_once(['-', '–']) {
                    Some((a, b)) => {
                        let (a, b): (usize, usize) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
                        if b < a || b - a > 512 {
                            return Err(bad());
                        }
                        v.extend(a..=b);
                    }
                    None => v.push(part.parse().map_err(|_| bad())?),
                }
            }
            v
        }
        _ => return Err(bad()),
    };
    if out.is_empty() || out.contains(&0) {
        return Err("Channels are numbered from 1".into());
    }
    Ok(out)
}

fn kind_name(k: SlotKind) -> &'static str {
    match k {
        SlotKind::Clock => "clock",
        SlotKind::Asio => "asio",
        SlotKind::Windows => "windows",
        SlotKind::Vban => "vban",
        SlotKind::VirtualAsio => "virtual_asio",
        SlotKind::Vaio => "vaio",
    }
}

fn in_addr(s: usize, ch: usize) -> Option<String> {
    nm_script::exec::input_name(s).map(|n| format!("{n}[{ch}]"))
}
fn out_addr(s: usize, ch: usize) -> Option<String> {
    nm_script::exec::output_name(s).map(|n| format!("{n}[{ch}]"))
}

fn quote(s: &str) -> String {
    s.replace('"', "'")
}

// ---------- commands ----------

/// Runs a script; returns its reply and the log lines it produced. Errors reported by the
/// interpreter make the call fail (with the log lines).
fn run(rt: &mut Runtime, script: &str) -> R {
    let before = rt.log.total();
    let reply = rt.command(Source::Mcp, script);
    let new = (rt.log.total() - before) as usize;
    let lines: Vec<&String> = rt.log.lines.iter().rev().take(new).rev().collect();
    let failed = lines.iter().any(|l| l.contains("*** "));
    let v = json!({ "reply": reply, "log": lines });
    if failed {
        return Err(format!("The command was not (fully) accepted:\n{}", serde_json::to_string_pretty(&v).unwrap()));
    }
    Ok(v)
}

// ---------- status ----------

fn get_status(rt: &mut Runtime) -> R {
    let i = rt.info.clone();
    let slots: Vec<Value> = (0..SLOTS.len())
        .filter(|&s| {
            let st = &rt.status[s];
            st.running || st.error.is_some() || rt.device_name(s).is_some_and(|d| !d.is_empty()) || (SLOTS[s].kind != SlotKind::Clock && !SLOTS[s].kind.is_hardware() && rt.is_online(s))
        })
        .map(|s| slot_status(rt, s))
        .collect();
    Ok(json!({
        "engine": {
            "running": i.running,
            "sample_rate": i.sample_rate,
            "buffer": i.frames,
            "clock_master": i.master.map_or("CLOCK (internal clock)", |m| SLOTS[m].uniq),
            "inputs": i.inputs,
            "outputs": i.outputs,
            "routing_points": i.points,
            "auto_restart_paused": rt.auto_restart_paused,
            "restart_pending": rt.restart_pending,
        },
        "slots": slots,
        "router_warnings": rt.router.status.iter().map(|(id, s)| json!({ "node": id, "message": s })).collect::<Vec<_>>(),
    }))
}

fn slot_status(rt: &Runtime, s: usize) -> Value {
    let d = &SLOTS[s];
    let st = &rt.status[s];
    let mut m = Map::new();
    m.insert("slot".into(), json!(d.uniq));
    m.insert("kind".into(), json!(kind_name(d.kind)));
    if let Some(dev) = rt.device_name(s).filter(|x| !x.is_empty()) {
        m.insert("device".into(), json!(dev));
    } else if !st.device.is_empty() {
        m.insert("device".into(), json!(st.device));
    }
    if d.kind.is_hardware() {
        m.insert("master".into(), json!(rt.is_master(s)));
    } else {
        m.insert("online".into(), json!(rt.is_online(s)));
    }
    m.insert("running".into(), json!(st.running));
    if st.running {
        m.insert("sample_rate".into(), json!(st.sample_rate));
        m.insert("buffer".into(), json!(st.frames));
        m.insert("inputs".into(), json!(st.inputs));
        m.insert("outputs".into(), json!(st.outputs));
    }
    if let Some(e) = &st.error {
        m.insert("error".into(), json!(e));
    }
    Value::Object(m)
}

fn list_slots(rt: &mut Runtime) -> R {
    let slots: Vec<Value> = (0..SLOTS.len())
        .map(|s| {
            let d = &SLOTS[s];
            let mut v = json!({
                "slot": d.uniq,
                "kind": kind_name(d.kind),
                "max_channels": d.channels,
                "direction": match (d.has_inputs, d.has_outputs) { (true, true) => "in+out", (true, false) => "in", (false, true) => "out", _ => "-" },
                "color": rt.color(s),
            });
            let m = v.as_object_mut().unwrap();
            if let Some(dev) = rt.device_name(s).filter(|x| !x.is_empty()) {
                m.insert("device".into(), json!(dev));
            }
            if d.kind.is_hardware() {
                m.insert("master".into(), json!(rt.is_master(s)));
            } else {
                m.insert("online".into(), json!(rt.is_online(s)));
            }
            if d.clients > 0 {
                m.insert("host_clients".into(), json!(d.clients));
                m.insert("driver_name".into(), json!(format!("nu-matrix VASIO-{}", &d.uniq[5..])));
            }
            v
        })
        .collect();
    Ok(json!({ "slots": slots }))
}

struct Devices {
    asio: Vec<nm_audio::asio::AsioInfo>,
    wdm: Vec<nm_audio::wasapi::Endpoint>,
    mme: Vec<nm_audio::mme::Device>,
}

fn enumerate() -> Devices {
    Devices { asio: nm_audio::asio::list(), wdm: nm_audio::wasapi::list(), mme: nm_audio::mme::list() }
}

fn list_devices(rt: &mut Runtime, d: Devices) -> Value {
    let used = |name: &str| (0..SLOTS.len()).find(|&s| rt.device_name(s) == Some(name)).map(|s| SLOTS[s].uniq);
    json!({
        "asio": d.asio.iter().map(|a| json!({ "name": a.name, "slot": used(&a.name) })).collect::<Vec<_>>(),
        "wdm": d.wdm.iter().map(|e| json!({ "name": e.name, "direction": if e.capture { "input" } else { "output" }, "channels": e.channels, "mix_rate": e.mix_rate, "slot": used(&e.name) })).collect::<Vec<_>>(),
        "mme": d.mme.iter().map(|m| json!({ "name": m.name, "direction": if m.capture { "input" } else { "output" }, "channels": m.channels })).collect::<Vec<_>>(),
        "note": "ASIO drivers go in ASIO slots; input devices in WINn.IN slots and output devices in WINn.OUT slots (assign_device). Most ASIO drivers serve one program at a time.",
    })
}

// ---------- routing grid ----------

fn get_routing(rt: &mut Runtime, a: &Value) -> R {
    let only = str_arg(a, "slot").map(slot_index).transpose()?;
    let mut pts: Vec<Value> = Vec::new();
    for (ad, p) in rt.grid.points() {
        if only.is_some_and(|s| ad.slot_in != s && ad.slot_out != s) {
            continue;
        }
        let mut v = json!({
            "from": in_addr(ad.slot_in, ad.input + 1),
            "to": out_addr(ad.slot_out, ad.output + 1),
            "gain_db": (p.db * 10.0).round() / 10.0,
        });
        let m = v.as_object_mut().unwrap();
        if p.mute {
            m.insert("mute".into(), json!(true));
        }
        if p.phase {
            m.insert("phase".into(), json!(true));
        }
        let (ni, no) = (rt.grid.input_name(ad.slot_in, ad.input), rt.grid.output_name(ad.slot_out, ad.output));
        if !ni.is_empty() {
            m.insert("from_name".into(), json!(ni));
        }
        if !no.is_empty() {
            m.insert("to_name".into(), json!(no));
        }
        pts.push(v);
    }
    let total = pts.len();
    pts.truncate(2000);
    let (gi, go) = rt.router.graph.graph_channels();
    let t = rt.grid.topo.clone();
    let name_global = |g: usize, input: bool| -> Option<String> {
        let s = (0..SLOTS.len()).rev().find(|&s| {
            let (base, n) = if input { (t.in_base[s], Topology::inputs(s)) } else { (t.out_base[s], Topology::outputs(s)) };
            n > 0 && base <= g && g < base + n
        })?;
        if only.is_some_and(|o| o != s) {
            return None;
        }
        if input { in_addr(s, g - t.in_base[s] + 1) } else { out_addr(s, g - t.out_base[s] + 1) }
    };
    let mut via_in: Vec<String> = gi.iter().filter_map(|&g| name_global(g, true)).collect();
    let mut via_out: Vec<String> = go.iter().filter_map(|&g| name_global(g, false)).collect();
    via_in.sort();
    via_out.sort();
    Ok(json!({
        "points": pts,
        "count": total,
        "truncated": total > 2000,
        "router_routed_inputs": via_in,
        "router_routed_outputs": via_out,
    }))
}

/// Pairs channel lists: same length, or one to many, or many to one.
fn pairs(f: &[usize], t: &[usize]) -> Result<Vec<(usize, usize)>, String> {
    if f.len() == t.len() {
        Ok(f.iter().copied().zip(t.iter().copied()).collect())
    } else if f.len() == 1 {
        Ok(t.iter().map(|&o| (f[0], o)).collect())
    } else if t.len() == 1 {
        Ok(f.iter().map(|&i| (i, t[0])).collect())
    } else {
        Err(format!("from_channels ({}) and to_channels ({}) must have the same count, or one of them a single channel", f.len(), t.len()))
    }
}

fn set_routes(rt: &mut Runtime, a: &Value, set: bool) -> R {
    let routes = a.get("routes").and_then(Value::as_array).ok_or("routes is required (an array)")?;
    let mut script = String::new();
    let mut count = 0;
    for (k, r) in routes.iter().enumerate() {
        let at = |e: String| format!("routes[{k}]: {e}");
        let (si, so) = (slot_arg(r, "from").map_err(at)?, slot_arg(r, "to").map_err(at)?);
        if !SLOTS[si].has_inputs {
            return Err(at(format!("{} has no inputs", SLOTS[si].uniq)));
        }
        if !SLOTS[so].has_outputs {
            return Err(at(format!("{} has no outputs", SLOTS[so].uniq)));
        }
        let f = channels(r.get("from_channels")).map_err(at)?;
        let t = channels(r.get("to_channels")).map_err(at)?;
        if let Some(c) = f.iter().find(|&&c| c > Topology::inputs(si)) {
            return Err(at(format!("{} has {} inputs (channel {c})", SLOTS[si].uniq, Topology::inputs(si))));
        }
        if let Some(c) = t.iter().find(|&&c| c > Topology::outputs(so)) {
            return Err(at(format!("{} has {} outputs (channel {c})", SLOTS[so].uniq, Topology::outputs(so))));
        }
        let gain = num_arg(r, "gain_db").unwrap_or(0.0).clamp(-60.0, 12.0);
        for (i, o) in pairs(&f, &t).map_err(at)? {
            count += 1;
            let p = format!("Point({},{})", in_addr(si, i).unwrap(), out_addr(so, o).unwrap());
            if set {
                script += &format!("{p}.dBGain = {gain:.1};");
                if let Some(m) = bool_arg(r, "mute") {
                    script += &format!("{p}.Mute = {};", m as i32);
                }
                if let Some(ph) = bool_arg(r, "phase") {
                    script += &format!("{p}.Phase = {};", ph as i32);
                }
            } else {
                script += &format!("{p}.Reset;");
            }
        }
    }
    let mut v = run(rt, &script)?;
    v["points"] = json!(count);
    Ok(v)
}

fn clear_routing(rt: &mut Runtime, a: &Value) -> R {
    let only = str_arg(a, "slot").map(slot_index).transpose()?;
    let script: String = rt
        .grid
        .points()
        .filter(|(ad, _)| only.is_none_or(|s| ad.slot_in == s || ad.slot_out == s))
        .filter_map(|(ad, _)| Some(format!("Point({},{}).Reset;", in_addr(ad.slot_in, ad.input + 1)?, out_addr(ad.slot_out, ad.output + 1)?)))
        .collect();
    if script.is_empty() {
        return Ok(json!({ "removed": 0 }));
    }
    let n = script.matches("Point(").count();
    let mut v = run(rt, &script)?;
    v["removed"] = json!(n);
    if let Some(l) = v["log"].as_array_mut() {
        let k = l.len().saturating_sub(5);
        l.drain(..k);
    }
    Ok(v)
}

fn rename_channel(rt: &mut Runtime, a: &Value) -> R {
    let s = slot_arg(a, "slot")?;
    let input = match str_arg(a, "side") {
        Some("input") => true,
        Some("output") => false,
        _ => return Err("side must be input or output".into()),
    };
    let ch = a.get("channel").and_then(Value::as_u64).ok_or("channel is required")? as usize;
    let max = if input { Topology::inputs(s) } else { Topology::outputs(s) };
    if ch == 0 || ch > max {
        return Err(format!("{} has {max} {}s", SLOTS[s].uniq, if input { "input" } else { "output" }));
    }
    let addr = if input { in_addr(s, ch) } else { out_addr(s, ch) }.unwrap();
    let obj = if input { "Input" } else { "Output" };
    let name = str_arg(a, "name").unwrap_or("").trim();
    let script = if name.is_empty() { format!("{obj}({addr}).Reset = 1;") } else { format!("{obj}({addr}).Name = \"{}\";", quote(name)) };
    let r = run(rt, &script);
    rt.router_sync();
    r
}

fn assign_device(rt: &mut Runtime, a: &Value) -> R {
    let s = slot_arg(a, "slot")?;
    let d = &SLOTS[s];
    if !matches!(d.kind, SlotKind::Asio | SlotKind::Windows) {
        return Err(format!("{} holds no device of its own; use set_slot to switch it online", d.uniq));
    }
    let ty = str_arg(a, "type").ok_or("type is required")?;
    let dev = str_arg(a, "device").unwrap_or("").trim();
    let script = match ty {
        "none" => format!("Slot({}).Device = \"\";", d.uniq),
        _ if dev.is_empty() => return Err("device is required".into()),
        "asio" if d.kind != SlotKind::Asio => return Err(format!("{} is a Windows device slot; ASIO drivers go in ASIO slots", d.uniq)),
        "asio" => format!("Slot({}).Device.ASIO = \"{}\";", d.uniq, quote(dev)),
        "wdm" | "mme" | "ks" if d.kind != SlotKind::Windows => return Err(format!("{} is an ASIO slot; Windows devices go in WINn.IN / WINn.OUT slots", d.uniq)),
        "wdm" | "mme" | "ks" => format!("Slot({}).Device.{} = \"{}\";", d.uniq, ty.to_uppercase(), quote(dev)),
        _ => return Err("type must be asio, wdm, mme, ks or none".into()),
    };
    let mut v = run(rt, &script)?;
    v["slot"] = slot_status(rt, s);
    Ok(v)
}

fn set_slot(rt: &mut Runtime, a: &Value) -> R {
    let s = slot_arg(a, "slot")?;
    let u = SLOTS[s].uniq;
    let mut script = String::new();
    if let Some(on) = bool_arg(a, "online") {
        if SLOTS[s].kind.is_hardware() {
            return Err(format!("{u} is a hardware slot (it has no online state); use assign_device"));
        }
        script += &format!("Slot({u}).Online = {};", on as i32);
    }
    if bool_arg(a, "master") == Some(true) {
        if !SLOTS[s].kind.is_hardware() {
            return Err(format!("Only CLOCK, ASIO and Windows slots can be the master, not {u}"));
        }
        script += &format!("Slot({u}).Master = 1;");
    }
    if let Some(c) = a.get("color").and_then(Value::as_u64) {
        script += &format!("Slot({u}).Color = {};", c.min(7));
    }
    if script.is_empty() {
        return Err("Nothing to change: give online, master or color".into());
    }
    let mut v = run(rt, &script)?;
    v["slot"] = slot_status(rt, s);
    Ok(v)
}

// ---------- presets ----------

fn list_presets(rt: &mut Runtime, all: bool) -> Value {
    let list: Vec<Value> = rt
        .interp
        .presets
        .iter()
        .enumerate()
        .filter(|(_, p)| all || !p.is_empty() || !p.name.is_empty())
        .map(|(k, p)| {
            let st = p.state(&rt.grid);
            json!({
                "preset": k + 1,
                "name": p.name,
                "comment": p.comment,
                "zones": p.zone_count,
                "points": st.total,
                "applied_points": st.applied,
                "muted_points": st.muted,
                "gain_db": p.gain,
                "selected": rt.selected_preset == k,
            })
        })
        .collect();
    json!({ "presets": list, "selected": rt.selected_preset + 1 })
}

fn preset_action(rt: &mut Runtime, a: &Value) -> R {
    let n = a.get("preset").and_then(Value::as_u64).filter(|n| (1..=64).contains(n)).ok_or("preset must be 1-64")?;
    let p = format!("PresetPatch[{n}]");
    let value = a.get("value");
    let script = match str_arg(a, "action").ok_or("action is required")? {
        "recall" => format!("{p}.Recall;"),
        "apply" => format!("{p}.Apply;"),
        "unapply" => format!("{p}.Unapply;"),
        "select" => format!("{p}.Select;"),
        "mute" => format!("{p}.Mute = 1;"),
        "unmute" => format!("{p}.Mute = 0;"),
        "gain" => format!("{p}.Gain = {:.1};", value.and_then(Value::as_f64).ok_or("value (dB) is required")?),
        "rename" => format!("{p}.Name = \"{}\";", quote(value.and_then(Value::as_str).ok_or("value (name) is required")?)),
        "store_all" => rt.zone_all_command(&format!("StoreInPresetPatch = {n};")).ok_or("No active inputs / outputs to store")?,
        x => return Err(format!("Unknown action {x}")),
    };
    let mut v = run(rt, &script)?;
    if let Some(x) = rt.interp.presets.get(n as usize - 1) {
        let st = x.state(&rt.grid);
        v["preset"] = json!({ "preset": n, "name": x.name, "points": st.total, "applied_points": st.applied, "muted_points": st.muted });
    }
    Ok(v)
}

fn undo(rt: &mut Runtime, a: &Value) -> R {
    let redo = bool_arg(a, "redo").unwrap_or(false);
    match str_arg(a, "target").unwrap_or("grid") {
        "grid" => {
            if redo { rt.redo() } else { rt.undo() }
        }
        "router" => {
            if redo { rt.router_redo() } else { rt.router_undo() }
        }
        x => return Err(format!("Unknown target {x}")),
    }
    Ok(json!({ "done": true, "log": rt.log.lines.last() }))
}

// ---------- Router ----------

fn kind_json(k: &Kind) -> Value {
    match k {
        Kind::Device { slot } => json!({ "type": "device", "slot": slot }),
        Kind::App { exe } => json!({ "type": "application", "exe": exe }),
        Kind::Join => json!({ "type": "stereo_join" }),
        Kind::Mixer { mode, pick, trim_db, inputs, .. } => json!({ "type": "mixer", "mode": mode, "pick": pick + 1, "trim_db": trim_db, "inputs": inputs }),
        Kind::Mapper { layout } => json!({ "type": if *layout == Surround::S51 { "mapper_5_1" } else { "mapper_7_1" } }),
        Kind::Slot => json!({ "type": "plugin_slot" }),
        Kind::Plugin(p) => json!({ "type": "plugin", "name": p.name, "vendor": p.vendor, "format": p.format, "path": p.path }),
    }
}

fn node_json(g: &Graph, n: &Node, all_ports: bool) -> Value {
    let ports = |side: Side| -> Vec<Value> {
        let list = n.ports(side);
        list.iter()
            .filter(|p| all_ports || !n.is_device() || g.is_wired(n.id, p.id) || list.len() <= 8)
            .map(|p| json!({ "port": p.id, "label": p.label, "channels": p.ch.iter().map(|c| c + 1).collect::<Vec<_>>() }))
            .collect()
    };
    let mut v = json!({
        "id": n.id,
        "name": n.name,
        "kind": kind_json(&n.kind),
        "x": n.x,
        "y": n.y,
        "inputs": ports(Side::In),
        "outputs": ports(Side::Out),
    });
    let m = v.as_object_mut().unwrap();
    for (k, on) in [("muted", n.muted), ("solo", n.solo), ("bypass", n.bypass), ("missing", n.missing)] {
        if on {
            m.insert(k.into(), json!(true));
        }
    }
    if n.is_device() && !all_ports {
        m.insert("port_count".into(), json!({ "inputs": n.ins.len(), "outputs": n.outs.len() }));
    }
    v
}

fn wire_json(g: &Graph, w: &nm_graph::Wire) -> Value {
    let label = |e: End, side: Side| g.node(e.node).and_then(|n| n.port(side, e.port).map(|p| format!("{} {}", n.name, p.label)));
    json!({
        "id": w.id,
        "from": { "node": w.from.node, "port": w.from.port, "label": label(w.from, Side::Out) },
        "to": { "node": w.to.node, "port": w.to.port, "label": label(w.to, Side::In) },
        "gain_db": (w.gain_db * 10.0).round() / 10.0,
        "muted": w.muted,
        "solo": w.solo,
        "phase": w.phase,
        "grid_wire": g.is_grid_wire(w),
    })
}

fn get_router(rt: &mut Runtime, all_ports: bool) -> Value {
    let g = &rt.router.graph;
    json!({
        "preset": g.preset,
        "mute_all": g.prefs.mute_all,
        "nodes": g.nodes.iter().map(|n| node_json(g, n, all_ports)).collect::<Vec<_>>(),
        "wires": g.wires.iter().map(|w| wire_json(g, w)).collect::<Vec<_>>(),
        "warnings": rt.router.status.iter().map(|(id, s)| json!({ "node": id, "message": s })).collect::<Vec<_>>(),
    })
}

fn plugin_cache(rt: &Runtime) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(rt.dir.join("plugin-cache.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
    v["entries"].as_array().map(|e| e.iter().filter_map(|e| e["plugins"].as_array()).flatten().cloned().collect()).unwrap_or_default()
}

fn list_plugins(rt: &mut Runtime, q: Option<&str>) -> Value {
    let q = q.map(str::to_lowercase);
    let list: Vec<Value> = plugin_cache(rt)
        .into_iter()
        .filter(|p| q.as_ref().is_none_or(|q| ["name", "vendor", "format"].iter().any(|k| p[*k].as_str().is_some_and(|s| s.to_lowercase().contains(q.as_str())))))
        .map(|p| json!({ "name": p["name"], "vendor": p["vendor"], "format": p["format"], "category": p["category"], "path": p["path"], "inputs": p["inputs"], "outputs": p["outputs"] }))
        .collect();
    json!({ "plugins": list, "note": "Scanned by the app (Router palette: Rescan folders). Use the name or path with router_add_node." })
}

/// Position for a new node: right of the canvas content unless given.
fn place(g: &Graph, a: &Value) -> (f32, f32) {
    let x = num_arg(a, "x").map(|v| v as f32).unwrap_or_else(|| g.nodes.iter().map(|n| n.x + 360.0).fold(0.0, f32::max));
    let y = num_arg(a, "y").map(|v| v as f32).unwrap_or(0.0);
    (x, y)
}

fn router_add_node(rt: &mut Runtime, a: &Value) -> R {
    let ty = str_arg(a, "type").ok_or("type is required")?;
    let (x, y) = place(&rt.router.graph, a);
    let id = match ty {
        "device" => {
            let s = slot_arg(a, "slot")?;
            if SLOTS[s].kind == SlotKind::Clock {
                return Err("CLOCK carries no audio".into());
            }
            if let Some(n) = rt.router.graph.device_node(s) {
                let g = &rt.router.graph;
                return Ok(json!({ "already_on_canvas": true, "node": node_json(g, n, false) }));
            }
            rt.router_push_undo();
            if !SLOTS[s].kind.is_hardware() && !rt.is_online(s) {
                rt.command(Source::Mcp, &format!("Slot({}).Online = 1;", SLOTS[s].uniq));
            }
            let info = rt.device_infos().into_iter().find(|d| d.slot == s).unwrap_or(nm_graph::DeviceInfo { slot: s, ..Default::default() });
            let id = rt.router.graph.add_device(&info, x, y);
            rt.router_sync();
            id
        }
        "application" => {
            let exe = str_arg(a, "exe").map(str::trim).filter(|e| !e.is_empty()).ok_or("exe is required, e.g. spotify.exe")?;
            if let Some(n) = rt.router.graph.app_node(exe) {
                let g = &rt.router.graph;
                return Ok(json!({ "already_on_canvas": true, "node": node_json(g, n, false) }));
            }
            let name = str_arg(a, "name").map(str::to_string).unwrap_or_else(|| exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string());
            rt.router_push_undo();
            rt.router.graph.add_app(exe, &name, x, y)
        }
        "plugin" => {
            let want = str_arg(a, "plugin").ok_or("plugin is required (name or path from list_plugins)")?.to_lowercase();
            let fmt = str_arg(a, "format");
            let cache = plugin_cache(rt);
            let p = cache
                .iter()
                .filter(|p| fmt.is_none_or(|f| p["format"] == f))
                .find(|p| p["path"].as_str().is_some_and(|s| s.to_lowercase() == want))
                .or_else(|| cache.iter().filter(|p| fmt.is_none_or(|f| p["format"] == f)).find(|p| p["name"].as_str().is_some_and(|s| s.to_lowercase() == want)))
                .ok_or_else(|| format!("No scanned plugin named \"{want}\" (see list_plugins)"))?;
            let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
            let u = |k: &str| p[k].as_u64().unwrap_or(0) as usize;
            let r = nm_graph::PluginRef { format: s("format"), path: s("path"), cid: s("cid"), name: s("name"), vendor: s("vendor"), inputs: u("inputs"), sidechain: u("sidechain"), outputs: u("outputs"), ..Default::default() };
            rt.router_push_undo();
            rt.router.graph.add_helper(Kind::Plugin(r), x, y)
        }
        _ => {
            let kind = match ty {
                "mixer" => Graph::new_mixer(a.get("inputs").and_then(Value::as_u64).unwrap_or(2).clamp(2, 16) as usize),
                "stereo_join" => Kind::Join,
                "mapper_5_1" => Kind::Mapper { layout: Surround::S51 },
                "mapper_7_1" => Kind::Mapper { layout: Surround::S71 },
                "plugin_slot" => Kind::Slot,
                x => return Err(format!("Unknown node type {x}")),
            };
            rt.router_push_undo();
            rt.router.graph.add_helper(kind, x, y)
        }
    };
    if let Some(name) = str_arg(a, "name").filter(|_| ty != "application")
        && let Some(n) = rt.router.graph.node_mut(id)
    {
        n.name = name.to_string();
    }
    rt.router_changed();
    let g = &rt.router.graph;
    Ok(json!({ "node": node_json(g, g.node(id).ok_or("The node could not be added")?, false) }))
}

/// Port by id or label; `None` = the first port that fits (free first).
fn find_port(g: &Graph, node: Id, side: Side, v: Option<&Value>, other_channels: Option<usize>) -> Result<Id, String> {
    let n = g.node(node).ok_or_else(|| format!("No node {node}"))?;
    let list = n.ports(side);
    let what = if side == Side::Out { "output" } else { "input" };
    match v {
        Some(Value::Number(x)) => {
            let id = x.as_u64().unwrap_or(0) as Id;
            list.iter().find(|p| p.id == id).map(|p| p.id).ok_or_else(|| format!("{} has no {what} port {id}", n.name))
        }
        Some(Value::String(l)) => list.iter().find(|p| p.label.eq_ignore_ascii_case(l.trim()) || p.label.split(" · ").next().is_some_and(|x| x.eq_ignore_ascii_case(l.trim()))).map(|p| p.id).ok_or_else(|| {
            let labels: Vec<&str> = list.iter().take(24).map(|p| p.label.as_str()).collect();
            format!("{} has no {what} port \"{l}\" (ports: {})", n.name, labels.join(", "))
        }),
        _ => {
            let fits = |p: &&nm_graph::Port| other_channels.is_none_or(|c| p.ch.len() == c);
            list.iter()
                .filter(fits)
                .find(|p| side == Side::Out || !g.is_wired(node, p.id))
                .or_else(|| list.iter().find(fits))
                .or_else(|| list.first())
                .map(|p| p.id)
                .ok_or_else(|| format!("{} has no {what} ports", n.name))
        }
    }
}

fn router_connect(rt: &mut Runtime, a: &Value) -> R {
    let (fnode, tnode) = (id_arg(a, "from_node")?, id_arg(a, "to_node")?);
    let g = &rt.router.graph;
    let fport = find_port(g, fnode, Side::Out, a.get("from_port"), None)?;
    let fch = g.node(fnode).and_then(|n| n.port(Side::Out, fport)).map(|p| p.ch.len());
    let tport = find_port(g, tnode, Side::In, a.get("to_port"), fch)?;
    let (from, to) = g.check((End { node: fnode, port: fport }, Side::Out), (End { node: tnode, port: tport }, Side::In))?;
    let gain = num_arg(a, "gain_db").unwrap_or(0.0) as f32;
    rt.router_push_undo();
    let id = rt.router_connect(from, to, gain).ok_or("The connection could not be made")?;
    let g = &rt.router.graph;
    let w = g.wire(id).ok_or("The connection could not be made")?;
    let conv = match g.conversion(from, to) {
        nm_graph::Conversion::Direct => None,
        nm_graph::Conversion::Dup => Some("mono copied to both channels of the pair"),
        nm_graph::Conversion::Sum => Some("pair summed into mono (-6 dB each)"),
    };
    Ok(json!({ "wire": wire_json(g, w), "conversion": conv }))
}

fn router_update_wire(rt: &mut Runtime, a: &Value) -> R {
    let id = id_arg(a, "wire")?;
    if rt.router.graph.wire(id).is_none() {
        return Err(format!("No wire {id} (see get_router)"));
    }
    rt.router_push_undo();
    if let Some(db) = num_arg(a, "gain_db") {
        rt.router_set_gain(id, db as f32);
    }
    if let Some(m) = bool_arg(a, "mute") {
        rt.router_set_wire_mute(id, m);
    }
    if let Some(p) = bool_arg(a, "phase") {
        rt.router_set_wire_phase(id, p);
    }
    if let Some(s) = bool_arg(a, "solo") {
        if let Some(w) = rt.router.graph.wire_mut(id) {
            w.solo = s;
        }
        rt.router_changed();
    }
    let g = &rt.router.graph;
    // Grid wires are derived again from the grid: look the wire up by its ends if its id changed.
    Ok(json!({ "wire": g.wire(id).map(|w| wire_json(g, w)) }))
}

fn router_update_node(rt: &mut Runtime, a: &Value) -> R {
    let id = id_arg(a, "node")?;
    if rt.router.graph.node(id).is_none() {
        return Err(format!("No node {id} (see get_router)"));
    }
    rt.router_push_undo();
    if let Some(k) = a.get("mixer_inputs").and_then(Value::as_u64) {
        if !matches!(rt.router.graph.node(id).map(|n| &n.kind), Some(Kind::Mixer { .. })) {
            return Err("mixer_inputs applies to mixers only".into());
        }
        rt.router.graph.set_mixer_inputs(id, k.clamp(2, 16) as usize);
    }
    let n = rt.router.graph.node_mut(id).unwrap();
    if let Some(s) = str_arg(a, "name").map(str::trim).filter(|s| !s.is_empty()) {
        n.name = s.to_string();
    }
    if let Some(v) = bool_arg(a, "mute") {
        n.muted = v;
    }
    if let Some(v) = bool_arg(a, "solo") {
        n.solo = v;
    }
    if let Some(v) = bool_arg(a, "bypass") {
        n.bypass = v;
    }
    if let Some(v) = num_arg(a, "x") {
        n.x = v as f32;
    }
    if let Some(v) = num_arg(a, "y") {
        n.y = v as f32;
    }
    let mixer_args = ["mixer_mode", "mixer_trim_db", "mixer_pick"].iter().any(|k| a.get(*k).is_some());
    match &mut n.kind {
        Kind::Mixer { mode, pick, trim_db, inputs, .. } => {
            if let Some(m) = str_arg(a, "mixer_mode") {
                *mode = serde_json::from_value(json!(m)).map_err(|_| format!("Unknown mixer mode {m}"))?;
            }
            if let Some(t) = num_arg(a, "mixer_trim_db") {
                *trim_db = (t as f32).clamp(-30.0, 12.0);
            }
            if let Some(p) = a.get("mixer_pick").and_then(Value::as_u64) {
                *pick = (p as usize).clamp(1, *inputs) - 1;
            }
        }
        _ if mixer_args => return Err("mixer_* settings apply to mixers only".into()),
        _ => {}
    }
    rt.router_changed();
    let g = &rt.router.graph;
    Ok(json!({ "node": node_json(g, g.node(id).unwrap(), false) }))
}

fn router_delete(rt: &mut Runtime, a: &Value) -> R {
    if let Some(w) = a.get("wire").and_then(Value::as_u64) {
        let w = w as Id;
        if rt.router.graph.wire(w).is_none() {
            return Err(format!("No wire {w}"));
        }
        rt.router_push_undo();
        rt.router_delete_wire(w);
        return Ok(json!({ "deleted_wire": w }));
    }
    let n = id_arg(a, "node").map_err(|_| "Give node or wire".to_string())?;
    let name = rt.router.graph.node(n).map(|x| x.name.clone()).ok_or_else(|| format!("No node {n}"))?;
    rt.router_push_undo();
    rt.router_delete_node(n);
    Ok(json!({ "deleted_node": n, "name": name }))
}

fn router_preset(rt: &mut Runtime, a: &Value) -> R {
    let name = str_arg(a, "name").map(str::trim).filter(|s| !s.is_empty()).ok_or("name is required")?;
    match str_arg(a, "action") {
        Some("save") => rt.router_save_preset(name).map(|p| json!({ "saved": p.display().to_string() })),
        Some("load") => {
            let list = router::list_presets(&rt.dir);
            let found = list.iter().find(|p| p.eq_ignore_ascii_case(name)).ok_or_else(|| format!("No Router preset \"{name}\" (presets: {})", list.join(", ")))?;
            let p = router::preset_dir(&rt.dir).join(format!("{found}.json"));
            rt.router_load_preset_file(&p)?;
            Ok(json!({ "loaded": found }))
        }
        _ => Err("action must be save or load".into()),
    }
}

fn router_mute_all(rt: &mut Runtime, a: &Value) -> R {
    let on = bool_arg(a, "on").ok_or("on is required")?;
    rt.router.graph.prefs.mute_all = on;
    rt.router_changed();
    rt.log.push(Source::Mcp, if on { "Router: Mute all" } else { "Router: Mute all off" });
    Ok(json!({ "mute_all": on }))
}

fn get_log(rt: &mut Runtime, a: &Value) -> Value {
    let n = a.get("lines").and_then(Value::as_u64).unwrap_or(50).clamp(1, 1000) as usize;
    let q = str_arg(a, "contains").map(str::to_lowercase);
    let lines: Vec<&String> = rt.log.lines.iter().rev().filter(|l| q.as_ref().is_none_or(|q| l.to_lowercase().contains(q.as_str()))).take(n).collect();
    json!({ "lines": lines.into_iter().rev().collect::<Vec<_>>() })
}

/// Read-only snapshots for resources.
pub fn snapshot(rt: &mut Runtime, what: &str) -> Option<Value> {
    match what {
        "status" => get_status(rt).ok(),
        "routing" => get_routing(rt, &json!({})).ok(),
        "router" => Some(get_router(rt, false)),
        "presets" => Some(list_presets(rt, false)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_lists() {
        assert_eq!(channels(Some(&json!(3))).unwrap(), vec![3]);
        assert_eq!(channels(Some(&json!([1, 2]))).unwrap(), vec![1, 2]);
        assert_eq!(channels(Some(&json!("1-3, 6"))).unwrap(), vec![1, 2, 3, 6]);
        assert!(channels(Some(&json!("0-2"))).is_err());
        assert!(channels(Some(&json!("x"))).is_err());
        assert_eq!(pairs(&[1, 2], &[3, 4]).unwrap(), vec![(1, 3), (2, 4)]);
        assert_eq!(pairs(&[1], &[3, 4]).unwrap(), vec![(1, 3), (1, 4)]);
        assert!(pairs(&[1, 2], &[3, 4, 5]).is_err());
    }

    #[test]
    fn slot_names() {
        assert_eq!(SLOTS[slot_index("asio32").unwrap()].uniq, "ASIO32");
        assert_eq!(SLOTS[slot_index("VASIO8.OUT").unwrap()].uniq, "VASIO8");
        assert_eq!(SLOTS[slot_index("win1.in").unwrap()].uniq, "WIN1.IN");
        assert!(slot_index("nope").is_err());
    }
}

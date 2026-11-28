//! The MCP server against a real runtime (internal clock, private virtual ASIO names): protocol,
//! tools, resources and the HTTP transport.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use nm_core::{Address, Topology};
use nm_mcp::Server;
use nm_persist::Settings;
use nm_runtime::{DEFAULT_SETTINGS, Options, Runtime};
use serde_json::{Value, json};

fn server(name: &str) -> (Arc<Server>, Arc<Mutex<Runtime>>) {
    let d = std::env::temp_dir().join(format!("nm-mcp-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let opts = Options { mapping_prefix: format!("nmMCP{}_{name}_", std::process::id()), clock_frames: 256, ..Options::default() };
    let mut rt = Runtime::new(Settings::from_xml(DEFAULT_SETTINGS).unwrap(), opts, d);
    rt.start();
    let rt = Arc::new(Mutex::new(rt));
    (Arc::new(Server::new(rt.clone(), None)), rt)
}

fn rpc(s: &Server, method: &str, params: Value) -> Value {
    let r = s.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).expect("an answer");
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

fn call(s: &Server, name: &str, args: Value) -> Value {
    let r = rpc(s, "tools/call", json!({ "name": name, "arguments": args }));
    assert_eq!(r["isError"], false, "{name}: {}", r["content"][0]["text"]);
    r["structuredContent"].clone()
}

fn call_err(s: &Server, name: &str, args: Value) -> String {
    let r = rpc(s, "tools/call", json!({ "name": name, "arguments": args }));
    assert_eq!(r["isError"], true, "{name} should fail: {r}");
    r["content"][0]["text"].as_str().unwrap().to_string()
}

fn slot(u: &str) -> usize {
    Topology::slot_index(u).unwrap()
}

#[test]
fn protocol_basics() {
    let (s, rt) = server("proto");
    let init = rpc(&s, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }));
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(init["serverInfo"]["name"], "nu-matrix");
    assert_eq!(rpc(&s, "initialize", json!({ "protocolVersion": "1999-01-01" }))["protocolVersion"], nm_mcp::PROTOCOL_VERSIONS[0]);
    assert!(s.handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
    assert_eq!(rpc(&s, "ping", json!({})), json!({}));
    let tools = rpc(&s, "tools/list", json!({}));
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["get_status", "set_routes", "router_connect", "run_command", "undo"] {
        assert!(names.contains(&n), "{n}");
    }
    for t in tools["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
    }
    let unknown = s.handle(&json!({ "jsonrpc": "2.0", "id": 7, "method": "nope" })).unwrap();
    assert_eq!(unknown["error"]["code"], -32601);
    let bad_tool = s.handle(&json!({ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "nope" } })).unwrap();
    assert_eq!(bad_tool["error"]["code"], -32602);
    assert!(s.handle_text("{not json").unwrap().contains("-32700"));
    let batch = s.handle_text(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"}]"#).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&batch).unwrap().as_array().unwrap().len(), 1);
    let prompt = rpc(&s, "prompts/get", json!({ "name": "set_up_routing", "arguments": { "goal": "mic to stream" } }));
    assert!(prompt["messages"][0]["content"]["text"].as_str().unwrap().contains("mic to stream"));
    rt.lock().unwrap().stop();
}

#[test]
fn routing_tools() {
    let (s, rt) = server("routing");
    let st = call(&s, "get_status", json!({}));
    assert_eq!(st["engine"]["running"], true);
    assert!(st["slots"].as_array().unwrap().iter().any(|x| x["slot"] == "VASIO8" && x["running"] == true), "{st}");

    call(&s, "set_slot", json!({ "slot": "vasio32", "online": true }));
    assert!(rt.lock().unwrap().is_online(slot("VASIO32")));

    let r = call(&s, "set_routes", json!({ "routes": [{ "from": "VASIO8", "from_channels": "1-2", "to": "VASIO32", "to_channels": [3, 4], "gain_db": -6, "mute": true }] }));
    assert_eq!(r["points"], 2);
    {
        let rt = rt.lock().unwrap();
        let p = rt.grid.get(Address { slot_in: slot("VASIO8"), input: 1, slot_out: slot("VASIO32"), output: 3 }).unwrap();
        assert_eq!((p.db, p.mute), (-6.0, true));
        assert!(rt.log.lines.iter().any(|l| l.contains("| MCP ")), "{:?}", rt.log.lines);
    }
    let g = call(&s, "get_routing", json!({ "slot": "VASIO32" }));
    assert_eq!(g["count"], 2);
    assert_eq!(g["points"][0]["from"], "VASIO8.IN[1]");

    call(&s, "rename_channel", json!({ "slot": "VASIO32", "side": "output", "channel": 3, "name": "Stream L" }));
    assert_eq!(call(&s, "get_routing", json!({}))["points"][0]["to_name"], "Stream L");

    assert!(call_err(&s, "set_routes", json!({ "routes": [{ "from": "VASIO8", "from_channels": 9, "to": "VASIO32", "to_channels": 1 }] })).contains("has 8 inputs"));
    assert!(call_err(&s, "set_routes", json!({ "routes": [{ "from": "VASIO8", "from_channels": "1-3", "to": "VASIO32", "to_channels": "1-2" }] })).contains("same count"));
    assert!(call_err(&s, "run_command", json!({ "script": "Bogus(1).X = 2;" })).contains("not (fully) accepted"));
    let q = call(&s, "run_command", json!({ "script": "Point(VASIO8.IN[1],VASIO32.OUT[3]).dBGain = ?;" }));
    assert!(q["reply"].as_str().unwrap().contains("-6"), "{q}");

    call(&s, "preset_action", json!({ "preset": 5, "action": "store_all" }));
    call(&s, "preset_action", json!({ "preset": 5, "action": "rename", "value": "Show" }));
    let p = call(&s, "list_presets", json!({}));
    assert!(p["presets"].as_array().unwrap().iter().any(|x| x["preset"] == 5 && x["name"] == "Show" && x["points"] == 2), "{p}");

    call(&s, "clear_routing", json!({ "slot": "VASIO32" }));
    assert_eq!(call(&s, "get_routing", json!({}))["count"], 0);
    call(&s, "undo", json!({}));
    assert_eq!(call(&s, "get_routing", json!({}))["count"], 2);

    let res = rpc(&s, "resources/read", json!({ "uri": "nu-matrix://routing" }));
    assert!(res["contents"][0]["text"].as_str().unwrap().contains("VASIO8.IN[1]"));
    assert!(rpc(&s, "resources/read", json!({ "uri": "nu-matrix://docs/commands" }))["contents"][0]["text"].as_str().unwrap().contains("Point("));
    rt.lock().unwrap().stop();
}

#[test]
fn router_tools() {
    let (s, rt) = server("router");
    call(&s, "set_slot", json!({ "slot": "VASIO32", "online": true }));
    let a = call(&s, "router_add_node", json!({ "type": "device", "slot": "VASIO8" }));
    let b = call(&s, "router_add_node", json!({ "type": "device", "slot": "VASIO32" }));
    let m = call(&s, "router_add_node", json!({ "type": "mixer", "inputs": 3, "name": "Desk" }));
    let (a, b, m) = (a["node"]["id"].as_u64().unwrap(), b["node"]["id"].as_u64().unwrap(), m["node"]["id"].as_u64().unwrap());
    assert_eq!(call(&s, "router_add_node", json!({ "type": "device", "slot": "VASIO8" }))["already_on_canvas"], true);

    // Device → device: grid points.
    let w = call(&s, "router_connect", json!({ "from_node": a, "from_port": "1/2", "to_node": b, "to_port": "3/4", "gain_db": -3 }));
    assert_eq!(w["wire"]["grid_wire"], true, "{w}");
    let p = rt.lock().unwrap().grid.get(Address { slot_in: slot("VASIO8"), input: 0, slot_out: slot("VASIO32"), output: 2 }).unwrap();
    assert_eq!(p.db, -3.0);

    // Device → mixer → device: graph wires.
    let w1 = call(&s, "router_connect", json!({ "from_node": a, "to_node": m }));
    assert_eq!(w1["wire"]["grid_wire"], false);
    assert_eq!(w1["wire"]["to"]["label"], "Desk In 1");
    let w2 = call(&s, "router_connect", json!({ "from_node": m, "to_node": b, "to_port": "5/6" }));
    let wid = w2["wire"]["id"].as_u64().unwrap();
    call(&s, "router_update_wire", json!({ "wire": wid, "gain_db": -4.5, "mute": true }));
    let w = rt.lock().unwrap().router.graph.wire(wid as u32).cloned().unwrap();
    assert_eq!((w.gain_db, w.muted), (-4.5, true));
    assert!(call_err(&s, "router_connect", json!({ "from_node": m, "to_node": b, "to_port": "5/6" })).contains("Already connected"));

    call(&s, "router_update_node", json!({ "node": m, "mixer_mode": "average", "mixer_trim_db": -3, "mute": true }));
    let n = call(&s, "get_router", json!({}));
    let desk = n["nodes"].as_array().unwrap().iter().find(|x| x["id"] == m).unwrap();
    assert_eq!((desk["kind"]["mode"].as_str(), desk["kind"]["trim_db"].as_f64(), desk["muted"].as_bool()), (Some("average"), Some(-3.0), Some(true)));
    assert!(call_err(&s, "router_update_node", json!({ "node": a, "mixer_mode": "sum" })).contains("mixers only"));

    call(&s, "router_preset", json!({ "action": "save", "name": "Test setup" }));
    assert_eq!(call(&s, "list_router_presets", json!({}))["presets"], json!(["Test setup"]));

    call(&s, "router_delete", json!({ "node": m }));
    assert!(rt.lock().unwrap().router.graph.node(m as u32).is_none());
    call(&s, "undo", json!({ "target": "router" }));
    assert!(rt.lock().unwrap().router.graph.node(m as u32).is_some());
    call(&s, "router_mute_all", json!({ "on": true }));
    assert!(rt.lock().unwrap().router.graph.prefs.mute_all);
    rt.lock().unwrap().stop();
}

fn raw(port: u16, req: &str) -> String {
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn http_transport() {
    let (s, rt) = server("http");
    let h = nm_mcp::http::spawn(s, 0).unwrap();
    let (status, body) = nm_mcp::http::post(h.port, r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_status","arguments":{}}}"#).unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("VASIO8"));
    assert_eq!(nm_mcp::http::post(h.port, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap().0, 202);
    let evil = raw(h.port, "POST /mcp HTTP/1.1\r\nHost: evil.example\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    assert!(evil.starts_with("HTTP/1.1 403"), "{evil}");
    let origin = raw(h.port, "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    assert!(origin.starts_with("HTTP/1.1 403"), "{origin}");
    assert!(raw(h.port, "GET /mcp HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").starts_with("HTTP/1.1 405"));
    // Keep-alive: two requests on one connection.
    let mut c = std::net::TcpStream::connect(("127.0.0.1", h.port)).unwrap();
    let ping = r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#;
    let req = format!("POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{ping}", ping.len());
    c.write_all(format!("{req}{req}").as_bytes()).unwrap();
    c.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let mut buf = vec![0u8; 4096];
    let mut got = String::new();
    while got.matches("\"id\":2").count() < 2 {
        let n = c.read(&mut buf).unwrap();
        assert!(n > 0);
        got += std::str::from_utf8(&buf[..n]).unwrap();
    }
    drop(h);
    rt.lock().unwrap().stop();
}

# MCP server (AI assistants)

nu-matrix includes a [Model Context Protocol](https://modelcontextprotocol.io) server. With it,
an AI assistant such as Claude can read and change your routing:

* the devices and the engine status;
* routing points and channel names;
* preset patches;
* the Router canvas, including applications, mixers and plugins;
* the log.

Every change goes through the same command path as the windows. That means it is logged with the
source `MCP`, it shows up immediately in the grid and on the canvas, and it can be undone.

## Turn it on

In the app, open **Settings** (Ctrl+,) and tick **MCP server (AI assistants): On**. The default
port is 6990. The server then listens on `http://127.0.0.1:6990/mcp`; **Copy** puts the matching
Claude Code command on the clipboard.

The server is off by default. While it is on, any program running on this computer can change
your routing through it. It accepts connections only from this computer. It also refuses requests
whose `Host` or `Origin` is not local, so a web page cannot reach it.

## Connect a client

**Claude Code** (or any client that supports HTTP MCP servers):

```
claude mcp add --transport http nu-matrix http://127.0.0.1:6990/mcp
```

**Claude Desktop** (or any client that starts a stdio server): use the bridge `nm-mcp.exe`, which
the installer puts next to nu-matrix. It forwards stdio messages to the running app. In
`claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "nu-matrix": {
      "command": "C:\\Program Files\\nu-matrix\\nm-mcp.exe"
    }
  }
}
```

The bridge reads the port from `Documents\nu-matrix\nu-matrix.cfg` (`McpPort`), or you can give it
with `--port N`. If nu-matrix isn't running, or its server is off, every call returns an error that
says so.

**Without the app** (headless machines, scripts): `nm-matrix.exe` runs the engine without a window.
It can serve MCP itself:

* `nm-matrix --startup --mcp` serves MCP over stdio. The engine stops when the client disconnects,
  and status output goes to stderr.
* `nm-matrix --startup --mcp-port 6990` serves MCP over HTTP.

Don't run it on the same devices as the app.

## What the assistant can do

| Tool | |
|---|---|
| `get_status` | Engine state (rate, buffer, clock master, paused auto-restart) and every slot in use, with its errors |
| `list_slots`, `list_devices` | All 54 slots; the ASIO, WDM and MME devices of this PC and the slots they are in |
| `get_routing` | Routing points with gain, mute, phase and channel names, optionally for one slot |
| `set_routes`, `remove_routes`, `clear_routing` | Create, change or remove points. Channels are written as `"1-2"` or `[3, 4]`, and pair up in order |
| `rename_channel` | Name an input or output channel |
| `assign_device`, `set_slot` | Put a device in a slot; switch virtual slots online; choose the clock master; set colours |
| `list_presets`, `preset_action` | Preset patches: recall, apply, unapply, select, mute, gain, rename, store the whole routing |
| `get_router`, `router_add_node`, `router_connect`, `router_update_wire`, `router_update_node`, `router_delete`, `router_mute_all` | The Router canvas: add devices, applications, mixers, mappers and plugins; wire them; set gains, mutes, solos and mixer modes |
| `list_router_presets`, `router_preset` | Save and load Router presets |
| `list_plugins` | Scanned VST3 / VST2 / CLAP plugins |
| `run_command` | Any statement of the [command language](GUIDE.md#11-the-command-language) |
| `restart_engine`, `undo` | Restart the engine; undo or redo the last change to the grid or the Router |
| `get_log` | Recent log lines, optionally filtered |

**Resources:**
* `nu-matrix://status`
* `nu-matrix://routing`
* `nu-matrix://router`
* `nu-matrix://presets`
* `nu-matrix://log`
* `nu-matrix://docs/commands` (the command language reference)

**Prompts:**
* `set_up_routing`: plans and builds a setup from a description.
* `diagnose`: checks the engine, devices and log, and explains problems.

## Examples

You can ask things like:

* "What's routed to my headphones right now?"
* "Send the DAW on VASIO32 channels 1–2 to the speakers at −6 dB, and name them Music L/R."
* "Put Spotify through a compressor plugin into the stream mix."
* "Save this as a Router preset called Stream night."
* "Why is the Focusrite showing an error?"

A `set_routes` call looks like this:

```json
{
  "routes": [
    { "from": "ASIO32", "from_channels": "1-2", "to": "WIN1.OUT", "to_channels": "1-2", "gain_db": -6 },
    { "from": "WIN1.IN", "from_channels": 1, "to": "ASIO32", "to_channels": [1, 2], "gain_db": -3 }
  ]
}
```

## Protocol details

* **Revisions:** MCP 2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05. The server answers with the
  client's revision when it knows it.
* **HTTP:** Streamable HTTP without server-sent events. `POST /mcp` answers with `application/json`
  (`202` for notifications); `GET` returns 405. There are no sessions. Batches are accepted.
* **Tool results:** text plus `structuredContent`. Errors come back as `isError` results with a
  readable reason, so the assistant can correct its call.

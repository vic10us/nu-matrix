# Router (node canvas)

nu-matrix's implementation of the nu-router proof of concept (`D:\git\vic10us\nu-router`:
`node-router-ux-spec.md`, `node-router-mockup.html`). The Router window (main menu "Router (node
canvas)...", Ctrl+5) is a signal-flow canvas on the same engine, devices and routing grid as the
rest of nu-matrix. It does not replace the grid: the grid window keeps working, and both show the
same routing.

## Mapping in either mode

The Router is meant to replace the grid for mapping eventually; until then both are full editors
of the same routing. Choose the default in the main menu ("Routing view: Grid / Router");
Ctrl+4 and "Open Routing View On Startup" follow it, Ctrl+5 always opens the Router.

| Grid feature | In the Router |
|---|---|
| Every cross-point visible | Devices with routing are placed on the canvas automatically (Settings: "Place devices that have routing automatically") |
| Point gain, mute, phase | Wire gain / mute / phase (applied to all its points); "Edit channels…" on a wire edits each cross-point (add / remove, gain, mute, phase) |
| Cross-routing between single channels (e.g. L→R) | "Edit channels…", or unlink the pair and wire mono ports |
| Channel names | Port menu: Rename channel / Reset channel name (`Input/Output(...).Name`) |
| Talk Over / Monitor targets | Port menu: Talk over / Monitor this input or output |
| Preset patches 1–64 (select, recall, apply, unapply, mute, gain, name, comment, copy, paste, load, save) | "Patches" panel (same list and menus as the grid) |
| Store all / zone / point in the selected patch | "Store all routing in NN" (patch panel); "Store / Add wire to selected patch" (wire menu) |
| Load / save / reset routing | Preset menu → Routing (grid) |
| Undo / redo | Router undo covers grid points and the graph |

The grid cannot show routes through helpers, plugins or applications; channels that carry such
routes are marked `»` in the grid's channel labels.

Not in the Router yet: zone selection with copy / paste of point blocks (copy a whole setup with
router presets instead), and the grid's overview map.

## Design

| Layer | Crate | What it does |
|---|---|---|
| Model | `nm-graph` | Nodes (device, application, stereo join, mixer, 5.1 / 7.1 mapper, plugin slot, VST3 plugin), per-channel ports (mono or linked pairs), wires with gain / mute / solo, validation, conversions (dup / sum), feedback detection, processing order, path latency, templates, versioned JSON |
| Engine | `nm-engine::graph` | Graph stage around the cross-point mixer: node processing in order, wire gains ramped over one block, peak meters per buffer. `pre` runs after the slot inputs are gathered, `post` adds node outputs into the mixer outputs |
| Runtime | `nm-runtime::router` | Compiles the graph into an engine plan, keeps device nodes in sync with the slots, derives device-to-device wires from the grid, application capture streams, autosave, undo / redo, presets |
| Audio | `nm-audio::process` | Programs with audio sessions; per-process loopback capture (`VAD\Process_Loopback`) |
| Plugins | `nm-plugins` | VST3, VST2 and CLAP: discovery (probe in a child process, cached), instances, processing, state, editor windows (one shared window shell) |
| UI | `nm-app` (`router_view.rs`, `router_canvas.rs`, `plugins.rs`) | Window, palette, canvas, menus, first-launch screens, plugin instance management |

**Device-to-device wires are grid cross-points.** A wire between two devices is written as
`Point(...)` commands (logged and undoable like every grid edit) and is derived back from the
grid on every change: a pair-to-pair wire is two points (L→L, R→R), mono-to-pair two points
(dup), pair-to-mono two points at −6 dB each (sum). Points that do not follow these layouts
show as one "custom" wire (gain marked `*`); editing its gain shifts all of its points together.
Mute on such a wire is the grid's mute flag; node mute, solo and Mute all silence grid points
through an engine-side mask, so they never change the grid or the presets; the grid window shows
those points as muted with an outline. Removing a device node removes its routing as well (every
grid point to or from its channels, undoable): the canvas shows all grid routing of running
devices, so a device that kept its points would be placed again.

**Wires that touch a helper, plugin or application node** live in the graph and run in the
engine's graph stage. Removed wires and nodes stay in the plan, muted, for 80 ms so they fade out
instead of clicking; preset switches use the same path.

**Threads.** The UI thread never waits: plugins load, run their editors and save state on a
dedicated plugin-host thread (editor windows are not owned by the Router window, which would tie
the threads' input together); application capture opens on worker threads; program and device
lists are built in the background; the engine starts after the window is up and restarts run on a
worker thread (`Runtime::defer_restarts`), frames showing "Starting the audio engine…" meanwhile.

**Headless engine.** `nm-matrix` loads the same graph file and runs helpers and application
sources; it hosts no plugins, so plugin nodes pass their input through there.

**Files.** `Documents\nu-matrix\nu-matrix-router.json` (graph, autosaved 0.4 s after a change),
`router-presets\<name>.json` (graph + grid points, shareable), `plugin-cache.json` (scan results).
A file from a newer format version is refused with a message and not overwritten.

## Spec coverage

| Spec item | Status | Notes |
|---|---|---|
| Node canvas with hardware, virtual and application devices | done | Palette: configured hardware, unassigned ASIO drivers / Windows endpoints (assigned to a free slot on drop), VASIO / VAIO / VBAN slots, running programs |
| Per-channel ports, linked stereo pairs, link / unlink (right-click a port) | done | Per device: node menu "Channels: Stereo pairs / Mono"; default for new devices in Settings. Link / unlink also works on wired ports (wires move with the channels). Unwired ports collapse into "N more" above 6 ports |
| Per-wire gain (pill, popup, wheel), mute, solo, delete; Σ on summed inputs | done | |
| Validation on drop with a reason; dup / sum conversion tips and toasts | done | |
| Drag from either side; drop on node body (first compatible port); drop on empty canvas (quick-add menu) | done | |
| Rewire by dragging a wire's end (the 26 px of wire next to a port): drop on a port or node to move it there, anywhere else to delete the connection, Esc before releasing to cancel; gain, mute, solo, phase and MIDI bindings move with it | done | |
| Control points on wires: drag a wire to bend it (adds a point), drag a point to move it, double-click a wire to add one and a point to remove it, or click a point and press Delete; wire menu: Add / Remove control point, Straighten | done | The wire passes smoothly through its points and stays horizontal at the ports. Points are canvas positions saved with the wire (also for device-to-device wires), kept when the wire is rewired, and undoable. Panning starts on empty canvas only |
| Feedback warning on wires that close a loop through helpers | done | The engine breaks the loop with a one-block delay |
| Built-in helpers: stereo join, mixer (sum, average, pick one, priority with ducking; per-input mute / solo; trim), 5.1 and 7.1 mapper | done | Mixer default trim −6 dB (the mockup's headroom finding); 2–16 inputs |
| Plugin editor windows are owned by the Router window (stay above it; the main window is not raised) | done | Closed with the Router window |
| Plugin hosting: VST3, VST2, CLAP. Scan (child process, failures skipped with a warning), palette (format shown), splice into a wire, slots, bypass, latency, state in the graph, editor windows with Bypass | done | Tested with FabFilter (all three formats), Supertone Clear and SonoBus (VST3 / VST2), Viator (VST3). VST2 is hosted through its binary interface (no SDK); Steinberg no longer licenses VST2, so shipping VST2 hosting is a distribution decision. AAX: not supported (Avid only lets approved hosts load AAX plugins). A plugin that crashes inside `process` takes the app down (in-process hosting) |
| Plugin states Active / Bypassed / Missing / Crashed (process errors) | done | Failed plugins pass signal through |
| Live meters on wires (segmented tube, stereo lanes, peak hold) and ports; Full / Reduced / Off | done | |
| Gain labels: hover / non-zero / always | done | |
| Mute / solo on nodes and wires, Mute all (Ctrl+Shift+M) | done | |
| "No signal" on the first silent wire after 3 s, downstream wires grey; sticky CLIP | done | |
| Status bar: path latency, warnings, drops, DSP load | done | Latency = 2 engine blocks + plugin latency (device-reported latency not included) |
| Highlight on select | done | |
| MIDI learn on the canvas: wire gain / mute / solo / phase, node mute / solo / bypass, mixer trim / pick / per-input mute and solo, Mute all, router presets | done | Right-click menus → MIDI learn; Settings → MIDI bindings (PTT, Omni, Feedback, re-learn, delete). Uses the MIDI input / output devices of M.I.D.I. Mapping. Faders: wire gain −60…+12 dB, mixer trim −30…+12 dB. Bindings are saved in the graph (and in router presets) |
| Zoom: toolbar (−, 100 %, +, Fit), keys (+, −, 0, F), mouse wheel per notch with an adjustable step (Settings, 2–25 %) | done | |
| Applications: sessions refresh every 3 s, Rescan, Add… (any program with a window, or a program file; captured whenever it runs) | done | |
| Keyboard: Tab / Shift+Tab between nodes, C connect menu, Delete, M, S, arrows move, Ctrl+Z / Ctrl+Y, F fit, Esc | done | |
| Undo / redo of every canvas change | done | Snapshots of graph + grid |
| Top bar: presets, clock source (master slot), rate, buffer | done | Rate / buffer restart the engine (internal-clock settings) |
| Engine in the tray, window is a view, autosave, start with Windows | done | Existing nu-matrix tray / startup |
| Presets (save / load / share files) and the five templates with device roles | done | |
| First launch: virtual device status, devices and starting point, canvas with a pulsing first port | done | nu-matrix does not install a driver; it reports whether the VB-Audio Matrix virtual devices exist |
| Missing devices kept grey with their wires; remap to another device (node menu) | done | |
| Rename nodes (double-click or menu) | done | |
| Leader line from a plugin window to its node | not done | The editor is a native window outside the canvas |
| Screen-reader labels on canvas items | not done | The canvas is custom-painted; egui widgets (palette, menus, dialogs) are accessible |
| Touch input | not checked | |
| Virtual audio driver of our own | not done | Uses the VB-Audio Matrix virtual devices (VAIO, VASIO); see the deployment notes |
| Network audio | n/a | VBAN slots are available as virtual devices |

## Testing

* Unit tests: `nm-graph` (grid mapping, validation, feedback, splice, latency, JSON, device
  resync, templates), `nm-engine::graph` (plugin path with gain ramps, mixer modes, downmix),
  `nm-runtime::router` (compile, fade-out), `tests/runtime.rs::router_canvas_edits_grid_and_graph`
  (commands, gain, helper plan, solo mask, presets, undo).
* `cargo run -p nm-plugins --example plugin_try` runs every installed VST3 / VST2 / CLAP plugin offline
  (buses, latency, output, state save / restore).
* `cargo run -p nm-audio --example apps [exe]` lists programs and captures one (a process playing a
  0.25 DC level was captured at 0.2500).
* `cargo run -p nm-graph --example sample <exe> <plugin> <cid>` writes a test canvas; with
  `NM_APP_DIR` / `NM_MAPPING_PREFIX` / `NM_OPEN=router` the app runs it on private virtual slots
  (application capture → mixer → Pro-Q 4 → VASIO512 with live meters, editor opened and closed).

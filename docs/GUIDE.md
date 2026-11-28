# nu-matrix setup and configuration guide

This guide takes you from installation to a working setup. It explains the main window, devices,
the clock, the routing grid, the Router canvas, VBAN networking, MIDI control and the command
language, and ends with complete examples and troubleshooting.

* [1. Concepts](#1-concepts)
* [2. Install](#2-install)
* [3. The main window](#3-the-main-window)
* [4. Adding devices](#4-adding-devices)
* [5. Clock, sample rate and buffers](#5-clock-sample-rate-and-buffers)
* [6. Routing in the grid](#6-routing-in-the-grid)
* [7. Routing on the Router canvas](#7-routing-on-the-router-canvas)
* [8. Example setups](#8-example-setups)
* [9. VBAN (audio and commands over the network)](#9-vban-audio-and-commands-over-the-network)
* [10. MIDI control](#10-midi-control)
* [11. The command language](#11-the-command-language)
* [12. Tray, startup, files and backups](#12-tray-startup-files-and-backups)
* [13. Running without a window (nm-matrix)](#13-running-without-a-window-nm-matrix)
* [14. Troubleshooting](#14-troubleshooting)

## 1. Concepts

**Slots.** nu-matrix has 54 fixed *slots*. Each one holds one device, and its name is the slot's
address everywhere: in the grid, in presets and in commands.

| Group | Slots | Channels | Holds |
|---|---|---|---|
| ASIO Devices | ASIO32, ASIO512, ASIO256A, ASIO256B, ASIO128, ASIO64A, ASIO64B | 32 … 512 in and out | An ASIO driver (audio interfaces) |
| | CLOCK | – | The internal clock |
| Windows Devices | WIN1.IN … WIN8.IN, WIN1.OUT … WIN8.OUT | 8, one direction | A Windows recording or playback device |
| | WIN32.IN / .OUT, WIN64.IN / .OUT | 32 / 64, one direction | Multichannel Windows devices |
| VAIO | VAIO1 … VAIO8 | 8 | The VB-Audio Matrix VAIO virtual Windows devices |
| VBAN Streams | VBAN1 … VBAN8, VBAN64, VBAN128 | 8 / 64 / 128 | Network streams |
| Virtual ASIO | VASIO8, VASIO32, VASIO64A, VASIO64B, VASIO128, VASIO256A, VASIO256B, VASIO512 | 8 … 512 | Virtual ASIO devices that DAWs and other ASIO programs connect to |

The slot size is the most channels it can carry. A device with fewer channels uses the first ones.

**Points.** Routing is a matrix of *points*. A point connects one input channel of a slot to one
output channel of a slot, with its own gain (−60 … +12 dB), mute and phase reversal. Any input can
feed any number of outputs, and an output sums every point that feeds it.

**The master clock.** One device clocks the engine: an ASIO driver, a Windows device, or the
internal clock (CLOCK). The others follow it through buffers. nu-matrix does not resample, so every
device should run at the engine's sample rate.

**Grid and Router.** The *routing grid* shows the points as a table. The *Router* shows the same
routing as a signal-flow canvas, and adds things a matrix cannot express: per-program capture,
mixers, channel mappers and VST3 / VST2 / CLAP plugins. Both edit the same routing; use whichever
suits the task.

## 2. Install

Download `nu-matrix-<version>-x64-setup.exe` from the
[releases](https://github.com/vic10us/nu-matrix/releases) and run it. It needs Windows 10 or 11
(x64) and administrator rights.

| Component | Contents |
|---|---|
| nu-matrix application and engine | `nu-matrix.exe` (the app) and `nm-matrix.exe` (engine without a window); always installed |
| Virtual ASIO driver → For 64-bit hosts | `nm_vasio.dll`: the *nu-matrix VASIO* devices for 64-bit DAWs |
| Virtual ASIO driver → For 32-bit hosts | `x86\nm_vasio.dll`: the same devices for 32-bit hosts |

Leave the driver unselected if you don't need virtual ASIO devices. If a DAW has the driver loaded
during an update or uninstall, Setup asks for a restart.

**First start.** If you have VB-Audio Matrix settings in `Documents\VBAudioMatrix`, nu-matrix
imports them (read only) on its first start, including the preset patches. Otherwise it starts with
the internal clock and VASIO8 online. Settings live in `Documents\nu-matrix` and are kept when you
uninstall.

**Next to VB-Audio Matrix.** nu-matrix can be installed alongside VB-Audio Matrix, but the two
should not use the same devices. While VB-Audio Matrix runs, nu-matrix does not start its engine
and shows *"VB-Audio Matrix is running…"* with a **Start Audio Engine anyway** button. Even then it
skips the ASIO drivers VB-Audio Matrix is configured with.

## 3. The main window

![Main window](images/main-window.png)

The header shows, from left to right:

* the **☰** menu;
* the total inputs and outputs, and the version;
* **Talkback** and **Monitor** switches:
  * Talkback replaces a chosen channel with the talkback input;
  * Monitor copies a chosen channel to the monitor outputs.

  Choose the slots in Settings and the channels in the grid headers;
* the **DSP** load;
* the engine's sample rate and buffer, or *Audio Engine Stopped*;
* **VBAN**, which opens the network settings (green while VBAN is on);
* **?**, which shows the version and the settings folder.

Below are the slot panels, grouped by kind. Each panel shows:

* the slot name;
* **Master** (hardware slots) or **Online** (virtual slots);
* a colour swatch, which also colours the slot in the grid and on the canvas;
* the device, or a hint such as *Ctrl+click here to select a device*;
* the sample rate and buffer;
* channel meters.

Errors appear in red in the panel, with the full message in its tooltip.

**Main menu (☰)**

| Item | Shortcut | |
|---|---|---|
| Restart Audio Engine | Ctrl+R | Reopens every device |
| Restart the Audio Engine Automatically (Master Device) | | Restarts when a device asks for a reset or comes back |
| Load / Save Settings… | | Whole configuration (devices + routing) |
| Import the Last Settings of VB-Audio Matrix | | Read only |
| Load / Save / Reset Grid Settings Only… | | Routing only |
| Reset All Settings | | |
| System Tray, Run on Windows Startup, Show the Window on Startup | | See [section 12](#12-tray-startup-files-and-backups) |
| Open Routing View On Startup; Routing view: Grid / Router (node canvas) | | Which view Ctrl+4 opens |
| Always on Top | | |
| Log / Command Line… | Ctrl+0 | |
| Settings… | Ctrl+, | |
| Routing Grid… | Ctrl+4 | Opens the default routing view |
| Router (Node Canvas)… | Ctrl+5 | |
| MIDI Mapping… | Ctrl+3 | |
| VBAN Options (VB-Audio Network)… | Ctrl+1 | |
| Shut Down | | Stops the engine and quits |

Closing the window with the tray enabled only hides it; the engine keeps running.

## 4. Adding devices

### Hardware: ASIO and Windows devices

1. **Ctrl+click** the device line of a free slot, or right-click the panel and choose
   **Select an ASIO Device…** or **Select a Device…**. Use an ASIO slot for an ASIO driver, a
   WINn.IN slot for a recording device, and a WINn.OUT slot for a playback device.
2. Pick the device in the list. Windows devices are listed with their channel count and rate. Use
   **Refresh** after plugging something in. Choose **-none-** to clear the slot.

The device opens straight away, or when the engine restarts.

Right-click a panel with a device for more options:

* **Device Master**: makes this device the clock.
* **Remove Device**.
* **Reopen the Device**.
* **Open ASIO Control Panel…**: the driver's own settings, such as its buffer size.
* **Ignore Re-synchronization Requests from the Driver**: for ASIO drivers that keep asking for
  resyncs.
* **Open Windows Sound Settings…** (Windows slots).
* **Change Color**.

The device list in the window offers WDM (WASAPI) devices. To use the MME or KS interface instead,
assign the device with a command (see [section 11](#11-the-command-language)):

```
Slot(WIN1.OUT).Device.MME = "Speakers (Realtek(R) Audio)";
Slot(WIN2.IN).Device.KS = "Microphone (USB Audio)";
```

WDM devices are shared with other programs by default. To open them in exclusive mode for lower
latency, enable **WDM inputs / outputs in exclusive mode** in Settings.

### Virtual devices

Virtual slots have no device to choose; they are switched **Online** instead. **Ctrl+click** the
*Online* pill, or right-click the panel and choose **Set Online / Set Offline**.

* **VASIO** – virtual ASIO devices for DAWs and other ASIO programs. Install the *Virtual ASIO
  driver* component. Programs then see the devices *nu-matrix VASIO-8*, *-32*, *-64A*, *-64B*,
  *-128*, *-256A*, *-256B* and *-512*. Each device belongs to the slot with the same name:
  * what the program plays arrives at the slot's **inputs**;
  * the slot's **outputs** are the program's inputs.

  VASIO8 accepts four programs at once; VASIO32, VASIO64A and VASIO64B two; the others one. The
  program must use the engine's sample rate. The devices also work with VB-Audio Matrix's engine.
* **VAIO** – virtual Windows playback and recording devices ("VBMatrix In / Out"). They need VB-Audio
  Matrix's VAIO driver; nu-matrix uses it but doesn't install it.
* **VBAN** – network streams; see [section 9](#9-vban-audio-and-commands-over-the-network).

You can also add devices from the Router's palette: drag a device from *Add a device* or *Enable a
virtual device* onto the canvas, and nu-matrix assigns it to a free slot.

## 5. Clock, sample rate and buffers

![Settings window](images/settings.png)

**Settings** (Ctrl+,) lists every slot with its master state, colour, channel counts, sample rate,
buffer, and status. Status shows *Running*, *Running (Master)*, *OFF* or the error. The **Delay**
column adds a fixed delay to a slot's outputs, for example to line up speakers with a video
feed. The delay can be up to the *Maximum output delay* (500 … 5000 ms).

To choose the clock, click **Master** on a slot. Use a hardware interface when you have one; it
gives the most stable timing. Use CLOCK (*Sync by Internal Clock*) when everything is virtual or
when no device should lead.

| Option | Default | Notes |
|---|---|---|
| MME / WDM / KS buffer | 1024 / 512 / 512 | Per-interface buffer in samples. Lower = less latency, more risk of drop-outs |
| ASIO buffer | 0 | 0 = use the size set in the driver's control panel |
| Internal clock buffer | 512 | 64 … 2048, used when CLOCK is master |
| Preferred sample rate | 48000 Hz | The engine rate when the master can run at it |
| Virtual ASIO sample format | Float32LSB | Int32LSB for programs that need integer samples |
| WDM inputs / outputs in exclusive mode | off | |
| Maximum output delay | 500 ms | Range of the Delay column |
| Talkback input slot, Channel | – | The input the Talkback button talks from |
| Monitor output slot, Channels | – | Where the Monitor button sends the monitored channel |
| Preset patch subfolder | PresetPatch | Folder of the 64 grid presets |

Click **Apply and Restart Audio Engine** to apply the options. Changing the master or a device opens
the devices again.

**Every device should run at the engine rate.** A device that runs at a different rate shows
*device at 44100 Hz, engine at 48000 Hz*. Set the rate in its driver panel or in Windows Sound
settings → device → Advanced.

## 6. Routing in the grid

![Routing grid](images/grid.png)

Open the grid with **Routing Grid…** (Ctrl+4). Inputs are rows and outputs are columns, grouped and
coloured by slot. The example above shows these points:

* VASIO32 inputs 3–4 (*Voice L/R*) → VASIO8 outputs 3–4 at 0 dB;
* VASIO8 inputs 1–2 (*Return*) → VASIO32 outputs 1–2 at −3 dB;
* two muted points at −10 dB.

*» Music L/R* marks channels that are routed through the Router (through a mixer and a plugin),
which the grid can't show as points.

**Mouse**

| Action | Effect |
|---|---|
| Double-click an empty cell | Adds a point at 0 dB |
| Double-click a point | Removes it |
| Mouse wheel on a point | Gain ±3 dB (or ±1 dB: *Options → Mouse Wheel Step*) |
| Mouse wheel on an empty cell | Adds a point |
| Click / drag | Selects a cell / a zone (a block of points) |
| Mouse wheel on the headers, Shift+wheel | Scrolls vertically / horizontally |
| Click or drag the overview map (top left) | Jumps to that part of the grid |
| Ctrl+Z / Ctrl+Y | Undo / redo |

**Right-click a cell** to:

* set the gain from +6 to −6 dB, or raise or lower it by 1 or 3 dB;
* mute the point, reverse its phase, or reset it;
* reset the row, the column or the zone;
* copy and paste zones;
* store the point, the zone or the whole grid in the selected preset.

With a zone selected, gain, mute and phase apply to every point in it.

**Right-click a channel header** to:

* make it the **Talk Over** or **Monitor** channel, marked T or M;
* reset the row or column.

To name channels, use the Router's port menu (*Rename channel*) or the `Input(…).Name` command.
Names show in the grid and on the canvas.

**Options** menu:

* Mini, Standard or Big grid;
* swap rows and columns;
* mouse-wheel step and direction;
* show or hide the preset list;
* *Mouse Control on the Selected Preset Only*.

**File** menu: load, save or reset the routing.

### Preset patches

The list on the right holds 64 preset patches. A patch stores a set of points (zones or single
points) with their own master gain. Click a patch to select it. Double-click it to **recall** it:
its points replace the matching part of the grid.

**Right-click a patch** to:

* **Recall**, **Apply** (add its points), **Unapply** or **Mute** it;
* set its gain with the slider (−60 … +12 dB);
* rename it and edit its comment;
* **Update** it with the current grid;
* copy and paste it;
* **Save Preset As…** or **Load Preset…** a file.

Patches can also be triggered by MIDI and by commands.

## 7. Routing on the Router canvas

![Router canvas](images/router.png)

Open the Router with **Router (Node Canvas)…** (Ctrl+5). [docs/ROUTER.md](ROUTER.md) is the
complete reference; this section covers the essentials.

**Top bar**

* **Preset**: templates and your saved setups.
* **Undo** / **Redo**.
* **Clock**: the master device.
* **Rate** and **Buffer** for the internal clock. Changing either restarts the engine.
* **Mute all**.
* Zoom, **Fit**, **Settings**, **Patches** (the grid's preset list), **Open grid**.

**Palette (left)**

* **Hardware** and **Virtual**: devices already in slots. *Add a device* and *Enable a virtual
  device* list the rest.
* **Applications**: programs that play audio right now. **Add…** adds any program, even one that
  isn't running yet; it is captured whenever it runs.
* **Helpers**:
  * **Stereo join**: two mono channels into a pair.
  * **Mixer**: sum, average, pick one, or priority with ducking; 2–16 inputs and a trim.
  * **5.1 / 7.1 mapper**: down-mixes to stereo.
  * **Plugin slot**: an empty slot for a plugin.
* **Plugins**: VST3, VST2 and CLAP plugins found in the standard folders. **Rescan folders** finds
  new ones. Extra folders can be added with the `VST_PATH` and `CLAP_PATH` environment variables.

Drag an item onto the canvas to add it. Type in *Search devices and plugins* to filter.

**Wiring**

* Drag from an output port to an input port. Ports are stereo pairs by default; right-click a port
  to unlink it into mono channels.
* Dropping a wire on a node connects it to the first free compatible port. Dropping it on empty
  canvas opens a quick-add menu.
* A wire that can't work is refused, with the reason. Mono-to-stereo and stereo-to-mono
  conversions are made for you (duplicate / sum at −6 dB).
* Drag the end of a wire, close to its port, to move it elsewhere. Drop it on empty canvas to
  delete it, or press Esc to cancel.
* Drag the middle of a wire to bend it around nodes; this adds a control point. Double-click a
  point, or click it and press Delete, to remove it.

**Wire controls:** click the gain pill or use the mouse wheel to change the gain. Right-click a
wire for:

* **Edit gain…**, **Mute wire**, **Solo wire**, **Reverse phase**;
* **Edit channels…**, to edit the individual channel points behind the wire;
* **Add plugin node here** (inserts a plugin into the wire);
* **MIDI learn**, control points, **Delete connection**.

**Node controls:** **M** (mute), **S** (solo), **×** (delete) and, for plugins, **Bypass** and
**Open editor**. Right-click a node to rename it, connect it from a menu (C), show only wired ports,
switch between stereo pairs and mono, or choose another plugin.

**Keyboard:**

| Key | Action |
|---|---|
| Tab / Shift+Tab | Next / previous node |
| C | Connect from a menu |
| M / S | Mute / solo |
| Delete | Delete the selection |
| Arrow keys | Move the selected node |
| F, +, −, 0 | Fit, zoom in, zoom out, 100 % |
| Ctrl+Z / Ctrl+Y | Undo / redo |
| Ctrl+Shift+M | Mute all |

Wires between two devices are grid points, so they also appear in the grid. Wires that pass through
an application, helper or plugin run in the Router's own stage and are marked `»` in the grid.

**Meters and status.** Wires show live level meters. The status bar shows each path's latency, and
warnings such as *No signal from X*, *Clipped on X*, *Feedback loop on X* or *X is missing*. It also
shows drop-outs and DSP load.

**Presets and templates.** The Preset menu has five templates:

* Blank
* Voice chat
* Streaming
* Podcast and recording
* Mic processing

*Save current setup as preset…* saves the canvas together with its grid points to
`Documents\nu-matrix\router-presets`. You can copy those files to another PC.

**Settings (canvas)**

* meter detail;
* when gain labels show;
* the mouse-wheel zoom step;
* stereo or mono ports for new devices;
* "No signal" marks;
* automatic placement of routed devices;
* the list of MIDI bindings;
* the first-launch screens;
* plugin rescans.

## 8. Example setups

### Example 1 – Streaming: browser and DAW through an EQ into OBS

This is the setup in the Router screenshot above.

* **VASIO32** is the DAW: it plays music on outputs 1/2 and the voice on 3/4.
* **VASIO8** is what OBS (or another ASIO-capable streaming program) records.

1. Install the virtual ASIO driver. Switch **VASIO32** and **VASIO8** online by Ctrl+clicking
   *Online*.
2. Make **CLOCK** the master and set the rate to 48 kHz (Router top bar, or Settings).
3. In the DAW, choose the ASIO device **nu-matrix VASIO-32** at 48 kHz.
4. In OBS, record from **nu-matrix VASIO-8** (with an ASIO source plugin).
5. Open the Router (Ctrl+5) and build the graph:
   * Drag **Opera GX** (or your browser) from *Applications*, and a **Mixer** and **Pro-Q 4** (or
     any EQ) from the palette.
   * Wire Browser → Mixer *In 1* and set that wire to −6 dB with the mouse wheel.
   * Wire VASIO32 *1/2* → Mixer *In 2*.
   * Wire Mixer *Out* → Pro-Q 4 *In*, and Pro-Q 4 *Out* → VASIO8 *1/2*.
   * Wire VASIO32 *3/4* → VASIO8 *3/4*. The voice goes straight to OBS, with no EQ.
6. Click **Open editor** on Pro-Q 4 to shape the music.
7. Save the setup: **Preset → Save current setup as preset…**.

Optionally, send OBS's return (VASIO8 inputs 1/2) back to the DAW's cue inputs (VASIO32 outputs
1/2) at −3 dB. In the grid screenshot this is the pair of −3 dB points.

You can build the same direct device routes from commands, for example from the Log window:

```
Point(VASIO32.IN[3..4],VASIO8.OUT[3..4]).dBGain = 0;
Input(VASIO32.IN[3]).Name = "Voice L";
Input(VASIO32.IN[4]).Name = "Voice R";
```

### Example 2 – Audio interface + Windows devices

You want a USB interface on ASIO as the clock, the Windows speakers as a second output, and a
headset microphone mixed into the interface's outputs.

1. Ctrl+click **ASIO32** → choose the interface's ASIO driver. Click its **Master** pill.
2. Ctrl+click **WIN1.OUT** → choose *Speakers*. Ctrl+click **WIN1.IN** → choose the headset
   microphone.
3. Set the speakers and headset to the interface's rate in Windows Sound settings → Advanced.
4. In the grid:
   * double-click ASIO32 IN 1 × WIN1.OUT 1 and ASIO32 IN 2 × WIN1.OUT 2 (interface inputs to the
     speakers);
   * double-click WIN1.IN 1 × ASIO32 OUT 1 and WIN1.IN 1 × ASIO32 OUT 2 (mic to both of the
     interface's outputs);
   * scroll on the mic points to −6 dB.
5. Right-click the zone of these points → **Store the Zone in the Selected Preset**. Name the patch
   (right-click → *Edit Name*), for example "Desk".

### Example 3 – Send audio to another PC with VBAN

1. On this PC, open **VBAN** (Ctrl+1).
   * Turn **VBAN is OFF** to on.
   * In *Outgoing Streams*, on **Stream1**, enter the other PC's IP address, keep port 6980, set
     *Ch* to 2 and click **On**.
2. Ctrl+click **VBAN1** online. Route what you want to send to VBAN1 outputs 1–2, for example ASIO32
   IN 1–2 → VBAN1 OUT 1–2.
3. Click **Restart Audio Engine**.
4. On the other PC (nu-matrix, VB-Audio Matrix, Voicemeeter or another VBAN receiver), enable an
   incoming stream named **Stream1** from this PC's IP address.

Receiving works the other way round:
* turn the incoming **Stream1** on, with the sender's IP in *IP Address From*;
* VBAN1's **inputs** then carry the stream.

### Example 4 – Remote control

Turn VBAN on and switch the **Command1** incoming stream on. nu-matrix then accepts commands as
VBAN-TEXT packets on UDP 6980. The Command1 stream is open to any computer that can reach that port,
so only enable it on a trusted network.

Here is a minimal Python sender:

```python
import socket, struct
def vban_text(cmd, host, stream=b"Command1", port=6980):
    pkt = b"VBAN" + bytes([0x40, 0, 0, 0x10]) + stream.ljust(16, b"\0") + struct.pack("<I", 0) + cmd.encode()
    socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(pkt, (host, port))

vban_text("PresetPatch[2].Recall;", "192.168.1.20")
vban_text("Point(ASIO32.IN[1],WIN1.OUT[1]).Mute = 1;", "192.168.1.20")
```

For hands-on control, use MIDI. For example, for a push-to-talk pedal:
1. In **MIDI Mapping**, choose the pedal's MIDI input.
2. Click **Learn** on *Preset 3 Mute*, then press the pedal.
3. Right-click the item and choose **Push-to-Talk**. The item acts on press and again on release,
   so the patch is muted only while the pedal is held (a cough button).

## 9. VBAN (audio and commands over the network)

![VBAN configuration](images/vban.png)

**VBAN Options** (Ctrl+1, or the VBAN button in the header).

* **VBAN is ON / OFF** switches all VBAN networking. The line below it shows whether the command
  input is active.
* **Incoming Streams**: Stream1–10 feed slots VBAN1–8, VBAN64 and VBAN128. Each row has:
  * **On**;
  * the **Stream Name** (it must match the sender's);
  * **IP Address From** (only packets from this address are accepted);
  * **Port**;
  * **Net Quality**: *Optimal* has the least latency; *Slow* and *Very Slow* buffer more for busy
    networks.

  When a stream receives, the status shows *Receiving (N packets)*.
* **MIDI1** carries MIDI over VBAN into the MIDI mapping.
* **Command1** is the VBAN-TEXT command input; see [section 11](#11-the-command-language).
* **Outgoing Streams**: Stream1–10 are fed by the same slots. Each row has **IP Address To**, port,
  sample rate, channel count (**Ch**), **Format** (PCM 8/16/24/32 bit, Float 32/64) and Net Quality.

A VBAN slot carries audio when VBAN is on, the slot is Online and its stream is On. An outgoing
stream also needs an IP address. Streams run at the engine's sample rate. Changes take effect when
the engine restarts.

## 10. MIDI control

![MIDI mapping](images/midi.png)

**MIDI Mapping** (Ctrl+3):

* **MIDI input device** and an **Additional MIDI input device**.
* **MIDI output device (feedback)**, which can light up the LEDs of a controller.
* **MIDI map name**.

To map a control, click **Learn** on an item and move the control; the learned message appears
(for example *CC 7 ch1*). **F** sends feedback for the item. Right-click an item for
**Push-to-Talk** (it also acts on release), **Omni** (any MIDI channel), **Disabled** and **Clear**.

The items are:
* previous / next preset;
* recall, apply, mute, phase and gain of the selected preset;
* recall, apply, mute, phase and gain of each of the 64 presets.

Gain items are faders.

On the Router canvas, right-click a wire, node, mixer or **Mute all** → **MIDI learn** to bind its
gain, mute, solo, phase or bypass. Router presets can be bound too. These bindings are listed under
Router **Settings → MIDI bindings…**.

## 11. The command language

The **Log / Command Line** window (Ctrl+0) shows everything the engine does: device starts, errors,
restarts and every routing change. It also accepts commands. Type one or more statements and press
**Send** or Ctrl+Enter. The same language works over VBAN-TEXT, from MIDI scripts and with
`nm-matrix`. It is compatible with VB-Audio Matrix's.

Every statement ends with `;`.

* `=` sets a value; `+=` and `-=` change it.
* `= ?` asks for the value; the answer is logged as `=> …`.
* `[a..b]` addresses a range of channels.
* Errors are logged as `*** Request Error ***`, `*** Unknown request ***` or `*** Unsupported ***`.

**Points and zones**

```
Point(ASIO32.IN[1],WIN1.OUT[1]).dBGain = 0;        create / set a point
Point(ASIO32.IN[1],WIN1.OUT[1]).dBGain += 3;
Point(ASIO32.IN[1],WIN1.OUT[1]).Mute = 1;
Point(ASIO32.IN[1],WIN1.OUT[1]).Phase = 1;
Point(ASIO32.IN[1],WIN1.OUT[1]).Reset;             remove it
Point(VASIO8.IN[1..2],VASIO8.OUT[1..2]).dBGain = ?;  query
Zone(ASIO32.IN[1],WIN1.OUT[1]:ASIO32.IN[8],WIN1.OUT[8]).dBGain = -6;
Zone(ASIO32.IN[1],WIN1.OUT[1]:ASIO32.IN[8],WIN1.OUT[8]).Reset;
```

**Channel names**

```
Input(ASIO32.IN[1]).Name = "Mic";
Output(WIN1.OUT[1]).Reset = 1;
```

**Preset patches**

```
PresetPatch[1].Recall;      PresetPatch[1].Apply;      PresetPatch[1].Unapply;
PresetPatch[1].Select;      PresetPatch[1].Gain = -3;  PresetPatch[1].Mute = 1;
PresetPatch[1].Name = "Live";
PresetPatch[1].SaveAs = "C:\presets\live.xml";
PresetPatch[1].Load = "C:\presets\live.xml";
```

**Slots and devices**

```
Slot(ASIO32).Device.ASIO = "Focusrite USB ASIO";
Slot(WIN1.IN).Device.WDM = "Microphone (USB Audio)";
Slot(WIN1.IN).Device = "";             remove the device
Slot(ASIO32).Master = 1;               Slot(CLOCK).Master = 1;
Slot(VASIO8).Online = 1;
Slot(VBAN1).Color = 2;
```

**Application**

```
Command.Restart;   Command.Shutdown;   Command.Show = 0;
Command.Save = "C:\setups\studio.xml";       Command.Load = "C:\setups\studio.xml";
Command.SaveGrid = "C:\setups\grid.xml";     Command.LoadGrid = "C:\setups\grid.xml";
Command.ResetGrid;
Undo;   Redo;
```

### AI assistants (MCP)

nu-matrix also has a Model Context Protocol server, so Claude and other MCP clients can do all of
the above for you. Ask for something like "route the DAW to the speakers at −6 dB" and the
assistant makes the change. Turn it on in **Settings → MCP server (AI assistants)**. Setup for
Claude Code and Claude Desktop, and the list of tools, are in [MCP.md](MCP.md).

## 12. Tray, startup, files and backups

With **System Tray** on, nu-matrix lives in the notification area. Closing the window hides it, and
double-clicking the icon shows it again. The tray menu has:

* Show nu-matrix
* Show nu-matrix (default position)
* Hide nu-matrix
* Restart Audio Engine
* Shut Down nu-matrix

**Run on Windows Startup** starts nu-matrix when you sign in. **Show the Window on Startup** chooses
whether it opens visibly or only in the tray.

Files in `Documents\nu-matrix`:

| File | Contents |
|---|---|
| `VBAudioMatrixCoconut_LastSettings.xml` | Devices, options and routing. Saved automatically (within 30 s of a change, and on exit) |
| `VBAudioMatrixCoconut_TodaySettings.xml`, `…_YesterdaySettings.xml` | Daily backups: copy one over LastSettings while nu-matrix is closed to go back a day |
| `nu-matrix.cfg` | Application options (window, grid view, tray, buffers) |
| `PresetPatch\` | The 64 grid preset patches |
| `nu-matrix-router.json` | The Router canvas |
| `router-presets\*.json` | Router presets |
| `plugin-cache.json` | Plugin scan results (delete it to force a full rescan) |

The settings and preset files use VB-Audio Matrix's formats, so they can be exchanged with it.

`nu-matrix.cfg` has one option without a control in the window: `LimitRemoteGain=1` limits gains
received over the network to 0 dB.

## 13. Running without a window (nm-matrix)

`nm-matrix.exe` runs the same engine without a window, for example as a service-style background
process or on a headless machine. It never writes settings files.

```
nm-matrix --list-devices                       list MME, WDM and ASIO devices
nm-matrix --startup                            run with the app's settings (Documents\nu-matrix)
nm-matrix --settings D:\setups\studio.xml      run with a settings file
nm-matrix --settings studio.xml --port 6980    also accept VBAN-TEXT commands on UDP 6980
```

More options:
* `--sr 48000` and `--frames 512` set the rate and buffer;
* `--seconds S` stops after S seconds;
* `--wdm-exclusive-in` and `--wdm-exclusive-out`.

Without `--settings` or `--startup`, it runs the internal clock with VASIO8 only. It stops with
`Command.Shutdown;`. It runs the Router canvas, but it doesn't host plugins: plugin nodes pass
audio through.

Don't run `nm-matrix` and the app on the same devices at the same time.

## 14. Troubleshooting

**"Opening the audio devices…" then nothing / a device error in red.** Hover over the slot for the
full message, and read the Log (Ctrl+0).

**ASIO: "cannot run at 44100 Hz (…)" / "The ASIO driver could not start".** The driver refused the
rate, or it can't reach its hardware. The message names the driver's error code and the rates it
accepts.

* **ASE_NotPresent:** the hardware is unplugged or disabled, or another program has it.
* **Remote Desktop:** over RDP, Windows redirects audio, so the local device isn't available to its
  ASIO driver. Use *Play on remote computer* in the RDP client's audio settings, or another remote
  tool.
* Most consumer ASIO drivers accept only one program at a time. Close other audio software, and
  don't assign the same driver to two slots.

**"A device keeps failing, so automatic restart is paused".** A device asked for a restart three
times within a minute. Fix the device, then click **Restart Audio Engine** in the banner. For ASIO
drivers that keep requesting resyncs, right-click the slot → **Ignore Re-synchronization Requests
from the Driver**.

**"device at 44100 Hz, engine at 48000 Hz".** Set the device to the engine rate (Windows Sound
settings → device → Properties → Advanced), or make it the master.

**Crackles or drop-outs.** Increase the buffer of the slow device (Settings), or raise the ASIO
buffer in the driver's control panel. Watch *Drops* in the Router status bar. Use a hardware device
as master instead of CLOCK when one is present.

**A DAW can't open nu-matrix VASIO ("ASIO Driver open Failure!").**
* The slot must be **Online** and the engine running.
* The DAW must use the engine's sample rate.
* The device accepts only a few programs at once; close the others.

**VB-Audio Matrix is running.** nu-matrix doesn't start its engine, so that it doesn't take VB-Audio
Matrix's devices. Close VB-Audio Matrix, or use **Start Audio Engine anyway** if the two use
different devices.

**VBAN stream silent.** Check:
* VBAN is ON, the slot is Online and the stream is On;
* the stream names match on both ends;
* the IP addresses are correct;
* Windows Firewall allows UDP 6980 for nu-matrix;
* both ends use the same sample rate.

**A removed device comes back on the Router canvas.** Devices that still have grid routing are
placed automatically. Removing a device node from the canvas removes its routing as well (Ctrl+Z
restores both). To keep the routing but hide the node, turn off *Place devices that have routing
automatically* in the Router settings.

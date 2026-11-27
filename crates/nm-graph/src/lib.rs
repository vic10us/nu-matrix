//! Node canvas model from the nu-router UX spec: device, application and helper nodes with
//! per-channel ports (mono or linked stereo pairs), wires with gain / mute / solo, validation,
//! feedback detection, path latency and the mapping of device-to-device wires onto routing-grid
//! cross-points.
//!
//! Device-to-device wires are not owned by the graph: they are derived from the routing grid
//! ([`Graph::derive_grid_wires`]) so the canvas, the grid window, presets and remote commands
//! always show the same routing. Wires that touch a helper or application node are owned by the
//! graph and run in the engine's graph stage.

use std::collections::{HashMap, HashSet};

use nm_core::{SLOTS, SlotKind, Topology};
use serde::{Deserialize, Serialize};

pub mod templates;

/// File format version written by this build.
pub const VERSION: u32 = 1;
/// Gain offset of each side when a stereo pair is summed into a mono port (0.5 each).
pub const SUM_DB: f32 = -6.0;
/// Gains at or below this are "off".
pub const MIN_DB: f32 = -100.0;
pub const MAX_DB: f32 = 24.0;

pub type Id = u32;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MixMode {
    #[default]
    Sum,
    Average,
    Pick,
    Priority,
}

impl MixMode {
    pub const ALL: [MixMode; 4] = [MixMode::Sum, MixMode::Average, MixMode::Pick, MixMode::Priority];
    pub fn label(self) -> &'static str {
        match self {
            MixMode::Sum => "Sum",
            MixMode::Average => "Average",
            MixMode::Pick => "Pick one",
            MixMode::Priority => "Priority (In 1 ducks)",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Surround {
    S51,
    S71,
}

/// A hosted VST3 plugin: identity plus its saved state (base64 of the component / controller
/// streams).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PluginRef {
    /// "vst3", "vst2" or "clap".
    #[serde(default = "vst3_format")]
    pub format: String,
    pub path: String,
    /// Class id (32 hex digits).
    pub cid: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub component_state: String,
    #[serde(default)]
    pub controller_state: String,
    /// Main input / sidechain / output channel counts as reported when the plugin was added.
    pub inputs: usize,
    #[serde(default)]
    pub sidechain: usize,
    pub outputs: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Kind {
    /// A routing slot (hardware, virtual or network device).
    Device { slot: String },
    /// A running program's audio, captured with per-process loopback.
    App { exe: String },
    Join,
    Mixer {
        mode: MixMode,
        pick: usize,
        #[serde(default)]
        trim_db: f32,
        inputs: usize,
        #[serde(default)]
        mutes: Vec<bool>,
        #[serde(default)]
        solos: Vec<bool>,
    },
    Mapper { layout: Surround },
    /// Empty plugin slot: passes signal through until filled.
    Slot,
    Plugin(PluginRef),
}

/// Palette class (colour) of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Hardware,
    Virtual,
    App,
    Helper,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    In,
    Out,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Port {
    pub id: Id,
    pub label: String,
    /// Channel indices on this side of the node (device: slot channel; helper: node channel).
    pub ch: Vec<usize>,
}

impl Port {
    pub fn is_pair(&self) -> bool {
        self.ch.len() == 2
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Node {
    pub id: Id,
    pub kind: Kind,
    pub name: String,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub bypass: bool,
    pub ins: Vec<Port>,
    pub outs: Vec<Port>,
    /// Device not present (kept with its wires so it can be remapped).
    #[serde(skip)]
    pub missing: bool,
}

impl Node {
    pub fn ports(&self, side: Side) -> &[Port] {
        match side {
            Side::In => &self.ins,
            Side::Out => &self.outs,
        }
    }
    pub fn ports_mut(&mut self, side: Side) -> &mut Vec<Port> {
        match side {
            Side::In => &mut self.ins,
            Side::Out => &mut self.outs,
        }
    }
    pub fn port(&self, side: Side, id: Id) -> Option<&Port> {
        self.ports(side).iter().find(|p| p.id == id)
    }
    pub fn slot(&self) -> Option<usize> {
        match &self.kind {
            Kind::Device { slot } => Topology::slot_index(slot),
            _ => None,
        }
    }
    pub fn is_device(&self) -> bool {
        matches!(self.kind, Kind::Device { .. })
    }
    /// Signal passes through the node within one engine cycle (helpers, plugins).
    pub fn passes(&self) -> bool {
        !matches!(self.kind, Kind::Device { .. } | Kind::App { .. })
    }
    pub fn class(&self) -> Class {
        match &self.kind {
            Kind::Device { slot } => match Topology::slot_index(slot).map(|s| SLOTS[s].kind) {
                Some(SlotKind::Asio | SlotKind::Windows | SlotKind::Clock) => Class::Hardware,
                _ => Class::Virtual,
            },
            Kind::App { .. } => Class::App,
            _ => Class::Helper,
        }
    }
    /// Channels on one side (highest channel index + 1).
    pub fn channels(&self, side: Side) -> usize {
        self.ports(side).iter().flat_map(|p| p.ch.iter()).map(|c| c + 1).max().unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct End {
    pub node: Id,
    pub port: Id,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Wire {
    pub id: Id,
    pub from: End,
    pub to: End,
    pub gain_db: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    /// Polarity reversed (grid: the points' phase flag).
    #[serde(default)]
    pub phase: bool,
    /// Device-to-device wire whose cross-points do not follow the standard channel mapping
    /// (edited in the grid). Its gain is the highest point gain.
    #[serde(skip)]
    pub custom: bool,
    /// Control points the drawn wire passes through (canvas coordinates), from the source end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f32; 2]>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MeterMode {
    #[default]
    Full,
    Reduced,
    Off,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GainLabels {
    #[default]
    Hover,
    NonZero,
    Always,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Prefs {
    #[serde(default)]
    pub meters: MeterMode,
    #[serde(default)]
    pub gain_labels: GainLabels,
    #[serde(default)]
    pub mute_all: bool,
    #[serde(default)]
    pub pan: (f32, f32),
    #[serde(default = "one")]
    pub zoom: f32,
    /// Devices with grid routing are placed on the canvas automatically (all routing visible).
    #[serde(default = "yes")]
    pub auto_devices: bool,
    /// New device nodes get stereo pairs (else one mono port per channel).
    #[serde(default = "yes")]
    pub default_pairs: bool,
    /// Zoom factor per mouse-wheel notch (1.02 fine … 1.25 coarse).
    #[serde(default = "zoom_step")]
    pub zoom_step: f32,
    /// Detect wires that stay silent and mark them "No signal" (off by default: silence is
    /// usually normal).
    #[serde(default)]
    pub no_signal: bool,
}

fn zoom_step() -> f32 {
    1.1
}

impl Default for Prefs {
    fn default() -> Self {
        Self { meters: MeterMode::Full, gain_labels: GainLabels::Hover, mute_all: false, pan: (40.0, 30.0), zoom: 1.0, auto_devices: true, default_pairs: true, zoom_step: 1.1, no_signal: false }
    }
}

fn vst3_format() -> String {
    "vst3".into()
}

fn yes() -> bool {
    true
}

fn one() -> f32 {
    1.0
}

/// What a MIDI control drives on the canvas. Wire targets also keep the wire's ends, so a
/// device-to-device wire that was re-derived from the grid with a new id is found again.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiTarget {
    WireGain { wire: Id, from: End, to: End },
    WireMute { wire: Id, from: End, to: End },
    WireSolo { wire: Id, from: End, to: End },
    WirePhase { wire: Id, from: End, to: End },
    NodeMute { node: Id },
    NodeSolo { node: Id },
    NodeBypass { node: Id },
    MixerTrim { node: Id },
    MixerPick { node: Id },
    MixerInputMute { node: Id, input: usize },
    MixerInputSolo { node: Id, input: usize },
    MuteAll,
    /// Switch to a saved router preset.
    Preset { name: String },
}

impl MidiTarget {
    /// Continuous control (fader / knob) rather than a button.
    pub fn is_fader(&self) -> bool {
        matches!(self, MidiTarget::WireGain { .. } | MidiTarget::MixerTrim { .. } | MidiTarget::MixerPick { .. })
    }

    pub fn wire(g: &Graph, w: Id, kind: &str) -> Option<MidiTarget> {
        let x = g.wire(w)?;
        let (wire, from, to) = (w, x.from, x.to);
        Some(match kind {
            "gain" => MidiTarget::WireGain { wire, from, to },
            "mute" => MidiTarget::WireMute { wire, from, to },
            "solo" => MidiTarget::WireSolo { wire, from, to },
            _ => MidiTarget::WirePhase { wire, from, to },
        })
    }

    /// The wire a wire target refers to now (by id, else by its ends).
    pub fn resolve_wire(&self, g: &Graph) -> Option<Id> {
        let (MidiTarget::WireGain { wire, from, to } | MidiTarget::WireMute { wire, from, to } | MidiTarget::WireSolo { wire, from, to } | MidiTarget::WirePhase { wire, from, to }) = self else { return None };
        g.wire(*wire).filter(|w| w.from == *from && w.to == *to).or_else(|| g.wires.iter().find(|w| w.from == *from && w.to == *to)).map(|w| w.id)
    }

    /// Human-readable description.
    pub fn describe(&self, g: &Graph) -> String {
        let node = |id: &Id| g.node(*id).map(|n| n.name.clone()).unwrap_or_else(|| "(removed node)".into());
        let wire = |from: &End, to: &End| {
            let p = |e: &End, s: Side| g.node(e.node).map(|n| format!("{} {}", n.name, n.port(s, e.port).map(|p| p.label.as_str()).unwrap_or("?"))).unwrap_or_else(|| "?".into());
            format!("{} → {}", p(from, Side::Out), p(to, Side::In))
        };
        match self {
            MidiTarget::WireGain { from, to, .. } => format!("Gain of {}", wire(from, to)),
            MidiTarget::WireMute { from, to, .. } => format!("Mute of {}", wire(from, to)),
            MidiTarget::WireSolo { from, to, .. } => format!("Solo of {}", wire(from, to)),
            MidiTarget::WirePhase { from, to, .. } => format!("Phase of {}", wire(from, to)),
            MidiTarget::NodeMute { node: n } => format!("Mute {}", node(n)),
            MidiTarget::NodeSolo { node: n } => format!("Solo {}", node(n)),
            MidiTarget::NodeBypass { node: n } => format!("Bypass {}", node(n)),
            MidiTarget::MixerTrim { node: n } => format!("Trim of {}", node(n)),
            MidiTarget::MixerPick { node: n } => format!("Pick input of {}", node(n)),
            MidiTarget::MixerInputMute { node: n, input } => format!("Mute {} In {}", node(n), input + 1),
            MidiTarget::MixerInputSolo { node: n, input } => format!("Solo {} In {}", node(n), input + 1),
            MidiTarget::MuteAll => "Mute all".into(),
            MidiTarget::Preset { name } => format!("Router preset \"{name}\""),
        }
    }
}

/// A MIDI control bound to a canvas target (learned message: status and data 1).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MidiBinding {
    pub target: MidiTarget,
    pub status: u8,
    pub d1: u8,
    /// Buttons: act on press and release (momentary).
    #[serde(default)]
    pub ptt: bool,
    /// Any MIDI channel.
    #[serde(default)]
    pub omni: bool,
    /// Send the target's state back to the MIDI output device.
    #[serde(default)]
    pub feedback: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Graph {
    pub version: u32,
    pub next_id: Id,
    #[serde(default)]
    pub preset: String,
    pub nodes: Vec<Node>,
    pub wires: Vec<Wire>,
    #[serde(default)]
    pub prefs: Prefs,
    /// MIDI controls bound to canvas targets.
    #[serde(default)]
    pub midi: Vec<MidiBinding>,
}

impl Default for Graph {
    fn default() -> Self {
        Self { version: VERSION, next_id: 1, preset: "Working setup".into(), nodes: Vec::new(), wires: Vec::new(), prefs: Prefs::default(), midi: Vec::new() }
    }
}

/// What the device side of a slot looks like right now (from the running engine).
#[derive(Clone, Debug, Default)]
pub struct DeviceInfo {
    pub slot: usize,
    pub name: String,
    pub online: bool,
    /// Slot inputs = channels the device produces (canvas outputs).
    pub produces: usize,
    /// Slot outputs = channels sent to the device (canvas inputs).
    pub accepts: usize,
    /// Channel names (grid names, else driver names), per produced / accepted channel.
    pub out_names: Vec<String>,
    pub in_names: Vec<String>,
}

/// Port conversion applied by a wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    Direct,
    /// Mono copied to both sides of a pair.
    Dup,
    /// Pair summed into mono.
    Sum,
}

impl Conversion {
    pub fn of(from: usize, to: usize) -> Self {
        match (from, to) {
            (1, 2) => Conversion::Dup,
            (2, 1) => Conversion::Sum,
            _ => Conversion::Direct,
        }
    }
}

/// Channel mapping of a wire between ports of `na` and `nb` channels: (from index, to index, dB
/// offset).
pub fn channel_map(na: usize, nb: usize) -> Vec<(usize, usize, f32)> {
    match Conversion::of(na, nb) {
        Conversion::Dup => vec![(0, 0, 0.0), (0, 1, 0.0)],
        Conversion::Sum => vec![(0, 0, SUM_DB), (1, 0, SUM_DB)],
        Conversion::Direct => (0..na.min(nb)).map(|k| (k, k, 0.0)).collect(),
    }
}

/// One routing-grid cross-point: global input, global output, dB, flags (bit 0 mute, bit 1 phase).
pub type GridPoint = (usize, usize, f32, u8);

/// Paired default port layout: 1/2, 3/4, ... (an odd last channel stays mono).
pub fn default_ports(n: usize, names: &[String], mut id: impl FnMut() -> Id) -> Vec<Port> {
    let mut v = Vec::new();
    let mut k = 0;
    while k < n {
        let pair = k + 1 < n;
        let ch = if pair { vec![k, k + 1] } else { vec![k] };
        v.push(Port { id: id(), label: port_label(&ch, names), ch });
        k += if pair { 2 } else { 1 };
    }
    v
}

/// One mono port per channel.
pub fn mono_ports(n: usize, names: &[String], mut id: impl FnMut() -> Id) -> Vec<Port> {
    (0..n).map(|k| Port { id: id(), label: port_label(&[k], names), ch: vec![k] }).collect()
}

/// "1 · Mic", "3/4" or "5/6 · Synth".
pub fn port_label(ch: &[usize], names: &[String]) -> String {
    let num = ch.iter().map(|c| (c + 1).to_string()).collect::<Vec<_>>().join("/");
    let name = ch.iter().filter_map(|&c| names.get(c)).find(|n| !n.trim().is_empty());
    match name {
        Some(n) => format!("{num} · {}", n.trim()),
        None => num,
    }
}

impl Graph {
    pub fn id(&mut self) -> Id {
        let i = self.next_id;
        self.next_id += 1;
        i
    }

    pub fn node(&self, id: Id) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
    pub fn node_mut(&mut self, id: Id) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }
    pub fn wire(&self, id: Id) -> Option<&Wire> {
        self.wires.iter().find(|w| w.id == id)
    }
    pub fn wire_mut(&mut self, id: Id) -> Option<&mut Wire> {
        self.wires.iter_mut().find(|w| w.id == id)
    }
    pub fn device_node(&self, slot: usize) -> Option<&Node> {
        self.nodes.iter().find(|n| n.slot() == Some(slot))
    }
    pub fn app_node(&self, exe: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| matches!(&n.kind, Kind::App { exe: e } if e.eq_ignore_ascii_case(exe)))
    }

    /// (from port, to port) of a wire.
    pub fn ends(&self, w: &Wire) -> Option<(&Node, &Port, &Node, &Port)> {
        let f = self.node(w.from.node)?;
        let t = self.node(w.to.node)?;
        Some((f, f.port(Side::Out, w.from.port)?, t, t.port(Side::In, w.to.port)?))
    }

    /// A wire between two device nodes (stored in the routing grid).
    pub fn is_grid_wire(&self, w: &Wire) -> bool {
        self.node(w.from.node).is_some_and(|n| n.is_device()) && self.node(w.to.node).is_some_and(|n| n.is_device())
    }

    pub fn is_wired(&self, node: Id, port: Id) -> bool {
        self.wires.iter().any(|w| (w.from.node == node && w.from.port == port) || (w.to.node == node && w.to.port == port))
    }

    pub fn wires_into(&self, node: Id, port: Id) -> usize {
        self.wires.iter().filter(|w| w.to.node == node && w.to.port == port).count()
    }

    // ---------- adding nodes ----------

    pub fn add_device(&mut self, info: &DeviceInfo, x: f32, y: f32) -> Id {
        if let Some(n) = self.device_node(info.slot) {
            return n.id;
        }
        let id = self.id();
        let pairs = self.prefs.default_pairs;
        let (ins, outs) = if pairs {
            (default_ports(info.accepts, &info.in_names, || self.id()), default_ports(info.produces, &info.out_names, || self.id()))
        } else {
            (mono_ports(info.accepts, &info.in_names, || self.id()), mono_ports(info.produces, &info.out_names, || self.id()))
        };
        let collapsed = ins.len().max(outs.len()) > 6;
        self.nodes.push(Node {
            id,
            kind: Kind::Device { slot: SLOTS[info.slot].uniq.into() },
            name: if info.name.is_empty() { SLOTS[info.slot].uniq.into() } else { info.name.clone() },
            x,
            y,
            collapsed,
            muted: false,
            solo: false,
            bypass: false,
            ins,
            outs,
            missing: !info.online,
        });
        id
    }

    pub fn add_app(&mut self, exe: &str, name: &str, x: f32, y: f32) -> Id {
        if let Some(n) = self.app_node(exe) {
            return n.id;
        }
        let id = self.id();
        let p = self.id();
        self.nodes.push(Node {
            id,
            kind: Kind::App { exe: exe.into() },
            name: name.into(),
            x,
            y,
            collapsed: false,
            muted: false,
            solo: false,
            bypass: false,
            ins: Vec::new(),
            outs: vec![Port { id: p, label: "Audio".into(), ch: vec![0, 1] }],
            missing: false,
        });
        id
    }

    /// Adds a helper node (`Join`, `Mixer`, `Mapper`, `Slot` or `Plugin`).
    pub fn add_helper(&mut self, kind: Kind, x: f32, y: f32) -> Id {
        let id = self.id();
        let (name, ins, outs) = self.helper_ports(&kind);
        self.nodes.push(Node { id, kind, name, x, y, collapsed: false, muted: false, solo: false, bypass: false, ins, outs, missing: false });
        id
    }

    pub fn new_mixer(inputs: usize) -> Kind {
        Kind::Mixer { mode: MixMode::Sum, pick: 0, trim_db: -6.0, inputs, mutes: vec![false; inputs], solos: vec![false; inputs] }
    }

    fn helper_ports(&mut self, kind: &Kind) -> (String, Vec<Port>, Vec<Port>) {
        let mk = |g: &mut Graph, l: &str, ch: Vec<usize>| Port { id: g.id(), label: l.into(), ch };
        match kind {
            Kind::Join => ("Stereo join".into(), vec![mk(self, "L", vec![0]), mk(self, "R", vec![1])], vec![mk(self, "L/R", vec![0, 1])]),
            Kind::Mixer { inputs, .. } => {
                let ins = (0..*inputs).map(|k| mk(self, &format!("In {}", k + 1), vec![2 * k, 2 * k + 1])).collect();
                ("Mixer".into(), ins, vec![mk(self, "Out", vec![0, 1])])
            }
            Kind::Mapper { layout } => {
                let mut ins = vec![mk(self, "Front L/R", vec![0, 1]), mk(self, "Center", vec![2]), mk(self, "LFE", vec![3]), mk(self, "Surround L/R", vec![4, 5])];
                if *layout == Surround::S71 {
                    ins.push(mk(self, "Rear L/R", vec![6, 7]));
                }
                let name = if *layout == Surround::S71 { "7.1 mapper" } else { "5.1 mapper" };
                (name.into(), ins, vec![mk(self, "L/R", vec![0, 1])])
            }
            Kind::Slot => ("Plugin slot".into(), vec![mk(self, "In", vec![0, 1])], vec![mk(self, "Out", vec![0, 1])]),
            Kind::Plugin(p) => {
                let (ni, no) = (p.inputs.clamp(1, 2), p.outputs.clamp(1, 2));
                let mut ins = vec![mk(self, "In", (0..ni).collect())];
                if p.sidechain > 0 {
                    ins.push(mk(self, "Sidechain", (ni..ni + p.sidechain.min(2)).collect()));
                }
                (p.name.clone(), ins, vec![mk(self, "Out", (0..no).collect())])
            }
            Kind::Device { .. } | Kind::App { .. } => (String::new(), Vec::new(), Vec::new()),
        }
    }

    /// Turns an empty slot (or another plugin) into `p`, keeping wires on the first in / out port.
    pub fn fill_slot(&mut self, node: Id, p: PluginRef) {
        let kind = Kind::Plugin(p);
        let (name, mut ins, mut outs) = self.helper_ports(&kind);
        let Some(n) = self.node_mut(node) else { return };
        // Keep the ids of ports that survive so their wires stay connected.
        for (new, old) in ins.iter_mut().zip(n.ins.iter()) {
            new.id = old.id;
        }
        for (new, old) in outs.iter_mut().zip(n.outs.iter()) {
            new.id = old.id;
        }
        n.kind = kind;
        n.name = name;
        n.ins = ins;
        n.outs = outs;
        self.prune_wires();
    }

    /// Mixer input count change (ports added / removed at the end).
    pub fn set_mixer_inputs(&mut self, node: Id, count: usize) {
        let count = count.clamp(2, 16);
        let mut new_ports = Vec::new();
        let have = self.node(node).map(|n| n.ins.len()).unwrap_or(0);
        for k in have..count {
            new_ports.push(Port { id: self.id(), label: format!("In {}", k + 1), ch: vec![2 * k, 2 * k + 1] });
        }
        let Some(n) = self.node_mut(node) else { return };
        if let Kind::Mixer { inputs, mutes, solos, pick, .. } = &mut n.kind {
            *inputs = count;
            mutes.resize(count, false);
            solos.resize(count, false);
            *pick = (*pick).min(count - 1);
            n.ins.truncate(count);
            n.ins.extend(new_ports);
        }
        self.prune_wires();
    }

    /// Removes wires whose ends no longer exist.
    pub fn prune_wires(&mut self) {
        let ok: HashSet<(Id, Id, bool)> = self.nodes.iter().flat_map(|n| n.ins.iter().map(move |p| (n.id, p.id, true)).chain(n.outs.iter().map(move |p| (n.id, p.id, false)))).collect();
        self.wires.retain(|w| ok.contains(&(w.from.node, w.from.port, false)) && ok.contains(&(w.to.node, w.to.port, true)));
    }

    pub fn remove_node(&mut self, id: Id) {
        self.nodes.retain(|n| n.id != id);
        self.wires.retain(|w| w.from.node != id && w.to.node != id);
    }

    pub fn remove_wire(&mut self, id: Id) {
        self.wires.retain(|w| w.id != id);
    }

    // ---------- connecting ----------

    /// Checks a connection between two ports (either order). Returns (from, to) on success or the
    /// reason shown next to the refused wire.
    pub fn check(&self, a: (End, Side), b: (End, Side)) -> Result<(End, End), String> {
        if a.1 == b.1 {
            return Err(if a.1 == Side::Out { "Output to output is not allowed" } else { "Input to input is not allowed" }.into());
        }
        let (o, i) = if a.1 == Side::Out { (a.0, b.0) } else { (b.0, a.0) };
        let (Some(on), Some(inn)) = (self.node(o.node), self.node(i.node)) else { return Err("Node not found".into()) };
        if on.port(Side::Out, o.port).is_none() || inn.port(Side::In, i.port).is_none() {
            return Err("Port not found".into());
        }
        if self.wires.iter().any(|w| w.from == o && w.to == i) {
            return Err("Already connected".into());
        }
        Ok((o, i))
    }

    /// Adds a wire at 0 dB (call [`Graph::check`] first). Returns its id.
    pub fn connect(&mut self, from: End, to: End, gain_db: f32) -> Id {
        let id = self.id();
        self.wires.push(Wire { id, from, to, gain_db, muted: false, solo: false, phase: false, custom: false, points: Vec::new() });
        id
    }

    /// Conversion a wire between these ports applies.
    pub fn conversion(&self, from: End, to: End) -> Conversion {
        let ch = |e: End, s| self.node(e.node).and_then(|n| n.port(s, e.port)).map(|p| p.ch.len()).unwrap_or(1);
        Conversion::of(ch(from, Side::Out), ch(to, Side::In))
    }

    /// First free port of `side` on `node` with `channels` channels, else the first free port,
    /// else the first port (the "drop on the node body" rule).
    pub fn pick_port(&self, node: Id, side: Side, channels: usize) -> Option<Id> {
        let n = self.node(node)?;
        let ports = n.ports(side);
        let free: Vec<&Port> = ports.iter().filter(|p| !self.is_wired(node, p.id)).collect();
        let pool: Vec<&Port> = if free.is_empty() { ports.iter().collect() } else { free };
        pool.iter().find(|p| p.ch.len() == channels).or(pool.first()).map(|p| p.id)
    }

    /// Splices `node` into wire `w`: source → node (keeps the gain) and node → destination (0 dB).
    pub fn splice(&mut self, w: Id, node: Id) -> Option<(Id, Id)> {
        let old = self.wire(w)?.clone();
        let n = self.node(node)?;
        let (pi, po) = (n.ins.first()?.id, n.outs.first()?.id);
        self.remove_wire(w);
        let a = self.connect(old.from, End { node, port: pi }, old.gain_db);
        let b = self.connect(End { node, port: po }, old.to, 0.0);
        Some((a, b))
    }

    /// Splits a pair port into two mono ports. Wires on it move to the first channel's port
    /// (device-to-device wires are re-derived from the grid by the runtime).
    pub fn unlink(&mut self, node: Id, side: Side, port: Id) -> Result<(), String> {
        let old = self.node(node).map(|n| n.ports(side).to_vec()).unwrap_or_default();
        let (a, b) = (self.id(), self.id());
        let n = self.node_mut(node).ok_or("Node not found")?;
        if !n.is_device() {
            return Err("Only device ports can be linked or unlinked".into());
        }
        let ports = n.ports_mut(side);
        let i = ports.iter().position(|p| p.id == port).ok_or("Port not found")?;
        if ports[i].ch.len() != 2 {
            return Err("Not a stereo pair".into());
        }
        let (c0, c1) = (ports[i].ch[0], ports[i].ch[1]);
        ports.splice(i..=i, [Port { id: a, label: (c0 + 1).to_string(), ch: vec![c0] }, Port { id: b, label: (c1 + 1).to_string(), ch: vec![c1] }]);
        self.remap_wires(node, side, &old);
        Ok(())
    }

    /// Links a mono port with the next mono port into a pair; wires on either move to the pair.
    pub fn link(&mut self, node: Id, side: Side, port: Id) -> Result<(), String> {
        let next = {
            let n = self.node(node).ok_or("Node not found")?;
            let ports = n.ports(side);
            let i = ports.iter().position(|p| p.id == port).ok_or("Port not found")?;
            match ports.get(i + 1) {
                Some(nx) if ports[i].ch.len() == 1 && nx.ch.len() == 1 => nx.id,
                _ => return Err("The next port is not a mono port".into()),
            }
        };
        let old = self.node(node).map(|n| n.ports(side).to_vec()).unwrap_or_default();
        let _ = next;
        let id = self.id();
        let n = self.node_mut(node).ok_or("Node not found")?;
        if !n.is_device() {
            return Err("Only device ports can be linked or unlinked".into());
        }
        let ports = n.ports_mut(side);
        let i = ports.iter().position(|p| p.id == port).unwrap();
        let ch = vec![ports[i].ch[0], ports[i + 1].ch[0]];
        let label = format!("{}/{}", ch[0] + 1, ch[1] + 1);
        ports.splice(i..=i + 1, [Port { id, label, ch }]);
        self.remap_wires(node, side, &old);
        Ok(())
    }

    /// Re-lays out every port of a device node as stereo pairs or mono channels.
    pub fn set_device_layout(&mut self, node: Id, pairs: bool) {
        let Some(n) = self.node(node).cloned() else { return };
        if !n.is_device() {
            return;
        }
        for side in [Side::In, Side::Out] {
            let old = n.ports(side).to_vec();
            let count = n.channels(side);
            let names: Vec<String> = Vec::new();
            let new = if pairs { default_ports(count, &names, || self.id()) } else { mono_ports(count, &names, || self.id()) };
            // Keep channel-name suffixes from the old labels.
            let named: Vec<Port> = new
                .into_iter()
                .map(|mut p| {
                    if let Some(o) = old.iter().find(|o| o.ch.contains(&p.ch[0])) {
                        if let Some((_, nm)) = o.label.split_once(" · ") {
                            p.label = format!("{} · {nm}", p.ch.iter().map(|c| (c + 1).to_string()).collect::<Vec<_>>().join("/"));
                        }
                    }
                    p
                })
                .collect();
            *self.node_mut(node).unwrap().ports_mut(side) = named;
            self.remap_wires(node, side, &old);
        }
    }

    /// After a re-layout of `node`'s `side`: wires on ports that no longer exist move to the port
    /// that now holds the old port's first channel; duplicates are dropped.
    fn remap_wires(&mut self, node: Id, side: Side, old: &[Port]) {
        let Some(n) = self.node(node).cloned() else { return };
        let target = |pid: Id| -> Option<Id> {
            if n.port(side, pid).is_some() {
                return Some(pid);
            }
            let c = old.iter().find(|p| p.id == pid)?.ch[0];
            n.ports(side).iter().find(|p| p.ch.contains(&c)).map(|p| p.id)
        };
        for w in &mut self.wires {
            let e = if side == Side::Out { &mut w.from } else { &mut w.to };
            if e.node == node {
                match target(e.port) {
                    Some(p) => e.port = p,
                    None => e.node = 0,
                }
            }
        }
        let mut seen = HashSet::new();
        self.wires.retain(|w| w.from.node != 0 && w.to.node != 0 && seen.insert((w.from, w.to)));
    }

    // ---------- devices ----------

    /// Brings device nodes in line with the running devices: marks missing devices, rebuilds the
    /// ports of a device whose channel count changed (keeping links that still fit) and refreshes
    /// labels from the channel names.
    pub fn sync_devices(&mut self, devs: &[DeviceInfo]) {
        let mut fresh_ids = Vec::new();
        for n in &self.nodes {
            let Some(s) = n.slot() else { continue };
            let Some(d) = devs.iter().find(|d| d.slot == s) else { continue };
            if d.online && (n.channels(Side::Out) != d.produces || n.channels(Side::In) != d.accepts) {
                fresh_ids.push(n.id);
            }
        }
        for id in fresh_ids {
            let s = self.node(id).and_then(|n| n.slot()).unwrap();
            let d = devs.iter().find(|d| d.slot == s).unwrap().clone();
            let old = self.node(id).unwrap().clone();
            let ins = relayout(&old.ins, d.accepts, &d.in_names, &mut || self.id());
            let outs = relayout(&old.outs, d.produces, &d.out_names, &mut || self.id());
            let n = self.node_mut(id).unwrap();
            n.ins = ins;
            n.outs = outs;
        }
        for n in &mut self.nodes {
            let Some(s) = n.slot() else { continue };
            match devs.iter().find(|d| d.slot == s) {
                Some(d) if d.online => {
                    n.missing = false;
                    if !d.name.is_empty() {
                        n.name = d.name.clone();
                    }
                    for p in &mut n.ins {
                        p.label = port_label(&p.ch, &d.in_names);
                    }
                    for p in &mut n.outs {
                        p.label = port_label(&p.ch, &d.out_names);
                    }
                }
                _ => n.missing = true,
            }
        }
        self.prune_wires();
    }

    fn device_maps(&self) -> (HashMap<usize, (End, usize)>, HashMap<usize, (End, usize)>) {
        let topo = Topology::new();
        let (mut gin, mut gout) = (HashMap::new(), HashMap::new());
        for n in &self.nodes {
            let Some(s) = n.slot() else { continue };
            for p in &n.outs {
                for (k, &c) in p.ch.iter().enumerate() {
                    gin.insert(topo.in_base[s] + c, (End { node: n.id, port: p.id }, k));
                }
            }
            for p in &n.ins {
                for (k, &c) in p.ch.iter().enumerate() {
                    gout.insert(topo.out_base[s] + c, (End { node: n.id, port: p.id }, k));
                }
            }
        }
        (gin, gout)
    }

    /// Rebuilds the device-to-device wires from the routing grid's points. Wires keep their id and
    /// solo state and control points when their ends are unchanged.
    pub fn derive_grid_wires(&mut self, points: &[GridPoint]) {
        let (gin, gout) = self.device_maps();
        let mut groups: HashMap<(End, End), Vec<(usize, usize, f32, u8)>> = HashMap::new();
        let mut order = Vec::new();
        for &(i, o, db, f) in points {
            let (Some(&(a, ka)), Some(&(b, kb))) = (gin.get(&i), gout.get(&o)) else { continue };
            let g = groups.entry((a, b)).or_default();
            if g.is_empty() {
                order.push((a, b));
            }
            g.push((ka, kb, db, f));
        }
        let old: Vec<Wire> = self.wires.iter().filter(|w| self.is_grid_wire(w)).cloned().collect();
        let grid_ids: HashSet<Id> = old.iter().map(|w| w.id).collect();
        self.wires.retain(|w| !grid_ids.contains(&w.id));
        for (a, b) in order {
            let pts = &groups[&(a, b)];
            let na = self.node(a.node).and_then(|n| n.port(Side::Out, a.port)).map(|p| p.ch.len()).unwrap_or(1);
            let nb = self.node(b.node).and_then(|n| n.port(Side::In, b.port)).map(|p| p.ch.len()).unwrap_or(1);
            let map = channel_map(na, nb);
            let standard = pts.len() == map.len()
                && map.iter().all(|&(x, y, _)| pts.iter().any(|p| p.0 == x && p.1 == y))
                && {
                    let g0 = pts.iter().find(|p| p.0 == map[0].0 && p.1 == map[0].1).map(|p| p.2 - map[0].2).unwrap_or(0.0);
                    pts.iter().all(|p| {
                        let off = map.iter().find(|m| m.0 == p.0 && m.1 == p.1).map(|m| m.2).unwrap_or(0.0);
                        (p.2 - off - g0).abs() < 0.05
                    })
                };
            let gain = if standard {
                let p = pts.iter().find(|p| p.0 == map[0].0 && p.1 == map[0].1).unwrap();
                p.2 - map[0].2
            } else {
                pts.iter().map(|p| p.2).fold(f32::MIN, f32::max)
            };
            let muted = pts.iter().all(|p| p.3 & 1 != 0);
            let phase = pts.iter().all(|p| p.3 & 2 != 0);
            let prev = old.iter().find(|w| w.from == a && w.to == b);
            let id = match prev {
                Some(w) => w.id,
                None => self.id(),
            };
            self.wires.push(Wire { id, from: a, to: b, gain_db: (gain * 10.0).round() / 10.0, muted, solo: prev.is_some_and(|w| w.solo), phase, custom: !standard, points: prev.map(|w| w.points.clone()).unwrap_or_default() });
        }
    }

    /// Grid cross-points of a device-to-device wire: (global input, global output, dB offset).
    pub fn wire_points(&self, w: &Wire) -> Vec<(usize, usize, f32)> {
        let Some((f, fp, t, tp)) = self.ends(w) else { return Vec::new() };
        let (Some(sf), Some(st)) = (f.slot(), t.slot()) else { return Vec::new() };
        let topo = Topology::new();
        channel_map(fp.ch.len(), tp.ch.len()).into_iter().map(|(a, b, off)| (topo.in_base[sf] + fp.ch[a], topo.out_base[st] + tp.ch[b], off)).collect()
    }

    /// All grid cross-points under a device-to-device wire, whatever their layout (for delete).
    pub fn wire_all_points(&self, w: &Wire) -> Vec<(usize, usize)> {
        let Some((f, fp, t, tp)) = self.ends(w) else { return Vec::new() };
        let (Some(sf), Some(st)) = (f.slot(), t.slot()) else { return Vec::new() };
        let topo = Topology::new();
        fp.ch.iter().flat_map(|&a| tp.ch.iter().map(move |&b| (topo.in_base[sf] + a, topo.out_base[st] + b))).collect()
    }

    /// Adds a node for every device that has grid routing but is not on the canvas, so the
    /// canvas shows all routing (sources left, devices that do both in the middle,
    /// destinations right, below the existing nodes). Returns the number of nodes added.
    pub fn place_routed_devices(&mut self, points: &[GridPoint], devs: &[DeviceInfo]) -> usize {
        let topo = Topology::new();
        let slot_of = |g: usize, input: bool| {
            (0..SLOTS.len()).rev().find(|&s| {
                let (base, n) = if input { (topo.in_base[s], Topology::inputs(s)) } else { (topo.out_base[s], Topology::outputs(s)) };
                n > 0 && base <= g && g < base + n
            })
        };
        let mut want: Vec<usize> = Vec::new();
        for &(i, o, _, _) in points {
            for s in [slot_of(i, true), slot_of(o, false)].into_iter().flatten() {
                if self.device_node(s).is_none() && !want.contains(&s) {
                    want.push(s);
                }
            }
        }
        let bottom = self.nodes.iter().map(|n| n.y + 60.0 + 22.0 * n.ins.len().max(n.outs.len()).min(8) as f32).fold(0.0f32, f32::max);
        let mut ys = [bottom + 40.0; 3];
        for s in want.iter().copied() {
            let Some(d) = devs.iter().find(|d| d.slot == s) else { continue };
            let col = match (d.produces > 0, d.accepts > 0) {
                (true, false) => 0,
                (false, true) => 2,
                _ => 1,
            };
            let id = self.add_device(d, [60.0, 460.0, 860.0][col], ys[col]);
            let n = self.node(id).unwrap();
            let rows = if n.collapsed { 1 } else { n.ins.len().max(n.outs.len()) };
            ys[col] += 60.0 + 22.0 * rows.max(1) as f32 + 30.0;
        }
        want.len()
    }

    /// Global grid inputs / outputs that feed or are fed by helper, plugin or application nodes
    /// (routing the grid window cannot show).
    pub fn graph_channels(&self) -> (HashSet<usize>, HashSet<usize>) {
        let topo = Topology::new();
        let (mut ins, mut outs) = (HashSet::new(), HashSet::new());
        for w in &self.wires {
            let Some((f, fp, t, tp)) = self.ends(w) else { continue };
            match (f.slot(), t.slot()) {
                (Some(s), None) => ins.extend(fp.ch.iter().map(|c| topo.in_base[s] + c)),
                (None, Some(s)) => outs.extend(tp.ch.iter().map(|c| topo.out_base[s] + c)),
                _ => {}
            }
        }
        (ins, outs)
    }

    // ---------- analysis ----------

    /// Whether any node or wire is soloed.
    pub fn any_solo(&self) -> bool {
        self.nodes.iter().any(|n| n.solo) || self.wires.iter().any(|w| w.solo)
    }

    /// Why a wire is silent: `Some("Muted")`, `Some("Muted by solo")`, or `None`.
    pub fn wire_mute(&self, w: &Wire) -> Option<&'static str> {
        let f = self.node(w.from.node);
        let t = self.node(w.to.node);
        if self.prefs.mute_all || w.muted || f.is_some_and(|n| n.muted) || t.is_some_and(|n| n.muted) {
            return Some("Muted");
        }
        if self.any_solo() && !(w.solo || f.is_some_and(|n| n.solo) || t.is_some_and(|n| n.solo)) {
            return Some("Muted by solo");
        }
        None
    }

    /// Wires that close a loop through pass-through nodes (feedback warning).
    pub fn feedback_wires(&self) -> HashSet<Id> {
        let mut adj: HashMap<Id, Vec<Id>> = HashMap::new();
        for w in &self.wires {
            if self.node(w.from.node).is_some_and(|n| n.passes()) {
                adj.entry(w.from.node).or_default().push(w.to.node);
            }
        }
        let reach = |a: Id, b: Id| {
            let mut seen = HashSet::from([a]);
            let mut st = vec![a];
            while let Some(x) = st.pop() {
                for &y in adj.get(&x).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if y == b {
                        return true;
                    }
                    if seen.insert(y) {
                        st.push(y);
                    }
                }
            }
            false
        };
        self.wires
            .iter()
            .filter(|w| self.node(w.from.node).is_some_and(|n| n.passes()) && (w.to.node == w.from.node || reach(w.to.node, w.from.node)))
            .map(|w| w.id)
            .collect()
    }

    /// Non-device nodes in processing order (sources first; a feedback loop is broken where it
    /// closes, so that wire reads the previous block).
    pub fn processing_order(&self) -> Vec<Id> {
        let ids: Vec<Id> = self.nodes.iter().filter(|n| !n.is_device()).map(|n| n.id).collect();
        let set: HashSet<Id> = ids.iter().copied().collect();
        let mut indeg: HashMap<Id, usize> = ids.iter().map(|&i| (i, 0)).collect();
        let mut adj: HashMap<Id, Vec<Id>> = HashMap::new();
        for w in &self.wires {
            if set.contains(&w.from.node) && set.contains(&w.to.node) && w.from.node != w.to.node {
                adj.entry(w.from.node).or_default().push(w.to.node);
                *indeg.get_mut(&w.to.node).unwrap() += 1;
            }
        }
        let mut out = Vec::new();
        let mut done = HashSet::new();
        loop {
            let ready: Vec<Id> = ids.iter().copied().filter(|i| !done.contains(i) && indeg[i] == 0).collect();
            let next = if ready.is_empty() {
                // Cycle: take the remaining node with the fewest pending inputs.
                match ids.iter().copied().filter(|i| !done.contains(i)).min_by_key(|i| indeg[i]) {
                    Some(i) => vec![i],
                    None => break,
                }
            } else {
                ready
            };
            for i in next {
                done.insert(i);
                out.push(i);
                for &j in adj.get(&i).map(|v| v.as_slice()).unwrap_or(&[]) {
                    let d = indeg.get_mut(&j).unwrap();
                    *d = d.saturating_sub(1);
                }
            }
        }
        out
    }

    /// Latency per path from a source node to a device, through helpers and plugins:
    /// (label, milliseconds). `io_ms` is the device buffering added to every path; `plugin_ms`
    /// gives a node's own latency.
    pub fn path_latencies(&self, io_ms: f32, plugin_ms: &dyn Fn(&Node) -> f32) -> Vec<(String, f32)> {
        let mut out: Vec<(String, f32)> = Vec::new();
        let mut put = |k: String, l: f32| match out.iter_mut().find(|(n, _)| *n == k) {
            Some(e) => e.1 = e.1.max(l),
            None => out.push((k, l)),
        };
        for w in &self.wires {
            let Some(src) = self.node(w.from.node) else { continue };
            if src.passes() {
                continue;
            }
            let mut stack = vec![(w, 0.0f32, vec![src.id])];
            while let Some((wire, lat, seen)) = stack.pop() {
                let Some(t) = self.node(wire.to.node) else { continue };
                let l = lat + if t.passes() && !t.bypass { plugin_ms(t) } else { 0.0 };
                let next: Vec<&Wire> = if t.passes() { self.wires.iter().filter(|x| x.from.node == t.id).collect() } else { Vec::new() };
                if next.is_empty() {
                    if !t.passes() {
                        put(format!("{} → {}", src.name, t.name), l + io_ms);
                    }
                    continue;
                }
                if seen.contains(&t.id) {
                    continue;
                }
                for x in next {
                    let mut s = seen.clone();
                    s.push(t.id);
                    stack.push((x, l, s));
                }
            }
        }
        out
    }

    // ---------- files ----------

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap()
    }

    /// Parses a graph file; refuses files written by a newer version.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let version = v.get("version").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        if version > VERSION {
            return Err(format!("This file was made by a newer version of nu-matrix (format {version}, this build reads up to {VERSION})"));
        }
        let mut g: Graph = serde_json::from_value(v).map_err(|e| e.to_string())?;
        g.version = VERSION;
        let max = g.nodes.iter().flat_map(|n| std::iter::once(n.id).chain(n.ins.iter().map(|p| p.id)).chain(n.outs.iter().map(|p| p.id))).chain(g.wires.iter().map(|w| w.id)).max().unwrap_or(0);
        g.next_id = g.next_id.max(max + 1);
        if g.prefs.zoom <= 0.0 {
            g.prefs.zoom = 1.0;
        }
        Ok(g)
    }
}

/// Rebuilds a device side for a new channel count, keeping pairs that still fit.
fn relayout(old: &[Port], n: usize, names: &[String], id: &mut dyn FnMut() -> Id) -> Vec<Port> {
    let mut v: Vec<Port> = old.iter().filter(|p| p.ch.iter().all(|&c| c < n)).cloned().collect();
    let used: HashSet<usize> = v.iter().flat_map(|p| p.ch.iter().copied()).collect();
    let mut k = 0;
    while k < n {
        if used.contains(&k) {
            k += 1;
            continue;
        }
        let pair = k + 1 < n && !used.contains(&(k + 1));
        let ch = if pair { vec![k, k + 1] } else { vec![k] };
        v.push(Port { id: id(), label: port_label(&ch, names), ch });
        k += if pair { 2 } else { 1 };
    }
    v.sort_by_key(|p| p.ch[0]);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(slot: &str, produces: usize, accepts: usize) -> DeviceInfo {
        DeviceInfo { slot: Topology::slot_index(slot).unwrap(), name: slot.into(), online: true, produces, accepts, ..Default::default() }
    }

    #[test]
    fn grid_wires_round_trip_through_points() {
        let mut g = Graph::default();
        let a = g.add_device(&dev("ASIO128", 18, 2), 0.0, 0.0);
        let b = g.add_device(&dev("VASIO8", 8, 8), 400.0, 0.0);
        g.unlink(a, Side::Out, g.node(a).unwrap().outs[0].id).unwrap();
        let mic = g.node(a).unwrap().outs[0].id; // mono "1"
        let pair = g.node(b).unwrap().ins[1].id; // "3/4"
        let w = g.connect(End { node: a, port: mic }, End { node: b, port: pair }, -3.0);
        let pts: Vec<GridPoint> = g.wire_points(g.wire(w).unwrap()).into_iter().map(|(i, o, off)| (i, o, -3.0 + off, 0)).collect();
        let topo = Topology::new();
        let s8 = Topology::slot_index("VASIO8").unwrap();
        let s128 = Topology::slot_index("ASIO128").unwrap();
        assert_eq!(pts, vec![(topo.in_base[s128], topo.out_base[s8] + 2, -3.0, 0), (topo.in_base[s128], topo.out_base[s8] + 3, -3.0, 0)]);
        g.wires.clear();
        g.derive_grid_wires(&pts);
        assert_eq!(g.wires.len(), 1);
        let d = &g.wires[0];
        assert_eq!((d.from.port, d.to.port, d.gain_db, d.custom), (mic, pair, -3.0, false));
        // Re-derived with the same ends: the control points stay.
        let id = d.id;
        g.wire_mut(id).unwrap().points = vec![[200.0, 120.0]];
        g.derive_grid_wires(&pts);
        assert_eq!((g.wires[0].id, &g.wires[0].points), (id, &vec![[200.0, 120.0]]));
        // Pair to mono: summed at -6 dB per side; the wire shows the gain without the offset.
        let st = g.node(b).unwrap().outs[0].id;
        let mono_in = {
            g.unlink(a, Side::In, g.node(a).unwrap().ins[0].id).unwrap();
            g.node(a).unwrap().ins[0].id
        };
        let w2 = g.connect(End { node: b, port: st }, End { node: a, port: mono_in }, 0.0);
        let mut pts2: Vec<GridPoint> = g.wire_points(g.wire(w2).unwrap()).into_iter().map(|(i, o, off)| (i, o, off, 1)).collect();
        pts2.extend(pts);
        g.derive_grid_wires(&pts2);
        let back = g.wires.iter().find(|x| x.to.port == mono_in).unwrap();
        assert_eq!((back.gain_db, back.muted, back.custom), (0.0, true, false));
    }

    #[test]
    fn odd_points_make_a_custom_wire() {
        let mut g = Graph::default();
        let a = g.add_device(&dev("VASIO8", 8, 8), 0.0, 0.0);
        let topo = Topology::new();
        let s = Topology::slot_index("VASIO8").unwrap();
        // L -> R only (cross), not the standard L->L R->R.
        g.derive_grid_wires(&[(topo.in_base[s], topo.out_base[s] + 1, -2.0, 0)]);
        assert_eq!(g.wires.len(), 1);
        assert!(g.wires[0].custom);
        assert_eq!(g.wire_all_points(&g.wires[0]).len(), 4);
        let _ = a;
    }

    #[test]
    fn validation_and_feedback() {
        let mut g = Graph::default();
        let a = g.add_device(&dev("VASIO8", 8, 8), 0.0, 0.0);
        let m = g.add_helper(Graph::new_mixer(4), 0.0, 0.0);
        let s = g.add_helper(Kind::Slot, 0.0, 0.0);
        let ao = g.node(a).unwrap().outs[0].id;
        let mi = g.node(m).unwrap().ins[0].id;
        let mo = g.node(m).unwrap().outs[0].id;
        assert_eq!(g.check((End { node: a, port: ao }, Side::Out), (End { node: m, port: mo }, Side::Out)), Err("Output to output is not allowed".into()));
        let (f, t) = g.check((End { node: m, port: mi }, Side::In), (End { node: a, port: ao }, Side::Out)).unwrap();
        assert_eq!((f.node, t.node), (a, m));
        g.connect(f, t, 0.0);
        assert!(g.check((End { node: a, port: ao }, Side::Out), (End { node: m, port: mi }, Side::In)).is_err());
        let si = g.node(s).unwrap().ins[0].id;
        let so = g.node(s).unwrap().outs[0].id;
        g.connect(End { node: m, port: mo }, End { node: s, port: si }, 0.0);
        let back = g.connect(End { node: s, port: so }, End { node: m, port: g.node(m).unwrap().ins[1].id }, 0.0);
        let fb = g.feedback_wires();
        assert!(fb.contains(&back) && fb.len() == 2);
        let order = g.processing_order();
        assert_eq!(order.len(), 2);
    }

    #[test]
    fn splice_keeps_gain_on_first_wire_and_latency_adds_up() {
        let mut g = Graph::default();
        let a = g.add_device(&dev("VASIO8", 8, 8), 0.0, 0.0);
        let b = g.add_device(&dev("VASIO32", 32, 32), 0.0, 0.0);
        let w = g.connect(End { node: a, port: g.node(a).unwrap().outs[0].id }, End { node: b, port: g.node(b).unwrap().ins[0].id }, -4.0);
        let s = g.add_helper(Kind::Slot, 0.0, 0.0);
        let (x, y) = g.splice(w, s).unwrap();
        assert_eq!((g.wire(x).unwrap().gain_db, g.wire(y).unwrap().gain_db), (-4.0, 0.0));
        let p = g.path_latencies(20.0, &|n| if matches!(n.kind, Kind::Slot) { 1.5 } else { 0.0 });
        assert_eq!(p, vec![("VASIO8 → VASIO32".to_string(), 21.5)]);
    }

    #[test]
    fn json_round_trip_and_newer_version_refused() {
        let mut g = Graph::default();
        g.add_helper(Kind::Join, 1.0, 2.0);
        g.add_app("chrome.exe", "Chrome", 0.0, 0.0);
        let t = g.to_json();
        let back = Graph::from_json(&t).unwrap();
        assert_eq!(back, g);
        let newer = t.replacen("\"version\": 1", "\"version\": 99", 1);
        assert!(Graph::from_json(&newer).unwrap_err().contains("newer version"));
    }

    #[test]
    fn layout_changes_keep_wires() {
        let mut g = Graph::default();
        let a = g.add_device(&dev("VASIO8", 8, 8), 0.0, 0.0);
        let m = g.add_helper(Kind::Slot, 0.0, 0.0);
        let mi = g.node(m).unwrap().ins[0].id;
        let p34 = g.node(a).unwrap().outs[1].id;
        g.connect(End { node: a, port: p34 }, End { node: m, port: mi }, 0.0);
        g.set_device_layout(a, false);
        assert_eq!(g.node(a).unwrap().outs.len(), 8);
        let w = &g.wires[0];
        assert_eq!(g.node(a).unwrap().port(Side::Out, w.from.port).unwrap().ch, vec![2]);
        g.link(a, Side::Out, w.from.port).unwrap();
        assert_eq!(g.node(a).unwrap().port(Side::Out, g.wires[0].from.port).unwrap().ch, vec![2, 3]);
        g.unlink(a, Side::Out, g.wires[0].from.port).unwrap();
        assert_eq!(g.wires.len(), 1);
        g.prefs.default_pairs = false;
        let b = g.add_device(&dev("VASIO32", 32, 32), 0.0, 0.0);
        assert_eq!(g.node(b).unwrap().ins.len(), 32);
    }

    #[test]
    fn device_resync_keeps_links() {
        let mut g = Graph::default();
        let a = g.add_device(&dev("ASIO128", 4, 2), 0.0, 0.0);
        g.unlink(a, Side::Out, g.node(a).unwrap().outs[1].id).unwrap(); // 1/2, 3, 4
        g.sync_devices(&[dev("ASIO128", 6, 2)]);
        let labels: Vec<_> = g.node(a).unwrap().outs.iter().map(|p| p.label.clone()).collect();
        assert_eq!(labels, ["1/2", "3", "4", "5/6"]);
        g.sync_devices(&[]);
        assert!(g.node(a).unwrap().missing);
    }
}

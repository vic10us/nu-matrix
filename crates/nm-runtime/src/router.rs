//! Node canvas state of the runtime: the graph, its compilation into the engine's graph stage,
//! application capture streams, autosave, undo / redo and router presets.
//!
//! Plugin instances are owned by the UI thread (VST3 objects are not thread-safe); the app hands
//! their audio-thread side to [`Router::dsp`]. Without an instance a plugin node passes its input
//! through.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nm_core::fifo::{Concealer, DeviceFifo, Read};
use nm_core::mixer::point_gain;
use nm_core::{Address, Point, SLOTS, Topology};
use nm_engine::graph::{Mix, MixerMode, MixerProc, NodeDsp, Op, Out, Plan, Proc, SourceDsp, Src};
use nm_graph::{Graph, Id, Kind, MixMode, Node, Side, Wire, channel_map};

/// Delay before a removed wire / node really disappears (it is muted first, so it fades out).
const FADE: Duration = Duration::from_millis(80);
const SAVE_DELAY: Duration = Duration::from_millis(400);
const APP_RETRY: Duration = Duration::from_secs(2);

/// A router snapshot: graph plus routing grid points (undo / redo, presets).
#[derive(Clone)]
pub struct Snapshot {
    pub graph: String,
    pub grid: Vec<(Address, Point)>,
}

struct AppSrc {
    fifo: Arc<Mutex<DeviceFifo>>,
    conceal: Concealer,
    buf: Vec<f32>,
    sample_rate: u32,
}

impl SourceDsp for AppSrc {
    fn read(&mut self, outs: &mut [&mut [f32]], frames: usize) -> bool {
        if self.buf.len() < 2 * frames {
            return false;
        }
        let ok = self.fifo.lock().map(|mut f| f.read(&mut self.buf[..2 * frames], frames, self.sample_rate, false) == Read::Ok).unwrap_or(false);
        self.conceal.process(&mut self.buf[..2 * frames], frames, ok);
        for (k, o) in outs.iter_mut().enumerate() {
            let c = k.min(1);
            o.copy_from_slice(&self.buf[c * frames..(c + 1) * frames]);
        }
        ok
    }
}

struct AppCapture {
    exe: String,
    stream: Option<nm_audio::wasapi::WasapiStream>,
    /// Opening in progress on a worker thread (finding the process and activating the capture
    /// can take seconds; the UI thread never waits for it).
    opening: Option<std::sync::mpsc::Receiver<Result<nm_audio::wasapi::WasapiStream, String>>>,
    src: Arc<Mutex<AppSrc>>,
    retry_at: Instant,
    sample_rate: u32,
    frames: usize,
}

pub struct Router {
    pub graph: Graph,
    /// Autosave file (`Documents\nu-matrix\nu-matrix-router.json`).
    pub path: PathBuf,
    /// Bumped on every change (UI caches).
    pub revision: u64,
    save_at: Option<Instant>,
    /// Audio-thread side and latency (samples) of each plugin node with a live instance.
    pub dsp: HashMap<Id, (Arc<Mutex<dyn NodeDsp>>, u32)>,
    apps: HashMap<Id, AppCapture>,
    /// Removed nodes / wires still fading out, until the instant.
    ghosts: Vec<(Instant, Vec<Node>, Vec<Wire>)>,
    /// Graph-stage buffers of each helper / app port (meters): (node, side, port) → buffers.
    pub ports: HashMap<(Id, Side, Id), Vec<u32>>,
    /// Peak table of the running graph stage.
    pub peaks: Option<Arc<Vec<AtomicU32>>>,
    /// Problems shown on nodes (app not running, ...).
    pub status: HashMap<Id, String>,
    pub undo: Vec<Snapshot>,
    pub redo: Vec<Snapshot>,
    /// The graph file did not exist at start (the app shows the first-launch screens).
    pub first_launch: bool,
    /// Error reading the graph file (kept aside, not overwritten).
    pub load_error: Option<String>,
}

impl Router {
    pub fn load(dir: &std::path::Path) -> Self {
        let path = dir.join("nu-matrix-router.json");
        let (graph, first_launch, load_error) = match std::fs::read_to_string(&path) {
            Ok(t) => match Graph::from_json(&t) {
                Ok(g) => (g, false, None),
                Err(e) => (Graph::default(), false, Some(e)),
            },
            Err(_) => (Graph::default(), true, None),
        };
        Self {
            graph,
            path,
            revision: 1,
            save_at: None,
            dsp: HashMap::new(),
            apps: HashMap::new(),
            ghosts: Vec::new(),
            ports: HashMap::new(),
            peaks: None,
            status: HashMap::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            first_launch,
            load_error,
        }
    }

    /// Writes the graph file now (when changes are pending).
    pub fn save(&mut self) {
        if self.save_at.take().is_some() && self.load_error.is_none() {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, self.graph.to_json()).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn schedule_save(&mut self) {
        self.save_at = Some(Instant::now() + SAVE_DELAY);
        self.revision += 1;
    }

    /// Marks a removed node / wire for fading out.
    pub fn fade_out(&mut self, nodes: Vec<Node>, wires: Vec<Wire>) {
        if !nodes.is_empty() || !wires.is_empty() {
            self.ghosts.push((Instant::now() + FADE, nodes, wires));
        }
    }

    /// Effective linear gain of a wire (0 when muted by mute / solo / mute all).
    fn wire_gain(g: &Graph, w: &Wire, offset_db: f32) -> f32 {
        if g.wire_mute(w).is_some() || g.node(w.from.node).is_some_and(|n| n.missing) {
            return 0.0;
        }
        let g = point_gain(w.gain_db + offset_db, 0);
        if w.phase { -g } else { g }
    }

    /// Grid cross-points the canvas silences (muted / soloed-away device-to-device wires).
    pub fn mute_mask(&self) -> Vec<(usize, usize)> {
        let g = &self.graph;
        g.wires.iter().filter(|w| g.is_grid_wire(w) && !w.muted && g.wire_mute(w).is_some()).flat_map(|w| g.wire_all_points(w)).collect()
    }

    /// Compiles the graph (plus fading ghosts) into an engine plan.
    pub fn compile(&mut self) -> Plan {
        let topo = Topology::new();
        let mut g = self.graph.clone();
        for (_, nodes, wires) in &self.ghosts {
            for n in nodes {
                if g.node(n.id).is_none() {
                    let mut n = n.clone();
                    n.muted = true;
                    g.nodes.push(n);
                }
            }
            for w in wires {
                if g.wire(w.id).is_none() {
                    let mut w = w.clone();
                    w.muted = true;
                    g.wires.push(w);
                }
            }
        }
        // Buffers: each helper / app node gets its input channels then its output channels.
        let mut next = 0u32;
        let mut base_in: HashMap<Id, u32> = HashMap::new();
        let mut base_out: HashMap<Id, u32> = HashMap::new();
        for n in g.nodes.iter().filter(|n| !n.is_device()) {
            base_in.insert(n.id, next);
            next += n.channels(Side::In) as u32;
            base_out.insert(n.id, next);
            next += n.channels(Side::Out) as u32;
        }
        self.ports.clear();
        for n in g.nodes.iter().filter(|n| !n.is_device()) {
            for p in &n.ins {
                self.ports.insert((n.id, Side::In, p.id), p.ch.iter().map(|&c| base_in[&n.id] + c as u32).collect());
            }
            for p in &n.outs {
                self.ports.insert((n.id, Side::Out, p.id), p.ch.iter().map(|&c| base_out[&n.id] + c as u32).collect());
            }
        }
        let key = |w: Id, a: usize, b: usize| ((w as u64) << 16) | ((a as u64) << 8) | b as u64;
        let mut ops = Vec::new();
        let mut outs = Vec::new();
        for id in g.processing_order() {
            let n = g.node(id).unwrap();
            let (bi, bo) = (base_in[&id], base_out[&id]);
            let (ni, no) = (n.channels(Side::In) as u32, n.channels(Side::Out) as u32);
            if ni > 0 {
                ops.push(Op::Zero { start: bi, len: ni });
            }
            for w in g.wires.iter().filter(|w| w.to.node == id) {
                let Some((f, fp, _, tp)) = g.ends(w) else { continue };
                for (a, b, off) in channel_map(fp.ch.len(), tp.ch.len()) {
                    let src = match f.slot() {
                        Some(s) => Src::Row((topo.in_base[s] + fp.ch[a]) as u32),
                        None => Src::Buf(base_out[&f.id] + fp.ch[a] as u32),
                    };
                    ops.push(Op::Mix(Mix { src, dst: bi + tp.ch[b] as u32, gain: Self::wire_gain(&g, w, off), key: key(w.id, a, b) }));
                }
            }
            let ins: Vec<u32> = (bi..bi + ni).collect();
            let ov: Vec<u32> = (bo..bo + no).collect();
            let proc_ = if n.muted {
                Proc::Silence { outs: ov }
            } else {
                match &n.kind {
                    Kind::Join | Kind::Slot => Proc::Copy { ins, outs: ov },
                    Kind::Plugin(_) => match self.dsp.get(&id) {
                        Some((d, _)) if !n.bypass => Proc::Dsp { dsp: d.clone(), ins, outs: ov },
                        _ => Proc::Copy { ins, outs: ov },
                    },
                    Kind::Mapper { .. } => Proc::Downmix { ins, out: [bo, bo + 1] },
                    Kind::Mixer { mode, pick, trim_db, inputs, mutes, solos } => {
                        let any_solo = solos.iter().any(|&s| s);
                        let enabled = (0..*inputs).map(|k| !mutes.get(k).copied().unwrap_or(false) && (!any_solo || solos.get(k).copied().unwrap_or(false))).collect();
                        let connected = n.ins.iter().filter(|p| g.wires_into(id, p.id) > 0).count();
                        let pairs = (0..*inputs as u32).map(|k| [bi + 2 * k, bi + 2 * k + 1]).collect();
                        let mode = match mode {
                            MixMode::Sum => MixerMode::Sum,
                            MixMode::Average => MixerMode::Average,
                            MixMode::Pick => MixerMode::Pick,
                            MixMode::Priority => MixerMode::Priority,
                        };
                        Proc::Mixer(MixerProc::new(pairs, [bo, bo + 1], mode, *pick, point_gain(*trim_db, 0), enabled, connected))
                    }
                    Kind::App { .. } => match self.apps.get(&id) {
                        Some(a) if a.stream.is_some() => Proc::Source { src: a.src.clone(), outs: ov },
                        _ => Proc::Silence { outs: ov },
                    },
                    Kind::Device { .. } => continue,
                }
            };
            ops.push(Op::Proc(proc_));
        }
        for w in &g.wires {
            let Some((f, fp, t, tp)) = g.ends(w) else { continue };
            let (None, Some(s)) = (f.slot(), t.slot()) else { continue };
            for (a, b, off) in channel_map(fp.ch.len(), tp.ch.len()) {
                outs.push(Out { src: base_out[&f.id] + fp.ch[a] as u32, out: (topo.out_base[s] + tp.ch[b]) as u32, gain: Self::wire_gain(&g, w, off), key: key(w.id, a, b) });
            }
        }
        Plan { buffers: next as usize, ops, outs }
    }

    /// Opens / closes application capture streams to match the app nodes. Returns true when a
    /// stream started or stopped (the plan must be recompiled).
    pub fn sync_apps(&mut self, running: Option<(u32, usize)>) -> bool {
        let mut changed = false;
        let want: Vec<(Id, String)> = self.graph.nodes.iter().filter_map(|n| if let Kind::App { exe } = &n.kind { Some((n.id, exe.clone())) } else { None }).collect();
        let before = self.apps.len();
        self.apps.retain(|id, _| want.iter().any(|(w, _)| w == id));
        changed |= self.apps.len() != before;
        let Some((sr, frames)) = running else {
            if !self.apps.is_empty() {
                self.apps.clear();
                changed = true;
            }
            return changed;
        };
        for (id, exe) in want {
            let stale = self.apps.get(&id).is_some_and(|a| a.sample_rate != sr || a.frames != frames || !a.exe.eq_ignore_ascii_case(&exe) || a.stream.as_ref().is_some_and(|s| s.failed()));
            if stale {
                self.apps.remove(&id);
                changed = true;
            }
            let entry = self.apps.entry(id).or_insert_with(|| AppCapture {
                exe: exe.clone(),
                stream: None,
                opening: None,
                src: Arc::new(Mutex::new(AppSrc { fifo: Arc::new(Mutex::new(DeviceFifo::new(2, 4 * frames, sr))), conceal: Concealer::new(2, frames), buf: vec![0.0; 2 * frames], sample_rate: sr })),
                retry_at: Instant::now(),
                sample_rate: sr,
                frames,
            });
            if let Some(rx) = &entry.opening {
                match rx.try_recv() {
                    Ok(Ok(s)) => {
                        entry.stream = Some(s);
                        entry.opening = None;
                        self.status.remove(&id);
                        changed = true;
                    }
                    Ok(Err(e)) => {
                        entry.opening = None;
                        entry.retry_at = Instant::now() + APP_RETRY;
                        self.status.insert(id, e);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => entry.opening = None,
                }
            } else if entry.stream.is_none() && Instant::now() >= entry.retry_at {
                let fifo = entry.src.lock().unwrap().fifo.clone();
                let cb: nm_audio::Callback = Box::new(move |i: &[f32], _o: &mut [f32], n| {
                    if let Ok(mut f) = fifo.lock() {
                        f.write(i, n);
                    }
                });
                let (tx, rx) = std::sync::mpsc::channel();
                let exe2 = exe.clone();
                let spawned = std::thread::Builder::new().name(format!("open-{exe}")).spawn(move || {
                    let _ = tx.send(nm_audio::process::open_process(&exe2, sr, frames, cb));
                });
                if spawned.is_ok() {
                    entry.opening = Some(rx);
                } else {
                    entry.retry_at = Instant::now() + APP_RETRY;
                }
            }
        }
        changed
    }

    /// Housekeeping: expired ghosts (true → recompile) and the debounced save.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let n = self.ghosts.len();
        self.ghosts.retain(|(t, _, _)| *t > now);
        if self.save_at.is_some_and(|t| now >= t) {
            self.save_at = Some(now);
            self.save();
        }
        n != self.ghosts.len()
    }

    /// Latency of a node's own processing, in samples.
    pub fn node_latency(&self, n: &Node) -> u32 {
        match &n.kind {
            Kind::Plugin(_) if !n.bypass => self.dsp.get(&n.id).map(|d| d.1).unwrap_or(0),
            _ => 0,
        }
    }

    /// Level (peak since last call) of a helper / app port's channels.
    pub fn port_peaks(&self, node: Id, side: Side, port: Id) -> Option<Vec<f32>> {
        let p = self.peaks.as_ref()?;
        let b = self.ports.get(&(node, side, port))?;
        Some(b.iter().map(|&x| p.get(x as usize).map(|a| f32::from_bits(a.swap(0, std::sync::atomic::Ordering::Relaxed))).unwrap_or(0.0)).collect())
    }
}

/// Router preset file: the graph plus the routing grid points.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PresetFile {
    pub version: u32,
    pub graph: Graph,
    /// (global input, global output, dB, flags).
    pub grid: Vec<(usize, usize, f32, u8)>,
}

pub fn preset_dir(app_dir: &std::path::Path) -> PathBuf {
    app_dir.join("router-presets")
}

/// Names of the saved router presets.
pub fn list_presets(app_dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(preset_dir(app_dir))
        .map(|rd| rd.flatten().filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().into_owned())).collect())
        .unwrap_or_default();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

/// Slot device info for the canvas (names: grid channel names, else driver names).
pub fn device_info(rt: &crate::Runtime, slot: usize) -> nm_graph::DeviceInfo {
    let act = rt.activity();
    let st = &rt.status[slot];
    let (ni, no) = (act.ins(slot), act.outs(slot));
    let names = |input: bool, n: usize| -> Vec<String> {
        (0..n)
            .map(|c| {
                let g = if input { rt.grid.input_name(slot, c) } else { rt.grid.output_name(slot, c) };
                if !g.is_empty() {
                    return g.to_string();
                }
                let d = if input { &st.input_names } else { &st.output_names };
                d.get(c).cloned().unwrap_or_default()
            })
            .collect()
    };
    let name = rt.device_name(slot).map(|s| s.to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| SLOTS[slot].uniq.to_string());
    nm_graph::DeviceInfo { slot, name, online: ni + no > 0, produces: ni, accepts: no, out_names: names(true, ni), in_names: names(false, no) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nm_graph::{DeviceInfo, End};

    #[test]
    fn compile_routes_device_through_mixer_and_fades_removed_wires() {
        let mut r = Router::load(std::path::Path::new("Z:/nonexistent"));
        let s8 = Topology::slot_index("VASIO8").unwrap();
        let d = DeviceInfo { slot: s8, name: "VASIO8".into(), online: true, produces: 8, accepts: 8, ..Default::default() };
        let g = &mut r.graph;
        let a = g.add_device(&d, 0.0, 0.0);
        let m = g.add_helper(Graph::new_mixer(2), 0.0, 0.0);
        let (ao, ai) = (g.node(a).unwrap().outs[0].id, g.node(a).unwrap().ins[1].id);
        let (mi, mo) = (g.node(m).unwrap().ins[0].id, g.node(m).unwrap().outs[0].id);
        g.connect(End { node: a, port: ao }, End { node: m, port: mi }, -6.0);
        let w = g.connect(End { node: m, port: mo }, End { node: a, port: ai }, 0.0);
        let p = r.compile();
        assert_eq!(p.buffers, 6); // mixer: 4 in + 2 out
        assert_eq!(p.outs.len(), 2);
        let topo = Topology::new();
        assert_eq!(p.outs[0].out as usize, topo.out_base[s8] + 2);
        let mixes: Vec<_> = p.ops.iter().filter_map(|o| if let Op::Mix(m) = o { Some(*m) } else { None }).collect();
        assert_eq!(mixes.len(), 2);
        assert!((mixes[0].gain - 0.501_187).abs() < 1e-5);
        assert_eq!(mixes[0].src, Src::Row(topo.in_base[s8] as u32));
        // Removing the output wire: it stays in the plan, muted, until the fade has passed.
        let old = r.graph.wire(w).unwrap().clone();
        r.graph.remove_wire(w);
        r.fade_out(Vec::new(), vec![old]);
        let p = r.compile();
        assert_eq!(p.outs.len(), 2);
        assert!(p.outs.iter().all(|o| o.gain == 0.0));
    }
}

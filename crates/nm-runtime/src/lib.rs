//! nu-matrix application runtime, shared by the UI (`nm-app`) and the headless engine
//! (`nm-matrix`): configuration (VB-Audio Matrix settings format), engine start/stop/restart with the
//! configured devices, one command entry point for every change (UI actions are expressed in the
//! VB-Audio Matrix command language, as VB-Audio Matrix logs them), undo/redo, preset files, log, meters.

pub mod convert;
pub mod core;
pub mod devices;
pub mod log;
pub mod midi;
pub mod paths;
pub mod remote;
pub mod router;
pub mod vban;

/// Automatic engine restarts allowed within a minute.
pub const MAX_AUTO_RESTARTS: usize = 3;

/// Who serves a virtual ASIO block: VB-Audio Matrix (process running) or another
/// nu-matrix engine (named mutex `Local\nu-matrix-engine-<mapping>`, held while serving).
mod engine_lock {
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenMutexW};

    fn name(mapping: &str) -> Vec<u16> {
        format!("Local\\nu-matrix-engine-{mapping}").encode_utf16().chain(Some(0)).collect()
    }

    pub fn held(mapping: &str) -> bool {
        let h = unsafe { OpenMutexW(0x0010_0000, 0, name(mapping).as_ptr()) };
        if !h.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
            return true;
        }
        crate::original_matrix_running()
    }

    /// Held for the life of the process (the mapping is never released either).
    pub fn take(mapping: &str) {
        unsafe { CreateMutexW(std::ptr::null(), 0, name(mapping).as_ptr()) };
    }
}

/// CLSIDs of the ASIO drivers a running VB-Audio Matrix is configured with (its last
/// settings); empty when it is not running.
pub fn original_asio_drivers() -> Vec<nm_asio::Guid> {
    if !original_matrix_running() {
        return Vec::new();
    }
    let Some(p) = paths::documents().map(|d| d.join("VBAudioMatrix").join(paths::LAST)) else { return Vec::new() };
    let Some(s) = std::fs::read_to_string(p).ok().and_then(|t| Settings::from_xml(&t).ok()) else { return Vec::new() };
    s.slots
        .iter()
        .filter_map(|e| match e {
            SlotEntry::AsioDevice { guid, .. } => nm_asio::Guid::parse(guid),
            _ => None,
        })
        .collect()
}

/// Whether VB-Audio Matrix is running (`tasklist`, no process access needed).
pub fn original_matrix_running() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("\"vbaudiomatrixcoconut"))
        .unwrap_or(false)
}

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nm_audio::asio::AsioInfo;
use nm_core::fifo::{Concealer, DeviceFifo};
use nm_core::{Activity, Address, Grid, Point, SLOTS, SlotKind, SlotState, Topology};
use nm_engine::Engine;
use nm_ipc::{Mapping, SampleType, Server, Variant};
use nm_persist::{OutDelay, PresetPatch, Settings, SlotEntry};
use nm_script::Interpreter;
use nm_script::lex::{Op, split};
use nm_script::parse::parse;

pub use crate::core::Meters;
use crate::core::{Core, Coupled};
use crate::devices::Stream;
pub use crate::log::{Log, Source};

type Shared = Arc<Mutex<Option<Core>>>;
type FifoPair = (Option<Arc<Mutex<DeviceFifo>>>, Option<Arc<Mutex<DeviceFifo>>>);

/// Process-level options (not part of the settings file).
#[derive(Debug, Clone)]
pub struct Options {
    /// Engine sample rate ("Preferred Main SampleRate").
    pub sample_rate: u32,
    /// Block size of the internal clock ("Buffering Internal CLOCK").
    pub clock_frames: usize,
    /// Prefix for virtual-ASIO mapping names (tests); empty = VB-Audio Matrix's names.
    pub mapping_prefix: String,
    /// WDM exclusive mode for (inputs, outputs).
    pub exclusive: (bool, bool),
    /// Extra ASIO drivers not in the registry.
    pub extra_asio: Vec<AsioInfo>,
    /// Test aid: WDM input slots capture render endpoints in loopback mode.
    pub loopback: bool,
    /// `MaxOutDelayMS` (clamped 500..5000 like VB-Audio Matrix).
    pub max_out_delay_ms: u32,
    /// "Virtual ASIO Type": Int32LSB instead of Float32LSB samples in the shared memory.
    pub vasio_int32: bool,
    /// "Restart the Audio Engine Automatically (Master Device)": restart on driver reset / resync requests and
    /// lost devices.
    pub auto_restart: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { sample_rate: 48_000, clock_frames: 512, mapping_prefix: String::new(), exclusive: (false, false), extra_asio: Vec::new(), loopback: false, max_out_delay_ms: 500, vasio_int32: false, auto_restart: true }
    }
}

/// What a slot is doing right now (System settings "Status" column, main-window slot panels).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlotStatus {
    pub running: bool,
    pub error: Option<String>,
    /// Device / endpoint name as opened.
    pub device: String,
    pub sample_rate: u32,
    pub frames: usize,
    pub inputs: usize,
    pub outputs: usize,
    pub bits: u32,
    pub master: bool,
    /// Driver channel names (ASIO), shown in the routing grid.
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineInfo {
    pub running: bool,
    pub sample_rate: u32,
    pub frames: usize,
    /// Clock master slot (`None` = internal clock).
    pub master: Option<usize>,
    pub inputs: usize,
    pub outputs: usize,
    pub points: usize,
}

struct Live {
    shared: Shared,
    streams: Vec<(usize, Stream)>,
    clock: Option<(JoinHandle<()>, Arc<AtomicBool>)>,
}

/// Maximum undo levels.
pub const UNDO_LEVELS: usize = 64;

pub struct Runtime {
    pub settings: Settings,
    pub grid: Grid,
    pub interp: Interpreter,
    pub opts: Options,
    pub status: Vec<SlotStatus>,
    pub info: EngineInfo,
    pub meters: Arc<Meters>,
    pub log: Log,
    /// Folder holding the settings files and the preset folder.
    pub dir: PathBuf,
    /// Currently selected preset (0-based).
    pub selected_preset: usize,
    /// Bumped on every change, for UI caches.
    pub revision: u64,
    /// Settings changed since the last save.
    pub dirty: bool,
    /// `Command.Shutdown;` received.
    pub shutdown_requested: bool,
    /// `Command.Show = n;` received (UI picks it up).
    pub show_request: Option<i32>,
    /// "Limit Remote Gain to 0 dBfs": gains set over VBAN are clamped to 0 dB.
    pub limit_remote_gain: bool,
    /// MIDI learn: index of the map item waiting for a message.
    pub midi_learn: Option<usize>,
    /// MIDI learn for a Router canvas target.
    pub router_midi_learn: Option<nm_graph::MidiTarget>,
    /// Engine restarts are only requested (`restart_pending`) and run by the owner on a worker
    /// thread, so a UI thread never waits for devices to reopen.
    pub defer_restarts: bool,
    pub restart_pending: bool,
    /// Automatic restarts in the last minute; after [`MAX_AUTO_RESTARTS`] they pause until the
    /// engine is restarted by hand, so a device that keeps failing cannot restart it in a loop.
    auto_restarts: Vec<Instant>,
    pub auto_restart_paused: bool,
    /// Talkback / Monitor buttons and their targets (input?, global channel).
    pub talkback_on: bool,
    pub monitor_on: bool,
    pub talk_target: Option<(bool, usize)>,
    pub monitor_target: Option<(bool, usize)>,
    undo: Vec<Vec<(Address, Point)>>,
    redo: Vec<Vec<(Address, Point)>>,
    mappings: HashMap<usize, &'static Mapping>,
    /// The VBAN UDP socket (port, socket), shared by the receive thread and outgoing streams.
    vban_sock: Option<(u16, std::net::UdpSocket)>,
    /// Incoming VBAN audio streams of the running engine.
    pub vban_in: vban::Registry,
    /// Matrix VAIO driver while VAIO slots run, and the mapped VAIO indices.
    vaio: Option<(Arc<nm_audio::vaio::Driver>, Vec<u32>)>,
    live: Option<Live>,
    /// Node canvas (nu-router): graph, plan, app captures, presets.
    pub router: router::Router,
    /// Runtime revision the canvas last synchronised its device nodes / grid wires with.
    router_seen: u64,
}

impl Runtime {
    /// Creates a runtime from settings; call [`Runtime::start`] to run the engine.
    pub fn new(settings: Settings, opts: Options, dir: PathBuf) -> Self {
        let grid = convert::grid_from_data(&settings.grid);
        let router = router::Router::load(&dir);
        let mut rt = Self {
            settings,
            grid,
            interp: Interpreter::default(),
            opts,
            status: vec![SlotStatus::default(); SLOTS.len()],
            info: EngineInfo::default(),
            meters: Arc::new(Meters::new()),
            log: Log::default(),
            dir,
            selected_preset: 0,
            revision: 0,
            dirty: false,
            shutdown_requested: false,
            show_request: None,
            limit_remote_gain: false,
            midi_learn: None,
            router_midi_learn: None,
            defer_restarts: false,
            restart_pending: false,
            auto_restarts: Vec::new(),
            auto_restart_paused: false,
            talkback_on: false,
            monitor_on: false,
            talk_target: None,
            monitor_target: None,
            undo: Vec::new(),
            redo: Vec::new(),
            mappings: HashMap::new(),
            vban_sock: None,
            vban_in: Default::default(),
            vaio: None,
            live: None,
            router,
            router_seen: 0,
        };
        rt.load_presets();
        midi::complete(&mut rt.settings.midi_map, rt.interp.presets.len());
        rt
    }

    /// Loads the startup configuration: the clone's last settings, else (first start) the
    /// VB-Audio Matrix's last settings, else defaults.
    pub fn load_startup(opts: Options) -> Self {
        let dir = paths::app_dir();
        let own = dir.join(paths::LAST);
        let orig = paths::original_dir().map(|d| d.join(paths::LAST));
        let (settings, from) = match std::fs::read_to_string(&own).ok().and_then(|s| Settings::from_xml(&s).ok()) {
            Some(s) => (s, Some(own.clone())),
            None => match orig.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| Settings::from_xml(&s).ok()) {
                Some(s) => (s, orig.clone()),
                None => (Settings::from_xml(DEFAULT_SETTINGS).unwrap(), None),
            },
        };
        let imported = from.is_some() && from != Some(own);
        let mut rt = Self::new(settings, opts, dir);
        if imported {
            // First start: presets come from VB-Audio Matrix's preset folder (read only; they are
            // written to the clone's folder when changed).
            if let Some(d) = paths::original_dir() {
                let pd = paths::preset_dir(&d, &rt.settings.preset_folder);
                rt.load_presets_from(&pd);
            }
        }
        match from {
            Some(p) => rt.log.push(Source::Syst, &format!("Loaded the startup settings: {}", p.display())),
            None => rt.log.push(Source::Syst, "No settings file found: using the default settings"),
        }
        rt
    }

    pub fn preset_dir(&self) -> PathBuf {
        paths::preset_dir(&self.dir, &self.settings.preset_folder)
    }

    fn load_presets(&mut self) {
        let dir = self.preset_dir();
        self.load_presets_from(&dir);
    }

    fn load_presets_from(&mut self, dir: &Path) {
        for n in 0..self.interp.presets.len() {
            let p = dir.join(nm_persist::preset::file_name(n + 1));
            self.interp.presets[n] = std::fs::read_to_string(&p)
                .ok()
                .and_then(|s| PresetPatch::from_xml(&s).ok())
                .map(|pp| convert::preset_from_patch(&pp))
                .unwrap_or_default();
        }
    }

    fn save_preset(&mut self, n: usize) {
        let dir = self.preset_dir();
        let path = dir.join(nm_persist::preset::file_name(n + 1));
        let p = &self.interp.presets[n];
        let r = if p.is_empty() && p.name.is_empty() && p.comment.is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, convert::preset_to_patch(p).to_xml()))
        };
        if let Err(e) = r {
            self.log.push(Source::Syst, &format!("Cannot save preset {}: {e}", n + 1));
        }
    }

    /// The configuration as it would be saved now.
    pub fn current_settings(&self) -> Settings {
        let mut s = self.settings.clone();
        s.grid = convert::grid_to_data(&self.grid);
        s
    }

    pub fn save_settings(&mut self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(path, self.current_settings().to_xml())?;
        self.log.push(Source::Syst, &format!("Save Settings: {}", path.display()));
        Ok(())
    }

    /// Saves the last settings and rotates the daily backups (Today → Yesterday once per day).
    pub fn save_last(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let today = self.dir.join(paths::TODAY);
        let stamp = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let day = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0);
        let now = std::time::SystemTime::now();
        if stamp(&today).is_none_or(|t| day(t) != day(now)) {
            if today.exists() {
                let _ = std::fs::rename(&today, self.dir.join(paths::YESTERDAY));
            }
            std::fs::write(&today, self.current_settings().to_xml())?;
        }
        std::fs::write(self.dir.join(paths::LAST), self.current_settings().to_xml())?;
        self.dirty = false;
        Ok(())
    }

    pub fn load_settings(&mut self, path: &Path, grid_only: bool) -> Result<(), String> {
        let doc = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        if grid_only {
            let g = Settings::from_xml(&doc).map(|s| s.grid).or_else(|_| nm_persist::settings::grid_file_from_xml(&doc)).map_err(|e| format!("{e:?}"))?;
            self.push_undo();
            self.grid = convert::grid_from_data(&g);
            self.grid_changed();
            self.log.push(Source::User, &format!("Load Grid Settings: {}", path.display()));
        } else {
            let s = Settings::from_xml(&doc).map_err(|e| format!("{e:?}"))?;
            self.push_undo();
            self.grid = convert::grid_from_data(&s.grid);
            self.settings = s;
            self.load_presets();
            self.log.push(Source::User, &format!("Load All Settings: {}", path.display()));
            self.restart();
        }
        self.dirty = true;
        Ok(())
    }

    pub fn save_grid(&mut self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, nm_persist::settings::grid_file_to_xml(&convert::grid_to_data(&self.grid)))?;
        self.log.push(Source::User, &format!("Save Grid Settings: {}", path.display()));
        Ok(())
    }

    // ------------------------------------------------------------------ engine lifecycle

    /// The VBAN socket bound on `port` (bound on first use, rebound when the port changes).
    pub fn vban_socket(&mut self, port: u16) -> std::io::Result<std::net::UdpSocket> {
        if self.vban_sock.as_ref().is_none_or(|(p, _)| *p != port) {
            self.vban_sock = None;
            self.vban_sock = Some((port, std::net::UdpSocket::bind(("0.0.0.0", port))?));
        }
        self.vban_sock.as_ref().unwrap().1.try_clone()
    }

    pub fn is_running(&self) -> bool {
        self.live.is_some()
    }

    /// Opens the configured devices and starts the engine.
    pub fn start(&mut self) {
        if self.live.is_some() {
            return;
        }
        let sr = self.opts.sample_rate;
        let mut act = Activity::default();
        self.status = vec![SlotStatus::default(); SLOTS.len()];

        // Virtual ASIO: claim (or reuse) the mappings.
        let mut vasio_slots = Vec::new();
        for s in &self.settings.slots {
            if let SlotEntry::VirtualAsio { uniq, online: 1, .. } = s {
                let (Some(slot), Some(v)) = (Topology::slot_index(uniq), Variant::by_uniq(uniq)) else { continue };
                let m = match self.mappings.get(&slot) {
                    Some(m) => *m,
                    None => {
                        let name = format!("{}{}", self.opts.mapping_prefix, v.mapping_name());
                        match Mapping::open_named(v, &name, true) {
                            // The flag alone can be stale: VB-Audio Matrix leaves it set when it shuts
                            // down while a client keeps the block alive.
                            Ok(m) if !m.created() && m.block().engine_running() && engine_lock::held(&name) => {
                                self.status[slot].error = Some("already served by another engine".into());
                                continue;
                            }
                            Ok(m) => {
                                let m: &'static Mapping = Box::leak(Box::new(m));
                                self.mappings.insert(slot, m);
                                engine_lock::take(&name);
                                m
                            }
                            Err(e) => {
                                self.status[slot].error = Some(e.to_string());
                                continue;
                            }
                        }
                    }
                };
                act.slots[slot] = SlotState { active: true, inputs: v.channels, outputs: v.channels };
                vasio_slots.push((slot, v, m));
            }
        }

        // Physical devices: the master first (it fixes the block size), then the others.
        let shared: Shared = Arc::new(Mutex::new(None));
        let mut wanted = devices::resolve(&self.settings.slots, &self.settings.option_dev, &self.opts.extra_asio, self.opts.loopback, &mut |slot, e| {
            self.status[slot].error = Some(e);
        });
        // Never open an ASIO driver a running VB-Audio Matrix is configured to use: a
        // second init on a driver that is streaming can leave some drivers unusable.
        let busy = original_asio_drivers();
        wanted.retain(|w| match &w.target {
            devices::Target::Asio(a) if busy.contains(&a.clsid) => {
                self.status[w.slot].error = Some("in use by VB-Audio Matrix".into());
                self.log.push(Source::Syst, &format!("{}: {} is used by the running VB-Audio Matrix; not opened", SLOTS[w.slot].uniq, a.name));
                false
            }
            _ => true,
        });
        let mut streams: Vec<(usize, Stream)> = Vec::new();
        let mut master = None;
        let mut frames = self.opts.clock_frames;
        if let Some(w) = wanted.iter().find(|w| w.master) {
            let sh = shared.clone();
            let cb: nm_audio::Callback = Box::new(move |i: &[f32], o: &mut [f32], n: usize| {
                if let Some(core) = sh.lock().unwrap().as_mut() {
                    core.cycle(i, o, n);
                }
            });
            match devices::open(w, sr, w.frames, self.opts.exclusive, cb) {
                Ok(s) => {
                    frames = s.info().frames;
                    master = Some(w.slot);
                    act.slots[w.slot] = SlotState { active: true, inputs: s.info().inputs, outputs: s.info().outputs };
                    self.status[w.slot] = status_of(s.info(), true);
                    streams.push((w.slot, s));
                }
                Err(e) => {
                    self.log.push(Source::Syst, &format!("{}: Master Device Cannot Start. {e}", SLOTS[w.slot].uniq));
                    self.status[w.slot].error = Some(e);
                }
            }
        }
        let mut coupled = Vec::new();
        let mut connect: Vec<(Arc<OnceLock<FifoPair>>, FifoPair)> = Vec::new();
        for w in wanted.iter().filter(|w| Some(w.slot) != master) {
            let cell: Arc<OnceLock<FifoPair>> = Arc::new(OnceLock::new());
            let c2 = cell.clone();
            let cb: nm_audio::Callback = Box::new(move |i: &[f32], o: &mut [f32], n: usize| {
                let Some((cap, play)) = c2.get() else { return };
                if let Some(f) = cap {
                    f.lock().unwrap().write(i, n);
                }
                if let Some(f) = play {
                    f.lock().unwrap().read(o, n, sr, false);
                }
            });
            match devices::open(w, sr, w.frames, self.opts.exclusive, cb) {
                Ok(s) => {
                    let i = s.info().clone();
                    let (cap, play) = devices::fifos(&i, frames, i.sample_rate);
                    connect.push((cell.clone(), (cap.clone(), play.clone())));
                    act.slots[w.slot] = SlotState { active: true, inputs: i.inputs, outputs: i.outputs };
                    self.status[w.slot] = status_of(&i, false);
                    if i.sample_rate != sr {
                        self.status[w.slot].error = Some(format!("device at {} Hz, engine at {sr} Hz", i.sample_rate));
                    }
                    coupled.push(Coupled { slot: w.slot, uniq: SLOTS[w.slot].uniq, capture: cap, playback: play, conceal: Concealer::new(i.inputs, frames), missing_blocks: 0 });
                    streams.push((w.slot, s));
                }
                Err(e) => {
                    self.log.push(Source::Syst, &format!("{}: Device Not Started: {e}", SLOTS[w.slot].uniq));
                    self.status[w.slot].error = Some(e);
                }
            }
        }

        // VBAN slots: incoming stream n → slot inputs, slot outputs → outgoing stream n.
        let mut vban_out = Vec::new();
        let mut vban_in = Vec::new();
        let service = remote::configured(&self.settings);
        let vban_slots: Vec<usize> = self.settings.slots.iter().filter(|e| matches!(e, SlotEntry::Vban { online: 1, .. })).filter_map(|e| Topology::slot_index(e.uniq())).collect();
        for s in vban_slots {
            let d = &SLOTS[s];
            let Some((port, _)) = service.clone() else {
                self.status[s].error = Some("VBAN is off".into());
                continue;
            };
            let n = d.index as i32 + 1;
            let sin = self.settings.vban.streams_in.iter().find(|x| x.index == n && x.status == 1).cloned();
            let sout = self.settings.vban.streams_out.iter().find(|x| x.index == n && x.status == 1 && !x.ip.trim().is_empty()).cloned();
            let mut st = SlotStatus { sample_rate: sr, frames, bits: 32, ..Default::default() };
            let mut names = Vec::new();
            if let Some(i) = &sin {
                let fifo = Arc::new(Mutex::new(DeviceFifo::new(d.channels, vban::ring_frames(frames, i.nq), sr)));
                vban_in.push(Arc::new(vban::InStream {
                    slot: s,
                    name: i.name.clone(),
                    from: i.ip.trim().parse().ok(),
                    channels: d.channels,
                    sample_rate: sr,
                    fifo: fifo.clone(),
                    packets: Default::default(),
                    rejected: Default::default(),
                }));
                coupled.push(Coupled { slot: s, uniq: d.uniq, capture: Some(fifo), playback: None, conceal: Concealer::new(d.channels, frames), missing_blocks: 0 });
                st.inputs = d.channels;
                names.push(format!("in: {}", i.name));
            }
            if let Some(o) = &sout {
                let to = format!("{}:{}", o.ip.trim(), o.port).parse::<std::net::SocketAddr>();
                match (to, self.vban_socket(port)) {
                    (_, Err(e)) => st.error = Some(format!("UDP {port}: {e}")),
                    (Err(_), _) => st.error = Some(format!("bad address {}", o.ip)),
                    (Ok(_), Ok(_)) if o.sample_rate != sr as i32 => st.error = Some(format!("stream at {} Hz, engine at {sr} Hz", o.sample_rate)),
                    (Ok(to), Ok(sock)) => {
                        let ch = (o.channels.max(1) as usize).min(d.channels);
                        vban_out.push(vban::OutStream { slot: s, name: o.name.clone(), sock, to, channels: ch, sample_rate: sr, data: vban::data_type(o.format), frame: 0, errors: 0 });
                        st.outputs = ch;
                        names.push(format!("out: {} → {to}", o.name));
                    }
                }
            }
            if st.inputs + st.outputs == 0 {
                st.error.get_or_insert_with(|| "no VBAN stream enabled for this slot".into());
                self.status[s] = st;
                continue;
            }
            st.running = true;
            st.device = names.join(", ");
            act.slots[s] = SlotState { active: true, inputs: st.inputs, outputs: st.outputs };
            self.status[s] = st;
        }
        *self.vban_in.lock().unwrap() = vban_in;

        // Matrix VAIO slots (installed VB-Matrix VAIO driver, shared rings).
        let mut vaio_ports = Vec::new();
        let vaio_slots: Vec<usize> = self.settings.slots.iter().filter(|e| matches!(e, SlotEntry::Vaio { online: 1, .. })).filter_map(|e| Topology::slot_index(e.uniq())).collect();
        if !vaio_slots.is_empty() {
            match nm_audio::vaio::Driver::open() {
                Ok(drv) => {
                    drv.start(true);
                    let mut mapped = Vec::new();
                    for s in vaio_slots {
                        let idx = SLOTS[s].index as u32;
                        let _ = drv.info(idx);
                        match drv.map(idx) {
                            Some((inr, outr)) => {
                                drv.set_sample_rate(sr);
                                mapped.push(idx);
                                let (ni, no) = (inr.channels().min(SLOTS[s].channels), outr.channels().min(SLOTS[s].channels));
                                act.slots[s] = SlotState { active: true, inputs: ni, outputs: no };
                                let mut st = SlotStatus { running: true, device: format!("Matrix VAIO {} (driver 0x{:08x})", idx + 1, drv.version), sample_rate: sr, frames, inputs: ni, outputs: no, bits: 24, ..Default::default() };
                                if inr.sample_rate() != 0 && inr.sample_rate() != sr {
                                    st.error = Some(format!("Windows side at {} Hz, engine at {sr} Hz", inr.sample_rate()));
                                }
                                self.status[s] = st;
                                vaio_ports.push(crate::core::VaioPort { slot: s, input: inr, output: outr, conceal: Concealer::new(ni, frames), missing_blocks: 0 });
                            }
                            None => self.status[s].error = Some("Matrix VAIO is offline".into()),
                        }
                    }
                    self.vaio = Some((Arc::new(drv), mapped));
                }
                Err(e) => {
                    for s in vaio_slots {
                        self.status[s].error = Some(e.clone());
                    }
                }
            }
        }

        // Output delays.
        let max_ms = self.opts.max_out_delay_ms.clamp(500, 5000) as f32;
        let mut delays = Vec::new();
        for e in &self.settings.slots {
            let d = match e {
                SlotEntry::AsioDevice { delay, .. } | SlotEntry::WinDevice { delay, .. } | SlotEntry::Vban { delay, .. } | SlotEntry::VirtualAsio { delay, .. } | SlotEntry::Vaio { delay, .. } => delay,
                SlotEntry::Clock { .. } => continue,
            };
            let Some(s) = Topology::slot_index(e.uniq()) else { continue };
            let n = act.outs(s);
            if d.on == 1 && d.ms > 0.0 && n > 0 {
                let samples = (d.ms.min(max_ms) * sr as f32 / 1000.0).round() as usize;
                delays.push(crate::core::DelayLine::new(s, n, samples));
            }
        }

        let mut engine = Engine::new(sr, frames, act.clone());
        let points = engine.update_grid(&self.grid);
        let vasio: Vec<_> = vasio_slots
            .iter()
            .map(|(s, v, m)| {
                self.status[*s] = SlotStatus { running: true, error: None, device: v.asio_name.to_string(), sample_rate: sr, frames, inputs: v.channels, outputs: v.channels, bits: 32, ..Default::default() };
                (*s, *v, Server::new(m.block(), sr as i32, frames as i32, if self.opts.vasio_int32 { SampleType::Int32 } else { SampleType::Float32 }))
            })
            .collect();
        if master.is_none() {
            let clock = Topology::slot_index("CLOCK").unwrap();
            self.status[clock] = SlotStatus { running: true, device: "Sync by Internal Clock".into(), sample_rate: sr, frames, master: true, ..Default::default() };
        }
        self.info = EngineInfo { running: true, sample_rate: sr, frames, master, inputs: engine.inputs(), outputs: engine.outputs(), points };
        self.interp.act = act;
        *shared.lock().unwrap() = Some(Core { engine, master, vasio, coupled, vban_out, delays, vaio: vaio_ports, cycles: 0, size_mismatches: 0, meters: self.meters.clone(), topo: Topology::new() });
        for (cell, pair) in connect {
            let _ = cell.set(pair);
        }

        let clock = master.is_none().then(|| {
            let quit = Arc::new(AtomicBool::new(false));
            let (q, sh) = (quit.clone(), shared.clone());
            let period = Duration::from_secs_f64(frames as f64 / sr as f64);
            let h = std::thread::Builder::new()
                .name("internal-clock".into())
                .spawn(move || {
                    let mut next = Instant::now();
                    let mut out = Vec::new();
                    while !q.load(Ordering::Acquire) {
                        if let Some(core) = sh.lock().unwrap().as_mut() {
                            core.cycle(&[], &mut out, frames);
                        }
                        next += period;
                        let now = Instant::now();
                        if next > now {
                            std::thread::sleep(next - now);
                        } else if now - next > period * 4 {
                            next = now;
                        }
                    }
                })
                .expect("clock thread");
            (h, quit)
        });
        self.live = Some(Live { shared, streams, clock });
        self.push_talk_monitor();
        self.router_seen = 0;
        self.router.sync_apps(Some((sr, frames)));
        self.router_install();
        self.log.push(
            Source::User,
            &format!(
                "Start Audio Engine (in:{} / out:{} / master:{} / SR:{sr} Hz / buffer: {frames} smp).",
                self.info.inputs,
                self.info.outputs,
                master.map_or("CLOCK", |m| SLOTS[m].uniq)
            ),
        );
        self.revision += 1;
    }

    pub fn stop(&mut self) {
        let Some(mut live) = self.live.take() else { return };
        if let Some((h, q)) = live.clock.take() {
            q.store(true, Ordering::Release);
            let _ = h.join();
        }
        let master = self.info.master;
        live.streams.sort_by_key(|(s, _)| Some(*s) != master);
        live.streams.clear();
        if let Some(core) = live.shared.lock().unwrap().take() {
            for (_, _, srv) in &core.vasio {
                srv.stop();
            }
        }
        self.vban_in.lock().unwrap().clear();
        self.router.sync_apps(None);
        self.router.peaks = None;
        if let Some((drv, mapped)) = self.vaio.take() {
            for idx in mapped {
                drv.unmap(idx);
            }
            drv.start(false);
        }
        self.info.running = false;
        for s in &mut self.status {
            s.running = false;
        }
        self.log.push(Source::User, "Stop Audio Engine");
        self.revision += 1;
    }

    pub fn restart(&mut self) {
        self.auto_restarts.clear();
        self.auto_restart_paused = false;
        self.restart_requested();
    }

    fn restart_requested(&mut self) {
        if self.defer_restarts {
            self.restart_pending = true;
            return;
        }
        self.restart_now();
    }

    /// Stops and starts the engine now (whatever `defer_restarts` says).
    pub fn restart_now(&mut self) {
        self.restart_pending = false;
        self.stop();
        self.start();
    }

    /// Global input of a `<uniq>.IN` / slot name and 0-based channel (settings `OptionTalkback`).
    fn named_input(&self, name: &str, ch: i32) -> Option<usize> {
        let s = (0..SLOTS.len()).find(|&s| nm_script::exec::input_name(s).is_some_and(|n| n.eq_ignore_ascii_case(name)) || SLOTS[s].uniq.eq_ignore_ascii_case(name))?;
        (SLOTS[s].has_inputs && ch >= 0 && (ch as usize) < SLOTS[s].channels).then(|| self.grid.topo.in_base[s] + ch as usize)
    }

    fn named_output(&self, name: &str, ch: i32) -> Option<usize> {
        let s = (0..SLOTS.len()).find(|&s| nm_script::exec::output_name(s).is_some_and(|n| n.eq_ignore_ascii_case(name)) || SLOTS[s].uniq.eq_ignore_ascii_case(name))?;
        (SLOTS[s].has_outputs && ch >= 0 && (ch as usize) < SLOTS[s].channels).then(|| self.grid.topo.out_base[s] + ch as usize)
    }

    /// Talkback source channel (global input), if configured.
    pub fn talkback_source(&self) -> Option<usize> {
        let (n, c) = &self.settings.talkback;
        self.named_input(n, *c)
    }

    /// Monitor output channels (global outputs).
    pub fn monitor_outputs(&self) -> [Option<usize>; 2] {
        let (n, a, b) = &self.settings.monitor;
        [self.named_output(n, *a), self.named_output(n, *b)]
    }

    fn view_in(&self, g: usize) -> Option<usize> {
        self.interp.act.active_inputs().position(|x| x == g)
    }
    fn view_out(&self, g: usize) -> Option<usize> {
        self.interp.act.active_outputs().position(|x| x == g)
    }

    fn tap(&self, t: Option<(bool, usize)>) -> nm_engine::Tap {
        match t {
            Some((true, g)) => self.view_in(g).map_or(nm_engine::Tap::None, nm_engine::Tap::Input),
            Some((false, g)) => self.view_out(g).map_or(nm_engine::Tap::None, nm_engine::Tap::Output),
            None => nm_engine::Tap::None,
        }
    }

    /// Sends the talkback / monitor state to the running engine.
    pub fn push_talk_monitor(&mut self) {
        let [m1, m2] = self.monitor_outputs();
        let tm = nm_engine::TalkMonitor {
            talk_on: self.talkback_on,
            talk_source: self.talkback_source().and_then(|g| self.view_in(g)),
            talk_target: self.tap(self.talk_target),
            monitor_on: self.monitor_on,
            monitor_outputs: [m1.and_then(|g| self.view_out(g)), m2.and_then(|g| self.view_out(g))],
            monitor_target: self.tap(self.monitor_target),
        };
        if let Some(live) = &self.live {
            if let Some(core) = live.shared.lock().unwrap().as_mut() {
                core.engine.talk_monitor = tm;
            }
        }
        self.revision += 1;
    }

    pub fn set_talkback(&mut self, on: bool) {
        self.talkback_on = on;
        self.push_talk_monitor();
    }
    pub fn set_monitor(&mut self, on: bool) {
        self.monitor_on = on;
        self.push_talk_monitor();
    }
    /// "Talk Over Input/Output n" (selecting the current target again clears it).
    pub fn toggle_talk_target(&mut self, input: bool, global: usize) {
        self.talk_target = if self.talk_target == Some((input, global)) { None } else { Some((input, global)) };
        self.push_talk_monitor();
    }
    /// "Monitor Input/Output n".
    pub fn toggle_monitor_target(&mut self, input: bool, global: usize) {
        self.monitor_target = if self.monitor_target == Some((input, global)) { None } else { Some((input, global)) };
        self.push_talk_monitor();
    }

    /// "Open ASIO Control Panel...": shows the driver's dialog of a running ASIO slot.
    pub fn control_panel(&self, slot: usize) -> bool {
        let Some(live) = &self.live else { return false };
        match live.streams.iter().find(|(s, _)| *s == slot) {
            Some((_, Stream::Asio(a))) => {
                a.control_panel();
                true
            }
            _ => false,
        }
    }

    /// Device problems reported since the last poll (ASIO reset requests, lost WDM devices).
    ///
    /// ASIO `kAsioResetRequest` always asks for a complete reset; `kAsioResyncRequest` does too
    /// unless the slot's `OResetResync` ("Ignore Re-synchronization Requests from the Driver") is set.
    /// With [`Options::auto_restart`] the engine restarts by itself.
    pub fn poll_devices(&mut self) -> bool {
        use nm_audio::asio::event;
        self.router_poll();
        let mut trouble = Vec::new();
        if let Some(live) = &self.live {
            for (slot, s) in &live.streams {
                match s {
                    Stream::Asio(a) => {
                        let ev = a.take_events();
                        if ev & event::RESET != 0 {
                            trouble.push((*slot, "The audio driver requested a reset: the audio stream must restart".to_string(), true));
                        } else if ev & event::RESYNC != 0 && !self.ignores_resync(*slot) {
                            trouble.push((*slot, "The audio driver requested re-synchronization: the audio stream must restart".to_string(), true));
                        } else if ev & (event::RATE_CHANGED | event::LATENCIES_CHANGED) != 0 {
                            trouble.push((*slot, format!("ASIO driver event 0x{ev:x} (sample rate / latency changed)"), false));
                        }
                    }
                    other => {
                        if other.failed() && self.status[*slot].running {
                            trouble.push((*slot, "The device is not ready or is used by another program.".to_string(), true));
                        }
                    }
                }
            }
        }
        let mut restart = false;
        for (slot, t, reset) in &trouble {
            self.log.push(Source::Syst, &format!("{}: {t}", SLOTS[*slot].uniq));
            self.status[*slot].error = Some(t.clone());
            if *reset {
                self.status[*slot].running = false;
                restart = true;
            }
        }
        if restart && self.opts.auto_restart && !self.auto_restart_paused {
            let now = Instant::now();
            self.auto_restarts.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
            if self.auto_restarts.len() >= MAX_AUTO_RESTARTS {
                self.auto_restart_paused = true;
                self.log.push(
                    Source::Syst,
                    &format!("The audio engine restarted {MAX_AUTO_RESTARTS} times within a minute: automatic restart is paused until you restart the engine"),
                );
            } else {
                self.auto_restarts.push(now);
                self.log.push(Source::Syst, "Restarting the audio engine automatically");
                self.restart_requested();
            }
        }
        !trouble.is_empty()
    }

    /// `OResetResync` of an ASIO slot.
    pub fn ignores_resync(&self, slot: usize) -> bool {
        matches!(self.entry(slot), Some(SlotEntry::AsioDevice { reset_resync: 1, .. }))
    }

    pub fn set_ignore_resync(&mut self, slot: usize, on: bool) {
        if let Some(i) = self.entry_index(SLOTS[slot].uniq) {
            if let SlotEntry::AsioDevice { reset_resync, .. } = &mut self.settings.slots[i] {
                *reset_resync = on as i32;
                self.dirty = true;
                self.revision += 1;
            }
        }
    }

    fn grid_changed(&mut self) {
        if let Some(live) = &self.live {
            if let Some(core) = live.shared.lock().unwrap().as_mut() {
                self.info.points = core.engine.update_grid(&self.grid);
            }
        }
        self.revision += 1;
        self.dirty = true;
    }

    // ------------------------------------------------------------------ node canvas

    /// Grid points as (global input, global output, dB, flags).
    pub fn grid_points(&self) -> Vec<nm_graph::GridPoint> {
        let t = &self.grid.topo;
        self.grid.points().map(|(a, p)| (t.in_base[a.slot_in] + a.input, t.out_base[a.slot_out] + a.output, p.db, (p.mute as u8) | ((p.phase as u8) << 1))).collect()
    }

    /// Device info of every slot (for canvas device nodes and the palette).
    pub fn device_infos(&self) -> Vec<nm_graph::DeviceInfo> {
        (0..SLOTS.len()).filter(|&s| SLOTS[s].kind != SlotKind::Clock).map(|s| router::device_info(self, s)).collect()
    }

    /// Brings device nodes and device-to-device wires in line with the devices and the grid.
    pub fn router_sync(&mut self) {
        let devs = self.device_infos();
        let pts = self.grid_points();
        // Only running devices are placed: the grid keeps the points of slots that are offline or
        // have no device (e.g. imported settings), which stay dormant.
        let online: Vec<nm_graph::DeviceInfo> = devs.iter().filter(|d| d.online).cloned().collect();
        if self.router.graph.prefs.auto_devices && self.router.graph.place_routed_devices(&pts, &online) > 0 {
            self.router.schedule_save();
        }
        self.router.graph.sync_devices(&devs);
        // Drop empty device nodes of slots with no device (never online, nothing wired on the
        // canvas): placed from dormant grid points by earlier versions.
        let stale: Vec<nm_graph::Id> = self
            .router
            .graph
            .nodes
            .iter()
            .filter(|n| {
                let Some(s) = n.slot() else { return false };
                let configured = match SLOTS[s].kind {
                    SlotKind::Asio | SlotKind::Windows => self.device_name(s).is_some_and(|d| !d.is_empty()),
                    _ => self.is_online(s),
                };
                n.ins.is_empty() && n.outs.is_empty() && !configured && !devs.iter().any(|d| d.slot == s && d.online)
            })
            .map(|n| n.id)
            .collect();
        if !stale.is_empty() {
            for id in stale {
                self.router.graph.remove_node(id);
            }
            self.router.schedule_save();
        }
        self.router.graph.derive_grid_wires(&pts);
        self.router.revision += 1;
    }

    /// Compiles the canvas into the running engine (graph stage plan + cross-point mute mask).
    pub fn router_install(&mut self) {
        let plan = self.router.compile();
        let mask = self.router.mute_mask();
        let mut old = None;
        if let Some(live) = &self.live {
            if let Some(core) = live.shared.lock().unwrap().as_mut() {
                core.engine.set_mute_mask(mask);
                self.info.points = core.engine.update_grid(&self.grid);
                old = Some(core.engine.graph.install(plan));
                self.router.peaks = Some(core.engine.graph.peaks.clone());
            }
        }
        drop(old); // released outside the engine lock
    }

    /// The UI changed the graph: save (debounced) and recompile.
    pub fn router_changed(&mut self) {
        self.router.schedule_save();
        self.router_install();
    }

    /// Periodic canvas work (UI frame): device / grid sync, app captures, fades, autosave.
    pub fn router_poll(&mut self) {
        let mut install = false;
        if self.router_seen != self.revision {
            self.router_seen = self.revision;
            self.router_sync();
            install = true;
        }
        let running = self.info.running.then_some((self.info.sample_rate, self.info.frames));
        install |= self.router.sync_apps(running);
        install |= self.router.tick();
        if install {
            self.router_install();
        }
    }

    /// `NAME[ch]` of a global input / output for point commands.
    fn point_name(&self, global: usize, input: bool) -> Option<String> {
        let t = &self.grid.topo;
        let s = (0..SLOTS.len()).rev().find(|&s| {
            let (base, n) = if input { (t.in_base[s], Topology::inputs(s)) } else { (t.out_base[s], Topology::outputs(s)) };
            n > 0 && base <= global && global < base + n
        })?;
        let name = if input { nm_script::exec::input_name(s) } else { nm_script::exec::output_name(s) }?;
        let ch = global - if input { t.in_base[s] } else { t.out_base[s] } + 1;
        Some(format!("{name}[{ch}]"))
    }

    /// Runs point / channel commands from the canvas, then resynchronises it.
    pub fn router_commands(&mut self, cmds: &[String]) {
        if !cmds.is_empty() {
            self.command(Source::View, &cmds.concat());
        }
        self.router_sync();
        self.router_install();
    }

    /// Reverses the polarity of a wire (grid wires: the points' phase flag).
    pub fn router_set_wire_phase(&mut self, wire: nm_graph::Id, on: bool) {
        let Some(w) = self.router.graph.wire(wire).cloned() else { return };
        if self.router.graph.is_grid_wire(&w) {
            let cmds: Vec<String> = self.router.graph.wire_all_points(&w).into_iter().filter(|&(i, o)| self.grid.exists_raw(i, o)).filter_map(|(i, o)| self.point_cmd(i, o, &format!("Phase = {};", on as i32))).collect();
            self.router_commands(&cmds);
        } else if let Some(w) = self.router.graph.wire_mut(wire) {
            w.phase = on;
            self.router_changed();
        }
    }

    /// Names the channels of a device port (`Input(...)` / `Output(...).Name`, as the grid does).
    pub fn router_rename_port(&mut self, node: nm_graph::Id, side: nm_graph::Side, port: nm_graph::Id, name: &str) {
        let Some(n) = self.router.graph.node(node) else { return };
        let (Some(s), Some(p)) = (n.slot(), n.port(side, port)) else { return };
        // Device outputs on the canvas are the slot's inputs.
        let input = side == nm_graph::Side::Out;
        let Some(slot_name) = (if input { nm_script::exec::input_name(s) } else { nm_script::exec::output_name(s) }) else { return };
        let obj = if input { "Input" } else { "Output" };
        let name = name.replace('"', "'");
        let cmds: Vec<String> = p.ch.iter().map(|c| if name.is_empty() { format!("{obj}({slot_name}[{}]).Reset = 1;", c + 1) } else { format!("{obj}({slot_name}[{}]).Name = \"{name}\";", c + 1) }).collect();
        self.router_commands(&cmds);
    }

    /// `Zone(...)` command over global inputs `i0..=i1` and outputs `o0..=o1` (view order).
    pub fn zone_command(&self, (i0, o0): (usize, usize), (i1, o1): (usize, usize), tail: &str) -> Option<String> {
        Some(format!("Zone({},{}:{},{}).{tail}", self.point_name(i0, true)?, self.point_name(o0, false)?, self.point_name(i1, true)?, self.point_name(o1, false)?))
    }

    /// `Zone(...)` over the whole active routing matrix.
    pub fn zone_all_command(&self, tail: &str) -> Option<String> {
        let act = self.activity();
        let (i0, i1) = (act.active_inputs().next()?, act.active_inputs().last()?);
        let (o0, o1) = (act.active_outputs().next()?, act.active_outputs().last()?);
        self.zone_command((i0, o0), (i1, o1), tail)
    }

    /// `Point(...)` command for a global input / output pair.
    pub fn point_command(&self, i: usize, o: usize, tail: &str) -> Option<String> {
        self.point_cmd(i, o, tail)
    }

    fn point_cmd(&self, i: usize, o: usize, tail: &str) -> Option<String> {
        Some(format!("Point({},{}).{tail}", self.point_name(i, true)?, self.point_name(o, false)?))
    }

    /// Adds a wire (validated by the caller): device-to-device wires become grid points
    /// (commands), others are graph wires. Returns the wire id.
    pub fn router_connect(&mut self, from: nm_graph::End, to: nm_graph::End, gain_db: f32) -> Option<nm_graph::Id> {
        let g = &mut self.router.graph;
        let both = g.node(from.node).is_some_and(|n| n.is_device()) && g.node(to.node).is_some_and(|n| n.is_device());
        if both {
            let tmp = nm_graph::Wire { id: 0, from, to, gain_db, muted: false, solo: false, phase: false, custom: false, points: Vec::new() };
            let pts = g.wire_points(&tmp);
            let cmds: Vec<String> = pts.into_iter().filter_map(|(i, o, off)| self.point_cmd(i, o, &format!("dBGain = {:.1};", gain_db + off))).collect();
            if !cmds.is_empty() {
                self.command(Source::View, &cmds.concat());
            }
            self.router_sync();
            self.router_install();
            return self.router.graph.wires.iter().find(|w| w.from == from && w.to == to).map(|w| w.id);
        }
        let id = g.connect(from, to, gain_db);
        self.router_changed();
        Some(id)
    }

    pub fn router_set_gain(&mut self, wire: nm_graph::Id, db: f32) {
        let db = db.clamp(nm_graph::MIN_DB, nm_graph::MAX_DB);
        let Some(w) = self.router.graph.wire(wire).cloned() else { return };
        if self.router.graph.is_grid_wire(&w) {
            let cmds: Vec<String> = if w.custom {
                // Non-standard layout: shift every existing point by the same amount.
                let d = db - w.gain_db;
                self.router.graph.wire_all_points(&w).into_iter().filter(|&(i, o)| self.grid.exists_raw(i, o)).filter_map(|(i, o)| self.point_cmd(i, o, &format!("dBGain = {:.1};", self.grid.raw(i, o).0 + d))).collect()
            } else {
                self.router.graph.wire_points(&w).into_iter().filter_map(|(i, o, off)| self.point_cmd(i, o, &format!("dBGain = {:.1};", db + off))).collect()
            };
            self.command(Source::View, &cmds.concat());
            self.router_sync();
            self.router_install();
        } else if let Some(w) = self.router.graph.wire_mut(wire) {
            w.gain_db = db;
            self.router_changed();
        }
    }

    pub fn router_set_wire_mute(&mut self, wire: nm_graph::Id, on: bool) {
        let Some(w) = self.router.graph.wire(wire).cloned() else { return };
        if self.router.graph.is_grid_wire(&w) {
            let cmds: Vec<String> = self.router.graph.wire_all_points(&w).into_iter().filter(|&(i, o)| self.grid.exists_raw(i, o)).filter_map(|(i, o)| self.point_cmd(i, o, &format!("Mute = {};", on as i32))).collect();
            self.command(Source::View, &cmds.concat());
            self.router_sync();
            self.router_install();
        } else if let Some(w) = self.router.graph.wire_mut(wire) {
            w.muted = on;
            self.router_changed();
        }
    }

    pub fn router_delete_wire(&mut self, wire: nm_graph::Id) {
        let Some(w) = self.router.graph.wire(wire).cloned() else { return };
        if self.router.graph.is_grid_wire(&w) {
            let cmds: Vec<String> = self.router.graph.wire_all_points(&w).into_iter().filter(|&(i, o)| self.grid.exists_raw(i, o)).filter_map(|(i, o)| self.point_cmd(i, o, "Reset;")).collect();
            self.command(Source::View, &cmds.concat());
            self.router_sync();
            self.router_install();
        } else {
            self.router.graph.remove_wire(wire);
            self.router.fade_out(Vec::new(), vec![w]);
            self.router_changed();
        }
    }

    /// Moves a wire to new ends (rewiring by dragging one end), keeping its gain, mute, solo,
    /// phase, control points and MIDI bindings. Returns the new wire id.
    pub fn router_rewire(&mut self, wire: nm_graph::Id, from: nm_graph::End, to: nm_graph::End) -> Option<nm_graph::Id> {
        let w = self.router.graph.wire(wire)?.clone();
        self.router_delete_wire(wire);
        let id = self.router_connect(from, to, w.gain_db)?;
        if w.muted {
            self.router_set_wire_mute(id, true);
        }
        if w.phase {
            self.router_set_wire_phase(id, true);
        }
        if let Some(x) = self.router.graph.wire_mut(id) {
            x.solo = w.solo;
            x.points = w.points.clone();
        }
        use nm_graph::MidiTarget as T;
        for b in &mut self.router.graph.midi {
            if let T::WireGain { wire: wi, from: f, to: t } | T::WireMute { wire: wi, from: f, to: t } | T::WireSolo { wire: wi, from: f, to: t } | T::WirePhase { wire: wi, from: f, to: t } = &mut b.target {
                if *wi == wire || (*f == w.from && *t == w.to) {
                    (*wi, *f, *t) = (id, from, to);
                }
            }
        }
        self.router_changed();
        Some(id)
    }

    /// Removes a node with its wires. A device node's routing goes too: every grid cross-point
    /// to or from its channels (the canvas shows all grid routing, so a device that kept its
    /// points would be placed again; the grid and the canvas stay the same routing).
    pub fn router_delete_node(&mut self, node: nm_graph::Id) {
        let g = &self.router.graph;
        let Some(n) = g.node(node).cloned() else { return };
        let wires: Vec<nm_graph::Wire> = g.wires.iter().filter(|w| (w.from.node == node || w.to.node == node) && !g.is_grid_wire(w)).cloned().collect();
        self.router.graph.remove_node(node);
        self.router.dsp.remove(&node);
        let slot = n.slot();
        self.router.fade_out(if n.is_device() { Vec::new() } else { vec![n] }, wires);
        if let Some(s) = slot {
            let gone: Vec<Address> = self.grid.points().filter(|(a, _)| a.slot_in == s || a.slot_out == s).map(|(a, _)| a).collect();
            if !gone.is_empty() {
                self.push_undo();
                for a in &gone {
                    self.grid.remove(*a);
                }
                self.log.push(Source::View, &format!("Router: {} removed with its routing ({} grid points)", SLOTS[s].uniq, gone.len()));
                self.grid_changed();
                self.router_sync();
            }
        }
        self.router_changed();
    }

    /// Snapshot of the canvas for undo / presets.
    pub fn router_snapshot(&self) -> router::Snapshot {
        router::Snapshot { graph: self.router.graph.to_json(), grid: self.snapshot() }
    }

    /// Restores a snapshot: graph and grid points; removed graph wires and nodes fade out.
    pub fn router_restore(&mut self, s: &router::Snapshot) {
        let Ok(g) = nm_graph::Graph::from_json(&s.graph) else { return };
        let cur = &self.router.graph;
        let gone_wires: Vec<_> = cur.wires.iter().filter(|w| !cur.is_grid_wire(w) && g.wire(w.id).is_none()).cloned().collect();
        let gone_nodes: Vec<_> = cur.nodes.iter().filter(|n| !n.is_device() && g.node(n.id).is_none()).cloned().collect();
        self.router.fade_out(gone_nodes, gone_wires);
        let keep_prefs = self.router.graph.prefs.clone();
        self.router.graph = g;
        self.router.graph.prefs.meters = keep_prefs.meters;
        self.router.graph.prefs.gain_labels = keep_prefs.gain_labels;
        self.restore(&s.grid);
        self.router_sync();
        self.router_changed();
    }

    pub fn router_push_undo(&mut self) {
        let s = self.router_snapshot();
        if self.router.undo.len() >= UNDO_LEVELS {
            self.router.undo.remove(0);
        }
        self.router.undo.push(s);
        self.router.redo.clear();
    }

    pub fn router_undo(&mut self) {
        if let Some(s) = self.router.undo.pop() {
            let cur = self.router_snapshot();
            self.router.redo.push(cur);
            self.router_restore(&s);
            self.log.push(Source::View, &format!("Router Undo //Level:{}", self.router.undo.len()));
        }
    }

    pub fn router_redo(&mut self) {
        if let Some(s) = self.router.redo.pop() {
            let cur = self.router_snapshot();
            self.router.undo.push(cur);
            self.router_restore(&s);
            self.log.push(Source::View, &format!("Router Redo //Level:{}", self.router.undo.len()));
        }
    }

    /// Saves the canvas and the routing grid as a named router preset (a shareable file).
    pub fn router_save_preset(&mut self, name: &str) -> Result<PathBuf, String> {
        let dir = router::preset_dir(&self.dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let clean: String = name.trim().chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
        if clean.is_empty() {
            return Err("Enter a name first".into());
        }
        let p = dir.join(format!("{clean}.json"));
        self.router.graph.preset = name.trim().to_string();
        let f = router::PresetFile { version: nm_graph::VERSION, graph: self.router.graph.clone(), grid: self.grid_points() };
        std::fs::write(&p, serde_json::to_string_pretty(&f).unwrap()).map_err(|e| e.to_string())?;
        self.router.schedule_save();
        self.log.push(Source::View, &format!("Router preset saved: {}", p.display()));
        Ok(p)
    }

    /// Loads a router preset file (graph + routing grid).
    pub fn router_load_preset_file(&mut self, p: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let graph_text = serde_json::to_string(v.get("graph").ok_or("not a router preset")?).unwrap();
        let graph = nm_graph::Graph::from_json(&graph_text)?;
        let grid: Vec<(usize, usize, f32, u8)> = serde_json::from_value(v.get("grid").cloned().unwrap_or_default()).unwrap_or_default();
        let t = self.grid.topo.clone();
        let mut pts = Vec::new();
        for (i, o, db, f) in grid {
            let si = (0..SLOTS.len()).rev().find(|&s| Topology::inputs(s) > 0 && t.in_base[s] <= i);
            let so = (0..SLOTS.len()).rev().find(|&s| Topology::outputs(s) > 0 && t.out_base[s] <= o);
            if let (Some(si), Some(so)) = (si, so) {
                pts.push((Address { slot_in: si, input: i - t.in_base[si], slot_out: so, output: o - t.out_base[so] }, Point { db, mute: f & 1 != 0, phase: f & 2 != 0 }));
            }
        }
        self.router_push_undo();
        let s = router::Snapshot { graph: graph.to_json(), grid: pts };
        self.router_restore(&s);
        self.log.push(Source::View, &format!("Router preset loaded: {}", p.display()));
        Ok(())
    }

    /// Replaces the canvas with `g` (templates). The routing grid is kept; device-to-device wires
    /// of `g` are added to it.
    pub fn router_replace(&mut self, g: nm_graph::Graph) {
        self.router_push_undo();
        let dev_wires: Vec<nm_graph::Wire> = g.wires.iter().filter(|w| g.is_grid_wire(w)).cloned().collect();
        let s = router::Snapshot { graph: g.to_json(), grid: self.snapshot() };
        self.router_restore(&s);
        for w in dev_wires {
            self.router_connect(w.from, w.to, w.gain_db);
        }
    }

    // ------------------------------------------------------------------ undo

    fn snapshot(&self) -> Vec<(Address, Point)> {
        self.grid.points().collect()
    }

    fn restore(&mut self, pts: &[(Address, Point)]) {
        self.grid.clear();
        for (a, p) in pts {
            self.grid.set(*a, *p);
        }
        self.grid_changed();
    }

    pub fn push_undo(&mut self) {
        if self.undo.len() >= UNDO_LEVELS {
            self.undo.remove(0);
        }
        self.undo.push(self.snapshot());
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(&s);
            self.log.push(Source::User, &format!("Undo //Level:{}", self.undo.len()));
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(&s);
            self.log.push(Source::User, &format!("Redo //Level:{}", self.undo.len()));
        }
    }

    // ------------------------------------------------------------------ commands

    /// Runs a script from `src`; returns the reply text (query results). Every change made by the
    /// UI goes through here, so it is logged and undoable like VB-Audio Matrix's.
    pub fn command(&mut self, src: Source, script: &str) -> String {
        let mut statements = split(script);
        let limit = src == Source::Vban && self.limit_remote_gain;
        if limit {
            for st in &mut statements {
                let gain = parse(&st.lhs).is_some_and(|l| matches!(l.object.as_str(), "Point" | "Zone") && matches!(l.field.as_bytes().first(), Some(b'd' | b'G')));
                if gain && st.op == Op::Set && st.value.as_deref().and_then(|v| v.trim().parse::<f32>().ok()).is_some_and(|v| v > 0.0) {
                    st.value = Some("0".into());
                }
            }
        }
        let max_gain = self.interp.max_gain_db;
        if limit {
            self.interp.max_gain_db = 0.0;
        }
        let mutating = statements.iter().any(|s| !s.is_query() && !matches!(parse(&s.lhs).map(|l| l.object), Some(o) if o == "Undo" || o == "Redo"));
        if mutating {
            self.push_undo();
        }
        let presets_before = self.interp.presets.clone();
        let mut restart = false;
        for st in &statements {
            let Some(lhs) = parse(&st.lhs) else {
                self.log.push(src, &format!("*** Unknown request *** {}", st.lhs));
                continue;
            };
            let value = unquote(st.value.as_deref().unwrap_or(""));
            match lhs.object.as_str() {
                "Slot" if !st.is_query() => match self.slot_command(&lhs.args.first().map(|a| a.name.clone()).unwrap_or_default(), &lhs.field, &lhs.subfield, &value) {
                    Ok(r) => {
                        restart |= r;
                        self.log.push(src, &format!("{} = {};", st.lhs, st.value.as_deref().unwrap_or("")));
                    }
                    Err(e) => self.log.push(src, &format!("*** Request Error   *** {} ({e})", st.lhs)),
                },
                "Command" => restart |= self.command_object(src, &lhs.field, &value),
                "Undo" => self.undo(),
                "Redo" => self.redo(),
                "PresetPatch" if !st.is_query() && (lhs.field.starts_with("Load") || lhs.field.starts_with("SaveAs")) => {
                    let n = lhs.index.map(|(n, _)| n).unwrap_or(0);
                    match self.preset_file(n, lhs.field.starts_with("Load"), &value) {
                        Ok(()) => self.log.push(src, &format!("{} = \"{value}\";", st.lhs)),
                        Err(e) => self.log.push(src, &format!("*** Request Error   *** {} ({e})", st.lhs)),
                    }
                }
                _ => {
                    if lhs.object == "PresetPatch" && lhs.field.starts_with("Select") {
                        if let Some((n, _)) = lhs.index {
                            self.selected_preset = (n.clamp(1, 64) - 1) as usize;
                        }
                    }
                    match self.interp.statement(&mut self.grid, st) {
                        nm_script::Outcome::Applied => {}
                        nm_script::Outcome::Unknown => self.log.push(src, &format!("*** Unknown request *** {}", st.lhs)),
                        nm_script::Outcome::Error(_) => self.log.push(src, &format!("*** Request Error   *** {}", st.lhs)),
                        nm_script::Outcome::Unsupported => self.log.push(src, &format!("*** Unsupported *** {}", st.lhs)),
                    }
                }
            }
        }
        for line in std::mem::take(&mut self.interp.echo) {
            self.log.push(src, &line);
        }
        for line in std::mem::take(&mut self.interp.log) {
            self.log.push(src, &line);
        }
        if self.interp.grid_dirty || self.interp.names_dirty {
            self.interp.grid_dirty = false;
            self.interp.names_dirty = false;
            self.grid_changed();
        } else if mutating {
            // Nothing changed in the grid: drop the undo level again.
            if self.undo.last().is_some_and(|u| *u == self.snapshot()) {
                self.undo.pop();
            }
        }
        for n in 0..self.interp.presets.len() {
            if self.interp.presets[n] != presets_before[n] {
                self.save_preset(n);
                self.revision += 1;
            }
        }
        if restart {
            self.dirty = true;
            self.restart();
        }
        self.interp.max_gain_db = max_gain;
        std::mem::take(&mut self.interp.reply)
    }

    /// `PresetPatch[n].Load = "file";` / `.SaveAs = "file";`
    fn preset_file(&mut self, n: i32, load: bool, path: &str) -> Result<(), String> {
        if !(1..=self.interp.presets.len() as i32).contains(&n) {
            return Err("preset index".into());
        }
        let k = n as usize - 1;
        if load {
            let doc = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let pp = PresetPatch::from_xml(&doc).map_err(|e| format!("{e:?}"))?;
            self.interp.presets[k] = convert::preset_from_patch(&pp);
        } else {
            std::fs::write(path, convert::preset_to_patch(&self.interp.presets[k]).to_xml()).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn entry_index(&self, uniq: &str) -> Option<usize> {
        self.settings.slots.iter().position(|e| e.uniq().eq_ignore_ascii_case(uniq))
    }

    /// `Slot(x).Master / Online / Device[.TYPE] / Color / Reset` — the configuration statements the
    /// VB-Audio Matrix emits from its slot panels. Returns whether the engine must restart.
    fn slot_command(&mut self, name: &str, field: &str, subfield: &str, value: &str) -> Result<bool, String> {
        let s = Topology::slot_index(name).ok_or("unknown slot")?;
        let uniq = SLOTS[s].uniq.to_string();
        let kind = SLOTS[s].kind;
        let num = || value.trim().parse::<i32>().unwrap_or(0);
        match field.as_bytes().first() {
            Some(b'M') => {
                if num() != 1 {
                    return Ok(false);
                }
                if !matches!(kind, SlotKind::Clock | SlotKind::Asio | SlotKind::Windows) {
                    return Err("not a device slot".into());
                }
                if kind != SlotKind::Clock && self.entry_index(&uniq).is_none() {
                    return Err("no device selected".into());
                }
                for e in &mut self.settings.slots {
                    let is = e.uniq().eq_ignore_ascii_case(&uniq);
                    match e {
                        SlotEntry::Clock { master, .. } | SlotEntry::AsioDevice { master, .. } | SlotEntry::WinDevice { master, .. } => *master = is as i32,
                        _ => {}
                    }
                }
                if kind == SlotKind::Clock && self.entry_index("CLOCK").is_none() {
                    self.settings.slots.insert(0, SlotEntry::Clock { uniq: "CLOCK".into(), master: 1, name: "Sync by Internal Clock".into(), label: String::new() });
                }
                Ok(true)
            }
            Some(b'O') => {
                let on = (num() != 0) as i32;
                if matches!(kind, SlotKind::Clock | SlotKind::Asio | SlotKind::Windows) {
                    return Err("device slots have no Online state".into());
                }
                match self.entry_index(&uniq) {
                    Some(i) => match &mut self.settings.slots[i] {
                        SlotEntry::VirtualAsio { online, .. } | SlotEntry::Vban { online, .. } | SlotEntry::Vaio { online, .. } => *online = on,
                        _ => {}
                    },
                    None => self.settings.slots.push(default_entry(s, on)),
                }
                Ok(true)
            }
            Some(b'C') => {
                let c = num().clamp(0, 7);
                if let Some(i) = self.entry_index(&uniq) {
                    match &mut self.settings.slots[i] {
                        SlotEntry::AsioDevice { color, .. } | SlotEntry::WinDevice { color, .. } | SlotEntry::Vban { color, .. } | SlotEntry::VirtualAsio { color, .. } | SlotEntry::Vaio { color, .. } => *color = c,
                        SlotEntry::Clock { .. } => {}
                    }
                } else if !matches!(kind, SlotKind::Clock | SlotKind::Asio | SlotKind::Windows) {
                    let mut e = default_entry(s, 0);
                    if let SlotEntry::VirtualAsio { color, .. } | SlotEntry::Vban { color, .. } | SlotEntry::Vaio { color, .. } = &mut e {
                        *color = c;
                    }
                    self.settings.slots.push(e);
                }
                self.dirty = true;
                self.revision += 1;
                Ok(false)
            }
            Some(b'R') => Ok(true),
            Some(b'D') => {
                if !matches!(kind, SlotKind::Asio | SlotKind::Windows) {
                    return Err("not a device slot".into());
                }
                let old = self.entry_index(&uniq).map(|i| self.settings.slots.remove(i));
                let (master, color) = match &old {
                    Some(SlotEntry::AsioDevice { master, color, .. } | SlotEntry::WinDevice { master, color, .. }) => (*master, *color),
                    _ => (0, 0),
                };
                if value.is_empty() {
                    return Ok(true);
                }
                let entry = match (kind, subfield.to_ascii_uppercase().as_str()) {
                    (SlotKind::Asio, "ASIO" | "") => {
                        let d = nm_audio::asio::list().into_iter().chain(self.opts.extra_asio.iter().cloned()).find(|d| d.name == value).ok_or("ASIO driver not found")?;
                        SlotEntry::AsioDevice { uniq: uniq.clone(), master, color, guid: d.clsid.to_braced(), name: d.name, delay: OutDelay::default(), reset_resync: 0, label: String::new() }
                    }
                    (SlotKind::Windows, t) => {
                        let driver_type = match t {
                            "MME" => devices::TYPE_MME,
                            "KS" => devices::TYPE_KS,
                            _ => devices::TYPE_WDM,
                        };
                        SlotEntry::WinDevice { uniq: uniq.clone(), master, driver_type, color, name: value.to_string(), delay: OutDelay::default(), label: String::new() }
                    }
                    _ => return Err("device type does not fit the slot".into()),
                };
                self.settings.slots.push(entry);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// `Command.*` statements; returns whether the engine must restart.
    fn command_object(&mut self, src: Source, field: &str, value: &str) -> bool {
        let f = field.to_ascii_lowercase();
        let r = match f.as_str() {
            "restart" => return true,
            "shutdown" => {
                self.shutdown_requested = true;
                Ok(())
            }
            "show" => {
                self.show_request = Some(value.trim().parse().unwrap_or(1));
                Ok(())
            }
            "resetgrid" => {
                self.grid = Grid::new();
                self.grid_changed();
                Ok(())
            }
            "reset" => {
                self.grid = Grid::new();
                self.settings = Settings::from_xml(DEFAULT_SETTINGS).unwrap();
                self.grid_changed();
                return true;
            }
            "load" => self.load_settings(Path::new(value), false),
            "loadgrid" => self.load_settings(Path::new(value), true),
            "save" => self.save_settings(Path::new(value)).map_err(|e| e.to_string()),
            "savegrid" => self.save_grid(Path::new(value)).map_err(|e| e.to_string()),
            _ => Err("unknown Command field".into()),
        };
        match r {
            Ok(()) => self.log.push(src, &format!("Command.{field}{}", if value.is_empty() { String::new() } else { format!(" = {value}") })),
            Err(e) => self.log.push(src, &format!("*** Request Error   *** Command.{field} ({e})")),
        }
        false
    }

    /// The settings entry of a slot, if configured.
    pub fn entry(&self, slot: usize) -> Option<&SlotEntry> {
        self.entry_index(SLOTS[slot].uniq).map(|i| &self.settings.slots[i])
    }

    /// Slot color index (0 = default grey).
    pub fn color(&self, slot: usize) -> i32 {
        match self.entry(slot) {
            Some(SlotEntry::AsioDevice { color, .. } | SlotEntry::WinDevice { color, .. } | SlotEntry::Vban { color, .. } | SlotEntry::VirtualAsio { color, .. } | SlotEntry::Vaio { color, .. }) => *color,
            _ => 0,
        }
    }

    pub fn is_online(&self, slot: usize) -> bool {
        match self.entry(slot) {
            Some(SlotEntry::Vban { online, .. } | SlotEntry::VirtualAsio { online, .. } | SlotEntry::Vaio { online, .. }) => *online == 1,
            Some(SlotEntry::AsioDevice { .. } | SlotEntry::WinDevice { .. }) => true,
            _ => SLOTS[slot].kind == SlotKind::Clock,
        }
    }

    pub fn is_master(&self, slot: usize) -> bool {
        match self.entry(slot) {
            Some(SlotEntry::Clock { master, .. } | SlotEntry::AsioDevice { master, .. } | SlotEntry::WinDevice { master, .. }) => *master == 1,
            None => SLOTS[slot].kind == SlotKind::Clock && !self.settings.slots.iter().any(|e| matches!(e, SlotEntry::AsioDevice { master: 1, .. } | SlotEntry::WinDevice { master: 1, .. })),
            _ => false,
        }
    }

    /// Output delay of a slot (`ODelayOn`, `ODelayMs`).
    pub fn delay(&self, slot: usize) -> Option<(bool, f32)> {
        match self.entry(slot)? {
            SlotEntry::AsioDevice { delay, .. } | SlotEntry::WinDevice { delay, .. } | SlotEntry::Vban { delay, .. } | SlotEntry::VirtualAsio { delay, .. } | SlotEntry::Vaio { delay, .. } => Some((delay.on == 1, delay.ms)),
            SlotEntry::Clock { .. } => None,
        }
    }

    /// Sets a slot's output delay (applied at the next engine restart, as in VB-Audio Matrix's dialog).
    pub fn set_delay(&mut self, slot: usize, on: bool, ms: f32) {
        let Some(i) = self.entry_index(SLOTS[slot].uniq) else { return };
        match &mut self.settings.slots[i] {
            SlotEntry::AsioDevice { delay, .. } | SlotEntry::WinDevice { delay, .. } | SlotEntry::Vban { delay, .. } | SlotEntry::VirtualAsio { delay, .. } | SlotEntry::Vaio { delay, .. } => {
                delay.on = on as i32;
                delay.ms = ms.clamp(0.0, 5000.0);
                self.dirty = true;
                self.revision += 1;
            }
            SlotEntry::Clock { .. } => {}
        }
    }

    /// Configured device name of a physical slot.
    pub fn device_name(&self, slot: usize) -> Option<&str> {
        match self.entry(slot) {
            Some(SlotEntry::AsioDevice { name, .. } | SlotEntry::WinDevice { name, .. }) => Some(name),
            _ => None,
        }
    }

    /// Active channel counts as the engine sees them now.
    pub fn activity(&self) -> &Activity {
        &self.interp.act
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

fn status_of(i: &nm_audio::StreamInfo, master: bool) -> SlotStatus {
    let bits = match i.format {
        nm_audio::Format::I16 => 16,
        nm_audio::Format::I24 => 24,
        nm_audio::Format::I32 { bits } => bits as u32,
        nm_audio::Format::F32 => 32,
        nm_audio::Format::F64 => 64,
    };
    SlotStatus { running: true, error: None, device: i.name.clone(), sample_rate: i.sample_rate, frames: i.frames, inputs: i.inputs, outputs: i.outputs, bits, master, input_names: i.input_names.clone(), output_names: i.output_names.clone() }
}

fn unquote(v: &str) -> String {
    let t = v.trim();
    t.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(t).to_string()
}

/// Default settings entry of a virtual slot (names as VB-Audio Matrix's defaults).
pub fn default_entry(s: usize, online: i32) -> SlotEntry {
    let d = &SLOTS[s];
    let uniq = d.uniq.to_string();
    let delay = OutDelay::default();
    match d.kind {
        SlotKind::VirtualAsio => SlotEntry::VirtualAsio { uniq, color: 0, online, latency: 0, name: format!("Virtual ASIO {} I/O", d.channels), delay, label: String::new() },
        SlotKind::Vban => SlotEntry::Vban { uniq, color: 0, online, name: format!("VBAN Stream {}", d.index + 1), delay, label: String::new() },
        SlotKind::Vaio => SlotEntry::Vaio { uniq, color: 0, online, name: format!("Matrix VAIO {}", d.index + 1), delay, label: String::new() },
        _ => SlotEntry::Clock { uniq, master: 0, name: "Sync by Internal Clock".into(), label: String::new() },
    }
}

/// `Op` is re-exported for callers building statements.
pub use nm_script::lex::Op as ScriptOp;

pub const DEFAULT_SETTINGS: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>
<VBAudioMatrixSettings>
<VBAudioMatrixDeviceConfiguration>
\t<OptionDev mme='1024' wdm='512' ks='512' asio='0' />
\t<OptionTalkback uniq='' channel='0' />
\t<OptionMonitor uniq='' channel1='0' channel2='1' />
\t<OptionPreset>PresetPatch</OptionPreset>
\t<CLOCKSlot uniq='CLOCK' master='1' name=\"Sync by Internal Clock\" ></CLOCKSlot>
\t<VASIOSlot uniq='VASIO8' color='0' online='1' latency='0' name=\"Virtual ASIO 8 I/O\"  ODelayOn='0' ODelayMs='0.00' ></VASIOSlot>
</VBAudioMatrixDeviceConfiguration>
<VBAudioMatrixGridConfiguration>
</VBAudioMatrixGridConfiguration>
<VBAudioMatrixMidiMap>
</VBAudioMatrixMidiMap>
<VBANConfiguration>
</VBANConfiguration>
</VBAudioMatrixSettings>
";

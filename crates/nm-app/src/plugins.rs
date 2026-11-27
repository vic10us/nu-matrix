//! Plugin instances (VST3, VST2, CLAP) of the canvas's plugin nodes, the plugin scan (child
//! processes, cached in `Documents\nu-matrix\plugin-cache.json`) and the editor windows.
//!
//! All plugin work runs on one dedicated "plugin host" thread with its own message loop:
//! loading (which can take seconds), editors (their windows belong to that thread), state saves
//! and teardown. The UI thread only sends commands and reads a published status, so a slow or
//! hanging plugin never freezes the app. The plugins' audio side runs in the engine as before.
//! Editor windows are not owned by the Router window: a window owned across threads would tie
//! the two threads' input together and bring the hang back.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nm_engine::graph::NodeDsp;
use nm_graph::{Id, Kind, PluginRef};
use nm_plugins::{Cache, Format, Instance, PluginInfo, b64};
use nm_runtime::{Runtime, Source};

pub fn to_ref(i: &PluginInfo) -> PluginRef {
    PluginRef {
        format: format!("{:?}", i.format).to_lowercase(),
        path: i.path.clone(),
        cid: i.cid.clone(),
        name: i.name.clone(),
        vendor: i.vendor.clone(),
        inputs: i.inputs,
        sidechain: i.sidechain,
        outputs: i.outputs,
        ..Default::default()
    }
}

fn to_info(r: &PluginRef) -> PluginInfo {
    PluginInfo { format: Format::from_str(&r.format), path: r.path.clone(), cid: r.cid.clone(), name: r.name.clone(), vendor: r.vendor.clone(), category: String::new(), inputs: r.inputs, sidechain: r.sidechain, outputs: r.outputs }
}

/// A plugin node the canvas wants loaded.
#[derive(Clone, PartialEq)]
struct Want {
    id: Id,
    plugin: PluginRef,
    bypass: bool,
}

enum Cmd {
    Sync(Vec<Want>, Option<(u32, usize)>),
    Open { id: Id, title: String, bypass: bool },
    CloseEditors,
    /// Current state of every instance (exit).
    Store(Sender<Vec<(Id, Vec<u8>, Vec<u8>)>>),
    Quit,
}

/// Published status of one plugin node.
#[derive(Clone)]
pub struct Status {
    /// "Loading…", "Active", "Missing", "Crashed".
    pub state: &'static str,
    pub error: Option<String>,
    pub latency: u32,
    pub dsp: Option<Arc<Mutex<dyn NodeDsp>>>,
    pub editor_open: bool,
}

enum Event {
    Saved(Id, Vec<u8>, Vec<u8>),
    BypassClicked(Id),
    Toast(String),
    Log(String),
}

#[derive(Default)]
struct Shared {
    status: HashMap<Id, Status>,
    events: Vec<Event>,
}

struct Inst {
    plugin: Option<Box<dyn Instance>>,
    key: (String, String, u32, usize),
    dirty_since: Option<Instant>,
}

fn host_thread(rx: Receiver<Cmd>, shared: Arc<Mutex<Shared>>) {
    // Editors use OLE (drag and drop, clipboard).
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null_mut());
    }
    let mut insts: HashMap<Id, Inst> = HashMap::new();
    // Latest saved state per node, for re-creating an instance (engine format change) before the
    // graph has caught up with it.
    let mut saved: HashMap<Id, (Vec<u8>, Vec<u8>)> = HashMap::new();
    let mut wants: Vec<Want> = Vec::new();
    let mut engine: Option<(u32, usize)> = None;
    let publish = |id: Id, st: Status| {
        shared.lock().unwrap().status.insert(id, st);
    };
    let event = |e: Event| shared.lock().unwrap().events.push(e);
    let status_of = |inst: &Inst, err: Option<String>| match &inst.plugin {
        Some(p) => Status { state: if p.errors() > 0 { "Crashed" } else { "Active" }, error: None, latency: p.latency(), dsp: Some(p.dsp()), editor_open: p.editor_open() },
        None => Status { state: "Missing", error: err, latency: 0, dsp: None, editor_open: false },
    };
    loop {
        let mut cmds = Vec::new();
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(c) => cmds.push(c),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        cmds.extend(rx.try_iter());
        let mut quit = false;
        let mut resync = false;
        for c in cmds {
            match c {
                Cmd::Sync(w, e) => {
                    wants = w;
                    engine = e;
                    resync = true;
                }
                Cmd::Open { id, title, bypass } => {
                    let r = match insts.get_mut(&id).and_then(|i| i.plugin.as_mut()) {
                        Some(p) => p.open_editor(0, &title, bypass),
                        None => Err("The plugin is not loaded (start the audio engine)".into()),
                    };
                    match r {
                        Ok(()) => {
                            if let Some(st) = shared.lock().unwrap().status.get_mut(&id) {
                                st.editor_open = true;
                            }
                        }
                        Err(e) => event(Event::Toast(e)),
                    }
                }
                Cmd::CloseEditors => {
                    for i in insts.values_mut() {
                        if let Some(p) = &mut i.plugin {
                            p.close_editor();
                        }
                    }
                    for st in shared.lock().unwrap().status.values_mut() {
                        st.editor_open = false;
                    }
                }
                Cmd::Store(tx) => {
                    let v = insts.iter().filter_map(|(id, i)| i.plugin.as_ref().map(|p| {
                        let (a, b) = p.state();
                        (*id, a, b)
                    })).collect();
                    let _ = tx.send(v);
                }
                Cmd::Quit => quit = true,
            }
        }
        if quit {
            break;
        }
        if resync {
            // Drop instances that are no longer wanted (or were made for another engine format).
            let ids: Vec<Id> = insts.keys().copied().collect();
            for id in ids {
                let i = &insts[&id];
                let keep = wants.iter().any(|w| w.id == id && w.plugin.path == i.key.0 && w.plugin.cid == i.key.1) && engine.is_some_and(|(sr, f)| (sr, f) == (i.key.2, i.key.3));
                if !keep {
                    if let Some(p) = &i.plugin {
                        let (a, b) = p.state();
                        saved.insert(id, (a.clone(), b.clone()));
                        event(Event::Saved(id, a, b));
                    }
                    insts.remove(&id);
                    shared.lock().unwrap().status.remove(&id);
                }
            }
            saved.retain(|id, _| wants.iter().any(|w| w.id == *id));
            // Create the missing ones, one at a time (each publishes "Loading…" first).
            if let Some((sr, frames)) = engine {
                for w in wants.clone() {
                    if insts.contains_key(&w.id) {
                        continue;
                    }
                    publish(w.id, Status { state: "Loading…", error: None, latency: 0, dsp: None, editor_open: false });
                    let (s1, s2) = saved.get(&w.id).cloned().unwrap_or_else(|| (b64::decode(&w.plugin.component_state), b64::decode(&w.plugin.controller_state)));
                    let made = nm_plugins::instantiate(&to_info(&w.plugin), sr, frames, &s1, &s2);
                    let (inst, err) = match made {
                        Ok(p) => (Inst { plugin: Some(p), key: (w.plugin.path.clone(), w.plugin.cid.clone(), sr, frames), dirty_since: None }, None),
                        Err(e) => {
                            event(Event::Log(format!("Plugin {}: {e}", w.plugin.name)));
                            (Inst { plugin: None, key: (w.plugin.path.clone(), w.plugin.cid.clone(), sr, frames), dirty_since: None }, Some(e))
                        }
                    };
                    publish(w.id, status_of(&inst, err));
                    insts.insert(w.id, inst);
                }
            }
        }
        // Editors, latency, state.
        for (id, inst) in insts.iter_mut() {
            let Some(p) = &mut inst.plugin else { continue };
            let poll = p.poll();
            let bypass = wants.iter().find(|w| w.id == *id).is_some_and(|w| w.bypass);
            p.set_editor_bypass(bypass);
            if poll.dirty && inst.dirty_since.is_none() {
                inst.dirty_since = Some(Instant::now());
            }
            if inst.dirty_since.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                inst.dirty_since = None;
                let (a, b) = p.state();
                saved.insert(*id, (a.clone(), b.clone()));
                event(Event::Saved(*id, a, b));
            }
            if poll.bypass_clicked {
                event(Event::BypassClicked(*id));
            }
            let mut sh = shared.lock().unwrap();
            if let Some(st) = sh.status.get_mut(id) {
                st.latency = p.latency();
                st.editor_open = p.editor_open();
                if p.errors() > 0 {
                    st.state = "Crashed";
                }
            }
        }
        // Messages of the editor windows (and of plugins' own hidden windows).
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
            let mut msg: MSG = std::mem::zeroed();
            let mut n = 0;
            while n < 200 && PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                n += 1;
            }
        }
    }
    // Teardown on this thread (editors and plugins were created here).
    insts.clear();
}

pub struct PluginHost {
    pub cache: Cache,
    cache_path: PathBuf,
    scan: Option<JoinHandle<Cache>>,
    pub scan_progress: Arc<Mutex<String>>,
    /// Message for the canvas after a scan ("Scanned 3 folders: 18 plugins found").
    pub scan_done: Option<String>,
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    thread: Option<JoinHandle<()>>,
    last_sent: Option<(Vec<Want>, Option<(u32, usize)>)>,
    /// Status as of this frame (read without locking while drawing).
    snapshot: HashMap<Id, Status>,
    /// Messages for the canvas (editor errors).
    pub toasts: Vec<String>,
}

impl PluginHost {
    pub fn new(app_dir: &std::path::Path) -> Self {
        let cache_path = app_dir.join("plugin-cache.json");
        let (tx, rx) = channel();
        let shared: Arc<Mutex<Shared>> = Default::default();
        let sh = shared.clone();
        let thread = std::thread::Builder::new().name("plugin-host".into()).spawn(move || host_thread(rx, sh)).ok();
        // The first scan starts when the Router window opens.
        Self { cache: Cache::load(&cache_path), cache_path, scan: None, scan_progress: Default::default(), scan_done: None, tx, shared, thread, last_sent: None, snapshot: HashMap::new(), toasts: Vec::new() }
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// Scans the standard VST3 / VST2 / CLAP folders in the background (new / changed files only
    /// unless `force`). Each file is probed in a child process.
    pub fn start_scan(&mut self, force: bool) {
        if self.scan.is_some() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut cache = self.cache.clone();
        let progress = self.scan_progress.clone();
        self.scan = std::thread::Builder::new()
            .name("plugin-scan".into())
            .spawn(move || {
                let dirs = nm_plugins::default_dirs();
                cache.rescan(&exe, &dirs, force, &|b| *progress.lock().unwrap() = b.to_string());
                cache
            })
            .ok();
    }

    /// Plugins found, without duplicates (the same plugin in two folders), sorted by name.
    pub fn list(&self) -> Vec<PluginInfo> {
        let mut v: Vec<PluginInfo> = Vec::new();
        for p in self.cache.plugins() {
            if !v.iter().any(|x| x.format == p.format && x.cid == p.cid) {
                v.push(p.clone());
            }
        }
        v.sort_by_key(|p| (p.name.to_lowercase(), p.format as u8));
        v
    }

    fn poll_scan(&mut self) {
        if self.scan.as_ref().is_some_and(|h| h.is_finished()) {
            if let Ok(c) = self.scan.take().unwrap().join() {
                self.cache = c;
                let n = self.list().len();
                let bad = self.cache.failures().count();
                self.scan_done = Some(format!("Scanned {} folders: {n} plugins found{}", self.cache.dirs.len(), if bad > 0 { format!(", {bad} skipped (failed to load)") } else { String::new() }));
                self.cache.save(&self.cache_path);
            }
        }
    }

    /// Tells the plugin thread which plugins to load and applies what it published (audio
    /// side to the engine, latency, errors, saved state, bypass clicks). Never waits.
    pub fn sync(&mut self, rt: &mut Runtime, _owner: isize) {
        self.poll_scan();
        let running = rt.info.running.then_some((rt.info.sample_rate, rt.info.frames));
        let wants: Vec<Want> = rt.router.graph.nodes.iter().filter_map(|n| if let Kind::Plugin(p) = &n.kind { Some(Want { id: n.id, plugin: p.clone(), bypass: n.bypass }) } else { None }).collect();
        // States are excluded from the comparison: they change on every save.
        let strip = |w: &[Want]| w.iter().map(|x| (x.id, x.plugin.path.clone(), x.plugin.cid.clone(), x.bypass)).collect::<Vec<_>>();
        let changed = self.last_sent.as_ref().is_none_or(|(w, e)| strip(w) != strip(&wants) || *e != running);
        if changed {
            let _ = self.tx.send(Cmd::Sync(wants.clone(), running));
            self.last_sent = Some((wants, running));
        }
        let (status, events) = {
            let mut sh = self.shared.lock().unwrap();
            (sh.status.clone(), std::mem::take(&mut sh.events))
        };
        let mut install = false;
        let mut save = false;
        // Audio side and latency into the engine plan.
        for (id, st) in &status {
            match (&st.dsp, rt.router.dsp.get(id)) {
                (Some(d), Some((cur, lat))) if Arc::ptr_eq(d, cur) => {
                    if *lat != st.latency {
                        rt.router.dsp.insert(*id, (d.clone(), st.latency));
                        install = true;
                    }
                }
                (Some(d), _) => {
                    rt.router.dsp.insert(*id, (d.clone(), st.latency));
                    install = true;
                }
                (None, Some(_)) => {
                    rt.router.dsp.remove(id);
                    install = true;
                }
                (None, None) => {}
            }
            match &st.error {
                Some(e) => {
                    rt.router.status.insert(*id, e.clone());
                }
                None => {
                    rt.router.status.remove(id);
                }
            }
        }
        let stale: Vec<Id> = rt.router.dsp.keys().copied().filter(|id| !status.contains_key(id)).collect();
        for id in stale {
            rt.router.dsp.remove(&id);
            install = true;
        }
        for e in events {
            match e {
                Event::Saved(id, a, b) => {
                    if let Some(Kind::Plugin(r)) = rt.router.graph.node_mut(id).map(|n| &mut n.kind) {
                        r.component_state = b64::encode(&a);
                        r.controller_state = b64::encode(&b);
                        save = true;
                    }
                }
                Event::BypassClicked(id) => {
                    if let Some(n) = rt.router.graph.node_mut(id) {
                        n.bypass = !n.bypass;
                        install = true;
                        save = true;
                    }
                }
                Event::Toast(t) => self.toasts.push(t),
                Event::Log(l) => rt.log.push(Source::Syst, &l),
            }
        }
        self.snapshot = status;
        if save {
            rt.router.schedule_save();
        }
        if install {
            rt.router_install();
        }
    }

    /// Writes every plugin's state into the graph (exit); waits at most 3 s for the plugin thread.
    pub fn store_states(&mut self, rt: &mut Runtime) {
        let (tx, rx) = channel();
        if self.tx.send(Cmd::Store(tx)).is_ok() {
            if let Ok(v) = rx.recv_timeout(Duration::from_secs(3)) {
                for (id, a, b) in v {
                    if let Some(Kind::Plugin(r)) = rt.router.graph.node_mut(id).map(|n| &mut n.kind) {
                        r.component_state = b64::encode(&a);
                        r.controller_state = b64::encode(&b);
                    }
                }
            }
        }
        rt.router.schedule_save();
        rt.router.save();
    }

    /// Opens the editor (asynchronously; errors come back as toasts).
    pub fn open_editor(&mut self, id: Id, _owner: isize, title: &str, bypass: bool) -> Result<(), String> {
        match self.snapshot.get(&id) {
            Some(st) if st.dsp.is_some() => {
                let _ = self.tx.send(Cmd::Open { id, title: title.into(), bypass });
                Ok(())
            }
            Some(st) if st.state == "Loading…" => Err("The plugin is still loading".into()),
            Some(st) => Err(st.error.clone().unwrap_or_else(|| "The plugin failed to load".into())),
            None => Err("The plugin is not loaded (start the audio engine)".into()),
        }
    }

    pub fn close_editors(&mut self) {
        let _ = self.tx.send(Cmd::CloseEditors);
    }

    pub fn editor_open(&self, id: Id) -> bool {
        self.snapshot.get(&id).is_some_and(|s| s.editor_open)
    }

    /// "Loading…", "Active", "Bypassed", "Missing", "Crashed" or "Not loaded".
    pub fn state(&self, id: Id, bypass: bool) -> &'static str {
        match self.snapshot.get(&id) {
            Some(s) if s.state == "Active" && bypass => "Bypassed",
            Some(s) => s.state,
            None => "Not loaded",
        }
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        // Plugins are torn down on their own thread; do not wait long for a stuck one.
        let _ = self.tx.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let t0 = Instant::now();
            while !t.is_finished() && t0.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

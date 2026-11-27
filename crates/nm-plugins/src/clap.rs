//! CLAP hosting (clap-sys bindings): entry / factory, plugin lifecycle, audio ports, process,
//! state, latency and the embedded Windows GUI. Host extensions: gui (resize, closed), latency,
//! state (dirty), params (no-op), thread-check.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{clap_event_header, clap_input_events, clap_output_events};
use clap_sys::ext::audio_ports::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_plugin_audio_ports};
use clap_sys::ext::gui::{CLAP_EXT_GUI, CLAP_WINDOW_API_WIN32, clap_host_gui, clap_plugin_gui, clap_window, clap_window_handle};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency, clap_plugin_latency};
use clap_sys::ext::params::{CLAP_EXT_PARAMS, clap_host_params};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_host_state, clap_plugin_state};
use clap_sys::ext::thread_check::{CLAP_EXT_THREAD_CHECK, clap_host_thread_check};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;

use crate::shell::{self, Shell};
use crate::{Io, PluginInfo, Poll};

/// Host-side state of one plugin (`clap_host.host_data`).
struct HostState {
    main_thread: ThreadId,
    callback: AtomicBool,
    restart: AtomicBool,
    latency_changed: AtomicBool,
    dirty: AtomicBool,
    gui_closed: AtomicBool,
    /// Editor window for resize requests: (top, child).
    window: Mutex<Option<(isize, isize)>>,
}

fn state_of(h: *const clap_host) -> Option<&'static HostState> {
    // SAFETY: host_data points into the instance's boxed HostState, alive while the plugin is.
    unsafe { ((*h).host_data as *const HostState).as_ref() }
}

unsafe extern "C" fn h_get_extension(_h: *const clap_host, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_GUI {
        &HOST_GUI as *const _ as *const c_void
    } else if id == CLAP_EXT_LATENCY {
        &HOST_LATENCY as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE {
        &HOST_STATE as *const _ as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &HOST_PARAMS as *const _ as *const c_void
    } else if id == CLAP_EXT_THREAD_CHECK {
        &HOST_THREADS as *const _ as *const c_void
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn h_request_restart(h: *const clap_host) {
    if let Some(s) = state_of(h) {
        s.restart.store(true, Ordering::Relaxed);
    }
}
unsafe extern "C" fn h_request_process(_h: *const clap_host) {}
unsafe extern "C" fn h_request_callback(h: *const clap_host) {
    if let Some(s) = state_of(h) {
        s.callback.store(true, Ordering::Relaxed);
    }
}
unsafe extern "C" fn h_resize_hints_changed(_h: *const clap_host) {}
unsafe extern "C" fn h_request_resize(h: *const clap_host, w: u32, hh: u32) -> bool {
    match state_of(h).and_then(|s| *s.window.lock().unwrap()) {
        Some((top, child)) => {
            shell::resize(top, child, w as i32, hh as i32);
            true
        }
        None => false,
    }
}
unsafe extern "C" fn h_request_show(_h: *const clap_host) -> bool {
    false
}
unsafe extern "C" fn h_request_hide(_h: *const clap_host) -> bool {
    false
}
unsafe extern "C" fn h_closed(h: *const clap_host, _was_destroyed: bool) {
    if let Some(s) = state_of(h) {
        s.gui_closed.store(true, Ordering::Relaxed);
    }
}
unsafe extern "C" fn h_latency_changed(h: *const clap_host) {
    if let Some(s) = state_of(h) {
        s.latency_changed.store(true, Ordering::Relaxed);
    }
}
unsafe extern "C" fn h_mark_dirty(h: *const clap_host) {
    if let Some(s) = state_of(h) {
        s.dirty.store(true, Ordering::Relaxed);
    }
}
unsafe extern "C" fn h_params_rescan(h: *const clap_host, _flags: u32) {
    if let Some(s) = state_of(h) {
        s.dirty.store(true, Ordering::Relaxed);
    }
}
unsafe extern "C" fn h_params_clear(_h: *const clap_host, _id: u32, _flags: u32) {}
unsafe extern "C" fn h_params_flush(_h: *const clap_host) {}
unsafe extern "C" fn h_is_main_thread(h: *const clap_host) -> bool {
    state_of(h).is_some_and(|s| s.main_thread == std::thread::current().id())
}
unsafe extern "C" fn h_is_audio_thread(h: *const clap_host) -> bool {
    !unsafe { h_is_main_thread(h) }
}

static HOST_GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(h_resize_hints_changed),
    request_resize: Some(h_request_resize),
    request_show: Some(h_request_show),
    request_hide: Some(h_request_hide),
    closed: Some(h_closed),
};
static HOST_LATENCY: clap_host_latency = clap_host_latency { changed: Some(h_latency_changed) };
static HOST_STATE: clap_host_state = clap_host_state { mark_dirty: Some(h_mark_dirty) };
static HOST_PARAMS: clap_host_params = clap_host_params { rescan: Some(h_params_rescan), clear: Some(h_params_clear), request_flush: Some(h_params_flush) };
static HOST_THREADS: clap_host_thread_check = clap_host_thread_check { is_main_thread: Some(h_is_main_thread), is_audio_thread: Some(h_is_audio_thread) };

/// A `clap_host` with its state (boxed: the plugin keeps the pointer).
struct Host {
    host: clap_host,
    state: Box<HostState>,
}

fn new_host() -> Box<Host> {
    let state = Box::new(HostState {
        main_thread: std::thread::current().id(),
        callback: AtomicBool::new(false),
        restart: AtomicBool::new(false),
        latency_changed: AtomicBool::new(false),
        dirty: AtomicBool::new(false),
        gui_closed: AtomicBool::new(false),
        window: Mutex::new(None),
    });
    let host = clap_host {
        clap_version: CLAP_VERSION,
        host_data: &*state as *const HostState as *mut c_void,
        name: c"nu-matrix".as_ptr(),
        vendor: c"vic10us".as_ptr(),
        url: c"".as_ptr(),
        version: c"0.1.0".as_ptr(),
        get_extension: Some(h_get_extension),
        request_restart: Some(h_request_restart),
        request_process: Some(h_request_process),
        request_callback: Some(h_request_callback),
    };
    Box::new(Host { host, state })
}

// ---------- modules ----------

struct Entry(*const clap_plugin_entry);
// SAFETY: the entry is a static of the loaded module (kept loaded).
unsafe impl Send for Entry {}
unsafe impl Sync for Entry {}

fn entries() -> &'static Mutex<Vec<(PathBuf, Entry)>> {
    static E: OnceLock<Mutex<Vec<(PathBuf, Entry)>>> = OnceLock::new();
    E.get_or_init(Default::default)
}

/// Loads (once) the module and returns its plugin factory.
fn factory(path: &Path) -> Result<*const clap_plugin_factory, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let mut list = entries().lock().unwrap();
    let entry = match list.iter().find(|(p, _)| p == path) {
        Some((_, e)) => e.0,
        None => unsafe {
            let w: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
            let h = LoadLibraryW(w.as_ptr());
            if h.is_null() {
                return Err(format!("cannot load {}", path.display()));
            }
            let e = GetProcAddress(h, c"clap_entry".as_ptr() as _).ok_or("no clap_entry export")? as *const clap_plugin_entry;
            let p = CString::new(path.to_string_lossy().as_bytes()).unwrap();
            if !(*e).init.is_some_and(|f| f(p.as_ptr())) {
                return Err("the plugin module failed to initialise".into());
            }
            list.push((path.to_path_buf(), Entry(e)));
            e
        },
    };
    unsafe {
        let f = (*entry).get_factory.ok_or("no factory")?(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory;
        if f.is_null() {
            return Err("no plugin factory".into());
        }
        Ok(f)
    }
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

fn ext<T>(p: *const clap_plugin, id: &CStr) -> Option<&'static T> {
    unsafe { ((*p).get_extension?(p, id.as_ptr()) as *const T).as_ref() }
}

/// (main input channels, sidechain channels, main output channels; port index of each).
struct Ports {
    ins: Vec<u32>,
    outs: Vec<u32>,
    main_in: Option<usize>,
    side_in: Option<usize>,
    main_out: Option<usize>,
}

fn ports(p: *const clap_plugin) -> Ports {
    let mut r = Ports { ins: Vec::new(), outs: Vec::new(), main_in: None, side_in: None, main_out: None };
    let Some(ap) = ext::<clap_plugin_audio_ports>(p, CLAP_EXT_AUDIO_PORTS) else {
        return Ports { ins: vec![2], outs: vec![2], main_in: Some(0), side_in: None, main_out: Some(0) };
    };
    for input in [true, false] {
        let n = unsafe { ap.count.map(|f| f(p, input)).unwrap_or(0) };
        for k in 0..n {
            let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
            if !unsafe { ap.get.is_some_and(|f| f(p, k, input, &mut info)) } {
                continue;
            }
            let main = info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0;
            let list = if input { &mut r.ins } else { &mut r.outs };
            list.push(info.channel_count);
            let i = list.len() - 1;
            match (input, main) {
                (true, true) if r.main_in.is_none() => r.main_in = Some(i),
                (true, false) if r.side_in.is_none() => r.side_in = Some(i),
                (false, true) if r.main_out.is_none() => r.main_out = Some(i),
                _ => {}
            }
        }
    }
    if r.main_out.is_none() && !r.outs.is_empty() {
        r.main_out = Some(0);
    }
    if r.main_in.is_none() && r.side_in.is_some() && r.ins.len() == 1 {
        r.main_in = r.side_in.take();
    }
    r
}

pub fn probe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let f = factory(path)?;
    let mut out = Vec::new();
    unsafe {
        let n = (*f).get_plugin_count.map(|g| g(f)).unwrap_or(0);
        for k in 0..n {
            let d = (*f).get_plugin_descriptor.ok_or("bad factory")?(f, k);
            if d.is_null() {
                continue;
            }
            let id = cstr((*d).id);
            let mut features = Vec::new();
            let mut fp = (*d).features;
            while !fp.is_null() && !(*fp).is_null() {
                features.push(cstr(*fp));
                fp = fp.add(1);
            }
            let host = new_host();
            let cid = CString::new(id.clone()).unwrap();
            let p = (*f).create_plugin.ok_or("bad factory")?(f, &host.host, cid.as_ptr());
            let (mut i, mut s, mut o) = (2, 0, 2);
            if !p.is_null() {
                if (*p).init.is_some_and(|g| g(p)) {
                    let pr = ports(p);
                    i = pr.main_in.map(|k| pr.ins[k] as usize).unwrap_or(0);
                    s = pr.side_in.map(|k| pr.ins[k] as usize).unwrap_or(0);
                    o = pr.main_out.map(|k| pr.outs[k] as usize).unwrap_or(0);
                }
                if let Some(g) = (*p).destroy {
                    g(p);
                }
            }
            out.push(PluginInfo {
                format: crate::Format::Clap,
                path: path.to_string_lossy().into_owned(),
                cid: id,
                name: cstr((*d).name),
                vendor: cstr((*d).vendor),
                category: features.join("|"),
                inputs: i.min(2),
                sidechain: s.min(2),
                outputs: o.min(2),
            });
        }
    }
    Ok(out)
}

// ---------- events / streams ----------

unsafe extern "C" fn ev_size(_l: *const clap_input_events) -> u32 {
    0
}
unsafe extern "C" fn ev_get(_l: *const clap_input_events, _i: u32) -> *const clap_event_header {
    std::ptr::null()
}
unsafe extern "C" fn ev_push(_l: *const clap_output_events, _e: *const clap_event_header) -> bool {
    true
}
static NO_EVENTS: clap_input_events = clap_input_events { ctx: std::ptr::null_mut(), size: Some(ev_size), get: Some(ev_get) };
static DROP_EVENTS: clap_output_events = clap_output_events { ctx: std::ptr::null_mut(), try_push: Some(ev_push) };

unsafe extern "C" fn os_write(s: *const clap_ostream, buf: *const c_void, n: u64) -> i64 {
    let v = unsafe { &mut *((*s).ctx as *mut Vec<u8>) };
    v.extend_from_slice(unsafe { std::slice::from_raw_parts(buf as *const u8, n as usize) });
    n as i64
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

unsafe extern "C" fn is_read(s: *const clap_istream, buf: *mut c_void, n: u64) -> i64 {
    let r = unsafe { &mut *((*s).ctx as *mut Reader) };
    let k = (n as usize).min(r.data.len() - r.pos);
    unsafe { std::ptr::copy_nonoverlapping(r.data.as_ptr().add(r.pos), buf as *mut u8, k) };
    r.pos += k;
    k as i64
}

// ---------- instances ----------

pub struct Dsp {
    plugin: Option<usize>,
    started: bool,
    ins: Vec<clap_audio_buffer>,
    outs: Vec<clap_audio_buffer>,
    ptr_in: Vec<Vec<*mut f32>>,
    ptr_out: Vec<Vec<*mut f32>>,
    main_in: Option<usize>,
    side_in: Option<usize>,
    main_out: Option<usize>,
    io: Io,
    steady: i64,
    pub errors: u64,
}

// SAFETY: the plugin's audio functions are only called from the thread holding the DSP mutex.
unsafe impl Send for Dsp {}

impl nm_engine::graph::NodeDsp for Dsp {
    fn process(&mut self, ins: &[&[f32]], outs: &mut [&mut [f32]], frames: usize) -> bool {
        let Some(p) = self.plugin else { return false };
        let p = p as *const clap_plugin;
        if frames > self.io.max_frames {
            return false;
        }
        unsafe {
            if !self.started {
                self.started = (*p).start_processing.is_none_or(|f| f(p));
                if !self.started {
                    return false;
                }
            }
        }
        let main_n = self.main_in.map(|k| self.ptr_in[k].len()).unwrap_or(0);
        let total: usize = self.ptr_in.iter().map(|v| v.len()).sum::<usize>() + self.ptr_out.iter().map(|v| v.len()).sum::<usize>();
        self.io.clear(total);
        let mut sc = 0;
        for (b, ptrs) in self.ptr_in.iter_mut().enumerate() {
            for (k, ptr) in ptrs.iter_mut().enumerate() {
                let src = if Some(b) == self.main_in {
                    ins.get(k.min(main_n.saturating_sub(1)))
                } else if Some(b) == self.side_in {
                    ins.get(main_n + k)
                } else {
                    None
                };
                *ptr = match src {
                    Some(s) => s.as_ptr() as *mut f32,
                    None => {
                        sc += 1;
                        self.io.scratch(sc - 1)
                    }
                };
            }
        }
        for (b, ptrs) in self.ptr_out.iter_mut().enumerate() {
            for (k, ptr) in ptrs.iter_mut().enumerate() {
                *ptr = if Some(b) == self.main_out && k < outs.len() {
                    outs[k].as_mut_ptr()
                } else {
                    sc += 1;
                    self.io.scratch(sc - 1)
                };
            }
        }
        for (b, buf) in self.ins.iter_mut().enumerate() {
            buf.data32 = self.ptr_in[b].as_mut_ptr();
        }
        for (b, buf) in self.outs.iter_mut().enumerate() {
            buf.data32 = self.ptr_out[b].as_mut_ptr();
        }
        let proc_ = clap_process {
            steady_time: self.steady,
            frames_count: frames as u32,
            transport: std::ptr::null(),
            audio_inputs: self.ins.as_ptr(),
            audio_outputs: self.outs.as_mut_ptr(),
            audio_inputs_count: self.ins.len() as u32,
            audio_outputs_count: self.outs.len() as u32,
            in_events: &NO_EVENTS,
            out_events: &DROP_EVENTS,
        };
        let st = unsafe { (*p).process.map(|f| f(p, &proc_)).unwrap_or(CLAP_PROCESS_ERROR) };
        self.steady += frames as i64;
        let n_out = self.main_out.map(|k| self.ptr_out[k].len()).unwrap_or(0);
        if n_out > 0 && outs.len() > n_out {
            let (a, b) = outs.split_at_mut(n_out);
            for o in b {
                o.copy_from_slice(a[n_out - 1]);
            }
        }
        if st == CLAP_PROCESS_ERROR {
            self.errors += 1;
            return false;
        }
        true
    }
}

pub struct Plugin {
    pub info: PluginInfo,
    plugin: *const clap_plugin,
    host: Box<Host>,
    dsp: Arc<Mutex<Dsp>>,
    latency: u32,
    editor: Option<Shell>,
    gui: Option<&'static clap_plugin_gui>,
}

impl Plugin {
    pub fn new(info: &PluginInfo, sample_rate: u32, frames: usize, state: &[u8]) -> Result<Plugin, String> {
        let f = factory(Path::new(&info.path))?;
        let host = new_host();
        let id = CString::new(info.cid.clone()).map_err(|e| e.to_string())?;
        unsafe {
            let p = (*f).create_plugin.ok_or("bad factory")?(f, &host.host, id.as_ptr());
            if p.is_null() {
                return Err("the plugin could not be created".into());
            }
            if !(*p).init.is_some_and(|g| g(p)) {
                if let Some(d) = (*p).destroy {
                    d(p);
                }
                return Err("the plugin failed to initialise".into());
            }
            if !state.is_empty() {
                if let Some(s) = ext::<clap_plugin_state>(p, CLAP_EXT_STATE) {
                    let mut r = Reader { data: state, pos: 0 };
                    let stream = clap_istream { ctx: &mut r as *mut Reader as *mut c_void, read: Some(is_read) };
                    if let Some(load) = s.load {
                        load(p, &stream);
                    }
                }
            }
            let pr = ports(p);
            if !(*p).activate.is_some_and(|g| g(p, sample_rate as f64, 1, frames as u32)) {
                if let Some(d) = (*p).destroy {
                    d(p);
                }
                return Err("the plugin refused to activate".into());
            }
            let latency = ext::<clap_plugin_latency>(p, CLAP_EXT_LATENCY).and_then(|l| l.get).map(|g| g(p)).unwrap_or(0);
            let buf = |n: u32| clap_audio_buffer { data32: std::ptr::null_mut(), data64: std::ptr::null_mut(), channel_count: n, latency: 0, constant_mask: 0 };
            let total: usize = pr.ins.iter().chain(pr.outs.iter()).map(|&n| n as usize).sum();
            let dsp = Dsp {
                plugin: Some(p as usize),
                started: false,
                ins: pr.ins.iter().map(|&n| buf(n)).collect(),
                outs: pr.outs.iter().map(|&n| buf(n)).collect(),
                ptr_in: pr.ins.iter().map(|&n| vec![std::ptr::null_mut(); n as usize]).collect(),
                ptr_out: pr.outs.iter().map(|&n| vec![std::ptr::null_mut(); n as usize]).collect(),
                main_in: pr.main_in,
                side_in: pr.side_in,
                main_out: pr.main_out,
                io: Io::new(total, frames),
                steady: 0,
                errors: 0,
            };
            let mut info = info.clone();
            info.inputs = pr.main_in.map(|k| pr.ins[k] as usize).unwrap_or(0).min(2);
            info.sidechain = pr.side_in.map(|k| pr.ins[k] as usize).unwrap_or(0).min(2);
            info.outputs = pr.main_out.map(|k| pr.outs[k] as usize).unwrap_or(0).min(2);
            let gui = ext::<clap_plugin_gui>(p, CLAP_EXT_GUI).filter(|g| g.is_api_supported.is_some_and(|f| f(p, CLAP_WINDOW_API_WIN32.as_ptr(), false)));
            Ok(Plugin { info, plugin: p, host, dsp: Arc::new(Mutex::new(dsp)), latency, editor: None, gui })
        }
    }
}

impl crate::Instance for Plugin {
    fn info(&self) -> &PluginInfo {
        &self.info
    }
    fn dsp(&self) -> Arc<Mutex<dyn nm_engine::graph::NodeDsp>> {
        self.dsp.clone()
    }
    fn latency(&self) -> u32 {
        self.latency
    }
    fn poll(&mut self) -> Poll {
        let p = self.plugin;
        let s = &self.host.state;
        if s.callback.swap(false, Ordering::Relaxed) {
            unsafe {
                if let Some(f) = (*p).on_main_thread {
                    f(p);
                }
            }
        }
        let mut r = Poll { dirty: s.dirty.swap(false, Ordering::Relaxed), ..Default::default() };
        if s.latency_changed.swap(false, Ordering::Relaxed) {
            let l = ext::<clap_plugin_latency>(p, CLAP_EXT_LATENCY).and_then(|l| l.get).map(|g| unsafe { g(p) }).unwrap_or(0);
            r.latency_changed = l != self.latency;
            self.latency = l;
        }
        if let Some(sh) = &self.editor {
            r.editor_closed = sh.take_closed() || s.gui_closed.swap(false, Ordering::Relaxed);
            r.bypass_clicked = sh.take_bypass_click();
        }
        if r.editor_closed {
            crate::Instance::close_editor(self);
        }
        r
    }
    fn state(&self) -> (Vec<u8>, Vec<u8>) {
        let mut v: Vec<u8> = Vec::new();
        if let Some(s) = ext::<clap_plugin_state>(self.plugin, CLAP_EXT_STATE) {
            let stream = clap_ostream { ctx: &mut v as *mut Vec<u8> as *mut c_void, write: Some(os_write) };
            if let Some(save) = s.save {
                if !unsafe { save(self.plugin, &stream) } {
                    v.clear();
                }
            }
        }
        (v, Vec::new())
    }
    fn errors(&self) -> u64 {
        self.dsp.lock().map(|d| d.errors).unwrap_or(0)
    }
    fn has_editor(&self) -> bool {
        self.gui.is_some()
    }
    fn editor_open(&self) -> bool {
        self.editor.is_some()
    }
    fn open_editor(&mut self, owner: isize, title: &str, bypass: bool) -> Result<(), String> {
        if let Some(s) = &self.editor {
            s.show();
            return Ok(());
        }
        let g = self.gui.ok_or("this plugin has no editor")?;
        let p = self.plugin;
        unsafe {
            if !g.create.is_some_and(|f| f(p, CLAP_WINDOW_API_WIN32.as_ptr(), false)) {
                return Err("the editor failed to open".into());
            }
            let (mut w, mut h) = (400u32, 300u32);
            if let Some(f) = g.get_size {
                f(p, &mut w, &mut h);
            }
            let resizable = g.can_resize.is_some_and(|f| f(p));
            let shell = Shell::open(owner, title, bypass, w as i32, h as i32, resizable)?;
            *self.host.state.window.lock().unwrap() = Some((shell.top(), shell.child()));
            let win = clap_window { api: CLAP_WINDOW_API_WIN32.as_ptr(), specific: clap_window_handle { win32: shell.child() as *mut c_void } };
            if !g.set_parent.is_some_and(|f| f(p, &win)) {
                if let Some(d) = g.destroy {
                    d(p);
                }
                return Err("the editor failed to attach".into());
            }
            let gp = (g as *const clap_plugin_gui as usize, p as usize);
            shell.on_user_resize(Box::new(move |w, h| {
                let (g, p) = (&*(gp.0 as *const clap_plugin_gui), gp.1 as *const clap_plugin);
                let (mut w, mut h) = (w.max(1) as u32, h.max(1) as u32);
                if let Some(a) = g.adjust_size {
                    a(p, &mut w, &mut h);
                }
                if let Some(s) = g.set_size {
                    s(p, w, h);
                }
            }));
            if let Some(f) = g.show {
                f(p);
            }
            shell.reveal();
            self.editor = Some(shell);
        }
        Ok(())
    }
    fn close_editor(&mut self) {
        if self.editor.take().is_some() {
            if let Some(g) = self.gui {
                unsafe {
                    if let Some(f) = g.hide {
                        f(self.plugin);
                    }
                    if let Some(f) = g.destroy {
                        f(self.plugin);
                    }
                }
            }
            *self.host.state.window.lock().unwrap() = None;
        }
    }
    fn set_editor_bypass(&self, on: bool) {
        if let Some(s) = &self.editor {
            s.set_bypass(on);
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        crate::Instance::close_editor(self);
        let p = self.plugin;
        let mut d = self.dsp.lock().unwrap();
        d.plugin = None;
        unsafe {
            // The audio thread is held off by the DSP lock while processing stops.
            if d.started {
                if let Some(f) = (*p).stop_processing {
                    f(p);
                }
            }
            if let Some(f) = (*p).deactivate {
                f(p);
            }
            if let Some(f) = (*p).destroy {
                f(p);
            }
        }
    }
}

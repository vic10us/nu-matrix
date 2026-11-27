//! VST2 hosting through the plugin binary interface (`AEffect`, dispatcher opcodes, host
//! callback), defined here from its public documentation; no SDK headers are used. Steinberg no
//! longer licenses the VST2 SDK, so distributing a VST2 host is the distributor's decision.
//!
//! A VST2 plugin is a DLL exporting `VSTPluginMain` (or `main`). State is the plugin's chunk when
//! it has one (`effFlagsProgramChunks`), else its parameter values.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::shell::{self, Shell};
use crate::{Io, PluginInfo, Poll};

/// Error text of a DLL that is not a VST2 plugin (not reported as a scan failure).
pub const NOT_A_PLUGIN: &str = "not a VST2 plugin";

const MAGIC: i32 = 0x5673_7450; // 'VstP'

type Dispatcher = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type ProcessFn = unsafe extern "C" fn(*mut AEffect, *mut *mut f32, *mut *mut f32, i32);
type SetParam = unsafe extern "C" fn(*mut AEffect, i32, f32);
type GetParam = unsafe extern "C" fn(*mut AEffect, i32) -> f32;
type HostCallback = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;

#[repr(C)]
pub struct AEffect {
    magic: i32,
    dispatcher: Dispatcher,
    _process: *mut c_void,
    set_parameter: SetParam,
    get_parameter: GetParam,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    _reserved1: isize,
    _reserved2: isize,
    initial_delay: i32,
    _real_qualities: i32,
    _off_qualities: i32,
    _io_ratio: f32,
    _object: *mut c_void,
    _user: *mut c_void,
    unique_id: i32,
    _version: i32,
    process_replacing: Option<ProcessFn>,
    _process_double: *mut c_void,
    _future: [u8; 56],
}

// Effect opcodes.
const EFF_OPEN: i32 = 0;
const EFF_CLOSE: i32 = 1;
const EFF_SET_SAMPLE_RATE: i32 = 10;
const EFF_SET_BLOCK_SIZE: i32 = 11;
const EFF_MAINS_CHANGED: i32 = 12;
const EFF_EDIT_GET_RECT: i32 = 13;
const EFF_EDIT_OPEN: i32 = 14;
const EFF_EDIT_CLOSE: i32 = 15;
const EFF_EDIT_IDLE: i32 = 19;
const EFF_GET_CHUNK: i32 = 23;
const EFF_SET_CHUNK: i32 = 24;
const EFF_GET_PLUG_CATEGORY: i32 = 35;
const EFF_GET_EFFECT_NAME: i32 = 45;
const EFF_GET_VENDOR_STRING: i32 = 47;
const EFF_GET_PRODUCT_STRING: i32 = 48;
const EFF_START_PROCESS: i32 = 71;
const EFF_STOP_PROCESS: i32 = 72;

const FLAG_HAS_EDITOR: i32 = 1 << 0;
const FLAG_CAN_REPLACING: i32 = 1 << 4;
const FLAG_PROGRAM_CHUNKS: i32 = 1 << 5;
const FLAG_IS_SYNTH: i32 = 1 << 8;

const CATEGORY_SHELL: isize = 10;

// Host opcodes.
const AM_AUTOMATE: i32 = 0;
const AM_VERSION: i32 = 1;
const AM_CURRENT_ID: i32 = 2;
const AM_IDLE: i32 = 3;
const AM_GET_TIME: i32 = 7;
const AM_IO_CHANGED: i32 = 13;
const AM_SIZE_WINDOW: i32 = 15;
const AM_GET_SAMPLE_RATE: i32 = 16;
const AM_GET_BLOCK_SIZE: i32 = 17;
const AM_GET_CURRENT_PROCESS_LEVEL: i32 = 23;
const AM_GET_VENDOR_STRING: i32 = 32;
const AM_GET_PRODUCT_STRING: i32 = 33;
const AM_GET_VENDOR_VERSION: i32 = 34;
const AM_CAN_DO: i32 = 37;
const AM_GET_LANGUAGE: i32 = 38;
const AM_UPDATE_DISPLAY: i32 = 42;
const AM_BEGIN_EDIT: i32 = 43;
const AM_END_EDIT: i32 = 44;

#[repr(C)]
struct ERect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

#[repr(C)]
#[derive(Default)]
struct TimeInfo {
    sample_pos: f64,
    sample_rate: f64,
    nano_seconds: f64,
    ppq_pos: f64,
    tempo: f64,
    bar_start_pos: f64,
    cycle_start_pos: f64,
    cycle_end_pos: f64,
    time_sig_numerator: i32,
    time_sig_denominator: i32,
    smpte_offset: i32,
    smpte_frame_rate: i32,
    samples_to_next_clock: i32,
    flags: i32,
}

/// Host-side data of one effect (the host callback only receives the `AEffect` pointer).
struct HostData {
    sample_rate: u32,
    frames: usize,
    dirty: AtomicBool,
    io_changed: AtomicBool,
    /// Editor window to resize on `audioMasterSizeWindow`: (top, child).
    window: Mutex<Option<(isize, isize)>>,
    position: AtomicU64,
    time: Mutex<TimeInfo>,
    level: AtomicI32,
}

fn registry() -> &'static Mutex<Vec<(usize, Arc<HostData>)>> {
    static R: OnceLock<Mutex<Vec<(usize, Arc<HostData>)>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn data_of(e: *mut AEffect) -> Option<Arc<HostData>> {
    registry().lock().ok()?.iter().find(|(p, _)| *p == e as usize).map(|(_, d)| d.clone())
}

/// Data for effects that call back during their entry point (before registration).
fn pending() -> &'static Mutex<Option<Arc<HostData>>> {
    static P: OnceLock<Mutex<Option<Arc<HostData>>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

fn copy_str(dst: *mut c_void, s: &str, cap: usize) {
    if dst.is_null() {
        return;
    }
    let b = s.as_bytes();
    let n = b.len().min(cap - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(b.as_ptr(), dst as *mut u8, n);
        *(dst as *mut u8).add(n) = 0;
    }
}

unsafe extern "C" fn host_callback(e: *mut AEffect, opcode: i32, _index: i32, value: isize, ptr: *mut c_void, _opt: f32) -> isize {
    let d = if e.is_null() { None } else { data_of(e) }.or_else(|| pending().lock().ok().and_then(|p| p.clone()));
    match opcode {
        AM_VERSION => 2400,
        AM_CURRENT_ID => 0,
        AM_IDLE => 0,
        AM_AUTOMATE | AM_BEGIN_EDIT | AM_END_EDIT | AM_UPDATE_DISPLAY => {
            if let Some(d) = d {
                d.dirty.store(true, Ordering::Relaxed);
            }
            1
        }
        AM_IO_CHANGED => {
            if let Some(d) = d {
                d.io_changed.store(true, Ordering::Relaxed);
            }
            1
        }
        AM_GET_TIME => match d {
            Some(d) => {
                let Ok(mut t) = d.time.try_lock() else { return 0 };
                t.sample_pos = d.position.load(Ordering::Relaxed) as f64;
                t.sample_rate = d.sample_rate as f64;
                t.tempo = 120.0;
                t.time_sig_numerator = 4;
                t.time_sig_denominator = 4;
                t.ppq_pos = t.sample_pos / t.sample_rate * 2.0;
                t.flags = 2 | (1 << 9) | (1 << 10) | (1 << 13); // playing, ppq, tempo, time signature valid
                &mut *t as *mut TimeInfo as isize
            }
            None => 0,
        },
        AM_SIZE_WINDOW => {
            if let Some((top, child)) = d.and_then(|d| *d.window.lock().unwrap()) {
                shell::resize(top, child, _index, value as i32);
                1
            } else {
                0
            }
        }
        AM_GET_SAMPLE_RATE => d.map(|d| d.sample_rate as isize).unwrap_or(48_000),
        AM_GET_BLOCK_SIZE => d.map(|d| d.frames as isize).unwrap_or(512),
        AM_GET_CURRENT_PROCESS_LEVEL => d.map(|d| d.level.load(Ordering::Relaxed) as isize).unwrap_or(0),
        AM_GET_VENDOR_STRING => {
            copy_str(ptr, "vic10us", 64);
            1
        }
        AM_GET_PRODUCT_STRING => {
            copy_str(ptr, "nu-matrix", 64);
            1
        }
        AM_GET_VENDOR_VERSION => 1000,
        AM_CAN_DO => {
            let s = if ptr.is_null() { "" } else { unsafe { CStr::from_ptr(ptr as *const c_char) }.to_str().unwrap_or("") };
            matches!(s, "sendVstTimeInfo" | "sizeWindow" | "supplyIdle") as isize
        }
        AM_GET_LANGUAGE => 1,
        _ => 0,
    }
}

struct Lib(isize);

// SAFETY: module handles are process-wide.
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

fn libraries() -> &'static Mutex<Vec<(PathBuf, Lib)>> {
    static L: OnceLock<Mutex<Vec<(PathBuf, Lib)>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Loads the DLL (once; kept loaded) and creates an effect.
fn create(path: &Path, data: Arc<HostData>) -> Result<*mut AEffect, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let h = {
        let mut libs = libraries().lock().unwrap();
        match libs.iter().find(|(p, _)| p == path) {
            Some((_, l)) => l.0,
            None => {
                let w: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
                let h = unsafe { LoadLibraryW(w.as_ptr()) };
                if h.is_null() {
                    return Err(format!("cannot load {}", path.display()));
                }
                libs.push((path.to_path_buf(), Lib(h as isize)));
                h as isize
            }
        }
    };
    unsafe {
        let entry = GetProcAddress(h as _, c"VSTPluginMain".as_ptr() as _).or_else(|| GetProcAddress(h as _, c"main".as_ptr() as _)).ok_or(NOT_A_PLUGIN)?;
        let entry: unsafe extern "C" fn(HostCallback) -> *mut AEffect = std::mem::transmute(entry);
        *pending().lock().unwrap() = Some(data.clone());
        let e = entry(host_callback);
        *pending().lock().unwrap() = None;
        if e.is_null() || (*e).magic != MAGIC {
            return Err(NOT_A_PLUGIN.into());
        }
        registry().lock().unwrap().push((e as usize, data));
        Ok(e)
    }
}

fn dispatch(e: *mut AEffect, op: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
    unsafe { ((*e).dispatcher)(e, op, index, value, ptr, opt) }
}

fn get_string(e: *mut AEffect, op: i32) -> String {
    let mut buf = [0u8; 256];
    dispatch(e, op, 0, 0, buf.as_mut_ptr() as *mut c_void, 0.0);
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).trim().to_string()
}

/// The VST2 folder from the registry (`HKLM\SOFTWARE\VST\VSTPluginsPath`).
pub fn registry_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key: Vec<u16> = "SOFTWARE\\VST".encode_utf16().chain(Some(0)).collect();
    let val: Vec<u16> = "VSTPluginsPath".encode_utf16().chain(Some(0)).collect();
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut c_void, &mut len) };
    if r != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

fn new_data(sample_rate: u32, frames: usize) -> Arc<HostData> {
    Arc::new(HostData { sample_rate, frames, dirty: AtomicBool::new(false), io_changed: AtomicBool::new(false), window: Mutex::new(None), position: AtomicU64::new(0), time: Mutex::new(TimeInfo::default()), level: AtomicI32::new(1) })
}

/// Main inputs / sidechain split of a VST2 effect's flat input list: as many main inputs as
/// outputs (at most 2), the rest (at most 2) is the sidechain.
fn split_inputs(ni: usize, no: usize) -> (usize, usize) {
    let main = ni.min(no.clamp(1, 2));
    (main, (ni - main).min(2))
}

pub fn probe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let e = create(path, new_data(48_000, 512))?;
    unsafe {
        dispatch(e, EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
        if dispatch(e, EFF_GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0) == CATEGORY_SHELL {
            dispatch(e, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            return Err("shell plugins (several plugins in one file) are not supported".into());
        }
        let mut name = get_string(e, EFF_GET_EFFECT_NAME);
        if name.is_empty() {
            name = get_string(e, EFF_GET_PRODUCT_STRING);
        }
        if name.is_empty() {
            name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        }
        let vendor = get_string(e, EFF_GET_VENDOR_STRING);
        let (ni, no, flags, id) = ((*e).num_inputs.max(0) as usize, (*e).num_outputs.max(0) as usize, (*e).flags, (*e).unique_id);
        dispatch(e, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
        if flags & FLAG_CAN_REPLACING == 0 {
            return Err("the plugin does not support 32-bit replacing processing".into());
        }
        let (main, side) = split_inputs(ni, no);
        Ok(vec![PluginInfo {
            format: crate::Format::Vst2,
            path: path.to_string_lossy().into_owned(),
            cid: format!("{:08X}", id as u32),
            name,
            vendor,
            category: if flags & FLAG_IS_SYNTH != 0 { "Instrument".into() } else { "Fx".into() },
            inputs: main,
            sidechain: side,
            outputs: no.min(2),
        }])
    }
}

/// Audio-thread side.
pub struct Dsp {
    effect: Option<usize>,
    data: Arc<HostData>,
    ins: usize,
    outs: usize,
    main_in: usize,
    io: Io,
    ptr_in: Vec<*mut f32>,
    ptr_out: Vec<*mut f32>,
    started: bool,
    pub errors: u64,
}

// SAFETY: the effect is only called from the thread holding the DSP mutex.
unsafe impl Send for Dsp {}

impl nm_engine::graph::NodeDsp for Dsp {
    fn process(&mut self, ins: &[&[f32]], outs: &mut [&mut [f32]], frames: usize) -> bool {
        let Some(e) = self.effect else { return false };
        let e = e as *mut AEffect;
        if frames > self.io.max_frames {
            return false;
        }
        let Some(proc_) = (unsafe { (*e).process_replacing }) else { return false };
        if !self.started {
            dispatch(e, EFF_START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
            self.started = true;
            self.data.level.store(2, Ordering::Relaxed);
        }
        self.io.clear(self.ins + self.outs);
        let mut sc = 0;
        for k in 0..self.ins {
            // Node inputs: main channels, then sidechain; a mono node input feeds both mains.
            let src = if k < self.main_in { ins.get(k.min(ins.len().saturating_sub(1))) } else { ins.get(k) };
            self.ptr_in[k] = match src {
                Some(s) if !ins.is_empty() => s.as_ptr() as *mut f32,
                _ => {
                    sc += 1;
                    self.io.scratch(sc - 1)
                }
            };
        }
        for k in 0..self.outs {
            self.ptr_out[k] = if k < outs.len() {
                outs[k].as_mut_ptr()
            } else {
                sc += 1;
                self.io.scratch(sc - 1)
            };
        }
        unsafe { proc_(e, self.ptr_in.as_mut_ptr(), self.ptr_out.as_mut_ptr(), frames as i32) };
        self.data.position.fetch_add(frames as u64, Ordering::Relaxed);
        if self.outs > 0 && outs.len() > self.outs {
            let (a, b) = outs.split_at_mut(self.outs);
            for o in b {
                o.copy_from_slice(a[self.outs - 1]);
            }
        }
        true
    }
}

pub struct Plugin {
    pub info: PluginInfo,
    effect: *mut AEffect,
    data: Arc<HostData>,
    dsp: Arc<Mutex<Dsp>>,
    latency: u32,
    editor: Option<Shell>,
    chunks: bool,
}

impl Plugin {
    pub fn new(info: &PluginInfo, sample_rate: u32, frames: usize, state: &[u8]) -> Result<Plugin, String> {
        let data = new_data(sample_rate, frames);
        let e = create(Path::new(&info.path), data.clone())?;
        unsafe {
            dispatch(e, EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
            dispatch(e, EFF_SET_SAMPLE_RATE, 0, 0, std::ptr::null_mut(), sample_rate as f32);
            dispatch(e, EFF_SET_BLOCK_SIZE, 0, frames as isize, std::ptr::null_mut(), 0.0);
            let chunks = (*e).flags & FLAG_PROGRAM_CHUNKS != 0;
            if !state.is_empty() {
                if chunks {
                    dispatch(e, EFF_SET_CHUNK, 0, state.len() as isize, state.as_ptr() as *mut c_void, 0.0);
                } else {
                    for (k, c) in state.chunks_exact(4).enumerate().take((*e).num_params.max(0) as usize) {
                        ((*e).set_parameter)(e, k as i32, f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                    }
                }
            }
            dispatch(e, EFF_MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
            let (ni, no) = ((*e).num_inputs.max(0) as usize, (*e).num_outputs.max(0) as usize);
            let (main, side) = split_inputs(ni, no);
            let mut info = info.clone();
            info.inputs = main;
            info.sidechain = side;
            info.outputs = no.min(2);
            let dsp = Dsp { effect: Some(e as usize), data: data.clone(), ins: ni, outs: no, main_in: main, io: Io::new(ni + no, frames), ptr_in: vec![std::ptr::null_mut(); ni], ptr_out: vec![std::ptr::null_mut(); no], started: false, errors: 0 };
            Ok(Plugin { info, effect: e, data, dsp: Arc::new(Mutex::new(dsp)), latency: (*e).initial_delay.max(0) as u32, editor: None, chunks })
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
        let mut p = Poll { dirty: self.data.dirty.swap(false, Ordering::Relaxed), ..Default::default() };
        if self.data.io_changed.swap(false, Ordering::Relaxed) {
            let l = unsafe { (*self.effect).initial_delay.max(0) as u32 };
            p.latency_changed = l != self.latency;
            self.latency = l;
        }
        if let Some(s) = &self.editor {
            dispatch(self.effect, EFF_EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
            p.editor_closed = s.take_closed();
            p.bypass_clicked = s.take_bypass_click();
        }
        if p.editor_closed {
            self.close_editor();
        }
        p
    }
    fn state(&self) -> (Vec<u8>, Vec<u8>) {
        let e = self.effect;
        unsafe {
            if self.chunks {
                let mut ptr: *mut c_void = std::ptr::null_mut();
                let n = dispatch(e, EFF_GET_CHUNK, 0, 0, &mut ptr as *mut *mut c_void as *mut c_void, 0.0);
                if n > 0 && !ptr.is_null() {
                    return (std::slice::from_raw_parts(ptr as *const u8, n as usize).to_vec(), Vec::new());
                }
            }
            let mut v = Vec::new();
            for k in 0..(*e).num_params.max(0) {
                v.extend_from_slice(&((*e).get_parameter)(e, k).to_le_bytes());
            }
            (v, Vec::new())
        }
    }
    fn errors(&self) -> u64 {
        self.dsp.lock().map(|d| d.errors).unwrap_or(0)
    }
    fn has_editor(&self) -> bool {
        unsafe { (*self.effect).flags & FLAG_HAS_EDITOR != 0 }
    }
    fn editor_open(&self) -> bool {
        self.editor.is_some()
    }
    fn open_editor(&mut self, owner: isize, title: &str, bypass: bool) -> Result<(), String> {
        if let Some(s) = &self.editor {
            s.show();
            return Ok(());
        }
        if !self.has_editor() {
            return Err("this plugin has no editor".into());
        }
        let e = self.effect;
        let mut rect: *mut ERect = std::ptr::null_mut();
        dispatch(e, EFF_EDIT_GET_RECT, 0, 0, &mut rect as *mut *mut ERect as *mut c_void, 0.0);
        let (w, h) = if rect.is_null() { (400, 300) } else { unsafe { (((*rect).right - (*rect).left) as i32, ((*rect).bottom - (*rect).top) as i32) } };
        let shell = Shell::open(owner, title, bypass, w, h, false)?;
        *self.data.window.lock().unwrap() = Some((shell.top(), shell.child()));
        dispatch(e, EFF_EDIT_OPEN, 0, 0, shell.child() as *mut c_void, 0.0);
        // Some plugins report their size only after opening.
        let mut rect: *mut ERect = std::ptr::null_mut();
        dispatch(e, EFF_EDIT_GET_RECT, 0, 0, &mut rect as *mut *mut ERect as *mut c_void, 0.0);
        if !rect.is_null() {
            let (w2, h2) = unsafe { (((*rect).right - (*rect).left) as i32, ((*rect).bottom - (*rect).top) as i32) };
            if (w2, h2) != (w, h) && w2 > 0 && h2 > 0 {
                shell::resize(shell.top(), shell.child(), w2, h2);
            }
        }
        shell.reveal();
        self.editor = Some(shell);
        Ok(())
    }
    fn close_editor(&mut self) {
        if self.editor.is_some() {
            dispatch(self.effect, EFF_EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            *self.data.window.lock().unwrap() = None;
            self.editor = None;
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
        let started = {
            let mut d = self.dsp.lock().unwrap();
            d.effect = None;
            d.started
        };
        let e = self.effect;
        if started {
            dispatch(e, EFF_STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        }
        dispatch(e, EFF_MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
        dispatch(e, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
        if let Ok(mut r) = registry().lock() {
            r.retain(|(p, _)| *p != e as usize);
        }
    }
}

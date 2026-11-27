//! VST3 hosting: modules, probing, instances (component, controller, buses, state, process) and
//! the editor view.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper, Interface};

use crate::host::{Changes, Edits, Frame, Handler, HostApp, MemStream, from_cstr};
use crate::shell::{self, Shell};
use crate::{PluginInfo, Poll};

const AUDIO_EFFECT_CLASS: &str = "Audio Module Class";

/// The DLL inside a bundle (`X.vst3/Contents/x86_64-win/X.vst3`), or the file itself.
pub fn dll_path(bundle: &Path) -> PathBuf {
    if bundle.is_dir() {
        let name = bundle.file_name().unwrap_or_default();
        let p = bundle.join("Contents").join("x86_64-win").join(name);
        if p.exists() {
            return p;
        }
    }
    bundle.to_path_buf()
}

pub fn cid_hex(c: &TUID) -> String {
    c.iter().map(|b| format!("{:02X}", *b as u8)).collect()
}

pub fn cid_from_hex(s: &str) -> Option<TUID> {
    if s.len() != 32 {
        return None;
    }
    let mut t: TUID = [0; 16];
    for (k, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * k..2 * k + 2], 16).ok()? as std::ffi::c_char;
    }
    Some(t)
}

// ---------- modules ----------

pub struct Module {
    #[allow(dead_code)]
    hmod: isize,
    factory: ComPtr<IPluginFactory>,
    pub path: PathBuf,
}

// SAFETY: modules are created and used on the UI thread; the cache only hands out shared
// references, and factories are thread-agnostic COM objects per the VST3 SDK.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

fn modules() -> &'static Mutex<Vec<Arc<Module>>> {
    static M: OnceLock<Mutex<Vec<Arc<Module>>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Loads (once) and returns the module of a bundle. Modules stay loaded for the process lifetime:
/// several plugins do not support being unloaded and reloaded.
pub fn load_module(bundle: &Path) -> Result<Arc<Module>, String> {
    let mut list = modules().lock().unwrap();
    if let Some(m) = list.iter().find(|m| m.path == bundle) {
        return Ok(m.clone());
    }
    let dll = dll_path(bundle);
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let w: Vec<u16> = dll.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let h = unsafe { LoadLibraryW(w.as_ptr()) };
    if h.is_null() {
        return Err(format!("cannot load {}", dll.display()));
    }
    unsafe {
        if let Some(init) = GetProcAddress(h, c"InitDll".as_ptr() as _) {
            let init: extern "system" fn() -> bool = std::mem::transmute(init);
            init();
        }
        let Some(gpf) = GetProcAddress(h, c"GetPluginFactory".as_ptr() as _) else { return Err("no GetPluginFactory export".into()) };
        let gpf: extern "system" fn() -> *mut IPluginFactory = std::mem::transmute(gpf);
        let factory = ComPtr::from_raw(gpf()).ok_or("GetPluginFactory returned nothing")?;
        let m = Arc::new(Module { hmod: h as isize, factory, path: bundle.to_path_buf() });
        list.push(m.clone());
        Ok(m)
    }
}

impl Module {
    /// Audio effect classes: (cid, name, vendor, sub-categories).
    pub fn classes(&self) -> Vec<(TUID, String, String, String)> {
        let mut out = Vec::new();
        unsafe {
            let f2 = self.factory.cast::<IPluginFactory2>();
            let mut finfo: PFactoryInfo = std::mem::zeroed();
            let fvendor = if self.factory.getFactoryInfo(&mut finfo) == kResultOk { from_cstr(&finfo.vendor) } else { String::new() };
            for i in 0..self.factory.countClasses() {
                let mut ci: PClassInfo = std::mem::zeroed();
                if self.factory.getClassInfo(i, &mut ci) != kResultOk || from_cstr(&ci.category) != AUDIO_EFFECT_CLASS {
                    continue;
                }
                let (mut vendor, mut sub) = (fvendor.clone(), String::new());
                if let Some(f2) = &f2 {
                    let mut c2: PClassInfo2 = std::mem::zeroed();
                    if f2.getClassInfo2(i, &mut c2) == kResultOk {
                        let v = from_cstr(&c2.vendor);
                        if !v.is_empty() {
                            vendor = v;
                        }
                        sub = from_cstr(&c2.subCategories);
                    }
                }
                out.push((ci.cid, from_cstr(&ci.name), vendor, sub));
            }
        }
        out
    }

    fn create<I: Interface>(&self, cid: &TUID) -> Option<ComPtr<I>> {
        let mut obj = std::ptr::null_mut();
        let r = unsafe { self.factory.createInstance(cid.as_ptr(), I::IID.as_ptr() as FIDString, &mut obj) };
        if r != kResultOk {
            return None;
        }
        unsafe { ComPtr::from_raw(obj as *mut I) }
    }
}

/// Main / auxiliary audio bus layout of a component: (main inputs, aux inputs, main outputs).
fn bus_channels(c: &ComPtr<IComponent>) -> (usize, usize, usize) {
    let (mut mi, mut ai, mut mo) = (0, 0, 0);
    unsafe {
        for (dir, out) in [(BusDirections_::kInput, false), (BusDirections_::kOutput, true)] {
            let n = c.getBusCount(MediaTypes_::kAudio as i32, dir as i32);
            for b in 0..n {
                let mut bi: BusInfo = std::mem::zeroed();
                if c.getBusInfo(MediaTypes_::kAudio as i32, dir as i32, b, &mut bi) != kResultOk {
                    continue;
                }
                let ch = bi.channelCount.max(0) as usize;
                match (out, bi.busType as u32 == BusTypes_::kMain as u32) {
                    (false, true) if mi == 0 => mi = ch,
                    (false, false) if ai == 0 => ai = ch,
                    (true, true) if mo == 0 => mo = ch,
                    _ => {}
                }
            }
        }
    }
    (mi, ai, mo)
}

fn host_context() -> ComWrapper<HostApp> {
    ComWrapper::new(HostApp)
}

fn unknown<I: Interface>(p: &ComPtr<I>) -> *mut FUnknown {
    p.as_ptr() as *mut FUnknown
}

/// Lists the audio effect classes of a bundle with their bus layout (loads the module and
/// instantiates each class; run it in a child process).
pub fn probe(bundle: &Path) -> Result<Vec<PluginInfo>, String> {
    let m = load_module(bundle)?;
    let host = host_context();
    let hp = host.to_com_ptr::<IHostApplication>().unwrap();
    let mut out = Vec::new();
    for (cid, name, vendor, category) in m.classes() {
        let (mut i, mut s, mut o) = (2, 0, 2);
        if let Some(c) = m.create::<IComponent>(&cid) {
            unsafe {
                if c.initialize(unknown(&hp)) == kResultOk {
                    (i, s, o) = bus_channels(&c);
                    c.terminate();
                }
            }
        }
        out.push(PluginInfo { format: crate::Format::Vst3, path: bundle.to_string_lossy().into_owned(), cid: cid_hex(&cid), name, vendor, category, inputs: i, sidechain: s, outputs: o });
    }
    Ok(out)
}

// ---------- instances ----------

/// Audio-thread side of a plugin.
pub struct PluginDsp {
    processor: Option<ComPtr<IAudioProcessor>>,
    changes: ComWrapper<Changes>,
    edits: Arc<Edits>,
    /// Channels per bus as arranged (inputs, outputs) and which bus carries main / sidechain.
    #[allow(dead_code)]
    in_bus: Vec<usize>,
    #[allow(dead_code)]
    out_bus: Vec<usize>,
    main_in: Option<usize>,
    side_in: Option<usize>,
    main_out: Option<usize>,
    ins: usize,
    sides: usize,
    outs: usize,
    max_frames: usize,
    ptr_in: Vec<Vec<*mut f32>>,
    ptr_out: Vec<Vec<*mut f32>>,
    bus_in: Vec<AudioBusBuffers>,
    bus_out: Vec<AudioBusBuffers>,
    scratch: Vec<f32>,
    ctx: ProcessContext,
    /// Process calls that returned an error (the node shows "Crashed" and passes through).
    pub errors: u64,
}

// SAFETY: the processor is only called from the thread holding the DSP mutex; VST3 allows
// `process` on a different thread than the one that created the component.
unsafe impl Send for PluginDsp {}

impl nm_engine::graph::NodeDsp for PluginDsp {
    fn process(&mut self, ins: &[&[f32]], outs: &mut [&mut [f32]], frames: usize) -> bool {
        let Some(proc_) = &self.processor else { return false };
        if frames > self.max_frames {
            return false;
        }
        // Inactive / unused bus channels read silence and write into scratch.
        let (scratch, mf) = (self.scratch.as_mut_ptr(), self.max_frames);
        let mut sc = 0usize;
        for (b, ptrs) in self.ptr_in.iter_mut().enumerate() {
            for (k, p) in ptrs.iter_mut().enumerate() {
                let src = if Some(b) == self.main_in {
                    ins.get(k.min(self.ins.saturating_sub(1))).filter(|_| self.ins > 0)
                } else if Some(b) == self.side_in {
                    ins.get(self.ins + k.min(self.sides.saturating_sub(1))).filter(|_| self.sides > 0)
                } else {
                    None
                };
                *p = match src {
                    Some(s) => s.as_ptr() as *mut f32,
                    None => {
                        sc += 1;
                        unsafe { scratch.add((sc - 1) * mf) }
                    }
                };
            }
        }
        let zero_upto = sc;
        for (b, ptrs) in self.ptr_out.iter_mut().enumerate() {
            for (k, p) in ptrs.iter_mut().enumerate() {
                *p = if Some(b) == self.main_out && k < outs.len() {
                    outs[k].as_mut_ptr()
                } else {
                    sc += 1;
                    unsafe { scratch.add((sc - 1) * mf) }
                };
            }
        }
        if zero_upto > 0 {
            self.scratch[..zero_upto * self.max_frames].fill(0.0);
        }
        for (b, bb) in self.bus_in.iter_mut().enumerate() {
            bb.__field0.channelBuffers32 = self.ptr_in[b].as_mut_ptr();
            bb.silenceFlags = 0;
        }
        for (b, bb) in self.bus_out.iter_mut().enumerate() {
            bb.__field0.channelBuffers32 = self.ptr_out[b].as_mut_ptr();
            bb.silenceFlags = 0;
        }
        self.changes.clear();
        if let Ok(mut q) = self.edits.queue.try_lock() {
            for &(id, v) in q.iter() {
                self.changes.push(id, v);
            }
            q.clear();
        }
        let changes = self.changes.as_com_ref::<IParameterChanges>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut());
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: frames as i32,
            numInputs: self.bus_in.len() as i32,
            numOutputs: self.bus_out.len() as i32,
            inputs: if self.bus_in.is_empty() { std::ptr::null_mut() } else { self.bus_in.as_mut_ptr() },
            outputs: if self.bus_out.is_empty() { std::ptr::null_mut() } else { self.bus_out.as_mut_ptr() },
            inputParameterChanges: changes,
            outputParameterChanges: std::ptr::null_mut(),
            inputEvents: std::ptr::null_mut(),
            outputEvents: std::ptr::null_mut(),
            processContext: &mut self.ctx,
        };
        let r = unsafe { proc_.process(&mut data) };
        self.ctx.projectTimeSamples += frames as i64;
        self.ctx.continousTimeSamples += frames as i64;
        // Plugin with fewer outputs than the node: copy the last channel.
        if self.outs > 0 && outs.len() > self.outs {
            let (a, b) = outs.split_at_mut(self.outs);
            for o in b {
                o.copy_from_slice(a[self.outs - 1]);
            }
        }
        if r != kResultOk {
            self.errors += 1;
        }
        r == kResultOk
    }
}

pub struct Plugin {
    pub info: PluginInfo,
    #[allow(dead_code)]
    module: Arc<Module>,
    _host: ComWrapper<HostApp>,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    separate: bool,
    _handler: Option<ComWrapper<Handler>>,
    pub edits: Arc<Edits>,
    pub dsp: Arc<Mutex<PluginDsp>>,
    pub latency: u32,
    pub sample_rate: u32,
    pub frames: usize,
    pub editor: Option<Editor>,
}

fn speaker(ch: usize) -> SpeakerArrangement {
    match ch {
        0 => 0,
        1 => 0x80000, // kMono
        _ => 3,       // kStereo
    }
}

fn arr_channels(a: SpeakerArrangement) -> usize {
    a.count_ones() as usize
}

impl Plugin {
    /// Instantiates `info` for `sample_rate` / `frames` and restores the saved state, if any.
    pub fn new(info: &PluginInfo, sample_rate: u32, frames: usize, component_state: &[u8], controller_state: &[u8]) -> Result<Plugin, String> {
        let module = load_module(Path::new(&info.path))?;
        let cid = cid_from_hex(&info.cid).ok_or("bad class id")?;
        let host = host_context();
        let hp = host.to_com_ptr::<IHostApplication>().unwrap();
        unsafe {
            let component = module.create::<IComponent>(&cid).ok_or("cannot create the plugin component")?;
            if component.initialize(unknown(&hp)) != kResultOk {
                return Err("plugin component failed to initialize".into());
            }
            let processor = component.cast::<IAudioProcessor>().ok_or("not an audio processor")?;
            let (controller, separate) = match component.cast::<IEditController>() {
                Some(c) => (Some(c), false),
                None => {
                    let mut ccid: TUID = [0; 16];
                    if component.getControllerClassId(&mut ccid) == kResultOk {
                        match module.create::<IEditController>(&ccid) {
                            Some(c) if c.initialize(unknown(&hp)) == kResultOk => (Some(c), true),
                            _ => (None, false),
                        }
                    } else {
                        (None, false)
                    }
                }
            };
            if let (true, Some(ctrl)) = (separate, &controller) {
                if let (Some(a), Some(b)) = (component.cast::<IConnectionPoint>(), ctrl.cast::<IConnectionPoint>()) {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                }
            }
            let edits = Arc::new(Edits::default());
            let handler = controller.as_ref().map(|c| {
                let h = ComWrapper::new(Handler { edits: edits.clone() });
                c.setComponentHandler(h.as_com_ref::<IComponentHandler>().unwrap().as_ptr());
                h
            });

            // Buses: main in / first aux in / main out active, arranged mono or stereo.
            let kaudio = MediaTypes_::kAudio as i32;
            let (kin, kout) = (BusDirections_::kInput as i32, BusDirections_::kOutput as i32);
            let (nin, nout) = (component.getBusCount(kaudio, kin).max(0) as usize, component.getBusCount(kaudio, kout).max(0) as usize);
            let (mut main_in, mut side_in, mut main_out) = (None, None, None);
            let mut want_in = vec![0usize; nin];
            let mut want_out = vec![0usize; nout];
            for b in 0..nin {
                let mut bi: BusInfo = std::mem::zeroed();
                if component.getBusInfo(kaudio, kin, b as i32, &mut bi) != kResultOk {
                    continue;
                }
                let main = bi.busType as u32 == BusTypes_::kMain as u32;
                if main && main_in.is_none() {
                    main_in = Some(b);
                    want_in[b] = (bi.channelCount.max(1) as usize).min(2);
                } else if !main && side_in.is_none() {
                    side_in = Some(b);
                    want_in[b] = (bi.channelCount.max(1) as usize).min(2);
                } else {
                    want_in[b] = bi.channelCount.max(0) as usize;
                }
                component.activateBus(kaudio, kin, b as i32, (Some(b) == main_in || Some(b) == side_in) as TBool);
            }
            for b in 0..nout {
                let mut bi: BusInfo = std::mem::zeroed();
                if component.getBusInfo(kaudio, kout, b as i32, &mut bi) != kResultOk {
                    continue;
                }
                if bi.busType as u32 == BusTypes_::kMain as u32 && main_out.is_none() {
                    main_out = Some(b);
                    want_out[b] = (bi.channelCount.max(1) as usize).min(2);
                } else {
                    want_out[b] = bi.channelCount.max(0) as usize;
                }
                component.activateBus(kaudio, kout, b as i32, (Some(b) == main_out) as TBool);
            }
            let mut ain: Vec<SpeakerArrangement> = want_in.iter().map(|&c| speaker(c)).collect();
            let mut aout: Vec<SpeakerArrangement> = want_out.iter().map(|&c| speaker(c)).collect();
            if processor.setBusArrangements(ain.as_mut_ptr(), nin as i32, aout.as_mut_ptr(), nout as i32) != kResultOk {
                for (b, a) in ain.iter_mut().enumerate() {
                    processor.getBusArrangement(kin, b as i32, a);
                }
                for (b, a) in aout.iter_mut().enumerate() {
                    processor.getBusArrangement(kout, b as i32, a);
                }
            } else {
                // Read back what the plugin accepted.
                for (b, a) in ain.iter_mut().enumerate() {
                    let mut x = *a;
                    if processor.getBusArrangement(kin, b as i32, &mut x) == kResultOk {
                        *a = x;
                    }
                }
                for (b, a) in aout.iter_mut().enumerate() {
                    let mut x = *a;
                    if processor.getBusArrangement(kout, b as i32, &mut x) == kResultOk {
                        *a = x;
                    }
                }
            }
            let in_bus: Vec<usize> = ain.iter().map(|&a| arr_channels(a)).collect();
            let out_bus: Vec<usize> = aout.iter().map(|&a| arr_channels(a)).collect();

            // State.
            if !component_state.is_empty() {
                let s = ComWrapper::new(MemStream::from(component_state.to_vec()));
                component.setState(s.as_com_ref::<IBStream>().unwrap().as_ptr());
                if let Some(c) = &controller {
                    let s2 = ComWrapper::new(MemStream::from(component_state.to_vec()));
                    c.setComponentState(s2.as_com_ref::<IBStream>().unwrap().as_ptr());
                }
            } else if let (true, Some(c)) = (separate, &controller) {
                let s = ComWrapper::new(MemStream::default());
                if component.getState(s.as_com_ref::<IBStream>().unwrap().as_ptr()) == kResultOk {
                    let data = s.data.borrow().clone();
                    let s2 = ComWrapper::new(MemStream::from(data));
                    c.setComponentState(s2.as_com_ref::<IBStream>().unwrap().as_ptr());
                }
            }
            if let (false, Some(c)) = (controller_state.is_empty(), &controller) {
                let s = ComWrapper::new(MemStream::from(controller_state.to_vec()));
                c.setState(s.as_com_ref::<IBStream>().unwrap().as_ptr());
            }

            let mut setup = ProcessSetup { processMode: ProcessModes_::kRealtime as i32, symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32, maxSamplesPerBlock: frames as i32, sampleRate: sample_rate as f64 };
            if processor.setupProcessing(&mut setup) != kResultOk {
                component.terminate();
                return Err("plugin refused the processing setup".into());
            }
            component.setActive(1);
            processor.setProcessing(1);
            let latency = processor.getLatencySamples();

            let scratch_ch: usize = in_bus.iter().sum::<usize>() + out_bus.iter().sum::<usize>();
            let mut ctx: ProcessContext = std::mem::zeroed();
            ctx.state = (ProcessContext_::StatesAndFlags_::kPlaying | ProcessContext_::StatesAndFlags_::kTempoValid | ProcessContext_::StatesAndFlags_::kTimeSigValid) as u32;
            ctx.sampleRate = sample_rate as f64;
            ctx.tempo = 120.0;
            ctx.timeSigNumerator = 4;
            ctx.timeSigDenominator = 4;
            let mk_bus = |n: usize| AudioBusBuffers { numChannels: n as i32, silenceFlags: 0, __field0: AudioBusBuffers__type0 { channelBuffers32: std::ptr::null_mut() } };
            let dsp = PluginDsp {
                processor: Some(processor.clone()),
                changes: ComWrapper::new(Changes::new()),
                edits: edits.clone(),
                ptr_in: in_bus.iter().map(|&n| vec![std::ptr::null_mut(); n]).collect(),
                ptr_out: out_bus.iter().map(|&n| vec![std::ptr::null_mut(); n]).collect(),
                bus_in: in_bus.iter().map(|&n| mk_bus(n)).collect(),
                bus_out: out_bus.iter().map(|&n| mk_bus(n)).collect(),
                ins: main_in.map(|b| in_bus[b]).unwrap_or(0),
                sides: side_in.map(|b| in_bus[b]).unwrap_or(0),
                outs: main_out.map(|b| out_bus[b]).unwrap_or(0),
                in_bus,
                out_bus,
                main_in,
                side_in,
                main_out,
                max_frames: frames,
                scratch: vec![0.0; scratch_ch.max(1) * frames],
                ctx,
                errors: 0,
            };
            let mut info = info.clone();
            info.inputs = dsp.ins;
            info.sidechain = dsp.sides;
            info.outputs = dsp.outs;
            Ok(Plugin {
                info,
                module,
                _host: host,
                component,
                processor,
                controller,
                separate,
                _handler: handler,
                edits,
                dsp: Arc::new(Mutex::new(dsp)),
                latency,
                sample_rate,
                frames,
                editor: None,
            })
        }
    }

    /// Saved state: (component stream, controller stream).
    pub fn state(&self) -> (Vec<u8>, Vec<u8>) {
        unsafe {
            let s = ComWrapper::new(MemStream::default());
            let comp = if self.component.getState(s.as_com_ref::<IBStream>().unwrap().as_ptr()) == kResultOk { s.data.borrow().clone() } else { Vec::new() };
            let ctrl = match (&self.controller, self.separate) {
                (Some(c), true) => {
                    let s = ComWrapper::new(MemStream::default());
                    if c.getState(s.as_com_ref::<IBStream>().unwrap().as_ptr()) == kResultOk { s.data.borrow().clone() } else { Vec::new() }
                }
                _ => Vec::new(),
            };
            (comp, ctrl)
        }
    }

    /// Re-reads the latency after the plugin reported a change; true when it changed.
    pub fn poll_latency(&mut self) -> bool {
        if self.edits.latency_changed.swap(false, Ordering::Relaxed) {
            let l = unsafe { self.processor.getLatencySamples() };
            if l != self.latency {
                self.latency = l;
                return true;
            }
        }
        false
    }

    /// Parameter edits happened since the last call (the state should be saved).
    pub fn take_dirty(&self) -> bool {
        self.edits.dirty.swap(false, Ordering::Relaxed)
    }

    pub fn errors(&self) -> u64 {
        self.dsp.lock().map(|d| d.errors).unwrap_or(0)
    }

    pub fn has_editor(&self) -> bool {
        self.controller.is_some()
    }

    /// Opens the plugin's editor in a floating window owned by `owner` (HWND).
    pub fn open_editor(&mut self, owner: isize, title: &str, bypass: bool) -> Result<(), String> {
        if let Some(e) = &self.editor {
            e.shell.show();
            return Ok(());
        }
        let c = self.controller.as_ref().ok_or("this plugin has no editor")?;
        let view = unsafe { c.createView(c"editor".as_ptr()) };
        let view = unsafe { ComPtr::from_raw(view) }.ok_or("this plugin has no editor")?;
        self.editor = Some(Editor::open(view, owner, title, bypass)?);
        Ok(())
    }

    pub fn close_editor(&mut self) {
        self.editor = None;
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.editor = None;
        // Disconnect the audio-thread side first (waits for a running process call).
        if let Ok(mut d) = self.dsp.lock() {
            d.processor = None;
        }
        unsafe {
            self.processor.setProcessing(0);
            self.component.setActive(0);
            if let Some(c) = &self.controller {
                c.setComponentHandler(std::ptr::null_mut());
                if self.separate {
                    if let (Some(a), Some(b)) = (self.component.cast::<IConnectionPoint>(), c.cast::<IConnectionPoint>()) {
                        a.disconnect(b.as_ptr());
                        b.disconnect(a.as_ptr());
                    }
                    c.terminate();
                }
            }
            self.component.terminate();
        }
    }
}


// ---------- editor ----------

pub struct Editor {
    // Dropped before the view (the window goes first, then the view's last reference).
    pub shell: Shell,
    view: ComPtr<IPlugView>,
    _frame: ComWrapper<Frame>,
}

impl Editor {
    pub fn open(view: ComPtr<IPlugView>, owner: isize, title: &str, bypass: bool) -> Result<Editor, String> {
        unsafe {
            if view.isPlatformTypeSupported(kPlatformTypeHWND) != kResultTrue {
                return Err("the editor does not support Windows (HWND) views".into());
            }
            let mut r = ViewRect { left: 0, top: 0, right: 400, bottom: 300 };
            view.getSize(&mut r);
            let resizable = view.canResize() == kResultTrue;
            let shell = Shell::open(owner, title, bypass, r.right - r.left, r.bottom - r.top, resizable)?;
            let (top, ch) = (shell.top(), shell.child());
            let frame = ComWrapper::new(Frame { on_resize: Box::new(move |w, h| shell::resize(top, ch, w, h)) });
            view.setFrame(frame.as_com_ref::<IPlugFrame>().unwrap().as_ptr());
            let vp = view.as_ptr() as usize;
            shell.on_user_resize(Box::new(move |w, h| {
                let v = vp as *mut IPlugView;
                let vt = &*(*v).vtbl;
                if (vt.canResize)(v) == kResultTrue {
                    let mut r = ViewRect { left: 0, top: 0, right: w, bottom: h };
                    (vt.checkSizeConstraint)(v, &mut r);
                    (vt.onSize)(v, &mut r);
                }
            }));
            if view.attached(ch as *mut std::ffi::c_void, kPlatformTypeHWND) != kResultOk {
                view.setFrame(std::ptr::null_mut());
                return Err("the editor failed to open".into());
            }
            shell.reveal();
            Ok(Editor { shell, view, _frame: frame })
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            self.view.removed();
            self.view.setFrame(std::ptr::null_mut());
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
        let mut p = Poll { latency_changed: self.poll_latency(), dirty: self.take_dirty(), ..Default::default() };
        if let Some(e) = &self.editor {
            p.editor_closed = e.shell.take_closed();
            p.bypass_clicked = e.shell.take_bypass_click();
        }
        if p.editor_closed {
            self.editor = None;
        }
        p
    }
    fn state(&self) -> (Vec<u8>, Vec<u8>) {
        Plugin::state(self)
    }
    fn errors(&self) -> u64 {
        Plugin::errors(self)
    }
    fn has_editor(&self) -> bool {
        Plugin::has_editor(self)
    }
    fn editor_open(&self) -> bool {
        self.editor.is_some()
    }
    fn open_editor(&mut self, owner: isize, title: &str, bypass: bool) -> Result<(), String> {
        Plugin::open_editor(self, owner, title, bypass)
    }
    fn close_editor(&mut self) {
        Plugin::close_editor(self)
    }
    fn set_editor_bypass(&self, on: bool) {
        if let Some(e) = &self.editor {
            e.shell.set_bypass(on);
        }
    }
}

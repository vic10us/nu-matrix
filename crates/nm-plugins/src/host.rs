//! Host-side COM objects: host application context (with message / attribute list factory),
//! component handler (parameter edits from the editor), plug frame (editor resizes), a memory
//! stream for plugin state, and preallocated parameter-change lists for the audio thread.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

pub fn copy_wstr(src: &str, dst: &mut [TChar]) {
    let mut n = 0;
    for (s, d) in src.encode_utf16().zip(dst.iter_mut()) {
        *d = s as TChar;
        n += 1;
    }
    if let Some(z) = dst.get_mut(n.min(dst.len() - 1)) {
        *z = 0;
    }
}

pub fn from_cstr(s: &[char8]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..n].iter().map(|&c| c as u8).collect::<Vec<_>>()).into_owned()
}

fn iid_eq(a: *const TUID, iid: &[u8; 16]) -> bool {
    !a.is_null() && unsafe { std::slice::from_raw_parts(a as *const u8, 16) } == iid
}

// ---------- host application ----------

pub struct HostApp;

impl Class for HostApp {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        unsafe { copy_wstr("nu-matrix", &mut *name) };
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        unsafe {
            *obj = std::ptr::null_mut();
            if iid_eq(cid as _, &IMessage::IID) || iid_eq(iid as _, &IMessage::IID) {
                let m = ComWrapper::new(Message { id: RefCell::new(Vec::new()), attrs: ComWrapper::new(Attributes::default()) });
                *obj = m.to_com_ptr::<IMessage>().unwrap().into_raw() as *mut c_void;
                return kResultOk;
            }
            if iid_eq(cid as _, &IAttributeList::IID) || iid_eq(iid as _, &IAttributeList::IID) {
                let a = ComWrapper::new(Attributes::default());
                *obj = a.to_com_ptr::<IAttributeList>().unwrap().into_raw() as *mut c_void;
                return kResultOk;
            }
        }
        kResultFalse
    }
}

pub struct Message {
    id: RefCell<Vec<u8>>,
    attrs: ComWrapper<Attributes>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        let id = self.id.borrow();
        if id.is_empty() { c"".as_ptr() } else { id.as_ptr() as FIDString }
    }
    unsafe fn setMessageID(&self, id: FIDString) {
        let mut v = if id.is_null() { Vec::new() } else { unsafe { CStr::from_ptr(id) }.to_bytes().to_vec() };
        v.push(0);
        *self.id.borrow_mut() = v;
    }
    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        // Borrowed pointer (no reference added), as the SDK's HostMessage does.
        self.attrs.as_com_ref::<IAttributeList>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
}

#[derive(Clone)]
enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<TChar>),
    Bin(Vec<u8>),
}

#[derive(Default)]
pub struct Attributes {
    map: RefCell<HashMap<Vec<u8>, Attr>>,
}

impl Class for Attributes {
    type Interfaces = (IAttributeList,);
}

fn key(id: *const char8) -> Vec<u8> {
    if id.is_null() { Vec::new() } else { unsafe { CStr::from_ptr(id) }.to_bytes().to_vec() }
}

impl IAttributeListTrait for Attributes {
    unsafe fn setInt(&self, id: IAttrID, value: int64) -> tresult {
        self.map.borrow_mut().insert(key(id), Attr::Int(value));
        kResultOk
    }
    unsafe fn getInt(&self, id: IAttrID, value: *mut int64) -> tresult {
        match self.map.borrow().get(&key(id)) {
            Some(Attr::Int(v)) => {
                unsafe { *value = *v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setFloat(&self, id: IAttrID, value: f64) -> tresult {
        self.map.borrow_mut().insert(key(id), Attr::Float(value));
        kResultOk
    }
    unsafe fn getFloat(&self, id: IAttrID, value: *mut f64) -> tresult {
        match self.map.borrow().get(&key(id)) {
            Some(Attr::Float(v)) => {
                unsafe { *value = *v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setString(&self, id: IAttrID, string: *const TChar) -> tresult {
        let mut v = Vec::new();
        if !string.is_null() {
            let mut p = string;
            unsafe {
                while *p != 0 {
                    v.push(*p);
                    p = p.add(1);
                }
            }
        }
        v.push(0);
        self.map.borrow_mut().insert(key(id), Attr::Str(v));
        kResultOk
    }
    unsafe fn getString(&self, id: IAttrID, string: *mut TChar, size_in_bytes: uint32) -> tresult {
        match self.map.borrow().get(&key(id)) {
            Some(Attr::Str(v)) => {
                let n = (size_in_bytes as usize / 2).min(v.len());
                if n == 0 {
                    return kResultFalse;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(v.as_ptr(), string, n);
                    *string.add(n - 1) = 0;
                }
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setBinary(&self, id: IAttrID, data: *const c_void, size_in_bytes: uint32) -> tresult {
        let v = if data.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize) }.to_vec() };
        self.map.borrow_mut().insert(key(id), Attr::Bin(v));
        kResultOk
    }
    unsafe fn getBinary(&self, id: IAttrID, data: *mut *const c_void, size_in_bytes: *mut uint32) -> tresult {
        // The returned pointer stays valid while the attribute exists (the map entry is not moved
        // until the key is set again).
        let map = self.map.borrow();
        match map.get(&key(id)) {
            Some(Attr::Bin(v)) => {
                unsafe {
                    *data = v.as_ptr() as *const c_void;
                    *size_in_bytes = v.len() as uint32;
                }
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

// ---------- component handler ----------

/// Parameter edits made in the plugin's editor, for the audio thread.
#[derive(Default)]
pub struct Edits {
    pub queue: Mutex<Vec<(ParamID, ParamValue)>>,
    pub latency_changed: AtomicBool,
    pub dirty: AtomicBool,
}

pub struct Handler {
    pub edits: Arc<Edits>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        if let Ok(mut q) = self.edits.queue.lock() {
            if let Some(e) = q.iter_mut().find(|e| e.0 == id) {
                e.1 = value;
            } else if q.len() < 256 {
                q.push((id, value));
            }
        }
        self.edits.dirty.store(true, Ordering::Relaxed);
        kResultOk
    }
    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        if flags & RestartFlags_::kLatencyChanged as int32 != 0 {
            self.edits.latency_changed.store(true, Ordering::Relaxed);
        }
        self.edits.dirty.store(true, Ordering::Relaxed);
        kResultOk
    }
}

// ---------- plug frame ----------

/// Resize requests from the editor view (handled by the editor window on the UI thread).
pub struct Frame {
    pub on_resize: Box<dyn Fn(i32, i32)>,
}

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        if new_size.is_null() {
            return kInvalidArgument;
        }
        let r = unsafe { *new_size };
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        (self.on_resize)(w, h);
        if let Some(v) = unsafe { ComPtr::<IPlugView>::from_raw(view) } {
            let mut rr = r;
            unsafe { v.onSize(&mut rr) };
            std::mem::forget(v); // borrowed
        }
        kResultTrue
    }
}

// ---------- memory stream ----------

#[derive(Default)]
pub struct MemStream {
    pub data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl MemStream {
    pub fn from(data: Vec<u8>) -> Self {
        Self { data: RefCell::new(data), pos: Cell::new(0) }
    }
}

impl Class for MemStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: int32, num_bytes_read: *mut int32) -> tresult {
        let d = self.data.borrow();
        let p = self.pos.get().min(d.len());
        let n = (num_bytes.max(0) as usize).min(d.len() - p);
        unsafe {
            std::ptr::copy_nonoverlapping(d.as_ptr().add(p), buffer as *mut u8, n);
            if !num_bytes_read.is_null() {
                *num_bytes_read = n as int32;
            }
        }
        self.pos.set(p + n);
        kResultOk
    }
    unsafe fn write(&self, buffer: *mut c_void, num_bytes: int32, num_bytes_written: *mut int32) -> tresult {
        let n = num_bytes.max(0) as usize;
        let mut d = self.data.borrow_mut();
        let p = self.pos.get();
        if d.len() < p + n {
            d.resize(p + n, 0);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(buffer as *const u8, d.as_mut_ptr().add(p), n);
            if !num_bytes_written.is_null() {
                *num_bytes_written = n as int32;
            }
        }
        self.pos.set(p + n);
        kResultOk
    }
    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let base = match mode as u32 {
            0 => 0,
            1 => self.pos.get() as i64,
            _ => len,
        };
        let p = (base + pos).max(0);
        self.pos.set(p as usize);
        if !result.is_null() {
            unsafe { *result = p };
        }
        kResultOk
    }
    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if !pos.is_null() {
            unsafe { *pos = self.pos.get() as int64 };
        }
        kResultOk
    }
}

// ---------- parameter changes (audio thread, preallocated) ----------

pub const MAX_QUEUES: usize = 64;

pub struct Queue {
    id: Cell<ParamID>,
    value: Cell<ParamValue>,
    used: Cell<bool>,
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }
    unsafe fn getPointCount(&self) -> int32 {
        self.used.get() as int32
    }
    unsafe fn getPoint(&self, index: int32, sample_offset: *mut int32, value: *mut ParamValue) -> tresult {
        if index != 0 || !self.used.get() {
            return kResultFalse;
        }
        unsafe {
            *sample_offset = 0;
            *value = self.value.get();
        }
        kResultOk
    }
    unsafe fn addPoint(&self, _sample_offset: int32, value: ParamValue, index: *mut int32) -> tresult {
        self.value.set(value);
        self.used.set(true);
        if !index.is_null() {
            unsafe { *index = 0 };
        }
        kResultOk
    }
}

/// One point per parameter per block (the latest editor value).
pub struct Changes {
    queues: Vec<ComWrapper<Queue>>,
    count: Cell<usize>,
    _pin: UnsafeCell<()>,
}

impl Changes {
    pub fn new() -> Self {
        Self { queues: (0..MAX_QUEUES).map(|_| ComWrapper::new(Queue { id: Cell::new(0), value: Cell::new(0.0), used: Cell::new(false) })).collect(), count: Cell::new(0), _pin: UnsafeCell::new(()) }
    }
    pub fn clear(&self) {
        self.count.set(0);
    }
    pub fn push(&self, id: ParamID, value: ParamValue) {
        let n = self.count.get();
        if n < MAX_QUEUES {
            let q = &self.queues[n];
            q.id.set(id);
            q.value.set(value);
            q.used.set(true);
            self.count.set(n + 1);
        }
    }
}

impl Default for Changes {
    fn default() -> Self {
        Self::new()
    }
}

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.count.get() as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        if index < 0 || index as usize >= self.count.get() {
            return std::ptr::null_mut();
        }
        self.queues[index as usize].as_com_ref::<IParamValueQueue>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
    unsafe fn addParameterData(&self, id: *const ParamID, index: *mut int32) -> *mut IParamValueQueue {
        let id = unsafe { *id };
        let n = self.count.get();
        let k = (0..n).find(|&k| self.queues[k].id.get() == id).unwrap_or_else(|| {
            if n < MAX_QUEUES {
                self.queues[n].id.set(id);
                self.queues[n].used.set(false);
                self.count.set(n + 1);
            }
            n
        });
        if k >= MAX_QUEUES {
            return std::ptr::null_mut();
        }
        if !index.is_null() {
            unsafe { *index = k as int32 };
        }
        self.queues[k].as_com_ref::<IParamValueQueue>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
}

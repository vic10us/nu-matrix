//! Host side: load an ASIO driver DLL by path and CLSID (no registry), call `IASIO` methods.

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::*;

type DllGetClassObject = unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> i32;

pub struct Driver {
    module: HMODULE,
    this: This,
}

// The driver object is used from the thread that created it, per ASIO conventions; the wrapper
// only moves between threads in tests.
unsafe impl Send for Driver {}

fn vtbl(this: This) -> &'static IasioVtbl {
    // SAFETY: a COM object's first field is its vtable pointer.
    unsafe { &**(this as *const *const IasioVtbl) }
}

impl Driver {
    /// Loads `dll`, obtains the class factory for `clsid` and creates the driver object
    /// (ASIO hosts pass the CLSID as the interface id).
    pub fn load(dll: &Path, clsid: Guid) -> Result<Self, String> {
        let wide: Vec<u16> = dll.as_os_str().encode_wide_nul();
        // SAFETY: plain Win32/COM calls; every pointer is checked before use.
        unsafe {
            let module = LoadLibraryW(wide.as_ptr());
            if module.is_null() {
                return Err(format!("LoadLibrary failed for {}", dll.display()));
            }
            let Some(proc_) = GetProcAddress(module, c"DllGetClassObject".as_ptr() as _) else {
                FreeLibrary(module);
                return Err("DllGetClassObject not exported".into());
            };
            let get: DllGetClassObject = std::mem::transmute(proc_);
            let mut factory: *mut c_void = std::ptr::null_mut();
            let hr = get(&clsid, &IID_ICLASSFACTORY, &mut factory);
            if hr != 0 || factory.is_null() {
                FreeLibrary(module);
                return Err(format!("DllGetClassObject: 0x{hr:08x}"));
            }
            let fv = &**(factory as *const *const IClassFactoryVtbl);
            let mut obj: *mut c_void = std::ptr::null_mut();
            let hr = (fv.create_instance)(factory, std::ptr::null_mut(), &clsid, &mut obj);
            (fv.release)(factory);
            if hr != 0 || obj.is_null() {
                FreeLibrary(module);
                return Err(format!("CreateInstance: 0x{hr:08x}"));
            }
            Ok(Self { module, this: obj })
        }
    }

    pub fn init(&self) -> bool {
        self.init_with(std::ptr::null_mut())
    }
    /// `init(sysHandle)`: hosts pass a window handle; some drivers need one.
    pub fn init_with(&self, sys_handle: *mut c_void) -> bool {
        unsafe { (vtbl(self.this).init)(self.this, sys_handle) != 0 }
    }
    pub fn name(&self) -> String {
        let mut b = [0u8; 64];
        unsafe { (vtbl(self.this).get_driver_name)(self.this, b.as_mut_ptr()) };
        cstr(&b)
    }
    pub fn version(&self) -> i32 {
        unsafe { (vtbl(self.this).get_driver_version)(self.this) }
    }
    pub fn error_message(&self) -> String {
        let mut b = [0u8; 128];
        unsafe { (vtbl(self.this).get_error_message)(self.this, b.as_mut_ptr()) };
        cstr(&b)
    }
    pub fn channels(&self) -> (AsioError, i32, i32) {
        let (mut i, mut o) = (0, 0);
        let e = unsafe { (vtbl(self.this).get_channels)(self.this, &mut i, &mut o) };
        (e, i, o)
    }
    pub fn latencies(&self) -> (AsioError, i32, i32) {
        let (mut i, mut o) = (0, 0);
        let e = unsafe { (vtbl(self.this).get_latencies)(self.this, &mut i, &mut o) };
        (e, i, o)
    }
    pub fn buffer_size(&self) -> (AsioError, [i32; 4]) {
        let mut v = [0i32; 4];
        let [a, b, c, d] = &mut v;
        let e = unsafe { (vtbl(self.this).get_buffer_size)(self.this, a, b, c, d) };
        (e, v)
    }
    pub fn can_sample_rate(&self, sr: f64) -> AsioError {
        unsafe { (vtbl(self.this).can_sample_rate)(self.this, sr) }
    }
    pub fn sample_rate(&self) -> (AsioError, f64) {
        let mut sr = 0.0;
        let e = unsafe { (vtbl(self.this).get_sample_rate)(self.this, &mut sr) };
        (e, sr)
    }
    pub fn set_sample_rate(&self, sr: f64) -> AsioError {
        unsafe { (vtbl(self.this).set_sample_rate)(self.this, sr) }
    }
    pub fn clock_sources(&self) -> (AsioError, Vec<AsioClockSource>) {
        let mut v = [AsioClockSource { index: 0, associated_channel: 0, associated_group: 0, is_current_source: 0, name: [0; 32] }; 8];
        let mut n = 8;
        let e = unsafe { (vtbl(self.this).get_clock_sources)(self.this, v.as_mut_ptr(), &mut n) };
        (e, v[..n.clamp(0, 8) as usize].to_vec())
    }
    pub fn channel_info(&self, channel: i32, is_input: bool) -> (AsioError, AsioChannelInfo) {
        let mut ci = AsioChannelInfo { channel, is_input: is_input as i32, is_active: 0, channel_group: 0, sample_type: 0, name: [0; 32] };
        let e = unsafe { (vtbl(self.this).get_channel_info)(self.this, &mut ci) };
        (e, ci)
    }
    pub fn future(&self, selector: i32) -> AsioError {
        unsafe { (vtbl(self.this).future)(self.this, selector, std::ptr::null_mut()) }
    }
    /// Opens the driver's own settings dialog.
    pub fn control_panel(&self) -> AsioError {
        unsafe { (vtbl(self.this).control_panel)(self.this) }
    }
    pub fn output_ready(&self) -> AsioError {
        unsafe { (vtbl(self.this).output_ready)(self.this) }
    }
    /// # Safety
    /// `infos` must stay valid until `dispose_buffers`; `callbacks` must outlive the stream.
    pub unsafe fn create_buffers(&self, infos: &mut [AsioBufferInfo], size: i32, callbacks: &'static AsioCallbacks) -> AsioError {
        unsafe { (vtbl(self.this).create_buffers)(self.this, infos.as_mut_ptr(), infos.len() as i32, size, callbacks) }
    }
    pub fn dispose_buffers(&self) -> AsioError {
        unsafe { (vtbl(self.this).dispose_buffers)(self.this) }
    }
    pub fn start(&self) -> AsioError {
        unsafe { (vtbl(self.this).start)(self.this) }
    }
    pub fn stop(&self) -> AsioError {
        unsafe { (vtbl(self.this).stop)(self.this) }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // SAFETY: releases the object we created, then the module.
        unsafe {
            (vtbl(self.this).release)(self.this);
            FreeLibrary(self.module);
        }
    }
}

trait EncodeWideNul {
    fn encode_wide_nul(&self) -> Vec<u16>;
}

impl EncodeWideNul for std::ffi::OsStr {
    fn encode_wide_nul(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(Some(0)).collect()
    }
}

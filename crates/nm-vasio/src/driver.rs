//! The `IASIO` object and its real-time loop.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nm_asio::asio_method;
use nm_asio::*;
use nm_ipc::{Block, Direction, Mapping, NBUF, SampleType, Variant};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod, timeGetTime};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};

const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
/// Sample rates VB-Audio Matrix accepts in `canSampleRate`.
const RATES: [f64; 7] = [32000.0, 44100.0, 48000.0, 88200.0, 96000.0, 176400.0, 192000.0];

/// Double buffers shared with the host and the real-time thread.
struct Buffers {
    frames: usize,
    channels: usize,
    /// `[half][ch][frame]`, raw 32-bit words.
    input: UnsafeCell<Vec<u32>>,
    output: UnsafeCell<Vec<u32>>,
}

unsafe impl Sync for Buffers {}

impl Buffers {
    fn new(channels: usize, frames: usize) -> Self {
        Self { frames, channels, input: UnsafeCell::new(vec![0; 2 * channels * frames]), output: UnsafeCell::new(vec![0; 2 * channels * frames]) }
    }
    fn ptr(&self, input: bool, half: usize, ch: usize) -> *mut u32 {
        let v = if input { self.input.get() } else { self.output.get() };
        unsafe { (*v).as_mut_ptr().add((half * self.channels + ch) * self.frames) }
    }
}

struct Stream {
    buffers: Arc<Buffers>,
    callbacks: AsioCallbacks,
    time_info: bool,
}

struct Shared {
    mapping: Mapping,
    client: usize,
    stop: AtomicBool,
    running: AtomicBool,
    sample_pos: AtomicU64,
    system_time_ns: AtomicU64,
    open_sr: AtomicU32,
    open_size: AtomicU32,
    open_type: AtomicU32,
}

unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

struct Inner {
    shared: Option<Arc<Shared>>,
    stream: Option<Arc<Stream>>,
    thread: Option<JoinHandle<()>>,
    error: String,
    active_in: Vec<usize>,
    active_out: Vec<usize>,
}

#[repr(C)]
pub struct Driver {
    vtbl: *const IasioVtbl,
    refs: AtomicU32,
    variant: &'static Variant,
    clsid: Guid,
    inner: Mutex<Inner>,
}

impl Driver {
    pub fn new(variant: &'static Variant, clsid: Guid) -> This {
        crate::object_created();
        let d = Box::new(Driver {
            vtbl: &VTBL,
            refs: AtomicU32::new(1),
            variant,
            clsid,
            inner: Mutex::new(Inner { shared: None, stream: None, thread: None, error: String::new(), active_in: Vec::new(), active_out: Vec::new() }),
        });
        Box::into_raw(d) as This
    }
}

fn me<'a>(this: This) -> &'a Driver {
    unsafe { &*(this as *const Driver) }
}

fn write_cstr(dst: *mut u8, s: &str, cap: usize) {
    let b = s.as_bytes();
    let n = b.len().min(cap - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(b.as_ptr(), dst, n);
        *dst.add(n) = 0;
    }
}

fn mapping_name(v: &Variant) -> String {
    match std::env::var("NM_VASIO_MAPPING") {
        Ok(n) if !n.is_empty() => n,
        _ => v.mapping_name(),
    }
}

/// Per-user defaults the creating side writes into a fresh block (VB-Audio Matrix: `VBoardSR`,
/// `VBoardLatency` under `HKCU\<variant registry key>`).
fn registry_defaults(v: &Variant) -> (i32, i32) {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueA};
    let key = std::ffi::CString::new(v.registry_key).unwrap();
    let read = |name: &std::ffi::CStr| -> Option<u32> {
        let mut val = 0u32;
        let mut size = 4u32;
        let r = unsafe {
            RegGetValueA(HKEY_CURRENT_USER as HKEY, key.as_ptr() as _, name.as_ptr() as _, RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut val as *mut u32 as _, &mut size)
        };
        (r == 0).then_some(val)
    };
    let sr = read(c"VBoardSR").filter(|v| (1000..400_000).contains(v)).unwrap_or(44100) as i32;
    let lat = read(c"VBoardLatency").filter(|v| (4..2049).contains(v)).unwrap_or(512) as i32;
    (sr, lat)
}

pub unsafe fn query_interface(this: This, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    let iid = unsafe { *riid };
    if iid == IID_IUNKNOWN || iid == me(this).clsid {
        unsafe {
            add_ref(this);
            *out = this;
        }
        0
    } else {
        unsafe { *out = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

pub unsafe extern "system" fn add_ref(this: This) -> u32 {
    me(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

pub unsafe extern "system" fn release(this: This) -> u32 {
    let n = me(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        unsafe { stop(this) };
        let d = unsafe { Box::from_raw(this as *mut Driver) };
        let inner = d.inner.into_inner().unwrap();
        if let Some(sh) = inner.shared {
            sh.mapping.block().release_slot(sh.client);
        }
        crate::object_destroyed();
    }
    n
}

unsafe extern "system" fn qi(this: This, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    unsafe { query_interface(this, riid, out) }
}

asio_method! {
unsafe fn init(this: This, _sys: *mut c_void) -> AsioBool {
    let d = me(this);
    let mut inner = d.inner.lock().unwrap();
    if inner.shared.is_some() {
        return 1;
    }
    let v = d.variant;
    let opened = Mapping::open_named(v, &mapping_name(v), true).map_err(|e| e.to_string()).and_then(|m| {
        if m.created() {
            let (sr, lat) = registry_defaults(v);
            m.block().init_header(sr, lat);
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
        let c = m.block().claim_slot(|| unsafe { GetTickCount() }, |ms| std::thread::sleep(Duration::from_millis(ms as u64))).map_err(|e| e.to_string())?;
        Ok((m, c))
    });
    match opened {
        Ok((mapping, client)) => {
            mapping.block().slot(client).set_heartbeat(unsafe { GetTickCount() });
            inner.shared = Some(Arc::new(Shared {

                mapping,
                client,
                stop: AtomicBool::new(false),
                running: AtomicBool::new(false),
                sample_pos: AtomicU64::new(0),
                system_time_ns: AtomicU64::new(0),
                open_sr: AtomicU32::new(0),
                open_size: AtomicU32::new(0),
                open_type: AtomicU32::new(0),
            }));
            1
        }
        Err(_) => {
            inner.error = "ASIO Driver open Failure!".into();
            0
        }
    }
}
}

asio_method! {
unsafe fn get_driver_name(this: This, name: *mut u8) {
    write_cstr(name, &crate::asio_name(me(this).variant), 32);
}
}

asio_method! {
unsafe fn get_driver_version(_this: This) -> i32 {
    1
}
}

asio_method! {
unsafe fn get_error_message(this: This, msg: *mut u8) {
    // VB-Audio Matrix leaves the buffer uninitialized when there is no error; an empty string is the
    // defined equivalent.
    write_cstr(msg, &me(this).inner.lock().unwrap().error, 124);
}
}

fn block(inner: &Inner) -> Option<&Block> {
    inner.shared.as_ref().map(|s| s.mapping.block())
}

asio_method! {
unsafe fn get_channels(this: This, ins: *mut i32, outs: *mut i32) -> AsioError {
    let n = me(this).variant.channels as i32;
    unsafe {
        *ins = n;
        *outs = n;
    }
    ASE_OK
}
}

asio_method! {
unsafe fn get_latencies(this: This, ins: *mut i32, outs: *mut i32) -> AsioError {
    let inner = me(this).inner.lock().unwrap();
    let n = block(&inner).map(|b| b.buffer_size()).unwrap_or(512);
    // input = buffer size, output = 2 × buffer size.
    unsafe {
        *ins = n;
        *outs = 2 * n;
    }
    ASE_OK
}
}

asio_method! {
unsafe fn get_buffer_size(this: This, min: *mut i32, max: *mut i32, pref: *mut i32, gran: *mut i32) -> AsioError {
    let inner = me(this).inner.lock().unwrap();
    let n = block(&inner).map(|b| b.buffer_size()).unwrap_or(512);
    unsafe {
        *min = n;
        *max = n;
        *pref = n;
        *gran = 0;
    }
    ASE_OK
}
}

asio_method! {
unsafe fn can_sample_rate(_this: This, sr: f64) -> AsioError {
    if RATES.contains(&sr) { ASE_OK } else { ASE_NO_CLOCK }
}
}

asio_method! {
unsafe fn get_sample_rate(this: This, sr: *mut f64) -> AsioError {
    let inner = me(this).inner.lock().unwrap();
    unsafe { *sr = block(&inner).map(|b| b.sample_rate() as f64).unwrap_or(44100.0) };
    ASE_OK
}
}

asio_method! {
unsafe fn set_sample_rate(this: This, sr: f64) -> AsioError {
    let inner = me(this).inner.lock().unwrap();
    let cur = block(&inner).map(|b| b.sample_rate() as f64).unwrap_or(44100.0);
    if RATES.contains(&sr) && sr == cur { ASE_OK } else { ASE_NO_CLOCK }
}
}

asio_method! {
unsafe fn get_clock_sources(_this: This, clocks: *mut AsioClockSource, n: *mut i32) -> AsioError {
    let mut name = [0u8; 32];
    name[..8].copy_from_slice(b"Internal");
    unsafe {
        *clocks = AsioClockSource { index: 0, associated_channel: -1, associated_group: -1, is_current_source: 1, name };
        *n = 1;
    }
    ASE_OK
}
}

asio_method! {
unsafe fn set_clock_source(_this: This, index: i32) -> AsioError {
    if index == 0 { ASE_OK } else { ASE_NOT_PRESENT }
}
}

asio_method! {
unsafe fn get_sample_position(this: This, pos: *mut AsioSamples, ts: *mut AsioTimeStamp) -> AsioError {
    let inner = me(this).inner.lock().unwrap();
    let (p, t) = inner.shared.as_ref().map(|s| (s.sample_pos.load(Ordering::Acquire), s.system_time_ns.load(Ordering::Acquire))).unwrap_or((0, 0));
    unsafe {
        *pos = AsioSamples::from_u64(p);
        *ts = AsioSamples::from_u64(t);
    }
    ASE_OK
}
}

asio_method! {
unsafe fn get_channel_info(this: This, info: *mut AsioChannelInfo) -> AsioError {
    let d = me(this);
    let inner = d.inner.lock().unwrap();
    let ci = unsafe { &mut *info };
    if ci.channel < 0 || ci.channel >= d.variant.channels as i32 {
        return ASE_INVALID_PARAMETER;
    }
    let ty = block(&inner).map(|b| b.sample_type()).unwrap_or(SampleType::Float32);
    let set = if ci.is_input != 0 { &inner.active_in } else { &inner.active_out };
    ci.is_active = set.contains(&(ci.channel as usize)) as i32;
    ci.channel_group = 0;
    ci.sample_type = ty.asio_type();
    let name = d.variant.channel_name(ci.channel as usize);
    ci.name = [0; 32];
    ci.name[..name.len().min(31)].copy_from_slice(&name.as_bytes()[..name.len().min(31)]);
    ASE_OK
}
}

asio_method! {
unsafe fn create_buffers(this: This, infos: *mut AsioBufferInfo, n: i32, size: i32, cb: *const AsioCallbacks) -> AsioError {
    let d = me(this);
    let mut inner = d.inner.lock().unwrap();
    let Some(sh) = inner.shared.clone() else { return ASE_NOT_PRESENT };
    let b = sh.mapping.block();
    if size != b.buffer_size() {
        return ASE_INVALID_PARAMETER;
    }
    let ch = d.variant.channels;
    let infos = unsafe { std::slice::from_raw_parts_mut(infos, n.max(0) as usize) };
    if infos.iter().any(|i| i.channel_num < 0 || i.channel_num as usize >= ch) {
        return ASE_INVALID_PARAMETER;
    }
    let buffers = Arc::new(Buffers::new(ch, size as usize));
    let (mut ai, mut ao) = (Vec::new(), Vec::new());
    for i in infos.iter_mut() {
        let c = i.channel_num as usize;
        let inp = i.is_input != 0;
        i.buffers = [buffers.ptr(inp, 0, c) as *mut c_void, buffers.ptr(inp, 1, c) as *mut c_void];
        if inp { ai.push(c) } else { ao.push(c) }
    }
    let callbacks = unsafe { *cb };
    let time_info = callbacks.asio_message.is_some_and(|m| unsafe { m(msg::SUPPORTS_TIME_INFO, 0, std::ptr::null_mut(), std::ptr::null_mut()) } != 0)
        && callbacks.buffer_switch_time_info.is_some();
    sh.open_sr.store(b.sample_rate() as u32, Ordering::Release);
    sh.open_size.store(size as u32, Ordering::Release);
    sh.open_type.store(b.sample_type().raw() as u32, Ordering::Release);
    inner.active_in = ai;
    inner.active_out = ao;
    inner.stream = Some(Arc::new(Stream { buffers, callbacks, time_info }));
    ASE_OK
}
}

asio_method! {
unsafe fn dispose_buffers(this: This) -> AsioError {
    unsafe { stop(this) };
    let mut inner = me(this).inner.lock().unwrap();
    inner.stream = None;
    inner.active_in.clear();
    inner.active_out.clear();
    ASE_OK
}
}

asio_method! {
unsafe fn start(this: This) -> AsioError {
    let mut inner = me(this).inner.lock().unwrap();
    let (Some(sh), Some(st)) = (inner.shared.clone(), inner.stream.clone()) else { return ASE_NOT_PRESENT };
    if inner.thread.is_some() {
        return ASE_OK;
    }
    sh.sample_pos.store(0, Ordering::Release);
    sh.stop.store(false, Ordering::Release);
    sh.running.store(true, Ordering::Release);
    inner.thread = Some(std::thread::spawn(move || run(&sh, &st)));
    ASE_OK
}
}

asio_method! {
unsafe fn stop(this: This) -> AsioError {
    let handle = {
        let mut inner = me(this).inner.lock().unwrap();
        if let Some(sh) = &inner.shared {
            sh.stop.store(true, Ordering::Release);
        }
        inner.thread.take()
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
    ASE_OK
}
}

asio_method! {
unsafe fn control_panel(_this: This) -> AsioError {
    ASE_OK
}
}

asio_method! {
unsafe fn future(_this: This, selector: i32, _opt: *mut c_void) -> AsioError {
    match selector {
        future::ENABLE_TIME_CODE_READ | future::DISABLE_TIME_CODE_READ | future::CAN_TIME_INFO | future::CAN_TIME_CODE => ASE_SUCCESS,
        _ => ASE_NOT_PRESENT,
    }
}
}

asio_method! {
unsafe fn output_ready(_this: This) -> AsioError {
    ASE_NOT_PRESENT
}
}

static VTBL: IasioVtbl = IasioVtbl {
    query_interface: qi,
    add_ref,
    release,
    init,
    get_driver_name,
    get_driver_version,
    get_error_message,
    start,
    stop,
    get_channels,
    get_latencies,
    get_buffer_size,
    can_sample_rate,
    get_sample_rate,
    set_sample_rate,
    get_clock_sources,
    set_clock_source,
    get_sample_position,
    get_channel_info,
    create_buffers,
    dispose_buffers,
    control_panel,
    future,
    output_ready,
};

/// One buffer switch toward the host.
fn switch(sh: &Shared, st: &Stream, half: usize, time: &mut AsioTime) {
    let n = st.buffers.frames as u64;
    let now = unsafe { timeGetTime() } as u64 * 1_000_000;
    sh.system_time_ns.store(now, Ordering::Release);
    let pos = sh.sample_pos.load(Ordering::Acquire);
    unsafe {
        if st.time_info {
            time.time_info.sample_position = AsioSamples::from_u64(pos);
            time.time_info.system_time = AsioSamples::from_u64(now);
            time.time_info.sample_rate = sh.open_sr.load(Ordering::Acquire) as f64;
            (st.callbacks.buffer_switch_time_info.unwrap())(time, half as i32, 1);
            time.time_info.flags &= !(time_flags::SAMPLE_RATE_CHANGED | time_flags::CLOCK_SOURCE_CHANGED);
        } else if let Some(f) = st.callbacks.buffer_switch {
            f(half as i32, 1);
        }
    }
    sh.sample_pos.store(pos + n, Ordering::Release);
}

/// Real-time loop.
fn run(sh: &Shared, st: &Stream) {
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        timeBeginPeriod(1);
    }
    let mut task = 0u32;
    let mmcss = unsafe { AvSetMmThreadCharacteristicsW(windows_sys::w!("Audio"), &mut task) };
    let b = sh.mapping.block();
    let s = b.slot(sh.client);
    let frames = st.buffers.frames;
    let mut time = AsioTime {
        reserved: [0; 4],
        time_info: AsioTimeInfo {
            speed: 1.0,
            flags: time_flags::SYSTEM_TIME_VALID | time_flags::SAMPLE_POSITION_VALID | time_flags::SAMPLE_RATE_VALID,
            ..Default::default()
        },
        time_code: AsioTimeCode { speed: 0.0, time_code_samples: AsioSamples::default(), flags: 0, future: [0; 64] },
    };
    let mut ring = vec![0u32; frames];
    // Pre-roll: hand back buffers that were already queued, without calling the host.
    while b.engine_running() && !sh.stop.load(Ordering::Acquire) {
        let (rd, wr) = (s.in_read_index(), s.out_write_index());
        if !s.in_ready(rd) {
            break;
        }
        s.set_in_ready(rd, false);
        s.set_out_ready(wr, true);
        s.set_in_read_index((rd + 1) % NBUF);
        s.set_out_write_index((wr + 1) % NBUF);
    }
    let mut half = 0usize;
    'outer: while !sh.stop.load(Ordering::Acquire) {
        let mut wait = 1;
        if !b.engine_running() {
            for ch in 0..st.buffers.channels {
                unsafe { std::ptr::write_bytes(st.buffers.ptr(true, half, ch), 0, frames) };
            }
            switch(sh, st, half, &mut time);
            half ^= 1;
            wait = 20;
        } else {
            loop {
                let rd = s.in_read_index();
                if !s.in_ready(rd) {
                    break;
                }
                let (sr, size) = s.buffer_format(rd);
                if size as u32 != sh.open_size.load(Ordering::Acquire)
                    || sr as u32 != sh.open_sr.load(Ordering::Acquire)
                    || s.data_type() as u32 != sh.open_type.load(Ordering::Acquire)
                {
                    if let Some(m) = st.callbacks.asio_message {
                        unsafe { m(msg::RESET_REQUEST, 0, std::ptr::null_mut(), std::ptr::null_mut()) };
                    }
                    break 'outer;
                }
                let wr = s.out_write_index();
                for ch in 0..st.buffers.channels {
                    b.read_ring(sh.client, Direction::ToHost, ch, rd, &mut ring);
                    unsafe { std::ptr::copy_nonoverlapping(ring.as_ptr(), st.buffers.ptr(true, half, ch), frames) };
                }
                switch(sh, st, half, &mut time);
                for ch in 0..st.buffers.channels {
                    unsafe { std::ptr::copy_nonoverlapping(st.buffers.ptr(false, half, ch), ring.as_mut_ptr(), frames) };
                    b.write_ring(sh.client, Direction::FromHost, ch, wr, &ring);
                }
                s.set_in_ready(rd, false);
                s.set_out_ready(wr, true);
                s.set_in_read_index((rd + 1) % NBUF);
                s.set_out_write_index((wr + 1) % NBUF);
                half ^= 1;
            }
        }
        std::thread::sleep(Duration::from_millis(wait));
        s.set_heartbeat(unsafe { GetTickCount() });
    }
    unsafe {
        timeEndPeriod(1);
        if !mmcss.is_null() {
            AvRevertMmThreadCharacteristics(mmcss);
        }
    }
    sh.running.store(false, Ordering::Release);
}

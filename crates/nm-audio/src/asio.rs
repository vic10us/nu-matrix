//! ASIO device back-end.
//!
//! Drivers are listed from `HKLM\SOFTWARE\ASIO\<name>` (`CLSID`) and loaded in-process from
//! `HKCR\CLSID\{clsid}\InprocServer32`. ASIO callbacks carry no user pointer, so each open stream
//! takes one of [`MAX_STREAMS`] static trampoline sets. The driver object lives on its own thread
//! (COM apartment) from load to release, as ASIO requires.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use nm_asio::host::Driver;
use nm_asio::*;

use crate::{Callback, Format, StreamInfo};

/// An installed ASIO driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsioInfo {
    /// Registry key name (the name VB-Audio Matrix shows and stores in `AMDevice name`).
    pub name: String,
    pub clsid: Guid,
    pub dll: PathBuf,
}

/// Lists the registered ASIO drivers (entries whose DLL cannot be resolved are skipped).
pub fn list() -> Vec<AsioInfo> {
    use windows_sys::Win32::System::Registry::*;
    let mut out = Vec::new();
    let Some(root) = reg::open(HKEY_LOCAL_MACHINE, "SOFTWARE\\ASIO") else { return out };
    for name in reg::subkeys(root) {
        let Some(clsid) = reg::string(root, &name, "CLSID").and_then(|s| Guid::parse(&s)) else { continue };
        let Some(dll) = reg::string(HKEY_CLASSES_ROOT, &format!("CLSID\\{}\\InprocServer32", clsid.to_braced()), "") else { continue };
        out.push(AsioInfo { name, clsid, dll: PathBuf::from(dll) });
    }
    unsafe { RegCloseKey(root) };
    out
}

/// Driver given explicitly (not registered), e.g. the clone's own virtual ASIO DLL in tests.
pub fn from_dll(dll: &Path, clsid: Guid) -> AsioInfo {
    AsioInfo { name: String::new(), clsid, dll: dll.to_path_buf() }
}

mod reg {
    use windows_sys::Win32::System::Registry::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn open(root: HKEY, path: &str) -> Option<HKEY> {
        let mut k = std::ptr::null_mut();
        (unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ, &mut k) } == 0).then_some(k)
    }

    pub fn subkeys(k: HKEY) -> Vec<String> {
        let mut v = Vec::new();
        for i in 0.. {
            let mut buf = [0u16; 256];
            let mut n = buf.len() as u32;
            let r = unsafe { RegEnumKeyExW(k, i, buf.as_mut_ptr(), &mut n, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
            if r != 0 {
                break;
            }
            v.push(String::from_utf16_lossy(&buf[..n as usize]));
        }
        v
    }

    /// REG_SZ / REG_EXPAND_SZ (expanded) value; `""` = the default value.
    pub fn string(root: HKEY, path: &str, value: &str) -> Option<String> {
        let mut buf = vec![0u16; 1024];
        let mut n = (buf.len() * 2) as u32;
        let val = wide(value);
        let r = unsafe {
            RegGetValueW(root, wide(path).as_ptr(), if value.is_empty() { std::ptr::null() } else { val.as_ptr() }, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut n)
        };
        if r != 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..(n as usize / 2)]);
        Some(s.trim_end_matches('\0').to_string())
    }
}

/// Open parameters.
#[derive(Debug, Clone, Default)]
pub struct AsioConfig {
    /// Requested sample rate; `None` keeps the driver's current rate.
    pub sample_rate: Option<u32>,
    /// Buffer size; `None` (or `asio='0'` in `OptionDev`) = the driver's preferred size.
    pub frames: Option<usize>,
    pub max_inputs: usize,
    pub max_outputs: usize,
}

/// Maximum simultaneously open ASIO streams (VB-Audio Matrix has 7 ASIO slots).
pub const MAX_STREAMS: usize = 8;

struct Instance {
    infos: Vec<AsioBufferInfo>,
    in_fmt: Vec<Format>,
    out_fmt: Vec<Format>,
    frames: usize,
    input: Vec<f32>,
    output: Vec<f32>,
    cb: Callback,
}

static INSTANCES: [AtomicPtr<Instance>; MAX_STREAMS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; MAX_STREAMS];
static CLAIMED: [AtomicBool; MAX_STREAMS] = [const { AtomicBool::new(false) }; MAX_STREAMS];
/// Bit 0 reset request, bit 1 resync request, bit 2 sample-rate change, bit 3 latency change.
static EVENTS: [AtomicU32; MAX_STREAMS] = [const { AtomicU32::new(0) }; MAX_STREAMS];
static SWITCHES: [AtomicU32; MAX_STREAMS] = [const { AtomicU32::new(0) }; MAX_STREAMS];

pub mod event {
    pub const RESET: u32 = 1;
    pub const RESYNC: u32 = 2;
    pub const RATE_CHANGED: u32 = 4;
    pub const LATENCIES_CHANGED: u32 = 8;
}

unsafe extern "C" fn buffer_switch<const N: usize>(index: i32, _direct: AsioBool) {
    let p = INSTANCES[N].load(Ordering::Acquire);
    if p.is_null() {
        return;
    }
    // SAFETY: the instance is published before `start` and withdrawn after `stop`; only the
    // driver's callback thread touches it in between.
    let inst = unsafe { &mut *p };
    let (f, half) = (inst.frames, index as usize & 1);
    let nin = inst.in_fmt.len();
    for (c, fmt) in inst.in_fmt.iter().enumerate() {
        let src = unsafe { std::slice::from_raw_parts(inst.infos[c].buffers[half] as *const u8, f * fmt.bytes()) };
        fmt.read_channel(src, &mut inst.input[c * f..(c + 1) * f]);
    }
    inst.output.fill(0.0);
    (inst.cb)(&inst.input, &mut inst.output, f);
    for (c, fmt) in inst.out_fmt.iter().enumerate() {
        let dst = unsafe { std::slice::from_raw_parts_mut(inst.infos[nin + c].buffers[half] as *mut u8, f * fmt.bytes()) };
        fmt.write_channel(&inst.output[c * f..(c + 1) * f], dst);
    }
    SWITCHES[N].fetch_add(1, Ordering::Relaxed);
}

unsafe extern "C" fn buffer_switch_time_info<const N: usize>(p: *mut AsioTime, index: i32, direct: AsioBool) -> *mut AsioTime {
    unsafe { buffer_switch::<N>(index, direct) };
    p
}

unsafe extern "C" fn sample_rate_changed<const N: usize>(_sr: f64) {
    EVENTS[N].fetch_or(event::RATE_CHANGED, Ordering::AcqRel);
}

unsafe extern "C" fn asio_message<const N: usize>(selector: i32, value: i32, _m: *mut std::ffi::c_void, _o: *mut f64) -> i32 {
    let ev = |e| {
        EVENTS[N].fetch_or(e, Ordering::AcqRel);
        1
    };
    match selector {
        msg::SELECTOR_SUPPORTED => {
            matches!(value, msg::RESET_REQUEST | msg::ENGINE_VERSION | msg::RESYNC_REQUEST | msg::LATENCIES_CHANGED | msg::SUPPORTS_TIME_INFO) as i32
        }
        msg::ENGINE_VERSION => 2,
        msg::RESET_REQUEST => ev(event::RESET),
        msg::RESYNC_REQUEST => ev(event::RESYNC),
        msg::LATENCIES_CHANGED => ev(event::LATENCIES_CHANGED),
        msg::SUPPORTS_TIME_INFO => 1,
        _ => 0,
    }
}

const fn callbacks<const N: usize>() -> AsioCallbacks {
    AsioCallbacks {
        buffer_switch: Some(buffer_switch::<N>),
        sample_rate_did_change: Some(sample_rate_changed::<N>),
        asio_message: Some(asio_message::<N>),
        buffer_switch_time_info: Some(buffer_switch_time_info::<N>),
    }
}

static CALLBACKS: [AsioCallbacks; MAX_STREAMS] =
    [callbacks::<0>(), callbacks::<1>(), callbacks::<2>(), callbacks::<3>(), callbacks::<4>(), callbacks::<5>(), callbacks::<6>(), callbacks::<7>()];

/// Requests run on the driver thread.
enum Ctl {
    ControlPanel,
}

/// A running ASIO stream; dropping it stops the driver and releases it.
pub struct AsioStream {
    pub info: StreamInfo,
    idx: usize,
    ctl: Option<mpsc::Sender<Ctl>>,
    thread: Option<JoinHandle<()>>,
    opened: std::time::Instant,
}

/// Reset / resync requests this soon after opening answer the host's own setup (sample rate,
/// buffers): many drivers post one then, and restarting for it would reopen the driver in a loop.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

impl AsioStream {
    /// Pending driver events ([`event`] bits), cleared by the read.
    pub fn take_events(&self) -> u32 {
        let ev = EVENTS[self.idx].swap(0, Ordering::AcqRel);
        if self.opened.elapsed() < SETTLE { ev & !(event::RESET | event::RESYNC) } else { ev }
    }
    /// Opens the driver's control panel (on the driver's thread).
    pub fn control_panel(&self) {
        if let Some(c) = &self.ctl {
            let _ = c.send(Ctl::ControlPanel);
        }
    }
    /// Buffer switches so far.
    pub fn switches(&self) -> u32 {
        SWITCHES[self.idx].load(Ordering::Relaxed)
    }
}

impl Drop for AsioStream {
    fn drop(&mut self) {
        self.ctl.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        CLAIMED[self.idx].store(false, Ordering::Release);
    }
}

/// Loads, configures and starts a driver.
pub fn open(dev: &AsioInfo, cfg: &AsioConfig, cb: Callback) -> Result<AsioStream, String> {
    let idx = (0..MAX_STREAMS)
        .find(|&i| CLAIMED[i].compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok())
        .ok_or("too many ASIO streams")?;
    EVENTS[idx].store(0, Ordering::Release);
    SWITCHES[idx].store(0, Ordering::Release);
    let (dev, cfg) = (dev.clone(), cfg.clone());
    let (tx, rx) = mpsc::channel();
    let (ctl_tx, ctl_rx) = mpsc::channel::<Ctl>();
    let thread = std::thread::Builder::new()
        .name(format!("asio-{idx}"))
        .spawn(move || {
            let _com = com::Apartment::sta();
            let started = start(idx, &dev, &cfg, cb);
            let drv = match started {
                Ok((drv, info)) => {
                    let _ = tx.send(Ok(info));
                    drv
                }
                Err(e) => {
                    INSTANCES[idx].store(std::ptr::null_mut(), Ordering::Release);
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            // Until the stream is dropped (sender closed); pump the window messages drivers post.
            loop {
                match ctl_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                    Ok(Ctl::ControlPanel) => {
                        drv.control_panel();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                win::pump();
            }
            drv.stop();
            let p = INSTANCES[idx].swap(std::ptr::null_mut(), Ordering::AcqRel);
            drv.dispose_buffers();
            drop(drv);
            if !p.is_null() {
                drop(unsafe { Box::from_raw(p) });
            }
        })
        .map_err(|e| e.to_string())?;
    match rx.recv() {
        Ok(Ok(info)) => Ok(AsioStream { info, idx, ctl: Some(ctl_tx), thread: Some(thread), opened: std::time::Instant::now() }),
        Ok(Err(e)) => {
            let _ = thread.join();
            CLAIMED[idx].store(false, Ordering::Release);
            Err(e)
        }
        Err(_) => {
            CLAIMED[idx].store(false, Ordering::Release);
            Err("ASIO thread died".into())
        }
    }
}

/// Why a driver refused a sample rate: the error, the driver's message, its current rate and the
/// common rates it does accept.
fn rate_error(drv: &Driver, sr: u32, cur: f64, e: AsioError) -> String {
    let mut s = format!("{} cannot run at {sr} Hz ({}", drv.name(), error_name(e));
    let msg = drv.error_message();
    if !msg.trim().is_empty() {
        s += &format!(": {}", msg.trim());
    }
    s += ").";
    if cur > 0.0 {
        s += &format!(" The driver is at {cur} Hz.");
    }
    let rates: Vec<String> = [44100u32, 48000, 88200, 96000, 176400, 192000]
        .into_iter()
        .filter(|&r| succeeded(drv.can_sample_rate(r as f64)))
        .map(|r| r.to_string())
        .collect();
    if rates.is_empty() {
        s += " It accepts none of the common rates: the device may be in use by another application or by another \
              nu-matrix slot on the same hardware, or exclusive mode may be disabled for it in the Windows sound settings.";
    } else {
        s += &format!(" It accepts {} Hz.", rates.join(", "));
    }
    s
}

fn start(idx: usize, dev: &AsioInfo, cfg: &AsioConfig, cb: Callback) -> Result<(Driver, StreamInfo), String> {
    let drv = Driver::load(&dev.dll, dev.clsid)?;
    if !drv.init_with(win::window()) {
        return Err(format!("The ASIO driver could not start. Driver message: \"{}\"", drv.error_message()));
    }
    if let Some(sr) = cfg.sample_rate {
        let (_, cur) = drv.sample_rate();
        if cur != sr as f64 {
            // Some drivers refuse `canSampleRate` for a rate `setSampleRate` accepts: try both.
            let can = drv.can_sample_rate(sr as f64);
            let set = drv.set_sample_rate(sr as f64);
            if !succeeded(set) {
                return Err(rate_error(&drv, sr, cur, if succeeded(can) { set } else { can }));
            }
        }
    }
    let (_, sr) = drv.sample_rate();
    let (e, [min, max, pref, gran]) = drv.buffer_size();
    if !succeeded(e) {
        return Err(format!("getBufferSize error {e}"));
    }
    let frames = match cfg.frames {
        Some(f) if f > 0 && valid_size(f as i32, min, max, gran) => f,
        _ => pref as usize,
    };
    let (_, di, dout) = drv.channels();
    let (ni, no) = ((di.max(0) as usize).min(cfg.max_inputs), (dout.max(0) as usize).min(cfg.max_outputs));
    let fmt = |ch: usize, input: bool| -> Result<Format, String> {
        let (_, ci) = drv.channel_info(ch as i32, input);
        Format::from_asio(ci.sample_type).ok_or_else(|| format!("unsupported ASIO sample type {}", ci.sample_type))
    };
    let in_fmt = (0..ni).map(|c| fmt(c, true)).collect::<Result<Vec<_>, _>>()?;
    let names = |n: usize, input: bool| (0..n).map(|c| cstr(&drv.channel_info(c as i32, input).1.name)).collect::<Vec<_>>();
    let (input_names, output_names) = (names(ni, true), names(no, false));
    let out_fmt = (0..no).map(|c| fmt(c, false)).collect::<Result<Vec<_>, _>>()?;
    let infos = (0..ni)
        .map(|c| AsioBufferInfo { is_input: 1, channel_num: c as i32, buffers: [std::ptr::null_mut(); 2] })
        .chain((0..no).map(|c| AsioBufferInfo { is_input: 0, channel_num: c as i32, buffers: [std::ptr::null_mut(); 2] }))
        .collect();
    let inst = Box::into_raw(Box::new(Instance { infos, in_fmt, out_fmt, frames, input: vec![0.0; ni * frames], output: vec![0.0; no * frames], cb }));
    // SAFETY: `inst` stays allocated (and its `infos` unmoved) until after `dispose_buffers`.
    let e = unsafe { drv.create_buffers(&mut (*inst).infos, frames as i32, &CALLBACKS[idx]) };
    if !succeeded(e) {
        drop(unsafe { Box::from_raw(inst) });
        return Err(format!("createBuffers({frames}) error {e}: {}", drv.error_message()));
    }
    INSTANCES[idx].store(inst, Ordering::Release);
    let (_, il, ol) = drv.latencies();
    let format = unsafe { (*inst).out_fmt.first().or((*inst).in_fmt.first()).copied().unwrap_or(Format::F32) };
    let e = drv.start();
    if !succeeded(e) {
        INSTANCES[idx].store(std::ptr::null_mut(), Ordering::Release);
        drv.dispose_buffers();
        drop(unsafe { Box::from_raw(inst) });
        return Err(format!("The ASIO driver could not start streaming (error {e})"));
    }
    let info = StreamInfo {
        name: drv.name(),
        sample_rate: sr as u32,
        frames,
        inputs: ni,
        outputs: no,
        device_inputs: di.max(0) as usize,
        device_outputs: dout.max(0) as usize,
        input_latency: il.max(0) as usize,
        output_latency: ol.max(0) as usize,
        format,
        exclusive: true,
        input_names,
        output_names,
    };
    Ok((drv, info))
}

/// ASIO buffer-size rule: `min..=max`, stepping by `gran` (−1 = powers of two).
fn valid_size(f: i32, min: i32, max: i32, gran: i32) -> bool {
    if f < min || f > max {
        return false;
    }
    match gran {
        -1 => (f as u32).is_power_of_two(),
        0 => f == min,
        g => (f - min) % g == 0,
    }
}

/// A hidden message-only window for the driver thread (`ASIOInit(sysHandle)`), and its pump.
mod win {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    thread_local! {
        static HWND_: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    }

    pub fn window() -> *mut std::ffi::c_void {
        HWND_.with(|h| {
            if h.get() == 0 {
                let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                let title: Vec<u16> = "nu-matrix ASIO\0".encode_utf16().collect();
                let w = unsafe { CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) };
                h.set(w as isize);
            }
            h.get() as *mut std::ffi::c_void
        })
    }

    pub fn pump() {
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

pub(crate) mod com {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    /// COM initialization guard for the current thread.
    pub struct Apartment(bool);

    impl Apartment {
        pub fn sta() -> Self {
            Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
        }
        pub fn mta() -> Self {
            Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_size_rules() {
        assert!(valid_size(256, 64, 2048, -1));
        assert!(!valid_size(480, 64, 2048, -1));
        assert!(valid_size(480, 32, 2048, 8));
        assert!(!valid_size(484, 32, 2048, 8));
        assert!(valid_size(512, 512, 512, 0));
    }
}

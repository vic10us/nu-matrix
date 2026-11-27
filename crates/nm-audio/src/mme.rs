//! MME back-end (WinMM `waveIn` / `waveOut`, driver type 1, `OptionDev mme` = 1024 by default). Event callback, three queued
//! buffers per stream, float32 (WAVE_FORMAT_EXTENSIBLE) with 16-bit PCM fallback.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Media::Audio::*;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::{Callback, Format, StreamInfo};

const CALLBACK_EVENT: u32 = 0x0005_0000;
const WHDR_DONE: u32 = 1;
const BUFFERS: usize = 3;
const SUBTYPE_FLOAT: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const SUBTYPE_PCM: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

/// An MME device (names are limited to 31 characters by the API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub index: u32,
    pub name: String,
    pub capture: bool,
    pub channels: usize,
}

fn wname(n: &[u16]) -> String {
    String::from_utf16_lossy(&n[..n.iter().position(|&c| c == 0).unwrap_or(n.len())])
}

pub fn list() -> Vec<Device> {
    let mut v = Vec::new();
    unsafe {
        for i in 0..waveInGetNumDevs() {
            let mut c: WAVEINCAPSW = std::mem::zeroed();
            if waveInGetDevCapsW(i as usize, &mut c, std::mem::size_of::<WAVEINCAPSW>() as u32) == 0 {
                let n = c.szPname;
                v.push(Device { index: i, name: wname(&n), capture: true, channels: c.wChannels as usize });
            }
        }
        for i in 0..waveOutGetNumDevs() {
            let mut c: WAVEOUTCAPSW = std::mem::zeroed();
            if waveOutGetDevCapsW(i as usize, &mut c, std::mem::size_of::<WAVEOUTCAPSW>() as u32) == 0 {
                let n = c.szPname;
                v.push(Device { index: i, name: wname(&n), capture: false, channels: c.wChannels as usize });
            }
        }
    }
    v
}

/// Exact name, else the device whose (truncated) name is a prefix of `name` or vice versa.
pub fn find<'a>(devs: &'a [Device], name: &str, capture: bool) -> Option<&'a Device> {
    let dir = || devs.iter().filter(move |d| d.capture == capture);
    dir().find(|d| d.name == name).or_else(|| dir().find(|d| !d.name.is_empty() && (name.starts_with(&d.name) || d.name.starts_with(name))))
}

pub struct MmeStream {
    pub info: StreamInfo,
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    blocks: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl MmeStream {
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Relaxed)
    }
}

impl Drop for MmeStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn wave_format(f: Format, ch: usize, sr: u32) -> WAVEFORMATEXTENSIBLE {
    let bits: u16 = if f == Format::F32 { 32 } else { 16 };
    let align = ch as u16 * bits / 8;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX { wFormatTag: 0xFFFE, nChannels: ch as u16, nSamplesPerSec: sr, nAvgBytesPerSec: sr * align as u32, nBlockAlign: align, wBitsPerSample: bits, cbSize: 22 },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: bits },
        dwChannelMask: 0,
        SubFormat: if f == Format::F32 { SUBTYPE_FLOAT } else { SUBTYPE_PCM },
    }
}

/// Opens an MME device; `frames` = block size (`OptionDev mme`).
pub fn open(dev: &Device, sample_rate: u32, frames: usize, max_channels: usize, cb: Callback) -> Result<MmeStream, String> {
    let dev = dev.clone();
    let ch = dev.channels.clamp(1, 8);
    let n = ch.min(max_channels);
    let stop = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel();
    let (s, f, b) = (stop.clone(), failed.clone(), blocks.clone());
    let thread = std::thread::Builder::new()
        .name(format!("mme-{}", if dev.capture { "in" } else { "out" }))
        .spawn(move || run(dev, sample_rate, frames, ch, n, cb, tx, s, f, b))
        .map_err(|e| e.to_string())?;
    match rx.recv() {
        Ok(Ok(info)) => Ok(MmeStream { info, stop, failed, blocks, thread: Some(thread) }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err("MME thread died".into()),
    }
}

#[allow(clippy::too_many_arguments)]
fn run(dev: Device, sr: u32, frames: usize, ch: usize, n: usize, mut cb: Callback, tx: mpsc::Sender<Result<StreamInfo, String>>, stop: Arc<AtomicBool>, failed: Arc<AtomicBool>, blocks: Arc<AtomicU64>) {
    unsafe {
        let event: HANDLE = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
        let mut handle: isize = 0;
        let mut fmt = Format::F32;
        let mut err = 1u32;
        for f in [Format::F32, Format::I16] {
            let wf = wave_format(f, ch, sr);
            err = if dev.capture {
                let mut h: HWAVEIN = std::ptr::null_mut();
                let r = waveInOpen(&mut h, dev.index, &wf.Format, event as usize, 0, CALLBACK_EVENT);
                handle = h as isize;
                r
            } else {
                let mut h: HWAVEOUT = std::ptr::null_mut();
                let r = waveOutOpen(&mut h, dev.index, &wf.Format, event as usize, 0, CALLBACK_EVENT);
                handle = h as isize;
                r
            };
            if err == 0 {
                fmt = f;
                break;
            }
        }
        if err != 0 {
            CloseHandle(event);
            let _ = tx.send(Err(format!("MME open error {err} ({} channels at {sr} Hz)", ch)));
            return;
        }
        let bytes = frames * ch * fmt.bytes();
        let mut bufs: Vec<Vec<u8>> = (0..BUFFERS).map(|_| vec![0u8; bytes]).collect();
        let mut hdrs: Vec<WAVEHDR> = bufs.iter_mut().map(|b| WAVEHDR { lpData: b.as_mut_ptr(), dwBufferLength: bytes as u32, ..std::mem::zeroed() }).collect();
        let hsz = std::mem::size_of::<WAVEHDR>() as u32;
        let mut planar = vec![0f32; n * frames];
        for h in &mut hdrs {
            if dev.capture {
                waveInPrepareHeader(handle as HWAVEIN, h, hsz);
                waveInAddBuffer(handle as HWAVEIN, h, hsz);
            } else {
                waveOutPrepareHeader(handle as HWAVEOUT, h, hsz);
                // Pre-roll silence.
                waveOutWrite(handle as HWAVEOUT, h, hsz);
            }
        }
        if dev.capture {
            waveInStart(handle as HWAVEIN);
        }
        let info = StreamInfo {
            name: dev.name.clone(),
            sample_rate: sr,
            frames,
            inputs: if dev.capture { n } else { 0 },
            outputs: if dev.capture { 0 } else { n },
            device_inputs: if dev.capture { ch } else { 0 },
            device_outputs: if dev.capture { 0 } else { ch },
            input_latency: if dev.capture { frames * BUFFERS } else { 0 },
            output_latency: if dev.capture { 0 } else { frames * BUFFERS },
            format: fmt,
            exclusive: false,
            input_names: Vec::new(),
            output_names: Vec::new(),
        };
        let _ = tx.send(Ok(info));
        let mut next = 0;
        while !stop.load(Ordering::Acquire) {
            if WaitForSingleObject(event, 200) != WAIT_OBJECT_0 {
                continue;
            }
            // Buffers complete in order.
            // The driver sets WHDR_DONE from its own thread (the struct is packed: unaligned read).
            while {
                std::sync::atomic::compiler_fence(Ordering::SeqCst);
                std::ptr::addr_of!(hdrs[next].dwFlags).read_unaligned() & WHDR_DONE != 0
            } {
                let h = &mut hdrs[next];
                let data = std::slice::from_raw_parts_mut(h.lpData, bytes);
                if dev.capture {
                    fmt.deinterleave(data, ch, &mut planar, n, frames);
                    cb(&planar, &mut [], frames);
                    h.dwFlags &= !WHDR_DONE;
                    if waveInAddBuffer(handle as HWAVEIN, h, hsz) != 0 {
                        failed.store(true, Ordering::Release);
                    }
                } else {
                    planar.fill(0.0);
                    cb(&[], &mut planar, frames);
                    fmt.interleave(&planar, n, data, ch, frames);
                    h.dwFlags &= !WHDR_DONE;
                    if waveOutWrite(handle as HWAVEOUT, h, hsz) != 0 {
                        failed.store(true, Ordering::Release);
                    }
                }
                blocks.fetch_add(1, Ordering::Relaxed);
                next = (next + 1) % BUFFERS;
                if failed.load(Ordering::Acquire) {
                    break;
                }
            }
            if failed.load(Ordering::Acquire) {
                break;
            }
        }
        if dev.capture {
            waveInStop(handle as HWAVEIN);
            waveInReset(handle as HWAVEIN);
            for h in &mut hdrs {
                waveInUnprepareHeader(handle as HWAVEIN, h, hsz);
            }
            waveInClose(handle as HWAVEIN);
        } else {
            waveOutReset(handle as HWAVEOUT);
            for h in &mut hdrs {
                waveOutUnprepareHeader(handle as HWAVEOUT, h, hsz);
            }
            waveOutClose(handle as HWAVEOUT);
        }
        CloseHandle(event);
        drop(bufs);
    }
}

//! WDM (WASAPI) back-end.
//!
//! Event-driven streams (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`), shared
//! mode by default, exclusive mode only by option ("WDM Input Exclusive Mode", flag bits 0x100 in /
//! 0x200 out), channel count = the mix format's, format search at the engine rate (float, 24-in-32,
//! 16-bit), exclusive period rounded up to 256/512/1024 on `AUDCLNT_E_INVALID_DEVICE_PERIOD`.
//! Clone difference: shared streams ask the audio engine to convert the rate
//! (`AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`) so a device whose mix rate differs still opens.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::core::{GUID, HRESULT, PCWSTR, w};

use crate::asio::com::Apartment;
use crate::{Callback, Format, StreamInfo};

const E_BUFFER_SIZE_NOT_ALIGNED: HRESULT = HRESULT(0x8889_0019u32 as i32);
const E_INVALID_DEVICE_PERIOD: HRESULT = HRESULT(0x8889_0020u32 as i32);
const FLAG_EVENT: u32 = 0x0004_0000;
const FLAG_LOOPBACK: u32 = 0x0002_0000;
const FLAG_AUTOCONVERT: u32 = 0x8000_0000;
const FLAG_SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
const BUFFERFLAGS_SILENT: u32 = 2;
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// An active audio endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    /// Friendly name, e.g. "Speakers (Realtek(R) Audio)".
    pub name: String,
    pub capture: bool,
    pub channels: usize,
    pub mix_rate: u32,
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Lists the active render and capture endpoints.
pub fn list() -> Vec<Endpoint> {
    let _com = Apartment::mta();
    let mut v = Vec::new();
    let Ok(en) = enumerator() else { return v };
    for (flow, capture) in [(eRender, false), (eCapture, true)] {
        let Ok(col) = (unsafe { en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }) else { continue };
        for i in 0..unsafe { col.GetCount() }.unwrap_or(0) {
            if let Some(e) = unsafe { col.Item(i) }.ok().and_then(|d| describe(&d, capture)) {
                v.push(e);
            }
        }
    }
    v
}

fn describe(d: &IMMDevice, capture: bool) -> Option<Endpoint> {
    unsafe {
        let pid = d.GetId().ok()?;
        let id = pid.to_string().ok();
        CoTaskMemFree(Some(pid.0 as _));
        let name = d.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_Device_FriendlyName).ok()?.to_string();
        let client: IAudioClient = d.Activate(CLSCTX_ALL, None).ok()?;
        let mix = client.GetMixFormat().ok()?;
        let (channels, mix_rate) = ((*mix).nChannels as usize, (*mix).nSamplesPerSec);
        CoTaskMemFree(Some(mix as _));
        Some(Endpoint { id: id?, name, capture, channels, mix_rate })
    }
}

/// Finds an endpoint by exact friendly name, then by case-insensitive prefix.
pub fn find<'a>(eps: &'a [Endpoint], name: &str, capture: bool) -> Option<&'a Endpoint> {
    let dir = || eps.iter().filter(move |e| e.capture == capture);
    dir().find(|e| e.name == name).or_else(|| dir().find(|e| e.name.to_lowercase().starts_with(&name.to_lowercase())))
}

#[derive(Debug, Clone)]
pub struct WasapiConfig {
    pub sample_rate: u32,
    /// Block size (`OptionDev wdm`); `None` = the device's default period.
    pub frames: Option<usize>,
    pub exclusive: bool,
    /// Test aid (not in VB-Audio Matrix): capture what a *render* endpoint plays (shared mode).
    pub loopback: bool,
    /// Channels handed to / taken from the callback (the device may have more or fewer).
    pub max_channels: usize,
}

/// A running WASAPI stream (one direction); dropping it stops the stream.
pub struct WasapiStream {
    pub info: StreamInfo,
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    blocks: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiStream {
    /// The device went away or returned an error; the stream has stopped.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Relaxed)
    }
}

impl Drop for WasapiStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(crate) struct Setup {
    pub client: IAudioClient,
    pub render: Option<IAudioRenderClient>,
    pub capture: Option<IAudioCaptureClient>,
    pub event: HANDLE,
    pub fmt: Format,
    pub dev_ch: usize,
    pub buffer: usize,
    pub info: StreamInfo,
}

impl WasapiStream {
    pub(crate) fn from_parts(info: StreamInfo, stop: Arc<AtomicBool>, failed: Arc<AtomicBool>, blocks: Arc<AtomicU64>, thread: JoinHandle<()>) -> Self {
        Self { info, stop, failed, blocks, thread: Some(thread) }
    }
}

/// Runs a prepared stream on the current thread until `stop`, then stops and releases it.
pub(crate) fn run_setup(st: Setup, cb: Callback, stop: &AtomicBool, blocks: &AtomicU64, failed: &AtomicBool) {
    if run(&st, cb, stop, blocks).is_err() {
        failed.store(true, Ordering::Release);
    }
    unsafe {
        let _ = st.client.Stop();
        let _ = CloseHandle(st.event);
    }
}

pub fn open(ep: &Endpoint, cfg: &WasapiConfig, cb: Callback) -> Result<WasapiStream, String> {
    let (ep, cfg) = (ep.clone(), cfg.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel();
    let (s, f, b) = (stop.clone(), failed.clone(), blocks.clone());
    let thread = std::thread::Builder::new()
        .name(format!("wasapi-{}", if ep.capture || cfg.loopback { "in" } else { "out" }))
        .spawn(move || {
            let _com = Apartment::mta();
            match setup(&ep, &cfg) {
                Ok(st) => {
                    let _ = tx.send(Ok(st.info.clone()));
                    run_setup(st, cb, &s, &b, &f);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    match rx.recv() {
        Ok(Ok(info)) => Ok(WasapiStream { info, stop, failed, blocks, thread: Some(thread) }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err("WASAPI thread died".into()),
    }
}

fn wave_format(fmt: Format, ch: usize, sr: u32, mask: u32) -> WAVEFORMATEXTENSIBLE {
    let (container, valid, sub) = match fmt {
        Format::F32 => (32, 32, SUBTYPE_FLOAT),
        Format::F64 => (64, 64, SUBTYPE_FLOAT),
        Format::I16 => (16, 16, SUBTYPE_PCM),
        Format::I24 => (24, 24, SUBTYPE_PCM),
        Format::I32 { bits } => (32, if bits == 32 { 24 } else { bits as u16 }, SUBTYPE_PCM),
    };
    let align = (ch * container as usize / 8) as u16;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xFFFE,
            nChannels: ch as u16,
            nSamplesPerSec: sr,
            nAvgBytesPerSec: sr * align as u32,
            nBlockAlign: align,
            wBitsPerSample: container,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: valid },
        dwChannelMask: mask,
        SubFormat: sub,
    }
}

fn hns(frames: usize, sr: u32) -> i64 {
    (10_000_000.0 * frames as f64 / sr as f64 + 0.5) as i64
}

fn setup(ep: &Endpoint, cfg: &WasapiConfig) -> Result<Setup, String> {
    fn e(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
        move |err| format!("{what}: {err}")
    }
    unsafe {
        let wid: Vec<u16> = ep.id.encode_utf16().chain(Some(0)).collect();
        let dev = enumerator().map_err(e("MMDeviceEnumerator"))?.GetDevice(PCWSTR(wid.as_ptr())).map_err(e("GetDevice"))?;
        let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(e("pSelectedDevice->Activate"))?;
        let mix = client.GetMixFormat().map_err(e("pAudioClient->GetMixFormat"))?;
        let dev_ch = (*mix).nChannels as usize;
        let mask = if (*mix).wFormatTag == 0xFFFE { std::ptr::read_unaligned(std::ptr::addr_of!((*(mix as *const WAVEFORMATEXTENSIBLE)).dwChannelMask)) } else { 0 };
        CoTaskMemFree(Some(mix as _));
        let sr = cfg.sample_rate;
        let capture = ep.capture || cfg.loopback;
        let mut frames = match cfg.frames {
            Some(f) if f > 0 => f,
            _ => {
                let mut def = 0i64;
                client.GetDevicePeriod(Some(&mut def), None).map_err(e("GetDevicePeriod"))?;
                ((def as f64 * sr as f64 / 1e7).round() as usize).max(16)
            }
        };
        let event = CreateEventW(None, false, false, None).map_err(e("CreateEventEx"))?;
        // Exclusive when asked for and some format is accepted; otherwise shared (VB-Audio Matrix also
        // falls back to shared when exclusive mode is not allowed).
        let exclusive_fmt = if cfg.exclusive {
            [Format::F32, Format::I32 { bits: 32 }, Format::I24, Format::I16]
                .into_iter()
                .find(|&f| client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wave_format(f, dev_ch, sr, mask).Format, None) == HRESULT(0))
        } else {
            None
        };
        let fmt = if let Some(fmt) = exclusive_fmt {
            let wf = wave_format(fmt, dev_ch, sr, mask);
            let mut aligned = false;
            loop {
                let d = hns(frames, sr);
                match client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, FLAG_EVENT, d, d, &wf.Format, None) {
                    Ok(()) => break,
                    Err(err) if err.code() == E_BUFFER_SIZE_NOT_ALIGNED && !aligned => {
                        frames = client.GetBufferSize().map_err(e("GetBufferSize"))? as usize;
                        aligned = true;
                    }
                    Err(err) if err.code() == E_INVALID_DEVICE_PERIOD && frames < 1024 => {
                        frames = [256, 512, 1024].into_iter().find(|&n| n > frames).unwrap();
                    }
                    Err(err) => return Err(format!("pAudioClient->Initialize: {err}")),
                }
                client = dev.Activate(CLSCTX_ALL, None).map_err(e("pSelectedDevice->Activate"))?;
            }
            fmt
        } else {
            let wf = wave_format(Format::F32, dev_ch, sr, mask);
            let flags = FLAG_EVENT | FLAG_AUTOCONVERT | FLAG_SRC_DEFAULT_QUALITY | if cfg.loopback { FLAG_LOOPBACK } else { 0 };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, hns(2 * frames, sr), 0, &wf.Format, None).map_err(e("pAudioClient->Initialize"))?;
            Format::F32
        };
        let exclusive = exclusive_fmt.is_some();
        client.SetEventHandle(event).map_err(e("pAudioClient->SetEventHandle"))?;
        let buffer = client.GetBufferSize().map_err(e("pAudioClient->GetBufferSize"))? as usize;
        if exclusive || frames > buffer {
            frames = buffer;
        }
        let ch = dev_ch.min(cfg.max_channels);
        let latency = (client.GetStreamLatency().unwrap_or(0) as f64 * sr as f64 / 1e7) as usize + buffer;
        let (render, capture_client) = if capture {
            (None, Some(client.GetService::<IAudioCaptureClient>().map_err(e("pAudioClient->GetService"))?))
        } else {
            (Some(client.GetService::<IAudioRenderClient>().map_err(e("pAudioClient->GetService"))?), None)
        };
        let info = StreamInfo {
            name: ep.name.clone(),
            sample_rate: sr,
            frames,
            inputs: if capture { ch } else { 0 },
            outputs: if capture { 0 } else { ch },
            device_inputs: if capture { dev_ch } else { 0 },
            device_outputs: if capture { 0 } else { dev_ch },
            input_latency: if capture { latency } else { 0 },
            output_latency: if capture { 0 } else { latency },
            format: fmt,
            exclusive,
            input_names: Vec::new(),
            output_names: Vec::new(),
        };
        Ok(Setup { client, render, capture: capture_client, event, fmt, dev_ch, buffer, info })
    }
}

fn run(st: &Setup, mut cb: Callback, stop: &AtomicBool, blocks: &AtomicU64) -> windows::core::Result<()> {
    let (f, ch, bpf) = (st.info.frames, st.info.inputs + st.info.outputs, st.dev_ch * st.fmt.bytes());
    let mut planar = vec![0f32; ch * f];
    let mut acc: Vec<u8> = Vec::with_capacity(4 * st.buffer * bpf);
    let mut task = 0u32;
    let mmcss = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) };
    unsafe {
        if let Some(r) = &st.render {
            // Pre-roll one buffer of silence.
            r.GetBuffer(st.buffer as u32)?;
            r.ReleaseBuffer(st.buffer as u32, BUFFERFLAGS_SILENT)?;
        }
        st.client.Start()?;
    }
    let result = (|| -> windows::core::Result<()> {
        while !stop.load(Ordering::Acquire) {
            if unsafe { WaitForSingleObject(st.event, 200) } != WAIT_OBJECT_0 {
                continue;
            }
            if let Some(r) = &st.render {
                let mut free = if st.info.exclusive { st.buffer } else { st.buffer - unsafe { st.client.GetCurrentPadding()? } as usize };
                while free >= f {
                    planar.fill(0.0);
                    cb(&[], &mut planar, f);
                    unsafe {
                        let p = r.GetBuffer(f as u32)?;
                        st.fmt.interleave(&planar, st.info.outputs, std::slice::from_raw_parts_mut(p, f * bpf), st.dev_ch, f);
                        r.ReleaseBuffer(f as u32, 0)?;
                    }
                    blocks.fetch_add(1, Ordering::Relaxed);
                    free -= f;
                }
            } else if let Some(c) = &st.capture {
                while unsafe { c.GetNextPacketSize()? } > 0 {
                    let (mut data, mut n, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                    unsafe { c.GetBuffer(&mut data, &mut n, &mut flags, None, None)? };
                    let len = n as usize * bpf;
                    if flags & BUFFERFLAGS_SILENT != 0 || data.is_null() {
                        acc.resize(acc.len() + len, 0);
                    } else {
                        acc.extend_from_slice(unsafe { std::slice::from_raw_parts(data, len) });
                    }
                    unsafe { c.ReleaseBuffer(n)? };
                }
                while acc.len() >= f * bpf {
                    st.fmt.deinterleave(&acc[..f * bpf], st.dev_ch, &mut planar, st.info.inputs, f);
                    cb(&planar, &mut [], f);
                    acc.drain(..f * bpf);
                    blocks.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    })();
    if let Ok(h) = mmcss {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(h);
        }
    }
    result
}

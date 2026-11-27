//! Application audio: the programs that currently play audio (audio sessions on the render
//! endpoints) and per-process loopback capture of one program's output
//! (`VAD\Process_Loopback`, Windows 10 build 20348 and later). The program keeps playing to its
//! own device; the capture is a copy.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::mpsc;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::core::{Interface, implement};

use crate::asio::com::Apartment;
use crate::wasapi::{Setup, WasapiStream, run_setup};
use crate::{Callback, Format, StreamInfo};

/// A program with an audio session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioApp {
    /// Executable file name, e.g. `chrome.exe` (the stable identity stored in graphs).
    pub exe: String,
    /// Display name, e.g. `Chrome`.
    pub name: String,
    pub pids: Vec<u32>,
    /// A session is currently playing.
    pub active: bool,
}

/// `chrome.exe` → `Chrome`.
pub fn display_name(exe: &str) -> String {
    let stem = exe.rsplit_once('.').map(|(a, _)| a).unwrap_or(exe);
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => exe.into(),
    }
}

/// The program's own description (version resource `FileDescription`), e.g. "Microsoft Teams".
pub fn describe(pid: u32) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut n = path.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut n);
        windows_sys::Win32::Foundation::CloseHandle(h);
        if ok == 0 {
            return None;
        }
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, buf.as_mut_ptr() as _) == 0 {
            return None;
        }
        let q = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        let lang = if VerQueryValueW(buf.as_ptr() as _, q(r"\VarFileInfo\Translation").as_ptr(), &mut p, &mut len) != 0 && len >= 4 {
            let t = p as *const u16;
            format!("{:04x}{:04x}", *t, *t.add(1))
        } else {
            "040904b0".into()
        };
        if VerQueryValueW(buf.as_ptr() as _, q(&format!(r"\StringFileInfo\{lang}\FileDescription")).as_ptr(), &mut p, &mut len) == 0 || len == 0 {
            return None;
        }
        let s = std::slice::from_raw_parts(p as *const u16, len as usize);
        let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        let d = String::from_utf16_lossy(&s[..n]).trim().to_string();
        (!d.is_empty()).then_some(d)
    }
}

/// pid → (parent pid, exe name) for all processes.
fn processes() -> HashMap<u32, (u32, String)> {
    let mut m = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return m };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            m.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    m
}

/// Programs with an audio session on any render endpoint (this process excluded), by exe name.
pub fn list_apps() -> Vec<AudioApp> {
    let _com = Apartment::mta();
    let procs = processes();
    let me = std::process::id();
    let mut apps: Vec<AudioApp> = Vec::new();
    unsafe {
        let Ok(en): windows::core::Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return apps };
        let Ok(list) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return apps };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            let Ok(m) = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(se) = m.GetSessionEnumerator() else { continue };
            for k in 0..se.GetCount().unwrap_or(0) {
                let Ok(c) = se.GetSession(k) else { continue };
                let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
                let pid = c2.GetProcessId().unwrap_or(0);
                if pid == 0 || pid == me {
                    continue;
                }
                let Some((_, exe)) = procs.get(&pid) else { continue };
                let active = c.GetState().map(|s| s == AudioSessionStateActive).unwrap_or(false);
                match apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(exe)) {
                    Some(a) => {
                        if !a.pids.contains(&pid) {
                            a.pids.push(pid);
                        }
                        a.active |= active;
                    }
                    None => apps.push(AudioApp { exe: exe.clone(), name: describe(pid).unwrap_or_else(|| display_name(exe)), pids: vec![pid], active }),
                }
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// Programs with a visible top-level window (for adding an application that has not played
/// audio yet), by exe name; this process excluded.
pub fn list_windowed() -> Vec<AudioApp> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible};
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(h) != 0 && GetWindowTextLengthW(h) > 0 {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, &mut pid);
                (*(l as *mut Vec<u32>)).push(pid);
            }
        }
        1
    }
    let mut pids: Vec<u32> = Vec::new();
    unsafe { EnumWindows(Some(cb), &mut pids as *mut Vec<u32> as LPARAM) };
    let procs = processes();
    let me = std::process::id();
    let mut apps: Vec<AudioApp> = Vec::new();
    for pid in pids {
        if pid == me {
            continue;
        }
        let Some((_, exe)) = procs.get(&pid) else { continue };
        if exe.eq_ignore_ascii_case("explorer.exe") || exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") || exe.eq_ignore_ascii_case("TextInputHost.exe") {
            continue;
        }
        match apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(exe)) {
            Some(a) => {
                if !a.pids.contains(&pid) {
                    a.pids.push(pid);
                }
            }
            None => apps.push(AudioApp { exe: exe.clone(), name: describe(pid).unwrap_or_else(|| display_name(exe)), pids: vec![pid], active: false }),
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// The process to capture for `exe`: the top-most process of that name above any process that
/// has an audio session (captured with its whole tree), else the first running instance.
pub fn target_pid(exe: &str) -> Option<u32> {
    let procs = processes();
    let root = |mut pid: u32| {
        for _ in 0..64 {
            match procs.get(&pid) {
                Some(&(parent, _)) if procs.get(&parent).is_some_and(|(_, e)| e.eq_ignore_ascii_case(exe)) && parent != pid => pid = parent,
                _ => break,
            }
        }
        pid
    };
    if let Some(a) = list_apps().into_iter().find(|a| a.exe.eq_ignore_ascii_case(exe)) {
        return a.pids.first().map(|&p| root(p));
    }
    procs.iter().find(|(_, (_, e))| e.eq_ignore_ascii_case(exe)).map(|(&p, _)| root(p))
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completed(HANDLE);

impl IActivateAudioInterfaceCompletionHandler_Impl for Completed_Impl {
    fn ActivateCompleted(&self, _op: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        unsafe { SetEvent(self.0) }
    }
}

/// `PROPVARIANT` holding a `VT_BLOB` (layout of the Win32 structure on 64-bit Windows).
#[repr(C)]
struct BlobVariant {
    vt: u16,
    reserved: [u16; 3],
    size: u32,
    data: *const u8,
    _pad: usize,
}

const VT_BLOB: u16 = 65;

fn setup_process(pid: u32, exe: &str, sample_rate: u32, frames: usize) -> Result<Setup, String> {
    let e = |what: &'static str| move |err: windows::core::Error| format!("{what}: {err}");
    unsafe {
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
            },
        };
        let pv = BlobVariant { vt: VT_BLOB, reserved: [0; 3], size: std::mem::size_of_val(&params) as u32, data: &params as *const _ as *const u8, _pad: 0 };
        let done = CreateEventW(None, false, false, None).map_err(e("CreateEvent"))?;
        let handler: IActivateAudioInterfaceCompletionHandler = Completed(done).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&pv as *const BlobVariant as *const PROPVARIANT), &handler);
        let op = match op {
            Ok(op) => op,
            Err(err) => {
                let _ = CloseHandle(done);
                return Err(format!("ActivateAudioInterfaceAsync: {err}"));
            }
        };
        let waited = WaitForSingleObject(done, 5000);
        let _ = CloseHandle(done);
        if waited != WAIT_OBJECT_0 {
            return Err("process loopback activation timed out".into());
        }
        let (mut hr, mut unk) = (windows::core::HRESULT(0), None);
        op.GetActivateResult(&mut hr, &mut unk).map_err(e("GetActivateResult"))?;
        hr.ok().map_err(e("process loopback activation"))?;
        let client: IAudioClient = unk.ok_or("no audio client")?.cast().map_err(e("IAudioClient"))?;
        let wf = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: sample_rate, nAvgBytesPerSec: sample_rate * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
        let flags = 0x0002_0000 | 0x0004_0000 | 0x8000_0000 | 0x0800_0000; // loopback | event | autoconvert | SRC quality
        let hns = (10_000_000.0 * (4 * frames) as f64 / sample_rate as f64) as i64;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, hns, 0, &wf, None).map_err(e("pAudioClient->Initialize"))?;
        let event = CreateEventW(None, false, false, None).map_err(e("CreateEvent"))?;
        client.SetEventHandle(event).map_err(e("pAudioClient->SetEventHandle"))?;
        let buffer = client.GetBufferSize().map_err(e("pAudioClient->GetBufferSize"))? as usize;
        let capture = client.GetService::<IAudioCaptureClient>().map_err(e("pAudioClient->GetService"))?;
        let info = StreamInfo {
            name: display_name(exe),
            sample_rate,
            frames,
            inputs: 2,
            outputs: 0,
            device_inputs: 2,
            device_outputs: 0,
            input_latency: buffer,
            output_latency: 0,
            format: Format::F32,
            exclusive: false,
            input_names: vec!["L".into(), "R".into()],
            output_names: Vec::new(),
        };
        Ok(Setup { client, render: None, capture: Some(capture), event, fmt: Format::F32, dev_ch: 2, buffer, info })
    }
}

/// Captures the audio of program `exe` (stereo float at `sample_rate`, blocks of `frames`).
pub fn open_process(exe: &str, sample_rate: u32, frames: usize, cb: Callback) -> Result<WasapiStream, String> {
    let pid = target_pid(exe).ok_or_else(|| format!("{exe} is not running"))?;
    let exe = exe.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel();
    let (s, f, b) = (stop.clone(), failed.clone(), blocks.clone());
    let thread = std::thread::Builder::new()
        .name(format!("app-{exe}"))
        .spawn(move || {
            let _com = Apartment::mta();
            match setup_process(pid, &exe, sample_rate, frames) {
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
        Ok(Ok(info)) => Ok(WasapiStream::from_parts(info, stop, failed, blocks, thread)),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err("capture thread died".into()),
    }
}

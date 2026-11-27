//! Lists the audio sessions (process, state) on endpoints whose name contains a filter.
//! `sessions "<name filter>"`
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::Interface;

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        for e in nm_audio::wasapi::list().iter().filter(|e| e.name.to_lowercase().contains(&filter)) {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let w: Vec<u16> = e.id.encode_utf16().chain(Some(0)).collect();
            let d = en.GetDevice(windows::core::PCWSTR(w.as_ptr())).unwrap();
            let m: IAudioSessionManager2 = d.Activate(CLSCTX_ALL, None).unwrap();
            let list = m.GetSessionEnumerator().unwrap();
            let n = list.GetCount().unwrap();
            let mut s = Vec::new();
            for i in 0..n {
                let c = list.GetSession(i).unwrap();
                let c2: IAudioSessionControl2 = c.cast().unwrap();
                let pid = c2.GetProcessId().unwrap_or(0);
                let st = c.GetState().map(|x| x.0).unwrap_or(-1);
                s.push(format!("pid {pid} state {st}"));
            }
            println!("{} {}: {}", if e.capture { "in " } else { "out" }, e.name, if s.is_empty() { "-".into() } else { s.join(", ") });
        }
    }
}

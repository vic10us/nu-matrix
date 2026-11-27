//! Renders a 0.25-amplitude 1 kHz tone to a render endpoint and captures it back in loopback mode.
//! `wdm_loop "<render endpoint name>" [seconds] [dc-level]` (a DC level replaces the tone)
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use nm_audio::wasapi::{self, WasapiConfig};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let eps = wasapi::list();
    let ep = wasapi::find(&eps, &args[1], false).expect("endpoint").clone();
    println!("endpoint volume/mute {:?}", volume(&ep.id));
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2);
    let peak = Arc::new(AtomicU32::new(0));
    let p2 = peak.clone();
    let mut phase = 0f32;
    let level: f32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let out = wasapi::open(&ep, &WasapiConfig { sample_rate: 48_000, frames: Some(480), exclusive: false, max_channels: 2, loopback: false },
        Box::new(move |_i: &[f32], o: &mut [f32], n: usize| {
            for t in 0..n {
                o[t] = if level > 0.0 { level } else { 0.25 * (phase * std::f32::consts::TAU).sin() };
                phase = (phase + 1000.0 / 48_000.0).fract();
            }
        })).expect("render");
    let cap = wasapi::open(&ep, &WasapiConfig { sample_rate: 48_000, frames: Some(480), exclusive: false, max_channels: 2, loopback: true },
        Box::new(move |i: &[f32], _o: &mut [f32], n: usize| {
            let m = i[..n].iter().fold(0f32, |m, x| m.max(x.abs()));
            p2.fetch_max(m.to_bits(), Ordering::Relaxed);
        })).expect("loopback");
    println!("render {:?}\ncapture {:?}", out.info, cap.info);
    std::thread::sleep(std::time::Duration::from_secs(secs));
    println!("render blocks {} capture blocks {} peak ch1 {:.6}", out.blocks(), cap.blocks(), f32::from_bits(peak.load(Ordering::Relaxed)));
}

#[allow(dead_code)]
fn volume(id: &str) -> (f32, bool) {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
        let w: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        let d = en.GetDevice(windows::core::PCWSTR(w.as_ptr())).unwrap();
        let v: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None).unwrap();
        (v.GetMasterVolumeLevelScalar().unwrap(), v.GetMute().unwrap().as_bool())
    }
}

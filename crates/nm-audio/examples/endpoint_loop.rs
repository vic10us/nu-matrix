//! Plays a DC level into one render endpoint and reports the peak captured from a capture
//! endpoint (shared mode). Used to test a path through an engine between two Windows endpoints.
//! `endpoint_loop "<render name>" "<capture name>" <seconds> <level>`
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use nm_audio::wasapi::{self, WasapiConfig};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let eps = wasapi::list();
    let out = wasapi::find(&eps, &a[1], false).expect("render endpoint").clone();
    let inp = wasapi::find(&eps, &a[2], true).expect("capture endpoint").clone();
    let secs: u64 = a[3].parse().unwrap();
    let level: f32 = a[4].parse().unwrap();
    let peak = Arc::new(AtomicU32::new(0));
    let p2 = peak.clone();
    let cfg = |loopback| WasapiConfig { sample_rate: 48_000, frames: Some(480), exclusive: false, max_channels: 2, loopback };
    let r = wasapi::open(&out, &cfg(false), Box::new(move |_i: &[f32], o: &mut [f32], n: usize| o[..n].fill(level))).expect("render");
    let c = wasapi::open(&inp, &cfg(false), Box::new(move |i: &[f32], _o: &mut [f32], n: usize| {
        let m = i[..n].iter().fold(0f32, |m, x| m.max(x.abs()));
        p2.fetch_max(m.to_bits(), Ordering::Relaxed);
    }))
    .expect("capture");
    std::thread::sleep(std::time::Duration::from_secs(secs));
    println!("render {} blocks, capture {} blocks, peak ch1 {:.6}", r.blocks(), c.blocks(), f32::from_bits(peak.load(Ordering::Relaxed)));
}

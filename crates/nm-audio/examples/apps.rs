//! Lists programs with audio sessions; `apps <exe> [seconds]` captures one with process loopback
//! and prints its peak level per second.
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    for a in nm_audio::process::list_apps() {
        println!("{:<28} {:<20} pids {:?} {}", a.exe, a.name, a.pids, if a.active { "playing" } else { "" });
    }
    let Some(exe) = args.get(1) else { return };
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let peak = Arc::new(AtomicU32::new(0));
    let p = peak.clone();
    let s = nm_audio::process::open_process(exe, 48_000, 480, Box::new(move |i: &[f32], _o: &mut [f32], _n| {
        let m = i.iter().fold(0f32, |m, v| m.max(v.abs()));
        p.fetch_max(m.to_bits(), Ordering::Relaxed);
    }));
    match s {
        Ok(s) => {
            println!("capturing {} ({} Hz, {} frames)", s.info.name, s.info.sample_rate, s.info.frames);
            for _ in 0..secs {
                std::thread::sleep(std::time::Duration::from_secs(1));
                println!("peak {:.4} blocks {}", f32::from_bits(peak.swap(0, Ordering::Relaxed)), s.blocks());
            }
        }
        Err(e) => println!("error: {e}"),
    }
}

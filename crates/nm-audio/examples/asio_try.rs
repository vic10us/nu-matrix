//! Tries to open a registered ASIO driver by name a few times and reports the result.
//! `asio_try "<driver name>" [attempts] [interval ms]`
use nm_audio::asio::{self, AsioConfig};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let attempts: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(6);
    let gap: u64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(2000);
    let dev = asio::list().into_iter().find(|d| d.name == a[1]).expect("driver not registered");
    println!("{} {} {}", dev.name, dev.clsid.to_braced(), dev.dll.display());
    for k in 0..attempts {
        let cfg = AsioConfig { sample_rate: None, frames: None, max_inputs: 128, max_outputs: 128 };
        match asio::open(&dev, &cfg, Box::new(|_i: &[f32], _o: &mut [f32], _n: usize| {})) {
            Ok(s) => {
                println!("attempt {k}: opened: {:?}", s.info);
                std::thread::sleep(std::time::Duration::from_secs(2));
                println!("switches in 2 s: {}", s.switches());
                return;
            }
            Err(e) => println!("attempt {k}: {e}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(gap));
    }
}

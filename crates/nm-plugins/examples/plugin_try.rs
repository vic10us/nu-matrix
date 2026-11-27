//! Probes every plugin file in the standard folders (in-process) and runs each plugin offline on
//! a 1 kHz sine at 0.25: prints format, buses, latency, output peak and state size, then restores
//! the state into a second instance. `plugin_try [name filter]`
fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    let (sr, f) = (48_000u32, 480usize);
    for b in nm_plugins::find_candidates(&nm_plugins::default_dirs()) {
        if !b.to_string_lossy().to_lowercase().contains(&filter) {
            continue;
        }
        let infos = match nm_plugins::probe(&b) {
            Ok(v) => v,
            Err(e) => {
                if e != nm_plugins::vst2::NOT_A_PLUGIN {
                    println!("{}: {e}", b.display());
                }
                continue;
            }
        };
        for info in infos {
            print!("[{}] {} | {} | in {} sc {} out {} | ", info.format.label(), info.name, info.vendor, info.inputs, info.sidechain, info.outputs);
            let p = match nm_plugins::instantiate(&info, sr, f, &[], &[]) {
                Ok(p) => p,
                Err(e) => {
                    println!("error: {e}");
                    continue;
                }
            };
            let sine: Vec<f32> = (0..f).map(|t| 0.25 * (t as f32 * 2.0 * std::f32::consts::PI * 1000.0 / sr as f32).sin()).collect();
            let (mut l, mut r) = (vec![0f32; f], vec![0f32; f]);
            let (mut peak, mut ok) = (0f32, true);
            let dsp = p.dsp();
            for _ in 0..100 {
                let mut d = dsp.lock().unwrap();
                ok &= d.process(&[&sine, &sine], &mut [&mut l, &mut r], f);
                peak = l.iter().chain(r.iter()).fold(0f32, |m, v| m.max(v.abs()));
            }
            let (cs, ks) = p.state();
            print!("latency {} | ok {ok} | out peak {peak:.4} | state {}+{} bytes", p.latency(), cs.len(), ks.len());
            match nm_plugins::instantiate(&info, sr, f, &cs, &ks) {
                Ok(p2) => println!(" | restored {}", if p2.state().0 == cs { "identical" } else { "differs" }),
                Err(e) => println!(" | restore error: {e}"),
            }
        }
    }
}

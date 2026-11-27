//! Opens one plugin of each format with its editor on a worker thread that runs its own message
//! loop (as the app's plugin-host thread does), checks the windows exist, then closes them.
//! `editor_thread [name filter]` (default: "Pro-Q 4")
use std::time::{Duration, Instant};

fn main() {
    let filter = std::env::args().nth(1).unwrap_or("Pro-Q 4".into()).to_lowercase();
    let t = std::thread::spawn(move || {
        unsafe { windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null_mut()) };
        let mut open = Vec::new();
        for b in nm_plugins::find_candidates(&nm_plugins::default_dirs()) {
            let Ok(infos) = nm_plugins::probe(&b) else { continue };
            for info in infos.into_iter().filter(|i| i.name.to_lowercase().contains(&filter)) {
                if open.iter().any(|(f, _): &(nm_plugins::Format, _)| *f == info.format) {
                    continue;
                }
                let t0 = Instant::now();
                let mut p = match nm_plugins::instantiate(&info, 48_000, 480, &[], &[]) {
                    Ok(p) => p,
                    Err(e) => {
                        println!("{} {}: {e}", info.format.label(), info.name);
                        continue;
                    }
                };
                let r = p.open_editor(0, &format!("{} {}", info.name, info.format.label()), false);
                println!("{} {}: loaded in {:?}, editor {:?}, open {}", info.format.label(), info.name, t0.elapsed(), r, p.editor_open());
                open.push((info.format, p));
            }
        }
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(2) {
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::*;
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for (_, p) in open.iter_mut() {
                p.poll();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let still: Vec<bool> = open.iter().map(|(_, p)| p.editor_open()).collect();
        println!("editors still open after 2 s of message pumping: {still:?}");
        for (_, p) in open.iter_mut() {
            p.close_editor();
        }
        drop(open);
        println!("closed and released");
    });
    t.join().unwrap();
}

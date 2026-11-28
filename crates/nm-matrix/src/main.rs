//! nu-matrix headless engine (no window): the same runtime as the app.
//!
//! `nm-matrix [--settings FILE] [--sr 48000] [--frames 512] [--mapping-prefix P] [--port N]
//!            [--seconds S] [--asio-dll {CLSID}=PATH]... [--wdm-exclusive-in] [--wdm-exclusive-out]
//!            [--wdm-loopback] [--mcp | --mcp-port N]` (`--wdm-loopback`, a test aid: WIN*.IN slots
//!            capture a render endpoint in loopback mode)
//! `nm-matrix --list-devices`
//!
//! Without `--settings` a minimal configuration is used (internal clock, VASIO8);
//! `--startup` uses the app's startup configuration instead (see `nm_runtime::paths`). The
//! headless engine never writes settings files. ASIO drivers that a running VB-Audio Matrix is
//! configured with are never opened.
//!
//! MCP: `--mcp` serves the Model Context Protocol on stdin / stdout (for clients that start the
//! server; output goes to stderr then, and the engine stops when stdin closes); `--mcp-port N`
//! serves it over HTTP on `http://127.0.0.1:N/mcp`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nm_runtime::{Options, Runtime, Source, remote};

/// Status output: stdout, or stderr when stdout carries the MCP protocol.
macro_rules! say {
    ($stdio:expr, $($t:tt)*) => {
        if $stdio { eprintln!($($t)*) } else { println!($($t)*) }
    };
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn list_devices() {
    for d in nm_audio::mme::list() {
        println!("MME {}  {:<44} {} ch", if d.capture { "in " } else { "out" }, d.name, d.channels);
    }
    for d in nm_audio::asio::list() {
        println!("ASIO     {:<44} {}", d.name, d.clsid.to_braced());
    }
    for e in nm_audio::wasapi::list() {
        println!("WDM {}  {:<60} {} ch, mix {} Hz", if e.capture { "in " } else { "out" }, e.name, e.channels, e.mix_rate);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list-devices") {
        return list_devices();
    }
    let has = |f: &str| args.iter().any(|a| a == f);
    let mut opts = Options {
        sample_rate: arg(&args, "--sr").and_then(|v| v.parse().ok()).unwrap_or(48_000),
        mapping_prefix: arg(&args, "--mapping-prefix").unwrap_or_default(),
        exclusive: (has("--wdm-exclusive-in"), has("--wdm-exclusive-out")),
        extra_asio: nm_runtime::devices::extra_asio(&args),
        loopback: has("--wdm-loopback"),
        ..Options::default()
    };
    if let Some(f) = arg(&args, "--frames").and_then(|v| v.parse().ok()) {
        opts.clock_frames = f;
    }
    let mcp_stdio = has("--mcp");
    let mcp_port: Option<u16> = arg(&args, "--mcp-port").and_then(|v| v.parse().ok());
    let seconds: Option<f64> = arg(&args, "--seconds").and_then(|v| v.parse().ok());

    let mut rt = match arg(&args, "--settings") {
        Some(p) => {
            let s = nm_persist::Settings::from_xml(&std::fs::read_to_string(&p).expect("read settings")).expect("parse settings");
            let mut rt = Runtime::new(s, opts, nm_runtime::paths::app_dir());
            rt.log.push(Source::Syst, &format!("Loaded the settings given on the command line: {p}"));
            rt
        }
        None if has("--startup") => Runtime::load_startup(opts),
        None => {
            let mut rt = Runtime::new(nm_persist::Settings::from_xml(nm_runtime::DEFAULT_SETTINGS).unwrap(), opts, nm_runtime::paths::app_dir());
            rt.log.push(Source::Syst, "Load Default Config (no --settings given)");
            rt
        }
    };
    rt.start();
    let (port, stream) = match arg(&args, "--port").and_then(|v| v.parse::<u16>().ok()) {
        Some(p) => (Some(p), remote::configured(&rt.settings).map_or("Command1".to_string(), |c| c.1)),
        None => match remote::configured(&rt.settings) {
            Some((p, s)) => (Some(p), s),
            None => (None, String::new()),
        },
    };
    for (s, st) in rt.status.iter().enumerate() {
        if st.running || st.error.is_some() {
            let d = &nm_core::SLOTS[s];
            match &st.error {
                Some(e) if !st.running => say!(mcp_stdio, "{}: {e}", d.uniq),
                _ => say!(
                    mcp_stdio,
                    "{}{}: {:?} {} Hz, {} frames, {}/{} ch{}",
                    d.uniq,
                    if st.master { " (master)" } else { "" },
                    st.device,
                    st.sample_rate,
                    st.frames,
                    st.inputs,
                    st.outputs,
                    st.error.as_ref().map_or(String::new(), |e| format!(" ({e})"))
                ),
            }
        }
    }
    let i = rt.info.clone();
    say!(mcp_stdio, "engine: {} Hz, {} frames, clock {}, matrix {}x{}, {} active points", i.sample_rate, i.frames, i.master.map_or("internal", |m| nm_core::SLOTS[m].uniq), i.inputs, i.outputs, i.points);
    let mut printed = rt.log.lines.len();
    let rt = Arc::new(Mutex::new(rt));
    let remote = port.map(|p| {
        let r = remote::spawn(rt.clone(), p, stream.clone()).expect("bind VBAN port");
        say!(mcp_stdio, "VBAN-TEXT: listening on UDP {p}, stream {stream:?}");
        r
    });

    let mcp_server = Arc::new(nm_mcp::Server::new(rt.clone(), None));
    let mcp_http = mcp_port.map(|p| {
        let h = nm_mcp::http::spawn(mcp_server.clone(), p).expect("bind the MCP port");
        say!(mcp_stdio, "MCP: listening on {}", h.url());
        h
    });
    let mcp = mcp_stdio.then(|| nm_mcp::stdio::spawn(mcp_server.clone()));

    let midi = {
        let r = rt.lock().unwrap();
        let c = nm_runtime::midi::configured(&r);
        [&c.0, &c.1, &c.2].iter().any(|n| !n.is_empty() && *n != "-")
    }
    .then(|| nm_runtime::midi::spawn(rt.clone()));
    if let Some(m) = &midi {
        for e in &m.errors {
            eprintln!("{e}");
        }
    }

    let start = Instant::now();
    while seconds.is_none_or(|s| start.elapsed().as_secs_f64() < s) {
        std::thread::sleep(Duration::from_millis(100));
        let mut r = rt.lock().unwrap();
        r.poll_devices();
        for l in &r.log.lines[printed.min(r.log.lines.len())..] {
            say!(mcp_stdio, "{l}");
        }
        printed = r.log.lines.len();
        if r.shutdown_requested || mcp.as_ref().is_some_and(|t| t.is_finished()) {
            break;
        }
    }
    drop(remote);
    drop(mcp_http);
    drop(midi);
    let mut r = rt.lock().unwrap();
    let cycles = r.meters.cycles.load(std::sync::atomic::Ordering::Relaxed);
    r.stop();
    say!(mcp_stdio, "stopped after {cycles} cycles ({:.2} s)", start.elapsed().as_secs_f64());
}

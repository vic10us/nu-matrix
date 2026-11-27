//! Virtual-ASIO probe: acts as the matrix engine (nm-ipc `Server`) and as an ASIO host for a
//! driver DLL loaded by path, then reports every IASIO answer and streams a test signal through a
//! pass-through host to verify the shared-memory protocol end to end.
//!
//! `nm-probe <driver.dll> <VASIO-uniq> <clsid> [mapping-name]`
//! `nm-probe --attach <driver.dll> <VASIO-uniq> <clsid>`: no engine of our own; attach a silent
//! host to whatever engine already serves the block (e.g. VB-Audio Matrix) and report.
//! The default mapping name is VB-Audio Matrix's (`VBVASIOClientV2{…}`): only use it while no other
//! engine serves that virtual device.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use nm_asio::host::Driver;
use nm_asio::*;
use nm_ipc::{Mapping, SampleType, Server, Variant};

const SR: i32 = 48_000;
const FRAMES: usize = 256;

static INFOS: AtomicPtr<AsioBufferInfo> = AtomicPtr::new(std::ptr::null_mut());
static NCH: AtomicI32 = AtomicI32::new(0);
static SWITCHES: AtomicU32 = AtomicU32::new(0);
static LAST_MSG: AtomicI32 = AtomicI32::new(0);
static RT_FRAMES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(FRAMES);
/// Tone host (attach mode, PROBE_TONE=1): output channel 0 = 0.25 DC; peak of input channel 1 is
/// recorded (bits of an f32) to verify routing through an engine.
static TONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PEAK_IN1: AtomicU32 = AtomicU32::new(0);
/// Silent host: outputs zeros (safe against a live engine whose outputs reach real devices).
static SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Pass-through host: copy every input channel to the output channel with the same number.
unsafe extern "C" fn buffer_switch(index: i32, _direct: AsioBool) {
    let n = NCH.load(Ordering::Acquire) as usize;
    let infos = unsafe { std::slice::from_raw_parts(INFOS.load(Ordering::Acquire), n * 2) };
    for ch in 0..n {
        let (i, o) = (&infos[ch], &infos[n + ch]);
        unsafe {
            let rt = RT_FRAMES.load(Ordering::Relaxed);
            if TONE.load(Ordering::Relaxed) {
                let out = std::slice::from_raw_parts_mut(o.buffers[index as usize] as *mut f32, rt);
                out.fill(if ch == 0 { 0.25 } else { 0.0 });
                if ch == 1 {
                    let inp = std::slice::from_raw_parts(i.buffers[index as usize] as *const f32, rt);
                    let peak = inp.iter().fold(0f32, |m, x| m.max(x.abs()));
                    PEAK_IN1.store(peak.to_bits(), Ordering::Release);
                }
            } else if SILENT.load(Ordering::Relaxed) {
                std::ptr::write_bytes(o.buffers[index as usize] as *mut u32, 0, RT_FRAMES.load(Ordering::Relaxed));
            } else {
                std::ptr::copy_nonoverlapping(i.buffers[index as usize] as *const u32, o.buffers[index as usize] as *mut u32, FRAMES);
            }
        }
    }
    SWITCHES.fetch_add(1, Ordering::AcqRel);
}

unsafe extern "C" fn buffer_switch_time_info(p: *mut AsioTime, index: i32, direct: AsioBool) -> *mut AsioTime {
    unsafe { buffer_switch(index, direct) };
    p
}

unsafe extern "C" fn sr_changed(_sr: f64) {}

unsafe extern "C" fn asio_message(selector: i32, value: i32, _m: *mut std::ffi::c_void, _o: *mut f64) -> i32 {
    LAST_MSG.store(selector, Ordering::Release);
    match selector {
        msg::SELECTOR_SUPPORTED => matches!(value, msg::SUPPORTS_TIME_INFO | msg::RESET_REQUEST | msg::ENGINE_VERSION) as i32,
        msg::ENGINE_VERSION => 2,
        msg::SUPPORTS_TIME_INFO => 1,
        _ => 0,
    }
}

static CALLBACKS: AsioCallbacks = AsioCallbacks {
    buffer_switch: Some(buffer_switch),
    sample_rate_did_change: Some(sr_changed),
    asio_message: Some(asio_message),
    buffer_switch_time_info: Some(buffer_switch_time_info),
};

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--attach") {
        args.remove(1);
        return attach(&args);
    }
    if args.len() < 4 {
        eprintln!("usage: nm-probe <driver.dll> <VASIO-uniq> <clsid> [mapping-name]");
        std::process::exit(2);
    }
    let dll = PathBuf::from(&args[1]);
    let variant: &'static Variant = Variant::by_uniq(&args[2]).expect("unknown variant");
    let clsid = Guid::parse(&args[3]).expect("bad clsid");
    let name = args.get(4).cloned().unwrap_or_else(|| variant.mapping_name());

    // Engine side first, exactly as Matrix does when the virtual device is online.
    let map = Mapping::open_named(variant, &name, true).expect("mapping");
    let block = map.block();
    let server = Server::new(block, SR, FRAMES as i32, SampleType::Float32);
    println!("engine: mapping {name} created={} size=0x{:x}", map.created(), variant.mapping_size());

    let drv = Driver::load(&dll, clsid).expect("load driver");
    let ok = drv.init();
    println!("init={ok} name={:?} version={} error={:?}", drv.name(), drv.version(), drv.error_message());
    println!("channels={:?} latencies={:?} buffer_size={:?}", drv.channels(), drv.latencies(), drv.buffer_size());
    println!("sample_rate={:?}", drv.sample_rate());
    for sr in [32000.0, 44100.0, 48000.0, 96000.0, 22050.0] {
        println!("can_sample_rate({sr})={} set_sample_rate({sr})={}", drv.can_sample_rate(sr), drv.set_sample_rate(sr));
    }
    let (e, cs) = drv.clock_sources();
    println!("clock_sources e={e} {:?}", cs.iter().map(|c| (c.index, c.associated_channel, c.associated_group, c.is_current_source, cstr(&c.name))).collect::<Vec<_>>());
    for (ch, inp) in [(0, true), (variant.channels as i32 - 1, false), (variant.channels as i32, true)] {
        let (e, ci) = drv.channel_info(ch, inp);
        println!("channel_info({ch},{inp}) e={e} active={} group={} type={} name={:?}", ci.is_active, ci.channel_group, ci.sample_type, cstr(&ci.name));
    }
    for sel in [1, 2, 3, 10, 11, 99] {
        println!("future({sel})={}", drv.future(sel));
    }
    println!("output_ready={}", drv.output_ready());
    if !ok {
        return;
    }

    // Stream: buffers for every channel, pass-through host.
    let n = variant.channels.min(8);
    let mut infos: Vec<AsioBufferInfo> = (0..n)
        .map(|c| AsioBufferInfo { is_input: 1, channel_num: c as i32, buffers: [std::ptr::null_mut(); 2] })
        .chain((0..n).map(|c| AsioBufferInfo { is_input: 0, channel_num: c as i32, buffers: [std::ptr::null_mut(); 2] }))
        .collect();
    let infos: &'static mut [AsioBufferInfo] = Box::leak(infos.split_off(0).into_boxed_slice());
    let e = unsafe { drv.create_buffers(infos, FRAMES as i32, &CALLBACKS) };
    INFOS.store(infos.as_mut_ptr(), Ordering::Release);
    NCH.store(n as i32, Ordering::Release);
    let (e2, ci) = drv.channel_info(0, true);
    println!("create_buffers={e} channel_info(0,in) after: e={e2} active={}", ci.is_active);
    println!("start={}", drv.start());

    // Engine loop: send a distinct ramp per channel, collect the echo.
    let signal = |blk: usize| -> Vec<f32> {
        (0..variant.channels * FRAMES).map(|k| ((blk * 7919 + k) % 1000) as f32 / 1000.0 - 0.5).collect()
    };
    let mut sent = Vec::new();
    let mut received = Vec::new();
    let t0 = Instant::now();
    let mut blk = 0;
    while t0.elapsed() < Duration::from_millis(1500) && received.len() < 40 {
        if server.send(&signal(blk), variant.channels, FRAMES, SR) > 0 {
            sent.push(blk);
            blk += 1;
        }
        let mut out = vec![0f32; variant.channels * FRAMES];
        if server.receive(&mut out, variant.channels, FRAMES, SR) > 0 {
            received.push(out);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("stop={}", drv.stop());
    println!("dispose_buffers={}", drv.dispose_buffers());

    // Each received block must equal one sent block on the streamed channels (silence elsewhere).
    let mut matched = 0;
    for out in &received {
        if let Some(b) = sent.iter().find(|&&b| {
            let s = signal(b);
            (0..n).all(|ch| out[ch * FRAMES..(ch + 1) * FRAMES] == s[ch * FRAMES..(ch + 1) * FRAMES])
        }) {
            let _ = b;
            matched += 1;
        }
    }
    let order_ok = received.iter().zip(sent.iter()).all(|(out, &b)| out[..FRAMES] == signal(b)[..FRAMES]);
    println!(
        "stream: sent={} received={} matched={} in_order={} buffer_switches={} last_asio_message={}",
        sent.len(),
        received.len(),
        matched,
        order_ok,
        SWITCHES.load(Ordering::Acquire),
        LAST_MSG.load(Ordering::Acquire)
    );
    server.stop();
}

/// Attaches a silent ASIO host to an engine that is already running.
fn attach(args: &[String]) {
    SILENT.store(true, Ordering::Release);
    TONE.store(std::env::var("PROBE_TONE").is_ok(), Ordering::Release);
    let hold: u64 = std::env::var("PROBE_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let dll = PathBuf::from(&args[1]);
    let variant: &'static Variant = Variant::by_uniq(&args[2]).expect("unknown variant");
    let clsid = Guid::parse(&args[3]).expect("bad clsid");
    let drv = Driver::load(&dll, clsid).expect("load driver");
    println!("init={} name={:?}", drv.init(), drv.name());
    let (_, bs) = drv.buffer_size();
    println!("sample_rate={:?} buffer_size={:?} latencies={:?}", drv.sample_rate(), bs, drv.latencies());
    let frames = bs[2] as usize;
    RT_FRAMES.store(frames, Ordering::Release);
    let n = variant.channels.min(8);
    let mut infos: Vec<AsioBufferInfo> = (0..n)
        .map(|c| AsioBufferInfo { is_input: 1, channel_num: c as i32, buffers: [std::ptr::null_mut(); 2] })
        .chain((0..n).map(|c| AsioBufferInfo { is_input: 0, channel_num: c as i32, buffers: [std::ptr::null_mut(); 2] }))
        .collect();
    let infos: &'static mut [AsioBufferInfo] = Box::leak(infos.split_off(0).into_boxed_slice());
    let e = unsafe { drv.create_buffers(infos, frames as i32, &CALLBACKS) };
    INFOS.store(infos.as_mut_ptr(), Ordering::Release);
    NCH.store(n as i32, Ordering::Release);
    println!("create_buffers={e} start={}", drv.start());
    std::thread::sleep(Duration::from_secs(hold));
    println!("stop={} dispose={}", drv.stop(), drv.dispose_buffers());
    println!("peak input ch2 = {:.6}", f32::from_bits(PEAK_IN1.load(Ordering::Acquire)));
    let sw = SWITCHES.load(Ordering::Acquire);
    let sr = drv.sample_rate().1;
    println!("buffer_switches in {hold} s = {sw} (expected ≈ {:.0} at {sr} Hz / {frames})", hold as f64 * sr / frames as f64);
}

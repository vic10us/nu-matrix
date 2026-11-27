//! Physical device slots (`AMDevice`): resolve the stored device, open it, and attach it either as
//! the clock master or through FIFOs.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use nm_asio::Guid;
use nm_audio::asio::{self, AsioConfig, AsioInfo, AsioStream};
use nm_audio::mme::{self, MmeStream};
use nm_audio::wasapi::{self, Endpoint, WasapiConfig, WasapiStream};
use nm_audio::{Callback, StreamInfo};
use nm_core::fifo::DeviceFifo;
use nm_core::{SLOTS, Topology};
use nm_persist::{OptionDev, SlotEntry};

/// Driver-type codes of `AMDevice type`.
pub const TYPE_MME: i32 = 1;
pub const TYPE_WDM: i32 = 4;
pub const TYPE_KS: i32 = 8;

pub enum Target {
    Asio(AsioInfo),
    Wdm(Endpoint),
    Mme(mme::Device),
    /// Kernel Streaming: opened as an exclusive-mode WASAPI stream (direct device access).
    Ks(Endpoint),
}

/// A physical slot as configured.
pub struct Wanted {
    pub slot: usize,
    pub master: bool,
    pub target: Target,
    /// Requested block size (`OptionDev`); `None` = device default.
    pub frames: Option<usize>,
    pub loopback: bool,
}

pub enum Stream {
    Asio(AsioStream),
    Wdm(WasapiStream),
    Mme(MmeStream),
}

impl Stream {
    pub fn info(&self) -> &StreamInfo {
        match self {
            Self::Asio(s) => &s.info,
            Self::Wdm(s) => &s.info,
            Self::Mme(s) => &s.info,
        }
    }
    pub fn failed(&self) -> bool {
        match self {
            Self::Asio(_) => false,
            Self::Wdm(s) => s.failed(),
            Self::Mme(s) => s.failed(),
        }
    }
    pub fn blocks(&self) -> u64 {
        match self {
            Self::Asio(s) => s.switches() as u64,
            Self::Wdm(s) => s.blocks(),
            Self::Mme(s) => s.blocks(),
        }
    }
    /// A problem that needs attention (driver reset request, device lost), described.
    pub fn trouble(&self) -> Option<String> {
        match self {
            Self::Asio(s) => {
                let ev = s.take_events();
                (ev != 0).then(|| format!("ASIO driver event 0x{ev:x} (reset/resync/rate/latency)"))
            }
            Self::Wdm(s) => s.failed().then(|| "WDM stream stopped (device lost or error)".to_string()),
            Self::Mme(s) => s.failed().then(|| "MME stream stopped (device lost or error)".to_string()),
        }
    }
}

/// Extra ASIO drivers given on the command line (`--asio-dll {CLSID}=path`), e.g. the clone's
/// unregistered virtual ASIO DLL.
pub fn extra_asio(args: &[String]) -> Vec<AsioInfo> {
    let mut v = Vec::new();
    for w in args.windows(2) {
        if w[0] == "--asio-dll" {
            if let Some((g, p)) = w[1].split_once('=') {
                if let Some(clsid) = Guid::parse(g) {
                    v.push(AsioInfo { name: format!("dll:{p}"), clsid, dll: PathBuf::from(p) });
                }
            }
        }
    }
    v
}

/// Resolves the configured physical slots against the installed devices.
/// `loopback` (test aid): input slots are resolved against render endpoints and opened in WASAPI
/// loopback mode.
pub fn resolve(slots: &[SlotEntry], opt: &OptionDev, extra: &[AsioInfo], loopback: bool, err: &mut dyn FnMut(usize, String)) -> Vec<Wanted> {
    let mut asio_list: Option<Vec<AsioInfo>> = None;
    let mut eps: Option<Vec<Endpoint>> = None;
    let mut mmes: Option<Vec<mme::Device>> = None;
    let mut out = Vec::new();
    let size = |n: i32| (n > 0).then_some(n as usize);
    for s in slots {
        match s {
            SlotEntry::AsioDevice { uniq, master, guid, name, .. } => {
                let Some(slot) = Topology::slot_index(uniq) else { continue };
                let list = asio_list.get_or_insert_with(asio::list);
                let clsid = Guid::parse(guid);
                let found = extra
                    .iter()
                    .chain(list.iter())
                    .find(|d| Some(d.clsid) == clsid)
                    .or_else(|| list.iter().find(|d| d.name == *name));
                match found {
                    Some(d) => out.push(Wanted { slot, master: *master == 1, target: Target::Asio(d.clone()), frames: size(opt.asio), loopback: false }),
                    None => err(slot, format!("The ASIO driver {name:?} ({guid}) is not installed")),
                }
            }
            SlotEntry::WinDevice { uniq, master, driver_type, name, .. } => {
                let Some(slot) = Topology::slot_index(uniq) else { continue };
                let capture = SLOTS[slot].has_inputs;
                let eps = eps.get_or_insert_with(wasapi::list);
                let frames = match *driver_type {
                    TYPE_MME => opt.mme,
                    TYPE_KS => opt.ks,
                    _ => opt.wdm,
                };
                let lb = capture && loopback;
                if *driver_type == TYPE_MME && !lb {
                    let mmes = mmes.get_or_insert_with(mme::list);
                    match mme::find(mmes, name, capture) {
                        Some(d) => out.push(Wanted { slot, master: *master == 1, target: Target::Mme(d.clone()), frames: Some(size(frames).unwrap_or(1024)), loopback: false }),
                        None => err(slot, format!("MME device {name:?} not found")),
                    }
                    continue;
                }
                match wasapi::find(eps, name, capture && !lb) {
                    Some(e) if *driver_type == TYPE_KS && !lb => out.push(Wanted { slot, master: *master == 1, target: Target::Ks(e.clone()), frames: size(frames), loopback: false }),
                    Some(e) => out.push(Wanted { slot, master: *master == 1, target: Target::Wdm(e.clone()), frames: size(frames), loopback: lb }),
                    None => err(slot, format!("Device {name:?} not found")),
                }
            }
            _ => {}
        }
    }
    out
}

/// Opens one device. `max_in` / `max_out` = the slot's capacity.
pub fn open(w: &Wanted, sample_rate: u32, frames: Option<usize>, exclusive: (bool, bool), cb: Callback) -> Result<Stream, String> {
    let d = &SLOTS[w.slot];
    let cap = |b: bool| if b { d.channels } else { 0 };
    match &w.target {
        Target::Asio(info) => {
            let cfg = AsioConfig { sample_rate: Some(sample_rate), frames, max_inputs: cap(d.has_inputs), max_outputs: cap(d.has_outputs) };
            asio::open(info, &cfg, cb).map(Stream::Asio)
        }
        Target::Wdm(ep) => {
            let exclusive = !w.loopback && if ep.capture { exclusive.0 } else { exclusive.1 };
            let cfg = WasapiConfig { sample_rate, frames, exclusive, max_channels: d.channels, loopback: w.loopback };
            wasapi::open(ep, &cfg, cb).map(Stream::Wdm)
        }
        Target::Ks(ep) => {
            let cfg = WasapiConfig { sample_rate, frames, exclusive: true, max_channels: d.channels, loopback: false };
            wasapi::open(ep, &cfg, cb).map(Stream::Wdm)
        }
        Target::Mme(dev) => mme::open(dev, sample_rate, frames.unwrap_or(1024), d.channels, cb).map(Stream::Mme),
    }
}

/// FIFO pair for a non-master device: ring = 2 × (device block + engine block), so the half-full
/// pre-buffer covers one block of each side.
pub fn fifos(info: &StreamInfo, engine_frames: usize, sample_rate: u32) -> (Option<Arc<Mutex<DeviceFifo>>>, Option<Arc<Mutex<DeviceFifo>>>) {
    let ring = 2 * (info.frames + engine_frames);
    let mk = |ch: usize| (ch > 0).then(|| Arc::new(Mutex::new(DeviceFifo::new(ch, ring, sample_rate))));
    (mk(info.inputs), mk(info.outputs))
}

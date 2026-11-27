//! VBAN audio streams for the VBAN slots (VBAN1–8, VBAN64, VBAN128 ↔ incoming / outgoing stream
//! 1–10). Incoming packets are decoded on the receive thread into a per-slot FIFO that the engine
//! cycle reads (with dropout concealment, as physical inputs); outgoing streams are packetized in
//! the engine cycle and sent from the VBAN socket. No sample-rate conversion: streams must run at
//! the engine rate (packets at another rate are counted and dropped).

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use nm_core::fifo::DeviceFifo;
use nm_vban::{Audio, DataType};

/// An incoming stream bound to a slot.
pub struct InStream {
    pub slot: usize,
    pub name: String,
    /// Accept packets only from this address (empty setting = any).
    pub from: Option<IpAddr>,
    pub channels: usize,
    pub sample_rate: u32,
    pub fifo: Arc<Mutex<DeviceFifo>>,
    pub packets: AtomicU64,
    pub rejected: AtomicU64,
}

/// Registry the receive thread looks streams up in (replaced at every engine start).
pub type Registry = Arc<Mutex<Vec<Arc<InStream>>>>;

/// Decodes one audio packet into the matching stream's FIFO. Returns whether a stream took it.
pub fn deliver(reg: &Registry, a: &Audio, from: SocketAddr) -> bool {
    let reg = reg.lock().unwrap();
    let Some(s) = reg.iter().find(|s| s.name == a.header.stream_name() && s.from.is_none_or(|ip| ip == from.ip())) else { return false };
    if a.sample_rate != s.sample_rate {
        s.rejected.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    let n = a.channels.min(s.channels);
    let mut planar = vec![0f32; s.channels * a.frames];
    for t in 0..a.frames {
        for c in 0..n {
            planar[c * a.frames + t] = a.data[t * a.channels + c];
        }
    }
    s.fifo.lock().unwrap().write(&planar, a.frames);
    s.packets.fetch_add(1, Ordering::Relaxed);
    true
}

/// An outgoing stream (engine side).
pub struct OutStream {
    pub slot: usize,
    pub name: String,
    pub sock: UdpSocket,
    pub to: SocketAddr,
    pub channels: usize,
    pub sample_rate: u32,
    pub data: DataType,
    pub frame: u32,
    pub errors: u64,
}

impl OutStream {
    /// Sends one engine block (planar `[channels][frames]`, at least `channels` channels).
    pub fn send(&mut self, planar: &[f32], frames: usize) {
        for p in nm_vban::encode_audio(&self.name, &mut self.frame, self.sample_rate, self.data, planar, self.channels, frames) {
            if self.sock.send_to(&p, self.to).is_err() {
                self.errors += 1;
            }
        }
    }
}

/// Settings `format` → data type (VB-Audio Matrix's list: PCM 8/16/24/32 bits, float 32/64).
pub fn data_type(format: i32) -> DataType {
    DataType::from_bits(format.clamp(0, 5) as u8).unwrap_or(DataType::I16)
}

/// Ring size for a Net Quality setting (0 Optimal … 4 Very Slow): more buffering for worse networks.
pub fn ring_frames(engine_frames: usize, nq: i32) -> usize {
    2 * (engine_frames + 256 * (1 + 2 * nq.clamp(0, 4) as usize))
}

//! Engine ("server") side of the virtual-ASIO protocol.

use std::sync::atomic::{AtomicI32, Ordering};

use crate::{Block, Direction, MAX_FRAMES, NBUF, SampleType, hdr};

/// Value the engine stores in header word 0 while it serves buffers.
pub const ENGINE_MAGIC: u32 = 0xFE25_D632;

/// Engine-side slot fields (relative to the client slot): ring indices the engine advances.
pub mod slot {
    pub const ENGINE_IN_WRITE: usize = 0x50;
    pub const ENGINE_OUT_READ: usize = 0x54;
}

/// float → Int32LSB exactly as the engine converts (no clipping; out-of-range values saturate in
/// Rust where VB-Audio Matrix's C conversion is undefined).
pub fn f32_to_i32(x: f32) -> u32 {
    (((x * 8_388_607.0) as i32) << 8) as u32
}

/// Int32LSB → float (top 24 bits, scaled by 2^-23).
pub fn i32_to_f32(x: u32) -> f32 {
    ((x as i32) >> 8) as f32 * 1.192_092_9e-7
}

pub struct Server<'a> {
    block: &'a Block,
}

impl<'a> Server<'a> {
    /// Takes ownership of the header, as the engine does when it opens or creates the block.
    pub fn new(block: &'a Block, sample_rate: i32, buffer_size: i32, sample_type: SampleType) -> Self {
        let v = block.variant();
        block.init_header(sample_rate, buffer_size);
        block.set_sample_type(sample_type);
        let s = Self { block };
        s.word(hdr::ENGINE_RUNNING).store(ENGINE_MAGIC as i32, Ordering::Release);
        let _ = v;
        s
    }

    fn word(&self, off: usize) -> &AtomicI32 {
        self.block.i32_field(off)
    }

    fn slot_word(&self, client: usize, field: usize) -> &AtomicI32 {
        self.block.i32_field(crate::SLOT_BASE + client * crate::SLOT_STRIDE + field)
    }

    /// Marks the engine stopped; drivers then free-run on silence.
    pub fn stop(&self) {
        self.word(hdr::ENGINE_RUNNING).store(0, Ordering::Release);
    }

    /// Sends one block to every connected client. `input` is planar
    /// `[channels][frames]`; missing channels are sent as silence. Returns the number of clients
    /// served; a client whose next ring is still busy is skipped for this block.
    pub fn send(&self, input: &[f32], channels: usize, frames: usize, sample_rate: i32) -> usize {
        assert!(frames <= MAX_FRAMES && input.len() >= channels * frames);
        let b = self.block;
        let v = b.variant();
        let ty = b.sample_type();
        let mut served = 0;
        let mut buf = vec![0u32; frames];
        for c in 0..v.clients {
            let s = b.slot(c);
            if !s.in_use() {
                continue;
            }
            let k = self.slot_word(c, slot::ENGINE_IN_WRITE).load(Ordering::Acquire) as usize % NBUF;
            if s.in_ready(k) {
                continue;
            }
            for ch in 0..v.channels {
                if ch < channels {
                    let src = &input[ch * frames..(ch + 1) * frames];
                    for (d, &x) in buf.iter_mut().zip(src) {
                        *d = match ty {
                            SampleType::Float32 => x.to_bits(),
                            SampleType::Int32 => f32_to_i32(x),
                        };
                    }
                } else {
                    buf.fill(0);
                }
                b.write_ring(c, Direction::ToHost, ch, k, &buf);
            }
            s.set_data_type(ty.raw());
            s.set_buffer_format(k, sample_rate, frames as i32);
            s.set_in_ready(k, true);
            self.slot_word(c, slot::ENGINE_IN_WRITE).store(((k + 1) % NBUF) as i32, Ordering::Release);
            served += 1;
        }
        b.set_sample_rate(sample_rate);
        b.set_buffer_size(frames as i32);
        served
    }

    /// Collects ready output blocks from every client and **adds** them into `output`
    /// (planar `[channels][frames]`). Returns the number of clients read.
    pub fn receive(&self, output: &mut [f32], channels: usize, frames: usize, sample_rate: i32) -> usize {
        let b = self.block;
        let v = b.variant();
        let ty = b.sample_type();
        let mut read = 0;
        let mut buf = vec![0u32; frames];
        for c in 0..v.clients {
            let s = b.slot(c);
            if !s.in_use() {
                continue;
            }
            let k = self.slot_word(c, slot::ENGINE_OUT_READ).load(Ordering::Acquire) as usize % NBUF;
            if !s.out_ready(k) {
                continue;
            }
            for ch in 0..v.channels.min(channels) {
                b.read_ring(c, Direction::FromHost, ch, k, &mut buf);
                let dst = &mut output[ch * frames..(ch + 1) * frames];
                for (d, &x) in dst.iter_mut().zip(&buf) {
                    *d += match ty {
                        SampleType::Float32 => f32::from_bits(x),
                        SampleType::Int32 => i32_to_f32(x),
                    };
                }
            }
            s.set_out_ready(k, false);
            self.slot_word(c, slot::ENGINE_OUT_READ).store(((k + 1) % NBUF) as i32, Ordering::Release);
            read += 1;
        }
        b.set_sample_rate(sample_rate);
        b.set_buffer_size(frames as i32);
        read
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VARIANTS;

    /// One driver-loop iteration, simplified to a pass-through ASIO host.
    fn driver_pass_through(b: &Block, client: usize, frames: usize) -> bool {
        let s = b.slot(client);
        let rd = s.in_read_index();
        if !s.in_ready(rd) {
            return false;
        }
        let wr = s.out_write_index();
        let mut buf = vec![0u32; frames];
        for ch in 0..b.variant().channels {
            b.read_ring(client, Direction::ToHost, ch, rd, &mut buf);
            b.write_ring(client, Direction::FromHost, ch, wr, &buf);
        }
        s.set_in_ready(rd, false);
        s.set_out_ready(wr, true);
        s.set_in_read_index((rd + 1) % NBUF);
        s.set_out_write_index((wr + 1) % NBUF);
        true
    }

    #[test]
    fn engine_driver_round_trip_float_and_int() {
        for ty in [SampleType::Float32, SampleType::Int32] {
            let v = &VARIANTS[0];
            let mut mem = vec![0u64; v.mapping_size().div_ceil(8)];
            let b = unsafe { Block::from_raw(mem.as_mut_ptr() as *mut u8, mem.len() * 8, v) };
            let srv = Server::new(&b, 48_000, 64, ty);
            assert_eq!(b.engine_running(), true);
            let c0 = b.claim_slot(|| 0, |_| {}).unwrap();
            let c1 = b.claim_slot(|| 0, |_| {}).unwrap();
            let frames = 64;
            let input: Vec<f32> = (0..8 * frames).map(|k| ((k % 97) as f32 / 97.0) - 0.5).collect();
            assert_eq!(srv.send(&input, 8, frames, 48_000), 2);
            // Ring busy until the driver consumes it: the next send skips both clients.
            assert_eq!(srv.send(&input, 8, frames, 48_000), 2); // rings 1 free
            assert!(driver_pass_through(&b, c0, frames) && driver_pass_through(&b, c1, frames));
            assert_eq!(b.slot(c0).buffer_format(0), (48_000, 64));
            let mut out = vec![0.0f32; 8 * frames];
            assert_eq!(srv.receive(&mut out, 8, frames, 48_000), 2);
            // Two clients' outputs are summed.
            for (o, i) in out.iter().zip(&input) {
                let tol = if ty == SampleType::Int32 { 4e-7 } else { 0.0 };
                assert!((o - 2.0 * i).abs() <= tol, "{ty:?}: {o} vs {}", 2.0 * i);
            }
        }
    }

    #[test]
    fn int_conversion_matches_engine_formula() {
        assert_eq!(f32_to_i32(1.0), (8_388_607i32 << 8) as u32);
        assert_eq!(f32_to_i32(-0.5), (((-0.5f32 * 8_388_607.0) as i32) << 8) as u32);
        assert!((i32_to_f32(f32_to_i32(0.25)) - 0.25).abs() < 2e-7);
    }
}

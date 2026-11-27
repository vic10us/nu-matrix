//! The engine cycle as driven by the clock master: pull every
//! source, mix, push every destination. The master device's buffers are exchanged directly; other
//! physical devices are coupled through [`DeviceFifo`]s (inputs with dropout concealment).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use nm_core::fifo::{Concealer, DeviceFifo, Read};
use nm_core::{SLOTS, Topology};
use nm_engine::Engine;
use nm_ipc::{Server, Variant};

/// A physical device slot that is not the clock master.
pub struct Coupled {
    pub slot: usize,
    pub uniq: &'static str,
    /// Device → engine.
    pub capture: Option<Arc<Mutex<DeviceFifo>>>,
    /// Engine → device.
    pub playback: Option<Arc<Mutex<DeviceFifo>>>,
    pub conceal: Concealer,
    pub missing_blocks: u64,
}

/// Peak levels per global channel, written by the engine (max since the last read) and taken by
/// the UI; plus the DSP load (VB-Audio Matrix's "DSP: %0.0f%%").
pub struct Meters {
    pub inputs: Vec<AtomicU32>,
    pub outputs: Vec<AtomicU32>,
    /// Engine cycle time / block period, smoothed (f32 bits).
    pub dsp_load: AtomicU32,
    pub cycles: AtomicU64,
    /// Blocks a coupled device or VAIO port did not deliver in time (concealed dropouts).
    pub drops: AtomicU64,
}

impl Meters {
    pub fn new() -> Self {
        let t = Topology::new();
        Self {
            inputs: (0..t.total_in).map(|_| AtomicU32::new(0)).collect(),
            outputs: (0..t.total_out).map(|_| AtomicU32::new(0)).collect(),
            dsp_load: AtomicU32::new(0),
            cycles: AtomicU64::new(0),
            drops: AtomicU64::new(0),
        }
    }
    /// Peak of global input `i` since the previous call.
    pub fn take_input(&self, i: usize) -> f32 {
        f32::from_bits(self.inputs[i].swap(0, Ordering::Relaxed))
    }
    pub fn take_output(&self, o: usize) -> f32 {
        f32::from_bits(self.outputs[o].swap(0, Ordering::Relaxed))
    }
    pub fn dsp_load(&self) -> f32 {
        f32::from_bits(self.dsp_load.load(Ordering::Relaxed))
    }
}

impl Default for Meters {
    fn default() -> Self {
        Self::new()
    }
}

fn peak(store: &AtomicU32, x: &[f32]) {
    let p = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    if p > 0.0 {
        store.fetch_max(p.to_bits(), Ordering::Relaxed);
    }
}

/// Per-slot output delay (`ODelayOn` / `ODelayMs`), clamped to `MaxOutDelayMS` (0.5–5 s).
pub struct DelayLine {
    pub slot: usize,
    channels: usize,
    len: usize,
    buf: Vec<f32>,
    pos: usize,
}

impl DelayLine {
    pub fn new(slot: usize, channels: usize, samples: usize) -> Self {
        Self { slot, channels, len: samples.max(1), buf: vec![0.0; channels * samples.max(1)], pos: 0 }
    }
    /// Delays planar `[channels][frames]` in place.
    pub fn process(&mut self, planar: &mut [f32], frames: usize) {
        for c in 0..self.channels {
            let line = &mut self.buf[c * self.len..(c + 1) * self.len];
            let mut p = self.pos;
            for x in &mut planar[c * frames..(c + 1) * frames] {
                std::mem::swap(x, &mut line[p]);
                p += 1;
                if p == self.len {
                    p = 0;
                }
            }
        }
        self.pos = (self.pos + frames) % self.len;
    }
}

/// A Matrix VAIO slot: driver rings read / written every cycle.
pub struct VaioPort {
    pub slot: usize,
    pub input: nm_audio::vaio::Ring,
    pub output: nm_audio::vaio::Ring,
    pub conceal: Concealer,
    pub missing_blocks: u64,
}

pub struct Core {
    pub engine: Engine,
    pub master: Option<usize>,
    pub vasio: Vec<(usize, &'static Variant, Server<'static>)>,
    pub coupled: Vec<Coupled>,
    pub vban_out: Vec<crate::vban::OutStream>,
    pub delays: Vec<DelayLine>,
    pub vaio: Vec<VaioPort>,
    pub cycles: u64,
    /// Master blocks whose size differed from the engine's (zero-filled).
    pub size_mismatches: u64,
    pub meters: Arc<Meters>,
    pub topo: Topology,
}

impl Core {
    /// One engine cycle. `input` / `output` are the master device's planar buffers (empty for the
    /// internal clock).
    pub fn cycle(&mut self, input: &[f32], output: &mut [f32], frames: usize) {
        let t0 = Instant::now();
        let f = self.engine.frames;
        let sr = self.engine.sample_rate;
        if frames != f {
            self.size_mismatches += 1;
            output.fill(0.0);
            return;
        }
        if let Some(m) = self.master {
            let b = &mut self.engine.slot(m).input;
            let n = b.len().min(input.len());
            b[..n].copy_from_slice(&input[..n]);
        }
        for c in &mut self.coupled {
            if let Some(fifo) = &c.capture {
                let b = &mut self.engine.slot(c.slot).input;
                let ok = fifo.lock().unwrap().read(b, f, sr, false) == Read::Ok;
                if !ok {
                    c.missing_blocks += 1;
                    self.meters.drops.fetch_add(1, Ordering::Relaxed);
                }
                c.conceal.process(b, f, ok);
            }
        }
        for (slot, v, srv) in &self.vasio {
            let b = &mut self.engine.slot(*slot).input;
            b.fill(0.0);
            srv.receive(b, v.channels, f, sr as i32);
        }
        for p in &mut self.vaio {
            let b = &mut self.engine.slot(p.slot).input;
            let ch = b.len() / f;
            let ok = ch > 0 && p.input.read(b, ch, f, sr);
            if !ok {
                p.missing_blocks += 1;
                self.meters.drops.fetch_add(1, Ordering::Relaxed);
            }
            if ch > 0 {
                p.conceal.process(b, f, ok);
            }
        }

        self.engine.process();
        for d in &mut self.delays {
            d.process(&mut self.engine.slot(d.slot).output, f);
        }

        if let Some(m) = self.master {
            let b = &self.engine.slot(m).output;
            let n = b.len().min(output.len());
            output[..n].copy_from_slice(&b[..n]);
        }
        for c in &self.coupled {
            if let Some(fifo) = &c.playback {
                fifo.lock().unwrap().write(&self.engine.slot(c.slot).output, f);
            }
        }
        for (slot, v, srv) in &self.vasio {
            srv.send(&self.engine.slot(*slot).output, v.channels, f, sr as i32);
        }
        for p in &self.vaio {
            let b = &self.engine.slot(p.slot).output;
            let ch = b.len() / f;
            if ch > 0 {
                p.output.write(b, ch, f, sr);
            }
        }
        for o in &mut self.vban_out {
            o.send(&self.engine.slot(o.slot).output, f);
        }

        // Meters.
        for s in 0..SLOTS.len() {
            let (ni, no) = (self.engine.activity().ins(s), self.engine.activity().outs(s));
            if ni + no == 0 {
                continue;
            }
            let (ib, ob) = (self.topo.in_base[s], self.topo.out_base[s]);
            let b = self.engine.slot(s);
            for ch in 0..ni {
                peak(&self.meters.inputs[ib + ch], &b.input[ch * f..(ch + 1) * f]);
            }
            for ch in 0..no {
                peak(&self.meters.outputs[ob + ch], &b.output[ch * f..(ch + 1) * f]);
            }
        }
        self.cycles += 1;
        let load = t0.elapsed().as_secs_f32() * sr as f32 / f as f32;
        let prev = self.meters.dsp_load();
        self.meters.dsp_load.store((prev * 0.9 + load * 0.1).to_bits(), Ordering::Relaxed);
        self.meters.cycles.store(self.cycles, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_line_shifts_by_its_length() {
        let mut d = DelayLine::new(0, 2, 5);
        let mut out = Vec::new();
        for blk in 0..4 {
            let mut b: Vec<f32> = (0..6).map(|k| if k < 3 { (blk * 3 + k + 1) as f32 } else { -((blk * 3 + k - 2) as f32) }).collect();
            d.process(&mut b, 3);
            out.extend_from_slice(&b[..3]);
        }
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    }
}

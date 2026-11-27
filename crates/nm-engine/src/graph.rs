//! Graph stage (nu-router node canvas): helper, plugin and application nodes that run inside the
//! engine cycle around the cross-point mixer.
//!
//! A [`Plan`] is compiled on the control thread (nm-runtime) and installed under the core lock.
//! Each cycle, [`GraphStage::pre`] runs after the slot inputs are gathered (it reads mixer input
//! rows) and processes the nodes in order; [`GraphStage::post`] adds node outputs into the mixer
//! output columns. Every wire gain moves linearly over one block toward its target, so gain
//! changes and wires that are muted before removal do not click.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use nm_core::Activity;

/// Buffers (mono channels) a plan may use; also the size of the peak meter table.
pub const MAX_BUFFERS: usize = 4096;
/// Channels a single node may have on one side.
pub const MAX_NODE_CHANNELS: usize = 16;

/// A source of signal for a mix step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    /// Global grid input (a slot's captured channel).
    Row(u32),
    Buf(u32),
}

/// Adds `src × gain` into buffer `dst`. `key` identifies the wire channel across plans so its
/// current gain is carried over.
#[derive(Clone, Copy, Debug)]
pub struct Mix {
    pub src: Src,
    pub dst: u32,
    pub gain: f32,
    pub key: u64,
}

/// Adds buffer `src × gain` into global grid output `out`.
#[derive(Clone, Copy, Debug)]
pub struct Out {
    pub src: u32,
    pub out: u32,
    pub gain: f32,
    pub key: u64,
}

/// Real-time processing of a hosted plugin (or any external DSP).
pub trait NodeDsp: Send {
    /// Processes one block; `false` means failure (the stage then passes the input through).
    fn process(&mut self, ins: &[&[f32]], outs: &mut [&mut [f32]], frames: usize) -> bool;
}

/// A real-time source (application capture).
pub trait SourceDsp: Send {
    /// Fills `outs` with one block; `false` when no data was available (outputs concealed / silent).
    fn read(&mut self, outs: &mut [&mut [f32]], frames: usize) -> bool;
}

pub enum Proc {
    /// `outs[k] = ins[k]` (join, empty slot, bypassed or missing plugin). Extra outputs are silent.
    Copy { ins: Vec<u32>, outs: Vec<u32> },
    Mixer(MixerProc),
    /// ITU-style surround to stereo downmix: ins L R C LFE Ls Rs [Lb Rb].
    Downmix { ins: Vec<u32>, out: [u32; 2] },
    Dsp { dsp: Arc<Mutex<dyn NodeDsp>>, ins: Vec<u32>, outs: Vec<u32> },
    Source { src: Arc<Mutex<dyn SourceDsp>>, outs: Vec<u32> },
    Silence { outs: Vec<u32> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixerMode {
    Sum,
    Average,
    Pick,
    Priority,
}

pub struct MixerProc {
    /// Stereo inputs (buffer pairs).
    pub ins: Vec<[u32; 2]>,
    pub out: [u32; 2],
    pub mode: MixerMode,
    pub pick: usize,
    /// Linear trim on the result.
    pub trim: f32,
    /// Per input: audible (after the mixer's own mute / solo).
    pub enabled: Vec<bool>,
    /// Number of connected inputs (Average divides by it).
    pub connected: usize,
    // State.
    pub gains: Vec<f32>,
    pub env: f32,
}

impl MixerProc {
    pub fn new(ins: Vec<[u32; 2]>, out: [u32; 2], mode: MixerMode, pick: usize, trim: f32, enabled: Vec<bool>, connected: usize) -> Self {
        let n = ins.len();
        Self { ins, out, mode, pick, trim, enabled, connected, gains: vec![0.0; n], env: 0.0 }
    }
}

pub enum Op {
    /// Zeroes buffers `[start, start + len)` (a node's inputs, before its mix steps).
    Zero { start: u32, len: u32 },
    Mix(Mix),
    Proc(Proc),
}

#[derive(Default)]
pub struct Plan {
    pub buffers: usize,
    pub ops: Vec<Op>,
    pub outs: Vec<Out>,
}

pub struct GraphStage {
    frames: usize,
    plan: Plan,
    bufs: Vec<f32>,
    /// Current gain of each `Op::Mix` (by op index) and each `Out`.
    cur_mix: Vec<f32>,
    cur_out: Vec<f32>,
    in_view: Vec<u32>,
    out_view: Vec<u32>,
    pub peaks: Arc<Vec<AtomicU32>>,
    sample_rate: u32,
}

const NONE: u32 = u32::MAX;

fn ptr_slice<'a>(base: *mut f32, b: u32, frames: usize) -> &'a mut [f32] {
    // SAFETY: callers pass in-range buffer indices; a node's input and output buffers are distinct
    // allocations of the plan, so the slices built for one call never overlap.
    unsafe { std::slice::from_raw_parts_mut(base.add(b as usize * frames), frames) }
}

impl GraphStage {
    pub fn new(frames: usize, sample_rate: u32) -> Self {
        Self {
            frames,
            plan: Plan::default(),
            bufs: Vec::new(),
            cur_mix: Vec::new(),
            cur_out: Vec::new(),
            in_view: Vec::new(),
            out_view: Vec::new(),
            peaks: Arc::new((0..MAX_BUFFERS).map(|_| AtomicU32::new(0)).collect()),
            sample_rate,
        }
    }

    /// Global → view maps for the current slot activity.
    pub fn set_activity(&mut self, act: &Activity, total_in: usize, total_out: usize) {
        self.in_view = vec![NONE; total_in];
        self.out_view = vec![NONE; total_out];
        for (v, g) in act.active_inputs().enumerate() {
            self.in_view[g] = v as u32;
        }
        for (v, g) in act.active_outputs().enumerate() {
            self.out_view[g] = v as u32;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.plan.ops.is_empty() && self.plan.outs.is_empty()
    }

    /// Installs a new plan (control thread, under the core lock). Gains of wires present in both
    /// plans continue from their current value; new wires start from silence.
    pub fn install(&mut self, plan: Plan) -> Plan {
        let buffers = plan.buffers.min(MAX_BUFFERS);
        let mut old_mix = std::collections::HashMap::new();
        for (k, op) in self.plan.ops.iter().enumerate() {
            if let Op::Mix(m) = op {
                old_mix.insert(m.key, self.cur_mix[k]);
            }
        }
        let old_out: std::collections::HashMap<u64, f32> = self.plan.outs.iter().zip(&self.cur_out).map(|(o, &g)| (o.key, g)).collect();
        self.cur_mix = plan.ops.iter().map(|op| if let Op::Mix(m) = op { old_mix.get(&m.key).copied().unwrap_or(0.0) } else { 0.0 }).collect();
        self.cur_out = plan.outs.iter().map(|o| old_out.get(&o.key).copied().unwrap_or(0.0)).collect();
        if self.bufs.len() < buffers * self.frames {
            self.bufs.resize(buffers * self.frames, 0.0);
        }
        std::mem::replace(&mut self.plan, plan)
    }

    /// Runs the nodes (after the slot inputs are gathered). `rows` is the mixer input, planar.
    pub fn pre(&mut self, rows: &[f32]) {
        let f = self.frames;
        if self.plan.ops.is_empty() {
            return;
        }
        let base = self.bufs.as_mut_ptr();
        let inv = 1.0 / f as f32;
        for (k, op) in self.plan.ops.iter_mut().enumerate() {
            match op {
                Op::Zero { start, len } => {
                    for b in *start..*start + *len {
                        ptr_slice(base, b, f).fill(0.0);
                    }
                }
                Op::Mix(m) => {
                    let src: &[f32] = match m.src {
                        Src::Row(g) => match self.in_view.get(g as usize) {
                            Some(&v) if v != NONE && (v as usize + 1) * f <= rows.len() => &rows[v as usize * f..(v as usize + 1) * f],
                            _ => continue,
                        },
                        Src::Buf(b) => ptr_slice(base, b, f),
                    };
                    let dst = ptr_slice(base, m.dst, f);
                    let mut g = self.cur_mix[k];
                    let step = (m.gain - g) * inv;
                    if step == 0.0 {
                        if g != 0.0 {
                            for t in 0..f {
                                dst[t] += g * src[t];
                            }
                        }
                    } else {
                        for t in 0..f {
                            g += step;
                            dst[t] += g * src[t];
                        }
                    }
                    self.cur_mix[k] = m.gain;
                }
                Op::Proc(p) => run_proc(p, base, f, self.sample_rate),
            }
        }
        let n = self.plan.buffers.min(MAX_BUFFERS);
        for b in 0..n {
            let x = &self.bufs[b * f..(b + 1) * f];
            let p = x.iter().fold(0f32, |m, v| m.max(v.abs()));
            if p > 0.0 {
                self.peaks[b].fetch_max(p.to_bits(), Ordering::Relaxed);
            }
        }
    }

    /// Adds node outputs into the mixer output columns (after the cross-point mix).
    pub fn post(&mut self, cols: &mut [f32], touched: &mut [bool]) {
        let f = self.frames;
        let inv = 1.0 / f as f32;
        for (k, o) in self.plan.outs.iter().enumerate() {
            let Some(&v) = self.out_view.get(o.out as usize) else { continue };
            if v == NONE || (v as usize + 1) * f > cols.len() {
                continue;
            }
            let src = &self.bufs[o.src as usize * f..(o.src as usize + 1) * f];
            let dst = &mut cols[v as usize * f..(v as usize + 1) * f];
            let mut g = self.cur_out[k];
            let step = (o.gain - g) * inv;
            for t in 0..f {
                g += step;
                dst[t] += g * src[t];
            }
            self.cur_out[k] = o.gain;
            touched[v as usize] = true;
        }
    }

    /// Peak of buffer `b` since the previous call.
    pub fn take_peak(&self, b: usize) -> f32 {
        self.peaks.get(b).map(|p| f32::from_bits(p.swap(0, Ordering::Relaxed))).unwrap_or(0.0)
    }
}

fn copy_through(ins: &[u32], outs: &[u32], base: *mut f32, f: usize) {
    for (k, &o) in outs.iter().enumerate() {
        let dst = ptr_slice(base, o, f);
        match ins.get(k).or(ins.last()) {
            Some(&i) if i != o => dst.copy_from_slice(ptr_slice(base, i, f)),
            Some(_) => {}
            None => dst.fill(0.0),
        }
    }
}

fn run_proc(p: &mut Proc, base: *mut f32, f: usize, sr: u32) {
    match p {
        Proc::Copy { ins, outs } => copy_through(ins, outs, base, f),
        Proc::Silence { outs } => {
            for &o in outs.iter() {
                ptr_slice(base, o, f).fill(0.0);
            }
        }
        Proc::Downmix { ins, out } => {
            const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
            let [l, r] = [ptr_slice(base, out[0], f), ptr_slice(base, out[1], f)];
            let g = |i: usize| ins.get(i).map(|&b| ptr_slice(base, b, f) as &[f32]);
            let (fl, fr, c, sl, sr_, bl, br) = (g(0), g(1), g(2), g(4), g(5), g(6), g(7));
            for t in 0..f {
                let cc = c.map_or(0.0, |x| x[t]) * K;
                l[t] = fl.map_or(0.0, |x| x[t]) + cc + sl.map_or(0.0, |x| x[t]) * K + bl.map_or(0.0, |x| x[t]) * K;
                r[t] = fr.map_or(0.0, |x| x[t]) + cc + sr_.map_or(0.0, |x| x[t]) * K + br.map_or(0.0, |x| x[t]) * K;
            }
        }
        Proc::Mixer(m) => run_mixer(m, base, f, sr),
        Proc::Dsp { dsp, ins, outs } => {
            let ok = match dsp.try_lock() {
                Ok(mut d) => {
                    let mut iv: [&[f32]; MAX_NODE_CHANNELS] = [&[]; MAX_NODE_CHANNELS];
                    let ni = ins.len().min(MAX_NODE_CHANNELS);
                    for k in 0..ni {
                        iv[k] = ptr_slice(base, ins[k], f);
                    }
                    let no = outs.len().min(MAX_NODE_CHANNELS);
                    let mut ov: [&mut [f32]; MAX_NODE_CHANNELS] = Default::default();
                    for k in 0..no {
                        ov[k] = ptr_slice(base, outs[k], f);
                    }
                    d.process(&iv[..ni], &mut ov[..no], f)
                }
                Err(_) => false,
            };
            if !ok {
                copy_through(ins, outs, base, f);
            }
        }
        Proc::Source { src, outs } => {
            let ok = match src.try_lock() {
                Ok(mut s) => {
                    let no = outs.len().min(MAX_NODE_CHANNELS);
                    let mut ov: [&mut [f32]; MAX_NODE_CHANNELS] = Default::default();
                    for k in 0..no {
                        ov[k] = ptr_slice(base, outs[k], f);
                    }
                    s.read(&mut ov[..no], f)
                }
                Err(_) => false,
            };
            if !ok {
                for &o in outs.iter() {
                    ptr_slice(base, o, f).fill(0.0);
                }
            }
        }
    }
}

fn run_mixer(m: &mut MixerProc, base: *mut f32, f: usize, sr: u32) {
    let [l, r] = [ptr_slice(base, m.out[0], f), ptr_slice(base, m.out[1], f)];
    let n = m.ins.len();
    // Target gain per input for this block.
    let mut duck = 1.0f32;
    if m.mode == MixerMode::Priority && n > 0 {
        // Envelope of input 1 (peak, 10 ms attack / 300 ms release); others duck by 15 dB above -40 dBFS.
        let a = m.ins[0];
        let (x0, x1) = (ptr_slice(base, a[0], f), ptr_slice(base, a[1], f));
        let pk = x0.iter().chain(x1.iter()).fold(0f32, |p, v| p.max(v.abs()));
        let blk = f as f32 / sr.max(1) as f32;
        let coef = if pk > m.env { 1.0 - (-blk / 0.010).exp() } else { 1.0 - (-blk / 0.300).exp() };
        m.env += (pk - m.env) * coef;
        let over = m.env > 0.01;
        duck = if over { 0.178 } else { 1.0 };
    }
    let avg = if m.mode == MixerMode::Average { 1.0 / m.connected.max(1) as f32 } else { 1.0 };
    l.fill(0.0);
    r.fill(0.0);
    let inv = 1.0 / f as f32;
    for k in 0..n {
        let target = if !m.enabled[k] {
            0.0
        } else {
            match m.mode {
                MixerMode::Pick => (k == m.pick) as u8 as f32,
                MixerMode::Priority if k > 0 => duck,
                _ => avg,
            }
        } * m.trim;
        let mut g = m.gains[k];
        if g == 0.0 && target == 0.0 {
            continue;
        }
        let step = (target - g) * inv;
        let (s0, s1) = (ptr_slice(base, m.ins[k][0], f), ptr_slice(base, m.ins[k][1], f));
        for t in 0..f {
            g += step;
            l[t] += g * s0[t];
            r[t] += g * s1[t];
        }
        m.gains[k] = target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nm_core::{SlotState, Topology};

    fn stage(frames: usize) -> (GraphStage, Topology, usize) {
        let mut a = Activity::default();
        let s = Topology::slot_index("VASIO8").unwrap();
        a.slots[s] = SlotState { active: true, inputs: 8, outputs: 8 };
        let t = Topology::new();
        let mut g = GraphStage::new(frames, 48_000);
        g.set_activity(&a, t.total_in, t.total_out);
        (g, t, s)
    }

    struct Half;
    impl NodeDsp for Half {
        fn process(&mut self, ins: &[&[f32]], outs: &mut [&mut [f32]], _f: usize) -> bool {
            for (i, o) in ins.iter().zip(outs.iter_mut()) {
                for (a, b) in i.iter().zip(o.iter_mut()) {
                    *b = a * 0.5;
                }
            }
            true
        }
    }

    #[test]
    fn row_through_plugin_to_output_with_gain_ramp() {
        let f = 64;
        let (mut g, t, s) = stage(f);
        let dsp: Arc<Mutex<dyn NodeDsp>> = Arc::new(Mutex::new(Half));
        let plan = Plan {
            buffers: 2,
            ops: vec![
                Op::Zero { start: 0, len: 1 },
                Op::Mix(Mix { src: Src::Row(t.in_base[s] as u32 + 1), dst: 0, gain: 1.0, key: 1 }),
                Op::Proc(Proc::Dsp { dsp, ins: vec![0], outs: vec![1] }),
            ],
            outs: vec![Out { src: 1, out: t.out_base[s] as u32 + 3, gain: 1.0, key: 2 }],
        };
        g.install(plan);
        let mut rows = vec![0.0; 8 * f];
        rows[f..2 * f].fill(0.8);
        let mut cols = vec![0.0; 8 * f];
        let mut touched = vec![false; 8];
        g.pre(&rows);
        g.post(&mut cols, &mut touched);
        // First block: both gains ramp from 0 to 1 (product of two ramps).
        assert!(cols[3 * f] < 0.01 && (cols[3 * f + f - 1] - 0.4).abs() < 1e-5, "{} {}", cols[3 * f], cols[4 * f - 1]);
        cols.fill(0.0);
        g.pre(&rows);
        g.post(&mut cols, &mut touched);
        assert!(cols[3 * f..4 * f].iter().all(|&x| (x - 0.4).abs() < 1e-6));
        assert!(touched[3]);
        assert!(g.take_peak(1) > 0.39);
    }

    #[test]
    fn mixer_modes() {
        let f = 32;
        let (mut g, _, _) = stage(f);
        let fill = |g: &mut GraphStage, b: usize, v: f32| g.bufs[b * f..(b + 1) * f].fill(v);
        let mk = |mode, pick| Plan { buffers: 6, ops: vec![Op::Proc(Proc::Mixer(MixerProc::new(vec![[0, 1], [2, 3]], [4, 5], mode, pick, 1.0, vec![true, true], 2)))], outs: vec![] };
        for (mode, pick, expect) in [(MixerMode::Sum, 0, 0.75), (MixerMode::Average, 0, 0.375), (MixerMode::Pick, 1, 0.25)] {
            g.install(mk(mode, pick));
            for _ in 0..2 {
                fill(&mut g, 0, 0.5);
                fill(&mut g, 1, 0.5);
                fill(&mut g, 2, 0.25);
                fill(&mut g, 3, 0.25);
                g.pre(&[]);
            }
            assert!((g.bufs[4 * f + f - 1] - expect).abs() < 1e-6, "{mode:?}: {}", g.bufs[4 * f + f - 1]);
        }
    }

    #[test]
    fn downmix_51() {
        let f = 8;
        let (mut g, _, _) = stage(f);
        g.install(Plan { buffers: 8, ops: vec![Op::Proc(Proc::Downmix { ins: vec![0, 1, 2, 3, 4, 5], out: [6, 7] })], outs: vec![] });
        g.bufs[2 * f..3 * f].fill(1.0); // centre only
        g.pre(&[]);
        assert!((g.bufs[6 * f] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6 && g.bufs[6 * f] == g.bufs[7 * f]);
    }
}

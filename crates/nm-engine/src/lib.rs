//! Real-time engine core.
//!
//! The mixer runs on the compact matrix of *active* channels in view order — for example:
//! 538 × 522 with ASIO128 at 18/2 and five VASIO slots online, 76 compiled points from 166 stored.

use nm_core::mixer::{MixerControl, MixerProcessor, mixer};
use nm_core::{Activity, Grid, SLOTS, Topology};

pub mod graph;

/// A talkback / monitor target in compact view indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tap {
    #[default]
    None,
    Input(usize),
    Output(usize),
}

/// Talkback and monitor routing. Both replace channels (copy):
/// talkback copies its source input over the target input (before the mix) or the target output
/// (after the mix); monitor copies the target input (pre-mix) or output (post-mix) to its two
/// monitor outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TalkMonitor {
    pub talk_on: bool,
    /// Talkback source (view input).
    pub talk_source: Option<usize>,
    pub talk_target: Tap,
    pub monitor_on: bool,
    /// Monitor outputs (view outputs).
    pub monitor_outputs: [Option<usize>; 2],
    pub monitor_target: Tap,
}

/// Per-slot planar buffers (`[active channels][frames]`) exchanged with the devices.
pub struct SlotBuffers {
    pub input: Vec<f32>,
    pub output: Vec<f32>,
}

pub struct Engine {
    pub sample_rate: u32,
    pub frames: usize,
    act: Activity,
    /// Global input / output index of each compact row / column.
    rows: Vec<usize>,
    cols: Vec<usize>,
    control: MixerControl,
    processor: MixerProcessor,
    slots: Vec<SlotBuffers>,
    mix_in: Vec<f32>,
    mix_out: Vec<f32>,
    touched: Vec<bool>,
    db: Vec<f32>,
    flags: Vec<u8>,
    /// Samples processed since start.
    pub sample_counter: u64,
    pub compiled_points: usize,
    pub talk_monitor: TalkMonitor,
    talk_buf: Vec<f32>,
    mon_buf: Vec<f32>,
    /// Node canvas stage (helpers, plugins, application sources).
    pub graph: graph::GraphStage,
    /// Grid cross-points silenced by the canvas (node / wire mute and solo), global (in, out).
    mute_mask: Vec<(usize, usize)>,
}

impl Engine {
    pub fn new(sample_rate: u32, frames: usize, act: Activity) -> Self {
        let (control, processor) = mixer(sample_rate, 0, 0);
        let mut e = Self {
            sample_rate,
            frames,
            act: Activity::default(),
            rows: Vec::new(),
            cols: Vec::new(),
            control,
            processor,
            slots: Vec::new(),
            mix_in: Vec::new(),
            mix_out: Vec::new(),
            touched: Vec::new(),
            db: Vec::new(),
            flags: Vec::new(),
            sample_counter: 0,
            compiled_points: 0,
            talk_monitor: TalkMonitor::default(),
            talk_buf: vec![0.0; frames],
            mon_buf: vec![0.0; frames],
            graph: graph::GraphStage::new(frames, sample_rate),
            mute_mask: Vec::new(),
        };
        e.set_activity(act);
        e
    }

    pub fn activity(&self) -> &Activity {
        &self.act
    }

    /// Applies a new slot activity: rebuilds the compact maps and re-initializes the mixer
    /// (which restarts its warm-up, as VB-Audio Matrix's engine restart does).
    pub fn set_activity(&mut self, act: Activity) {
        self.rows = act.active_inputs().collect();
        self.cols = act.active_outputs().collect();
        let (ni, no) = (self.rows.len(), self.cols.len());
        let (c, p) = mixer(self.sample_rate, ni, no);
        self.control = c;
        self.processor = p;
        let f = self.frames;
        self.slots = (0..SLOTS.len()).map(|s| SlotBuffers { input: vec![0.0; act.ins(s) * f], output: vec![0.0; act.outs(s) * f] }).collect();
        self.mix_in = vec![0.0; ni * f];
        self.mix_out = vec![0.0; no * f];
        self.touched = vec![false; no];
        self.db = vec![0.0; ni * no];
        self.flags = vec![0; ni * no];
        let t = Topology::new();
        self.graph.set_activity(&act, t.total_in, t.total_out);
        self.act = act;
    }

    pub fn inputs(&self) -> usize {
        self.rows.len()
    }
    pub fn outputs(&self) -> usize {
        self.cols.len()
    }

    /// Sets the cross-points the node canvas silences (applied by the next [`Engine::update_grid`]).
    pub fn set_mute_mask(&mut self, mask: Vec<(usize, usize)>) {
        self.mute_mask = mask;
    }

    /// Compiles the grid's active part into the mixer (control thread).
    pub fn update_grid(&mut self, grid: &Grid) -> usize {
        let no = self.cols.len();
        for (r, &gi) in self.rows.iter().enumerate() {
            for (c, &go) in self.cols.iter().enumerate() {
                let (d, f) = grid.raw(gi, go);
                self.db[r * no + c] = d;
                self.flags[r * no + c] = f;
            }
        }
        if !self.mute_mask.is_empty() {
            let t = Topology::new();
            let (mut iv, mut ov) = (vec![usize::MAX; t.total_in], vec![usize::MAX; t.total_out]);
            for (r, &gi) in self.rows.iter().enumerate() {
                iv[gi] = r;
            }
            for (c, &go) in self.cols.iter().enumerate() {
                ov[go] = c;
            }
            for &(gi, go) in &self.mute_mask {
                if let (Some(&r), Some(&c)) = (iv.get(gi), ov.get(go)) {
                    if r != usize::MAX && c != usize::MAX {
                        self.flags[r * no + c] |= nm_core::grid::FLAG_MUTE;
                    }
                }
            }
        }
        self.compiled_points = self.control.compile(&self.db, &self.flags);
        self.compiled_points
    }

    pub fn slot(&mut self, s: usize) -> &mut SlotBuffers {
        &mut self.slots[s]
    }

    /// One engine cycle: gather slot inputs → mix → scatter to slot outputs.
    pub fn process(&mut self) {
        let f = self.frames;
        let mut row = 0;
        for s in 0..SLOTS.len() {
            let n = self.act.ins(s);
            self.mix_in[row * f..(row + n) * f].copy_from_slice(&self.slots[s].input);
            row += n;
        }
        let tm = self.talk_monitor;
        let (ni, no) = (self.rows.len(), self.cols.len());
        if tm.monitor_on {
            if let Tap::Input(i) = tm.monitor_target {
                if i < ni {
                    self.mon_buf.copy_from_slice(&self.mix_in[i * f..(i + 1) * f]);
                }
            }
        }
        let talk = tm.talk_on && tm.talk_source.is_some_and(|s| s < ni);
        if talk {
            let s = tm.talk_source.unwrap();
            self.talk_buf.copy_from_slice(&self.mix_in[s * f..(s + 1) * f]);
            if let Tap::Input(i) = tm.talk_target {
                if i < ni {
                    self.mix_in[i * f..(i + 1) * f].copy_from_slice(&self.talk_buf);
                }
            }
        }
        self.graph.pre(&self.mix_in);
        self.processor.process(&self.mix_in, &mut self.mix_out, &mut self.touched, f);
        self.graph.post(&mut self.mix_out, &mut self.touched);
        if tm.monitor_on && tm.monitor_target != Tap::None {
            if let Tap::Output(o) = tm.monitor_target {
                if o < no {
                    self.mon_buf.copy_from_slice(&self.mix_out[o * f..(o + 1) * f]);
                }
            }
            for o in tm.monitor_outputs.into_iter().flatten().filter(|&o| o < no) {
                self.mix_out[o * f..(o + 1) * f].copy_from_slice(&self.mon_buf);
                self.touched[o] = true;
            }
        }
        if talk {
            if let Tap::Output(o) = tm.talk_target {
                if o < no {
                    self.mix_out[o * f..(o + 1) * f].copy_from_slice(&self.talk_buf);
                    self.touched[o] = true;
                }
            }
        }
        let mut col = 0;
        for s in 0..SLOTS.len() {
            let n = self.act.outs(s);
            self.slots[s].output.copy_from_slice(&self.mix_out[col * f..(col + n) * f]);
            col += n;
        }
        self.sample_counter += f as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nm_core::mixer::WARMUP_BLOCKS;
    use nm_core::{SlotState, Topology};

    fn live_like_activity() -> Activity {
        let mut a = Activity::default();
        let mut set = |u: &str, i, o| a.slots[Topology::slot_index(u).unwrap()] = SlotState { active: true, inputs: i, outputs: o };
        set("ASIO128", 18, 2);
        for (u, n) in [("VASIO8", 8), ("VASIO128", 128), ("VASIO64A", 64), ("VASIO64B", 64), ("VASIO256A", 256)] {
            set(u, n, n);
        }
        a
    }

    #[test]
    fn talkback_and_monitor_replace_channels() {
        let mut a = Activity::default();
        a.slots[Topology::slot_index("VASIO8").unwrap()] = SlotState { active: true, inputs: 8, outputs: 8 };
        let mut e = Engine::new(48_000, 64, a);
        let s8 = Topology::slot_index("VASIO8").unwrap();
        e.update_grid(&Grid::new());
        e.talk_monitor = TalkMonitor { talk_on: true, talk_source: Some(0), talk_target: Tap::Output(3), monitor_on: true, monitor_outputs: [Some(6), Some(7)], monitor_target: Tap::Input(1) };
        for _ in 0..WARMUP_BLOCKS + 2 {
            let b = e.slot(s8);
            b.input.fill(0.0);
            b.input[..64].fill(0.5); // talkback mic on input 1
            b.input[64..128].fill(0.25); // monitored input 2
            e.process();
        }
        let out = &e.slot(s8).output;
        assert_eq!(out[3 * 64 + 10], 0.5, "talk over output 4");
        assert_eq!((out[6 * 64 + 10], out[7 * 64 + 10]), (0.25, 0.25), "monitor of input 2 on outputs 7/8");
        assert_eq!(out[0], 0.0);
    }

    #[test]
    fn compact_dimensions_match_live_mixer() {
        let e = Engine::new(48_000, 480, live_like_activity());
        assert_eq!((e.inputs(), e.outputs()), (538, 522));
    }

    #[test]
    fn routes_between_slots_after_warmup() {
        let mut e = Engine::new(48_000, 256, live_like_activity());
        let mut g = Grid::new();
        let s8 = Topology::slot_index("VASIO8").unwrap();
        let s128 = Topology::slot_index("VASIO128").unwrap();
        let topo = Topology::new();
        // VASIO8 input 2 → VASIO128 output 5 at -6 dB; a point on an inactive slot is ignored.
        g.set_raw(topo.in_base[s8] + 1, topo.out_base[s128] + 4, -6.0, 0);
        g.set_raw(topo.in_base[Topology::slot_index("ASIO32").unwrap()], topo.out_base[s128], 0.0, 0);
        assert_eq!(e.update_grid(&g), 1);
        for _ in 0..WARMUP_BLOCKS + 8 {
            e.slot(s8).input.fill(0.0);
            e.slot(s8).input[256..512].fill(0.5);
            e.process();
        }
        let out = &e.slot(s128).output;
        let expect = 0.5 * 10f32.powf(-6.0 / 20.0);
        assert!((out[4 * 256 + 100] - expect).abs() < 1e-6, "{}", out[4 * 256 + 100]);
        assert!(out[..4 * 256].iter().all(|&x| x == 0.0));
    }
}

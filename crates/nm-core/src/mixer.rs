//! Matrix mixing kernel with click-free linear gain ramps.

use crate::triple::{Reader, Writer, triple};

/// Maximum compiled points per list.
pub const MAX_POINTS: usize = 0x2000;
/// Maximum outputs accepted by the mixer.
pub const MAX_OUTPUTS: usize = 4096;
/// Blocks of silence emitted after (re)initialisation.
pub const WARMUP_BLOCKS: u32 = 32;
/// Gains above this are clamped.
pub const MAX_DB: f32 = 24.0;
/// Gains at or below this are treated as off.
pub const MIN_DB: f32 = -100.0;

/// Ramp length in samples for a sample rate.
pub fn ramp_length(sample_rate: u32) -> usize {
    if sample_rate > 176_399 {
        4096
    } else if sample_rate > 88_199 {
        2048
    } else {
        1024
    }
}

/// dB + flags → linear gain, exactly as VB-Audio Matrix compiles a cross-point.
pub fn point_gain(db: f32, flags: u8) -> f32 {
    let db = db.min(MAX_DB);
    let mut lin = if db > MIN_DB { 10f64.powf(db as f64 * 0.05) as f32 } else { 0.0 };
    if flags & crate::grid::FLAG_PHASE != 0 {
        lin = -lin;
    }
    if flags & crate::grid::FLAG_MUTE != 0 {
        lin = 0.0;
    }
    lin
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompiledPoint {
    pub input: u32,
    pub output: u32,
    pub gain: f32,
}

/// The control-thread side: compiles gain matrices and publishes them.
pub struct MixerControl {
    writer: Writer<Vec<CompiledPoint>>,
    nb_in: usize,
    nb_out: usize,
}

impl MixerControl {
    /// Compiles a dense `[nb_in][nb_out]` dB matrix plus flags and publishes it.
    /// Returns the number of active points (capped at `MAX_POINTS`).
    pub fn compile(&mut self, db: &[f32], flags: &[u8]) -> usize {
        assert_eq!(db.len(), self.nb_in * self.nb_out);
        let list = self.writer.back();
        list.clear();
        'outer: for i in 0..self.nb_in {
            let row = i * self.nb_out;
            for o in 0..self.nb_out {
                let g = point_gain(db[row + o], flags[row + o]);
                if g != 0.0 {
                    if list.len() == MAX_POINTS {
                        break 'outer;
                    }
                    list.push(CompiledPoint { input: i as u32, output: o as u32, gain: g });
                }
            }
        }
        let n = list.len();
        self.writer.publish();
        n
    }
}

/// The audio-thread side. All buffers are preallocated; `process` never allocates or blocks.
pub struct MixerProcessor {
    reader: Reader<Vec<CompiledPoint>>,
    nb_in: usize,
    nb_out: usize,
    ramp_len: usize,
    inv_ramp: f32,
    remaining: usize,
    warmup: u32,
    have_list: bool,
    current: Vec<f32>,
    step: Vec<f32>,
    /// Generation stamp per cross-point, used to find points dropped by a new list.
    stamp: Vec<u32>,
    generation: u32,
    active: Vec<CompiledPoint>,
    fading: Vec<CompiledPoint>,
}

pub fn mixer(sample_rate: u32, nb_in: usize, nb_out: usize) -> (MixerControl, MixerProcessor) {
    assert!(nb_out <= MAX_OUTPUTS, "too many outputs");
    let (writer, reader) = triple(Vec::with_capacity(MAX_POINTS));
    let ramp_len = ramp_length(sample_rate);
    let n = nb_in * nb_out;
    (
        MixerControl { writer, nb_in, nb_out },
        MixerProcessor {
            reader,
            nb_in,
            nb_out,
            ramp_len,
            inv_ramp: 1.0 / ramp_len as f32,
            remaining: 0,
            warmup: 0,
            have_list: false,
            current: vec![0.0; n],
            step: vec![0.0; n],
            stamp: vec![0; n],
            generation: 0,
            active: Vec::with_capacity(MAX_POINTS),
            fading: Vec::with_capacity(MAX_POINTS),
        },
    )
}

impl MixerProcessor {
    pub fn ramp_len(&self) -> usize {
        self.ramp_len
    }

    /// Mixes one block. `input` is planar `[nb_in][frames]`, `output` planar `[nb_out][frames]`.
    /// `touched[o]` is set for every output that received at least one active point.
    pub fn process(&mut self, input: &[f32], output: &mut [f32], touched: &mut [bool], frames: usize) {
        debug_assert_eq!(input.len(), self.nb_in * frames);
        debug_assert_eq!(output.len(), self.nb_out * frames);
        output.fill(0.0);
        touched.fill(false);
        if self.warmup < WARMUP_BLOCKS {
            self.warmup += 1;
            return;
        }
        let mut new_ramp = false;
        if self.remaining == 0 && self.reader.update() {
            self.take_new_list();
            self.have_list = true;
            self.remaining = self.ramp_len;
            new_ramp = true;
        }
        if !self.have_list {
            return;
        }
        let nr = frames.min(self.remaining);
        let ends_ramp = nr == self.remaining;
        let (cur, step, inv) = (&mut self.current, &mut self.step, self.inv_ramp);
        let nb_out = self.nb_out;
        let mut run = |p: &CompiledPoint, touched: &mut [bool], output: &mut [f32]| {
            let (i, o) = (p.input as usize, p.output as usize);
            let k = i * nb_out + o;
            touched[o] = true;
            let mut g = cur[k];
            if new_ramp {
                step[k] = (p.gain - g) * inv;
            }
            let s = step[k];
            let src = &input[i * frames..(i + 1) * frames];
            let dst = &mut output[o * frames..(o + 1) * frames];
            for t in 0..nr {
                dst[t] += g * src[t];
                g += s;
            }
            if ends_ramp {
                g = p.gain;
            }
            for t in nr..frames {
                dst[t] += g * src[t];
            }
            cur[k] = g;
        };
        for p in &self.active {
            run(p, touched, output);
        }
        if self.remaining > 0 {
            for p in &self.fading {
                run(p, touched, output);
            }
        }
        self.remaining -= nr;
    }

    fn take_new_list(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let list = self.reader.front();
        for p in list {
            self.stamp[p.input as usize * self.nb_out + p.output as usize] = generation;
        }
        // Points that were live (active or still fading) and are absent now fade to zero.
        self.fading.retain(|p| self.current[p.input as usize * self.nb_out + p.output as usize] != 0.0);
        for p in self.active.iter().chain(self.fading.clone().iter()) {
            let k = p.input as usize * self.nb_out + p.output as usize;
            if self.stamp[k] != generation && self.current[k] != 0.0 && self.fading.len() < MAX_POINTS {
                if !self.fading.iter().any(|f| f.input == p.input && f.output == p.output) {
                    self.fading.push(CompiledPoint { gain: 0.0, ..*p });
                }
            }
        }
        self.fading.retain(|p| self.stamp[p.input as usize * self.nb_out + p.output as usize] != generation);
        self.active.clear();
        self.active.extend_from_slice(list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{FLAG_MUTE, FLAG_PHASE};
    use crate::grid::NO_POINT;

    fn warm(p: &mut MixerProcessor, frames: usize) {
        let (ni, no) = (p.nb_in, p.nb_out);
        for _ in 0..WARMUP_BLOCKS {
            p.process(&vec![0.0; ni * frames], &mut vec![0.0; no * frames], &mut vec![false; no], frames);
        }
    }

    #[test]
    fn gain_law() {
        assert_eq!(point_gain(0.0, 0), 1.0);
        assert!((point_gain(-6.0, 0) - 0.501_187_2).abs() < 1e-6);
        assert_eq!(point_gain(40.0, 0), point_gain(24.0, 0));
        assert_eq!(point_gain(-100.0, 0), 0.0);
        assert!(point_gain(-99.9, 0) > 0.0);
        assert_eq!(point_gain(0.0, FLAG_PHASE), -1.0);
        assert_eq!(point_gain(0.0, FLAG_MUTE | FLAG_PHASE), 0.0);
        assert_eq!(point_gain(NO_POINT, 0), 0.0);
    }

    #[test]
    fn ramp_lengths() {
        assert_eq!(ramp_length(48_000), 1024);
        assert_eq!(ramp_length(88_200), 2048);
        assert_eq!(ramp_length(176_400), 4096);
    }

    #[test]
    fn warmup_is_silent_then_ramps_linearly() {
        let (mut c, mut p) = mixer(48_000, 1, 1);
        c.compile(&[0.0], &[0]);
        let frames = 256;
        let input = vec![1.0; frames];
        let mut out = vec![0.0; frames];
        let mut touched = [false];
        for _ in 0..WARMUP_BLOCKS {
            p.process(&input, &mut out, &mut touched, frames);
            assert!(out.iter().all(|&x| x == 0.0));
        }
        // Ramp 0 → 1 over 1024 samples: sample t has gain t/1024.
        p.process(&input, &mut out, &mut touched, frames);
        assert!(touched[0]);
        assert_eq!(out[0], 0.0);
        assert!((out[255] - 255.0 / 1024.0).abs() < 1e-5);
        for _ in 0..3 {
            p.process(&input, &mut out, &mut touched, frames);
        }
        // Ramp ended exactly at the block boundary; the gain snapped to the target.
        p.process(&input, &mut out, &mut touched, frames);
        assert!(out.iter().all(|&x| x == 1.0));
    }

    #[test]
    fn removed_point_fades_out_then_stops() {
        let (mut c, mut p) = mixer(48_000, 1, 1);
        warm(&mut p, 512);
        c.compile(&[0.0], &[0]);
        let input = vec![1.0; 512];
        let (mut out, mut touched) = (vec![0.0; 512], [false]);
        for _ in 0..3 {
            p.process(&input, &mut out, &mut touched, 512);
        }
        assert_eq!(out[511], 1.0);
        c.compile(&[NO_POINT], &[0]);
        p.process(&input, &mut out, &mut touched, 512);
        assert!((out[0] - 1.0).abs() < 1e-6 && out[511] < 0.51 && out[511] > 0.49);
        p.process(&input, &mut out, &mut touched, 512);
        assert!(out[511].abs() < 2e-3);
        p.process(&input, &mut out, &mut touched, 512);
        assert!(out.iter().all(|&x| x == 0.0));
        assert!(!touched[0]);
    }

    #[test]
    fn change_during_ramp_is_deferred() {
        let (mut c, mut p) = mixer(48_000, 1, 1);
        warm(&mut p, 256);
        c.compile(&[0.0], &[0]);
        let input = vec![1.0; 256];
        let (mut out, mut touched) = (vec![0.0; 256], [false]);
        p.process(&input, &mut out, &mut touched, 256); // ramp starts toward 1.0
        c.compile(&[-6.0], &[0]); // arrives mid-ramp
        for _ in 0..3 {
            p.process(&input, &mut out, &mut touched, 256);
        }
        // First ramp completed untouched; its last sample still uses g before the final step.
        assert!((out[255] - 1023.0 / 1024.0).abs() < 1e-6);
        p.process(&input, &mut out, &mut touched, 256); // second ramp starts now
        assert!(out[0] == 1.0 && out[255] < 1.0, "{} {}", out[0], out[255]);
    }

    #[test]
    fn sums_multiple_inputs() {
        let (mut c, mut p) = mixer(48_000, 2, 1);
        warm(&mut p, 1024);
        c.compile(&[0.0, 0.0], &[0, FLAG_PHASE]);
        let mut input = vec![0.5; 1024];
        input.extend(vec![0.25; 1024]);
        let (mut out, mut touched) = (vec![0.0; 1024], [false]);
        p.process(&input, &mut out, &mut touched, 1024);
        p.process(&input, &mut out, &mut touched, 1024);
        assert!(out.iter().all(|&x| (x - 0.25).abs() < 1e-7));
    }
}

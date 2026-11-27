//! Device FIFO between the engine clock and a non-master device, with dropout concealment.

/// Minimum ring size in frames.
pub const MIN_RING: usize = 48;

/// Result of a FIFO read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    Ok,
    /// Not enough data (counted, output zeroed, refill armed).
    Underrun,
    /// Waiting until the ring is half full after an underrun.
    Refilling,
    /// The block's sample rate differs from the ring's.
    RateMismatch,
}

/// Interleaved ring buffer.
pub struct DeviceFifo {
    channels: usize,
    size: usize,
    data: Vec<f32>,
    write: usize,
    read: usize,
    pub sample_rate: u32,
    pub underruns: u32,
    pub overruns: u32,
    refill: bool,
}

impl DeviceFifo {
    pub fn new(channels: usize, frames: usize, sample_rate: u32) -> Self {
        let size = frames.max(MIN_RING);
        Self { channels, size, data: vec![0.0; size * channels], write: 0, read: 0, sample_rate, underruns: 0, overruns: 0, refill: true }
    }

    pub fn available(&self) -> usize {
        (self.write + self.size - self.read) % self.size
    }

    /// Writes planar `[ch][frames]` samples; frames that do not fit are dropped (overrun).
    pub fn write(&mut self, planar: &[f32], frames: usize) {
        let free = self.size - 1 - self.available();
        if frames > free {
            self.overruns += 1;
        }
        for t in 0..frames.min(free) {
            let w = (self.write + t) % self.size;
            for ch in 0..self.channels {
                self.data[w * self.channels + ch] = planar[ch * frames + t];
            }
        }
        self.write = (self.write + frames.min(free)) % self.size;
    }

    /// Reads planar `[ch][frames]`. With `accumulate`, samples are added (several slots on one
    /// device); otherwise the destination is overwritten, or zeroed on underrun.
    pub fn read(&mut self, out: &mut [f32], frames: usize, sample_rate: u32, accumulate: bool) -> Read {
        if sample_rate != self.sample_rate {
            return Read::RateMismatch;
        }
        let avail = self.available();
        let status = if self.refill {
            if avail < self.size / 2 {
                Some(Read::Refilling)
            } else if avail <= frames {
                Some(Read::Refilling)
            } else {
                self.refill = false;
                None
            }
        } else if avail < frames {
            Some(Read::Underrun)
        } else {
            None
        };
        if let Some(s) = status {
            self.underruns += 1;
            if !accumulate {
                out[..self.channels * frames].fill(0.0);
            }
            self.refill = true;
            return s;
        }
        for t in 0..frames {
            let r = (self.read + t) % self.size;
            for ch in 0..self.channels {
                let x = self.data[r * self.channels + ch];
                let d = &mut out[ch * frames + t];
                *d = if accumulate { *d + x } else { x };
            }
        }
        self.read = (self.read + frames) % self.size;
        Read::Ok
    }
}

/// Dropout concealment: keeps the last good block and, while data
/// is missing, plays it reversed, then forward, then reversed fading to silence; on recovery it
/// crossfades back.
pub struct Concealer {
    channels: usize,
    hold: Vec<f32>,
    hold_frames: usize,
    /// Consecutive missing blocks (0..=1024).
    missing: u32,
}

impl Concealer {
    pub fn new(channels: usize, max_frames: usize) -> Self {
        Self { channels, hold: vec![0.0; channels * max_frames], hold_frames: 0, missing: 0 }
    }

    /// Call after every block with `ok` = whether real data arrived; `block` is planar
    /// `[ch][frames]` and is rewritten in place.
    pub fn process(&mut self, block: &mut [f32], frames: usize, ok: bool) {
        if ok {
            if self.missing == 0 {
                self.hold[..self.channels * frames].copy_from_slice(&block[..self.channels * frames]);
                self.hold_frames = frames;
            } else {
                self.render(block, frames, true);
                self.missing = 0;
            }
        } else if self.hold_frames != 0 {
            self.render(block, frames, false);
            self.missing = (self.missing + 1).min(1024);
        }
    }

    fn render(&self, block: &mut [f32], frames: usize, recovering: bool) {
        let n = frames.min(self.hold_frames);
        let fade = recovering || self.missing == 2;
        let step = if fade { 1.0 / n as f32 } else { 0.0 };
        for ch in 0..self.channels {
            let dst = &mut block[ch * frames..ch * frames + n];
            let hold = &self.hold[ch * self.hold_frames..ch * self.hold_frames + n];
            let (mut a, mut b) = (1.0f32, 0.0f32); // hold weight, block weight
            match self.missing {
                // Forward hold crossfaded to the block (static when not fading).
                1 => {
                    for t in 0..n {
                        dst[t] = b * dst[t] + a * hold[t];
                        a -= step;
                        b += step;
                    }
                }
                // Reversed hold crossfaded to the block.
                0 | 2 => {
                    for t in 0..n {
                        dst[t] = b * dst[t] + a * hold[n - 1 - t];
                        a -= step;
                        b += step;
                    }
                }
                // Long dropout: fade the block in from silence on recovery, else leave it (silence).
                _ => {
                    if recovering {
                        let mut g = 0.0;
                        for x in dst.iter_mut() {
                            *x *= g;
                            g += step;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prebuffers_to_half_then_streams_and_underruns() {
        let mut f = DeviceFifo::new(1, 64, 48_000);
        let mut out = [9.0f32; 16];
        assert_eq!(f.read(&mut out, 16, 48_000, false), Read::Refilling);
        assert!(out.iter().all(|&x| x == 0.0));
        f.write(&(0..32).map(|x| x as f32).collect::<Vec<_>>(), 32);
        assert_eq!(f.read(&mut out, 16, 48_000, false), Read::Ok);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[15], 15.0);
        assert_eq!(f.read(&mut out, 16, 48_000, false), Read::Ok);
        assert_eq!(f.read(&mut out, 16, 48_000, false), Read::Underrun);
        assert_eq!(f.read(&mut out, 16, 44_100, false), Read::RateMismatch);
    }

    #[test]
    fn concealment_sequence() {
        let mut c = Concealer::new(1, 4);
        let mut good = [1.0, 2.0, 3.0, 4.0];
        c.process(&mut good, 4, true);
        let mut b = [0.0; 4];
        c.process(&mut b, 4, false);
        assert_eq!(b, [4.0, 3.0, 2.0, 1.0]); // 1st missing: reversed
        let mut b = [0.0; 4];
        c.process(&mut b, 4, false);
        assert_eq!(b, [1.0, 2.0, 3.0, 4.0]); // 2nd: forward
        let mut b = [0.0; 4];
        c.process(&mut b, 4, false);
        assert_eq!(b, [4.0, 2.25, 1.0, 0.25]); // 3rd: reversed, fading out
        let mut b = [0.0; 4];
        c.process(&mut b, 4, false);
        assert_eq!(b, [0.0; 4]); // then silence
        let mut b = [8.0; 4];
        c.process(&mut b, 4, true);
        assert_eq!(b, [0.0, 2.0, 4.0, 6.0]); // fade in from silence
    }
}

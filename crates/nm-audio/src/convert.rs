//! Sample-format conversion between device buffers and the engine's planar f32 blocks.

/// Device sample formats handled by the back-ends (little-endian only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    I16,
    /// Packed 3-byte samples.
    I24,
    /// 32-bit container; `bits` significant bits right-aligned (ASIO Int32LSB16/18/20/24, or 32).
    /// WASAPI 24-in-32 samples are left-aligned, i.e. `I32 { bits: 32 }`.
    I32 { bits: u8 },
    F32,
    F64,
}

impl Format {
    pub const fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 { .. } | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    /// ASIO sample type code → format (big-endian and DSD types are not supported).
    pub const fn from_asio(t: i32) -> Option<Self> {
        Some(match t {
            16 => Self::I16,
            17 => Self::I24,
            18 => Self::I32 { bits: 32 },
            19 => Self::F32,
            20 => Self::F64,
            24 => Self::I32 { bits: 16 },
            25 => Self::I32 { bits: 18 },
            26 => Self::I32 { bits: 20 },
            27 => Self::I32 { bits: 24 },
            _ => return None,
        })
    }

    #[inline]
    fn get(self, b: &[u8]) -> f32 {
        match self {
            Self::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            Self::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            Self::I32 { bits } => {
                let v = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                (v as f64 / (1u64 << (bits - 1)) as f64) as f32
            }
            Self::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::F64 => f64::from_le_bytes(b[..8].try_into().unwrap()) as f32,
        }
    }

    #[inline]
    fn put(self, x: f32, b: &mut [u8]) {
        let x = if x.is_finite() { x } else { 0.0 };
        match self {
            Self::I16 => b[..2].copy_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()),
            Self::I24 => {
                let v = (x.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                b[..3].copy_from_slice(&v.to_le_bytes()[..3]);
            }
            Self::I32 { bits } => {
                let m = ((1u64 << (bits - 1)) - 1) as f64;
                let v = (x.clamp(-1.0, 1.0) as f64 * m).round() as i32;
                b[..4].copy_from_slice(&v.to_le_bytes());
            }
            Self::F32 => b[..4].copy_from_slice(&x.to_le_bytes()),
            Self::F64 => b[..8].copy_from_slice(&(x as f64).to_le_bytes()),
        }
    }

    /// Non-interleaved device channel → planar slice.
    pub fn read_channel(self, src: &[u8], dst: &mut [f32]) {
        let n = self.bytes();
        for (d, s) in dst.iter_mut().zip(src.chunks_exact(n)) {
            *d = self.get(s);
        }
    }

    /// Planar slice → non-interleaved device channel.
    pub fn write_channel(self, src: &[f32], dst: &mut [u8]) {
        let n = self.bytes();
        for (s, d) in src.iter().zip(dst.chunks_exact_mut(n)) {
            self.put(*s, d);
        }
    }

    /// Interleaved device frames (`dev_ch` channels) → planar `[ch][frames]` (first `ch` channels).
    pub fn deinterleave(self, src: &[u8], dev_ch: usize, dst: &mut [f32], ch: usize, frames: usize) {
        let n = self.bytes();
        for t in 0..frames {
            for c in 0..ch {
                let o = (t * dev_ch + c) * n;
                dst[c * frames + t] = self.get(&src[o..o + n]);
            }
        }
    }

    /// Planar `[ch][frames]` → interleaved device frames; extra device channels are zeroed.
    pub fn interleave(self, src: &[f32], ch: usize, dst: &mut [u8], dev_ch: usize, frames: usize) {
        let n = self.bytes();
        for t in 0..frames {
            for c in 0..dev_ch {
                let o = (t * dev_ch + c) * n;
                self.put(if c < ch { src[c * frames + t] } else { 0.0 }, &mut dst[o..o + n]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips() {
        for f in [Format::I16, Format::I24, Format::I32 { bits: 32 }, Format::I32 { bits: 24 }, Format::F32, Format::F64] {
            let src = [0.0f32, 0.5, -0.5, 0.999, -1.0];
            let mut bytes = vec![0u8; src.len() * f.bytes()];
            f.write_channel(&src, &mut bytes);
            let mut back = [0f32; 5];
            f.read_channel(&bytes, &mut back);
            for (a, b) in src.iter().zip(back) {
                assert!((a - b).abs() < 1e-4, "{f:?}: {a} vs {b}");
            }
        }
        // Int32LSB24: 0.5 → 0x400000 right-aligned.
        let mut b = [0u8; 4];
        Format::I32 { bits: 24 }.write_channel(&[0.5], &mut b);
        assert_eq!(i32::from_le_bytes(b), 0x3f_ffff + 1);
    }

    #[test]
    fn interleave_pads_extra_channels() {
        let planar = [1.0f32, 2.0, -1.0, -2.0]; // 2 ch × 2 frames, scaled below
        let p: Vec<f32> = planar.iter().map(|x| x * 0.25).collect();
        let mut bytes = vec![0u8; 3 * 2 * 4];
        Format::F32.interleave(&p, 2, &mut bytes, 3, 2);
        let mut back = vec![0f32; 3 * 2];
        Format::F32.deinterleave(&bytes, 3, &mut back, 3, 2);
        assert_eq!(back, [0.25, 0.5, -0.25, -0.5, 0.0, 0.0]);
    }
}

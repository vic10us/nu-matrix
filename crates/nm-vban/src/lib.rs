//! VBAN packet header plus the TEXT and SERVICE sub-protocols as used by the matrix.
//! Audio/serial/frame streams are added separately.

pub const HEADER: usize = 28;
pub const MAGIC: &[u8; 4] = b"VBAN";

/// Sub-protocol = byte 4 & 0xE0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Audio,
    Serial,
    Text,
    Service,
    Frame,
    Other(u8),
}

impl Protocol {
    pub fn from_byte(b: u8) -> Self {
        match b & 0xE0 {
            0x00 => Self::Audio,
            0x20 => Self::Serial,
            0x40 => Self::Text,
            0x60 => Self::Service,
            0x80 => Self::Frame,
            x => Self::Other(x),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub format_sr: u8,
    pub format_nbs: u8,
    pub format_nbc: u8,
    pub format_bit: u8,
    pub stream: [u8; 16],
    pub frame: u32,
}

impl Header {
    pub fn parse(p: &[u8]) -> Option<Self> {
        if p.len() < HEADER || &p[..4] != MAGIC {
            return None;
        }
        let mut stream = [0u8; 16];
        stream.copy_from_slice(&p[8..24]);
        Some(Self { format_sr: p[4], format_nbs: p[5], format_nbc: p[6], format_bit: p[7], stream, frame: u32::from_le_bytes(p[24..28].try_into().ok()?) })
    }
    pub fn protocol(&self) -> Protocol {
        Protocol::from_byte(self.format_sr)
    }
    pub fn stream_name(&self) -> &str {
        let end = self.stream.iter().position(|&b| b == 0).unwrap_or(16);
        std::str::from_utf8(&self.stream[..end]).unwrap_or("")
    }
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&[self.format_sr, self.format_nbs, self.format_nbc, self.format_bit]);
        out.extend_from_slice(&self.stream);
        out.extend_from_slice(&self.frame.to_le_bytes());
    }
}

pub fn stream_name(name: &str) -> [u8; 16] {
    let mut s = [0u8; 16];
    let b = name.as_bytes();
    s[..b.len().min(16)].copy_from_slice(&b[..b.len().min(16)]);
    s
}

/// Text encoding (`format_bit & 0xF0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    /// 0x00: the system ANSI code page (VB-Audio Matrix uses `CP_ACP`).
    Ansi,
    /// 0x10.
    Utf8,
    /// 0x20.
    Utf16,
}

/// Decodes a TEXT packet the way VB-Audio Matrix accepts it: `nbs & 0x80 == 0` and
/// `bit & 8 == 0`; text up to the first NUL. ANSI is decoded as Windows-1252, the code page of
/// the test machine.
pub fn decode_text(p: &[u8]) -> Option<(Header, String)> {
    let h = Header::parse(p)?;
    if h.protocol() != Protocol::Text || h.format_nbs & 0x80 != 0 || h.format_bit & 8 != 0 {
        return None;
    }
    let body = &p[HEADER..];
    let text = match h.format_bit & 0xF0 {
        0x00 => body.iter().take_while(|&&b| b != 0).map(|&b| cp1252(b)).collect(),
        0x10 => String::from_utf8_lossy(&body[..body.iter().position(|&b| b == 0).unwrap_or(body.len())]).into_owned(),
        0x20 => {
            let units: Vec<u16> = body.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
            String::from_utf16_lossy(&units)
        }
        _ => return None,
    };
    Some((h, text))
}

/// Builds a TEXT packet.
pub fn encode_text(stream: &str, frame: u32, enc: TextEncoding, text: &str) -> Vec<u8> {
    let bit = match enc {
        TextEncoding::Ansi => 0x00,
        TextEncoding::Utf8 => 0x10,
        TextEncoding::Utf16 => 0x20,
    };
    let mut out = Vec::with_capacity(HEADER + text.len());
    Header { format_sr: 0x40, format_nbs: 0, format_nbc: 0, format_bit: bit, stream: stream_name(stream), frame }.write(&mut out);
    match enc {
        TextEncoding::Utf16 => text.encode_utf16().for_each(|u| out.extend_from_slice(&u.to_le_bytes())),
        _ => out.extend_from_slice(text.as_bytes()),
    }
    out
}

/// Maximum reply text (0x59c bytes).
pub const MAX_REPLY: usize = 0x59c;

/// "Request Reply" service packet: byte4 0x60, nbs 0x80, nbc 0x02.
pub fn encode_reply(frame: u32, text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    Header { format_sr: 0x60, format_nbs: 0x80, format_nbc: 0x02, format_bit: 0, stream: stream_name("Request Reply"), frame }.write(&mut out);
    let b = text.as_bytes();
    out.extend_from_slice(&b[..b.len().min(MAX_REPLY)]);
    out
}

fn cp1252(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C,
        0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    match b {
        0x80..=0x9F => char::from_u32(HIGH[(b - 0x80) as usize] as u32).unwrap_or('?'),
        _ => b as char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_roundtrip_and_ansi_double_encoding() {
        let p = encode_text("Command1", 7, TextEncoding::Utf8, "Point(A.IN[1],B.OUT[1]).dBGain = ?;");
        let (h, t) = decode_text(&p).unwrap();
        assert_eq!((h.stream_name(), h.frame, t.as_str()), ("Command1", 7, "Point(A.IN[1],B.OUT[1]).dBGain = ?;"));
        // UTF-8 bytes sent as ANSI decode to the double-encoded form (É → Ã‰).
        let p = encode_text("Command1", 0, TextEncoding::Ansi, "É");
        assert_eq!(decode_text(&p).unwrap().1, "Ã‰");
        let p = encode_text("Command1", 0, TextEncoding::Utf16, "É");
        assert_eq!(decode_text(&p).unwrap().1, "É");
    }

    #[test]
    fn reply_header_matches_original() {
        let r = encode_reply(5, "x = 1;");
        assert_eq!(&r[..8], b"VBAN\x60\x80\x02\x00");
        assert_eq!(&r[8..21], b"Request Reply");
        assert_eq!(&r[28..], b"x = 1;");
    }
}

// ---------------------------------------------------------------------- audio (sub-protocol 0x00)

/// Sample rates by `format_SR & 0x1F`.
pub const SAMPLE_RATES: [u32; 21] = [6000, 12000, 24000, 48000, 96000, 192000, 384000, 8000, 16000, 32000, 64000, 128000, 256000, 512000, 11025, 22050, 44100, 88200, 176400, 352800, 705600];
/// Maximum samples per packet and payload bytes per packet.
pub const MAX_SAMPLES: usize = 256;
pub const MAX_PAYLOAD: usize = 1436;

/// Audio data types (`format_bit & 7`), PCM codec only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataType {
    U8 = 0,
    I16 = 1,
    I24 = 2,
    I32 = 3,
    F32 = 4,
    F64 = 5,
}

impl DataType {
    pub fn from_bits(b: u8) -> Option<Self> {
        Some(match b & 7 {
            0 => Self::U8,
            1 => Self::I16,
            2 => Self::I24,
            3 => Self::I32,
            4 => Self::F32,
            5 => Self::F64,
            _ => return None,
        })
    }
    pub fn bytes(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }
    fn get(self, b: &[u8]) -> f32 {
        match self {
            Self::U8 => (b[0] as f32 - 128.0) / 128.0,
            Self::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            Self::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            Self::I32 => (i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64 / 2_147_483_648.0) as f32,
            Self::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::F64 => f64::from_le_bytes(b[..8].try_into().unwrap()) as f32,
        }
    }
    fn put(self, x: f32, out: &mut Vec<u8>) {
        let x = if x.is_finite() { x } else { 0.0 };
        let c = x.clamp(-1.0, 1.0);
        match self {
            Self::U8 => out.push((c * 127.0 + 128.0).round() as u8),
            Self::I16 => out.extend_from_slice(&((c * 32767.0).round() as i16).to_le_bytes()),
            Self::I24 => out.extend_from_slice(&((c * 8_388_607.0).round() as i32).to_le_bytes()[..3]),
            Self::I32 => out.extend_from_slice(&((c as f64 * 2_147_483_647.0).round() as i32).to_le_bytes()),
            Self::F32 => out.extend_from_slice(&x.to_le_bytes()),
            Self::F64 => out.extend_from_slice(&(x as f64).to_le_bytes()),
        }
    }
}

pub fn sr_index(sr: u32) -> Option<u8> {
    SAMPLE_RATES.iter().position(|&r| r == sr).map(|i| i as u8)
}

/// A decoded audio packet: interleaved samples.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub header: Header,
    pub sample_rate: u32,
    pub channels: usize,
    pub frames: usize,
    pub data: Vec<f32>,
}

pub fn decode_audio(p: &[u8]) -> Option<Audio> {
    let h = Header::parse(p)?;
    if h.protocol() != Protocol::Audio || h.format_bit & 0xF0 != 0 {
        return None;
    }
    let sample_rate = *SAMPLE_RATES.get((h.format_sr & 0x1F) as usize)?;
    let (frames, channels) = (h.format_nbs as usize + 1, h.format_nbc as usize + 1);
    let t = DataType::from_bits(h.format_bit)?;
    let need = frames * channels * t.bytes();
    let body = p.get(HEADER..HEADER + need)?;
    let data = body.chunks_exact(t.bytes()).map(|b| t.get(b)).collect();
    Some(Audio { header: h, sample_rate, channels, frames, data })
}

/// Encodes planar `[ch][frames]` audio as packets (≤ 256 samples, ≤ 1436 payload bytes each);
/// `frame` is the stream's packet counter and is advanced.
pub fn encode_audio(stream: &str, frame: &mut u32, sample_rate: u32, t: DataType, planar: &[f32], channels: usize, frames: usize) -> Vec<Vec<u8>> {
    let Some(sri) = sr_index(sample_rate) else { return Vec::new() };
    let channels = channels.clamp(1, 256);
    let per = (MAX_PAYLOAD / (channels * t.bytes())).clamp(1, MAX_SAMPLES);
    let name = stream_name(stream);
    let mut out = Vec::new();
    let mut start = 0;
    while start < frames {
        let n = per.min(frames - start);
        let mut p = Vec::with_capacity(HEADER + n * channels * t.bytes());
        Header { format_sr: sri, format_nbs: (n - 1) as u8, format_nbc: (channels - 1) as u8, format_bit: t as u8, stream: name, frame: *frame }.write(&mut p);
        for k in start..start + n {
            for c in 0..channels {
                t.put(planar[c * frames + k], &mut p);
            }
        }
        *frame = frame.wrapping_add(1);
        out.push(p);
        start += n;
    }
    out
}

#[cfg(test)]
mod audio_tests {
    use super::*;

    #[test]
    fn audio_roundtrip_and_packet_limits() {
        let (ch, frames) = (8, 480);
        let planar: Vec<f32> = (0..ch * frames).map(|k| ((k % 200) as f32 / 100.0 - 1.0) * 0.5).collect();
        let mut frame = 7;
        let pk = encode_audio("Stream1", &mut frame, 48_000, DataType::I16, &planar, ch, frames);
        // 1436 / (8·2) = 89 samples per packet → 6 packets.
        assert_eq!(pk.len(), 6);
        assert!(pk.iter().all(|p| p.len() - HEADER <= MAX_PAYLOAD));
        assert_eq!(frame, 13);
        let mut back = vec![0f32; ch * frames];
        let mut t = 0;
        for p in &pk {
            let a = decode_audio(p).unwrap();
            assert_eq!((a.sample_rate, a.channels, a.header.stream_name()), (48_000, 8, "Stream1"));
            for k in 0..a.frames {
                for c in 0..ch {
                    back[c * frames + t + k] = a.data[k * ch + c];
                }
            }
            t += a.frames;
        }
        assert_eq!(t, frames);
        for (a, b) in planar.iter().zip(&back) {
            assert!((a - b).abs() < 1e-4);
        }
        assert_eq!(&pk[0][..8], &[b'V', b'B', b'A', b'N', 3, 88, 7, 1]);
    }
}

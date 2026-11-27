//! Shared-memory protocol used between the matrix engine and the virtual ASIO drivers.
//!
//! Shared-memory layout and handshake of the virtual ASIO devices.
//! All multi-process fields are accessed with atomic operations on the mapped block.

mod block;
pub mod server;
#[cfg(windows)]
mod mapping;

pub use block::{Block, ClaimError, Direction, SlotView};
pub use server::Server;
#[cfg(windows)]
pub use mapping::{Mapping, MappingError};

/// Number of ring buffers per channel and direction.
pub const NBUF: usize = 3;
/// Capacity of one ring buffer, in samples.
pub const MAX_FRAMES: usize = 2048;
/// Bytes per sample (Float32 or Int32).
pub const SAMPLE_BYTES: usize = 4;
/// Size of the header that precedes the client regions.
pub const HEADER_SIZE: usize = 0x280;
/// Offset of the first client slot descriptor in the header.
pub const SLOT_BASE: usize = 0x20;
/// Size of one client slot descriptor.
pub const SLOT_STRIDE: usize = 0x98;
/// A client slot whose heartbeat is older than this may be reclaimed.
pub const STALE_SLOT_MS: u32 = 2000;

/// Header field offsets.
pub mod hdr {
    pub const ENGINE_RUNNING: usize = 0x00;
    pub const NB_IN: usize = 0x04; // u16
    pub const NB_OUT: usize = 0x06; // u16
    pub const DATA_TYPE: usize = 0x08;
    pub const NBUF: usize = 0x0c;
    pub const REGION_IN: usize = 0x10;
    pub const REGION_OUT: usize = 0x14;
    pub const SAMPLE_RATE: usize = 0x18;
    pub const BUFFER_SIZE: usize = 0x1c;
}

/// Client slot field offsets (relative to the slot start).
pub mod slot {
    pub const STATE_BYTE: usize = 0x00;
    pub const IN_USE: usize = 0x44;
    pub const CLAIM: usize = 0x48;
    pub const OUT_WRITE_INDEX: usize = 0x58;
    pub const IN_READ_INDEX: usize = 0x5c;
    pub const HEARTBEAT: usize = 0x60;
    pub const DATA_TYPE: usize = 0x64;
    pub const IN_READY: usize = 0x68;
    pub const OUT_READY: usize = 0x74;
    pub const BUF_SAMPLE_RATE: usize = 0x80;
    pub const BUF_SIZE: usize = 0x8c;
}

/// Sample format exchanged through the block (header field `DATA_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleType {
    /// 0 — ASIOSTFloat32LSB.
    Float32,
    /// non-zero — ASIOSTInt32LSB.
    Int32,
}

impl SampleType {
    pub fn from_raw(v: i32) -> Self {
        if v == 0 { Self::Float32 } else { Self::Int32 }
    }
    pub fn raw(self) -> i32 {
        match self {
            Self::Float32 => 0,
            Self::Int32 => 1,
        }
    }
    /// ASIO sample type constant reported by `getChannelInfo`.
    pub fn asio_type(self) -> i32 {
        match self {
            Self::Float32 => 19,
            Self::Int32 => 18,
        }
    }
}

/// One of the eight virtual ASIO devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variant {
    /// Slot id used in settings files and scripts (`VASIO8`, `VASIO64A`, …).
    pub uniq: &'static str,
    /// Name registered under `HKLM\SOFTWARE\ASIO`.
    pub asio_name: &'static str,
    /// GUID that suffixes the shared-memory object name.
    pub guid: &'static str,
    /// Per-user registry key holding `VBoardSR` / `VBoardLatency` defaults.
    pub registry_key: &'static str,
    /// Channels in each direction.
    pub channels: usize,
    /// Number of client slots (simultaneous host applications).
    pub clients: usize,
}

impl Variant {
    /// Bytes of one direction (inputs or outputs) of one client.
    pub const fn region_size(&self) -> usize {
        self.channels * NBUF * MAX_FRAMES * SAMPLE_BYTES
    }
    /// Total size of the file mapping.
    pub const fn mapping_size(&self) -> usize {
        self.clients * 2 * self.region_size() + HEADER_SIZE
    }
    /// Name of the file-mapping object.
    pub fn mapping_name(&self) -> String {
        format!("VBVASIOClientV2{{{}}}", self.guid)
    }
    /// Channel name reported to ASIO hosts (1-based index).
    pub fn channel_name(&self, index: usize) -> String {
        format!("{} {}", &self.uniq, index + 1)
    }
    pub fn by_uniq(uniq: &str) -> Option<&'static Variant> {
        VARIANTS.iter().find(|v| v.uniq.eq_ignore_ascii_case(uniq))
    }
}

macro_rules! variant {
    ($uniq:literal, $name:literal, $guid:literal, $key:literal, $ch:literal, $cl:literal) => {
        Variant { uniq: $uniq, asio_name: $name, guid: $guid, registry_key: $key, channels: $ch, clients: $cl }
    };
}

/// All virtual ASIO devices, in the order VB-Audio Matrix lists them.
pub const VARIANTS: [Variant; 8] = [
    variant!("VASIO8", "VB-Matrix VASIO-8", "33E151FF-AA05-4f03-8285-9444FB933638", "VB-Audio\\VBAudioMatrix_ASIO8", 8, 4),
    variant!("VASIO64A", "VB-Matrix VASIO-64A", "3C3ABA66-472F-4821-AF80-7DFFC42E5B29", "VB-Audio\\VBAudioMatrix_ASIO64A", 64, 2),
    variant!("VASIO64B", "VB-Matrix VASIO-64B", "C5B83477-205F-4f5e-92D6-43F994A54E36", "VB-Audio\\VBAudioMatrix_ASIO64B", 64, 2),
    variant!("VASIO128", "VB-Matrix VASIO-128", "1727F366-E695-45c5-AEF3-441A3A4C5719", "VB-Audio\\VBAudioMatrix_ASIO128", 128, 1),
    variant!("VASIO32", "VB-Matrix VASIO-32", "BE7D38D5-59F2-4d04-AB78-4698AAC37919", "VB-Audio\\VBAudioMatrix_ASIO32", 32, 2),
    variant!("VASIO256A", "VB-Matrix VASIO-256A", "06F2A61F-842F-4f1e-B6E7-D486DCD716F5", "VB-Audio\\VBAudioMatrix_ASIO256A", 256, 1),
    variant!("VASIO256B", "VB-Matrix VASIO-256B", "54634688-0C65-43e3-9DA2-8434D3D4ECF1", "VB-Audio\\VBAudioMatrix_ASIO256B", 256, 1),
    variant!("VASIO512", "VB-Matrix VASIO-512", "CC3F9D05-37BF-4df5-90C2-99862027FD45", "VB-Audio\\VBAudioMatrix_ASIO512", 512, 1),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_sizes_match_original_drivers() {
        // Mapping sizes of the VB-Audio virtual ASIO drivers.
        let expected = [
            ("VASIO8", 0x30000, 0x180280),
            ("VASIO32", 0xC0000, 0x300280),
            ("VASIO64A", 0x180000, 0x600280),
            ("VASIO64B", 0x180000, 0x600280),
            ("VASIO128", 0x300000, 0x600280),
            ("VASIO256A", 0x600000, 0xC00280),
            ("VASIO256B", 0x600000, 0xC00280),
            ("VASIO512", 0xC00000, 0x1800280),
        ];
        for (uniq, region, size) in expected {
            let v = Variant::by_uniq(uniq).unwrap();
            assert_eq!(v.region_size(), region, "{uniq} region");
            assert_eq!(v.mapping_size(), size, "{uniq} size");
        }
    }

    #[test]
    fn names() {
        let v = Variant::by_uniq("vasio8").unwrap();
        assert_eq!(v.mapping_name(), "VBVASIOClientV2{33E151FF-AA05-4f03-8285-9444FB933638}");
        assert_eq!(v.channel_name(0), "VASIO8 1");
    }
}

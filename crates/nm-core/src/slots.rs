//! The fixed set of 54 routing slots.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    /// Internal clock pseudo-slot (no audio).
    Clock,
    /// Physical ASIO device.
    Asio,
    /// Physical Windows device (MME, WDM or KS), one direction.
    Windows,
    /// VBAN network stream.
    Vban,
    /// Virtual ASIO device served through shared memory.
    VirtualAsio,
    /// Virtual audio I/O (kernel driver endpoint).
    Vaio,
}

impl SlotKind {
    /// Type code stored in the low nibble of VB-Audio Matrix descriptor flags.
    pub const fn code(self) -> u32 {
        match self {
            Self::Asio => 1,
            Self::Windows => 2,
            Self::Vban => 3,
            Self::VirtualAsio => 4,
            Self::Vaio => 5,
            Self::Clock => 0xe,
        }
    }
    pub const fn is_hardware(self) -> bool {
        matches!(self, Self::Clock | Self::Asio | Self::Windows)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotDescriptor {
    pub uniq: &'static str,
    pub kind: SlotKind,
    pub channels: usize,
    pub has_inputs: bool,
    pub has_outputs: bool,
    /// VAIO / VBAN instance number (0-based).
    pub index: usize,
    /// Number of host clients (virtual ASIO only).
    pub clients: usize,
}

const fn d(uniq: &'static str, kind: SlotKind, channels: usize, i: bool, o: bool, index: usize, clients: usize) -> SlotDescriptor {
    SlotDescriptor { uniq, kind, channels, has_inputs: i, has_outputs: o, index, clients }
}

use SlotKind::*;

/// All slots, in the order VB-Audio Matrix iterates them (grid order, file order).
pub const SLOTS: [SlotDescriptor; 54] = [
    d("CLOCK", Clock, 0, false, false, 0, 0),
    d("ASIO32", Asio, 32, true, true, 0, 0),
    d("ASIO512", Asio, 512, true, true, 0, 0),
    d("ASIO256A", Asio, 256, true, true, 0, 0),
    d("ASIO256B", Asio, 256, true, true, 0, 0),
    d("ASIO128", Asio, 128, true, true, 0, 0),
    d("ASIO64A", Asio, 64, true, true, 0, 0),
    d("ASIO64B", Asio, 64, true, true, 0, 0),
    d("WIN1.IN", Windows, 8, true, false, 0, 0),
    d("WIN2.IN", Windows, 8, true, false, 0, 0),
    d("WIN3.IN", Windows, 8, true, false, 0, 0),
    d("WIN4.IN", Windows, 8, true, false, 0, 0),
    d("WIN5.IN", Windows, 8, true, false, 0, 0),
    d("WIN6.IN", Windows, 8, true, false, 0, 0),
    d("WIN7.IN", Windows, 8, true, false, 0, 0),
    d("WIN8.IN", Windows, 8, true, false, 0, 0),
    d("WIN1.OUT", Windows, 8, false, true, 0, 0),
    d("WIN2.OUT", Windows, 8, false, true, 0, 0),
    d("WIN3.OUT", Windows, 8, false, true, 0, 0),
    d("WIN4.OUT", Windows, 8, false, true, 0, 0),
    d("WIN5.OUT", Windows, 8, false, true, 0, 0),
    d("WIN6.OUT", Windows, 8, false, true, 0, 0),
    d("WIN7.OUT", Windows, 8, false, true, 0, 0),
    d("WIN8.OUT", Windows, 8, false, true, 0, 0),
    d("WIN32.IN", Windows, 32, true, false, 0, 0),
    d("WIN32.OUT", Windows, 32, false, true, 0, 0),
    d("WIN64.IN", Windows, 64, true, false, 0, 0),
    d("WIN64.OUT", Windows, 64, false, true, 0, 0),
    d("VAIO1", Vaio, 8, true, true, 0, 0),
    d("VAIO2", Vaio, 8, true, true, 1, 0),
    d("VAIO3", Vaio, 8, true, true, 2, 0),
    d("VAIO4", Vaio, 8, true, true, 3, 0),
    d("VAIO5", Vaio, 8, true, true, 4, 0),
    d("VAIO6", Vaio, 8, true, true, 5, 0),
    d("VAIO7", Vaio, 8, true, true, 6, 0),
    d("VAIO8", Vaio, 8, true, true, 7, 0),
    d("VBAN1", Vban, 8, true, true, 0, 0),
    d("VBAN2", Vban, 8, true, true, 1, 0),
    d("VBAN3", Vban, 8, true, true, 2, 0),
    d("VBAN4", Vban, 8, true, true, 3, 0),
    d("VBAN5", Vban, 8, true, true, 4, 0),
    d("VBAN6", Vban, 8, true, true, 5, 0),
    d("VBAN7", Vban, 8, true, true, 6, 0),
    d("VBAN8", Vban, 8, true, true, 7, 0),
    d("VBAN64", Vban, 64, true, true, 8, 0),
    d("VBAN128", Vban, 128, true, true, 9, 0),
    d("VASIO8", VirtualAsio, 8, true, true, 0, 4),
    d("VASIO128", VirtualAsio, 128, true, true, 0, 1),
    d("VASIO64A", VirtualAsio, 64, true, true, 0, 2),
    d("VASIO64B", VirtualAsio, 64, true, true, 0, 2),
    d("VASIO256A", VirtualAsio, 256, true, true, 0, 1),
    d("VASIO256B", VirtualAsio, 256, true, true, 0, 1),
    d("VASIO32", VirtualAsio, 32, true, true, 0, 2),
    d("VASIO512", VirtualAsio, 512, true, true, 0, 1),
];

/// Global channel layout: each slot's first input / output index in the routing grid.
#[derive(Debug, Clone)]
pub struct Topology {
    pub in_base: [usize; 54],
    pub out_base: [usize; 54],
    pub total_in: usize,
    pub total_out: usize,
}

impl Topology {
    /// Running totals in slot order, as VB-Audio Matrix computes them at start-up.
    pub fn new() -> Self {
        let (mut in_base, mut out_base) = ([0; 54], [0; 54]);
        let (mut ti, mut to) = (0, 0);
        for (s, d) in SLOTS.iter().enumerate() {
            in_base[s] = ti;
            out_base[s] = to;
            if d.has_inputs {
                ti += d.channels;
            }
            if d.has_outputs {
                to += d.channels;
            }
        }
        Self { in_base, out_base, total_in: ti, total_out: to }
    }

    pub fn slot_index(uniq: &str) -> Option<usize> {
        SLOTS.iter().position(|d| d.uniq.eq_ignore_ascii_case(uniq))
    }

    pub fn inputs(slot: usize) -> usize {
        if SLOTS[slot].has_inputs { SLOTS[slot].channels } else { 0 }
    }
    pub fn outputs(slot: usize) -> usize {
        if SLOTS[slot].has_outputs { SLOTS[slot].channels } else { 0 }
    }
}

impl Default for Topology {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals() {
        let t = Topology::new();
        // ASIO 32+512+256+256+128+64+64 = 1312; WIN in 8*8+32+64 = 160; VAIO 64; VBAN 64+64+128 = 256;
        // VASIO 8+128+64+64+256+256+32+512 = 1320.
        assert_eq!(t.total_in, 1312 + 160 + 64 + 256 + 1320);
        assert_eq!(t.total_out, 1312 + 160 + 64 + 256 + 1320);
        assert_eq!(t.in_base[Topology::slot_index("ASIO512").unwrap()], 32);
        assert_eq!(Topology::slot_index("vasio8"), Some(46));
    }
}

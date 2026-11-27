//! The routing grid: a dense dB gain matrix over all slot channels, with mute/phase flags and
//! channel names.

use crate::slots::{SLOTS, Topology};

/// Sentinel for "no cross-point". VB-Audio Matrix treats any value ≤ -1e9 as absent.
pub const NO_POINT: f32 = -1.0e9;
pub const FLAG_MUTE: u8 = 1;
pub const FLAG_PHASE: u8 = 2;
/// Maximum characters of a channel name (UTF-16 code units, including terminator).
pub const NAME_CAPACITY: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub db: f32,
    pub mute: bool,
    pub phase: bool,
}

/// A cross-point addressed by slot and 0-based channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Address {
    pub slot_in: usize,
    pub input: usize,
    pub slot_out: usize,
    pub output: usize,
}

#[derive(Clone)]
pub struct Grid {
    pub topo: Topology,
    db: Vec<f32>,
    flags: Vec<u8>,
    in_names: Vec<String>,
    out_names: Vec<String>,
}

impl Grid {
    pub fn new() -> Self {
        let topo = Topology::new();
        let n = topo.total_in * topo.total_out;
        Self {
            db: vec![NO_POINT; n],
            flags: vec![0; n],
            in_names: vec![String::new(); topo.total_in],
            out_names: vec![String::new(); topo.total_out],
            topo,
        }
    }

    fn index(&self, a: Address) -> Option<usize> {
        if a.input >= Topology::inputs(a.slot_in) || a.output >= Topology::outputs(a.slot_out) {
            return None;
        }
        let i = self.topo.in_base[a.slot_in] + a.input;
        let o = self.topo.out_base[a.slot_out] + a.output;
        Some(i * self.topo.total_out + o)
    }

    pub fn get(&self, a: Address) -> Option<Point> {
        let k = self.index(a)?;
        let db = self.db[k];
        (db > -1.0e9).then(|| Point { db, mute: self.flags[k] & FLAG_MUTE != 0, phase: self.flags[k] & FLAG_PHASE != 0 })
    }

    /// Creates or updates a point. Returns false if the address is out of range.
    pub fn set(&mut self, a: Address, p: Point) -> bool {
        let Some(k) = self.index(a) else { return false };
        self.db[k] = p.db;
        self.flags[k] = (p.mute as u8) * FLAG_MUTE | (p.phase as u8) * FLAG_PHASE;
        true
    }

    /// Removes a point (`Point(...).Reset`). Returns true if one existed.
    pub fn remove(&mut self, a: Address) -> bool {
        let Some(k) = self.index(a) else { return false };
        let existed = self.db[k] > -1.0e9;
        self.db[k] = NO_POINT;
        self.flags[k] = 0;
        existed
    }

    /// Raw access by global input / output index (VB-Audio Matrix's matrix coordinates).
    pub fn raw(&self, i: usize, o: usize) -> (f32, u8) {
        let k = i * self.topo.total_out + o;
        (self.db[k], self.flags[k])
    }
    pub fn set_raw(&mut self, i: usize, o: usize, db: f32, flags: u8) {
        let k = i * self.topo.total_out + o;
        self.db[k] = db;
        self.flags[k] = flags;
    }
    pub fn exists_raw(&self, i: usize, o: usize) -> bool {
        self.db[i * self.topo.total_out + o] > -1.0e9
    }

    pub fn clear(&mut self) {
        self.db.fill(NO_POINT);
        self.flags.fill(0);
    }

    /// Dense views for the mixer (`[total_in][total_out]`).
    pub fn db_matrix(&self) -> &[f32] {
        &self.db
    }
    pub fn flag_matrix(&self) -> &[u8] {
        &self.flags
    }

    /// All existing points in file order: in-slot, input, out-slot, output.
    /// Every point, in global (input, output) order. Scans the dense arrays linearly.
    pub fn points(&self) -> impl Iterator<Item = (Address, Point)> + '_ {
        let no = self.topo.total_out;
        let slot_of = |base: &[usize; 54], x: usize, has: fn(usize) -> usize| {
            (0..SLOTS.len()).rev().find(|&s| has(s) > 0 && base[s] <= x).map(|s| (s, x - base[s]))
        };
        self.db.iter().enumerate().filter(|(_, d)| **d > NO_POINT).filter_map(move |(k, &db)| {
            let (gi, go) = (k / no, k % no);
            let (si, i) = slot_of(&self.topo.in_base, gi, Topology::inputs)?;
            let (so, o) = slot_of(&self.topo.out_base, go, Topology::outputs)?;
            let f = self.flags[k];
            Some((Address { slot_in: si, input: i, slot_out: so, output: o }, Point { db, mute: f & FLAG_MUTE != 0, phase: f & FLAG_PHASE != 0 }))
        })
    }

    pub fn input_name(&self, slot: usize, ch: usize) -> &str {
        &self.in_names[self.topo.in_base[slot] + ch]
    }
    pub fn output_name(&self, slot: usize, ch: usize) -> &str {
        &self.out_names[self.topo.out_base[slot] + ch]
    }
    pub fn set_input_name(&mut self, slot: usize, ch: usize, name: &str) {
        let k = self.topo.in_base[slot] + ch;
        self.in_names[k] = truncate_name(name);
    }
    pub fn set_output_name(&mut self, slot: usize, ch: usize, name: &str) {
        let k = self.topo.out_base[slot] + ch;
        self.out_names[k] = truncate_name(name);
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self::new()
    }
}

/// Names are stored in a 64-unit UTF-16 buffer (63 usable code units).
fn truncate_name(s: &str) -> String {
    let mut units = 0;
    s.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units < NAME_CAPACITY
        })
        .collect()
}

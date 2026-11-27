//! Preset patches and zone operations.
//!
//! All coordinates here are global grid indices unless a function says "view".

use crate::activity::Activity;
use crate::grid::{FLAG_MUTE, FLAG_PHASE, Grid, NO_POINT};

pub const PRESET_COUNT: usize = 64;
pub const MAX_ZONES: usize = 64;
pub const MAX_POINTS: usize = 0x2000;

/// A zone rectangle in global indices, stored as VB-Audio Matrix does: `{out0, in0, out1, in1}`,
/// normalized so that `out0 <= out1` and `in0 <= in1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Zone {
    pub out0: i32,
    pub in0: i32,
    pub out1: i32,
    pub in1: i32,
}

impl Zone {
    fn contains(&self, i: usize, o: usize) -> bool {
        let (i, o) = (i as i32, o as i32);
        self.in0 <= i && i <= self.in1 && self.out0 <= o && o <= self.out1
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredPoint {
    pub input: i32,
    pub output: i32,
    pub db: f32,
    pub flags: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    pub comment: String,
    /// Gain offset applied by `PresetPatch[n].Gain`; not saved to file.
    pub gain: f32,
    /// Fixed zone array; only `zone_count` entries are live (trailing entries may be stale,
    /// exactly as in VB-Audio Matrix after a containment merge).
    pub zones: [Zone; MAX_ZONES],
    pub zone_count: usize,
    pub points: Vec<StoredPoint>,
}

impl Default for Preset {
    fn default() -> Self {
        Self { name: String::new(), comment: String::new(), gain: 0.0, zones: [Zone::default(); MAX_ZONES], zone_count: 0, points: Vec::new() }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PresetState {
    pub applied: usize,
    pub muted: usize,
    pub phased: usize,
    pub total: usize,
}

/// Result of a preset action: `None` when the preset has no zones (VB-Audio Matrix returns -1).
pub type Processed = Option<usize>;

impl Preset {
    pub fn is_empty(&self) -> bool {
        self.zone_count == 0
    }

    pub fn live_zones(&self) -> &[Zone] {
        &self.zones[..self.zone_count]
    }

    /// Adds a zone, dropping existing zones that it contains; if an existing zone
    /// contains the new one, that zone is dropped too and the new one is not added.
    pub fn add_zone(&mut self, p: Zone) {
        let n = self.zone_count;
        let (mut inside_new, mut contains_new) = (0, 0);
        let mut removed = [false; MAX_ZONES];
        for (k, z) in self.zones[..n].iter().enumerate() {
            let z_in_p = z.out1 <= p.out1 && p.in0 <= z.in0 && z.in1 <= p.in1;
            let p_in_z = p.out1 <= z.out1 && z.in0 <= p.in0 && p.in1 <= z.in1;
            if z.out0 >= p.out0 && z_in_p {
                inside_new += 1;
                removed[k] = true;
            } else if z.out0 <= p.out0 && p_in_z {
                contains_new += 1;
                removed[k] = true;
            }
        }
        let mut w = 0;
        for r in 0..n {
            if !removed[r] {
                self.zones[w] = self.zones[r];
                w += 1;
            }
        }
        let count = n - inside_new;
        if contains_new == 0 && count < MAX_ZONES {
            self.zones[count] = p;
            self.zone_count = count + 1;
        } else {
            self.zone_count = count;
        }
    }

    /// Captures all existing grid points inside the zones (active
    /// channels only, slot order), without duplicates, up to `MAX_POINTS`.
    pub fn update(&mut self, grid: &Grid, act: &Activity) -> Processed {
        if self.is_empty() {
            return None;
        }
        self.points.clear();
        let zones = self.zones;
        for z in &zones[..self.zone_count] {
            for i in act.active_inputs() {
                for o in act.active_outputs() {
                    if !z.contains(i, o) || !grid.exists_raw(i, o) || self.points.len() >= MAX_POINTS {
                        continue;
                    }
                    if self.points.iter().any(|p| p.input == i as i32 && p.output == o as i32) {
                        continue;
                    }
                    let (db, flags) = grid.raw(i, o);
                    self.points.push(StoredPoint { input: i as i32, output: o as i32, db, flags });
                }
            }
        }
        Some(self.points.len())
    }

    /// Clears every existing grid point inside the zones (active channels only).
    fn clear_zones(&self, grid: &mut Grid, act: &Activity) {
        for z in self.live_zones() {
            for i in act.active_inputs() {
                for o in act.active_outputs() {
                    if z.contains(i, o) {
                        grid.set_raw(i, o, NO_POINT, 0);
                    }
                }
            }
        }
    }

    fn write_points(&self, grid: &mut Grid) {
        for p in &self.points {
            if p.input >= 0 && p.output >= 0 {
                grid.set_raw(p.input as usize, p.output as usize, p.db, p.flags);
            }
        }
    }

    /// `Recall` (clear zones, then write points) or `ResetZone` (clear only).
    pub fn recall(&self, grid: &mut Grid, act: &Activity, reset_only: bool) -> Processed {
        if self.is_empty() {
            return None;
        }
        self.clear_zones(grid, act);
        if !reset_only {
            self.write_points(grid);
        }
        Some(self.points.len())
    }

    /// Preset counts (applied, muted, phase, total): stored points present in the grid, of those muted / phase-reversed, and
    /// all stored points. The MIDI toggles compare them.
    pub fn state(&self, grid: &Grid) -> PresetState {
        let mut st = PresetState { total: self.points.len(), ..Default::default() };
        for p in self.points.iter().filter(|p| p.input >= 0 && p.output >= 0) {
            let (i, o) = (p.input as usize, p.output as usize);
            if grid.exists_raw(i, o) {
                let f = grid.raw(i, o).1;
                st.applied += 1;
                st.muted += (f & FLAG_MUTE != 0) as usize;
                st.phased += (f & FLAG_PHASE != 0) as usize;
            }
        }
        st
    }

    /// `Apply` writes the stored points; `Unapply` removes them.
    pub fn apply(&self, grid: &mut Grid, unapply: bool) -> Processed {
        if self.is_empty() {
            return None;
        }
        if unapply {
            for p in self.points.iter().filter(|p| p.input >= 0 && p.output >= 0) {
                grid.set_raw(p.input as usize, p.output as usize, NO_POINT, 0);
            }
        } else {
            self.write_points(grid);
        }
        Some(self.points.len())
    }

    /// Mode 0 clears, 1 sets, 2 toggles the flag on stored points
    /// that currently exist in the grid. Returns the number of points processed.
    pub fn set_flag(&self, grid: &mut Grid, flag: u8, mode: u8) -> Processed {
        if self.is_empty() {
            return None;
        }
        let mut n = 0;
        for p in self.points.iter().filter(|p| p.input >= 0 && p.output >= 0) {
            let (i, o) = (p.input as usize, p.output as usize);
            if !grid.exists_raw(i, o) {
                continue;
            }
            let (db, f) = grid.raw(i, o);
            let f = match mode {
                0 => f & !flag,
                1 => f | flag,
                _ => f ^ flag,
            };
            grid.set_raw(i, o, db, f);
            n += 1;
        }
        Some(n)
    }

    pub fn set_mute(&self, grid: &mut Grid, mode: u8) -> Processed {
        self.set_flag(grid, FLAG_MUTE, mode)
    }
    pub fn set_phase(&self, grid: &mut Grid, mode: u8) -> Processed {
        self.set_flag(grid, FLAG_PHASE, mode)
    }

    /// Adds `(gain − previous gain)` to the existing stored points (no clamp)
    /// and remembers `gain`.
    pub fn set_gain(&mut self, grid: &mut Grid, gain: f32) -> Processed {
        if self.is_empty() {
            return None;
        }
        let delta = gain - self.gain;
        let mut n = 0;
        for p in self.points.iter().filter(|p| p.input >= 0 && p.output >= 0) {
            let (i, o) = (p.input as usize, p.output as usize);
            if grid.exists_raw(i, o) {
                let (db, f) = grid.raw(i, o);
                grid.set_raw(i, o, delta + db, f);
                n += 1;
            }
        }
        self.gain = gain;
        Some(n)
    }
}

/// Zone operations on the grid in **view** coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoneOp {
    SetGain(f32),
    AddGain(f32),
    Mute { toggle: bool, on: bool },
    Phase { toggle: bool, on: bool },
}

/// Applies `op` to every existing point whose view row ∈ [r0, r1] and view column ∈ [c0, c1]
/// (corners in any order). Returns the number of points processed.
pub fn zone_apply(grid: &mut Grid, act: &Activity, (r0, c0): (usize, usize), (r1, c1): (usize, usize), op: ZoneOp) -> usize {
    let (rlo, rhi) = (r0.min(r1), r0.max(r1));
    let (clo, chi) = (c0.min(c1), c0.max(c1));
    let ins: Vec<(usize, usize)> = act.view_inputs().filter(|(v, _)| (rlo..=rhi).contains(v)).collect();
    let outs: Vec<(usize, usize)> = act.view_outputs().filter(|(v, _)| (clo..=chi).contains(v)).collect();
    let mut n = 0;
    for &(_, i) in &ins {
        for &(_, o) in &outs {
            if !grid.exists_raw(i, o) {
                continue;
            }
            let (db, f) = grid.raw(i, o);
            let (db, f) = match op {
                ZoneOp::SetGain(v) => (v, f),
                ZoneOp::AddGain(d) => {
                    let mut x = db + d;
                    if x <= -1.0e9 {
                        x = NO_POINT;
                    }
                    (x.min(24.0), f)
                }
                ZoneOp::Mute { toggle, on } => (db, flag(f, FLAG_MUTE, toggle, on)),
                ZoneOp::Phase { toggle, on } => (db, flag(f, FLAG_PHASE, toggle, on)),
            };
            grid.set_raw(i, o, db, f);
            n += 1;
        }
    }
    n
}

fn flag(f: u8, bit: u8, toggle: bool, on: bool) -> u8 {
    let set = if toggle { f & bit == 0 } else { on };
    if set { f | bit } else { f & !bit }
}

/// Removes the existing points inside a view rectangle.
pub fn zone_reset(grid: &mut Grid, act: &Activity, (r0, c0): (usize, usize), (r1, c1): (usize, usize)) -> usize {
    let (rlo, rhi) = (r0.min(r1), r0.max(r1));
    let (clo, chi) = (c0.min(c1), c0.max(c1));
    let ins: Vec<usize> = act.view_inputs().filter(|(v, _)| (rlo..=rhi).contains(v)).map(|(_, g)| g).collect();
    let outs: Vec<usize> = act.view_outputs().filter(|(v, _)| (clo..=chi).contains(v)).map(|(_, g)| g).collect();
    let mut n = 0;
    for &i in &ins {
        for &o in &outs {
            if grid.exists_raw(i, o) {
                grid.set_raw(i, o, NO_POINT, 0);
                n += 1;
            }
        }
    }
    n
}

/// Converts a view rectangle to a global zone. `None` if a corner is outside.
pub fn view_zone(act: &Activity, (r0, c0): (usize, usize), (r1, c1): (usize, usize)) -> Option<Zone> {
    let (rlo, rhi) = (r0.min(r1), r0.max(r1));
    let (clo, chi) = (c0.min(c1), c0.max(c1));
    Some(Zone {
        out0: act.view_to_global_out(clo)? as i32,
        in0: act.view_to_global_in(rlo)? as i32,
        out1: act.view_to_global_out(chi)? as i32,
        in1: act.view_to_global_in(rhi)? as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(out0: i32, in0: i32, out1: i32, in1: i32) -> Zone {
        Zone { out0, in0, out1, in1 }
    }

    #[test]
    fn add_zone_containment() {
        let mut p = Preset::default();
        p.add_zone(z(0, 0, 1, 1));
        p.add_zone(z(5, 5, 6, 6));
        assert_eq!(p.zone_count, 2);
        // A bigger zone swallows the first one.
        p.add_zone(z(0, 0, 3, 3));
        assert_eq!(p.live_zones(), &[z(5, 5, 6, 6), z(0, 0, 3, 3)]);
        // A zone inside an existing one removes it but is not added; the count is not reduced,
        // leaving a stale trailing entry (as VB-Audio Matrix does).
        p.add_zone(z(1, 1, 2, 2));
        assert_eq!(p.zone_count, 2);
        assert_eq!(p.live_zones()[0], z(5, 5, 6, 6));
    }

    #[test]
    fn store_update_recall_apply_gain() {
        let act = Activity::all_active();
        let mut g = Grid::new();
        g.set_raw(0, 0, -3.0, 0);
        g.set_raw(1, 1, -6.0, FLAG_MUTE);
        g.set_raw(5, 5, 0.0, 0);
        let mut p = Preset::default();
        p.add_zone(z(0, 0, 2, 2));
        assert_eq!(p.update(&g, &act), Some(2));
        g.set_raw(0, 0, 0.0, 0);
        g.set_raw(2, 2, 1.0, 0);
        p.recall(&mut g, &act, false);
        assert_eq!(g.raw(0, 0), (-3.0, 0));
        assert!(!g.exists_raw(2, 2)); // cleared by the zone
        assert!(g.exists_raw(5, 5)); // outside the zone
        p.apply(&mut g, true);
        assert!(!g.exists_raw(0, 0) && !g.exists_raw(1, 1));
        p.apply(&mut g, false);
        assert_eq!(p.set_gain(&mut g, 2.0), Some(2));
        assert_eq!(g.raw(0, 0).0, -1.0);
        p.set_gain(&mut g, 0.0);
        assert_eq!(g.raw(0, 0).0, -3.0);
        assert_eq!(p.set_mute(&mut g, 2), Some(2));
        assert_eq!(g.raw(1, 1).1, 0);
    }
}

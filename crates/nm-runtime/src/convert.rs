//! Conversions between the in-memory models (global grid indices) and the file models (slot
//! names + 1-based channels).

use nm_core::preset::{Preset, StoredPoint, Zone as CoreZone};
use nm_core::grid::{FLAG_MUTE, FLAG_PHASE};
use nm_core::{Address, Grid, Point, SLOTS, Topology};
use nm_persist::{GridData, GridPoint, PointName, PresetPatch, PresetPoint, Zone};

/// Global input index → (slot, 0-based channel).
pub fn input_at(t: &Topology, i: usize) -> Option<(usize, usize)> {
    (0..SLOTS.len()).find(|&s| SLOTS[s].has_inputs && i >= t.in_base[s] && i < t.in_base[s] + SLOTS[s].channels).map(|s| (s, i - t.in_base[s]))
}

pub fn output_at(t: &Topology, o: usize) -> Option<(usize, usize)> {
    (0..SLOTS.len()).find(|&s| SLOTS[s].has_outputs && o >= t.out_base[s] && o < t.out_base[s] + SLOTS[s].channels).map(|s| (s, o - t.out_base[s]))
}

pub fn grid_from_data(g: &GridData) -> Grid {
    let mut grid = Grid::new();
    for n in &g.names {
        match n {
            PointName::Input { slot, channel, name } => {
                if let Some(s) = Topology::slot_index(slot) {
                    grid.set_input_name(s, (*channel).max(1) as usize - 1, name);
                }
            }
            PointName::Output { slot, channel, name } => {
                if let Some(s) = Topology::slot_index(slot) {
                    grid.set_output_name(s, (*channel).max(1) as usize - 1, name);
                }
            }
        }
    }
    for p in &g.points {
        if let (Some(si), Some(so)) = (Topology::slot_index(&p.slot_in), Topology::slot_index(&p.slot_out)) {
            if p.input >= 1 && p.output >= 1 {
                grid.set(Address { slot_in: si, input: p.input as usize - 1, slot_out: so, output: p.output as usize - 1 }, Point { db: p.db, mute: p.mute, phase: p.phase });
            }
        }
    }
    grid
}

pub fn grid_to_data(grid: &Grid) -> GridData {
    let mut names = Vec::new();
    for (s, d) in SLOTS.iter().enumerate() {
        for ch in 0..d.channels {
            if d.has_inputs && !grid.input_name(s, ch).is_empty() {
                names.push(PointName::Input { slot: d.uniq.to_string(), channel: ch as i32 + 1, name: grid.input_name(s, ch).to_string() });
            }
        }
        for ch in 0..d.channels {
            if d.has_outputs && !grid.output_name(s, ch).is_empty() {
                names.push(PointName::Output { slot: d.uniq.to_string(), channel: ch as i32 + 1, name: grid.output_name(s, ch).to_string() });
            }
        }
    }
    let points = grid
        .points()
        .map(|(a, p)| GridPoint { slot_in: SLOTS[a.slot_in].uniq.to_string(), input: a.input as i32 + 1, slot_out: SLOTS[a.slot_out].uniq.to_string(), output: a.output as i32 + 1, db: p.db, mute: p.mute, phase: p.phase })
        .collect();
    GridData { names, points }
}

pub fn preset_from_patch(p: &PresetPatch) -> Preset {
    let t = Topology::new();
    let gi = |slot: &str, ch: i32| Topology::slot_index(slot).map(|s| (t.in_base[s] + (ch.max(1) - 1) as usize) as i32);
    let go = |slot: &str, ch: i32| Topology::slot_index(slot).map(|s| (t.out_base[s] + (ch.max(1) - 1) as usize) as i32);
    let mut out = Preset { name: p.name.clone(), comment: p.comment.clone(), ..Preset::default() };
    for z in &p.zones {
        if let (Some(in0), Some(out0), Some(in1), Some(out1)) = (gi(&z.slot_in0, z.in0), go(&z.slot_out0, z.out0), gi(&z.slot_in1, z.in1), go(&z.slot_out1, z.out1)) {
            if out.zone_count < out.zones.len() {
                out.zones[out.zone_count] = CoreZone { out0: out0.min(out1), in0: in0.min(in1), out1: out0.max(out1), in1: in0.max(in1) };
                out.zone_count += 1;
            }
        }
    }
    for q in &p.points {
        if let (Some(i), Some(o)) = (gi(&q.slot_in, q.input), go(&q.slot_out, q.output)) {
            let flags = if q.mute { FLAG_MUTE } else { 0 } | if q.phase { FLAG_PHASE } else { 0 };
            out.points.push(StoredPoint { input: i, output: o, db: q.db, flags });
        }
    }
    out
}

pub fn preset_to_patch(p: &Preset) -> PresetPatch {
    let t = Topology::new();
    let inp = |i: i32| input_at(&t, i.max(0) as usize).map(|(s, c)| (SLOTS[s].uniq.to_string(), c as i32 + 1)).unwrap_or_default();
    let outp = |o: i32| output_at(&t, o.max(0) as usize).map(|(s, c)| (SLOTS[s].uniq.to_string(), c as i32 + 1)).unwrap_or_default();
    let zones = p.live_zones()
        .iter()
        .map(|z| {
            let ((si0, i0), (so0, o0), (si1, i1), (so1, o1)) = (inp(z.in0), outp(z.out0), inp(z.in1), outp(z.out1));
            Zone { slot_in0: si0, in0: i0, slot_out0: so0, out0: o0, slot_in1: si1, in1: i1, slot_out1: so1, out1: o1 }
        })
        .collect();
    let points = p.points
        .iter()
        .map(|q| {
            let ((si, i), (so, o)) = (inp(q.input), outp(q.output));
            PresetPoint { slot_in: si, input: i, slot_out: so, output: o, db: q.db, mute: q.flags & FLAG_MUTE != 0, phase: q.flags & FLAG_PHASE != 0 }
        })
        .collect();
    PresetPatch { name: p.name.clone(), comment: p.comment.clone(), zones, points }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_roundtrip_through_file_model() {
        let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../nm-persist/tests/fixtures/VBAudioMatrixCoconut_LastSettings.xml")).unwrap();
        let s = nm_persist::Settings::from_xml(&doc).unwrap();
        let g = grid_from_data(&s.grid);
        let back = grid_to_data(&g);
        assert_eq!(back.points.len(), s.grid.points.len());
        let mut a = s.grid.points.clone();
        let mut b = back.points.clone();
        let key = |p: &GridPoint| (Topology::slot_index(&p.slot_in), p.input, Topology::slot_index(&p.slot_out), p.output);
        a.sort_by_key(key);
        b.sort_by_key(key);
        assert_eq!(a, b);
    }

    #[test]
    fn preset_roundtrip_through_file_model() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../nm-persist/tests/fixtures/presets");
        for e in std::fs::read_dir(dir).unwrap() {
            let p = PresetPatch::from_xml(&std::fs::read_to_string(e.unwrap().path()).unwrap()).unwrap();
            assert_eq!(preset_to_patch(&preset_from_patch(&p)), p);
        }
    }
}

//! Runtime slot activity and the compact "view" coordinates.

use crate::slots::{SLOTS, Topology};

/// Per-slot active flag and active channel counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlotState {
    pub active: bool,
    pub inputs: usize,
    pub outputs: usize,
}

#[derive(Debug, Clone)]
pub struct Activity {
    pub slots: [SlotState; 54],
    topo: Topology,
}

impl Default for Activity {
    fn default() -> Self {
        Self { slots: [SlotState::default(); 54], topo: Topology::new() }
    }
}

impl Activity {
    /// Every slot active at full capacity.
    pub fn all_active() -> Self {
        let mut a = Self::default();
        for (s, st) in a.slots.iter_mut().enumerate() {
            *st = SlotState { active: true, inputs: Topology::inputs(s), outputs: Topology::outputs(s) };
        }
        a
    }

    /// Active channel counts; inactive slots count as 0 regardless of the stored values.
    pub fn ins(&self, s: usize) -> usize {
        if self.slots[s].active { self.slots[s].inputs } else { 0 }
    }
    pub fn outs(&self, s: usize) -> usize {
        if self.slots[s].active { self.slots[s].outputs } else { 0 }
    }

    /// View row base of slot `s`: running total of active inputs.
    pub fn view_in_base(&self, s: usize) -> usize {
        (0..s).map(|k| self.ins(k)).sum()
    }
    /// View column base of slot `s`.
    pub fn view_out_base(&self, s: usize) -> usize {
        (0..s).map(|k| self.outs(k)).sum()
    }

    /// View row → global input index.
    pub fn view_to_global_in(&self, v: usize) -> Option<usize> {
        let mut cum = 0;
        for s in 0..SLOTS.len() {
            let n = self.ins(s);
            if v < cum + n {
                return Some(self.topo.in_base[s] + v - cum);
            }
            cum += n;
        }
        None
    }
    pub fn view_to_global_out(&self, v: usize) -> Option<usize> {
        let mut cum = 0;
        for s in 0..SLOTS.len() {
            let n = self.outs(s);
            if v < cum + n {
                return Some(self.topo.out_base[s] + v - cum);
            }
            cum += n;
        }
        None
    }

    /// Global indices of all active inputs / outputs, in slot order (VB-Audio Matrix's loop order).
    pub fn active_inputs(&self) -> impl Iterator<Item = usize> + '_ {
        (0..SLOTS.len()).flat_map(move |s| (0..self.ins(s)).map(move |c| self.topo.in_base[s] + c))
    }
    pub fn active_outputs(&self) -> impl Iterator<Item = usize> + '_ {
        (0..SLOTS.len()).flat_map(move |s| (0..self.outs(s)).map(move |c| self.topo.out_base[s] + c))
    }
    /// View-indexed active inputs: (view row, global input).
    pub fn view_inputs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.active_inputs().enumerate()
    }
    pub fn view_outputs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.active_outputs().enumerate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_bases_match_live_engine() {
        // Example: ASIO128 18/2 active, VASIO8/128/64A/64B/256A online.
        let mut a = Activity::default();
        let set = |a: &mut Activity, u: &str, i, o| a.slots[Topology::slot_index(u).unwrap()] = SlotState { active: true, inputs: i, outputs: o };
        set(&mut a, "ASIO128", 18, 2);
        for (u, n) in [("VASIO8", 8), ("VASIO128", 128), ("VASIO64A", 64), ("VASIO64B", 64), ("VASIO256A", 256)] {
            set(&mut a, u, n, n);
        }
        let s = |u| Topology::slot_index(u).unwrap();
        assert_eq!((a.view_in_base(s("VASIO8")), a.view_out_base(s("VASIO8"))), (18, 2));
        assert_eq!((a.view_in_base(s("VASIO128")), a.view_out_base(s("VASIO128"))), (26, 10));
        assert_eq!((a.view_in_base(s("VASIO256B")), a.view_out_base(s("VASIO256B"))), (538, 522));
        assert_eq!(a.view_to_global_in(18), Some(1792));
        assert_eq!(a.view_to_global_out(1), Some(1057));
    }
}

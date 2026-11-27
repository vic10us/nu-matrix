//! Statement execution against the routing grid.

use nm_core::grid::{FLAG_MUTE, FLAG_PHASE, NO_POINT};
use nm_core::preset::{PRESET_COUNT, Preset, ZoneOp, view_zone, zone_apply, zone_reset};
use nm_core::{Activity, Address, Grid, Point, SLOTS, Topology};
pub use nm_core::SlotState;

use crate::lex::{Op, Statement, split};
use crate::parse::{Arg, parse};

/// Result codes mirroring VB-Audio Matrix's return values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Statement applied; the grid changed.
    Applied,
    /// Unknown object or field (`*** Unknown request ***`).
    Unknown,
    /// Known object, invalid arguments (`*** Request Error ***`).
    Error(i32),
    /// Recognized but not implemented in this build.
    Unsupported,
}

pub struct Interpreter {
    /// Per-slot runtime state: only active slots are addressable; channel ranges clamp to the
    /// active counts.
    pub act: Activity,
    /// Preset patches 1..=64 (0-based here).
    pub presets: Vec<Preset>,
    /// `PresetPatch[n].Copy` clipboard.
    pub clipboard: Option<Preset>,
    /// Upper clamp for relative gain changes (24 dB).
    pub max_gain_db: f32,
    /// Lines echoed for every applied change, in VB-Audio Matrix's syntax.
    pub echo: Vec<String>,
    /// Reply text sent back to a remote requester: query results only, concatenated without
    /// separators (VB-Audio Matrix does not reply with errors).
    pub reply: String,
    /// Error lines written to the command log.
    pub log: Vec<String>,
    /// Set when the grid changed (mixer must recompile, settings must be saved).
    pub grid_dirty: bool,
    pub names_dirty: bool,
}

impl Default for Interpreter {
    fn default() -> Self {
        Self { act: Activity::default(), presets: vec![Preset::default(); PRESET_COUNT], clipboard: None, max_gain_db: 24.0, echo: Vec::new(), reply: String::new(), log: Vec::new(), grid_dirty: false, names_dirty: false }
    }
}

/// Name of slot `s` as an input (`<uniq>.IN`), if it has inputs.
pub fn input_name(s: usize) -> Option<String> {
    let d = &SLOTS[s];
    d.has_inputs.then(|| if d.uniq.ends_with(".IN") { d.uniq.to_string() } else { format!("{}.IN", d.uniq) })
}

/// Name of slot `s` as an output (`<uniq>.OUT`), if it has outputs.
pub fn output_name(s: usize) -> Option<String> {
    let d = &SLOTS[s];
    d.has_outputs.then(|| if d.uniq.ends_with(".OUT") { d.uniq.to_string() } else { format!("{}.OUT", d.uniq) })
}

impl Interpreter {
    /// Marks every slot active with its full channel capacity (a fully populated engine).
    pub fn all_active(mut self) -> Self {
        self.act = Activity::all_active();
        self
    }

    fn find_input(&self, name: &str) -> Option<usize> {
        (0..SLOTS.len()).find(|&s| input_name(s).as_deref() == Some(name) && self.act.slots[s].active)
    }

    fn find_output(&self, name: &str) -> Option<usize> {
        (0..SLOTS.len()).find(|&s| output_name(s).as_deref() == Some(name) && self.act.slots[s].active)
    }
}

/// Range iteration with independent wrap-around.
fn walk(a: (i32, i32), b: (i32, i32)) -> Vec<(i32, i32)> {
    let dir = |(s, e): (i32, i32)| (e - s).signum();
    let (da, db) = (dir(a), dir(b));
    let steps = (a.1 - a.0).abs().max((b.1 - b.0).abs()) + 1;
    let (mut i, mut j) = (a.0, b.0);
    (0..steps)
        .map(|_| {
            let cur = (i, j);
            i = if i == a.1 { a.0 } else { i + da };
            j = if j == b.1 { b.0 } else { j + db };
            cur
        })
        .collect()
}

fn range(arg: &Arg, max: usize) -> (i32, i32) {
    let end = if arg.last < 1 { arg.first } else { arg.last };
    (arg.first, end.min(max as i32))
}

impl Interpreter {
    /// Runs a script; returns the number of applied statements.
    pub fn run(&mut self, grid: &mut Grid, script: &str) -> usize {
        let mut applied = 0;
        for st in split(script) {
            match self.statement(grid, &st) {
                Outcome::Applied => applied += 1,
                Outcome::Unknown => self.log.push(format!("*** Unknown request *** {}", st.lhs)),
                Outcome::Error(_) => self.log.push(format!("*** Request Error   *** {}", st.lhs)),
                Outcome::Unsupported => self.log.push(format!("*** Unsupported *** {}", st.lhs)),
            }
        }
        applied
    }

    pub fn statement(&mut self, grid: &mut Grid, st: &Statement) -> Outcome {
        let Some(lhs) = parse(&st.lhs) else { return Outcome::Unknown };
        if st.is_query() {
            return self.query(grid, &st.lhs, &lhs);
        }
        let value = st.value.as_deref().unwrap_or("");
        match lhs.object.as_str() {
            "Point" => self.point(grid, &lhs.args, &lhs.field, st.op, value),
            "Input" | "Output" => self.io_name(grid, lhs.object == "Input", &lhs.args, &lhs.field, value),
            "Zone" => self.zone(grid, &lhs.args, &lhs.field, st.op, value),
            "PresetPatch" => self.preset(grid, lhs.index, &lhs.field, st.op, value),
            "Slot" => self.slot(&lhs.args, &lhs.field, value),
            "Command" | "System" | "Undo" | "Redo" => Outcome::Unsupported,
            _ => Outcome::Unknown,
        }
    }

    fn point(&mut self, grid: &mut Grid, args: &[Arg], field: &str, op: Op, value: &str) -> Outcome {
        let (Some(a_in), Some(a_out)) = (args.first(), args.get(1)) else { return Outcome::Error(-99) };
        if a_in.first < 1 {
            return Outcome::Error(-99);
        }
        let Some(si) = self.find_input(&a_in.name) else { return Outcome::Error(-100) };
        let Some(so) = self.find_output(&a_out.name) else { return Outcome::Error(-101) };
        if a_out.first < 1 {
            return Outcome::Error(-103);
        }
        #[derive(PartialEq)]
        enum F {
            Gain,
            Mute,
            Phase,
            Reset,
            Paste,
            None,
        }
        let f = match field.as_bytes() {
            [b'd' | b'G', ..] => F::Gain,
            [b'M', ..] => F::Mute,
            [b'P', b'h', ..] => F::Phase,
            [b'P', b'a', ..] => F::Paste,
            [b'R', ..] => F::Reset,
            _ => F::None,
        };
        if f == F::Paste {
            return Outcome::Unsupported;
        }
        let v: f32 = value.trim().parse().unwrap_or(0.0);
        let (ni, no) = (self.act.slots[si].inputs, self.act.slots[so].outputs);
        let (in_name, out_name) = (input_name(si).unwrap(), output_name(so).unwrap());
        for (i, o) in walk(range(a_in, ni), range(a_out, no)) {
            if i < 1 || o < 1 || i as usize > ni || o as usize > no {
                continue;
            }
            let a = Address { slot_in: si, input: i as usize - 1, slot_out: so, output: o as usize - 1 };
            let cur = grid.get(a);
            let mut p = cur.unwrap_or(Point { db: NO_POINT, mute: false, phase: false });
            let prefix = format!("Point({in_name}[{i}],{out_name}[{o}])");
            match f {
                F::Reset => {
                    grid.remove(a);
                    self.echo.push(format!("{prefix}.Reset;"));
                }
                F::Gain => {
                    match op {
                        Op::Set => p.db = v,
                        _ if cur.is_some() => {
                            p.db += if op == Op::Add { v } else { -v };
                            p.db = p.db.min(self.max_gain_db);
                        }
                        _ => {}
                    }
                    if p.db <= -1.0e9 {
                        grid.remove(a);
                    } else {
                        grid.set(a, p);
                    }
                    self.echo.push(format!("{prefix}.dBGain = {:.1};", v));
                }
                F::Mute | F::Phase => {
                    let flag_on = if f == F::Mute { p.mute } else { p.phase };
                    let on = match op {
                        Op::Set => v != 0.0,
                        _ => !flag_on,
                    };
                    if f == F::Mute { p.mute = on } else { p.phase = on }
                    // Flags apply even without a point; the point itself stays absent.
                    set_flags(grid, a, p, cur.is_some());
                    let name = if f == F::Mute { "Mute" } else { "Phase" };
                    self.echo.push(format!("{prefix}.{name} = {};", on as i32));
                }
                F::Paste | F::None => {}
            }
        }
        if f != F::None {
            self.grid_dirty = true;
        }
        Outcome::Applied
    }

    fn io_name(&mut self, grid: &mut Grid, input: bool, args: &[Arg], field: &str, value: &str) -> Outcome {
        let Some(a) = args.first() else { return Outcome::Error(-99) };
        if a.first < 1 {
            return Outcome::Error(-99);
        }
        let Some(s) = (if input { self.find_input(&a.name) } else { self.find_output(&a.name) }) else { return Outcome::Error(-200) };
        let n = if input { self.act.slots[s].inputs } else { self.act.slots[s].outputs };
        let (first, last) = (a.first, if a.last < 1 { a.first } else { a.last });
        let dir = (last - first).signum();
        let mut ch = first;
        for _ in 0..=(last - first).abs() {
            if ch as usize <= n {
                let slot_name = if input { input_name(s) } else { output_name(s) }.unwrap();
                let obj = if input { "Input" } else { "Output" };
                match field.as_bytes().first() {
                    Some(b'N') => {
                        if input { grid.set_input_name(s, ch as usize - 1, value) } else { grid.set_output_name(s, ch as usize - 1, value) }
                        self.echo.push(format!("{obj}({slot_name}[{ch}]).Name = \"{value}\"; //utf8: {value}"));
                        self.names_dirty = true;
                    }
                    Some(b'R') => {
                        if input { grid.set_input_name(s, ch as usize - 1, "") } else { grid.set_output_name(s, ch as usize - 1, "") }
                        self.echo.push(format!("{obj}({slot_name}[{ch}]).Reset = 1"));
                        self.grid_dirty = true;
                    }
                    _ => {}
                }
            }
            ch += dir;
        }
        Outcome::Applied
    }

    fn query(&mut self, grid: &Grid, raw: &str, lhs: &crate::parse::Lhs) -> Outcome {
        if lhs.object != "Point" || lhs.args.len() < 2 {
            return Outcome::Unsupported;
        }
        let (Some(si), Some(so)) = (self.find_input(&lhs.args[0].name), self.find_output(&lhs.args[1].name)) else {
            self.reply.push_str(&format!("{raw} =  Err;"));
            return Outcome::Applied;
        };
        let pairs = walk(range(&lhs.args[0], self.act.slots[si].inputs), range(&lhs.args[1], self.act.slots[so].outputs));
        let vals: Vec<String> = pairs
            .iter()
            .filter(|(i, o)| *i >= 1 && *o >= 1)
            .map(|&(i, o)| {
                let p = grid.get(Address { slot_in: si, input: i as usize - 1, slot_out: so, output: o as usize - 1 });
                match lhs.field.as_bytes().first() {
                    Some(b'M') => format!("{}", p.map(|p| p.mute as i32).unwrap_or(0)),
                    Some(b'P') => format!("{}", p.map(|p| p.phase as i32).unwrap_or(0)),
                    _ => format!("{:.1}", p.map(|p| p.db).unwrap_or(NO_POINT)),
                }
            })
            .collect();
        self.reply.push_str(&format!("{raw} = {};", vals.join(" ,")));
        Outcome::Applied
    }
}

/// C `atof`: longest numeric prefix, 0 when none.
fn atof(v: &str) -> f32 {
    let t = v.trim_start();
    let end = t
        .char_indices()
        .take_while(|&(k, c)| c.is_ascii_digit() || c == '.' || c == 'e' || c == 'E' || ((c == '-' || c == '+') && k == 0))
        .map(|(k, c)| k + c.len_utf8())
        .last()
        .unwrap_or(0);
    (0..=end).rev().find_map(|e| t[..e].parse::<f32>().ok()).unwrap_or(0.0)
}

/// C `atoi`.
fn atoi(v: &str) -> i32 {
    let t = v.trim_start();
    let end = t.char_indices().take_while(|&(k, c)| c.is_ascii_digit() || ((c == '-' || c == '+') && k == 0)).map(|(k, c)| k + c.len_utf8()).last().unwrap_or(0);
    t[..end].parse().unwrap_or(0)
}

impl Interpreter {
    /// View row of `<slot>.IN[ch]` (1-based ch); `Err` if the slot is not active.
    fn view_row(&self, a: &Arg) -> Result<Option<usize>, ()> {
        let s = self.find_input(&a.name).ok_or(())?;
        let v = self.act.view_in_base(s) as i64 + a.first as i64 - 1;
        Ok((v >= 0).then_some(v as usize))
    }
    fn view_col(&self, a: &Arg) -> Result<Option<usize>, ()> {
        let s = self.find_output(&a.name).ok_or(())?;
        let v = self.act.view_out_base(s) as i64 + a.first as i64 - 1;
        Ok((v >= 0).then_some(v as usize))
    }

    /// `Zone(in0,out0:in1,out1).field`.
    fn zone(&mut self, grid: &mut Grid, args: &[Arg], field: &str, op: Op, value: &str) -> Outcome {
        if args.len() < 4 || args[0].first < 1 {
            return Outcome::Error(-99);
        }
        let mut corners = [0usize; 4];
        for (k, c) in corners.iter_mut().enumerate() {
            let r = if k % 2 == 0 { self.view_row(&args[k]) } else { self.view_col(&args[k]) };
            match r {
                Err(()) => return Outcome::Error(-100 - k as i32),
                Ok(None) => return Outcome::Error(-110 - k as i32),
                Ok(Some(v)) => *c = v,
            }
        }
        let (a, b) = ((corners[0], corners[1]), (corners[2], corners[3]));
        let v = atof(value);
        let rel = op != Op::Set;
        match field.as_bytes().first() {
            Some(b'd' | b'G') => {
                let o = match op {
                    Op::Set => ZoneOp::SetGain(v),
                    Op::Add => ZoneOp::AddGain(v),
                    Op::Sub => ZoneOp::AddGain(-v),
                };
                zone_apply(grid, &self.act, a, b, o);
            }
            Some(b'M') => {
                zone_apply(grid, &self.act, a, b, ZoneOp::Mute { toggle: rel, on: v != 0.0 });
            }
            Some(b'P') => {
                zone_apply(grid, &self.act, a, b, ZoneOp::Phase { toggle: rel, on: v != 0.0 });
            }
            Some(b'R') => {
                zone_reset(grid, &self.act, a, b);
            }
            Some(c @ (b'S' | b'A')) => {
                let k = v as i32 - 1;
                if k < 0 {
                    return Outcome::Error(-120);
                }
                if k as usize >= PRESET_COUNT {
                    return Outcome::Error(-121);
                }
                let Some(z) = view_zone(&self.act, a, b) else { return Outcome::Error(-122) };
                let p = &mut self.presets[k as usize];
                if *c == b'S' {
                    p.zone_count = 0;
                    p.gain = 0.0;
                }
                p.add_zone(z);
                p.update(grid, &self.act);
                return Outcome::Applied;
            }
            Some(b'C') => return Outcome::Unsupported, // zone copy/paste clipboard
            _ => return Outcome::Applied,
        }
        self.grid_dirty = true;
        Outcome::Applied
    }

    /// `PresetPatch[n].field`.
    fn preset(&mut self, grid: &mut Grid, index: Option<(i32, i32)>, field: &str, op: Op, value: &str) -> Outcome {
        let Some((n, _)) = index else { return Outcome::Error(-201) };
        if n < 1 {
            return Outcome::Error(-201);
        }
        if n as usize > PRESET_COUNT {
            return Outcome::Error(-202);
        }
        let k = n as usize - 1;
        let f = field.as_bytes();
        let changed = match (f.first(), f.get(1), f.get(2)) {
            (Some(b'A'), ..) => self.presets[k].apply(grid, false),
            (Some(b'U'), Some(b'n'), _) => self.presets[k].apply(grid, true),
            (Some(b'U'), Some(b'p'), _) => {
                self.presets[k].update(grid, &self.act);
                None
            }
            (Some(b'R'), _, Some(b'c')) => self.presets[k].recall(grid, &self.act, false),
            (Some(b'R'), _, Some(b's')) => self.presets[k].recall(grid, &self.act, true),
            (Some(b'M'), ..) => {
                let mode = if op != Op::Set { 2 } else { (atoi(value) != 0) as u8 };
                self.presets[k].set_mute(grid, mode)
            }
            (Some(b'P'), Some(b'h'), _) => {
                // value 1 sets, any other value clears; the operator is ignored
                // (no toggle, unlike Mute). Confirmed live (`Phase = 5` clears).
                self.presets[k].set_phase(grid, (atoi(value) == 1) as u8)
            }
            (Some(b'G'), ..) => {
                let cur = self.presets[k].gain;
                let mut g = atof(value);
                match op {
                    Op::Add => g += cur,
                    Op::Sub => g = cur - g,
                    Op::Set => {}
                }
                let g = if g <= -1.0e9 { -1.0e9 } else { g.min(24.0) };
                self.presets[k].set_gain(grid, g)
            }
            (Some(b'N'), ..) => {
                self.presets[k].name = value.chars().take(63).collect();
                None
            }
            (Some(b'C'), _, Some(b'm')) => {
                self.presets[k].comment = value.chars().take(127).collect();
                None
            }
            (Some(b'C'), _, Some(b'p')) => {
                self.clipboard = Some(self.presets[k].clone());
                None
            }
            (Some(b'P'), Some(b'a'), _) => {
                if let Some(c) = &self.clipboard {
                    self.presets[k] = c.clone();
                }
                None
            }
            (Some(b'D'), ..) => {
                self.presets[k] = Preset::default();
                None
            }
            (Some(b'L' | b'S'), ..) => return Outcome::Unsupported, // file I/O and selection: app layer
            _ => None,
        };
        if changed.is_some() {
            self.grid_dirty = true;
        }
        Outcome::Applied
    }

    /// `Slot(uniq).field`: `Online` for virtual slots; master/device need the audio engine.
    fn slot(&mut self, args: &[Arg], field: &str, value: &str) -> Outcome {
        let Some(a) = args.first() else { return Outcome::Error(-300) };
        let Some(s) = Topology::slot_index(&a.name) else { return Outcome::Applied };
        match field.as_bytes().first() {
            Some(b'O') => {
                if !SLOTS[s].kind.is_hardware() {
                    self.act.slots[s] = if atoi(value) != 0 {
                        SlotState { active: true, inputs: Topology::inputs(s), outputs: Topology::outputs(s) }
                    } else {
                        SlotState::default()
                    };
                    self.grid_dirty = true;
                }
                Outcome::Applied
            }
            Some(b'M' | b'R' | b'D' | b'C') => Outcome::Unsupported,
            _ => Outcome::Applied,
        }
    }
}

fn set_flags(grid: &mut Grid, a: Address, p: Point, exists: bool) {
    if exists {
        grid.set(a, p);
    } else {
        // Keep the point absent but remember the flags, as VB-Audio Matrix's flag byte does.
        grid.set(a, Point { db: NO_POINT, ..p });
    }
    let _ = (FLAG_MUTE, FLAG_PHASE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(si: &str, i: usize, so: &str, o: usize) -> Address {
        let s = |n: &str| Topology::slot_index(n).unwrap();
        Address { slot_in: s(si), input: i - 1, slot_out: s(so), output: o - 1 }
    }

    #[test]
    fn set_relative_and_reset() {
        let mut g = Grid::new();
        let mut it = Interpreter::default().all_active();
        it.run(&mut g, "Point(ASIO128.IN[1],VASIO8.OUT[2]).dBGain = -6.0;");
        assert_eq!(g.get(addr("ASIO128", 1, "VASIO8", 2)).unwrap().db, -6.0);
        assert_eq!(it.echo[0], "Point(ASIO128.IN[1],VASIO8.OUT[2]).dBGain = -6.0;");
        it.run(&mut g, "Point(ASIO128.IN[1],VASIO8.OUT[2]).dBGain += 30;");
        assert_eq!(g.get(addr("ASIO128", 1, "VASIO8", 2)).unwrap().db, 24.0); // clamped to max gain
        // Relative changes never create points.
        it.run(&mut g, "Point(ASIO128.IN[2],VASIO8.OUT[2]).dBGain += 3;");
        assert!(g.get(addr("ASIO128", 2, "VASIO8", 2)).is_none());
        it.run(&mut g, "Point(ASIO128.IN[1],VASIO8.OUT[2]).Reset;");
        assert!(g.get(addr("ASIO128", 1, "VASIO8", 2)).is_none());
    }

    #[test]
    fn diagonal_ranges_wrap() {
        let mut g = Grid::new();
        let mut it = Interpreter::default().all_active();
        it.run(&mut g, "Point(WIN1.IN[1..2],VASIO8.OUT[1..4]).dBGain = 0;");
        let set: Vec<_> = [(1, 1), (2, 2), (1, 3), (2, 4)].into_iter().map(|(i, o)| g.get(addr("WIN1.IN", i, "VASIO8", o)).is_some()).collect();
        assert_eq!(set, [true; 4]);
        assert!(g.get(addr("WIN1.IN", 1, "VASIO8", 2)).is_none());
        assert_eq!(g.points().count(), 4);
    }

    #[test]
    fn mute_toggle_and_errors() {
        let mut g = Grid::new();
        let mut it = Interpreter::default().all_active();
        it.run(&mut g, "Point(VBAN1.IN[1],VBAN1.OUT[1]).dBGain = 0; Point(VBAN1.IN[1],VBAN1.OUT[1]).Mute += 1;");
        assert!(g.get(addr("VBAN1", 1, "VBAN1", 1)).unwrap().mute);
        it.run(&mut g, "Point(VBAN1.IN[1],VBAN1.OUT[1]).Mute -= 1;");
        assert!(!g.get(addr("VBAN1", 1, "VBAN1", 1)).unwrap().mute);
        it.run(&mut g, "Point(NOPE.IN[1],VBAN1.OUT[1]).dBGain = 0; Bogus.X = 1;");
        assert_eq!(it.log, ["*** Request Error   *** Point(NOPE.IN[1],VBAN1.OUT[1]).dBGain", "*** Unknown request *** Bogus.X"]);
    }

    #[test]
    fn query_lists_values() {
        let mut g = Grid::new();
        let mut it = Interpreter::default().all_active();
        it.run(&mut g, "Point(ASIO32.IN[1..2],ASIO32.OUT[1..2]).dBGain = -3; Point(ASIO32.IN[1..2],ASIO32.OUT[1..2]).dBGain = ?;");
        assert_eq!(it.reply, "Point(ASIO32.IN[1..2],ASIO32.OUT[1..2]).dBGain = -3.0 ,-3.0;");
    }
}

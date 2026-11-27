//! `nm-cli <grid-in.xml> <script-file> <grid-out.xml> [slot-state.txt]`: load a grid file, run a
//! script through the interpreter, save the resulting grid in VB-Audio Matrix's format. The reply text
//! goes to stdout. The optional state file has one `uniq active inputs outputs` line per slot;
//! without it every slot is active at full capacity.

use nm_core::{Address, Grid, Point, Topology};
use nm_persist::settings::{GridData, GridPoint, PointName, grid_file_from_xml, grid_file_to_xml};
use nm_script::Interpreter;
use nm_core::SlotState;

fn load(grid: &mut Grid, data: &GridData) {
    for p in &data.points {
        let (Some(si), Some(so)) = (Topology::slot_index(&p.slot_in), Topology::slot_index(&p.slot_out)) else { continue };
        let a = Address { slot_in: si, input: p.input as usize - 1, slot_out: so, output: p.output as usize - 1 };
        grid.set(a, Point { db: p.db, mute: p.mute, phase: p.phase });
    }
    for n in &data.names {
        match n {
            PointName::Input { slot, channel, name } => {
                if let Some(s) = Topology::slot_index(slot) {
                    grid.set_input_name(s, *channel as usize - 1, name);
                }
            }
            PointName::Output { slot, channel, name } => {
                if let Some(s) = Topology::slot_index(slot) {
                    grid.set_output_name(s, *channel as usize - 1, name);
                }
            }
        }
    }
}

fn save(grid: &Grid) -> GridData {
    let mut data = GridData::default();
    for (s, d) in nm_core::SLOTS.iter().enumerate() {
        for ch in 0..Topology::inputs(s) {
            let n = grid.input_name(s, ch);
            if !n.is_empty() {
                data.names.push(PointName::Input { slot: d.uniq.into(), channel: ch as i32 + 1, name: n.into() });
            }
        }
    }
    for (s, d) in nm_core::SLOTS.iter().enumerate() {
        for ch in 0..Topology::outputs(s) {
            let n = grid.output_name(s, ch);
            if !n.is_empty() {
                data.names.push(PointName::Output { slot: d.uniq.into(), channel: ch as i32 + 1, name: n.into() });
            }
        }
    }
    data.points = grid
        .points()
        .map(|(a, p)| GridPoint {
            slot_in: nm_core::SLOTS[a.slot_in].uniq.into(),
            input: a.input as i32 + 1,
            slot_out: nm_core::SLOTS[a.slot_out].uniq.into(),
            output: a.output as i32 + 1,
            db: p.db,
            mute: p.mute,
            phase: p.phase,
        })
        .collect();
    data
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 && args.len() != 5 {
        eprintln!("usage: nm-cli <grid-in.xml> <script-file> <grid-out.xml> [slot-state.txt]");
        std::process::exit(2);
    }
    let mut grid = Grid::new();
    let doc = std::fs::read_to_string(&args[1]).expect("read grid");
    load(&mut grid, &grid_file_from_xml(&doc).expect("parse grid"));
    let script = std::fs::read_to_string(&args[2]).expect("read script");
    let mut it = Interpreter::default().all_active();
    if let Some(path) = args.get(4) {
        for line in std::fs::read_to_string(path).expect("read state").lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if let [uniq, active, ins, outs] = f[..] {
                if let Some(s) = Topology::slot_index(uniq) {
                    it.act.slots[s] = SlotState { active: active == "1", inputs: ins.parse().unwrap_or(0), outputs: outs.parse().unwrap_or(0) };
                }
            }
        }
    }
    it.run(&mut grid, &script);
    if !it.reply.is_empty() {
        println!("{}", it.reply);
    }
    std::fs::write(&args[3], grid_file_to_xml(&save(&grid))).expect("write grid");
}

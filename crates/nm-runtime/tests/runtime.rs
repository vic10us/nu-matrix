//! Runtime behaviour behind the UI: slot configuration commands, undo/redo, preset files,
//! settings save/load. Engines run on the internal clock with private mapping names.

use std::path::PathBuf;

use nm_core::{Address, Point, Topology};
use nm_persist::{Settings, SlotEntry};
use nm_runtime::{DEFAULT_SETTINGS, Options, Runtime, Source};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nm-runtime-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn runtime(name: &str) -> Runtime {
    let opts = Options { mapping_prefix: format!("nmRT{}_{name}_", std::process::id()), clock_frames: 256, ..Options::default() };
    Runtime::new(Settings::from_xml(DEFAULT_SETTINGS).unwrap(), opts, dir(name))
}

fn slot(u: &str) -> usize {
    Topology::slot_index(u).unwrap()
}

#[test]
fn slot_configuration_commands() {
    let mut rt = runtime("slots");
    rt.start();
    assert!(rt.status[slot("VASIO8")].running);
    assert_eq!((rt.info.inputs, rt.info.outputs), (8, 8));

    rt.command(Source::User, "Slot(VASIO32).Online = 1;");
    assert!(rt.is_online(slot("VASIO32")));
    assert!(rt.status[slot("VASIO32")].running, "{:?}", rt.status[slot("VASIO32")]);
    assert_eq!(rt.info.inputs, 40);

    rt.command(Source::User, "Slot(VASIO8).Color = 3;");
    assert_eq!(rt.color(slot("VASIO8")), 3);

    // A device slot without a device cannot become master; the clock stays master.
    rt.command(Source::User, "Slot(ASIO32).Master = 1;");
    assert!(rt.is_master(slot("CLOCK")));
    assert!(rt.log.lines.last().unwrap().contains("Request Error"));

    // Selecting a missing WDM device keeps the entry and reports the error on the slot.
    rt.command(Source::User, "Slot(WIN1.OUT).Device.WDM = \"No Such Device\";");
    assert!(matches!(rt.entry(slot("WIN1.OUT")), Some(SlotEntry::WinDevice { driver_type: 4, .. })));
    assert!(rt.status[slot("WIN1.OUT")].error.is_some());
    rt.command(Source::User, "Slot(WIN1.OUT).Master = 1;");
    assert!(rt.is_master(slot("WIN1.OUT")));
    assert_eq!(rt.info.master, None, "falls back to the internal clock");
    rt.command(Source::User, "Slot(WIN1.OUT).Device = \"\";");
    assert!(rt.entry(slot("WIN1.OUT")).is_none());

    rt.command(Source::User, "Slot(VASIO32).Online = 0;");
    assert!(!rt.is_online(slot("VASIO32")));
    assert_eq!(rt.info.inputs, 8);
    rt.stop();
}

#[test]
fn undo_redo_and_queries() {
    let mut rt = runtime("undo");
    rt.start();
    let a = Address { slot_in: slot("VASIO8"), input: 0, slot_out: slot("VASIO8"), output: 1 };
    rt.command(Source::User, "Point(VASIO8.IN[1],VASIO8.OUT[2]).dBGain = -6;");
    assert_eq!(rt.grid.get(a), Some(Point { db: -6.0, mute: false, phase: false }));
    assert_eq!(rt.info.points, 1);
    rt.command(Source::User, "Point(VASIO8.IN[1],VASIO8.OUT[2]).dBGain += 2;");
    assert_eq!(rt.grid.get(a).unwrap().db, -4.0);
    rt.command(Source::User, "Undo;");
    assert_eq!(rt.grid.get(a).unwrap().db, -6.0);
    rt.command(Source::User, "Undo;");
    assert_eq!(rt.grid.get(a), None);
    assert_eq!(rt.info.points, 0);
    rt.command(Source::User, "Redo;");
    assert_eq!(rt.grid.get(a).unwrap().db, -6.0);
    // A query does not create an undo level and returns the value.
    let n = rt.can_undo();
    assert_eq!(rt.command(Source::Vban, "Point(VASIO8.IN[1],VASIO8.OUT[2]).dBGain = ?;"), "Point(VASIO8.IN[1],VASIO8.OUT[2]).dBGain = -6.0;");
    assert_eq!(rt.can_undo(), n);
    rt.stop();
}

#[test]
fn presets_are_saved_and_reloaded() {
    let mut rt = runtime("presets");
    rt.start();
    rt.command(Source::User, "Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain = -3; Point(VASIO8.IN[2],VASIO8.OUT[2]).dBGain = 0;");
    rt.command(Source::User, "Zone(VASIO8.IN[1],VASIO8.OUT[1]:VASIO8.IN[2],VASIO8.OUT[2]).StoreInPresetPatch = 2;");
    rt.command(Source::User, "PresetPatch[2].Name = \"Desk\";");
    let file = rt.preset_dir().join("PresetPatch_02.xml");
    assert!(file.exists());
    let d = rt.dir.clone();
    let export = d.join("export.xml");
    rt.command(Source::User, &format!("PresetPatch[2].SaveAs = \"{}\";", export.display()));
    assert!(export.exists());
    rt.command(Source::User, "PresetPatch[2].Delete;");
    assert!(!file.exists());
    rt.command(Source::User, &format!("PresetPatch[5].Load = \"{}\";", export.display()));
    assert_eq!(rt.interp.presets[4].name, "Desk");
    assert_eq!(rt.interp.presets[4].points.len(), 2);
    rt.stop();

    let rt2 = Runtime::new(Settings::from_xml(DEFAULT_SETTINGS).unwrap(), Options::default(), d);
    assert_eq!(rt2.interp.presets[4].name, "Desk");
    assert!(rt2.interp.presets[1].is_empty());
}

#[test]
fn settings_save_and_load() {
    let mut rt = runtime("save");
    rt.start();
    rt.command(Source::User, "Point(VASIO8.IN[3],VASIO8.OUT[4]).dBGain = 1.5; Point(VASIO8.IN[3],VASIO8.OUT[4]).Mute = 1;");
    rt.command(Source::User, "Input(VASIO8.IN[3]).Name = \"Mic\";");
    rt.command(Source::User, "Slot(VASIO8).Color = 2;");
    rt.save_last().unwrap();
    let d = rt.dir.clone();
    assert!(d.join(nm_runtime::paths::LAST).exists());
    assert!(d.join(nm_runtime::paths::TODAY).exists());
    rt.stop();

    let s = Settings::from_xml(&std::fs::read_to_string(d.join(nm_runtime::paths::LAST)).unwrap()).unwrap();
    let rt2 = Runtime::new(s, Options::default(), d.clone());
    let a = Address { slot_in: slot("VASIO8"), input: 2, slot_out: slot("VASIO8"), output: 3 };
    assert_eq!(rt2.grid.get(a), Some(Point { db: 1.5, mute: true, phase: false }));
    assert_eq!(rt2.grid.input_name(slot("VASIO8"), 2), "Mic");
    assert_eq!(rt2.color(slot("VASIO8")), 2);

    // Grid-only load replaces the routing and keeps the devices.
    let mut rt3 = runtime("save2");
    rt3.start();
    rt3.load_settings(&d.join(nm_runtime::paths::LAST), true).unwrap();
    assert_eq!(rt3.grid.get(a).map(|p| p.db), Some(1.5));
    assert_eq!(rt3.info.points, 0, "muted point is not compiled");
    rt3.stop();
}

#[test]
fn remote_gain_limit() {
    let mut rt = runtime("limit");
    rt.start();
    let a = Address { slot_in: slot("VASIO8"), input: 0, slot_out: slot("VASIO8"), output: 0 };
    rt.limit_remote_gain = true;
    rt.command(Source::Vban, "Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain = 6;");
    assert_eq!(rt.grid.get(a).unwrap().db, 0.0);
    rt.command(Source::Vban, "Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain = -3; Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain += 10;");
    assert_eq!(rt.grid.get(a).unwrap().db, 0.0);
    // Local edits are not limited.
    rt.command(Source::User, "Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain = 6;");
    assert_eq!(rt.grid.get(a).unwrap().db, 6.0);
    rt.stop();
}

#[test]
fn midi_learn_and_preset_actions() {
    use nm_runtime::midi::{Msg, handle};
    let mut rt = runtime("midi");
    rt.start();
    assert_eq!(rt.settings.midi_map.items.len(), 327);
    rt.command(Source::User, "Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain = -3; Point(VASIO8.IN[2],VASIO8.OUT[2]).dBGain = 0;");
    rt.command(Source::User, "Zone(VASIO8.IN[1],VASIO8.OUT[1]:VASIO8.IN[2],VASIO8.OUT[2]).StoreInPresetPatch = 1;");
    let idx = |rt: &Runtime, id: &str| rt.settings.midi_map.items.iter().position(|i| i.id == id).unwrap();
    // Learn: Note 60 on channel 1 → SelPresetApply; CC 7 → SelPresetGain; Note 61 → SelPresetMute.
    for (id, m) in [("SelPresetApply", Msg { status: 0x90, d1: 60, d2: 100 }), ("SelPresetGain", Msg { status: 0xB0, d1: 7, d2: 64 }), ("SelPresetMute", Msg { status: 0x90, d1: 61, d2: 100 })] {
        rt.midi_learn = Some(idx(&rt, id));
        handle(&mut rt, m);
        assert_eq!(rt.settings.midi_map.items[idx(&rt, id)].bytes[..2], [m.status, m.d1]);
    }
    let a = Address { slot_in: slot("VASIO8"), input: 0, slot_out: slot("VASIO8"), output: 0 };
    // Points are present → Apply toggles to Unapply.
    handle(&mut rt, Msg { status: 0x90, d1: 60, d2: 127 });
    assert_eq!(rt.grid.get(a), None);
    handle(&mut rt, Msg { status: 0x80, d1: 60, d2: 0 }); // release: no ptt → nothing
    assert_eq!(rt.grid.get(a), None);
    handle(&mut rt, Msg { status: 0x90, d1: 60, d2: 127 });
    assert_eq!(rt.grid.get(a).unwrap().db, -3.0);
    // Mute toggles all preset points.
    handle(&mut rt, Msg { status: 0x90, d1: 61, d2: 127 });
    assert!(rt.grid.get(a).unwrap().mute);
    handle(&mut rt, Msg { status: 0x90, d1: 61, d2: 127 });
    assert!(!rt.grid.get(a).unwrap().mute);
    // Fader: CC 7 = 127 → +24 dB preset gain.
    handle(&mut rt, Msg { status: 0xB0, d1: 7, d2: 127 });
    assert_eq!(rt.interp.presets[0].gain, 24.0);
    assert_eq!(rt.grid.get(a).unwrap().db, 21.0);
    // Other channel does not match (omni off).
    handle(&mut rt, Msg { status: 0x91, d1: 61, d2: 127 });
    assert!(!rt.grid.get(a).unwrap().mute);
    rt.stop();
}

#[test]
fn router_canvas_edits_grid_and_graph() {
    use nm_graph::{End, Graph};
    let mut rt = runtime("router");
    rt.start();
    rt.router_sync();
    let s8 = slot("VASIO8");
    let info = rt.device_infos().into_iter().find(|d| d.slot == s8).unwrap();
    assert_eq!((info.produces, info.accepts), (8, 8));
    let dev = rt.router.graph.add_device(&info, 0.0, 0.0);
    let n = rt.router.graph.node(dev).unwrap().clone();
    let (o12, i34, i12) = (End { node: dev, port: n.outs[0].id }, End { node: dev, port: n.ins[1].id }, End { node: dev, port: n.ins[0].id });

    // A device-to-device wire is two grid cross-points (L->L, R->R), made with point commands.
    rt.router_push_undo();
    let w = rt.router_connect(o12, i34, 0.0).unwrap();
    let a = |i, o| Address { slot_in: s8, input: i, slot_out: s8, output: o };
    assert_eq!(rt.grid.get(a(0, 2)).map(|p| p.db), Some(0.0));
    assert_eq!(rt.grid.get(a(1, 3)).map(|p| p.db), Some(0.0));
    assert!(rt.log.lines.iter().any(|l| l.contains("Point(VASIO8.IN[1],VASIO8.OUT[3]).dBGain = 0.0")), "logged as commands");
    rt.router_set_gain(w, -3.0);
    assert_eq!(rt.grid.get(a(1, 3)).map(|p| p.db), Some(-3.0));
    assert_eq!(rt.router.graph.wire(w).unwrap().gain_db, -3.0);

    // A helper in the graph stage: VASIO8 1/2 -> mixer -> VASIO8 1/2.
    let mix = rt.router.graph.add_helper(Graph::new_mixer(2), 300.0, 0.0);
    let m = rt.router.graph.node(mix).unwrap().clone();
    rt.router_connect(o12, End { node: mix, port: m.ins[0].id }, -6.0).unwrap();
    rt.router_connect(End { node: mix, port: m.outs[0].id }, i12, 0.0).unwrap();
    assert_eq!(rt.grid.get(a(0, 0)), None, "helper wires are not grid points");
    let plan = rt.router.compile();
    assert_eq!(plan.buffers, 6);
    assert_eq!(plan.outs.len(), 2);

    // Soloing the mixer silences the grid wire through the engine's mute mask (not the grid).
    rt.router.graph.node_mut(mix).unwrap().solo = true;
    rt.router_changed();
    let mask = rt.router.mute_mask();
    assert!(mask.contains(&(Topology::new().in_base[s8], Topology::new().out_base[s8] + 2)));
    assert!(!rt.grid.get(a(0, 2)).unwrap().mute);

    // Presets hold the graph and the grid; undo goes back to before the first wire.
    let p = rt.router_save_preset("Test setup").unwrap();
    rt.router_undo();
    assert_eq!(rt.grid.get(a(0, 2)), None);
    rt.router_load_preset_file(&p).unwrap();
    assert_eq!(rt.grid.get(a(1, 3)).map(|p| p.db), Some(-3.0));
    assert!(rt.router.graph.node(mix).is_some());
    assert_eq!(rt.router.graph.preset, "Test setup");
    rt.stop();
}

#[test]
fn router_shows_grid_routing_and_edits_like_the_grid() {
    use nm_graph::Side;
    let mut rt = runtime("router2");
    rt.start();
    rt.command(Source::User, "Slot(VASIO32).Online = 1;");
    // A route made in the grid (or by a preset / remotely) appears on the canvas with its devices.
    rt.command(Source::User, "Point(VASIO8.IN[1],VASIO32.OUT[1]).dBGain = -6;");
    rt.router_sync();
    let (s8, s32) = (slot("VASIO8"), slot("VASIO32"));
    assert!(rt.router.graph.device_node(s8).is_some() && rt.router.graph.device_node(s32).is_some());
    let w = rt.router.graph.wires.iter().find(|w| rt.router.graph.is_grid_wire(w)).unwrap().clone();
    assert!(w.custom, "mono point between pair ports is a custom wire");

    // Phase, per-point edits and channel names go through the grid's commands.
    rt.router_set_wire_phase(w.id, true);
    let a = Address { slot_in: s8, input: 0, slot_out: s32, output: 0 };
    assert!(rt.grid.get(a).unwrap().phase);
    assert!(rt.router.graph.wires.iter().any(|x| x.from == w.from && x.to == w.to && x.phase));
    let t = Topology::new();
    let cmd = rt.point_command(t.in_base[s8] + 1, t.out_base[s32] + 1, "dBGain = -6;").unwrap();
    rt.router_commands(&[cmd]);
    let w2 = rt.router.graph.wires.iter().find(|x| x.from == w.from && x.to == w.to).unwrap();
    assert!(!w2.custom || w2.gain_db == -6.0);

    let n8 = rt.router.graph.device_node(s8).unwrap().clone();
    rt.router_rename_port(n8.id, Side::Out, n8.outs[0].id, "Vocals");
    assert_eq!(rt.grid.input_name(s8, 0), "Vocals");
    assert!(rt.router.graph.device_node(s8).unwrap().outs[0].label.contains("Vocals"));

    // Mono layout: the grid routes re-appear as wires between single channels.
    rt.router.graph.set_device_layout(n8.id, false);
    rt.router_sync();
    let n8m = rt.router.graph.device_node(s8).unwrap().clone();
    assert_eq!(n8m.outs.len(), 8);
    let mono: Vec<_> = rt.router.graph.wires.iter().filter(|w| w.from.node == n8m.id).collect();
    assert_eq!(mono.len(), 2, "in 1 and in 2 each to VASIO32 1/2");
    assert!(mono.iter().all(|w| n8m.port(Side::Out, w.from.port).unwrap().ch.len() == 1));

    // Whole routing into a preset patch, as the grid's "Store All Grid in Selected Preset".
    let c = rt.zone_all_command("StoreInPresetPatch = 1;").unwrap();
    rt.command(Source::User, &c);
    assert!(rt.interp.presets[0].points.len() >= 2);
    rt.stop();
}

#[test]
fn dormant_grid_points_do_not_place_devices() {
    let mut rt = runtime("router3");
    rt.start();
    // A point on a slot with no device (as in settings imported from VB-Audio Matrix).
    rt.grid.set(Address { slot_in: slot("ASIO64A"), input: 0, slot_out: slot("VASIO8"), output: 0 }, Point { db: 0.0, mute: false, phase: false });
    rt.router_sync();
    assert!(rt.router.graph.device_node(slot("ASIO64A")).is_none(), "no device: not placed");
    // An empty node of such a slot left by an earlier version is removed.
    let info = nm_graph::DeviceInfo { slot: slot("WIN1.IN"), ..Default::default() };
    rt.router.graph.add_device(&info, 0.0, 0.0);
    rt.router_sync();
    assert!(rt.router.graph.device_node(slot("WIN1.IN")).is_none());
    rt.stop();
}

#[test]
fn rewire_moves_an_end_and_keeps_its_settings() {
    use nm_graph::{End, Graph};
    let mut rt = runtime("rewire");
    rt.start();
    rt.router_sync();
    let s8 = slot("VASIO8");
    let info = rt.device_infos().into_iter().find(|d| d.slot == s8).unwrap();
    let dev = rt.router.graph.add_device(&info, 0.0, 0.0);
    let n = rt.router.graph.node(dev).unwrap().clone();
    let a = |i, o| Address { slot_in: s8, input: i, slot_out: s8, output: o };
    // Grid wire 1/2 -> 3/4 at -3 dB, muted; move its destination to 5/6.
    let w = rt.router_connect(End { node: dev, port: n.outs[0].id }, End { node: dev, port: n.ins[1].id }, -3.0).unwrap();
    rt.router_set_wire_mute(w, true);
    let w = rt.router.graph.wires[0].id;
    rt.router.graph.wire_mut(w).unwrap().points = vec![[100.0, 50.0], [150.0, 80.0]];
    let moved = rt.router_rewire(w, End { node: dev, port: n.outs[0].id }, End { node: dev, port: n.ins[2].id }).unwrap();
    assert_eq!(rt.grid.get(a(0, 2)), None, "old points removed");
    let p = rt.grid.get(a(0, 4)).unwrap();
    assert_eq!((p.db, p.mute), (-3.0, true));
    assert!(rt.router.graph.wire(moved).unwrap().muted);
    assert_eq!(rt.router.graph.wire(moved).unwrap().points, vec![[100.0, 50.0], [150.0, 80.0]], "control points kept");
    // Graph wire mixer -> device: move its source to another node.
    let mix = rt.router.graph.add_helper(Graph::new_mixer(2), 0.0, 0.0);
    let join = rt.router.graph.add_helper(nm_graph::Kind::Join, 0.0, 0.0);
    let (mo, jo) = (rt.router.graph.node(mix).unwrap().outs[0].id, rt.router.graph.node(join).unwrap().outs[0].id);
    let g = rt.router_connect(End { node: mix, port: mo }, End { node: dev, port: n.ins[3].id }, -1.5).unwrap();
    let g2 = rt.router_rewire(g, End { node: join, port: jo }, End { node: dev, port: n.ins[3].id }).unwrap();
    let x = rt.router.graph.wire(g2).unwrap();
    assert_eq!((x.from.node, x.gain_db), (join, -1.5));
    assert!(rt.router.graph.wire(g).is_none());
    rt.stop();
}

#[test]
fn deleting_a_device_node_removes_its_routing() {
    let mut rt = runtime("delnode");
    rt.start();
    let s8 = slot("VASIO8");
    // Grid routing on an online device: the canvas places it.
    rt.grid.set(Address { slot_in: s8, input: 0, slot_out: s8, output: 2 }, Point { db: 0.0, mute: false, phase: false });
    rt.router_sync();
    let dev = rt.router.graph.device_node(s8).expect("placed from grid routing").id;
    rt.router_push_undo();
    rt.router_delete_node(dev);
    assert_eq!(rt.grid.points().count(), 0, "its grid points are removed");
    rt.router_sync();
    assert!(rt.router.graph.device_node(s8).is_none(), "not placed again");
    rt.router_undo();
    assert_eq!(rt.grid.points().count(), 1, "undo restores the routing");
    assert!(rt.router.graph.device_node(s8).is_some());
    rt.stop();
}

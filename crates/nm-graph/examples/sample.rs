//! Prints a sample canvas for UI tests: VASIO32 / VASIO512, a mixer, an EQ plugin, an empty
//! slot, a stereo join and an application source. `sample <app exe> <plugin path> <plugin cid>`
use nm_core::Topology;
use nm_graph::{DeviceInfo, End, Graph, Kind, PluginRef, Side};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dev = |s: &str, n| DeviceInfo { slot: Topology::slot_index(s).unwrap(), name: s.into(), online: true, produces: n, accepts: n, ..Default::default() };
    let mut g = Graph::default();
    let app = g.add_app(&a[1], "Test tone", 40.0, 40.0);
    let v32 = g.add_device(&dev("VASIO32", 32), 40.0, 220.0);
    let mix = g.add_helper(Graph::new_mixer(3), 380.0, 40.0);
    let eq = g.add_helper(Kind::Plugin(PluginRef { path: a[2].clone(), cid: a[3].clone(), name: "Pro-Q 4".into(), vendor: "FabFilter".into(), inputs: 2, sidechain: 2, outputs: 2, ..Default::default() }), 740.0, 40.0);
    let slot = g.add_helper(Kind::Slot, 740.0, 260.0);
    let join = g.add_helper(Kind::Join, 380.0, 330.0);
    let v512 = g.add_device(&dev("VASIO512", 512), 1100.0, 120.0);
    let out = |g: &Graph, n, k: usize| End { node: n, port: g.node(n).unwrap().outs[k].id };
    let inp = |g: &Graph, n, k: usize| End { node: n, port: g.node(n).unwrap().ins[k].id };
    let w = |g: &mut Graph, f: End, t: End, db: f32| {
        g.check((f, Side::Out), (t, Side::In)).unwrap();
        g.connect(f, t, db)
    };
    let (a0, m0, m1, e0, j0, j1) = (out(&g, app, 0), inp(&g, mix, 0), inp(&g, mix, 1), inp(&g, eq, 0), inp(&g, join, 0), inp(&g, join, 1));
    w(&mut g, a0, m0, 0.0);
    let v0 = out(&g, v32, 0);
    w(&mut g, v0, m1, -3.0);
    let mo = out(&g, mix, 0);
    w(&mut g, mo, e0, 0.0);
    let eo = out(&g, eq, 0);
    let x0 = inp(&g, v512, 0);
    w(&mut g, eo, x0, -2.5);
    let si = inp(&g, slot, 0);
    let muted = w(&mut g, mo, si, 0.0);
    g.wire_mut(muted).unwrap().muted = true;
    // Stereo pair into the mono join inputs (summed) and the join back to VASIO512 3/4.
    w(&mut g, a0, j0, 0.0);
    let v1 = out(&g, v32, 1);
    w(&mut g, v1, j1, 0.0);
    let jo = out(&g, join, 0);
    let x1 = inp(&g, v512, 1);
    w(&mut g, jo, x1, 0.0);
    g.prefs.gain_labels = nm_graph::GainLabels::NonZero;
    g.prefs.pan = (20.0, 20.0);
    print!("{}", g.to_json());
}

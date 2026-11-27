//! Node canvas of the Router window: layout, drawing (nodes, wires as level meters, gain pills,
//! tags) and pointer interaction (drag to connect, move, pan, zoom, select, menus).

use std::collections::HashMap;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};
use nm_graph::{Class, Conversion, End, GainLabels, Graph, Id, Kind, MeterMode, Node, Side, Wire};
use nm_runtime::Runtime;

use crate::app::App;
use crate::router_view::{Drag, Menu, RouterState, Sel, Spec, col};

pub const ROW: f32 = 22.0;
pub const TOP: f32 = 48.0;
pub const CTLH: f32 = 34.0;
pub const BOT: f32 = 8.0;
const THICK: f32 = 3.0;
const SEG: f32 = 6.0;
const GAP: f32 = 1.0;
const COLLAPSE_OVER: usize = 6;

/// A node's geometry in world units.
pub struct Layout {
    pub rect: Rect,
    pub vin: Vec<Id>,
    pub vout: Vec<Id>,
    pub hid_in: usize,
    pub hid_out: usize,
    pub ctl: bool,
    pub many: bool,
}

pub fn node_width(n: &Node) -> f32 {
    match &n.kind {
        Kind::Device { .. } => {
            if n.ins.len().max(n.outs.len()) > 8 {
                320.0
            } else {
                280.0
            }
        }
        Kind::Mixer { .. } | Kind::Mapper { .. } => 290.0,
        Kind::Plugin(_) => 270.0,
        Kind::App { .. } => 240.0,
        _ => 240.0,
    }
}

pub fn layout(g: &Graph, n: &Node) -> Layout {
    let many = n.ins.len().max(n.outs.len()) > COLLAPSE_OVER;
    let vis = |ps: &[nm_graph::Port]| -> Vec<Id> { ps.iter().filter(|p| !n.collapsed || !many || g.is_wired(n.id, p.id)).map(|p| p.id).collect() };
    let (vin, vout) = (vis(&n.ins), vis(&n.outs));
    let (hid_in, hid_out) = (n.ins.len() - vin.len(), n.outs.len() - vout.len());
    let rows = (vin.len() + (hid_in > 0) as usize).max(vout.len() + (hid_out > 0) as usize).max(1);
    let ctl = matches!(n.kind, Kind::Mixer { .. } | Kind::Plugin(_) | Kind::Slot);
    let h = TOP + rows as f32 * ROW + if ctl { CTLH } else { BOT };
    Layout { rect: Rect::from_min_size(Pos2::new(n.x, n.y), Vec2::new(node_width(n), h)), vin, vout, hid_in, hid_out, ctl, many }
}

impl Layout {
    /// World position of a port's dot (hidden ports sit on the "more" row).
    pub fn port_pos(&self, side: Side, port: Id) -> Pos2 {
        let l = if side == Side::In { &self.vin } else { &self.vout };
        let i = l.iter().position(|&p| p == port).unwrap_or(l.len());
        Pos2::new(if side == Side::Out { self.rect.right() } else { self.rect.left() }, self.rect.top() + TOP + i as f32 * ROW + ROW / 2.0)
    }
}

/// World ↔ screen transform.
#[derive(Clone, Copy)]
pub struct View {
    pub origin: Pos2,
    pub pan: Vec2,
    pub zoom: f32,
}

impl View {
    pub fn s(&self, p: Pos2) -> Pos2 {
        self.origin + self.pan + p.to_vec2() * self.zoom
    }
    pub fn w(&self, p: Pos2) -> Pos2 {
        ((p - self.origin - self.pan) / self.zoom).to_pos2()
    }
    pub fn r(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.s(r.min), self.s(r.max))
    }
    pub fn f(&self, size: f32) -> FontId {
        FontId::proportional(size * self.zoom)
    }
    pub fn m(&self, size: f32) -> FontId {
        FontId::monospace(size * self.zoom)
    }
}

/// A sampled wire path in screen space with arc lengths and normals: one cubic bezier per span
/// between the ends and the control points.
pub struct Curve {
    pub pts: Vec<Pos2>,
    nrm: Vec<Vec2>,
    s: Vec<f32>,
    pub len: f32,
    /// First sample of each span.
    spans: Vec<usize>,
}

impl Curve {
    pub fn new(a: Pos2, d: Pos2, zoom: f32) -> Self {
        Self::through(a, &[], d, zoom)
    }

    /// From `a` through `mids` to `d`: horizontal at the ports (as a plain wire), smooth
    /// (Catmull-Rom tangents) at the control points.
    pub fn through(a: Pos2, mids: &[Pos2], d: Pos2, zoom: f32) -> Self {
        let q: Vec<Pos2> = std::iter::once(a).chain(mids.iter().copied()).chain(std::iter::once(d)).collect();
        let k = q.len();
        // Handle of each point: its outgoing bezier control is `q + h`, the incoming one `q - h`.
        let h: Vec<Vec2> = (0..k)
            .map(|i| {
                if i == 0 {
                    Vec2::new((50.0 * zoom).max((q[1].x - q[0].x).abs() * 0.5), 0.0)
                } else if i == k - 1 {
                    Vec2::new((50.0 * zoom).max((q[k - 1].x - q[k - 2].x).abs() * 0.5), 0.0)
                } else {
                    (q[i + 1] - q[i - 1]) / 6.0
                }
            })
            .collect();
        let mut c = Self { pts: Vec::new(), nrm: Vec::new(), s: Vec::new(), len: 0.0, spans: Vec::with_capacity(k - 1) };
        for i in 0..k - 1 {
            let (a, d) = (q[i], q[i + 1]);
            let (b, cc) = (a + h[i], d - h[i + 1]);
            let approx = (d - a).length() + h[i].length() + h[i + 1].length();
            let n = ((approx / 3.0).ceil() as usize).max(if k == 2 { 16 } else { 8 });
            c.spans.push(c.pts.len().saturating_sub(1));
            for j in usize::from(i > 0)..=n {
                let t = j as f32 / n as f32;
                let u = 1.0 - t;
                let p = (a.to_vec2() * (u * u * u) + b.to_vec2() * (3.0 * u * u * t) + cc.to_vec2() * (3.0 * u * t * t) + d.to_vec2() * (t * t * t)).to_pos2();
                let tan = (b - a) * (3.0 * u * u) + (cc - b) * (6.0 * u * t) + (d - cc) * (3.0 * t * t);
                let tl = tan.length().max(1e-6);
                if let Some(&last) = c.pts.last() {
                    c.len += (p - last).length();
                }
                c.pts.push(p);
                c.nrm.push(Vec2::new(-tan.y / tl, tan.x / tl));
                c.s.push(c.len);
            }
        }
        c
    }

    /// Index of the span nearest to `p`: where a control point inserted at `p` goes.
    pub fn span_at(&self, p: Pos2) -> usize {
        let mut best = (0usize, f32::MAX);
        for (i, w) in self.pts.windows(2).enumerate() {
            let ab = w[1] - w[0];
            let t = ((p - w[0]).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
            let d = (w[0] + ab * t - p).length();
            if d < best.1 {
                best = (i, d);
            }
        }
        self.spans.partition_point(|&s| s <= best.0).saturating_sub(1)
    }

    pub fn at(&self, s: f32) -> (Pos2, Vec2) {
        let i = self.s.partition_point(|&x| x <= s).clamp(1, self.s.len() - 1);
        let (lo, hi) = (i - 1, i);
        let d = self.s[hi] - self.s[lo];
        let f = if d > 0.0 { (s - self.s[lo]) / d } else { 0.0 };
        (self.pts[lo] + (self.pts[hi] - self.pts[lo]) * f, self.nrm[lo])
    }

    pub fn dist(&self, p: Pos2) -> f32 {
        let mut best = f32::MAX;
        for w in self.pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
            best = best.min((a + ab * t - p).length());
        }
        best
    }
}

/// What is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    None,
    Ctl(Id, u8),
    Head(Id, u8),
    Port(End, Side),
    Clip(Id, Id),
    More(Id),
    Node(Id),
    Pill(Id, u8),
    /// Close to one end of a wire (Out: the source end, In: the destination end): grab to move it.
    WireEnd(Id, Side),
    /// A wire's control point.
    Bend(Id, usize),
    Wire(Id),
}

pub struct Frame {
    pub view: View,
    pub layouts: HashMap<Id, Layout>,
    pub order: Vec<Id>,
    pub curves: HashMap<Id, Curve>,
    pub pills: HashMap<Id, (Rect, Option<Rect>, Option<Rect>)>,
}

impl Frame {
    pub fn build(g: &Graph, view: View) -> Self {
        let mut layouts = HashMap::new();
        let mut order = Vec::new();
        for n in &g.nodes {
            layouts.insert(n.id, layout(g, n));
            order.push(n.id);
        }
        let mut curves = HashMap::new();
        for w in &g.wires {
            let (Some(a), Some(b)) = (layouts.get(&w.from.node), layouts.get(&w.to.node)) else { continue };
            let pa = view.s(a.port_pos(Side::Out, w.from.port));
            let pb = view.s(b.port_pos(Side::In, w.to.port));
            curves.insert(w.id, Curve::through(pa, &bends(&view, w), pb, view.zoom));
        }
        Self { view, layouts, order, curves, pills: HashMap::new() }
    }

    pub fn port_screen(&self, e: End, side: Side) -> Option<Pos2> {
        self.layouts.get(&e.node).map(|l| self.view.s(l.port_pos(side, e.port)))
    }

    pub fn hit(&self, g: &Graph, p: Pos2, st: &RouterState) -> Hit {
        let v = self.view;
        let z = v.zoom;
        // Pills (wire overlays) are drawn above nodes.
        // Control points are drawn above nodes too.
        for w in &g.wires {
            if let Some(i) = bends(&v, w).iter().position(|b| (*b - p).length() <= BEND_R + 4.0) {
                return Hit::Bend(w.id, i);
            }
        }
        for (id, (gain, m, s)) in &self.pills {
            if m.is_some_and(|r| r.contains(p)) {
                return Hit::Pill(*id, 1);
            }
            if s.is_some_and(|r| r.contains(p)) {
                return Hit::Pill(*id, 2);
            }
            if gain.contains(p) {
                return Hit::Pill(*id, 0);
            }
        }
        for id in self.order.iter().rev() {
            let l = &self.layouts[id];
            let r = v.r(l.rect);
            let n = g.node(*id).unwrap();
            // Ports (their hit area reaches outside the node).
            for (side, list) in [(Side::In, &l.vin), (Side::Out, &l.vout)] {
                for &pid in list.iter() {
                    let c = v.s(l.port_pos(side, pid));
                    if (p - c).length() <= 9.0 * z.max(0.8) {
                        return Hit::Port(End { node: *id, port: pid }, side);
                    }
                }
            }
            if !r.expand(2.0).contains(p) {
                continue;
            }
            // Header buttons (right to left: delete, solo, mute, expand).
            let hb = header_buttons(r, z, l.many);
            for (k, b) in hb.iter().enumerate() {
                if b.contains(p) {
                    return Hit::Head(*id, k as u8);
                }
            }
            if l.ctl {
                for (k, b) in ctl_buttons(n, r, z).iter().enumerate() {
                    if b.1.contains(p) {
                        return Hit::Ctl(*id, k as u8);
                    }
                }
            }
            // "N more" rows and CLIP tags.
            let row_y = |i: usize| r.top() + (TOP + i as f32 * ROW) * z;
            for (side, list, hid) in [(Side::In, &l.vin, l.hid_in), (Side::Out, &l.vout, l.hid_out)] {
                if hid > 0 {
                    let y = row_y(list.len());
                    let rr = Rect::from_min_max(Pos2::new(if side == Side::In { r.left() } else { r.center().x }, y), Pos2::new(if side == Side::In { r.center().x } else { r.right() }, y + ROW * z));
                    if rr.contains(p) {
                        return Hit::More(*id);
                    }
                }
            }
            for (i, &pid) in l.vout.iter().enumerate() {
                if st.clips.contains(&(*id, pid)) {
                    let y = row_y(i);
                    let rr = Rect::from_min_max(Pos2::new(r.center().x, y), Pos2::new(r.right() - 80.0 * z, y + ROW * z));
                    if rr.contains(p) {
                        return Hit::Clip(*id, pid);
                    }
                }
            }
            return Hit::Node(*id);
        }
        let mut best: Option<(Id, f32)> = None;
        for (id, c) in &self.curves {
            let d = c.dist(p);
            if d < 8.0 && best.is_none_or(|b| d < b.1) {
                best = Some((*id, d));
            }
        }
        // Within 26 px of either end, the wire's end is grabbed (the port dot itself starts a new wire).
        best.map(|(id, _)| {
            let c = &self.curves[&id];
            let (a, b) = (c.pts[0], *c.pts.last().unwrap());
            if (p - a).length() < 26.0 {
                Hit::WireEnd(id, Side::Out)
            } else if (p - b).length() < 26.0 {
                Hit::WireEnd(id, Side::In)
            } else {
                Hit::Wire(id)
            }
        })
        .unwrap_or(Hit::None)
    }
}

/// Screen radius of a control point's handle.
pub const BEND_R: f32 = 5.0;

/// A wire's control points in screen space.
pub fn bends(view: &View, w: &Wire) -> Vec<Pos2> {
    w.points.iter().map(|p| view.s(Pos2::new(p[0], p[1]))).collect()
}

/// Header buttons, right to left: delete, solo, mute, (expand).
pub fn header_buttons(r: Rect, z: f32, many: bool) -> Vec<Rect> {
    let s = 20.0 * z;
    let y = r.top() + 5.0 * z;
    let mut v = Vec::new();
    for k in 0..if many { 4 } else { 3 } {
        let x = r.right() - 6.0 * z - (k as f32 + 1.0) * s - k as f32 * 4.0 * z;
        v.push(Rect::from_min_size(Pos2::new(x, y), Vec2::splat(s)));
    }
    v
}

/// Control-row buttons of mixers / plugins / slots: (label, rect).
pub fn ctl_buttons(n: &Node, r: Rect, z: f32) -> Vec<(String, Rect)> {
    let y = r.bottom() - CTLH * z + 6.0 * z;
    let h = CTLH * z - 12.0 * z;
    let mut x = r.left() + 10.0 * z;
    let mut v = Vec::new();
    let mut put = |label: String, w: f32| {
        v.push((label, Rect::from_min_size(Pos2::new(x, y), Vec2::new(w * z, h))));
        x += w * z + 6.0 * z;
    };
    match &n.kind {
        Kind::Mixer { mode, pick, trim_db, .. } => {
            put(format!("{} ⏷", mode.label().split(' ').next().unwrap_or("Sum")), 84.0);
            if *mode == nm_graph::MixMode::Pick {
                put(format!("In {} ⏷", pick + 1), 52.0);
            }
            put(format!("{:+.1} dB", trim_db), 70.0);
        }
        Kind::Plugin(_) => {
            put("Bypass".into(), 62.0);
            put("Open editor".into(), 92.0);
        }
        Kind::Slot => put("Choose plugin ⏷".into(), 130.0),
        _ => {}
    }
    v
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn class_color(c: Class) -> Color32 {
    match c {
        Class::Hardware => col::HW,
        Class::Virtual => col::VIRT,
        Class::App => col::APP,
        Class::Helper => col::HELPER,
    }
}

/// Peak per channel of a port, from the app's device meters or the graph stage.
pub fn port_levels(meter_in: &[f32], meter_out: &[f32], levels: &HashMap<(Id, Side, Id), Vec<f32>>, rt: &Runtime, n: &Node, side: Side, port: Id) -> Vec<f32> {
    let Some(p) = n.port(side, port) else { return Vec::new() };
    match n.slot() {
        Some(s) => {
            let t = &rt.grid.topo;
            p.ch.iter()
                .map(|&c| match side {
                    Side::Out => meter_in.get(t.in_base[s] + c).copied().unwrap_or(0.0),
                    Side::In => meter_out.get(t.out_base[s] + c).copied().unwrap_or(0.0),
                })
                .collect()
        }
        None => levels.get(&(n.id, side, port)).cloned().unwrap_or_else(|| vec![0.0; p.ch.len()]),
    }
}

fn seg_color(frac: f32) -> Color32 {
    if frac < 0.7 {
        col::GREEN
    } else if frac < 0.9 {
        col::AMBER
    } else {
        col::RED
    }
}

/// Segmented horizontal meter bar (node port rows).
fn bar(p: &egui::Painter, r: Rect, level: f32, z: f32) {
    p.rect_filled(r, 1.0, col::NODE);
    p.rect_stroke(r, 1.0, Stroke::new(1.0_f32, col::LINE2), StrokeKind::Inside);
    let inner = r.shrink(1.0);
    let (seg, gap) = (6.0 * z, 1.0 * z);
    let n = ((inner.width() + gap) / (seg + gap)).floor() as usize;
    for i in 0..n {
        let x = inner.left() + i as f32 * (seg + gap);
        let f = i as f32 / n.max(1) as f32;
        let lit = f < level.min(1.0);
        let c = if lit { seg_color(f) } else { col::SEG_OFF };
        p.rect_filled(Rect::from_min_max(Pos2::new(x, inner.top()), Pos2::new((x + seg).min(inner.right()), inner.bottom())), 0.0, c);
    }
}

fn fmt_db(g: f32) -> String {
    if g <= nm_graph::MIN_DB {
        "-inf".into()
    } else {
        format!("{}{:.1} dB", if g > 0.0 { "+" } else { "" }, g)
    }
}

/// Draws the canvas and returns the frame geometry used for interaction.
pub fn draw(app: &mut App, rt: &Runtime, ui: &mut egui::Ui, rect: Rect) -> Frame {
    let (meter_in, meter_out, plugins, st) = (&app.meter_in[..], &app.meter_out[..], &app.plugins, &mut app.router);
    let g = &rt.router.graph;
    let view = View { origin: rect.min, pan: st.pan, zoom: st.zoom };
    let mut fr = Frame::build(g, view);
    let p = ui.painter_at(rect);
    let z = view.zoom;

    // Background dot grid.
    p.rect_filled(rect, 0.0, col::CANVAS);
    let step = 24.0 * z;
    if step > 6.0 {
        let off = Vec2::new(view.pan.x.rem_euclid(step), view.pan.y.rem_euclid(step));
        let mut y = rect.top() + off.y;
        while y < rect.bottom() {
            let mut x = rect.left() + off.x;
            while x < rect.right() {
                p.circle_filled(Pos2::new(x, y), 1.0, col::LINE);
                x += step;
            }
            y += step;
        }
    }

    // Relations for highlight on select.
    let related: Option<(Vec<Id>, Vec<Id>)> = match st.sel {
        Some(Sel::Node(id)) => {
            let ws: Vec<Id> = g.wires.iter().filter(|w| w.from.node == id || w.to.node == id).map(|w| w.id).collect();
            let mut ns: Vec<Id> = g.wires.iter().filter(|w| ws.contains(&w.id)).flat_map(|w| [w.from.node, w.to.node]).collect();
            ns.push(id);
            Some((ns, ws))
        }
        Some(Sel::Wire(id)) => g.wire(id).map(|w| (vec![w.from.node, w.to.node], vec![id])),
        None => None,
    };
    let feedback = g.feedback_wires();
    let meters = g.prefs.meters;

    // Wires.
    let mut wire_levels: HashMap<Id, (f32, f32)> = HashMap::new();
    for w in &g.wires {
        let Some((f, fp, t, tp)) = g.ends(w) else { continue };
        let muted = g.wire_mute(w).is_some();
        let lv = port_levels(meter_in, meter_out, &st.levels, rt, f, Side::Out, fp.id);
        let gain = if muted { 0.0 } else { nm_core::mixer::point_gain(w.gain_db, 0) };
        let conv = if fp.ch.len() == 2 && tp.ch.len() == 1 { 0.5 } else { 1.0 };
        let l = lv.first().copied().unwrap_or(0.0) * gain * conv;
        let r = lv.get(1).copied().unwrap_or(l / gain.max(1e-9) / conv.max(1e-9) * gain * conv);
        let lanes = if fp.ch.len() == 2 && tp.ch.len() == 2 { 2 } else { 1 };
        let (l, r) = if lanes == 2 { (l, r * if fp.ch.len() == 2 { 1.0 } else { 1.0 }) } else { (l.max(if conv < 1.0 { r } else { 0.0 }), 0.0) };
        wire_levels.insert(w.id, (l, r));
        let _ = t;
    }
    st.update_wire_state(g, &wire_levels, rt.info.running);
    let moving = if let Some(Drag::Rewire { wire, .. }) = &st.drag { Some(*wire) } else { None };
    for w in &g.wires {
        if moving == Some(w.id) {
            continue;
        }
        let Some(c) = fr.curves.get(&w.id) else { continue };
        let Some((f, fp, _, tp)) = g.ends(w) else { continue };
        let lanes = if fp.ch.len() == 2 && tp.ch.len() == 2 { 2 } else { 1 };
        let sel = st.sel == Some(Sel::Wire(w.id));
        let hov = st.hover_wire == Some(w.id) || matches!(&st.drag, Some(Drag::Palette { over_wire: Some(x), .. }) if *x == w.id);
        let dim = related.as_ref().is_some_and(|(_, ws)| !ws.contains(&w.id));
        let mute = g.wire_mute(w);
        let alpha = if dim { 0.22 } else if mute.is_some() { 0.5 } else { 1.0 };
        let dead = st.dead.contains(&w.id);
        let gray = st.silent_long(w.id) && !dead;
        let border = if sel {
            col::AMBER
        } else if feedback.contains(&w.id) || dead {
            col::RED
        } else if hov {
            col::ACCENT
        } else {
            col::LINE2
        };
        let a = |c: Color32| c.gamma_multiply(alpha);
        let (l, r) = wire_levels.get(&w.id).copied().unwrap_or_default();
        let disp = st.wire_disp.get(&w.id).copied().unwrap_or((l, r, 0.0));
        if meters != MeterMode::Full {
            let live = l > 0.02;
            let color = if sel { col::AMBER } else if feedback.contains(&w.id) || dead { col::RED } else if live { col::ACCENT } else { col::LINE2 };
            let width = if lanes == 2 { 3.0 } else { 2.0 } * z;
            if live || mute.is_some() {
                p.add(Shape::line(c.pts.clone(), Stroke::new(width, a(color))));
            } else {
                p.extend(Shape::dashed_line(&c.pts, Stroke::new(width, a(color)), 5.0 * z, 4.0 * z));
            }
            continue;
        }
        let (th, gp, sg) = (THICK * z, GAP * z, SEG * z);
        let sp = th + gp;
        let tw = if lanes == 2 { sp + th } else { th };
        p.add(Shape::line(c.pts.clone(), Stroke::new(tw + 4.0 * z.max(0.5), a(border))));
        p.add(Shape::line(c.pts.clone(), Stroke::new(tw + 2.0 * z.max(0.5), a(col::CANVAS))));
        let n = ((c.len - 2.0) / (sg + gp)).floor().max(0.0) as usize;
        let pk = (disp.2 * n as f32).round() as isize - 1;
        for lane in 0..lanes {
            let off = if lanes == 2 { if lane == 0 { -sp / 2.0 } else { sp / 2.0 } } else { 0.0 };
            let lv = if lane == 0 { disp.0 } else { disp.1 };
            for i in 0..n {
                let s0 = 2.0 + i as f32 * (sg + gp);
                let fpos = i as f32 / n as f32;
                let lit = fpos < lv || (i as isize == pk && disp.2 > 0.05);
                let color = if !lit {
                    col::SEG_OFF
                } else if gray {
                    col::LINE2
                } else {
                    seg_color(fpos)
                };
                let (pa, na) = c.at(s0);
                let (pb, _) = c.at(s0 + sg);
                p.line_segment([pa + na * off, pb + na * off], Stroke::new(th, a(color)));
            }
        }
        let _ = f;
    }

    // Wire whose end is being moved: from its fixed end to the pointer.
    if let Some(Drag::Rewire { wire, end, pos }) = &st.drag {
        if let Some(w) = g.wire(*wire) {
            let fixed = if *end == Side::Out { fr.port_screen(w.to, Side::In) } else { fr.port_screen(w.from, Side::Out) };
            if let Some(f) = fixed {
                let p = view.s(*pos);
                let (x, y) = if *end == Side::Out { (p, f) } else { (f, p) };
                let c = Curve::through(x, &bends(&view, w), y, z);
                p_dashed(&p_painter(ui, rect), &c, col::AMBER);
            }
        }
    }
    // Wire being dragged / refused wire.
    if let Some(Drag::Wire { from, side, pos }) = &st.drag {
        if let Some(a) = fr.port_screen(*from, *side) {
            let b = view.s(*pos);
            let (x, y) = if *side == Side::Out { (a, b) } else { (b, a) };
            let c = Curve::new(x, y, z);
            p.extend(Shape::dashed_line(&c.pts, Stroke::new(2.0_f32, col::ACCENT), 6.0, 4.0));
        }
    }
    if let Some((_, _, until, a, b)) = &st.err {
        if *until > std::time::Instant::now() {
            let c = Curve::new(view.s(*a), view.s(*b), z);
            p.extend(Shape::dashed_line(&c.pts, Stroke::new(2.0_f32, col::RED), 6.0, 4.0));
        }
    }

    // Nodes.
    let dragging_from = if let Some(Drag::Wire { side, .. }) = &st.drag { Some(*side) } else { None };
    let wired: std::collections::HashSet<(Id, Id)> = g.wires.iter().flat_map(|w| [(w.from.node, w.from.port), (w.to.node, w.to.port)]).collect();
    for id in &fr.order {
        let n = g.node(*id).unwrap();
        let l = &fr.layouts[id];
        let r = view.r(l.rect);
        if !r.intersects(rect.expand(40.0)) {
            continue;
        }
        let dim = related.as_ref().is_some_and(|(ns, _)| !ns.contains(id));
        let alpha = if dim { 0.4 } else { 1.0 };
        let a = |c: Color32| c.gamma_multiply(alpha);
        let cc = class_color(n.class());
        let sel = st.sel == Some(Sel::Node(*id));
        let rad = 9.0 * z;
        p.rect_filled(r.translate(Vec2::new(0.0, 2.0 * z)), rad, Color32::from_black_alpha((40.0 * alpha) as u8));
        p.rect_filled(r, rad, a(if n.missing { mix(col::NODE, col::CANVAS, 0.5) } else { col::NODE }));
        let header = Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + 30.0 * z));
        p.rect_filled(header, egui::CornerRadius { nw: rad as u8, ne: rad as u8, sw: 0, se: 0 }, a(mix(col::NODE, cc, 0.15)));
        p.line_segment([header.left_bottom(), header.right_bottom()], Stroke::new(1.0_f32, a(mix(col::LINE, cc, 0.35))));
        let border = if sel {
            Stroke::new(2.0_f32, col::ACCENT)
        } else if n.missing || app_plugins_state(plugins, *id, n) == "Missing" {
            Stroke::new(1.5_f32, a(col::RED))
        } else {
            Stroke::new(1.0_f32, a(col::LINE2))
        };
        if matches!(n.kind, Kind::Slot) || n.missing {
            let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            p.extend(Shape::dashed_line(&pts, border, 6.0, 4.0));
        } else {
            p.rect_stroke(r, rad, border, StrokeKind::Outside);
        }
        p.circle_filled(Pos2::new(r.left() + 14.0 * z, header.center().y), 4.0 * z, a(cc));
        // Tag.
        let tag: Option<(String, Color32)> = match &n.kind {
            Kind::Plugin(_) => {
                let s = plugins.state(*id, n.bypass);
                match s {
                    "Active" => Some((format!("+{:.1} ms", rt.router.node_latency(n) as f32 * 1000.0 / rt.info.sample_rate.max(1) as f32), col::MUTED)),
                    other => Some((other.to_string(), if other == "Bypassed" { col::HELPER } else { col::RED })),
                }
            }
            Kind::Slot => Some(("Empty".into(), col::HELPER)),
            Kind::Device { .. } if n.missing => Some((if n.slot().is_some_and(|s| rt.status[s].error.is_some()) { "Failed to start".into() } else { "Missing".into() }, col::RED)),
            Kind::Device { .. } => n.slot().and_then(|s| {
                let ss = &rt.status[s];
                if ss.master || (rt.info.master.is_none() && false) {
                    Some(("Clock".into(), col::ACCENT))
                } else if ss.running && matches!(nm_core::SLOTS[s].kind, nm_core::SlotKind::Asio | nm_core::SlotKind::Windows) && rt.info.master.is_some() {
                    Some(("Own clock".into(), col::HELPER))
                } else {
                    None
                }
            }),
            Kind::App { .. } => rt.router.status.get(id).map(|_| ("Not running".into(), col::HELPER)),
            _ => None,
        };
        let hb = header_buttons(r, z, l.many);
        let name_right = hb.last().map(|b| b.left()).unwrap_or(r.right()) - 6.0 * z;
        let mut name_x_end = name_right;
        if let Some((t, c)) = &tag {
            let gal = p.layout_no_wrap(t.clone(), view.m(10.5), a(*c));
            let x = name_right - gal.size().x;
            p.galley(Pos2::new(x, header.center().y - gal.size().y / 2.0), gal, a(*c));
            name_x_end = x - 6.0 * z;
        }
        let name = st.renaming.as_ref().filter(|(rid, _)| rid == id).map(|(_, s)| s.clone()).unwrap_or_else(|| n.name.clone());
        let gal = p.layout_no_wrap(name, egui::FontId::proportional(13.0 * z), a(col::FG));
        let clip = Rect::from_min_max(Pos2::new(r.left() + 24.0 * z, header.top()), Pos2::new(name_x_end.max(r.left() + 30.0 * z), header.bottom()));
        p.with_clip_rect(clip).galley(Pos2::new(r.left() + 24.0 * z, header.center().y - gal.size().y / 2.0), gal, a(col::FG));
        // Header buttons: × S M (⏷).
        let labels = ["×", "S", "M", if n.collapsed { "⏷" } else { "⏶" }];
        for (k, b) in hb.iter().enumerate() {
            let on = (k == 1 && n.solo) || (k == 2 && n.muted);
            let fill = match (k, on) {
                (1, true) => col::APP,
                (2, true) => col::AMBER,
                _ => col::NODE,
            };
            p.rect_filled(*b, 4.0 * z, a(fill));
            p.rect_stroke(*b, 4.0 * z, Stroke::new(1.0_f32, a(col::LINE2)), StrokeKind::Inside);
            p.text(b.center(), Align2::CENTER_CENTER, labels[k], view.f(10.5), a(if on { Color32::BLACK } else { col::MUTED }));
        }
        // Column headings.
        let cy = r.top() + 39.0 * z;
        if !n.ins.is_empty() {
            p.text(Pos2::new(r.left() + 12.0 * z, cy), Align2::LEFT_CENTER, "INPUTS", view.f(9.5), a(col::MUTED));
        }
        if !n.outs.is_empty() {
            p.text(Pos2::new(r.right() - 12.0 * z, cy), Align2::RIGHT_CENTER, "OUTPUTS", view.f(9.5), a(col::MUTED));
        }
        p.line_segment([Pos2::new(r.left(), r.top() + TOP * z), Pos2::new(r.right(), r.top() + TOP * z)], Stroke::new(1.0_f32, a(col::LINE)));
        let row_alpha = if n.muted { 0.5 } else { 1.0 };
        let ra = |c: Color32| a(c).gamma_multiply(row_alpha);
        // Port rows.
        for (side, list, hid) in [(Side::In, &l.vin, l.hid_in), (Side::Out, &l.vout, l.hid_out)] {
            for (i, &pid) in list.iter().enumerate() {
                let port = n.port(side, pid).unwrap();
                let y = r.top() + (TOP + i as f32 * ROW + ROW / 2.0) * z;
                let dotc = view.s(l.port_pos(side, pid));
                let is_wired = wired.contains(&(*id, pid));
                let glow = match dragging_from {
                    Some(s) if s != side => Some(true),
                    Some(_) => Some(false),
                    None => None,
                };
                let pa = if glow == Some(false) { 0.28 } else { 1.0 };
                let size = if port.is_pair() { Vec2::new(9.0, 18.0) } else { Vec2::splat(9.0) } * z;
                let dr = Rect::from_center_size(dotc, size);
                if glow == Some(true) {
                    p.rect_filled(dr.expand(3.0 * z), 6.0 * z, col::GREEN.gamma_multiply(0.6));
                }
                let pulse = st.pulse == Some((*id, pid));
                if pulse {
                    let t = ui.input(|i| i.time) as f32;
                    p.rect_filled(dr.expand(2.0 + 4.0 * (t * 4.8).sin().abs()), 6.0 * z, col::AMBER.gamma_multiply(0.5));
                }
                p.rect_filled(dr, 5.0 * z, a(if is_wired { col::ACCENT } else { col::NODE }).gamma_multiply(pa));
                p.rect_stroke(dr, 5.0 * z, Stroke::new(1.5 * z, a(if is_wired { col::ACCENT_D } else { col::PORT }).gamma_multiply(pa)), StrokeKind::Inside);
                if side == Side::In && g.wires_into(*id, pid) > 1 {
                    p.text(dotc + Vec2::new(-10.0 * z, -8.0 * z), Align2::RIGHT_CENTER, "Σ", view.f(10.0), a(col::ACCENT));
                }
                let lv = port_levels(meter_in, meter_out, &st.levels, rt, n, side, pid);
                let level = lv.iter().fold(0f32, |m, &v| m.max(v));
                if side == Side::Out && level > 1.0 {
                    st.clips.insert((*id, pid));
                }
                let bw = 48.0 * z;
                let half = r.width() / 2.0;
                let (lx, bx) = if side == Side::In { (r.left() + 13.0 * z, r.left() + half - bw - 6.0 * z) } else { (r.right() - 13.0 * z, r.left() + half + 6.0 * z) };
                let label_w = half - bw - 22.0 * z;
                let gal = p.layout_no_wrap(port.label.clone(), view.f(11.5), ra(col::FG));
                let tx = if side == Side::In { lx } else { lx - gal.size().x.min(label_w) };
                let cr = Rect::from_min_max(Pos2::new(tx, y - 9.0 * z), Pos2::new(tx + label_w, y + 9.0 * z));
                p.with_clip_rect(cr.intersect(rect)).galley(Pos2::new(tx, y - gal.size().y / 2.0), gal, ra(col::FG));
                let clip = side == Side::Out && st.clips.contains(&(*id, pid));
                if meters != MeterMode::Off {
                    let br = Rect::from_min_size(Pos2::new(bx, y - 4.0 * z), Vec2::new(bw, 8.0 * z));
                    bar(&p, br, level, z);
                }
                if clip {
                    let cr = Rect::from_min_size(Pos2::new(bx + bw + 4.0 * z, y - 7.0 * z), Vec2::new(30.0 * z, 14.0 * z));
                    p.rect_filled(cr, 3.0 * z, col::RED);
                    p.text(cr.center(), Align2::CENTER_CENTER, "CLIP", view.f(9.0), Color32::WHITE);
                }
            }
            if hid > 0 {
                let y = r.top() + (TOP + list.len() as f32 * ROW + ROW / 2.0) * z;
                let x = if side == Side::In { r.left() + 13.0 * z } else { r.right() - 13.0 * z };
                p.text(Pos2::new(x, y), if side == Side::In { Align2::LEFT_CENTER } else { Align2::RIGHT_CENTER }, format!("{hid} more ⏷"), view.f(11.5), a(col::ACCENT));
            }
        }
        // Control row.
        if l.ctl {
            let top = r.bottom() - CTLH * z;
            p.line_segment([Pos2::new(r.left(), top), Pos2::new(r.right(), top)], Stroke::new(1.0_f32, a(col::LINE)));
            for (k, (label, b)) in ctl_buttons(n, r, z).iter().enumerate() {
                let on = matches!(n.kind, Kind::Plugin(_)) && k == 0 && n.bypass || matches!(n.kind, Kind::Plugin(_)) && k == 1 && plugins.editor_open(*id);
                p.rect_filled(*b, 6.0 * z, a(if on { mix(col::NODE, col::ACCENT, 0.18) } else { col::NODE }));
                p.rect_stroke(*b, 6.0 * z, Stroke::new(1.0_f32, a(if on { col::ACCENT } else { col::LINE2 })), StrokeKind::Inside);
                p.text(b.center(), Align2::CENTER_CENTER, label, view.f(11.5), a(col::FG));
            }
        }
    }

    // Wire overlays: gain pills, mute / solo, tags.
    for w in &g.wires {
        let Some(c) = fr.curves.get(&w.id) else { continue };
        let (mid, _) = c.at(c.len / 2.0);
        let sel = st.sel == Some(Sel::Wire(w.id));
        let act = sel || st.hover_wire == Some(w.id);
        let show_pill = act
            || w.phase
            || match g.prefs.gain_labels {
                GainLabels::Always => true,
                GainLabels::NonZero => w.gain_db != 0.0,
                GainLabels::Hover => false,
            };
        let dim = related.as_ref().is_some_and(|(_, ws)| !ws.contains(&w.id));
        let alpha = if dim { 0.25 } else { 1.0 };
        let pill = Rect::from_center_size(mid, Vec2::new(58.0, 20.0) * z.max(0.7));
        let (mut mrect, mut srect) = (None, None);
        if show_pill {
            p.rect_filled(pill, 5.0, col::NODE.gamma_multiply(alpha));
            p.rect_stroke(pill, 5.0, Stroke::new(1.0_f32, col::ACCENT.gamma_multiply(alpha)), StrokeKind::Inside);
            let txt = format!("{}{}{}", if w.phase { "Ø " } else { "" }, fmt_db(w.gain_db), if w.custom { "*" } else { "" });
            p.text(pill.center(), Align2::CENTER_CENTER, txt, FontId::monospace(10.5 * z.max(0.7)), col::FG.gamma_multiply(alpha));
        }
        if act {
            let s = 18.0 * z.max(0.7);
            let mr = Rect::from_min_size(Pos2::new(pill.right() + 5.0, mid.y - s / 2.0), Vec2::splat(s));
            let sr = mr.translate(Vec2::new(s + 3.0, 0.0));
            for (r2, t, on, onc) in [(mr, "M", w.muted, col::AMBER), (sr, "S", w.solo, col::APP)] {
                p.rect_filled(r2, 4.0, if on { onc } else { col::NODE });
                p.rect_stroke(r2, 4.0, Stroke::new(1.0_f32, col::LINE2), StrokeKind::Inside);
                p.text(r2.center(), Align2::CENTER_CENTER, t, FontId::monospace(10.5 * z.max(0.7)), if on { Color32::BLACK } else { col::MUTED });
            }
            mrect = Some(mr);
            srect = Some(sr);
        }
        fr.pills.insert(w.id, (if show_pill { pill } else { Rect::NOTHING }, mrect, srect));
        let tag = if feedback.contains(&w.id) {
            Some(("Feedback", col::RED))
        } else if st.dead.contains(&w.id) {
            Some(("No signal", col::RED))
        } else if let Some(m) = g.wire_mute(w) {
            Some((m, col::HELPER))
        } else if w.custom && act {
            Some(("Custom points (grid)", col::MUTED))
        } else {
            None
        };
        if let Some((t, c)) = tag {
            let gal = p.layout_no_wrap(t.to_string(), FontId::monospace(10.5 * z.max(0.7)), c.gamma_multiply(alpha));
            let tr = Rect::from_center_size(mid + Vec2::new(0.0, if show_pill { 22.0 * z.max(0.7) } else { 0.0 }), gal.size() + Vec2::new(14.0, 6.0));
            p.rect_filled(tr, 4.0, col::NODE.gamma_multiply(alpha));
            p.rect_stroke(tr, 4.0, Stroke::new(1.0_f32, c.gamma_multiply(alpha)), StrokeKind::Inside);
            p.galley(tr.center() - gal.size() / 2.0, gal, c.gamma_multiply(alpha));
        }
    }

    // Control points: small dots, full handles on the hovered / selected wire.
    let dragged = if let Some(Drag::Bend { wire, idx, .. }) = &st.drag { Some((*wire, *idx)) } else { None };
    for w in &g.wires {
        if w.points.is_empty() || moving == Some(w.id) {
            continue;
        }
        let act = st.sel == Some(Sel::Wire(w.id)) || st.hover_wire == Some(w.id);
        let dim = related.as_ref().is_some_and(|(_, ws)| !ws.contains(&w.id));
        let alpha = if dim { 0.25 } else { 1.0 };
        for (i, b) in bends(&view, w).into_iter().enumerate() {
            if act || dragged == Some((w.id, i)) {
                let on = dragged == Some((w.id, i)) || st.hover_bend == Some((w.id, i)) || st.sel_bend == Some((w.id, i));
                p.circle_filled(b, BEND_R, if on { col::AMBER } else { col::NODE }.gamma_multiply(alpha));
                p.circle_stroke(b, BEND_R, Stroke::new(1.5_f32, if on { col::AMBER } else { col::ACCENT }.gamma_multiply(alpha)));
            } else {
                p.circle_filled(b, 2.5, col::LINE2.gamma_multiply(alpha));
            }
        }
    }
    fr
}

fn app_plugins_state(p: &crate::plugins::PluginHost, id: Id, n: &Node) -> &'static str {
    if matches!(n.kind, Kind::Plugin(_)) { p.state(id, n.bypass) } else { "" }
}

/// Toggle of a header / control button, a click on a pill, etc. Returns true when handled.
pub fn interact(app: &mut App, rt: &mut Runtime, ui: &mut egui::Ui, rect: Rect, fr: &Frame) {
    let resp = ui.interact(rect, ui.id().with("router-canvas"), Sense::click_and_drag());
    let pos = ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
    let view = fr.view;
    let hit = pos.filter(|p| rect.contains(*p)).map(|p| fr.hit(&rt.router.graph, p, &app.router)).unwrap_or(Hit::None);
    // Pointer shape: what a press would do here.
    if resp.hovered() || app.router.drag.is_some() {
        let icon = match (&app.router.drag, hit) {
            (Some(Drag::Node { .. } | Drag::Pan), _) => Some(egui::CursorIcon::Grabbing),
            (Some(Drag::Wire { .. }), _) => Some(egui::CursorIcon::Crosshair),
            (Some(Drag::Rewire { .. } | Drag::Bend { .. }), _) => Some(egui::CursorIcon::Grabbing),
            (_, Hit::WireEnd(..) | Hit::Bend(..)) => Some(egui::CursorIcon::Grab),
            (_, Hit::Port(..)) => Some(egui::CursorIcon::Crosshair),
            (_, Hit::Head(..) | Hit::Ctl(..) | Hit::Pill(..) | Hit::More(_) | Hit::Clip(..) | Hit::Wire(_)) => Some(egui::CursorIcon::PointingHand),
            (_, Hit::Node(_)) => Some(egui::CursorIcon::Grab),
            _ => None,
        };
        if let Some(i) = icon {
            ui.ctx().set_cursor_icon(i);
        }
    }
    app.router.hover_wire = match hit {
        Hit::Wire(id) | Hit::Pill(id, _) | Hit::WireEnd(id, _) | Hit::Bend(id, _) => Some(id),
        _ => None,
    };
    app.router.hover_bend = if let Hit::Bend(id, i) = hit { Some((id, i)) } else { None };
    // Where a control point added at the pointer goes on a wire.
    let insert_at = |id: Id| pos.and_then(|p| fr.curves.get(&id).map(|c| c.span_at(p))).unwrap_or(0);
    if resp.hovered() {
        // A device that failed to open: the driver's message.
        if let Hit::Node(id) | Hit::Head(id, _) = hit {
            if let Some(e) = rt.router.graph.node(id).and_then(|n| n.slot()).and_then(|s| rt.status[s].error.clone()) {
                resp.clone().on_hover_text_at_pointer(e);
            }
        }
        if let Hit::Port(e, side) = hit {
            if app.router.drag.is_none() {
                if let Some(n) = rt.router.graph.node(e.node) {
                    if let Some(port) = n.port(side, e.port) {
                        let drv = n.slot().and_then(|s| {
                            let ss = &rt.status[s];
                            let names = if side == Side::Out { &ss.input_names } else { &ss.output_names };
                            let v: Vec<&str> = port.ch.iter().filter_map(|&c| names.get(c).map(|s| s.as_str())).filter(|s| !s.is_empty()).collect();
                            (!v.is_empty()).then(|| v.join(" / "))
                        });
                        let tip = format!("{} · {}{}", port.label, if port.is_pair() { "stereo pair" } else { "mono" }, drv.map(|d| format!(" · driver name: {d}")).unwrap_or_default());
                        resp.clone().on_hover_text_at_pointer(tip);
                    }
                }
            }
        }
    }

    // Wheel zoom around the pointer.
    // The raw wheel delta is accumulated into notches (50 points each), so one notch is one
    // step whatever the scroll smoothing; a touchpad scrolls in fractions of a notch.
    if resp.hovered() && app.router.menu.is_none() {
        app.router.wheel_acc += ui.input(|i| i.raw_scroll_delta.y) / 50.0;
        let notches = app.router.wheel_acc.trunc();
        if notches != 0.0 {
            app.router.wheel_acc -= notches;
            if let (Hit::Pill(w, 0), true) = (hit, ui.input(|i| i.modifiers.is_none())) {
                // Wheel on a gain pill: 0.5 dB per notch.
                if let Some(wire) = rt.router.graph.wire(w) {
                    let g = wire.gain_db + 0.5 * notches;
                    rt.router_set_gain(w, g.clamp(-60.0, 12.0));
                }
            } else if let Some(p) = pos {
                let step = rt.router.graph.prefs.zoom_step.clamp(1.01, 1.5);
                crate::router_view::zoom_at(app, p - rect.min, step.powf(notches));
            }
        }
    } else {
        app.router.wheel_acc = 0.0;
    }

    // Drag start.
    if resp.drag_started_by(egui::PointerButton::Primary) {
        app.router.menu = None;
        app.router.gain_pop = None;
        match hit {
            Hit::Port(e, side) => {
                app.router.pulse = None;
                app.router.drag = Some(Drag::Wire { from: e, side, pos: view.w(pos.unwrap_or_default()) });
            }
            Hit::Bend(id, idx) => {
                app.router.sel = Some(Sel::Wire(id));
                app.router.sel_bend = Some((id, idx));
                app.router.drag = Some(Drag::Bend { wire: id, idx, moved: false });
            }
            // Dragging a wire bends it: a new control point under the pointer.
            Hit::Wire(id) => {
                let idx = insert_at(id);
                let wp = view.w(pos.unwrap_or_default());
                rt.router_push_undo();
                if let Some(w) = rt.router.graph.wire_mut(id) {
                    let idx = idx.min(w.points.len());
                    w.points.insert(idx, [wp.x.round(), wp.y.round()]);
                    app.router.sel = Some(Sel::Wire(id));
                    app.router.sel_bend = Some((id, idx));
                    app.router.drag = Some(Drag::Bend { wire: id, idx, moved: true });
                }
                rt.router.schedule_save();
            }
            Hit::Node(id) | Hit::More(id) => {
                let n = rt.router.graph.node(id).unwrap();
                app.router.drag = Some(Drag::Node { id, grab: view.w(pos.unwrap_or_default()) - Pos2::new(n.x, n.y), moved: false });
                app.router.sel = Some(Sel::Node(id));
            }
            Hit::WireEnd(id, end) => {
                app.router.sel = Some(Sel::Wire(id));
                app.router.drag = Some(Drag::Rewire { wire: id, end, pos: view.w(pos.unwrap_or_default()) });
            }
            Hit::None => app.router.drag = Some(Drag::Pan),
            _ => {}
        }
    }
    if resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary) {
        app.router.pan += resp.drag_delta();
        app.router.view_changed = true;
    }
    if resp.dragged_by(egui::PointerButton::Primary) {
        let wp = view.w(pos.unwrap_or_default());
        match &mut app.router.drag {
            Some(Drag::Wire { pos, .. }) | Some(Drag::Rewire { pos, .. }) => *pos = wp,
            Some(Drag::Node { id, grab, moved }) => {
                let id = *id;
                if !*moved {
                    *moved = true;
                    rt.router_push_undo();
                }
                let g = *grab;
                if let Some(n) = rt.router.graph.node_mut(id) {
                    n.x = (wp.x - g.x).round();
                    n.y = (wp.y - g.y).round();
                }
                rt.router.schedule_save();
            }
            Some(Drag::Bend { wire, idx, moved }) => {
                let (wire, idx) = (*wire, *idx);
                if !*moved {
                    *moved = true;
                    rt.router_push_undo();
                }
                if let Some(p) = rt.router.graph.wire_mut(wire).and_then(|w| w.points.get_mut(idx)) {
                    *p = [wp.x.round(), wp.y.round()];
                }
                rt.router.schedule_save();
            }
            Some(Drag::Pan) => {
                app.router.pan += resp.drag_delta();
                app.router.view_changed = true;
            }
            _ => {}
        }
    }
    if resp.drag_stopped_by(egui::PointerButton::Primary) {
        if let Some(Drag::Rewire { wire, end, pos: wpos }) = app.router.drag {
            app.router.drag = None;
            let target = pos.map(|p| fr.hit(&rt.router.graph, p, &app.router)).unwrap_or(Hit::None);
            crate::router_view::finish_rewire(app, rt, wire, end, target, pos.unwrap_or_default(), wpos);
            return;
        }
        if let Some(Drag::Wire { from, side, pos: wpos }) = app.router.drag.take() {
            let target = pos.map(|p| fr.hit(&rt.router.graph, p, &app.router)).unwrap_or(Hit::None);
            let a = fr.port_screen(from, side).map(|p| view.w(p)).unwrap_or(wpos);
            match target {
                Hit::Port(e, s) => {
                    if let Err(e) = crate::router_view::try_connect(app, rt, (from, side), (e, s)) {
                        app.router.flash_error(e, pos.unwrap_or_default(), a, wpos);
                    }
                }
                Hit::Node(id) | Hit::Head(id, _) | Hit::Ctl(id, _) | Hit::More(id) | Hit::Clip(id, _) => {
                    let want = if side == Side::Out { Side::In } else { Side::Out };
                    let ch = rt.router.graph.node(from.node).and_then(|n| n.port(side, from.port)).map(|p| p.ch.len()).unwrap_or(1);
                    match rt.router.graph.pick_port(id, want, ch) {
                        Some(pid) => {
                            if let Some(n) = rt.router.graph.node_mut(id) {
                                n.collapsed = false;
                            }
                            if let Err(e) = crate::router_view::try_connect(app, rt, (from, side), (End { node: id, port: pid }, want)) {
                                app.router.flash_error(e, pos.unwrap_or_default(), a, wpos);
                            }
                        }
                        None => {
                            let name = rt.router.graph.node(id).map(|n| n.name.clone()).unwrap_or_default();
                            app.router.flash_error(format!("{name} has no {}", if want == Side::In { "inputs" } else { "outputs" }), pos.unwrap_or_default(), a, wpos);
                        }
                    }
                }
                _ => {
                    if (wpos - a).length() > 30.0 {
                        app.router.menu = Some(Menu::Quick { from, side, world: wpos, pos: pos.unwrap_or_default() });
                    }
                }
            }
        } else if let Some(Drag::Node { .. } | Drag::Bend { .. } | Drag::Pan) = app.router.drag.take() {
        }
        return;
    }

    // Clicks.
    if resp.clicked() {
        app.router.menu = None;
        app.router.sel_bend = if let Hit::Bend(id, i) = hit { Some((id, i)) } else { None };
        match hit {
            Hit::None => {
                app.router.sel = None;
                app.router.gain_pop = None;
                app.router.renaming = None;
            }
            Hit::Wire(id) | Hit::WireEnd(id, _) | Hit::Bend(id, _) => app.router.sel = Some(Sel::Wire(id)),
            Hit::Node(id) | Hit::Port(End { node: id, .. }, _) => app.router.sel = Some(Sel::Node(id)),
            Hit::More(id) => {
                if let Some(n) = rt.router.graph.node_mut(id) {
                    n.collapsed = !n.collapsed;
                }
                rt.router.schedule_save();
            }
            Hit::Clip(id, pid) => {
                app.router.clips.remove(&(id, pid));
            }
            Hit::Head(id, k) => crate::router_view::head_button(app, rt, id, k),
            Hit::Ctl(id, k) => crate::router_view::ctl_button(app, rt, id, k, pos.unwrap_or_default()),
            Hit::Pill(id, 0) => {
                app.router.sel = Some(Sel::Wire(id));
                rt.router_push_undo();
                app.router.gain_pop = Some((id, pos.unwrap_or_default()));
            }
            Hit::Pill(id, k) => {
                rt.router_push_undo();
                let w = rt.router.graph.wire(id).cloned();
                if let Some(w) = w {
                    if k == 1 {
                        rt.router_set_wire_mute(id, !w.muted);
                    } else {
                        if let Some(x) = rt.router.graph.wire_mut(id) {
                            x.solo = !x.solo;
                        }
                        rt.router_changed();
                    }
                }
            }
        }
    }
    if resp.double_clicked() {
        // Double-click a wire to add a control point, a control point to remove it.
        if let Hit::Wire(id) = hit {
            let idx = insert_at(id);
            let wp = view.w(pos.unwrap_or_default());
            rt.router_push_undo();
            if let Some(w) = rt.router.graph.wire_mut(id) {
                w.points.insert(idx.min(w.points.len()), [wp.x.round(), wp.y.round()]);
            }
            rt.router.schedule_save();
        }
        if let Hit::Bend(id, i) = hit {
            app.router.sel_bend = None;
            rt.router_push_undo();
            if let Some(w) = rt.router.graph.wire_mut(id) {
                if i < w.points.len() {
                    w.points.remove(i);
                }
            }
            rt.router.schedule_save();
        }
        if let Hit::Node(id) = hit {
            let n = rt.router.graph.node(id).cloned();
            if let Some(n) = n {
                if matches!(n.kind, Kind::Plugin(_)) {
                    crate::router_view::open_editor(app, rt, id);
                } else {
                    app.router.renaming = Some((id, n.name.clone()));
                }
            }
        }
    }
    if resp.secondary_clicked() {
        let p = pos.unwrap_or_default();
        app.router.gain_pop = None;
        app.router.menu = match hit {
            Hit::Wire(id) | Hit::Pill(id, _) | Hit::WireEnd(id, _) | Hit::Bend(id, _) => {
                app.router.sel = Some(Sel::Wire(id));
                let bend = if let Hit::Bend(_, i) = hit { Some(i) } else { None };
                Some(Menu::Wire { id, pos: p, world: view.w(p), insert: insert_at(id), bend })
            }
            Hit::Port(e, side) => Some(Menu::Port { e, side, pos: p }),
            Hit::Node(id) | Hit::Head(id, _) | Hit::Ctl(id, _) | Hit::More(id) | Hit::Clip(id, _) => {
                app.router.sel = Some(Sel::Node(id));
                Some(Menu::Node { id, pos: p })
            }
            Hit::None => Some(Menu::Canvas { world: view.w(p), pos: p }),
        };
    }

    // Palette drag over the canvas: highlight the wire under the pointer (splice target).
    if let Some(Drag::Palette { spec, over_wire, .. }) = &mut app.router.drag {
        let splice = matches!(spec, Spec::Helper(_) | Spec::Plugin(_));
        *over_wire = match (splice, hit) {
            (true, Hit::Wire(id) | Hit::Pill(id, _)) => Some(id),
            _ => None,
        };
    }
}

/// Wire conversion note shown while hovering a valid port during a drag.
pub fn conversion_tip(g: &Graph, from: End, side: Side, to: End) -> Option<&'static str> {
    let (f, t) = if side == Side::Out { (from, to) } else { (to, from) };
    match g.conversion(f, t) {
        Conversion::Dup => Some("dup: mono copied to both sides"),
        Conversion::Sum => Some("sum: stereo summed to mono"),
        Conversion::Direct => None,
    }
}

#[allow(dead_code)]
fn _unused(_: &Wire) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_passes_through_control_points_and_finds_spans() {
        let (a, m, d) = (Pos2::new(0.0, 0.0), Pos2::new(200.0, 150.0), Pos2::new(400.0, 0.0));
        let c = Curve::through(a, &[m], d, 1.0);
        assert_eq!((c.pts[0], *c.pts.last().unwrap()), (a, d));
        assert!(c.pts.iter().any(|p| (*p - m).length() < 0.01), "passes through the control point");
        assert_eq!(c.span_at(Pos2::new(90.0, 80.0)), 0);
        assert_eq!(c.span_at(Pos2::new(310.0, 80.0)), 1);
        // Without control points: the plain wire.
        let (p, q) = (Curve::new(a, d, 1.0), Curve::through(a, &[], d, 1.0));
        assert_eq!(p.pts, q.pts);
        assert_eq!(p.span_at(Pos2::new(200.0, 0.0)), 0);
    }
}

fn p_painter(ui: &egui::Ui, rect: Rect) -> egui::Painter {
    ui.painter_at(rect)
}

fn p_dashed(p: &egui::Painter, c: &Curve, color: Color32) {
    p.extend(Shape::dashed_line(&c.pts, Stroke::new(2.5_f32, color), 6.0, 4.0));
}

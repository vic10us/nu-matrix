//! Routing grid window: sources on lines, targets on columns (or swapped),
//! slot bands, channel names and numbers, cross-points with their gain, crosshair, zone selection,
//! mouse-wheel gain, context menus, overview map and the preset list. Every edit is issued as a
//! command in VB-Audio Matrix's language (`Point(...)`, `Zone(...)`, `PresetPatch[n]...`).

use eframe::egui::{self, Align2, Color32, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use nm_core::grid::{FLAG_MUTE, FLAG_PHASE, NO_POINT};
use nm_core::{SLOTS, SlotKind};
use nm_runtime::Runtime;
use nm_runtime::convert::{input_at, output_at};
use nm_script::exec::{input_name, output_name};

use crate::app::{Action, App};
use crate::theme;

#[derive(Default)]
pub struct GridState {
    /// Scroll offset in pixels.
    scroll: Vec2,
    /// Selected zone in view cells (r0, c0, r1, c1), rows/cols as displayed.
    sel: Option<(usize, usize, usize, usize)>,
    drag_from: Option<(usize, usize)>,
    /// Cell under the last right click.
    menu_cell: Option<(usize, usize)>,
    /// Copied points relative to the zone's top-left (view in, view out).
    clipboard: Vec<(isize, isize, f32, u8)>,
    edit: Option<(usize, bool, String)>,
}

const ROW_HDR: f32 = 218.0;
const COL_HDR: f32 = 188.0;
const PRESET_W: f32 = 240.0;
const BAR: f32 = 14.0;

/// One displayed line or column.
#[derive(Clone, Copy)]
struct Axis {
    slot: usize,
    ch: usize,
    global: usize,
}

struct View {
    ins: Vec<Axis>,
    outs: Vec<Axis>,
    swapped: bool,
}

impl View {
    fn rows(&self) -> &[Axis] {
        if self.swapped { &self.outs } else { &self.ins }
    }
    fn cols(&self) -> &[Axis] {
        if self.swapped { &self.ins } else { &self.outs }
    }
    /// (input axis, output axis) of a displayed cell.
    fn io(&self, r: usize, c: usize) -> (Axis, Axis) {
        if self.swapped { (self.ins[c], self.outs[r]) } else { (self.ins[r], self.outs[c]) }
    }
    /// View-order (input index, output index) of a displayed cell.
    fn view_io(&self, r: usize, c: usize) -> (usize, usize) {
        if self.swapped { (c, r) } else { (r, c) }
    }
}

fn point_ref(a: Axis, input: bool) -> String {
    let n = if input { input_name(a.slot) } else { output_name(a.slot) }.unwrap_or_default();
    format!("{n}[{}]", a.ch + 1)
}

fn point_cmd(v: &View, r: usize, c: usize, tail: &str) -> String {
    let (i, o) = v.io(r, c);
    format!("Point({},{}).{tail}", point_ref(i, true), point_ref(o, false))
}

fn zone_cmd(v: &View, (r0, c0, r1, c1): (usize, usize, usize, usize), tail: &str) -> String {
    let (i0, o0) = v.io(r0, c0);
    let (i1, o1) = v.io(r1, c1);
    format!("Zone({},{}:{},{}).{tail}", point_ref(i0, true), point_ref(o0, false), point_ref(i1, true), point_ref(o1, false))
}

fn norm((a, b, c, d): (usize, usize, usize, usize)) -> (usize, usize, usize, usize) {
    (a.min(c), b.min(d), a.max(c), b.max(d))
}

/// Custom channel name, else the driver's channel name.
fn channel_label(rt: &Runtime, a: Axis, input: bool) -> String {
    let custom = if input { rt.grid.input_name(a.slot, a.ch) } else { rt.grid.output_name(a.slot, a.ch) };
    let st = &rt.status[a.slot];
    let names = if input { &st.input_names } else { &st.output_names };
    let name = if custom.is_empty() { names.get(a.ch).cloned().unwrap_or_default() } else { custom.to_string() };
    // Channels routed through helpers / plugins / applications on the Router canvas (routing
    // the grid cannot show) are marked.
    let (ci, co) = rt.router.graph.graph_channels();
    if (input && ci.contains(&a.global)) || (!input && co.contains(&a.global)) { format!("» {name}") } else { name }
}

fn device_label(rt: &Runtime, s: usize) -> String {
    match SLOTS[s].kind {
        SlotKind::VirtualAsio => format!("Virtual ASIO {} I/O", SLOTS[s].channels),
        _ => rt.status[s].device.clone(),
    }
}

pub fn show(app: &mut App, ctx: &egui::Context, rt: &Runtime) {
    let vb = egui::ViewportBuilder::default().with_title("nu-matrix Routing Grid").with_inner_size([1500.0, 900.0]).with_icon(std::sync::Arc::new(crate::brand::window_icon()));
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("routing-grid"), vb, |ctx, _| {
        if ctx.input(|i| i.viewport().close_requested()) {
            app.show.grid = false;
        }
        let t = &rt.grid.topo;
        let view = View {
            ins: rt.activity().active_inputs().filter_map(|g| input_at(t, g).map(|(slot, ch)| Axis { slot, ch, global: g })).collect(),
            outs: rt.activity().active_outputs().filter_map(|g| output_at(t, g).map(|(slot, ch)| Axis { slot, ch, global: g })).collect(),
            swapped: app.cfg.grid_swapped,
        };
        ctx.input_mut(|i| {
            if i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z)) {
                app.pending.push("Undo;".into());
            }
            if i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Y)) {
                app.pending.push("Redo;".into());
            }
        });
        egui::TopBottomPanel::top("grid-menu").show(ctx, |ui| menu_bar(app, ui, rt, &view));
        if app.cfg.show_presets {
            egui::SidePanel::right("presets").exact_width(PRESET_W).frame(egui::Frame::new().fill(Color32::BLACK)).show(ctx, |ui| presets(app, ui, rt));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ctx, |ui| grid(app, ui, rt, &view));
        edit_window(app, ctx, rt);
    });
}

fn menu_bar(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, v: &View) {
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("File", |ui| {
            if ui.button("Open the Router (Node Canvas)\t[Ctrl+5]").clicked() {
                app.show.router = true;
                ui.close();
            }
            ui.separator();
            if ui.button("Load Routing...").clicked() {
                app.actions.push(Action::LoadSettings { grid_only: true });
                ui.close();
            }
            if ui.button("Save Routing...").clicked() {
                app.actions.push(Action::SaveSettings { grid_only: true });
                ui.close();
            }
            if ui.button("Reset Routing...").clicked() {
                app.cmd("Command.ResetGrid;");
                ui.close();
            }
        });
        let jump = |ui: &mut egui::Ui, axis: &[Axis], rows: bool, state: &mut GridState, cs: f32| {
            let mut last = usize::MAX;
            for (k, a) in axis.iter().enumerate() {
                if a.slot != last {
                    last = a.slot;
                    if ui.button(format!("{}  {}", SLOTS[a.slot].uniq, device_label(rt, a.slot))).clicked() {
                        if rows {
                            state.scroll.y = k as f32 * cs;
                        } else {
                            state.scroll.x = k as f32 * cs;
                        }
                        ui.close();
                    }
                }
            }
        };
        let cs = cell_size(app.cfg.grid_size);
        ui.menu_button("Source", |ui| jump(ui, &v.ins, !v.swapped, &mut app.grid, cs));
        ui.menu_button("Target", |ui| jump(ui, &v.outs, v.swapped, &mut app.grid, cs));
        ui.menu_button("Options", |ui| {
            let mut changed = false;
            for (k, name) in ["Mini Grid View", "Standard Grid View", "Big Grid View"].iter().enumerate() {
                changed |= ui.radio_value(&mut app.cfg.grid_size, k as u8, *name).changed();
            }
            ui.separator();
            changed |= ui.radio_value(&mut app.cfg.grid_swapped, false, "Inputs as Rows, Outputs as Columns").changed();
            changed |= ui.radio_value(&mut app.cfg.grid_swapped, true, "Inputs as Columns, Outputs as Rows").changed();
            ui.separator();
            changed |= ui.radio_value(&mut app.cfg.wheel_3db, true, "Mouse Wheel Step: 3 dB").changed();
            changed |= ui.radio_value(&mut app.cfg.wheel_3db, false, "Mouse Wheel Step: 1 dB").changed();
            changed |= ui.checkbox(&mut app.cfg.wheel_reverse, "Reverse Mouse Wheel").changed();
            ui.separator();
            changed |= ui.checkbox(&mut app.cfg.show_presets, "Show the Preset List").changed();
            changed |= ui.checkbox(&mut app.cfg.preset_control_selected_only, "Mouse Control on the Selected Preset Only").changed();
            if changed {
                app.cfg.save();
            }
        });
        ui.add_space(20.0);
        if ui.add_enabled(rt.can_undo(), egui::Button::new("Undo")).clicked() {
            app.cmd("Undo;");
        }
        if ui.add_enabled(rt.can_redo(), egui::Button::new("Redo")).clicked() {
            app.cmd("Redo;");
        }
        ui.label(egui::RichText::new(format!("   {} inputs × {} outputs, {} points routed", v.ins.len(), v.outs.len(), rt.info.points)).color(theme::TEXT_DIM));
    });
}

fn cell_size(k: u8) -> f32 {
    match k {
        0 => 14.0,
        2 => 44.0,
        _ => 30.0,
    }
}

fn band_color(rt: &Runtime, s: usize) -> Color32 {
    match rt.color(s) {
        0 => Color32::from_rgb(0x30, 0x34, 0x38),
        c => theme::slot_color(c),
    }
}

fn grid(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, v: &View) {
    let full = ui.max_rect();
    let cs = cell_size(app.cfg.grid_size);
    let (rows, cols) = (v.rows(), v.cols());
    let area = Rect::from_min_max(full.min + Vec2::new(ROW_HDR, COL_HDR), full.max - Vec2::new(BAR, BAR));
    if rows.is_empty() || cols.is_empty() || area.width() < 10.0 || area.height() < 10.0 {
        ui.painter().text(full.center(), Align2::CENTER_CENTER, "No active inputs / outputs: start the engine with at least one device online.", theme::font(14.0), theme::TEXT_DIM);
        return;
    }
    let content = Vec2::new(cols.len() as f32 * cs, rows.len() as f32 * cs);
    let max_scroll = (content - area.size()).max(Vec2::ZERO);
    let st = &mut app.grid;
    st.scroll = st.scroll.clamp(Vec2::ZERO, max_scroll);
    let p = ui.painter().clone();
    let pg = p.with_clip_rect(area);

    // Visible ranges.
    let c0 = (st.scroll.x / cs).floor() as usize;
    let r0 = (st.scroll.y / cs).floor() as usize;
    let c1 = ((st.scroll.x + area.width()) / cs).ceil() as usize;
    let r1 = ((st.scroll.y + area.height()) / cs).ceil() as usize;
    let (c1, r1) = (c1.min(cols.len()), r1.min(rows.len()));
    let cell = |r: usize, c: usize| Rect::from_min_size(area.min + Vec2::new(c as f32 * cs - st.scroll.x, r as f32 * cs - st.scroll.y), Vec2::splat(cs));

    // Pointer.
    let resp = ui.interact(area, ui.id().with("cells"), Sense::click_and_drag());
    let hover = resp.hover_pos().and_then(|pos| {
        let rel = pos - area.min + st.scroll;
        let (c, r) = ((rel.x / cs) as usize, (rel.y / cs) as usize);
        (r < rows.len() && c < cols.len()).then_some((r, c))
    });

    // Grid lines and selection.
    let line = Stroke::new(1.0_f32, Color32::from_rgb(0x26, 0x2a, 0x2e));
    for c in c0..=c1 {
        let x = area.left() + c as f32 * cs - st.scroll.x;
        pg.line_segment([Pos2::new(x, area.top()), Pos2::new(x, area.bottom())], line);
    }
    for r in r0..=r1 {
        let y = area.top() + r as f32 * cs - st.scroll.y;
        pg.line_segment([Pos2::new(area.left(), y), Pos2::new(area.right(), y)], line);
    }
    if let Some(sel) = st.sel {
        let (a, b, c, d) = norm(sel);
        let r = cell(a, b).union(cell(c, d));
        pg.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0x40, 0x80, 0xc0, 40));
        pg.rect_stroke(r, 0.0, Stroke::new(1.5_f32, Color32::from_rgb(0x60, 0xa0, 0xe0)), StrokeKind::Inside);
    }
    if let Some((hr, hc)) = hover {
        let hl = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
        pg.rect_filled(Rect::from_min_max(Pos2::new(area.left(), cell(hr, 0).top()), Pos2::new(area.right(), cell(hr, 0).bottom())), 0.0, hl);
        pg.rect_filled(Rect::from_min_max(Pos2::new(cell(0, hc).left(), area.top()), Pos2::new(cell(0, hc).right(), area.bottom())), 0.0, hl);
        pg.rect_stroke(cell(hr, hc), 0.0, Stroke::new(2.0_f32, Color32::WHITE), StrokeKind::Inside);
    }

    // Points. Those silenced on the Router canvas (node mute / solo, Mute all) show as muted
    // with an outline: their own mute flag is not set.
    let silenced: std::collections::HashSet<(usize, usize)> = rt.router.mute_mask().into_iter().collect();
    let font = theme::font(if cs < 20.0 { 0.0 } else if cs > 40.0 { 12.0 } else { 10.0 });
    for r in r0..r1 {
        for c in c0..c1 {
            let (i, o) = v.io(r, c);
            let (db, flags) = rt.grid.raw(i.global, o.global);
            if db <= NO_POINT {
                continue;
            }
            let rc = cell(r, c).shrink(cs * 0.1);
            let router_muted = silenced.contains(&(i.global, o.global));
            let muted = flags & FLAG_MUTE != 0 || router_muted;
            let fill = if muted { Color32::from_rgb(0x50, 0x20, 0x20) } else { Color32::from_rgb(0x4a, 0x50, 0x56) };
            pg.rect_filled(rc, 2.0, fill);
            if router_muted {
                pg.rect_stroke(rc, 2.0, Stroke::new(1.0_f32, theme::ACCENT), StrokeKind::Inside);
            }
            if cs >= 20.0 {
                let txt = if db.fract().abs() < 0.05 { format!("{:.0}dB", db) } else { format!("{:.1}", db) };
                pg.text(rc.center(), Align2::CENTER_CENTER, txt, font.clone(), if muted { Color32::from_rgb(0xff, 0x90, 0x90) } else { Color32::WHITE });
                if flags & FLAG_PHASE != 0 {
                    pg.text(rc.right_top() + Vec2::new(-2.0, 1.0), Align2::RIGHT_TOP, "ø", theme::font(9.0), theme::ACCENT);
                }
            }
        }
    }

    // Headers.
    headers(ui, rt, v, area, full, cs, st.scroll, hover, (r0, r1, c0, c1));
    header_menus(app, ui, rt, v, area, full, cs);
    let st = &mut app.grid;
    overview(ui, rt, v, Rect::from_min_size(full.min + Vec2::new(24.0, 18.0), Vec2::new(ROW_HDR - 52.0, COL_HDR - 52.0)), area.size(), content, st, hover);

    // Scroll bars.
    scrollbar(ui, Rect::from_min_max(Pos2::new(area.left(), area.bottom()), Pos2::new(area.right(), area.bottom() + BAR)), &mut st.scroll.x, max_scroll.x, area.width(), content.x, "hbar");
    scrollbar(ui, Rect::from_min_max(Pos2::new(area.right(), area.top()), Pos2::new(area.right() + BAR, area.bottom())), &mut st.scroll.y, max_scroll.y, area.height(), content.y, "vbar");

    // Mouse wheel: gain on a cell; scroll elsewhere (Shift = horizontal).
    let wheel = ui.input(|i| i.raw_scroll_delta);
    let over_headers = ui.rect_contains_pointer(full) && !ui.rect_contains_pointer(area);
    if over_headers && wheel != Vec2::ZERO {
        if ui.input(|i| i.modifiers.shift) {
            st.scroll.x -= wheel.y + wheel.x;
        } else {
            st.scroll.y -= wheel.y;
            st.scroll.x -= wheel.x;
        }
    }
    if let (Some((r, c)), true) = (hover, wheel.y != 0.0 && resp.hovered()) {
        let up = (wheel.y > 0.0) != app.cfg.wheel_reverse;
        let step = if app.cfg.wheel_3db { 3 } else { 1 };
        let (i, o) = v.io(r, c);
        let exists = rt.grid.raw(i.global, o.global).0 > NO_POINT;
        let cmd = if !exists {
            up.then(|| point_cmd(v, r, c, "dBGain = 0;"))
        } else {
            Some(point_cmd(v, r, c, &format!("dBGain {}= {step};", if up { '+' } else { '-' })))
        };
        if let Some(c) = cmd {
            app.pending.push(c);
        }
    }

    // Click / drag / double click.
    if resp.drag_started() {
        st.drag_from = hover;
    }
    if resp.dragged() {
        if let (Some((a, b)), Some((c, d))) = (st.drag_from, hover) {
            st.sel = Some((a, b, c, d));
        }
    }
    if resp.drag_stopped() {
        st.drag_from = None;
    }
    if resp.double_clicked() {
        if let Some((r, c)) = hover {
            let (i, o) = v.io(r, c);
            if rt.grid.raw(i.global, o.global).0 <= NO_POINT {
                app.pending.push(point_cmd(v, r, c, "dBGain = 0;"));
            } else {
                app.pending.push(point_cmd(v, r, c, "Reset;"));
            }
        }
    } else if resp.clicked() {
        st.sel = hover.map(|(r, c)| (r, c, r, c));
    }
    if resp.secondary_clicked() {
        st.menu_cell = hover;
    }
    let menu_cell = app.grid.menu_cell;
    resp.context_menu(|ui| {
        if let Some((r, c)) = menu_cell {
            cell_menu(app, ui, rt, v, r, c);
        }
    });
    if let Some((r, c)) = hover {
        let (i, o) = v.io(r, c);
        let (db, flags) = rt.grid.raw(i.global, o.global);
        let silenced = db > NO_POINT && flags & FLAG_MUTE == 0 && rt.router.mute_mask().contains(&(i.global, o.global));
        let state = if db > NO_POINT {
            format!(
                "{db:.1} dB{}{}{}",
                if flags & FLAG_MUTE != 0 { ", muted" } else { "" },
                if flags & FLAG_PHASE != 0 { ", phase reversed" } else { "" },
                if silenced { ", silenced on the Router canvas (node mute / solo or Mute all)" } else { "" }
            )
        } else {
            "-inf".into()
        };
        resp.on_hover_text_at_pointer(format!("{} → {}\n{state}", point_ref(i, true), point_ref(o, false)));
    }
}

#[allow(clippy::too_many_arguments)]
fn headers(ui: &egui::Ui, rt: &Runtime, v: &View, area: Rect, full: Rect, cs: f32, scroll: Vec2, hover: Option<(usize, usize)>, (r0, r1, c0, c1): (usize, usize, usize, usize)) {
    let p = ui.painter();
    let (rows, cols) = (v.rows(), v.cols());
    let row_is_input = !v.swapped;
    // Column header.
    let ch = p.with_clip_rect(Rect::from_min_max(Pos2::new(area.left(), full.top()), Pos2::new(area.right(), area.top())));
    let mut c = c0;
    while c < c1 {
        let s = cols[c].slot;
        let start = c;
        while c < c1 && cols[c].slot == s {
            c += 1;
        }
        let x0 = area.left() + start as f32 * cs - scroll.x;
        let x1 = area.left() + c as f32 * cs - scroll.x;
        let band = Rect::from_min_max(Pos2::new(x0, full.top() + 4.0), Pos2::new(x1 - 1.0, full.top() + 22.0));
        ch.rect_filled(band, 0.0, band_color(rt, s));
        ch.text(band.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, SLOTS[s].uniq, egui::FontId::proportional(13.0), Color32::WHITE);
    }
    for c in c0..c1 {
        let a = cols[c];
        let x = area.left() + c as f32 * cs - scroll.x;
        let hot = hover.is_some_and(|h| h.1 == c);
        let name_rect = Rect::from_min_max(Pos2::new(x + 1.0, full.top() + 26.0), Pos2::new(x + cs - 1.0, area.top() - 22.0));
        ch.rect_stroke(name_rect, 1.0, Stroke::new(if hot { 2.0_f32 } else { 1.0 }, if hot { Color32::WHITE } else { Color32::from_gray(60) }), StrokeKind::Inside);
        if cs >= 20.0 {
            let ch_name = channel_label(rt, a, !row_is_input);
            let label = if ch_name.is_empty() { device_label(rt, a.slot) } else { format!("{}  {ch_name}", device_label(rt, a.slot)) };
            let clip = ch.with_clip_rect(name_rect.intersect(ch.clip_rect()));
            let g = clip.layout_no_wrap(label, theme::font(11.0), theme::TEXT_DIM);
            clip.add(egui::epaint::TextShape::new(Pos2::new(name_rect.center().x - 7.0, name_rect.bottom() - 4.0), g, theme::TEXT_DIM).with_angle(-std::f32::consts::FRAC_PI_2));
        }
        let num = Rect::from_min_max(Pos2::new(x + 1.0, area.top() - 18.0), Pos2::new(x + cs - 1.0, area.top() - 4.0));
        ch.rect_filled(num, 0.0, if hot { Color32::WHITE } else { band_color(rt, a.slot) });
        if cs >= 14.0 {
            ch.text(num.center(), Align2::CENTER_CENTER, (a.ch + 1).to_string(), theme::font(if cs < 20.0 { 8.0 } else { 10.0 }), if hot { Color32::BLACK } else { Color32::WHITE });
        }
    }
    // Row header.
    let rh = p.with_clip_rect(Rect::from_min_max(Pos2::new(full.left(), area.top()), Pos2::new(area.left(), area.bottom())));
    let mut r = r0;
    while r < r1 {
        let s = rows[r].slot;
        let start = r;
        while r < r1 && rows[r].slot == s {
            r += 1;
        }
        let y0 = area.top() + start as f32 * cs - scroll.y;
        let y1 = area.top() + r as f32 * cs - scroll.y;
        let band = Rect::from_min_max(Pos2::new(full.left() + 4.0, y0), Pos2::new(full.left() + 24.0, y1 - 1.0));
        rh.rect_filled(band, 0.0, band_color(rt, s));
        let g = rh.layout_no_wrap(SLOTS[s].uniq.to_string(), egui::FontId::proportional(13.0), Color32::WHITE);
        let w = g.size().x;
        let bottom = band.bottom().min(area.bottom()) - 4.0;
        if bottom - w > band.top().max(area.top()) - 4.0 || band.height() > w {
            rh.add(egui::epaint::TextShape::new(Pos2::new(band.left() + 2.0, bottom), g, Color32::WHITE).with_angle(-std::f32::consts::FRAC_PI_2));
        }
    }
    for r in r0..r1 {
        let a = rows[r];
        let y = area.top() + r as f32 * cs - scroll.y;
        let hot = hover.is_some_and(|h| h.0 == r);
        let name = Rect::from_min_max(Pos2::new(full.left() + 28.0, y + 1.0), Pos2::new(area.left() - 30.0, y + cs - 1.0));
        rh.rect_stroke(name, 1.0, Stroke::new(if hot { 2.0_f32 } else { 1.0 }, if hot { Color32::WHITE } else { Color32::from_gray(60) }), StrokeKind::Inside);
        if cs >= 20.0 {
            let clip = rh.with_clip_rect(name.intersect(rh.clip_rect()));
            clip.text(name.left_center() + Vec2::new(3.0, 0.0), Align2::LEFT_CENTER, device_label(rt, a.slot), theme::font(11.0), theme::TEXT_DIM);
            clip.text(name.right_center() - Vec2::new(3.0, 0.0), Align2::RIGHT_CENTER, channel_label(rt, a, row_is_input), theme::font(11.0), theme::TEXT);
        }
        let num = Rect::from_min_max(Pos2::new(area.left() - 26.0, y + 1.0), Pos2::new(area.left() - 4.0, y + cs.min(18.0)));
        rh.rect_filled(num, 0.0, if hot { Color32::WHITE } else { band_color(rt, a.slot) });
        if cs >= 14.0 {
            rh.text(num.center(), Align2::CENTER_CENTER, (a.ch + 1).to_string(), theme::font(if cs < 20.0 { 8.0 } else { 10.0 }), if hot { Color32::BLACK } else { Color32::WHITE });
        }
    }
    // Corner labels.
    p.text(Pos2::new(full.left() + 24.0, full.top() + 9.0), Align2::LEFT_CENTER, format!("{} {}", cols.len(), if row_is_input { "Outputs" } else { "Inputs" }), theme::font(11.0), theme::TEXT_DIM);
    theme::vertical_text(ui, Pos2::new(full.left() + 6.0, full.top() + COL_HDR - 36.0), &format!("{} {}", rows.len(), if row_is_input { "Inputs" } else { "Outputs" }), 11.0, theme::TEXT_DIM);
    p.text(Pos2::new(full.left() + ROW_HDR / 2.0, area.top() - 14.0), Align2::CENTER_CENTER, if row_is_input { "Source / Input" } else { "Target / Output" }, theme::font(14.0), theme::TEXT);
    theme::vertical_text(ui, Pos2::new(full.left() + ROW_HDR - 24.0, area.top() - 30.0), if row_is_input { "Target / Output" } else { "Source / Input" }, 13.0, theme::TEXT);
}

/// Right-click menus on the line and column headers: Talk Over / Monitor (per channel) and resets.
fn header_menus(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, v: &View, area: Rect, full: Rect, cs: f32) {
    let scroll = app.grid.scroll;
    let rows_rect = Rect::from_min_max(Pos2::new(full.left(), area.top()), Pos2::new(area.left(), area.bottom()));
    let cols_rect = Rect::from_min_max(Pos2::new(area.left(), full.top()), Pos2::new(area.right(), area.top()));
    for (rect, is_rows) in [(rows_rect, true), (cols_rect, false)] {
        let resp = ui.interact(rect, ui.id().with(("hdr", is_rows)), Sense::click());
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let k = if is_rows { ((p.y - area.top() + scroll.y) / cs) as usize } else { ((p.x - area.left() + scroll.x) / cs) as usize };
                app.grid.menu_cell = Some(if is_rows { (k, usize::MAX) } else { (usize::MAX, k) });
            }
        }
        let axis = if is_rows { v.rows() } else { v.cols() };
        let input = is_rows != v.swapped;
        let menu = app.grid.menu_cell;
        resp.context_menu(|ui| {
            let Some(mc) = menu else { return };
            let k = if is_rows { mc.0 } else { mc.1 };
            let Some(a) = axis.get(k).copied() else { return };
            let n = a.ch + 1;
            ui.label(RichText::new(point_ref(a, input)).color(theme::TEXT_HINT));
            ui.separator();
            let what = if input { "Input" } else { "Output" };
            let talk_sel = rt.talk_target == Some((input, a.global));
            let mon_sel = rt.monitor_target == Some((input, a.global));
            let talk_label = format!("Talk Over {what} {n}{}", if talk_sel { " (on)" } else { "" });
            if ui.add_enabled(rt.talkback_source().is_some(), egui::Button::new(talk_label)).clicked() {
                app.tap_click = Some((true, input, a.global));
                ui.close();
            }
            let mon_label = format!("Monitor {what} {n}{}", if mon_sel { " (on)" } else { "" });
            if ui.add_enabled(rt.monitor_outputs().iter().any(|o| o.is_some()), egui::Button::new(mon_label)).clicked() {
                app.tap_click = Some((false, input, a.global));
                ui.close();
            }
            ui.separator();
            let (nr, nc) = (v.rows().len(), v.cols().len());
            let (this, all) = if is_rows { ("Reset This Row", "Reset All Rows") } else { ("Reset This Column", "Reset All Columns") };
            if ui.button(this).clicked() {
                app.pending.push(if is_rows { zone_cmd(v, (k, 0, k, nc - 1), "Reset;") } else { zone_cmd(v, (0, k, nr - 1, k), "Reset;") });
                ui.close();
            }
            if ui.button(all).clicked() || ui.button("Reset All Inputs and Outputs").clicked() {
                app.pending.push(zone_cmd(v, (0, 0, nr - 1, nc - 1), "Reset;"));
                ui.close();
            }
        });
    }
    // Markers on the talkback / monitor targets.
    let p = ui.painter();
    for (t, label, color) in [(rt.talk_target, "T", theme::ACCENT), (rt.monitor_target, "M", theme::CYAN)] {
        let Some((input, g)) = t else { continue };
        let is_row = input != v.swapped;
        let axis = if is_row { v.rows() } else { v.cols() };
        let Some(k) = axis.iter().position(|a| a.global == g) else { continue };
        let pos = if is_row {
            Pos2::new(area.left() - 30.0, area.top() + k as f32 * cs - scroll.y + cs / 2.0)
        } else {
            Pos2::new(area.left() + k as f32 * cs - scroll.x + cs / 2.0, area.top() - 26.0)
        };
        if (is_row && rows_rect.contains(pos)) || (!is_row && cols_rect.contains(pos)) {
            p.circle_filled(pos, 7.0, color);
            p.text(pos, Align2::CENTER_CENTER, label, theme::font(10.0), Color32::BLACK);
        }
    }
}

/// Overview map: every point as a dot, the visible part as a rectangle; click/drag to scroll.
#[allow(clippy::too_many_arguments)]
fn overview(ui: &mut egui::Ui, rt: &Runtime, v: &View, r: Rect, view_size: Vec2, content: Vec2, st: &mut GridState, hover: Option<(usize, usize)>) {
    let p = ui.painter();
    p.rect_filled(r, 0.0, Color32::BLACK);
    p.rect_stroke(r, 0.0, Stroke::new(1.0_f32, Color32::from_gray(90)), StrokeKind::Inside);
    let (nr, nc) = (v.rows().len() as f32, v.cols().len() as f32);
    let sx = r.width() / nc.max(1.0);
    let sy = r.height() / nr.max(1.0);
    for (i, ia) in v.ins.iter().enumerate() {
        for (o, oa) in v.outs.iter().enumerate() {
            if rt.grid.raw(ia.global, oa.global).0 <= NO_POINT {
                continue;
            }
            let (row, col) = if v.swapped { (o, i) } else { (i, o) };
            p.rect_filled(Rect::from_min_size(r.min + Vec2::new(col as f32 * sx, row as f32 * sy), Vec2::new(sx.max(1.5), sy.max(1.5))), 0.0, theme::CYAN);
        }
    }
    let vis = Rect::from_min_size(r.min + Vec2::new(st.scroll.x / content.x * r.width(), st.scroll.y / content.y * r.height()), Vec2::new((view_size.x / content.x).min(1.0) * r.width(), (view_size.y / content.y).min(1.0) * r.height()));
    p.rect_stroke(vis, 0.0, Stroke::new(1.0_f32, Color32::WHITE), StrokeKind::Inside);
    if let Some((hr, hc)) = hover {
        p.text(r.right_bottom() - Vec2::new(4.0, 4.0), Align2::RIGHT_BOTTOM, format!("x:{} / y:{}", hc + 1, hr + 1), theme::font(10.0), theme::TEXT_DIM);
    }
    let resp = ui.interact(r, ui.id().with("overview"), Sense::click_and_drag());
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() {
            let f = (pos - r.min) / r.size();
            st.scroll = Vec2::new(f.x * content.x - view_size.x / 2.0, f.y * content.y - view_size.y / 2.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scrollbar(ui: &mut egui::Ui, r: Rect, value: &mut f32, max: f32, view: f32, content: f32, id: &str) {
    let p = ui.painter();
    p.rect_filled(r, 0.0, Color32::from_gray(25));
    if max <= 0.0 {
        return;
    }
    let horizontal = r.width() > r.height();
    let len = if horizontal { r.width() } else { r.height() };
    let thumb = (view / content * len).max(20.0);
    let pos = *value / max * (len - thumb);
    let tr = if horizontal { Rect::from_min_size(r.min + Vec2::new(pos, 2.0), Vec2::new(thumb, r.height() - 4.0)) } else { Rect::from_min_size(r.min + Vec2::new(2.0, pos), Vec2::new(r.width() - 4.0, thumb)) };
    let resp = ui.interact(r, ui.id().with(id), Sense::click_and_drag());
    p.rect_filled(tr, 3.0, if resp.dragged() { Color32::from_gray(150) } else { Color32::from_gray(90) });
    if let Some(pp) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() {
            let at = if horizontal { pp.x - r.left() } else { pp.y - r.top() };
            *value = ((at - thumb / 2.0) / (len - thumb) * max).clamp(0.0, max);
        }
    }
}

fn cell_menu(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, v: &View, r: usize, c: usize) {
    let (i, o) = v.io(r, c);
    let (db, flags) = rt.grid.raw(i.global, o.global);
    let exists = db > NO_POINT;
    let zone = app.grid.sel.map(norm).filter(|z| z.0 != z.2 || z.1 != z.3);
    let run = |app: &mut App, ui: &mut egui::Ui, s: String| {
        app.pending.push(s);
        ui.close();
    };
    ui.label(egui::RichText::new(format!("{} → {}", point_ref(i, true), point_ref(o, false))).color(theme::TEXT_HINT));
    ui.separator();
    for g in [6, 3, 0, -3, -6] {
        if ui.button(format!("Set Gain to {}{g} dB", if g > 0 { "+" } else { "" })).clicked() {
            run(app, ui, match zone {
                Some(z) => zone_cmd(v, z, &format!("dBGain = {g};")),
                None => point_cmd(v, r, c, &format!("dBGain = {g};")),
            });
        }
    }
    if ui.add_enabled(exists || zone.is_some(), egui::Button::new("Reset Point (-inf)")).clicked() {
        run(app, ui, point_cmd(v, r, c, "Reset;"));
    }
    if ui.button(format!("Mute{}", if flags & FLAG_MUTE != 0 { " ✔" } else { "" })).clicked() {
        run(app, ui, match zone {
            Some(z) => zone_cmd(v, z, "Mute += 1;"),
            None => point_cmd(v, r, c, &format!("Mute = {};", (flags & FLAG_MUTE == 0) as i32)),
        });
    }
    if ui.button(format!("Reverse Phase{}", if flags & FLAG_PHASE != 0 { " ✔" } else { "" })).clicked() {
        run(app, ui, match zone {
            Some(z) => zone_cmd(v, z, "Phase += 1;"),
            None => point_cmd(v, r, c, &format!("Phase = {};", (flags & FLAG_PHASE == 0) as i32)),
        });
    }
    let step = if app.cfg.wheel_3db { 3 } else { 1 };
    if ui.add_enabled(exists || zone.is_some(), egui::Button::new("Raise by 1 or 3 dB")).clicked() {
        run(app, ui, match zone {
            Some(z) => zone_cmd(v, z, &format!("dBGain += {step};")),
            None => point_cmd(v, r, c, &format!("dBGain += {step};")),
        });
    }
    if ui.add_enabled(exists || zone.is_some(), egui::Button::new("Lower by 1 or 3 dB")).clicked() {
        run(app, ui, match zone {
            Some(z) => zone_cmd(v, z, &format!("dBGain -= {step};")),
            None => point_cmd(v, r, c, &format!("dBGain -= {step};")),
        });
    }
    ui.separator();
    if ui.button("Select Point").clicked() {
        app.grid.sel = Some((r, c, r, c));
        ui.close();
    }
    if ui.add_enabled(app.grid.sel.is_some(), egui::Button::new("Unselect Point")).clicked() {
        app.grid.sel = None;
        ui.close();
    }
    let ncols = v.cols().len();
    let nrows = v.rows().len();
    if ui.button("Reset Row").clicked() {
        run(app, ui, zone_cmd(v, (r, 0, r, ncols - 1), "Reset;"));
    }
    if ui.button("Reset Column").clicked() {
        run(app, ui, zone_cmd(v, (0, c, nrows - 1, c), "Reset;"));
    }
    if ui.add_enabled(zone.is_some(), egui::Button::new("Reset Zone")).clicked() {
        run(app, ui, zone_cmd(v, zone.unwrap(), "Reset;"));
    }
    ui.separator();
    if ui.add_enabled(rt.can_undo(), egui::Button::new("Undo\t[Ctrl+Z]")).clicked() {
        run(app, ui, "Undo;".into());
    }
    if ui.add_enabled(rt.can_redo(), egui::Button::new("Redo\t[Ctrl+Y]")).clicked() {
        run(app, ui, "Redo;".into());
    }
    if ui.button("Copy Zone").clicked() {
        let (a, b, cc, d) = zone.unwrap_or((r, c, r, c));
        let mut clip = Vec::new();
        for rr in a..=cc {
            for col in b..=d {
                let (ii, oo) = v.io(rr, col);
                let (db, f) = rt.grid.raw(ii.global, oo.global);
                if db > NO_POINT {
                    clip.push(((rr - a) as isize, (col - b) as isize, db, f));
                }
            }
        }
        app.grid.clipboard = clip;
        ui.close();
    }
    if ui.add_enabled(!app.grid.clipboard.is_empty(), egui::Button::new(format!("Paste ({} points)", app.grid.clipboard.len()))).clicked() {
        let mut script = String::new();
        for &(dr, dc, db, f) in &app.grid.clipboard {
            let (rr, cc) = (r as isize + dr, c as isize + dc);
            if rr < 0 || cc < 0 || rr as usize >= nrows || cc as usize >= ncols {
                continue;
            }
            let (rr, cc) = (rr as usize, cc as usize);
            script.push_str(&point_cmd(v, rr, cc, &format!("dBGain = {db};")));
            script.push_str(&point_cmd(v, rr, cc, &format!("Mute = {};", (f & FLAG_MUTE != 0) as i32)));
            script.push_str(&point_cmd(v, rr, cc, &format!("Phase = {};", (f & FLAG_PHASE != 0) as i32)));
        }
        run(app, ui, script);
    }
    ui.separator();
    let n = rt.selected_preset + 1;
    if ui.button(format!("Store the Whole Grid in the Selected Preset ({n:02})")).clicked() {
        run(app, ui, zone_cmd(v, (0, 0, nrows - 1, ncols - 1), &format!("StoreInPresetPatch = {n};")));
    }
    if ui.add_enabled(zone.is_some(), egui::Button::new("Store the Zone in the Selected Preset")).clicked() {
        run(app, ui, zone_cmd(v, zone.unwrap(), &format!("StoreInPresetPatch = {n};")));
    }
    if ui.button("Store the Point in the Selected Preset").clicked() {
        run(app, ui, zone_cmd(v, (r, c, r, c), &format!("StoreInPresetPatch = {n};")));
    }
    if ui.add_enabled(zone.is_some(), egui::Button::new("Add the Zone to the Selected Preset")).clicked() {
        run(app, ui, zone_cmd(v, zone.unwrap(), &format!("AddInPresetPatch = {n};")));
    }
    if ui.button("Add the Point to the Selected Preset").clicked() {
        run(app, ui, zone_cmd(v, (r, c, r, c), &format!("AddInPresetPatch = {n};")));
    }
    let _ = v.view_io(r, c);
}

pub fn presets(app: &mut App, ui: &mut egui::Ui, rt: &Runtime) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for n in 0..rt.interp.presets.len() {
            let pr = &rt.interp.presets[n];
            let (resp, painter) = ui.allocate_painter(Vec2::new(PRESET_W - 14.0, 52.0), Sense::click());
            let r = resp.rect;
            let selected = n == rt.selected_preset;
            if selected {
                painter.rect_filled(r, 0.0, Color32::from_rgb(0x29, 0x35, 0x40));
            } else if resp.hovered() {
                painter.rect_filled(r, 0.0, Color32::from_gray(18));
            }
            let title = if pr.is_empty() && pr.name.is_empty() {
                format!("{:02} - Empty Preset", n + 1)
            } else if pr.name.is_empty() {
                format!("{:02} - PATCH", n + 1)
            } else {
                format!("{:02} - {}", n + 1, pr.name)
            };
            painter.text(r.left_top() + Vec2::new(6.0, 6.0), Align2::LEFT_TOP, title, egui::FontId::proportional(14.0), if pr.is_empty() { theme::TEXT_DIM } else { Color32::WHITE });
            if !pr.is_empty() {
                painter.text(r.left_top() + Vec2::new(10.0, 26.0), Align2::LEFT_TOP, format!("{}x Zone(s) / {} Point(s)", pr.zone_count, pr.points.len()), theme::font(11.0), theme::TEXT_HINT);
                if pr.gain != 0.0 {
                    painter.text(r.right_top() + Vec2::new(-6.0, 26.0), Align2::RIGHT_TOP, format!("{:+.1} dB", pr.gain), theme::font(11.0), theme::ACCENT);
                }
            }
            if !pr.comment.is_empty() {
                resp.clone().on_hover_text(pr.comment.clone());
            }
            if resp.clicked() {
                app.pending.push(format!("PresetPatch[{}].Select;", n + 1));
            }
            if resp.double_clicked() && (!app.cfg.preset_control_selected_only || selected) {
                app.pending.push(format!("PresetPatch[{}].Recall;", n + 1));
            }
            resp.context_menu(|ui| preset_menu(app, ui, rt, n));
        }
    });
}

fn preset_menu(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, n: usize) {
    let k = n + 1;
    let pr = &rt.interp.presets[n];
    let has = !pr.is_empty();
    let mut item = |ui: &mut egui::Ui, label: &str, enabled: bool, cmd: String| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            app.pending.push(cmd);
            ui.close();
        }
    };
    ui.label(egui::RichText::new(format!("Preset {k:02}")).color(theme::TEXT_HINT));
    ui.separator();
    item(ui, "Recall Preset", has, format!("PresetPatch[{k}].Recall;"));
    item(ui, "Reset Preset Zone", has, format!("PresetPatch[{k}].ResetZone;"));
    item(ui, "Apply Preset", has, format!("PresetPatch[{k}].Apply;"));
    item(ui, "Unapply Preset", has, format!("PresetPatch[{k}].Unapply;"));
    ui.separator();
    item(ui, "Reset the Master Gain to 0 dB", has, format!("PresetPatch[{k}].Gain = 0;"));
    item(ui, "Set the Master Gain to −inf", has, format!("PresetPatch[{k}].Gain = -100;"));
    item(ui, "Mute Preset", has, format!("PresetPatch[{k}].Mute += 1;"));
    ui.separator();
    if ui.button("Edit Name").clicked() {
        app.grid.edit = Some((n, false, pr.name.clone()));
        ui.close();
    }
    if ui.button("Edit Comment").clicked() {
        app.grid.edit = Some((n, true, pr.comment.clone()));
        ui.close();
    }
    item(ui, "Update Preset", has, format!("PresetPatch[{k}].Update;"));
    item(ui, "Copy Preset", true, format!("PresetPatch[{k}].Copy;"));
    item(ui, "Paste Preset", true, format!("PresetPatch[{k}].Paste;"));
    if ui.button("Load Preset...").clicked() {
        app.actions.push(Action::LoadPreset(n));
        ui.close();
    }
    if ui.add_enabled(has, egui::Button::new("Save Preset As...")).clicked() {
        app.actions.push(Action::SavePresetAs(n));
        ui.close();
    }
    item(ui, "Delete Preset", true, format!("PresetPatch[{k}].Delete;"));
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Gain:");
        let mut g = pr.gain;
        if ui.add(egui::Slider::new(&mut g, -60.0..=12.0).suffix(" dB")).drag_stopped() {
            app.pending.push(format!("PresetPatch[{k}].Gain = {g:.1};"));
        }
    });
}

pub fn edit_window(app: &mut App, ctx: &egui::Context, _rt: &Runtime) {
    let Some((n, comment, text)) = &mut app.grid.edit else { return };
    let mut done = None;
    egui::Window::new(if *comment { "Edit Comment" } else { "Edit Name" }).collapsible(false).show(ctx, |ui| {
        let r = ui.text_edit_singleline(text);
        r.request_focus();
        ui.horizontal(|ui| {
            if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                done = Some(true);
            }
            if ui.button("Cancel").clicked() {
                done = Some(false);
            }
        });
    });
    if let Some(ok) = done {
        if ok {
            let field = if *comment { "Comment" } else { "Name" };
            let cmd = format!("PresetPatch[{}].{field} = \"{}\";", *n + 1, text.replace('"', "'"));
            app.pending.push(cmd);
        }
        app.grid.edit = None;
    }
}

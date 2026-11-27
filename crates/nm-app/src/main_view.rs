//! Main window: the slot panels grouped as in VB-Audio Matrix: ASIO Devices,
//! Windows Devices, VAIO, VBAN Streams, Virtual ASIO. Each panel shows the slot id, its
//! Master/Online state, color, device, sample rate / buffer, channel counts and meters.

use eframe::egui::{self, Align2, Color32, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use nm_core::{SLOTS, SlotKind, Topology};
use nm_runtime::Runtime;

use crate::app::{App, pill};
use crate::theme;

/// Panel rows per section: (slot, relative width).
const SECTIONS: &[(&str, &[&[(&str, f32)]])] = &[
    ("ASIO Devices", &[&[("ASIO32", 462.0), ("ASIO512", 1398.0)], &[("CLOCK", 176.0), ("ASIO128", 782.0), ("ASIO256A", 890.0)], &[("ASIO64A", 482.0), ("ASIO64B", 482.0), ("ASIO256B", 890.0)]]),
    (
        "Windows Devices",
        &[
            &[("WIN1.IN", 1.0), ("WIN2.IN", 1.0), ("WIN3.IN", 1.0), ("WIN4.IN", 1.0), ("WIN5.IN", 1.0), ("WIN6.IN", 1.0), ("WIN7.IN", 1.0), ("WIN8.IN", 1.0)],
            &[("WIN1.OUT", 1.0), ("WIN2.OUT", 1.0), ("WIN3.OUT", 1.0), ("WIN4.OUT", 1.0), ("WIN5.OUT", 1.0), ("WIN6.OUT", 1.0), ("WIN7.OUT", 1.0), ("WIN8.OUT", 1.0)],
            &[("WIN32.IN", 1.0), ("WIN32.OUT", 1.0), ("WIN64.IN", 1.0), ("WIN64.OUT", 1.0)],
        ],
    ),
    ("VAIO", &[&[("VAIO1", 1.0), ("VAIO2", 1.0), ("VAIO3", 1.0), ("VAIO4", 1.0), ("VAIO5", 1.0), ("VAIO6", 1.0), ("VAIO7", 1.0), ("VAIO8", 1.0)]]),
    (
        "VBAN Streams",
        &[&[("VBAN1", 1.0), ("VBAN2", 1.0), ("VBAN3", 1.0), ("VBAN4", 1.0), ("VBAN5", 1.0), ("VBAN6", 1.0), ("VBAN7", 1.0), ("VBAN8", 1.0)], &[("VBAN64", 1.0), ("VBAN128", 1.0)]],
    ),
    ("Virtual ASIO", &[&[("VASIO8", 248.0), ("VASIO128", 716.0), ("VASIO256A", 890.0)], &[("VASIO64A", 482.0), ("VASIO64B", 482.0), ("VASIO256B", 890.0)], &[("VASIO32", 482.0), ("VASIO512", 1378.0)]]),
];

const GAP: f32 = 6.0;
const LABEL_W: f32 = 30.0;

pub fn show(app: &mut App, ui: &mut egui::Ui, rt: &Runtime) {
    let area = ui.max_rect();
    let rows: usize = SECTIONS.iter().map(|s| s.1.len()).sum();
    let row_h = ((area.height() - GAP * (2.0 * SECTIONS.len() as f32 + rows as f32)) / rows as f32).clamp(40.0, 90.0);
    let mut y = area.top();
    for (title, sec_rows) in SECTIONS {
        let h = sec_rows.len() as f32 * (row_h + GAP) + GAP;
        let sec = Rect::from_min_size(Pos2::new(area.left(), y), Vec2::new(area.width(), h));
        ui.painter().rect_filled(sec, 2.0, theme::SECTION);
        let tw = theme::text_width(ui, title, 16.0);
        theme::vertical_text(ui, Pos2::new(sec.left() + 6.0, sec.center().y + tw / 2.0), title, 16.0, theme::TEXT_HINT);
        let mut ry = y + GAP;
        for row in sec_rows.iter() {
            let total: f32 = row.iter().map(|r| r.1).sum();
            let avail = area.width() - LABEL_W - GAP * row.len() as f32;
            let mut x = area.left() + LABEL_W;
            for (uniq, w) in row.iter() {
                let pw = avail * w / total;
                let rect = Rect::from_min_size(Pos2::new(x, ry), Vec2::new(pw, row_h));
                if let Some(s) = Topology::slot_index(uniq) {
                    panel(app, ui, rt, s, rect);
                }
                x += pw + GAP;
            }
            ry += row_h + GAP;
        }
        y += h + GAP;
    }
}

fn hint(rt: &Runtime, s: usize) -> (String, Color32) {
    let st = &rt.status[s];
    let d = &SLOTS[s];
    if let Some(e) = &st.error {
        if !st.running {
            return (e.clone(), theme::ERROR);
        }
    }
    match d.kind {
        SlotKind::Clock => ("Sync by Internal Clock".into(), theme::TEXT_DIM),
        SlotKind::Asio | SlotKind::Windows => match rt.device_name(s) {
            Some(n) => (n.to_string(), theme::TEXT),
            None => ("Ctrl+click here to select a device".into(), theme::TEXT_HINT),
        },
        SlotKind::VirtualAsio => {
            if rt.is_online(s) {
                (nm_ipc_name(s), theme::TEXT)
            } else {
                ("This virtual ASIO device is offline".into(), theme::TEXT_HINT)
            }
        }
        SlotKind::Vban => {
            if st.running {
                (st.device.clone(), theme::TEXT)
            } else if rt.settings.vban.status != 1 {
                ("VBAN is off".into(), theme::TEXT_HINT)
            } else if rt.is_online(s) {
                (st.error.clone().unwrap_or_default(), theme::ERROR)
            } else {
                ("Offline".into(), theme::TEXT_HINT)
            }
        }
        SlotKind::Vaio => {
            if st.running {
                (st.device.clone(), theme::TEXT)
            } else if rt.is_online(s) {
                (st.error.clone().unwrap_or_else(|| "Matrix VAIO is offline".into()), theme::ERROR)
            } else {
                ("Matrix VAIO is offline".into(), theme::TEXT_HINT)
            }
        }
    }
}

fn nm_ipc_name(s: usize) -> String {
    format!("Virtual ASIO {} I/O", SLOTS[s].channels)
}

fn panel(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, s: usize, rect: Rect) {
    let d = &SLOTS[s];
    let st = &rt.status[s];
    let active = st.running;
    let p = ui.painter().clone();
    p.rect_filled(rect, 3.0, if active { theme::PANEL_ACTIVE } else { theme::PANEL });
    let resp = ui.interact(rect, ui.id().with(("panel", s)), Sense::click());

    // Line 1: id, Master / Online, color swatch, driver badge.
    let x0 = rect.left() + 6.0;
    let y1 = rect.top() + 12.0;
    p.text(Pos2::new(x0, y1), Align2::LEFT_CENTER, d.uniq, theme::font(12.0), if active { theme::TEXT } else { theme::TEXT_DIM });
    let bx = x0 + theme::text_width(ui, d.uniq, 12.0).max(52.0) + 8.0;
    let btn = Rect::from_min_size(Pos2::new(bx, y1 - 8.0), Vec2::new(48.0, 16.0));
    let is_device = matches!(d.kind, SlotKind::Clock | SlotKind::Asio | SlotKind::Windows);
    if is_device {
        let r = pill(ui, btn, "Master", rt.is_master(s), theme::MASTER_ON, theme::MASTER_OFF, theme::MASTER_OFF_TEXT);
        if r.clicked() && !rt.is_master(s) {
            app.cmd(format!("Slot({}).Master = 1;", d.uniq));
        }
        r.on_hover_text("Device Master: this device clocks the engine");
    } else {
        let on = rt.is_online(s);
        let r = pill(ui, btn, "Online", on, theme::ONLINE_ON, theme::ONLINE_OFF, theme::ONLINE_OFF_TEXT);
        if r.clicked() {
            if ui.input(|i| i.modifiers.command) {
                app.cmd(format!("Slot({}).Online = {};", d.uniq, !on as i32));
            }
        }
        r.on_hover_text(if on { "Ctrl+click Online to take it offline" } else { "Ctrl+click Online to bring it online" });
    }
    if d.kind != SlotKind::Clock {
        let sw = Rect::from_min_size(Pos2::new(btn.right() + 6.0, btn.top()), Vec2::new(34.0, 16.0));
        let c = rt.color(s);
        p.rect_filled(sw, 2.0, if c == 0 { Color32::from_gray(0x40) } else { theme::slot_color(c) });
        let r = ui.interact(sw, ui.id().with(("swatch", s)), Sense::click());
        egui::Popup::menu(&r).show(|ui| color_menu(app, ui, d.uniq));
        if d.kind == SlotKind::Asio && rt.device_name(s).is_some() {
            let badge = Rect::from_min_size(Pos2::new(sw.right() + 6.0, sw.top()), Vec2::new(34.0, 16.0));
            p.rect_filled(badge, 2.0, theme::ASIO_BADGE);
            p.text(badge.center(), Align2::CENTER_CENTER, "ASIO", theme::font(11.0), Color32::WHITE);
        } else if d.kind == SlotKind::Windows && rt.device_name(s).is_some() {
            let badge = Rect::from_min_size(Pos2::new(sw.right() + 6.0, sw.top()), Vec2::new(34.0, 16.0));
            p.rect_filled(badge, 2.0, Color32::from_rgb(0x1e, 0x4e, 0x7e));
            p.text(badge.center(), Align2::CENTER_CENTER, "WDM", theme::font(11.0), Color32::WHITE);
        }
    }

    // Line 2: device / state.
    let (text, color) = hint(rt, s);
    let line2 = Rect::from_min_size(Pos2::new(x0, rect.top() + 24.0), Vec2::new((rect.width() * 0.45).max(160.0).min(rect.width() - 12.0), 16.0));
    let clip = p.with_clip_rect(line2.intersect(rect));
    clip.text(line2.left_center(), Align2::LEFT_CENTER, &text, theme::font(11.5), color);
    let r2 = ui.interact(line2, ui.id().with(("dev", s)), Sense::click());
    // Errors can be longer than the slot is wide: the whole text is in the tooltip.
    let r2 = match &st.error {
        Some(e) => r2.on_hover_text(e.clone()),
        None => r2,
    };
    if matches!(d.kind, SlotKind::Asio | SlotKind::Windows) && r2.clicked() && ui.input(|i| i.modifiers.command) {
        app.selector = Some(s);
        app.refresh_devices();
    }
    if let Some(e) = &st.error {
        if st.running {
            p.text(Pos2::new(x0, rect.bottom() - 6.0), Align2::LEFT_BOTTOM, e, theme::font(10.5), theme::ERROR);
        }
    }

    // Line 3: sample rate / buffer.
    if active || d.kind == SlotKind::Clock {
        let col = if active { theme::CYAN } else { Color32::from_gray(80) };
        let (sr, fr) = if active { (st.sample_rate, st.frames) } else { (rt.info.sample_rate.max(app.cfg.sample_rate), app.cfg.clock_frames) };
        let y3 = (rect.top() + 46.0).min(rect.bottom() - 20.0);
        if y3 + 18.0 <= rect.bottom() {
            theme::value_box(ui, Rect::from_min_size(Pos2::new(x0, y3), Vec2::new(74.0, 18.0)), &format!("{sr} Hz"), col);
            theme::value_box(ui, Rect::from_min_size(Pos2::new(x0 + 80.0, y3), Vec2::new(64.0, 18.0)), &format!("{fr} smp"), col);
        }
    }

    // Channel counts and meters.
    if active && st.inputs + st.outputs > 0 {
        let mx = (rect.left() + rect.width() * 0.45 + 10.0).max(rect.left() + 186.0);
        if mx + 40.0 < rect.right() {
            let half = (rect.height() - 8.0) / 2.0;
            let t = &rt.grid.topo;
            for (k, (n, label, base, levels)) in [(st.inputs, "in", t.in_base[s], &app.meter_in), (st.outputs, "out", t.out_base[s], &app.meter_out)].into_iter().enumerate() {
                if n == 0 {
                    continue;
                }
                let top = rect.top() + 4.0 + k as f32 * half;
                let cnt = Rect::from_min_size(Pos2::new(mx, top), Vec2::new(26.0, half - 3.0));
                p.rect_stroke(cnt, 2.0, Stroke::new(1.0_f32, Color32::from_gray(120)), StrokeKind::Inside);
                let (a, b) = if k == 0 { (label.to_string(), n.to_string()) } else { (n.to_string(), label.to_string()) };
                p.text(Pos2::new(cnt.center().x, cnt.top() + cnt.height() * 0.3), Align2::CENTER_CENTER, a, theme::font(if k == 0 { 9.0 } else { 11.0 }), theme::TEXT);
                p.text(Pos2::new(cnt.center().x, cnt.top() + cnt.height() * 0.72), Align2::CENTER_CENTER, b, theme::font(if k == 0 { 11.0 } else { 9.0 }), theme::TEXT);
                let mr = Rect::from_min_max(Pos2::new(cnt.right() + 6.0, top + 1.0), Pos2::new(rect.right() - 6.0, top + half - 4.0));
                meters(ui, mr, &levels[base..base + n]);
            }
        }
    }

    resp.context_menu(|ui| slot_menu(app, ui, rt, s));
}

/// One thin bar per channel (wrapping into rows when there are many), like VB-Audio Matrix.
fn meters(ui: &egui::Ui, r: Rect, levels: &[f32]) {
    let n = levels.len();
    if n == 0 || r.width() < 4.0 {
        return;
    }
    let per_row = n.min(((r.width() / 6.0).floor() as usize).max(1));
    let rows = n.div_ceil(per_row);
    let cw = r.width() / per_row as f32;
    let ch = r.height() / rows as f32;
    let p = ui.painter();
    for (k, &lv) in levels.iter().enumerate() {
        let (row, col) = (k / per_row, k % per_row);
        let cell = Rect::from_min_size(Pos2::new(r.left() + col as f32 * cw, r.top() + row as f32 * ch), Vec2::new((cw - 1.0).max(1.0), (ch - 1.0).max(1.0)));
        p.rect_filled(cell, 0.0, theme::METER_OFF);
        let m = theme::meter_pos(lv);
        if m > 0.0 {
            let filled = Rect::from_min_max(Pos2::new(cell.left(), cell.bottom() - cell.height() * m), cell.max);
            let color = if lv >= 1.0 { theme::METER_CLIP } else if m > 0.9 { theme::METER_HOT } else { theme::METER_ON };
            p.rect_filled(filled, 0.0, color);
        }
    }
}

fn color_menu(app: &mut App, ui: &mut egui::Ui, uniq: &str) {
    for (i, name) in theme::COLOR_NAMES.iter().enumerate() {
        let (r, painter) = ui.allocate_painter(Vec2::new(180.0, 18.0), Sense::click());
        painter.rect_filled(Rect::from_min_size(r.rect.min + Vec2::new(2.0, 3.0), Vec2::new(20.0, 12.0)), 2.0, theme::SLOT_COLORS[i]);
        painter.text(r.rect.min + Vec2::new(28.0, 9.0), Align2::LEFT_CENTER, *name, theme::font(12.0), if r.hovered() { theme::ACCENT } else { theme::TEXT });
        if r.clicked() {
            app.cmd(format!("Slot({uniq}).Color = {i};"));
            ui.close();
        }
    }
}

fn slot_menu(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, s: usize) {
    let d = &SLOTS[s];
    ui.label(egui::RichText::new(d.uniq).strong());
    ui.separator();
    match d.kind {
        SlotKind::Asio | SlotKind::Windows => {
            if ui.button(if d.kind == SlotKind::Asio { "Select an ASIO Device..." } else { "Select a Device..." }).clicked() {
                app.selector = Some(s);
                app.refresh_devices();
                ui.close();
            }
            if rt.device_name(s).is_some() {
                if ui.add_enabled(!rt.is_master(s), egui::Button::new("Device Master")).clicked() {
                    app.cmd(format!("Slot({}).Master = 1;", d.uniq));
                    ui.close();
                }
                if ui.button("Remove Device").clicked() {
                    app.cmd(format!("Slot({}).Device = \"\";", d.uniq));
                    ui.close();
                }
                if d.kind == SlotKind::Asio && rt.status[s].running && ui.button("Open ASIO Control Panel...").clicked() {
                    app.actions.push(crate::app::Action::ControlPanel(s));
                    ui.close();
                }
                if d.kind == SlotKind::Asio {
                    let mut ignore = rt.ignores_resync(s);
                    if ui.checkbox(&mut ignore, "Ignore Re-synchronization Requests from the Driver").changed() {
                        app.ignore_resync = Some((s, ignore));
                        ui.close();
                    }
                }
                if ui.button("Reopen the Device").clicked() {
                    app.cmd(format!("Slot({}).Reset = 1;", d.uniq));
                    ui.close();
                }
            }
            if d.kind == SlotKind::Windows && ui.button("Open Windows Sound Settings...").clicked() {
                let _ = std::process::Command::new("control").arg("mmsys.cpl").spawn();
                ui.close();
            }
        }
        SlotKind::Clock => {
            if ui.add_enabled(!rt.is_master(s), egui::Button::new("Device Master")).clicked() {
                app.cmd("Slot(CLOCK).Master = 1;");
                ui.close();
            }
        }
        _ => {
            let on = rt.is_online(s);
            if ui.button(if on { "Set Offline" } else { "Set Online" }).clicked() {
                app.cmd(format!("Slot({}).Online = {};", d.uniq, !on as i32));
                ui.close();
            }
        }
    }
    if d.kind != SlotKind::Clock {
        ui.menu_button("Change Color", |ui| color_menu(app, ui, d.uniq));
    }
    let _ = Modifiers::NONE;
}

/// Device selector window ("Ctrl+click here to select a device").
pub fn device_selector(app: &mut App, ctx: &egui::Context, rt: &Runtime) {
    let Some(s) = app.selector else { return };
    let d = &SLOTS[s];
    let mut open = true;
    let mut chosen: Option<String> = None;
    egui::Window::new(format!("Select a Device for {}", d.uniq)).open(&mut open).collapsible(false).default_width(460.0).show(ctx, |ui| {
        let current = rt.device_name(s).unwrap_or("");
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            if ui.selectable_label(current.is_empty(), "-none-").clicked() {
                chosen = Some(format!("Slot({}).Device = \"\";", d.uniq));
            }
            match d.kind {
                SlotKind::Asio => {
                    ui.label(egui::RichText::new("ASIO drivers").color(theme::TEXT_HINT));
                    for a in &app.asio {
                        if ui.selectable_label(a.name == current, &a.name).clicked() {
                            chosen = Some(format!("Slot({}).Device.ASIO = \"{}\";", d.uniq, a.name));
                        }
                    }
                }
                _ => {
                    let capture = d.has_inputs;
                    ui.label(egui::RichText::new(if capture { "WDM (WASAPI) capture devices" } else { "WDM (WASAPI) playback devices" }).color(theme::TEXT_HINT));
                    for e in app.endpoints.iter().filter(|e| e.capture == capture) {
                        let label = format!("{}   ({} ch, {} Hz)", e.name, e.channels, e.mix_rate);
                        if ui.selectable_label(e.name == current, label).clicked() {
                            chosen = Some(format!("Slot({}).Device.WDM = \"{}\";", d.uniq, e.name));
                        }
                    }
                }
            }
        });
        ui.separator();
        if ui.button("Refresh").clicked() {
            app.refresh_devices();
        }
    });
    if let Some(c) = chosen {
        app.cmd(c);
        app.selector = None;
    } else if !open {
        app.selector = None;
    }
}

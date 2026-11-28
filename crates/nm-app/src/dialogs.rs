//! Secondary windows: System settings (slot configuration list + options), VBAN configuration,
//! M.I.D.I. mapping, Log / CLI and About.

use eframe::egui::{self, Color32, RichText};
use nm_core::{SLOTS, SlotKind};
use nm_persist::settings::{VbanCommandIn, VbanDataIn, VbanStreamIn, VbanStreamOut};
use nm_runtime::{Runtime, Source};

use crate::app::App;
use crate::theme;

#[derive(Default)]
pub struct DialogState {
    pub cli: String,
    pub midi_in: Vec<String>,
    pub midi_out: Vec<String>,
}

pub fn show(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    if app.show.settings {
        if viewport(ctx, "settings", "Settings", [1010.0, 820.0], |ctx| {
            egui::TopBottomPanel::bottom("options").show(ctx, |ui| options(app, ui, rt));
            egui::CentralPanel::default().show(ctx, |ui| settings(app, ui, rt));
        }) {
            app.show.settings = false;
        }
    }
    if app.show.vban {
        if viewport(ctx, "vban", "VBAN Configuration", [1080.0, 900.0], |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| vban(app, ui, rt));
        }) {
            app.show.vban = false;
        }
    }
    if app.show.midi {
        if app.dialogs.midi_in.is_empty() {
            (app.dialogs.midi_in, app.dialogs.midi_out) = midi_devices();
        }
        if viewport(ctx, "midi", "MIDI Mapping", [910.0, 760.0], |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| midi(app, ui, rt));
        }) {
            app.show.midi = false;
        }
    }
    if app.show.log {
        if viewport(ctx, "log", "Log / CLI", [1000.0, 600.0], |ctx| {
            egui::TopBottomPanel::bottom("cli").min_height(80.0).show(ctx, |ui| cli(app, ui, rt));
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::both().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                    for l in &rt.log.lines {
                        ui.label(RichText::new(l).monospace().size(12.0));
                    }
                });
            });
        }) {
            app.show.log = false;
        }
    }
    if app.show.about {
        let mut open = true;
        egui::Window::new("About nu-matrix").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.heading(RichText::new("nu-matrix").color(theme::ACCENT));
            ui.label(concat!("Version ", env!("CARGO_PKG_VERSION"), " (64 bits)"));
            ui.label("Real-time audio routing matrix: ASIO and WDM devices, virtual ASIO devices, VBAN remote control.");
            ui.label("An independent implementation, compatible with VB-Audio Matrix settings, preset and command formats.");
            ui.label("Not affiliated with VB-Audio Software.");
            ui.separator();
            ui.label(format!("Settings folder: {}", rt.dir.display()));
        });
        app.show.about &= open;
    }
}

/// Keeps a secondary window alive with a message while the runtime is busy (a window that is
/// not drawn in a frame is closed by egui). Returns true when the user closed it.
pub fn placeholder(ctx: &egui::Context, id: &str, title: &str, size: [f32; 2], text: &str) -> bool {
    viewport(ctx, id, title, size, |ctx| {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ctx, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(text).size(18.0).color(theme::TEXT_DIM));
            });
        });
    })
}

/// Shows a secondary window; returns true when the user closed it.
fn viewport(ctx: &egui::Context, id: &str, title: &str, size: [f32; 2], mut body: impl FnMut(&egui::Context)) -> bool {
    let vb = egui::ViewportBuilder::default().with_title(title).with_inner_size(size);
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(id), vb, |ctx, _| {
        body(ctx);
        ctx.input(|i| i.viewport().close_requested())
    })
}

// ---------------------------------------------------------------------- System settings

fn settings(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    ui.horizontal(|ui| {
        ui.heading("Slots:");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(concat!("nu-matrix Version: ", env!("CARGO_PKG_VERSION"), " (64 bits)")).color(theme::TEXT_HINT));
        });
    });
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("slots").striped(true).num_columns(10).spacing([14.0, 4.0]).show(ui, |ui| {
            for h in ["Slot Name", "Master", "Color", "nb In", "nb Out", "Samplerate", "Buffer", "Res", "Delay", "Status"] {
                ui.label(RichText::new(h).color(theme::TEXT_DIM));
            }
            ui.end_row();
            for s in 0..SLOTS.len() {
                let d = &SLOTS[s];
                let st = rt.status[s].clone();
                ui.vertical(|ui| {
                    ui.label(RichText::new(d.uniq).color(if st.running { Color32::WHITE } else { theme::TEXT_HINT }).strong());
                    let dev = match d.kind {
                        SlotKind::Clock => "Sync by Internal Clock".to_string(),
                        SlotKind::Asio | SlotKind::Windows => rt.device_name(s).unwrap_or("-none-").to_string(),
                        _ => if rt.is_online(s) { st.device.clone() } else { "-none-".into() },
                    };
                    ui.label(RichText::new(dev).size(11.0).color(theme::TEXT_DIM));
                });
                if matches!(d.kind, SlotKind::Clock | SlotKind::Asio | SlotKind::Windows) {
                    let m = rt.is_master(s);
                    if ui.add(egui::Button::new(RichText::new("Master").color(if m { Color32::BLACK } else { theme::MASTER_OFF_TEXT })).fill(if m { theme::MASTER_ON } else { theme::MASTER_OFF })).clicked() && !m {
                        app.cmd(format!("Slot({}).Master = 1;", d.uniq));
                    }
                } else {
                    let on = rt.is_online(s);
                    if ui.add(egui::Button::new(RichText::new("Online").color(if on { Color32::BLACK } else { theme::ONLINE_OFF_TEXT })).fill(if on { theme::ONLINE_ON } else { theme::ONLINE_OFF })).clicked() {
                        app.cmd(format!("Slot({}).Online = {};", d.uniq, !on as i32));
                    }
                }
                let (r, _) = ui.allocate_exact_size(egui::vec2(34.0, 16.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 2.0, theme::slot_color(rt.color(s)));
                let show = |v: usize| if st.running { v.to_string() } else { String::new() };
                ui.label(show(st.inputs));
                ui.label(show(st.outputs));
                ui.label(RichText::new(if st.running { format!("{} Hz", st.sample_rate) } else { String::new() }).color(theme::CYAN));
                ui.label(RichText::new(if st.running { format!("{} smp", st.frames) } else { String::new() }).color(theme::CYAN));
                ui.label(if st.running && st.bits > 0 { format!("{}b", st.bits) } else { String::new() });
                match rt.delay(s) {
                    Some((on, ms)) if d.has_outputs => {
                        let label = if on { format!("Delay
{ms:.1} ms") } else { "Delay
OFF".to_string() };
                        let r = ui.add(egui::Button::new(RichText::new(label).size(10.5).color(if on { theme::ACCENT } else { theme::TEXT_DIM })));
                        egui::Popup::menu(&r).show(|ui| {
                            let (mut on2, mut ms2) = (on, ms);
                            ui.checkbox(&mut on2, "Output delay on");
                            ui.add(egui::Slider::new(&mut ms2, 0.0..=app.cfg.max_out_delay_ms as f32).suffix(" ms"));
                            ui.label(RichText::new("Applies when the audio engine restarts.").color(theme::TEXT_DIM).size(11.0));
                            if (on2, ms2) != (on, ms) {
                                rt.set_delay(s, on2, ms2);
                            }
                        });
                    }
                    _ => {
                        ui.label("");
                    }
                }
                match (&st.error, st.running) {
                    (Some(e), false) => ui.label(RichText::new(e).color(theme::ERROR)),
                    (Some(e), true) => ui.label(RichText::new(format!("Running ({e})")).color(theme::ACCENT)),
                    (None, true) => ui.label(RichText::new(if st.master { "Running (Master)" } else { "Running" }).strong()),
                    (None, false) => ui.label(RichText::new("OFF").color(theme::TEXT_HINT)),
                };
                ui.end_row();
            }
        });
    });
}

fn options(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    let mut restart = false;
    ui.heading("Options");
    egui::Grid::new("options").num_columns(4).spacing([16.0, 6.0]).show(ui, |ui| {
        let od = &mut rt.settings.option_dev;
        let num = |ui: &mut egui::Ui, label: &str, v: &mut i32, hint: &str| {
            ui.label(label);
            let r = ui.add(egui::DragValue::new(v).range(0..=8192).speed(16.0));
            ui.label(RichText::new(hint).color(theme::TEXT_DIM));
            r.changed()
        };
        let mut changed = num(ui, "MME buffer:", &mut od.mme, "(default: 1024)");
        ui.end_row();
        changed |= num(ui, "WDM buffer:", &mut od.wdm, "(default: 512)");
        ui.end_row();
        changed |= num(ui, "KS buffer:", &mut od.ks, "(default: 512)");
        ui.end_row();
        changed |= num(ui, "ASIO buffer:", &mut od.asio, "(0 = the driver\'s size)");
        ui.end_row();
        if changed {
            rt.dirty = true;
        }
        ui.label("Internal clock buffer:");
        let mut f = app.cfg.clock_frames as i32;
        if ui.add(egui::DragValue::new(&mut f).range(64..=2048).speed(16.0)).changed() {
            app.cfg.clock_frames = f as usize;
        }
        ui.label(RichText::new("(default: 512)").color(theme::TEXT_DIM));
        ui.end_row();
        ui.label("Preferred sample rate:");
        egui::ComboBox::from_id_salt("sr").selected_text(format!("{} Hz", app.cfg.sample_rate)).show_ui(ui, |ui| {
            for sr in [32_000, 44_100, 48_000, 88_200, 96_000] {
                ui.selectable_value(&mut app.cfg.sample_rate, sr, format!("{sr} Hz"));
            }
        });
        ui.end_row();
        ui.label("Virtual ASIO sample format:");
        ui.horizontal(|ui| {
            ui.radio_value(&mut app.cfg.vasio_int32, false, "Float32LSB");
            ui.radio_value(&mut app.cfg.vasio_int32, true, "Int32LSB");
        });
        ui.end_row();
        ui.label("WDM inputs in exclusive mode:");
        ui.checkbox(&mut app.cfg.wdm_exclusive_in, "");
        ui.end_row();
        ui.label("WDM outputs in exclusive mode:");
        ui.checkbox(&mut app.cfg.wdm_exclusive_out, "");
        ui.end_row();
        ui.label("Maximum output delay:");
        let mut md = app.cfg.max_out_delay_ms as i32;
        if ui.add(egui::DragValue::new(&mut md).range(500..=5000).speed(10.0).suffix(" ms")).changed() {
            app.cfg.max_out_delay_ms = md as u32;
        }
        ui.label(RichText::new("(500 .. 5000 ms)").color(theme::TEXT_DIM));
        ui.end_row();
        ui.label("MCP server (AI assistants):");
        ui.horizontal(|ui| {
            let tip = "Lets AI assistants (Claude and other MCP clients on this computer) read and change the routing. Only local connections are accepted.";
            let mut changed = ui.checkbox(&mut app.cfg.mcp_server, "On, port").on_hover_text(tip).changed();
            let mut port = app.cfg.mcp_port as i32;
            if ui.add(egui::DragValue::new(&mut port).range(1024..=65535)).changed() {
                app.cfg.mcp_port = port as u16;
                changed = true;
            }
            if changed {
                app.cfg.save();
            }
        });
        ui.horizontal(|ui| match (&app.mcp, &app.mcp_error) {
            (Some(m), _) => {
                let url = m.url();
                ui.label(RichText::new(&url).color(theme::TEXT_DIM));
                if ui.small_button("Copy").on_hover_text("Copy the command that adds this server to Claude Code").clicked() {
                    ui.ctx().copy_text(format!("claude mcp add --transport http nu-matrix {url}"));
                }
            }
            (None, Some((_, e))) => {
                ui.label(RichText::new(e).color(theme::ERROR));
            }
            _ => {
                ui.label(RichText::new("(off)").color(theme::TEXT_DIM));
            }
        });
        ui.end_row();
        ui.label("Talkback input slot:");
        let ins: Vec<String> = (0..SLOTS.len()).filter_map(nm_script::exec::input_name).collect();
        let outs: Vec<String> = (0..SLOTS.len()).filter_map(nm_script::exec::output_name).collect();
        let mut tb_changed = false;
        ui.horizontal(|ui| {
            let (n, c) = &mut rt.settings.talkback;
            let shown = if n.is_empty() { "-none-".to_string() } else { n.clone() };
            egui::ComboBox::from_id_salt("tb").selected_text(shown).show_ui(ui, |ui| {
                tb_changed |= ui.selectable_value(n, String::new(), "-none-").changed();
                for x in &ins {
                    tb_changed |= ui.selectable_value(n, x.clone(), x).changed();
                }
            });
            ui.label("Channel:");
            let mut ch = *c + 1;
            if ui.add(egui::DragValue::new(&mut ch).range(1..=512)).changed() {
                *c = ch - 1;
                tb_changed = true;
            }
        });
        ui.label("");
        ui.end_row();
        ui.label("Monitor output slot:");
        ui.horizontal(|ui| {
            let (n, a, b) = &mut rt.settings.monitor;
            let shown = if n.is_empty() { "-none-".to_string() } else { n.clone() };
            egui::ComboBox::from_id_salt("mon").selected_text(shown).show_ui(ui, |ui| {
                tb_changed |= ui.selectable_value(n, String::new(), "-none-").changed();
                for x in &outs {
                    tb_changed |= ui.selectable_value(n, x.clone(), x).changed();
                }
            });
            ui.label("Channels:");
            for c in [a, b] {
                let mut ch = *c + 1;
                if ui.add(egui::DragValue::new(&mut ch).range(1..=512)).changed() {
                    *c = ch - 1;
                    tb_changed = true;
                }
            }
        });
        ui.label("");
        ui.end_row();
        if tb_changed {
            rt.dirty = true;
            rt.push_talk_monitor();
        }
        ui.label("Preset patch subfolder:");
        if ui.text_edit_singleline(&mut rt.settings.preset_folder).lost_focus() {
            rt.dirty = true;
        }
        ui.end_row();
    });
    ui.horizontal(|ui| {
        let opts_changed = rt.opts.sample_rate != app.cfg.sample_rate || rt.opts.clock_frames != app.cfg.clock_frames || rt.opts.exclusive != (app.cfg.wdm_exclusive_in, app.cfg.wdm_exclusive_out);
        if ui.button(RichText::new("Apply and Restart Audio Engine").strong()).clicked() {
            restart = true;
        }
        if opts_changed {
            ui.label(RichText::new("Changes take effect when the audio engine restarts.").color(theme::ACCENT));
        }
    });
    if restart {
        rt.opts.sample_rate = app.cfg.sample_rate;
        rt.opts.clock_frames = app.cfg.clock_frames;
        rt.opts.exclusive = (app.cfg.wdm_exclusive_in, app.cfg.wdm_exclusive_out);
        rt.opts.max_out_delay_ms = app.cfg.max_out_delay_ms;
        rt.opts.vasio_int32 = app.cfg.vasio_int32;
        app.cfg.save();
        rt.dirty = true;
        rt.restart();
    }
}

// ---------------------------------------------------------------------- VBAN

fn local_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "-".into())
}

fn vban(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    let v = &mut rt.settings.vban;
    let mut changed = false;
    ui.horizontal(|ui| {
        let on = v.status == 1;
        if ui.add(egui::Button::new(RichText::new(if on { "VBAN\nis ON" } else { "VBAN\nis OFF" }).size(15.0).color(if on { Color32::BLACK } else { Color32::WHITE })).fill(if on { theme::ONLINE_ON } else { theme::SECTION }).min_size(egui::vec2(90.0, 46.0))).clicked() {
            v.status = !on as i32;
            changed = true;
        }
        ui.add_space(20.0);
        ui.label(RichText::new("VBAN").size(34.0).color(theme::TEXT_DIM));
        ui.add_space(20.0);
        ui.label(format!("IP Address: {}", local_ip()));
        ui.add_space(20.0);
        ui.label("UserName:");
        changed |= ui.text_edit_singleline(&mut v.username).changed();
    });
    match (&app.remote, &app.remote_error) {
        (Some(r), _) => ui.label(RichText::new(format!("Command input active: UDP {}, stream \"{}\"", r.port, r.stream)).color(theme::CYAN)),
        (None, Some(e)) => ui.label(RichText::new(format!("Command input error: {e}")).color(theme::ERROR)),
        _ => ui.label(RichText::new("Command input inactive").color(theme::TEXT_DIM)),
    };
    ui.separator();
    ui.heading("Incoming Streams:");
    if v.streams_in.is_empty() {
        v.streams_in = (1..=10).map(|i| VbanStreamIn { index: i, status: 0, name: format!("Stream{i}"), ip: String::new(), port: 6980, nq: 0 }).collect();
    }
    if v.data_in.is_empty() {
        v.data_in.push(VbanDataIn { index: 1, status: 0, name: "MIDI1".into(), ip: String::new(), port: 6980 });
    }
    if v.command_in.is_empty() {
        v.command_in.push(VbanCommandIn { index: 1, status: 0, name: "Command1".into(), mouse: 0, ip: String::new(), port: 6980 });
    }
    let stats: Vec<(String, u64, u64)> = rt.vban_in.lock().unwrap().iter().map(|i| (i.name.clone(), i.packets.load(std::sync::atomic::Ordering::Relaxed), i.rejected.load(std::sync::atomic::Ordering::Relaxed))).collect();
    let v = &mut rt.settings.vban;
    egui::Grid::new("vin").num_columns(6).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
        for h in ["On", "Stream Name:", "IP Address From:", "Port:", "Net Quality:", "Destination:"] {
            ui.label(RichText::new(h).color(theme::TEXT_DIM));
        }
        ui.end_row();
        for s in &mut v.streams_in {
            changed |= toggle(ui, &mut s.status);
            changed |= ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(140.0)).changed();
            changed |= ui.add(egui::TextEdit::singleline(&mut s.ip).desired_width(140.0)).changed();
            changed |= ui.add(egui::DragValue::new(&mut s.port).range(1..=65535)).changed();
            egui::ComboBox::from_id_salt(("nq", s.index)).selected_text(NQ[(s.nq.clamp(0, 4)) as usize]).show_ui(ui, |ui| {
                for (k, n) in NQ.iter().enumerate() {
                    changed |= ui.selectable_value(&mut s.nq, k as i32, *n).changed();
                }
            });
            match stats.iter().find(|x| x.0 == s.name) {
                Some((_, p, e)) if s.status == 1 => ui.label(RichText::new(format!("Receiving ({p} packets{})", if *e > 0 { format!(", {e} at another sample rate") } else { String::new() })).color(if *e > 0 { theme::ERROR } else { theme::CYAN })),
                _ => ui.label(RichText::new("Matrix").color(theme::TEXT_DIM)),
            };
            ui.end_row();
        }
        for s in &mut v.data_in {
            changed |= toggle(ui, &mut s.status);
            changed |= ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(140.0)).changed();
            changed |= ui.add(egui::TextEdit::singleline(&mut s.ip).desired_width(140.0)).changed();
            changed |= ui.add(egui::DragValue::new(&mut s.port).range(1..=65535)).changed();
            ui.label("Serial");
            ui.label(RichText::new("MidiMap").color(if s.status == 1 { theme::CYAN } else { theme::TEXT_DIM }));
            ui.end_row();
        }
        for s in &mut v.command_in {
            changed |= toggle(ui, &mut s.status);
            changed |= ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(140.0)).changed();
            changed |= ui.add(egui::TextEdit::singleline(&mut s.ip).desired_width(140.0)).changed();
            changed |= ui.add(egui::DragValue::new(&mut s.port).range(1..=65535)).changed();
            ui.label("ASCII");
            ui.label(RichText::new("Remoting").color(theme::CYAN));
            ui.end_row();
        }
    });
    ui.separator();
    ui.heading("Outgoing Streams:");
    if v.streams_out.is_empty() {
        v.streams_out = (1..=10).map(|i| VbanStreamOut { index: i, status: 0, name: format!("Stream{i}"), ip: String::new(), port: 6980, sample_rate: 48_000, channels: 2, nq: 0, format: 1 }).collect();
    }
    egui::Grid::new("vout").num_columns(8).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
        for h in ["On", "Stream Name:", "IP Address To:", "Port:", "SampleRate:", "Ch:", "Format:", "Net Quality:"] {
            ui.label(RichText::new(h).color(theme::TEXT_DIM));
        }
        ui.end_row();
        for s in &mut v.streams_out {
            changed |= toggle(ui, &mut s.status);
            changed |= ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(140.0)).changed();
            changed |= ui.add(egui::TextEdit::singleline(&mut s.ip).desired_width(140.0)).changed();
            changed |= ui.add(egui::DragValue::new(&mut s.port).range(1..=65535)).changed();
            changed |= ui.add(egui::DragValue::new(&mut s.sample_rate).range(8000..=192_000)).changed();
            changed |= ui.add(egui::DragValue::new(&mut s.channels).range(1..=256)).changed();
            egui::ComboBox::from_id_salt(("fmt", s.index)).selected_text(FORMATS[s.format.clamp(0, 5) as usize]).show_ui(ui, |ui| {
                for (k, n) in FORMATS.iter().enumerate() {
                    changed |= ui.selectable_value(&mut s.format, k as i32, *n).changed();
                }
            });
            egui::ComboBox::from_id_salt(("onq", s.index)).selected_text(NQ[(s.nq.clamp(0, 4)) as usize]).show_ui(ui, |ui| {
                for (k, n) in NQ.iter().enumerate() {
                    changed |= ui.selectable_value(&mut s.nq, k as i32, *n).changed();
                }
            });
            ui.end_row();
        }
    });
    ui.separator();
    ui.label(RichText::new("Stream n feeds and is fed by slot VBANn (n = 1–8), VBAN64 (9) and VBAN128 (10). Streams run at the engine sample rate. Changes take effect when the audio engine restarts.").color(theme::TEXT_DIM).size(11.0));
    if ui.button("Restart Audio Engine").clicked() {
        app.cmd("Command.Restart;");
    }
    if changed {
        rt.dirty = true;
        rt.revision += 1;
    }
}

const NQ: [&str; 5] = ["Optimal", "Fast", "Medium", "Slow", "Very Slow"];
const FORMATS: [&str; 6] = ["PCM 8 bits", "PCM 16 bits", "PCM 24 bits", "PCM 32 bits", "Float 32 bits", "Float 64 bits"];

fn toggle(ui: &mut egui::Ui, v: &mut i32) -> bool {
    let on = *v == 1;
    let r = ui.add(egui::Button::new(RichText::new("On").color(if on { Color32::BLACK } else { theme::TEXT_DIM })).fill(if on { theme::ONLINE_ON } else { theme::SECTION }));
    if r.clicked() {
        *v = !on as i32;
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------- MIDI

#[cfg(windows)]
fn midi_devices() -> (Vec<String>, Vec<String>) {
    (nm_runtime::midi::input_names(), nm_runtime::midi::output_names())
}

#[cfg(not(windows))]
fn midi_devices() -> (Vec<String>, Vec<String>) {
    (Vec::new(), Vec::new())
}

fn midi(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    let mut changed = false;
    egui::Grid::new("mididev").num_columns(4).spacing([16.0, 6.0]).show(ui, |ui| {
        let pick = |ui: &mut egui::Ui, id: &str, value: &mut String, list: &[String]| {
            let mut c = false;
            egui::ComboBox::from_id_salt(id).width(240.0).selected_text(if value.is_empty() || value == "-" { "Not Selected".to_string() } else { value.clone() }).show_ui(ui, |ui| {
                c |= ui.selectable_value(value, "-".to_string(), "Not Selected").changed();
                for d in list {
                    c |= ui.selectable_value(value, d.clone(), d).changed();
                }
            });
            c
        };
        ui.label(RichText::new("MIDI input device:").color(theme::TEXT_DIM));
        changed |= pick(ui, "min", &mut rt.settings.midi_in[0], &app.dialogs.midi_in);
        ui.label(RichText::new("MIDI map name:").color(theme::TEXT_DIM));
        changed |= ui.text_edit_singleline(&mut rt.settings.midi_map.name).changed();
        ui.end_row();
        ui.label(RichText::new("MIDI output device (feedback):").color(theme::TEXT_DIM));
        changed |= pick(ui, "mout", &mut rt.settings.midi_out, &app.dialogs.midi_out);
        ui.label(RichText::new("Additional MIDI input device:").color(theme::TEXT_DIM));
        changed |= pick(ui, "min2", &mut rt.settings.midi_in[1], &app.dialogs.midi_in);
        ui.end_row();
    });
    ui.horizontal(|ui| {
        if ui.button("Reset Map").clicked() {
            for it in &mut rt.settings.midi_map.items {
                it.bytes = [0; 6];
            }
            changed = true;
        }
        if ui.button("Send Feedback Now").clicked() {
            (app.dialogs.midi_in, app.dialogs.midi_out) = midi_devices();
        }
        match &app.midi {
            Some(m) if !m.errors.is_empty() => ui.label(RichText::new(m.errors.join("; ")).color(theme::ERROR)),
            Some(_) => ui.label(RichText::new("MIDI active").color(theme::CYAN)),
            None => ui.label(RichText::new("No MIDI device selected").color(theme::TEXT_DIM)),
        };
    });
    ui.label(RichText::new("Learn: click Learn, then move a control. F: send feedback. Right-click an item for Push-to-Talk, Omni (any channel), Disable and Clear.").color(theme::TEXT_DIM).size(11.0));
    ui.separator();
    let learning = rt.midi_learn;
    let mut learn = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("midimap").num_columns(5).striped(true).spacing([12.0, 3.0]).show(ui, |ui| {
            for (k, it) in rt.settings.midi_map.items.iter_mut().enumerate() {
                let r = ui.label(RichText::new(midi_label(&it.id)).color(if it.disabled != 0 { Color32::from_gray(80) } else { theme::TEXT_DIM }));
                let msg = if it.bytes[0] < 0x80 {
                    String::new()
                } else {
                    format!("{}{}{}", midi_describe(it.bytes), if it.ptt != 0 { "  PTT" } else { "" }, if it.omni != 0 { "  Omni" } else { "" })
                };
                ui.add_sized([230.0, 18.0], egui::Label::new(RichText::new(if learning == Some(k) { "Move a control…".to_string() } else { msg }).monospace().background_color(Color32::BLACK)));
                if ui.add(egui::Button::new("Learn").selected(learning == Some(k))).clicked() {
                    learn = Some(if learning == Some(k) { None } else { Some(k) });
                }
                if ui.add(egui::Button::new("F").selected(it.feed1 != 0)).on_hover_text("Send feedback to the MIDI output device").clicked() {
                    it.feed1 = (it.feed1 == 0) as i32;
                    changed = true;
                }
                r.context_menu(|ui| {
                    let mut flag = |ui: &mut egui::Ui, v: &mut i32, label: &str| {
                        let mut b = *v != 0;
                        if ui.checkbox(&mut b, label).changed() {
                            *v = b as i32;
                            changed = true;
                        }
                    };
                    flag(ui, &mut it.ptt, "Push-to-Talk (acts on release too)");
                    flag(ui, &mut it.omni, "Omni (any MIDI channel)");
                    flag(ui, &mut it.disabled, "Disabled");
                    if ui.button("Clear").clicked() {
                        it.bytes = [0; 6];
                        changed = true;
                        ui.close();
                    }
                });
                ui.end_row();
            }
        });
    });
    if let Some(l) = learn {
        rt.midi_learn = l;
    }
    if changed {
        rt.dirty = true;
    }
}

/// `90 3C 64` → "Note 60 ch1" etc.
fn midi_describe(b: [u8; 6]) -> String {
    let ch = (b[0] & 0x0f) + 1;
    match b[0] & 0xf0 {
        0x80 | 0x90 => format!("Note {} ch{ch}", b[1]),
        0xA0 => format!("Aftertouch {} ch{ch}", b[1]),
        0xB0 => format!("CC {} ch{ch}", b[1]),
        0xC0 => format!("Program {} ch{ch}", b[1]),
        0xD0 => format!("Pressure ch{ch}"),
        0xE0 => format!("Pitch Bend ch{ch}"),
        _ => format!("{:02X} {:02X} {:02X}", b[0], b[1], b[2]),
    }
}

fn midi_label(id: &str) -> String {
    match id {
        "PrevPreset" => "Select Previous Preset".into(),
        "NextPreset" => "Select Next Preset".into(),
        "SelPresetRecall" => "Recall the Selected Preset".into(),
        "SelPresetApply" => "Apply the Selected Preset".into(),
        "SelPresetMute" => "Mute the Selected Preset".into(),
        "SelPresetPhase" => "Reverse the Phase of the Selected Preset".into(),
        "SelPresetGain" => "Gain of the Selected Preset".into(),
        _ => id.strip_prefix("Preset#").map(|r| {
            let n: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
            format!("Preset {n} {}", &r[n.len()..])
        }).unwrap_or_else(|| id.to_string()),
    }
}

// ---------------------------------------------------------------------- Log / CLI

fn cli(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    ui.horizontal(|ui| {
        let w = ui.available_width() - 90.0;
        let r = ui.add_sized([w, 70.0], egui::TextEdit::multiline(&mut app.dialogs.cli).hint_text("Point(VASIO8.IN[1],VASIO8.OUT[1]).dBGain = -6;   (Ctrl+Enter to send)").code_editor());
        let send = ui.add_sized([80.0, 70.0], egui::Button::new(RichText::new("Send").strong())).clicked() || (r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command));
        if send && !app.dialogs.cli.trim().is_empty() {
            let text = std::mem::take(&mut app.dialogs.cli);
            rt.log.push(Source::Cli, text.trim());
            let reply = rt.command(Source::Cli, &text);
            if !reply.is_empty() {
                rt.log.push(Source::Cli, &format!("=> {reply}"));
            }
        }
    });
}

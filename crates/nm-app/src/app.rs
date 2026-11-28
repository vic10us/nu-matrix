//! Application state, frame dispatch, header bar and main menu.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Key, KeyboardShortcut, Modifiers, Rect, Sense, Stroke, StrokeKind, Vec2};
use nm_runtime::remote::{self, Remote};
use nm_runtime::{Runtime, Source};

use crate::config::AppConfig;
use crate::theme;

/// Deferred work that must run without the runtime lock held (file dialogs) or after drawing.
pub enum Action {
    LoadSettings { grid_only: bool },
    SaveSettings { grid_only: bool },
    LoadPreset(usize),
    SavePresetAs(usize),
    ImportOriginal,
    ControlPanel(usize),
    Shutdown,
}

#[derive(Default)]
pub struct Show {
    pub grid: bool,
    pub settings: bool,
    pub vban: bool,
    pub midi: bool,
    pub log: bool,
    pub about: bool,
    pub router: bool,
}

pub struct App {
    pub rt: Arc<Mutex<Runtime>>,
    pub remote: Option<Remote>,
    pub remote_error: Option<String>,
    /// MCP server (AI assistants), and the port it could not open with the reason.
    pub mcp: Option<nm_mcp::http::HttpServer>,
    pub mcp_error: Option<(u16, String)>,
    ctx: egui::Context,
    pub midi: Option<nm_runtime::midi::Midi>,
    pub cfg: AppConfig,
    pub show: Show,
    pub grid: crate::grid_view::GridState,
    pub dialogs: crate::dialogs::DialogState,
    /// Slot whose device selector is open.
    pub selector: Option<usize>,
    pub asio: Vec<nm_audio::asio::AsioInfo>,
    pub endpoints: Vec<nm_audio::wasapi::Endpoint>,
    /// Displayed meter levels (decaying peaks), global channel indices.
    pub meter_in: Vec<f32>,
    pub meter_out: Vec<f32>,
    /// Commands to run after drawing (UI actions in the command language).
    pub pending: Vec<String>,
    pub actions: Vec<Action>,
    /// VB-Audio Matrix was running at startup; the engine waits for the user.
    pub hold_engine: bool,
    pub tray: Option<crate::tray::Tray>,
    /// Pending change of the remote gain limit (applied under the runtime lock).
    pub limit_remote: Option<bool>,
    /// Header Talkback / Monitor click: (talkback?, new state).
    pub talk_monitor_click: Option<(bool, bool)>,
    /// Talk / monitor target chosen in the grid: (talk?, input?, global).
    pub tap_click: Option<(bool, bool, usize)>,
    /// App options changed that the runtime reads directly (applied under its lock).
    pub options_changed: bool,
    /// Slot menu: (slot, ignore ASIO resync requests).
    pub ignore_resync: Option<(usize, bool)>,
    /// Main window handle (Win32).
    pub hwnd: isize,
    /// Router window (node canvas) state and the plugin instances of its plugin nodes.
    pub router: crate::router_view::RouterState,
    pub plugins: crate::plugins::PluginHost,
    pub router_canvas_size: Vec2,
    pub router_canvas_min: egui::Pos2,
    pub router_drag_last: egui::Pos2,
    pub router_pending_add: Option<(crate::router_view::Spec, egui::Pos2, Option<nm_graph::Id>)>,
    pub save_preset_request: Option<String>,
    devices_at: Option<Instant>,
    /// Device enumeration running in the background (ASIO drivers, Windows endpoints).
    devices_job: crate::job::Job<(Vec<nm_audio::asio::AsioInfo>, Vec<nm_audio::wasapi::Endpoint>)>,
    last_save: Instant,
    last_meter: Instant,
    quitting: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: AppConfig) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut rt = Runtime::load_startup(cfg.options());
        // Do not take devices away from a running VB-Audio Matrix: wait for the user.
        let original_running = std::env::var_os("NM_APP_DIR").is_none() && nm_runtime::original_matrix_running();
        if original_running {
            rt.log.push(Source::Syst, "VB-Audio Matrix is running: audio engine not started (devices may be in use).");
        }
        let t = nm_core::Topology::new();
        rt.limit_remote_gain = cfg.limit_remote_gain;
        let plugins = crate::plugins::PluginHost::new(&rt.dir);
        rt.defer_restarts = true;
        let rt = Arc::new(Mutex::new(rt));
        // The engine starts after the window is up, on a worker thread: opening devices (ASIO
        // drivers in particular) can take seconds. Frames meanwhile show "Starting…".
        if !original_running {
            background(&rt, |rt| rt.start());
        }
        let mut app = Self {
            rt,
            remote: None,
            remote_error: None,
            mcp: None,
            mcp_error: None,
            ctx: cc.egui_ctx.clone(),
            midi: None,
            show: Show { grid: cfg.open_grid_on_startup && !cfg.router_default, router: cfg.open_grid_on_startup && cfg.router_default, ..Default::default() },
            cfg,
            grid: Default::default(),
            dialogs: Default::default(),
            selector: None,
            asio: Vec::new(),
            endpoints: Vec::new(),
            meter_in: vec![0.0; t.total_in],
            meter_out: vec![0.0; t.total_out],
            pending: Vec::new(),
            actions: Vec::new(),
            hold_engine: original_running,
            tray: None,
            limit_remote: None,
            talk_monitor_click: None,
            tap_click: None,
            options_changed: false,
            ignore_resync: None,
            hwnd: {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                match cc.window_handle().map(|h| h.as_raw()) {
                    Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
                    _ => 0,
                }
            },
            router: Default::default(),
            plugins,
            router_canvas_size: Vec2::new(1200.0, 800.0),
            router_canvas_min: egui::Pos2::new(240.0, 46.0),
            router_drag_last: egui::Pos2::ZERO,
            router_pending_add: None,
            save_preset_request: None,
            devices_at: None,
            devices_job: Default::default(),
            last_save: Instant::now(),
            last_meter: Instant::now(),
            quitting: false,
        };
        if let Ok(list) = std::env::var("NM_OPEN") {
            for w in list.split(',') {
                match w.trim() {
                    "grid" => app.show.grid = true,
                    "settings" => app.show.settings = true,
                    "vban" => app.show.vban = true,
                    "midi" => app.show.midi = true,
                    "log" => app.show.log = true,
                    "about" => app.show.about = true,
                    "router" => app.show.router = true,
                    _ => {}
                }
            }
        }
        if app.cfg.tray {
            app.tray = crate::tray::create(&cc.egui_ctx, app.hwnd);
        }
        app
    }

    /// Queues a command (applied after this frame's drawing).
    pub fn cmd(&mut self, text: impl Into<String>) {
        self.pending.push(text.into());
    }

    /// Opens / reopens the MIDI devices to match the settings.
    pub fn sync_midi(&mut self) {
        // Skipped while the runtime is busy (engine starting); the next frame tries again.
        let Ok(rt) = self.rt.try_lock() else { return };
        let want = nm_runtime::midi::configured(&rt);
        drop(rt);
        if self.midi.as_ref().map(|m| &m.config) == Some(&want) {
            return;
        }
        self.midi = None;
        let any = [&want.0, &want.1, &want.2].iter().any(|n| !n.is_empty() && *n != "-");
        if any {
            self.midi = Some(nm_runtime::midi::spawn(self.rt.clone()));
        }
    }

    /// Starts / stops / rebinds the VBAN-TEXT input to match the settings.
    pub fn sync_remote(&mut self) {
        let Ok(rt) = self.rt.try_lock() else { return };
        let want = remote::configured(&rt.settings);
        drop(rt);
        let have = self.remote.as_ref().map(|r| (r.port, r.stream.clone()));
        if want == have {
            return;
        }
        self.remote = None;
        self.remote_error = None;
        if let Some((port, stream)) = want {
            match remote::spawn(self.rt.clone(), port, stream) {
                Ok(r) => self.remote = Some(r),
                Err(e) => self.remote_error = Some(format!("UDP {port}: {e}")),
            }
        }
    }

    /// Starts / stops / rebinds the MCP server to match the options.
    pub fn sync_mcp(&mut self) {
        let want = self.cfg.mcp_server.then_some(self.cfg.mcp_port);
        let have = self.mcp.as_ref().map(|m| m.port);
        if want == have || (want.is_some() && self.mcp_error.as_ref().is_some_and(|e| Some(e.0) == want)) {
            return;
        }
        self.mcp = None;
        self.mcp_error = None;
        if let Some(port) = want {
            let ctx = self.ctx.clone();
            let server = nm_mcp::Server::new(self.rt.clone(), Some(Box::new(move || ctx.request_repaint())));
            match nm_mcp::http::spawn(Arc::new(server), port) {
                Ok(m) => {
                    self.rt.lock().unwrap().log.push(Source::Syst, &format!("MCP server listening on {}", m.url()));
                    self.mcp = Some(m);
                }
                Err(e) => self.mcp_error = Some((port, format!("Port {port}: {e}"))),
            }
        }
    }

    pub fn refresh_devices(&mut self) {
        self.asio = nm_audio::asio::list();
        self.endpoints = nm_audio::wasapi::list();
    }

    fn update_meters(&mut self, rt: &Runtime) {
        let dt = self.last_meter.elapsed().as_secs_f32();
        self.last_meter = Instant::now();
        let decay = (-dt * 6.0).exp();
        let act = rt.activity();
        let t = &rt.grid.topo;
        for s in 0..nm_core::SLOTS.len() {
            for ch in 0..act.ins(s) {
                let i = t.in_base[s] + ch;
                self.meter_in[i] = rt.meters.take_input(i).max(self.meter_in[i] * decay);
            }
            for ch in 0..act.outs(s) {
                let o = t.out_base[s] + ch;
                self.meter_out[o] = rt.meters.take_output(o).max(self.meter_out[o] * decay);
            }
        }
    }

    fn run_actions(&mut self, ctx: &egui::Context) {
        for a in std::mem::take(&mut self.actions) {
            let xml = |d: rfd::FileDialog| d.add_filter("XML", &["xml", "XML"]).add_filter("All (*.*)", &["*"]);
            match a {
                Action::LoadSettings { grid_only } => {
                    let title = if grid_only { "Load Grid (Routing) Settings..." } else { "Load Settings..." };
                    if let Some(p) = xml(rfd::FileDialog::new().set_title(title)).pick_file() {
                        let r = self.rt.lock().unwrap().load_settings(&p, grid_only);
                        if let Err(e) = r {
                            self.rt.lock().unwrap().log.push(Source::User, &format!("Cannot load: {e}"));
                        }
                        self.sync_remote();
                    }
                }
                Action::SaveSettings { grid_only } => {
                    let title = if grid_only { "Save the Current Grid (Routing) Settings..." } else { "Save the Current Settings..." };
                    if let Some(p) = xml(rfd::FileDialog::new().set_title(title)).save_file() {
                        let mut rt = self.rt.lock().unwrap();
                        let r = if grid_only { rt.save_grid(&p) } else { rt.save_settings(&p) };
                        if let Err(e) = r {
                            rt.log.push(Source::User, &format!("Cannot save: {e}"));
                        }
                    }
                }
                Action::LoadPreset(n) => {
                    if let Some(p) = xml(rfd::FileDialog::new().set_title(format!("Load a Preset into Patch {:02}", n + 1))).pick_file() {
                        self.rt.lock().unwrap().command(Source::User, &format!("PresetPatch[{}].Load = \"{}\";", n + 1, p.display()));
                    }
                }
                Action::SavePresetAs(n) => {
                    if let Some(p) = xml(rfd::FileDialog::new().set_title(format!("Save Preset Patch {:02} As...", n + 1))).save_file() {
                        self.rt.lock().unwrap().command(Source::User, &format!("PresetPatch[{}].SaveAs = \"{}\";", n + 1, p.display()));
                    }
                }
                Action::ImportOriginal => {
                    if let Some(p) = nm_runtime::paths::original_dir().map(|d| d.join(nm_runtime::paths::LAST)) {
                        let r = self.rt.lock().unwrap().load_settings(&p, false);
                        if let Err(e) = r {
                            self.rt.lock().unwrap().log.push(Source::User, &format!("Cannot load: {e}"));
                        }
                        self.sync_remote();
                    }
                }
                Action::ControlPanel(s) => {
                    self.rt.lock().unwrap().control_panel(s);
                }
                Action::Shutdown => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    pub fn save_now(&mut self) {
        let mut rt = self.rt.lock().unwrap();
        self.plugins.store_states(&mut rt);
        if let Err(e) = rt.save_last() {
            rt.log.push(Source::Syst, &format!("Cannot save settings: {e}"));
        }
        self.cfg.save();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(50));
        let shortcut = |k: Key| KeyboardShortcut::new(Modifiers::COMMAND, k);
        ctx.input_mut(|i| {
            if i.consume_shortcut(&shortcut(Key::R)) {
                self.pending.push("Command.Restart;".into());
            }
            if i.consume_shortcut(&shortcut(Key::Num4)) {
                // The routing view the user chose as default (grid or Router canvas).
                if self.cfg.router_default {
                    self.show.router = true;
                } else {
                    self.show.grid = true;
                }
            }
            if i.consume_shortcut(&shortcut(Key::Comma)) {
                self.show.settings = true;
            }
            if i.consume_shortcut(&shortcut(Key::Num0)) {
                self.show.log = true;
            }
            if i.consume_shortcut(&shortcut(Key::Num1)) {
                self.show.vban = true;
            }
            if i.consume_shortcut(&shortcut(Key::Num3)) {
                self.show.midi = true;
            }
            if i.consume_shortcut(&shortcut(Key::Num5)) {
                self.show.router = true;
            }
        });

        let cmds: Vec<crate::tray::TrayCmd> = self.tray.as_ref().map(|t| t.rx.try_iter().collect()).unwrap_or_default();
        for c in cmds {
            use crate::tray::TrayCmd;
            match c {
                TrayCmd::Show | TrayCmd::ShowDefault => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    if c == TrayCmd::ShowDefault {
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(40.0, 40.0)));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCmd::Hide => ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false)),
                TrayCmd::Restart => self.pending.push("Command.Restart;".into()),
                TrayCmd::Shutdown => self.actions.push(Action::Shutdown),
            }
        }

        let rt_arc = self.rt.clone();
        // Never wait for the runtime: while the engine is starting / restarting on a worker
        // thread, draw a placeholder frame and come back.
        let mut rt = match rt_arc.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                busy_frame(self, ctx);
                return;
            }
        };
        if rt.poll_devices() {
            ctx.request_repaint();
        }
        self.update_meters(&rt);
        if let Some(n) = rt.show_request.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(n != 0));
        }
        if rt.shutdown_requested {
            self.actions.push(Action::Shutdown);
        }

        if rt.auto_restart_paused {
            egui::TopBottomPanel::top("auto-restart-paused").frame(egui::Frame::new().fill(Color32::from_rgb(0x60, 0x40, 0x10)).inner_margin(6.0)).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("A device keeps failing, so automatic restart is paused. See the slot errors and the log, fix the device, then restart the audio engine.")
                            .color(Color32::WHITE),
                    );
                    if ui.button("Restart Audio Engine").clicked() {
                        self.pending.push("Command.Restart;".into());
                    }
                });
            });
        }
        if self.hold_engine && !rt.is_running() {
            egui::TopBottomPanel::top("hold").frame(egui::Frame::new().fill(Color32::from_rgb(0x60, 0x20, 0x20)).inner_margin(6.0)).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("VB-Audio Matrix is running. The audio engine was not started so that its devices are not taken away.").color(Color32::WHITE));
                    if ui.button("Start Audio Engine anyway").clicked() {
                        self.hold_engine = false;
                        self.pending.push("Command.Restart;".into());
                    }
                });
            });
        }
        egui::TopBottomPanel::top("header").exact_height(50.0).frame(egui::Frame::new().fill(theme::BG)).show(ctx, |ui| header(self, ui, &rt));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG).inner_margin(4.0)).show(ctx, |ui| {
            crate::main_view::show(self, ui, &rt);
        });
        crate::main_view::device_selector(self, ctx, &rt);
        if self.show.grid {
            crate::grid_view::show(self, ctx, &rt);
        }
        // Plugin instances follow the canvas whether or not its window is open.
        self.plugins.sync(&mut rt, self.hwnd);
        if self.show.router {
            if let Some((a, e)) = self.devices_job.take() {
                self.asio = a;
                self.endpoints = e;
            }
            if self.devices_at.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                self.devices_at = Some(Instant::now());
                self.devices_job.start("list-devices", || (nm_audio::asio::list(), nm_audio::wasapi::list()));
            }
            crate::router_view::show(self, ctx, &mut rt);
        }
        if let Some(name) = self.save_preset_request.take() {
            match rt.router_save_preset(&name) {
                Ok(_) => self.router.toast(format!("Saved preset \"{name}\". Presets are ordinary files you can share.")),
                Err(e) => self.router.toast(format!("Cannot save: {e}")),
            }
        }
        crate::dialogs::show(self, ctx, &mut rt);

        if let Some((talk, on)) = self.talk_monitor_click.take() {
            if talk {
                rt.set_talkback(on)
            } else {
                rt.set_monitor(on)
            }
        }
        if let Some((talk, input, g)) = self.tap_click.take() {
            if talk {
                rt.toggle_talk_target(input, g)
            } else {
                rt.toggle_monitor_target(input, g)
            }
        }
        if let Some((s, on)) = self.ignore_resync.take() {
            rt.set_ignore_resync(s, on);
        }
        if std::mem::take(&mut self.options_changed) {
            rt.opts.auto_restart = self.cfg.auto_restart;
        }
        if let Some(l) = self.limit_remote.take() {
            rt.limit_remote_gain = l;
        }
        for c in std::mem::take(&mut self.pending) {
            rt.command(Source::User, &c);
        }
        // Engine restarts (commands, auto restart, loaded settings) reopen devices: worker thread.
        if rt.restart_pending {
            rt.restart_pending = false;
            background(&self.rt, |rt| rt.restart_now());
        }
        drop(rt);
        self.sync_remote();
        self.sync_mcp();
        self.sync_midi();
        self.run_actions(ctx);

        if self.last_save.elapsed() > Duration::from_secs(30) {
            self.last_save = Instant::now();
            if self.rt.lock().unwrap().dirty {
                self.save_now();
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.tray.is_some() && !self.quitting {
                // As VB-Audio Matrix: the close button hides the window to the tray.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            self.save_now();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_now();
        self.remote = None;
        self.midi = None;
        self.rt.lock().unwrap().stop();
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, rt: &Runtime) {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(full, 0.0, theme::BG);
    p.line_segment([full.left_bottom(), full.right_bottom()], Stroke::new(1.0_f32, Color32::from_gray(20)));

    // Menu button.
    let menu_rect = Rect::from_min_size(full.min + Vec2::new(6.0, 6.0), Vec2::new(44.0, 38.0));
    let r = ui.put(menu_rect, egui::Button::new(egui::RichText::new("☰").size(22.0).color(theme::ACCENT)).frame(false));
    egui::Popup::menu(&r).show(|ui| main_menu(app, ui, rt));

    // Logo: own name; I/O totals as in VB-Audio Matrix's header.
    let mark = crate::brand::mark(ui.ctx());
    let mr = Rect::from_center_size(egui::pos2(full.left() + 74.0, full.center().y), Vec2::splat(32.0));
    p.image(mark.id(), mr, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    let x = full.left() + 64.0;
    p.text(egui::pos2(x + 30.0, full.center().y), Align2::LEFT_CENTER, "nu-matrix", egui::FontId::proportional(26.0), theme::ACCENT);
    let x = x + 30.0;
    p.text(egui::pos2(x + 120.0, full.top() + 15.0), Align2::LEFT_CENTER, rt.info.inputs.to_string(), theme::font(12.0), theme::ACCENT);
    p.text(egui::pos2(x + 120.0, full.top() + 35.0), Align2::LEFT_CENTER, rt.info.outputs.to_string(), theme::font(12.0), theme::ACCENT);
    p.text(egui::pos2(x + 158.0, full.top() + 38.0), Align2::LEFT_CENTER, concat!("v", env!("CARGO_PKG_VERSION")), theme::font(10.0), theme::TEXT_DIM);

    // Right side: DSP, SR | buffer, VBAN, help.
    let right = full.right() - 8.0;
    let help = Rect::from_min_size(egui::pos2(right - 28.0, full.top() + 10.0), Vec2::new(26.0, 30.0));
    if ui.put(help, egui::Button::new(egui::RichText::new("?").size(18.0))).clicked() {
        app.show.about = true;
    }
    let vban_on = rt.settings.vban.status == 1;
    let vban = Rect::from_min_size(egui::pos2(right - 110.0, full.top() + 12.0), Vec2::new(70.0, 26.0));
    let resp = ui.put(vban, egui::Button::new(egui::RichText::new("VBAN").size(15.0).color(if vban_on { Color32::BLACK } else { theme::TEXT_DIM })).fill(if vban_on { theme::ONLINE_ON } else { theme::SECTION }));
    if resp.clicked() {
        app.show.vban = true;
    }
    resp.on_hover_text(match (&app.remote, &app.remote_error) {
        (Some(r), _) => format!("VBAN-TEXT command input on UDP {} ({})", r.port, r.stream),
        (None, Some(e)) => format!("VBAN error: {e}"),
        _ => "VBAN is off".into(),
    });
    // Talkback / Monitor buttons (header, as VB-Audio Matrix).
    let tm = [("Talkback", rt.talkback_on, rt.talkback_source().is_some()), ("Monitor", rt.monitor_on, rt.monitor_outputs().iter().any(|o| o.is_some()))];
    for (k, (label, on, avail)) in tm.into_iter().enumerate() {
        let r = Rect::from_min_size(egui::pos2(right - 390.0, full.top() + 5.0 + k as f32 * 20.0), Vec2::new(86.0, 18.0));
        let fill = if on { theme::ACCENT } else { theme::SECTION };
        let text = egui::RichText::new(label).size(12.0).color(if on { Color32::BLACK } else if avail { theme::TEXT } else { theme::TEXT_DIM });
        let resp = ui.put(r, egui::Button::new(text).fill(fill));
        if resp.clicked() && avail {
            app.talk_monitor_click = Some((k == 0, !on));
        }
        let tip = match (k, avail) {
            (0, true) => "Talkback: the talkback input replaces the channel chosen with Talk Over Input/Output (routing grid headers)",
            (_, true) => "Monitor: the channel chosen with Monitor Input/Output is copied to the monitor outputs",
            (0, false) => "Choose the talkback input slot in Settings",
            _ => "Choose the monitor output slots in Settings",
        };
        resp.on_hover_text(tip);
    }
    let dsp = Rect::from_min_size(egui::pos2(right - 290.0, full.top() + 6.0), Vec2::new(170.0, 16.0));
    let load = rt.meters.dsp_load().clamp(0.0, 1.0);
    p.rect_filled(dsp, 2.0, Color32::from_rgb(0x22, 0x2d, 0x36));
    p.rect_filled(Rect::from_min_size(dsp.min, Vec2::new(dsp.width() * load, dsp.height())), 2.0, Color32::from_rgb(0x1e, 0x6e, 0x8e));
    p.rect_stroke(dsp, 2.0, Stroke::new(1.0_f32, Color32::from_gray(70)), StrokeKind::Inside);
    p.text(dsp.center(), Align2::CENTER_CENTER, format!("DSP: {:.0}%", load * 100.0), theme::font(11.0), theme::TEXT);
    let info = if rt.info.running { format!("{} Hz | {}", rt.info.sample_rate, rt.info.frames) } else { "Audio Engine Stopped".into() };
    p.text(egui::pos2(dsp.center().x, full.top() + 36.0), Align2::CENTER_CENTER, info, theme::font(14.0), if rt.info.running { theme::CYAN } else { theme::ERROR });
}

pub fn main_menu(app: &mut App, ui: &mut egui::Ui, rt: &Runtime) {
    ui.set_min_width(300.0);
    if ui.button("Restart Audio Engine\t[Ctrl+R]").clicked() {
        app.cmd("Command.Restart;");
        ui.close();
    }
    if ui.checkbox(&mut app.cfg.auto_restart, "Restart the Audio Engine Automatically (Master Device)").changed() {
        app.cfg.save();
        app.options_changed = true;
    }
    ui.separator();
    if ui.button("Load Settings...").clicked() {
        app.actions.push(Action::LoadSettings { grid_only: false });
        ui.close();
    }
    if ui.button("Save Settings...").clicked() {
        app.actions.push(Action::SaveSettings { grid_only: false });
        ui.close();
    }
    if ui.button("Import the Last Settings of VB-Audio Matrix").on_hover_text("Loads Documents\\VBAudioMatrix\\VBAudioMatrixCoconut_LastSettings.xml (read only)").clicked() {
        app.actions.push(Action::ImportOriginal);
        ui.close();
    }
    ui.separator();
    if ui.button("Load Grid Settings Only...").clicked() {
        app.actions.push(Action::LoadSettings { grid_only: true });
        ui.close();
    }
    if ui.button("Save Grid Settings Only...").clicked() {
        app.actions.push(Action::SaveSettings { grid_only: true });
        ui.close();
    }
    if ui.button("Reset Grid Settings Only...").clicked() {
        app.cmd("Command.ResetGrid;");
        ui.close();
    }
    ui.separator();
    if ui.button("Reset All Settings").clicked() {
        app.cmd("Command.Reset;");
        ui.close();
    }
    ui.separator();
    if ui.checkbox(&mut app.cfg.tray, "System Tray").changed() {
        app.tray = if app.cfg.tray { crate::tray::create(ui.ctx(), app.hwnd) } else { None };
        app.cfg.save();
    }
    let mut run = crate::tray::startup::enabled();
    if ui.checkbox(&mut run, "Run on Windows Startup").changed() {
        crate::tray::startup::set(run);
    }
    if ui.add_enabled(app.cfg.tray, egui::Checkbox::new(&mut app.cfg.show_on_startup, "Show the Window on Startup")).changed() {
        app.cfg.save();
    }
    if ui.checkbox(&mut app.cfg.open_grid_on_startup, "Open Routing View On Startup").changed() {
        app.cfg.save();
    }
    ui.horizontal(|ui| {
        ui.label("Routing view:");
        let a = ui.radio_value(&mut app.cfg.router_default, false, "Grid");
        let b = ui.radio_value(&mut app.cfg.router_default, true, "Router (node canvas)");
        if a.changed() || b.changed() {
            app.cfg.save();
        }
    });
    if ui.checkbox(&mut app.cfg.always_on_top, "Always on Top").changed() {
        app.cfg.save();
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::WindowLevel(if app.cfg.always_on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }));
    }
    ui.separator();
    if ui.button("Log / Command Line...\t[Ctrl+0]").clicked() {
        app.show.log = true;
        ui.close();
    }
    ui.separator();
    if ui.button("Settings...\t[Ctrl+,]").clicked() {
        app.show.settings = true;
        ui.close();
    }
    if ui.button("Routing Grid...\t[Ctrl+4]").clicked() {
        app.show.grid = true;
        ui.close();
    }
    if ui.button("Router (Node Canvas)...\t[Ctrl+5]").clicked() {
        app.show.router = true;
        ui.close();
    }
    if ui.button("MIDI Mapping...\t[Ctrl+3]").clicked() {
        app.show.midi = true;
        ui.close();
    }
    if ui.button("VBAN Options (VB-Audio Network)...\t[Ctrl+1]").clicked() {
        app.show.vban = true;
        ui.close();
    }
    ui.separator();
    if ui.button("Shut Down").clicked() {
        app.actions.push(Action::Shutdown);
        ui.close();
    }
    ui.separator();
    if ui.button("About...").clicked() {
        app.show.about = true;
        ui.close();
    }
    let _ = rt;
}

/// Paints a toggle button like VB-Audio Matrix's `Master` / `Online` pills; returns the response.
pub fn pill(ui: &mut egui::Ui, rect: Rect, text: &str, on: bool, on_fill: Color32, off_fill: Color32, off_text: Color32) -> egui::Response {
    let resp = ui.interact(rect, ui.id().with(("pill", rect.min.x as i32, rect.min.y as i32)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    p.rect_filled(rect, 2.0, if on { on_fill } else { off_fill });
    p.text(rect.center(), Align2::CENTER_CENTER, text, theme::font(12.0), if on { Color32::BLACK } else { off_text });
    resp
}

/// Runs `f` with the runtime locked on a worker thread (the UI keeps drawing meanwhile).
pub fn background(rt: &Arc<Mutex<Runtime>>, f: impl FnOnce(&mut Runtime) + Send + 'static) {
    let rt = rt.clone();
    let _ = std::thread::Builder::new().name("runtime-task".into()).spawn(move || {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g);
    });
}

/// Frame drawn while the runtime is busy (engine starting / restarting): the window stays
/// responsive, and closing it still works (the close is handled once the runtime is free).
fn busy_frame(app: &mut App, ctx: &egui::Context) {
    ctx.request_repaint_after(Duration::from_millis(100));
    // "Shut Down" from the tray still works (the exit waits for the runtime).
    if app.actions.iter().any(|a| matches!(a, Action::Shutdown)) {
        app.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    let text = "Opening the audio devices…";
    egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ctx, |ui| {
        ui.centered_and_justified(|ui| {
            ui.label(egui::RichText::new(text).size(18.0).color(theme::TEXT_DIM));
        });
    });
    // Open windows stay open (same ids and titles as when they are drawn normally).
    let s = &mut app.show;
    for (open, id, title, size) in [
        (&mut s.router, "router", "nu-matrix Router", [1500.0, 920.0]),
        (&mut s.grid, "routing-grid", "nu-matrix Routing Grid", [1500.0, 900.0]),
        (&mut s.settings, "settings", "Settings", [1010.0, 820.0]),
        (&mut s.vban, "vban", "VBAN Configuration", [1080.0, 900.0]),
        (&mut s.midi, "midi", "MIDI Mapping", [910.0, 760.0]),
        (&mut s.log, "log", "Log / CLI", [1000.0, 600.0]),
    ] {
        if *open && crate::dialogs::placeholder(ctx, id, title, size, text) {
            *open = false;
        }
    }
    if ctx.input(|i| i.viewport().close_requested()) && app.tray.is_some() && !app.quitting {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }
}

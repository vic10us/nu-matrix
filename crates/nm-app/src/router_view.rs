//! Router window: the node canvas from the nu-router spec on top of the same engine and routing
//! grid as the rest of the app. Top bar (presets, undo / redo, clock / rate / buffer, mute all,
//! settings), palette (devices, applications, helpers, VST3 plugins), canvas, status bar (path
//! latency, warnings, drops, DSP load), menus, gain popup, toasts and the first-launch screens.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Pos2, Rect, RichText, Stroke, Vec2};
use nm_core::{SLOTS, SlotKind};
use nm_graph::templates::{self, Pick, Role, TEMPLATES};
use nm_graph::{DeviceInfo, End, GainLabels, Graph, Id, Kind, MeterMode, MixMode, Node, Side, Surround};
use nm_runtime::{Runtime, Source};

use crate::app::App;
use crate::router_canvas::{self as canvas, Hit};

/// Colours of the nu-router mockup (dark theme).
pub mod col {
    use eframe::egui::Color32;
    pub const CANVAS: Color32 = Color32::from_rgb(0x13, 0x16, 0x1b);
    pub const PANEL: Color32 = Color32::from_rgb(0x1b, 0x1f, 0x26);
    pub const NODE: Color32 = Color32::from_rgb(0x26, 0x2c, 0x37);
    pub const LINE: Color32 = Color32::from_rgb(0x34, 0x3b, 0x49);
    pub const LINE2: Color32 = Color32::from_rgb(0x55, 0x60, 0x72);
    pub const FG: Color32 = Color32::from_rgb(0xe7, 0xea, 0xf0);
    pub const MUTED: Color32 = Color32::from_rgb(0x98, 0xa2, 0xb3);
    pub const ACCENT: Color32 = Color32::from_rgb(0x5b, 0x9d, 0xf5);
    pub const ACCENT_D: Color32 = Color32::from_rgb(0x3b, 0x7b, 0xd6);
    pub const AMBER: Color32 = Color32::from_rgb(0xef, 0x9f, 0x27);
    pub const GREEN: Color32 = Color32::from_rgb(0x63, 0x99, 0x22);
    pub const RED: Color32 = Color32::from_rgb(0xef, 0x64, 0x63);
    pub const HW: Color32 = Color32::from_rgb(0x98, 0xa2, 0xb3);
    pub const VIRT: Color32 = Color32::from_rgb(0x9c, 0x92, 0xf0);
    pub const APP: Color32 = Color32::from_rgb(0x3c, 0xc1, 0x96);
    pub const HELPER: Color32 = Color32::from_rgb(0xe0, 0xa2, 0x4c);
    pub const SEG_OFF: Color32 = Color32::from_rgb(0x3a, 0x42, 0x52);
    pub const PORT: Color32 = Color32::from_rgb(0x88, 0x92, 0xa5);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    Node(Id),
    Wire(Id),
}

/// Something that can be placed from the palette or the quick-add menu.
#[derive(Clone, Debug)]
pub enum Spec {
    /// A slot (configured device, virtual device or network stream).
    Slot(usize),
    /// An ASIO driver or Windows endpoint not assigned to a slot yet.
    AssignAsio(String),
    AssignWdm { name: String, capture: bool },
    App { exe: String, name: String },
    Helper(Kind),
    Plugin(nm_plugins::PluginInfo),
}

pub enum Drag {
    Wire { from: End, side: Side, pos: Pos2 },
    /// An existing wire with one end (`end`: the side of the end being moved) detached.
    Rewire { wire: Id, end: Side, pos: Pos2 },
    Node { id: Id, grab: Vec2, moved: bool },
    /// A wire's control point.
    Bend { wire: Id, idx: usize, moved: bool },
    Pan,
    Palette { spec: Spec, label: String, over_wire: Option<Id> },
}

pub enum Menu {
    /// `world`: canvas position of the click; `insert`: where a control point added there goes;
    /// `bend`: the control point under the click.
    Wire { id: Id, pos: Pos2, world: Pos2, insert: usize, bend: Option<usize> },
    Node { id: Id, pos: Pos2 },
    Port { e: End, side: Side, pos: Pos2 },
    Quick { from: End, side: Side, world: Pos2, pos: Pos2 },
    Canvas { world: Pos2, pos: Pos2 },
    Preset { pos: Pos2 },
    Choose { node: Id, pos: Pos2 },
    MixMode { node: Id, pos: Pos2 },
    MixPick { node: Id, pos: Pos2 },
    Connect { node: Id, pos: Pos2 },
    Splice { wire: Id, pos: Pos2 },
    /// MIDI learn targets of a wire / node / preset.
    Learn { targets: Vec<nm_graph::MidiTarget>, pos: Pos2 },
}

pub struct Wizard {
    step: usize,
    checked: HashSet<String>,
    tpl: &'static str,
    picks: HashMap<String, usize>,
    error: Option<String>,
}

pub struct RouterState {
    pub pan: Vec2,
    pub zoom: f32,
    pub view_changed: bool,
    pub sel: Option<Sel>,
    pub hover_wire: Option<Id>,
    /// Control point under the pointer (wire, index).
    pub hover_bend: Option<(Id, usize)>,
    /// Selected control point (its wire is selected too): Delete removes the point.
    pub sel_bend: Option<(Id, usize)>,
    pub drag: Option<Drag>,
    pub menu: Option<Menu>,
    pub gain_pop: Option<(Id, Pos2)>,
    toasts: Vec<(String, Instant)>,
    /// Refused wire: (reason, screen pos, until, world line).
    pub err: Option<(String, Pos2, Instant, Pos2, Pos2)>,
    /// Decaying levels of helper / app ports.
    pub levels: HashMap<(Id, Side, Id), Vec<f32>>,
    pub clips: HashSet<(Id, Id)>,
    /// Displayed wire levels (L, R, peak hold).
    pub wire_disp: HashMap<Id, (f32, f32, f32)>,
    silent: HashMap<Id, f32>,
    pub dead: HashSet<Id>,
    pub renaming: Option<(Id, String)>,
    pub pulse: Option<(Id, Id)>,
    search: String,
    wizard: Option<Wizard>,
    save_name: Option<String>,
    settings_open: bool,
    apps: Vec<nm_audio::process::AudioApp>,
    apps_at: Option<Instant>,
    /// Program lists being built in the background.
    apps_job: crate::job::Job<Vec<nm_audio::process::AudioApp>>,
    windowed_job: crate::job::Job<Vec<nm_audio::process::AudioApp>>,
    last: Instant,
    initialised: bool,
    saved_flash: Option<Instant>,
    save_rev: u64,
    /// Nodes placed by clicking palette items (cascade offset).
    placed: usize,
    /// Wire whose individual channel cross-points are being edited.
    chan_edit: Option<Id>,
    /// Device port being renamed (channel names, as in the grid).
    port_rename: Option<(End, Side, String)>,
    /// Preset patch panel (VB-Audio Matrix's 64 patches) shown.
    show_patches: bool,
    /// Mouse-wheel notches not applied yet.
    pub wheel_acc: f32,
    /// MIDI bindings window open.
    show_midi: bool,
    /// "Add application" picker: programs with windows, filter text.
    add_apps: Option<(Vec<nm_audio::process::AudioApp>, String)>,
}

impl Default for RouterState {
    fn default() -> Self {
        Self {
            pan: Vec2::new(40.0, 30.0),
            zoom: 1.0,
            view_changed: false,
            sel: None,
            hover_wire: None,
            hover_bend: None,
            sel_bend: None,
            drag: None,
            menu: None,
            gain_pop: None,
            toasts: Vec::new(),
            err: None,
            levels: HashMap::new(),
            clips: HashSet::new(),
            wire_disp: HashMap::new(),
            silent: HashMap::new(),
            dead: HashSet::new(),
            renaming: None,
            pulse: None,
            search: String::new(),
            wizard: None,
            save_name: None,
            settings_open: false,
            apps: Vec::new(),
            apps_at: None,
            apps_job: Default::default(),
            windowed_job: Default::default(),
            last: Instant::now(),
            initialised: false,
            saved_flash: None,
            save_rev: 0,
            placed: 0,
            chan_edit: None,
            port_rename: None,
            show_patches: false,
            wheel_acc: 0.0,
            show_midi: false,
            add_apps: None,
        }
    }
}

impl RouterState {
    pub fn toast(&mut self, s: impl Into<String>) {
        self.toasts.push((s.into(), Instant::now() + Duration::from_millis(2600)));
    }

    pub fn flash_error(&mut self, msg: String, at: Pos2, a: Pos2, b: Pos2) {
        self.err = Some((msg, at, Instant::now() + Duration::from_millis(1600), a, b));
    }

    pub fn silent_long(&self, w: Id) -> bool {
        self.silent.get(&w).is_some_and(|&s| s > 3.0)
    }

    /// Wire meter smoothing, silence timers and the "No signal" marks.
    pub fn update_wire_state(&mut self, g: &Graph, levels: &HashMap<Id, (f32, f32)>, running: bool) {
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        let decay = 0.92f32.powf(dt * 60.0);
        for w in &g.wires {
            let (l, r) = levels.get(&w.id).copied().unwrap_or_default();
            let e = self.wire_disp.entry(w.id).or_insert((0.0, 0.0, 0.0));
            e.0 = l.min(1.0).max(e.0 * decay);
            e.1 = r.min(1.0).max(e.1 * decay);
            e.2 = e.0.max(e.1).max(e.2 - dt * 0.25);
            let muted = g.wire_mute(w).is_some();
            let s = self.silent.entry(w.id).or_insert(0.0);
            if running && g.prefs.no_signal && !muted && l.max(r) < 0.02 {
                *s += dt;
            } else {
                *s = 0.0;
            }
        }
        self.dead.clear();
        if running && g.prefs.no_signal {
            for w in &g.wires {
                if self.silent_long(w.id) && g.wire_mute(w).is_none() {
                    let upstream_ok = g.wires.iter().filter(|x| x.to.node == w.from.node).all(|x| !self.silent_long(x.id) && g.wire_mute(x).is_none());
                    if upstream_ok {
                        self.dead.insert(w.id);
                    }
                }
            }
        }
    }
}

fn text(s: &str, c: Color32) -> RichText {
    RichText::new(s).color(c)
}

// ---------------------------------------------------------------- actions

/// Connects two ports (either order) with validation; device-to-device wires go to the grid.
pub fn try_connect(app: &mut App, rt: &mut Runtime, a: (End, Side), b: (End, Side)) -> Result<(), String> {
    let (from, to) = rt.router.graph.check(a, b)?;
    rt.router_push_undo();
    let conv = rt.router.graph.conversion(from, to);
    let id = rt.router_connect(from, to, 0.0);
    let fb = id.is_some_and(|w| rt.router.graph.feedback_wires().contains(&w));
    if fb {
        app.router.toast("Feedback loop: this connection feeds back into itself");
    } else {
        match conv {
            nm_graph::Conversion::Dup => app.router.toast("Mono copied to both sides (dup)"),
            nm_graph::Conversion::Sum => app.router.toast("Stereo summed to mono (sum)"),
            _ => {}
        }
    }
    Ok(())
}

pub fn open_editor(app: &mut App, rt: &mut Runtime, id: Id) {
    let Some(n) = rt.router.graph.node(id) else { return };
    let title = format!("{} · {}", n.name, if let Kind::Plugin(p) = &n.kind { p.vendor.clone() } else { String::new() });
    let bypass = n.bypass;
    let owner = router_hwnd(app.hwnd);
    if let Err(e) = app.plugins.open_editor(id, owner, &title, bypass) {
        app.router.toast(e);
    }
    let _ = Source::View;
}

pub fn head_button(app: &mut App, rt: &mut Runtime, id: Id, k: u8) {
    match k {
        0 => {
            rt.router_push_undo();
            rt.router_delete_node(id);
            if app.router.sel == Some(Sel::Node(id)) {
                app.router.sel = None;
            }
        }
        1 | 2 => {
            rt.router_push_undo();
            if let Some(n) = rt.router.graph.node_mut(id) {
                if k == 1 {
                    n.solo = !n.solo;
                } else {
                    n.muted = !n.muted;
                }
            }
            rt.router_changed();
        }
        _ => {
            if let Some(n) = rt.router.graph.node_mut(id) {
                n.collapsed = !n.collapsed;
            }
            rt.router.schedule_save();
        }
    }
}

pub fn ctl_button(app: &mut App, rt: &mut Runtime, id: Id, k: u8, pos: Pos2) {
    let Some(n) = rt.router.graph.node(id).cloned() else { return };
    match (&n.kind, k) {
        (Kind::Mixer { .. }, 0) => app.router.menu = Some(Menu::MixMode { node: id, pos }),
        (Kind::Mixer { mode: MixMode::Pick, .. }, 1) => app.router.menu = Some(Menu::MixPick { node: id, pos }),
        (Kind::Mixer { .. }, _) => {
            // Trim: click cycles -12 / -6 / -3 / 0 dB (wheel / drag on the canvas pill adjusts wires).
            rt.router_push_undo();
            if let Some(Kind::Mixer { trim_db, .. }) = rt.router.graph.node_mut(id).map(|n| &mut n.kind) {
                *trim_db = match *trim_db {
                    t if t <= -12.0 => -6.0,
                    t if t <= -6.0 => -3.0,
                    t if t <= -3.0 => 0.0,
                    _ => -12.0,
                };
            }
            rt.router_changed();
        }
        (Kind::Plugin(_), 0) => {
            rt.router_push_undo();
            if let Some(n) = rt.router.graph.node_mut(id) {
                n.bypass = !n.bypass;
            }
            rt.router_changed();
        }
        (Kind::Plugin(_), _) => open_editor(app, rt, id),
        (Kind::Slot, _) => app.router.menu = Some(Menu::Choose { node: id, pos }),
        _ => {}
    }
}

/// First free slot of a kind for a newly assigned device.
fn free_slot(rt: &Runtime, asio: bool, capture: bool) -> Option<usize> {
    let order: Vec<&str> = if asio {
        vec!["ASIO128", "ASIO64A", "ASIO64B", "ASIO32", "ASIO256A", "ASIO256B", "ASIO512"]
    } else if capture {
        vec!["WIN1.IN", "WIN2.IN", "WIN3.IN", "WIN4.IN", "WIN5.IN", "WIN6.IN", "WIN7.IN", "WIN8.IN"]
    } else {
        vec!["WIN1.OUT", "WIN2.OUT", "WIN3.OUT", "WIN4.OUT", "WIN5.OUT", "WIN6.OUT", "WIN7.OUT", "WIN8.OUT"]
    };
    order.into_iter().filter_map(nm_core::Topology::slot_index).find(|&s| rt.device_name(s).is_none_or(|n| n.is_empty()))
}

/// Places `spec` at world position `at`; returns the new node.
pub fn add_spec(app: &mut App, rt: &mut Runtime, spec: &Spec, at: Pos2) -> Option<Id> {
    let g = &rt.router.graph;
    match spec {
        Spec::Slot(s) => {
            if let Some(n) = g.device_node(*s) {
                let id = n.id;
                focus(app, rt, id);
                app.router.toast(format!("{} is already on the canvas", rt.router.graph.node(id).unwrap().name));
                return None;
            }
            rt.router_push_undo();
            if !rt.is_online(*s) {
                rt.command(Source::View, &format!("Slot({}).Online = 1;", SLOTS[*s].uniq));
            }
            let info = rt.device_infos().into_iter().find(|d| d.slot == *s).unwrap_or(DeviceInfo { slot: *s, ..Default::default() });
            let id = rt.router.graph.add_device(&info, at.x, at.y);
            rt.router_sync();
            rt.router_changed();
            Some(id)
        }
        Spec::AssignAsio(name) | Spec::AssignWdm { name, .. } => {
            let (asio, capture) = match spec {
                Spec::AssignAsio(_) => (true, false),
                Spec::AssignWdm { capture, .. } => (false, *capture),
                _ => unreachable!(),
            };
            let Some(s) = free_slot(rt, asio, capture) else {
                app.router.toast("No free device slot of that kind");
                return None;
            };
            rt.router_push_undo();
            let cmd = if asio { format!("Slot({}).Device.ASIO = \"{name}\";", SLOTS[s].uniq) } else { format!("Slot({}).Device.WDM = \"{name}\";", SLOTS[s].uniq) };
            rt.command(Source::View, &cmd);
            let info = DeviceInfo { slot: s, name: name.clone(), ..Default::default() };
            let id = rt.router.graph.add_device(&info, at.x, at.y);
            rt.router_changed();
            if asio {
                app.router.toast(format!("{name} assigned to {}. nu-matrix opens ASIO devices exclusively: other programs cannot use it meanwhile.", SLOTS[s].uniq));
            } else {
                app.router.toast(format!("{name} assigned to {}", SLOTS[s].uniq));
            }
            Some(id)
        }
        Spec::App { exe, name } => {
            if let Some(n) = g.app_node(exe) {
                let id = n.id;
                focus(app, rt, id);
                return None;
            }
            rt.router_push_undo();
            let id = rt.router.graph.add_app(exe, name, at.x, at.y);
            rt.router_changed();
            Some(id)
        }
        Spec::Helper(k) => {
            rt.router_push_undo();
            let id = rt.router.graph.add_helper(k.clone(), at.x, at.y);
            rt.router_changed();
            Some(id)
        }
        Spec::Plugin(info) => {
            rt.router_push_undo();
            let id = rt.router.graph.add_helper(Kind::Plugin(crate::plugins::to_ref(info)), at.x, at.y);
            rt.router_changed();
            Some(id)
        }
    }
}

/// Splices a helper / plugin into a wire.
pub fn splice(app: &mut App, rt: &mut Runtime, wire: Id, spec: &Spec) {
    let Some(w) = rt.router.graph.wire(wire).cloned() else { return };
    let mid = {
        let g = &rt.router.graph;
        let (a, b) = (g.node(w.from.node), g.node(w.to.node));
        match (a, b) {
            (Some(a), Some(b)) => {
                let la = canvas::layout(g, a);
                let lb = canvas::layout(g, b);
                let pa = la.port_pos(Side::Out, w.from.port);
                let pb = lb.port_pos(Side::In, w.to.port);
                Pos2::new((pa.x + pb.x) / 2.0, (pa.y + pb.y) / 2.0)
            }
            _ => return,
        }
    };
    let Some(id) = add_spec(app, rt, spec, mid) else { return };
    // Centre the new node on the wire.
    if let Some(n) = rt.router.graph.node(id).cloned() {
        let l = canvas::layout(&rt.router.graph, &n);
        if let Some(nm) = rt.router.graph.node_mut(id) {
            nm.x = (mid.x - l.rect.width() / 2.0).round();
            nm.y = (mid.y - l.rect.height() / 2.0).round();
        }
    }
    let grid_wire = rt.router.graph.is_grid_wire(&w);
    if grid_wire {
        rt.router_delete_wire(wire);
        let n = rt.router.graph.node(id).cloned().unwrap();
        let (pi, po) = (n.ins[0].id, n.outs[0].id);
        rt.router_connect(w.from, End { node: id, port: pi }, w.gain_db);
        rt.router_connect(End { node: id, port: po }, w.to, 0.0);
    } else {
        rt.router.graph.splice(wire, id);
        rt.router.fade_out(Vec::new(), vec![w]);
        rt.router_changed();
    }
    let name = rt.router.graph.node(id).map(|n| n.name.clone()).unwrap_or_default();
    app.router.sel = Some(Sel::Node(id));
    app.router.toast(format!("{name} inserted into the wire"));
}

fn focus(app: &mut App, rt: &Runtime, id: Id) {
    if let Some(n) = rt.router.graph.node(id) {
        let l = canvas::layout(&rt.router.graph, n);
        let c = l.rect.center();
        let size = app.router_canvas_size;
        app.router.pan = Vec2::new(size.x / 2.0 - c.x * app.router.zoom, size.y / 2.0 - c.y * app.router.zoom);
        app.router.sel = Some(Sel::Node(id));
        app.router.view_changed = true;
    }
}

/// Zooms by `factor` around `anchor` (canvas coordinates).
pub fn zoom_at(app: &mut App, anchor: Vec2, factor: f32) {
    let z0 = app.router.zoom;
    let z1 = (z0 * factor).clamp(0.4, 1.6);
    app.router.pan = anchor - (anchor - app.router.pan) * (z1 / z0);
    app.router.zoom = z1;
    app.router.view_changed = true;
}

/// The Router window's native handle (plugin editors are owned by it, so they float above the
/// canvas and activating one does not raise the main window).
fn router_hwnd(fallback: isize) -> isize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId};
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> i32 {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == std::process::id() {
                let mut buf = [0u16; 64];
                let n = GetWindowTextW(h, buf.as_mut_ptr(), 64);
                if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == "nu-matrix Router" {
                    *(l as *mut isize) = h as isize;
                    return 0;
                }
            }
        }
        1
    }
    let mut found: isize = 0;
    unsafe { EnumWindows(Some(cb), &mut found as *mut isize as LPARAM) };
    if found != 0 { found } else { fallback }
}

fn fit_view(app: &mut App, rt: &Runtime) {
    let g = &rt.router.graph;
    if g.nodes.is_empty() {
        return;
    }
    let mut r = Rect::NOTHING;
    for n in &g.nodes {
        r = r.union(canvas::layout(g, n).rect);
    }
    let size = app.router_canvas_size;
    let z = ((size.x - 80.0) / r.width()).min((size.y - 100.0) / r.height()).clamp(0.45, 1.0);
    app.router.zoom = z;
    app.router.pan = Vec2::new((size.x - r.width() * z) / 2.0 - r.left() * z, ((size.y - r.height() * z) / 2.0).max(40.0) - r.top() * z);
    app.router.view_changed = true;
}

// ---------------------------------------------------------------- window

pub fn show(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let vb = egui::ViewportBuilder::default().with_title("nu-matrix Router").with_inner_size([1500.0, 920.0]).with_icon(std::sync::Arc::new(crate::brand::window_icon()));
    let mut close = false;
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("router"), vb, |ctx, _| {
        if ctx.input(|i| i.viewport().close_requested()) {
            close = true;
        }
        window(app, ctx, rt);
    });
    if close {
        app.show.router = false;
        app.plugins.close_editors();
        rt.router.graph.prefs.pan = (app.router.pan.x, app.router.pan.y);
        rt.router.graph.prefs.zoom = app.router.zoom;
        rt.router.schedule_save();
    }
}

fn window(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    ctx.request_repaint_after(Duration::from_millis(50));
    if !app.router.initialised {
        app.router.initialised = true;
        let p = rt.router.graph.prefs.clone();
        app.router.pan = Vec2::new(p.pan.0, p.pan.1);
        app.router.zoom = p.zoom.clamp(0.4, 1.6);
        if app.plugins.cache.entries.is_empty() {
            app.plugins.start_scan(false);
        }
        if rt.router.graph.nodes.is_empty() && rt.router.first_launch {
            app.router.wizard = Some(Wizard { step: 0, checked: HashSet::new(), tpl: "blank", picks: HashMap::new(), error: None });
        }
    }
    if app.router.view_changed {
        app.router.view_changed = false;
        rt.router.graph.prefs.pan = (app.router.pan.x, app.router.pan.y);
        rt.router.graph.prefs.zoom = app.router.zoom;
    }
    if let Some(v) = app.router.apps_job.take() {
        app.router.apps = v;
    }
    if app.router.apps_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
        app.router.apps_at = Some(Instant::now());
        app.router.apps_job.start("list-apps", nm_audio::process::list_apps);
    }
    if let Some(v) = app.router.windowed_job.take() {
        let filter = app.router.add_apps.take().map(|x| x.1).unwrap_or_default();
        app.router.add_apps = Some((v, filter));
    }
    update_levels(app, rt);
    for t in std::mem::take(&mut app.plugins.toasts) {
        app.router.toast(t);
    }
    if let Some(msg) = app.plugins.scan_done.take() {
        app.router.toast(msg);
    }
    if rt.router.revision != app.router.save_rev {
        app.router.save_rev = rt.router.revision;
        app.router.saved_flash = Some(Instant::now());
    }

    keyboard(app, ctx, rt);

    egui::TopBottomPanel::top("router-top").exact_height(46.0).frame(egui::Frame::new().fill(col::PANEL).inner_margin(egui::Margin::symmetric(12, 6))).show(ctx, |ui| top_bar(app, ui, rt));
    egui::TopBottomPanel::bottom("router-status").exact_height(30.0).frame(egui::Frame::new().fill(col::PANEL).inner_margin(egui::Margin::symmetric(12, 4))).show(ctx, |ui| status_bar(app, ui, rt));
    if app.router.show_patches {
        egui::SidePanel::right("router-patches").exact_width(250.0).resizable(false).frame(egui::Frame::new().fill(col::PANEL).inner_margin(8.0)).show(ctx, |ui| patches(app, ui, rt));
    }
    egui::SidePanel::left("router-palette").exact_width(240.0).resizable(false).frame(egui::Frame::new().fill(col::PANEL).inner_margin(8.0)).show(ctx, |ui| palette(app, ui, rt));
    egui::CentralPanel::default().frame(egui::Frame::new().fill(col::CANVAS)).show(ctx, |ui| {
        let rect = ui.max_rect();
        app.router_canvas_size = rect.size();
        app.router_canvas_min = rect.min;
        let fr = canvas::draw(app, rt, ui, rect);
        canvas::interact(app, rt, ui, rect, &fr);
        overlays(app, ui, rt, rect, &fr);
    });
    menus(app, ctx, rt);
    add_app_picker(app, ctx, rt);
    midi_window(app, ctx, rt);
    channel_editor(app, ctx, rt);
    port_rename(app, ctx, rt);
    crate::grid_view::edit_window(app, ctx, rt);
    gain_popup(app, ctx, rt);
    rename_popup(app, ctx, rt);
    palette_drag(app, ctx, rt);
    toasts(app, ctx);
    wizard(app, ctx, rt);
}

/// Decaying helper / app port levels from the graph stage's peak table.
fn update_levels(app: &mut App, rt: &Runtime) {
    let decay = 0.82;
    let keys: Vec<(Id, Side, Id)> = rt.router.ports.keys().copied().collect();
    for k in keys {
        let now = rt.router.port_peaks(k.0, k.1, k.2).unwrap_or_default();
        let e = app.router.levels.entry(k).or_insert_with(|| vec![0.0; now.len()]);
        e.resize(now.len(), 0.0);
        for (d, v) in e.iter_mut().zip(now) {
            *d = v.max(*d * decay);
        }
    }
}

fn keyboard(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    if ctx.wants_keyboard_input() {
        return;
    }
    use egui::{Key, Modifiers};
    let (undo, redo, redo2, mute_all, esc, del, m, s, tab, shift_tab, c, f) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::COMMAND, Key::Z),
            i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z),
            i.consume_key(Modifiers::COMMAND, Key::Y),
            i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::M),
            i.consume_key(Modifiers::NONE, Key::Escape),
            i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
            i.consume_key(Modifiers::NONE, Key::M),
            i.consume_key(Modifiers::NONE, Key::S),
            i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(Modifiers::SHIFT, Key::Tab),
            i.consume_key(Modifiers::NONE, Key::C),
            i.consume_key(Modifiers::NONE, Key::F),
        )
    });
    if undo {
        rt.router_undo();
    }
    if redo || redo2 {
        rt.router_redo();
    }
    if mute_all {
        toggle_mute_all(rt);
    }
    if esc {
        rt.router_midi_learn = None;
        app.router.menu = None;
        app.router.drag = None;
        app.router.sel = None;
        app.router.sel_bend = None;
        app.router.gain_pop = None;
    }
    if f {
        fit_view(app, rt);
    }
    let (zin, zout, z0) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Plus) || i.consume_key(Modifiers::NONE, Key::Equals), i.consume_key(Modifiers::NONE, Key::Minus), i.consume_key(Modifiers::NONE, Key::Num0)));
    let centre = app.router_canvas_size / 2.0;
    if zin {
        zoom_at(app, centre, 1.2);
    }
    if zout {
        zoom_at(app, centre, 1.0 / 1.2);
    }
    if z0 {
        let z = app.router.zoom;
        zoom_at(app, centre, 1.0 / z);
    }
    if tab || shift_tab {
        let ids: Vec<Id> = rt.router.graph.nodes.iter().map(|n| n.id).collect();
        if !ids.is_empty() {
            let cur = match app.router.sel {
                Some(Sel::Node(id)) => ids.iter().position(|&x| x == id),
                _ => None,
            };
            let next = match (cur, shift_tab) {
                (Some(i), false) => (i + 1) % ids.len(),
                (Some(i), true) => (i + ids.len() - 1) % ids.len(),
                (None, _) => 0,
            };
            app.router.sel = Some(Sel::Node(ids[next]));
        }
    }
    let Some(sel) = app.router.sel else { return };
    if del {
        rt.router_push_undo();
        if let (Sel::Wire(w), Some((bw, i))) = (sel, app.router.sel_bend) {
            if w == bw {
                if let Some(x) = rt.router.graph.wire_mut(w) {
                    if i < x.points.len() {
                        x.points.remove(i);
                    }
                }
                rt.router.schedule_save();
                app.router.sel_bend = None;
                return;
            }
        }
        match sel {
            Sel::Wire(w) => rt.router_delete_wire(w),
            Sel::Node(n) => rt.router_delete_node(n),
        }
        app.router.sel = None;
    }
    if m || s {
        rt.router_push_undo();
        match sel {
            Sel::Wire(w) => {
                if m {
                    let on = rt.router.graph.wire(w).is_some_and(|x| !x.muted);
                    rt.router_set_wire_mute(w, on);
                } else if let Some(x) = rt.router.graph.wire_mut(w) {
                    x.solo = !x.solo;
                    rt.router_changed();
                }
            }
            Sel::Node(n) => {
                if let Some(x) = rt.router.graph.node_mut(n) {
                    if m {
                        x.muted = !x.muted;
                    } else {
                        x.solo = !x.solo;
                    }
                }
                rt.router_changed();
            }
        }
    }
    if c {
        if let Sel::Node(n) = sel {
            let pos = ctx.input(|i| i.pointer.hover_pos()).unwrap_or(Pos2::new(400.0, 300.0));
            app.router.menu = Some(Menu::Connect { node: n, pos });
        }
    }
    if let Sel::Node(id) = sel {
        let (l, r, u, d, big) = ctx.input(|i| (i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown), i.modifiers.shift));
        if l || r || u || d {
            let step = if big { 40.0 } else { 10.0 };
            if let Some(n) = rt.router.graph.node_mut(id) {
                n.x += (r as i32 - l as i32) as f32 * step;
                n.y += (d as i32 - u as i32) as f32 * step;
            }
            rt.router.schedule_save();
        }
    }
}

fn toggle_mute_all(rt: &mut Runtime) {
    rt.router.graph.prefs.mute_all = !rt.router.graph.prefs.mute_all;
    rt.router_changed();
}

fn top_bar(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    ui.horizontal_centered(|ui| {
        let mark = crate::brand::mark(ui.ctx());
        ui.add(egui::Image::new(&mark).fit_to_exact_size(Vec2::splat(22.0)));
        ui.label(RichText::new("Router").strong().size(15.0));
        ui.separator();
        let pr = ui.button(format!("Preset: {} ⏷", if rt.router.graph.preset.is_empty() { "Working setup" } else { &rt.router.graph.preset }));
        if pr.clicked() {
            app.router.menu = Some(Menu::Preset { pos: pr.rect.left_bottom() + Vec2::new(0.0, 4.0) });
        }
        if ui.add_enabled(!rt.router.undo.is_empty(), egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
            rt.router_undo();
        }
        if ui.add_enabled(!rt.router.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
            rt.router_redo();
        }
        ui.separator();
        // Clock source = master slot.
        ui.label(text("Clock", col::MUTED).size(11.0));
        let master = rt.info.master.or_else(|| (0..SLOTS.len()).find(|&s| rt.is_master(s)));
        let cur = master.and_then(|s| rt.router.graph.device_node(s).map(|n| n.name.clone()).or_else(|| rt.device_name(s).map(|x| x.to_string()))).unwrap_or_else(|| "Internal clock".into());
        egui::ComboBox::from_id_salt("clock").selected_text(cur).width(170.0).show_ui(ui, |ui| {
            if ui.selectable_label(master.is_none(), "Internal clock").clicked() {
                app.cmd("Slot(CLOCK).Master = 1;");
            }
            for n in &rt.router.graph.nodes {
                let Some(s) = n.slot() else { continue };
                if !matches!(SLOTS[s].kind, SlotKind::Asio | SlotKind::Windows) {
                    continue;
                }
                if ui.selectable_label(master == Some(s), &n.name).clicked() {
                    app.cmd(format!("Slot({}).Master = 1;", SLOTS[s].uniq));
                }
            }
        });
        ui.label(text("Rate", col::MUTED).size(11.0));
        let mut sr = app.cfg.sample_rate;
        let rate_locked = master.is_some_and(|s| SLOTS[s].kind == SlotKind::Asio);
        ui.add_enabled_ui(!rate_locked, |ui| {
            egui::ComboBox::from_id_salt("rate").selected_text(format!("{:.1} kHz", rt.info.sample_rate.max(sr) as f32 / 1000.0)).width(80.0).show_ui(ui, |ui| {
                for r in [44_100, 48_000, 88_200, 96_000] {
                    ui.selectable_value(&mut sr, r, format!("{:.1} kHz", r as f32 / 1000.0));
                }
            });
        });
        let mut buf = app.cfg.clock_frames;
        ui.label(text("Buffer", col::MUTED).size(11.0));
        egui::ComboBox::from_id_salt("buffer").selected_text(rt.info.frames.max(1).to_string()).width(64.0).show_ui(ui, |ui| {
            for b in [64, 128, 256, 480, 512, 1024] {
                ui.selectable_value(&mut buf, b, b.to_string());
            }
        });
        if sr != app.cfg.sample_rate || buf != app.cfg.clock_frames {
            app.cfg.sample_rate = sr;
            app.cfg.clock_frames = buf;
            app.cfg.save();
            rt.opts.sample_rate = sr;
            rt.opts.clock_frames = buf;
            app.cmd("Command.Restart;");
        }
        ui.separator();
        let all = rt.router.graph.prefs.mute_all;
        let ma = ui.add(egui::Button::new(if all { text("Muted all", Color32::BLACK) } else { text("Mute all", col::FG) }).fill(if all { col::RED } else { col::NODE })).on_hover_text("Ctrl+Shift+M · right-click: MIDI learn");
        if ma.clicked() {
            toggle_mute_all(rt);
        }
        if ma.secondary_clicked() {
            app.router.menu = Some(Menu::Learn { targets: vec![nm_graph::MidiTarget::MuteAll], pos: ma.rect.left_bottom() + Vec2::new(0.0, 4.0) });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Open grid").on_hover_text("The same routing as cross-points").clicked() {
                app.show.grid = true;
            }
            if ui.add(egui::Button::new("Patches").selected(app.router.show_patches)).on_hover_text("Preset patches 1–64 (recall, apply, mute, gain, store)").clicked() {
                app.router.show_patches = !app.router.show_patches;
            }
            let sb = ui.button("Settings");
            if sb.clicked() {
                app.router.settings_open = !app.router.settings_open;
            }
            if app.router.settings_open {
                settings_popup(app, ui.ctx(), rt, sb.rect.left_bottom());
            }
            if ui.button("Fit").on_hover_text("Fit all nodes (F)").clicked() {
                fit_view(app, rt);
            }
            let centre = app.router_canvas_size / 2.0;
            if ui.button("+").on_hover_text("Zoom in (+)").clicked() {
                zoom_at(app, centre, 1.2);
            }
            if ui.button(format!("{:.0}%", app.router.zoom * 100.0)).on_hover_text("Reset zoom to 100% (0)").clicked() {
                let z = app.router.zoom;
                zoom_at(app, centre, 1.0 / z);
            }
            if ui.button("−").on_hover_text("Zoom out (−)").clicked() {
                zoom_at(app, centre, 1.0 / 1.2);
            }
        });
    });
}

fn settings_popup(app: &mut App, ctx: &egui::Context, rt: &mut Runtime, at: Pos2) {
    let mut close = false;
    let r = egui::Area::new(egui::Id::new("router-settings")).order(egui::Order::Foreground).fixed_pos(at + Vec2::new(-200.0, 4.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(280.0);
            ui.label(RichText::new("Live meters").strong());
            let p = &mut rt.router.graph.prefs;
            let (m0, g0) = (p.meters, p.gain_labels);
            ui.radio_value(&mut p.meters, MeterMode::Full, "Full: wires and nodes");
            ui.radio_value(&mut p.meters, MeterMode::Reduced, "Reduced: nodes only, wires plain");
            ui.radio_value(&mut p.meters, MeterMode::Off, "Off");
            ui.add_space(6.0);
            ui.label(RichText::new("Gain labels").strong());
            ui.radio_value(&mut p.gain_labels, GainLabels::Hover, "On hover or selection");
            ui.radio_value(&mut p.gain_labels, GainLabels::NonZero, "Also when not 0 dB");
            ui.radio_value(&mut p.gain_labels, GainLabels::Always, "Always");
            ui.add_space(6.0);
            ui.label(RichText::new("Mouse-wheel zoom").strong());
            let z0s = p.zoom_step;
            let mut pct = ((p.zoom_step - 1.0) * 100.0).round();
            ui.add(egui::Slider::new(&mut pct, 2.0..=25.0).suffix("% per notch").text("fine … coarse"));
            p.zoom_step = 1.0 + pct / 100.0;
            ui.add_space(6.0);
            ui.label(RichText::new("New devices").strong());
            let d0 = p.default_pairs;
            ui.radio_value(&mut p.default_pairs, true, "Stereo pairs (1/2, 3/4, …)");
            ui.radio_value(&mut p.default_pairs, false, "Mono channels");
            ui.add_space(6.0);
            let ns0 = p.no_signal;
            ui.checkbox(&mut p.no_signal, "Mark silent wires with \"No signal\"").on_hover_text("After 3 s without audio, the first silent wire of a path is marked and the status bar warns");
            ui.add_space(6.0);
            let a0 = p.auto_devices;
            ui.checkbox(&mut p.auto_devices, "Place devices that have routing automatically").on_hover_text("Every route made in the grid, by presets or remotely is visible on the canvas");
            let changed = m0 != p.meters || g0 != p.gain_labels || a0 != p.auto_devices || d0 != p.default_pairs || z0s != p.zoom_step || ns0 != p.no_signal;
            if changed {
                rt.router.schedule_save();
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(format!("MIDI bindings ({})…", rt.router.graph.midi.len())).clicked() {
                    app.router.show_midi = true;
                    close = true;
                }
                if ui.button("Show first launch again").clicked() {
                    app.router.wizard = Some(Wizard { step: 0, checked: HashSet::new(), tpl: "blank", picks: HashMap::new(), error: None });
                    close = true;
                }
                if ui.add_enabled(!app.plugins.scanning(), egui::Button::new("Rescan all plugins")).clicked() {
                    app.plugins.start_scan(true);
                    close = true;
                }
            });
        });
    });
    if close || (ctx.input(|i| i.pointer.any_pressed()) && !r.response.rect.contains(ctx.input(|i| i.pointer.interact_pos().unwrap_or_default())) && r.response.ctx.input(|i| i.pointer.primary_pressed())) {
        if close || !r.response.hovered() {
            app.router.settings_open = false;
        }
    }
}

fn status_bar(app: &mut App, ui: &mut egui::Ui, rt: &Runtime) {
    ui.horizontal_centered(|ui| {
        let sr = rt.info.sample_rate.max(1) as f32;
        let io_ms = 2.0 * rt.info.frames as f32 / sr * 1000.0;
        let paths = rt.router.graph.path_latencies(io_ms, &|n: &Node| rt.router.node_latency(n) as f32 * 1000.0 / sr);
        if !rt.info.running {
            ui.label(text("Audio engine is stopped", col::RED));
        } else if paths.is_empty() {
            ui.label(text("No paths yet", col::MUTED));
        } else {
            let s: Vec<String> = paths.iter().take(3).map(|(k, l)| format!("{k} {l:.1} ms")).collect();
            ui.label(RichText::new(s.join(" · ")).monospace().size(11.5)).on_hover_text(paths.iter().map(|(k, l)| format!("{k}: {l:.1} ms")).collect::<Vec<_>>().join("\n"));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(text("Engine keeps running when this window is closed", col::MUTED).size(11.0));
            if app.router.saved_flash.is_some_and(|t| t.elapsed() < Duration::from_millis(1400)) {
                ui.label(text("Autosaved", col::MUTED).size(11.0).monospace());
            }
            let drops = rt.meters.drops.load(std::sync::atomic::Ordering::Relaxed);
            ui.label(RichText::new(format!("Drops {drops} · DSP {:.0}%", rt.meters.dsp_load() * 100.0)).monospace().size(11.5));
            let g = &rt.router.graph;
            let fb = g.feedback_wires();
            let warn: (String, Color32) = if let Some(w) = g.wires.iter().find(|w| fb.contains(&w.id)) {
                (format!("Feedback loop on {}", g.node(w.from.node).map(|n| n.name.as_str()).unwrap_or("?")), col::RED)
            } else if let Some(w) = g.wires.iter().find(|w| app.router.dead.contains(&w.id)) {
                (format!("No signal from {}", g.node(w.from.node).map(|n| n.name.as_str()).unwrap_or("?")), col::RED)
            } else if let Some((n, _)) = app.router.clips.iter().next() {
                (format!("Clipped on {}", g.node(*n).map(|n| n.name.as_str()).unwrap_or("?")), col::RED)
            } else if let Some(n) = g.nodes.iter().find(|n| n.missing) {
                (format!("{} is missing (remap or reconnect it)", n.name), col::AMBER)
            } else if let Some((id, e)) = rt.router.status.iter().next() {
                (format!("{}: {e}", g.node(*id).map(|n| n.name.as_str()).unwrap_or("?")), col::HELPER)
            } else if rt.info.master.is_some() && g.nodes.iter().any(|n| n.slot().is_some_and(|s| rt.status[s].running && !rt.status[s].master && matches!(SLOTS[s].kind, SlotKind::Asio | SlotKind::Windows))) {
                ("Devices on their own clock are coupled through buffers (no resampling)".into(), col::HELPER)
            } else {
                ("All paths OK".into(), col::GREEN)
            };
            ui.label(RichText::new(warn.0).color(warn.1).strong());
        });
    });
}

// ---------------------------------------------------------------- palette

fn palette(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    ui.add(egui::TextEdit::singleline(&mut app.router.search).hint_text("Search devices and plugins").desired_width(f32::INFINITY));
    let q = app.router.search.to_lowercase();
    let matches = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
    egui::ScrollArea::vertical().auto_shrink([false, false]).scroll_source(egui::scroll_area::ScrollSource { drag: false, ..egui::scroll_area::ScrollSource::ALL }).show(ui, |ui| {
        let devs = rt.device_infos();
        let on_canvas = |s: usize| rt.router.graph.device_node(s).is_some();
        let mut items: Vec<(Spec, String, String, Color32, bool, Option<String>)> = Vec::new();
        // Hardware: configured slots, then drivers / endpoints not assigned to a slot yet.
        section(app, ui, "Hardware", None);
        for d in devs.iter().filter(|d| matches!(SLOTS[d.slot].kind, SlotKind::Asio | SlotKind::Windows)) {
            let configured = rt.device_name(d.slot).is_some_and(|n| !n.is_empty());
            if !configured {
                continue;
            }
            let dir = match (d.produces > 0, d.accepts > 0) {
                (true, true) => "Both",
                (true, false) => "Source",
                (false, true) => "Destination",
                _ => "Offline",
            };
            let sub = format!("{} · {} · {} in / {} out", SLOTS[d.slot].uniq, dir, d.accepts, d.produces);
            if matches(&d.name) || matches(&sub) {
                item(app, ui, Spec::Slot(d.slot), &d.name, &sub, col::HW, on_canvas(d.slot), None);
            }
        }
        let assigned: Vec<String> = (0..SLOTS.len()).filter_map(|s| rt.device_name(s).map(|x| x.to_lowercase())).collect();
        let mut unassigned: Vec<(Spec, String, String)> = Vec::new();
        for a in &app.asio {
            if !assigned.contains(&a.name.to_lowercase()) && !a.name.starts_with("VB-Matrix VASIO") {
                unassigned.push((Spec::AssignAsio(a.name.clone()), a.name.clone(), "ASIO driver".into()));
            }
        }
        for e in &app.endpoints {
            if !assigned.contains(&e.name.to_lowercase()) {
                unassigned.push((Spec::AssignWdm { name: e.name.clone(), capture: e.capture }, e.name.clone(), format!("Windows {} · {} ch", if e.capture { "input" } else { "output" }, e.channels)));
            }
        }
        unassigned.retain(|x| matches(&x.1) || matches(&x.2));
        if !unassigned.is_empty() {
            egui::CollapsingHeader::new(text(&format!("Add a device ({})", unassigned.len()), col::ACCENT).size(11.5)).id_salt(("unassigned", !q.is_empty())).default_open(!q.is_empty()).show(ui, |ui| {
                for (spec, name, sub) in unassigned {
                    item(app, ui, spec, &name, &sub, col::HW, false, Some("Drag onto the canvas: the device is assigned to a free slot and opened when the engine restarts"));
                }
            });
        }
        section(app, ui, "Virtual", None);
        let mut offline = Vec::new();
        for d in devs.iter().filter(|d| matches!(SLOTS[d.slot].kind, SlotKind::VirtualAsio | SlotKind::Vaio | SlotKind::Vban)) {
            let uniq = SLOTS[d.slot].uniq;
            let kind = match SLOTS[d.slot].kind {
                SlotKind::VirtualAsio => "Virtual ASIO",
                SlotKind::Vaio => "Windows virtual device",
                _ => "VBAN network stream",
            };
            let name = if d.name.is_empty() || d.name == uniq { uniq.to_string() } else { format!("{} ({uniq})", d.name) };
            if !(matches(&name) || matches(kind)) {
                continue;
            }
            if d.online {
                let sub = format!("{kind} · {} ch", d.produces.max(d.accepts));
                items.push((Spec::Slot(d.slot), name, sub, col::VIRT, on_canvas(d.slot), None));
            } else {
                offline.push((Spec::Slot(d.slot), name, format!("{kind} · offline")));
            }
        }
        if items.is_empty() {
            ui.label(text("No virtual device is online", col::MUTED).size(11.0));
        }
        for (spec, name, sub, c, placed, tip) in items.drain(..) {
            item(app, ui, spec, &name, &sub, c, placed, tip.as_deref());
        }
        if !offline.is_empty() {
            egui::CollapsingHeader::new(text(&format!("Enable a virtual device ({})", offline.len()), col::ACCENT).size(11.5)).id_salt(("offline", !q.is_empty())).default_open(!q.is_empty()).show(ui, |ui| {
                for (spec, name, sub) in offline {
                    item(app, ui, spec, &name, &sub, col::VIRT, false, Some("Drag onto the canvas: the slot is switched online"));
                }
            });
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(text("APPLICATIONS", col::MUTED).size(10.5));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Label::new(text("Add…", col::ACCENT).size(11.0)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Any running program, or a program file").clicked() {
                    app.router.add_apps = Some((Vec::new(), String::new()));
                    app.router.windowed_job.start("list-windowed", nm_audio::process::list_windowed);
                }
                if ui.add(egui::Label::new(text("Rescan", col::ACCENT).size(11.0)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Programs with an audio session").clicked() {
                    app.router.apps_at = Some(Instant::now());
                    app.router.apps_job.start("list-apps", nm_audio::process::list_apps);
                }
            });
        });
        let mut apps = app.router.apps.clone();
        // Applications on the canvas stay listed even while they play nothing.
        for n in &rt.router.graph.nodes {
            if let Kind::App { exe } = &n.kind {
                if !apps.iter().any(|a| a.exe.eq_ignore_ascii_case(exe)) {
                    apps.push(nm_audio::process::AudioApp { exe: exe.clone(), name: n.name.clone(), pids: Vec::new(), active: false });
                }
            }
        }
        if apps.is_empty() {
            ui.label(text("No programs are playing audio (Add… lists every program)", col::MUTED).size(11.0));
        }
        for a in apps.iter().filter(|a| matches(&a.name) || matches(&a.exe)) {
            let placed = rt.router.graph.app_node(&a.exe).is_some();
            let sub = format!("Source · {}{}", a.exe, if a.active { " · playing" } else { "" });
            item(app, ui, Spec::App { exe: a.exe.clone(), name: a.name.clone() }, &a.name, &sub, col::APP, placed, Some("Captures this program's audio (per-process loopback); it keeps playing to its own device"));
        }
        section(app, ui, "Helpers", None);
        let helpers = [
            (Kind::Join, "Stereo join", "Built-in · 2 mono to a pair"),
            (Graph::new_mixer(4), "Mixer", "Built-in · merges inputs"),
            (Kind::Mapper { layout: Surround::S51 }, "5.1 mapper", "Built-in · 5.1 to stereo"),
            (Kind::Mapper { layout: Surround::S71 }, "7.1 mapper", "Built-in · 7.1 to stereo"),
            (Kind::Slot, "Plugin slot", "Built-in · passes signal through"),
        ];
        for (k, n, sub) in helpers {
            if matches(n) || matches(sub) {
                item(app, ui, Spec::Helper(k), n, sub, col::HELPER, false, None);
            }
        }
        let rescan = section(app, ui, "Plugins", Some(if app.plugins.scanning() { "Scanning…" } else { "Rescan folders" }));
        if rescan && !app.plugins.scanning() {
            app.plugins.start_scan(false);
        }
        if app.plugins.scanning() {
            let p = app.plugins.scan_progress.lock().unwrap().clone();
            ui.label(text(&format!("Loading {}", std::path::Path::new(&p).file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()), col::MUTED).size(11.0));
        }
        let plugins: Vec<nm_plugins::PluginInfo> = app.plugins.list();
        for p in plugins.iter().filter(|p| matches(&p.name) || matches(&p.vendor) || matches(p.format.label()) || matches(&p.category)) {
            let sub = format!("{} · {}{}", p.format.label(), p.vendor, if p.sidechain > 0 { " · sidechain" } else { "" });
            item(app, ui, Spec::Plugin(p.clone()), &p.name, &sub, col::HELPER, false, None);
        }
        let fails: Vec<(String, String)> = app.plugins.cache.failures().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        if !fails.is_empty() {
            ui.label(text(&format!("{} plugin(s) skipped", fails.len()), col::AMBER).size(11.0)).on_hover_text(fails.iter().map(|(a, b)| format!("{a}: {b}")).collect::<Vec<_>>().join("\n"));
        }
    });
}

/// Section heading; returns true when its action link was clicked.
fn section(_app: &mut App, ui: &mut egui::Ui, title: &str, action: Option<&str>) -> bool {
    ui.add_space(10.0);
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.label(text(&title.to_uppercase(), col::MUTED).size(10.5));
        if let Some(a) = action {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clicked = ui.add(egui::Label::new(text(a, col::ACCENT).size(11.0)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            });
        }
    });
    clicked
}

#[allow(clippy::too_many_arguments)]
fn item(app: &mut App, ui: &mut egui::Ui, spec: Spec, name: &str, sub: &str, c: Color32, placed: bool, tip: Option<&str>) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), egui::Sense::click_and_drag());
    let p = ui.painter();
    p.rect_filled(r, 6.0, col::NODE);
    p.rect_stroke(r, 6.0, Stroke::new(1.0_f32, if resp.hovered() { col::ACCENT } else { col::LINE }), egui::StrokeKind::Inside);
    p.circle_filled(Pos2::new(r.left() + 12.0, r.center().y), 4.5, c);
    let clip = Rect::from_min_max(r.min + Vec2::new(22.0, 0.0), r.max - Vec2::new(if placed { 20.0 } else { 6.0 }, 0.0));
    p.with_clip_rect(clip).text(Pos2::new(r.left() + 22.0, r.top() + 12.0), Align2::LEFT_CENTER, name, egui::FontId::proportional(12.5), col::FG);
    p.with_clip_rect(clip).text(Pos2::new(r.left() + 22.0, r.top() + 27.0), Align2::LEFT_CENTER, sub, egui::FontId::proportional(10.5), col::MUTED);
    if placed {
        p.text(Pos2::new(r.right() - 10.0, r.center().y), Align2::CENTER_CENTER, "✔", egui::FontId::proportional(12.0), col::GREEN);
    }
    let resp = match tip {
        Some(t) => resp.on_hover_text(t),
        None => resp,
    }
    .on_hover_cursor(egui::CursorIcon::Grab);
    if resp.drag_started() {
        app.router.drag = Some(Drag::Palette { spec: spec.clone(), label: name.to_string(), over_wire: None });
    } else if resp.clicked() {
        // Click: place in the middle of the view.
        let c = (app.router_canvas_size / 2.0 - app.router.pan) / app.router.zoom;
        let k = (app.router.placed % 6) as f32;
        app.router.placed += 1;
        app.router_pending_add = Some((spec, Pos2::new(c.x - 140.0 + k * 36.0, c.y - 60.0 + k * 28.0), None));
    }
    ui.add_space(2.0);
}

/// Palette item being dragged: ghost under the pointer, drop on the canvas or on a wire.
fn palette_drag(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    if let Some((spec, at, wire)) = app.router_pending_add.take() {
        match wire {
            Some(w) => splice(app, rt, w, &spec),
            None => {
                if let Some(id) = add_spec(app, rt, &spec, at) {
                    app.router.sel = Some(Sel::Node(id));
                }
            }
        }
    }
    let Some(Drag::Palette { label, over_wire, spec }) = &app.router.drag else { return };
    // Last known pointer position (the release can come without one, e.g. outside the window).
    if let Some(p) = ctx.input(|i| i.pointer.latest_pos().or(i.pointer.interact_pos())) {
        app.router_drag_last = p;
    }
    let pos = app.router_drag_last;
    egui::Area::new(egui::Id::new("palette-ghost")).order(egui::Order::Tooltip).fixed_pos(pos + Vec2::new(12.0, 12.0)).interactable(false).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(label.as_str()).strong());
            if over_wire.is_some() {
                ui.label(text("Release to insert", col::AMBER));
            }
        });
    });
    if ctx.input(|i| i.pointer.any_released()) {
        let (spec, over) = (spec.clone(), *over_wire);
        app.router.drag = None;
        let canvas = Rect::from_min_size(app.router_canvas_min, app.router_canvas_size);
        if canvas.contains(pos) {
            let w = ((pos - canvas.min - app.router.pan) / app.router.zoom).to_pos2();
            app.router_pending_add = Some((spec, Pos2::new(w.x - 100.0, w.y - 20.0), over));
        }
    }
}

// ---------------------------------------------------------------- overlays, menus, popups

fn overlays(app: &mut App, ui: &mut egui::Ui, rt: &Runtime, rect: Rect, fr: &canvas::Frame) {
    let p = ui.painter_at(rect);
    if rt.router.graph.nodes.is_empty() {
        p.text(rect.center(), Align2::CENTER_CENTER, "The canvas is empty\nDrag a device from the palette, or open Presets to start from a template.", egui::FontId::proportional(14.0), col::MUTED);
    }
    if let Some(e) = &rt.router.load_error {
        p.text(rect.left_top() + Vec2::new(12.0, 12.0), Align2::LEFT_TOP, format!("The router file could not be read ({e}); changes are not saved over it."), egui::FontId::proportional(13.0), col::RED);
    }
    if let Some(t) = &rt.router_midi_learn {
        let msg = if app.midi.is_some() {
            format!("MIDI learn: move a control for {} (Esc cancels)", t.describe(&rt.router.graph))
        } else {
            format!("MIDI learn for {}: no MIDI input device is selected (MIDI Mapping, Ctrl+3). Esc cancels", t.describe(&rt.router.graph))
        };
        let gal = p.layout_no_wrap(msg, egui::FontId::proportional(13.0), col::FG);
        let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 24.0), gal.size() + Vec2::new(24.0, 12.0));
        p.rect_filled(r, 8.0, Color32::from_rgb(0x1d, 0x30, 0x4c));
        p.rect_stroke(r, 8.0, Stroke::new(1.0_f32, col::ACCENT), egui::StrokeKind::Inside);
        p.galley(r.min + Vec2::new(12.0, 6.0), gal, col::FG);
    }
    if app.hold_engine && !rt.info.running {
        let r = Rect::from_min_size(rect.left_top() + Vec2::new(12.0, 12.0), Vec2::new(560.0, 30.0));
        p.rect_filled(r, 8.0, Color32::from_rgb(0x3a, 0x2c, 0x14));
        p.rect_stroke(r, 8.0, Stroke::new(1.0_f32, col::AMBER), egui::StrokeKind::Inside);
        p.text(r.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, "VB-Audio Matrix is running: the audio engine waits (main window banner).", egui::FontId::proportional(12.5), col::FG);
    }
    // Error tip next to a refused wire.
    if let Some((msg, at, until, _, _)) = &app.router.err {
        if *until > Instant::now() {
            let gal = p.layout_no_wrap(msg.clone(), egui::FontId::proportional(12.5), Color32::WHITE);
            let r = Rect::from_min_size(*at + Vec2::new(12.0, 12.0), gal.size() + Vec2::new(18.0, 8.0));
            p.rect_filled(r, 6.0, col::RED);
            p.galley(r.min + Vec2::new(9.0, 4.0), gal, Color32::WHITE);
        } else {
            app.router.err = None;
        }
    }
    // Tip while dragging a wire over a valid port.
    if let Some(Drag::Wire { from, side, .. }) = &app.router.drag {
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
            if let Hit::Port(e, s) = fr.hit(&rt.router.graph, pos, &app.router) {
                if s != *side {
                    if let Some(t) = canvas::conversion_tip(&rt.router.graph, *from, *side, e) {
                        let gal = p.layout_no_wrap(t.to_string(), egui::FontId::proportional(12.0), col::FG);
                        let r = Rect::from_min_size(pos + Vec2::new(14.0, -26.0), gal.size() + Vec2::new(14.0, 6.0));
                        p.rect_filled(r, 5.0, col::NODE);
                        p.rect_stroke(r, 5.0, Stroke::new(1.0_f32, col::ACCENT), egui::StrokeKind::Inside);
                        p.galley(r.min + Vec2::new(7.0, 3.0), gal, col::FG);
                    }
                }
            }
        }
    }
}

fn menus(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some(menu) = app.router.menu.take() else { return };
    let pos = match &menu {
        Menu::Wire { pos, .. } | Menu::Node { pos, .. } | Menu::Port { pos, .. } | Menu::Quick { pos, .. } | Menu::Canvas { pos, .. } | Menu::Preset { pos } | Menu::Choose { pos, .. } | Menu::MixMode { pos, .. } | Menu::MixPick { pos, .. } | Menu::Connect { pos, .. } | Menu::Splice { pos, .. } | Menu::Learn { pos, .. } => *pos,
    };
    let mut keep = true;
    let mut next: Option<Menu> = None;
    let area = egui::Area::new(egui::Id::new("router-menu")).order(egui::Order::Foreground).fixed_pos(pos).constrain(true).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(200.0);
            egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                let head = |ui: &mut egui::Ui, s: &str| {
                    ui.label(text(&s.to_uppercase(), col::MUTED).size(10.0));
                };
                match &menu {
                    Menu::Wire { id, pos, world, insert, bend } => {
                        let Some(w) = rt.router.graph.wire(*id).cloned() else {
                            keep = false;
                            return;
                        };
                        if ui.button("Edit gain…").clicked() {
                            rt.router_push_undo();
                            app.router.gain_pop = Some((*id, *pos));
                            keep = false;
                        }
                        if ui.button(if w.muted { "Unmute wire" } else { "Mute wire" }).clicked() {
                            rt.router_push_undo();
                            rt.router_set_wire_mute(*id, !w.muted);
                            keep = false;
                        }
                        if ui.button(if w.solo { "Unsolo wire" } else { "Solo wire" }).clicked() {
                            rt.router_push_undo();
                            if let Some(x) = rt.router.graph.wire_mut(*id) {
                                x.solo = !x.solo;
                            }
                            rt.router_changed();
                            keep = false;
                        }
                        if ui.button(if w.phase { "Normal phase" } else { "Reverse phase" }).clicked() {
                            rt.router_push_undo();
                            rt.router_set_wire_phase(*id, !w.phase);
                            keep = false;
                        }
                        if rt.router.graph.is_grid_wire(&w) {
                            if ui.button("Edit channels…").on_hover_text("Each cross-point of this wire, as in the grid").clicked() {
                                app.router.chan_edit = Some(*id);
                                keep = false;
                            }
                            let n = rt.selected_preset + 1;
                            let pts = rt.router.graph.wire_all_points(&w);
                            let (i0, i1) = (pts.iter().map(|p| p.0).min().unwrap_or(0), pts.iter().map(|p| p.0).max().unwrap_or(0));
                            let (o0, o1) = (pts.iter().map(|p| p.1).min().unwrap_or(0), pts.iter().map(|p| p.1).max().unwrap_or(0));
                            if ui.button(format!("Store wire in selected patch ({n:02})")).clicked() {
                                app.cmd(rt.zone_command((i0, o0), (i1, o1), &format!("StoreInPresetPatch = {n};")).unwrap_or_default());
                                keep = false;
                            }
                            if ui.button(format!("Add wire to selected patch ({n:02})")).clicked() {
                                app.cmd(rt.zone_command((i0, o0), (i1, o1), &format!("AddInPresetPatch = {n};")).unwrap_or_default());
                                keep = false;
                            }
                        }
                        ui.separator();
                        if ui.button("Add control point here").on_hover_text("Or drag the wire, or double-click it").clicked() {
                            rt.router_push_undo();
                            if let Some(x) = rt.router.graph.wire_mut(*id) {
                                x.points.insert((*insert).min(x.points.len()), [world.x.round(), world.y.round()]);
                            }
                            rt.router.schedule_save();
                            keep = false;
                        }
                        if let Some(b) = *bend {
                            if ui.button("Remove control point").on_hover_text("Or double-click it").clicked() {
                                rt.router_push_undo();
                                if let Some(x) = rt.router.graph.wire_mut(*id) {
                                    if b < x.points.len() {
                                        x.points.remove(b);
                                    }
                                }
                                rt.router.schedule_save();
                                keep = false;
                            }
                        }
                        if !w.points.is_empty() && ui.button("Straighten (remove all control points)").clicked() {
                            rt.router_push_undo();
                            if let Some(x) = rt.router.graph.wire_mut(*id) {
                                x.points.clear();
                            }
                            rt.router.schedule_save();
                            keep = false;
                        }
                        ui.separator();
                        if ui.button("Add plugin node here ⏵").clicked() {
                            next = Some(Menu::Splice { wire: *id, pos: *pos });
                        }
                        ui.separator();
                        if ui.button("MIDI learn ⏵").clicked() {
                            let g = &rt.router.graph;
                            let targets = ["gain", "mute", "solo", "phase"].iter().filter_map(|k| nm_graph::MidiTarget::wire(g, *id, k)).collect();
                            next = Some(Menu::Learn { targets, pos: *pos });
                        }
                        ui.separator();
                        if ui.button("Delete connection").clicked() {
                            rt.router_push_undo();
                            rt.router_delete_wire(*id);
                            app.router.sel = None;
                            keep = false;
                        }
                    }
                    Menu::Learn { targets, .. } => {
                        head(ui, "MIDI learn");
                        let g = rt.router.graph.clone();
                        for t in targets {
                            let bound = g.midi.iter().find(|b| &b.target == t);
                            ui.horizontal(|ui| {
                                ui.label(t.describe(&g));
                                if let Some(b) = bound {
                                    ui.label(text(&midi_desc(b), col::ACCENT).size(11.0).monospace());
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if bound.is_some() && ui.small_button("Forget").clicked() {
                                        rt.router.graph.midi.retain(|b| &b.target != t);
                                        rt.router.schedule_save();
                                    }
                                    if ui.small_button("Learn").clicked() {
                                        rt.router_midi_learn = Some(t.clone());
                                        keep = false;
                                    }
                                });
                            });
                        }
                    }
                    Menu::Splice { wire, .. } => {
                        head(ui, "Insert into the wire");
                        for (k, n) in [(Kind::Slot, "Empty plugin slot"), (Graph::new_mixer(2), "Mixer")] {
                            if ui.button(n).clicked() {
                                app.router_pending_add = Some((Spec::Helper(k), Pos2::ZERO, Some(*wire)));
                                keep = false;
                            }
                        }
                        ui.separator();
                        head(ui, "Plugins found");
                        let list: Vec<nm_plugins::PluginInfo> = app.plugins.list();
                        for p in list {
                            if ui.button(format!("{}  ·  {} · {}", p.name, p.vendor, p.format.label())).clicked() {
                                app.router_pending_add = Some((Spec::Plugin(p), Pos2::ZERO, Some(*wire)));
                                keep = false;
                            }
                        }
                    }
                    Menu::Node { id, pos } => {
                        let Some(n) = rt.router.graph.node(*id).cloned() else {
                            keep = false;
                            return;
                        };
                        if ui.button(if n.muted { "Unmute" } else { "Mute" }).clicked() {
                            head_button(app, rt, *id, 2);
                            keep = false;
                        }
                        if ui.button(if n.solo { "Unsolo" } else { "Solo" }).clicked() {
                            head_button(app, rt, *id, 1);
                            keep = false;
                        }
                        if n.ins.len().max(n.outs.len()) > 6 && ui.button(if n.collapsed { "Show all ports" } else { "Show only wired ports" }).clicked() {
                            head_button(app, rt, *id, 3);
                            keep = false;
                        }
                        if n.is_device() {
                            ui.horizontal(|ui| {
                                ui.label("Channels:");
                                if ui.button("Stereo pairs").clicked() {
                                    rt.router_push_undo();
                                    rt.router.graph.set_device_layout(*id, true);
                                    rt.router_sync();
                                    rt.router_changed();
                                    keep = false;
                                }
                                if ui.button("Mono").clicked() {
                                    rt.router_push_undo();
                                    rt.router.graph.set_device_layout(*id, false);
                                    rt.router_sync();
                                    rt.router_changed();
                                    keep = false;
                                }
                            });
                            ui.label(text("Single ports: right-click a port to link or unlink it", col::MUTED).size(10.5));
                        }
                        if ui.button("Connect to… (C)").clicked() {
                            next = Some(Menu::Connect { node: *id, pos: *pos });
                        }
                        if ui.button("Rename…").clicked() {
                            app.router.renaming = Some((*id, n.name.clone()));
                            keep = false;
                        }
                        if matches!(n.kind, Kind::Plugin(_)) && ui.button("Open editor").clicked() {
                            open_editor(app, rt, *id);
                            keep = false;
                        }
                        if matches!(n.kind, Kind::Plugin(_) | Kind::Slot) && ui.button("Choose plugin ⏵").clicked() {
                            next = Some(Menu::Choose { node: *id, pos: *pos });
                        }
                        if let Kind::Mixer { inputs, .. } = n.kind {
                            ui.horizontal(|ui| {
                                ui.label("Inputs");
                                if ui.small_button("−").clicked() && inputs > 2 {
                                    rt.router_push_undo();
                                    rt.router.graph.set_mixer_inputs(*id, inputs - 1);
                                    rt.router_changed();
                                }
                                ui.label(inputs.to_string());
                                if ui.small_button("+").clicked() && inputs < 16 {
                                    rt.router_push_undo();
                                    rt.router.graph.set_mixer_inputs(*id, inputs + 1);
                                    rt.router_changed();
                                }
                            });
                            if let Kind::Mixer { mutes, solos, .. } = &n.kind {
                                ui.label(text("Per input: mute / solo", col::MUTED).size(10.5));
                                ui.horizontal_wrapped(|ui| {
                                    for k in 0..inputs {
                                        let (m, s) = (mutes.get(k).copied().unwrap_or(false), solos.get(k).copied().unwrap_or(false));
                                        ui.label(format!("{}", k + 1));
                                        let mb = ui.selectable_label(m, "M");
                                        let sb = ui.selectable_label(s, "S");
                                        if mb.clicked() || sb.clicked() {
                                            rt.router_push_undo();
                                            if let Some(Kind::Mixer { mutes, solos, .. }) = rt.router.graph.node_mut(*id).map(|n| &mut n.kind) {
                                                if mb.clicked() {
                                                    mutes[k] = !m;
                                                } else {
                                                    solos[k] = !s;
                                                }
                                            }
                                            rt.router_changed();
                                        }
                                    }
                                });
                            }
                        }
                        if let Some(s) = n.slot() {
                            if n.missing {
                                ui.separator();
                                head(ui, "Remap to another device");
                                let cands: Vec<DeviceInfo> = rt.device_infos().into_iter().filter(|d| d.online && d.slot != s && rt.router.graph.device_node(d.slot).is_none()).collect();
                                for d in cands {
                                    if ui.button(format!("{} ({})", d.name, SLOTS[d.slot].uniq)).clicked() {
                                        remap(rt, *id, d.slot);
                                        keep = false;
                                    }
                                }
                            }
                        }
                        ui.separator();
                        if let Some(sl) = n.slot().filter(|&sl| matches!(SLOTS[sl].kind, SlotKind::Asio | SlotKind::Windows) && rt.device_name(sl).is_some_and(|d| !d.is_empty())) {
                            if ui.button("Remove device from slot").on_hover_text(format!("Frees {} (the audio engine restarts)", SLOTS[sl].uniq)).clicked() {
                                rt.router_push_undo();
                                rt.router_delete_node(*id);
                                app.cmd(format!("Slot({}).Device = \"\";", SLOTS[sl].uniq));
                                keep = false;
                            }
                        }
                        if ui.button("MIDI learn ⏵").clicked() {
                            use nm_graph::MidiTarget as T;
                            let mut targets = vec![T::NodeMute { node: *id }, T::NodeSolo { node: *id }];
                            if matches!(n.kind, Kind::Plugin(_)) {
                                targets.push(T::NodeBypass { node: *id });
                            }
                            if let Kind::Mixer { inputs, .. } = n.kind {
                                targets.push(T::MixerTrim { node: *id });
                                targets.push(T::MixerPick { node: *id });
                                for k in 0..inputs {
                                    targets.push(T::MixerInputMute { node: *id, input: k });
                                    targets.push(T::MixerInputSolo { node: *id, input: k });
                                }
                            }
                            next = Some(Menu::Learn { targets, pos: *pos });
                        }
                        ui.separator();
                        if ui.button("Delete node").clicked() {
                            head_button(app, rt, *id, 0);
                            keep = false;
                        }
                    }
                    Menu::Port { e, side, .. } => {
                        let Some(n) = rt.router.graph.node(e.node).cloned() else {
                            keep = false;
                            return;
                        };
                        let port = n.port(*side, e.port).cloned();
                        if let (Some(s), Some(p)) = (n.slot(), &port) {
                            if ui.button("Rename channel…").clicked() {
                                let cur = p.label.split_once(" · ").map(|x| x.1.to_string()).unwrap_or_default();
                                app.router.port_rename = Some((*e, *side, cur));
                                keep = false;
                            }
                            if ui.button("Reset channel name").clicked() {
                                rt.router_rename_port(e.node, *side, e.port, "");
                                keep = false;
                            }
                            // Talkback / monitor targets (first channel of the port), as the grid headers.
                            let input = *side == Side::Out;
                            let t = &rt.grid.topo;
                            let g = if input { t.in_base[s] } else { t.out_base[s] } + p.ch[0];
                            let what = if input { "input" } else { "output" };
                            let talk_on = rt.talk_target == Some((input, g));
                            let mon_on = rt.monitor_target == Some((input, g));
                            if ui.add_enabled(rt.talkback_source().is_some(), egui::Button::new(format!("Talk over this {what}{}", if talk_on { " ✔" } else { "" }))).clicked() {
                                app.tap_click = Some((true, input, g));
                                keep = false;
                            }
                            if ui.add_enabled(rt.monitor_outputs().iter().any(|o| o.is_some()), egui::Button::new(format!("Monitor this {what}{}", if mon_on { " ✔" } else { "" }))).clicked() {
                                app.tap_click = Some((false, input, g));
                                keep = false;
                            }
                            ui.separator();
                        }
                        match (n.is_device(), port) {
                            (true, Some(p)) if p.is_pair() => {
                                if ui.button("Unlink stereo pair").clicked() {
                                    rt.router_push_undo();
                                    match rt.router.graph.unlink(e.node, *side, e.port) {
                                        Ok(()) => {
                                            rt.router_sync();
                                            rt.router_changed();
                                        }
                                        Err(m) => app.router.toast(m),
                                    }
                                    keep = false;
                                }
                            }
                            (true, Some(_)) => {
                                if ui.button("Link with next port as a stereo pair").clicked() {
                                    rt.router_push_undo();
                                    match rt.router.graph.link(e.node, *side, e.port) {
                                        Ok(()) => {
                                            rt.router_sync();
                                            rt.router_changed();
                                        }
                                        Err(m) => app.router.toast(m),
                                    }
                                    keep = false;
                                }
                            }
                            _ => {
                                ui.add_enabled(false, egui::Button::new("No actions for this port"));
                            }
                        }
                    }
                    Menu::Quick { from, side, world, .. } => {
                        head(ui, "Add a node and connect");
                        let mut chosen: Option<Spec> = None;
                        for (k, n) in [(Kind::Join, "Stereo join"), (Graph::new_mixer(4), "Mixer"), (Kind::Slot, "Empty plugin slot")] {
                            if ui.button(n).clicked() {
                                chosen = Some(Spec::Helper(k));
                            }
                        }
                        let list: Vec<nm_plugins::PluginInfo> = app.plugins.list();
                        for p in list {
                            if ui.button(format!("{} ({})", p.name, p.format.label())).clicked() {
                                chosen = Some(Spec::Plugin(p));
                            }
                        }
                        let devs: Vec<DeviceInfo> = rt.device_infos().into_iter().filter(|d| d.online && rt.router.graph.device_node(d.slot).is_none() && if *side == Side::Out { d.accepts > 0 } else { d.produces > 0 }).collect();
                        if !devs.is_empty() {
                            ui.separator();
                            head(ui, "Devices not on the canvas");
                            for d in devs {
                                if ui.button(format!("{} ({})", d.name, SLOTS[d.slot].uniq)).clicked() {
                                    chosen = Some(Spec::Slot(d.slot));
                                }
                            }
                        }
                        if let Some(spec) = chosen {
                            let at = Pos2::new(if *side == Side::Out { world.x + 40.0 } else { world.x - 280.0 }, world.y - canvas::TOP);
                            if let Some(id) = add_spec(app, rt, &spec, at) {
                                let want = if *side == Side::Out { Side::In } else { Side::Out };
                                let ch = rt.router.graph.node(from.node).and_then(|n| n.port(*side, from.port)).map(|p| p.ch.len()).unwrap_or(1);
                                if let Some(n) = rt.router.graph.node_mut(id) {
                                    n.collapsed = false;
                                }
                                if let Some(pid) = rt.router.graph.pick_port(id, want, ch) {
                                    let _ = try_connect(app, rt, (*from, *side), (End { node: id, port: pid }, want));
                                }
                                app.router.sel = Some(Sel::Node(id));
                            }
                            keep = false;
                        }
                    }
                    Menu::Canvas { world, .. } => {
                        head(ui, "Add");
                        for (k, n) in [(Kind::Join, "Stereo join"), (Graph::new_mixer(4), "Mixer"), (Kind::Mapper { layout: Surround::S51 }, "5.1 mapper"), (Kind::Mapper { layout: Surround::S71 }, "7.1 mapper"), (Kind::Slot, "Plugin slot")] {
                            if ui.button(n).clicked() {
                                app.router_pending_add = Some((Spec::Helper(k), *world, None));
                                keep = false;
                            }
                        }
                        ui.separator();
                        if ui.button("Fit view (F)").clicked() {
                            fit_view(app, rt);
                            keep = false;
                        }
                    }
                    Menu::Preset { .. } => {
                        head(ui, "Templates");
                        for t in TEMPLATES {
                            if ui.button(t.name).on_hover_text(t.desc).clicked() {
                                app.router.wizard = Some(Wizard { step: 1, checked: HashSet::new(), tpl: t.key, picks: HashMap::new(), error: None });
                                keep = false;
                            }
                        }
                        let user = nm_runtime::router::list_presets(&rt.dir);
                        if !user.is_empty() {
                            ui.separator();
                            head(ui, "Your presets");
                            for name in user {
                                if ui.button(&name).clicked() {
                                    let p = nm_runtime::router::preset_dir(&rt.dir).join(format!("{name}.json"));
                                    match rt.router_load_preset_file(&p) {
                                        Ok(()) => app.router.toast(format!("Switched to {name}")),
                                        Err(e) => app.router.toast(format!("Cannot load {name}: {e}")),
                                    }
                                    keep = false;
                                }
                            }
                        }
                        if !nm_runtime::router::list_presets(&rt.dir).is_empty() && ui.button("MIDI learn a preset ⏵").clicked() {
                            let targets = nm_runtime::router::list_presets(&rt.dir).into_iter().map(|name| nm_graph::MidiTarget::Preset { name }).collect();
                            next = Some(Menu::Learn { targets, pos });
                        }
                        ui.separator();
                        if ui.button("Save current setup as preset…").clicked() {
                            app.router.save_name = Some(String::new());
                            keep = false;
                        }
                        if ui.button("Load preset file…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("Router preset", &["json"]).set_directory(nm_runtime::router::preset_dir(&rt.dir)).pick_file() {
                                if let Err(e) = rt.router_load_preset_file(&p) {
                                    app.router.toast(format!("Cannot load: {e}"));
                                }
                            }
                            keep = false;
                        }
                        ui.separator();
                        head(ui, "Routing (grid)");
                        if ui.button("Load routing…").clicked() {
                            app.actions.push(crate::app::Action::LoadSettings { grid_only: true });
                            keep = false;
                        }
                        if ui.button("Save routing…").clicked() {
                            app.actions.push(crate::app::Action::SaveSettings { grid_only: true });
                            keep = false;
                        }
                        if ui.button("Reset all routing").clicked() {
                            rt.router_push_undo();
                            rt.router_commands(&["Command.ResetGrid;".to_string()]);
                            keep = false;
                        }
                        ui.separator();
                        if ui.button("Open presets folder").clicked() {
                            let d = nm_runtime::router::preset_dir(&rt.dir);
                            let _ = std::fs::create_dir_all(&d);
                            let _ = std::process::Command::new("explorer").arg(d).spawn();
                            keep = false;
                        }
                    }
                    Menu::Choose { node, .. } => {
                        head(ui, "Plugins found");
                        let list: Vec<nm_plugins::PluginInfo> = app.plugins.list();
                        if list.is_empty() {
                            ui.label(text("None found yet (Rescan folders in the palette)", col::MUTED));
                        }
                        for p in list {
                            if ui.button(format!("{}  ·  {} · {}", p.name, p.vendor, p.format.label())).clicked() {
                                rt.router_push_undo();
                                let name = p.name.clone();
                                rt.router.graph.fill_slot(*node, crate::plugins::to_ref(&p));
                                rt.router_changed();
                                app.router.toast(format!("{name} loaded into the slot"));
                                keep = false;
                            }
                        }
                    }
                    Menu::MixMode { node, .. } => {
                        for m in MixMode::ALL {
                            if ui.button(m.label()).clicked() {
                                rt.router_push_undo();
                                if let Some(Kind::Mixer { mode, .. }) = rt.router.graph.node_mut(*node).map(|n| &mut n.kind) {
                                    *mode = m;
                                }
                                rt.router_changed();
                                keep = false;
                            }
                        }
                    }
                    Menu::MixPick { node, .. } => {
                        let n = rt.router.graph.node(*node).map(|n| n.ins.len()).unwrap_or(0);
                        for k in 0..n {
                            if ui.button(format!("In {}", k + 1)).clicked() {
                                rt.router_push_undo();
                                if let Some(Kind::Mixer { pick, .. }) = rt.router.graph.node_mut(*node).map(|n| &mut n.kind) {
                                    *pick = k;
                                }
                                rt.router_changed();
                                keep = false;
                            }
                        }
                    }
                    Menu::Connect { node, .. } => {
                        head(ui, "Connect an output to");
                        let g = rt.router.graph.clone();
                        let Some(n) = g.node(*node) else {
                            keep = false;
                            return;
                        };
                        let mut any = false;
                        for op in &n.outs {
                            for t in g.nodes.iter().filter(|t| t.id != *node) {
                                for ip in &t.ins {
                                    let (a, b) = ((End { node: *node, port: op.id }, Side::Out), (End { node: t.id, port: ip.id }, Side::In));
                                    if g.check(a, b).is_ok() {
                                        any = true;
                                        if ui.button(format!("{} {} → {} {}", n.name, op.label, t.name, ip.label)).clicked() {
                                            let _ = try_connect(app, rt, a, b);
                                            keep = false;
                                        }
                                    }
                                }
                            }
                        }
                        if !any {
                            ui.label(text("No valid targets", col::MUTED));
                        }
                    }
                }
            });
        });
    });
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.hovered() && !area.response.contains_pointer();
    if next.is_some() {
        app.router.menu = next;
    } else if keep && !clicked_outside {
        app.router.menu = Some(menu);
    }
}

/// Moves a missing device node's wires to another slot.
fn remap(rt: &mut Runtime, node: Id, slot: usize) {
    rt.router_push_undo();
    let info = rt.device_infos().into_iter().find(|d| d.slot == slot).unwrap();
    let old = rt.router.graph.node(node).cloned().unwrap();
    let new_id = rt.router.graph.add_device(&info, old.x, old.y);
    // Carry graph wires over by port position.
    let map_port = |g: &Graph, side: Side, pid: Id| -> Option<Id> {
        let i = old.ports(side).iter().position(|p| p.id == pid)?;
        g.node(new_id)?.ports(side).get(i).map(|p| p.id)
    };
    let wires: Vec<nm_graph::Wire> = rt.router.graph.wires.iter().filter(|w| w.from.node == node || w.to.node == node).cloned().collect();
    for w in wires {
        let g = &rt.router.graph;
        let from = if w.from.node == node { map_port(g, Side::Out, w.from.port).map(|p| End { node: new_id, port: p }) } else { Some(w.from) };
        let to = if w.to.node == node { map_port(g, Side::In, w.to.port).map(|p| End { node: new_id, port: p }) } else { Some(w.to) };
        if let (Some(f), Some(t)) = (from, to) {
            rt.router_connect(f, t, w.gain_db);
        }
    }
    rt.router.graph.remove_node(node);
    rt.router_sync();
    rt.router_changed();
}

fn gain_popup(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some((id, pos)) = app.router.gain_pop else { return };
    let Some(w) = rt.router.graph.wire(id).cloned() else {
        app.router.gain_pop = None;
        return;
    };
    let mut close = false;
    let area = egui::Area::new(egui::Id::new("gain-pop")).order(egui::Order::Foreground).fixed_pos(pos + Vec2::new(0.0, 14.0)).constrain(true).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(250.0);
            ui.label(RichText::new("Wire gain").strong());
            let mut g = w.gain_db;
            ui.horizontal(|ui| {
                let r = ui.add(egui::Slider::new(&mut g, -60.0..=12.0).step_by(0.5).suffix(" dB"));
                if r.changed() {
                    rt.router_set_gain(id, g);
                }
            });
            if w.custom {
                ui.label(text("Custom grid points: all of them move together", col::MUTED).size(10.5));
            }
            ui.horizontal(|ui| {
                if ui.button("Reset to 0 dB").clicked() {
                    rt.router_set_gain(id, 0.0);
                }
                if ui.button("Done").clicked() {
                    close = true;
                }
            });
        });
    });
    let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer();
    if close || outside {
        app.router.gain_pop = None;
    }
}

fn rename_popup(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some((id, mut name)) = app.router.renaming.take() else { return };
    let Some(n) = rt.router.graph.node(id) else { return };
    let l = canvas::layout(&rt.router.graph, n);
    let at = app.router_canvas_min + app.router.pan + l.rect.min.to_vec2() * app.router.zoom;
    let mut done = false;
    let mut cancel = false;
    egui::Area::new(egui::Id::new("rename")).order(egui::Order::Foreground).fixed_pos(at + Vec2::new(20.0, 2.0)).show(ctx, |ui| {
        let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(l.rect.width() * app.router.zoom - 90.0));
        r.request_focus();
        if r.lost_focus() {
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            } else {
                done = true;
            }
        }
    });
    if done {
        let name = name.trim().to_string();
        if !name.is_empty() {
            rt.router_push_undo();
            if let Some(n) = rt.router.graph.node_mut(id) {
                n.name = name;
            }
            rt.router.schedule_save();
        }
    } else if !cancel {
        app.router.renaming = Some((id, name));
    }
}

fn toasts(app: &mut App, ctx: &egui::Context) {
    let now = Instant::now();
    app.router.toasts.retain(|t| t.1 > now);
    // Save-as dialog shares the bottom area.
    if let Some(mut name) = app.router.save_name.take() {
        let mut keep = true;
        let mut err = None;
        egui::Window::new("Save as preset").collapsible(false).resizable(false).anchor(Align2::CENTER_TOP, Vec2::new(0.0, 80.0)).show(ctx, |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Name this setup"));
            r.request_focus();
            ui.horizontal(|ui| {
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Save").clicked() || enter {
                    if name.trim().is_empty() {
                        err = Some("Enter a name first".to_string());
                    } else if TEMPLATES.iter().any(|t| t.name.eq_ignore_ascii_case(name.trim())) {
                        err = Some("That name is used by a template".to_string());
                    } else {
                        keep = false;
                        app.save_preset_request = Some(name.clone());
                    }
                }
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
            });
            if let Some(e) = &err {
                ui.label(text(e, col::RED));
            }
        });
        if keep {
            app.router.save_name = Some(name);
        }
    }
    let Some((msg, _)) = app.router.toasts.last().cloned() else { return };
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("router-toast")).order(egui::Order::Tooltip).anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -48.0)).interactable(false).show(ctx, |ui| {
        egui::Frame::new().fill(col::FG).corner_radius(8.0).inner_margin(egui::Margin::symmetric(14, 7)).show(ui, |ui| {
            ui.set_max_width(screen.width() * 0.8);
            ui.label(RichText::new(msg).color(col::CANVAS));
        });
    });
}

// ---------------------------------------------------------------- first launch

fn virtual_status(app: &App) -> (bool, bool) {
    let vasio = app.asio.iter().any(|a| a.name.starts_with("VB-Matrix VASIO"));
    let vaio = app.endpoints.iter().any(|e| e.name.contains("VBMatrix") || e.name.contains("VB-Matrix"));
    (vasio, vaio)
}

fn role_options(app: &App, rt: &Runtime, role: Role) -> Vec<(String, Pick)> {
    let devs = rt.device_infos();
    match role {
        Role::Source => devs.into_iter().filter(|d| d.online && d.produces > 0 && matches!(SLOTS[d.slot].kind, SlotKind::Asio | SlotKind::Windows)).map(|d| (d.name.clone(), Pick::Device(d))).collect(),
        Role::Destination => devs.into_iter().filter(|d| d.online && d.accepts > 0 && matches!(SLOTS[d.slot].kind, SlotKind::Asio | SlotKind::Windows)).map(|d| (d.name.clone(), Pick::Device(d))).collect(),
        Role::Virtual => devs.into_iter().filter(|d| matches!(SLOTS[d.slot].kind, SlotKind::Vaio | SlotKind::VirtualAsio)).map(|d| (format!("{} ({})", if d.name.is_empty() { SLOTS[d.slot].uniq } else { &d.name }, SLOTS[d.slot].uniq), Pick::Device(DeviceInfo { online: true, ..d }))).collect(),
        Role::App => app.router.apps.iter().map(|a| (a.name.clone(), Pick::App { exe: a.exe.clone(), name: a.name.clone() })).collect(),
    }
}

fn wizard(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some(mut wz) = app.router.wizard.take() else { return };
    let mut keep = true;
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("wizard-dim")).order(egui::Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(140));
        ui.allocate_rect(screen, egui::Sense::click());
    });
    egui::Window::new("First launch").title_bar(false).collapsible(false).resizable(false).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, Vec2::ZERO).fixed_size([560.0, 0.0]).show(ctx, |ui| {
        let dots = |ui: &mut egui::Ui, step: usize| {
            ui.horizontal(|ui| {
                for i in 0..3 {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(9.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, if i == step { col::ACCENT } else { col::LINE2 });
                }
            });
        };
        match wz.step {
            0 => {
                ui.heading("Virtual devices");
                let (vasio, vaio) = virtual_status(app);
                ui.label(text("Apps like Discord and OBS need a virtual device to send audio to and receive audio from the router. nu-matrix uses the virtual devices of the VB-Audio Matrix drivers when they are installed; it does not install a driver of its own.", col::MUTED));
                ui.add_space(6.0);
                ui.label(if vaio { text("✔ Windows virtual devices (VBMatrix In / Out 1–8) found", col::GREEN) } else { text("✖ Windows virtual devices not found: app inputs and most templates are unavailable", col::AMBER) });
                ui.label(if vasio { text("✔ Virtual ASIO devices (VB-Matrix VASIO) found", col::GREEN) } else { text("✖ Virtual ASIO devices not found", col::AMBER) });
                ui.add_space(4.0);
                ui.label(text("Hardware routing and application capture work either way.", col::MUTED).size(11.5));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    dots(ui, 0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Next").clicked() {
                            wz.step = 1;
                        }
                        if ui.button("Skip").clicked() {
                            keep = false;
                            rt.router.first_launch = false;
                        }
                    });
                });
            }
            1 => {
                ui.heading("Choose devices and a starting point");
                ui.label(text("Found on this PC. You can add more later from the palette.", col::MUTED));
                egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                    ui.label(text("HARDWARE", col::MUTED).size(10.5));
                    for d in rt.device_infos().into_iter().filter(|d| d.online && matches!(SLOTS[d.slot].kind, SlotKind::Asio | SlotKind::Windows)) {
                        let key = format!("slot:{}", d.slot);
                        let mut on = wz.checked.contains(&key);
                        let dir = match (d.produces > 0, d.accepts > 0) {
                            (true, true) => "Both",
                            (true, false) => "Source",
                            _ => "Destination",
                        };
                        if ui.checkbox(&mut on, format!("{}   ·  {dir}", d.name)).changed() {
                            if on { wz.checked.insert(key) } else { wz.checked.remove(&key) };
                        }
                    }
                    ui.label(text("APPLICATIONS RUNNING NOW", col::MUTED).size(10.5));
                    for a in app.router.apps.clone() {
                        let key = format!("app:{}", a.exe);
                        let mut on = wz.checked.contains(&key);
                        if ui.checkbox(&mut on, format!("{}   ·  Source", a.name)).changed() {
                            if on { wz.checked.insert(key) } else { wz.checked.remove(&key) };
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(text("STARTING POINT", col::MUTED).size(10.5));
                    let (_, vaio) = virtual_status(app);
                    for t in TEMPLATES {
                        let needs = t.roles.iter().any(|r| r.role == Role::Virtual);
                        let off = needs && !vaio && !virtual_status(app).0;
                        ui.add_enabled_ui(!off, |ui| {
                            if ui.radio(wz.tpl == t.key, format!("{} — {}{}", t.name, t.desc, if off { " · needs virtual devices" } else { "" })).clicked() {
                                wz.tpl = t.key;
                                wz.picks.clear();
                            }
                        });
                    }
                    let t = templates::find(wz.tpl).unwrap();
                    if !t.roles.is_empty() {
                        ui.add_space(6.0);
                        ui.label(text("PICK A DEVICE FOR EACH SLOT", col::MUTED).size(10.5));
                        for r in t.roles {
                            let opts = role_options(app, rt, r.role);
                            let cur = wz.picks.get(r.key).copied();
                            ui.horizontal(|ui| {
                                ui.add_sized([210.0, 20.0], egui::Label::new(text(r.label, col::MUTED)));
                                let sel = cur.and_then(|i| opts.get(i)).map(|o| o.0.clone()).unwrap_or_else(|| "(leave out)".into());
                                egui::ComboBox::from_id_salt(r.key).selected_text(sel).width(260.0).show_ui(ui, |ui| {
                                    if ui.selectable_label(cur.is_none(), "(leave out)").clicked() {
                                        wz.picks.remove(r.key);
                                    }
                                    for (i, (name, _)) in opts.iter().enumerate() {
                                        if ui.selectable_label(cur == Some(i), name).clicked() {
                                            wz.picks.insert(r.key.to_string(), i);
                                        }
                                    }
                                });
                            });
                        }
                    }
                });
                if let Some(e) = &wz.error {
                    ui.label(text(e, col::RED));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    dots(ui, 1);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(RichText::new("Place on canvas").strong()).clicked() {
                            match build_template(app, rt, &wz) {
                                Ok(()) => {
                                    wz.step = 2;
                                }
                                Err(e) => wz.error = Some(e),
                            }
                        }
                        if ui.button("Back").clicked() {
                            wz.step = 0;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            }
            _ => {
                keep = false;
                rt.router.first_launch = false;
                fit_view(app, rt);
                app.router.toast("Drag from a port to connect. Hover a port to see its name.");
            }
        }
    });
    if keep {
        app.router.wizard = Some(wz);
    }
}

fn build_template(app: &mut App, rt: &mut Runtime, wz: &Wizard) -> Result<(), String> {
    let t = templates::find(wz.tpl).ok_or("unknown template")?;
    let mut picks = HashMap::new();
    let mut seen = Vec::new();
    for r in t.roles {
        if let Some(&i) = wz.picks.get(r.key) {
            let opts = role_options(app, rt, r.role);
            let Some((name, pick)) = opts.get(i).cloned() else { continue };
            let k = format!("{:?}:{name}", r.role == Role::App);
            if seen.contains(&k) && r.role != Role::App && r.role != Role::Source {
                return Err("Pick a different device for each slot.".into());
            }
            seen.push(k);
            picks.insert(r.key.to_string(), pick);
        }
    }
    let mut g = Graph::default();
    g.prefs = rt.router.graph.prefs.clone();
    g.next_id = rt.router.graph.next_id.max(1);
    templates::build(&mut g, wz.tpl, &picks);
    // Extra devices: placed below the template in columns by direction.
    let mut max_y = g.nodes.iter().map(|n| canvas::layout(&g, n).rect.bottom()).fold(-20.0f32, f32::max);
    let mut ys = [max_y + 60.0; 3];
    let infos = rt.device_infos();
    for key in &wz.checked {
        if let Some(s) = key.strip_prefix("slot:").and_then(|x| x.parse::<usize>().ok()) {
            if g.device_node(s).is_some() {
                continue;
            }
            if let Some(d) = infos.iter().find(|d| d.slot == s) {
                let col_i = match (d.produces > 0, d.accepts > 0) {
                    (true, false) => 0,
                    (true, true) => 1,
                    _ => 2,
                };
                let id = g.add_device(d, [60.0, 400.0, 780.0][col_i], ys[col_i]);
                let h = canvas::layout(&g, g.node(id).unwrap()).rect.height();
                ys[col_i] += h + 30.0;
            }
        } else if let Some(exe) = key.strip_prefix("app:") {
            if g.app_node(exe).is_some() {
                continue;
            }
            let name = app.router.apps.iter().find(|a| a.exe == exe).map(|a| a.name.clone()).unwrap_or_else(|| exe.to_string());
            let id = g.add_app(exe, &name, 60.0, ys[0]);
            ys[0] += canvas::layout(&g, g.node(id).unwrap()).rect.height() + 30.0;
        }
        max_y = max_y.max(ys[0]);
    }
    if wz.tpl == "blank" {
        g.preset = "Working setup".into();
    }
    // Pulse the first output port to point at the first action.
    let pulse = g.nodes.iter().find(|n| !n.outs.is_empty()).map(|n| (n.id, n.outs[0].id));
    rt.router_replace(g);
    app.router.pulse = pulse;
    app.router.sel = None;
    let _ = max_y;
    Ok(())
}


// ---------------------------------------------------------------- mapping, as in the grid

/// VB-Audio Matrix's preset patches next to the canvas (same list and menus as the grid window).
fn patches(app: &mut App, ui: &mut egui::Ui, rt: &mut Runtime) {
    ui.label(text("PRESET PATCHES", col::MUTED).size(10.5));
    let n = rt.selected_preset + 1;
    ui.horizontal_wrapped(|ui| {
        if ui.button(format!("Store all routing in {n:02}")).on_hover_text("Every cross-point of the active devices").clicked() {
            if let Some(c) = rt.zone_all_command(&format!("StoreInPresetPatch = {n};")) {
                app.cmd(c);
            }
        }
    });
    ui.label(text("Click selects, double-click recalls, right-click for actions", col::MUTED).size(10.5));
    crate::grid_view::presets(app, ui, rt);
}

/// Per-channel cross-points of a device-to-device wire: every from-channel × to-channel cell,
/// click to add (0 dB) / remove, wheel for ±1 dB, right-click for mute / phase.
fn channel_editor(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some(id) = app.router.chan_edit else { return };
    let Some(w) = rt.router.graph.wire(id).cloned() else {
        app.router.chan_edit = None;
        return;
    };
    let Some((f, fp, t, tp)) = rt.router.graph.ends(&w).map(|(a, b, c, d)| (a.clone(), b.clone(), c.clone(), d.clone())) else { return };
    let (Some(sf), Some(st)) = (f.slot(), t.slot()) else { return };
    let topo = rt.grid.topo.clone();
    let mut open = true;
    let mut cmds: Vec<String> = Vec::new();
    egui::Window::new(format!("{} {} → {} {}", f.name, fp.label, t.name, tp.label)).id(egui::Id::new("chan-edit")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
        ui.label(text("Click a cell to add (0 dB) or remove a cross-point; mouse wheel changes its gain; right-click for mute / phase.", col::MUTED).size(11.0));
        egui::Grid::new("chan-grid").spacing([4.0, 4.0]).show(ui, |ui| {
            ui.label("");
            for &c in &tp.ch {
                let n = rt.grid.output_name(st, c);
                ui.label(text(&format!("{}{}", c + 1, if n.is_empty() { String::new() } else { format!(" {n}") }), col::MUTED).size(11.0));
            }
            ui.end_row();
            for &a in &fp.ch {
                let n = rt.grid.input_name(sf, a);
                ui.label(text(&format!("{}{}", a + 1, if n.is_empty() { String::new() } else { format!(" {n}") }), col::MUTED).size(11.0));
                for &b in &tp.ch {
                    let (gi, go) = (topo.in_base[sf] + a, topo.out_base[st] + b);
                    let (db, flags) = rt.grid.raw(gi, go);
                    let exists = rt.grid.exists_raw(gi, go);
                    let label = if exists { format!("{}{:+.1}{}", if flags & 2 != 0 { "Ø " } else { "" }, db, if flags & 1 != 0 { " M" } else { "" }) } else { "·".into() };
                    let r = ui.add_sized([74.0, 24.0], egui::Button::new(RichText::new(label).monospace()).fill(if exists { if flags & 1 != 0 { Color32::from_rgb(0x4a, 0x3a, 0x14) } else { Color32::from_rgb(0x1d, 0x3a, 0x5c) } } else { col::NODE }));
                    if r.clicked() {
                        cmds.extend(rt.point_command(gi, go, if exists { "Reset;" } else { "dBGain = 0;" }));
                    }
                    if r.hovered() && exists {
                        let sc = ui.input(|i| i.smooth_scroll_delta.y);
                        if sc != 0.0 {
                            cmds.extend(rt.point_command(gi, go, &format!("dBGain = {:.1};", (db + if sc > 0.0 { 1.0 } else { -1.0 }).clamp(-60.0, 24.0))));
                        }
                    }
                    r.context_menu(|ui| {
                        for g in [6, 3, 0, -3, -6] {
                            if ui.button(format!("Set gain {g:+} dB")).clicked() {
                                cmds.extend(rt.point_command(gi, go, &format!("dBGain = {g};")));
                                ui.close();
                            }
                        }
                        if ui.add_enabled(exists, egui::Button::new(if flags & 1 != 0 { "Unmute" } else { "Mute" })).clicked() {
                            cmds.extend(rt.point_command(gi, go, &format!("Mute = {};", (flags & 1 == 0) as i32)));
                            ui.close();
                        }
                        if ui.add_enabled(exists, egui::Button::new(if flags & 2 != 0 { "Normal phase" } else { "Reverse phase" })).clicked() {
                            cmds.extend(rt.point_command(gi, go, &format!("Phase = {};", (flags & 2 == 0) as i32)));
                            ui.close();
                        }
                        if ui.add_enabled(exists, egui::Button::new("Remove")).clicked() {
                            cmds.extend(rt.point_command(gi, go, "Reset;"));
                            ui.close();
                        }
                    });
                }
                ui.end_row();
            }
        });
        ui.label(text("To route single channels to other ports, unlink a pair (right-click the port).", col::MUTED).size(11.0));
    });
    if !cmds.is_empty() {
        rt.router_push_undo();
        rt.router_commands(&cmds);
        // The wire keeps its ends; if its last point went away the editor closes.
        if !rt.router.graph.wires.iter().any(|x| x.from == w.from && x.to == w.to) {
            open = false;
        } else if let Some(x) = rt.router.graph.wires.iter().find(|x| x.from == w.from && x.to == w.to) {
            app.router.chan_edit = Some(x.id);
        }
    }
    if !open {
        app.router.chan_edit = None;
    }
}

fn port_rename(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some((e, side, mut name)) = app.router.port_rename.take() else { return };
    let mut keep = true;
    egui::Window::new("Channel name").collapsible(false).resizable(false).anchor(Align2::CENTER_TOP, Vec2::new(0.0, 90.0)).show(ctx, |ui| {
        let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Name (empty: driver name)"));
        r.request_focus();
        ui.horizontal(|ui| {
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("OK").clicked() || enter {
                rt.router_push_undo();
                rt.router_rename_port(e.node, side, e.port, name.trim());
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
    });
    if keep {
        app.router.port_rename = Some((e, side, name));
    }
}


/// "Add application": every program with a window (most have no audio session until they play),
/// or a program file; the node captures the program whenever it runs.
fn add_app_picker(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    let Some((list, mut filter)) = app.router.add_apps.take() else { return };
    let mut keep = true;
    let mut chosen: Option<(String, String)> = None;
    egui::Window::new("Add application").collapsible(false).resizable(false).anchor(Align2::CENTER_TOP, Vec2::new(0.0, 80.0)).show(ctx, |ui| {
        ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Filter").desired_width(320.0));
        if app.router.windowed_job.running() {
            ui.label(text("Looking for programs…", col::MUTED));
        }
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
            let f = filter.to_lowercase();
            for a in list.iter().filter(|a| f.is_empty() || a.name.to_lowercase().contains(&f) || a.exe.to_lowercase().contains(&f)) {
                let on = rt.router.graph.app_node(&a.exe).is_some();
                if ui.add_enabled(!on, egui::Button::new(format!("{}   ·   {}{}", a.name, a.exe, if on { "  (on the canvas)" } else { "" }))).clicked() {
                    chosen = Some((a.exe.clone(), a.name.clone()));
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Browse for a program…").on_hover_text("Captured whenever it runs").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Program", &["exe"]).pick_file() {
                    if let Some(exe) = p.file_name().map(|x| x.to_string_lossy().into_owned()) {
                        chosen = Some((exe.clone(), nm_audio::process::display_name(&exe)));
                    }
                }
            }
            if ui.button("Refresh").clicked() {
                app.router.add_apps = Some((nm_audio::process::list_windowed(), filter.clone()));
                keep = false;
            }
            if ui.button("Close").clicked() {
                keep = false;
            }
        });
    });
    if let Some((exe, name)) = chosen {
        let c = (app.router_canvas_size / 2.0 - app.router.pan) / app.router.zoom;
        if let Some(id) = add_spec(app, rt, &Spec::App { exe, name }, Pos2::new(c.x - 120.0, c.y - 40.0)) {
            app.router.sel = Some(Sel::Node(id));
        }
        keep = false;
    }
    if keep && app.router.add_apps.is_none() {
        app.router.add_apps = Some((list, filter));
    }
}


/// "CC 7 ch 1" / "Note 36 ch 10" (omni: "any ch").
fn midi_desc(b: &nm_graph::MidiBinding) -> String {
    let kind = match b.status & 0xf0 {
        0x90 | 0x80 => "Note",
        0xB0 => "CC",
        0xC0 => "Program",
        0xE0 => "Pitch bend",
        0xA0 | 0xD0 => "Pressure",
        _ => "Msg",
    };
    let ch = if b.omni { "any ch".to_string() } else { format!("ch {}", (b.status & 0x0f) + 1) };
    format!("{kind} {} {ch}", b.d1)
}

/// All Router MIDI bindings: options, re-learn, delete.
fn midi_window(app: &mut App, ctx: &egui::Context, rt: &mut Runtime) {
    if !app.router.show_midi {
        return;
    }
    let mut open = true;
    egui::Window::new("Router MIDI bindings").open(&mut open).default_width(620.0).show(ctx, |ui| {
        if app.midi.is_none() {
            ui.label(text("No MIDI input device is selected: choose one in MIDI Mapping (Ctrl+3).", col::AMBER));
        }
        ui.label(text("Learn from the right-click menus of wires and nodes, the preset menu, or right-click Mute all. Faders: wire gain −60…+12 dB, mixer trim −30…+12 dB, mixer pick. Buttons toggle; PTT also acts on release.", col::MUTED).size(11.0));
        let g = rt.router.graph.clone();
        let mut remove = None;
        let mut changed = false;
        egui::Grid::new("midi-bindings").striped(true).show(ui, |ui| {
            for h in ["Target", "Control", "PTT", "Omni", "Feedback", ""] {
                ui.label(text(h, col::MUTED).size(11.0));
            }
            ui.end_row();
            for (k, b) in g.midi.iter().enumerate() {
                let dead = match &b.target {
                    nm_graph::MidiTarget::MuteAll | nm_graph::MidiTarget::Preset { .. } => false,
                    t if t.resolve_wire(&g).is_some() => false,
                    nm_graph::MidiTarget::NodeMute { node } | nm_graph::MidiTarget::NodeSolo { node } | nm_graph::MidiTarget::NodeBypass { node } | nm_graph::MidiTarget::MixerTrim { node } | nm_graph::MidiTarget::MixerPick { node } | nm_graph::MidiTarget::MixerInputMute { node, .. } | nm_graph::MidiTarget::MixerInputSolo { node, .. } => g.node(*node).is_none(),
                    _ => true,
                };
                ui.label(text(&b.target.describe(&g), if dead { col::MUTED } else { col::FG })).on_hover_text(if dead { "The target is not on the canvas" } else { "" });
                ui.label(RichText::new(midi_desc(b)).monospace());
                let bm = &mut rt.router.graph.midi[k];
                changed |= ui.checkbox(&mut bm.ptt, "").changed();
                changed |= ui.checkbox(&mut bm.omni, "").changed();
                changed |= ui.checkbox(&mut bm.feedback, "").changed();
                ui.horizontal(|ui| {
                    if ui.small_button("Learn").clicked() {
                        rt.router_midi_learn = Some(b.target.clone());
                    }
                    if ui.small_button("Delete").clicked() {
                        remove = Some(k);
                    }
                });
                ui.end_row();
            }
        });
        if g.midi.is_empty() {
            ui.label(text("No bindings yet.", col::MUTED));
        }
        if let Some(k) = remove {
            rt.router.graph.midi.remove(k);
            changed = true;
        }
        if changed {
            rt.router.schedule_save();
        }
    });
    if !open {
        app.router.show_midi = false;
    }
}


/// Drop of a wire end that was being moved: on a port (or a node) of the right side it moves
/// there; anywhere else the connection is deleted. Esc before releasing cancels (the drag is
/// dropped by the keyboard handler).
pub fn finish_rewire(app: &mut App, rt: &mut Runtime, wire: Id, end: Side, target: Hit, at: Pos2, world: Pos2) {
    let Some(w) = rt.router.graph.wire(wire).cloned() else { return };
    let fixed_port = if end == Side::Out { (w.to, Side::In) } else { (w.from, Side::Out) };
    let ch = rt.router.graph.node(fixed_port.0.node).and_then(|n| n.port(fixed_port.1, fixed_port.0.port)).map(|p| p.ch.len()).unwrap_or(1);
    let new_end = match target {
        Hit::Port(e, s) if s == end => Some(e),
        Hit::Port(_, _) => {
            let msg = if end == Side::In { "An output cannot be connected to an output" } else { "An input cannot be connected to an input" };
            app.router.flash_error(msg.into(), at, world, world);
            return;
        }
        Hit::Node(id) | Hit::Head(id, _) | Hit::Ctl(id, _) | Hit::More(id) | Hit::Clip(id, _) => match rt.router.graph.pick_port(id, end, ch) {
            Some(p) => Some(End { node: id, port: p }),
            None => {
                let name = rt.router.graph.node(id).map(|n| n.name.clone()).unwrap_or_default();
                app.router.flash_error(format!("{name} has no {}", if end == Side::In { "inputs" } else { "outputs" }), at, world, world);
                return;
            }
        },
        _ => None,
    };
    match new_end {
        None => {
            rt.router_push_undo();
            rt.router_delete_wire(wire);
            app.router.sel = None;
            app.router.toast("Connection removed");
        }
        Some(e) => {
            let (from, to) = if end == Side::Out { (e, w.to) } else { (w.from, e) };
            if (from, to) == (w.from, w.to) {
                return;
            }
            if let Err(m) = rt.router.graph.check((from, Side::Out), (to, Side::In)) {
                app.router.flash_error(m, at, world, world);
                return;
            }
            rt.router_push_undo();
            if let Some(n) = rt.router.graph.node_mut(e.node) {
                n.collapsed = false;
            }
            if let Some(id) = rt.router_rewire(wire, from, to) {
                app.router.sel = Some(Sel::Wire(id));
            }
        }
    }
}

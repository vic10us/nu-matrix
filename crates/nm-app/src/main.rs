//! nu-matrix: the application window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod brand;
mod config;
mod dialogs;
mod grid_view;
mod job;
mod main_view;
mod plugins;
mod router_canvas;
mod router_view;
mod theme;
mod tray;

fn main() -> eframe::Result {
    // Child process of the plugin scan: probe one bundle and print the result.
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && (args[1] == "--nm-plugin-probe" || args[1] == "--nm-vst3-probe") {
        std::process::exit(nm_plugins::probe_main(std::path::Path::new(&args[2])));
    }
    let cfg = config::AppConfig::load();
    let mut vb = eframe::egui::ViewportBuilder::default().with_title("nu-matrix").with_icon(std::sync::Arc::new(brand::window_icon())).with_inner_size([1600.0, 980.0]).with_min_inner_size([900.0, 600.0]);
    if cfg.tray && !cfg.show_on_startup {
        vb = vb.with_visible(false);
    }
    if cfg.always_on_top {
        vb = vb.with_always_on_top();
    }
    let opts = eframe::NativeOptions { viewport: vb, ..Default::default() };
    eframe::run_native("nu-matrix", opts, Box::new(move |cc| Ok(Box::new(app::App::new(cc, cfg)))))
}

//! System tray icon (`Shell_NotifyIcon`) with its menu: Show,
//! Show (default position), Hide, Restart Audio Engine, Shut Down. Closing the window hides it to
//! the tray, as VB-Audio Matrix does.

use std::sync::mpsc::{Receiver, channel};

use eframe::egui;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCmd {
    Show,
    ShowDefault,
    Hide,
    Restart,
    Shutdown,
}

pub struct Tray {
    _icon: TrayIcon,
    pub rx: Receiver<TrayCmd>,
}

/// 32×32 tray icon: the brand mark.
fn icon() -> Icon {
    let d = eframe::icon_data::from_png_bytes(crate::brand::MARK_32).unwrap_or_default();
    Icon::from_rgba(d.rgba, d.width, d.height).expect("icon")
}

/// Shows or hides the main window directly (a hidden window gets no repaint, so this cannot wait
/// for the next frame).
#[cfg(windows)]
fn show_window(hwnd: isize, show: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_RESTORE, SetForegroundWindow, ShowWindow};
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd as _, if show { SW_RESTORE } else { SW_HIDE });
            if show {
                SetForegroundWindow(hwnd as _);
            }
        }
    }
}

/// `hwnd`: the main window (0 if unknown).
pub fn create(ctx: &egui::Context, hwnd: isize) -> Option<Tray> {
    let menu = Menu::new();
    let items = [
        (MenuItem::with_id("show", "Show nu-matrix", true, None), TrayCmd::Show),
        (MenuItem::with_id("show-default", "Show nu-matrix (default position)", true, None), TrayCmd::ShowDefault),
        (MenuItem::with_id("hide", "Hide nu-matrix", true, None), TrayCmd::Hide),
        (MenuItem::with_id("restart", "Restart Audio Engine", true, None), TrayCmd::Restart),
        (MenuItem::with_id("shutdown", "Shut Down nu-matrix", true, None), TrayCmd::Shutdown),
    ];
    let sep = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    menu.append_items(&[&items[0].0, &items[1].0, &items[2].0, &sep, &items[3].0, &sep2, &items[4].0]).ok()?;
    let ids: Vec<_> = items.iter().map(|(m, c)| (m.id().clone(), *c)).collect();
    let (tx, rx) = channel();
    let (tx2, c1, c2) = (tx.clone(), ctx.clone(), ctx.clone());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if let Some((_, c)) = ids.iter().find(|(id, _)| *id == e.id) {
            match c {
                TrayCmd::Show | TrayCmd::ShowDefault | TrayCmd::Restart | TrayCmd::Shutdown => show_window(hwnd, true),
                TrayCmd::Hide => show_window(hwnd, false),
            }
            let _ = tx.send(*c);
            c1.request_repaint();
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::DoubleClick { .. } = e {
            show_window(hwnd, true);
            let _ = tx2.send(TrayCmd::Show);
            c2.request_repaint();
        }
    }));
    let icon = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("nu-matrix").with_icon(icon()).build().ok()?;
    Some(Tray { _icon: icon, rx })
}

/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\nu-matrix`.
#[cfg(windows)]
pub mod startup {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};

    const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const NAME: &str = "nu-matrix";

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn enabled() -> bool {
        let mut n = 0u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, w(KEY).as_ptr(), w(NAME).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut n) == 0 }
    }

    pub fn set(on: bool) -> bool {
        unsafe {
            if on {
                let Ok(exe) = std::env::current_exe() else { return false };
                let data = w(&format!("\"{}\"", exe.display()));
                RegSetKeyValueW(HKEY_CURRENT_USER, w(KEY).as_ptr(), w(NAME).as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) == 0
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, w(KEY).as_ptr(), w(NAME).as_ptr()) == 0
            }
        }
    }
}
